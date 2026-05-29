use actix::prelude::*;
use chrono::Local;
use fast_down_ffi::{Event, Total, create_channel, prefetch};
use file_alloc::FileAlloc;
use parking_lot::Mutex as ParkingMutex;
use path_helper::{auto_ext, sanitize_filename, sanitize_path, tokio::gen_unique_path};
use slint::SharedString;
use soft_canonicalize::soft_canonicalize;
use std::{
    borrow::Cow,
    collections::HashMap,
    panic,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::fs::{self, OpenOptions};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use url::Url;

use crate::{
    fmt::{format_size, format_time},
    store::{DownloadConfig, EntryData, ProgressInfo, Status},
    utils::ForceSendExt,
};

pub enum DownloadEvent {
    Info(Box<EntryData>),
    Progress(ProgressInfo),
    Flushing,
    FlushError(SharedString),
    End { is_cancelled: bool },
}

pub struct StartDownload {
    pub gid: i32,
    pub url: Url,
    pub config: DownloadConfig,
    pub existing_entry: Option<EntryData>,
    pub on_event: Box<dyn FnMut(DownloadEvent) + Send + Sync + 'static>,
}
impl Message for StartDownload {
    type Result = ();
}

pub struct CancelDownload(pub i32);
impl Message for CancelDownload {
    type Result = ();
}

pub struct CancelAll;
impl Message for CancelAll {
    type Result = ();
}

pub struct SetConcurrency(pub usize);
impl Message for SetConcurrency {
    type Result = ();
}

pub struct WaitAll;
impl Message for WaitAll {
    type Result = ();
}

struct ActiveTask {
    token: CancellationToken,
}

pub struct DownloadManager {
    max_concurrency: usize,
    running: usize,
    pending: Vec<(i32, StartDownload)>,
    active: HashMap<i32, ActiveTask>,
    #[allow(dead_code)]
    next_tag: u64,
}

impl DownloadManager {
    pub fn new(max_concurrency: usize) -> Self {
        Self {
            max_concurrency,
            running: 0,
            pending: Vec::new(),
            active: HashMap::new(),
            next_tag: 0,
        }
    }

    fn spawn_next(&mut self, ctx: &mut Context<Self>) {
        while self.running < self.max_concurrency {
            let Some(idx) = self
                .pending
                .iter()
                .position(|(gid, _)| !self.active.contains_key(gid))
            else {
                break;
            };
            let (gid, msg) = self.pending.remove(idx);
            let token = CancellationToken::new();
            self.active.insert(
                gid,
                ActiveTask {
                    token: token.clone(),
                },
            );
            self.running += 1;

            let cancel = token.clone();
            let addr = ctx.address();
            let fut = async move {
                download_task(
                    gid,
                    msg.url,
                    msg.config,
                    msg.existing_entry,
                    cancel,
                    msg.on_event,
                )
                .await;
                addr.do_send(TaskFinished(gid));
            }
            .force_send();
            tokio::spawn(fut);
        }
    }
}

impl Actor for DownloadManager {
    type Context = Context<Self>;
}

struct TaskFinished(pub i32);
impl Message for TaskFinished {
    type Result = ();
}

impl Handler<TaskFinished> for DownloadManager {
    type Result = ();
    fn handle(&mut self, msg: TaskFinished, ctx: &mut Self::Context) {
        self.active.remove(&msg.0);
        self.running = self.running.saturating_sub(1);
        self.spawn_next(ctx);
    }
}

impl Handler<StartDownload> for DownloadManager {
    type Result = ();
    fn handle(&mut self, msg: StartDownload, ctx: &mut Self::Context) {
        if self.running < self.max_concurrency {
            let token = CancellationToken::new();
            self.active.insert(
                msg.gid,
                ActiveTask {
                    token: token.clone(),
                },
            );
            self.running += 1;

            let cancel = token.clone();
            let addr = ctx.address();
            let fut = async move {
                download_task(
                    msg.gid,
                    msg.url,
                    msg.config,
                    msg.existing_entry,
                    cancel,
                    msg.on_event,
                )
                .await;
                addr.do_send(TaskFinished(msg.gid));
            }
            .force_send();
            tokio::spawn(fut);
        } else {
            self.pending.push((msg.gid, msg));
        }
    }
}

impl Handler<CancelDownload> for DownloadManager {
    type Result = ();
    fn handle(&mut self, msg: CancelDownload, _ctx: &mut Self::Context) {
        if let Some(task) = self.active.remove(&msg.0) {
            task.token.cancel();
        }
    }
}

impl Handler<CancelAll> for DownloadManager {
    type Result = ();
    fn handle(&mut self, _msg: CancelAll, _ctx: &mut Self::Context) {
        for (_, task) in self.active.drain() {
            task.token.cancel();
        }
        self.pending.clear();
    }
}

impl Handler<SetConcurrency> for DownloadManager {
    type Result = ();
    fn handle(&mut self, msg: SetConcurrency, ctx: &mut Self::Context) {
        self.max_concurrency = msg.0;
        self.spawn_next(ctx);
    }
}

impl Handler<WaitAll> for DownloadManager {
    type Result = ();
    fn handle(&mut self, _msg: WaitAll, _ctx: &mut Self::Context) {}
}

async fn download_task(
    gid: i32,
    url: Url,
    config: DownloadConfig,
    existing_entry: Option<EntryData>,
    cancel_token: CancellationToken,
    mut on_event: impl FnMut(DownloadEvent) + Send + Sync + 'static,
) {
    info!(gid, url = url.as_str(), "启动下载");
    let result = async {
        let file_exists = matches!(&existing_entry, Some(entry) if fs::try_exists(&entry.file_path).await.unwrap_or(false));
        let entry = if !file_exists { None } else { existing_entry };
        let progress = Arc::new(ParkingMutex::new(
            entry
                .as_ref()
                .map(|e| e.progress.clone())
                .unwrap_or_default(),
        ));
        let pre_allocate = config.pre_allocate;
        let download_config = fast_down_ffi::Config {
            retry_times: config.retry_times,
            threads: config.threads,
            proxy: config.proxy.clone(),
            headers: config.headers.clone(),
            min_chunk_size: config.min_chunk_size,
            write_buffer_size: config.write_buffer_size,
            write_queue_cap: config.write_queue_cap,
            retry_gap: config.retry_gap,
            pull_timeout: config.pull_timeout,
            accept_invalid_certs: config.accept_invalid_certs,
            accept_invalid_hostnames: config.accept_invalid_hostnames,
            write_method: config.write_method.clone(),
            local_address: config.local_address.clone(),
            max_speculative: config.max_speculative,
            downloaded_chunk: progress.clone(),
            chunk_window: config.chunk_window,
            cache_high_watermark: config.write_buffer_size,
            cache_low_watermark: config.write_buffer_size / 2,
            sync_all: true,
        };
        let elapsed = entry.as_ref().map(|e| e.elapsed).unwrap_or_default();
        let (tx, rx) = create_channel();
        let task = prefetch(url.clone(), download_config, tx).await?;
        info!(gid, info = ?task.info, "获取元数据成功");
        let total_size = task.info.size;
        let (save_path, entry) = if let Some(entry) = entry
            && fs::try_exists(&entry.file_path).await.unwrap_or(false)
        {
            (entry.file_path.clone(), entry)
        } else {
            let mut save_dir =
                soft_canonicalize(&if config.save_dir.to_string_lossy().is_empty() {
                    sanitize_path(&dirs::download_dir().unwrap_or_default())
                } else {
                    sanitize_path(&config.save_dir)
                })?;
            let mut file_name = sanitize_filename(
                if config.file_name.is_empty() || config.parse_filename {
                    auto_ext(&task.info.raw_name, task.info.content_type.as_deref())
                } else {
                    Cow::Borrowed(config.file_name.as_str())
                },
                248,
            );
            if config.parse_filename && !config.file_name.is_empty() {
                let path =
                    PathBuf::from(parse_filename_template(&config.file_name, &url, &file_name));
                if let Some(s) = path.file_name() {
                    file_name = sanitize_filename(s.to_string_lossy(), 248);
                }
                if let Some(parent_path) = path.parent()
                    && let Ok(new_save_dir) =
                        soft_canonicalize(save_dir.join(sanitize_path(parent_path)))
                    && new_save_dir.starts_with(&save_dir)
                {
                    save_dir = new_save_dir;
                }
            }
            let _ = fs::create_dir_all(&save_dir).await;
            let save_path = gen_unique_path(&save_dir.join(&file_name)).await?;
            let file_name = save_path.file_name().unwrap().to_string_lossy().to_string();
            (
                save_path.clone(),
                EntryData {
                    file_name,
                    file_path: save_path,
                    file_size: total_size,
                    file_id: format!("{:?}", task.info.file_id),
                    progress: Vec::new(),
                    elapsed: Duration::ZERO,
                    url,
                    config,
                    status: Status::Paused,
                },
            )
        };
        on_event(DownloadEvent::Info(Box::new(entry)));
        if pre_allocate && total_size > 1024 * 1024 && progress.lock().is_empty() {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&save_path)
                .await?;
            file.allocate(total_size).await?;
        }
        Ok::<_, eyre::Report>((
            task,
            save_path,
            cancel_token.clone(),
            elapsed,
            total_size,
            rx,
        ))
    };
    let (task, save_path, cancel_token, elapsed, total_size, rx) = tokio::select! {
        _ = cancel_token.cancelled() => {
            on_event(DownloadEvent::End { is_cancelled: true });
            return;
        }
        res = result => match res {
            Ok(v) => v,
            Err(e) => {
                error!(gid, err = ?e, "下载初始化失败");
                return;
            }
        },
    };
    tokio::pin! {
        let fut = task.start(save_path, cancel_token.clone());
    };

    let progress = &task.config.downloaded_chunk;
    let mut smoothed_speed = 0.;
    let alpha = 0.3;
    let mut last_bytes = progress.lock().total();
    let mut last_update = Instant::now();
    let mut start = last_update - elapsed;

    macro_rules! update_progress {
        ($now:expr, $elapsed:expr, $total_elapsed:expr) => {{
            let downloaded = progress.lock().total();
            let bytes_diff = downloaded - last_bytes;
            let instant_speed = bytes_diff as f64 / $elapsed;
            smoothed_speed = if smoothed_speed == 0. {
                instant_speed
            } else {
                alpha * instant_speed + (1.0 - alpha) * smoothed_speed
            };
            let avg_speed = downloaded as f64 / $total_elapsed.as_secs_f64();
            let remaining_size = total_size.saturating_sub(downloaded);
            let remaining_time = remaining_size as f64 / smoothed_speed;
            let percentage = format!("{:.2}%", downloaded as f64 / total_size as f64 * 100.0);
            on_event(DownloadEvent::Progress(ProgressInfo {
                downloaded: format_size(downloaded as f64).into(),
                speed: format!("{}/s", format_size(smoothed_speed)).into(),
                avg_speed: format!("{}/s", format_size(avg_speed)).into(),
                time: format_time($total_elapsed.as_secs()).into(),
                remaining_time: format_time(remaining_time as u64).into(),
                remaining_size: format_size(remaining_size as f64).into(),
                percentage: percentage.into(),
                elapsed: $total_elapsed,
                progress: progress.lock().clone(),
            }));
            downloaded
        }};
    }

    let mut is_first = true;
    loop {
        tokio::select! {
            res = &mut fut => {
                if let Err(e) = res {
                    error!(gid, err = ?e, "下载失败");
                }
                break;
            }
            event = rx.recv() => {
                let e = match event {
                    Ok(e) => e,
                    Err(_) => break,
                };
                match e {
                    Event::PrefetchError(e) => error!(gid, err = e, "获取元数据失败"),
                    Event::Pulling(id) => info!(gid, id, "开始下载"),
                    Event::PullProgress(_, _) => {}
                    Event::PullError(id, e) => warn!(gid, err = e, id, "下载数据出错"),
                    Event::PullTimeout(id) => warn!(gid, "拉取数据超时 {id}"),
                    Event::Pushing(_, _) => {},
                    Event::PushError(id, r, e) => error!(gid, err = e, id, start = r.start, end = r.end, "写入数据出错"),
                    Event::Flushing => {
                        info!(gid, "开始刷写磁盘");
                        if is_first {
                            is_first = false;
                            let now = Instant::now();
                            let elapsed = (now - last_update).as_secs_f64();
                            let total_elapsed = now - start;
                            update_progress!(now, elapsed, total_elapsed);
                        }
                        on_event(DownloadEvent::Flushing);
                    },
                    Event::FlushError(e) => {
                        error!(gid, err = e, "磁盘刷写失败");
                        on_event(DownloadEvent::FlushError(e.into()));
                    },
                    Event::Finished(id) => info!(gid, id, "下载完成"),
                    Event::PushProgress(_, p) => {
                        if p.start == 0 {
                            smoothed_speed = 0.;
                            last_update = Instant::now();
                            start = last_update;
                            last_bytes = 0;
                        }
                        let now = Instant::now();
                        let elapsed = (now - last_update).as_secs_f64();
                        let total_elapsed = now - start;
                        if elapsed > 1. {
                            last_bytes = update_progress!(now, elapsed, total_elapsed);
                            last_update = now;
                        }
                    }
                }
            }
        }
    }
    on_event(DownloadEvent::End {
        is_cancelled: cancel_token.is_cancelled(),
    });
}

fn parse_filename_template(template: &str, url: &Url, filename: &str) -> String {
    let template = panic::catch_unwind(|| Local::now().format(template).to_string())
        .unwrap_or_else(|_| template.to_string());
    let host = sanitize_filename(url.host_str().unwrap_or("unknown"), 255);
    let mut parent_path: Vec<_> = url
        .path_segments()
        .into_iter()
        .flat_map(|segments| {
            segments.map(|seg| {
                let decoded = urlencoding::decode_binary(seg.as_bytes());
                sanitize_filename(String::from_utf8_lossy(&decoded), 255)
            })
        })
        .collect();
    parent_path.pop();
    let parent_path = if parent_path.is_empty() {
        ".".to_string()
    } else {
        parent_path.join(std::path::MAIN_SEPARATOR_STR)
    };
    let (file_stem, file_ext) = match filename.rfind('.') {
        Some(pos) => (&filename[..pos], &filename[pos..]),
        None => (filename, ""),
    };
    template
        .replace("{host}", &host)
        .replace("{parent_path}", &parent_path)
        .replace("{file_name}", filename)
        .replace("{file_stem}", file_stem)
        .replace("{file_ext}", file_ext)
}

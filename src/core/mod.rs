//! GUI 的运行时下载核心。
//!
//! 职责划分（谁拥有什么，一目了然）：
//!
//! - [`App`]：拥有设置数据库、`tasks.toml` 清单、`fast-down-api` 的 [`Queue`]，
//!   以及全部「用户操作 → 队列操作 / 清单变更」的翻译。
//! - [`LiveTask`]：一个任务的运行时视图，纯数据。
//! - 队列事件由后台 Tokio 任务消费并应用到共享的任务表；界面层通过 CPUI 的
//!   [`Waker`](cpui::Waker) 获知变化并重绘。
//!
//! 引擎侧完全交给 `fast-down-api`：[`State`] 负责解析与探测，[`Queue`] 负责并发
//! 调度，`.fd` 是续传进度的唯一真相。GUI 只维护「清单」与「展示」。

use crate::persist::{Database, DownloadConfig, TaskRecord, TaskStatus};
use crate::utils::LogErr;
use fast_down_api::{
    Event, PartialConfig, Queue, QueueError, QueueEvent, QueueTx, Record, StartMode, State,
    TerminationReason, create_queue_channel,
};
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;
use tracing::{info, warn};
use url::Url;

/// 等待一次运行进入终态的兜底超时：超时后仍继续收尾，但记录告警。
const RUN_END_TIMEOUT: Duration = Duration::from_secs(10);

/// 一个任务的运行时视图。
#[derive(Clone, Default)]
pub struct LiveTask {
    pub id: u64,
    pub url: String,
    /// 显示名（远端返回的文件名，或最终落盘名）。
    pub name: String,
    /// 最终落盘路径。
    pub path: String,
    /// 续传所依赖的 `.fd` 路径（运行时决定后回填清单）。
    pub fd_path: Option<PathBuf>,
    pub status: TaskStatus,
    pub total: u64,
    pub downloaded: u64,
    pub bps: u64,
    pub avg_bps: u64,
    pub elapsed: Duration,
    pub eta: Option<Duration>,
    pub progress: Vec<Range<u64>>,
    pub workers: BTreeMap<usize, WorkerView>,
    pub error: String,
    /// 续传决策的可读文本（“全新下载 / 断点续传 / 无法续传：…”）。
    pub outcome: String,
}

#[derive(Clone, Copy, Default)]
pub struct WorkerView {
    pub pulled: u64,
    pub bps: u64,
    pub finished: bool,
}

impl LiveTask {
    /// 用清单记录初始化一个任务（启动对账时用）。
    #[must_use]
    pub fn from_manifest(record: &TaskRecord) -> Self {
        let name = record
            .final_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            id: record.id,
            url: record.url.to_string(),
            name,
            path: record
                .final_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            fd_path: record.fd_path.clone(),
            status: record.status,
            ..Self::default()
        }
    }
}

#[must_use]
pub fn termination_status(reason: TerminationReason) -> TaskStatus {
    match reason {
        TerminationReason::Completed => TaskStatus::Completed,
        TerminationReason::Cancelled => TaskStatus::Paused,
        TerminationReason::Incomplete | TerminationReason::Failed => TaskStatus::Failed,
        _ => TaskStatus::Failed,
    }
}

/// 一条队列事件对任务表与清单的影响，同步应用。
///
/// 队列 key 就是稳定行 id（队列按「代」保证旧运行结束不会碰到新记录），
/// 因此这里直接按 id 处理，无需任何 key 映射。
pub fn apply_event(app: &App, tasks: &mut BTreeMap<u64, LiveTask>, event: QueueEvent<u64>) {
    match event {
        QueueEvent::Queued(id) => {
            app.mark_active(id);
            if let Some(task) = tasks.get_mut(&id) {
                task.status = TaskStatus::Pending;
            }
            app.db.set_status(id, TaskStatus::Pending);
        }
        QueueEvent::Started(id) => {
            app.mark_active(id);
            if let Some(task) = tasks.get_mut(&id) {
                task.status = TaskStatus::Running;
                task.error.clear();
            }
            app.db.set_status(id, TaskStatus::Running);
        }
        QueueEvent::Cancelled(id) => {
            // 等待中的任务被静默取消，从未启动，也没有触碰磁盘。
            app.finish_active(id);
            app.signal_run_end(id);
            if let Some(task) = tasks.get_mut(&id) {
                task.status = TaskStatus::Paused;
                task.error.clear();
            }
            app.db.set_status(id, TaskStatus::Paused);
        }
        QueueEvent::Task(id, event) => {
            apply_task_event(app, tasks, id, event);
        }
        _ => {}
    }
}

fn apply_task_event(app: &App, tasks: &mut BTreeMap<u64, LiveTask>, id: u64, event: Event) {
    let terminated = matches!(&event, Event::Terminated(_));
    // 收尾删除期间任务已从视图移除，下面的任务表分支天然 no-op；但仍要抓住
    // `Start` 里的 `.fd` 路径——清单可能还没来得及回填，磁盘清理以它为准。
    if app.is_removing(id)
        && let Event::Start { fd_path, .. } = &event
    {
        app.note_removing_fd(id, fd_path.clone());
    }
    if let Some(task) = tasks.get_mut(&id) {
        match event {
            Event::Prefetch(info) => {
                task.total = info.size;
                if task.name.is_empty() || task.name == task.url {
                    task.name = info.raw_name;
                }
            }
            Event::Start {
                tmp_path, fd_path, ..
            } => {
                let final_path = tmp_path.with_extension("");
                task.path = final_path.to_string_lossy().into_owned();
                task.fd_path = Some(fd_path.clone());
                task.error.clear();
                if task.outcome.is_empty() {
                    task.outcome = "全新下载".into();
                }
                app.db.set_running(id, fd_path, final_path);
            }
            Event::Resumed { progress, size, .. } => {
                task.outcome = "断点续传".into();
                task.progress = progress;
                task.total = size;
            }
            Event::Progress(stats) => {
                task.downloaded = stats.push.downloaded;
                task.total = stats.total;
                task.bps = stats.push.bps;
                task.avg_bps = stats.push.avg_bps;
                task.elapsed = stats.elapsed;
                task.eta = stats.push.eta;
                task.progress = stats.progress;
                task.workers = stats
                    .workers
                    .into_iter()
                    .map(|(worker, ws)| {
                        (
                            worker,
                            WorkerView {
                                pulled: ws.pulled,
                                bps: ws.bps,
                                finished: ws.state == fast_down_api::WorkerState::Finished,
                            },
                        )
                    })
                    .collect();
            }
            Event::Renamed(path) => {
                if let Some(name) = path.file_name() {
                    task.name = name.to_string_lossy().into_owned();
                }
                task.path = path.to_string_lossy().into_owned();
                task.fd_path = None;
                task.error.clear();
                app.db.set_completed(id, path);
            }
            Event::Flushing => {
                task.error = "文件内容已可用，请勿关机，等待落盘".into();
            }
            Event::FlushError(e) => task.error = e.to_string(),
            Event::PullError(_, e) | Event::PushError(_, _, e) => task.error = e.to_string(),
            Event::PrefetchError(e) => task.error = e.to_string(),
            Event::GenPathError(e)
            | Event::BuildPusherError(e)
            | Event::RenameFailed(e)
            | Event::AllocError(e) => task.error = e.to_string(),
            Event::BuildClientError(e) => task.error = e.to_string(),
            Event::ResumeError(e) => {
                task.outcome = format!("无法续传：{e}");
                task.error = e.to_string();
            }
            Event::StateSaveError(e) => task.error = e.to_string(),
            Event::MissingSaveDir => task.error = "未设置保存目录".into(),
            Event::AlreadyRunning(path) => {
                task.error = format!("文件正被另一个任务占用：{}", path.display());
            }
            Event::ClaimUnavailable(e) => task.error = format!("无法锁定下载状态文件：{e}"),
            Event::Stalled(duration) => {
                task.error = format!("下载停滞超过 {} 秒", duration.as_secs());
            }
            Event::Terminated(reason) => {
                let status = termination_status(reason);
                task.status = status;
                if status == TaskStatus::Completed {
                    task.error.clear();
                }
                if status == TaskStatus::Failed && task.error.is_empty() {
                    task.error = format!("下载异常终止: {reason:?}");
                }
                app.db.set_status(id, status);
            }
            _ => {}
        }
    }
    if terminated {
        app.finish_active(id);
        app.signal_run_end(id);
    }
}

/// GUI 应用：把用户操作接到清单与队列上。
#[derive(Clone)]
pub struct App {
    pub db: Database,
    pub queue: Arc<Mutex<Queue<u64>>>,
    queue_tx: QueueTx<u64>,
    /// 目标并发数（来自设置）。当前队列空闲时会据此重建。
    concurrency: Arc<AtomicUsize>,
    /// 当前队列实际使用的并发数。
    current_concurrency: Arc<AtomicUsize>,
    /// 仍被队列持有（等待或运行中）的任务 id。
    active: Arc<Mutex<HashSet<u64>>>,
    /// 正在后台收尾删除的任务 id → 本次运行的 `.fd` 路径（运行事件回填）。
    removing: Arc<Mutex<HashMap<u64, Option<PathBuf>>>>,
    /// 按 id 注册的一次性终态通知：事件泵在 Cancelled/Terminated 时触发。
    run_end_waiters: Arc<Mutex<HashMap<u64, Vec<oneshot::Sender<()>>>>>,
    /// 防止托盘、窗口和“完成后退出”同时触发多套关闭流程。
    pub is_exiting: Arc<AtomicBool>,
    handle: tokio::runtime::Handle,
}

/// 把设置的整数映射成 [`StartMode`]。
#[must_use]
pub fn start_mode_from(index: u8) -> StartMode {
    match index {
        1 => StartMode::Resume,
        2 => StartMode::Fresh,
        3 => StartMode::Forced,
        _ => StartMode::Auto,
    }
}

impl App {
    /// 构造应用运行时，并记录初始并发数。
    #[must_use]
    pub fn new(
        db: Database,
        queue: Queue<u64>,
        queue_tx: QueueTx<u64>,
        handle: tokio::runtime::Handle,
        max_concurrency: usize,
    ) -> Self {
        let concurrency = max_concurrency.max(1);
        Self {
            db,
            queue: Arc::new(Mutex::new(queue)),
            queue_tx,
            concurrency: Arc::new(AtomicUsize::new(concurrency)),
            current_concurrency: Arc::new(AtomicUsize::new(concurrency)),
            active: Arc::new(Mutex::new(HashSet::new())),
            removing: Arc::new(Mutex::new(HashMap::new())),
            run_end_waiters: Arc::new(Mutex::new(HashMap::new())),
            is_exiting: Arc::new(AtomicBool::new(false)),
            handle,
        }
    }

    /// 保存全局设置，并实时应用并发数。
    pub fn set_config(
        &self,
        download_config: crate::ui::DownloadConfig,
        general_config: crate::ui::GeneralConfig,
        auto: Option<&auto_launch::AutoLaunch>,
    ) {
        let general: crate::persist::GeneralConfig = (&general_config).into();
        self.concurrency
            .store(general.max_concurrency.max(1), Ordering::Relaxed);
        self.maybe_reconfigure_concurrency();
        self.db.set_download_config(&download_config);
        self.db.set_general_config(&general_config);
        if let Some(auto) = auto {
            if general.auto_start {
                let _ = auto.enable().log_err("启用开机自启失败");
            } else {
                let _ = auto.disable().log_err("禁用开机自启失败");
            }
        }
    }

    /// 队列空闲时，按最新设置重建队列以应用并发数。
    ///
    /// `fast-down-api` 的 [`Queue`] 在构造时固定并发上限，也没有提供在线调整接口；
    /// 因此只在没有等待/运行任务时重建队列。有任务时延迟到最后一个活动任务结束。
    ///
    /// 「是否空闲」的判定与队列替换收进同一把锁的临界区：先取 `queue` 锁再查
    /// `active`，与 [`Self::push_run`]（同样先 `queue` 后 `active`）的加锁顺序一致，
    /// 杜绝「判定空闲 → 新任务入队 → 替换队列丢掉该任务」的 TOCTOU。
    fn maybe_reconfigure_concurrency(&self) {
        let desired = self.concurrency.load(Ordering::Relaxed).max(1);
        if self.current_concurrency.load(Ordering::Relaxed) == desired {
            return;
        }
        let mut queue = self.queue.lock();
        if self.current_concurrency.load(Ordering::Relaxed) == desired {
            return;
        }
        // 临界区内重检：仍有活动任务就放弃本次替换，等最后一个任务结束再触发。
        if !self.active.lock().is_empty() {
            return;
        }
        *queue = Queue::new(desired, self.queue_tx.clone());
        self.current_concurrency.store(desired, Ordering::Relaxed);
        info!(concurrency = desired, "队列并发数已更新");
    }

    fn mark_active(&self, id: u64) {
        self.active.lock().insert(id);
    }

    fn finish_active(&self, id: u64) {
        {
            // 与 `push_run` / `maybe_reconfigure_concurrency` 保持同一加锁顺序
            // （`queue` → `active`），确保活动集合与队列状态在同一临界区内一致。
            let _queue = self.queue.lock();
            self.active.lock().remove(&id);
        }
        self.maybe_reconfigure_concurrency();
    }

    fn is_removing(&self, id: u64) -> bool {
        self.removing.lock().contains_key(&id)
    }

    fn note_removing_fd(&self, id: u64, fd_path: PathBuf) {
        if let Some(slot) = self.removing.lock().get_mut(&id) {
            *slot = Some(fd_path);
        }
    }

    fn signal_run_end(&self, id: u64) {
        let waiters = self.run_end_waiters.lock().remove(&id);
        if let Some(waiters) = waiters {
            for waiter in waiters {
                let _ = waiter.send(());
            }
        }
    }

    /// 优雅退出：先落盘清单（确保运行中任务的 `fd_path` 已记录），再取消全部
    /// 队列任务并等待它们的 `.part`/`.fd` 落盘，最后再落盘一次写入终态，然后退出进程。
    pub fn exit(&self) {
        if self
            .is_exiting
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let app = self.clone();
        self.handle.spawn(async move {
            let db = app.db.clone();
            // 先落盘一次，确保运行中任务的 `.fd` 路径已记入清单。
            let flush = {
                let db = db.clone();
                tokio::task::spawn_blocking(move || db.flush_force_sync())
            };
            match flush.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::error!(err = ?error, "退出前保存设置失败"),
                Err(error) => tracing::error!(err = ?error, "保存任务异常终止"),
            }
            // 取消运行中的任务并等待它们的 `.part`/`.fd` 落盘；等待中的任务被静默丢弃。
            app.cancel_all();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
            while !app.is_idle() {
                if tokio::time::Instant::now() >= deadline {
                    tracing::warn!("等待任务落盘超时，直接退出");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // 把清单里残留的 running 落为 paused（`.fd` 已保留，下次启动可续传）。
            db.pause_running_tasks();
            let flush = {
                let db = db.clone();
                tokio::task::spawn_blocking(move || db.flush_force_sync())
            };
            let _ = flush.await;
            info!("退出完成");
            std::process::exit(0);
        });
    }

    /// 队列是否已空闲（无运行、无等待任务）。托盘「完成后退出」用它判断。
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.active.lock().is_empty()
    }

    /// 等待队列空闲。
    pub async fn wait_idle(&self) {
        while !self.is_idle() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// 取消所有等待中/运行中的任务。
    pub fn cancel_all(&self) {
        // 同一临界区内读取活动集并取消：`push_run` 在队列锁内登记活动 id，
        // 因此不会漏掉恰好在判定后入队的任务。
        let queue = self.queue.lock();
        let ids: Vec<u64> = self.active.lock().iter().copied().collect();
        for id in ids {
            queue.cancel(&id);
        }
    }

    /// 新建一个任务：记入清单并推入队列。
    ///
    /// 返回新任务的 id。
    pub fn add_task(
        &self,
        url: Url,
        config: &DownloadConfig,
        tasks: &mut BTreeMap<u64, LiveTask>,
    ) -> u64 {
        let id = self.db.add_task(url.clone(), config.clone());
        tasks.insert(
            id,
            LiveTask {
                id,
                url: url.to_string(),
                status: TaskStatus::Pending,
                ..LiveTask::default()
            },
        );
        if let Err(e) = self.push_run(id, build_state(url, config, None)) {
            tracing::warn!(err = ?e, id, "推入队列失败");
            if let Some(task) = tasks.get_mut(&id) {
                task.status = TaskStatus::Failed;
                task.error = e.to_string();
            }
            self.db.set_status(id, TaskStatus::Failed);
        }
        id
    }

    /// 开始（或继续）一个任务。
    pub fn start_task(&self, id: u64, tasks: &mut BTreeMap<u64, LiveTask>) {
        let Some(record) = self.db.task_record(id) else {
            return;
        };
        let url = record.url.clone();
        let config = record.config.clone();
        let Some(task) = tasks.get_mut(&id) else {
            return;
        };
        if matches!(task.status, TaskStatus::Running | TaskStatus::Pending) {
            return;
        }
        // `.fd` 仍然存在才以其为准续传；否则从零开始。
        let resume_fd = record.fd_path.filter(|p| p.exists());
        task.status = TaskStatus::Pending;
        task.error.clear();
        task.outcome.clear();
        if let Err(e) = self.push_run(id, build_state(url, &config, resume_fd.as_deref())) {
            tracing::warn!(err = ?e, id, "启动任务失败");
            if let Some(task) = tasks.get_mut(&id) {
                task.status = TaskStatus::Failed;
                task.error = e.to_string();
            }
            self.db.set_status(id, TaskStatus::Failed);
        }
    }

    /// 重新下载一个已完成/失败的任务：先等旧运行真正结束，再清理旧产物并重建。
    pub fn redownload(&self, id: u64, tasks: &mut BTreeMap<u64, LiveTask>) {
        if self.db.task_record(id).is_none() {
            return;
        }
        // 立即重置视图中的进度数据；新运行入队后的 `Queued`/`Start` 事件会把
        // 状态与路径补齐，旧运行若仍发出终态事件也会被随后的事件覆盖。
        if let Some(task) = tasks.get_mut(&id) {
            task.status = TaskStatus::Pending;
            task.downloaded = 0;
            task.total = 0;
            task.bps = 0;
            task.avg_bps = 0;
            task.elapsed = Duration::ZERO;
            task.eta = None;
            task.progress.clear();
            task.workers.clear();
            task.error.clear();
            task.outcome.clear();
            task.path.clear();
            task.fd_path = None;
        }
        let app = self.clone();
        self.handle.spawn(async move {
            // 必须先取消并等待旧运行落盘/退出，否则旧任务与新任务会并发写同一
            // 目标文件，且旧事件的 `Start`/`Renamed` 可能把旧路径写回清单。
            if !app.wait_run_end(id).await {
                warn!(id, "等待旧任务收尾超时，放弃重新下载");
                app.db.set_status(id, TaskStatus::Failed);
                return;
            }
            let Some(record) = app.db.task_record(id) else {
                return;
            };
            if let Some(fd) = record.fd_path.as_deref() {
                remove_partial_artifacts(fd).await;
            }
            app.db.reset_task(id);
            if let Err(e) = app.push_run(id, build_state(record.url, &record.config, None)) {
                warn!(err = ?e, id, "重新下载任务失败");
                app.db.set_status(id, TaskStatus::Failed);
            }
        });
    }

    /// 暂停（取消）一个任务：运行中会被取消并保留 `.fd`；等待中则静默移出。
    pub fn pause_task(&self, id: u64) {
        // 等待中被取消会由 `QueueEvent::Cancelled` 落为暂停；运行中被取消会由
        // 引擎事件 `Terminated(Cancelled)` 落为暂停。
        if !self.cancel_run(id) {
            tracing::debug!(id, "任务当前不在队列中，无需暂停");
        }
    }

    /// 从清单与视图中彻底移除一个任务。
    ///
    /// 视图立即移除；清单删除与磁盘上的 `.fd`/`.part` 清理延后到旧运行真正
    /// 结束之后，防止任务收尾事件把条目重新写回清单或重建被删的进度文件。
    pub fn remove_task(&self, id: u64, tasks: &mut BTreeMap<u64, LiveTask>) {
        let Some(record) = self.db.task_record(id) else {
            tasks.remove(&id);
            return;
        };
        tasks.remove(&id);
        {
            let mut removing = self.removing.lock();
            if removing.contains_key(&id) {
                return;
            }
            removing.insert(id, record.fd_path.clone());
        }
        let app = self.clone();
        self.handle.spawn(async move {
            let ended = app.wait_run_end(id).await;
            if !ended {
                warn!(id, "等待任务收尾超时，继续移除");
            }
            // 取本次运行事件回填的最新 `.fd` 路径，其次退回清单里记录的值。
            let fd_path = app.removing.lock().remove(&id).flatten().or(record.fd_path);
            app.db.remove_task(id);
            if let Some(fd) = fd_path {
                remove_partial_artifacts(&fd).await;
            }
        });
    }

    /// 推入一次运行：key 就是稳定行 id。
    fn push_run(&self, id: u64, state: State) -> Result<(), QueueError> {
        // 每次运行时读一次默认启动模式，设置改动即时生效。
        let mode = start_mode_from(self.db.get_general_config().default_start_mode);
        // 入队与登记活动 id 在同一队列锁内完成，避免并发重建队列时判定空闲
        // 后把刚入队任务所在队列丢掉（或取消全集漏掉该任务）。
        let queue = self.queue.lock();
        let result = queue.push(id, state, mode);
        if result.is_ok() {
            self.active.lock().insert(id);
        }
        result
    }

    /// 取消一个任务当前的那次运行并等待其终态事件，返回是否在超时前结束。
    async fn wait_run_end(&self, id: u64) -> bool {
        let (tx, rx) = oneshot::channel();
        let queued = {
            let queue = self.queue.lock();
            let mut waiters = self.run_end_waiters.lock();
            waiters.entry(id).or_default().push(tx);
            let cancelled = queue.cancel(&id);
            if !cancelled && let Some(list) = waiters.get_mut(&id) {
                list.pop();
                if list.is_empty() {
                    waiters.remove(&id);
                }
            }
            cancelled
        };
        if !queued {
            return true;
        }
        match tokio::time::timeout(RUN_END_TIMEOUT, rx).await {
            Ok(_) => true,
            Err(_) => {
                warn!(id, "等待任务结束超时");
                false
            }
        }
    }

    /// 取消一个任务当前的那次运行。
    fn cancel_run(&self, id: u64) -> bool {
        self.queue.lock().cancel(&id)
    }
}

/// 删除与 `.fd` 配套的进度文件（`.fd` 与 `.part`），忽略不存在的文件。
async fn remove_partial_artifacts(fd_path: &Path) {
    for path in [fd_path.to_path_buf(), fd_path.with_extension("part")] {
        if let Err(e) = tokio::fs::remove_file(&path).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!(err = ?e, path = %path.display(), "清理进度文件失败");
        }
    }
}

/// 构建一个任务：全新下载，或从已知 `.fd` 续传。
///
/// `fd_path = Some` 时以该 `.fd` 为准（配置仍用调用方的最新值覆盖 `.fd` 里的旧值）；
/// `None` 时交给引擎探测默认的 `<final>.fd`。
#[must_use]
pub fn build_state(url: Url, config: &DownloadConfig, fd_path: Option<&Path>) -> State {
    let partial: PartialConfig = config.to_partial_config();
    match fd_path {
        Some(path) => State::at_path(url, path.to_path_buf(), partial),
        None => State::new(url, partial),
    }
}

/// 打开队列通道：返回队列、接收端与发送端。
#[must_use]
pub fn make_queue(concurrency: usize) -> (Queue<u64>, fast_down_api::QueueRx<u64>, QueueTx<u64>) {
    let (tx, rx) = create_queue_channel::<u64>();
    (Queue::new(concurrency, tx.clone()), rx, tx)
}

/// 归一化一个 Windows 路径：去掉 `\\?\`（verbatim）前缀，便于跨来源比较。
///
/// 引擎经 `soft_canonicalize` 产出的路径带 `\\?\` 前缀，而 `read_dir` 直接给出的
/// 是不带前缀的路径；两者指向同一文件，但在清单里做字符串比较会误判为不同任务。
#[must_use]
pub fn normalize_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// 在 `save_dir` 中扫描所有 `*.fd`，作为清单缺失时的兜底恢复来源。
///
/// 返回的路径已 [`normalize_path`] 归一化。
pub async fn scan_fd_files(save_dir: &Path) -> Vec<(PathBuf, Url, u64, u64)> {
    let mut found = Vec::new();
    let Ok(mut dir) = tokio::fs::read_dir(save_dir).await else {
        return found;
    };
    while let Ok(Some(entry)) = dir.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("fd") {
            continue;
        }
        let Ok(record) = Record::load(&path).await else {
            continue;
        };
        found.push((
            normalize_path(&path),
            record.url.clone(),
            record.downloaded(),
            record.size,
        ));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_down_api::fast_down::Proxy;
    use std::{net::TcpListener, sync::atomic::AtomicBool, time::Instant};

    struct Harness {
        runtime: tokio::runtime::Runtime,
        app: App,
        rx: fast_down_api::QueueRx<u64>,
        _dir: PathBuf,
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fd_gui_core_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A listener that accepts and holds connections open so the download stays in
    /// the prefetch phase until cancelled.
    fn stalled_server() -> (std::net::SocketAddr, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => held.push(stream),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            drop(held);
        });
        (addr, stop)
    }

    fn harness(tag: &str) -> Harness {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = temp_dir(tag);
        let (app, rx) = runtime.block_on(async {
            let db = Database::new_at(dir.join("settings.toml"), dir.join("tasks.toml")).await;
            let (queue, rx, tx) = make_queue(1);
            let app = App::new(db, queue, tx, tokio::runtime::Handle::current(), 1);
            (app, rx)
        });
        Harness {
            runtime,
            app,
            rx,
            _dir: dir,
        }
    }

    fn download_config(save_dir: PathBuf) -> DownloadConfig {
        DownloadConfig {
            save_dir,
            proxy: Proxy::No,
            threads: 1,
            ..DownloadConfig::default()
        }
    }

    async fn drain_until_terminal(
        app: &App,
        tasks: &mut BTreeMap<u64, LiveTask>,
        rx: &fast_down_api::QueueRx<u64>,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Ok(event) = rx.try_recv() {
                let terminal = matches!(
                    &event,
                    QueueEvent::Cancelled(_) | QueueEvent::Task(_, Event::Terminated(_))
                );
                apply_event(app, tasks, event);
                if terminal {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "task did not report a terminal event in time"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_until(mut cond: impl FnMut() -> bool, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn remove_task_waits_for_run_end_before_removing_manifest_and_fd() {
        let Harness {
            runtime,
            app,
            rx,
            _dir,
        } = harness("remove");
        let (addr, stop) = stalled_server();
        let url = Url::parse(&format!("http://{addr}/slow.bin")).unwrap();
        let config = download_config(_dir.join("downloads"));
        std::fs::create_dir_all(&config.save_dir).unwrap();

        runtime.block_on(async {
            let mut tasks = BTreeMap::new();
            let id = app.add_task(url, &config, &mut tasks);

            // Simulate a run that has already announced its `.fd` path.
            let fd = config.save_dir.join("slow.fd");
            let part = fd.with_extension("part");
            std::fs::write(&fd, b"state").unwrap();
            std::fs::write(&part, b"data").unwrap();
            app.db
                .set_running(id, fd.clone(), config.save_dir.join("slow.bin"));

            app.remove_task(id, &mut tasks);
            assert!(
                !tasks.contains_key(&id),
                "view entry is removed immediately"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                app.db.task_record(id).is_some(),
                "manifest entry must stay until the old run has ended"
            );
            assert!(
                fd.exists() && part.exists(),
                "progress files still belong to the cancelling run"
            );

            drain_until_terminal(&app, &mut tasks, &rx).await;
            wait_until(
                || app.db.task_record(id).is_none() && !fd.exists() && !part.exists(),
                "manifest removal and progress cleanup",
            )
            .await;
            assert!(!app.is_removing(id), "removal bookkeeping is cleared");
            assert!(!app.active.lock().contains(&id), "no active ghost remains");
        });
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn redownload_stops_the_old_run_before_resetting_and_cleaning() {
        let Harness {
            runtime,
            app,
            rx,
            _dir,
        } = harness("redownload");
        let (addr, stop) = stalled_server();
        let url = Url::parse(&format!("http://{addr}/slow.bin")).unwrap();
        let config = download_config(_dir.join("downloads"));
        std::fs::create_dir_all(&config.save_dir).unwrap();

        runtime.block_on(async {
            let mut tasks = BTreeMap::new();
            let id = app.add_task(url, &config, &mut tasks);
            let fd = config.save_dir.join("slow.fd");
            let part = fd.with_extension("part");
            std::fs::write(&fd, b"state").unwrap();
            std::fs::write(&part, b"data").unwrap();
            app.db
                .set_running(id, fd.clone(), config.save_dir.join("slow.bin"));

            app.redownload(id, &mut tasks);
            tokio::time::sleep(Duration::from_millis(100)).await;
            let record = app
                .db
                .task_record(id)
                .expect("manifest entry stays while old run ends");
            assert_eq!(record.fd_path.as_deref(), Some(fd.as_path()));
            assert!(
                fd.exists() && part.exists(),
                "old progress files must not be deleted before the old run ends"
            );
            assert!(
                !app.queue.lock().cancel(&u64::MAX),
                "sanity: queue is still usable"
            );

            drain_until_terminal(&app, &mut tasks, &rx).await;
            wait_until(
                || {
                    let record = app.db.task_record(id);
                    !fd.exists()
                        && !part.exists()
                        && record
                            .as_ref()
                            .is_some_and(|r| r.fd_path.is_none() && r.status == TaskStatus::Pending)
                        && app.active.lock().contains(&id)
                },
                "old artifact cleanup and requeued run",
            )
            .await;
        });
        stop.store(true, Ordering::Relaxed);
    }
}

use actix::prelude::*;
use auto_launch::AutoLaunch;
use parking_lot::Mutex as ParkingMutex;
use slint::{ComponentHandle, SharedString, Weak};
use std::{rc::Rc, sync::Arc, time::Duration};
use crate::{
    UiDownloadConfig, UiEntryData, UiGeneralConfig, UiStatus, MainWindow,
    core::{
        settings::{SettingsActor, SetDownloadConfig, SetGeneralConfig, FlushSettings},
        tasks::{self, TaskActor, InitEntry, NextGid, GetEntry, FlushTasks},
        download::{DownloadEvent, DownloadManager, CancelDownload, CancelAll, SetConcurrency, StartDownload},
    },
    store::{DownloadConfig, EntryData, GeneralConfig, Status},
    utils::LogErr,
};
use slint::{Model, ModelRc, VecModel};

#[derive(Clone)]
pub struct UiBridge {
    ui: Weak<MainWindow>,
    pub last_ui_dc: Arc<ParkingMutex<UiDownloadConfig>>,
    pub last_ui_gc: Arc<ParkingMutex<UiGeneralConfig>>,
}

impl UiBridge {
    pub fn new(ui: &MainWindow) -> Self {
        Self {
            ui: ui.as_weak(),
            last_ui_dc: Arc::new(ParkingMutex::new(Default::default())),
            last_ui_gc: Arc::new(ParkingMutex::new(Default::default())),
        }
    }

    pub fn wakeup(&self) {
        let _ = self.ui.upgrade_in_event_loop(|ui| {
            let _ = ui.show().log_err("显示窗口出错");
            let window = ui.window();
            let _ = window.show().log_err("显示窗口出错");
            window.set_minimized(false);
        });
    }

    pub fn push_entry(&self, gid: i32, entry: &EntryData) {
        let file_name = entry.file_name.clone();
        let file_path = entry.file_path.to_string_lossy().to_string();
        let file_size = entry.file_size;
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let ui_entry = crate::UiEntryData {
                gid,
                filename: file_name.into(),
                path: file_path.into(),
                status: crate::UiStatus::Paused,
                speed: Default::default(),
                avg_speed: Default::default(),
                time: Default::default(),
                remaining_time: Default::default(),
                downloaded: Default::default(),
                total: crate::fmt::format_size(file_size as f64).into(),
                percentage: Default::default(),
                remaining_size: Default::default(),
                error: Default::default(),
                progress: Default::default(),
            };
            let model = ui.get_all_list();
            let count = model.row_count();
            let mut entries = Vec::with_capacity(count + 1);
            for i in 0..count {
                if let Some(data) = model.row_data(i) {
                    entries.push(data);
                }
            }
            entries.push(ui_entry);
            ui.set_all_list(ModelRc::new(Rc::new(VecModel::from(entries))));
        });
    }

    pub fn update_row<F>(&self, gid: i32, mutator: F)
    where
        F: FnOnce(&mut UiEntryData) + Send + 'static,
    {
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let model = ui.get_all_list();
            for i in 0..model.row_count() {
                let mut data = model.row_data(i).unwrap_or_default();
                if data.gid == gid {
                    mutator(&mut data);
                    model.set_row_data(i, data);
                    break;
                }
            }
        });
    }

    pub fn remove_entry(&self, gid: i32) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let model = ui.get_all_list();
            let count = model.row_count();
            let mut entries = Vec::with_capacity(count.saturating_sub(1));
            for i in 0..count {
                if let Some(data) = model.row_data(i)
                    && data.gid != gid
                {
                    entries.push(data);
                }
            }
            ui.set_all_list(ModelRc::new(Rc::new(VecModel::from(entries))));
        });
    }

    pub fn set_configs(&self, dc: UiDownloadConfig, gc: UiGeneralConfig) {
        *self.last_ui_dc.lock() = dc.clone();
        *self.last_ui_gc.lock() = gc.clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            ui.set_download_config(dc);
            ui.set_general_config(gc);
        });
    }

    pub fn set_admin(&self, is_admin: bool) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            ui.set_admin(is_admin);
        });
    }

    pub fn set_version(&self, version: &str) {
        let version = version.to_owned();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            ui.set_version(version.into());
        });
    }
}

pub struct ShowWakeup;
impl Message for ShowWakeup {
    type Result = ();
}

pub struct Exit;
impl Message for Exit {
    type Result = ();
}

pub struct ConfigChange {
    pub download_config: UiDownloadConfig,
    pub general_config: UiGeneralConfig,
}
impl Message for ConfigChange {
    type Result = ();
}

pub struct AddTask {
    pub url: url::Url,
    pub config: UiDownloadConfig,
}
impl Message for AddTask {
    type Result = ();
}

pub struct StartAll(pub Vec<i32>);
impl Message for StartAll {
    type Result = ();
}

pub struct StartEntry(pub i32);
impl Message for StartEntry {
    type Result = ();
}

pub struct PauseEntry(pub i32);
impl Message for PauseEntry {
    type Result = ();
}

pub struct PauseAll;
impl Message for PauseAll {
    type Result = ();
}

pub struct RemoveEntry(pub i32);
impl Message for RemoveEntry {
    type Result = ();
}

pub struct RemoveAll(pub Vec<i32>);
impl Message for RemoveAll {
    type Result = ();
}

pub struct AppSupervisor {
    pub settings: Addr<SettingsActor>,
    pub tasks: Addr<TaskActor>,
    pub downloader: Addr<DownloadManager>,
    pub ui: UiBridge,
    pub auto: Option<Arc<AutoLaunch>>,
}

fn make_handler(
    tasks: Addr<TaskActor>,
    _downloader: Addr<DownloadManager>,
    ui: UiBridge,
    gid: i32,
) -> impl FnMut(DownloadEvent) + Send + Sync + 'static {
    let mut file_size = 0u64;
    move |event| match event {
        DownloadEvent::Info(info) => {
            file_size = info.file_size;
            let entry = *info.clone();
            tasks.do_send(tasks::InitEntry(gid, entry));
            let name = info.file_name.clone();
            let path = info.file_path.clone();
            let size = info.file_size;
            ui.update_row(gid, move |data| {
                data.status = UiStatus::Paused;
                data.filename = name.into();
                data.path = path.to_string_lossy().as_ref().into();
                data.total = crate::fmt::format_size(size as f64).into();
            });
        }
        DownloadEvent::Progress(p) => {
            tasks.do_send(tasks::UpdateEntry(gid, p.progress.clone(), p.elapsed));
            let downloaded = p.downloaded.clone();
            let speed = p.speed.clone();
            let avg_speed = p.avg_speed.clone();
            let percentage = p.percentage.clone();
            let remaining_time = p.remaining_time.clone();
            let remaining_size = p.remaining_size.clone();
            let time = p.time.clone();
            let total_f = file_size as f32;
            let progress_ranges = p.progress.clone();
            ui.update_row(gid, move |data| {
                data.downloaded = downloaded;
                data.speed = speed;
                data.avg_speed = avg_speed;
                data.percentage = percentage;
                data.remaining_time = remaining_time;
                data.remaining_size = remaining_size;
                data.time = time;
                if total_f > 0. {
                    data.progress = Rc::new(slint::VecModel::from_iter(
                        progress_ranges.iter().map(|r| crate::UiProgress {
                            start: r.start as f32 / total_f,
                            width: (r.end - r.start) as f32 / total_f,
                        }),
                    ))
                    .into();
                }
            });
        }
        DownloadEvent::Flushing => {
            ui.update_row(gid, move |data| {
                data.error = "文件内容已可用，请勿关机，等待落盘中".into();
            });
        }
        DownloadEvent::FlushError(e) => {
            ui.update_row(gid, move |data| {
                data.status = UiStatus::Error;
                data.error = e;
            });
        }
        DownloadEvent::End { is_cancelled } => {
            let db_status = if is_cancelled {
                Status::Paused
            } else {
                Status::Completed
            };
            let ui_st = if is_cancelled {
                UiStatus::Paused
            } else {
                UiStatus::Completed
            };
            tasks.do_send(tasks::UpdateStatus(gid, db_status));
            ui.update_row(gid, move |data| {
                data.status = ui_st;
                data.error = SharedString::default();
            });
        }
    }
}

impl Actor for AppSupervisor {
    type Context = Context<Self>;
}

impl Handler<ShowWakeup> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, _msg: ShowWakeup, _ctx: &mut Self::Context) {
        self.ui.wakeup();
    }
}

impl Handler<ConfigChange> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: ConfigChange, _ctx: &mut Self::Context) {
        let dc = DownloadConfig::from(&msg.download_config);
        let gc = GeneralConfig::from(&msg.general_config);
        self.downloader.do_send(SetConcurrency(gc.max_concurrency));
        self.settings.do_send(SetDownloadConfig(dc));
        self.settings.do_send(SetGeneralConfig(gc.clone()));
        if let Some(auto) = &self.auto {
            if gc.auto_start {
                let _ = auto.enable().log_err("启用开机自启失败");
            } else {
                let _ = auto.disable().log_err("禁用开机自启失败");
            }
        }
        self.ui.set_configs(msg.download_config, msg.general_config);
    }
}

impl Handler<AddTask> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: AddTask, _ctx: &mut Self::Context) {
        let tasks = self.tasks.clone();
        let downloader = self.downloader.clone();
        let ui = self.ui.clone();
        let url = msg.url;
        let config = DownloadConfig::from(&msg.config);
        tokio::spawn(async move {
            let gid = tasks.send(NextGid).await.unwrap_or(0);
            let entry = EntryData {
                file_name: url.to_string(),
                file_path: Default::default(),
                file_size: 0,
                file_id: String::new(),
                progress: Vec::new(),
                elapsed: Duration::ZERO,
                url: url.clone(),
                config: config.clone(),
                status: Status::Paused,
            };
            tasks.do_send(InitEntry(gid, entry.clone()));
            ui.push_entry(gid, &entry);
            let handler = make_handler(tasks, downloader.clone(), ui, gid);
            downloader.do_send(StartDownload {
                gid,
                url,
                config,
                existing_entry: None,
                on_event: Box::new(handler),
            });
        });
    }
}

impl Handler<StartAll> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: StartAll, _ctx: &mut Self::Context) {
        let tasks = self.tasks.clone();
        let downloader = self.downloader.clone();
        let ui = self.ui.clone();
        tokio::spawn(async move {
            for gid in msg.0 {
                if let Ok(Some(db_entry)) = tasks.send(GetEntry(gid)).await {
                    if db_entry.status == Status::Completed { continue; }
                    let handler = make_handler(tasks.clone(), downloader.clone(), ui.clone(), gid);
                    downloader.do_send(StartDownload {
                        gid,
                        url: db_entry.url.clone(),
                        config: db_entry.config.clone(),
                        existing_entry: Some(db_entry),
                        on_event: Box::new(handler),
                    });
                }
            }
        });
    }
}

impl Handler<StartEntry> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: StartEntry, _ctx: &mut Self::Context) {
        let tasks = self.tasks.clone();
        let downloader = self.downloader.clone();
        let ui = self.ui.clone();
        let gid = msg.0;
        tokio::spawn(async move {
            if let Ok(Some(db_entry)) = tasks.send(GetEntry(gid)).await {
                    let handler = make_handler(tasks, downloader.clone(), ui, gid);
                    downloader.do_send(StartDownload {
                        gid,
                        url: db_entry.url.clone(),
                        config: db_entry.config.clone(),
                        existing_entry: Some(db_entry),
                        on_event: Box::new(handler),
                    });
            }
        });
    }
}

impl Handler<PauseEntry> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: PauseEntry, _ctx: &mut Self::Context) {
        self.downloader.do_send(CancelDownload(msg.0));
    }
}

impl Handler<PauseAll> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, _msg: PauseAll, _ctx: &mut Self::Context) {
        self.downloader.do_send(CancelAll);
    }
}

impl Handler<RemoveEntry> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: RemoveEntry, _ctx: &mut Self::Context) {
        self.downloader.do_send(CancelDownload(msg.0));
        self.tasks.do_send(tasks::RemoveEntry(msg.0));
        self.ui.remove_entry(msg.0);
    }
}

impl Handler<RemoveAll> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, msg: RemoveAll, _ctx: &mut Self::Context) {
        for gid in &msg.0 {
            self.downloader.do_send(CancelDownload(*gid));
            self.tasks.do_send(tasks::RemoveEntry(*gid));
            self.ui.remove_entry(*gid);
        }
    }
}

impl Handler<Exit> for AppSupervisor {
    type Result = ();
    fn handle(&mut self, _msg: Exit, _ctx: &mut Self::Context) {
        let downloader = self.downloader.clone();
        let settings = self.settings.clone();
        let tasks = self.tasks.clone();
        downloader.do_send(CancelAll);
        tokio::spawn(async move {
            let _ = settings.send(FlushSettings).await.log_err("设置保存失败");
            let _ = tasks.send(FlushTasks).await.log_err("任务列表保存失败");
            std::process::exit(0);
        });
    }
}

use crate::{
    core::{DownloadEvent, TaskSet, apply_progress_diff},
    fmt::format_size,
    store::{self, SettingsStore, TaskStore},
    ui::{self, DownloadConfig, EntryData, GeneralConfig, MainWindow, Status},
    utils::LogErr,
};
use auto_launch::AutoLaunch;
use crossfire::MTx;
use slint::{ComponentHandle, Model, ModelExt, ModelRc, SharedString, VecModel, Weak};
use std::{process::exit, rc::Rc, sync::Arc};

enum Action {}

pub struct AppInner {
    settings: SettingsStore,
    tasks: TaskStore,
    queue: TaskSet<i32>,
    ui: Weak<MainWindow>,
    tx: MTx<crossfire::mpsc::List<Action>>,
}
pub type App = Arc<AppInner>;

impl AppInner {
    pub fn new(
        list_model: Rc<VecModel<EntryData>>,
        settings: SettingsStore,
        tasks: TaskStore,
        queue: TaskSet<i32>,
        ui: &MainWindow,
    ) -> App {
        setup_ui_lists(ui, list_model);

        let (tx, rx) = crossfire::mpsc::unbounded_async();
        let inner = Arc::new(Self {
            settings,
            tasks,
            queue,
            ui: ui.as_weak(),
            tx,
        });

        let inner_clone = inner.clone();
        slint::spawn_local(async move {
            while let Ok(e) = rx.recv().await {
                match e {}
            }
        });

        inner
    }

    pub fn update_ui_row<F>(&self, gid: i32, mutator: F)
    where
        F: FnOnce(usize, &mut EntryData) + Send + 'static,
    {
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let list_model = ui.get_all_list();
            for (row, mut data) in list_model.iter().enumerate() {
                if data.gid == gid {
                    mutator(row, &mut data);
                    list_model.set_row_data(row, data);
                    break;
                }
            }
        });
    }

    /// 创建下载过程中的事件处理器
    pub fn create_download_handler(
        &self,
        gid: i32,
    ) -> impl FnMut(DownloadEvent) + Send + Sync + 'static {
        let app = self.clone();
        let mut file_size = 0;
        move |event| match event {
            DownloadEvent::Info(info) => {
                file_size = info.file_size;
                let _ = app
                    .tasks
                    .init_entry(gid, *info.clone())
                    .log_err("数据库插入条目失败");
                app.update_ui_row(gid, move |_, data| {
                    data.status = ui::Status::Running;
                    data.filename = info.file_name.into();
                    data.path = info.file_path.to_string_lossy().as_ref().into();
                    data.total = format_size(info.file_size as f64).into();
                });
            }
            DownloadEvent::Progress(p) => {
                app.tasks.update_entry(gid, p.progress.clone(), p.elapsed);
                app.update_ui_row(gid, move |_, data| {
                    data.downloaded = p.downloaded;
                    data.speed = p.speed;
                    data.avg_speed = p.avg_speed;
                    data.percentage = p.percentage;
                    data.remaining_time = p.remaining_time;
                    data.remaining_size = p.remaining_size;
                    data.time = p.time;
                    if file_size > 0 {
                        data.progress = apply_progress_diff(&data.progress, &p.progress, file_size);
                    }
                });
            }
            DownloadEvent::Flushing => {
                app.update_ui_row(gid, move |_, data| {
                    data.error = "文件内容已可用，但请勿关机，等待落盘中".into();
                });
            }
            DownloadEvent::FlushError(e) => {
                app.update_ui_row(gid, move |_, data| {
                    data.status = ui::Status::Error;
                    data.error = e;
                });
            }
            DownloadEvent::End { is_cancelled } => {
                let db_status = if is_cancelled {
                    store::Status::Paused
                } else {
                    store::Status::Completed
                };
                let ui_status = if is_cancelled {
                    ui::Status::Paused
                } else {
                    ui::Status::Completed
                };
                app.tasks.update_status(gid, db_status);
                app.update_ui_row(gid, move |_, data| {
                    data.status = ui_status;
                    data.error = SharedString::default();
                });
            }
        }
    }

    pub fn set_config(
        &self,
        download_config: DownloadConfig,
        general_config: GeneralConfig,
        auto: Option<&AutoLaunch>,
    ) {
        self.queue
            .set_concurrency(general_config.max_concurrency as usize);
        self.settings.set_download_config(&download_config);
        self.settings.set_general_config(&general_config);
        if let Some(auto) = auto {
            if general_config.auto_start {
                let _ = auto.enable().log_err("启用开机自启失败");
            } else {
                let _ = auto.disable().log_err("禁用开机自启失败");
            }
        }
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            ui.set_download_config(download_config);
            ui.set_general_config(general_config);
        });
    }

    pub fn exit(self: Arc<Self>) {
        let app = self.clone();
        app.queue.cancel_all();
        tokio::spawn(async move {
            app.queue.join().await;
            let _ = app.settings.flush().await.log_err("设置保存失败");
            let _ = app.tasks.flush().await.log_err("任务列表保存失败");
            exit(0);
        });
    }
}

/// 设置 UI 列表的各种过滤视图
fn setup_ui_lists(ui: &MainWindow, list_model: Rc<VecModel<EntryData>>) {
    ui.set_all_list(ModelRc::new(
        list_model.clone().sort_by(|a, b| b.gid.cmp(&a.gid)),
    ));
    let filter_view = |status: Status| {
        ModelRc::new(
            list_model
                .clone()
                .filter(move |e| e.status == status)
                .sort_by(|a, b| b.gid.cmp(&a.gid)),
        )
    };
    ui.set_running_list(filter_view(Status::Running));
    ui.set_waiting_list(filter_view(Status::Waiting));
    ui.set_paused_list(filter_view(Status::Paused));
    ui.set_completed_list(filter_view(Status::Completed));
    ui.set_error_list(filter_view(Status::Error));
}

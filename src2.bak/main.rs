#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use actix::prelude::*;
use fast_down_gui::{
    MainWindow, Logic, LOG_DIR, UiStatus, UiEntryData,
    addons::{CHROME_EXT_IDS, FIREFOX_EXT_ID, auto_register, handle_browser_request},
    core::{
        AppSupervisor, DownloadManager, UiBridge,
        SettingsActor, GetDownloadConfig, GetGeneralConfig,
        TaskActor, GetAllEntries, GetEntry, InitEntry,
        AddTask, ConfigChange, Exit, RemoveAll, RemoveEntry, StartAll, StartEntry, PauseAll, PauseEntry,
    },
    dialog::show_task_dialog,
    ipc::check_ipc_and_wake,
    os::{attach_console, get_auto_start, is_admin, setup_tray, try_restart_as_admin},
    store::{EntryData, SettingsData, Status, TaskData},
    utils::{LogErr, init_tracing},
};
use rfd::FileDialog;
use slint::{ComponentHandle, Model, ModelExt, ModelRc, ToSharedString, VecModel};
use std::{rc::Rc, sync::Arc};
use tracing::info;
use url::Url;

#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[actix::main]
async fn main() -> eyre::Result<()> {
    eyre::install()?;

    let args: Vec<_> = std::env::args().collect();
    if args
        .iter()
        .any(|arg| arg.contains(FIREFOX_EXT_ID) || CHROME_EXT_IDS.iter().any(|id| arg.contains(id)))
    {
        return handle_browser_request().await;
    }
    attach_console();
    let _guard = init_tracing()?;

    let _ = check_ipc_and_wake().await.log_err("检查 ipc 通道错误");
    let _ = auto_register().log_err("写入浏览器扩展通信配置失败");

    let settings_data: SettingsData = {
        let content = std::fs::read(&*fast_down_gui::SETTINGS_PATH).unwrap_or_default();
        toml::from_slice(&content).unwrap_or_default()
    };
    let task_data: TaskData = {
        let content = std::fs::read(&*fast_down_gui::TASKS_PATH).unwrap_or_default();
        toml::from_slice(&content).unwrap_or_default()
    };

    let run_as_admin = settings_data.general_config.run_as_admin;
    let _ = try_restart_as_admin(run_as_admin).log_err("以管理员身份重启失败");

    let actor_arbiter = Arbiter::new();
    let arbiter_handle = actor_arbiter.handle();

    let settings_addr = SettingsActor::start_in_arbiter(&arbiter_handle, |_| SettingsActor { data: settings_data });
    let task_addr = TaskActor::start_in_arbiter(&arbiter_handle, |_| TaskActor { data: task_data });
    let download_addr = DownloadManager::start_in_arbiter(&arbiter_handle, |_| DownloadManager::new(2));

    let ui = MainWindow::new()?;
    let ui_bridge = UiBridge::new(&ui);

    let entries: Vec<(i32, EntryData)> = task_addr.send(GetAllEntries).await.unwrap_or_default();
    let list_model = Rc::new(VecModel::from_iter(
        entries.iter().map(|(gid, e)| e.to_ui_entry_data(*gid)),
    ));

    let auto = get_auto_start()
        .log_err("初始化开机自启错误")
        .ok()
        .map(Arc::new);

    let app_addr = AppSupervisor::start_in_arbiter(&arbiter_handle, {
        let settings_addr = settings_addr.clone();
        let task_addr = task_addr.clone();
        let download_addr = download_addr.clone();
        let ui_bridge = ui_bridge.clone();
        move |_| AppSupervisor {
            settings: settings_addr,
            tasks: task_addr,
            downloader: download_addr,
            ui: ui_bridge,
            auto,
        }
    });

    let _tray = setup_tray(app_addr.clone(), &ui).log_err("初始化托盘错误");

    setup_ui_lists(&ui, list_model.clone());
    let dc = settings_addr.send(GetDownloadConfig).await.unwrap_or_default();
    let gc = settings_addr.send(GetGeneralConfig).await.unwrap_or_default();
    let ui_dc = dc.to_ui_download_config();
    let ui_gc = gc.to_ui_general_config();
    ui_bridge.set_configs(ui_dc, ui_gc);
    ui_bridge.set_version(VERSION);
    ui_bridge.set_admin(is_admin());

    ui.global::<Logic>().on_exit({
        let app = app_addr.clone();
        move || app.do_send(Exit)
    });

    ui.on_browse_folder({
        let ui = ui.as_weak();
        move || {
            let ui = ui.clone();
            std::thread::spawn(move || {
                if let Some(folder) = FileDialog::new().pick_folder() {
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        ui.invoke_set_save_dir(folder.to_string_lossy().to_shared_string());
                    });
                }
            });
        }
    });

    ui.global::<Logic>().on_config_change({
        let app = app_addr.clone();
        move |download_config, general_config| {
            info!(?download_config, ?general_config, "配置已更新");
            app.do_send(ConfigChange { download_config, general_config });
        }
    });

    ui.global::<Logic>().on_start_all({
        let app = app_addr.clone();
        move |list| {
            let gids: Vec<i32> = list.iter().map(|e| e.gid).collect();
            app.do_send(StartAll(gids));
        }
    });

    ui.global::<Logic>().on_start_entry({
        let app = app_addr.clone();
        move |gid| app.do_send(StartEntry(gid))
    });

    ui.global::<Logic>().on_pause_all({
        let app = app_addr.clone();
        move |_list| app.do_send(PauseAll)
    });

    ui.global::<Logic>().on_pause_entry({
        let app = app_addr.clone();
        move |gid| app.do_send(PauseEntry(gid))
    });

    ui.global::<Logic>().on_remove_all({
        let app = app_addr.clone();
        let list_model = list_model.clone();
        move |list| {
            let gids: Vec<i32> = list.iter().map(|e| e.gid).collect();
            let mut kept = Vec::new();
            for item in list_model.iter() {
                if !gids.contains(&item.gid) {
                    kept.push(item);
                }
            }
            let count = list_model.row_count();
            for i in (0..count).rev() {
                list_model.remove(i);
            }
            for item in kept {
                list_model.push(item);
            }
            app.do_send(RemoveAll(gids));
        }
    });

    ui.global::<Logic>().on_remove_entry({
        let app = app_addr.clone();
        move |gid| app.do_send(RemoveEntry(gid))
    });

    ui.global::<Logic>().on_add_task({
        let app = app_addr.clone();
        let ui_bridge = ui_bridge.clone();
        move || {
            let app = app.clone();
            let ui_bridge = ui_bridge.clone();
            let dc = ui_bridge.last_ui_dc.lock().clone();
            let url = arboard::Clipboard::new()
                .ok()
                .and_then(|mut c| c.get_text().ok())
                .filter(|s| Url::parse(s).is_ok_and(|u| matches!(u.scheme(), "http" | "https")))
                .unwrap_or_default();
            let _ = show_task_dialog(
                url.into(),
                fast_down_gui::DialogType::AddTask,
                dc,
                false,
                move |urls, config, _| {
                    for url in urls.lines().filter_map(|s| {
                        Url::parse(s).ok().filter(|u| matches!(u.scheme(), "http" | "https"))
                    }) {
                        app.do_send(AddTask { url, config: config.clone() });
                    }
                },
            ).log_err("添加任务对话框启动失败");
        }
    });

    ui.global::<Logic>().on_open_file(|path| {
        let _ = open::that(path).log_err("打开文件失败");
    });

    ui.global::<Logic>().on_locate_file(|path| {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
        #[cfg(not(target_os = "macos"))]
        showfile::show_path_in_file_manager(path);
    });

    ui.global::<Logic>().on_detail_entry({
        let task_addr = task_addr.clone();
        move |gid| {
            let task = task_addr.clone();
            tokio::spawn(async move {
                if let Ok(Some(entry)) = task.send(GetEntry(gid)).await {
                    let dc = entry.config.to_ui_download_config();
                    let url = entry.url.to_shared_string();
                    let task_entry = entry.clone();
                    let task_c = task.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let _ = show_task_dialog(
                            url,
                            fast_down_gui::DialogType::EditTask,
                            dc,
                            false,
                            move |urls, config, _| {
                                let mut valid_urls = urls.lines().filter_map(|s| {
                                    Url::parse(s).ok().filter(|u| matches!(u.scheme(), "http" | "https"))
                                });
                                if let Some(url) = valid_urls.next() {
                                    let mut new_entry = task_entry.clone();
                                    new_entry.url = url;
                                    new_entry.config = (&config).into();
                                    task_c.do_send(InitEntry(gid, new_entry));
                                }
                            },
                        ).log_err("编辑任务对话框启动失败");
                    });
                }
            });
        }
    });

    ui.global::<Logic>().on_view_log(|| {
        let _ = open::that(LOG_DIR.as_os_str()).log_err("打开日志文件夹失败");
    });

    #[allow(clippy::let_underscore_future)]
    let _ = slint::spawn_local({
        let task_addr = task_addr.clone();
        let settings_addr = settings_addr.clone();
        let app_addr = app_addr.clone();
        async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let entries = task_addr.send(GetAllEntries).await.unwrap_or_default();
                if entries.iter().all(|(_, e)| matches!(e.status, Status::Completed | Status::Error)) {
                    let gc = settings_addr.send(GetGeneralConfig).await.unwrap_or_default();
                    if gc.exit_after_download {
                        app_addr.do_send(Exit);
                        break;
                    }
                }
            }
        }
    }).log_err("无法检测程序下载状态")?;

    let is_hidden = args.iter().any(|s| s == "--hidden");
    if !is_hidden {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}

fn setup_ui_lists(ui: &MainWindow, list_model: Rc<VecModel<UiEntryData>>) {
    ui.set_all_list(ModelRc::new(
        list_model.clone().sort_by(|a, b| b.gid.cmp(&a.gid)),
    ));
    let filter_view = |status: UiStatus| {
        ModelRc::new(
            list_model
                .clone()
                .filter(move |e| e.status == status)
                .sort_by(|a, b| b.gid.cmp(&a.gid)),
        )
    };
    ui.set_running_list(filter_view(UiStatus::Running));
    ui.set_waiting_list(filter_view(UiStatus::Waiting));
    ui.set_paused_list(filter_view(UiStatus::Paused));
    ui.set_completed_list(filter_view(UiStatus::Completed));
    ui.set_error_list(filter_view(UiStatus::Error));
}

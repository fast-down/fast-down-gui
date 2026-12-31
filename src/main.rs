#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use fast_down_gui::{
    addons::{CHROME_EXT_IDS, FIREFOX_EXT_ID, auto_register, handle_browser_request},
    core::{App, LiveTask, make_queue, normalize_path, scan_fd_files},
    gui::{GuiApp, SharedState, appearance_from_index, handle_ipc, main_options},
    ipc::{check_ipc_and_wake, init_ipc},
    os::{attach_console, get_auto_start, is_admin, try_restart_as_admin},
    persist::{DB_DIR, Database, TaskStatus},
    utils::LogErr,
};
use file_alloc::init_fast_alloc;
use parking_lot::Mutex;
use std::{collections::HashSet, sync::Arc};
use tracing::{info, level_filters::LevelFilter, warn};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, Registry, fmt, layer::SubscriberExt, util::SubscriberInitExt};

#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn init_tracing() -> WorkerGuard {
    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("fd")
        .filename_suffix("log")
        .max_log_files(3)
        .build(&*DB_DIR)
        .expect("无法初始化日志写入");
    let (non_blocking, _guard) = tracing_appender::non_blocking(file_appender);
    let file_layer = fmt::layer().with_writer(non_blocking).with_ansi(false);
    let std_layer = fmt::layer().pretty();
    Registry::default()
        .with(
            EnvFilter::builder()
                .with_default_directive(LevelFilter::INFO.into())
                .from_env_lossy(),
        )
        .with(std_layer)
        .with(file_layer)
        .init();
    _guard
}

fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;

    let args: Vec<_> = std::env::args().collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if args
        .iter()
        .any(|arg| arg.contains(FIREFOX_EXT_ID) || CHROME_EXT_IDS.iter().any(|id| arg.contains(id)))
    {
        return runtime.block_on(handle_browser_request());
    }
    attach_console();
    let _guard = init_tracing();

    let _ = runtime
        .block_on(check_ipc_and_wake())
        .log_err("检查 ipc 通道错误");
    let db = runtime.block_on(Database::new());
    let general = db.get_general_config();
    let _ = try_restart_as_admin(general.run_as_admin).log_err("以管理员身份重启失败");
    if general.register_browser {
        let _ = auto_register().log_err("写入浏览器扩展通信配置失败");
    }
    init_fast_alloc();
    let auto = get_auto_start().log_err("初始化开机自启错误").ok();
    if db.is_auto_start()
        && let Some(auto) = &auto
    {
        let _ = auto.enable().log_err("启用开机自启失败");
    }

    let (queue, rx, tx) = make_queue(general.max_concurrency);
    let app = App::new(
        db.clone(),
        queue,
        tx,
        runtime.handle().clone(),
        general.max_concurrency,
    );
    let shared = Arc::new(Mutex::new(SharedState::new()));

    // 清单对账：把 `tasks.toml` + 磁盘上的 `.fd` 还原成运行时任务表。
    runtime.block_on(reconcile(&app, &shared));

    // IPC：外部（浏览器扩展）请求添加下载或唤醒窗口。
    {
        let app = app.clone();
        let shared = shared.clone();
        let _ = runtime
            .block_on(async move { init_ipc(move |msg| handle_ipc(&app, &shared, msg)) })
            .log_err("初始化 ipc 通道错误");
    }

    let admin = is_admin();
    let icon = cpui::Bitmap::from_png(include_bytes!("../assets/icon.png")).ok();
    let appearance = appearance_from_index(i32::from(general.appearance));
    let is_hidden = args.iter().any(|s| s == "--hidden");
    let options = main_options(VERSION, admin, icon.as_ref(), !is_hidden).appearance(appearance);
    let gui = GuiApp::new(
        app,
        shared,
        runtime.handle().clone(),
        rx,
        auto,
        admin,
        VERSION,
        icon,
    );
    // 界面线程上的队列操作（添加/开始/暂停任务）内部会 tokio::spawn，必须在运行时上下文中执行。
    let _runtime_guard = runtime.enter();
    if let Err(err) = cpui::run(options, gui) {
        return Err(color_eyre::eyre::eyre!("CPUI 运行失败: {err}"));
    }
    info!("事件循环结束");
    Ok(())
}

/// 启动对账：以 `tasks.toml` 为准，并用磁盘上的 `.fd` 兜底收养未知任务。
///
/// 规则（与清单设计一致）：
/// - 有 `fd_path` 且 `.fd` 仍存在 → 可续传，状态置为暂停。
/// - 有 `fd_path` 但 `.fd` 不在 → 看最终文件是否落地：在则完成，否则当作待下载。
/// - 无 `fd_path` → 待下载。
async fn reconcile(app: &App, shared: &Arc<Mutex<SharedState>>) {
    let save_dir = app.db.get_download_config().save_dir.clone();
    let manifest = app.db.manifest_snapshot();

    // 1. 按清单还原。
    let resolved: Vec<(u64, TaskStatus)> = manifest
        .tasks
        .iter()
        .map(|record| {
            let mut status = record.status;
            let fd_exists = record.fd_path.as_ref().is_some_and(|p| p.exists());
            let final_exists = record.final_path.as_ref().is_some_and(|p| p.exists());
            if fd_exists {
                status = TaskStatus::Paused;
            } else if final_exists {
                status = TaskStatus::Completed;
            } else if status == TaskStatus::Running {
                // 上次运行中被强行结束且 `.fd` 已丢：当作待下载。
                status = TaskStatus::Pending;
            }
            (record.id, status)
        })
        .collect();

    let resolved_status: std::collections::BTreeMap<u64, TaskStatus> =
        resolved.iter().copied().collect();
    {
        let mut state = shared.lock();
        for record in &manifest.tasks {
            let status = resolved_status
                .get(&record.id)
                .copied()
                .unwrap_or(record.status);
            state.tasks.insert(
                record.id,
                LiveTask {
                    status,
                    ..LiveTask::from_manifest(record)
                },
            );
        }
    }
    for (id, status) in &resolved {
        app.db.set_status(*id, *status);
    }

    // 2. 用磁盘上的 `.fd` 收养清单里没有的任务（清单损坏时的兜底）。
    let known: HashSet<std::path::PathBuf> = manifest
        .tasks
        .iter()
        .filter_map(|t| t.fd_path.as_deref().map(normalize_path))
        .collect();
    for (fd_path, url, _progress, _size) in scan_fd_files(&save_dir).await {
        if known.contains(&fd_path) {
            continue;
        }
        let name = fd_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = app.db.add_task(url.clone(), app.db.get_download_config());
        app.db.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.fd_path = Some(fd_path.clone());
                task.status = TaskStatus::Paused;
            }
        });
        shared.lock().tasks.insert(
            id,
            LiveTask {
                id,
                url: url.to_string(),
                name,
                fd_path: Some(fd_path),
                status: TaskStatus::Paused,
                ..LiveTask::default()
            },
        );
        warn!(id, "从磁盘收养了一个清单外的 .fd 任务");
    }
}

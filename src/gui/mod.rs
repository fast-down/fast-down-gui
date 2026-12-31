//! CPUI 界面层：WinUI 3 风格的多窗口界面，以及后台到界面的桥接。
//!
//! 主窗口始终显示任务列表与侧栏筛选；新建/编辑任务、设置和运行日志各自在独立的
//! 非模态、可调整大小的普通窗口中打开，不会遮挡或阻断主窗口操作。后台 Tokio 任务
//! 通过 [`SharedState`] 与 CPUI 的 [`Waker`] 唤醒界面线程重绘。

mod theme;
mod widgets;

pub use self::theme::fluent_themes;
use self::theme::{acrylic_tint, app_themes, solid_pane};
use self::widgets::{
    card, footer_bar, nav_item, page_header, section_card, section_title, setting_card,
    status_badge,
};

use crate::core::{App, LiveTask, apply_event};
use crate::fmt::{format_size, format_time};
use crate::ipc::IpcMessage;
use crate::persist::{DB_DIR, DownloadConfig, TaskStatus};
use crate::ui::{DialogType, GeneralConfig};
use crate::utils::{LogErr, parse_header};
use auto_launch::AutoLaunch;
use cpui::{
    App as CpuiApp, AppControl, Appearance, Bitmap, FileDialog, IconName, Locale, Options, Rect,
    Sizing, Style, Theme, Ui, Waker, Window,
};
use fast_down_api::QueueRx;
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tracing::info;
use url::Url;

fn editor_window() -> Window {
    Window::named("task-editor")
}

fn settings_window() -> Window {
    Window::named("settings")
}

fn log_window() -> Window {
    Window::named("log")
}

/// 外部 IPC 请求弹窗时暂存在共享状态里的数据。
pub struct DialogRequest {
    pub dialog_type: DialogType,
    pub urls: String,
    pub config: crate::ui::DownloadConfig,
    pub show_bg_download: bool,
    pub edit_task_id: Option<u64>,
}

/// 界面线程与后台 Tokio 任务共享的状态。
#[derive(Default)]
pub struct SharedState {
    pub tasks: BTreeMap<u64, LiveTask>,
    pub waker: Option<Waker>,
    /// 请求显示并聚焦主窗口（IPC 唤醒 / 托盘点击）。
    pub focus_main: bool,
    /// 请求优雅退出（托盘 / 窗口关闭）。
    pub exit_requested: bool,
    /// 队列已空闲且开启“完成后退出”，等待界面确认窗口是否隐藏。
    pub exit_after_idle: bool,
    /// 外部请求要在新建任务窗口中打开的编辑器。
    pub pending_dialogs: Vec<DialogRequest>,
}

impl SharedState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 从任意线程唤醒 CPUI 事件循环，使其执行 `update` 并重绘窗口。
pub fn notify(shared: &Arc<Mutex<SharedState>>) {
    let waker = shared.lock().waker.clone();
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// 处理一条 IPC 消息：唤醒窗口，或按「下载前确认」设置启动外部下载。
pub fn handle_ipc(app: &App, shared: &Arc<Mutex<SharedState>>, message: IpcMessage) {
    match message {
        IpcMessage::WakeUp => {
            tracing::info!("收到唤醒信号");
            shared.lock().focus_main = true;
            notify(shared);
        }
        IpcMessage::Download(options) => {
            tracing::info!(
                scheme = options.url.scheme(),
                host = options.url.host_str().unwrap_or_default(),
                "收到外部下载请求"
            );
            let headers = options.headers.unwrap_or_default();
            handle_external_download(app, shared, options.url, &headers);
        }
    }
}

/// 外部调用添加下载：按设置决定是否打开确认编辑窗口；`headers` 是浏览器传来的原始请求头文本。
pub fn handle_external_download(
    app: &App,
    shared: &Arc<Mutex<SharedState>>,
    url: Url,
    headers: &str,
) {
    let mut config = app.db.get_ui_download_config();
    if !headers.is_empty() {
        let skip_headers = app.db.inner.general_config.lock().skip_headers.clone();
        config.headers = parse_header(headers)
            .filter(|(k, _)| !skip_headers.contains(&k.to_lowercase()))
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    if app.db.is_ask_before_download() {
        shared.lock().pending_dialogs.push(DialogRequest {
            dialog_type: DialogType::AddTask,
            urls: url.to_string(),
            config,
            show_bg_download: true,
            edit_task_id: None,
        });
    } else {
        let persist_config = DownloadConfig::from(&config);
        {
            let mut state = shared.lock();
            push_urls(app, &mut state.tasks, url.as_str(), &persist_config);
        }
    }
    notify(shared);
}

/// 把一段文本里的每一行当成一个 URL 加入队列。
pub fn push_urls(
    app: &App,
    tasks: &mut BTreeMap<u64, LiveTask>,
    text: &str,
    config: &DownloadConfig,
) {
    let mut added = 0usize;
    for line in text.lines() {
        let Ok(url) = Url::parse(line.trim()) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        app.add_task(url, config, tasks);
        added += 1;
    }
    info!(added, "已加入任务");
}

pub fn appearance_from_index(index: i32) -> Appearance {
    match index {
        1 => Appearance::Light,
        2 => Appearance::Dark,
        _ => Appearance::System,
    }
}

pub fn window_title(version: &str, admin: bool) -> String {
    if admin {
        format!("fast-down v{version} (管理员)")
    } else {
        format!("fast-down v{version}")
    }
}

/// 主窗口的创建选项（也用于托盘唤醒后重新打开）。
pub fn main_options(version: &str, admin: bool, icon: Option<&Bitmap>, visible: bool) -> Options {
    let (light, dark) = app_themes(true);
    let mut options = Options::new(window_title(version, admin))
        .size(1040, 720)
        .min_size(820, 580)
        .locale(Locale::zh_cn())
        .visible(visible)
        .app_id("top.s121.fd")
        .themes(light, dark);
    if crate::material::mica_supported() {
        options = options.decorations(false).transparent(true);
    }
    if let Some(icon) = icon {
        options = options.icon(icon.clone());
    }
    options
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    All,
    Running,
    Waiting,
    Paused,
    Completed,
    Error,
    Settings,
    Log,
    Pin,
    Exit,
}

struct TaskEditorState {
    dialog_type: DialogType,
    urls: String,
    config: crate::ui::DownloadConfig,
    show_bg_download: bool,
    edit_task_id: Option<u64>,
    error: Option<String>,
}

enum MainAction {
    Start(Vec<u64>),
    Pause(Vec<u64>),
    Remove(Vec<u64>),
    Redownload(u64),
    Edit(u64),
    OpenFile(String),
    LocateFile(String),
    Pin(bool),
    NewTask,
    Exit,
}

enum EditorOutcome {
    None,
    Cancel,
    Confirm {
        urls: String,
        config: Box<crate::ui::DownloadConfig>,
        bg_download: bool,
    },
}

#[derive(Default)]
struct SettingsOutcome {
    open_log: bool,
    close: bool,
}

#[derive(Default)]
struct LogOutcome {
    reload: bool,
    close: bool,
}

const START_MODES: [(i32, &str); 4] = [
    (0, "自动（按引擎判断）"),
    (1, "续传优先"),
    (2, "全新下载"),
    (3, "强制续传"),
];

const APPEARANCE_OPTIONS: [(i32, &str); 3] = [(0, "跟随系统"), (1, "浅色"), (2, "深色")];

const WRITE_METHODS: [(i32, &str); 2] = [(0, "内存映射文件 (推荐)"), (1, "标准写入 (兼容性好)")];

/// 主窗口与设置/任务/日志窗口共享的 CPUI 应用状态。
pub struct GuiApp {
    app: App,
    shared: Arc<Mutex<SharedState>>,
    handle: tokio::runtime::Handle,
    queue_rx: Option<QueueRx<u64>>,
    initialized: bool,
    tray: Option<tray_icon::TrayIcon>,
    auto: Option<AutoLaunch>,
    admin: bool,
    version: &'static str,
    icon: Option<Bitmap>,
    page: Page,
    selected: HashSet<u64>,
    pinned: bool,
    applied_download: crate::ui::DownloadConfig,
    applied_general: GeneralConfig,
    settings_download: crate::ui::DownloadConfig,
    settings_general: GeneralConfig,
    task_editor: Option<TaskEditorState>,
    log_text: String,
    log_loaded: bool,
    exit_started: bool,
    /// 下一个 `update` 中需要打开（若尚未打开）并聚焦的独立窗口。
    pending_window: Option<Window>,
    /// 各窗口最近上报的焦点状态，用于判断整个应用是否处于激活状态。
    window_focus: HashMap<Window, bool>,
    /// 最近一次应用到 CPUI 的应用级焦点主题状态。
    themed_focus: Option<bool>,
}

impl GuiApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: App,
        shared: Arc<Mutex<SharedState>>,
        handle: tokio::runtime::Handle,
        queue_rx: QueueRx<u64>,
        auto: Option<AutoLaunch>,
        admin: bool,
        version: &'static str,
        icon: Option<Bitmap>,
    ) -> Self {
        let settings_download = app.db.get_ui_download_config();
        let settings_general = app.db.get_ui_general_config();
        Self {
            app,
            shared,
            handle,
            queue_rx: Some(queue_rx),
            initialized: false,
            tray: None,
            auto,
            admin,
            version,
            icon,
            page: Page::All,
            selected: HashSet::new(),
            pinned: false,
            applied_download: settings_download.clone(),
            applied_general: settings_general.clone(),
            settings_download,
            settings_general,
            task_editor: None,
            log_text: String::new(),
            log_loaded: false,
            exit_started: false,
            pending_window: None,
            window_focus: HashMap::new(),
            themed_focus: None,
        }
    }

    fn main_options(&self, visible: bool) -> Options {
        main_options(self.version, self.admin, self.icon.as_ref(), visible)
    }

    fn window_options(
        &self,
        title: impl Into<String>,
        width: i32,
        height: i32,
        min_width: i32,
        min_height: i32,
    ) -> Options {
        let (light, dark) = app_themes(true);
        let mut options = Options::new(title)
            .size(width, height)
            .min_size(min_width, min_height)
            .locale(Locale::zh_cn())
            .themes(light, dark);
        if let Some(icon) = &self.icon {
            options = options.icon(icon.clone());
        }
        options
    }

    fn editor_options(&self) -> Options {
        let title = match self.task_editor.as_ref().map(|editor| editor.dialog_type) {
            Some(DialogType::EditTask) => "编辑任务 - fast-down",
            _ => "新建下载 - fast-down",
        };
        self.window_options(title, 660, 760, 560, 520)
    }

    fn settings_options(&self) -> Options {
        self.window_options("设置 - fast-down", 700, 760, 560, 500)
    }

    fn log_options(&self) -> Options {
        self.window_options("运行日志 - fast-down", 780, 620, 520, 400)
    }

    fn initialize(&mut self, control: &mut AppControl<'_>) {
        self.initialized = true;
        let waker = control.waker();
        self.shared.lock().waker = Some(waker.clone());

        if let Some(rx) = self.queue_rx.take() {
            let app = self.app.clone();
            let shared = self.shared.clone();
            let waker = waker.clone();
            self.handle.spawn(async move {
                while let Ok(event) = rx.recv().await {
                    {
                        let mut state = shared.lock();
                        apply_event(&app, &mut state.tasks, event);
                    }
                    waker.wake();
                }
                info!("队列事件流关闭");
            });
        }

        // 「全部完成后退出」：等队列彻底空闲，并且窗口隐藏时退出。
        {
            let app = self.app.clone();
            let shared = self.shared.clone();
            let waker = waker.clone();
            self.handle.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if app.is_idle()
                        && app.db.is_exit_after_download()
                        && !shared.lock().exit_after_idle
                    {
                        shared.lock().exit_after_idle = true;
                        waker.wake();
                    }
                }
            });
        }

        // 托盘：点击显示主窗口；菜单「全部暂停」「退出」。
        {
            let app_pause = self.app.clone();
            let shared_show = self.shared.clone();
            let shared_quit = self.shared.clone();
            match crate::os::setup_tray(
                move || {
                    shared_show.lock().focus_main = true;
                    notify(&shared_show);
                },
                move || {
                    app_pause.cancel_all();
                },
                move || {
                    shared_quit.lock().exit_requested = true;
                    notify(&shared_quit);
                },
            ) {
                Ok(tray) => self.tray = Some(tray),
                Err(e) => tracing::error!(err = ?e, "初始化托盘错误"),
            }
        }
    }

    fn begin_exit(&mut self) {
        if self.exit_started {
            return;
        }
        self.exit_started = true;
        self.app.exit();
    }

    fn show_editor(&mut self, ui: &mut Ui<'_>, state: TaskEditorState) {
        self.task_editor = Some(state);
        self.pending_window = Some(editor_window());
        notify(&self.shared);
        ui.request_repaint();
    }

    fn show_settings(&mut self, ui: &mut Ui<'_>) {
        self.pending_window = Some(settings_window());
        notify(&self.shared);
        ui.request_repaint();
    }

    fn show_log(&mut self, ui: &mut Ui<'_>) {
        self.log_loaded = false;
        self.pending_window = Some(log_window());
        notify(&self.shared);
        ui.request_repaint();
    }

    fn apply_configs_if_changed(&mut self, ui: &mut Ui<'_>) {
        if self.settings_download == self.applied_download
            && self.settings_general == self.applied_general
        {
            return;
        }
        let appearance_changed =
            self.settings_general.appearance != self.applied_general.appearance;
        self.app.set_config(
            self.settings_download.clone(),
            self.settings_general.clone(),
            self.auto.as_ref(),
        );
        self.applied_download = self.settings_download.clone();
        self.applied_general = self.settings_general.clone();
        ui.set_appearance(appearance_from_index(self.settings_general.appearance));
        if appearance_changed {
            ui.request_repaint();
        }
    }

    fn apply_action(&mut self, ui: &mut Ui<'_>, action: MainAction) {
        match action {
            MainAction::Start(ids) => {
                let mut state = self.shared.lock();
                for id in ids {
                    let status = state.tasks.get(&id).map(|t| t.status);
                    if matches!(status, Some(TaskStatus::Paused | TaskStatus::Failed)) {
                        self.app.start_task(id, &mut state.tasks);
                    }
                }
            }
            MainAction::Pause(ids) => {
                for id in ids {
                    self.app.pause_task(id);
                }
            }
            MainAction::Remove(ids) => {
                let mut state = self.shared.lock();
                for id in ids {
                    self.app.remove_task(id, &mut state.tasks);
                    self.selected.remove(&id);
                }
            }
            MainAction::Redownload(id) => {
                let mut state = self.shared.lock();
                self.app.redownload(id, &mut state.tasks);
            }
            MainAction::Edit(id) => {
                let Some(record) = self.app.db.task_record(id) else {
                    return;
                };
                let state = TaskEditorState {
                    dialog_type: DialogType::EditTask,
                    urls: record.url.to_string(),
                    config: record.config.to_ui_download_config(),
                    show_bg_download: false,
                    edit_task_id: Some(id),
                    error: None,
                };
                self.show_editor(ui, state);
            }
            MainAction::OpenFile(path) => {
                let _ = open::that(&path).log_err("打开文件失败");
            }
            MainAction::LocateFile(path) => locate_path(&path),
            MainAction::Pin(on) => {
                self.pinned = on;
                ui.set_always_on_top(on);
            }
            MainAction::NewTask => {
                let url = ui.clipboard_text().unwrap_or_default().trim().to_string();
                let url = if Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
                {
                    url
                } else {
                    String::new()
                };
                let state = TaskEditorState {
                    dialog_type: DialogType::AddTask,
                    urls: url,
                    config: self.app.db.get_ui_download_config(),
                    show_bg_download: false,
                    edit_task_id: None,
                    error: None,
                };
                self.show_editor(ui, state);
            }
            MainAction::Exit => self.begin_exit(),
        }
    }

    fn main_ui(&mut self, ui: &mut Ui<'_>) {
        ui.set_title(window_title(self.version, self.admin));
        if crate::material::mica_supported() {
            crate::material::apply(ui, ui.theme().is_dark());
        }
        let state = self.shared.lock();
        let tasks: Vec<LiveTask> = state.tasks.values().cloned().collect();
        drop(state);
        self.selected.retain(|id| tasks.iter().any(|t| t.id == *id));

        let counts = [
            tasks.len(),
            tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Running)
                .count(),
            tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Pending)
                .count(),
            tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Paused)
                .count(),
            tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Completed)
                .count(),
            tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Failed)
                .count(),
        ];
        let prev_page = self.page;
        let mut nav_page = self.page;
        let mut pinned = self.pinned;
        let mut selected = std::mem::take(&mut self.selected);
        let version = self.version;
        let admin = self.admin;
        let mut actions = Vec::new();
        let mut new_task_clicked = false;
        let theme = ui.theme();
        let app_focused = self.themed_focus.unwrap_or(true);
        let pane_bg = solid_pane(&theme);
        let window_bg = if crate::material::mica_supported() {
            acrylic_tint(theme.is_dark())
        } else {
            pane_bg
        };

        ui.column().fill().bg(window_bg).children(|ui| {
            if crate::material::mica_supported() {
                render_titlebar(ui, &mut actions, &theme, app_focused);
            }
            ui.row().fill().children(|ui| {
                // NavigationView 导航栏：保持透明，露出窗口的实时亚克力背景。
                ui.column()
                    .w(188)
                    .h_fill()
                    .px(6)
                    .py(8)
                    .gap(2)
                    .children(|ui| {
                        ui.row().gap(10).items_center().px(10).py(8).children(|ui| {
                            let fg = theme.accent_foreground;
                            ui.container(
                                Style::row()
                                    .w(28)
                                    .h(28)
                                    .rounded(7)
                                    .bg(theme.accent)
                                    .center(),
                            )
                            .children(|ui| {
                                ui.icon(IconName::Download).size(15).text_color(fg);
                            });
                            ui.column().gap(1).children(|ui| {
                                ui.text("fast-down").font_semibold();
                                ui.text(format_args!(
                                    "v{version}{}",
                                    if admin { " · 管理员" } else { "" }
                                ))
                                .text_sm()
                                .muted();
                            });
                        });
                        ui.sidebar_label("任务");
                        let filters = [
                            (Page::All, "全部", counts[0], IconName::Home),
                            (Page::Running, "下载中", counts[1], IconName::Download),
                            (Page::Waiting, "等待中", counts[2], IconName::Clock),
                            (Page::Paused, "已暂停", counts[3], IconName::Pause),
                            (Page::Completed, "已完成", counts[4], IconName::Check),
                            (Page::Error, "错误", counts[5], IconName::Alert),
                        ];
                        for (target, label, count, icon) in filters {
                            let selected = nav_page == target;
                            nav_item(
                                ui,
                                &mut nav_page,
                                target,
                                label,
                                icon,
                                Some(count.to_string()),
                                selected,
                                &theme,
                            );
                        }
                        ui.sidebar_label("应用");
                        nav_item(
                            ui,
                            &mut nav_page,
                            Page::Log,
                            "运行日志",
                            IconName::FileText,
                            None,
                            false,
                            &theme,
                        );
                        nav_item(
                            ui,
                            &mut nav_page,
                            Page::Settings,
                            "设置",
                            IconName::Settings,
                            None,
                            false,
                            &theme,
                        );
                        ui.spacer();
                        ui.separator();
                        let pin_badge = pinned.then(|| "已置顶".to_string());
                        nav_item(
                            ui,
                            &mut nav_page,
                            Page::Pin,
                            "窗口置顶",
                            IconName::Pin,
                            pin_badge,
                            pinned,
                            &theme,
                        );
                        nav_item(
                            ui,
                            &mut nav_page,
                            Page::Exit,
                            "退出",
                            IconName::Power,
                            None,
                            false,
                            &theme,
                        );
                    });

                // 内容面板使用 WinUI LayerFillColorDefault 实色表面，左上角圆角，
                // 与亚克力导航栏形成 WinUI 3 NavigationView 的层次。
                ui.container(
                    Style::column()
                        .fill()
                        .bg(pane_bg)
                        .border(1, theme.border)
                        .rounded_tl(8),
                )
                .children(|ui| {
                    let filtered: Vec<&LiveTask> = tasks
                        .iter()
                        .filter(|t| page_matches(nav_page, t.status))
                        .collect();
                    let visible_ids: Vec<u64> = filtered.iter().rev().map(|t| t.id).collect();
                    render_task_list_page(
                        ui,
                        nav_page,
                        &filtered,
                        &visible_ids,
                        &mut selected,
                        &mut actions,
                        &mut new_task_clicked,
                    );
                });
            });
        });

        if nav_page != prev_page {
            match nav_page {
                Page::Settings => self.show_settings(ui),
                Page::Log => self.show_log(ui),
                Page::Pin => {
                    pinned = !pinned;
                    actions.push(MainAction::Pin(pinned));
                }
                Page::Exit => actions.push(MainAction::Exit),
                _ => self.page = nav_page,
            }
        }
        self.selected = selected;
        self.pinned = pinned;
        if new_task_clicked {
            actions.push(MainAction::NewTask);
        }
        self.apply_configs_if_changed(ui);
        for action in actions {
            self.apply_action(ui, action);
        }
    }

    fn editor_ui(&mut self, ui: &mut Ui<'_>) {
        let Some(mut editor) = self.task_editor.take() else {
            ui.close_window();
            return;
        };
        ui.set_title(match editor.dialog_type {
            DialogType::AddTask => "新建下载 - fast-down",
            DialogType::EditTask => "编辑任务 - fast-down",
        });
        let outcome = render_task_editor(ui, &mut editor);
        match outcome {
            EditorOutcome::None => {
                self.task_editor = Some(editor);
            }
            EditorOutcome::Cancel => {
                ui.close_window();
            }
            EditorOutcome::Confirm {
                urls,
                config,
                bg_download,
            } => {
                let edit_id = editor.edit_task_id;
                let valid_urls: Vec<Url> = urls
                    .lines()
                    .filter_map(|line| Url::parse(line.trim()).ok())
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .collect();
                if valid_urls.is_empty() {
                    editor.error = Some("请输入有效的 http/https 链接".into());
                    self.task_editor = Some(editor);
                    ui.request_repaint();
                } else {
                    let persist_config = DownloadConfig::from(config.as_ref());
                    match edit_id {
                        Some(id) => {
                            let url = valid_urls[0].clone();
                            self.app.db.update_task(id, url.clone(), persist_config);
                            {
                                let mut state = self.shared.lock();
                                if let Some(task) = state.tasks.get_mut(&id) {
                                    task.url = url.to_string();
                                }
                            }
                        }
                        None => {
                            let mut state = self.shared.lock();
                            push_urls(&self.app, &mut state.tasks, &urls, &persist_config);
                        }
                    }
                    let _ = bg_download;
                    notify(&self.shared);
                    ui.close_window();
                }
            }
        }
        self.apply_configs_if_changed(ui);
    }

    fn settings_ui(&mut self, ui: &mut Ui<'_>) {
        ui.set_title("设置 - fast-down");
        let mut general = self.settings_general.clone();
        let mut download = self.settings_download.clone();
        let version = self.version;
        let outcome = render_settings_window(ui, &mut general, &mut download, version);
        self.settings_general = general;
        self.settings_download = download;
        self.apply_configs_if_changed(ui);
        if outcome.open_log {
            self.show_log(ui);
        }
        if outcome.close {
            ui.close_window();
        }
    }

    fn log_ui(&mut self, ui: &mut Ui<'_>) {
        ui.set_title("运行日志 - fast-down");
        let version = self.version;
        if !self.log_loaded {
            self.log_text = load_latest_log();
            self.log_loaded = true;
        }
        let outcome = render_log_window(ui, &self.log_text, version);
        if outcome.reload {
            self.log_text = load_latest_log();
            self.log_loaded = true;
            ui.request_repaint();
        }
        if outcome.close {
            ui.close_window();
        }
    }
}

impl CpuiApp for GuiApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let window = ui.window();
        let appearance = appearance_from_index(self.settings_general.appearance);
        ui.set_appearance(appearance);
        self.window_focus.insert(window, ui.window_focused());
        let app_focused = self.window_focus.values().any(|&focused| focused);
        if self.themed_focus != Some(app_focused) {
            let (light, dark) = app_themes(app_focused);
            ui.set_themes(light, dark);
            self.themed_focus = Some(app_focused);
            ui.request_repaint();
        }
        match window {
            Window::MAIN => self.main_ui(ui),
            window if window == editor_window() => self.editor_ui(ui),
            window if window == settings_window() => self.settings_ui(ui),
            window if window == log_window() => self.log_ui(ui),
            _ => {}
        }
    }

    fn update(&mut self, control: &mut AppControl<'_>) {
        if self.exit_started {
            for window in control.windows().to_vec() {
                control.close_window(window);
            }
            return;
        }
        if !self.initialized {
            self.initialize(control);
        }

        let (focus_main, exit_requested, exit_after_idle, pending_dialogs) = {
            let mut state = self.shared.lock();
            (
                std::mem::take(&mut state.focus_main),
                std::mem::take(&mut state.exit_requested),
                std::mem::take(&mut state.exit_after_idle),
                std::mem::take(&mut state.pending_dialogs),
            )
        };

        if focus_main {
            self.window_focus.insert(Window::MAIN, true);
            if control.windows().contains(&Window::MAIN) {
                control.focus_window(Window::MAIN);
            } else {
                control.open_window(Window::MAIN, self.main_options(true));
                control.focus_window(Window::MAIN);
            }
        }
        if control.reopened() && !control.windows().contains(&Window::MAIN) {
            control.open_window(Window::MAIN, self.main_options(true));
            control.focus_window(Window::MAIN);
        }

        if exit_requested || (exit_after_idle && !control.is_window_visible(Window::MAIN)) {
            self.begin_exit();
            for window in control.windows().to_vec() {
                control.close_window(window);
            }
            return;
        }
        if exit_after_idle && control.is_window_visible(Window::MAIN) {
            // 窗口仍可见，等下一次轮询再判断。
            self.shared.lock().exit_after_idle = false;
        }

        for request in pending_dialogs {
            self.task_editor = Some(TaskEditorState {
                dialog_type: request.dialog_type,
                urls: request.urls,
                config: request.config,
                show_bg_download: request.show_bg_download,
                edit_task_id: request.edit_task_id,
                error: None,
            });
            if !control.windows().contains(&Window::MAIN) {
                control.open_window(Window::MAIN, self.main_options(true));
            }
            self.pending_window = Some(editor_window());
        }

        let open_windows = control.windows();
        self.window_focus
            .retain(|window, _| open_windows.contains(window));
        if let Some(window) = self.pending_window.take() {
            // 即将聚焦的目标先标记为聚焦，避免新窗口首帧与主窗口失焦重绘之间闪一帧失焦主题。
            self.window_focus.insert(window, true);
            if !control.windows().contains(&window) {
                let options = if window == editor_window() {
                    self.editor_options()
                } else if window == settings_window() {
                    self.settings_options()
                } else if window == log_window() {
                    self.log_options()
                } else {
                    self.main_options(true)
                };
                control.open_window(window, options);
            }
            // `apply` 先处理打开请求再处理聚焦请求，因此同一帧内新窗口会直接以聚焦状态显示。
            control.focus_window(window);
        }

        if control.windows().is_empty() && !self.exit_started {
            control.open_window(Window::MAIN, self.main_options(true));
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        self.window_focus.remove(&window);
        if window == Window::MAIN {
            self.begin_exit();
        } else if window == editor_window() {
            self.task_editor = None;
        } else if window == log_window() {
            self.log_loaded = false;
        } else {
            // 独立窗口关闭后焦点回到主窗口，避免主题短暂切到失焦。
            self.window_focus.insert(Window::MAIN, true);
        }
        true
    }
}

fn page_matches(page: Page, status: TaskStatus) -> bool {
    match page {
        Page::All => true,
        Page::Running => status == TaskStatus::Running,
        Page::Waiting => status == TaskStatus::Pending,
        Page::Paused => status == TaskStatus::Paused,
        Page::Completed => status == TaskStatus::Completed,
        Page::Error => status == TaskStatus::Failed,
        Page::Settings | Page::Log | Page::Pin | Page::Exit => false,
    }
}

fn page_heading(page: Page, count: usize) -> (&'static str, String) {
    match page {
        Page::All => ("全部任务", format!("共 {count} 项")),
        Page::Running => ("正在下载", format!("{count} 项正在下载")),
        Page::Waiting => ("等待中", format!("{count} 项等待调度")),
        Page::Paused => ("已暂停", format!("{count} 项已暂停")),
        Page::Completed => ("已完成", format!("{count} 项已完成")),
        Page::Error => ("错误", format!("{count} 项出错")),
        Page::Settings | Page::Log | Page::Pin | Page::Exit => ("", String::new()),
    }
}

/// 亚克力主窗口的无边框自定义标题栏（Windows 11 上替代系统标题栏）。
fn render_titlebar(ui: &mut Ui<'_>, actions: &mut Vec<MainAction>, theme: &Theme, focused: bool) {
    let maximized = crate::material::is_maximized(ui);
    let title_color = if focused {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    ui.row().w_fill().h(36).items_center().children(|ui| {
        ui.container(Style::row().w_fill().h_fill().pl(12).gap(8).items_center())
            .children(|ui| {
                let fg = theme.accent_foreground;
                ui.container(
                    Style::row()
                        .w(16)
                        .h(16)
                        .rounded(4)
                        .bg(theme.accent)
                        .center(),
                )
                .children(|ui| {
                    ui.icon(IconName::Download).size(10).text_color(fg);
                });
                ui.text("fast-down")
                    .text_sm()
                    .font_medium()
                    .text_color(title_color);
            });
        if ui
            .button("最小化")
            .icon(IconName::Minus)
            .icon_only()
            .ghost()
            .w(46)
            .tooltip("最小化")
            .clicked()
        {
            ui.minimize_window();
        }
        if ui
            .button(if maximized { "还原" } else { "最大化" })
            .icon(if maximized {
                IconName::WindowRestore
            } else {
                IconName::WindowMaximize
            })
            .icon_only()
            .ghost()
            .w(46)
            .tooltip(if maximized { "还原" } else { "最大化" })
            .clicked()
        {
            crate::material::toggle_maximize(ui);
            ui.request_repaint();
        }
        if ui
            .button("关闭")
            .icon(IconName::Close)
            .icon_only()
            .ghost()
            .w(46)
            .tooltip("关闭")
            .clicked()
        {
            actions.push(MainAction::Exit);
        }
    });
}

fn render_task_list_page(
    ui: &mut Ui<'_>,
    page: Page,
    filtered: &[&LiveTask],
    visible_ids: &[u64],
    selected: &mut HashSet<u64>,
    actions: &mut Vec<MainAction>,
    new_task_clicked: &mut bool,
) {
    let (title, subtitle) = page_heading(page, filtered.len());
    let theme = ui.theme();
    ui.column().fill().gap(0).children(|ui| {
        page_header(ui, title, subtitle, |ui| {
            if ui
                .button("新建下载")
                .icon(IconName::Plus)
                .primary()
                .clicked()
            {
                *new_task_clicked = true;
            }
        });

        ui.flow()
            .w_fill()
            .px(28)
            .pb(12)
            .gap(4)
            .items_center()
            .children(|ui| {
                if ui.button("全部开始").icon(IconName::Play).ghost().clicked() {
                    actions.push(MainAction::Start(visible_ids.to_vec()));
                }
                if ui
                    .button("全部暂停")
                    .icon(IconName::Pause)
                    .ghost()
                    .clicked()
                {
                    actions.push(MainAction::Pause(visible_ids.to_vec()));
                }
                if ui
                    .button("全部删除")
                    .icon(IconName::Trash)
                    .ghost()
                    .clicked()
                {
                    actions.push(MainAction::Remove(visible_ids.to_vec()));
                }
                ui.spacer();
                if ui
                    .button(if selected.is_empty() {
                        "全选"
                    } else {
                        "取消全选"
                    })
                    .ghost()
                    .clicked()
                {
                    if selected.is_empty() {
                        selected.extend(visible_ids.iter().copied());
                    } else {
                        selected.clear();
                    }
                }
            });

        if !selected.is_empty() {
            ui.row().w_fill().px(28).pb(10).children(|ui| {
                ui.container(
                    Style::row()
                        .w_fill()
                        .px(12)
                        .py(8)
                        .gap(6)
                        .items_center()
                        .bg(theme.surface)
                        .border(1, theme.border)
                        .rounded(8),
                )
                .children(|ui| {
                    ui.text(format_args!("已选择 {} 项", selected.len()))
                        .text_sm()
                        .font_medium();
                    let mut ids: Vec<u64> = selected.iter().copied().collect();
                    ids.sort_unstable();
                    if ui
                        .button("开始选中")
                        .icon(IconName::Play)
                        .small()
                        .primary()
                        .clicked()
                    {
                        actions.push(MainAction::Start(ids.clone()));
                    }
                    if ui
                        .button("暂停选中")
                        .icon(IconName::Pause)
                        .small()
                        .ghost()
                        .clicked()
                    {
                        actions.push(MainAction::Pause(ids.clone()));
                    }
                    if ui
                        .button("删除选中")
                        .icon(IconName::Trash)
                        .small()
                        .ghost()
                        .clicked()
                    {
                        actions.push(MainAction::Remove(ids));
                    }
                    ui.spacer();
                    if ui.button("取消选择").small().ghost().clicked() {
                        selected.clear();
                    }
                });
            });
        }

        ui.scroll().fill().px(28).pb(24).gap(8).children(|ui| {
            if filtered.is_empty() {
                let (_, desc) = match page {
                    Page::Running => ("正在下载", "当前没有正在下载的任务"),
                    Page::Waiting => ("等待中", "当前没有等待中的任务"),
                    Page::Paused => ("已暂停", "当前没有已暂停的任务"),
                    Page::Completed => ("已完成", "当前没有已完成的任务"),
                    Page::Error => ("错误", "当前没有出错的任务"),
                    _ => ("全部任务", "点击右上角“新建下载”添加下载链接"),
                };
                ui.empty("暂无任务")
                    .icon(IconName::Inbox)
                    .description(desc)
                    .children(|ui| {
                        if ui
                            .button("新建下载")
                            .icon(IconName::Plus)
                            .primary()
                            .clicked()
                        {
                            *new_task_clicked = true;
                        }
                    });
            } else {
                for task in filtered.iter().rev() {
                    render_task_card(ui, task, selected, actions);
                }
            }
        });
    });
}

fn render_task_card(
    ui: &mut Ui<'_>,
    task: &LiveTask,
    selected: &mut HashSet<u64>,
    actions: &mut Vec<MainAction>,
) {
    let theme = ui.theme();
    ui.key(task.id, |ui| {
        card(ui, |ui| {
            ui.row().w_fill().gap(10).items_center().children(|ui| {
                let mut checked = selected.contains(&task.id);
                if ui
                    .checkbox(&mut checked, "")
                    .tooltip("选择此任务")
                    .changed()
                {
                    if checked {
                        selected.insert(task.id);
                    } else {
                        selected.remove(&task.id);
                    }
                }
                let name = if task.name.is_empty() {
                    task.url.as_str()
                } else {
                    task.name.as_str()
                };
                ui.text(name).font_semibold().truncate();
                status_badge(ui, task.status);
                ui.spacer();
                ui.text(format_args!("#{}", task.id)).muted().text_sm();
            });

            let location = if task.path.is_empty() {
                task.url.as_str()
            } else {
                task.path.as_str()
            };
            ui.text(location).muted().text_sm().truncate();

            let total = task.total;
            let downloaded = task.downloaded;
            let percentage = if total > 0 {
                downloaded as f64 / total as f64 * 100.0
            } else {
                0.0
            };

            if total > 0 {
                let ranges = &task.progress;
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.canvas(Sizing::FILL, 4).paint(|p| {
                        let (w, h) = p.size();
                        let (track, accent) = {
                            let palette = p.theme();
                            (palette.border, palette.accent)
                        };
                        p.rounded(Rect::new(0.0, 0.0, w, h), h / 2.0, track);
                        for range in ranges {
                            let start = range.start as f64 / total as f64;
                            let width = range.end.saturating_sub(range.start) as f64 / total as f64;
                            let x = w * start as f32;
                            let w_range = (w * width as f32).max(1.0);
                            p.rounded(
                                Rect::new(x, 0.0, w_range.min((w - x).max(0.0)), h),
                                h / 2.0,
                                accent,
                            );
                        }
                    });
                    ui.text(format_args!("{percentage:.1}%"))
                        .text_sm()
                        .font_semibold()
                        .tabular_nums(true);
                });
            }

            ui.text(format_args!(
                "{} / {}  ·  {}/s  ·  剩余 {}  ·  平均 {}/s  ·  耗时 {}",
                format_size(downloaded as f64),
                format_size(total as f64),
                format_size(task.bps as f64),
                task.eta
                    .map_or_else(|| "未知".to_string(), |eta| format_time(eta.as_secs())),
                format_size(task.avg_bps as f64),
                format_time(task.elapsed.as_secs())
            ))
            .text_sm()
            .muted()
            .tabular_nums(true);

            if !task.outcome.is_empty() {
                ui.text(&task.outcome).text_sm().muted();
            }

            if !task.workers.is_empty() {
                ui.flow().w_fill().gap_x(12).gap_y(2).children(|ui| {
                    for (worker_id, worker) in &task.workers {
                        ui.text(format_args!(
                            "#{worker_id}  {}  {}/s  {}",
                            format_size(worker.pulled as f64),
                            format_size(worker.bps as f64),
                            if worker.finished {
                                "已完成"
                            } else {
                                "下载中"
                            }
                        ))
                        .text_sm()
                        .muted()
                        .tabular_nums(true);
                    }
                });
            }

            if !task.error.is_empty() {
                ui.text(&task.error)
                    .text_sm()
                    .text_color(theme.danger)
                    .w_fill();
            }

            ui.row().w_fill().gap(4).items_center().children(|ui| {
                let (primary_label, primary_icon) = match task.status {
                    TaskStatus::Running | TaskStatus::Pending => ("暂停", IconName::Pause),
                    TaskStatus::Paused | TaskStatus::Failed => ("开始", IconName::Play),
                    TaskStatus::Completed => ("重新下载", IconName::Refresh),
                };
                let primary_variant = if task.status == TaskStatus::Completed {
                    cpui::ButtonVariant::Outline
                } else {
                    cpui::ButtonVariant::Primary
                };
                if ui
                    .button(primary_label)
                    .icon(primary_icon)
                    .small()
                    .variant(primary_variant)
                    .clicked()
                {
                    match task.status {
                        TaskStatus::Running | TaskStatus::Pending => {
                            actions.push(MainAction::Pause(vec![task.id]));
                        }
                        TaskStatus::Completed => {
                            actions.push(MainAction::Redownload(task.id));
                        }
                        TaskStatus::Paused | TaskStatus::Failed => {
                            actions.push(MainAction::Start(vec![task.id]));
                        }
                    }
                }
                if ui
                    .button("详情")
                    .icon(IconName::Edit)
                    .small()
                    .ghost()
                    .clicked()
                {
                    actions.push(MainAction::Edit(task.id));
                }
                let has_path = !task.path.is_empty();
                if ui
                    .button("打开")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .disabled(!has_path)
                    .clicked()
                {
                    actions.push(MainAction::OpenFile(task.path.clone()));
                }
                if ui
                    .button("定位")
                    .icon(IconName::Folder)
                    .small()
                    .ghost()
                    .disabled(!has_path)
                    .clicked()
                {
                    actions.push(MainAction::LocateFile(task.path.clone()));
                }
                ui.spacer();
                if ui
                    .button("移除")
                    .icon(IconName::Trash)
                    .small()
                    .ghost()
                    .clicked()
                {
                    actions.push(MainAction::Remove(vec![task.id]));
                }
            });
        });
    });
}

fn render_task_editor(ui: &mut Ui<'_>, editor: &mut TaskEditorState) -> EditorOutcome {
    let mut confirm_clicked = false;
    let mut bg_clicked = false;
    let mut cancel_clicked = false;
    let title = match editor.dialog_type {
        DialogType::AddTask => "新建下载",
        DialogType::EditTask => "编辑任务",
    };
    let subtitle = match editor.edit_task_id {
        Some(id) => format!("任务 #{id} · 修改链接或本次下载配置"),
        None => "添加下载链接并配置本次任务".to_string(),
    };
    let theme = ui.theme();

    ui.column()
        .fill()
        .bg(theme.background)
        .gap(0)
        .children(|ui| {
            page_header(ui, title, subtitle, |_| {});

            ui.scroll().fill().px(28).pb(20).gap(10).children(|ui| {
                section_card(ui, "任务链接", |ui| {
                    let urls_input = ui
                        .textarea(&mut editor.urls)
                        .multiline(5)
                        .w_fill()
                        .placeholder("每行一个 http/https 链接");
                    if urls_input.changed() {
                        editor.error = None;
                    }
                    if let Some(error) = &editor.error {
                        ui.alert(error.as_str()).danger().title("无法提交");
                    }
                });
                render_download_config_fields(ui, &mut editor.config, "task-folder");
            });

            footer_bar(ui, |ui| {
                if editor.show_bg_download
                    && editor.dialog_type == DialogType::AddTask
                    && ui.button("后台下载").ghost().clicked()
                {
                    bg_clicked = true;
                }
                ui.spacer();
                if ui.button("取消").outline().clicked() {
                    cancel_clicked = true;
                }
                let confirm_label = match editor.dialog_type {
                    DialogType::AddTask => "开始下载",
                    DialogType::EditTask => "保存",
                };
                if ui.button(confirm_label).primary().clicked() {
                    confirm_clicked = true;
                }
            });
        });

    if cancel_clicked {
        EditorOutcome::Cancel
    } else if confirm_clicked {
        EditorOutcome::Confirm {
            urls: editor.urls.clone(),
            config: Box::new(editor.config.clone()),
            bg_download: false,
        }
    } else if bg_clicked {
        EditorOutcome::Confirm {
            urls: editor.urls.clone(),
            config: Box::new(editor.config.clone()),
            bg_download: true,
        }
    } else {
        EditorOutcome::None
    }
}

fn render_settings_window(
    ui: &mut Ui<'_>,
    general: &mut GeneralConfig,
    download: &mut crate::ui::DownloadConfig,
    version: &str,
) -> SettingsOutcome {
    let mut outcome = SettingsOutcome::default();
    let theme = ui.theme();
    ui.column()
        .fill()
        .bg(theme.background)
        .gap(0)
        .children(|ui| {
            page_header(
                ui,
                "设置",
                format_args!("fast-down v{version} · 更改会自动保存"),
                |ui| {
                    if ui
                        .button("查看日志")
                        .icon(IconName::FileText)
                        .ghost()
                        .clicked()
                    {
                        outcome.open_log = true;
                    }
                    if ui.button("完成").primary().clicked() {
                        outcome.close = true;
                    }
                },
            );

            ui.scroll().fill().px(28).pb(24).gap(8).children(|ui| {
                setting_card(
                    ui,
                    "同时下载任务数",
                    "超出并发数的任务会排队等待",
                    |ui| {
                        ui.number_input(&mut general.max_concurrency, 1..=64)
                            .w(160)
                            .tooltip("推荐值 3");
                    },
                );
                setting_card(
                    ui,
                    "默认启动模式",
                    "新建/开始任务时采用的启动策略",
                    |ui| {
                        ui.select(&mut general.default_start_mode, &START_MODES)
                            .w(240)
                            .tooltip("新建/开始任务时采用的启动策略");
                    },
                );
                setting_card(
                    ui,
                    "界面外观",
                    "跟随系统会随 Windows 浅色/深色模式自动切换",
                    |ui| {
                        ui.select(&mut general.appearance, &APPEARANCE_OPTIONS)
                            .w(170)
                            .tooltip("跟随系统会随 Windows 浅色/深色模式自动切换");
                    },
                );
                setting_card(
                    ui,
                    "开机自启动",
                    "随系统自动启动，启动时隐藏到托盘",
                    |ui| {
                        ui.switch(&mut general.auto_start, "")
                            .tooltip("随系统自动启动，启动时隐藏到托盘");
                    },
                );
                setting_card(
                    ui,
                    "管理员运行",
                    "下次启动时以管理员身份运行（仅 Windows 生效）",
                    |ui| {
                        ui.switch(&mut general.run_as_admin, "")
                            .tooltip("下次启动时以管理员身份运行（仅 Windows 生效）");
                    },
                );
                setting_card(
                    ui,
                    "注册浏览器扩展",
                    "下次启动时注册 Native Messaging，使浏览器扩展可直接调用本程序",
                    |ui| {
                        ui.switch(&mut general.register_browser, "").tooltip(
                            "下次启动时注册 Native Messaging，使浏览器扩展可直接调用本程序",
                        );
                    },
                );
                setting_card(
                    ui,
                    "下载前确认",
                    "外部调用下载时在独立窗口打开确认页",
                    |ui| {
                        ui.switch(&mut general.ask_before_download, "")
                            .tooltip("外部调用下载时在独立窗口打开确认页");
                    },
                );
                setting_card(
                    ui,
                    "完成后退出",
                    "全部下载完成且窗口隐藏到托盘后自动退出",
                    |ui| {
                        ui.switch(&mut general.exit_after_download, "")
                            .tooltip("全部下载完成且窗口隐藏到托盘后自动退出");
                    },
                );
                card(ui, |ui| {
                    ui.text("忽略的请求头").font_medium();
                    ui.text("外部调用下载时自动忽略这些请求头（一行一个）")
                        .text_sm()
                        .muted();
                    ui.textarea(&mut general.skip_headers)
                        .multiline(3)
                        .w_fill()
                        .placeholder("Accept\nCookie\n一行一个");
                });

                render_download_config_fields(ui, download, "settings-folder");
            });
        });
    outcome
}

fn render_log_window(ui: &mut Ui<'_>, log_text: &str, version: &str) -> LogOutcome {
    let mut outcome = LogOutcome::default();
    let theme = ui.theme();
    ui.column()
        .fill()
        .bg(theme.background)
        .gap(0)
        .children(|ui| {
            page_header(
                ui,
                "运行日志",
                format_args!("fast-down v{version} · 显示最近 400 行"),
                |ui| {
                    if ui
                        .button("刷新")
                        .icon(IconName::Refresh)
                        .outline()
                        .clicked()
                    {
                        outcome.reload = true;
                    }
                    if ui
                        .button("打开日志文件夹")
                        .icon(IconName::FolderOpen)
                        .outline()
                        .clicked()
                    {
                        let _ = open::that(DB_DIR.as_os_str()).log_err("打开日志文件夹失败");
                    }
                },
            );
            ui.scroll().fill().px(28).pb(20).gap(10).children(|ui| {
                if log_text.is_empty() {
                    ui.empty("暂无日志文件")
                        .icon(IconName::FileText)
                        .description("运行日志会写到程序旁边的 data 目录");
                } else {
                    card(ui, |ui| {
                        ui.text(log_text).mono().selectable().w_fill();
                    });
                }
            });
            footer_bar(ui, |ui| {
                ui.spacer();
                if ui.button("关闭").primary().clicked() {
                    outcome.close = true;
                }
            });
        });
    outcome
}

fn numeric_field(
    ui: &mut Ui<'_>,
    label: &str,
    tooltip: &str,
    value: &mut i32,
    range: std::ops::RangeInclusive<i32>,
) {
    ui.field(label).children(|ui| {
        ui.number_input(value, range).w(220).tooltip(tooltip);
    });
}

fn render_download_config_fields(
    ui: &mut Ui<'_>,
    config: &mut crate::ui::DownloadConfig,
    browse_key: &str,
) {
    if let Some(paths) = ui.file_dialog_result(browse_key)
        && let Some(path) = paths.first()
    {
        config.save_dir = path.to_string_lossy().into_owned();
    }

    ui.card().gap(10).children(|ui| {
        section_title(ui, "基本选项");
        ui.form().children(|ui| {
            ui.field("保存文件夹").children(|ui| {
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut config.save_dir)
                        .w_fill()
                        .placeholder("留空默认为下载目录");
                    if ui.button("浏览").icon(IconName::Folder).outline().clicked() {
                        ui.show_file_dialog(
                            browse_key,
                            FileDialog::open_folder().title("选择保存文件夹"),
                        );
                    }
                });
            });
            ui.field("自定义文件名").children(|ui| {
                ui.text_input(&mut config.filename)
                    .w_fill()
                    .placeholder("留空默认为自动获取的文件名；可使用占位符");
            });
            ui.field("线程数")
                .description("线程越多不意味着越快，推荐值 32 / 16 / 8")
                .children(|ui| {
                    ui.number_input(&mut config.threads, 1..=1024).w(220);
                });
            ui.field("代理")
                .description("支持 https、http、socks5 代理")
                .children(|ui| {
                    ui.text_input(&mut config.proxy)
                        .w_fill()
                        .placeholder("留空为系统代理，填 null 为不使用代理");
                });
            ui.field("请求头").children(|ui| {
                ui.textarea(&mut config.headers)
                    .multiline(3)
                    .w_fill()
                    .placeholder("Cookie: value\nUser-Agent: Mozilla/5.0");
            });
        });
    });

    ui.card().gap(10).children(|ui| {
        section_title(ui, "行为选项");
        ui.flow().w_fill().gap_x(20).gap_y(8).children(|ui| {
            ui.switch(&mut config.resume, "断点续传")
                .tooltip("是否自动断点续传，推荐开启");
            ui.switch(&mut config.overwrite, "覆盖已存在的文件")
                .tooltip("关闭时会自动重命名 xxx (1).mp4");
            ui.switch(&mut config.sync_all, "安全刷新")
                .tooltip("在需要长期断电时开启，可以更安全");
            ui.switch(&mut config.pre_alloc, "文件预分配")
                .tooltip("预先分配文件大小，推荐在支持快速分配的设备上开启");
            ui.switch(&mut config.cookie_store, "Cookie 存储")
                .tooltip("自动保存并发送服务器设置的 Cookie");
            ui.switch(&mut config.accept_invalid_certs, "接受无效证书")
                .tooltip("接受无效证书（危险），不推荐开启");
            ui.switch(&mut config.accept_invalid_hostnames, "接受无效主机名")
                .tooltip("接受无效主机名（危险），不推荐开启");
            ui.switch(&mut config.parse_filename, "解析文件名模板")
                .tooltip("支持 {host} / {parent_path} / {file_name} / {file_stem} / {file_ext} 以及 strftime 语法");
        });
    });

    ui.card().gap(10).children(|ui| {
        section_title(ui, "高级选项");
        ui.form().children(|ui| {
            numeric_field(
                ui,
                "最小分片大小 (字节)",
                "小于该值的分片会合并，推荐 1048576",
                &mut config.min_chunk_size,
                0..=2_000_000_000,
            );
            numeric_field(
                ui,
                "块平滑窗口 (字节)",
                "将小响应合并成较大范围以减少 HTTP 请求，推荐 8192",
                &mut config.chunk_window,
                0..=2_000_000_000,
            );
            numeric_field(
                ui,
                "冗余竞争线程数",
                "竞争模式下同一分片上的最大线程数，推荐 3",
                &mut config.max_speculative,
                0..=1000,
            );
            numeric_field(
                ui,
                "写队列容量",
                "写入队列满时触发背压，推荐 10240",
                &mut config.write_queue_cap,
                1..=1_000_000,
            );
            numeric_field(
                ui,
                "重试间隔 (毫秒)",
                "请求失败后的默认重试间隔，推荐 500",
                &mut config.retry_gap_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "拉取超时 (毫秒)",
                "在这个时间内一字节未收到就判断超时，推荐 5000",
                &mut config.pull_timeout_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "停滞超时 (毫秒)",
                "超过该时间没有任何进展则终止本次运行，0 表示关闭，推荐 60000",
                &mut config.stall_timeout_ms,
                0..=86_400_000,
            );
            numeric_field(
                ui,
                "连接超时 (毫秒)",
                "建立连接（含 DNS、TLS 握手）的超时时间，0 表示关闭，推荐 10000",
                &mut config.connect_timeout_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "读取无进展重试上限",
                "单流下载连续无进展的重试上限，0 表示关闭，推荐 3",
                &mut config.max_unproductive_attempts,
                0..=1000,
            );
            numeric_field(
                ui,
                "写入无进展推送上限",
                "写入端连续无进展的推送上限，0 表示关闭，推荐 3",
                &mut config.max_unproductive_pushes,
                0..=1000,
            );
            numeric_field(
                ui,
                "元数据重试次数",
                "获取元数据的重试次数，推荐 10",
                &mut config.retry_times,
                0..=1000,
            );
            numeric_field(
                ui,
                "最大重定向",
                "允许的最大重定向次数，推荐 20",
                &mut config.max_redirects,
                0..=1000,
            );
            numeric_field(
                ui,
                "元数据超时 (毫秒)",
                "元数据预取的总超时时间，0 表示关闭，推荐 60000",
                &mut config.prefetch_timeout_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "探测超时 (毫秒)",
                "范围探测的总超时时间，0 表示关闭，推荐 10000",
                &mut config.probe_timeout_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "探测尝试次数",
                "范围探测的尝试次数，0 表示不进行探测，推荐 3",
                &mut config.probe_attempts,
                0..=1000,
            );
            numeric_field(
                ui,
                "探测间隔 (毫秒)",
                "范围探测两次尝试之间的等待时间，推荐 200",
                &mut config.probe_gap_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "进度刷新间隔 (毫秒)",
                "进度事件的最小发送间隔，0 表示关闭周期进度事件，推荐 500",
                &mut config.progress_emit_gap_ms,
                0..=3_600_000,
            );
            numeric_field(
                ui,
                "写入缓冲区大小 (字节)",
                "仅对标准写入方式生效，推荐 16777216",
                &mut config.write_buffer_size,
                0..=2_000_000_000,
            );
            numeric_field(
                ui,
                "缓存高水位 (字节)",
                "仅对标准写入方式生效，缓存达到该值后触发 flush，推荐 16777216",
                &mut config.cache_high_watermark,
                0..=2_000_000_000,
            );
            numeric_field(
                ui,
                "缓存低水位 (字节)",
                "仅对标准写入方式生效，flush 后缓存降到该值以下，推荐 8388608",
                &mut config.cache_low_watermark,
                0..=2_000_000_000,
            );
            ui.field("写入方法").children(|ui| {
                ui.select(&mut config.write_method, &WRITE_METHODS).w(260);
            });
            ui.field("本地地址")
                .description("留空使用默认本地地址；一行一个，仅使用这些源地址轮换发包")
                .children(|ui| {
                    ui.textarea(&mut config.ips)
                        .multiline(3)
                        .w_fill()
                        .placeholder("192.168.1.8\n192.168.1.9\n留空使用默认本地地址");
                });
        });
    });
}

fn locate_path(path: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        showfile::show_path_in_file_manager(path);
    }
}

fn load_latest_log() -> String {
    let mut latest: Option<(std::time::SystemTime, PathBuf)> = None;
    let Ok(entries) = std::fs::read_dir(DB_DIR.as_path()) else {
        return String::new();
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("fd") && name.ends_with(".log")) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if modified
            > latest
                .as_ref()
                .map_or(std::time::UNIX_EPOCH, |(time, _)| *time)
        {
            latest = Some((modified, path));
        }
    }
    let Some((_, path)) = latest else {
        return String::new();
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(512 * 1024);
    if start > 0 {
        let _ = file.seek(SeekFrom::Start(start));
    }
    let mut buffer = String::new();
    let _ = file.read_to_string(&mut buffer);
    if start > 0
        && let Some(pos) = buffer.find('\n')
    {
        buffer = buffer[pos + 1..].to_string();
    }
    let lines: Vec<&str> = buffer.lines().collect();
    let skip = lines.len().saturating_sub(400);
    lines[skip..].join("\n")
}

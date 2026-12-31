use color_eyre::eyre::Context;
use std::sync::Arc;
use tray_icon::{
    MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

/// 创建托盘图标。回调在托盘自己的事件线程中执行，调用方负责把动作交给
/// 共享状态并用 CPUI 的 Waker 唤醒界面线程。
pub fn setup_tray(
    on_show: impl Fn() + Send + Sync + 'static,
    on_pause_all: impl Fn() + Send + Sync + 'static,
    on_quit: impl Fn() + Send + Sync + 'static,
) -> color_eyre::Result<TrayIcon> {
    let icon = {
        #[cfg(target_os = "macos")]
        let bytes = include_bytes!("../../assets/tray-icon-mac.png");
        #[cfg(not(target_os = "macos"))]
        let bytes = include_bytes!("../../assets/icon.png");
        let image =
            image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.into_rgba8();
        let (width, height) = image.dimensions();
        tray_icon::Icon::from_rgba(image.into_raw(), width, height)
    }
    .context("无法加载托盘图标")?;
    let tray_menu = Menu::new();
    let show_item = MenuItem::new("显示主窗口", true, None);
    let pause_all_item = MenuItem::new("全部暂停", true, None);
    let quit_item = MenuItem::new("退出", true, None);
    tray_menu
        .append_items(&[
            &show_item,
            &PredefinedMenuItem::separator(),
            &pause_all_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])
        .context("无法创建托盘菜单")?;
    let tray_icon = TrayIconBuilder::new()
        .with_tooltip("fast-down")
        .with_icon(icon)
        .with_menu(Box::new(tray_menu))
        .with_menu_on_left_click(false)
        .build()?;

    let on_show = Arc::new(on_show);
    let on_pause_all = Arc::new(on_pause_all);
    let on_quit = Arc::new(on_quit);

    TrayIconEvent::set_event_handler(Some({
        let on_show = on_show.clone();
        move |event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => on_show(),
            _ => {}
        }
    }));
    MenuEvent::set_event_handler(Some({
        let on_show = on_show.clone();
        let on_pause_all = on_pause_all.clone();
        let on_quit = on_quit.clone();
        let show_item_id = show_item.into_id();
        let pause_all_item_id = pause_all_item.into_id();
        let quit_item_id = quit_item.into_id();
        move |event: MenuEvent| {
            let id = event.id;
            if id == show_item_id {
                on_show();
            } else if id == pause_all_item_id {
                // 取消全部任务：运行中的保留 `.fd`，等待中的直接丢弃。
                on_pause_all();
            } else if id == quit_item_id {
                on_quit();
            }
        }
    }));
    Ok(tray_icon)
}

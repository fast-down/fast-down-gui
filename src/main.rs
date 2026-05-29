#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use actix::prelude::*;
use fast_down_gui::{
    MainWindow,
    addons::{handle_browser_request, is_about_addons},
    os::attach_console,
    utils::init_tracing,
};
use slint::ComponentHandle;
use std::sync::Arc;

#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[actix::main]
async fn main() -> eyre::Result<()> {
    let args: Arc<[_]> = std::env::args().collect();

    // 处理浏览器的 Native Message 通信
    if args.iter().any(|arg| is_about_addons(arg)) {
        return handle_browser_request().await;
    }

    // 初始化输出
    attach_console();
    let _guard = init_tracing()?;

    let ui = MainWindow::new()?;
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    Ok(())
}

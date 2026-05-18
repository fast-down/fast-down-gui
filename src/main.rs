#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use actix::prelude::*;
use fast_down_gui::MainWindow;
use slint::ComponentHandle;

#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[actix::main]
async fn main() -> eyre::Result<()> {
    let ui = MainWindow::new()?;
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    Ok(())
}

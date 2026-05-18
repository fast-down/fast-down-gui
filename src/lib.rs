use std::path::PathBuf;
use std::sync::LazyLock;

// pub mod addons;
pub mod core;
// pub mod fmt;
// pub mod ipc;
// pub mod os;
// pub mod store;
// pub mod tray;
// pub mod ui;
pub mod utils;

slint::include_modules!();

pub static SELF_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.parent()
                .and_then(|p| soft_canonicalize::soft_canonicalize(p).ok())
        })
        .unwrap_or_default()
});
pub static CONFIG_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let config_path = SELF_DIR.join("config");
    let _ = std::fs::create_dir_all(&config_path);
    config_path
});
pub static NM_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let nm_dir = SELF_DIR.join("native_messaging");
    let _ = std::fs::create_dir_all(&nm_dir);
    nm_dir
});
pub static LOG_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let config_path = SELF_DIR.join("log");
    let _ = std::fs::create_dir_all(&config_path);
    config_path
});
pub static SETTINGS_PATH: LazyLock<PathBuf> = LazyLock::new(|| CONFIG_DIR.join("settings.toml"));
pub static TASKS_PATH: LazyLock<PathBuf> = LazyLock::new(|| CONFIG_DIR.join("tasks.toml"));

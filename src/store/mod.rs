mod config;
mod entry;

pub use config::*;
pub use entry::*;

use color_eyre::Result;
use dashmap::DashMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};
use tokio::{fs, task::JoinHandle};
use tracing::{error, info};

pub static SELF_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let db_dir = std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.parent()
                .and_then(|p| soft_canonicalize::soft_canonicalize(p).ok())
        })
        .unwrap_or_default();
    db_dir
});
pub static CONFIG_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let config_path = SELF_DIR.join("config");
    let _ = std::fs::create_dir_all(&config_path);
    config_path
});
pub static LOG_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let config_path = SELF_DIR.join("log");
    let _ = std::fs::create_dir_all(&config_path);
    config_path
});

#[derive(Serialize, Deserialize, Debug, Default)]
struct SettingsStoreInner {
    pub download_config: Mutex<DownloadConfig>,
    pub general_config: Mutex<GeneralConfig>,
}
#[derive(Debug, Default)]
struct TaskStoreInner {
    pub tasks: DashMap<i32, EntryStore>,
    pub max_gid: AtomicI32,
}
pub type SettingsStore = Arc<SettingsStoreInner>;
pub type TaskStore = Arc<TaskStoreInner>;

impl SettingsStoreInner {
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    pub fn from_toml(toml_str: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(toml_str)
    }
}
impl TaskStoreInner {
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(&self.tasks)
    }

    pub fn from_toml(toml_str: &str) -> Result<Self, toml::de::Error> {
        let tasks: DashMap<i32, EntryStore> = toml::from_str(toml_str)?;
        let max_gid = tasks.iter().fold(0, |max, e| max.max(*e.key()));
        Ok(Self {
            tasks,
            max_gid: AtomicI32::new(max_gid),
        })
    }

    pub fn next_gid(&self) -> i32 {
        self.max_gid
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
    }

    pub fn init_entry(&self, gid: i32, entry: EntryStore) -> Result<()> {
        self.tasks.insert(gid, entry);
        self.is_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn update_entry(&self, gid: i32, progress: Vec<Range<u64>>, elapsed: Duration) {
        if let Some(mut e) = self.tasks.get_mut(&gid) {
            e.progress = progress;
            e.elapsed = elapsed;
            self.is_dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn update_status(&self, gid: i32, status: Status) {
        if let Some(mut e) = self.tasks.get_mut(&gid) {
            e.status = status;
            self.is_dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn remove_entry(&self, gid: i32) -> Result<()> {
        self.tasks.remove(&gid);
        self.is_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }
}

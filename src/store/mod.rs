mod config;
mod entry;

pub use config::*;
pub use entry::*;

use crate::utils::{LogErr, ranges_from_bytes};
use color_eyre::Result;
use dashmap::DashMap;
use parking_lot::Mutex;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};
use tokio::fs;
use tracing::{error, info};


#[derive(Serialize, Deserialize, Debug, Default)]
pub struct SettingsStoreInner {
    #[serde(default)]
    pub download_config: Mutex<DownloadConfig>,
    #[serde(default)]
    pub general_config: Mutex<GeneralConfig>,
    #[serde(skip)]
    pub is_dirty: AtomicBool,
}
#[derive(Debug, Default)]
pub struct TaskStoreInner {
    pub tasks: DashMap<i32, EntryData>,
    pub max_gid: AtomicI32,
    pub is_dirty: AtomicBool,
}
pub type SettingsStore = Arc<SettingsStoreInner>;
pub type TaskStore = Arc<TaskStoreInner>;

impl SettingsStoreInner {
    pub async fn new() -> color_eyre::Result<SettingsStore> {
        let inner = tokio::fs::read(&*SETTINGS_PATH)
            .await
            .log_warn("无法读取设置")
            .unwrap_or_default();
        let inner: SettingsStore = Arc::new(
            toml::from_slice(&inner)
                .log_err("解析任务列表失败")
                .unwrap_or_default(),
        );
        let inner_weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            info!("settings 后台保存线程启动");
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Some(inner) = inner_weak.upgrade() {
                    let _ = inner.flush().await;
                } else {
                    break;
                };
            }
        });
        Ok(inner)
    }

    pub async fn flush(&self) -> color_eyre::Result<()> {
        if self.is_dirty.swap(false, Ordering::Relaxed) {
            info!("settings 自动保存中……");
            let res = async {
                let str = toml::to_string_pretty(self)?;
                path_helper::tokio::safe_replace(&SETTINGS_PATH, str.as_bytes()).await?;
                Ok::<_, color_eyre::Report>(())
            };
            match res.await {
                Ok(()) => info!("settings 保存成功"),
                Err(e) => {
                    error!(err = ?e, "无法保存 settings");
                    self.is_dirty.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn flush_sync(&self) -> color_eyre::Result<()> {
        if self.is_dirty.swap(false, Ordering::Relaxed) {
            info!("settings 自动保存中……");
            let result = (|| {
                let str = toml::to_string_pretty(self)?;
                path_helper::safe_replace(&SETTINGS_PATH, str.as_bytes())?;
                Ok(())
            })();
            match result {
                Ok(()) => info!("settings 保存成功"),
                Err(e) => {
                    error!(err = ?e, "无法保存 settings");
                    self.is_dirty.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn get_download_config(&self) -> DownloadConfig {
        self.download_config.lock().clone()
    }

    pub fn get_ui_download_config(&self) -> crate::ui::DownloadConfig {
        self.download_config.lock().to_ui_download_config()
    }

    pub fn set_download_config(&self, config: impl Into<DownloadConfig>) {
        *self.download_config.lock() = config.into();
        self.is_dirty.store(true, Ordering::Relaxed);
    }

    pub fn get_general_config(&self) -> GeneralConfig {
        self.general_config.lock().clone()
    }

    pub fn get_ui_general_config(&self) -> crate::ui::GeneralConfig {
        self.general_config.lock().to_ui_general_config()
    }

    pub fn set_general_config(&self, config: impl Into<GeneralConfig>) {
        *self.general_config.lock() = config.into();
        self.is_dirty.store(true, Ordering::Relaxed);
    }
}
impl TaskStoreInner {
    pub async fn new() -> color_eyre::Result<TaskStore> {
        let inner = tokio::fs::read(&*TASKS_PATH)
            .await
            .log_warn("无法读取任务列表")
            .unwrap_or_default();
        let inner: TaskStore = Arc::new(
            toml::from_slice(&inner)
                .log_err("解析任务列表失败")
                .unwrap_or_default(),
        );
        let inner_weak = Arc::downgrade(&inner);
        for mut e in inner.tasks.iter_mut() {
            let a = fs::try_exists(&e.file_path);
            let b = fs::read(e.file_path.with_added_extension("fd"));
            let (a, b) = tokio::try_join!(a, b).unwrap_or_default();
            if a {
                e.progress = ranges_from_bytes(&b);
            }
        }
        tokio::spawn(async move {
            info!("tasks 后台保存线程启动");
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Some(inner) = inner_weak.upgrade() {
                    let _ = inner.flush().await;
                } else {
                    break;
                };
            }
        });
        Ok(inner)
    }

    pub async fn flush(&self) -> color_eyre::Result<()> {
        if self.is_dirty.swap(false, Ordering::Relaxed) {
            info!("tasks 自动保存中……");
            let res = async {
                let str = toml::to_string_pretty(self)?;
                path_helper::tokio::safe_replace(&TASKS_PATH, str.as_bytes()).await?;
                Ok::<_, color_eyre::Report>(())
            };
            match res.await {
                Ok(()) => info!("tasks 保存成功"),
                Err(e) => {
                    error!(err = ?e, "无法保存 tasks");
                    self.is_dirty.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn flush_sync(&self) -> color_eyre::Result<()> {
        if self.is_dirty.swap(false, Ordering::Relaxed) {
            info!("tasks 自动保存中……");
            let result = (|| {
                let str = toml::to_string_pretty(self)?;
                path_helper::safe_replace(&TASKS_PATH, str.as_bytes())?;
                Ok(())
            })();
            match result {
                Ok(()) => info!("tasks 保存成功"),
                Err(e) => {
                    error!(err = ?e, "无法保存 tasks");
                    self.is_dirty.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn next_gid(&self) -> i32 {
        self.max_gid
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
    }

    pub fn init_entry(&self, gid: i32, entry: EntryData) -> Result<()> {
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

impl Serialize for TaskStoreInner {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(1))?;
        struct Entries<'a>(&'a DashMap<i32, EntryData>);
        impl Serialize for Entries<'_> {
            fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                let mut seq = s.serialize_seq(Some(self.0.len()))?;
                for entry in self.0.iter() {
                    seq.serialize_element(entry.value())?;
                }
                seq.end()
            }
        }
        map.serialize_entry("tasks", &Entries(&self.tasks))?;
        map.end()
    }
}
impl<'de> Deserialize<'de> for TaskStoreInner {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Helper {
            #[serde(default)]
            tasks: Vec<EntryData>,
        }
        let helper = Helper::deserialize(deserializer)?;
        let tasks = DashMap::with_capacity(helper.tasks.len());
        let mut max_gid = 0;
        for entry in helper.tasks {
            let gid = max_gid;
            tasks.insert(gid, entry);
            max_gid += 1;
        }
        Ok(TaskStoreInner {
            tasks,
            max_gid: AtomicI32::new(max_gid),
            is_dirty: AtomicBool::new(false),
        })
    }
}

impl Drop for SettingsStoreInner {
    fn drop(&mut self) {
        let _ = self.flush_sync();
    }
}
impl Drop for TaskStoreInner {
    fn drop(&mut self) {
        let _ = self.flush_sync();
    }
}

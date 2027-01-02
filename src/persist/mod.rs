pub mod config;
pub mod tasks;

pub use config::*;
pub use tasks::*;

use color_eyre::Result;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;
use tracing::{error, info};

/// 数据目录，同时作为日志目录。便携式：放在可执行文件旁的 `data/`。
pub static DATA_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .map(|p| soft_canonicalize::soft_canonicalize(&p).unwrap_or(p))
        .unwrap_or_default();
    let db_dir = exe_dir.join("data");
    let _ = std::fs::create_dir_all(&db_dir);
    db_dir
});

/// 兼容旧名的别名。
pub static DB_DIR: LazyLock<PathBuf> = LazyLock::new(|| DATA_DIR.clone());

/// 用户设置（配置 / 开机自启等），`data/fd-settings.toml`。
pub const SETTINGS_NAME: &str = "fd-settings.toml";
pub static SETTINGS_PATH: LazyLock<PathBuf> = LazyLock::new(|| DATA_DIR.join(SETTINGS_NAME));

/// 任务清单，`data/tasks.toml`。GUI 拥有的持久化任务列表。
pub const TASKS_NAME: &str = "tasks.toml";
pub static TASKS_PATH: LazyLock<PathBuf> = LazyLock::new(|| DATA_DIR.join(TASKS_NAME));

/// 可序列化的设置集合，对应 `fd-settings.toml`。
#[derive(Serialize, Deserialize, Default)]
struct Settings {
    #[serde(default)]
    download_config: DownloadConfig,
    #[serde(default)]
    general_config: GeneralConfig,
}

/// 原子写入一个 TOML 文件（先写 `.tmp`，`sync_all`，再重命名）。
fn write_toml_atomic<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    let content = toml::to_string_pretty(value)?;
    let tmp_path = path.with_added_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .truncate(true)
        .create(true)
        .write(true)
        .open(&tmp_path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(tmp_path, path)?;
    Ok(())
}

/// 从磁盘读取一个 TOML 文件，缺失/损坏时回退到默认值。
fn read_toml_default<T: for<'de> Deserialize<'de> + Default>(path: &std::path::Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

#[derive(Debug)]
pub struct DatabaseInner {
    pub download_config: Mutex<DownloadConfig>,
    pub general_config: Mutex<GeneralConfig>,
    /// 任务清单（内存副本），按需 flush 到 `tasks.toml`。
    pub manifest: Mutex<Manifest>,
}

impl DatabaseInner {
    pub fn is_auto_start(&self) -> bool {
        self.general_config.lock().auto_start
    }

    pub fn is_exit_after_download(&self) -> bool {
        self.general_config.lock().exit_after_download
    }

    pub fn is_ask_before_download(&self) -> bool {
        self.general_config.lock().ask_before_download
    }
}

/// GUI 的持久化层：设置 + 任务清单，带后台防抖保存。
#[derive(Debug, Clone)]
pub struct Database {
    pub inner: Arc<DatabaseInner>,
    /// 设置是否有未落盘的改动。
    settings_dirty: Arc<AtomicBool>,
    /// 清单是否有未落盘的改动。
    manifest_dirty: Arc<AtomicBool>,
    handle: Arc<JoinHandle<()>>,
    /// 设置文件落盘路径（默认 [`SETTINGS_PATH`]，测试可注入隔离路径）。
    settings_path: PathBuf,
    /// 清单文件落盘路径（默认 [`TASKS_PATH`]，测试可注入隔离路径）。
    tasks_path: PathBuf,
}

impl Database {
    pub async fn new() -> Self {
        Self::new_at(SETTINGS_PATH.clone(), TASKS_PATH.clone()).await
    }

    /// 用指定的设置/清单路径构造（生产用默认路径；测试用隔离的临时路径）。
    pub async fn new_at(settings_path: PathBuf, tasks_path: PathBuf) -> Self {
        let settings: Settings = read_toml_default(&settings_path);
        let manifest: Manifest = read_toml_default(&tasks_path);
        let inner = Arc::new(DatabaseInner {
            download_config: Mutex::new(settings.download_config),
            general_config: Mutex::new(settings.general_config),
            manifest: Mutex::new(manifest),
        });
        let settings_dirty = Arc::new(AtomicBool::new(false));
        let manifest_dirty = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn({
            let inner = inner.clone();
            let settings_dirty = settings_dirty.clone();
            let manifest_dirty = manifest_dirty.clone();
            let settings_path = settings_path.clone();
            let tasks_path = tasks_path.clone();
            async move {
                info!("后台保存线程启动");
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let flush_settings = settings_dirty.swap(false, Ordering::Relaxed);
                    let flush_manifest = manifest_dirty.swap(false, Ordering::Relaxed);
                    if !flush_settings && !flush_manifest {
                        continue;
                    }
                    let inner = inner.clone();
                    let settings_path = settings_path.clone();
                    let tasks_path = tasks_path.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        if flush_settings {
                            write_toml_atomic(&settings_path, &snapshot_settings(&inner))?;
                        }
                        if flush_manifest {
                            let manifest = inner.manifest.lock().clone();
                            write_toml_atomic(&tasks_path, &manifest)?;
                        }
                        Ok::<(), color_eyre::Report>(())
                    })
                    .await;
                    match res {
                        Ok(Ok(())) => info!("设置与清单保存成功"),
                        Ok(Err(e)) => {
                            error!(err = ?e, "无法保存设置或清单");
                            if flush_settings {
                                settings_dirty.store(true, Ordering::Relaxed);
                            }
                            if flush_manifest {
                                manifest_dirty.store(true, Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            error!(err = ?e, "保存任务异常终止");
                            if flush_settings {
                                settings_dirty.store(true, Ordering::Relaxed);
                            }
                            if flush_manifest {
                                manifest_dirty.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
        });
        Database {
            inner,
            settings_dirty,
            manifest_dirty,
            handle: handle.into(),
            settings_path,
            tasks_path,
        }
    }

    pub fn get_download_config(&self) -> DownloadConfig {
        self.inner.download_config.lock().clone()
    }

    pub fn get_ui_download_config(&self) -> crate::ui::DownloadConfig {
        self.inner.download_config.lock().to_ui_download_config()
    }

    pub fn set_download_config(&self, config: impl Into<DownloadConfig>) {
        *self.inner.download_config.lock() = config.into();
        self.settings_dirty.store(true, Ordering::Relaxed);
    }

    pub fn get_general_config(&self) -> GeneralConfig {
        self.inner.general_config.lock().clone()
    }

    pub fn get_ui_general_config(&self) -> crate::ui::GeneralConfig {
        self.inner.general_config.lock().to_ui_general_config()
    }

    pub fn set_general_config(&self, config: impl Into<GeneralConfig>) {
        *self.inner.general_config.lock() = config.into();
        self.settings_dirty.store(true, Ordering::Relaxed);
    }

    /// 在清单上执行一个变更，并标记清单需要落盘。
    pub fn with_manifest<R>(&self, f: impl FnOnce(&mut Manifest) -> R) -> R {
        let result = f(&mut self.inner.manifest.lock());
        self.manifest_dirty.store(true, Ordering::Relaxed);
        result
    }

    /// 读取清单的一份快照。
    #[must_use]
    pub fn manifest_snapshot(&self) -> Manifest {
        self.inner.manifest.lock().clone()
    }

    /// 新增一个任务到清单，返回分配的 id。
    pub fn add_task(&self, url: url::Url, config: DownloadConfig) -> u64 {
        self.with_manifest(|manifest| {
            let id = manifest.alloc_id();
            manifest.tasks.push(TaskRecord {
                id,
                url,
                config,
                fd_path: None,
                final_path: None,
                status: TaskStatus::Pending,
            });
            id
        })
    }

    /// 读取一个清单任务的完整记录。
    #[must_use]
    pub fn task_record(&self, id: u64) -> Option<TaskRecord> {
        self.inner.manifest.lock().get(id).cloned()
    }

    /// 记录任务开始运行：回填 `.fd` 与最终路径，状态置为运行中。
    pub fn set_running(&self, id: u64, fd_path: PathBuf, final_path: PathBuf) {
        self.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.status = TaskStatus::Running;
                task.fd_path = Some(fd_path);
                task.final_path = Some(final_path);
            }
        });
    }

    /// 记录任务完成：`.fd` 已被引擎删除，清空它，保存最终落盘路径。
    pub fn set_completed(&self, id: u64, final_path: PathBuf) {
        self.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.status = TaskStatus::Completed;
                task.fd_path = None;
                task.final_path = Some(final_path);
            }
        });
    }

    /// 更新任务状态。
    pub fn set_status(&self, id: u64, status: TaskStatus) {
        self.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.status = status;
            }
        });
    }

    /// 重置任务，准备重新下载：清空 `.fd` 与落盘路径记录。
    pub fn reset_task(&self, id: u64) {
        self.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.status = TaskStatus::Pending;
                task.fd_path = None;
                task.final_path = None;
            }
        });
    }

    /// 从清单中移除一个任务。
    pub fn remove_task(&self, id: u64) {
        self.with_manifest(|manifest| {
            manifest.tasks.retain(|task| task.id != id);
        });
    }

    /// 把所有「运行中」的任务落为「已暂停」。
    ///
    /// 退出时调用：队列已取消运行中任务并等它们把 `.fd` 刷盘，此时把状态落定，
    /// 下次启动即按「可续传」还原，不依赖事件泵是否能及时处理取消事件。
    pub fn pause_running_tasks(&self) {
        self.with_manifest(|manifest| {
            for task in &mut manifest.tasks {
                if task.status == TaskStatus::Running {
                    task.status = TaskStatus::Paused;
                }
            }
        });
    }

    /// 更新一个任务使用的 URL 与配置。
    pub fn update_task(&self, id: u64, url: url::Url, config: DownloadConfig) {
        self.with_manifest(|manifest| {
            if let Some(task) = manifest.get_mut(id) {
                task.url = url;
                task.config = config;
            }
        });
    }

    /// 立刻把设置与清单刷入磁盘（退出前调用）。
    pub fn flush_force_sync(&self) -> Result<()> {
        if self.settings_dirty.swap(false, Ordering::Relaxed)
            && let Err(e) = write_toml_atomic(&self.settings_path, &snapshot_settings(&self.inner))
        {
            self.settings_dirty.store(true, Ordering::Relaxed);
            return Err(e);
        }
        if self.manifest_dirty.swap(false, Ordering::Relaxed) {
            let manifest = self.inner.manifest.lock().clone();
            if let Err(e) = write_toml_atomic(&self.tasks_path, &manifest) {
                self.manifest_dirty.store(true, Ordering::Relaxed);
                return Err(e);
            }
        }
        info!("设置与清单保存成功");
        Ok(())
    }

    pub fn is_auto_start(&self) -> bool {
        self.inner.is_auto_start()
    }

    pub fn is_exit_after_download(&self) -> bool {
        self.inner.is_exit_after_download()
    }

    pub fn is_ask_before_download(&self) -> bool {
        self.inner.is_ask_before_download()
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) != 1 {
            return;
        }
        self.handle.abort();
        let dirty = self.settings_dirty.load(Ordering::Relaxed)
            || self.manifest_dirty.load(Ordering::Relaxed);
        if dirty {
            let _ = self.flush_force_sync();
        }
    }
}

fn snapshot_settings(inner: &DatabaseInner) -> Settings {
    Settings {
        download_config: inner.download_config.lock().clone(),
        general_config: inner.general_config.lock().clone(),
    }
}

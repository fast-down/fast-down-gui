//! `tasks.toml` —— GUI 自己的任务清单。
//!
//! `fast-down-api` 的 [`Queue`](fast_down_api::Queue) 只是运行时调度器：等待中的
//! 任务没有落盘状态，退出即丢失。清单负责「哪些任务被加入过、它们各自用什么配置、
//! 是否已经产生 `.fd`」，队列负责「当前跑哪些」。两者职责分离。
//!
//! 关键不变量：**`url` 恒存，`fd_path` 可选**。`.fd` 在下载完成时会被引擎删除，
//! 只存 `fd_path` 无法区分「已完成 / 被删 / 损坏」；恒存 `url` 永远能兜底重建。

use crate::persist::config::DownloadConfig;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use url::Url;

/// 一个任务在清单中的状态。
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 已加入清单，尚未开始运行（等待队列空位或用户手动开始）。
    #[default]
    Pending,
    /// 正在下载。
    Running,
    /// 用户暂停（引擎已取消，`.part`/`.fd` 保留可续传）。
    Paused,
    /// 已成功下载并落地。
    Completed,
    /// 出错终止。
    Failed,
}

impl TaskStatus {
    /// 是否是一个「已经结束、下次启动不该自动重跑」的终态。
    ///
    /// 只有 [`TaskStatus::Completed`] 算真正的终态；`Failed`/`Paused` 都允许
    /// 下次启动重新排队（用户可能只是断了网）。
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// 清单中的一个任务。
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TaskRecord {
    /// GUI 分配的稳定 id（也是 [`Queue`](fast_down_api::Queue) 的 key）。
    pub id: u64,
    /// 原始下载链接，恒存。
    pub url: Url,
    /// 该任务使用的配置（覆盖全局默认值）。
    pub config: DownloadConfig,
    /// 已产生的 `.fd` 路径；`None` 表示还没开始过（或 `.fd` 已随完成被删除）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fd_path: Option<PathBuf>,
    /// 最终落盘路径（完成或重命名时记录，方便「打开/定位」）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_path: Option<PathBuf>,
    /// 任务状态。
    pub status: TaskStatus,
}

/// `tasks.toml` 的顶层结构。
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct Manifest {
    /// 下一个可用的 id。
    #[serde(default)]
    pub next_id: u64,
    /// 任务列表，按加入顺序。
    #[serde(default, rename = "task")]
    pub tasks: Vec<TaskRecord>,
}

impl Manifest {
    /// 分配一个新的任务 id。
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    /// 找到指定 id 的任务。
    #[must_use]
    pub fn get(&self, id: u64) -> Option<&TaskRecord> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// 找到指定 id 的任务（可变）。
    pub fn get_mut(&mut self, id: u64) -> Option<&mut TaskRecord> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: u64) -> TaskRecord {
        TaskRecord {
            id,
            url: Url::parse("https://example.com/f.bin").unwrap(),
            config: DownloadConfig::default(),
            fd_path: None,
            final_path: None,
            status: TaskStatus::Pending,
        }
    }

    #[test]
    fn round_trips_through_toml() {
        let mut manifest = Manifest::default();
        let id = manifest.alloc_id();
        manifest.tasks.push(sample(id));

        let text = toml::to_string(&manifest).unwrap();
        assert!(
            text.contains("[[task]]"),
            "tasks must be a list of tables: {text}"
        );
        let back: Manifest = toml::from_str(&text).unwrap();
        assert_eq!(back.next_id, 1);
        assert_eq!(back.tasks.len(), 1);
        assert_eq!(back.tasks[0].id, 0);
        assert_eq!(back.tasks[0].status, TaskStatus::Pending);
    }

    #[test]
    fn fd_path_and_final_path_are_omitted_when_absent() {
        let mut manifest = Manifest::default();
        manifest.tasks.push(sample(0));
        let text = toml::to_string(&manifest).unwrap();
        assert!(
            !text.contains("fd_path"),
            "absent fd_path must be omitted: {text}"
        );
        assert!(
            !text.contains("final_path"),
            "absent final_path must be omitted: {text}"
        );
    }

    #[test]
    fn ids_are_unique_and_monotonic() {
        let mut manifest = Manifest::default();
        let a = manifest.alloc_id();
        let b = manifest.alloc_id();
        assert_eq!((a, b), (0, 1));
        assert_eq!(manifest.next_id, 2);
    }

    #[test]
    fn only_completed_is_terminal() {
        assert!(TaskStatus::Completed.is_terminal());
        assert!(!TaskStatus::Pending.is_terminal());
        assert!(!TaskStatus::Running.is_terminal());
        assert!(!TaskStatus::Paused.is_terminal());
        assert!(!TaskStatus::Failed.is_terminal());
    }
}

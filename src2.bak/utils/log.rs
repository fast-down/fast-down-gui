use crate::LOG_DIR;
use eyre::Context;
use std::fmt::Debug;
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, Registry, fmt, layer::SubscriberExt, util::SubscriberInitExt};

pub trait LogErr: Sized {
    /// 记录错误
    #[allow(clippy::return_self_not_must_use)]
    fn log_err(self, msg: &str) -> Self;
    /// 记录警告
    #[allow(clippy::return_self_not_must_use)]
    fn log_warn(self, msg: &str) -> Self;
}

impl<T, E: Debug> LogErr for Result<T, E> {
    fn log_err(self, msg: &str) -> Self {
        if let Err(e) = &self {
            tracing::error!(err = ?e, "{msg}");
        }
        self
    }
    fn log_warn(self, msg: &str) -> Self {
        if let Err(e) = &self {
            tracing::warn!(err = ?e, "{msg}");
        }
        self
    }
}

impl<T> LogErr for Option<T> {
    fn log_err(self, msg: &str) -> Self {
        if self.is_none() {
            tracing::error!("{msg}");
        }
        self
    }
    fn log_warn(self, msg: &str) -> Self {
        if self.is_none() {
            tracing::warn!("{msg}");
        }
        self
    }
}

/// # Errors
///
/// 创建日志出错时返回 Err
pub fn init_tracing() -> eyre::Result<WorkerGuard> {
    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("fd")
        .filename_suffix("log")
        .max_log_files(3)
        .build(&*LOG_DIR)
        .context("初始化日志失败")?;
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let filter = std::env::var("FD_LOG_LEVEL")
        .ok()
        .map(EnvFilter::from)
        .or_else(|| std::env::var("RUST_LOG").ok().map(EnvFilter::from))
        .unwrap_or_else(|| EnvFilter::new("info"));
    let std_layer = fmt::layer().pretty();
    let file_layer = fmt::layer().with_writer(non_blocking).with_ansi(false);

    Registry::default()
        .with(filter)
        .with(std_layer)
        .with(file_layer)
        .init();
    Ok(guard)
}

//! GUI 数据模型：从持久化配置投影出来、供 CPUI 界面直接编辑和展示的类型。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogType {
    AddTask,
    EditTask,
}

/// 完整的下载配置，覆盖 [`fast_down_api::Config`] 的每一个可设置字段。
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadConfig {
    pub save_dir: String,
    pub filename: String,
    pub parse_filename: bool,
    pub threads: i32,
    pub proxy: String,
    pub headers: String,
    pub min_chunk_size: i32,
    pub sync_all: bool,
    pub pre_alloc: bool,
    pub write_buffer_size: i32,
    pub cache_high_watermark: i32,
    pub cache_low_watermark: i32,
    pub write_queue_cap: i32,
    pub retry_gap_ms: i32,
    pub pull_timeout_ms: i32,
    pub stall_timeout_ms: i32,
    pub max_unproductive_attempts: i32,
    pub max_unproductive_pushes: i32,
    pub connect_timeout_ms: i32,
    pub prefetch_timeout_ms: i32,
    pub probe_timeout_ms: i32,
    pub probe_attempts: i32,
    pub probe_gap_ms: i32,
    pub progress_emit_gap_ms: i32,
    pub accept_invalid_certs: bool,
    pub accept_invalid_hostnames: bool,
    pub write_method: i32,
    pub retry_times: i32,
    pub ips: String,
    pub max_speculative: i32,
    pub chunk_window: i32,
    pub max_redirects: i32,
    pub cookie_store: bool,
    pub resume: bool,
    pub overwrite: bool,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        crate::persist::DownloadConfig::default().to_ui_download_config()
    }
}

/// GUI 自身的通用设置（不属于单个下载的配置）。
#[derive(Clone, Debug, PartialEq)]
pub struct GeneralConfig {
    pub max_concurrency: i32,
    pub auto_start: bool,
    pub exit_after_download: bool,
    pub ask_before_download: bool,
    pub skip_headers: String,
    pub run_as_admin: bool,
    pub register_browser: bool,
    pub default_start_mode: i32,
    /// 0 跟随系统，1 浅色，2 深色。
    pub appearance: i32,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        crate::persist::GeneralConfig::default().to_ui_general_config()
    }
}

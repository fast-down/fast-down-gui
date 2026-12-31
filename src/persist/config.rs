use crate::utils::parse_header_hashmap;
use fast_down_api::{Headers, PartialConfig, WriteMethod, fast_down::Proxy};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::PathBuf,
    time::Duration,
};

/// 从 UI 的 `int` 取一个正数（`<= 0` 时回退到 `fallback`）。
fn positive_usize(value: i32, fallback: usize) -> usize {
    usize::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

/// 从 UI 的 `int` 取一个非负数（负数按 0 处理）。
fn non_negative_usize(value: i32) -> usize {
    usize::try_from(value).unwrap_or(0)
}

/// 从 UI 的 `int` 取一个非负字节数。
fn non_negative_u64(value: i32) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// 从 UI 的 `int` 取一个非负 32 位计数。
fn non_negative_u32(value: i32) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

/// 把 `Duration` 序列化为毫秒整数，方便人工编辑配置文件。
mod duration_ms {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;

    pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(u64::try_from(value.as_millis()).unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        Ok(Duration::from_millis(u64::deserialize(deserializer)?))
    }
}

/// 完整的下载配置，覆盖 [`fast_down_api::Config`] 的每一个可设置字段。
///
/// 与 [`fast_down_api::PartialConfig`]（全 `Option`）不同，这里的每个字段都是
/// 具体值，作为「新建任务的默认配置」持久化在设置文件里；也可以作为单个任务的
/// 覆盖配置保存在 `tasks.toml` 中。
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DownloadConfig {
    /// 保存的文件夹。
    pub save_dir: PathBuf,
    /// 自定义文件名（`parse_filename` 为真时可使用占位符）。
    pub filename: String,
    /// 是否解析文件名模板。
    pub parse_filename: bool,
    /// 线程数。
    pub threads: usize,
    /// 代理设置。
    pub proxy: Proxy<String>,
    /// 自定义请求头。
    pub headers: HashMap<String, String>,
    /// 最小分片大小（字节）。
    pub min_chunk_size: u64,
    /// 是否在下载结束后把数据完全刷入磁盘。
    pub sync_all: bool,
    /// 是否在下载前预分配整个文件大小。
    pub pre_alloc: bool,
    /// 写入缓冲区大小（字节，仅 [`WriteMethod::Std`] 生效）。
    pub write_buffer_size: usize,
    /// 缓存高水位（字节，仅 [`WriteMethod::Std`] 生效）。
    pub cache_high_watermark: usize,
    /// 缓存低水位（字节，仅 [`WriteMethod::Std`] 生效）。
    pub cache_low_watermark: usize,
    /// 写入队列容量。
    pub write_queue_cap: usize,
    /// 请求失败后的默认重试间隔。
    #[serde(with = "duration_ms")]
    pub retry_gap: Duration,
    /// 拉取超时。
    #[serde(with = "duration_ms")]
    pub pull_timeout: Duration,
    /// 停滞超时：超过该时间没有进展则终止本次运行；`0` 表示关闭。
    #[serde(with = "duration_ms")]
    pub stall_timeout: Duration,
    /// 单流下载连续无进展重试上限；`0` 表示关闭。
    pub max_unproductive_attempts: u32,
    /// 写入端连续零进展推送上限；`0` 表示关闭。
    pub max_unproductive_pushes: u32,
    /// 建立连接超时。
    #[serde(with = "duration_ms")]
    pub connect_timeout: Duration,
    /// 元数据预取超时。
    #[serde(with = "duration_ms")]
    pub prefetch_timeout: Duration,
    /// 范围探测总超时。
    #[serde(with = "duration_ms")]
    pub probe_timeout: Duration,
    /// 范围探测尝试次数。
    pub probe_attempts: usize,
    /// 范围探测重试间隔。
    #[serde(with = "duration_ms")]
    pub probe_gap: Duration,
    /// 进度事件的最小发送间隔；`0` 表示关闭周期进度事件。
    #[serde(with = "duration_ms")]
    pub progress_emit_gap: Duration,
    /// 是否接受无效证书（危险）。
    pub accept_invalid_certs: bool,
    /// 是否接受无效主机名（危险）。
    pub accept_invalid_hostnames: bool,
    /// 写入方法。
    pub write_method: WriteMethod,
    /// 获取元数据的重试次数。
    pub retry_times: usize,
    /// 发送请求时使用的本地 IP 轮换池。
    pub local_address: Vec<IpAddr>,
    /// 冗余竞争线程数上限。
    pub max_speculative: usize,
    /// 块平滑窗口（字节）。
    pub chunk_window: u64,
    /// 最大重定向次数。
    pub max_redirects: usize,
    /// 是否启用 cookie 存储。
    pub cookie_store: bool,
    /// 是否尝试断点续传。
    pub resume: bool,
    /// 是否覆盖已存在的文件。
    pub overwrite: bool,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            save_dir: dirs::download_dir().unwrap_or_default(),
            filename: String::new(),
            parse_filename: false,
            threads: 32,
            proxy: Proxy::System,
            headers: HashMap::new(),
            min_chunk_size: 1024 * 1024,
            sync_all: false,
            pre_alloc: false,
            write_buffer_size: 16 * 1024 * 1024,
            cache_high_watermark: 16 * 1024 * 1024,
            cache_low_watermark: 8 * 1024 * 1024,
            write_queue_cap: 10240,
            retry_gap: Duration::from_millis(500),
            pull_timeout: Duration::from_secs(5),
            stall_timeout: Duration::from_secs(60),
            max_unproductive_attempts: 3,
            max_unproductive_pushes: 3,
            connect_timeout: Duration::from_secs(10),
            prefetch_timeout: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(10),
            probe_attempts: 3,
            probe_gap: Duration::from_millis(200),
            progress_emit_gap: Duration::from_millis(500),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            write_method: WriteMethod::Mmap,
            retry_times: 10,
            local_address: Vec::new(),
            max_speculative: 3,
            chunk_window: 8 * 1024,
            max_redirects: 20,
            cookie_store: false,
            resume: true,
            overwrite: false,
        }
    }
}

impl DownloadConfig {
    /// 投影到界面层可以编辑的形式（大字节数用 `int`，上限约 2 GiB）。
    #[must_use]
    pub fn to_ui_download_config(&self) -> crate::ui::DownloadConfig {
        crate::ui::DownloadConfig {
            save_dir: self.save_dir.to_string_lossy().as_ref().into(),
            filename: self.filename.as_str().into(),
            parse_filename: self.parse_filename,
            threads: self.threads as i32,
            proxy: match self.proxy.as_deref() {
                Proxy::No => "null",
                Proxy::System => "",
                Proxy::Custom(proxy) => proxy,
            }
            .into(),
            headers: self
                .headers
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join("\n"),
            min_chunk_size: self.min_chunk_size as i32,
            sync_all: self.sync_all,
            pre_alloc: self.pre_alloc,
            write_buffer_size: self.write_buffer_size as i32,
            cache_high_watermark: self.cache_high_watermark as i32,
            cache_low_watermark: self.cache_low_watermark as i32,
            write_queue_cap: self.write_queue_cap as i32,
            retry_gap_ms: self.retry_gap.as_millis() as i32,
            pull_timeout_ms: self.pull_timeout.as_millis() as i32,
            stall_timeout_ms: self.stall_timeout.as_millis() as i32,
            max_unproductive_attempts: self.max_unproductive_attempts as i32,
            max_unproductive_pushes: self.max_unproductive_pushes as i32,
            connect_timeout_ms: self.connect_timeout.as_millis() as i32,
            prefetch_timeout_ms: self.prefetch_timeout.as_millis() as i32,
            probe_timeout_ms: self.probe_timeout.as_millis() as i32,
            probe_attempts: self.probe_attempts as i32,
            probe_gap_ms: self.probe_gap.as_millis() as i32,
            progress_emit_gap_ms: self.progress_emit_gap.as_millis() as i32,
            accept_invalid_certs: self.accept_invalid_certs,
            accept_invalid_hostnames: self.accept_invalid_hostnames,
            write_method: match self.write_method {
                WriteMethod::Mmap => 0,
                WriteMethod::Std => 1,
            },
            retry_times: self.retry_times as i32,
            ips: self
                .local_address
                .iter()
                .map(|addr| addr.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            max_speculative: self.max_speculative as i32,
            chunk_window: self.chunk_window as i32,
            max_redirects: self.max_redirects as i32,
            cookie_store: self.cookie_store,
            resume: self.resume,
            overwrite: self.overwrite,
        }
    }

    /// 转换成 [`fast_down_api`] 需要的 [`PartialConfig`]，每个字段都显式设置。
    #[must_use]
    pub fn to_partial_config(&self) -> PartialConfig {
        PartialConfig {
            save_dir: Some(self.save_dir.clone()),
            filename: if self.filename.is_empty() {
                None
            } else {
                Some(self.filename.clone())
            },
            parse_filename: Some(self.parse_filename),
            threads: Some(self.threads),
            proxy: Some(self.proxy.clone()),
            headers: if self.headers.is_empty() {
                None
            } else {
                Some(Headers::from(self.headers.clone()))
            },
            min_chunk_size: Some(self.min_chunk_size),
            sync_all: Some(self.sync_all),
            pre_alloc: Some(self.pre_alloc),
            write_buffer_size: Some(self.write_buffer_size),
            cache_high_watermark: Some(self.cache_high_watermark),
            cache_low_watermark: Some(self.cache_low_watermark),
            write_queue_cap: Some(self.write_queue_cap),
            retry_gap: Some(self.retry_gap),
            pull_timeout: Some(self.pull_timeout),
            stall_timeout: Some(self.stall_timeout),
            max_unproductive_attempts: Some(self.max_unproductive_attempts),
            max_unproductive_pushes: Some(self.max_unproductive_pushes),
            connect_timeout: Some(self.connect_timeout),
            prefetch_timeout: Some(self.prefetch_timeout),
            probe_timeout: Some(self.probe_timeout),
            probe_attempts: Some(self.probe_attempts),
            probe_gap: Some(self.probe_gap),
            progress_emit_gap: Some(self.progress_emit_gap),
            accept_invalid_certs: Some(self.accept_invalid_certs),
            accept_invalid_hostnames: Some(self.accept_invalid_hostnames),
            write_method: Some(self.write_method.clone()),
            retry_times: Some(self.retry_times),
            local_address: if self.local_address.is_empty() {
                None
            } else {
                Some(self.local_address.clone())
            },
            max_speculative: Some(self.max_speculative),
            chunk_window: Some(self.chunk_window),
            max_redirects: Some(self.max_redirects),
            cookie_store: Some(self.cookie_store),
            resume: Some(self.resume),
            overwrite: Some(self.overwrite),
            ..Default::default()
        }
    }
}

impl From<&crate::ui::DownloadConfig> for DownloadConfig {
    fn from(value: &crate::ui::DownloadConfig) -> Self {
        let default = Self::default();
        Self {
            save_dir: if value.save_dir.is_empty() {
                default.save_dir
            } else {
                value.save_dir.as_str().into()
            },
            filename: value.filename.to_string(),
            parse_filename: value.parse_filename,
            threads: positive_usize(value.threads, default.threads),
            proxy: match value.proxy.as_str() {
                "" => Proxy::System,
                "null" => Proxy::No,
                proxy => Proxy::Custom(proxy.to_string()),
            },
            headers: parse_header_hashmap(&value.headers),
            min_chunk_size: non_negative_u64(value.min_chunk_size),
            sync_all: value.sync_all,
            pre_alloc: value.pre_alloc,
            write_buffer_size: non_negative_usize(value.write_buffer_size),
            cache_high_watermark: non_negative_usize(value.cache_high_watermark),
            cache_low_watermark: non_negative_usize(value.cache_low_watermark),
            write_queue_cap: positive_usize(value.write_queue_cap, default.write_queue_cap),
            retry_gap: Duration::from_millis(non_negative_u64(value.retry_gap_ms)),
            pull_timeout: Duration::from_millis(non_negative_u64(value.pull_timeout_ms)),
            stall_timeout: Duration::from_millis(non_negative_u64(value.stall_timeout_ms)),
            max_unproductive_attempts: non_negative_u32(value.max_unproductive_attempts),
            max_unproductive_pushes: non_negative_u32(value.max_unproductive_pushes),
            connect_timeout: Duration::from_millis(non_negative_u64(value.connect_timeout_ms)),
            prefetch_timeout: Duration::from_millis(non_negative_u64(value.prefetch_timeout_ms)),
            probe_timeout: Duration::from_millis(non_negative_u64(value.probe_timeout_ms)),
            probe_attempts: non_negative_usize(value.probe_attempts),
            probe_gap: Duration::from_millis(non_negative_u64(value.probe_gap_ms)),
            progress_emit_gap: Duration::from_millis(non_negative_u64(value.progress_emit_gap_ms)),
            accept_invalid_certs: value.accept_invalid_certs,
            accept_invalid_hostnames: value.accept_invalid_hostnames,
            write_method: match value.write_method {
                1 => WriteMethod::Std,
                _ => WriteMethod::Mmap,
            },
            retry_times: non_negative_usize(value.retry_times),
            local_address: value
                .ips
                .as_str()
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect(),
            max_speculative: non_negative_usize(value.max_speculative),
            chunk_window: non_negative_u64(value.chunk_window),
            max_redirects: non_negative_usize(value.max_redirects),
            cookie_store: value.cookie_store,
            resume: value.resume,
            overwrite: value.overwrite,
        }
    }
}

/// GUI 自身的通用设置（不属于单个下载的配置）。
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GeneralConfig {
    /// 同时下载的任务数（队列并发）。
    pub max_concurrency: usize,
    /// 是否随系统自动启动。
    pub auto_start: bool,
    /// 下载全部完成后，若处于托盘则自动退出。
    pub exit_after_download: bool,
    /// 外部调用下载前是否弹窗确认。
    pub ask_before_download: bool,
    /// 外部调用时忽略的请求头（小写）。
    pub skip_headers: HashSet<String>,
    /// 下次启动时以管理员身份运行（仅 Windows）。
    pub run_as_admin: bool,
    /// 下次启动时注册浏览器扩展的 Native Messaging。
    pub register_browser: bool,
    /// 默认的启动模式（见 `StartModeRepr`）。
    pub default_start_mode: u8,
    /// 界面外观：0 跟随系统，1 浅色，2 深色。
    pub appearance: u8,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 3,
            auto_start: false,
            exit_after_download: false,
            ask_before_download: false,
            skip_headers: HashSet::new(),
            run_as_admin: false,
            register_browser: false,
            default_start_mode: 0,
            appearance: 0,
        }
    }
}

impl From<&crate::ui::GeneralConfig> for GeneralConfig {
    fn from(value: &crate::ui::GeneralConfig) -> Self {
        Self {
            max_concurrency: positive_usize(value.max_concurrency, Self::default().max_concurrency),
            auto_start: value.auto_start,
            exit_after_download: value.exit_after_download,
            ask_before_download: value.ask_before_download,
            skip_headers: value
                .skip_headers
                .split('\n')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
            run_as_admin: value.run_as_admin,
            register_browser: value.register_browser,
            default_start_mode: u8::try_from(value.default_start_mode).unwrap_or(0),
            appearance: u8::try_from(value.appearance).unwrap_or(0).min(2),
        }
    }
}

impl GeneralConfig {
    #[must_use]
    pub fn to_ui_general_config(&self) -> crate::ui::GeneralConfig {
        crate::ui::GeneralConfig {
            max_concurrency: self.max_concurrency as i32,
            auto_start: self.auto_start,
            exit_after_download: self.exit_after_download,
            ask_before_download: self.ask_before_download,
            skip_headers: {
                let mut v: Vec<String> = self.skip_headers.iter().cloned().collect();
                v.sort();
                v.join("\n")
            },
            run_as_admin: self.run_as_admin,
            register_browser: self.register_browser,
            default_start_mode: i32::from(self.default_start_mode),
            appearance: i32::from(self.appearance),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DownloadConfig, GeneralConfig};

    #[test]
    fn ui_round_trip_preserves_every_field() {
        let original = DownloadConfig {
            filename: "custom.bin".into(),
            threads: 7,
            min_chunk_size: 4096,
            sync_all: true,
            pre_alloc: true,
            cache_high_watermark: 2 * 1024 * 1024,
            cache_low_watermark: 1024 * 1024,
            max_redirects: 5,
            cookie_store: true,
            overwrite: true,
            resume: false,
            stall_timeout: std::time::Duration::from_secs(30),
            max_unproductive_attempts: 5,
            max_unproductive_pushes: 4,
            connect_timeout: std::time::Duration::from_secs(8),
            prefetch_timeout: std::time::Duration::from_secs(20),
            probe_timeout: std::time::Duration::from_secs(4),
            probe_attempts: 2,
            probe_gap: std::time::Duration::from_millis(150),
            ..DownloadConfig::default()
        };
        let ui = original.to_ui_download_config();
        let back = DownloadConfig::from(&ui);
        assert_eq!(back, original, "the editor must round-trip every field");
    }

    #[test]
    fn negative_ui_values_do_not_expand_to_large_unsigned_values() {
        let mut ui = DownloadConfig::default().to_ui_download_config();
        ui.threads = -1;
        ui.min_chunk_size = -1;
        ui.write_buffer_size = -1;
        ui.write_queue_cap = -1;
        ui.retry_gap_ms = -1;
        ui.pull_timeout_ms = -1;
        ui.stall_timeout_ms = -1;
        ui.max_unproductive_attempts = -1;
        ui.max_unproductive_pushes = -1;
        ui.connect_timeout_ms = -1;
        ui.prefetch_timeout_ms = -1;
        ui.probe_timeout_ms = -1;
        ui.probe_attempts = -1;
        ui.probe_gap_ms = -1;
        ui.progress_emit_gap_ms = -1;
        ui.max_speculative = -1;
        ui.retry_times = -1;
        ui.chunk_window = -1;

        let config = DownloadConfig::from(&ui);
        assert_eq!(config.threads, DownloadConfig::default().threads);
        assert_eq!(config.min_chunk_size, 0);
        assert_eq!(config.write_buffer_size, 0);
        assert_eq!(
            config.write_queue_cap,
            DownloadConfig::default().write_queue_cap
        );
        assert_eq!(config.retry_gap.as_millis(), 0);
        assert_eq!(config.pull_timeout.as_millis(), 0);
        assert_eq!(config.stall_timeout.as_millis(), 0);
        assert_eq!(config.max_unproductive_attempts, 0);
        assert_eq!(config.max_unproductive_pushes, 0);
        assert_eq!(config.connect_timeout.as_millis(), 0);
        assert_eq!(config.prefetch_timeout.as_millis(), 0);
        assert_eq!(config.probe_timeout.as_millis(), 0);
        assert_eq!(config.probe_attempts, 0);
        assert_eq!(config.probe_gap.as_millis(), 0);
        assert_eq!(config.progress_emit_gap.as_millis(), 0);
        assert_eq!(config.max_speculative, 0);
        assert_eq!(config.retry_times, 0);
        assert_eq!(config.chunk_window, 0);

        let mut general_ui = GeneralConfig::default().to_ui_general_config();
        general_ui.max_concurrency = -1;
        let general = GeneralConfig::from(&general_ui);
        assert_eq!(
            general.max_concurrency,
            GeneralConfig::default().max_concurrency
        );
    }

    #[test]
    fn partial_config_sets_every_exposed_field() {
        let config = DownloadConfig::default();
        let partial = config.to_partial_config();
        assert!(partial.save_dir.is_some());
        assert!(partial.threads.is_some());
        assert!(partial.proxy.is_some());
        assert!(partial.min_chunk_size.is_some());
        assert!(partial.sync_all.is_some());
        assert!(partial.pre_alloc.is_some());
        assert!(partial.write_buffer_size.is_some());
        assert!(partial.cache_high_watermark.is_some());
        assert!(partial.cache_low_watermark.is_some());
        assert!(partial.write_queue_cap.is_some());
        assert!(partial.retry_gap.is_some());
        assert!(partial.pull_timeout.is_some());
        assert!(partial.stall_timeout.is_some());
        assert!(partial.max_unproductive_attempts.is_some());
        assert!(partial.max_unproductive_pushes.is_some());
        assert!(partial.connect_timeout.is_some());
        assert!(partial.prefetch_timeout.is_some());
        assert!(partial.probe_timeout.is_some());
        assert!(partial.probe_attempts.is_some());
        assert!(partial.probe_gap.is_some());
        assert!(partial.progress_emit_gap.is_some());
        assert!(partial.accept_invalid_certs.is_some());
        assert!(partial.accept_invalid_hostnames.is_some());
        assert!(partial.write_method.is_some());
        assert!(partial.retry_times.is_some());
        assert!(partial.max_speculative.is_some());
        assert!(partial.chunk_window.is_some());
        assert!(partial.max_redirects.is_some());
        assert!(partial.cookie_store.is_some());
        assert!(partial.resume.is_some());
        assert!(partial.overwrite.is_some());
        // 进度字段保持为空：它是 `.fd` 的续传记录，不是用户设置。
        assert!(partial.downloaded_chunk.is_none());
    }

    #[test]
    fn settings_file_with_missing_fields_uses_current_defaults() {
        // 旧版本写下的设置文件缺少新字段（如 sync_all / cookie_store / max_redirects）。
        // serde 的 `#[serde(default)]` 必须让它们回退到当前默认值，而不是解析失败。
        let legacy = r#"
[download_config]
save_dir = "C:\\Downloads"
threads = 4

[general_config]
max_concurrency = 5
"#;
        #[derive(serde::Deserialize)]
        struct View {
            #[serde(default)]
            download_config: DownloadConfig,
            #[serde(default)]
            general_config: GeneralConfig,
        }
        let parsed: View = toml::from_str(legacy).unwrap();
        let download = parsed.download_config;
        assert_eq!(download.threads, 4);
        assert_eq!(download.sync_all, DownloadConfig::default().sync_all);
        assert_eq!(
            download.cookie_store,
            DownloadConfig::default().cookie_store
        );
        assert_eq!(
            download.max_redirects,
            DownloadConfig::default().max_redirects
        );
        assert_eq!(
            download.stall_timeout,
            DownloadConfig::default().stall_timeout
        );
        assert_eq!(
            download.max_unproductive_pushes,
            DownloadConfig::default().max_unproductive_pushes
        );
        assert_eq!(
            download.probe_attempts,
            DownloadConfig::default().probe_attempts
        );
        assert_eq!(parsed.general_config.max_concurrency, 5);
        assert_eq!(
            parsed.general_config.default_start_mode,
            GeneralConfig::default().default_start_mode
        );
    }
}

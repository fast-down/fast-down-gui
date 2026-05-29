use inherit_config::InheritConfig;
use serde::{Deserialize, Serialize};
use std::{ops::Range, path::PathBuf, time::Duration};
use url::Url;

use super::{DownloadConfig, PartialDownloadConfig, Status};

#[derive(InheritConfig, Clone, Debug, Serialize, Deserialize)]
pub struct EntryData {
    pub file_name: String,
    pub file_path: PathBuf,
    pub file_size: u64,
    pub file_id: String,

    #[serde(skip)]
    #[config(partial_attr(serde(skip)))]
    pub progress: Vec<Range<u64>>,

    #[serde(with = "humantime_serde")]
    #[config(partial_attr(serde(with = "humantime_serde")))]
    pub elapsed: Duration,

    #[config(default_t = Url::parse("https://example.com").unwrap())]
    pub url: Url,
    #[config(nest)]
    pub config: DownloadConfig,
    pub status: Status,
}

impl EntryData {
    pub fn to_ui_entry_data(&self, gid: i32) -> crate::UiEntryData {
        crate::UiEntryData {
            gid,
            filename: self.file_name.as_str().into(),
            path: self.file_path.to_string_lossy().as_ref().into(),
            status: crate::UiStatus::Paused,
            speed: Default::default(),
            avg_speed: Default::default(),
            time: Default::default(),
            remaining_time: Default::default(),
            downloaded: Default::default(),
            total: crate::fmt::format_size(self.file_size as f64).into(),
            percentage: Default::default(),
            remaining_size: Default::default(),
            error: Default::default(),
            progress: Default::default(),
        }
    }

    pub fn progress_path(&self) -> PathBuf {
        let mut path = self.file_path.clone();
        let ext = match path.extension() {
            Some(e) => {
                let mut s = e.to_string_lossy().to_string();
                s.push_str(".fd");
                s
            }
            None => "fd".to_string(),
        };
        path.set_extension(ext);
        path
    }

    pub fn save_progress(&self) -> eyre::Result<()> {
        if !self.file_path.parent().is_some_and(|p| p.exists()) {
            return Ok(());
        }
        let bytes = crate::utils::ranges_to_bytes_vec(&self.progress);
        std::fs::write(self.progress_path(), bytes)?;
        Ok(())
    }

    pub fn load_progress(&mut self) {
        let path = self.progress_path();
        if let Ok(bytes) = std::fs::read(&path) {
            self.progress = crate::utils::ranges_from_bytes(&bytes);
        }
    }
}

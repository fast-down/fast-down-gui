use super::{DownloadConfig, PartialDownloadConfig};
use crate::{
    UiStatus,
    fmt::{format_size, format_time},
};
use fast_down_ffi::Total;
use inherit_config::InheritConfig;
use serde::{Deserialize, Serialize};
use slint::SharedString;
use std::{ops::Range, path::PathBuf, rc::Rc, time::Duration};
use url::Url;

#[derive(Debug, Clone, InheritConfig)]
pub struct EntryData {
    #[config(default_t = Url::parse("").unwrap())]
    pub url: Url,

    pub file_name: SharedString,
    pub file_path: PathBuf,
    pub file_size: u64,
    pub etag: Option<SharedString>,
    pub status: Status,

    #[config(partial_attr(serde(skip)))]
    pub progress: Vec<Range<u64>>,

    #[config(partial_attr(serde(with = "humantime_serde")))]
    pub elapsed: Duration,

    #[config(nest)]
    pub config: DownloadConfig,
}

impl EntryData {
    pub fn to_ui_entry_data(&self, gid: i32) -> crate::UiEntryData {
        let downloaded = self.progress.total();
        let elapsed = self.elapsed.as_secs_f64();
        let speed = if elapsed > 0.0 {
            downloaded as f64 / elapsed
        } else {
            0.0
        };
        let remaining_size = self.file_size.saturating_sub(downloaded);
        let remaining_time = if speed > 0.0 {
            remaining_size as f64 / speed
        } else {
            0.0
        };
        let percentage = format!("{:.2}%", downloaded as f64 / self.file_size as f64 * 100.0);
        let total_f = self.file_size as f32;
        let progress: slint::ModelRc<crate::UiProgress> = if total_f > 0.0 {
            Rc::new(slint::VecModel::from_iter(self.progress.iter().map(|r| {
                crate::UiProgress {
                    start: r.start as f32 / total_f,
                    width: r.total() as f32 / total_f,
                }
            })))
            .into()
        } else {
            Default::default()
        };

        crate::UiEntryData {
            gid,
            filename: self.file_name.clone(),
            path: self.file_path.to_string_lossy().as_ref().into(),
            status: self.status.to_ui_state(),
            speed: format!("{}/s", format_size(speed)).into(),
            avg_speed: format!("{}/s", format_size(speed)).into(),
            time: format_time(self.elapsed.as_secs()).into(),
            remaining_time: format_time(remaining_time as u64).into(),
            downloaded: format_size(downloaded as f64).into(),
            total: format_size(self.file_size as f64).into(),
            percentage: percentage.into(),
            remaining_size: format_size(remaining_size as f64).into(),
            error: SharedString::new(),
            progress,
        }
    }

    pub fn progress_path(&self) -> PathBuf {
        self.file_path.with_added_extension("fd")
    }

    pub fn save_progress(&self) -> eyre::Result<()> {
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    #[default]
    Paused,
    Completed,
    Error,
}

impl Status {
    pub fn to_ui_state(&self) -> UiStatus {
        match self {
            Self::Paused => UiStatus::Paused,
            Self::Completed => UiStatus::Completed,
            Self::Error => UiStatus::Error,
        }
    }
}

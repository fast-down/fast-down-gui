mod config;
mod entry;
mod status;

pub use config::*;
pub use entry::*;
pub use status::*;

use slint::SharedString;
use std::{ops::Range, time::Duration};

pub struct ProgressInfo {
    pub downloaded: SharedString,
    pub speed: SharedString,
    pub avg_speed: SharedString,
    pub time: SharedString,
    pub remaining_time: SharedString,
    pub remaining_size: SharedString,
    pub percentage: SharedString,
    pub elapsed: Duration,
    pub progress: Vec<Range<u64>>,
}

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Debug, Default)]
pub struct SettingsData {
    #[serde(default)]
    pub download_config: DownloadConfig,
    #[serde(default)]
    pub general_config: GeneralConfig,
    #[serde(skip)]
    pub is_dirty: bool,
}

#[derive(Debug, Default)]
pub struct TaskData {
    pub tasks: HashMap<i32, EntryData>,
    pub max_gid: i32,
    pub is_dirty: bool,
}

impl Serialize for TaskData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(1))?;
        struct Entries<'a>(&'a HashMap<i32, EntryData>);
        impl Serialize for Entries<'_> {
            fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                use inherit_config::ConfigLayer;
                let mut seq = s.serialize_seq(Some(self.0.len()))?;
                for entry in self.0.values() {
                    let partial = PartialEntryData::from_full(entry.clone());
                    seq.serialize_element(&partial)?;
                }
                seq.end()
            }
        }
        map.serialize_entry("tasks", &Entries(&self.tasks))?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for TaskData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use inherit_config::ConfigLayer;
        #[derive(Deserialize)]
        struct Helper {
            #[serde(default)]
            tasks: Vec<PartialEntryData>,
        }
        let helper = Helper::deserialize(deserializer)?;
        let mut max_gid = 0;
        let tasks = helper
            .tasks
            .into_iter()
            .map(|partial| {
                let mut entry = partial.build();
                entry.load_progress();
                let gid = max_gid;
                max_gid += 1;
                (gid, entry)
            })
            .collect();
        Ok(TaskData {
            tasks,
            max_gid,
            is_dirty: false,
        })
    }
}

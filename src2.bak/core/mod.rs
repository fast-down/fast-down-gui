pub(crate) mod settings;
pub(crate) mod tasks;
pub(crate) mod download;
pub(crate) mod app;

pub use settings::*;
pub use download::*;

// Re-export specific types (avoiding ambiguous glob re-exports)
pub use tasks::{
    NextGid, InitEntry, UpdateEntry, UpdateStatus, RemoveEntry as TaskRemoveEntry,
    FlushTasks, GetEntry, GetAllEntries, TaskActor,
};
pub use app::{
    ShowWakeup, Exit, ConfigChange, AddTask, StartAll, StartEntry, PauseEntry, PauseAll,
    RemoveEntry, RemoveAll, AppSupervisor, UiBridge,
};

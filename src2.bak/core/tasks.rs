use actix::prelude::*;
use std::{ops::Range, time::Duration};
use tracing::{error, info};

use crate::store::{EntryData, Status, TaskData};
use crate::TASKS_PATH;

pub struct NextGid;
impl Message for NextGid {
    type Result = i32;
}

pub struct InitEntry(pub i32, pub EntryData);
impl Message for InitEntry {
    type Result = ();
}

pub struct UpdateEntry(pub i32, pub Vec<Range<u64>>, pub Duration);
impl Message for UpdateEntry {
    type Result = ();
}

pub struct UpdateStatus(pub i32, pub Status);
impl Message for UpdateStatus {
    type Result = ();
}

pub struct RemoveEntry(pub i32);
impl Message for RemoveEntry {
    type Result = ();
}

pub struct GetEntry(pub i32);
impl Message for GetEntry {
    type Result = Option<EntryData>;
}

pub struct GetAllEntries;
impl Message for GetAllEntries {
    type Result = Vec<(i32, EntryData)>;
}

pub struct FlushTasks;
impl Message for FlushTasks {
    type Result = eyre::Result<()>;
}

pub struct TaskActor {
    pub data: TaskData,
}

impl TaskActor {
    pub async fn load() -> Self {
        let content = tokio::fs::read(&*TASKS_PATH)
            .await
            .unwrap_or_default();
        let data: TaskData = toml::from_slice(&content).unwrap_or_default();
        Self { data }
    }

    fn flush_sync(&mut self) -> eyre::Result<()> {
        if self.data.is_dirty {
            info!("tasks 自动保存中……");
            let str = toml::to_string_pretty(&self.data)?;
            path_helper::safe_replace(&TASKS_PATH, str.as_bytes())?;
            info!("tasks 保存成功");
            self.data.is_dirty = false;
        }
        Ok(())
    }
}

impl Actor for TaskActor {
    type Context = Context<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        ctx.run_interval(Duration::from_secs(5), |act, _ctx| {
            if let Err(e) = act.flush_sync() {
                error!(err = ?e, "tasks 自动保存失败");
            }
        });
    }
    fn stopping(&mut self, _ctx: &mut Self::Context) -> Running {
        let _ = self.flush_sync();
        Running::Stop
    }
}

impl Handler<NextGid> for TaskActor {
    type Result = MessageResult<NextGid>;
    fn handle(&mut self, _msg: NextGid, _ctx: &mut Self::Context) -> Self::Result {
        let gid = self.data.max_gid;
        self.data.max_gid += 1;
        MessageResult(gid)
    }
}

impl Handler<InitEntry> for TaskActor {
    type Result = ();
    fn handle(&mut self, msg: InitEntry, _ctx: &mut Self::Context) {
        let _ = msg.1.save_progress();
        self.data.tasks.insert(msg.0, msg.1);
        self.data.is_dirty = true;
    }
}

impl Handler<UpdateEntry> for TaskActor {
    type Result = ();
    fn handle(&mut self, msg: UpdateEntry, _ctx: &mut Self::Context) {
        if let Some(entry) = self.data.tasks.get_mut(&msg.0) {
            entry.progress = msg.1;
            entry.elapsed = msg.2;
            self.data.is_dirty = true;
            let _ = entry.save_progress();
        }
    }
}

impl Handler<UpdateStatus> for TaskActor {
    type Result = ();
    fn handle(&mut self, msg: UpdateStatus, _ctx: &mut Self::Context) {
        if let Some(entry) = self.data.tasks.get_mut(&msg.0) {
            entry.status = msg.1;
            self.data.is_dirty = true;
        }
    }
}

impl Handler<RemoveEntry> for TaskActor {
    type Result = ();
    fn handle(&mut self, msg: RemoveEntry, _ctx: &mut Self::Context) {
        self.data.tasks.remove(&msg.0);
        self.data.is_dirty = true;
    }
}

impl Handler<GetEntry> for TaskActor {
    type Result = MessageResult<GetEntry>;
    fn handle(&mut self, msg: GetEntry, _ctx: &mut Self::Context) -> Self::Result {
        MessageResult(self.data.tasks.get(&msg.0).cloned())
    }
}

impl Handler<GetAllEntries> for TaskActor {
    type Result = MessageResult<GetAllEntries>;
    fn handle(&mut self, _msg: GetAllEntries, _ctx: &mut Self::Context) -> Self::Result {
        MessageResult(self.data.tasks.iter().map(|(k, v)| (*k, v.clone())).collect())
    }
}

impl Handler<FlushTasks> for TaskActor {
    type Result = eyre::Result<()>;
    fn handle(&mut self, _msg: FlushTasks, _ctx: &mut Self::Context) -> Self::Result {
        self.flush_sync()
    }
}

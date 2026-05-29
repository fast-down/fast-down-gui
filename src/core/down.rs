use crate::{core::TaskSet, store::DownloadConfig};
use actix::prelude::*;
use slint::SharedString;

pub struct DownActor {
    task_set: TaskSet<i32>,
}

impl Actor for DownActor {
    type Context = Context<Self>;
}

#[derive(Debug, Message)]
#[rtype(result = "()")]
pub struct AddTask {
    url: SharedString,
    download_config: DownloadConfig,
}

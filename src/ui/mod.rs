// pub struct UiActor {}
// impl Actor for UiActor {
//     type Context = Context<Self>;
// }
// impl UiActor {
//     pub fn new() -> Self {
//         Self {}
//     }
// }

use actix::prelude::*;
use slint::SharedString;

#[derive(Debug, Message)]
#[rtype(result = "()")]
pub struct DownloadInfo {
    pub gid: i32,
    pub filename: SharedString,
    pub path: SharedString,
    pub threads: usize,
    pub total_size: u64,
}

#[derive(Debug, Message)]
#[rtype(result = "()")]
pub struct UpdateCurSize {
    pub gid: i32,
    pub size: u64,
}

#[derive(Debug, Message)]
#[rtype(result = "()")]
pub struct UpdateTotalSize {
    pub gid: i32,
    pub size: u64,
}

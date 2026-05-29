use actix::prelude::*;
use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions,
    tokio::{Stream, prelude::*},
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tracing::{error, info};

use crate::core::app::{AppSupervisor, ShowWakeup};
use url::Url;

pub const NS_NAME: &str = "top.s121.fd.sock";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadOptions {
    pub url: Url,
    pub headers: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum IpcMessage {
    WakeUp,
    Download(DownloadOptions),
}

pub struct IpcActor {
    app: Addr<AppSupervisor>,
}

impl IpcActor {
    pub fn new(app: Addr<AppSupervisor>) -> Self {
        Self { app }
    }
}

impl Actor for IpcActor {
    type Context = Context<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        let app = self.app.clone();
        ctx.wait(
            async move {
                if let Err(e) = init_ipc(app).await {
                    error!(err = ?e, "IPC 初始化失败");
                }
            }
            .into_actor(self),
        );
    }
}

async fn init_ipc(app: Addr<AppSupervisor>) -> eyre::Result<()> {
    let ns_name = NS_NAME.to_ns_name::<GenericNamespaced>()?;
    let mut options = ListenerOptions::new().name(ns_name).try_overwrite(true);
    #[cfg(windows)]
    {
        use interprocess::os::windows::{
            local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
        };
        use widestring::U16CString;
        let sddl = U16CString::from_str("D:(A;;GA;;;WD)")?;
        let sd = SecurityDescriptor::deserialize(&sddl)?;
        options = options.security_descriptor(sd);
    }
    let listener = options.create_tokio()?;

    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok(conn) => {
                    let app = app.clone();
                    tokio::spawn(async move {
                        let mut reader = BufReader::new(conn);
                        let mut buffer = String::new();
                        if reader.read_line(&mut buffer).await.is_ok()
                            && let Ok(msg) = serde_json::from_str::<IpcMessage>(&buffer)
                        {
                            match msg {
                                IpcMessage::WakeUp => {
                                    info!("收到唤醒信号");
                                    app.do_send(ShowWakeup);
                                }
                                IpcMessage::Download(opts) => {
                                    info!("收到外部下载请求: {}", opts.url);
                                    app.do_send(crate::core::app::ShowWakeup);
                                }
                            }
                        }
                    });
                }
                Err(e) => error!(err = ?e, "监听连接出错"),
            }
        }
    });
    Ok(())
}

pub async fn check_ipc_and_wake() -> eyre::Result<()> {
    let ns_name = NS_NAME.to_ns_name::<GenericNamespaced>()?;
    if let Ok(mut stream) = Stream::connect(ns_name).await {
        info!("发现已有实例，正在发送唤醒信号...");
        let msg = IpcMessage::WakeUp;
        if let Ok(json) = serde_json::to_string(&msg) {
            let _ = stream.write_all(format!("{json}\n").as_bytes()).await;
        }
        std::process::exit(0);
    }
    Ok(())
}

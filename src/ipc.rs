use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions,
    tokio::{Stream, prelude::*},
};
use serde::{Deserialize, Serialize};
use std::process::exit;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use url::Url;

pub const NS_NAME: &str = "top.s121.fd.sock";
const MAX_IPC_MESSAGE_SIZE: usize = 1024 * 1024;
const IPC_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(windows)]
const IPC_SDDL: &str = "D:P(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IpcResponse {
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    fn accepted() -> Self {
        Self {
            accepted: true,
            error: None,
        }
    }

    fn rejected(error: impl Into<String>) -> Self {
        Self {
            accepted: false,
            error: Some(error.into()),
        }
    }
}

fn decode_ipc_message(buffer: &str) -> Option<IpcMessage> {
    if buffer.len() > MAX_IPC_MESSAGE_SIZE {
        return None;
    }
    serde_json::from_str(buffer).ok()
}

fn decode_ipc_response(buffer: &str) -> Option<IpcResponse> {
    if buffer.len() > MAX_IPC_MESSAGE_SIZE {
        return None;
    }
    serde_json::from_str(buffer).ok()
}

pub async fn send_message_and_wait_ack(
    mut stream: Stream,
    message: &IpcMessage,
) -> color_eyre::Result<()> {
    let json = serde_json::to_string(message)?;
    stream.write_all(format!("{json}\n").as_bytes()).await?;

    let mut reader = BufReader::new(stream).take(MAX_IPC_MESSAGE_SIZE as u64 + 1);
    let mut buffer = String::new();
    tokio::time::timeout(IPC_READ_TIMEOUT, reader.read_line(&mut buffer))
        .await
        .map_err(|_| color_eyre::eyre::eyre!("IPC 响应超时"))??;
    let response = decode_ipc_response(&buffer)
        .ok_or_else(|| color_eyre::eyre::eyre!("IPC 响应无效或超过大小限制"))?;
    if response.accepted {
        Ok(())
    } else {
        Err(color_eyre::eyre::eyre!(
            response.error.unwrap_or_else(|| "IPC 请求被拒绝".into())
        ))
    }
}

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

/// 这是用户正常双击运行软件时，检查是否已经有在运行的实例
pub async fn check_ipc_and_wake() -> color_eyre::Result<()> {
    let ns_name = NS_NAME.to_ns_name::<GenericNamespaced>()?;
    if let Ok(stream) = Stream::connect(ns_name).await {
        tracing::info!("发现已有实例，正在发送唤醒信号...");
        if send_message_and_wait_ack(stream, &IpcMessage::WakeUp)
            .await
            .is_ok()
        {
            exit(0);
        }
    }
    Ok(())
}

/// 监听其他实例（或浏览器代理进程）发来的 IPC 请求。
///
/// 每条消息通过 `on_message` 交给调用方（通常在 Tokio 后台任务线程上），
/// 由调用方写入共享状态并用 CPUI 的 [`Waker`](cpui::Waker) 唤醒界面线程。
/// 必须在 Tokio runtime 上下文内调用。
pub fn init_ipc<F>(on_message: F) -> color_eyre::Result<()>
where
    F: Fn(IpcMessage) + Send + Sync + 'static,
{
    let ns_name = NS_NAME.to_ns_name::<GenericNamespaced>()?;
    #[allow(unused_mut)]
    let mut options = ListenerOptions::new().name(ns_name).try_overwrite(true);
    #[cfg(windows)]
    {
        use interprocess::os::windows::{
            local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
        };
        use widestring::U16CString;
        // Limit access to the socket owner, administrators and SYSTEM. `WD`
        // (Everyone) allowed any local user to enqueue arbitrary downloads.
        let sddl = U16CString::from_str(IPC_SDDL)?;
        let sd = SecurityDescriptor::deserialize(&sddl)?;
        options = options.security_descriptor(sd);
    }
    let listener = options.create_tokio()?;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<IpcMessage>();
    let on_message = std::sync::Arc::new(on_message);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            on_message(msg);
        }
    });

    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok(conn) => {
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        let mut reader = BufReader::new(conn).take(MAX_IPC_MESSAGE_SIZE as u64 + 1);
                        let mut buffer = String::new();
                        let response = if tokio::time::timeout(
                            IPC_READ_TIMEOUT,
                            reader.read_line(&mut buffer),
                        )
                        .await
                        .is_ok_and(|result| result.is_ok())
                            && let Some(msg) = decode_ipc_message(&buffer)
                        {
                            if tx.send(msg).is_ok() {
                                IpcResponse::accepted()
                            } else {
                                IpcResponse::rejected("IPC 消息处理器已关闭")
                            }
                        } else {
                            IpcResponse::rejected("IPC 消息无效、超时或超过大小限制")
                        };

                        let mut conn = reader.into_inner().into_inner();
                        if let Ok(json) = serde_json::to_string(&response) {
                            let _ = conn.write_all(format!("{json}\n").as_bytes()).await;
                        }
                    });
                }
                Err(e) => tracing::error!(err = ?e, "监听连接出错"),
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        IpcMessage, IpcResponse, MAX_IPC_MESSAGE_SIZE, decode_ipc_message, decode_ipc_response,
    };

    #[test]
    fn ipc_decoder_enforces_size_and_json_contract() {
        assert!(matches!(
            decode_ipc_message(r#"{"type":"WakeUp"}"#),
            Some(IpcMessage::WakeUp)
        ));
        assert!(decode_ipc_message("not json").is_none());
        assert!(decode_ipc_message(&" ".repeat(MAX_IPC_MESSAGE_SIZE + 1)).is_none());
    }

    #[test]
    fn ipc_response_contract_distinguishes_acceptance_and_rejection() {
        assert_eq!(
            decode_ipc_response(r#"{"accepted":true}"#),
            Some(IpcResponse::accepted())
        );
        assert_eq!(
            decode_ipc_response(r#"{"accepted":false,"error":"bad request"}"#),
            Some(IpcResponse::rejected("bad request"))
        );
        assert!(decode_ipc_response("not json").is_none());
    }
}

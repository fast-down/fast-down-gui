use actix::prelude::*;
use std::time::Duration;
use tracing::{error, info};

use crate::store::{DownloadConfig, GeneralConfig, SettingsData};
use crate::SETTINGS_PATH;

pub struct GetDownloadConfig;
impl Message for GetDownloadConfig {
    type Result = DownloadConfig;
}

pub struct GetGeneralConfig;
impl Message for GetGeneralConfig {
    type Result = GeneralConfig;
}

pub struct SetDownloadConfig(pub DownloadConfig);
impl Message for SetDownloadConfig {
    type Result = ();
}

pub struct SetGeneralConfig(pub GeneralConfig);
impl Message for SetGeneralConfig {
    type Result = ();
}

pub struct FlushSettings;
impl Message for FlushSettings {
    type Result = eyre::Result<()>;
}

pub struct SettingsActor {
    pub data: SettingsData,
}

impl SettingsActor {
    pub async fn load() -> Self {
        let content = tokio::fs::read(&*SETTINGS_PATH)
            .await
            .unwrap_or_default();
        let data: SettingsData = toml::from_slice(&content).unwrap_or_default();
        Self { data }
    }

    fn flush_sync(&mut self) -> eyre::Result<()> {
        if self.data.is_dirty {
            info!("settings 自动保存中……");
            let str = toml::to_string_pretty(&self.data)?;
            path_helper::safe_replace(&SETTINGS_PATH, str.as_bytes())?;
            info!("settings 保存成功");
            self.data.is_dirty = false;
        }
        Ok(())
    }
}

impl Actor for SettingsActor {
    type Context = Context<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        ctx.run_interval(Duration::from_secs(5), |act, _ctx| {
            if let Err(e) = act.flush_sync() {
                error!(err = ?e, "settings 自动保存失败");
            }
        });
    }
    fn stopping(&mut self, _ctx: &mut Self::Context) -> Running {
        let _ = self.flush_sync();
        Running::Stop
    }
}

impl Handler<GetDownloadConfig> for SettingsActor {
    type Result = MessageResult<GetDownloadConfig>;
    fn handle(&mut self, _msg: GetDownloadConfig, _ctx: &mut Self::Context) -> Self::Result {
        MessageResult(self.data.download_config.clone())
    }
}

impl Handler<GetGeneralConfig> for SettingsActor {
    type Result = MessageResult<GetGeneralConfig>;
    fn handle(&mut self, _msg: GetGeneralConfig, _ctx: &mut Self::Context) -> Self::Result {
        MessageResult(self.data.general_config.clone())
    }
}

impl Handler<SetDownloadConfig> for SettingsActor {
    type Result = ();
    fn handle(&mut self, msg: SetDownloadConfig, _ctx: &mut Self::Context) {
        self.data.download_config = msg.0;
        self.data.is_dirty = true;
    }
}

impl Handler<SetGeneralConfig> for SettingsActor {
    type Result = ();
    fn handle(&mut self, msg: SetGeneralConfig, _ctx: &mut Self::Context) {
        self.data.general_config = msg.0;
        self.data.is_dirty = true;
    }
}

impl Handler<FlushSettings> for SettingsActor {
    type Result = eyre::Result<()>;
    fn handle(&mut self, _msg: FlushSettings, _ctx: &mut Self::Context) -> Self::Result {
        self.flush_sync()
    }
}

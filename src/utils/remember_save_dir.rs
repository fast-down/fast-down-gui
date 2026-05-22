use crate::{

    persist::Database,

    ui::DownloadConfig,

    utils::{extension_key, extension_key_from_url},

};

use slint::{SharedString, ToSharedString};

use std::path::Path;

use url::Url;



/// 若开启「记住下载位置」且 URL 后缀有映射，则覆盖本次任务的 `save_dir`。

pub fn apply_remembered_save_dir(config: &mut DownloadConfig, url: &Url, db: &Database) {

    if !db.is_remember_download_location() {

        return;

    }

    let Some(ext) = extension_key_from_url(url) else {

        return;

    };

    let Some(dir) = db.get_save_dir_for_ext(&ext) else {

        return;

    };

    config.save_dir = dir.to_string_lossy().as_ref().to_shared_string();

}



/// 从多行 URL 文本中取第一个有效的 http(s) 链接。

pub fn first_valid_http_url(urls_text: &str) -> Option<Url> {

    urls_text.lines().find_map(|line| {

        let s = line.trim();

        if s.is_empty() {

            return None;

        }

        Url::parse(s)

            .ok()

            .filter(|u| matches!(u.scheme(), "http" | "https"))

    })

}



/// 是否仍允许根据 URL 自动覆盖 `save_dir`（未手动浏览、且当前值仍为默认或上次自动填充）。

pub fn should_auto_apply_save_dir(

    current_save_dir: &str,

    default_save_dir: &str,

    last_auto_save_dir: Option<&str>,

    user_overrode_save_dir: bool,

) -> bool {

    if user_overrode_save_dir {

        return false;

    }

    current_save_dir == default_save_dir

        || last_auto_save_dir.is_some_and(|d| current_save_dir == d)

}



/// 首个有效 http(s) URL 是否可按后缀映射到保存目录。
fn urls_text_has_remembered_save_dir_mapping(urls_text: &str, db: &Database) -> bool {
    if !db.is_remember_download_location() {
        return false;
    }
    let Some(url) = first_valid_http_url(urls_text) else {
        return false;
    };
    let Some(ext) = extension_key_from_url(&url) else {
        return false;
    };
    db.get_save_dir_for_ext(&ext).is_some()
}

/// 在对话框内 URL 变更时尝试按首个有效 URL 应用记住的保存目录。

/// 返回 `true` 表示 `save_dir` 已更新（含自动填充或回退到默认目录）。

pub fn try_apply_remembered_save_dir_for_urls_text(

    config: &mut DownloadConfig,

    urls_text: &str,

    default_save_dir: &str,

    last_auto_save_dir: &mut Option<SharedString>,

    user_overrode_save_dir: bool,

    db: &Database,

) -> bool {

    if !user_overrode_save_dir {

        if let Some(last_auto) = last_auto_save_dir.as_deref() {

            if config.save_dir.as_str() == last_auto.as_str()

                && !urls_text_has_remembered_save_dir_mapping(urls_text, db)

            {

                config.save_dir = default_save_dir.to_shared_string();

                *last_auto_save_dir = None;

                return true;

            }

        }

    }

    if !should_auto_apply_save_dir(

        config.save_dir.as_str(),

        default_save_dir,

        last_auto_save_dir.as_deref().map(|s| s.as_str()),

        user_overrode_save_dir,

    ) {

        return false;

    }

    let Some(url) = first_valid_http_url(urls_text) else {

        return false;

    };

    let before = config.save_dir.clone();

    apply_remembered_save_dir(config, &url, db);

    if config.save_dir != before {

        if config.save_dir.as_str() == default_save_dir {

            *last_auto_save_dir = None;

        } else {

            *last_auto_save_dir = Some(config.save_dir.clone());

        }

        return true;

    }

    false

}



/// 下载元数据确定后，按最终文件名后缀记住保存目录。

pub fn remember_from_path(db: &Database, file_name: &str, file_path: &Path) {

    if !db.is_remember_download_location() {

        return;

    }

    let Some(ext) = extension_key(file_name) else {

        return;

    };

    let Some(parent) = file_path.parent() else {

        return;

    };

    let dir = soft_canonicalize::soft_canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());

    db.set_save_dir_for_ext(ext, dir);

}



#[cfg(test)]

mod tests {

    use super::*;

    use crate::persist::{

        Database, DatabaseInner, DownloadConfig as PersistDownloadConfig, GeneralConfig,

    };

    use std::{

        collections::HashMap,

        path::PathBuf,

        sync::{

            Arc,

            atomic::{AtomicBool, AtomicI32},

        },

    };



    fn test_db(remember: bool, ext_dirs: HashMap<String, PathBuf>) -> Database {

        let mut general = GeneralConfig::default();

        general.remember_download_location = remember;

        let inner = Arc::new(DatabaseInner {

            data: Default::default(),

            download_config: Default::default(),

            general_config: parking_lot::Mutex::new(general),

            ext_save_dirs: parking_lot::Mutex::new(ext_dirs),

            max_gid: AtomicI32::new(0),

        });

        let rt = tokio::runtime::Builder::new_current_thread()

            .enable_all()

            .build()

            .unwrap();

        let handle = Arc::new(rt.block_on(async {

            tokio::spawn(async { std::future::pending::<()>().await })

        }));

        Database {

            inner,

            is_dirty: Arc::new(AtomicBool::new(false)),

            handle,

        }

    }



    fn ui_config_with_save_dir(save_dir: &str) -> DownloadConfig {

        let mut config = PersistDownloadConfig::default().to_ui_download_config();

        config.save_dir = save_dir.into();

        config

    }



    #[test]

    fn first_valid_http_url_skips_invalid_and_blank() {

        let text = "not a url\n\nftp://x.com/a.zip\nhttps://a.com/f.zip";

        let u = first_valid_http_url(text).unwrap();

        assert_eq!(u.as_str(), "https://a.com/f.zip");

    }



    #[test]

    fn should_auto_apply_respects_override_and_manual_dir() {

        let default = "C:\\Downloads";

        assert!(should_auto_apply_save_dir(default, default, None, false));

        assert!(should_auto_apply_save_dir(

            "D:\\zips",

            default,

            Some("D:\\zips"),

            false

        ));

        assert!(!should_auto_apply_save_dir(

            "D:\\zips",

            default,

            Some("D:\\zips"),

            true

        ));

        assert!(!should_auto_apply_save_dir("E:\\custom", default, None, false));

    }



    #[test]

    fn apply_when_remember_on_and_mapping_exists() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            true,

            HashMap::from([(String::from(".zip"), zip_dir.clone())]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir(default);

        let mut last_auto = None;

        let urls = "https://example.com/a.zip";

        assert!(try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            urls,

            default,

            &mut last_auto,

            false,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), zip_dir.to_string_lossy());

        assert_eq!(last_auto.as_deref(), Some(config.save_dir.as_str()));

    }



    #[test]

    fn apply_skipped_when_remember_off() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            false,

            HashMap::from([(String::from(".zip"), zip_dir)]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir(default);

        let mut last_auto = None;

        assert!(!try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/a.zip",

            default,

            &mut last_auto,

            false,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), default);

    }



    #[test]

    fn apply_skipped_when_user_manual_dir() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            true,

            HashMap::from([(String::from(".zip"), zip_dir)]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir("E:\\my-choice");

        let mut last_auto = None;

        assert!(!try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/a.zip",

            default,

            &mut last_auto,

            false,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), "E:\\my-choice");

    }



    #[test]

    fn revert_to_default_when_mapping_removed() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            true,

            HashMap::from([(String::from(".zip"), zip_dir.clone())]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir(default);

        let mut last_auto = None;

        let zip_url = "https://example.com/a.zip";

        assert!(try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            zip_url,

            default,

            &mut last_auto,

            false,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), zip_dir.to_string_lossy());



        assert!(try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/noext",

            default,

            &mut last_auto,

            false,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), default);

        assert!(last_auto.is_none());

    }



    #[test]

    fn apply_skipped_when_user_overrode_flag_even_if_default() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            true,

            HashMap::from([(String::from(".zip"), zip_dir.clone())]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir(default);

        let mut last_auto = None;

        assert!(!try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/a.zip",

            default,

            &mut last_auto,

            true,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), default);

    }



    #[test]

    fn apply_skipped_when_user_overrode_manual_path_b() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let mp4_dir = PathBuf::from(r"C:\videos");

        let db = test_db(

            true,

            HashMap::from([

                (String::from(".zip"), zip_dir.clone()),

                (String::from(".mp4"), mp4_dir),

            ]),

        );

        let default = "C:\\Downloads";

        let manual_b = "B:\\manual";

        let mut config = ui_config_with_save_dir(manual_b);

        let mut last_auto = Some(zip_dir.to_string_lossy().to_shared_string());

        assert!(!try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/a.mp4",

            default,

            &mut last_auto,

            true,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), manual_b);

    }



    #[test]

    fn revert_skipped_when_user_manual_dir() {

        let zip_dir = PathBuf::from(r"C:\zips");

        let db = test_db(

            true,

            HashMap::from([(String::from(".zip"), zip_dir.clone())]),

        );

        let default = "C:\\Downloads";

        let mut config = ui_config_with_save_dir(default);

        let mut last_auto = None;

        assert!(try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/a.zip",

            default,

            &mut last_auto,

            false,

            &db,

        ));

        config.save_dir = "E:\\my-choice".into();



        assert!(!try_apply_remembered_save_dir_for_urls_text(

            &mut config,

            "https://example.com/noext",

            default,

            &mut last_auto,

            true,

            &db,

        ));

        assert_eq!(config.save_dir.as_str(), "E:\\my-choice");

    }

}



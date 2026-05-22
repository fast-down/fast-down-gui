use crate::persist::Database;
use crate::ui::{DialogType, DownloadConfig, TaskDialog};
use crate::utils::{
    LogErr, try_apply_remembered_save_dir_for_urls_text,
};
use std::cell::RefCell;
use std::rc::Rc;
#[cfg(target_os = "macos")]
use i_slint_backend_winit::WinitWindowAccessor;
use rfd::FileDialog;
#[cfg(target_os = "macos")]
use slint::CloseRequestResponse;
use slint::{ComponentHandle, SharedString, ToSharedString};

struct SaveDirDialogState {
    default_save_dir: SharedString,
    last_auto_save_dir: Option<SharedString>,
    user_overrode_save_dir: bool,
    suppress_save_dir_changed: bool,
}

/// Slint setters can fire `changed download_config.save-dir` synchronously, which
/// calls `on_save_dir_edited_by_user` and would re-borrow this `RefCell` → panic.
/// Set the flag, drop the borrow, then call UI; clear the flag the same way.
fn set_download_config_suppressing_save_dir_changed(
    dialog: &TaskDialog,
    state: &Rc<RefCell<SaveDirDialogState>>,
    config: DownloadConfig,
) {
    {
        let mut s = state.borrow_mut();
        s.suppress_save_dir_changed = true;
    }
    dialog.set_download_config(config);
    {
        let mut s = state.borrow_mut();
        s.suppress_save_dir_changed = false;
    }
}

fn invoke_set_save_dir_suppressing_save_dir_changed(
    dialog: &TaskDialog,
    state: &Rc<RefCell<SaveDirDialogState>>,
    dir: SharedString,
) {
    {
        let mut s = state.borrow_mut();
        s.suppress_save_dir_changed = true;
    }
    dialog.invoke_set_save_dir(dir);
    {
        let mut s = state.borrow_mut();
        s.suppress_save_dir_changed = false;
    }
}

/// 显示添加任务对话框
pub fn show_task_dialog(
    urls: SharedString,
    dialog_type: DialogType,
    config: DownloadConfig,
    show_bg_download: bool,
    db: Database,
    on_confirm: impl FnOnce(SharedString, DownloadConfig, bool) + 'static,
) -> color_eyre::Result<()> {
    let default_save_dir = db.get_ui_download_config().save_dir;
    let save_dir_state = Rc::new(RefCell::new(SaveDirDialogState {
        last_auto_save_dir: (config.save_dir != default_save_dir).then(|| config.save_dir.clone()),
        default_save_dir: default_save_dir.clone(),
        user_overrode_save_dir: false,
        suppress_save_dir_changed: false,
    }));

    let dialog = TaskDialog::new()?;
    dialog.set_urls(urls);
    dialog.set_type(dialog_type);
    dialog.set_show_bg_download(show_bg_download);
    dialog.set_download_config(config);

    let dialog_weak = dialog.as_weak();

    #[cfg(not(target_os = "macos"))]
    let hide_dialog = move || {
        let _ = dialog_weak.upgrade_in_event_loop(|d| {
            let _ = d.hide().log_err("隐藏窗口失败");
        });
    };
    #[cfg(target_os = "macos")]
    // TaskDialog.hide 方法在有 TouchBar 的 MacBook Pro 机型上调用会 remove 不存在的 Observer 导致程序崩溃
    let hide_dialog = move || {
        let _ = dialog_weak.upgrade_in_event_loop(move |d| {
            let _ = slint::spawn_local(async move {
                if let Ok(window) = d
                    .window()
                    .winit_window()
                    .await
                    .log_err("隐藏窗口失败 - 获取窗口失败")
                {
                    window.set_visible(false);
                }
            })
            .log_err("隐藏窗口失败 - 执行任务失败");
        });
    };

    #[cfg(target_os = "macos")]
    {
        let hide_dialog_clone = hide_dialog.clone();
        dialog.window().on_close_requested(move || {
            hide_dialog_clone();
            // 返回保持展示仅是为了绕过 slint 内置的隐藏策略 窗体由 hide_dialog_clone 隐藏
            CloseRequestResponse::KeepWindowShown
        });
    }

    dialog.on_canceled(hide_dialog.clone());

    if dialog_type == DialogType::AddTask {
        let save_dir_state_edit = save_dir_state.clone();
        dialog.on_save_dir_edited_by_user(move || {
            let mut state = save_dir_state_edit.borrow_mut();
            if !state.suppress_save_dir_changed {
                state.user_overrode_save_dir = true;
            }
        });

        let dialog_weak_urls = dialog.as_weak();
        let save_dir_state = save_dir_state.clone();
        let db = db.clone();
        dialog.on_urls_changed(move |urls_text| {
            let dialog = dialog_weak_urls.clone();
            let save_dir_state = save_dir_state.clone();
            let db = db.clone();
            let _ = dialog.upgrade_in_event_loop(move |d| {
                let mut config = d.get_download_config();
                let applied = {
                    let mut state = save_dir_state.borrow_mut();
                    try_apply_remembered_save_dir_for_urls_text(
                        &mut config,
                        urls_text.as_str(),
                        state.default_save_dir.as_str(),
                        &mut state.last_auto_save_dir,
                        state.user_overrode_save_dir,
                        &db,
                    )
                };
                if applied {
                    set_download_config_suppressing_save_dir_changed(&d, &save_dir_state, config);
                }
            });
        });
    }

    dialog.on_browse_folder({
        let dialog = dialog.as_weak();
        let save_dir_state = save_dir_state.clone();
        move || {
            let dialog = dialog.clone();
            let save_dir_state = save_dir_state.clone();
            std::thread::spawn(move || {
                if let Some(folder) = FileDialog::new().pick_folder() {
                    let _ = dialog.upgrade_in_event_loop(move |d| {
                        save_dir_state.borrow_mut().user_overrode_save_dir = true;
                        invoke_set_save_dir_suppressing_save_dir_changed(
                            &d,
                            &save_dir_state,
                            folder.to_string_lossy().to_shared_string(),
                        );
                    });
                }
            });
        }
    });

    let mut handle = Some(on_confirm);
    dialog.on_confirm(move |urls, config, bg_download| {
        hide_dialog();
        if let Some(h) = handle.take() {
            h(urls, config, bg_download);
        }
    });

    dialog.show()?;
    Ok(())
}

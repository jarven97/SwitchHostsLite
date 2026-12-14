use std::path::PathBuf;

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use rust_i18n::t;

use super::{Selection, SwitchHostsApp};
use crate::browser::BrowserProfile;
use crate::i18n::{LocalizedError, error_text};
use crate::store::{self, Item};

const MAX_IMPORT_BYTES: u64 = 16 * 1024 * 1024;

impl SwitchHostsApp {
    /// Export in a layout SwitchHosts can import.
    pub(super) fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let name = format!("swh_data_{}.json", chrono::Local::now().format("%Y%m%d_%H%M%S"));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        self.sync_editor(cx);
        let payload = store::prepare_export(&self.store);
        cx.spawn_in(window, async move |_this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = payload?;
                    store::write_json(&path, &value)
                })
                .await;
            cx.update(|window, cx| match result {
                Ok(()) => window.push_notification(Notification::success(t!("export_done")), cx),
                Err(err) => {
                    let message = t!("export_failed", error = error_text(&err));
                    Self::notify_error(window, message, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    /// Import a backup of SwitchHosts or of this app.
    pub(super) fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("import").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let meta = std::fs::metadata(&path)?;
                    if meta.len() > MAX_IMPORT_BYTES {
                        return Err(LocalizedError::new("err_invalid_backup")
                            .detail("file too large")
                            .into());
                    }
                    let text = std::fs::read_to_string(&path)?;
                    store::import(&text)
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((items, multi, profiles)) => this.confirm_import(items, multi, profiles, window, cx),
                Err(err) => {
                    let message = t!("import_failed", error = error_text(&err));
                    Self::notify_error(window, message, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    fn confirm_import(
        &mut self,
        items: Vec<Item>,
        multi: Option<bool>,
        profiles: Option<Vec<BrowserProfile>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity();
        let count = items.len();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, items, profiles) = (view.clone(), items.clone(), profiles.clone());
            alert
                .confirm()
                .title(t!("import"))
                .description(t!("import_confirm", count = count))
                .on_ok(move |_, window, cx| {
                    let (items, profiles) = (items.clone(), profiles.clone());
                    view.update(cx, |this, cx| {
                        this.store.replace_items(items);
                        if let Some(multi) = multi {
                            this.store.multi_select = multi;
                        }
                        if let Some(profiles) = profiles {
                            this.store.replace_profiles(profiles);
                            this.tile_paths.borrow_mut().clear();
                        }
                        this.select(Selection::System, window, cx);
                        this.store_changed(window, cx);
                        window.push_notification(Notification::success(t!("import_done")), cx);
                    });
                    true
                })
        });
    }
}

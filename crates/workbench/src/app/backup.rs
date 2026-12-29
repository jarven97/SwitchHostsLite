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
        let name = format!("swh_data_{}.json", chrono::Local::now().format("%Y%m%d_%H%M%S"));
        self.sync_editor(cx);
        let mut payload = Some(store::prepare_export(&self.store));
        let backend = std::sync::Arc::clone(&self.backend);
        let mut build_bytes = || -> anyhow::Result<Vec<u8>> {
            let value = payload
                .take()
                .expect("export_backup calls build_bytes at most once")?;
            Ok(serde_json::to_vec_pretty(&value)?)
        };
        if let Some(result) = backend.export_backup(&name, &mut build_bytes) {
            match result {
                Ok(()) => window.push_notification(Notification::success(t!("export_done")), cx),
                Err(err) => {
                    let message = t!("export_failed", error = error_text(&err));
                    Self::notify_error(window, message, cx);
                }
            }
            return;
        }

        let payload = payload.expect("export_backup returned None without consuming payload");
        let dir = backend.default_export_dir();
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |_this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = payload?;
                    let bytes = serde_json::to_vec_pretty(&value)?;
                    store::write_file_atomic(&path, &bytes)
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
        if let Some(rx) = self.backend.pick_import_backup(MAX_IMPORT_BYTES) {
            cx.spawn_in(window, async move |this, cx| {
                let Ok(result) = rx.await else {
                    return;
                };
                let parsed = result.and_then(|text| store::import(&text));
                this.update_in(cx, |this, window, cx| match parsed {
                    Ok((items, multi, profiles)) => {
                        this.confirm_import(items, multi, profiles, window, cx)
                    }
                    Err(err) => {
                        let message = t!("import_failed", error = error_text(&err));
                        Self::notify_error(window, message, cx)
                    }
                })
                .ok();
            })
            .detach();
            return;
        }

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
                Ok((items, multi, profiles)) => {
                    this.confirm_import(items, multi, profiles, window, cx)
                }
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

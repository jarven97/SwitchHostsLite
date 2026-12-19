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
        let name = format!("swh_data_{}.json", chrono::Local::now().format("%Y%m%d_%H%M%S"));
        self.sync_editor(cx);
        let payload = store::prepare_export(&self.store);

        #[cfg(target_family = "wasm")]
        {
            match payload.and_then(|value| {
                let text = serde_json::to_string_pretty(&value)?;
                wasm_download_json(&name, text.as_bytes())
            }) {
                Ok(()) => window.push_notification(Notification::success(t!("export_done")), cx),
                Err(err) => {
                    let message = t!("export_failed", error = error_text(&err));
                    Self::notify_error(window, message, cx);
                }
            }
            return;
        }

        #[cfg(not(target_family = "wasm"))]
        {
            let dir = dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            let rx = cx.prompt_for_new_path(&dir, Some(&name));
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
    }

    /// Import a backup of SwitchHosts or of this app.
    pub(super) fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_family = "wasm")]
        {
            let rx = wasm_pick_json_file();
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

        #[cfg(not(target_family = "wasm"))]
        {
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

#[cfg(target_family = "wasm")]
fn wasm_download_json(filename: &str, bytes: &[u8]) -> anyhow::Result<()> {
    use wasm_bindgen::JsCast;

    let window = web_sys::window().ok_or_else(|| anyhow::anyhow!("browser window unavailable"))?;
    let document = window
        .document()
        .ok_or_else(|| anyhow::anyhow!("browser document unavailable"))?;
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array.into());
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/json;charset=utf-8");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts)
        .map_err(|err| anyhow::anyhow!("Blob::new failed: {err:?}"))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|err| anyhow::anyhow!("createObjectURL failed: {err:?}"))?;
    let anchor: web_sys::HtmlAnchorElement = document
        .create_element("a")
        .map_err(|err| anyhow::anyhow!("createElement('a') failed: {err:?}"))?
        .dyn_into()
        .map_err(|_| anyhow::anyhow!("anchor cast failed"))?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    if let Some(body) = document.body() {
        let html_el: &web_sys::HtmlElement = anchor.as_ref();
        let _ = html_el.style().set_property("display", "none");
        let node: &web_sys::Node = anchor.as_ref();
        let _ = body.append_child(node);
        anchor.click();
        let _ = body.remove_child(node);
    } else {
        anchor.click();
    }
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

#[cfg(target_family = "wasm")]
fn wasm_pick_json_file() -> futures_channel::oneshot::Receiver<anyhow::Result<String>> {
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let (tx, rx) = futures_channel::oneshot::channel();
    let tx = Rc::new(RefCell::new(Some(tx)));

    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(Err(anyhow::anyhow!("browser document unavailable")));
        }
        return rx;
    };
    let Ok(el) = document.create_element("input") else {
        return rx;
    };
    let Ok(input) = el.dyn_into::<web_sys::HtmlInputElement>() else {
        return rx;
    };
    input.set_type("file");
    input.set_accept(".json,application/json");
    let html_el: &web_sys::HtmlElement = input.as_ref();
    let _ = html_el.style().set_property("display", "none");

    let input_for_cb = input.clone();
    let tx_change = Rc::clone(&tx);
    let onchange = Closure::<dyn FnMut(web_sys::Event)>::new(move |_event: web_sys::Event| {
        let Some(files) = input_for_cb.files() else {
            return;
        };
        let Some(file) = files.get(0) else {
            return;
        };
        if (file.size() as u64) > MAX_IMPORT_BYTES {
            if let Some(tx) = tx_change.borrow_mut().take() {
                let _ = tx.send(Err(LocalizedError::new("err_invalid_backup")
                    .detail("file too large")
                    .into()));
            }
            return;
        }
        let Ok(reader) = web_sys::FileReader::new() else {
            return;
        };
        let reader_for_load = reader.clone();
        let tx_load = Rc::clone(&tx_change);
        let onload = Closure::<dyn FnMut(web_sys::ProgressEvent)>::new(
            move |_ev: web_sys::ProgressEvent| {
                if let Some(tx) = tx_load.borrow_mut().take() {
                    let res = reader_for_load
                        .result()
                        .ok()
                        .and_then(|val| val.as_string())
                        .ok_or_else(|| anyhow::anyhow!("failed to read file as UTF-8 text"));
                    let _ = tx.send(res);
                }
            },
        );
        reader.set_onload(Some(onload.as_ref().unchecked_ref()));
        onload.forget();
        let _ = reader.read_as_text(&file);
        if let Some(parent) = input_for_cb.parent_node() {
            let _ = parent.remove_child(input_for_cb.as_ref());
        }
    });
    input.set_onchange(Some(onchange.as_ref().unchecked_ref()));
    onchange.forget();

    if let Some(body) = document.body() {
        let _ = body.append_child(input.as_ref());
    }
    input.click();
    rx
}

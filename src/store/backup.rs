use std::collections::HashMap;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use super::{Item, Store, new_id};
use crate::i18n::{Localize as _, LocalizedError};

/// The backup layout written by earlier versions of this app (`"app": "SwitchHostsLite"`).
#[derive(Deserialize)]
struct LegacyBackup {
    multi_select: bool,
    items: Vec<Item>,
}

/// Serialize the store into a SwitchHosts v4 JSON value (written off the UI thread).
pub fn prepare_export(store: &Store) -> Result<Value> {
    crate::switchhosts::export_v4(store)
}

/// An imported backup: the items, the top-level choice mode when the backup
/// names it, and the browser profiles this app carries (`None` leaves the
/// current profiles untouched).
pub type Imported = (Vec<Item>, Option<bool>, Option<Vec<crate::browser::BrowserProfile>>);

/// Parse a backup written by this app or by SwitchHosts (v3/v4/v5). Imported
/// items get fresh ids so they never collide with items in the trash.
pub fn import(text: &str) -> Result<Imported> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text).localize("err_invalid_json")?;

    if crate::switchhosts::is_backup(&value) {
        let multi = crate::switchhosts::multi_select(&value);
        let (items, profiles) = crate::switchhosts::parse(&value)?;
        return Ok((items, multi, profiles));
    }

    if value.get("app").and_then(Value::as_str) == Some("SwitchHostsLite") {
        let mut backup: LegacyBackup = serde_json::from_value(value).localize("err_invalid_backup")?;
        let mut ids = HashMap::new();
        refresh_ids(&mut backup.items, &mut ids);
        crate::switchhosts::remap_includes(&mut backup.items, &ids);
        return Ok((backup.items, Some(backup.multi_select), None));
    }

    Err(LocalizedError::new("err_unknown_format").into())
}

fn refresh_ids(items: &mut [Item], ids: &mut HashMap<String, String>) {
    for item in items {
        let id = new_id();
        ids.insert(std::mem::replace(&mut item.id, id.clone()), id);
        refresh_ids(&mut item.children, ids);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_helpers::{folder, local, make_store};
    use super::super::{FolderMode, ItemKind};
    use super::*;

    fn on_titles(store: &Store) -> Vec<&str> {
        fn walk<'a>(items: &'a [Item], out: &mut Vec<&'a str>) {
            for item in items {
                if item.on {
                    out.push(&item.title);
                }
                walk(&item.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&store.items, &mut out);
        out
    }

    #[test]
    fn import_switchhosts_v4() {
        let text = r#"{"data":{"list":{"tree":[
            {"id":"x","title":"Dev","type":"local","on":true},
            {"id":"f","title":"Folder","type":"folder","on":true,"folder_mode":1,"children":[
                {"id":"y","title":"Remote","type":"remote","on":true}]}
        ]},"collection":{"hosts":{"data":[{"id":"x","content":"127.0.0.1 dev"}]}}},
        "version":[4,2,0,6100]}"#;
        let (items, multi, _) = import(text).unwrap();
        let store = make_store(items, true);
        assert_eq!(store.items[0].content, "127.0.0.1 dev");
        assert!(on_titles(&store).is_empty() && multi.is_none());
        assert_eq!(store.items[1].folder_mode, FolderMode::Single);
        assert_eq!(store.items[1].children[0].kind, ItemKind::Remote);
    }

    #[test]
    fn imports_legacy_backup() {
        let text = r#"{"app":"SwitchHostsLite","version":1,"multi_select":false,"items":[
            {"id":"a","title":"A","kind":"local","on":true,"content":"1.1.1.1 a"},
            {"id":"g","title":"G","kind":"group","include":["a"]}]}"#;
        let (items, multi, _) = import(text).unwrap();
        assert_eq!(multi, Some(false));
        assert!(items[0].on && items[0].id != "a");
        assert_eq!(items[1].include, [items[0].id.clone()]);
        assert!(import("[]").is_err() && import("{").is_err());
    }

    #[test]
    fn export_then_import_keeps_switches_and_applied_content() {
        let c = local("c", "3.3.3.3 c", false);
        let single = folder(
            "single",
            FolderMode::Single,
            true,
            vec![local("b", "2.2.2.2 b", true), c.clone()],
        );
        let off = folder("off", FolderMode::Default, false, vec![local("d", "4.4.4.4 d", true)]);
        let multi = folder("multi", FolderMode::Multi, false, vec![local("e", "5.5.5.5 e", false)]);
        let mut group = Item::new(ItemKind::Group, "g");
        group.include = vec![c.id.clone()];
        group.on = true;
        let original = make_store(
            vec![local("a", "1.1.1.1 a", true), single, off, multi, group],
            false,
        );

        let text = serde_json::to_string(&crate::switchhosts::export_v4(&original).unwrap()).unwrap();
        let (items, multi, _) = import(&text).unwrap();
        let imported = make_store(items, multi.unwrap());
        assert!(!imported.multi_select);
        assert_eq!(imported.enabled_content(), original.enabled_content());
        assert!(imported.enabled_content().contains("4.4.4.4"));
        assert_eq!(on_titles(&imported), on_titles(&original));
        let modes: Vec<_> = imported.items[1..4].iter().map(|f| f.folder_mode).collect();
        assert_eq!(modes, [FolderMode::Single, FolderMode::Default, FolderMode::Multi]);
    }

    #[test]
    fn export_then_import_carries_profiles_with_remapped_switches() {
        let a = local("a", "1.1.1.1 a", true);
        let b = local("b", "2.2.2.2 b", false);
        let mut original = make_store(vec![a.clone(), b.clone()], false);
        let mut profile = crate::browser::BrowserProfile::new("Work");
        profile.switches = vec![a.id.clone()];
        profile.collapsed = vec![b.id.clone()];
        profile.tile_color = Some([1, 2, 3]);
        profile.custom_image = true;
        profile.revs.push(crate::browser::ProfileRev {
            id: new_id(),
            created_at: 0,
            kind: crate::browser::RevKind::Name,
            snapshot: profile.snapshot(),
        });
        original.profiles.push(profile);

        let text = serde_json::to_string(&crate::switchhosts::export_v4(&original).unwrap()).unwrap();
        let (items, _multi, profiles) = import(&text).unwrap();
        let profiles = profiles.expect("this app's export carries profiles");
        assert_eq!(profiles.len(), 1);
        let imported = &profiles[0];
        assert_eq!(imported.name, "Work");
        assert_eq!(imported.tile_color, Some([1, 2, 3]));
        assert!(!imported.custom_image && imported.revs.is_empty());
        assert_ne!(imported.id, original.profiles[0].id);
        assert_eq!(imported.switches, vec![items[0].id.clone()]);
        assert_eq!(imported.collapsed, vec![items[1].id.clone()]);
        assert_ne!(imported.switches[0], a.id);
    }

    #[test]
    fn switchhosts_backup_carries_no_profiles() {
        let text = r#"{"version":[4],"data":{"list":{"tree":[{"id":"a","type":"local","title":"A"}]},"collection":{"hosts":{"data":[{"id":"a","content":"1.1.1.1 a"}]}}}}"#;
        let (_items, _multi, profiles) = import(text).unwrap();
        assert!(profiles.is_none());
    }
}

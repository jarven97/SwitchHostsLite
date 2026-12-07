use super::{Store, TrashedProfile, new_id, now};

impl Store {
    pub fn profile(&self, id: &str) -> Option<&crate::browser::BrowserProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut crate::browser::BrowserProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn trashed_profile(&self, id: &str) -> Option<&TrashedProfile> {
        self.trash_profiles.iter().find(|t| t.profile.id == id)
    }

    pub fn add_profile(&mut self, name: impl Into<String>) -> String {
        let mut profile = crate::browser::BrowserProfile::new(name);
        profile.tile_color =
            Some(crate::browser::TILE_PALETTE[self.profiles.len() % crate::browser::TILE_PALETTE.len()]);
        let id = profile.id.clone();
        self.profiles.push(profile);
        id
    }

    pub fn duplicate_profile(&mut self, id: &str) -> Option<String> {
        let ix = self.profiles.iter().position(|p| p.id == id)?;
        let mut copy = self.profiles[ix].clone();
        copy.id = new_id();
        copy.revs.clear();
        copy.last_synced_name = None;
        copy.last_synced_color = None;
        let new_id = copy.id.clone();
        if copy.custom_image
            && std::fs::copy(crate::tile::image_path(id), crate::tile::image_path(&new_id)).is_err()
        {
            copy.custom_image = false;
        }
        self.profiles.insert(ix + 1, copy);
        Some(new_id)
    }

    pub fn delete_profile(&mut self, id: &str) {
        let Some(ix) = self.profiles.iter().position(|p| p.id == id) else {
            return;
        };
        let profile = self.profiles.remove(ix);
        self.trash_profiles.insert(
            0,
            TrashedProfile {
                profile,
                deleted_at: now(),
            },
        );
    }

    /// Restore the profile as it was deleted; profiles only read the enabled
    /// hosts rules, so there is no switch to reset.
    pub fn restore_profile(&mut self, id: &str) -> Option<String> {
        let ix = self.trash_profiles.iter().position(|t| t.profile.id == id)?;
        let profile = self.trash_profiles.remove(ix).profile;
        let id = profile.id.clone();
        self.profiles.push(profile);
        Some(id)
    }

    pub fn purge_profile(&mut self, id: &str) {
        self.trash_profiles.retain(|t| t.profile.id != id);
        crate::tile::remove(id);
        crate::tile::remove_image(id);
    }

    /// Replace all profiles with `imported`, moving the current ones to the trash.
    pub fn replace_profiles(&mut self, imported: Vec<crate::browser::BrowserProfile>) {
        let current = std::mem::take(&mut self.profiles);
        let deleted_at = now();
        for profile in current.into_iter().rev() {
            self.trash_profiles.insert(0, TrashedProfile { profile, deleted_at });
        }
        self.profiles = imported;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_profiles_get_palette_colors_round_robin() {
        let mut store = Store::default();
        let a = store.add_profile("a");
        let b = store.add_profile("b");
        assert_eq!(store.profile(&a).unwrap().tile_color, Some(crate::browser::TILE_PALETTE[0]));
        assert_eq!(store.profile(&b).unwrap().tile_color, Some(crate::browser::TILE_PALETTE[1]));
        let copy = store.duplicate_profile(&a).unwrap();
        assert_eq!(store.profile(&copy).unwrap().tile_color, Some(crate::browser::TILE_PALETTE[0]));
    }

    #[test]
    fn duplicate_profile_clears_revs_and_sync_baseline() {
        let mut store = Store::default();
        let id = store.add_profile("Work");
        let p = store.profile_mut(&id).unwrap();
        p.last_synced_name = Some("Work".into());
        p.last_synced_color = Some([1, 2, 3]);
        p.push_rev(crate::browser::RevKind::Name);
        let copy_id = store.duplicate_profile(&id).unwrap();
        let copy = store.profile(&copy_id).unwrap();
        assert!(copy.revs.is_empty());
        assert_eq!(copy.last_synced_name, None);
        assert_eq!(copy.last_synced_color, None);
        assert_ne!(copy.id, id);
    }

    #[test]
    fn profile_trash_restore_purge_and_replace_round_trip() {
        let mut store = Store::default();
        let a = store.add_profile("A");
        let b = store.add_profile("B");
        store.delete_profile(&a);
        assert!(store.profile(&a).is_none());
        assert!(store.trashed_profile(&a).is_some());
        assert_eq!(store.restore_profile(&a).as_deref(), Some(a.as_str()));
        assert!(store.profile(&a).is_some());
        store.delete_profile(&a);
        store.purge_profile(&a);
        assert!(store.trashed_profile(&a).is_none());

        let replacement = crate::browser::BrowserProfile::new("New");
        let rep_id = replacement.id.clone();
        store.replace_profiles(vec![replacement]);
        assert!(store.profile(&b).is_none());
        assert!(store.trashed_profile(&b).is_some());
        assert!(store.profile(&rep_id).is_some());
    }
}

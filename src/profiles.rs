//! `m1f profiles`: cli-common's command, with what m1f keeps for a profile.
//!
//! A profile's session is in the keychain items from before profiles for the profile
//! that adopted them, else in the vault under its storage name (`crate::store`); its
//! browser profile is the one kept before profiles, else one named by its storage name
//! (`crate::browser_profiles`); its username and default account are in its settings,
//! or for the adopted one the top-level `username` and `account` from before profiles.

use pk_cli_auth::profile::{remove_vault_leftover, remove_with_browser, vault_leftovers};
use pk_cli_config::profile::command::{update_in, Change, DropEntry, ProfileHost};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{Profiles, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, StorageName};

use crate::config::Config;
use crate::store::{adopted, Store, KEY_UNUSABLE_REMEDY};
use crate::{browser_profiles, Help, BIN};

/// The `profiles` command's view of m1f.
pub struct Host<'a> {
    pub config: &'a ConfigStore,
    pub store: &'a Store,
}

impl ProfileHost for Host<'_> {
    type Help = Help;

    fn bin(&self) -> &str {
        BIN
    }

    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.config.load::<Config>()?.profiles)
    }

    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.update(&mut |now| {
            *now = profiles.clone();
            Ok(())
        })
    }

    /// cli-common's locked update, with the copy kept for m1f 0.7.0's way back written
    /// in the same step, after the change and before the config
    /// (`config::write_copy`): a failed copy fails the command with nothing written.
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        let path = self.config.path()?;
        update_in(
            self.config,
            |cfg: &mut Config| &mut cfg.profiles,
            &mut |profiles| {
                change(profiles)?;
                crate::config::write_copy(&path, profiles)
            },
        )
    }

    /// By name, so it needs no vault key: a lost one must not keep a profile from
    /// being removed. The browser profile goes first, since a Chrome open on it refuses.
    /// The username and account from before profiles go with the profile that adopted
    /// that session: they are that login's.
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        let drop = || {
            if adopted(gone) {
                self.config.update(|cfg: &mut Config| {
                    cfg.username = None;
                    cfg.account = None;
                    Ok(())
                })?;
            }
            drop_entry()
        };
        remove_with_browser(
            &self.store.lock,
            gone,
            || self.store.reachable(gone),
            |_: &StorageName| browser_profiles::forget(gone),
            || self.store.delete_all(gone),
            &drop,
        )
        .map(drop_found)
    }

    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        vault_leftovers(&self.store.vault, args, &[], found)?;
        for storage in browser_profiles::names()? {
            found.browser_profile(storage);
        }
        Ok(())
    }

    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        if left.browser_profile {
            browser_profiles::forget_named(&left.storage_name)?;
        }
        self.store
            .lock
            .forget(|| remove_vault_leftover(&self.store.vault, left))?;
        Ok(())
    }

    fn leftovers_failure(&self, e: CliError) -> CliError {
        match e.reason() {
            Some(pk_cli_auth::vault::KEY_UNUSABLE) => e.with_remedy(KEY_UNUSABLE_REMEDY),
            _ => e,
        }
    }

    /// The session's keychain items from before profiles, or what else that release
    /// kept for the login: its browser profile, or its username or default account in
    /// the config. `profiles adopt` takes all of them as the new profile's.
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        if let Some(found) = self.store.kept_before_profiles()? {
            return Ok(Some(found));
        }
        let cfg: Config = self.config.load()?;
        let kept =
            cfg.username.is_some() || cfg.account.is_some() || browser_profiles::kept_exists()?;
        Ok(kept.then(|| crate::store::TOKENS.to_string()))
    }
}

fn drop_found(_: bool) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::TokenBundle;
    use pk_cli_auth::refresh_lock::RefreshLock;
    use pk_cli_auth::vault::{KeyStore, MemoryKeys, Refusal};
    use pk_cli_config::profile::command::{run, ProfilesCommand};
    use pk_cli_config::profile::ProfileName;
    use pk_cli_core::CommonArgs;
    use pk_cli_secrets::Secret;
    use std::sync::Arc;

    struct World {
        tmp: tempfile::TempDir,
        config: ConfigStore,
        keys: Arc<MemoryKeys>,
        store: Store,
    }

    impl World {
        fn new() -> World {
            let tmp = tempfile::tempdir().unwrap();
            browser_profiles::root(&tmp.path().join("chrome"));
            let keys = Arc::new(MemoryKeys::new());
            World {
                config: ConfigStore::new(BIN)
                    .with_override(Some(tmp.path().join("config.json")))
                    .with_lock_dir(tmp.path()),
                store: World::store(&tmp, &keys),
                keys,
                tmp,
            }
        }

        /// The store of another process, which has not read the key.
        fn store(tmp: &tempfile::TempDir, keys: &Arc<MemoryKeys>) -> Store {
            let mut store = Store::at(keys.clone(), tmp.path());
            store.lock = RefreshLock::at(tmp.path().join("token-refresh.lock"))
                .wait_at_most(std::time::Duration::from_millis(50));
            store
        }

        fn host(&self) -> Host<'_> {
            Host {
                config: &self.config,
                store: &self.store,
            }
        }

        fn run(&self, cmd: ProfilesCommand) -> Result<(), CliError> {
            let common = CommonArgs {
                json: true,
                quiet: true,
                ..CommonArgs::default()
            };
            run(&cmd, &self.host(), &common)
        }

        fn stored(&self, name: &str) -> StoredProfile {
            let name = ProfileName::parse(name).unwrap();
            self.host().load().unwrap().stored(&name).unwrap()
        }

        fn session(access: &str) -> TokenBundle {
            TokenBundle {
                access_token: access.into(),
                refresh_token: Some("dummy-refresh".into()),
                ..TokenBundle::default()
            }
        }

        /// Add a profile and sign it in.
        fn add(&self, name: &str) -> StoredProfile {
            self.run(ProfilesCommand::Add { name: name.into() })
                .unwrap();
            let stored = self.stored(name);
            self.store
                .put_tokens(&stored, &Self::session(name))
                .unwrap();
            browser_profiles::make(Some(stored.storage()));
            stored
        }

        /// What the release before profiles left: its session, its browser profile and
        /// its settings.
        fn before_profiles(&self) {
            let raw = serde_json::to_string(&Self::session("old")).unwrap();
            self.keys
                .set(crate::store::TOKENS, &Secret::new(raw))
                .unwrap();
            browser_profiles::make(None);
            std::fs::write(
                self.tmp.path().join("config.json"),
                r#"{"username":"owner@example.invalid","account":"acct-old","auto_login":true}"#,
            )
            .unwrap();
        }

        fn remove(&self, name: &str) -> Result<(), CliError> {
            self.run(ProfilesCommand::Remove {
                name: name.into(),
                force: true,
            })
        }

        fn signed_in(&self, profile: &StoredProfile) -> bool {
            let stored = self.store.tokens(profile).unwrap().is_some();
            assert_eq!(
                stored,
                browser_profiles::exists(profile).unwrap(),
                "the session and the browser profile go together"
            );
            stored
        }

        fn config(&self) -> Config {
            self.config.load().unwrap()
        }
    }

    /// `profiles adopt` names what the release before profiles kept, and moves none
    /// of it: the release before still finds the session, the browser profile and the
    /// settings where they were.
    #[test]
    fn adopt_takes_what_was_kept_before_and_moves_nothing() {
        let w = World::new();
        w.before_profiles();
        w.run(ProfilesCommand::Adopt {
            name: "home".into(),
        })
        .unwrap();
        let home = w.stored("home");
        assert_eq!(home.legacy_credential(), Some(crate::store::TOKENS));
        assert!(w.signed_in(&home));
        assert_eq!(w.store.tokens(&home).unwrap(), Some(World::session("old")));
        let cfg = w.config();
        assert_eq!(cfg.username.as_deref(), Some("owner@example.invalid"));
        assert_eq!(cfg.account(&home).unwrap().as_deref(), Some("acct-old"));
        assert_eq!(w.store.vault.entry_count().unwrap(), 0);
    }

    /// Settings alone from before profiles are adopted too, so none is left that no
    /// profile reads.
    #[test]
    fn adopt_takes_settings_alone() {
        let w = World::new();
        std::fs::write(
            w.tmp.path().join("config.json"),
            r#"{"account":"acct-old"}"#,
        )
        .unwrap();
        assert!(w.host().legacy_credential().unwrap().is_some());
        std::fs::write(w.tmp.path().join("config.json"), r#"{"auto_login":false}"#).unwrap();
        assert_eq!(w.host().legacy_credential().unwrap(), None);
    }

    /// A new profile's session is its own; the adopted one's stays where it was.
    #[test]
    fn a_new_profile_is_separate_from_the_adopted_one() {
        let w = World::new();
        w.before_profiles();
        w.run(ProfilesCommand::Adopt {
            name: "home".into(),
        })
        .unwrap();
        let work = w.add("work");
        let home = w.stored("home");
        assert_eq!(w.store.tokens(&work).unwrap(), Some(World::session("work")));
        assert_eq!(w.store.tokens(&home).unwrap(), Some(World::session("old")));
        assert_eq!(w.config().username(&work).unwrap(), None);
        assert_eq!(w.config().account(&work).unwrap(), None);
        w.remove("work").unwrap();
        assert!(!w.signed_in(&work) && w.signed_in(&home));
    }

    #[test]
    fn a_rename_moves_nothing_and_keeps_the_session() {
        let w = World::new();
        let work = w.add("work");
        w.run(ProfilesCommand::Rename {
            from: "work".into(),
            to: "job".into(),
        })
        .unwrap();
        let job = w.stored("job");
        assert_eq!(job.storage(), work.storage());
        assert!(w.signed_in(&job));
        w.run(ProfilesCommand::Add {
            name: "work".into(),
        })
        .unwrap();
        assert!(
            !w.signed_in(&w.stored("work")),
            "the old name starts signed out"
        );
    }

    /// Removing the adopted profile deletes the session, the browser profile and the
    /// settings from before profiles: they were that login's.
    #[test]
    fn removing_the_adopted_profile_takes_what_it_adopted() {
        let w = World::new();
        w.before_profiles();
        w.run(ProfilesCommand::Adopt {
            name: "home".into(),
        })
        .unwrap();
        let home = w.stored("home");
        w.remove("home").unwrap();
        assert!(!w.signed_in(&home));
        assert!(w.keys.get(crate::store::TOKENS).unwrap().is_none());
        let cfg = w.config();
        assert!(cfg.username.is_none() && cfg.account.is_none());
        assert_eq!(cfg.auto_login, Some(true), "shared settings stay");
        assert!(cfg.profiles.is_empty());
    }

    /// Without its key, or with one the keychain does not give, a removal goes through
    /// and takes that profile's alone. Out of reach it changes nothing.
    #[test]
    fn a_removal_needs_no_key() {
        for how in Refusal::ALL.map(Some).into_iter().chain([None]) {
            let mut w = World::new();
            let (home, work) = (w.add("home"), w.add("work"));
            match how {
                Some(how) => w.keys.refuse(how),
                None => w.keys.forget(),
            }
            w.store = World::store(&w.tmp, &w.keys);
            w.remove("work").unwrap();
            assert!(!browser_profiles::exists(&work).unwrap(), "{how:?}");
            assert!(browser_profiles::exists(&home).unwrap(), "{how:?}");
            assert_eq!(w.host().load().unwrap().names().count(), 1);
        }
        let w = World::new();
        let work = w.add("work");
        w.keys.cut_off();
        assert_eq!(w.remove("work").unwrap_err().exit_code(), 5);
        w.keys.reconnect();
        assert!(w.signed_in(&work) && w.stored("work") == work);
    }

    /// With the lock another command's, the session goes and the profile stays listed,
    /// so the same command finishes it.
    #[test]
    fn a_removal_without_the_lock_keeps_the_profile_listed() {
        let w = World::new();
        let work = w.add("work");
        let other = RefreshLock::at(w.tmp.path().join("token-refresh.lock"));
        let e = other.hold(|| Ok(w.remove("work"))).unwrap().unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert!(w.store.tokens(&work).unwrap().is_none());
        assert!(w.stored("work") == work);
        w.remove("work").unwrap();
        assert!(w.host().load().unwrap().is_empty());
    }

    #[test]
    fn leftovers_are_what_no_profile_has() {
        let w = World::new();
        let (home, gone) = (w.add("home"), w.add("gone"));
        w.config
            .update(|cfg: &mut Config| {
                cfg.profiles.remove(&ProfileName::parse("gone").unwrap());
                Ok(())
            })
            .unwrap();
        let listed = || {
            let mut found = Leftovers::new(BIN, &w.host().load().unwrap()).unwrap();
            w.host()
                .leftovers(&LeftoversArgs::default(), &mut found)
                .unwrap();
            found.list().leftovers
        };
        let left = listed();
        assert_eq!(left.len(), 1);
        assert_eq!(
            (&left[0].storage_name, left[0].entries),
            (gone.storage(), 1)
        );
        assert!(left[0].browser_profile);
        w.host().remove_leftover(&left[0]).unwrap();
        assert!(listed().is_empty());
        assert!(w.signed_in(&home));
    }
}

//! Where each profile's session is kept (cli-common DESIGN.md §2.5).
//!
//! - The profile that adopted the session from before profiles keeps it in the two
//!   keychain items it was in, `tokens` and `pending-challenge` under `piekstra.m1f`,
//!   so the release before profiles still finds it, renewed or not, and the Always
//!   Allow grant carries over. `profiles adopt` records [`TOKENS`], which stands for
//!   both.
//! - Every other profile keeps them in the vault (`pk_cli_auth::vault`), as the entries
//!   `<storage name>/tokens` and `<storage name>/pending-challenge`, under one
//!   keychain item, the vault's key.
//!
//! Nothing here is a password: `m1f` stores none. A session is renewed with its own
//! refresh token, never by signing in again, so no run sends anything a person typed.

use std::sync::Arc;

use pk_cli_auth::key::{self, KeyArgs, KeyCheck};
use pk_cli_auth::profile::Slot;
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::vault::{KeyStore, Vault, KEY_UNUSABLE};
use pk_cli_config::profile::{ProfileName, StoredProfile};
use pk_cli_core::{output, CliError, Reason};
use pk_cli_secrets::{CredentialStore, QuietRead, Secret};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::client::{PendingChallenge, TokenBundle};
use crate::BIN;

/// The session: the token bundle. Its keychain account before profiles, and the last
/// part of a profile's vault entry.
pub const TOKENS: &str = "tokens";
/// A password login parked on its emailed code.
pub const PENDING: &str = "pending-challenge";
/// Everything kept for one profile, in the order an ordinary read needs it.
pub const ENTRIES: [&str; 2] = [TOKENS, PENDING];

/// Where the sessions are kept.
pub struct Store {
    items: Arc<dyn KeyStore>,
    pub vault: Vault,
    /// Held around every write of a session, and around every renewal.
    pub lock: RefreshLock,
}

impl Store {
    /// The store every command uses. It opens nothing yet.
    pub fn open() -> Result<Store, CliError> {
        #[cfg(feature = "test-keys")]
        if let Some(dir) = test_keys::dir()? {
            return Ok(Self::at(Arc::new(test_keys::Files::at(&dir)), &dir));
        }
        Ok(Store {
            items: Arc::new(CredentialStore::for_binary(BIN)),
            vault: Vault::for_binary(BIN)?,
            lock: RefreshLock::for_binary(BIN)?,
        })
    }

    /// A store over `keys` with its vault and its lock in `dir`: a test's.
    #[cfg(any(test, feature = "test-keys"))]
    pub fn at(keys: Arc<dyn KeyStore>, dir: &std::path::Path) -> Store {
        Store {
            vault: Vault::new(Arc::clone(&keys), dir.join("vault")),
            lock: RefreshLock::at(dir.join("token-refresh.lock")),
            items: keys,
        }
    }

    /// The stored session of `profile`; `None` when signed out. One that does not
    /// parse reads as signed out, since the fix is the same sign-in.
    pub fn tokens(&self, profile: &StoredProfile) -> Result<Option<TokenBundle>, CliError> {
        self.get(profile, TOKENS)
    }

    /// Store `bundle` as `profile`'s session. Call it with the refresh lock held
    /// (`store_signin`, `store_renewal`).
    pub fn put_tokens(
        &self,
        profile: &StoredProfile,
        bundle: &TokenBundle,
    ) -> Result<(), CliError> {
        self.put(profile, TOKENS, bundle)
    }

    pub fn pending(&self, profile: &StoredProfile) -> Result<Option<PendingChallenge>, CliError> {
        self.get(profile, PENDING)
    }

    pub fn put_pending(
        &self,
        profile: &StoredProfile,
        pending: &PendingChallenge,
    ) -> Result<(), CliError> {
        self.put(profile, PENDING, pending)
    }

    /// Delete one of `profile`'s entries by name, which needs no key. Whether it was there.
    pub fn delete(&self, profile: &StoredProfile, entry: &str) -> Result<bool, CliError> {
        let failed = |e| in_commands(e, profile.name());
        if adopted(profile) {
            return self.items.delete(entry).map_err(failed);
        }
        let removed = self
            .vault
            .remove_entries(profile.storage(), &[entry])
            .map_err(failed)?;
        Ok(removed > 0)
    }

    /// Delete everything kept for `profile`, by name, so no key is needed. Whether
    /// there was anything.
    pub fn delete_all(&self, profile: &StoredProfile) -> Result<bool, CliError> {
        let mut found = false;
        for entry in ENTRIES {
            found |= self.delete(profile, entry)?;
        }
        Ok(found)
    }

    /// The keychain items of the session from before profiles, removed with `auth
    /// reset`. How many there were. Deleting an item reads none.
    pub fn delete_items(&self) -> Result<usize, CliError> {
        let mut removed = 0;
        for account in ENTRIES {
            removed += usize::from(self.items.delete(account)?);
        }
        Ok(removed)
    }

    /// Whether the keychain `profile`'s session is in can be reached, asked before a
    /// removal starts. Raises no dialog.
    pub fn reachable(&self, profile: &StoredProfile) -> Result<(), CliError> {
        match adopted(profile) {
            true => self.items.reach().failure().map_or(Ok(()), Err),
            false => self.vault.reachable(),
        }
    }

    /// Whether a session could be stored for `profile`, asked before a sign-in starts.
    /// The adopted profile keeps its session in keychain items and asks nothing of the
    /// vault.
    pub fn before_signin(&self, profile: &StoredProfile) -> Result<(), CliError> {
        if !adopted(profile) {
            self.vault
                .before_signin()
                .map_err(|e| in_commands(e, profile.name()))?;
        }
        self.lock.before_signin()
    }

    /// The keychain account that stands for the session from before profiles, when one
    /// of its items is there. Looks without a dialog where the keychain allows.
    pub fn kept_before_profiles(&self) -> Result<Option<String>, CliError> {
        if let Some(e) = self.items.reach().failure() {
            return Err(e);
        }
        for account in ENTRIES {
            let found = match self.items.get_quiet(account)? {
                QuietRead::Found(_) => true,
                QuietRead::Absent | QuietRead::AbsentLocked => false,
                _ => self.items.get(account)?.is_some(),
            };
            if found {
                return Ok(Some(TOKENS.to_string()));
            }
        }
        Ok(None)
    }

    /// `auth key`: read every keychain item `profile`'s commands can need, so that each
    /// dialog of a new build is answered now and none is left for a run nobody watches.
    /// It stops at the first one that was not given.
    pub fn check_keys(&self, profile: &StoredProfile, args: &KeyArgs) -> Result<Keys, CliError> {
        let name = profile.name();
        let mut checks = Vec::new();
        if adopted(profile) {
            for account in ENTRIES {
                if checks.iter().any(|c: &KeyCheck| c.failure().is_some()) {
                    break;
                }
                checks.push(key::check_item(&self.items, account, args, |_| Ok(()))?);
            }
        } else {
            checks.push(self.vault.check_key(args)?);
        }
        Ok(Keys(
            checks
                .into_iter()
                .map(|check| {
                    check
                        .in_command(&format!("{BIN} auth key --profile {name}"))
                        .map_failure(|e| in_commands(e, name))
                })
                .collect(),
        ))
    }

    fn get<T: DeserializeOwned>(
        &self,
        profile: &StoredProfile,
        entry: &str,
    ) -> Result<Option<T>, CliError> {
        let failed = |e| in_commands(e, profile.name());
        let raw = match adopted(profile) {
            true => self.items.get(entry).map_err(failed)?,
            false => match Slot::for_profile(profile, entry) {
                Slot::Vault(slot) => self.vault.get(slot.own()?).map_err(failed)?,
                Slot::Keychain(_) => unreachable!("not adopted"),
            },
        };
        Ok(raw.and_then(|raw| serde_json::from_str(raw.expose()).ok()))
    }

    fn put<T: Serialize>(
        &self,
        profile: &StoredProfile,
        entry: &str,
        value: &T,
    ) -> Result<(), CliError> {
        let failed = |e| in_commands(e, profile.name());
        let raw = serde_json::to_string(value)
            .map_err(|e| CliError::Other(format!("serializing {entry}: {e}")))?;
        let raw = Secret::new(raw);
        match adopted(profile) {
            true => self.items.set(entry, &raw).map_err(failed),
            false => match Slot::for_profile(profile, entry) {
                Slot::Vault(slot) => self.vault.put(slot.own()?, &raw).map_err(failed),
                Slot::Keychain(_) => unreachable!("not adopted"),
            },
        }
    }
}

/// What the keychain did with each item ([`Store::check_keys`]).
pub struct Keys(Vec<KeyCheck>);

impl Keys {
    /// `auth-key/v1` of the first item that was not given, or else of the first one
    /// asked for, with `items` for all that were. The exit code.
    pub fn emit(&self, json: bool) -> i32 {
        let failed = self.0.iter().find(|c| c.failure().is_some());
        let shown = failed.unwrap_or(&self.0[0]);
        if json {
            let mut v = shown.to_json();
            let items = self.0.iter().map(|c| {
                let mut item = c.to_json();
                if let Some(item) = item.as_object_mut() {
                    item.retain(|k, _| {
                        ["account", "read", "outcome", "dialog_needed", "grant"]
                            .contains(&k.as_str())
                    });
                }
                item
            });
            v["items"] = Value::Array(items.collect());
            output::json(&v);
        } else {
            for check in &self.0 {
                check.render();
            }
        }
        match failed.and_then(KeyCheck::failure) {
            Some(e) => {
                if !json {
                    eprintln!("error: {e}");
                }
                e.exit_code()
            }
            None => 0,
        }
    }
}

/// Whether `profile` adopted the session from before profiles.
pub fn adopted(profile: &StoredProfile) -> bool {
    profile.legacy_credential().is_some()
}

/// The way out of a lost vault key.
pub const KEY_UNUSABLE_REMEDY: &str = "`m1f auth reset` removes every entry of the vault and its \
     key, for every profile but the one that adopted the session from before profiles, which is \
     not in the vault; then sign each in again with `m1f auth login --browser --overwrite --profile \
     <NAME>`";

/// The error of a lost entry or a lost key, with m1f's own command as the way out.
pub fn in_commands(e: CliError, profile: &ProfileName) -> CliError {
    match e.reason() {
        Some(KEY_UNUSABLE) => e.with_remedy(KEY_UNUSABLE_REMEDY),
        Some(Reason::CredentialUnreadable) => e.with_remedy(format!(
            "`{BIN} auth logout --profile {profile}` removes it; then sign in again with `{BIN} \
             auth login --browser --profile {profile}`"
        )),
        _ => e,
    }
}

/// Whether this run keeps its sessions in the tests' files (`M1F_TEST_KEYS`): then it
/// never touches the owner's browser profiles either. Always `false` in a build without
/// the feature `test-keys`, which no release has.
#[cfg(feature = "test-keys")]
pub fn hermetic() -> bool {
    std::env::var_os(test_keys::VAR).is_some_and(|v| !v.is_empty())
}

#[cfg(not(feature = "test-keys"))]
pub fn hermetic() -> bool {
    false
}

/// The keychain of the black-box tests: files under their own config directory. Each
/// `m1f` a test runs is a new build, which a keychain item would make macOS ask about.
/// In a build with the feature `test-keys` alone, so no variable moves a secret of an
/// installed `m1f` into a file.
#[cfg(feature = "test-keys")]
mod test_keys {
    use std::path::{Path, PathBuf};

    use pk_cli_auth::vault::KeyStore;
    use pk_cli_core::private_file::{self, Replace};
    use pk_cli_core::CliError;
    use pk_cli_secrets::{Reach, Secret};

    pub const VAR: &str = "M1F_TEST_KEYS";

    /// The test's `m1f` directory, when `$M1F_TEST_KEYS` is set.
    pub fn dir() -> Result<Option<PathBuf>, CliError> {
        let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        if set(VAR).is_none() {
            return Ok(None);
        }
        match set("XDG_CONFIG_HOME") {
            Some(base) => Ok(Some(PathBuf::from(base).join(crate::BIN))),
            None => Err(CliError::Usage(
                "M1F_TEST_KEYS goes with XDG_CONFIG_HOME, so a test's sessions are never the \
                 owner's"
                    .into(),
            )),
        }
    }

    /// Owner-only files in an owner-only directory, one for each item.
    pub struct Files(PathBuf);

    impl Files {
        pub fn at(dir: &Path) -> Self {
            Self(dir.join("test-keys"))
        }
    }

    fn failed(e: std::io::Error) -> CliError {
        CliError::Keychain(format!("the test's key file: {e}"))
    }

    impl KeyStore for Files {
        fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
            match std::fs::read_to_string(self.0.join(account)) {
                Ok(v) => Ok(Some(Secret::new(v))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(failed(e)),
            }
        }
        fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
            private_file::create_dir_all(&self.0).map_err(failed)?;
            let bytes = value.expose().as_bytes();
            private_file::write(&self.0.join(account), bytes, Replace::Always).map_err(failed)
        }
        fn delete(&self, account: &str) -> Result<bool, CliError> {
            match std::fs::remove_file(self.0.join(account)) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(failed(e)),
            }
        }
        fn reach(&self) -> Reach {
            Reach::Reachable
        }
    }

    #[cfg(all(test, unix))]
    #[test]
    fn the_files_are_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let keys = Files::at(dir.path());
        keys.set("tokens", &Secret::new("dummy")).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&keys.0), 0o700);
        assert_eq!(mode(&keys.0.join("tokens")), 0o600);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::{MemoryKeys, Refusal};
    use pk_cli_config::profile::Profiles;

    fn bundle(access: &str) -> TokenBundle {
        TokenBundle {
            access_token: access.into(),
            refresh_token: Some("dummy-refresh".into()),
            ..TokenBundle::default()
        }
    }

    /// `old`, which adopted the session from before profiles, and `new`.
    fn profiles() -> (StoredProfile, StoredProfile) {
        let mut profiles = Profiles::default();
        let name = |n: &str| ProfileName::parse(n).unwrap();
        profiles.adopt_legacy(name("old"), TOKENS).unwrap();
        profiles.add(name("new"));
        let stored = |n: &str| profiles.stored(&name(n)).unwrap();
        (stored("old"), stored("new"))
    }

    fn store() -> (Arc<MemoryKeys>, Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeys::new());
        (keys.clone(), Store::at(keys, dir.path()), dir)
    }

    /// The adopted session stays in the keychain items the release before profiles
    /// reads, and the vault is not used for it.
    #[test]
    fn the_adopted_session_is_in_the_items_kept_before_profiles() {
        let (keys, store, _dir) = store();
        let (old, _) = profiles();
        assert_eq!(store.kept_before_profiles().unwrap(), None);
        keys.set(
            TOKENS,
            &Secret::new(serde_json::to_string(&bundle("a")).unwrap()),
        )
        .unwrap();
        assert_eq!(
            store.kept_before_profiles().unwrap().as_deref(),
            Some(TOKENS)
        );
        assert_eq!(store.tokens(&old).unwrap(), Some(bundle("a")));
        store.put_tokens(&old, &bundle("b")).unwrap();
        let item = keys.get(TOKENS).unwrap().unwrap();
        assert!(
            item.expose().contains("\"b\""),
            "the item itself is renewed"
        );
        assert_eq!(store.vault.entry_count().unwrap(), 0);
        assert!(store.delete_all(&old).unwrap());
        assert!(keys.get(TOKENS).unwrap().is_none());
        assert!(
            !store.delete_all(&old).unwrap(),
            "a second run finds nothing"
        );
    }

    /// A pending challenge alone is a session from before profiles too.
    #[test]
    fn a_parked_login_is_found_kept_before_profiles() {
        let (keys, store, _dir) = store();
        keys.set(PENDING, &Secret::new("{}")).unwrap();
        assert_eq!(
            store.kept_before_profiles().unwrap().as_deref(),
            Some(TOKENS)
        );
    }

    #[test]
    fn another_profile_has_entries_of_its_own() {
        let (keys, store, _dir) = store();
        let (old, new) = profiles();
        store.put_tokens(&new, &bundle("n")).unwrap();
        assert_eq!(store.tokens(&new).unwrap(), Some(bundle("n")));
        assert_eq!(store.tokens(&old).unwrap(), None);
        assert!(ENTRIES.iter().all(|a| keys.get(a).unwrap().is_none()));
        let pending = PendingChallenge {
            challenge_id: String::new(),
            method: Some("emailCode".into()),
            started_at: None,
        };
        store.put_pending(&new, &pending).unwrap();
        assert_eq!(store.vault.entry_count().unwrap(), 2);
        assert!(store.delete_all(&new).unwrap());
        assert_eq!(store.vault.entry_count().unwrap(), 0);
        assert!(!store.delete_all(&new).unwrap());
    }

    /// A logout or a removal deletes by name: it needs no key, so a lost or refused one
    /// does not keep a session on the machine.
    #[test]
    fn a_delete_needs_no_key() {
        for how in Refusal::ALL {
            let (keys, store, _dir) = store();
            let (_, new) = profiles();
            store.put_tokens(&new, &bundle("n")).unwrap();
            keys.refuse(how);
            let fresh = Store::at(keys.clone(), store.vault.dir().parent().unwrap());
            assert!(fresh.delete_all(&new).unwrap(), "{how:?}");
        }
    }

    /// A session that does not parse reads as signed out, as before profiles.
    #[test]
    fn a_session_that_does_not_parse_reads_as_signed_out() {
        let (keys, store, _dir) = store();
        let (old, _) = profiles();
        keys.set(TOKENS, &Secret::new("not json")).unwrap();
        assert_eq!(store.tokens(&old).unwrap(), None);
    }

    /// `auth key` asks for every item a later run can need.
    #[test]
    fn a_key_check_asks_for_every_item() {
        let (keys, store, _dir) = store();
        let (old, new) = profiles();
        let asked = |p: &StoredProfile| -> Vec<String> {
            let keys = store.check_keys(p, &KeyArgs::default()).unwrap();
            keys.0.iter().map(|c| c.account.clone()).collect()
        };
        assert_eq!(asked(&old), [TOKENS, PENDING]);
        assert_eq!(asked(&new), ["vault-key"]);
        store.put_tokens(&new, &bundle("n")).unwrap();
        keys.refuse(Refusal::Denied);
        let refused = store.check_keys(&new, &KeyArgs::default()).unwrap();
        assert!(refused.0[0].failure().is_some(), "a key not given is said");
    }
}

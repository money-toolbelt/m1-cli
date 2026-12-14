//! Non-secret settings for `m1f`: `~/.config/m1f/config.json`, read and written
//! through `pk_cli_config::ConfigStore`, every write under the config's lock.
//!
//! It holds the profiles (their names, storage names, and each one's username and
//! default account), the username and account from before profiles, which only the
//! profile that adopted that sign-in reads, and `base_url` and `auto_login`, which
//! every profile shares. No secret is here: sessions are in the keychain or the vault
//! (`crate::store`).
//!
//! Beside it, `config.json.profiles` holds the `profiles` section as this version
//! last wrote it, for the way back from m1f 0.7.0, which drops that section when it
//! writes the file ([`update_with_copy`], [`restore_profiles`]).

use std::path::{Path, PathBuf};

use pk_cli_config::profile::{Profiles, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::private_file::{self, Replace};
use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// M1's web/mobile GraphQL backend. This is the endpoint the first-party web
/// app talks to; there is no official public API (see `docs/api.md`). It is a
/// non-secret default and may be overridden with `config set base_url <URL>`,
/// and in a test build (feature `test-keys`) with `M1F_TEST_PORTAL`.
pub const DEFAULT_BASE_URL: &str = "https://lens.m1.com/graphql";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The login identity (email) from before profiles. It is the one of the
    /// profile that adopted that session, and is kept as that one's, since the
    /// release before profiles reads it. No other profile reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The default account id from before profiles, read only by the profile that
    /// adopted that session, as `username`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Override the GraphQL endpoint. Omitted → `DEFAULT_BASE_URL`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Re-authenticate automatically when a token has expired but a refresh
    /// token is still stored. On by default; turn off to force explicit
    /// `auth login`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_login: Option<bool>,
    /// The profiles, one for each M1 login. `base_url` and `auto_login` above are
    /// shared by all.
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
}

/// What the config keeps for one profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    /// The login identity (email), for the password login and `auth status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The default account id for account-scoped reads, overridable per command
    /// with `--account`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Config {
    /// The GraphQL endpoint: config, then the baked default; in a test build, the
    /// test's own host first.
    pub fn base_url(&self) -> String {
        #[cfg(feature = "test-keys")]
        if let Some(url) = std::env::var("M1F_TEST_PORTAL")
            .ok()
            .filter(|s| !s.is_empty())
        {
            return url;
        }
        self.base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
    }

    /// The username `profile` signs in with: its own, or the one from before
    /// profiles where it adopted that session.
    pub fn username(&self, profile: &StoredProfile) -> Result<Option<String>, CliError> {
        let own: Settings = self.profiles.settings(profile.name())?;
        Ok(own
            .username
            .or_else(|| self.username.clone().filter(|_| adopted(profile))))
    }

    /// `profile`'s default account: its own, or the one from before profiles where it
    /// adopted that session.
    pub fn account(&self, profile: &StoredProfile) -> Result<Option<String>, CliError> {
        let own: Settings = self.profiles.settings(profile.name())?;
        Ok(own
            .account
            .or_else(|| self.account.clone().filter(|_| adopted(profile))))
    }

    pub fn auto_login(&self) -> bool {
        self.auto_login.unwrap_or(true)
    }

    /// The known config keys, for `config set`/`unset` validation and error
    /// messages. Kept next to the fields so a new setting is a one-line change.
    pub const KEYS: &'static [&'static str] = &["username", "account", "base_url", "auto_login"];

    /// The keys each profile has its own of; the others every profile shares.
    pub const PROFILE_KEYS: &'static [&'static str] = &["username", "account"];
}

/// `config.json.profiles`: the `profiles` section as 0.8.0 last wrote it.
///
/// m1f 0.7.0 reads `config.json` as it is, ignoring `profiles`, but drops that section
/// the first time it writes the file, and its `auth logout --forget` deletes the file.
/// So every write that changes the profiles writes this copy first, in the same locked
/// step ([`update_with_copy`], and `profiles::Host::update`), and the first command of
/// 0.8.0 after 0.7.0 wrote puts the profiles back ([`restore_profiles`]).
pub fn profiles_copy(config: &Path) -> PathBuf {
    let mut name = config.file_name().unwrap_or_default().to_os_string();
    name.push(".profiles");
    config.with_file_name(name)
}

/// Whether a config file's text has a `profiles` section with a profile in it.
fn has_profiles(raw: &[u8]) -> bool {
    serde_json::from_slice::<Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("profiles")
                .and_then(Value::as_object)
                .map(|p| !p.is_empty())
        })
        .unwrap_or(false)
}

/// Write `profiles` to the copy beside `config` (a temporary file renamed over it,
/// `0600`), or delete the copy when there is no profile, so a removed one never comes
/// back. Called with the config's lock held, before the config itself is written: a
/// run that stops between the two leaves the copy ahead, which the next run reads as
/// the change it was ([`restore_profiles`]) or overwrites with the next one. A failure
/// is exit 5 with nothing written: the config is not changed without its copy.
pub fn write_copy(config: &Path, profiles: &Profiles) -> Result<(), CliError> {
    let copy = profiles_copy(config);
    let failed = |what: &str, e: std::io::Error| {
        CliError::Upstream(format!(
            "{what} {}, the copy of the profiles kept for m1f 0.7.0's way back: {e}; the \
             config was not changed",
            copy.display()
        ))
    };
    if profiles.is_empty() {
        return match std::fs::remove_file(&copy) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed("removing", e)),
            _ => Ok(()),
        };
    }
    let body = serde_json::to_vec_pretty(&serde_json::json!({ "profiles": profiles }))
        .map_err(|e| CliError::Other(format!("encoding the profiles: {e}")))?;
    if let Some(dir) = copy.parent().filter(|d| !d.as_os_str().is_empty()) {
        private_file::create_dir_all(dir).map_err(|e| failed("creating the directory of", e))?;
    }
    private_file::write(&copy, &body, Replace::Always).map_err(|e| failed("writing", e))
}

/// [`ConfigStore::update`] for a change that can touch the profiles: `change`, then the
/// copy of the profiles as `change` left them, then the config, in one locked step.
pub fn update_with_copy<R>(
    store: &ConfigStore,
    change: impl FnOnce(&mut Config) -> Result<R, CliError>,
) -> Result<R, CliError> {
    let path = store.path()?;
    store.update(|cfg: &mut Config| {
        let result = change(cfg)?;
        write_copy(&path, &cfg.profiles)?;
        Ok(result)
    })
}

/// Before a command: when `config.json` has no profiles and the copy has, a release
/// before profiles wrote or deleted the file since, or a run stopped after writing the
/// copy and before the config. Put the copy's `profiles` back into the file as it is
/// now, under its lock, and keep every other setting the file has: the copy is never
/// put in place of the file. Whether it did.
///
/// It writes only when it restores. A file that has profiles, or no copy, is not
/// locked or written: both are looked at first without the lock, then again under it.
pub fn restore_profiles(store: &ConfigStore) -> Result<bool, CliError> {
    let path = store.path()?;
    let copy = profiles_copy(&path);
    if !copy.exists() {
        return Ok(false);
    }
    if std::fs::read(&path).is_ok_and(|raw| has_profiles(&raw)) {
        return Ok(false);
    }
    store.update(|cfg: &mut Config| {
        if !cfg.profiles.is_empty() {
            return Ok(false);
        }
        let raw = match std::fs::read(&copy) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => {
                return Err(CliError::Other(format!("reading {}: {e}", copy.display())));
            }
        };
        let saved: Value = serde_json::from_slice(&raw)
            .map_err(|e| CliError::Other(format!("parsing {}: {e}", copy.display())))?;
        let profiles: Profiles =
            serde_json::from_value(saved.get("profiles").cloned().unwrap_or(Value::Null))
                .map_err(|e| CliError::Other(format!("parsing {}: {e}", copy.display())))?;
        if profiles.is_empty() {
            return Ok(false);
        }
        cfg.profiles = profiles;
        Ok(true)
    })
}

fn adopted(profile: &StoredProfile) -> bool {
    crate::store::adopted(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    use pk_cli_config::profile::ProfileName;

    #[test]
    fn base_url_defaults_when_unset() {
        // Guard against a leaked test host from the surrounding shell.
        let cfg = Config::default();
        if std::env::var("M1F_TEST_PORTAL").is_err() {
            assert_eq!(cfg.base_url(), DEFAULT_BASE_URL);
        }
    }

    #[test]
    fn config_base_url_is_used() {
        let cfg = Config {
            base_url: Some("https://example.test/graphql".into()),
            ..Config::default()
        };
        if std::env::var("M1F_TEST_PORTAL").is_err() {
            assert_eq!(cfg.base_url(), "https://example.test/graphql");
        }
    }

    /// The settings from before profiles are the adopted profile's alone; another
    /// profile has its own, and none from there.
    #[test]
    fn the_top_level_identity_is_the_adopted_profiles_alone() {
        let name = |n: &str| ProfileName::parse(n).unwrap();
        let mut cfg = Config {
            username: Some("owner@example.invalid".into()),
            account: Some("acct-old".into()),
            ..Config::default()
        };
        cfg.profiles.adopt_legacy(name("home"), "tokens").unwrap();
        cfg.profiles.add(name("work"));
        let settings = Settings {
            username: None,
            account: Some("acct-work".into()),
        };
        cfg.profiles.set_settings(&name("work"), &settings).unwrap();
        let home = cfg.profiles.stored(&name("home")).unwrap();
        let work = cfg.profiles.stored(&name("work")).unwrap();
        assert_eq!(
            cfg.username(&home).unwrap().as_deref(),
            Some("owner@example.invalid")
        );
        assert_eq!(cfg.account(&home).unwrap().as_deref(), Some("acct-old"));
        assert_eq!(cfg.username(&work).unwrap(), None);
        assert_eq!(cfg.account(&work).unwrap().as_deref(), Some("acct-work"));
    }

    #[test]
    fn auto_login_defaults_on() {
        assert!(Config::default().auto_login());
        assert!(!Config {
            auto_login: Some(false),
            ..Config::default()
        }
        .auto_login());
    }
}

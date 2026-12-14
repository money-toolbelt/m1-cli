//! Non-secret settings for `m1f`, persisted to
//! `~/.config/m1f/config.json` via `pk_cli_config::ConfigStore`.
//!
//! Nothing here is a secret. Tokens and the pending-MFA session live only in
//! the OS keychain (`crate::store`); this file holds the profiles, each login's
//! identity and default account, and a couple of knobs every profile shares.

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

/// `config.json.profiles`: the config as 0.8.0 last wrote it, while it has profiles.
///
/// m1f 0.7.0 reads `config.json` as it is, ignoring `profiles`, but drops that section
/// the first time it writes the file, and its `auth logout --forget` deletes the file.
/// So every command that can change the config keeps this copy current
/// ([`keep_profiles_copy`]), and the first command of 0.8.0 after 0.7.0 ran puts the
/// profiles back ([`restore_profiles`]). Going back and forth takes no step by hand.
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

fn io_failed(what: &str, path: &Path, e: std::io::Error) -> CliError {
    CliError::Other(format!("{what} {}: {e}", path.display()))
}

/// After a command that can write the config: under the config's lock, copy the file
/// to [`profiles_copy`] when it has profiles (a temporary file beside it, renamed over
/// it, `0600`), and delete the copy when it has none, so a removed profile never comes
/// back.
pub fn keep_profiles_copy(store: &ConfigStore) -> Result<(), CliError> {
    let path = store.path()?;
    let copy = profiles_copy(&path);
    store.update(|_: &mut Config| {
        let raw = match std::fs::read(&path) {
            Ok(raw) => Some(raw),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_failed("reading", &path, e)),
        };
        match raw.filter(|raw| has_profiles(raw)) {
            Some(raw) => private_file::write(&copy, &raw, Replace::Always)
                .map_err(|e| io_failed("writing", &copy, e)),
            None => match std::fs::remove_file(&copy) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(io_failed("removing", &copy, e))
                }
                _ => Ok(()),
            },
        }
    })
}

/// Before a command: when `config.json` has no profiles and [`profiles_copy`] has, a
/// release before profiles wrote or deleted the file since. Put the copy's `profiles`
/// back into the file as it is now, under its lock, and keep every other setting the
/// file has: the copy is never put in place of a newer file. Whether it did.
pub fn restore_profiles(store: &ConfigStore) -> Result<bool, CliError> {
    let path = store.path()?;
    let copy = profiles_copy(&path);
    if !copy.exists() {
        return Ok(false);
    }
    store.update(|cfg: &mut Config| {
        // Looked at again under the lock: another command may have restored it.
        if !cfg.profiles.is_empty() {
            return Ok(false);
        }
        let raw = match std::fs::read(&copy) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io_failed("reading", &copy, e)),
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

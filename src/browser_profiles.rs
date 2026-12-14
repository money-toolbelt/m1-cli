//! The Chrome profiles `auth login --browser` keeps, one for each profile.
//!
//! The profile that adopted the session from before profiles keeps the one profile
//! `m1f` kept then (`piekstra.m1f/browser-profile`), so M1 still remembers that device.
//! Every other profile has its own, named by its storage name
//! (`browser-profile-<storage name>`, `Launch::profile_name`), which a rename keeps and a
//! new profile never shares.
//!
//! Everything that touches them goes through here. In a run on the tests' files
//! ([`crate::store::hermetic`]) and in the unit tests none of them is the owner's:
//! the first finds none and removes none, the second keeps them under a directory each
//! test sets ([`root`]), and finds none without one.

use pk_cli_browser::BrowserError;
use pk_cli_config::profile::StoredProfile;
use pk_cli_core::StorageName;

use crate::store::adopted;

/// Remove `profile`'s browser profile (`auth logout`, `profiles remove`). Whether there
/// was one. Refused while a Chrome is open on it.
pub fn forget(profile: &StoredProfile) -> Result<bool, BrowserError> {
    match adopted(profile) {
        true => imp::forget_kept(),
        false => imp::forget_named(profile.storage()),
    }
}

/// Whether `profile` has one.
pub fn exists(profile: &StoredProfile) -> Result<bool, BrowserError> {
    match adopted(profile) {
        true => imp::kept_exists(),
        false => imp::named_exists(profile.storage()),
    }
}

/// The browser profile kept before profiles, whether or not a profile adopted it.
pub fn kept_exists() -> Result<bool, BrowserError> {
    imp::kept_exists()
}

/// Remove the one kept under `storage`, which no profile may have (`profiles
/// leftovers --remove`).
pub fn forget_named(storage: &StorageName) -> Result<bool, BrowserError> {
    imp::forget_named(storage)
}

/// Every storage name one is kept under.
pub fn names() -> Result<Vec<StorageName>, BrowserError> {
    imp::names()
}

/// Keep this thread's browser profiles under `dir`.
#[cfg(test)]
pub fn root(dir: &std::path::Path) {
    imp::ROOT.with(|r| r.replace(Some(dir.to_path_buf())));
}

/// Make one, as a sign-in does: the kept one for `None`.
#[cfg(test)]
pub fn make(storage: Option<&StorageName>) {
    let root = imp::ROOT.with(|r| r.borrow().clone()).expect("root set");
    let dir = root
        .join(format!("piekstra.{}", crate::BIN))
        .join(match storage {
            Some(s) => format!("browser-profile-{s}"),
            None => "browser-profile".to_string(),
        });
    std::fs::create_dir_all(dir).unwrap();
}

#[cfg(not(test))]
mod imp {
    use pk_cli_browser::BrowserError;
    use pk_cli_core::StorageName;

    use crate::store::hermetic;
    use crate::BIN;

    pub fn forget_kept() -> Result<bool, BrowserError> {
        if hermetic() {
            return Ok(false);
        }
        pk_cli_browser::forget_profile(BIN)
    }

    pub fn forget_named(storage: &StorageName) -> Result<bool, BrowserError> {
        if hermetic() {
            return Ok(false);
        }
        pk_cli_browser::forget_named_profile(BIN, storage)
    }

    pub fn kept_exists() -> Result<bool, BrowserError> {
        if hermetic() {
            return Ok(false);
        }
        pk_cli_browser::profile_exists(BIN)
    }

    pub fn named_exists(storage: &StorageName) -> Result<bool, BrowserError> {
        if hermetic() {
            return Ok(false);
        }
        pk_cli_browser::named_profile_exists(BIN, storage)
    }

    pub fn names() -> Result<Vec<StorageName>, BrowserError> {
        if hermetic() {
            return Ok(Vec::new());
        }
        pk_cli_browser::named_profiles(BIN)
    }
}

/// The unit tests': under the directory [`root`] sets for the test's thread, and none
/// without it: they run in no hermetic environment.
#[cfg(test)]
mod imp {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use pk_cli_browser::BrowserError;
    use pk_cli_core::StorageName;

    use crate::BIN;

    thread_local!(pub static ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) });

    fn root() -> Option<PathBuf> {
        ROOT.with(|r| r.borrow().clone())
    }

    pub fn forget_kept() -> Result<bool, BrowserError> {
        root().map_or(Ok(false), |r| pk_cli_browser::forget_profile_in(&r, BIN))
    }

    pub fn forget_named(storage: &StorageName) -> Result<bool, BrowserError> {
        root().map_or(Ok(false), |r| {
            pk_cli_browser::forget_named_profile_in(&r, BIN, storage)
        })
    }

    pub fn kept_exists() -> Result<bool, BrowserError> {
        root().map_or(Ok(false), |r| pk_cli_browser::profile_exists_in(&r, BIN))
    }

    pub fn named_exists(storage: &StorageName) -> Result<bool, BrowserError> {
        root().map_or(Ok(false), |r| {
            pk_cli_browser::named_profile_exists_in(&r, BIN, storage)
        })
    }

    pub fn names() -> Result<Vec<StorageName>, BrowserError> {
        root().map_or(Ok(Vec::new()), |r| {
            pk_cli_browser::named_profiles_in(&r, BIN)
        })
    }
}

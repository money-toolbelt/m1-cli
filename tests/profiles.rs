//! Profiles end to end, over the built binary: `--profile` is required on every
//! account command, a lone profile is never picked, and what is kept for one
//! profile is its own.
//!
//! Offline and keychain-free: each test has a home of its own, with the tests'
//! keychain in files (`M1F_TEST_KEYS`, a build with the feature `test-keys`) and
//! M1 at a closed local port (`M1F_TEST_PORTAL`). No command here reaches M1: the
//! session commands store and read what the test hands them.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{json, Value};

/// A home of the test's own.
struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Home(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(home.dir()).unwrap();
        home
    }

    /// `~/.config/m1f`: the config, the vault, the lock and the test's key files.
    fn dir(&self) -> PathBuf {
        self.0.path().join(".config").join("m1f")
    }

    fn m1f(&self) -> Command {
        let mut c = Command::cargo_bin("m1f").unwrap();
        c.env_remove("M1F_ACCOUNT")
            .env_remove("NO_COLOR")
            .env("HOME", self.0.path())
            .env("USERPROFILE", self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path().join(".config"))
            .env("M1F_TEST_KEYS", "1")
            .env("M1F_TEST_PORTAL", "http://127.0.0.1:9/graphql");
        c
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.m1f().args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        serde_json::from_str(&self.ok(&all)).unwrap()
    }

    /// The JSON error of a command that fails, with its exit code.
    fn fails(&self, args: &[&str]) -> (i32, Value) {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.run(&all);
        let code = out.status.code().unwrap();
        assert_ne!(code, 0, "{args:?} succeeded");
        (code, serde_json::from_slice(&out.stdout).unwrap())
    }

    fn config(&self) -> Value {
        let text = std::fs::read_to_string(self.dir().join("config.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn write_config(&self, config: Value) {
        std::fs::write(self.dir().join("config.json"), config.to_string()).unwrap();
    }

    /// What a release before profiles kept: its session in the keychain item
    /// `tokens`, here the tests' file of that name.
    fn item(&self, account: &str) -> PathBuf {
        self.dir().join("test-keys").join(account)
    }

    /// The vault's entries: every file but its lock and key id.
    fn vault_entries(&self) -> usize {
        let Ok(dir) = std::fs::read_dir(self.dir().join("vault")) else {
            return 0;
        };
        dir.filter_map(Result::ok)
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .count()
    }

    /// Store `session` for `profile` as `auth set-credential` does.
    fn store(&self, profile: &str, session: &Value) {
        let out = self
            .m1f()
            .args([
                "-q",
                "auth",
                "set-credential",
                "--stdin",
                "--profile",
                profile,
            ])
            .write_stdin(session.to_string())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Fix the config the test broke, then sign `profile` in again.
    fn store_raw_after_fix(&self, profile: &str) {
        let mut cfg = self.config();
        cfg.as_object_mut().unwrap().remove("auto_login");
        self.write_config(cfg);
        self.store(profile, &session(profile));
    }

    fn signed_in(&self, profile: &str) -> bool {
        let status = self.json(&["auth", "status", "--profile", profile]);
        status["credential_in_keychain"] == json!(true)
    }
}

fn session(access: &str) -> Value {
    json!({"access_token": access, "refresh_token": format!("dummy-refresh-{access}")})
}

/// The account commands: each needs `--profile`, and fails before anything is read
/// without it.
const ACCOUNT_COMMANDS: &[&[&str]] = &[
    &["auth", "status"],
    &["auth", "login", "--browser"],
    &["auth", "logout"],
    &["auth", "key"],
    &["accounts", "list"],
    &["holdings", "list"],
    &["positions", "list"],
    &["dividends", "list"],
    &["activity", "list"],
    &["documents", "list"],
    &["lots", "list"],
    &["transactions", "list"],
    &["transfers", "list"],
    &["net-worth"],
    &["ira"],
    &["summary"],
    &["trading"],
    &["api", "query", "{ viewer { id } }"],
    &["config", "set", "account", "acct-1"],
    &["config", "set", "username", "owner@example.invalid"],
];

/// Without `--profile` every account command is exit 2, `profile_required`, and
/// names the profiles there are. A lone profile is not picked.
#[test]
fn an_account_command_without_a_profile_is_exit_2_and_lists_the_profiles() {
    let home = Home::new();
    home.ok(&["profiles", "add", "home"]);
    for args in ACCOUNT_COMMANDS {
        let (code, e) = home.fails(args);
        assert_eq!(code, 2, "{args:?}: {e}");
        assert_eq!(e["error"]["reason"], "profile_required", "{args:?}: {e}");
        let said = e["error"].to_string();
        assert!(said.contains("home"), "{args:?} lists the profiles: {said}");
    }
    let (code, e) = home.fails(&["accounts", "list", "--profile", "work"]);
    assert_eq!(code, 2, "{e}");
    assert_eq!(e["error"]["reason"], "profile_unknown", "{e}");
}

/// With no profile at all, a session from before profiles is pointed at `adopt`.
#[test]
fn before_any_profile_the_error_says_to_adopt() {
    let home = Home::new();
    let (code, e) = home.fails(&["accounts", "list"]);
    assert_eq!(code, 2);
    let said = e["error"].to_string();
    assert!(said.contains("m1f profiles adopt"), "{said}");
    assert!(said.contains("m1f profiles add"), "{said}");
}

/// What needs no account needs no profile.
#[test]
fn the_commands_with_no_account_need_no_profile() {
    let home = Home::new();
    for args in [
        &["info"][..],
        &["--version"],
        &["completions", "bash"],
        &["config", "path"],
        &["config", "show"],
        &["profiles", "list"],
        &["mcp", "--list-tools"],
        &["config", "set", "auto_login", "false"],
    ] {
        home.ok(args);
    }
    // M1's own system status reads no account: it reaches for M1 (closed here, exit
    // 5), never for a profile.
    let out = home.run(&["status"]);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    // A setting every profile shares takes none.
    let (code, _) = home.fails(&[
        "config",
        "set",
        "base_url",
        "https://example.invalid",
        "--profile",
        "home",
    ]);
    assert_eq!(code, 2);
}

/// `profiles adopt` names the session, the settings and the browser profile from
/// before profiles, and moves none of them: the release before still reads them
/// where they were.
#[test]
fn adopt_keeps_what_was_kept_before_where_it_was() {
    let home = Home::new();
    std::fs::create_dir_all(home.item("x").parent().unwrap()).unwrap();
    std::fs::write(home.item("tokens"), session("old").to_string()).unwrap();
    home.write_config(json!({
        "username": "owner@example.invalid",
        "account": "acct-old",
        "auto_login": true
    }));
    home.ok(&["profiles", "adopt", "home"]);
    assert!(home.signed_in("home"));
    let status = home.json(&["auth", "status", "--profile", "home"]);
    assert_eq!(status["username"], "owner@example.invalid");
    assert_eq!(status["account"], "acct-old");
    // Nothing moved.
    let item = std::fs::read_to_string(home.item("tokens")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&item).unwrap(),
        session("old")
    );
    assert_eq!(home.vault_entries(), 0);
    let config = home.config();
    assert_eq!(config["username"], "owner@example.invalid");
    assert_eq!(config["account"], "acct-old");
    // A new session for it goes where the release before reads it.
    home.m1f()
        .args([
            "-q",
            "auth",
            "set-credential",
            "--stdin",
            "--overwrite",
            "--profile",
            "home",
        ])
        .write_stdin(session("renewed").to_string())
        .assert()
        .success();
    let item = std::fs::read_to_string(home.item("tokens")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&item).unwrap(),
        session("renewed")
    );
    // `config set` of the adopted profile writes the top level as well.
    home.ok(&["config", "set", "account", "acct-new", "--profile", "home"]);
    assert_eq!(home.config()["account"], "acct-new");
    assert_eq!(home.config()["profiles"]["home"]["account"], "acct-new");
}

/// A new profile's session and settings are its own, apart from another's.
#[test]
fn a_new_profiles_session_is_separate() {
    let home = Home::new();
    std::fs::create_dir_all(home.item("x").parent().unwrap()).unwrap();
    std::fs::write(home.item("tokens"), session("old").to_string()).unwrap();
    home.ok(&["profiles", "adopt", "home"]);
    home.ok(&["profiles", "add", "work"]);
    assert!(!home.signed_in("work"), "a new profile starts signed out");
    home.store("work", &session("work"));
    assert!(home.signed_in("work"));
    assert_eq!(home.vault_entries(), 1);
    let item = std::fs::read_to_string(home.item("tokens")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&item).unwrap(),
        session("old")
    );
    home.ok(&["config", "set", "account", "acct-work", "--profile", "work"]);
    let config = home.config();
    assert!(config.get("account").is_none(), "{config}");
    let work = home.json(&["auth", "status", "--profile", "work"]);
    assert_eq!(work["account"], "acct-work");
    let home_status = home.json(&["auth", "status", "--profile", "home"]);
    assert!(home_status.get("account").is_none(), "{home_status}");
}

/// A rename keeps the session; a removal deletes it, and the name is gone.
#[test]
fn a_rename_keeps_the_session_and_a_removal_deletes_it() {
    let home = Home::new();
    home.ok(&["profiles", "add", "work"]);
    home.store("work", &session("work"));
    home.ok(&["profiles", "rename", "work", "job"]);
    assert!(home.signed_in("job"));
    let (code, _) = home.fails(&["auth", "status", "--profile", "work"]);
    assert_eq!(code, 2);
    home.ok(&["profiles", "add", "work"]);
    assert!(!home.signed_in("work"), "the old name starts signed out");
    home.ok(&["profiles", "remove", "job", "--force"]);
    assert_eq!(home.vault_entries(), 0);
    let (code, _) = home.fails(&["auth", "status", "--profile", "job"]);
    assert_eq!(code, 2);
}

/// `auth logout --forget` clears one profile and keeps the config, with every
/// profile still listed.
#[test]
fn a_logout_clears_its_profile_alone() {
    let home = Home::new();
    home.ok(&["profiles", "add", "home"]);
    home.ok(&["profiles", "add", "work"]);
    home.store("home", &session("home"));
    home.store("work", &session("work"));
    home.ok(&["config", "set", "account", "acct-work", "--profile", "work"]);
    home.ok(&["-q", "auth", "logout", "--forget", "--profile", "work"]);
    assert!(!home.signed_in("work"));
    assert!(home.signed_in("home"));
    let listed = home.json(&["profiles", "list"]);
    assert_eq!(listed["profiles"].as_array().unwrap().len(), 2);
    assert!(home.config()["profiles"]["work"].get("account").is_none());
}

/// `M1F_ACCOUNT` chooses nothing any more, and is never ignored in silence: while it
/// is set, an account command and `mcp` exit 2 naming `-a/--account`, before anything
/// is read. A command with no account still runs.
#[test]
fn a_set_m1f_account_is_exit_2_naming_the_flag() {
    let home = Home::new();
    home.ok(&["profiles", "add", "home"]);
    for args in [
        &["--json", "auth", "status", "--profile", "home"][..],
        &["--json", "accounts", "list", "--profile", "home"],
        &["--json", "mcp", "--profile", "home"],
    ] {
        let out = home
            .m1f()
            .env("M1F_ACCOUNT", "acct-from-env")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let e: Value = serde_json::from_slice(&out.stdout).unwrap();
        let said = e["error"].to_string();
        assert!(said.contains("-a/--account"), "{args:?}: {said}");
        assert!(said.contains("M1F_ACCOUNT"), "{args:?}: {said}");
    }
    let out = home
        .m1f()
        .env("M1F_ACCOUNT", "acct-from-env")
        .args(["profiles", "list"])
        .output()
        .unwrap();
    assert!(out.status.success());
}

/// The tests' names are only in a build with the feature: `make smoke` and the
/// release check grep a plain build for them.
#[test]
fn the_test_only_names_are_behind_the_feature() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cargo = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("test-keys = []"));
    let makefile = std::fs::read_to_string(root.join("Makefile")).unwrap();
    for name in ["M1F_TEST_KEYS", "M1F_TEST_PORTAL"] {
        assert!(makefile.contains(name), "make smoke greps for {name}");
    }
}

/// What 0.7.0's `Config` was: four optional settings and nothing else, read with
/// serde's defaults, which ignore a field they do not know.
#[derive(serde::Deserialize, Debug, PartialEq)]
struct ConfigV07 {
    username: Option<String>,
    account: Option<String>,
    base_url: Option<String>,
    auto_login: Option<bool>,
}

impl Home {
    fn copy(&self) -> PathBuf {
        self.dir().join("config.json.profiles")
    }

    fn copy_json(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.copy()).unwrap()).unwrap()
    }

    /// 0.8.0 after `profiles adopt home` and `profiles add work`, with the adopted
    /// profile's account set.
    fn upgraded() -> Home {
        let home = Home::new();
        home.write_config(json!({"username": "owner@example.invalid", "account": "acct-old"}));
        std::fs::create_dir_all(home.item("x").parent().unwrap()).unwrap();
        std::fs::write(home.item("tokens"), session("old").to_string()).unwrap();
        home.ok(&["profiles", "adopt", "home"]);
        home.ok(&["profiles", "add", "work"]);
        home.ok(&["config", "set", "account", "acct-new", "--profile", "home"]);
        home
    }

    fn profile_count(&self) -> usize {
        self.json(&["profiles", "list"])["profiles"]
            .as_array()
            .unwrap()
            .len()
    }
}

/// Every command that can change the config keeps `config.json.profiles` current,
/// owner-only, and 0.7.0 reads the file 0.8.0 wrote as it is.
#[cfg(unix)]
#[test]
fn the_copy_for_the_way_back_follows_every_change() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::upgraded();
    assert_eq!(home.copy_json()["profiles"], listed(&home.config()));
    let mode = std::fs::metadata(home.copy()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let read: ConfigV07 = serde_json::from_value(home.config()).unwrap();
    assert_eq!(read.username.as_deref(), Some("owner@example.invalid"));
    assert_eq!(read.account.as_deref(), Some("acct-new"));
    for change in [
        &["profiles", "rename", "work", "job"][..],
        &["config", "set", "account", "acct-job", "--profile", "job"],
        &["-q", "auth", "logout", "--forget", "--profile", "job"],
        &["profiles", "remove", "job", "--force"],
    ] {
        home.ok(change);
        assert_eq!(
            home.copy_json()["profiles"],
            listed(&home.config()),
            "after {change:?}"
        );
    }
    // A read writes nothing and leaves the copy as it is.
    let before = std::fs::read(home.copy()).unwrap();
    home.ok(&["auth", "status", "--profile", "home"]);
    assert_eq!(std::fs::read(home.copy()).unwrap(), before);
    // With the last profile gone the copy goes, so no removed profile comes back.
    home.ok(&["profiles", "remove", "home", "--force"]);
    assert!(!home.copy().exists());
    home.write_config(json!({"account": "acct-07"}));
    assert_eq!(home.profile_count(), 0);
}

/// The way back after 0.7.0 rewrote the file: the profiles come back into the file as
/// 0.7.0 left it, and what it wrote stays. The copy is older than the file, and is
/// never put in its place.
#[test]
fn the_way_back_keeps_what_the_release_before_wrote() {
    let home = Home::upgraded();
    let saved = home.copy_json();
    // 0.7.0 wrote the file after the copy was taken: no profiles, a newer account.
    home.write_config(
        json!({"username": "owner@example.invalid", "account": "acct-07", "auto_login": false}),
    );
    assert_eq!(home.profile_count(), 2, "the profiles are back");
    let config = home.config();
    assert_eq!(config["account"], "acct-07", "0.7.0's account stays");
    assert_eq!(config["auto_login"], false, "0.7.0's setting stays");
    assert_eq!(listed(&config), saved["profiles"]);
    assert!(home.signed_in("home"), "the adopted session reads again");
    // Again: nothing changes.
    let once = home.config();
    home.ok(&["profiles", "list"]);
    assert_eq!(home.config(), once);
}

/// The way back after 0.7.0's `auth logout --forget` deleted the file: the profiles
/// alone come back, and none of the settings the logout cleared.
#[test]
fn the_way_back_after_the_file_was_deleted() {
    let home = Home::upgraded();
    std::fs::remove_file(home.dir().join("config.json")).unwrap();
    assert_eq!(home.profile_count(), 2);
    let config = home.config();
    assert!(
        config.get("username").is_none() && config.get("account").is_none(),
        "{config}"
    );
}

/// A file that has profiles is never touched by the copy, even one that differs.
#[test]
fn a_file_with_profiles_is_never_replaced_by_the_copy() {
    let home = Home::upgraded();
    let mut stale = home.copy_json();
    stale["profiles"]["other"] = json!({});
    std::fs::write(home.copy(), stale.to_string()).unwrap();
    let live = home.config();
    home.ok(&["auth", "status", "--profile", "home"]);
    assert_eq!(home.config(), live);
}

/// `auth logout` runs on a config it cannot parse: it finds the profile in the
/// `profiles` section where that still reads, and clears its session. A step that
/// needs the whole file (`--forget`'s settings) fails, and says so, after the rest ran.
/// Without `--profile` it is still exit 2.
#[test]
fn a_logout_runs_on_a_config_that_does_not_read() {
    let home = Home::new();
    home.ok(&["profiles", "add", "work"]);
    home.store("work", &session("work"));
    assert_eq!(home.vault_entries(), 1);
    let mut broken = home.config();
    broken["auto_login"] = json!("maybe");
    home.write_config(broken);
    assert_eq!(
        home.run(&["auth", "status", "--profile", "work"])
            .status
            .code(),
        Some(1)
    );

    let (code, e) = home.fails(&["auth", "logout"]);
    assert_eq!(code, 2, "{e}");
    assert_eq!(e["error"]["reason"], "profile_required", "{e}");

    let out = home.run(&["auth", "logout", "--profile", "work"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning"));
    assert_eq!(home.vault_entries(), 0, "the session went");

    home.store_raw_after_fix("work");
    let mut broken = home.config();
    broken["auto_login"] = json!("maybe");
    home.write_config(broken);
    let out = home.run(&["auth", "logout", "--forget", "--profile", "work"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "--forget's settings need the file"
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("the stored session"), "{said}");
    assert_eq!(home.vault_entries(), 0, "the session went all the same");

    // A file that is no JSON at all names nothing: exit 1, nothing found.
    std::fs::write(home.dir().join("config.json"), "not json").unwrap();
    let out = home.run(&["auth", "logout", "--profile", "work"]);
    assert_eq!(out.status.code(), Some(1));
}

/// A name the config does not know is logged out with a note and nothing cleared.
#[test]
fn a_logout_of_an_unknown_name_clears_nothing_and_says_so() {
    let home = Home::new();
    home.ok(&["profiles", "add", "home"]);
    home.store("home", &session("home"));
    let out = home.run(&["auth", "logout", "--profile", "typo"]);
    assert!(out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("not a configured profile") && said.contains("home"),
        "{said}"
    );
    assert!(home.signed_in("home"));
}

/// `auth reset` removes the vault and the keychain items from before profiles, after
/// asking: without a terminal or `--force` it is exit 6 with nothing removed.
#[test]
fn auth_reset_takes_the_items_from_before_profiles_after_asking() {
    let home = Home::new();
    std::fs::create_dir_all(home.item("x").parent().unwrap()).unwrap();
    std::fs::write(home.item("tokens"), session("old").to_string()).unwrap();
    home.ok(&["profiles", "adopt", "home"]);
    home.ok(&["profiles", "add", "work"]);
    home.store("work", &session("work"));

    let (code, _) = home.fails(&["auth", "reset"]);
    assert_eq!(code, 6);
    assert!(home.item("tokens").exists() && home.vault_entries() == 1);

    let done = home.json(&["auth", "reset", "--force"]);
    assert_eq!(done["schema"], "auth-reset/v1", "{done}");
    assert_eq!(done["items_removed"], 1, "{done}");
    assert!(!home.item("tokens").exists());
    assert_eq!(home.vault_entries(), 0);
    assert!(!home.signed_in("home") && !home.signed_in("work"));
    // The profiles stay listed, signed out.
    assert_eq!(
        home.json(&["profiles", "list"])["profiles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

/// The profiles of a config file, without the key that tells older releases the file
/// is newer: the copy keeps the profiles alone.
fn listed(config: &Value) -> Value {
    let mut profiles = config["profiles"].clone();
    if let Some(map) = profiles.as_object_mut() {
        map.remove(pk_cli_config::profile::NEWER_KEY);
    }
    profiles
}

/// A run stopped after writing the copy and before the config, on the first change:
/// the copy is ahead, and the next run puts its profiles into the config.
#[test]
fn a_run_stopped_after_the_copy_on_the_first_change_is_finished_by_the_next() {
    let home = Home::upgraded();
    let ahead = home.copy_json();
    home.write_config(json!({"username": "owner@example.invalid", "account": "acct-new"}));
    assert_eq!(home.profile_count(), 2);
    assert_eq!(listed(&home.config()), ahead["profiles"]);
}

/// A run stopped after writing the copy and before the config, with profiles already
/// there: the config stands, a read changes nothing, and the next change brings the
/// copy back in line.
#[test]
fn a_run_stopped_after_the_copy_leaves_the_config_standing() {
    let home = Home::upgraded();
    let mut ahead = home.copy_json();
    ahead["profiles"]["extra"] = json!({});
    std::fs::write(home.copy(), ahead.to_string()).unwrap();
    let live = std::fs::read(home.dir().join("config.json")).unwrap();
    home.ok(&["profiles", "list"]);
    home.ok(&["auth", "status", "--profile", "home"]);
    assert_eq!(std::fs::read(home.dir().join("config.json")).unwrap(), live);
    assert_eq!(home.profile_count(), 2);
    home.ok(&["profiles", "add", "third"]);
    assert_eq!(home.copy_json()["profiles"], listed(&home.config()));
}

/// The copy is written before the config, in the same locked step: one that cannot be
/// written fails the change with exit 5, and the config is not changed.
#[test]
fn a_copy_that_cannot_be_written_stops_the_change() {
    let home = Home::upgraded();
    std::fs::remove_file(home.copy()).unwrap();
    std::fs::create_dir_all(home.copy().join("in-the-way")).unwrap();
    let live = std::fs::read(home.dir().join("config.json")).unwrap();
    for change in [
        &["profiles", "add", "third"][..],
        &["config", "set", "account", "acct-x", "--profile", "work"],
    ] {
        let (code, e) = home.fails(change);
        assert_eq!(code, 5, "{change:?}: {e}");
        assert_eq!(std::fs::read(home.dir().join("config.json")).unwrap(), live);
    }
}

/// With the config's lock held by another process, a change waits, then fails with
/// exit 5, and writes neither the copy nor the config.
#[test]
fn a_held_lock_writes_nothing() {
    let home = Home::upgraded();
    let lock = std::fs::File::create(home.dir().join("config.json.lock")).unwrap();
    lock.lock().unwrap();
    let live = std::fs::read(home.dir().join("config.json")).unwrap();
    let copy = std::fs::read(home.copy()).unwrap();
    let (code, e) = home.fails(&["profiles", "add", "third"]);
    assert_eq!(code, 5, "{e}");
    assert_eq!(std::fs::read(home.dir().join("config.json")).unwrap(), live);
    assert_eq!(std::fs::read(home.copy()).unwrap(), copy);
    lock.unlock().unwrap();
    home.ok(&["profiles", "add", "third"]);
}

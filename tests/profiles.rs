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

/// `M1F_ACCOUNT` chooses nothing any more: an unknown variable, not an account.
#[test]
fn m1f_account_is_not_read() {
    let home = Home::new();
    home.ok(&["profiles", "add", "home"]);
    let status = home
        .m1f()
        .env("M1F_ACCOUNT", "acct-from-env")
        .args(["--json", "auth", "status", "--profile", "home"])
        .output()
        .unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(status.get("account").is_none(), "{status}");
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

/// The README's block after `<!-- marker -->`.
fn readme_block(marker: &str) -> String {
    let readme =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
    let after = readme
        .split_once(&format!("<!-- {marker} -->\n```sh\n"))
        .unwrap_or_else(|| panic!("no {marker} block"))
        .1;
    after.split_once("```").unwrap().0.to_string()
}

/// Run a README block with `sh`, with nothing of the caller's environment but PATH
/// and a home of the test's, so no command in it can reach an installed `m1f` or
/// the owner's files.
fn run_block(home: &Home, block: &str) {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(block)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home.0.path())
        .output()
        .unwrap();
    // A block that stops before it overwrites exits 1 from its `test`.
    assert!(
        matches!(out.status.code(), Some(0 | 1)),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The rollback and the way back in the README, each run twice: the rollback gives
/// 0.7.0 the file it had, the way back gives 0.8.0 its profiles again, and the next
/// rollback restores what 0.7.0 last had, not what it had before the first upgrade.
#[cfg(unix)]
#[test]
fn the_readmes_rollback_blocks_work_twice() {
    let home = Home::new();
    let before = json!({"username": "owner@example.invalid", "account": "acct-old"});
    home.write_config(before.clone());
    std::fs::create_dir_all(home.item("x").parent().unwrap()).unwrap();
    std::fs::write(home.item("tokens"), session("old").to_string()).unwrap();
    home.ok(&["profiles", "adopt", "home"]);
    home.ok(&["profiles", "add", "work"]);
    let upgraded = home.config();
    assert!(upgraded.get("profiles").is_some());

    let (rollback, way_back) = (readme_block("rollback"), readme_block("way-back"));
    for _ in 0..2 {
        run_block(&home, &rollback);
    }
    assert_eq!(home.config(), before, "0.7.0 gets the file it had");
    let saved = std::fs::read_to_string(home.dir().join("config.json.profiles")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), upgraded);

    // 0.7.0 changes a setting.
    let changed = json!({"username": "owner@example.invalid", "account": "acct-newer"});
    home.write_config(changed.clone());
    for _ in 0..2 {
        run_block(&home, &way_back);
    }
    assert_eq!(home.config(), upgraded, "0.8.0 gets its profiles back");
    assert!(home.signed_in("home"));
    assert!(!home.dir().join("config.json.profiles").exists());

    // The next rollback restores what 0.7.0 last had.
    run_block(&home, &rollback);
    assert_eq!(home.config(), changed);
}

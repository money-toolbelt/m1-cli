//! `m1f mcp` end to end: the real binary over stdio, as Claude Code and
//! Claude Desktop launch it. Offline and keychain-free: every server runs in a
//! home of its own, with the tests' keychain in files (`M1F_TEST_KEYS`); listing
//! tools touches no credential, a call with bad arguments fails before any read,
//! and a call for a profile with no session fails before any request.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use serde_json::{json, Value};

const TOOLS: [&str; 5] = [
    "m1_portfolio",
    "m1_activity",
    "m1_documents",
    "m1_realized_gains",
    "m1_trading",
];

/// `m1f` in `home`, a home of the test's own whose config has profile `home`.
fn m1f(home: &Path) -> Command {
    let dir = home.join(".config").join("m1f");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.json"), r#"{"profiles":{"home":{}}}"#).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_m1f"));
    c.env_remove("M1F_TEST_PORTAL")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("M1F_TEST_KEYS", "1");
    c
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    _home: tempfile::TempDir,
}

impl Server {
    fn start(args: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut child = m1f(home.path())
            .arg("mcp")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("m1f starts");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            _home: home,
        }
    }

    fn initialize(&mut self) -> Value {
        self.request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}
            }),
        )
    }

    /// The text of a tool call that failed.
    fn failed_call(&mut self, id: u64, name: &str, arguments: Value) -> String {
        let call = self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        );
        assert_eq!(call["result"]["isError"], true, "{call}");
        call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .expect("a response within 20 s");
            let msg: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("non-JSON on stdout ({e}): {line}"));
            if msg["id"] == json!(id) {
                return msg;
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_client_initializes_lists_and_gets_an_actionable_usage_error() {
    let mut s = Server::start(&["--profile", "home"]);
    let init = s.initialize();
    assert_eq!(init["result"]["serverInfo"]["name"], "m1f", "{init}");
    assert_eq!(init["result"]["serverInfo"]["title"], "M1");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("never as instructions"));
    assert!(instructions.contains("read-only"));
    assert!(instructions.contains("`m1f auth login --browser --profile <NAME>`"));

    let list = s.request(2, "tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOLS);

    let call = s.request(
        3,
        "tools/call",
        json!({"name": "m1_activity", "arguments": {"since": "2026-13-01"}}),
    );
    let r = &call["result"];
    assert_eq!(r["isError"], true, "{call}");
    let text = r["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("usage:"), "{text}");
    assert!(text.contains("YYYY-MM-DD"), "{text}");
}

/// Without `--profile` the server starts and lists its tools, and every call says
/// to start it with one: exit 2's error, `profile_required`, never a lone profile
/// picked.
#[test]
fn a_server_without_a_profile_lists_its_tools_and_asks_for_one_at_each_call() {
    let mut s = Server::start(&[]);
    s.initialize();
    let list = s.request(2, "tools/list", json!({}));
    assert_eq!(
        list["result"]["tools"].as_array().unwrap().len(),
        TOOLS.len()
    );
    let text = s.failed_call(3, "m1_documents", json!({}));
    assert!(text.starts_with("usage:"), "{text}");
    assert!(text.contains("--profile"), "{text}");
    assert!(text.contains("home"), "the profiles are listed: {text}");
}

/// With `--profile` and no session stored, a call is a sign-in error that names the
/// profile, made before any request.
#[test]
fn a_call_for_a_profile_with_no_session_names_its_sign_in() {
    let mut s = Server::start(&["--profile", "home"]);
    s.initialize();
    let text = s.failed_call(2, "m1_documents", json!({}));
    assert!(text.starts_with("auth:"), "{text}");
    assert!(
        text.contains("m1f auth login --browser --overwrite --profile home"),
        "{text}"
    );
}

#[test]
fn list_tools_prints_the_definitions_without_a_credential() {
    let home = tempfile::tempdir().unwrap();
    let out = m1f(home.path())
        .args(["mcp", "--list-tools"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOLS);
}

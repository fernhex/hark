//! End-to-end tests that run the hark binary. Linux only: the config location
//! is redirected through XDG_CONFIG_HOME, and the commands use `sh`.
#![cfg(target_os = "linux")]

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// A temporary config dir whose default profile sends nowhere, so the tests
/// never show desktop notifications or reach the network. Removed on drop.
struct TestConfig(PathBuf);

impl TestConfig {
    fn new(name: &str) -> Self {
        let dir = env::temp_dir().join(format!("hark-cli-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("hark")).unwrap();
        fs::write(
            dir.join("hark").join("config.toml"),
            "[profiles.default]\nsendto = []\n",
        )
        .unwrap();
        TestConfig(dir)
    }

    fn hark(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hark"));
        cmd.env("XDG_CONFIG_HOME", &self.0).args(args);
        cmd
    }
}

impl Drop for TestConfig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn passes_invalid_utf8_through_unchanged() {
    let config = TestConfig::new("utf8");
    let output = config
        .hark(&[
            "-t",
            "after",
            "sh",
            "-c",
            r#"printf '\377\376\n'; echo after"#,
        ])
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"\xff\xfe\nafter\n");
}

#[test]
fn keeps_stdout_and_stderr_separate() {
    let config = TestConfig::new("streams");
    let output = config
        .hark(&["sh", "-c", "echo out; echo err >&2"])
        .output()
        .unwrap();

    assert_eq!(output.stdout, b"out\n");
    assert_eq!(output.stderr, b"err\n");
}

#[test]
fn preserves_exit_code() {
    let config = TestConfig::new("exit");
    let status = config.hark(&["sh", "-c", "exit 3"]).status().unwrap();

    assert_eq!(status.code(), Some(3));
}

#[test]
fn reports_signal_as_128_plus_signal() {
    let config = TestConfig::new("signal");
    let status = config
        .hark(&["sh", "-c", "kill -TERM $$"])
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(128 + 15));
}

#[test]
fn shows_prompt_before_the_user_answers() {
    let config = TestConfig::new("prompt");
    let mut child = config
        .hark(&[
            "-t",
            "Enter a value",
            "sh",
            "-c",
            r#"printf 'Enter a value: '; read x; echo "got $x""#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    // The prompt must arrive while the child is still blocked on `read`
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen.ends_with(b"Enter a value: ") {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(chunk) => seen.extend(chunk),
            Err(_) => {
                let _ = child.kill();
                panic!(
                    "prompt not shown before input, got {:?}",
                    String::from_utf8_lossy(&seen)
                );
            }
        }
    }

    child.stdin.take().unwrap().write_all(b"yes\n").unwrap();
    assert!(child.wait().unwrap().success());
    seen.extend(rx.iter().flatten());
    assert_eq!(seen, b"Enter a value: got yes\n");
}

//! A ban list or a configuration file that does not read stops the start of the server binary.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

/// A configuration that reads, with missing keys, ports that the system picks and no request to
/// another host.
const CONFIG: &str = r#"[telemetry]
enabled = false
[update_checker]
enabled = false
[networking.java]
address = "127.0.0.1:0"
online_mode = false
encryption = false
[networking.bedrock]
enabled = false
[networking.lan_broadcast]
enabled = false
"#;

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.insert(path.clone(), Vec::new());
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

/// Starts the server in `dir`. A server that still runs after a minute is killed.
fn start(dir: &Path) -> (Option<ExitStatus>, String) {
    start_with(dir, &[])
}

fn start_with(dir: &Path, arguments: &[&str]) -> (Option<ExitStatus>, String) {
    let output = tempfile::tempdir().unwrap();
    // One handle for both streams: with two, a write to one overwrites the other.
    let log = output.path().join("output");
    let streams = File::create(&log).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_pumpkin"))
        .args(arguments)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(streams.try_clone().unwrap())
        .stderr(streams)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = server.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            server.kill().unwrap();
            server.wait().unwrap();
            break None;
        }
        thread::sleep(Duration::from_millis(50));
    };
    (
        status,
        String::from_utf8_lossy(&fs::read(&log).unwrap()).into_owned(),
    )
}

fn assert_start_refused(dir: &Path, expected: &[&str]) {
    let before = files(dir);
    let (status, output) = start(dir);
    assert_eq!(status.and_then(|status| status.code()), Some(1), "{output}");
    for text in expected {
        assert!(output.contains(text), "{text} is not in {output}");
    }
    assert_eq!(files(dir), before, "{output}");
}

#[test]
fn a_broken_ban_list_fails_closed() {
    for name in ["banned-players.json", "banned-ips.json"] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pumpkin.toml"), CONFIG).unwrap();
        fs::create_dir(dir.path().join("data")).unwrap();
        // An unreadable whitelist gets a copy at a start. Nothing may happen to it here.
        fs::write(dir.path().join("data/whitelist.json"), "[{").unwrap();
        fs::write(
            dir.path().join("data").join(name),
            "[\n  {\n    \"uuid\": \"",
        )
        .unwrap();

        assert_start_refused(dir.path(), &[name, "line 3"]);
    }
}

#[test]
fn a_ban_without_a_readable_key_fails_closed() {
    for (name, key) in [("banned-players.json", "uuid"), ("banned-ips.json", "ip")] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pumpkin.toml"), CONFIG).unwrap();
        fs::create_dir(dir.path().join("data")).unwrap();
        fs::write(dir.path().join("data/whitelist.json"), "[{").unwrap();
        fs::write(
            dir.path().join("data").join(name),
            format!("[\n  {{\n    \"{key}\": \"not a key\"\n  }}\n]\n"),
        )
        .unwrap();

        assert_start_refused(dir.path(), &[name, "line 2", key]);
    }
}

#[test]
fn a_broken_config_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let config = format!("white_list = \"true\"\n{CONFIG}");
    fs::write(dir.path().join("pumpkin.toml"), config).unwrap();

    assert_start_refused(dir.path(), &["pumpkin.toml", "line 1", "white_list"]);
}

/// A container often mounts an empty file. The server starts with the defaults and says so.
#[test]
fn an_empty_config_starts_with_one_warning() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pumpkin.toml"), "").unwrap();

    let (status, output) = start_with(dir.path(), &["--init-settings"]);

    assert_eq!(status.and_then(|status| status.code()), Some(0), "{output}");
    assert_eq!(
        output.matches("pumpkin.toml is empty").count(),
        1,
        "{output}"
    );
}

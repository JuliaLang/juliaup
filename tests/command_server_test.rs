//! `juliaup server add/list/remove` against a local server that publishes a
//! channel of its own, end to end through `juliaup add` and the launcher.

#![cfg(unix)]

use flate2::write::GzEncoder;
use flate2::Compression;
use predicates::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Response, Server};

mod utils;
use utils::TestEnv;

const CHANNEL: &str = "mock-1.0";
const MARKER: &str = "MOCK JULIA";

fn version_key() -> String {
    // The build metadata needs at least four parts, the second of which
    // juliaup reads as the architecture; the rest is a label.
    "1.0.0+mock.x64.mock.mock".to_string()
}

/// A tarball shaped like a distribution: one top-level directory holding a
/// `bin/julia` that is a shell script printing a marker.
fn build_distribution_tarball() -> Vec<u8> {
    let script = format!("#!/bin/sh\necho '{MARKER}'\n");
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut tar = tar::Builder::new(&mut gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "mock-dist/bin/julia", script.as_bytes())
            .unwrap();
        tar.finish().unwrap();
    }
    gz.finish().unwrap()
}

struct MockServer {
    base_url: String,
    db_version: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

/// The database a mock server publishes at `db_version`: `CHANNEL` and a
/// `release` channel that overlaps the primary's, plus `mock-2.0` from
/// version 1.0.1 on.
fn mock_db(db_version: &str) -> String {
    let key = version_key();
    let mut channels =
        format!(r#""{CHANNEL}":{{"Version":"{key}"}},"release":{{"Version":"{key}"}}"#);
    if db_version != "1.0.0" {
        channels.push_str(&format!(r#","mock-2.0":{{"Version":"{key}"}}"#));
    }
    format!(
        r#"{{"Version":"{db_version}","AvailableVersions":{{"{key}":{{"UrlPath":"dist/mock.tar.gz"}}}},"AvailableChannels":{{{channels}}}}}"#
    )
}

impl MockServer {
    fn start(db_version: &str, tarball: Vec<u8>) -> Self {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let triple = juliaup::get_juliaup_target();
        let db_version = Arc::new(Mutex::new(db_version.to_string()));

        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let server = Arc::clone(&server);
            let stop = Arc::clone(&stop);
            let db_version = Arc::clone(&db_version);
            thread::spawn(move || loop {
                match server.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(request)) => {
                        let url = request.url().to_string();
                        let version = db_version.lock().unwrap().clone();
                        let db_path =
                            format!("/juliaup/versiondb/versiondb-{version}-{triple}.json");
                        let response = if url.ends_with("CHANNELDBVERSION") {
                            Response::from_string(version.clone())
                        } else if url == db_path {
                            Response::from_string(mock_db(&version))
                        } else if url == "/dist/mock.tar.gz" {
                            Response::from_data(tarball.clone())
                        } else {
                            Response::from_string("not found")
                                .with_status_code(404)
                                .with_header(
                                    Header::from_bytes(&b"etag"[..], &b"\"mock\""[..]).unwrap(),
                                )
                        };
                        let _ = request.respond(response);
                    }
                    Ok(None) => {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            })
        };

        MockServer {
            base_url,
            db_version,
            stop,
            handle: Some(handle),
        }
    }

    fn publish(&self, db_version: &str) {
        *self.db_version.lock().unwrap() = db_version.to_string();
    }
}

/// The cache directory of the server at `base_url`, which `server add`
/// creates under `<depot>/juliaup/servers/`.
fn cache_dir(env: &TestEnv) -> std::path::PathBuf {
    let servers = env.depot_path().join("juliaup").join("servers");
    let mut dirs: Vec<_> = std::fs::read_dir(&servers)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    dirs.pop().unwrap()
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn server_add_resolves_and_installs_a_foreign_channel() {
    let env = TestEnv::new();
    let server = MockServer::start("1.0.0", build_distribution_tarball());

    env.juliaup()
        .args(["server", "add", &server.base_url, "--name", "mock"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Added"));

    env.juliaup()
        .args(["server", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("primary"))
        .stdout(predicate::str::contains("mock"))
        .stdout(predicate::str::contains("1.0.0"));

    let config = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(config.contains("\"Servers\""), "config: {config}");
    assert!(config.contains(&server.base_url), "config: {config}");

    // The channel is visible without any download having happened.
    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains(CHANNEL));

    // Adding the same server again is a no-op that succeeds; with options it
    // applies them. The URL may be given with or without a trailing slash.
    env.juliaup()
        .args(["server", "add", &format!("{}/", server.base_url)])
        .assert()
        .success()
        .stderr(predicate::str::contains("Unchanged"))
        .stderr(predicate::str::contains("already configured"));
    let config = std::fs::read_to_string(env.config_path()).unwrap();
    assert_eq!(config.matches("\"Url\"").count(), 1, "config: {config}");
    assert!(config.contains("\"mock\""), "config: {config}");

    env.juliaup()
        .args([
            "server",
            "add",
            &server.base_url,
            "--name",
            "mock",
            "--first",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Updated"))
        .stderr(predicate::str::contains("before the primary"));
    env.juliaup()
        .args(["server", "list"])
        .assert()
        .success()
        .stdout(predicate::str::is_match("(?m)^ *1 +mock ").unwrap());
    env.juliaup()
        .args([
            "server",
            "add",
            &server.base_url,
            "--name",
            "mock",
            "--first",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Unchanged"));
    env.juliaup()
        .args(["server", "add", &server.base_url])
        .assert()
        .success()
        .stderr(predicate::str::contains("after the primary"));

    // A name is unique across servers.
    env.juliaup()
        .args(["server", "add", "http://127.0.0.1:9/", "--name", "mock"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already configured"));

    // Installing resolves the channel through the added server; the absolute
    // UrlPath makes the download go there rather than to the primary.
    env.juliaup().args(["add", CHANNEL]).assert().success();

    env.julia()
        .arg(format!("+{CHANNEL}"))
        .assert()
        .success()
        .stdout(predicate::str::contains(MARKER));

    // Removing the server drops the channel from what can be added, but not
    // what is installed.
    let cache_dir = cache_dir(&env);
    assert!(
        cache_dir.exists(),
        "server cache should be at {cache_dir:?}"
    );
    env.juliaup()
        .args(["server", "remove", "mock"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Removed"));

    let config = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(!config.contains("\"Servers\""), "config: {config}");
    assert!(!cache_dir.exists(), "server cache should be gone");

    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains(CHANNEL).not());

    env.juliaup()
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains(CHANNEL));

    env.julia()
        .arg(format!("+{CHANNEL}"))
        .assert()
        .success()
        .stdout(predicate::str::contains(MARKER));
}

#[test]
fn server_add_rejects_what_is_not_a_juliaup_server() {
    let env = TestEnv::new();

    // Nothing listens here.
    env.juliaup()
        .args(["server", "add", "http://127.0.0.1:9/"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "does not serve a juliaup version database",
        ));

    // Plain HTTP off localhost is refused before any request is made.
    env.juliaup()
        .args(["server", "add", "http://mirror.example.com/"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("HTTPS"));

    let config = std::fs::read_to_string(env.config_path()).unwrap_or_default();
    assert!(!config.contains("\"Servers\""), "config: {config}");

    env.juliaup()
        .args(["server", "remove", "nothing"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No server"));
}

#[test]
fn server_list_without_servers_shows_only_the_primary() {
    let env = TestEnv::new();
    env.juliaup()
        .args(["server", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("primary"))
        .stdout(predicate::str::contains("julialang-s3.julialang.org"));
}

#[test]
fn server_first_shadows_the_primary_channel() {
    let env = TestEnv::new();
    let server = MockServer::start("1.0.0", build_distribution_tarball());
    let release_is_mock = predicate::str::is_match(r"(?m)^ *release +1\.0\.0\+mock").unwrap();

    env.juliaup()
        .args(["server", "add", &server.base_url])
        .assert()
        .success();
    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains(CHANNEL))
        .stdout(release_is_mock.clone().not());

    env.juliaup()
        .args(["server", "add", &server.base_url, "--first"])
        .assert()
        .success();
    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(release_is_mock);
}

#[test]
fn update_refreshes_an_added_servers_database() {
    let env = TestEnv::new();
    let server = MockServer::start("1.0.0", build_distribution_tarball());

    env.juliaup()
        .args(["server", "add", &server.base_url])
        .assert()
        .success();
    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("mock-2.0").not());

    server.publish("1.0.1");
    // The hidden command that updates the version database.
    env.juliaup()
        .arg("0cf1528f-0b15-46b1-9ac9-e5bf5ccccbcf")
        .assert()
        .success();
    env.juliaup()
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("mock-2.0"));
    env.juliaup()
        .args(["server", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1.0.1"));
}

#[test]
fn server_add_matches_urls_not_names() {
    let env = TestEnv::new();
    let a = MockServer::start("1.0.0", build_distribution_tarball());
    let b = MockServer::start("1.0.0", build_distribution_tarball());

    // A name that looks like another server's URL does not stand for it.
    env.juliaup()
        .args(["server", "add", &a.base_url, "--name", &b.base_url])
        .assert()
        .success();
    env.juliaup()
        .args(["server", "add", &b.base_url])
        .assert()
        .success()
        .stderr(predicate::str::contains("Added"));
    let config = std::fs::read_to_string(env.config_path()).unwrap();
    assert_eq!(config.matches("\"Url\"").count(), 2, "config: {config}");

    // Removing by that URL removes the server at it, not the one named so.
    env.juliaup()
        .args(["server", "remove", &b.base_url])
        .assert()
        .success();
    let config = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(config.contains(&a.base_url), "config: {config}");
    assert_eq!(config.matches("\"Url\"").count(), 1, "config: {config}");
}

#[test]
fn launcher_auto_installs_a_channel_of_an_added_server() {
    let env = TestEnv::new();
    let server = MockServer::start("1.0.0", build_distribution_tarball());

    env.juliaup()
        .args(["server", "add", &server.base_url])
        .assert()
        .success();
    env.juliaup()
        .args(["config", "autoinstallchannels", "true"])
        .assert()
        .success();

    env.julia()
        .arg(format!("+{CHANNEL}"))
        .assert()
        .success()
        .stdout(predicate::str::contains(MARKER));
}

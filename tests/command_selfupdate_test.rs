//! End-to-end self-update integration tests (see issue #805).
//!
//! These exercise the full upgrade scenario against a local mock server, both
//! for the explicit `juliaup self update` command and for the automatic
//! self-update that `julialauncher` triggers in the background at Julia startup.
//!
//! Requires the `selfupdate` feature (the real self-update code path) and a
//! Unix host (the self-update implementation is non-Windows).
#![cfg(all(unix, feature = "selfupdate"))]

mod utils;
use utils::{copy_executable, TestEnv};

use assert_cmd::cargo::cargo_bin;
use assert_cmd::Command;
use flate2::write::GzEncoder;
use flate2::Compression;
use predicates::prelude::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Response, Server};

/// Build a gzip-compressed tar containing `juliaup` and `julialauncher` at the
/// archive root, mirroring the layout of a real juliaup release tarball.
fn build_juliaup_tarball(juliaup: &Path, julialauncher: &Path) -> Vec<u8> {
    fn append_exec<W: Write>(tar: &mut tar::Builder<W>, src: &Path, name: &str) {
        let data = std::fs::read(src).unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        tar.append_data(&mut header, name, &data[..]).unwrap();
    }

    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut tar = tar::Builder::new(&mut gz);
        append_exec(&mut tar, juliaup, "juliaup");
        append_exec(&mut tar, julialauncher, "julialauncher");
        tar.finish().unwrap();
    }
    gz.finish().unwrap()
}

/// A local HTTP server that mocks the juliaup release endpoints needed by
/// `juliaup self update`.
struct MockServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    /// `db_version` is served for the versions-db version check; serving the
    /// bundled value means no versions-db download is triggered. `new_version`
    /// is served as the available juliaup version, and `tarball` is returned for
    /// any juliaup binary download request, or a 404 with an S3-style XML error
    /// body when it is `None`.
    fn start(db_version: String, new_version: String, tarball: Option<Vec<u8>>) -> Self {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let base_url = format!("http://127.0.0.1:{}", port);

        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let server = Arc::clone(&server);
            let stop = Arc::clone(&stop);
            thread::spawn(move || loop {
                match server.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(request)) => {
                        let url = request.url().to_string();
                        let response = if url.ends_with("CHANNELDBVERSION") {
                            Response::from_string(db_version.clone())
                        } else if url.ends_with("CHANNELVERSION") {
                            Response::from_string(new_version.clone())
                        } else if url.contains("/juliaup-") && url.ends_with(".tar.gz") {
                            match &tarball {
                                Some(tarball) => Response::from_data(tarball.clone()),
                                None => Response::from_string(
                                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                                     <Error><Code>NoSuchKey</Code></Error>",
                                )
                                .with_status_code(404),
                            }
                        } else {
                            // Catch-all (e.g. the nightly etag-support probe):
                            // respond 200 with an etag header.
                            Response::from_string("").with_header(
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
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// An isolated juliaup "install" laid out so that the self-update code (which
/// derives its paths from the running executable) operates here instead of
/// clobbering the cargo target directory:
///   <install>/bin/juliaup        (running exe)
///   <install>/bin/julialauncher  (the launcher, named `julia` in dev builds)
///   <install>/bin/julia          (symlink -> julialauncher, as the installer makes)
///   <install>/juliaupself.json   (self config)
struct Install {
    dir: assert_fs::TempDir,
    juliaup_exe: PathBuf,
    julialauncher_exe: PathBuf,
    julia_symlink: PathBuf,
}

impl Install {
    fn setup() -> Self {
        let dir = assert_fs::TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();

        let juliaup_exe = bin.join("juliaup");
        let julialauncher_exe = bin.join("julialauncher");
        copy_executable(&cargo_bin("juliaup"), &juliaup_exe);
        copy_executable(&cargo_bin("julia"), &julialauncher_exe);

        // The installer creates this symlink; self-update wipes it (whole-dir
        // swap) and the `_post-update` hook restores it.
        let julia_symlink = bin.join("julia");
        std::os::unix::fs::symlink(&julialauncher_exe, &julia_symlink).unwrap();

        // A minimal self config is required for selfupdate-feature builds to
        // load the configuration at all.
        std::fs::write(dir.path().join("juliaupself.json"), "{}").unwrap();

        Install {
            dir,
            juliaup_exe,
            julialauncher_exe,
            julia_symlink,
        }
    }

    fn self_config_path(&self) -> PathBuf {
        self.dir.path().join("juliaupself.json")
    }

    fn self_update_recorded(&self) -> bool {
        std::fs::read_to_string(self.self_config_path())
            .map(|s| s.contains("LastSelfUpdate"))
            .unwrap_or(false)
    }
}

#[test]
fn self_update_end_to_end() {
    let env = TestEnv::new();
    let install = Install::setup();
    let juliaup_exe = &install.juliaup_exe;
    let julia_symlink = &install.julia_symlink;

    let juliaup = |server: Option<&str>| {
        let mut cmd = Command::new(juliaup_exe);
        env.apply_env(&mut cmd);
        if let Some(server) = server {
            cmd.env("JULIAUP_SERVER", server);
            cmd.env("JULIAUP_NIGHTLY_SERVER", server);
        }
        cmd
    };

    // --- 2. Disable automatic self-update (and background versiondb updates) ---
    juliaup(None)
        .args(["config", "startupselfupdateinterval", "0"])
        .assert()
        .success();
    juliaup(None)
        .args(["config", "backgroundselfupdateinterval", "0"])
        .assert()
        .success();
    juliaup(None)
        .args(["config", "versionsdbupdateinterval", "0"])
        .assert()
        .success();

    // --- 3. Set up state against the real server: a channel, a link, an alias ---
    juliaup(None).args(["add", "1.10.10"]).assert().success();
    juliaup(None)
        .args(["default", "1.10.10"])
        .assert()
        .success();
    juliaup(None)
        .args(["link", "custom", "/usr/bin/false"])
        .assert()
        .success();
    juliaup(None)
        .args(["link", "stable", "+1.10.10"])
        .assert()
        .success();

    // --- 4. Mock a newer juliaup as available on a loopback server ---
    let bundled_db_version = juliaup::get_bundled_dbversion().unwrap().to_string();
    let tarball = build_juliaup_tarball(&install.juliaup_exe, &install.julialauncher_exe);
    let server = MockServer::start(bundled_db_version, "999.0.0".to_string(), Some(tarball));

    // --- 5. Self update ---
    juliaup(Some(&server.base_url))
        .args(["self", "update"])
        .assert()
        .success()
        .stderr(
            predicate::str::contains("Updated Juliaup to version 999.0.0")
                .or(predicate::str::contains("Found new version 999.0.0")),
        );

    // --- 6. Verify the installation still works ---
    // The launcher symlink must have been restored by the post-update hook.
    assert!(
        julia_symlink.symlink_metadata().is_ok(),
        "julia launcher symlink should be restored after self-update"
    );

    // juliaup itself runs and the configured state survived the update.
    juliaup(None).args(["status"]).assert().success().stdout(
        predicate::str::contains("1.10.10")
            .and(predicate::str::contains("custom"))
            .and(predicate::str::contains("stable")),
    );

    // The self-update timestamp was recorded.
    assert!(
        install.self_update_recorded(),
        "self config should record LastSelfUpdate, got: {:?}",
        std::fs::read_to_string(install.self_config_path())
    );

    // And Julia actually runs via the restored launcher.
    let mut julia_cmd = Command::new(julia_symlink);
    env.apply_env(&mut julia_cmd);
    julia_cmd
        .args(["-e", "print(VERSION)"])
        .assert()
        .success()
        .stdout("1.10.10");

    drop(server);
}

/// Verifies the automatic self-update that `julialauncher` triggers at Julia
/// startup: when `startupselfupdateinterval` has elapsed, running `julia`
/// spawns `juliaup self update` in a background daemon (and then execs into
/// Julia). This is the path that historically caused issues because the
/// self-update runs detached from the foreground Julia process.
#[test]
fn self_update_auto_triggered_by_launcher() {
    let env = TestEnv::new();
    let install = Install::setup();
    let juliaup_exe = &install.juliaup_exe;

    let juliaup = || {
        let mut cmd = Command::new(juliaup_exe);
        env.apply_env(&mut cmd);
        cmd
    };

    // Disable background versiondb updates, but enable startup self-update so
    // the launcher will auto-trigger it. With no prior self-update recorded,
    // the interval is considered elapsed on the next `julia` invocation.
    juliaup()
        .args(["config", "versionsdbupdateinterval", "0"])
        .assert()
        .success();
    juliaup()
        .args(["config", "startupselfupdateinterval", "1"])
        .assert()
        .success();

    // Install + default a Julia so the launcher has something to exec into.
    juliaup().args(["add", "1.10.10"]).assert().success();
    juliaup().args(["default", "1.10.10"]).assert().success();

    // Mock a newer juliaup as available on a loopback server.
    let bundled_db_version = juliaup::get_bundled_dbversion().unwrap().to_string();
    let tarball = build_juliaup_tarball(&install.juliaup_exe, &install.julialauncher_exe);
    let server = MockServer::start(bundled_db_version, "999.0.0".to_string(), Some(tarball));

    // Precondition: no self-update has happened yet.
    assert!(
        !install.self_update_recorded(),
        "self-update should not have run before launching julia"
    );

    // Run the launcher via the `julia` symlink. On Unix it forks a background
    // daemon that auto-triggers `juliaup self update` (inheriting the mock
    // server env), then execs into Julia which prints its version. The
    // self-update proceeds asynchronously after `julia` returns.
    let mut julia_cmd = Command::new(&install.julia_symlink);
    env.apply_env(&mut julia_cmd);
    julia_cmd
        .env("JULIAUP_SERVER", &server.base_url)
        .env("JULIAUP_NIGHTLY_SERVER", &server.base_url)
        .args(["-e", "print(VERSION)"])
        .assert()
        .success()
        .stdout("1.10.10");

    // Wait for the detached self-update to finish: it records the timestamp and
    // the `_post-update` hook restores the launcher symlink. Poll for the final
    // stable state to avoid racing the mid-update directory swap.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if install.self_update_recorded() && install.julia_symlink.symlink_metadata().is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "launcher-triggered self-update did not complete within timeout; self config: {:?}",
            std::fs::read_to_string(install.self_config_path())
        );
        thread::sleep(Duration::from_millis(250));
    }

    // Julia still runs via the restored launcher symlink after the auto-update.
    let mut julia_cmd = Command::new(&install.julia_symlink);
    env.apply_env(&mut julia_cmd);
    julia_cmd
        .args(["-e", "print(VERSION)"])
        .assert()
        .success()
        .stdout("1.10.10");

    drop(server);
}

/// A missing release tarball must be reported as an HTTP error, not as a
/// corrupt archive, and must leave the installed binaries alone.
#[test]
fn self_update_missing_tarball() {
    let env = TestEnv::new();
    let install = Install::setup();
    let juliaup_before = std::fs::read(&install.juliaup_exe).unwrap();
    let julialauncher_before = std::fs::read(&install.julialauncher_exe).unwrap();

    let bundled_db_version = juliaup::get_bundled_dbversion().unwrap().to_string();
    let server = MockServer::start(bundled_db_version, "999.0.0".to_string(), None);

    let mut cmd = Command::new(&install.juliaup_exe);
    env.apply_env(&mut cmd);
    cmd.env("JULIAUP_SERVER", &server.base_url)
        .args(["self", "update"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("HTTP 404")
                .and(predicate::str::contains("gzip header").not())
                .and(predicate::str::contains("Failed to extract").not()),
        );

    assert_eq!(std::fs::read(&install.juliaup_exe).unwrap(), juliaup_before);
    assert_eq!(
        std::fs::read(&install.julialauncher_exe).unwrap(),
        julialauncher_before
    );
    assert!(install.julia_symlink.symlink_metadata().is_ok());

    drop(server);
}

/// Self-update replaces the install's `bin` folder wholesale. When
/// `bin/juliaup` is a symlink into another folder, that folder is not
/// Juliaup's to replace.
#[test]
fn self_update_keeps_folder_behind_symlinked_juliaup() {
    let env = TestEnv::new();
    let install = assert_fs::TempDir::new().unwrap();
    let bin = install.path().join("bin");
    let tools = install.path().join("tools");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&tools).unwrap();

    copy_executable(&cargo_bin("juliaup"), &tools.join("juliaup"));
    std::os::unix::fs::symlink("../tools/juliaup", bin.join("juliaup")).unwrap();
    let unrelated = tools.join("unrelated");
    std::fs::write(&unrelated, "not Juliaup's").unwrap();
    std::fs::write(install.path().join("juliaupself.json"), "{}").unwrap();

    let bundled_db_version = juliaup::get_bundled_dbversion().unwrap().to_string();
    let tarball = build_juliaup_tarball(&cargo_bin("juliaup"), &cargo_bin("julia"));
    let server = MockServer::start(bundled_db_version, "999.0.0".to_string(), Some(tarball));

    let mut cmd = Command::new(bin.join("juliaup"));
    env.apply_env(&mut cmd);
    cmd.env("JULIAUP_SERVER", &server.base_url)
        .env("JULIAUP_NIGHTLY_SERVER", &server.base_url)
        .args(["self", "update"])
        .assert()
        .success();

    assert!(
        unrelated.exists(),
        "self-update deleted a file outside the install's bin folder"
    );
    assert!(
        bin.join("julialauncher").exists(),
        "self-update did not install into the bin folder"
    );

    drop(server);
}

const CRON_TASK_GUID: &str = "4c79c12db1d34bbbab1f6c6f838f423f";

/// Turn a crontab command field into what cron passes to `/bin/sh`: cron
/// replaces `\%` by `%` and cuts the command at an unescaped `%`.
fn cron_command_for_shell(field: &str) -> String {
    let mut command = String::new();
    let mut chars = field.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'%') => {
                command.push('%');
                chars.next();
            }
            '%' => panic!("unescaped `%` in crontab command `{field}`"),
            _ => command.push(c),
        }
    }
    command
}

/// The background self-update runs `juliaup` from a crontab entry. Reach the
/// install through a symlinked home whose resolved name holds a space and a
/// `%`, both of which the crontab entry must quote.
#[test]
fn background_selfupdate_quotes_juliaup_path_for_cron() {
    let env = TestEnv::new();
    let root = assert_fs::TempDir::new().unwrap();

    let real_home = root.path().join("real home 50%");
    let home = root.path().join("linked home 50%");
    std::fs::create_dir_all(real_home.join(".juliaup").join("bin")).unwrap();
    std::os::unix::fs::symlink(&real_home, &home).unwrap();
    let juliaup_exe = home.join(".juliaup").join("bin").join("juliaup");
    copy_executable(&cargo_bin("juliaup"), &juliaup_exe);
    std::fs::write(home.join(".juliaup").join("juliaupself.json"), "{}").unwrap();

    // A stand-in `crontab` that lists an empty table and records the new one.
    // It is written elsewhere and copied into place by `cp`, so that no other
    // test's child process can hold it open for writing when it runs.
    let mock_bin = root.path().join("mockbin");
    std::fs::create_dir_all(&mock_bin).unwrap();
    let captured = root.path().join("crontab.txt");
    let script = root.path().join("crontab.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"-l\" ] && exit 0\ncat > '{}'\n",
            captured.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    copy_executable(&script, &mock_bin.join("crontab"));

    let mut cmd = Command::new(&juliaup_exe);
    env.apply_env(&mut cmd);
    cmd.env("HOME", &home)
        .env("PATH", format!("{}:/usr/bin:/bin", mock_bin.display()))
        .env_remove("WSL_DISTRO_NAME")
        .args(["config", "backgroundselfupdateinterval", "10"])
        .assert()
        .success();

    let crontab = std::fs::read_to_string(&captured).unwrap();
    let entry = crontab
        .lines()
        .find(|line| line.contains(CRON_TASK_GUID))
        .unwrap_or_else(|| panic!("no juliaup entry in crontab:\n{crontab}"));
    let field = entry.splitn(6, ' ').nth(5).unwrap();
    let command = cron_command_for_shell(field);

    let words = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("set -- {command}; printf '%s\\n' \"$@\""))
        .output()
        .unwrap();
    let words = String::from_utf8(words.stdout).unwrap();
    let words: Vec<&str> = words.lines().collect();

    assert_eq!(words.len(), 2, "shell split `{command}` into {words:?}");
    assert_eq!(
        std::fs::canonicalize(words[0]).unwrap(),
        std::fs::canonicalize(&juliaup_exe).unwrap()
    );
    assert_eq!(words[1], CRON_TASK_GUID);
}

const NO_INSTALLATION: &str = "Could not identify the Juliaup installation";

/// `install/bin/juliaup` links to the binary in `other/tools`, and `other`
/// looks like a second installation with a different `bin/juliaup`.
struct ForeignTarget {
    _root: assert_fs::TempDir,
    install_bin: PathBuf,
    other_tools_juliaup: PathBuf,
    other_bin: PathBuf,
}

impl ForeignTarget {
    fn setup() -> Self {
        let root = assert_fs::TempDir::new().unwrap();
        let install = root.path().join("install");
        let other = root.path().join("other");
        let install_bin = install.join("bin");
        let other_bin = other.join("bin");
        let other_tools = other.join("tools");
        for dir in [&install_bin, &other_bin, &other_tools] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(install.join("juliaupself.json"), "{}").unwrap();
        std::fs::write(other.join("juliaupself.json"), "{}").unwrap();

        let other_tools_juliaup = other_tools.join("juliaup");
        copy_executable(&cargo_bin("juliaup"), &other_tools_juliaup);
        std::os::unix::fs::symlink("../../other/tools/juliaup", install_bin.join("juliaup"))
            .unwrap();
        std::fs::write(other_bin.join("juliaup"), "a different juliaup").unwrap();
        std::fs::write(other_bin.join("unrelated"), "not Juliaup's").unwrap();

        ForeignTarget {
            _root: root,
            install_bin,
            other_tools_juliaup,
            other_bin,
        }
    }

    fn assert_other_untouched(&self) {
        assert_eq!(
            std::fs::read_to_string(self.other_bin.join("juliaup")).unwrap(),
            "a different juliaup"
        );
        assert!(self.other_bin.join("unrelated").exists());
    }
}

fn self_update(exe: &Path, env: &TestEnv, server: &MockServer) -> assert_cmd::assert::Assert {
    let mut cmd = Command::new(exe);
    env.apply_env(&mut cmd);
    cmd.env("JULIAUP_SERVER", &server.base_url)
        .env("JULIAUP_NIGHTLY_SERVER", &server.base_url)
        .args(["self", "update"])
        .assert()
}

fn mock_update_server() -> MockServer {
    let bundled_db_version = juliaup::get_bundled_dbversion().unwrap().to_string();
    let tarball = build_juliaup_tarball(&cargo_bin("juliaup"), &cargo_bin("julia"));
    MockServer::start(bundled_db_version, "999.0.0".to_string(), Some(tarball))
}

/// Started as `install/bin/juliaup`, self-update may update `install/bin` and
/// nothing else. macOS reports that path, so the installation is known there;
/// Linux reports only the resolved `other/tools/juliaup`, so it must refuse.
#[test]
fn self_update_through_symlink_into_other_install() {
    let env = TestEnv::new();
    let layout = ForeignTarget::setup();
    let server = mock_update_server();

    let assert = self_update(&layout.install_bin.join("juliaup"), &env, &server);

    layout.assert_other_untouched();
    if cfg!(target_os = "macos") {
        assert.success();
        assert!(layout.install_bin.join("julialauncher").exists());
    } else {
        assert
            .failure()
            .stderr(predicate::str::contains(NO_INSTALLATION));
    }
}

/// Started as `other/tools/juliaup`, no folder qualifies as its installation:
/// `other/bin/juliaup` is a different file. Self-update must refuse.
#[test]
fn self_update_refuses_without_identified_installation() {
    let env = TestEnv::new();
    let layout = ForeignTarget::setup();
    let server = mock_update_server();

    self_update(&layout.other_tools_juliaup, &env, &server)
        .failure()
        .stderr(predicate::str::contains(NO_INSTALLATION));

    layout.assert_other_untouched();
}

/// Started as `~/tools/juliaup`, which `~/.juliaup/bin/juliaup` links to, the
/// running binary does not identify `~/.juliaup`. Self-uninstall must refuse
/// before asking for confirmation, and leave the unrelated `~/bin/julia`.
#[test]
fn self_uninstall_refuses_without_identified_installation() {
    let env = TestEnv::new();
    let home = assert_fs::TempDir::new().unwrap();
    let install_bin = home.path().join(".juliaup").join("bin");
    let tools = home.path().join("tools");
    let home_bin = home.path().join("bin");
    for dir in [&install_bin, &tools, &home_bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(home.path().join(".juliaup").join("juliaupself.json"), "{}").unwrap();
    copy_executable(&cargo_bin("juliaup"), &tools.join("juliaup"));
    std::os::unix::fs::symlink(tools.join("juliaup"), install_bin.join("juliaup")).unwrap();
    std::fs::write(install_bin.join("julialauncher"), "").unwrap();
    std::os::unix::fs::symlink("julialauncher", install_bin.join("julia")).unwrap();
    std::fs::write(home_bin.join("julia"), "unrelated").unwrap();

    // Should uninstall get past the refusal, it would edit the crontab; give
    // it one that does nothing.
    let mock_bin = home.path().join("mockbin");
    std::fs::create_dir_all(&mock_bin).unwrap();
    copy_executable(Path::new("/usr/bin/true"), &mock_bin.join("crontab"));

    let mut cmd = Command::new(tools.join("juliaup"));
    env.apply_env(&mut cmd);
    cmd.env("HOME", home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", mock_bin.display()))
        .args(["self", "uninstall"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(NO_INSTALLATION));

    assert_eq!(
        std::fs::read_to_string(home_bin.join("julia")).unwrap(),
        "unrelated"
    );
    assert!(install_bin.join("julialauncher").exists());
}

/// `~/.juliaup/bin` is a symlink to `~/bin`, which holds an unrelated
/// `julia`. Juliaup does not own `~/bin`, so self-uninstall and self-update
/// must refuse.
#[test]
fn symlinked_bin_folder_is_not_an_installation() {
    let env = TestEnv::new();
    let home = assert_fs::TempDir::new().unwrap();
    let install = home.path().join(".juliaup");
    let home_bin = home.path().join("bin");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::create_dir_all(&home_bin).unwrap();
    std::fs::write(install.join("juliaupself.json"), "{}").unwrap();
    std::os::unix::fs::symlink(&home_bin, install.join("bin")).unwrap();
    copy_executable(&cargo_bin("juliaup"), &home_bin.join("juliaup"));
    std::fs::write(home_bin.join("julialauncher"), "launcher").unwrap();
    std::fs::write(home_bin.join("julia"), "unrelated").unwrap();
    let server = mock_update_server();

    let juliaup = install.join("bin").join("juliaup");
    let mut cmd = Command::new(&juliaup);
    env.apply_env(&mut cmd);
    cmd.env("HOME", home.path())
        .args(["self", "uninstall"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(NO_INSTALLATION));
    self_update(&juliaup, &env, &server)
        .failure()
        .stderr(predicate::str::contains(NO_INSTALLATION));

    assert_eq!(
        std::fs::read_to_string(home_bin.join("julia")).unwrap(),
        "unrelated"
    );
    assert!(install.join("bin").symlink_metadata().unwrap().is_symlink());
}

/// `install/bin/juliaup` links to `~/tools/juliaup`, next to an unrelated
/// `~/tools/julia`. The post-update hook may only touch `install/bin`. Linux
/// reports only the resolved `~/tools/juliaup`, so there the installation is
/// unidentified and the hook must fail.
#[test]
fn post_update_changes_only_the_installation() {
    let env = TestEnv::new();
    let root = assert_fs::TempDir::new().unwrap();
    let install_bin = root.path().join("install").join("bin");
    let tools = root.path().join("home").join("tools");
    std::fs::create_dir_all(&install_bin).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(root.path().join("install").join("juliaupself.json"), "{}").unwrap();
    copy_executable(&cargo_bin("juliaup"), &tools.join("juliaup"));
    std::fs::write(tools.join("julialauncher"), "launcher").unwrap();
    std::fs::write(tools.join("julia"), "unrelated").unwrap();
    std::os::unix::fs::symlink(tools.join("juliaup"), install_bin.join("juliaup")).unwrap();
    std::fs::write(install_bin.join("julialauncher"), "launcher").unwrap();

    let mut cmd = Command::new(install_bin.join("juliaup"));
    env.apply_env(&mut cmd);
    let assert = cmd
        .env("HOME", root.path().join("home"))
        .arg("_post-update")
        .assert();

    assert!(!tools.join("julia").symlink_metadata().unwrap().is_symlink());
    assert_eq!(
        std::fs::read_to_string(tools.join("julia")).unwrap(),
        "unrelated"
    );
    if cfg!(target_os = "macos") {
        assert.success();
        assert!(install_bin
            .join("julia")
            .symlink_metadata()
            .unwrap()
            .is_symlink());
    } else {
        assert
            .failure()
            .stderr(predicate::str::contains(NO_INSTALLATION));
    }
}

/// `~/.juliaup/bin/juliaup` links to `~/tools/juliaup`. `juliaup gui` must
/// start the `juliaupgui` installed next to `julia`, in `~/.juliaup/bin`.
/// Linux reports only the resolved `~/tools/juliaup`, so there the
/// installation is unidentified and the command must fail.
#[test]
fn gui_runs_from_installation_bin_folder() {
    let env = TestEnv::new();
    let home = assert_fs::TempDir::new().unwrap();
    let install_bin = home.path().join(".juliaup").join("bin");
    let tools = home.path().join("tools");
    std::fs::create_dir_all(&install_bin).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(home.path().join(".juliaup").join("juliaupself.json"), "{}").unwrap();
    copy_executable(&cargo_bin("juliaup"), &tools.join("juliaup"));
    std::os::unix::fs::symlink(tools.join("juliaup"), install_bin.join("juliaup")).unwrap();

    // A stand-in GUI that records that it ran. It is written elsewhere and
    // copied into place by `cp`, as `copy_executable` explains.
    let ran = home.path().join("gui-ran");
    let script = home.path().join("juliaupgui.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho ran > '{}'\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    copy_executable(&script, &install_bin.join("juliaupgui"));

    let mut cmd = Command::new(install_bin.join("juliaup"));
    env.apply_env(&mut cmd);
    let assert = cmd.env("HOME", home.path()).arg("gui").assert();

    if cfg!(target_os = "macos") {
        assert.success();
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), "ran\n");
    } else {
        assert
            .failure()
            .stderr(predicate::str::contains(NO_INSTALLATION));
        assert!(!ran.exists());
    }
}

#![cfg(not(windows))]

mod utils;
use utils::{copy_executable, TestEnv};

use assert_cmd::cargo::cargo_bin;
use assert_cmd::Command;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

fn juliaup(exe: &Path, env: &TestEnv) -> Command {
    let mut cmd = Command::new(exe);
    env.apply_env(&mut cmd);
    cmd
}

/// Regression test for #1513: a self-update swaps the entire bin directory,
/// which removes the `julia` -> `julialauncher` symlink (not part of the
/// juliaup tarball) and left users with "command not found: julia". The
/// `_post-update` hook must restore the symlink so `julia` keeps working.
#[test]
fn post_update_restores_julia_symlink() {
    let env = TestEnv::new();
    let bin = assert_fs::TempDir::new().unwrap();

    // Place real juliaup + julialauncher binaries in an isolated bin directory.
    // The post-update hook keys off the running exe's parent, so running this
    // copy makes it operate here rather than in the cargo target dir.
    // The `julialauncher` bin requires a build feature and isn't compiled by
    // default; in the dev build the launcher binary is named `julia`, so copy
    // that to act as the `julialauncher` the installed product would have.
    let juliaup_exe = bin.path().join("juliaup");
    let julialauncher_exe = bin.path().join("julialauncher");
    copy_executable(&cargo_bin("juliaup"), &juliaup_exe);
    copy_executable(&cargo_bin("julia"), &julialauncher_exe);

    // Install and default a real Julia so the launcher has something to run.
    juliaup(&juliaup_exe, &env)
        .args(["add", "1.12.0"])
        .assert()
        .success();
    juliaup(&juliaup_exe, &env)
        .args(["default", "1.12.0"])
        .assert()
        .success();

    // Create the `julia` -> `julialauncher` symlink as the installer does, then
    // delete it to reproduce the directory swap that wipes it during self-update.
    let julia = bin.path().join("julia");
    symlink(&julialauncher_exe, &julia).unwrap();
    fs::remove_file(&julia).unwrap();
    assert!(
        julia.symlink_metadata().is_err(),
        "precondition: julia symlink should be absent before post-update"
    );

    // The post-update hook should restore the symlink.
    juliaup(&juliaup_exe, &env)
        .arg("_post-update")
        .assert()
        .success();

    assert!(
        julia.symlink_metadata().is_ok(),
        "julia symlink should be restored by post-update"
    );
    // Compare resolved paths because the hook links to the launcher in the
    // resolved bin folder, and macOS's temp folder sits behind a symlink.
    assert_eq!(
        fs::canonicalize(&julia).unwrap(),
        fs::canonicalize(&julialauncher_exe).unwrap()
    );

    // And julia must actually run via the restored symlink.
    let mut julia_cmd = Command::new(&julia);
    env.apply_env(&mut julia_cmd);
    julia_cmd
        .args(["-e", "print(VERSION)"])
        .assert()
        .success()
        .stdout("1.12.0");
}

/// `install/bin/juliaup` links to `tools/juliaup`, and `tools` holds an
/// unrelated regular file named `julia`. Builds without self-update run the
/// hook in the folder of the resolved executable, `tools`; the hook must not
/// replace that file.
#[test]
fn post_update_keeps_regular_file_named_julia() {
    let env = TestEnv::new();
    let root = assert_fs::TempDir::new().unwrap();
    let install_bin = root.path().join("install").join("bin");
    let tools = root.path().join("tools");
    fs::create_dir_all(&install_bin).unwrap();
    fs::create_dir_all(&tools).unwrap();
    copy_executable(&cargo_bin("juliaup"), &tools.join("juliaup"));
    fs::write(tools.join("julialauncher"), "launcher").unwrap();
    fs::write(tools.join("julia"), "unrelated").unwrap();
    symlink(tools.join("juliaup"), install_bin.join("juliaup")).unwrap();
    fs::write(install_bin.join("julialauncher"), "launcher").unwrap();

    juliaup(&install_bin.join("juliaup"), &env)
        .arg("_post-update")
        .assert()
        .success();

    assert!(!tools.join("julia").symlink_metadata().unwrap().is_symlink());
    assert_eq!(
        fs::read_to_string(tools.join("julia")).unwrap(),
        "unrelated"
    );
}

/// A `julia` symlink whose target is gone is replaced by one to the launcher.
#[test]
fn post_update_replaces_dangling_julia_symlink() {
    let env = TestEnv::new();
    let bin = assert_fs::TempDir::new().unwrap();
    let juliaup_exe = bin.path().join("juliaup");
    let julialauncher = bin.path().join("julialauncher");
    copy_executable(&cargo_bin("juliaup"), &juliaup_exe);
    fs::write(&julialauncher, "launcher").unwrap();
    let julia = bin.path().join("julia");
    symlink(bin.path().join("gone"), &julia).unwrap();

    juliaup(&juliaup_exe, &env)
        .arg("_post-update")
        .assert()
        .success();

    assert_eq!(
        fs::canonicalize(&julia).unwrap(),
        fs::canonicalize(&julialauncher).unwrap()
    );
}

/// Deleting a file does not require permission to read its metadata. When the
/// hook cannot tell whether `julia` is a symlink, it must leave it alone.
#[cfg(target_os = "macos")]
#[test]
fn post_update_keeps_julia_with_unreadable_metadata() {
    let env = TestEnv::new();
    let install = assert_fs::TempDir::new().unwrap();
    let bin = install.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(install.path().join("juliaupself.json"), "{}").unwrap();
    copy_executable(&cargo_bin("juliaup"), &bin.join("juliaup"));
    fs::write(bin.join("julialauncher"), "launcher").unwrap();
    let julia = bin.join("julia");
    fs::write(&julia, "unrelated").unwrap();

    let status = std::process::Command::new("/bin/chmod")
        .args(["+a", "everyone deny readattr"])
        .arg(&julia)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        julia.symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied,
        "precondition: the metadata of `julia` should be unreadable"
    );

    let assert = juliaup(&bin.join("juliaup"), &env)
        .arg("_post-update")
        .assert();

    // The ACL still allows reading the content, which differs from the
    // launcher's.
    assert_eq!(fs::read_to_string(&julia).unwrap(), "unrelated");
    assert
        .success()
        .stderr(predicates::str::contains("julia`: Permission denied"));
}

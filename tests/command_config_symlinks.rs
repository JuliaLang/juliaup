#[cfg(not(windows))]
use predicates::prelude::*;

#[cfg(not(windows))]
mod utils;

#[cfg(not(windows))]
use utils::{copy_executable, TestEnv};

#[cfg(not(windows))]
#[test]
fn channelsymlinks_reports_destination_path() {
    let env = TestEnv::new();
    let bin_dir = assert_fs::TempDir::new().unwrap();
    let expected_symlink = bin_dir.path().join("julia-release");

    env.juliaup()
        .arg("add")
        .arg("release")
        .assert()
        .success()
        .stdout("");

    env.juliaup()
        .env("JULIAUP_BIN_DIR", bin_dir.path())
        .arg("config")
        .arg("channelsymlinks")
        .arg("true")
        .assert()
        .success()
        .stderr(
            predicate::str::contains(format!(
                "Creating symlink julia-release at {}",
                expected_symlink.display()
            ))
            .and(predicate::str::contains(
                "Configure Property 'channelsymlinks' set to 'true'",
            )),
        );

    assert!(expected_symlink.exists());
}

/// Reach the bin folder through a symlinked home, with the unresolved folder on
/// PATH: the channel symlink is then reachable, so juliaup must not ask to add
/// the folder to PATH.
#[cfg(not(windows))]
#[test]
fn channelsymlinks_finds_bin_folder_on_path_via_symlinked_home() {
    let env = TestEnv::new();
    let root = assert_fs::TempDir::new().unwrap();
    let real_home = root.path().join("real home");
    let home = root.path().join("home");
    std::fs::create_dir_all(real_home.join(".juliaup").join("bin")).unwrap();
    std::os::unix::fs::symlink(&real_home, &home).unwrap();
    let bin = home.join(".juliaup").join("bin");
    let juliaup_exe = bin.join("juliaup");
    copy_executable(&assert_cmd::cargo::cargo_bin("juliaup"), &juliaup_exe);

    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let juliaup = || {
        let mut cmd = assert_cmd::Command::new(&juliaup_exe);
        env.apply_env(&mut cmd);
        cmd.env("HOME", &home)
            .env("PATH", &path)
            .env_remove("JULIAUP_BIN_DIR");
        cmd
    };

    juliaup()
        .args(["link", "foo", "/usr/bin/true"])
        .assert()
        .success();
    juliaup()
        .args(["config", "channelsymlinks", "true"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Add this directory to the system PATH").not());

    assert!(bin.join("julia-foo").symlink_metadata().is_ok());
}

#![cfg(all(feature = "binjuliainstaller", feature = "selfupdate"))]

use assert_cmd::cargo::cargo_bin_cmd;
use assert_fs::TempDir;
use predicates::prelude::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn installer_explains_how_to_update_an_existing_install() {
    let home = TempDir::new().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();

    // A stand-in for an existing, older Juliaup on PATH.
    let existing = bin.join("juliaup");
    std::fs::write(&existing, "#!/bin/sh\necho 'Juliaup 1.2.3'\n").unwrap();
    std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();

    // If detection failed, the installer would go on to install: keep that
    // inside the temp dir and away from the network.
    cargo_bin_cmd!("juliainstaller")
        .args(["--yes", "--add-to-path", "no", "--path"])
        .arg(home.path().join("install"))
        .env("PATH", &bin)
        .env("HOME", home.path())
        .env("JULIAUP_DEPOT_PATH", home.path().join("depot"))
        .env("JULIAUP_SERVER", "http://127.0.0.1:9")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "Juliaup 1.2.3 is already installed at:\n\n  {}\n",
            existing.display()
        )))
        .stdout(predicate::str::contains(format!(
            "This installer would install Juliaup {},",
            env!("CARGO_PKG_VERSION")
        )))
        .stdout(predicate::str::contains("juliaup update"))
        .stdout(predicate::str::contains("juliaup self update"))
        .stdout(predicate::str::contains("juliaup self uninstall"))
        .stdout(predicate::str::contains("Please remove the previous installation").not());
}

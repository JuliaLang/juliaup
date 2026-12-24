use predicates::prelude::*;

mod utils;
use utils::TestEnv;

#[test]
fn command_gc() {
    let env = TestEnv::new();

    env.juliaup().arg("add").arg("1.6.7").assert().success();

    env.juliaup()
        .arg("link")
        .arg("julib")
        .arg("julib")
        .assert()
        .success();

    env.juliaup()
        .arg("link")
        .arg("julic")
        .arg("julic")
        .assert()
        .success();

    env.juliaup().arg("status").assert().success().stdout(
        predicate::str::contains("\n")
            .count(5)
            .and(predicate::str::contains("julic"))
            .and(predicate::str::contains("julib")),
    );

    env.juliaup().arg("gc").assert().success();

    env.juliaup().arg("status").assert().success().stdout(
        predicate::str::contains("\n")
            .count(5)
            .and(predicate::str::contains("julic"))
            .and(predicate::str::contains("julib")),
    );

    env.juliaup()
        .arg("gc")
        .arg("--prune-linked")
        .assert()
        .success();

    env.juliaup().arg("status").assert().success().stdout(
        predicate::str::contains("\n")
            .count(3)
            .and(predicate::str::contains("julic").not())
            .and(predicate::str::contains("julib").not()),
    );
}

/// https://github.com/JuliaLang/juliaup/issues/400: a Julia version that a
/// running process uses is not deleted, and a later `juliaup gc` removes it.
/// Here the running process is a copy of `juliaup` inside the version folder,
/// which runs `gc` itself.
#[cfg(unix)]
#[test]
fn gc_keeps_version_in_use() {
    let env = TestEnv::new();
    let version_dir = env.config_path().parent().unwrap().join("julia-1.12.0");
    let juliaup_copy = version_dir.join("bin").join("juliaup");
    std::fs::create_dir_all(juliaup_copy.parent().unwrap()).unwrap();
    utils::copy_executable(&assert_cmd::cargo::cargo_bin("juliaup"), &juliaup_copy);
    let config = serde_json::json!({
        "Default": null,
        "InstalledVersions": {"1.12.0+0.x64": {"Path": "./julia-1.12.0"}},
        "InstalledChannels": {},
        "Settings": {},
        "Overrides": [],
    });
    std::fs::write(env.config_path(), config.to_string()).unwrap();
    let installed = || -> bool {
        let config: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(env.config_path()).unwrap()).unwrap();
        config["InstalledVersions"].get("1.12.0+0.x64").is_some()
    };

    let mut gc_from_version = assert_cmd::Command::new(&juliaup_copy);
    env.apply_env(&mut gc_from_version);
    gc_from_version
        .arg("gc")
        .assert()
        .success()
        .stderr(predicate::str::contains("still running"));
    assert!(juliaup_copy.exists());
    assert!(installed());

    env.juliaup().arg("gc").assert().success();
    assert!(!version_dir.exists());
    assert!(!installed());
}

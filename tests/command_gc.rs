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

#[test]
fn command_gc_removes_orphaned_folders() {
    let env = TestEnv::new();
    let home = env.depot_path().join("juliaup");

    let folders = [
        "julia-pr1",
        "julia-temp-x",
        "julia-fresh",
        "julia-pr2",
        "julia-1.10.0+0.test",
        "julia-linked",
        "other",
    ];
    for folder in folders {
        let bin = home.join(folder).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("julia"), "").unwrap();
    }

    let linked_command = home.join("julia-linked").join("bin").join("julia");
    let config = serde_json::json!({
        "Default": "1.10",
        "InstalledVersions": {
            "1.10.0+0.test": { "Path": "./julia-1.10.0+0.test" }
        },
        "InstalledChannels": {
            "1.10": { "Version": "1.10.0+0.test" },
            "pr2": {
                "Path": "./julia-pr2",
                "Url": "https://example.invalid/julia-pr2.tar.gz",
                "LocalETag": "",
                "ServerETag": "",
                "Version": "1.13.0-DEV"
            },
            "linked": { "Command": linked_command, "Args": [] }
        }
    });
    std::fs::write(env.config_path(), config.to_string()).unwrap();

    // All folders but `julia-fresh` look two days old, so only the config can protect them.
    let two_days_ago = filetime::FileTime::from_system_time(
        std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60),
    );
    for folder in folders.iter().filter(|f| **f != "julia-fresh") {
        filetime::set_file_mtime(home.join(folder), two_days_ago).unwrap();
    }

    env.juliaup().arg("gc").assert().success().stderr(
        predicate::str::contains("julia-pr1").and(predicate::str::contains("julia-temp-x")),
    );

    for folder in ["julia-pr1", "julia-temp-x"] {
        assert!(!home.join(folder).exists(), "{folder} should be removed");
    }
    for folder in [
        "julia-fresh",
        "julia-pr2",
        "julia-1.10.0+0.test",
        "julia-linked",
        "other",
    ] {
        assert!(home.join(folder).exists(), "{folder} should be kept");
    }
}

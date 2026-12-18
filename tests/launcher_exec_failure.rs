use predicates::prelude::*;

mod utils;
use utils::TestEnv;

#[test]
fn launching_missing_binary_reports_error() {
    let env = TestEnv::new();
    let missing = env.depot_path().join("no-such-julia");

    env.juliaup()
        .args(["config", "versionsdbupdateinterval", "0"])
        .assert()
        .success();

    env.juliaup()
        .arg("link")
        .arg("broken")
        .arg(&missing)
        .assert()
        .success();

    // An error with the OS cause and a hint, not a panic (exit code 101)
    env.julia()
        .arg("+broken")
        .arg("-e")
        .arg("1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(missing.to_str().unwrap()))
        .stderr(predicate::str::contains("os error 2"))
        .stderr(predicate::str::contains("juliaup remove broken"))
        .stderr(predicate::str::contains("panicked").not());
}

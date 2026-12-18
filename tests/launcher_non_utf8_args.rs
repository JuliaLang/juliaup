#![cfg(unix)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

mod utils;
use utils::TestEnv;

#[test]
fn non_utf8_args_are_passed_through() {
    let env = TestEnv::new();

    // A linked "Julia" that prints its arguments, one per line
    let script = env.depot_path().join("echo-args");
    std::fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    env.juliaup()
        .args(["config", "versionsdbupdateinterval", "0"])
        .assert()
        .success();
    env.juliaup()
        .args(["config", "manifestversiondetect", "true"])
        .assert()
        .success();
    env.juliaup()
        .arg("link")
        .arg("echoargs")
        .arg(&script)
        .assert()
        .success();
    env.juliaup()
        .arg("default")
        .arg("echoargs")
        .assert()
        .success();

    // Latin-1 bytes, invalid as UTF-8
    let file = OsStr::from_bytes(b"caf\xe9.jl");
    let project = OsStr::from_bytes(b"--project=caf\xe9");

    let output = env.julia().arg("+echoargs").arg(file).assert().success();
    assert_eq!(output.get_output().stdout, b"caf\xe9.jl\n");

    // Without +channel, the arguments also go through manifest detection
    let output = env.julia().arg(project).arg(file).assert().success();
    assert_eq!(
        output.get_output().stdout,
        b"--project=caf\xe9\ncaf\xe9.jl\n"
    );
}

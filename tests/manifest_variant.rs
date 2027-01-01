#![cfg(unix)]

use predicates::str::contains;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

mod utils;
use utils::TestEnv;

// https://github.com/JuliaLang/juliaup/issues/1714
// Uses a shell script in place of Julia, so that nothing has to be downloaded.
#[test]
fn manifest_uses_installed_variant_if_configured() {
    let env = TestEnv::new();
    let home = env.depot_path().join("juliaup");
    std::fs::create_dir_all(&home).unwrap();
    let write = |name: &str, content: &str| std::fs::write(home.join(name), content).unwrap();

    write("julia.sh", "#!/bin/sh\nprintf opt\n");
    std::fs::set_permissions(
        home.join("julia.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let config = json!({
        "Default": "1.14+opt",
        "InstalledVersions": { "1.14.0+0.opt": { "Path": ".", "BinaryPath": "./julia.sh" } },
        "InstalledChannels": { "1.14+opt": { "Version": "1.14.0+0.opt" } },
        "Settings": { "ManifestVersionDetect": true, "VersionsDbUpdateInterval": 0 },
    });
    write("juliaup.json", &config.to_string());
    let db = json!({
        "Version": "999.0.0",
        "AvailableVersions": {},
        "AvailableChannels": {
            "1.14.0": { "Version": "1.14.0+0" },
            "1.14.0+opt": { "Version": "1.14.0+0.opt" },
        },
    });
    let db_name = format!("versiondb-{}.json", juliaup::get_juliaup_target());
    write(&db_name, &db.to_string());
    write("Project.toml", "");
    write("Manifest.toml", "julia_version = \"1.14.0\"\n");

    let julia = || {
        env.julia()
            .arg(format!("--project={}", home.display()))
            .assert()
    };
    julia()
        .failure()
        .stderr(contains("juliaup config manifestvariant opt"));
    env.juliaup()
        .args(["config", "manifestvariant", "opt"])
        .assert()
        .success();
    julia().success().stdout("opt");
}

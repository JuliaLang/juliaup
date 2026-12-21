mod utils;
use utils::TestEnv;

#[test]
fn command_status_sorts_channels_by_version() {
    let env = TestEnv::new();
    let channels: serde_json::Map<String, serde_json::Value> =
        ["release", "1.5.0", "1~x64", "1.5.0-rc1", "1.5", "1"]
            .into_iter()
            .map(|name| {
                let linked = serde_json::json!({"Command": "/unused/julia", "Args": null});
                (name.to_string(), linked)
            })
            .collect();
    let config = serde_json::json!({
        "Default": null,
        "InstalledVersions": {},
        "InstalledChannels": channels,
        "Settings": {},
        "Overrides": [],
    });
    std::fs::create_dir_all(env.config_path().parent().unwrap()).unwrap();
    std::fs::write(env.config_path(), config.to_string()).unwrap();

    let output = env.juliaup().arg("status").assert().success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout);
    let listed: Vec<&str> = stdout
        .lines()
        .skip(2)
        .filter_map(|row| row.split_whitespace().next())
        .collect();
    assert_eq!(
        listed,
        ["1", "1~x64", "1.5", "1.5.0-rc1", "1.5.0", "release"]
    );
}

#[test]
fn command_status() {
    let env = TestEnv::new();

    env.juliaup()
        .arg("status")
        .assert()
        .success()
        .stdout(" Default  Channel  Version  Update \n-----------------------------------\n");

    env.juliaup()
        .arg("st")
        .assert()
        .success()
        .stdout(" Default  Channel  Version  Update \n-----------------------------------\n");
}

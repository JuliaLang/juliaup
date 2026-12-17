use std::process::Command;

/// Makes the child process print the crash message instead of checking it.
const PRINT_MSG_ENV: &str = "JULIAUP_TEST_PRINT_CRASH_MSG";
const TEST_NAME: &str = "crash_message_asks_to_paste_report";
const ISSUES_URL: &str = "https://github.com/JuliaLang/juliaup/issues/new";

/// human-panic writes its crash message straight to stderr, so render it in a
/// child process and read that.
#[test]
fn crash_message_asks_to_paste_report() {
    let meta = human_panic::Metadata::new("Juliaup", env!("CARGO_PKG_VERSION"))
        .support(juliaup::CRASH_REPORT_SUPPORT);

    if std::env::var_os(PRINT_MSG_ENV).is_some() {
        human_panic::print_msg(Some("report.toml"), &meta).unwrap();
        return;
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST_NAME])
        .env(PRINT_MSG_ENV, "1")
        .output()
        .unwrap();
    assert!(output.status.success());

    let msg = String::from_utf8(output.stderr).unwrap();
    assert!(msg.contains("paste"), "{msg}");
    assert!(msg.contains(ISSUES_URL), "{msg}");
}

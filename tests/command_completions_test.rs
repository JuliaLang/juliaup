use assert_cmd::cargo::cargo_bin_cmd;
use predicates::prelude::*;

mod utils;
use utils::TestEnv;

fn test_shell_completion(shell: &str, expected_patterns: &[&str]) {
    let depot_dir = tempfile::Builder::new()
        .prefix("juliauptest")
        .tempdir()
        .unwrap();

    let mut cmd = cargo_bin_cmd!("juliaup")
        .arg("completions")
        .arg(shell)
        .env("JULIA_DEPOT_PATH", depot_dir.path())
        .env("JULIAUP_DEPOT_PATH", depot_dir.path())
        .assert()
        .success();

    for pattern in expected_patterns {
        cmd = cmd.stdout(predicate::str::contains(*pattern));
    }
}

#[test]
fn completions_bash() {
    test_shell_completion(
        "bash",
        &[
            "_juliaup()",
            "complete -F _juliaup",
            "_julia_channel_completions",
            "juliaup _list-channels",
            "complete -o default -F _julia_channel_completions julia",
            "complete -F _juliaup_with_channels -o nosort -o bashdefault -o default juliaup",
        ],
    );
}

#[test]
fn completions_zsh() {
    test_shell_completion(
        "zsh",
        &[
            "#compdef juliaup",
            "autoload -Uz compinit && compinit",
            "_juliaup()",
            "_julia_channel",
            "juliaup _list-channels",
            "compdef _julia_channel julia",
            "_juliaup_with_channels()",
            "compdef _juliaup_with_channels juliaup",
        ],
    );
}

#[test]
fn completions_fish() {
    test_shell_completion(
        "fish",
        &[
            "complete -c juliaup",
            "-n \"__fish",
            "complete -c julia",
            "complete -c juliaup -n __fish_juliaup_channel_arg",
            "juliaup _list-channels",
        ],
    );
}

#[test]
fn completions_powershell() {
    test_shell_completion(
        "power-shell",
        &[
            "Register-ArgumentCompleter",
            "juliaup",
            "CommandName julia",
            "function global:__juliaup_clap_completer",
            "__juliaup_clap_completer $wordToComplete $commandAst $cursorPosition",
            "juliaup _list-channels",
        ],
    );
}

#[test]
fn completions_elvish() {
    test_shell_completion(
        "elvish",
        &[
            "edit:completion:arg-completer",
            "juliaup",
            "arg-completer[julia]",
            "var juliaup-clap-completer = $edit:completion:arg-completer[juliaup]",
            "juliaup _list-channels",
        ],
    );
}

#[test]
fn completions_nushell() {
    test_shell_completion(
        "nushell",
        &[
            "module completions",
            "export extern juliaup",
            "export use completions",
            "julia_channels",
            "channel: string@\"nu-complete juliaup default channel\"",
            "channel?: string@\"nu-complete juliaup update channel\"",
            "...channels: string@\"nu-complete juliaup remove channels\"",
            "channel: string@\"nu-complete juliaup override set channel\"",
            "def \"nu-complete juliaup default channel\" [] {\n    ^juliaup _list-channels | lines\n",
            "juliaup _list-channels",
        ],
    );
}

#[test]
fn list_channels_outputs_sorted() {
    let depot_dir = tempfile::Builder::new()
        .prefix("juliauptest")
        .tempdir()
        .unwrap();

    let output = cargo_bin_cmd!("juliaup")
        .arg("_list-channels")
        .env("JULIA_DEPOT_PATH", depot_dir.path())
        .env("JULIAUP_DEPOT_PATH", depot_dir.path())
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    let mut sorted = lines.clone();
    sorted.sort();
    assert_eq!(lines, sorted, "Channel names should be sorted");
}

/// Channels installed in the depot of every `ChannelFixture`.
const INSTALLED: &[&str] = &["apple", "apricot"];

/// Command lines ending at an installed-channel argument, with the candidates
/// expected there.
const CHANNEL_CASES: &[(&str, &[&str])] = &[
    ("juliaup default ", INSTALLED),
    ("juliaup default apr", &["apricot"]),
    ("juliaup update ", INSTALLED),
    ("juliaup remove apple ", INSTALLED),
    ("juliaup override set ", INSTALLED),
    ("juliaup override set -p dir ", INSTALLED),
];

/// As `CHANNEL_CASES`, for the aliases and the target of `link`, which the
/// nushell script leaves to nushell's default completion.
const ALIAS_AND_LINK_CASES: &[(&str, &[&str])] = &[
    ("juliaup up ", INSTALLED),
    ("juliaup rm ", INSTALLED),
    ("juliaup link new +ap", &["+apple", "+apricot"]),
];

/// Command lines ending at an argument that is not an installed channel.
const OTHER_LINES: &[&str] = &[
    "juliaup default apple ",
    "juliaup override set --path ",
    "juliaup add ",
    "juliaup link ",
    "juliaup link new ",
];

/// A depot holding the channels `INSTALLED`, and the completion script that
/// `juliaup completions <shell>` writes for it.
struct ChannelFixture {
    env: TestEnv,
    script: std::path::PathBuf,
}

impl ChannelFixture {
    /// Returns `None` if `program`, the shell, cannot be run.
    fn new(program: &str, shell: &str, file_name: &str) -> Option<Self> {
        if std::process::Command::new(program)
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: {program} not found");
            return None;
        }

        let env = TestEnv::new();
        for channel in INSTALLED {
            env.juliaup()
                .args(["link", channel, "/nonexistent/julia"])
                .assert()
                .success();
        }
        let script = env.depot_path().join(file_name);
        let output = env.juliaup().args(["completions", shell]).output().unwrap();
        std::fs::write(&script, output.stdout).unwrap();
        Some(Self { env, script })
    }

    /// A command running `program` against the fixture's depot. The completion
    /// scripts call `juliaup _list-channels`, so the binary under test goes
    /// first on PATH.
    fn shell(&self, program: &str) -> assert_cmd::Command {
        let bin_dir = assert_cmd::cargo::cargo_bin!("juliaup").parent().unwrap();
        let path = std::env::join_paths(std::iter::once(bin_dir.to_path_buf()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();

        let mut cmd = assert_cmd::Command::new(program);
        self.env.apply_env(&mut cmd);
        cmd.env("PATH", path);
        cmd
    }
}

/// Runs `complete`, which maps command lines to the candidates a shell offers
/// at their end, on `channel_cases` and `OTHER_LINES`, and checks the results.
fn check_channel_completion(
    complete: impl Fn(&[&str]) -> Vec<Vec<String>>,
    channel_cases: &[(&str, &[&str])],
) {
    const SUBCOMMAND_LINE: &str = "juliaup def";
    const OPTION_LINE: &str = "juliaup default -";

    let lines: Vec<&str> = channel_cases
        .iter()
        .map(|(line, _)| *line)
        .chain(OTHER_LINES.iter().copied())
        .chain([SUBCOMMAND_LINE, OPTION_LINE])
        .collect();
    let mut results = complete(&lines);
    assert_eq!(results.len(), lines.len(), "{results:?}");
    for candidates in &mut results {
        candidates.sort();
    }
    let result = |line: &str| &results[lines.iter().position(|l| *l == line).unwrap()];

    for (line, expected) in channel_cases {
        assert_eq!(result(line), expected, "{line:?}");
    }
    for line in OTHER_LINES {
        let candidates = result(line);
        assert!(
            !candidates.iter().any(|c| c.ends_with("apple")),
            "{line:?}: {candidates:?}"
        );
    }

    // Everything else goes to the clap-generated completion.
    assert!(
        result(SUBCOMMAND_LINE)
            .iter()
            .any(|c| c.ends_with("default")),
        "{:?}",
        result(SUBCOMMAND_LINE)
    );
    assert!(
        result(OPTION_LINE).contains(&"--help".into()),
        "{:?}",
        result(OPTION_LINE)
    );
}

fn output_lines(output: std::process::Output) -> Vec<String> {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// Bash: sources the script and calls the function it registers for
/// `juliaup`, with `COMP_WORDS` split from the line at spaces.
// Windows' `bash` may be WSL's, which cannot run the Windows binary.
#[cfg(unix)]
#[test]
fn completions_bash_channel_arguments() {
    const DRIVER: &str = r#"
source "$1"
shift
spec=$(complete -p juliaup)
fn=${spec##*-F }
fn=${fn%% *}
COMP_WORDS=("$@")
COMP_CWORD=$(($# - 1))
COMP_LINE="$*"
COMP_POINT=${#COMP_LINE}
"$fn" juliaup "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD - 1]}"
printf '%s\n' "${COMPREPLY[@]}"
"#;

    let Some(fixture) = ChannelFixture::new("bash", "bash", "juliaup.bash") else {
        return;
    };
    let complete = |lines: &[&str]| -> Vec<Vec<String>> {
        lines
            .iter()
            .map(|line| {
                let output = fixture
                    .shell("bash")
                    .args(["--norc", "--noprofile", "-c", DRIVER, "bash"])
                    .arg(&fixture.script)
                    .args(line.split(' '))
                    .output()
                    .unwrap();
                output_lines(output)
                    .into_iter()
                    .filter(|c| !c.is_empty())
                    .collect()
            })
            .collect()
    };

    // bash splits `--path=dir` into the words `--path`, `=` and `dir`.
    let bash_cases = [("juliaup override set --path = dir ", INSTALLED)];
    let cases: Vec<_> = [CHANNEL_CASES, ALIAS_AND_LINK_CASES, &bash_cases].concat();
    check_channel_completion(complete, &cases);
}

/// PowerShell: dot-sources the script and asks `TabExpansion2`.
#[test]
fn completions_powershell_channel_arguments() {
    const DRIVER: &str = r#"
. $args[0]
foreach ($line in $args | Select-Object -Skip 1) {
    (TabExpansion2 -inputScript $line -cursorColumn $line.Length).CompletionMatches.CompletionText -join "`t"
}
"#;

    let Some(fixture) = ChannelFixture::new("pwsh", "power-shell", "juliaup.ps1") else {
        return;
    };
    let driver = fixture.env.depot_path().join("driver.ps1");
    std::fs::write(&driver, DRIVER).unwrap();
    let complete = |lines: &[&str]| -> Vec<Vec<String>> {
        let output = fixture
            .shell("pwsh")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .arg("-File")
            .arg(&driver)
            .arg(&fixture.script)
            .args(lines)
            .output()
            .unwrap();
        tab_separated(output_lines(output))
    };

    let cases: Vec<_> = [CHANNEL_CASES, ALIAS_AND_LINK_CASES].concat();
    check_channel_completion(complete, &cases);
}

/// Fish: sources the script and asks `complete -C`.
#[test]
fn completions_fish_channel_arguments() {
    const DRIVER: &str = r#"
source $argv[1]
for line in $argv[2..-1]
    echo (string join \t -- (complete -C "$line" | string split -f1 \t))
end
"#;

    let Some(fixture) = ChannelFixture::new("fish", "fish", "juliaup.fish") else {
        return;
    };
    let complete = |lines: &[&str]| -> Vec<Vec<String>> {
        let output = fixture
            .shell("fish")
            .args(["--no-config", "-c", DRIVER])
            .arg(&fixture.script)
            .args(lines)
            .output()
            .unwrap();
        tab_separated(output_lines(output))
    };

    let cases: Vec<_> = [CHANNEL_CASES, ALIAS_AND_LINK_CASES].concat();
    check_channel_completion(complete, &cases);
}

/// Nushell: asks `nu --ide-complete` at the end of the script followed by the line.
#[test]
fn completions_nushell_channel_arguments() {
    let Some(fixture) = ChannelFixture::new("nu", "nushell", "juliaup.nu") else {
        return;
    };
    let script = std::fs::read_to_string(&fixture.script).unwrap();
    let complete = |lines: &[&str]| -> Vec<Vec<String>> {
        lines
            .iter()
            .map(|line| {
                let source = fixture.env.depot_path().join("complete.nu");
                std::fs::write(&source, format!("{script}{line}")).unwrap();
                let output = fixture
                    .shell("nu")
                    .arg("--no-config-file")
                    .arg("--ide-complete")
                    .arg((script.len() + line.len()).to_string())
                    .arg(&source)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                json["completions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_str().unwrap().to_string())
                    .collect()
            })
            .collect()
    };

    check_channel_completion(complete, CHANNEL_CASES);
}

fn tab_separated(lines: Vec<String>) -> Vec<Vec<String>> {
    lines
        .iter()
        .map(|line| {
            line.split('\t')
                .filter(|c| !c.is_empty())
                .map(String::from)
                .collect()
        })
        .collect()
}

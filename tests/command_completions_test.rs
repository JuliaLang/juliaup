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

/// Sources the bash script at `script`, runs the function it registers for
/// `juliaup` on `words`, the last of which is being completed, and returns
/// the candidates.
#[cfg(unix)]
fn bash_complete(env: &TestEnv, script: &std::path::Path, words: &[&str]) -> Vec<String> {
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

    // The script calls `juliaup _list-channels`, so the binary under test must be on PATH.
    let bin_dir = assert_cmd::cargo::cargo_bin!("juliaup").parent().unwrap();
    let path = std::env::join_paths(std::iter::once(bin_dir.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();

    let mut cmd = assert_cmd::Command::new("bash");
    env.apply_env(&mut cmd);
    let output = cmd
        .env("PATH", path)
        .args(["--norc", "--noprofile", "-c", DRIVER, "bash"])
        .arg(script)
        .args(words)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect()
}

#[cfg(unix)]
#[test]
fn completions_bash_channel_arguments() {
    if std::process::Command::new("bash")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping: bash not found");
        return;
    }

    let env = TestEnv::new();
    let installed = ["apple", "apricot"];
    for channel in installed {
        env.juliaup()
            .args(["link", channel, "/nonexistent/julia"])
            .assert()
            .success();
    }
    let script = env.depot_path().join("juliaup.bash");
    let output = env
        .juliaup()
        .args(["completions", "bash"])
        .output()
        .unwrap();
    std::fs::write(&script, output.stdout).unwrap();

    let channel_cases: &[(&[&str], &[&str])] = &[
        (&["juliaup", "default", ""], &installed),
        (&["juliaup", "default", "apr"], &["apricot"]),
        (&["juliaup", "update", ""], &installed),
        (&["juliaup", "up", ""], &installed),
        (&["juliaup", "remove", "apple", ""], &installed),
        (&["juliaup", "rm", ""], &installed),
        (&["juliaup", "override", "set", ""], &installed),
        (&["juliaup", "override", "set", "-p", "dir", ""], &installed),
        // bash splits `--path=dir` into three words
        (
            &["juliaup", "override", "set", "--path", "=", "dir", ""],
            &installed,
        ),
        (&["juliaup", "link", "new", "+ap"], &["+apple", "+apricot"]),
    ];
    for (words, expected) in channel_cases {
        assert_eq!(bash_complete(&env, &script, words), *expected, "{words:?}");
    }

    let other_cases: &[&[&str]] = &[
        &["juliaup", "default", "apple", ""],
        &["juliaup", "override", "set", "--path", ""],
        &["juliaup", "add", ""],
        &["juliaup", "link", ""],
        &["juliaup", "link", "new", ""],
    ];
    for words in other_cases {
        let candidates = bash_complete(&env, &script, words);
        assert!(
            !candidates.contains(&"apple".into()),
            "{words:?}: {candidates:?}"
        );
    }

    // Everything else goes to the clap-generated completion.
    assert_eq!(
        bash_complete(&env, &script, &["juliaup", "def"]),
        ["default"]
    );
    assert_eq!(
        bash_complete(&env, &script, &["juliaup", "default", "-"]),
        ["-h", "--help"]
    );
}

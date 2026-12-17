use crate::cli;
use anyhow::{Context, Result};
use clap::{Arg, Command, CommandFactory};
use clap_complete::{generate, Shell};
use cli::CompletionShell;
use std::io::{self, Write};
use std::path::Path;

/// Type of completion generator to use
enum GeneratorType {
    Standard(Shell),
    Nushell,
}

impl From<CompletionShell> for GeneratorType {
    fn from(shell: CompletionShell) -> Self {
        match shell {
            CompletionShell::Bash => GeneratorType::Standard(Shell::Bash),
            CompletionShell::Elvish => GeneratorType::Standard(Shell::Elvish),
            CompletionShell::Fish => GeneratorType::Standard(Shell::Fish),
            CompletionShell::PowerShell => GeneratorType::Standard(Shell::PowerShell),
            CompletionShell::Zsh => GeneratorType::Standard(Shell::Zsh),
            CompletionShell::Nushell => GeneratorType::Nushell,
        }
    }
}

fn generate_julia_launcher_completion(shell: &CompletionShell, stdout: &mut impl Write) {
    let script = match shell {
        CompletionShell::Bash => {
            r#"
_julia_channel_completions() {
    if [[ "${COMP_WORDS[COMP_CWORD]}" == +* ]]; then
        local prefix="${COMP_WORDS[COMP_CWORD]#+}"
        local channels
        channels=$(juliaup _list-channels 2>/dev/null)
        COMPREPLY=($(compgen -P '+' -W "$channels" -- "$prefix"))
    fi
}
complete -o default -F _julia_channel_completions julia
"#
        }
        CompletionShell::Zsh => {
            r#"
_julia_channel() {
    if [[ "$PREFIX" == +* ]]; then
        local -a channels
        channels=(${(f)"$(juliaup _list-channels 2>/dev/null)"})
        IPREFIX="${IPREFIX}+"
        PREFIX="${PREFIX#+}"
        compadd -a channels
        return
    fi
    _default
}
compdef _julia_channel julia
"#
        }
        CompletionShell::Fish => {
            r#"
complete -c julia -n '__fish_is_first_token' -a '(juliaup _list-channels 2>/dev/null | string replace -r "^" "+")' -d 'Julia channel'
"#
        }
        CompletionShell::PowerShell => {
            r#"
Register-ArgumentCompleter -Native -CommandName julia -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    if ($wordToComplete -like '+*') {
        $prefix = $wordToComplete.Substring(1)
        $channels = juliaup _list-channels 2>$null
        $channels | Where-Object { $_ -like "$prefix*" } | ForEach-Object {
            [System.Management.Automation.CompletionResult]::new("+$_", "+$_", 'ParameterValue', $_)
        }
    }
}
"#
        }
        CompletionShell::Elvish => {
            r#"
set edit:completion:arg-completer[julia] = {|@args|
    if (and (> (count $args) 1) (has-prefix $args[1] '+')) {
        var prefix = (str:trim-prefix $args[1] '+')
        juliaup _list-channels 2>/dev/null | each {|ch|
            if (has-prefix $ch $prefix) {
                put '+'$ch
            }
        }
    }
}
"#
        }
        CompletionShell::Nushell => {
            r#"
module julia_completions {
    def julia_channels [] {
        ^juliaup _list-channels | lines | each {|line| $"+($line)"}
    }
    export extern julia [
        channel?: string@julia_channels
        ...rest: string
    ]
}
export use julia_completions *
"#
        }
    };
    let _ = stdout.write_all(script.as_bytes());
}

/// Possible value that marks the channel arguments for the nushell generator,
/// so that it attaches a completer to each; `add_channel_arg_completion`
/// replaces the completer's static list with the installed channels.
const NUSHELL_CHANNEL_PLACEHOLDER: &str = "__juliaup_installed_channels__";

fn mark_nushell_channel_args(cmd: Command) -> Command {
    let mark = |arg: Arg| arg.value_parser([NUSHELL_CHANNEL_PLACEHOLDER]);
    cmd.mut_subcommand("default", |c| c.mut_arg("channel", mark))
        .mut_subcommand("update", |c| c.mut_arg("channel", mark))
        .mut_subcommand("remove", |c| c.mut_arg("channels", mark))
        .mut_subcommand("override", |c| {
            c.mut_subcommand("set", |c| c.mut_arg("channel", mark))
        })
}

/// Complete installed channels for the channel arguments of `default`,
/// `update` (`up`), `remove` (`rm`) and `override set`, and `+channel` for the
/// target of `link`. Bash, zsh, fish, PowerShell and elvish wrap the
/// clap-generated completer and answer those positions from
/// `juliaup _list-channels`; nushell attaches a completer through
/// `mark_nushell_channel_args` and leaves `link` to path completion.
fn add_channel_arg_completion(shell: &CompletionShell, script: String) -> String {
    match shell {
        CompletionShell::Bash => {
            script
                + r#"
_juliaup_with_channels() {
    local cur="${COMP_WORDS[COMP_CWORD]}"
    local prev="${COMP_WORDS[COMP_CWORD-1]}"
    if [[ "$cur" == -* || "$prev" == -p || "$prev" == --path || "$prev" == "=" ]]; then
        _juliaup "$@"
        return
    fi

    # Positional words before the cursor; bash splits --path=VALUE at "="
    local -a args=()
    local i
    for ((i = 1; i < COMP_CWORD; i++)); do
        case "${COMP_WORDS[i]}" in
            -p | --path)
                ((i++))
                [[ "${COMP_WORDS[i]}" == "=" ]] && ((i++))
                ;;
            -*) ;;
            *) args+=("${COMP_WORDS[i]}") ;;
        esac
    done

    local channels
    case "${args[*]}" in
        default | update | up | "override set" | remove | "remove "* | rm | "rm "*)
            channels=$(juliaup _list-channels 2>/dev/null)
            COMPREPLY=($(compgen -W "$channels" -- "$cur"))
            ;;
        "link "*)
            if [[ ${#args[@]} -eq 2 && "$cur" == +* ]]; then
                channels=$(juliaup _list-channels 2>/dev/null)
                COMPREPLY=($(compgen -P '+' -W "$channels" -- "${cur#+}"))
            else
                _juliaup "$@"
            fi
            ;;
        *)
            _juliaup "$@"
            ;;
    esac
}

if [[ "${BASH_VERSINFO[0]}" -eq 4 && "${BASH_VERSINFO[1]}" -ge 4 || "${BASH_VERSINFO[0]}" -gt 4 ]]; then
    complete -F _juliaup_with_channels -o nosort -o bashdefault -o default juliaup
else
    complete -F _juliaup_with_channels -o bashdefault -o default juliaup
fi
"#
        }
        CompletionShell::Zsh => {
            script
                + r#"
_juliaup_with_channels() {
    if [[ "$PREFIX" == -* || "$words[CURRENT-1]" == (-p|--path) ]]; then
        _juliaup "$@"
        return
    fi

    # Positional words before the cursor
    local -a args channels
    local i
    for (( i = 2; i < CURRENT; i++ )); do
        case "$words[i]" in
            (-p|--path) (( i++ )) ;;
            (-*) ;;
            (*) args+=("$words[i]") ;;
        esac
    done

    case "${args[*]}" in
        (default|update|up|'override set'|remove|'remove '*|rm|'rm '*)
            channels=(${(f)"$(juliaup _list-channels 2>/dev/null)"})
            compadd -a channels
            ;;
        ('link '*)
            if (( ${#args} == 2 )) && compset -P '+'; then
                channels=(${(f)"$(juliaup _list-channels 2>/dev/null)"})
                compadd -a channels
            else
                _juliaup "$@"
            fi
            ;;
        (*)
            _juliaup "$@"
            ;;
    esac
}
compdef _juliaup_with_channels juliaup
"#
        }
        CompletionShell::Fish => {
            script
                + r#"
# Succeeds if the token being completed names an installed channel or, with
# the argument `link`, is a +CHANNEL target of `juliaup link`.
function __fish_juliaup_channel_arg
    set -l tokens (commandline -opc)
    set -e tokens[1]
    set -l args
    set -l on_option_value 0
    for token in $tokens
        if test $on_option_value -eq 1
            set on_option_value 0
        else if contains -- $token -p --path
            set on_option_value 1
        else if not string match -q -- '-*' $token
            set -a args $token
        end
    end
    test $on_option_value -eq 1; and return 1

    if test "$argv[1]" = link
        test (count $args) -eq 2; and test "$args[1]" = link
        and string match -q -- '+*' (commandline -ct)
        return $status
    end
    switch "$args"
        case default update up 'override set' remove 'remove *' rm 'rm *'
            return 0
    end
    return 1
end
complete -c juliaup -n __fish_juliaup_channel_arg -f -a '(juliaup _list-channels 2>/dev/null)' -d 'Installed channel'
complete -c juliaup -n '__fish_juliaup_channel_arg link' -a '(juliaup _list-channels 2>/dev/null | string replace -r "^" "+")' -d 'Installed channel'
"#
        }
        CompletionShell::PowerShell => {
            // Turn clap's completer into a function that the wrapper below
            // calls; `global:` keeps it alive when the script is run rather
            // than dot-sourced.
            script.replacen(
                "Register-ArgumentCompleter -Native -CommandName 'juliaup' -ScriptBlock {",
                "function global:__juliaup_clap_completer {",
                1,
            ) + r#"
Register-ArgumentCompleter -Native -CommandName 'juliaup' -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)

    # Positional words before the one being completed
    $words = @()
    $onOptionValue = $false
    foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {
        if ($element.Extent.EndOffset -ge $cursorPosition) {
            break
        }
        $text = $element.Extent.Text
        if ($onOptionValue) {
            $onOptionValue = $false
        } elseif ($text -in '-p', '--path') {
            $onOptionValue = $true
        } elseif (-not $text.StartsWith('-')) {
            $words += $text
        }
    }

    # Prefix of the completions if the word names an installed channel
    $prefix = $null
    if (-not $onOptionValue -and -not $wordToComplete.StartsWith('-')) {
        if ((($words -join ' ') -in 'default', 'update', 'up', 'override set') -or
            ($words.Count -gt 0 -and $words[0] -in 'remove', 'rm')) {
            $prefix = ''
        } elseif ($words.Count -eq 2 -and $words[0] -eq 'link' -and $wordToComplete.StartsWith('+')) {
            $prefix = '+'
        }
    }
    if ($null -eq $prefix) {
        __juliaup_clap_completer $wordToComplete $commandAst $cursorPosition
        return
    }

    $partial = $wordToComplete.Substring($prefix.Length)
    juliaup _list-channels 2>$null | Where-Object { $_ -like "$partial*" } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new("$prefix$_", "$prefix$_", 'ParameterValue', $_)
    }
}
"#
        }
        CompletionShell::Elvish => {
            script
                + r#"
var juliaup-clap-completer = $edit:completion:arg-completer[juliaup]
set edit:completion:arg-completer[juliaup] = {|@words|
    var current = $words[-1]

    # Positional words before the cursor
    var args = []
    var on-option-value = $false
    for word $words[1..-1] {
        if $on-option-value {
            set on-option-value = $false
        } elif (has-value [-p --path] $word) {
            set on-option-value = $true
        } elif (not (str:has-prefix $word '-')) {
            set args = [$@args $word]
        }
    }

    # Prefix of the completions if the word names an installed channel
    var line = (str:join ' ' $args)
    var prefix = $nil
    if (and (not $on-option-value) (not (str:has-prefix $current '-'))) {
        if (or (has-value [default update up 'override set' remove rm] $line) (str:has-prefix $line 'remove ') (str:has-prefix $line 'rm ')) {
            set prefix = ''
        } elif (and (== (count $args) 2) (str:has-prefix $line 'link ') (str:has-prefix $current '+')) {
            set prefix = '+'
        }
    }
    if (eq $prefix $nil) {
        $juliaup-clap-completer $@words
    } else {
        juliaup _list-channels 2>/dev/null | each {|ch| put $prefix$ch }
    }
}
"#
        }
        CompletionShell::Nushell => script.replace(
            &format!("[ \"{NUSHELL_CHANNEL_PLACEHOLDER}\" ]"),
            "^juliaup _list-channels | lines",
        ),
    }
}

/// For zsh, ensure `compdef` is available before any `compdef` calls below.
/// If this file is sourced before the user's own `compinit` has run (a common
/// case when the juliaup init block sits near the top of `.zshrc`), initialize
/// the completion system ourselves so registrations don't silently no-op.
fn generate_zsh_compinit_guard(writer: &mut impl Write) {
    let script = r#"if ! (( $+functions[compdef] )); then
    autoload -Uz compinit && compinit
fi
"#;
    let _ = writer.write_all(script.as_bytes());
}

fn generate_completions_to_writer<T: CommandFactory>(
    shell: &CompletionShell,
    app_name: &str,
    writer: &mut impl Write,
) {
    if matches!(shell, CompletionShell::Zsh) {
        generate_zsh_compinit_guard(writer);
    }
    let mut cmd = T::command();
    let mut script = Vec::new();
    match GeneratorType::from(shell.clone()) {
        GeneratorType::Standard(s) => generate(s, &mut cmd, app_name, &mut script),
        GeneratorType::Nushell => generate(
            clap_complete_nushell::Nushell,
            &mut mark_nushell_channel_args(cmd),
            app_name,
            &mut script,
        ),
    }
    let script = String::from_utf8(script).expect("clap_complete writes UTF-8");
    let _ = writer.write_all(add_channel_arg_completion(shell, script).as_bytes());
    generate_julia_launcher_completion(shell, writer);
}

/// Write pre-generated completion files to the juliaup completions directory.
/// Called during initial setup and self-update to avoid eval overhead on every shell startup.
pub fn write_completion_files<T: CommandFactory>(juliauphome: &Path, app_name: &str) -> Result<()> {
    let completions_dir = juliauphome.join("completions");
    std::fs::create_dir_all(&completions_dir)
        .with_context(|| "Failed to create completions directory.")?;

    let shells = [
        (CompletionShell::Bash, "bash.sh"),
        (CompletionShell::Zsh, "zsh.zsh"),
        (CompletionShell::Fish, "fish.fish"),
        (CompletionShell::PowerShell, "powershell.ps1"),
        (CompletionShell::Elvish, "elvish.elv"),
        (CompletionShell::Nushell, "nushell.nu"),
    ];

    for (shell, filename) in &shells {
        let path = completions_dir.join(filename);
        let mut buf = Vec::new();
        generate_completions_to_writer::<T>(shell, app_name, &mut buf);
        std::fs::write(&path, &buf)
            .with_context(|| format!("Failed to write completion file: {}", path.display()))?;
    }

    Ok(())
}

/// Generic completion generator that supports both standard shells and nushell
pub fn generate_completion_for_command<T: CommandFactory>(
    shell: CompletionShell,
    app_name: &str,
) -> Result<()> {
    let mut stdout = io::stdout().lock();
    generate_completions_to_writer::<T>(&shell, app_name, &mut stdout);
    Ok(())
}

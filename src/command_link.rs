use crate::config_file::{load_config_db, load_mut_config_db, save_config_db};
use crate::config_file::{JuliaupConfig, JuliaupConfigChannel};
use crate::global_paths::GlobalPaths;
use crate::jsonstructs_versionsdb::JuliaupVersionDB;
#[cfg(not(windows))]
use crate::operations::{create_symlink, remove_symlink};
use crate::operations::{
    garbage_collect_versions, is_valid_channel, remove_direct_download_folder,
};
use crate::utils::is_valid_julia_path;
use crate::utils::{print_juliaup_style, JuliaupMessageType};
use crate::versions_file::load_versions_db;
use anyhow::{bail, Context, Result};
use path_absolutize::Absolutize;
use std::io::IsTerminal;
use std::path::Path;

/// Ask whether the existing channel `channel` may be replaced by the new
/// link. Returns `Ok(false)` if the user declined at the prompt.
fn confirm_replace(existing: &JuliaupConfigChannel, channel: &str, force: bool) -> Result<bool> {
    if force {
        return Ok(true);
    }

    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        bail!(
            "Channel name `{}` is already used. Run `juliaup link --force {} ...` to replace it.",
            channel,
            channel
        );
    }

    let prompt = match existing {
        JuliaupConfigChannel::LinkedChannel { .. } | JuliaupConfigChannel::AliasChannel { .. } => {
            format!("Channel `{channel}` already exists, do you want to replace the existing channel?")
        }
        JuliaupConfigChannel::SystemChannel { .. }
        | JuliaupConfigChannel::DirectDownloadChannel { .. } => format!(
            "Channel `{channel}` is an installed Julia version. Replacing it deletes that Julia installation, unless another channel uses it. Do you want to replace it?"
        ),
    };

    let replace = dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact()?;

    Ok(replace)
}

/// Check that `channel` can be linked to `target`.
fn validate_link(
    config: &JuliaupConfig,
    versiondb_data: &JuliaupVersionDB,
    channel: &str,
    target: &str,
    paths: &GlobalPaths,
) -> Result<()> {
    let Some(target_channel) = target.strip_prefix('+') else {
        // Replacing an installed Julia version deletes its files, so the new
        // link must not point into them.
        let installation = match config.installed_channels.get(channel) {
            Some(JuliaupConfigChannel::DirectDownloadChannel { path, .. }) => Some(path),
            Some(JuliaupConfigChannel::SystemChannel { version }) => {
                config.installed_versions.get(version).map(|v| &v.path)
            }
            _ => None,
        };
        if let Some(path) = installation {
            let folder = paths.juliauphome.join(path);
            let target_path = Path::new(target)
                .absolutize()
                .with_context(|| format!("Failed to convert path `{target}` to absolute path."))?;
            let inside = target_path.starts_with(&folder)
                || matches!(
                    (target_path.canonicalize(), folder.canonicalize()),
                    (Ok(t), Ok(f)) if t.starts_with(&f)
                );
            if inside {
                bail!(
                    "Cannot link channel `{}` to a path inside its own Julia installation, because replacing the channel deletes that installation.",
                    channel
                );
            }
        }
        return Ok(());
    };

    if target_channel == channel {
        bail!("Cannot make channel `{}` an alias of itself.", channel);
    }

    // Validate that the target channel exists and is not an alias
    if let Some(target_info) = config.installed_channels.get(target_channel) {
        // Prevent alias-to-alias chains for simplicity and maintainability
        if let JuliaupConfigChannel::AliasChannel { .. } = target_info {
            bail!("Cannot create an alias to another alias `{}`. Please create an alias directly to the target channel instead.", target_channel);
        }
    } else if !is_valid_channel(versiondb_data, target_channel) {
        bail!("Target channel `{}` is not installed and is not a valid system channel. Please run `juliaup add {}` first or check `juliaup list` for available channels.", target_channel, target_channel);
    }

    // For the same reason, a channel that other aliases point to cannot
    // itself become an alias.
    let mut pointing_aliases: Vec<String> = config
        .installed_channels
        .iter()
        .filter_map(|(name, info)| match info {
            JuliaupConfigChannel::AliasChannel { target: t, .. } if t == channel => {
                Some(format!("`{name}`"))
            }
            _ => None,
        })
        .collect();
    pointing_aliases.sort();
    if !pointing_aliases.is_empty() {
        bail!(
            "Cannot turn `{}` into an alias because other aliases point to it: {}.",
            channel,
            pointing_aliases.join(", ")
        );
    }

    Ok(())
}

pub fn run_command_link(
    channel: &str,
    target: &str,
    args: &[String],
    force: bool,
    paths: &GlobalPaths,
) -> Result<()> {
    let versiondb_data =
        load_versions_db(paths).with_context(|| "`link` command failed to load versions db.")?;

    // Do the checks and ask on a snapshot of the configuration, so that other
    // juliaup commands are not blocked while the prompt waits for an answer.
    let snapshot = load_config_db(paths, None)
        .with_context(|| "`link` command failed to load configuration data.")?
        .data;

    // Validate the target before asking anything, so that the user is never
    // asked to confirm a replacement that would fail anyway.
    validate_link(&snapshot, &versiondb_data, channel, target, paths)?;

    // Replacing an existing channel keeps its name, so a default or directory
    // override that refers to it keeps working
    // (https://github.com/JuliaLang/juliaup/issues/584).
    let existing = snapshot.installed_channels.get(channel);
    if let Some(existing) = existing {
        if !confirm_replace(existing, channel, force)? {
            eprintln!("Channel `{}` was not changed.", channel);
            return Ok(());
        }
    }

    let mut config_file = load_mut_config_db(paths)
        .with_context(|| "`link` command failed to load configuration data.")?;

    // The configuration may have changed since the snapshot was taken, so
    // make sure this is still the channel the user was asked about.
    let replaced = config_file.data.installed_channels.get(channel).cloned();
    if !force && replaced.as_ref() != existing {
        bail!(
            "Channel `{}` was changed by another juliaup process in the meantime. Please run the command again.",
            channel
        );
    }
    validate_link(&config_file.data, &versiondb_data, channel, target, paths)?;

    if replaced.is_some() {
        print_juliaup_style(
            "Replacing",
            &format!("existing channel `{}`.", channel),
            JuliaupMessageType::Progress,
        );
    }

    if is_valid_channel(&versiondb_data, channel) {
        eprintln!("WARNING: The channel name `{channel}` is also a system channel. By linking your custom binary to this channel you are hiding this system channel.");
    }

    // Check if this is a channel alias (starts with +)
    if let Some(target_channel) = target.strip_prefix('+') {
        config_file.data.installed_channels.insert(
            channel.to_string(),
            JuliaupConfigChannel::AliasChannel {
                target: target_channel.to_string(),
                args: if args.is_empty() {
                    None
                } else {
                    Some(args.to_vec())
                },
            },
        );

        if args.is_empty() {
            print_juliaup_style(
                "Link",
                &format!("Channel alias `{channel}` created, pointing to `{target_channel}`."),
                JuliaupMessageType::Success,
            );
        } else {
            print_juliaup_style("Link", &format!("Channel alias `{channel}` created, pointing to `{target_channel}` with args: {:?}.", args), JuliaupMessageType::Success);
        }
    } else {
        let absolute_file_path = Path::new(target)
            .absolutize()
            .with_context(|| format!("Failed to convert path `{target}` to absolute path."))?;

        if !is_valid_julia_path(&absolute_file_path.to_path_buf()) {
            eprintln!("WARNING: There is no julia binary at {}. If this was a mistake, run `juliaup link --force {} <path>` with the correct path.", absolute_file_path.to_string_lossy(), channel);
        }

        config_file.data.installed_channels.insert(
            channel.to_string(),
            JuliaupConfigChannel::LinkedChannel {
                command: absolute_file_path.to_string_lossy().to_string(),
                args: Some(args.to_vec()),
            },
        );

        print_juliaup_style(
            "Link",
            &format!(
                "Channel `{}` linked to `{}`.",
                channel,
                absolute_file_path.to_string_lossy()
            ),
            JuliaupMessageType::Success,
        );
    }

    // An installed Julia version that is replaced needs the same cleanup as
    // in `juliaup remove`.
    match &replaced {
        Some(old @ JuliaupConfigChannel::DirectDownloadChannel { .. }) => {
            remove_direct_download_folder(old, paths)
        }
        Some(JuliaupConfigChannel::SystemChannel { .. }) => {
            garbage_collect_versions(false, &mut config_file.data, paths)?
        }
        _ => {}
    }

    #[cfg(not(windows))]
    let create_symlinks = config_file.data.settings.create_channel_symlinks;

    save_config_db(&mut config_file, paths).with_context(|| {
        format!(
            "`link` command failed to save configuration db at `{}`.",
            paths.juliaupconfig.display()
        )
    })?;

    // An alias has no `julia-<channel>` symlink or shim of its own, so drop
    // the one that belonged to the channel it replaces.
    #[cfg(not(windows))]
    if create_symlinks
        && target.starts_with('+')
        && !matches!(
            replaced,
            None | Some(JuliaupConfigChannel::AliasChannel { .. })
        )
    {
        remove_symlink(&format!("julia-{channel}"))?;
    }

    #[cfg(not(windows))]
    if create_symlinks && !target.starts_with('+') {
        let absolute_file_path = Path::new(target)
            .absolutize()
            .with_context(|| format!("Failed to convert path `{target}` to absolute path."))?;

        create_symlink(
            &JuliaupConfigChannel::LinkedChannel {
                command: absolute_file_path.to_string_lossy().to_string(),
                args: Some(args.to_vec()),
            },
            &format!("julia-{channel}"),
            paths,
        )?;
    }

    Ok(())
}

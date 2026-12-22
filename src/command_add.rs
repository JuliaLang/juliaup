use crate::channel_name::{ChannelBase, ChannelName};
use crate::config_file::{
    load_config_db, load_mut_config_db, save_config_db, JuliaupConfig, JuliaupConfigChannel,
};
use crate::global_paths::GlobalPaths;
use crate::jsonstructs_versionsdb::JuliaupVersionDB;
#[cfg(not(windows))]
use crate::operations::create_symlink;
use crate::operations::{
    commit_version_install, download_version_to_temp, install_non_db_version, update_version_db,
};
use crate::utils::{print_juliaup_style, JuliaupMessageType};
use crate::versions_file::load_versions_db;
use anyhow::{anyhow, bail, Context, Result};
use tempfile::TempDir;

#[derive(Debug, PartialEq)]
enum AddChannelOutcome {
    Installed,
    AlreadyInstalled,
}

/// Commits a downloaded database version after re-checking the channel under
/// the exclusive configuration lock.
///
/// `downloaded` is `None` when the required version was already installed and
/// no download was made; the caller must have verified under the same
/// exclusive lock that the version is still installed.
///
/// A concurrent system-channel install only wins when it selected the same
/// version. If it selected a different version, keep the completed download
/// and move the channel to the version this `add` resolved before downloading.
/// Non-system channels are explicit name claims and are never overwritten.
///
/// With `force`, the download replaces an installed copy of the same version.
fn commit_downloaded_channel(
    channel: &str,
    required_version: &str,
    downloaded: Option<TempDir>,
    force: bool,
    config_data: &mut JuliaupConfig,
    paths: &GlobalPaths,
) -> Result<AddChannelOutcome> {
    match config_data.installed_channels.get(channel) {
        Some(JuliaupConfigChannel::SystemChannel { version })
            if force || version != required_version => {}
        Some(_) => return Ok(AddChannelOutcome::AlreadyInstalled),
        None => {}
    }

    match downloaded {
        Some(downloaded) => {
            // commit_version_install keeps a registered version; unregister it
            // so that the download replaces its files
            if force {
                config_data.installed_versions.remove(required_version);
            }
            commit_version_install(downloaded, required_version, config_data, paths)?
        }
        None => {
            if !config_data
                .installed_versions
                .contains_key(required_version)
            {
                bail!(
                    "Failed to add '{}' because version '{}' is not installed.",
                    channel,
                    required_version
                );
            }
        }
    }

    config_data.installed_channels.insert(
        channel.to_string(),
        JuliaupConfigChannel::SystemChannel {
            version: required_version.to_string(),
        },
    );

    Ok(AddChannelOutcome::Installed)
}

/// Refuses `--force` for channels the user defined rather than installed.
fn check_force_target(channel: &str, existing: &JuliaupConfigChannel) -> Result<()> {
    match existing {
        JuliaupConfigChannel::LinkedChannel { .. } | JuliaupConfigChannel::AliasChannel { .. } => {
            bail!(
                "'{}' is a linked channel or alias, which `add --force` does not replace.",
                channel
            )
        }
        _ => Ok(()),
    }
}

pub fn run_command_add(channel: &str, paths: &GlobalPaths) -> Result<()> {
    run_command_add_channels(&[channel.to_string()], false, paths)
}

pub fn run_command_add_channels(
    channels: &[String],
    force: bool,
    paths: &GlobalPaths,
) -> Result<()> {
    let mut names = Vec::new();
    for channel in channels {
        names.push(ChannelName::parse(channel)?);
    }

    // Check every versions db channel before downloading anything, so a typo fails straight away.
    let version_db = if names.iter().any(|name| !name.is_direct_download()) {
        update_version_db(&None, false, paths).with_context(|| "Failed to update versions db.")?;
        let version_db =
            load_versions_db(paths).with_context(|| "`add` command failed to load versions db.")?;
        for (channel, name) in channels.iter().zip(&names) {
            if !name.is_direct_download() && !version_db.available_channels.contains_key(channel) {
                // Release variants (`1.14+opt`) are listed in the versions database
                // like any other channel, from the first release built with them.
                // Platforms added before their first Julia release (riscv64 ahead
                // of 1.14) only have nightlies and, later, prereleases.
                if !version_db.available_channels.contains_key("release") {
                    bail!(
                        "'{}' is not available on this platform. \
                         `juliaup list` shows the channels that are, such as `nightly`.",
                        channel
                    );
                }
                if name.variants.is_empty() {
                    bail!(
                        "'{}' is not a valid Julia version or channel name.",
                        channel
                    );
                }
                bail!(
                    "'{}' is not available: there is no `{}` build of '{}' for this platform.",
                    channel,
                    name.variant_suffix(),
                    name.base
                );
            }
        }
        Some(version_db)
    } else {
        None
    };

    for (channel, name) in channels.iter().zip(&names) {
        match &version_db {
            Some(version_db) if !name.is_direct_download() => {
                add_db_channel(channel, version_db, force, paths)?
            }
            _ => add_non_db(channel, name, force, paths)?,
        }
    }

    Ok(())
}

fn add_db_channel(
    channel: &str,
    version_db: &JuliaupVersionDB,
    force: bool,
    paths: &GlobalPaths,
) -> Result<()> {
    let required_version = &version_db
        .available_channels
        .get(channel)
        .ok_or_else(|| {
            anyhow!(
                "'{}' is not a valid Julia version or channel name.",
                channel
            )
        })?
        .version;

    // Check whether the channel is already installed before downloading. This
    // read only briefly takes a shared lock, which is released immediately.
    let version_already_installed = {
        let config_file = load_config_db(paths, None)
            .with_context(|| "`add` command failed to load configuration data.")?;

        if let Some(existing) = config_file.data.installed_channels.get(channel) {
            if !force {
                eprintln!("'{}' is already installed.", channel);
                return Ok(());
            }
            check_force_target(channel, existing)?;
        }

        !force
            && config_file
                .data
                .installed_versions
                .contains_key(required_version)
    };

    // Download and extract the version without holding the configuration lock,
    // so concurrent juliaup processes (and the launcher) are not blocked. If
    // another channel already installed the required version, skip the
    // download and only move the channel pointer below.
    let mut downloaded = if version_already_installed {
        None
    } else {
        Some(download_version_to_temp(
            required_version,
            version_db,
            paths,
        )?)
    };

    // Re-acquire the exclusive lock to commit the installation.
    let mut config_file = load_mut_config_db(paths)
        .with_context(|| "`add` command failed to load configuration data.")?;

    // A version seen as installed above may have been removed concurrently
    // (e.g. by `juliaup gc`); download it after all, again without the lock.
    if downloaded.is_none()
        && !config_file
            .data
            .installed_versions
            .contains_key(required_version)
    {
        drop(config_file);
        downloaded = Some(download_version_to_temp(
            required_version,
            version_db,
            paths,
        )?);
        config_file = load_mut_config_db(paths)
            .with_context(|| "`add` command failed to load configuration data.")?;
    }

    if commit_downloaded_channel(
        channel,
        required_version,
        downloaded,
        force,
        &mut config_file.data,
        paths,
    )? == AddChannelOutcome::AlreadyInstalled
    {
        eprintln!("'{}' is already installed.", channel);
        return Ok(());
    }

    if config_file.data.default.is_none() {
        config_file.data.default = Some(channel.to_string());
    }

    #[cfg(not(windows))]
    let create_symlinks = config_file.data.settings.create_channel_symlinks;

    save_config_db(&mut config_file, paths).with_context(|| {
        format!(
            "Failed to save configuration file from `add` command after '{}' was installed at `{}`.",
            channel,
            paths.juliaupconfig.display()
        )
    })?;

    #[cfg(not(windows))]
    if create_symlinks {
        create_symlink(
            &JuliaupConfigChannel::SystemChannel {
                version: required_version.clone(),
            },
            &format!("julia-{}", channel),
            paths,
        )?;
    }

    print_juliaup_style(
        "Add",
        &format!("Installed Julia channel '{}'", channel),
        JuliaupMessageType::Success,
    );

    Ok(())
}

fn add_non_db(channel: &str, name: &ChannelName, force: bool, paths: &GlobalPaths) -> Result<()> {
    // Check whether the channel is already installed before downloading. This
    // read only briefly takes a shared lock, which is released immediately.
    {
        let config_file = load_config_db(paths, None)
            .with_context(|| "`add` command failed to load configuration data.")?;

        if let Some(existing) = config_file.data.installed_channels.get(channel) {
            if !force {
                eprintln!("'{}' is already installed.", channel);
                return Ok(());
            }
            check_force_target(channel, existing)?;
        }
    }

    // Warn about security implications of PR builds
    if let ChannelBase::Pr(pr_number) = name.base {
        eprintln!(
            "\nWARNING: Note that unmerged PRs may not have been reviewed for security issues etc."
        );
        eprintln!(
            "         Review code at https://github.com/JuliaLang/julia/pull/{}\n",
            pr_number
        );
    }

    // Download and extract the version without holding the configuration lock.
    let (config_channel, _used_dmg) = install_non_db_version(channel, paths)?;

    // Re-acquire the exclusive lock to commit the installation.
    let mut config_file = load_mut_config_db(paths)
        .with_context(|| "`add` command failed to load configuration data.")?;

    // A linked channel or alias claimed concurrently is kept even with `force`
    match config_file.data.installed_channels.get(channel) {
        Some(JuliaupConfigChannel::DirectDownloadChannel { .. }) if force => {}
        Some(_) => {
            eprintln!("'{}' is already installed.", channel);
            return Ok(());
        }
        None => {}
    }

    config_file
        .data
        .installed_channels
        .insert(channel.to_string(), config_channel.clone());

    if config_file.data.default.is_none() {
        config_file.data.default = Some(channel.to_string());
    }

    save_config_db(&mut config_file, paths).with_context(|| {
        format!(
            "Failed to save configuration file from `add` command after '{channel}' was installed at `{}`.",
            paths.juliaupconfig.display()
        )
    })?;

    #[cfg(not(windows))]
    if config_file.data.settings.create_channel_symlinks {
        create_symlink(&config_channel, &format!("julia-{}", channel), paths)?;
    }

    print_juliaup_style(
        "Add",
        &format!("Installed Julia channel '{}'", channel),
        JuliaupMessageType::Success,
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_file::JuliaupConfigVersion;
    use std::path::Path;
    use tempfile::Builder;

    fn test_paths(dir: &Path) -> GlobalPaths {
        GlobalPaths {
            juliauphome: dir.to_path_buf(),
            juliaupconfig: dir.join("juliaup.json"),
            lockfile: dir.join(".juliaup-lock"),
            versiondb: dir.join("versiondb-test.json"),
            nightliesdb: dir.join("nightlies-test.json"),
            #[cfg(feature = "selfupdate")]
            juliaupselfhome: dir.to_path_buf(),
            #[cfg(feature = "selfupdate")]
            juliaupselfconfig: dir.join("juliaupself.json"),
            #[cfg(feature = "selfupdate")]
            juliaupselfbin: dir.to_path_buf(),
        }
    }

    fn downloaded_install(dir: &Path, marker: &str) -> Result<TempDir> {
        let downloaded = Builder::new().prefix("julia-temp-").tempdir_in(dir)?;
        std::fs::create_dir_all(downloaded.path().join("bin"))?;
        std::fs::write(downloaded.path().join("bin/julia"), marker)?;
        Ok(downloaded)
    }

    fn installed_version(path: &str) -> JuliaupConfigVersion {
        JuliaupConfigVersion {
            path: path.to_string(),
            binary_path: None,
        }
    }

    #[test]
    fn concurrent_different_system_version_commits_download() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let downloaded = downloaded_install(dir.path(), "downloaded")?;
        let mut config = JuliaupConfig::default();

        config.installed_versions.insert(
            "1.10.11+0.test".to_string(),
            installed_version("./julia-1.10.11+0.test"),
        );
        config.installed_channels.insert(
            "1.10".to_string(),
            JuliaupConfigChannel::SystemChannel {
                version: "1.10.11+0.test".to_string(),
            },
        );

        let outcome = commit_downloaded_channel(
            "1.10",
            "1.10.12+0.test",
            Some(downloaded),
            false,
            &mut config,
            &paths,
        )?;

        assert_eq!(outcome, AddChannelOutcome::Installed);
        assert!(config.installed_versions.contains_key("1.10.12+0.test"));
        assert!(matches!(
            config.installed_channels.get("1.10"),
            Some(JuliaupConfigChannel::SystemChannel { version })
                if version == "1.10.12+0.test"
        ));
        assert_eq!(
            std::fs::read_to_string(paths.juliauphome.join("julia-1.10.12+0.test/bin/julia"))?,
            "downloaded"
        );
        Ok(())
    }

    #[test]
    fn concurrent_same_system_version_discards_download() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let downloaded = downloaded_install(dir.path(), "duplicate")?;
        let downloaded_path = downloaded.path().to_path_buf();
        let target = paths.juliauphome.join("julia-1.10.12+0.test/bin");
        std::fs::create_dir_all(&target)?;
        std::fs::write(target.join("julia"), "existing")?;

        let mut config = JuliaupConfig::default();
        config.installed_versions.insert(
            "1.10.12+0.test".to_string(),
            installed_version("./julia-1.10.12+0.test"),
        );
        config.installed_channels.insert(
            "1.10".to_string(),
            JuliaupConfigChannel::SystemChannel {
                version: "1.10.12+0.test".to_string(),
            },
        );

        let outcome = commit_downloaded_channel(
            "1.10",
            "1.10.12+0.test",
            Some(downloaded),
            false,
            &mut config,
            &paths,
        )?;

        assert_eq!(outcome, AddChannelOutcome::AlreadyInstalled);
        assert!(!downloaded_path.exists());
        assert_eq!(std::fs::read_to_string(target.join("julia"))?, "existing");
        Ok(())
    }

    #[test]
    fn already_installed_version_commits_without_download() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let mut config = JuliaupConfig::default();

        config.installed_versions.insert(
            "1.10.12+0.test".to_string(),
            installed_version("./julia-1.10.12+0.test"),
        );
        config.installed_channels.insert(
            "release".to_string(),
            JuliaupConfigChannel::SystemChannel {
                version: "1.10.12+0.test".to_string(),
            },
        );

        let outcome =
            commit_downloaded_channel("1.10", "1.10.12+0.test", None, false, &mut config, &paths)?;

        assert_eq!(outcome, AddChannelOutcome::Installed);
        assert!(matches!(
            config.installed_channels.get("1.10"),
            Some(JuliaupConfigChannel::SystemChannel { version })
                if version == "1.10.12+0.test"
        ));
        Ok(())
    }

    #[test]
    fn missing_version_without_download_fails() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let mut config = JuliaupConfig::default();

        let result =
            commit_downloaded_channel("1.10", "1.10.12+0.test", None, false, &mut config, &paths);

        assert!(result.is_err());
        assert!(!config.installed_channels.contains_key("1.10"));
        Ok(())
    }

    fn assert_concurrent_explicit_channel_is_preserved(
        explicit_channel: JuliaupConfigChannel,
        force: bool,
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let mut config = JuliaupConfig::default();
        config
            .installed_channels
            .insert("1.10".to_string(), explicit_channel.clone());
        let downloaded = downloaded_install(dir.path(), "downloaded")?;
        let downloaded_path = downloaded.path().to_path_buf();

        let outcome = commit_downloaded_channel(
            "1.10",
            "1.10.12+0.test",
            Some(downloaded),
            force,
            &mut config,
            &paths,
        )?;

        assert_eq!(outcome, AddChannelOutcome::AlreadyInstalled);
        assert!(!downloaded_path.exists());
        assert!(config.installed_channels.get("1.10") == Some(&explicit_channel));
        assert!(!config.installed_versions.contains_key("1.10.12+0.test"));
        Ok(())
    }

    #[test]
    fn concurrent_explicit_channels_preserve_name_claim() -> Result<()> {
        assert_concurrent_explicit_channel_is_preserved(
            JuliaupConfigChannel::LinkedChannel {
                command: "/custom/julia".to_string(),
                args: None,
            },
            false,
        )?;
        assert_concurrent_explicit_channel_is_preserved(
            JuliaupConfigChannel::DirectDownloadChannel {
                path: "./julia-1.10".to_string(),
                url: "https://example.com/julia.tar.gz".to_string(),
                local_etag: "etag".to_string(),
                server_etag: "etag".to_string(),
                version: "1.10.99-DEV".to_string(),
                binary_path: None,
            },
            false,
        )
    }

    /// A config with channel `1.10` on the installed version `1.10.12+0.test`.
    fn config_with_installed_channel() -> JuliaupConfig {
        let mut config = JuliaupConfig::default();
        config.installed_versions.insert(
            "1.10.12+0.test".to_string(),
            installed_version("./julia-1.10.12+0.test"),
        );
        config.installed_channels.insert(
            "1.10".to_string(),
            JuliaupConfigChannel::SystemChannel {
                version: "1.10.12+0.test".to_string(),
            },
        );
        config
    }

    #[test]
    fn force_replaces_installed_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let downloaded = downloaded_install(dir.path(), "fresh")?;
        let target = paths.juliauphome.join("julia-1.10.12+0.test/bin");
        std::fs::create_dir_all(&target)?;
        std::fs::write(target.join("julia"), "broken")?;

        let mut config = config_with_installed_channel();

        let outcome = commit_downloaded_channel(
            "1.10",
            "1.10.12+0.test",
            Some(downloaded),
            true,
            &mut config,
            &paths,
        )?;

        assert_eq!(outcome, AddChannelOutcome::Installed);
        assert_eq!(std::fs::read_to_string(target.join("julia"))?, "fresh");
        assert!(matches!(
            config.installed_channels.get("1.10"),
            Some(JuliaupConfigChannel::SystemChannel { version })
                if version == "1.10.12+0.test"
        ));
        Ok(())
    }

    #[test]
    fn force_preserves_explicit_channels() -> Result<()> {
        assert_concurrent_explicit_channel_is_preserved(
            JuliaupConfigChannel::LinkedChannel {
                command: "/custom/julia".to_string(),
                args: None,
            },
            true,
        )
    }

    #[cfg(unix)]
    fn make_writable(dir: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                make_writable(&entry.path())?;
            }
        }
        Ok(())
    }

    // A read-only subdirectory stands in for files that a running Julia locks
    // on Windows: deleting the old install fails partway.
    #[cfg(unix)]
    #[test]
    fn force_replaces_installed_version_that_cannot_be_deleted() -> Result<()> {
        use crate::operations::garbage_collect_versions;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir()?;
        let paths = test_paths(dir.path());
        let downloaded = downloaded_install(dir.path(), "fresh")?;
        let install = paths.juliauphome.join("julia-1.10.12+0.test");
        std::fs::create_dir_all(install.join("bin"))?;
        std::fs::write(install.join("bin/julia"), "broken")?;
        let locked = install.join("share");
        std::fs::create_dir_all(&locked)?;
        std::fs::write(locked.join("file"), "")?;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555))?;

        let mut config = config_with_installed_channel();

        let outcome = commit_downloaded_channel(
            "1.10",
            "1.10.12+0.test",
            Some(downloaded),
            true,
            &mut config,
            &paths,
        );
        make_writable(dir.path())?;

        assert_eq!(outcome?, AddChannelOutcome::Installed);
        assert_eq!(std::fs::read_to_string(install.join("bin/julia"))?, "fresh");
        assert!(!locked.exists());

        // gc deletes the leftover old install once it can
        let replaced_count = || -> Result<usize> {
            Ok(std::fs::read_dir(dir.path())?
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".juliaup-replaced-")
                })
                .count())
        };
        assert_eq!(replaced_count()?, 1);
        garbage_collect_versions(false, &mut config, &paths)?;
        assert_eq!(replaced_count()?, 0);
        assert!(install.join("bin/julia").exists());
        Ok(())
    }
}

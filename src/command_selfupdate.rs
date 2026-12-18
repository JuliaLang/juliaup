use crate::global_paths::GlobalPaths;
use crate::operations::update_version_db;
use anyhow::{Context, Result};

#[cfg(feature = "selfupdate")]
pub fn run_command_selfupdate(paths: &GlobalPaths) -> Result<()> {
    use crate::config_file::{get_read_lock, load_config_db, load_mut_config_db, save_config_db};
    use crate::operations::{download_extract_sans_parent, download_juliaup_version};
    use crate::utils::get_juliaserver_base_url;
    use crate::{get_juliaup_target, get_own_version};
    use anyhow::bail;

    // Refresh the version catalog without polling nightly/PR builds.
    update_version_db(&None, false, paths).with_context(|| "Failed to update versions db.")?;

    // Read the configured juliaup channel under a short-lived shared lock, then
    // release it before any network operations. Holding the exclusive lock across
    // the downloads below would block concurrent julia/juliaup invocations (which
    // only need a shared read lock), surfacing as spurious "configuration is locked
    // by another process" stalls. This mirrors how `juliaup add` downloads outside
    // the lock and only re-acquires it to commit.
    let file_lock = get_read_lock(paths)?;
    let config_file = load_config_db(paths, Some(&file_lock))
        .with_context(|| "`self update` command failed to load configuration db.")?;

    let juliaup_channel = match &config_file.self_data.juliaup_channel {
        Some(juliaup_channel) => juliaup_channel.to_string(),
        None => "release".to_string(),
    };

    {
        let (_, res) = file_lock.data_unlock();
        res.with_context(|| {
            format!(
                "Failed to unlock configuration lock file `{}`.",
                paths.lockfile.display()
            )
        })?;
    }

    let juliaupserver_base =
        get_juliaserver_base_url().with_context(|| "Failed to get Juliaup server base URL.")?;

    let version_url_path = match juliaup_channel.as_str() {
        "release" => "juliaup/RELEASECHANNELVERSION",
        "releasepreview" => "juliaup/RELEASEPREVIEWCHANNELVERSION",
        "dev" => "juliaup/DEVCHANNELVERSION",
        _ => bail!(
            "Juliaup is configured to a channel named '{}' that does not exist.",
            juliaup_channel
        ),
    };

    eprintln!("Checking for self-updates");

    let version_url = juliaupserver_base.join(version_url_path).with_context(|| {
        format!(
            "Failed to construct a valid url from '{}' and '{}'.",
            juliaupserver_base, version_url_path
        )
    })?;

    let version = download_juliaup_version(version_url.as_ref())?;

    // Re-acquire the exclusive lock only briefly to record the self-update
    // timestamp, so the lock is never held across the network operations above.
    {
        let mut config_file = load_mut_config_db(paths)
            .with_context(|| "`self update` command failed to load configuration db.")?;

        config_file.self_data.last_selfupdate = Some(chrono::Utc::now());

        save_config_db(&mut config_file, paths).with_context(|| {
            format!(
                "Failed to save configuration file at `{}`.",
                paths.juliaupconfig.display()
            )
        })?;
    }

    if version == get_own_version().unwrap() {
        eprintln!(
            "Juliaup unchanged on channel '{}' - {}",
            juliaup_channel, version
        );
    } else {
        let juliaup_target = get_juliaup_target();

        let juliaupserver_base =
            get_juliaserver_base_url().with_context(|| "Failed to get Juliaup server base URL.")?;

        let download_url_path =
            format!("juliaup/bin/juliaup-{}-{}.tar.gz", version, juliaup_target);

        let new_juliaup_url = juliaupserver_base
            .join(&download_url_path)
            .with_context(|| {
                format!(
                    "Failed to construct a valid url from '{}' and '{}'.",
                    juliaupserver_base, download_url_path
                )
            })?;

        eprintln!(
            "Found new version {} on channel {}.",
            version, juliaup_channel
        );

        // The update replaces this folder wholesale. Loading the configuration
        // above required `juliaupself.json` next to it; require `juliaup` in
        // it as well before deleting whatever else it holds.
        let juliaupselfbin = paths.juliaupselfbin();
        let installed_juliaup =
            juliaupselfbin.join(format!("juliaup{}", std::env::consts::EXE_SUFFIX));
        if installed_juliaup.symlink_metadata().is_err() {
            bail!(
                "Refusing to update `{}`: it does not contain `juliaup`.",
                juliaupselfbin.display()
            );
        }

        download_extract_sans_parent(new_juliaup_url.as_ref(), &juliaupselfbin, 0)?;

        // Only warn: the new binaries are already in place, so the update succeeded.
        if let Err(e) = std::process::Command::new(&installed_juliaup)
            .arg("_post-update")
            .status()
        {
            eprintln!("Warning: post-update hook failed: {e}");
        }

        eprintln!("Updated Juliaup to version {}.", version);
    }

    Ok(())
}

#[cfg(feature = "windowsstore")]
pub fn run_command_selfupdate(paths: &GlobalPaths) -> Result<()> {
    use windows::{
        core::Interface,
        Win32::{System::Console::GetConsoleWindow, UI::Shell::IInitializeWithWindow},
    };

    // Refresh the version catalog without polling nightly/PR builds.
    update_version_db(&None, false, paths).with_context(|| "Failed to update versions db.")?;

    let update_manager = windows::Services::Store::StoreContext::GetDefault()
        .with_context(|| "Failed to get the store context.")?;

    let interop: IInitializeWithWindow = update_manager
        .cast()
        .with_context(|| "Failed to cast the store context to IInitializeWithWindow.")?;

    unsafe {
        let x = GetConsoleWindow();

        interop
            .Initialize(x)
            .with_context(|| "Call to IInitializeWithWindow.Initialize failed.")?;
    }

    let updates = update_manager
        .GetAppAndOptionalStorePackageUpdatesAsync()
        .with_context(|| "Call to GetAppAndOptionalStorePackageUpdatesAsync failed.")?
        .join()
        .with_context(|| {
            "get on the return of GetAppAndOptionalStorePackageUpdatesAsync failed."
        })?;

    if updates
        .Size()
        .with_context(|| "Call to Size on update results failed.")?
        > 0
    {
        eprintln!("An update is available.");

        let download_operation = update_manager
            .RequestDownloadAndInstallStorePackageUpdatesAsync(&updates)
            .with_context(|| "Call to RequestDownloadAndInstallStorePackageUpdatesAsync failed.")?;

        download_operation.join().with_context(|| {
            "get on result from RequestDownloadAndInstallStorePackageUpdatesAsync failed."
        })?;
        // This code will not be reached if the user opts to install updates
    } else {
        eprintln!("No updates available.");
    }

    Ok(())
}

#[cfg(not(any(feature = "windowsstore", feature = "selfupdate")))]
pub fn run_command_selfupdate(paths: &GlobalPaths) -> Result<()> {
    // Refresh the version catalog without polling nightly/PR builds.
    update_version_db(&None, false, paths).with_context(|| "Failed to update versions db.")?;
    Ok(())
}

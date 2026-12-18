#[cfg(feature = "selfupdate")]
use anyhow::{Context, Result};

#[cfg(feature = "selfupdate")]
pub fn run_command_selfuninstall(paths: &crate::global_paths::GlobalPaths) -> Result<()> {
    use dialoguer::Confirm;

    use crate::{
        command_config_backgroundselfupdate::run_command_config_backgroundselfupdate,
        command_config_modifypath::run_command_config_modifypath,
        command_config_startupselfupdate::run_command_config_startupselfupdate,
        command_config_symlinks::run_command_config_symlinks,
        utils::{print_juliaup_style, JuliaupMessageType},
    };

    // Identify the installation before asking: uninstalling deletes files in it.
    paths.juliaupselfbin()?;

    let choice = Confirm::new()
        .with_prompt("Do you really want to uninstall Julia?")
        .default(false)
        .interact()?;

    if !choice {
        return Ok(());
    }

    eprint!("Removing background self update task.");
    match run_command_config_backgroundselfupdate(Some(0), true, paths) {
        Ok(_) => eprintln!(" Success."),
        Err(e) => eprintln!(" Failed: {e}."),
    };

    eprint!("Removing startup self update configuration.");
    match run_command_config_startupselfupdate(Some(0), true, paths) {
        Ok(_) => eprintln!(" Success."),
        Err(e) => eprintln!(" Failed: {e}."),
    };

    eprint!("Removing PATH modifications in startup scripts.");
    match run_command_config_modifypath(Some(false), true, paths) {
        Ok(_) => eprintln!(" Success."),
        Err(e) => eprintln!(" Failed: {e}."),
    };

    eprint!("Removing symlinks.");
    match run_command_config_symlinks(Some(false), true, paths) {
        Ok(_) => eprintln!(" Success."),
        Err(e) => eprintln!(" Failed: {e}."),
    };

    delete_installation(paths)?;

    print_juliaup_style(
        "Remove",
        "Juliaup successfully removed.",
        JuliaupMessageType::Success,
    );

    Ok(())
}

/// Delete the Juliaup home folder and the installed binaries.
#[cfg(feature = "selfupdate")]
fn delete_installation(paths: &crate::global_paths::GlobalPaths) -> Result<()> {
    eprint!(
        "Deleting Juliaup home folder {}.",
        paths.juliauphome.display()
    );
    match std::fs::remove_dir_all(&paths.juliauphome) {
        Ok(_) => eprintln!(" Success."),
        Err(e) => eprintln!(" Failed: {e}."),
    };

    let juliaup_binfolder_path = paths.juliaupselfbin()?;
    let juliaup_config_path = paths.juliaupselfconfig()?;
    let juliaupselfhome = juliaup_config_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Could not determine the Juliaup folder."))?;

    // Look for the binaries rather than comparing folders: if the home folder
    // held the install, deleting it removed them; if it was a symlink to the
    // install, only the symlink is gone.
    if juliaup_binfolder_path.exists() {
        let julia_symlink_path = juliaup_binfolder_path.join("julia");
        let julialauncher_path = juliaup_binfolder_path.join("julialauncher");
        let juliaup_path = juliaup_binfolder_path.join("juliaup");
        let juliaupgui_path = juliaup_binfolder_path.join("juliaupgui");

        eprint!("Deleting julia symlink {}.", julia_symlink_path.display());
        match std::fs::remove_file(&julia_symlink_path) {
            Ok(_) => eprintln!(" Success."),
            Err(e) => eprintln!(" Failed: {e}."),
        };

        eprint!(
            "Deleting julialauncher binary {}.",
            julialauncher_path.display()
        );
        match std::fs::remove_file(&julialauncher_path) {
            Ok(_) => eprintln!(" Success."),
            Err(e) => eprintln!(" Failed: {e}."),
        };

        eprint!("Deleting juliaup binary {}.", juliaup_path.display());
        match std::fs::remove_file(&juliaup_path) {
            Ok(_) => eprintln!(" Success."),
            Err(e) => eprintln!(" Failed: {e}."),
        };

        // Installs from before the GUI shipped do not have it.
        if juliaupgui_path.exists() {
            eprint!("Deleting juliaupgui binary {}.", juliaupgui_path.display());
            match std::fs::remove_file(&juliaupgui_path) {
                Ok(_) => eprintln!(" Success."),
                Err(e) => eprintln!(" Failed: {e}."),
            };
        }

        if juliaup_binfolder_path
            .read_dir()
            .with_context(|| {
                format!(
                    "Failed to read Juliaup bin directory `{}`.",
                    juliaup_binfolder_path.display()
                )
            })?
            .next()
            .is_none()
        {
            eprint!(
                "Deleting the Juliaup bin folder {}.",
                juliaup_binfolder_path.display()
            );
            match std::fs::remove_dir(&juliaup_binfolder_path) {
                Ok(_) => {
                    eprintln!(" Success.");

                    eprint!(
                        "Deleting the Juliaup configuration file {}.",
                        juliaup_config_path.display()
                    );
                    match std::fs::remove_file(&juliaup_config_path) {
                        Ok(_) => eprintln!(" Success."),
                        Err(e) => eprintln!(" Failed: {e}."),
                    };

                    if juliaupselfhome
                        .read_dir()
                        .with_context(|| {
                            format!(
                                "Failed to read Juliaup folder `{}`.",
                                juliaupselfhome.display()
                            )
                        })?
                        .next()
                        .is_none()
                    {
                        eprint!("Deleting the Juliaup folder {}.", juliaupselfhome.display());
                        match std::fs::remove_dir(juliaupselfhome) {
                            Ok(_) => eprintln!(" Success."),
                            Err(e) => {
                                eprintln!(
                                    " Failed: {e}, skipping removal of the entire Juliaup folder."
                                )
                            }
                        };
                    } else {
                        eprintln!(
                            "The Juliaup folder {} is not empty, skipping removal of the entire Juliaup folder.",
                            juliaupselfhome.display()
                        );
                    }
                }
                Err(e) => {
                    eprintln!(" Failed: {e}, skipping removal of the entire Juliaup folder.")
                }
            };
        } else {
            eprintln!(
                "The Juliaup bin folder {} is not empty, skipping removal of the entire Juliaup folder.",
                juliaup_binfolder_path.display()
            );
        }
    }

    Ok(())
}

#[cfg(not(feature = "selfupdate"))]
use anyhow::Result;

#[cfg(not(feature = "selfupdate"))]
pub fn run_command_selfuninstall_unavailable() -> Result<()> {
    eprintln!(
        "Self uninstall command is unavailable in this variant of Juliaup.
This software was built with the intention of distributing it
through a package manager other than cargo or upstream."
    );
    Ok(())
}

#[cfg(all(test, unix, feature = "selfupdate"))]
mod tests {
    use super::*;
    use crate::global_paths::GlobalPaths;

    // The Juliaup home folder is a symlink to the installation, as with
    // `~/.julia/juliaup -> ~/.juliaup`, and `exe` is a path through it.
    // Uninstalling deletes that symlink first, and must still find the
    // binaries afterwards.
    #[test]
    fn deletes_binaries_when_home_folder_links_to_install() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join(".juliaup");
        let bin = install.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("juliaup"), "").unwrap();
        std::fs::write(bin.join("julialauncher"), "").unwrap();
        std::os::unix::fs::symlink("julialauncher", bin.join("julia")).unwrap();
        std::fs::write(install.join("juliaupself.json"), "{}").unwrap();

        std::fs::create_dir_all(root.path().join(".julia")).unwrap();
        let juliauphome = root.path().join(".julia").join("juliaup");
        std::os::unix::fs::symlink(&install, &juliauphome).unwrap();
        let exe = juliauphome.join("bin").join("juliaup");

        let paths = GlobalPaths {
            juliauphome: juliauphome.clone(),
            juliaupconfig: juliauphome.join("juliaup.json"),
            lockfile: juliauphome.join(".juliaup-lock"),
            versiondb: juliauphome.join("versiondb.json"),
            nightliesdb: juliauphome.join("nightlies.json"),
            juliaupselfhome: crate::global_paths::find_juliaupselfhome(
                &exe,
                &crate::utils::resolve_symlinks(&exe),
            ),
            juliaupselfexecfolder: dunce::canonicalize(&bin).unwrap(),
        };

        delete_installation(&paths).unwrap();

        assert!(!bin.exists(), "the bin folder was left behind");
        assert!(!install.join("juliaupself.json").exists());
    }
}

use crate::get_juliaup_target;
use anyhow::{anyhow, bail, Context, Result};
#[cfg(feature = "selfupdate")]
use std::path::Path;
use std::path::PathBuf;
pub struct GlobalPaths {
    pub juliauphome: PathBuf,
    pub juliaupconfig: PathBuf,
    pub lockfile: PathBuf,
    pub versiondb: PathBuf,
    /// The cached nightly catalog, see `nightlies_db`.
    pub nightliesdb: PathBuf,
    /// The Juliaup installation with symlinks resolved, see
    /// `find_juliaupselfhome`, or why none could be identified.
    #[cfg(feature = "selfupdate")]
    pub juliaupselfhome: std::result::Result<PathBuf, String>,
    /// The folder of the running binary, with symlinks resolved. Sibling
    /// binaries are looked up here.
    pub juliaupselfexecfolder: PathBuf,
}

impl GlobalPaths {
    /// The `juliaup` binary. It sits next to `julialauncher`, so this also
    /// holds when the launcher called `get_paths()`. Derived on each call
    /// because the installer reassigns `juliaupselfexecfolder`.
    pub fn juliaupselfexec(&self) -> PathBuf {
        self.juliaupselfexecfolder
            .join(format!("juliaup{}", std::env::consts::EXE_SUFFIX))
    }

    #[cfg(feature = "selfupdate")]
    fn established_juliaupselfhome(&self) -> Result<&Path> {
        self.juliaupselfhome.as_deref().map_err(|e| anyhow!("{e}"))
    }

    /// The self configuration file of the installation.
    #[cfg(feature = "selfupdate")]
    pub fn juliaupselfconfig(&self) -> Result<PathBuf> {
        Ok(self.established_juliaupselfhome()?.join("juliaupself.json"))
    }

    /// The `bin` folder of the installation. Self-update replaces it
    /// wholesale and self-uninstall empties it, so they use this rather than
    /// `juliaupselfexecfolder`, which lies elsewhere when `bin/juliaup` is a
    /// symlink into another folder.
    #[cfg(feature = "selfupdate")]
    pub fn juliaupselfbin(&self) -> Result<PathBuf> {
        Ok(self.established_juliaupselfhome()?.join("bin"))
    }

    /// The folder that holds `julia`: the installation's `bin` folder in
    /// self-managed builds, else the folder of the running binary.
    pub fn juliabinfolder(&self) -> Result<PathBuf> {
        #[cfg(feature = "selfupdate")]
        let folder = self.juliaupselfbin()?;
        #[cfg(not(feature = "selfupdate"))]
        let folder = self.juliaupselfexecfolder.clone();
        Ok(folder)
    }
}

/// Identify the installation that the running executable belongs to, as a
/// folder holding `juliaupself.json` and a `bin` folder whose entry of the
/// executable's name resolves to the running executable; the installer
/// creates both. A `bin` that is a symlink disqualifies the folder, because
/// the installer never creates one and it leads to a folder Juliaup does not
/// own. The candidates are the grandparents of `exe`, the path
/// `current_exe()` reports, and of `resolved_exe`, because macOS reports the
/// path the binary was started by, whereas Linux resolves symlinks. The
/// result has symlinks resolved, so that it stays valid when uninstalling
/// deletes a symlink leading to it. Two qualifying folders are ambiguous, so
/// neither is used.
#[cfg(feature = "selfupdate")]
pub(crate) fn find_juliaupselfhome(
    exe: &Path,
    resolved_exe: &Path,
) -> std::result::Result<PathBuf, String> {
    use crate::utils::resolve_symlinks;

    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let mut checked: Vec<&Path> = Vec::new();
    let mut found: Vec<PathBuf> = Vec::new();

    for path in [exe, resolved_exe] {
        let Some(home) = path.parent().and_then(Path::parent) else {
            continue;
        };
        let Some(path_name) = path.file_name() else {
            continue;
        };
        checked.push(home);

        let bin = home.join("bin");
        let qualifies = bin.symlink_metadata().is_ok_and(|bin| bin.is_dir())
            && home.join("juliaupself.json").is_file()
            && resolve_symlinks(&bin.join(path_name)) == resolved_exe;
        let home = resolve_symlinks(home);
        if qualifies && !found.contains(&home) {
            found.push(home);
        }
    }

    match found.as_slice() {
        [home] => Ok(home.clone()),
        [] => Err(format!(
            "Could not identify the Juliaup installation of `{}`. Juliaup changes an \
             installation only if it holds `juliaupself.json` and a `bin` folder, not a \
             symlink, whose `{name}` is this executable; checked {}. If `bin/{name}` in \
             your installation is a symlink to a binary elsewhere, replace the symlink \
             with that binary.",
            exe.display(),
            checked
                .iter()
                .map(|home| format!("`{}`", home.display()))
                .collect::<Vec<_>>()
                .join(" and "),
        )),
        [first, second, ..] => Err(format!(
            "Could not identify the Juliaup installation of `{}`: both `{}` and `{}` hold \
             `juliaupself.json` and a `bin/{name}` that is this executable. Remove the \
             installation you no longer use.",
            exe.display(),
            first.display(),
            second.display(),
        )),
    }
}

fn get_juliaup_home_path() -> Result<PathBuf> {
    match std::env::var("JULIAUP_DEPOT_PATH") {
        Ok(val) => {
            let val = val.trim();

            if val.is_empty() {
                get_default_juliaup_home_path()
            } else {
                let path = PathBuf::from(val);

                if !path.is_absolute() {
                    Err(anyhow!("The current value of '{}' for the environment variable JULIAUP_DEPOT_PATH is not an absolute path.", val))
                } else {
                    Ok(PathBuf::from(val).join("juliaup"))
                }
            }
        }
        Err(_) => get_default_juliaup_home_path(),
    }
}

/// Return ~/.julia/juliaup, if such a directory can be found
fn get_default_juliaup_home_path() -> Result<PathBuf> {
    let path = dirs::home_dir()
        .ok_or_else(|| anyhow!("Could not determine the path of the user home directory."))?
        .join(".julia")
        .join("juliaup");

    if !path.is_absolute() {
        bail!(
            "The system returned an invalid home directory path `{}`.",
            path.display()
        );
    };
    Ok(path)
}

pub fn get_paths() -> Result<GlobalPaths> {
    let juliauphome = get_juliaup_home_path()?;

    let my_own_path = std::env::current_exe()
        .with_context(|| "Could not determine the path of the running exe.")?;

    // Resolve symlinks so that a `julia` symlink in another folder still
    // finds `juliaup` next to the real `julialauncher`.
    let canonicalized = crate::utils::resolve_symlinks(&my_own_path);

    let juliaupselfexecfolder = canonicalized
        .parent()
        .ok_or_else(|| anyhow!("Could not determine parent."))?
        .to_path_buf();

    let juliaupconfig = juliauphome.join("juliaup.json");

    let versiondb = juliauphome.join(format!("versiondb-{}.json", get_juliaup_target()));

    let nightliesdb = juliauphome.join("nightlies-cache.json");

    let lockfile = juliauphome.join(".juliaup-lock");

    #[cfg(feature = "selfupdate")]
    let juliaupselfhome = find_juliaupselfhome(&my_own_path, &canonicalized);

    Ok(GlobalPaths {
        juliauphome,
        juliaupconfig,
        lockfile,
        versiondb,
        nightliesdb,
        #[cfg(feature = "selfupdate")]
        juliaupselfhome,
        juliaupselfexecfolder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mimic the installer: it runs from a temporary directory, then points
    // `juliaupselfexecfolder` at the install location before configuring the
    // background self-update, which schedules `juliaupselfexec`.
    #[test]
    fn juliaupselfexec_follows_juliaupselfexecfolder() {
        let mut paths = get_paths().unwrap();
        let install_bin = std::env::temp_dir().join("juliaup-install").join("bin");

        paths.juliaupselfexecfolder = install_bin.clone();

        assert_eq!(
            paths.juliaupselfexec(),
            install_bin.join(format!("juliaup{}", std::env::consts::EXE_SUFFIX))
        );
    }

    #[cfg(all(unix, feature = "selfupdate"))]
    mod installation {
        use crate::global_paths::find_juliaupselfhome;
        use crate::utils::resolve_symlinks;
        use std::os::unix::fs::symlink;
        use std::path::{Path, PathBuf};

        // Lay out an installation as the installer does; the binary's content
        // does not matter.
        fn installation(dir: &Path) -> PathBuf {
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::write(dir.join("juliaupself.json"), "{}").unwrap();
            let exe = dir.join("bin").join("juliaup");
            std::fs::write(&exe, "").unwrap();
            exe
        }

        // Linux's `current_exe()` reports the resolved path.
        fn find_linux(exe: &Path) -> Result<PathBuf, String> {
            let resolved = resolve_symlinks(exe);
            find_juliaupselfhome(&resolved, &resolved)
        }

        // macOS's `current_exe()` reports the path the binary was started by.
        fn find_macos(exe: &Path) -> Result<PathBuf, String> {
            find_juliaupselfhome(exe, &resolve_symlinks(exe))
        }

        #[test]
        fn installer_layout() {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join(".juliaup");
            let exe = installation(&install);

            assert_eq!(find_macos(&exe).unwrap(), resolve_symlinks(&install));
            assert_eq!(find_linux(&exe).unwrap(), resolve_symlinks(&install));
        }

        // `bin/juliaup` links to `../tools/juliaup` inside the installation.
        #[test]
        fn binary_in_sibling_folder() {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join("install");
            installation(&install);
            std::fs::create_dir_all(install.join("tools")).unwrap();
            std::fs::rename(install.join("bin/juliaup"), install.join("tools/juliaup")).unwrap();
            symlink("../tools/juliaup", install.join("bin/juliaup")).unwrap();

            let exe = install.join("bin/juliaup");
            assert_eq!(find_macos(&exe).unwrap(), resolve_symlinks(&install));
            assert_eq!(find_linux(&exe).unwrap(), resolve_symlinks(&install));
        }

        // `install/bin/juliaup` links into `other/tools`, whose parent holds
        // `juliaupself.json` and a different `bin/juliaup`.
        #[test]
        fn binary_in_other_installation() {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join("install");
            let other = root.path().join("other");
            installation(&install);
            installation(&other);
            std::fs::create_dir_all(other.join("tools")).unwrap();
            std::fs::write(other.join("tools/juliaup"), "").unwrap();
            std::fs::remove_file(install.join("bin/juliaup")).unwrap();
            symlink("../../other/tools/juliaup", install.join("bin/juliaup")).unwrap();

            let exe = install.join("bin/juliaup");
            assert_eq!(find_macos(&exe).unwrap(), resolve_symlinks(&install));
            assert!(find_linux(&exe).is_err());
        }

        // A symlinked home or installation folder still identifies the
        // installation.
        #[test]
        fn symlinked_home_and_installation_folder() {
            let root = tempfile::tempdir().unwrap();
            let real = root.path().join("real/.juliaup");
            installation(&real);
            symlink(root.path().join("real"), root.path().join("home")).unwrap();
            symlink(&real, root.path().join("link")).unwrap();

            for install in [root.path().join("home/.juliaup"), root.path().join("link")] {
                let exe = install.join("bin/juliaup");
                assert_eq!(find_macos(&exe).unwrap(), resolve_symlinks(&real));
            }
        }

        // `bin` links to a folder that the installer did not create.
        #[test]
        fn symlinked_bin_folder() {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join(".juliaup");
            installation(&install);
            std::fs::rename(install.join("bin"), root.path().join("bin")).unwrap();
            symlink(root.path().join("bin"), install.join("bin")).unwrap();

            let exe = install.join("bin/juliaup");
            assert!(find_macos(&exe).is_err());
            assert!(find_linux(&exe).is_err());
        }

        // `a/bin/juliaup` links to `b/bin/juliaup`, so both qualify.
        #[test]
        fn two_installations() {
            let root = tempfile::tempdir().unwrap();
            let a = root.path().join("a");
            installation(&a);
            installation(&root.path().join("b"));
            std::fs::remove_file(a.join("bin/juliaup")).unwrap();
            symlink("../../b/bin/juliaup", a.join("bin/juliaup")).unwrap();

            let error = find_macos(&a.join("bin/juliaup")).unwrap_err();
            assert!(error.contains("both"), "{error}");
        }

        #[test]
        fn missing_self_config() {
            let root = tempfile::tempdir().unwrap();
            let install = root.path().join(".juliaup");
            let exe = installation(&install);
            std::fs::remove_file(install.join("juliaupself.json")).unwrap();

            let error = find_macos(&exe).unwrap_err();
            assert!(error.contains("juliaupself.json"), "{error}");
        }
    }
}

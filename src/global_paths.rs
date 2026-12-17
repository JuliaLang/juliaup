use crate::get_juliaup_target;
use anyhow::{anyhow, bail, Context, Result};
use std::path::PathBuf;
pub struct GlobalPaths {
    pub juliauphome: PathBuf,
    pub juliaupconfig: PathBuf,
    pub lockfile: PathBuf,
    pub versiondb: PathBuf,
    /// The cached nightly catalog, see `nightlies_db`.
    pub nightliesdb: PathBuf,
    #[cfg(feature = "selfupdate")]
    pub juliaupselfconfig: PathBuf,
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
    let canonicalized = dunce::canonicalize(&my_own_path).unwrap_or(my_own_path);

    let juliaupselfexecfolder = canonicalized
        .parent()
        .ok_or_else(|| anyhow!("Could not determine parent."))?
        .to_path_buf();

    let juliaupconfig = juliauphome.join("juliaup.json");

    let versiondb = juliauphome.join(format!("versiondb-{}.json", get_juliaup_target()));

    let nightliesdb = juliauphome.join("nightlies-cache.json");

    let lockfile = juliauphome.join(".juliaup-lock");

    #[cfg(feature = "selfupdate")]
    let juliaupselfconfig = juliaupselfexecfolder
        .parent()
        .ok_or_else(|| anyhow!("Failed to get parent path of own executable folder."))?
        .join("juliaupself.json");

    Ok(GlobalPaths {
        juliauphome,
        juliaupconfig,
        lockfile,
        versiondb,
        nightliesdb,
        #[cfg(feature = "selfupdate")]
        juliaupselfconfig,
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
}

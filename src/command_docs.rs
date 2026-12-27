use crate::config_file::{load_config_db, JuliaupConfigChannel};
use crate::global_paths::GlobalPaths;
use crate::utils::resolve_julia_binary_path;
use anyhow::{Context, Result};
use opener::open_browser;
use std::path::Path;

pub fn run_command_docs(paths: &GlobalPaths, channel: Option<String>) -> Result<()> {
    let config = load_config_db(paths, None).context("Couldn't open julia config file")?;
    let selected_channel_name = channel
        .as_deref()
        .or(config.data.default.as_deref())
        .context("No Julia channel specified and no default configured")?;
    let selected_channel = config
        .data
        .installed_channels
        .get(selected_channel_name)
        .with_context(|| format!("Julia channel '{selected_channel_name}' is not installed"))?;

    let binary_path = match selected_channel {
        JuliaupConfigChannel::SystemChannel { version } => {
            let version_installed = config
                .data
                .installed_versions
                .get(version)
                .context("Julia version is not installed")?;
            resolve_julia_binary_path(&paths.juliauphome.join(&version_installed.path))?
        }
        _ => anyhow::bail!(
            "Cannot open local documentation for channel '{selected_channel_name}'. \
             Support for nightly builds, pull request builds, linked Julia installations, \
             and channel aliases is planned to the future"
        ),
    };
    let install_dir = binary_path
        .parent()
        .and_then(Path::parent)
        .with_context(|| {
            format!("Could not locate the Julia installation for '{selected_channel_name}'")
        })?;
    let docs_path = install_dir.join("share/doc/julia/html/en/index.html");
    if !docs_path.is_file() {
        anyhow::bail!(
            "Local Julia documentation not found at {}",
            docs_path.display()
        );
    }
    open_browser(&docs_path).with_context(|| {
        format!(
            "Couldn't open the documentation automatically, try to open
    manually in {:?}",
            docs_path
        )
    })
}

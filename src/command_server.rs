use crate::config_file::{load_config_db, load_mut_config_db, save_config_db, JuliaupConfigServer};
use crate::global_paths::GlobalPaths;
use crate::servers::{parse_server_url, refresh_server_versiondb, server_cache_dir};
use crate::utils::{get_juliaserver_base_url, print_juliaup_style, JuliaupMessageType};
use anyhow::{bail, Context, Result};
use url::Url;

fn find_server(servers: &[JuliaupConfigServer], url: &Url) -> Option<usize> {
    servers
        .iter()
        .position(|server| parse_server_url(&server.url).ok().as_ref() == Some(url))
}

pub fn run_command_server_list(paths: &GlobalPaths) -> Result<()> {
    let config_file = load_config_db(paths, None)
        .with_context(|| "`server list` command failed to load configuration data.")?;

    println!("{} (primary)", get_juliaserver_base_url()?);
    for server in &config_file.data.servers {
        println!("{}", server.url);
    }
    Ok(())
}

pub fn run_command_server_add(url: &str, paths: &GlobalPaths) -> Result<()> {
    let url = parse_server_url(url)?;
    if url == get_juliaserver_base_url()? {
        bail!("`{url}` is already the primary server.");
    }

    // Fetch with no lock held. This is where an unreachable or non-juliaup
    // server is rejected, before it is added.
    print_juliaup_style(
        "Checking",
        &format!("the version database at {url}"),
        JuliaupMessageType::Progress,
    );
    let version = refresh_server_versiondb(paths, &url)
        .with_context(|| format!("`{url}` does not serve a usable juliaup version database."))?;

    let mut config_file = load_mut_config_db(paths)
        .with_context(|| "`server add` command failed to load configuration data.")?;
    let added = find_server(&config_file.data.servers, &url).is_none();
    if added {
        config_file.data.servers.push(JuliaupConfigServer {
            url: url.to_string(),
        });
        save_config_db(&mut config_file, paths)
            .with_context(|| "Failed to save configuration file.")?;
    }

    print_juliaup_style(
        if added { "Added" } else { "Refreshed" },
        &format!("server {url} (version database {version})."),
        JuliaupMessageType::Success,
    );
    Ok(())
}

pub fn run_command_server_remove(url: &str, paths: &GlobalPaths) -> Result<()> {
    let url = parse_server_url(url)?;
    let mut config_file = load_mut_config_db(paths)
        .with_context(|| "`server remove` command failed to load configuration data.")?;

    let Some(index) = find_server(&config_file.data.servers, &url) else {
        bail!("No server at `{url}` is added; see `juliaup server list`.");
    };
    config_file.data.servers.remove(index);
    save_config_db(&mut config_file, paths)
        .with_context(|| "Failed to save configuration file.")?;
    let _ = std::fs::remove_dir_all(server_cache_dir(paths, &url));

    print_juliaup_style(
        "Removed",
        &format!("server {url}. Channels installed from it stay installed."),
        JuliaupMessageType::Success,
    );
    Ok(())
}

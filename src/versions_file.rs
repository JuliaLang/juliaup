use std::{fs::File, io::BufReader};

// use std::fs::File;
// use std::io::BufReader;
// use crate::utils::get_juliaup_home_path;
use crate::config_file::{load_config_servers, JuliaupConfigServer};
use crate::servers::merge_server_dbs;
use crate::{
    get_bundled_dbversion, global_paths::GlobalPaths, jsonstructs_versionsdb::JuliaupVersionDB,
};
use anyhow::{Context, Result};
use semver::Version;

fn load_vendored_db() -> Result<JuliaupVersionDB> {
    let vendored_db = include_str!(concat!(env!("OUT_DIR"), "/versionsdb.json"));

    let db: JuliaupVersionDB = serde_json::from_str(vendored_db)
        .with_context(|| "Failed to parse vendored version db.")?;

    Ok(db)
}

/// The database channels are resolved against: the primary server's, with the
/// channels of servers added with `juliaup server add` merged in.
pub fn load_versions_db(paths: &GlobalPaths) -> Result<JuliaupVersionDB> {
    load_versions_db_with_servers(paths, &load_config_servers(paths))
}

/// [`load_versions_db`] with the added servers taken from an already loaded
/// configuration.
pub fn load_versions_db_with_servers(
    paths: &GlobalPaths,
    servers: &[JuliaupConfigServer],
) -> Result<JuliaupVersionDB> {
    Ok(merge_server_dbs(
        paths,
        servers,
        load_primary_versions_db(paths)?,
    ))
}

/// The database of the primary server alone: the cached one if it is at
/// least as new as the bundled one, else the bundled one.
fn load_primary_versions_db(paths: &GlobalPaths) -> Result<JuliaupVersionDB> {
    let file = File::open(&paths.versiondb);

    let local_version_db = match file {
        Ok(file) => {
            let reader = BufReader::new(&file);

            serde_json::from_reader::<BufReader<&std::fs::File>, JuliaupVersionDB>(reader).ok()
        }
        Err(_) => None,
    };

    let db = match local_version_db {
        Some(local_version_db) => {
            if let Ok(version) = Version::parse(&local_version_db.version) {
                if version >= get_bundled_dbversion().unwrap() {
                    local_version_db
                } else {
                    load_vendored_db().with_context(|| "Failed to load vendored version db.")?
                }
            } else {
                load_vendored_db().with_context(|| "Failed to load vendored version db.")?
            }
        }
        None => load_vendored_db().with_context(|| "Failed to load vendored version db.")?,
    };

    Ok(db)
}

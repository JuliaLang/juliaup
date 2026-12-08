//! Resolution of channels against servers added with `juliaup server add`.
//!
//! The primary server (`JULIAUP_SERVER`, or the official one) keeps its cache
//! at `paths.versiondb` exactly as before. Every added server gets a raw cache
//! of its own database under `paths.serversdir`, and [`merge_server_dbs`]
//! adds the channels it defines that the primary, or an earlier added server,
//! does not. Entries from added servers carry absolute `UrlPath`s, which
//! `Url::join` passes through unchanged, so the download step does not need to
//! know where a version came from.

use crate::channel_name::ChannelName;
use crate::config_file::JuliaupConfigServer;
use crate::get_juliaup_target;
use crate::global_paths::GlobalPaths;
use crate::jsonstructs_versionsdb::{JuliaupVersionDB, JuliaupVersionDBVersion};
use crate::operations::{download_juliaup_version, download_versiondb};
use crate::utils::{is_loopback_http, parse_versionstring, retry_rename};
use anyhow::{anyhow, bail, Context, Result};
use semver::Version;
use std::collections::HashMap;
use std::path::PathBuf;
use url::Url;

/// Parses the base URL of an added server: HTTPS unless on localhost, without
/// credentials, a query or a fragment, and with a path ending in a slash so
/// that relative paths join under it.
pub fn parse_server_url(value: &str) -> Result<Url> {
    let mut url =
        Url::parse(value).with_context(|| format!("`{value}` is not a valid server URL."))?;
    if url.scheme() != "https" && !is_loopback_http(&url) {
        bail!("The server URL `{value}` must use HTTPS.");
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("The server URL `{value}` may not contain credentials, a query or a fragment.");
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// The cache directory of a server: its host, for readability, and a hash of
/// its full URL, so that distinct URLs get distinct directories on
/// case-insensitive filesystems too.
pub fn server_cache_dir(paths: &GlobalPaths, url: &Url) -> PathBuf {
    let host: String = url
        .host_str()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    paths
        .serversdir
        .join(format!("{host}-{:016x}", fnv1a64(url.as_str().as_bytes())))
}

/// FNV-1a: a small hash that stays the same across Rust and juliaup versions,
/// which `std`'s hashers do not promise.
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

fn server_versiondb_path(paths: &GlobalPaths, url: &Url) -> PathBuf {
    server_cache_dir(paths, url).join(format!("versiondb-{}.json", get_juliaup_target()))
}

/// The cached database of the server at `url`, or `None` if there is none or
/// it fails [`validate_server_db`].
pub fn load_server_versiondb(paths: &GlobalPaths, url: &Url) -> Option<JuliaupVersionDB> {
    let path = server_versiondb_path(paths, url);
    let file = std::fs::File::open(&path).ok()?;
    let db = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
    match validate_server_db(&db, url) {
        Ok(()) => Some(db),
        Err(err) => {
            log::debug!("Ignoring the cached database `{}`: {err}", path.display());
            None
        }
    }
}

/// Checks a database from an added server against what juliaup relies on:
/// version keys are lowercase Julia versions with the build metadata juliaup
/// parses (they also name the `julia-<key>` directory), downloads use HTTPS
/// unless on localhost, and channels are database channels that point at a
/// version of the same database.
fn validate_server_db(db: &JuliaupVersionDB, url: &Url) -> Result<()> {
    for (key, version) in &db.available_versions {
        if Version::parse(key).is_err()
            || parse_versionstring(key).is_err()
            || *key != key.to_ascii_lowercase()
        {
            bail!("`{key}` is not a valid version key.");
        }
        let download = url
            .join(&version.url_path)
            .with_context(|| format!("The download of `{key}` is not a valid URL."))?;
        if download.scheme() != "https" && !is_loopback_http(&download) {
            bail!("The download of `{key}` does not use HTTPS.");
        }
    }
    for (name, channel) in &db.available_channels {
        let valid_name = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+~-".contains(c))
            && ChannelName::parse(name).is_ok_and(|parsed| !parsed.is_direct_download());
        if !valid_name {
            bail!("`{name}` is not a valid channel name.");
        }
        if !db.available_versions.contains_key(&channel.version) {
            bail!(
                "Channel `{name}` points at `{}`, which the database does not define.",
                channel.version
            );
        }
    }
    Ok(())
}

/// Refreshes the cached database of the server at `url`: reads the server's
/// version pointer and downloads its database when that is newer than the
/// cache. Returns the version of the database now cached. The bundled
/// database is not involved, since it comes from the primary.
pub fn refresh_server_versiondb(paths: &GlobalPaths, url: &Url) -> Result<Version> {
    let pointer_url = url.join("juliaup/RELEASECHANNELDBVERSION")?;
    let online = download_juliaup_version(pointer_url.as_ref())
        .with_context(|| format!("Failed to read the version database version from `{url}`."))?;

    let cache_path = server_versiondb_path(paths, url);
    let cached = || {
        load_server_versiondb(paths, url)
            .and_then(|db| Version::parse(&db.version).ok())
            .filter(|cached| online <= *cached)
    };
    if let Some(cached) = cached() {
        return Ok(cached);
    }

    let db_url = url.join(&format!(
        "juliaup/versiondb/versiondb-{online}-{}.json",
        get_juliaup_target()
    ))?;
    std::fs::create_dir_all(&paths.serversdir)
        .with_context(|| format!("Failed to create `{}`.", paths.serversdir.display()))?;
    let temp = tempfile::NamedTempFile::new_in(&paths.serversdir)?.into_temp_path();
    download_versiondb(db_url.as_ref(), &temp)
        .with_context(|| format!("Failed to download the version database from `{db_url}`."))?;

    let downloaded: JuliaupVersionDB = std::fs::File::open(&temp)
        .ok()
        .and_then(|file| serde_json::from_reader(std::io::BufReader::new(file)).ok())
        .ok_or_else(|| anyhow!("`{db_url}` is not a juliaup version database."))?;
    validate_server_db(&downloaded, url)
        .with_context(|| format!("`{db_url}` is not a usable version database."))?;
    if Version::parse(&downloaded.version).ok().as_ref() != Some(&online) {
        bail!(
            "`{db_url}` declares version `{}`, but the server's pointer says `{online}`.",
            downloaded.version
        );
    }

    // Another process may have cached a newer database meanwhile.
    if let Some(cached) = cached() {
        return Ok(cached);
    }
    std::fs::create_dir_all(server_cache_dir(paths, url))?;
    retry_rename(&temp, &cache_path)?;
    Ok(online)
}

/// Adds the cached databases of `servers`, in order, to the primary database:
/// a channel or version key already defined wins. A channel of an added
/// server is taken only together with that server's own download of its
/// version, since a version key names a single installation.
pub fn merge_server_dbs(
    paths: &GlobalPaths,
    servers: &[JuliaupConfigServer],
    mut merged: JuliaupVersionDB,
) -> JuliaupVersionDB {
    for server in servers {
        let Ok(url) = parse_server_url(&server.url) else {
            log::debug!("Ignoring the added server `{}`.", server.url);
            continue;
        };
        let Some(db) = load_server_versiondb(paths, &url) else {
            continue;
        };
        let own: HashMap<String, String> = db
            .available_versions
            .into_iter()
            .filter_map(|(key, version)| Some((key, url.join(&version.url_path).ok()?.into())))
            .collect();
        for (key, url_path) in &own {
            merged
                .available_versions
                .entry(key.clone())
                .or_insert_with(|| JuliaupVersionDBVersion {
                    url_path: url_path.clone(),
                });
        }
        for (name, channel) in db.available_channels {
            let resolved = merged.available_versions.get(&channel.version);
            if resolved.map(|version| &version.url_path) == own.get(&channel.version) {
                merged.available_channels.entry(name).or_insert(channel);
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonstructs_versionsdb::JuliaupVersionDBChannel;

    fn db(versions: &[(&str, &str)], channels: &[(&str, &str)]) -> JuliaupVersionDB {
        JuliaupVersionDB {
            version: "1.0.0".to_string(),
            available_versions: versions
                .iter()
                .map(|(k, p)| {
                    let version = JuliaupVersionDBVersion {
                        url_path: p.to_string(),
                    };
                    (k.to_string(), version)
                })
                .collect(),
            available_channels: channels
                .iter()
                .map(|(c, v)| {
                    let channel = JuliaupVersionDBChannel {
                        version: v.to_string(),
                    };
                    (c.to_string(), channel)
                })
                .collect(),
        }
    }

    fn cache(paths: &GlobalPaths, url: &Url, db: &JuliaupVersionDB) {
        let path = server_versiondb_path(paths, url);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(db).unwrap()).unwrap();
    }

    #[test]
    fn merge_keeps_the_primary_and_adds_server_channels() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        let primary = db(
            &[("1.12.6+0.x64.linux.gnu", "bin/julia-1.12.6.tar.gz")],
            &[("release", "1.12.6+0.x64.linux.gnu")],
        );
        let url = Url::parse("https://mirror.example.org/julia/").unwrap();
        cache(
            &paths,
            &url,
            &db(
                &[
                    ("1.12.6+0.x64.linux.gnu", "bin/other-1.12.6.tar.gz"),
                    ("1.12.7+custom.x64.linux.gnu", "dist/custom.tar.gz"),
                ],
                &[
                    ("release", "1.12.7+custom.x64.linux.gnu"),
                    ("custom-1.0", "1.12.7+custom.x64.linux.gnu"),
                    ("custom-lts", "1.12.6+0.x64.linux.gnu"),
                ],
            ),
        );
        let servers = [JuliaupConfigServer {
            url: url.to_string(),
        }];

        let merged = merge_server_dbs(&paths, &servers, primary);

        let channel = |name: &str| merged.available_channels.get(name).map(|c| &c.version);
        assert_eq!(channel("release").unwrap(), "1.12.6+0.x64.linux.gnu");
        assert_eq!(
            channel("custom-1.0").unwrap(),
            "1.12.7+custom.x64.linux.gnu"
        );
        assert_eq!(
            channel("custom-lts"),
            None,
            "a channel whose version key the primary defines differently is not taken"
        );
        let url_path = |key: &str| &merged.available_versions[key].url_path;
        assert_eq!(
            url_path("1.12.6+0.x64.linux.gnu"),
            "bin/julia-1.12.6.tar.gz"
        );
        assert_eq!(
            url_path("1.12.7+custom.x64.linux.gnu"),
            "https://mirror.example.org/julia/dist/custom.tar.gz"
        );
        // What the download step does with an absolute UrlPath.
        let primary_url = Url::parse("https://julialang-s3.julialang.org/").unwrap();
        assert_eq!(
            primary_url
                .join(url_path("1.12.7+custom.x64.linux.gnu"))
                .unwrap()
                .as_str(),
            "https://mirror.example.org/julia/dist/custom.tar.gz"
        );
    }

    #[test]
    fn cache_dirs_are_filesystem_safe_and_distinct() {
        let paths = test_paths(std::path::Path::new("depot"));
        let id = |s: &str| {
            let dir = server_cache_dir(&paths, &Url::parse(s).unwrap());
            dir.file_name().unwrap().to_string_lossy().into_owned()
        };
        assert!(id("https://mirror.example.org/julia/").starts_with("mirror.example.org-"));
        let distinct = [
            "https://mirror.example.org/julia/",
            "https://mirror.example.org/other/",
            "https://mirror.example.org:8443/",
            "https://mirror.example.org/8443/",
            "https://mirror.example.org/A/",
            "https://mirror.example.org/a/",
            "https://h.example/a_b/",
            "https://h.example/a/b/",
        ];
        let ids: std::collections::HashSet<String> = distinct.iter().map(|u| id(u)).collect();
        assert_eq!(ids.len(), distinct.len(), "{ids:?}");
        for id in ids {
            assert!(
                id.chars().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '.' | '-' | '_')),
                "{id}"
            );
        }
    }

    #[test]
    fn server_urls_are_https_without_credentials() {
        let parse = |s: &str| parse_server_url(s).map(|u| u.to_string());
        assert_eq!(
            parse("https://julia.example.com/dist").unwrap(),
            "https://julia.example.com/dist/"
        );
        assert!(parse("http://localhost:8899").is_ok());
        assert!(parse("julia.example.com").is_err());
        assert!(parse("http://julia.example.com").is_err());
        assert!(parse("https://julia.example.com/dist?token=x").is_err());
        assert!(parse("https://julia.example.com/dist#x").is_err());
        assert!(parse("https://user:pw@julia.example.com/").is_err());
    }

    #[test]
    fn validate_rejects_what_juliaup_cannot_install() {
        let url = Url::parse("https://julia.example.com/").unwrap();
        let key = "1.12.7+custom.x64.linux.gnu";
        let ok = db(&[(key, "dist/a.tar.gz")], &[("custom-1.0", key)]);
        assert!(validate_server_db(&ok, &url).is_ok());

        for bad_key in [
            "../../evil",
            "release",
            "1.0.0+a/b.x64.linux.gnu",
            "1.0.0+custom",
            "1.0.0+Custom.x64.linux.gnu",
        ] {
            let bad = db(&[(bad_key, "dist/a.tar.gz")], &[]);
            assert!(validate_server_db(&bad, &url).is_err(), "{bad_key}");
        }
        for bad_path in ["http://julia.example.com/a.tar.gz", "ftp://x/a.tar.gz"] {
            let bad = db(&[(key, bad_path)], &[]);
            assert!(validate_server_db(&bad, &url).is_err(), "{bad_path}");
        }
        for bad_channel in ["nightly", "pr123", "a/b", "x+", ""] {
            let bad = db(&[(key, "dist/a.tar.gz")], &[(bad_channel, key)]);
            assert!(validate_server_db(&bad, &url).is_err(), "{bad_channel}");
        }
        let dangling = db(&[], &[("custom-1.0", key)]);
        assert!(validate_server_db(&dangling, &url).is_err());
    }

    fn test_paths(dir: &std::path::Path) -> GlobalPaths {
        GlobalPaths {
            juliauphome: dir.to_path_buf(),
            juliaupconfig: dir.join("juliaup.json"),
            lockfile: dir.join(".juliaup-lock"),
            versiondb: dir.join("versiondb-test.json"),
            nightliesdb: dir.join("nightlies-test.json"),
            serversdir: dir.join("servers"),
            #[cfg(feature = "selfupdate")]
            juliaupselfhome: dir.to_path_buf(),
            #[cfg(feature = "selfupdate")]
            juliaupselfconfig: dir.join("juliaupself.json"),
            #[cfg(feature = "selfupdate")]
            juliaupselfbin: dir.to_path_buf(),
        }
    }
}

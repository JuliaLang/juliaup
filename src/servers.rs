//! Resolution of channels against several servers.
//!
//! The primary server (`JULIAUP_SERVER`, or the official one) keeps its cache
//! at `paths.versiondb` exactly as before. Every server added with
//! `juliaup server add` gets a raw cache of its own database under
//! `paths.serversdir`, and [`merge_version_dbs`] presents them as one database
//! in which the first server to define a channel or version wins. Entries from
//! added servers carry absolute `UrlPath`s, which `Url::join` passes through
//! unchanged, so nothing downstream needs to know where a version came from.

use crate::config_file::JuliaupConfigServer;
use crate::get_juliaup_target;
use crate::global_paths::GlobalPaths;
use crate::jsonstructs_versionsdb::{JuliaupVersionDB, JuliaupVersionDBVersion};
use crate::operations::{download_juliaup_version, download_versiondb};
use crate::utils::{get_juliaserver_base_url, parse_server_url, retry_rename};
use anyhow::{anyhow, bail, Context, Result};
use semver::Version;
use std::path::{Path, PathBuf};
use url::Url;

/// One server in resolution order.
pub struct ServerEntry {
    pub name: Option<String>,
    pub url: Url,
    /// The primary server: `JULIAUP_SERVER` or the official one.
    pub primary: bool,
}

impl ServerEntry {
    pub fn display_name(&self) -> String {
        match (&self.name, self.primary) {
            (Some(name), _) => name.clone(),
            (None, true) => "primary".to_string(),
            (None, false) => self.url.to_string(),
        }
    }
}

/// The servers channels are resolved against, in order: added servers marked
/// to go first, the primary, then the remaining added servers. An entry whose
/// URL no longer parses is skipped with a warning rather than making every
/// command fail.
pub fn effective_servers(servers: &[JuliaupConfigServer]) -> Result<Vec<ServerEntry>> {
    let primary = ServerEntry {
        name: None,
        url: get_juliaserver_base_url()?,
        primary: true,
    };

    let mut before = Vec::new();
    let mut after = Vec::new();
    for server in servers {
        match parse_server_url(&server.url) {
            Ok(url) => {
                let entry = ServerEntry {
                    name: server.name.clone(),
                    url,
                    primary: false,
                };
                if server.before_primary {
                    before.push(entry);
                } else {
                    after.push(entry);
                }
            }
            Err(err) => eprintln!(
                "Warning: ignoring configured server `{}`: {}",
                server.url, err
            ),
        }
    }

    let mut out = before;
    out.push(primary);
    out.extend(after);
    Ok(out)
}

/// The servers added with `juliaup server add`, read from `juliaup.json`
/// alone. A missing or unreadable configuration means no added servers, so
/// resolving against the primary works whenever it did before.
pub fn configured_servers(paths: &GlobalPaths) -> Vec<JuliaupConfigServer> {
    #[derive(serde::Deserialize)]
    struct ServersOnly {
        #[serde(rename = "Servers", default)]
        servers: Vec<JuliaupConfigServer>,
    }

    let contents = match std::fs::read(&paths.juliaupconfig) {
        Ok(contents) if !contents.is_empty() => contents,
        _ => return Vec::new(),
    };
    match serde_json::from_slice::<ServersOnly>(&contents) {
        Ok(config) => config.servers,
        Err(err) => {
            log::debug!("Not reading added servers from the configuration: {err}");
            Vec::new()
        }
    }
}

/// A filesystem-safe identifier for a server: its host, for readability,
/// and a hash of its full URL, so that distinct URLs get distinct
/// directories on case-insensitive filesystems too.
pub fn server_cache_id(url: &Url) -> String {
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
    format!("{host}-{:016x}", fnv1a64(url.as_str().as_bytes()))
}

/// FNV-1a: a small hash that stays the same across Rust and juliaup versions,
/// which `std`'s hashers do not promise.
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

/// Where the raw database of an added server is cached for this target.
pub fn server_versiondb_path(paths: &GlobalPaths, url: &Url) -> PathBuf {
    paths
        .serversdir
        .join(server_cache_id(url))
        .join(format!("versiondb-{}.json", get_juliaup_target()))
}

/// Reads a cached database, or `None` if there is none, it does not parse,
/// or it fails [`validate_server_db`].
pub fn load_server_versiondb(path: &Path) -> Option<JuliaupVersionDB> {
    let file = std::fs::File::open(path).ok()?;
    let db = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
    match validate_server_db(&db) {
        Ok(()) => Some(db),
        Err(err) => {
            log::debug!("Ignoring the cached database `{}`: {err}", path.display());
            None
        }
    }
}

/// Checks what juliaup relies on in a database from an added server: version
/// keys are Julia versions, which also makes them safe as a directory name
/// component, and every channel points at a version of the same database.
pub fn validate_server_db(db: &JuliaupVersionDB) -> Result<()> {
    for key in db.available_versions.keys() {
        Version::parse(key).map_err(|_| anyhow!("`{key}` is not a valid version key."))?;
    }
    for (name, channel) in &db.available_channels {
        if !db.available_versions.contains_key(&channel.version) {
            bail!(
                "Channel `{name}` points at `{}`, which the database does not define.",
                channel.version
            );
        }
    }
    Ok(())
}

/// What refreshing a server's cache did.
pub enum Refresh {
    /// A newer database was downloaded.
    Downloaded(Version),
    /// The cache was already at the server's version.
    UpToDate(Version),
}

/// Refreshes the cached database of an added server: reads the server's
/// version pointer and downloads its database when that is newer than what
/// is cached. The comparison is with this server's own cache only; the
/// bundled database is not involved, since it comes from the primary.
pub fn refresh_server_versiondb(
    paths: &GlobalPaths,
    url: &Url,
    dbversion_url_path: &str,
) -> Result<Refresh> {
    let pointer_url = url.join(dbversion_url_path).with_context(|| {
        format!("Failed to construct a URL from `{url}` and `{dbversion_url_path}`.")
    })?;
    let online = download_juliaup_version(pointer_url.as_ref())
        .with_context(|| format!("Failed to read the version database version from `{url}`."))?;

    let cache_path = server_versiondb_path(paths, url);
    let cached = load_server_versiondb(&cache_path).and_then(|db| Version::parse(&db.version).ok());
    if let Some(cached) = cached {
        if online <= cached {
            return Ok(Refresh::UpToDate(cached));
        }
    }

    let db_url = url
        .join(&format!(
            "juliaup/versiondb/versiondb-{}-{}.json",
            online,
            get_juliaup_target()
        ))
        .with_context(|| "Failed to construct the version database URL.")?;

    let cache_dir = cache_path
        .parent()
        .ok_or_else(|| anyhow!("Cache path `{}` has no parent.", cache_path.display()))?;
    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("Failed to create `{}`.", cache_dir.display()))?;
    let temp = tempfile::NamedTempFile::new_in(cache_dir)
        .with_context(|| {
            format!(
                "Failed to create a temporary file in `{}`.",
                cache_dir.display()
            )
        })?
        .into_temp_path();
    download_versiondb(db_url.as_ref(), &temp)
        .with_context(|| format!("Failed to download the version database from `{db_url}`."))?;

    let downloaded: JuliaupVersionDB = std::fs::File::open(&temp)
        .ok()
        .and_then(|file| serde_json::from_reader(std::io::BufReader::new(file)).ok())
        .ok_or_else(|| anyhow!("`{db_url}` is not a juliaup version database."))?;
    validate_server_db(&downloaded)
        .with_context(|| format!("`{db_url}` is not a usable version database."))?;
    if Version::parse(&downloaded.version).ok() != Some(online.clone()) {
        bail!(
            "`{db_url}` declares version `{}`, but the server's pointer says `{online}`.",
            downloaded.version
        );
    }

    // Another process may have cached a newer database meanwhile.
    let cached = load_server_versiondb(&cache_path).and_then(|db| Version::parse(&db.version).ok());
    if let Some(cached) = cached {
        if online <= cached {
            return Ok(Refresh::UpToDate(cached));
        }
    }

    retry_rename(&temp, &cache_path)?;
    Ok(Refresh::Downloaded(online))
}

/// The version pointer an added server is asked for. Added servers are asked
/// for the release channel's pointer regardless of the juliaup self-update
/// channel: the distinction concerns juliaup's own builds, not Julia's.
pub const SERVER_DBVERSION_PATH: &str = "juliaup/RELEASECHANNELDBVERSION";

/// Merges databases in resolution order: the first to define a channel or a
/// version wins. Entries from servers given with a base URL get an absolute
/// `UrlPath` against it; the primary is passed without one and keeps its
/// paths relative, so the download step joins them to `JULIAUP_SERVER` as it
/// always has. The merged database carries the primary's version.
pub fn merge_version_dbs(dbs: Vec<(Option<&Url>, JuliaupVersionDB)>) -> JuliaupVersionDB {
    let mut merged = JuliaupVersionDB {
        version: dbs
            .iter()
            .find(|(base, _)| base.is_none())
            .map(|(_, db)| db.version.clone())
            .unwrap_or_default(),
        available_versions: Default::default(),
        available_channels: Default::default(),
    };

    for (base, db) in dbs {
        for (key, version) in db.available_versions {
            merged
                .available_versions
                .entry(key)
                .or_insert_with(|| match base {
                    Some(base) => JuliaupVersionDBVersion {
                        url_path: base
                            .join(&version.url_path)
                            .map(|u| u.to_string())
                            .unwrap_or(version.url_path),
                    },
                    None => version,
                });
        }
        for (name, channel) in db.available_channels {
            merged.available_channels.entry(name).or_insert(channel);
        }
    }
    merged
}

/// Loads the caches of every server in resolution order and merges them
/// around the given primary database.
pub fn merged_versions_db(
    paths: &GlobalPaths,
    servers: &[JuliaupConfigServer],
    primary: JuliaupVersionDB,
) -> Result<JuliaupVersionDB> {
    if servers.is_empty() {
        return Ok(primary);
    }
    let servers = effective_servers(servers)?;
    let mut primary = Some(primary);
    let mut dbs = Vec::with_capacity(servers.len());
    for server in &servers {
        if server.primary {
            dbs.push((None, primary.take().expect("one primary")));
        } else if let Some(db) = load_server_versiondb(&server_versiondb_path(paths, &server.url)) {
            dbs.push((Some(&server.url), db));
        }
    }
    Ok(merge_version_dbs(dbs))
}

/// Parses a server given on the command line: a URL as `JULIAUP_SERVER`
/// accepts, or a bare host such as `julia.example.com`, taken as HTTPS. The
/// URL is stored in `juliaup.json` and joined with relative paths, so it may
/// not carry credentials, a query or a fragment.
pub fn server_url_from_arg(value: &str) -> Result<Url> {
    let value = value.trim();
    let url = if value.contains("://") {
        parse_server_url(value)?
    } else {
        parse_server_url(&format!("https://{value}"))?
    };
    if !url.username().is_empty() || url.password().is_some() {
        bail!("The server address `{value}` may not contain credentials.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        bail!("The server address `{value}` may not contain a query or a fragment.");
    }
    Ok(url)
}

/// Finds the configured server at `url`.
pub fn find_server_by_url(servers: &[JuliaupConfigServer], url: &Url) -> Option<usize> {
    servers
        .iter()
        .position(|server| parse_server_url(&server.url).ok().as_ref() == Some(url))
}

/// Finds the configured server named `name`.
pub fn find_server_by_name(servers: &[JuliaupConfigServer], name: &str) -> Option<usize> {
    servers
        .iter()
        .position(|server| server.name.as_deref() == Some(name))
}

/// Finds a configured server by its URL or, failing that, its name.
pub fn find_server(servers: &[JuliaupConfigServer], needle: &str) -> Option<usize> {
    server_url_from_arg(needle)
        .ok()
        .and_then(|url| find_server_by_url(servers, &url))
        .or_else(|| find_server_by_name(servers, needle))
}

/// Version keys that `db`, served from `url`, defines with a different
/// download than `merged` already resolves them to. A version key names one
/// installation directory, so only one of the downloads can be installed
/// under it. Relative paths in `merged` are the primary's.
pub fn conflicting_versions(
    merged: &JuliaupVersionDB,
    primary_url: &Url,
    db: &JuliaupVersionDB,
    url: &Url,
) -> Vec<String> {
    let mut keys: Vec<String> = db
        .available_versions
        .iter()
        .filter(|(key, version)| {
            merged.available_versions.get(*key).is_some_and(|existing| {
                primary_url.join(&existing.url_path).ok() != url.join(&version.url_path).ok()
            })
        })
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

impl JuliaupConfigServer {
    pub fn new(url: &Url, name: Option<String>, before_primary: bool) -> Self {
        JuliaupConfigServer {
            url: url.to_string(),
            name,
            before_primary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn db(version: &str, versions: &[(&str, &str)], channels: &[(&str, &str)]) -> JuliaupVersionDB {
        JuliaupVersionDB {
            version: version.to_string(),
            available_versions: versions
                .iter()
                .map(|(k, p)| {
                    (
                        k.to_string(),
                        JuliaupVersionDBVersion {
                            url_path: p.to_string(),
                        },
                    )
                })
                .collect::<HashMap<_, _>>(),
            available_channels: channels
                .iter()
                .map(|(c, v)| {
                    (
                        c.to_string(),
                        crate::jsonstructs_versionsdb::JuliaupVersionDBChannel {
                            version: v.to_string(),
                        },
                    )
                })
                .collect::<HashMap<_, _>>(),
        }
    }

    #[test]
    fn merge_first_server_wins_and_absolutizes() {
        let primary = db(
            "1.0.91",
            &[(
                "1.12.6+0.x64.linux.gnu",
                "bin/linux/x64/1.12/julia-1.12.6-linux-x86_64.tar.gz",
            )],
            &[("release", "1.12.6+0.x64.linux.gnu")],
        );
        let mirror = Url::parse("https://mirror.example.org/julia/").unwrap();
        let mirror_db = db(
            "1.0.130",
            &[
                (
                    "1.12.6+0.x64.linux.gnu",
                    "bin/linux/x64/1.12/julia-1.12.6-linux-x86_64.tar.gz",
                ),
                (
                    "1.12.7+custom.x64.linux.gnu",
                    "dist/custom-1.0-linux-x86_64.tar.gz",
                ),
            ],
            &[
                ("release", "1.12.7+custom.x64.linux.gnu"),
                ("custom-1.0", "1.12.7+custom.x64.linux.gnu"),
            ],
        );

        let merged = merge_version_dbs(vec![(None, primary), (Some(&mirror), mirror_db)]);

        assert_eq!(merged.version, "1.0.91");
        assert_eq!(
            merged.available_channels["release"].version, "1.12.6+0.x64.linux.gnu",
            "the primary's channel wins"
        );
        assert_eq!(
            merged.available_channels["custom-1.0"].version,
            "1.12.7+custom.x64.linux.gnu"
        );
        assert_eq!(
            merged.available_versions["1.12.6+0.x64.linux.gnu"].url_path,
            "bin/linux/x64/1.12/julia-1.12.6-linux-x86_64.tar.gz",
            "the primary's entry stays relative"
        );
        assert_eq!(
            merged.available_versions["1.12.7+custom.x64.linux.gnu"].url_path,
            "https://mirror.example.org/julia/dist/custom-1.0-linux-x86_64.tar.gz"
        );

        // What the download step does with an absolute UrlPath.
        let base = Url::parse("https://julialang-s3.julialang.org/").unwrap();
        assert_eq!(
            base.join(&merged.available_versions["1.12.7+custom.x64.linux.gnu"].url_path)
                .unwrap()
                .as_str(),
            "https://mirror.example.org/julia/dist/custom-1.0-linux-x86_64.tar.gz"
        );
    }

    #[test]
    fn merge_server_before_primary_shadows_it() {
        let primary = db("1.0.91", &[], &[("release", "1.12.6+0.x64.linux.gnu")]);
        let mirror = Url::parse("https://mirror.example/").unwrap();
        let mirror_db = db("1.0.1", &[], &[("release", "1.12.5+0.x64.linux.gnu")]);

        let merged = merge_version_dbs(vec![(Some(&mirror), mirror_db), (None, primary)]);

        assert_eq!(
            merged.version, "1.0.91",
            "the version is always the primary's"
        );
        assert_eq!(
            merged.available_channels["release"].version,
            "1.12.5+0.x64.linux.gnu"
        );
    }

    #[test]
    fn cache_id_is_filesystem_safe_and_distinct() {
        let id = |s: &str| server_cache_id(&Url::parse(s).unwrap());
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
        for url in
            distinct
                .iter()
                .chain(&["https://h.example/a%20b/c:d", "https://./", "https://../"])
        {
            let Ok(parsed) = Url::parse(url) else {
                continue;
            };
            let id = server_cache_id(&parsed);
            assert!(
                id.len() > 17 && id.as_bytes()[id.len() - 17] == b'-',
                "{id}"
            );
            assert!(
                id.chars().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '.' | '-' | '_')),
                "{id}"
            );
        }
    }

    #[test]
    fn server_url_from_arg_defaults_to_https() {
        assert_eq!(
            server_url_from_arg("julia.example.com").unwrap().as_str(),
            "https://julia.example.com/"
        );
        assert_eq!(
            server_url_from_arg(" https://julia.example.com/dist ")
                .unwrap()
                .as_str(),
            "https://julia.example.com/dist/"
        );
        assert!(server_url_from_arg("http://julia.example.com").is_err());
        assert!(server_url_from_arg("http://localhost:8899").is_ok());
        assert!(server_url_from_arg("https://julia.example.com/dist?token=x").is_err());
        assert!(server_url_from_arg("https://julia.example.com/dist#x").is_err());
        assert!(server_url_from_arg("https://user:pw@julia.example.com/").is_err());
    }

    #[test]
    fn effective_order_is_first_primary_rest() {
        let servers = vec![
            JuliaupConfigServer {
                url: "https://after.example/".into(),
                name: Some("after".into()),
                before_primary: false,
            },
            JuliaupConfigServer {
                url: "https://before.example/".into(),
                name: Some("before".into()),
                before_primary: true,
            },
            JuliaupConfigServer {
                url: "ftp://bad.example/".into(),
                name: Some("bad".into()),
                before_primary: false,
            },
        ];
        let names: Vec<String> = effective_servers(&servers)
            .unwrap()
            .iter()
            .map(|s| s.display_name())
            .collect();
        assert_eq!(names, vec!["before", "primary", "after"]);
    }

    #[test]
    fn find_server_by_name_or_url() {
        let servers = vec![
            JuliaupConfigServer {
                url: "https://mirror.example.org/julia/".into(),
                name: Some("mirror".into()),
                before_primary: false,
            },
            JuliaupConfigServer {
                url: "https://other.example.org/".into(),
                name: Some("https://mirror.example.org/julia".into()),
                before_primary: false,
            },
        ];
        assert_eq!(find_server(&servers, "mirror"), Some(0));
        assert_eq!(
            find_server(&servers, "https://mirror.example.org/julia"),
            Some(0),
            "a URL match takes precedence over a name"
        );
        assert_eq!(
            find_server(&servers, "https://mirror.example.org/julia/"),
            Some(0)
        );
        assert_eq!(find_server(&servers, "mirror.example.org/julia"), Some(0));
        assert_eq!(find_server(&servers, "other"), None);
        assert_eq!(
            find_server_by_url(&servers, &Url::parse("https://new.example.org/").unwrap()),
            None
        );
    }

    #[test]
    fn validate_rejects_unsafe_keys_and_dangling_channels() {
        let ok = db(
            "1.0.0",
            &[("1.12.7+custom.x64.linux.gnu", "dist/a.tar.gz")],
            &[("custom-1.0", "1.12.7+custom.x64.linux.gnu")],
        );
        assert!(validate_server_db(&ok).is_ok());

        for key in [
            "../../evil",
            "1.0.0+a/b.x64.linux.gnu",
            "1.0.0+..x64",
            "release",
        ] {
            let bad = db("1.0.0", &[(key, "dist/a.tar.gz")], &[]);
            assert!(validate_server_db(&bad).is_err(), "{key}");
        }

        let dangling = db(
            "1.0.0",
            &[],
            &[("custom-1.0", "1.12.7+custom.x64.linux.gnu")],
        );
        assert!(validate_server_db(&dangling).is_err());
    }

    #[test]
    fn conflicting_versions_compare_resolved_downloads() {
        let primary_url = Url::parse("https://julialang-s3.julialang.org/").unwrap();
        let mirror = Url::parse("https://mirror.example.org/julia/").unwrap();
        let merged = db(
            "1.0.91",
            &[
                ("1.12.6+0.x64.linux.gnu", "bin/julia-1.12.6.tar.gz"),
                (
                    "1.12.5+0.x64.linux.gnu",
                    "https://mirror.example.org/julia/bin/julia-1.12.5.tar.gz",
                ),
            ],
            &[],
        );
        let ours = db(
            "1.0.0",
            &[
                ("1.12.6+0.x64.linux.gnu", "bin/julia-1.12.6.tar.gz"),
                ("1.12.5+0.x64.linux.gnu", "bin/julia-1.12.5.tar.gz"),
                ("1.12.7+custom.x64.linux.gnu", "dist/custom.tar.gz"),
            ],
            &[],
        );
        assert_eq!(
            conflicting_versions(&merged, &primary_url, &ours, &mirror),
            vec!["1.12.6+0.x64.linux.gnu".to_string()]
        );
    }

    #[test]
    fn configured_servers_tolerates_missing_and_malformed_config() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_paths(dir.path());
        assert!(configured_servers(&paths).is_empty());

        std::fs::write(&paths.juliaupconfig, "{ not json").unwrap();
        assert!(configured_servers(&paths).is_empty());

        std::fs::write(
            &paths.juliaupconfig,
            r#"{"Default":null,"InstalledVersions":{},"InstalledChannels":{},"Servers":[{"Url":"https://mirror.example.org/julia/","Name":"mirror"}]}"#,
        )
        .unwrap();
        let servers = configured_servers(&paths);
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name.as_deref(), Some("mirror"));
    }

    fn test_paths(dir: &Path) -> GlobalPaths {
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

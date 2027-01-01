use anyhow::{bail, Context, Result};

use crate::channel_name::ChannelName;
use crate::config_file::{load_config_db, load_mut_config_db, save_config_db};
use crate::global_paths::GlobalPaths;
use crate::utils::{print_juliaup_style, JuliaupMessageType};

/// Parses a build variant such as `opt` or `assert+opt` into the sorted form used
/// in channel names. `default` means no preference. Whether a variant exists
/// depends on the Julia version and the platform, so that is not checked here.
fn parse_manifest_variant(value: &str) -> Result<Option<String>> {
    if value.eq_ignore_ascii_case("default") {
        return Ok(None);
    }

    let suffix = value.strip_prefix('+').unwrap_or(value);
    match ChannelName::parse(&format!("nightly+{suffix}")) {
        Ok(mut name) if name.arch.is_none() => {
            name.variants.sort();
            name.variants.dedup();
            Ok(Some(name.variants.join("+")))
        }
        _ => bail!(
            "Invalid value '{}'. Use a build variant such as `opt` or `assert+opt`, or `default` to unset the property.",
            value
        ),
    }
}

pub fn run_command_config_manifestvariant(
    value: Option<String>,
    quiet: bool,
    paths: &GlobalPaths,
) -> Result<()> {
    let (variant, verb) = match value {
        Some(value) => {
            let variant = parse_manifest_variant(&value)?;

            let mut config_file = load_mut_config_db(paths)
                .with_context(|| "`config` command failed to load configuration data.")?;

            let verb = if config_file.data.settings.manifest_variant == variant {
                "is already set to"
            } else {
                "set to"
            };
            config_file.data.settings.manifest_variant = variant.clone();

            save_config_db(&mut config_file, paths).with_context(|| {
                format!(
                    "Failed to save configuration file from `config` command at `{}`.",
                    paths.juliaupconfig.display()
                )
            })?;
            (variant, verb)
        }
        None => {
            let config_file = load_config_db(paths, None)
                .with_context(|| "`config` command failed to load configuration data.")?;
            (config_file.data.settings.manifest_variant, "set to")
        }
    };

    if !quiet {
        print_juliaup_style(
            "Configure",
            &format!(
                "Property 'manifestvariant' {} '{}'",
                verb,
                variant.as_deref().unwrap_or("default (not set)")
            ),
            JuliaupMessageType::Success,
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_manifest_variant;

    #[test]
    fn parses_variants() {
        let parse = |value| parse_manifest_variant(value).ok();
        assert_eq!(parse("default"), Some(None));
        assert_eq!(parse("opt+assert"), Some(Some("assert+opt".into())));
        assert_eq!(parse("opt~x64"), None);
    }
}

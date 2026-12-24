use crate::channel_name::cmp_channel_names;
use crate::operations::{available_nightly_channels, nightlies_db_for_listing};
use crate::{global_paths::GlobalPaths, versions_file::load_versions_db};
use anyhow::{Context, Result};
use cli_table::{
    format::{Border, HorizontalLine, Separator},
    print_stdout, ColorChoice, Table, WithTitle,
};
use itertools::Itertools;

#[derive(Table)]
struct ChannelRow {
    #[table(title = "Channel")]
    name: String,
    #[table(title = "Version")]
    version: String,
}

/// The channels that `juliaup list` shows, as (name, version) pairs: the
/// channels from the versions db, sorted, followed by the nightly channels.
pub fn available_channels(paths: &GlobalPaths) -> Result<Vec<(String, String)>> {
    let versiondb_data = load_versions_db(paths).with_context(|| "Failed to load versions db.")?;

    let nightlies = nightlies_db_for_listing(paths);
    let non_db_rows = available_nightly_channels(nightlies.as_ref())?;

    Ok(versiondb_data
        .available_channels
        .iter()
        .map(|i| (i.0.to_string(), i.1.version.clone()))
        .sorted_by(|a, b| cmp_channel_names(&a.0, &b.0))
        .chain(non_db_rows)
        .collect())
}

pub fn run_command_list(paths: &GlobalPaths) -> Result<()> {
    let rows_in_table: Vec<_> = available_channels(paths)
        .with_context(|| "`list` command failed to list the available channels.")?
        .into_iter()
        .map(|(name, version)| ChannelRow { name, version })
        .collect();

    print_stdout(
        rows_in_table
            .with_title()
            .color_choice(ColorChoice::Never)
            .border(Border::builder().build())
            .separator(
                Separator::builder()
                    .title(Some(HorizontalLine::new('1', '2', '3', '-')))
                    .build(),
            ),
    )?;

    Ok(())
}

//! `UDataTable` rows and `UStringTable` texts.

use crate::props::PropReader;
use crate::usmap::Usmap;
use crate::zen::Package;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The row struct of each table the pack builder reads (`Local/Data/<name>.uasset`).
pub const TABLES: &[(&str, &str)] = &[
    ("CanTable", "SBCanTableProperty"),
    ("EventInteractCampTable", "SBEventInteractCampTableProperty"),
    ("EventItemTable", "SBZoneEventItemTableProperty"),
    ("EventSpawnTable", "SBZoneEventSpawnTableProperty"),
    ("ItemSpawnTable", "SBItemSpawnTableProperty"),
    ("ItemTable", "SBItemTableProperty"),
    ("WorldMapTable", "SBWorldMapTableProperty"),
    ("ZoneCampTable", "SBZoneCampTableProperty"),
    ("ZoneEnvSpawnTable", "SBZoneEnvSpawnTableProperty"),
    ("ZoneEnvTable", "SBZoneEnvTableProperty"),
    ("ZoneTable", "SBZoneTableProperty"),
];

/// Row key → row properties. `row_struct` is the table's row type in the `.usmap`.
pub fn read_datatable(pkg: &Package, usmap: &Usmap, row_struct: &str) -> Result<Map<String, Value>> {
    let mut p = PropReader::export(pkg, usmap, pkg.main_export()?)?;
    p.object("DataTable")?;
    let n = p.r.count(8)?;
    let mut rows = Map::new();
    for _ in 0..n {
        let key = p.fname()?;
        let row = p.properties(row_struct).with_context(|| format!("row {key}"))?;
        rows.insert(key, Value::Object(row));
    }
    if p.r.remaining() != 0 {
        bail!("{} bytes left after the last row: wrong row struct?", p.r.remaining());
    }
    Ok(rows)
}

/// Text key → source string.
pub fn read_string_table(pkg: &Package, usmap: &Usmap) -> Result<HashMap<String, String>> {
    let mut p = PropReader::export(pkg, usmap, pkg.main_export()?)?;
    p.object("StringTable")?;
    let _namespace = p.r.fstring()?;
    let n = p.r.count(8)?;
    let mut out = HashMap::with_capacity(n);
    for _ in 0..n {
        let key = p.r.fstring()?;
        out.insert(key, p.r.fstring()?);
    }
    Ok(out) // per-key metadata follows; not needed
}

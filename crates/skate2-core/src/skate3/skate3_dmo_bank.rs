//! PC port addition (labelled; read only for the optional "Object Dropper" setting): Skate 3's
//! dropper props, read from Skate 3's own DMO bank.
//!
//! Skate 3 keeps its world props in `worlddmo.big`: the `DMO_Global` hull, whose presentation
//! manifest `DMO_Global_Pres` holds one `cPres_Global` collection (129 arenas in the release this
//! was read from, Skate 2's `DMO` bank holding 125). Its arenas are the same RW4 kind Skate 2's
//! bank is made of, so each is decoded and processed the way the session's main bank is, without
//! that bank's fingerprint (which only Skate 2's matches). Confidence: high for the format (the
//! same decode, plan and Assembly steps accept them); the props behave as Skate 2's do.
use super::Skate3Data;
use crate::dmo_bank_processed_asset::DmoBankProcessedArenaAsset;
use skate2_formats::{
    mount::{MountSet, MountedBig},
    stream::{AssetToc, CollectionMap, StreamFile},
};
use std::{path::Path, sync::Arc};

/// Skate 3's DMO archive.
pub const ARCHIVE: &str = "data\\content\\worlddmo.big";
/// The `DMO_Global` hull's presentation manifest stem (`.xsm`, `.xst`).
pub const MANIFEST: &str = "data\\content\\world\\dmo\\DMO_Global\\DMO_Global_Pres";
/// The hull's folder, holding the collection's `.xsf`.
pub const DIRECTORY: &str = "data\\content\\world\\dmo\\DMO_Global";

impl Skate3Data {
    /// A mount set of Skate 3's DMO archive alone.
    ///
    /// # Errors
    ///
    /// The archive cannot be opened.
    pub fn dmo_bank_mounts(&self) -> Result<MountSet, String> {
        mounts_at(&self.root)
    }

    /// Every arena of Skate 3's DMO bank, processed for registration, in collection order.
    ///
    /// # Errors
    ///
    /// The archive, its manifest or collection cannot be read, or an arena does not decode.
    pub(crate) fn dmo_bank(&self) -> Result<Vec<Arc<DmoBankProcessedArenaAsset>>, String> {
        bank_at(&self.root)
    }
}

fn mounts_at(root: &Path) -> Result<MountSet, String> {
    let path = root.join(ARCHIVE.replace('\\', std::path::MAIN_SEPARATOR_STR));
    let archive = MountedBig::open(skate2_formats::host_path::on_disk(&path), false)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut mounts = MountSet::new();
    mounts.push(archive);
    Ok(mounts)
}

fn bank_at(root: &Path) -> Result<Vec<Arc<DmoBankProcessedArenaAsset>>, String> {
    let mounts = mounts_at(root)?;
    let read = |path: &str| mounts.read_path(path).map_err(|e| format!("{path}: {e}"));
    let collections = CollectionMap::parse(&read(&format!("{MANIFEST}.xsm"))?)
        .map_err(|e| format!("{MANIFEST}.xsm: {e}"))?;
    let toc = AssetToc::parse(&read(&format!("{MANIFEST}.xst"))?)
        .map_err(|e| format!("{MANIFEST}.xst: {e}"))?;
    let [collection] = collections.collections.as_slice() else {
        return Err(format!(
            "{MANIFEST}.xsm does not hold exactly one collection"
        ));
    };
    let path = format!("{DIRECTORY}\\{}.xsf", collection.filename);
    let bytes = read(&path)?;
    let stream =
        StreamFile::parse(&bytes, collection.asset_count).map_err(|e| format!("{path}: {e}"))?;
    let mut assets = Vec::with_capacity(stream.assets.len());
    for block in &stream.assets {
        let entry = toc
            .assets
            .iter()
            .find(|entry| entry.id == block.id)
            .ok_or_else(|| format!("{path}: arena {:#018x} is not in the XST", block.id))?;
        let payload = bytes
            .get(block.data_range.clone())
            .ok_or_else(|| format!("{path}: arena {:#018x} lies outside the file", block.id))?;
        let decoded = crate::decoded_arena_asset::decode_stream_arena(entry, payload)
            .map_err(|e| format!("arena {:#018x}: {e}", block.id))?;
        let asset = DmoBankProcessedArenaAsset::try_from_decoded(decoded)
            .map_err(|e| format!("arena {:#018x}: {e}", block.id))?;
        assets.push(Arc::new(asset));
    }
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulation_normal_arena_plan::SimulationNormalOperation;

    #[test]
    #[ignore = "probe: needs Skate 3's data at D:\\Skate3Recomp\\game"]
    fn probe_skate3_dmo_bank() {
        let assets = bank_at(Path::new("D:\\Skate3Recomp\\game")).expect("bank");
        let instances: usize = assets
            .iter()
            .map(|asset| {
                asset
                    .plan()
                    .operations()
                    .iter()
                    .filter(|op| matches!(op, SimulationNormalOperation::DmoInstance { .. }))
                    .count()
            })
            .sum();
        let templates: usize = assets
            .iter()
            .map(|asset| asset.serialised_assembly_count())
            .sum();
        eprintln!(
            "Skate 3 DMO bank: {} arenas, {instances} instances, {templates} Assembly templates",
            assets.len()
        );
    }
}

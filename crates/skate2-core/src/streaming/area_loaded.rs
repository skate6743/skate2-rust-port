//! `cAssetStreamSystem::IsAreaLoaded` (`0x824e0340`): whether the high collections a stream focus
//! would want around a point are in, as `cTeleportManager::TeleportRequiresLoadScreen`
//! (`0x828a9420`) asks it for the simulation and presentation foci.

use crate::game_stream::StreamKind;
use skate2_formats::{
    hash::rw_hash64_string,
    stream::{
        CollectionSpace, DEFAULT_PRESENTATION_FOCUS_COLLECTIONS, MAX_FOCUS_ENTRIES, high_detail_collection_filename, merge_focus_collections,
        skate3_high_detail_tile, tiled_high_detail_collection_filename,
    },
    stream_xml::{StreamXml, TileRecords},
};
use std::sync::Arc;

/// The presentation stream as the renderer streams it, which `IsAreaLoaded` reads for the
/// presentation focus.
#[derive(Clone, Debug)]
pub struct PresentationStreamArea {
    /// The presentation stream's XSS.
    pub space: Arc<CollectionSpace>,
    /// Its stream XML, used with `kEnableStreamXml`.
    pub xml: Option<Arc<StreamXml>>,
    /// A loaded additional world's presentation XSS, whose collections `FindCollections`
    /// (`0x824dfea8`) merges with the first file's.
    pub additional: Option<Arc<CollectionSpace>>,
    /// The focus radius.
    pub radius: f32,
    /// The high collections registered in the presentation.
    pub resident: Vec<u64>,
    /// PC port: the additional world is a linked Skate 3 district standing in San Vanelona's
    /// place: its collections alone are known and wanted, on Skate 3's tiles.
    pub exclusive: bool,
    /// PC port: that district's Pres records, which Skate 3's `FindCollections` (0x8247b3a0 in its
    /// title update 3) selects from.
    pub records: Option<Arc<TileRecords>>,
}

impl PresentationStreamArea {
    /// `cAssetStreamSystem::IsAreaLoaded` (`0x824e0340`) for the presentation focus: a level-0
    /// collection of the XSS counts as loaded once the presentation has registered it, any other
    /// id as loaded; `FindCollections` is the renderer's focus selection at the point
    /// (`cStreamFile::FindCollections` `0x824df068`, at most 16).
    #[must_use]
    pub fn is_area_loaded(&self, position: [f32; 3], radius: f32, xml_enabled: bool) -> bool {
        if let Some(district) = self.additional.as_deref().filter(|_| self.exclusive) {
            let loaded = |id: u64| {
                let known = district.collections.iter().any(|entry| entry.lod == 0 && entry.id == id);
                Ok::<_, std::convert::Infallible>(!known || self.resident.contains(&id))
            };
            let wanted = |at: [f32; 3]| {
                let picked = match self.records.as_deref() {
                    Some(records) => records.focus_collections(district, at),
                    None => {
                        let mut picked = district.focus_collections(at, self.radius, MAX_FOCUS_ENTRIES);
                        picked.truncate(DEFAULT_PRESENTATION_FOCUS_COLLECTIONS);
                        picked
                    }
                };
                Ok(picked.iter().map(|collection| collection.id).collect())
            };
            return match is_area_loaded_tiled(position, radius, StreamKind::Presentation, HighTiles::of_district(self.records.as_deref()), loaded, wanted) {
                Ok(loaded) => loaded,
                Err(never) => match never {},
            };
        }
        let loaded = |id: u64| {
            let known = std::iter::once(&*self.space)
                .chain(self.additional.as_deref())
                .any(|space| space.collections.iter().any(|entry| entry.lod == 0 && entry.id == id));
            Ok::<_, std::convert::Infallible>(!known || self.resident.contains(&id))
        };
        let wanted = |at: [f32; 3]| {
            let mut picked = match self.xml.as_deref().filter(|_| xml_enabled) {
                Some(xml) => xml.focus_collections(&self.space, at, self.radius, 16),
                None => self.space.focus_collections(at, self.radius, 16),
            };
            if let Some(more) = self.additional.as_deref() {
                picked = merge_focus_collections([picked, more.focus_collections(at, self.radius, MAX_FOCUS_ENTRIES)]);
                picked.truncate(DEFAULT_PRESENTATION_FOCUS_COLLECTIONS);
            }
            Ok(picked.iter().map(|collection| collection.id).collect())
        };
        match is_area_loaded(position, radius, StreamKind::Presentation, loaded, wanted) {
            Ok(loaded) => loaded,
            Err(never) => match never {},
        }
    }
}

/// `cAssetStreamSystem::GetAreaTestPoints` (`0x824d7460`): the corners and edge midpoints of the
/// square `radius` out from `position` on x and z, in its order (the centre is not one of them).
#[must_use]
pub fn area_test_points(position: [f32; 3], radius: f32) -> [[f32; 3]; 8] {
    let [x, y, z] = position;
    [
        (radius, radius),
        (radius, 0.0),
        (radius, -radius),
        (0.0, radius),
        (0.0, -radius),
        (-radius, radius),
        (-radius, 0.0),
        (-radius, -radius),
    ]
    .map(|(dx, dz)| [x + dx, y, z + dz])
}

/// `cAssetStreamSystem::GetCollectionId` (`0x824d73b0`): `RwHash64String` of the high collection
/// name of the 200 m cell holding `point`, for the focus's stream.
#[must_use]
pub fn high_collection_id(kind: StreamKind, point: [f32; 3]) -> u64 {
    rw_hash64_string(&high_detail_collection_filename(kind.suffix(), point))
}

/// PC port: whose tiles name a stream's high collections.
#[derive(Clone, Copy, Debug)]
pub enum HighTiles<'a> {
    Skate2,
    /// A linked Skate 3 district's.
    Skate3,
    /// The records' own: a linked Skate 1 disc's city.
    Records(&'a TileRecords),
}

impl<'a> HighTiles<'a> {
    /// The tiles of a linked world standing in San Vanelona's place, from its records.
    #[must_use]
    pub fn of_district(records: Option<&'a TileRecords>) -> Self {
        records.filter(|records| records.is_whole()).map_or(Self::Skate3, Self::Records)
    }
}

/// [`high_collection_id`] on `tiles`.
#[must_use]
pub fn tiled_high_collection_id(kind: StreamKind, point: [f32; 3], tiles: HighTiles<'_>) -> u64 {
    match tiles {
        HighTiles::Skate2 => high_collection_id(kind, point),
        HighTiles::Skate3 => rw_hash64_string(&tiled_high_detail_collection_filename(kind.suffix(), point, skate3_high_detail_tile(kind.suffix()))),
        HighTiles::Records(records) => records.tile_collection(point).unwrap_or_default(),
    }
}

/// `cAssetStreamSystem::IsAreaLoaded` (`0x824e0340`) for a focus of `kind`: every test point's
/// cell, each once, must be loaded (`collection_loaded` is `IsCollectionLoaded(id, true)`
/// `0x824daa58`, which takes a collection its stream does not have as loaded) or not among the
/// collections `FindCollections` (`0x824dfea8`) picks for the focus moved to `position`;
/// `wanted_at` gives those, and is asked at most once.
///
/// # Errors
///
/// Whatever `collection_loaded` or `wanted_at` return.
pub fn is_area_loaded<E>(
    position: [f32; 3],
    radius: f32,
    kind: StreamKind,
    collection_loaded: impl FnMut(u64) -> Result<bool, E>,
    wanted_at: impl FnOnce([f32; 3]) -> Result<Vec<u64>, E>,
) -> Result<bool, E> {
    is_area_loaded_tiled(position, radius, kind, HighTiles::Skate2, collection_loaded, wanted_at)
}

/// [`is_area_loaded`], its test points' cells on `tiles`.
///
/// # Errors
///
/// Whatever `collection_loaded` or `wanted_at` return.
pub fn is_area_loaded_tiled<E>(
    position: [f32; 3],
    radius: f32,
    kind: StreamKind,
    tiles: HighTiles<'_>,
    mut collection_loaded: impl FnMut(u64) -> Result<bool, E>,
    wanted_at: impl FnOnce([f32; 3]) -> Result<Vec<u64>, E>,
) -> Result<bool, E> {
    let mut checked = Vec::with_capacity(8);
    let mut find = Some(wanted_at);
    let mut wanted: Option<Vec<u64>> = None;
    for point in area_test_points(position, radius) {
        let id = tiled_high_collection_id(kind, point, tiles);
        if checked.contains(&id) {
            continue;
        }
        if !collection_loaded(id)? {
            if wanted.is_none()
                && let Some(find) = find.take()
            {
                wanted = Some(find(position)?);
            }
            if wanted.as_ref().is_some_and(|wanted| wanted.contains(&id)) {
                return Ok(false);
            }
        }
        checked.push(id);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_points_ring_the_square_without_its_centre() {
        let points = area_test_points([10.0, 2.0, -5.0], 20.0);
        assert_eq!(points[0], [30.0, 2.0, 15.0]);
        assert_eq!(points[3], [10.0, 2.0, 15.0]);
        assert_eq!(points[7], [-10.0, 2.0, -25.0]);
        assert!(!points.contains(&[10.0, 2.0, -5.0]));
    }

    #[test]
    fn an_unloaded_cell_fails_only_when_the_focus_there_wants_it() {
        let wanted = high_collection_id(StreamKind::Simulation, [150.0, 0.0, 150.0]);
        let loaded = |id: u64| Ok::<_, ()>(id != wanted);
        assert_eq!(is_area_loaded([150.0, 0.0, 150.0], 20.0, StreamKind::Simulation, loaded, |_| Ok(vec![wanted])), Ok(false));
        assert_eq!(is_area_loaded([150.0, 0.0, 150.0], 20.0, StreamKind::Simulation, loaded, |_| Ok(Vec::new())), Ok(true));
        assert_eq!(is_area_loaded([150.0, 0.0, 150.0], 20.0, StreamKind::Simulation, |_| Ok(true), |_| Err(())), Ok(true));
    }
}

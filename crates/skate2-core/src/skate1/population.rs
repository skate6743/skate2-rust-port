//! Who walks and drives where in Skate 1's city.
//!
//! The original (`CensusMan::GetPointCensusInfo`) reads four painted layers at a point: the
//! census, whose collection of `livingworld_census` holds how many people or cars there are to be,
//! and the class probabilities, whose collection of `livingworld_categorygroups` holds the
//! categories one is drawn from. A layer's region is a number of the original's own palette,
//! which other names have in Skate 2's.
//!
//! PC port: the people and cars are Skate 2's, which has most of the categories. One it has not is
//! left out, and the others keep their shares of the group.

use crate::{
    challenge::{attrib_db::AttribDb, keys::hash64},
    living_world_grind_services::census::targets::{CENSUS_CLASS, GROUPS_CLASS, PopulationKind},
};

/// The places in `skate1_stream::POPULATION_LAYERS` of a population's census and class layers.
pub(crate) const fn layers(kind: PopulationKind) -> (usize, usize) {
    match kind {
        PopulationKind::Pedestrian => (0, 1),
        PopulationKind::Vehicle => (3, 2),
    }
}

/// The category of the original's taxis, and Skate 2's.
const TAXIS: (&str, &str) = ("vehicle_class_taxi_sedan", "vehicle_class_taxi");
const GROUP_MEMBERS: u64 = 0xd5e1_267e_2d71_5124;

/// The original's palette in the four layers. Region 0 is ground nobody painted.
const REGIONS: [(u32, &str); 25] = [
    (0x05, "district_financial01_peds_census"),
    (0x07, "district_financial01_peds"),
    (0x0a, "district_outskirts01_peds"),
    (0x0b, "district_oldtown01_peds"),
    (0x0c, "district_suburbs01_peds"),
    (0x0d, "district_urbanres01_peds"),
    (0x0e, "district_financial01_vehicles"),
    (0x11, "district_outskirts01_vehicles"),
    (0x12, "district_oldtown01_vehicles"),
    (0x13, "district_suburbs01_vehicles"),
    (0x14, "district_urbanres01_vehicles"),
    (0x15, "district_financial01_vehicles_census"),
    (0x1a, "district_outskirts01_peds_census"),
    (0x1b, "district_outskirts01_vehicles_census"),
    (0x1c, "district_oldtown01_peds_census"),
    (0x1d, "district_oldtown01_vehicles_census"),
    (0x1e, "district_suburbs01_peds_census"),
    (0x1f, "district_suburbs01_vehicles_census"),
    (0x20, "district_urbanres01_peds_census"),
    (0x21, "district_urbanres01_vehicles_census"),
    (0x22, "area_financial_library_peds_census"),
    (0x8e, "area_financial_mainroad_vehicles"),
    (0x91, "no_peds"),
    (0x95, "area_suburbs_shingo_route"),
    (0x98, "district_park01_peds_census"),
];

fn key(region: u32) -> Option<u64> {
    REGIONS.iter().find(|(number, _)| *number == region).map(|(_, name)| hash64(name))
}

/// How many people or cars the census of a region is to have: none on unpainted ground.
pub(crate) fn minimum(db: &AttribDb, kind: PopulationKind, region: u32) -> u32 {
    // The layout is three 32-byte entries, the cars', the groups' and the people's, each with its
    // `SpawnMinCount` at 24.
    let word = match kind {
        PopulationKind::Vehicle => 6,
        PopulationKind::Pedestrian => 22,
    };
    key(region).map_or(0, |census| db.layout_word(CENSUS_CLASS, census, word))
}

/// The categories a region's people or cars are drawn from, each with its share: those `known`
/// says Skate 2 has.
pub(crate) fn members(db: &AttribDb, region: u32, known: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
    let Some(group) = key(region).and_then(|group| db.attribute(GROUPS_CLASS, group, GROUP_MEMBERS)) else { return Vec::new() };
    let taxis = hash64(TAXIS.0);
    // An element is a reference to the category (its key at 8), then its share at 24.
    let mut members: Vec<(u64, f32)> = (0..group.len())
        .filter_map(|index| {
            let bytes = group.value_bytes(index)?;
            let category = u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?);
            let share = f32::from_be_bytes(bytes.get(24..28)?.try_into().ok()?);
            Some((if category == taxis { hash64(TAXIS.1) } else { category }, share))
        })
        .filter(|&(category, share)| share > 0.0 && known(category))
        .collect();
    let whole: f32 = members.iter().map(|(_, share)| share).sum();
    for (_, share) in &mut members {
        *share /= whole;
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_named_once_and_unpainted_ground_is_nobodys() {
        for (index, (region, name)) in REGIONS.iter().enumerate() {
            assert!(REGIONS[index + 1..].iter().all(|(other, other_name)| other != region && other_name != name), "{name}");
        }
        assert_eq!(key(0), None);
        assert_eq!(key(0x0e), Some(hash64("district_financial01_vehicles")));
        let db = AttribDb::empty();
        assert_eq!(minimum(&db, PopulationKind::Pedestrian, 0x05), 0);
        assert!(members(&db, 0x07, |_| true).is_empty());
    }

    /// With `SKATE1_DATA`: the original's own numbers for the city's painted regions.
    #[test]
    #[ignore = "needs Skate 1's data"]
    fn the_citys_regions_have_the_originals_census() {
        let Some(root) = std::env::var_os("SKATE1_DATA") else { return };
        let data = crate::skate1::Skate1Data::open(std::path::Path::new(&root), None).expect("Skate 1's data");
        let people = [(0x05, 60), (0x1a, 10), (0x1c, 30), (0x1e, 35), (0x20, 20), (0x22, 20), (0x91, 0), (0x98, 15), (0, 0)];
        for (region, count) in people {
            assert_eq!(minimum(&data.db, PopulationKind::Pedestrian, region), count, "{region:#x}");
        }
        for (region, count) in [(0x15, 25), (0x1b, 15), (0x1d, 20), (0x1f, 20), (0x21, 20), (0, 0)] {
            assert_eq!(minimum(&data.db, PopulationKind::Vehicle, region), count, "{region:#x}");
        }
        for (region, name) in REGIONS.iter().filter(|(_, name)| !name.ends_with("_census") && *name != "no_peds") {
            let all = members(&data.db, *region, |_| true);
            assert!(!all.is_empty() && all.len() <= 32, "{name}");
            assert!((all.iter().map(|(_, share)| share).sum::<f32>() - 1.0).abs() < 1e-4, "{name}");
        }
        let (taxi, truck) = (hash64("vehicle_class_taxi"), hash64("vehicle_class_truck"));
        let main_road = members(&data.db, 0x8e, |category| category == taxi || category == truck);
        assert_eq!(main_road.iter().map(|(category, _)| *category).collect::<Vec<_>>(), [taxi, truck]);
        assert!((main_road[0].1 - 0.9375).abs() < 1e-4, "{main_road:?}");
    }
}

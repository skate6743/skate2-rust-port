//! PC port addition (labelled, optional; setting "Object Dropper"): names for the Skate 2 props
//! Skate 3's catalogue does not name (`skate3::object_catalogue` names the rest).
//!
//! Skate 2's DMO bank carries no prop names, but its presentation arenas carry texture names
//! (`obj_other_barcelonabench_01_ot_d`). A model is named after its first mesh's diffuse
//! texture: the stem (`barcelonabench`) read through [`LABELS`], the PC port's display text for
//! each stem the bank holds. The bank is the one `cDMOBankManager::LoadMainDMOBank` loads
//! (`DMO_Pres.xsm`, the renderer's `dmo_render::Bank`), decoded once here for the names only.
use crate::{
    mounted_character_scene::own_presentation_arena, presentation::PresentationMaterialValue,
};
use skate2_formats::{
    mount::MountSet,
    rw4::Arena as Rw4Arena,
    stream::{CollectionMap, StreamFile, decode_arena},
};
use std::collections::HashMap;

/// `cDMOBankManager::LoadMainDMOBank`'s presentation manifest and folder.
const BANK_MANIFEST: &str = "data\\content\\world\\dmo\\DMO\\DMO_Pres.xsm";
const BANK_DIRECTORY: &str = "data\\content\\world\\dmo\\DMO";

/// PC port display text for the bank's texture stems (labelled; the game shows no prop names).
const LABELS: &[(&str, &str)] = &[
    ("apple", "Apple"),
    ("barcelonabench", "Barcelona Bench"),
    ("barricade", "Barricade"),
    ("barrier", "Barrier"),
    ("basketball", "Basketball"),
    ("beachball", "Beach Ball"),
    ("bench", "Bench"),
    ("bench_projects", "Projects Bench"),
    ("benchclassical", "Classical Bench"),
    ("briefcase", "Briefcase"),
    ("brokenbench", "Broken Bench"),
    ("bush", "Bush"),
    ("cardboardbox", "Cardboard Box"),
    ("cellphone", "Cell Phone"),
    ("cinderblock", "Cinder Block"),
    ("coffeecup", "Coffee Cup"),
    ("crumpledpaper", "Crumpled Paper"),
    ("dufflebag", "Duffle Bag"),
    ("dumpster", "Dumpster"),
    ("gabagebin", "Garbage Bin"),
    ("gabagecan", "Garbage Can"),
    ("graffitibench", "Graffiti Bench"),
    ("grocerybag", "Grocery Bag"),
    ("haybale", "Hay Bale"),
    ("industrygarbage", "Industrial Garbage Can"),
    ("interiorbin", "Interior Bin"),
    ("largesquarepotted", "Large Square Planter"),
    ("loadingramp", "Loading Ramp"),
    ("lwskateboard", "Skateboard"),
    ("magazine", "Magazine"),
    ("mailbox", "Mailbox"),
    ("mailletter", "Letter"),
    ("map", "Map"),
    ("metalbench", "Metal Bench"),
    ("metalbin", "Metal Bin"),
    ("metalkeg", "Metal Keg"),
    ("newspaper", "Newspaper"),
    ("newspaperbox", "Newspaper Box"),
    ("newsstack", "Newspaper Stack"),
    ("oildrum", "Oil Drum"),
    ("panhandlecan", "Panhandling Can"),
    ("paperwrapbottle", "Paper Bag Bottle"),
    ("patioumbrella", "Patio Umbrella"),
    ("pbench", "Park Bench"),
    ("picnictable", "Picnic Table"),
    ("plywoodpipe", "Plywood Pipe"),
    ("popcan", "Pop Can"),
    ("pottedplanter", "Potted Planter"),
    ("purse", "Purse"),
    ("pylon", "Pylon"),
    ("rail_fence_brassplain", "Brass Rail Fence"),
    ("rail_fence_orangemetal", "Orange Metal Rail Fence"),
    ("safetybarricade", "Safety Barricade"),
    ("shrubpot", "Shrub Pot"),
    ("sign_nonskate", "No Skating Sign"),
    ("sign_traffic_construction", "Construction Sign"),
    ("sunchair", "Sun Chair"),
    ("tasergun", "Taser"),
    ("tintrash", "Tin Trash Can"),
    ("waterbottle", "Water Bottle"),
    ("woodcrate", "Wood Crate"),
    ("woodenpalette", "Wooden Palette"),
];

/// The texture groups after `obj_` that are not part of the stem.
const GROUPS: [&str; 2] = ["other", "foliage"];

/// Each bank model's name, by (bank asset id, `RModel` dictionary entry): the key a
/// `SelectedDynamicObjectVisual` draws by.
///
/// # Errors
///
/// The bank cannot be read or decoded.
pub(super) fn texture_names(mounts: &MountSet) -> Result<HashMap<(u64, u32), String>, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let collections = CollectionMap::parse(&mounts.read_path(BANK_MANIFEST).map_err(|e| text(&e))?)
        .map_err(|e| text(&e))?;
    let [collection] = collections.collections.as_slice() else {
        return Err("DMO bank manifest does not hold exactly one collection".into());
    };
    let bytes = mounts
        .read_path(&format!("{BANK_DIRECTORY}\\{}.xsf", collection.filename))
        .map_err(|e| text(&e))?;
    let stream = StreamFile::parse(&bytes, collection.asset_count).map_err(|e| text(&e))?;
    let mut texture_names = HashMap::new();
    let mut model_textures = Vec::new();
    for block in &stream.assets {
        let payload = bytes
            .get(block.data_range.clone())
            .ok_or("DMO bank block lies outside its XSF")?;
        let resources = decode_arena(payload).map_err(|e| text(&e))?;
        let arena = Rw4Arena::parse(&resources.resources).map_err(|e| text(&e))?;
        let owned = own_presentation_arena(&arena, &resources.resources).map_err(|e| text(&e))?;
        for texture in &owned.textures {
            texture_names.insert(texture.guid, texture.name.clone());
        }
        for model in &owned.models {
            let diffuse = model.meshes.iter().find_map(|model_mesh| {
                let material = owned.meshes.get(model_mesh.mesh_index)?.material?;
                owned
                    .materials
                    .get(material)?
                    .channels
                    .iter()
                    .skip(2)
                    .rev()
                    .find(|channel| channel.shader_input == "diffuse")
                    .and_then(|channel| match &channel.value {
                        PresentationMaterialValue::Raster { guid, .. } => Some(*guid),
                        PresentationMaterialValue::ScalarConstant(_) => None,
                    })
            });
            if let Some(guid) = diffuse {
                model_textures.push(((block.id, model.dictionary_index), guid));
            }
        }
    }
    Ok(model_textures
        .into_iter()
        .filter_map(|(key, guid)| Some((key, label(texture_names.get(&guid)?))))
        .collect())
}

/// `obj_other_barcelonabench_01_ot_d` -> `barcelonabench`; `obj_bench_projects_d` ->
/// `bench_projects`.
fn stem(texture: &str) -> String {
    let name = texture.to_ascii_lowercase();
    let name = name.split("_0x").next().unwrap_or_default();
    let mut tokens: Vec<&str> = name.split('_').collect();
    if tokens.first() == Some(&"obj") {
        tokens.remove(0);
    }
    if tokens.first().is_some_and(|t| GROUPS.contains(t)) {
        tokens.remove(0);
    }
    let end = tokens
        .iter()
        .position(|t| t.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| {
            tokens
                .len()
                .saturating_sub(usize::from(tokens.last().is_some_and(|t| t.len() == 1)))
        });
    tokens[..end].join("_")
}

/// The display name of a texture: its stem's label, else the stem in title case.
fn label(texture: &str) -> String {
    let stem = stem(texture);
    LABELS.iter().find(|(s, _)| *s == stem).map_or_else(
        || {
            stem.split('_')
                .filter(|w| !w.is_empty())
                .map(|w| {
                    let mut chars = w.chars();
                    chars.next().map_or_else(String::new, |c| {
                        c.to_ascii_uppercase().to_string() + chars.as_str()
                    })
                })
                .collect::<Vec<_>>()
                .join(" ")
        },
        |(_, label)| (*label).to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_and_labels() {
        assert_eq!(stem("obj_other_barcelonabench_01_ot_d"), "barcelonabench");
        assert_eq!(
            stem("obj_bench_projects_d_0x00004e5c03e3870a"),
            "bench_projects"
        );
        assert_eq!(
            stem("obj_foliage_largesquarepotted_01_ot_a_d"),
            "largesquarepotted"
        );
        assert_eq!(label("obj_other_gabagebin_01_pr_d"), "Garbage Bin");
        assert_eq!(label("obj_other_somethingnew_01_ot_d"), "Somethingnew");
    }
}

//! Skate 1's world materials: the `material_model` collections of its database, each an effect
//! with its draw order and the constants its pixel program reads. Skate 2 has a class of the same
//! name, so the port binds these under names of its own.

use crate::challenge::{attrib_db::AttribDb, keys::hash64};
use std::collections::HashMap;

/// The class a linked disc's materials are bound under.
pub const CLASS: &str = "skate1_material_model";
/// What an effect's manifest name has before Skate 1's own name of it.
pub const MANIFEST: &str = "skate1_";
/// The direction to the sun in every program's `vLightDir`.
pub const SUN: [f32; 4] = [0.797_71, 0.443_888, 0.408_195, 0.0];

/// `Sk8::Render::tTechniqueData[]`: the references of a technique and a draw order, then the
/// effect's name.
const TECHNIQUES: u64 = 0xe77b_90b7_4bfa_03a5;
const DRAW_ORDER: u32 = 24;
const EFFECT_NAME: u32 = 48;

/// One material's effect and constants.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldMaterial {
    /// [`MANIFEST`] and the effect's name.
    pub manifest: String,
    pub draw_order: i32,
    /// `diffuse_scale`: what the lightmap's colour is multiplied by.
    pub light_scale: f32,
    pub palette: [f32; 4],
    /// `normal_map_multiplier`: the sizes the second layer and the detail repeat at.
    pub layer_scales: [f32; 2],
    /// `waterspeed`.
    pub scroll: [f32; 2],
    /// `spec_power` of the highlight and of the sheen.
    pub spec_powers: [f32; 2],
    /// `spec_multiplier` of the same two.
    pub spec_strengths: [f32; 2],
    pub spec_tint: [f32; 4],
    /// A tree's `Tree_Sunlight_Mid_Range`.
    pub sunlight: Option<[f32; 2]>,
}

/// [`CLASS`]'s ID.
#[must_use]
pub fn class_id() -> u64 {
    static ID: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ID.get_or_init(|| hash64(CLASS))
}

/// Every material of the disc's database by its collection.
pub(super) fn read(db: &AttribDb) -> HashMap<u64, WorldMaterial> {
    let class = hash64("material_model");
    db.collections(class).iter().filter_map(|&collection| Some((collection, material(db, class, collection)?))).collect()
}

fn material(db: &AttribDb, class: u64, collection: u64) -> Option<WorldMaterial> {
    let vector = |name: &str| -> Option<[f32; 4]> {
        let bytes = db.attribute(class, collection, hash64(name))?.value_bytes(0)?;
        let mut lanes = bytes.chunks_exact(4).map(|lane| f32::from_be_bytes([lane[0], lane[1], lane[2], lane[3]]));
        let vector = [lanes.next()?, lanes.next()?, lanes.next()?, lanes.next()?];
        vector.iter().all(|lane| lane.is_finite()).then_some(vector)
    };
    let technique = db.attribute(class, collection, TECHNIQUES)?.data(0)?;
    let effect = db.text_at(technique.offset_by(EFFECT_NAME))?;
    let order = db.bytes(technique.offset_by(DRAW_ORDER), 16)?;
    let key = |at: usize| Some(u64::from_be_bytes(order.get(at..at + 8)?.try_into().ok()?));
    let draw_order = db.attribute(key(0)?, key(8)?, hash64("GUID")).and_then(|order| order.i32(0)).unwrap_or(0);
    // A scale no effect without it reads, kept off zero as the programs divide by it.
    let layer = |scale: f32| if scale == 0.0 { 1.0 } else { scale };
    let scales = vector("normal_map_multiplier").unwrap_or([1.0; 4]);
    let scroll = vector("waterspeed").unwrap_or_default();
    let powers = vector("spec_power").unwrap_or([15.0, 30.0, 25.0, 0.0]);
    let strengths = vector("spec_multiplier").unwrap_or([3.0, 1.0, 0.5, 0.3]);
    Some(WorldMaterial {
        manifest: format!("{MANIFEST}{effect}"),
        draw_order,
        light_scale: vector("diffuse_scale").map_or(1.7, |scale| scale[0]),
        palette: vector("palette").unwrap_or([1.0; 4]),
        layer_scales: [layer(scales[0]), layer(scales[1])],
        scroll: [scroll[0], scroll[1]],
        spec_powers: [powers[0], powers[2]],
        spec_strengths: [strengths[0], strengths[2]],
        spec_tint: vector("spec_tint").unwrap_or([1.0, 0.8824, 0.5641, 1.0]),
        sunlight: effect.ends_with("tree").then(|| vector("Tree_Sunlight_Mid_Range").map_or([1.0, 0.0], |light| [light[0], light[1]])),
    })
}

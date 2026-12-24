//! A linked Skate 1 disc's world materials (`skate2_core::skate1::materials`): its pixel programs'
//! maths over its own vertex data, one program in `skate1_material.wgsl` with a constant set for
//! each effect. A pipeline is made when a draw first uses its effect.
//! `docs/skate-1-data.md` has the programs and what is approximated.

use super::{EffectTarget, SOURCE_ALPHA_BLEND, effect_pipeline, sampler_entry, texture_entry};
use crate::gpu_renderer::raster_state::RasterState;
use std::{
    collections::BTreeMap,
    fmt::Write,
    sync::{Arc, Mutex, PoisonError},
};

/// A material's textures in bind-group order; `environment` is the cube map.
pub(super) const CHANNELS: &[&str] =
    &["diffuse", "lightmap", "normal", "specular", "detail", "decal", "diffuse2", "normal2", "transparent", "environment"];

const NAMES: [&str; 33] = [
    "KIND_LIT",
    "KIND_OVERLAY",
    "KIND_OVERLAY_INCANDESCENT",
    "KIND_INCANDESCENT",
    "KIND_SHADED",
    "KIND_SCROLLING",
    "KIND_TREE",
    "KIND_FAR",
    "KIND_GLARE",
    "KIND_UNTEXTURED",
    "NORMAL_NONE",
    "NORMAL_MAP",
    "NORMAL_AND_DETAIL",
    "NORMAL_DETAIL",
    "NORMAL_DETAIL_FINE",
    "NORMAL_MAP_SCALED",
    "NORMAL_TERRAIN",
    "NORMAL_WAVES",
    "SPECULAR_NONE",
    "SPECULAR_GLOSS",
    "SPECULAR_SHEEN",
    "SPECULAR_LIGHTMAPPED",
    "MIRROR_NONE",
    "MIRROR_PLAIN",
    "MIRROR_MAPPED",
    "ALBEDO_PLAIN",
    "ALBEDO_GROUND",
    "ALBEDO_LAYERED",
    "ALBEDO_TERRAIN",
    "ALPHA_NONE",
    "ALPHA_TESTED",
    "ALPHA_TRANSPARENT",
    "ALPHA_DIFFUSE",
];

/// What one effect's pixel program does, by the shader's constant names.
#[derive(Clone, Copy)]
struct Program {
    kind: &'static str,
    normal: &'static str,
    specular: &'static str,
    mirror: &'static str,
    albedo: &'static str,
    decal: bool,
    alpha: &'static str,
}

const LIT: Program = Program {
    kind: "KIND_LIT",
    normal: "NORMAL_NONE",
    specular: "SPECULAR_NONE",
    mirror: "MIRROR_NONE",
    albedo: "ALBEDO_PLAIN",
    decal: false,
    alpha: "ALPHA_NONE",
};
const RELIEF: Program = Program { normal: "NORMAL_MAP", specular: "SPECULAR_SHEEN", ..LIT };
const MIRROR: Program = Program { mirror: "MIRROR_MAPPED", ..RELIEF };
const DETAILED: Program = Program { normal: "NORMAL_AND_DETAIL", ..RELIEF };
const GROUND: Program = Program { albedo: "ALBEDO_GROUND", ..DETAILED };
const TERRAIN: Program = Program { normal: "NORMAL_TERRAIN", albedo: "ALBEDO_TERRAIN", ..RELIEF };
const DETAIL_ONLY: Program = Program { normal: "NORMAL_DETAIL", ..RELIEF };

const fn unlit(kind: &'static str) -> Program {
    Program { kind, ..LIT }
}

const fn decaled(program: Program) -> Program {
    Program { decal: true, ..program }
}

/// The effects by the names of their `.fxml` files, without the `stencil` some have before: the
/// stencil bit marks what the original's later passes leave alone.
const EFFECTS: [(&str, Program); 38] = [
    ("lightmap", LIT),
    ("transparentlightmap", Program { alpha: "ALPHA_TESTED", ..LIT }),
    ("layeredlightmap", Program { albedo: "ALBEDO_LAYERED", ..LIT }),
    ("detaillightmap", Program { specular: "SPECULAR_NONE", ..DETAIL_ONLY }),
    ("detailspeclightmap", DETAIL_ONLY),
    ("detailnormallightmap", Program { normal: "NORMAL_MAP_SCALED", specular: "SPECULAR_LIGHTMAPPED", ..LIT }),
    ("specmap", Program { specular: "SPECULAR_GLOSS", ..LIT }),
    ("spectransmap", Program { specular: "SPECULAR_SHEEN", alpha: "ALPHA_DIFFUSE", ..LIT }),
    ("specnormalmap", RELIEF),
    ("specnormaltransmap", Program { alpha: "ALPHA_DIFFUSE", ..RELIEF }),
    ("environmentmap", MIRROR),
    ("environmenttransmap", Program { alpha: "ALPHA_TRANSPARENT", ..MIRROR }),
    ("environmentsimplemap", Program { specular: "SPECULAR_SHEEN", mirror: "MIRROR_PLAIN", ..LIT }),
    ("d3s1n2uv3", DETAILED),
    ("groundlayereddiffusemap", GROUND),
    ("terrain", TERRAIN),
    ("watermap", Program { normal: "NORMAL_WAVES", albedo: "ALBEDO_LAYERED", ..MIRROR }),
    ("decallightmap", decaled(LIT)),
    ("decaldetaillightmap", decaled(Program { normal: "NORMAL_DETAIL_FINE", ..LIT })),
    ("decaldetailspeclightmap", decaled(Program { normal: "NORMAL_DETAIL_FINE", ..RELIEF })),
    ("decalspecmap", decaled(RELIEF)),
    ("decalnormalmap", decaled(RELIEF)),
    ("decalenvironmentmap", decaled(MIRROR)),
    ("decalground", decaled(DETAILED)),
    ("decalgroundlayereddiffuse", decaled(GROUND)),
    ("decalterrain", decaled(TERRAIN)),
    ("decalmap", Program { kind: "KIND_OVERLAY", specular: "SPECULAR_SHEEN", ..LIT }),
    ("decalincandescentmap", unlit("KIND_OVERLAY_INCANDESCENT")),
    ("incandescent", unlit("KIND_INCANDESCENT")),
    ("trafficlight_1", unlit("KIND_INCANDESCENT")),
    ("trafficlight_2", unlit("KIND_INCANDESCENT")),
    ("diffuse", unlit("KIND_SHADED")),
    ("diffusevideo", unlit("KIND_SHADED")),
    ("diffuseanimmap", unlit("KIND_SCROLLING")),
    ("tree", unlit("KIND_TREE")),
    ("glare", unlit("KIND_GLARE")),
    ("diffusezclip", unlit("KIND_FAR")),
    ("default", unlit("KIND_UNTEXTURED")),
];
/// Past the world's effects, the sky's.
const SKY: u8 = 38;

/// One of Skate 1's world effects.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Skate1Effect(u8);

impl std::fmt::Debug for Skate1Effect {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Skate1:{}", EFFECTS.get(usize::from(self.0)).map_or("sky", |(name, _)| name))
    }
}

impl Skate1Effect {
    /// By a material's effect name; none for one the port does not draw.
    pub(crate) fn named(name: &str) -> Option<Self> {
        if name == "sky" {
            return Some(Self(SKY));
        }
        let name = name.strip_prefix("stencil").unwrap_or(name);
        let index = EFFECTS.iter().position(|&(effect, _)| effect == name)?;
        u8::try_from(index).ok().map(Self)
    }

    fn program(self) -> Option<Program> {
        EFFECTS.get(usize::from(self.0)).map(|&(_, program)| program)
    }

    pub(crate) fn is_sky(self) -> bool {
        self.0 == SKY
    }

    /// Drawn over the surface it lies on.
    pub(crate) fn is_overlay(self) -> bool {
        self.program().is_some_and(|program| program.kind.starts_with("KIND_OVERLAY"))
    }

    /// Holes are cut in it by its alpha.
    pub(crate) fn is_cutout(self) -> bool {
        self.program().is_some_and(|program| program.kind == "KIND_TREE" || program.alpha == "ALPHA_TESTED")
    }

    /// What lies behind it shows through.
    pub(crate) fn is_blended(self) -> bool {
        self.is_overlay() || self.program().is_some_and(|program| program.kind == "KIND_GLARE" || matches!(program.alpha, "ALPHA_TRANSPARENT" | "ALPHA_DIFFUSE"))
    }

    /// The city beyond the streamed cells.
    pub(crate) fn is_far_city(self) -> bool {
        self.program().is_some_and(|program| program.kind == "KIND_FAR")
    }

    pub(crate) fn is_water(self) -> bool {
        self.program().is_some_and(|program| program.normal == "NORMAL_WAVES")
    }

    fn source(self, common: &str) -> String {
        let mut source = common.to_owned();
        for (value, name) in NAMES.iter().enumerate() {
            let _ = writeln!(source, "const {name}: u32 = {value}u;");
        }
        let program = self.program().unwrap_or(LIT);
        for (name, value) in [
            ("KIND", program.kind),
            ("NORMAL", program.normal),
            ("SPECULAR", program.specular),
            ("MIRROR", program.mirror),
            ("ALBEDO", program.albedo),
            ("ALPHA", program.alpha),
        ] {
            let _ = writeln!(source, "const {name}: u32 = {value};");
        }
        let _ = writeln!(source, "const DECAL: bool = {};", program.decal);
        source.push_str(include_str!("skate1_material.wgsl"));
        source
    }
}

pub(super) struct Skate1Pipelines {
    device: wgpu::Device,
    common: String,
    format: wgpu::TextureFormat,
    sample_count: u32,
    mesh_attributes: Vec<wgpu::VertexAttribute>,
    instance_stride: wgpu::BufferAddress,
    pub(super) material_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    made: Mutex<BTreeMap<Skate1Effect, Arc<wgpu::RenderPipeline>>>,
}

impl Skate1Pipelines {
    pub(super) fn new(
        device: &wgpu::Device,
        common: &str,
        (format, sample_count): (wgpu::TextureFormat, u32),
        [globals, resources]: [&wgpu::BindGroupLayout; 2],
        mesh_attributes: &[wgpu::VertexAttribute],
        instance_stride: wgpu::BufferAddress,
    ) -> Self {
        let entries: Vec<_> = (0_u32..)
            .zip(CHANNELS)
            .map(|(binding, &channel)| {
                texture_entry(binding, if channel == "environment" { wgpu::TextureViewDimension::Cube } else { wgpu::TextureViewDimension::D2 })
            })
            .chain((10..13).map(sampler_entry))
            .collect();
        let material_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("skate 1 world material"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("skate 1 world pipeline layout"),
            bind_group_layouts: &[Some(globals), Some(&material_layout), Some(resources)],
            immediate_size: 0,
        });
        Self {
            device: device.clone(),
            common: common.to_owned(),
            format,
            sample_count,
            mesh_attributes: mesh_attributes.to_vec(),
            instance_stride,
            material_layout,
            pipeline_layout,
            made: Mutex::new(BTreeMap::new()),
        }
    }

    pub(super) fn pipeline(&self, effect: Skate1Effect) -> Arc<wgpu::RenderPipeline> {
        let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(made.entry(effect).or_insert_with(|| Arc::new(self.make(effect))))
    }

    fn make(&self, effect: Skate1Effect) -> wgpu::RenderPipeline {
        let shader = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skate 1 world program"),
            source: wgpu::ShaderSource::Wgsl(effect.source(&self.common).into()),
        });
        let kind = effect.program().map_or("SKY", |program| program.kind);
        let target = EffectTarget {
            format: self.format,
            sample_count: self.sample_count,
            write_mask: if effect.is_blended() { wgpu::ColorWrites::COLOR } else { wgpu::ColorWrites::ALL },
            blend: effect.is_blended().then_some(wgpu::BlendState { color: SOURCE_ALPHA_BLEND, alpha: SOURCE_ALPHA_BLEND }),
            raster: if matches!(kind, "KIND_TREE" | "KIND_GLARE") { RasterState::default() } else { RasterState::FRONT },
            mesh_attributes: &self.mesh_attributes,
            instance_stride: self.instance_stride,
            lighting: !effect.is_sky(),
            depth_write: kind != "KIND_GLARE",
        };
        let entry_points = if effect.is_sky() { ["skyVS", "skyPS"] } else { ["worldVS", "worldPS"] };
        effect_pipeline(&self.device, &shader, &self.pipeline_layout, entry_points, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(source: &str, label: &str) {
        let module = wgpu::naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{label}: {}", error.emit_to_string(source)));
        wgpu::naga::valid::Validator::new(wgpu::naga::valid::ValidationFlags::all(), wgpu::naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{label}: {error:?}"));
    }

    #[test]
    fn every_effect_has_a_valid_program() {
        for index in 0..=SKY {
            let effect = Skate1Effect(index);
            validate(&effect.source(super::super::COMMON), &format!("{effect:?}"));
        }
    }

    #[test]
    fn stencilled_effects_are_the_plain_ones() {
        assert_eq!(Skate1Effect::named("stencilenvironmentmap"), Skate1Effect::named("environmentmap"));
        assert!(Skate1Effect::named("occlusion").is_none());
        assert!(Skate1Effect::named("sky").is_some_and(Skate1Effect::is_sky));
        assert!(Skate1Effect::named("decalmap").is_some_and(|effect| effect.is_overlay() && effect.is_blended()));
        assert!(Skate1Effect::named("stenciltree").is_some_and(Skate1Effect::is_cutout));
    }
}

//! PC port addition (labelled, optional; setting "Object Dropper", default Off): the session side
//! of Skate 3's world Object Dropper (`crate::ui::object_dropper`). LB + B in an offline game
//! pins the skater, waits for them to stop and opens the dropper; its `GodHand` cursor and orbit
//! camera, and the props it spawns, holds, places and removes, live here. Placed props are
//! ordinary dynamic objects with Skate 2's physics (user decision) and last for the session only.
//!
//! Evidence: Skate 3's `GodHand` update `sub_8288C310`, camera `sub_8288CE40`, the provider's
//! spawn `sub_82883828` and place `sub_828897E8` (shared notes, "STAGE 1+2 SPEC").
use std::collections::HashMap;

use super::{SelectedLiveError, SelectedLiveSession, SelectedLiveStage};
use crate::{
    living_world_grind_services::dmo_objects::DynamicObjectTransformType,
    physical_player_assembly::PhysicalAssemblyWorld,
    simulation_assembly_backend::constraint_session::physical_island::vehicle::LivingWorldBodyKind,
    ui::object_dropper::{
        CatalogCategory, CatalogItem, CatalogTab, DYNAMIC_OBJECT_LIMIT, Held, Hud, Input, Mode,
        ObjectDropper, Placed, Request, WaitFacts,
    },
    ui::pause_menu::PauseMenuInput,
};

fn error(e: impl std::fmt::Debug) -> SelectedLiveError {
    SelectedLiveError::failed(
        SelectedLiveStage::PreupdateInput,
        format!("object dropper: {e:?}"),
    )
}

fn trace(args: std::fmt::Arguments<'_>) {
    if std::env::var_os("SKATE2_TRACE_OBJECT_DROPPER").is_some() {
        eprintln!("object dropper: {args}");
    }
}

/// Skate 3's `objectdropper` `object_spawner`, `editor_camera` and `editor_cursor`
/// "objectdropper" values (skatercollections, exact values; meanings from the code that reads
/// them, high). PC port: copied here until the port reads Skate 3's tuning Vault at runtime.
mod tuning {
    pub(super) const PLANAR_SPEED: f32 = 0.35;
    pub(super) const ELEVATE_SPEED: f32 = 0.1;
    pub(super) const ELEVATE_RAMP_START: f32 = 0.3;
    pub(super) const ELEVATE_RAMP_STEP: f32 = 0.15;
    pub(super) const ELEVATE_RAMP_MAX: f32 = 3.0;
    pub(super) const ROTATE_SPEED: f32 = 0.04;
    pub(super) const YAW_SPEED: f32 = 0.04;
    pub(super) const PITCH_SPEED: f32 = 0.03;
    pub(super) const ZOOM_SPEED: f32 = 0.7;
    pub(super) const MIN_DISTANCE: f32 = 5.0;
    pub(super) const MAX_DISTANCE: f32 = 40.0;
    /// `godhand_camera_start` `object_spawner` start pitch, degrees.
    pub(super) const START_PITCH: f32 = 40.0;
    /// `editor_camera` pitch limits, degrees either side of the start (hypothesis: relative).
    pub(super) const PITCH_RANGE: f32 = 20.0;
    /// How far the cursor may go from the skater, metres. Skate 3's `editor_cursor` keeps it
    /// within 9 m across and 7 m up or down (`sub_828883D8`); PC port (user feedback): wider, so
    /// a prop can be carried across a spot.
    pub(super) const ANCHOR_RADIUS: f32 = 40.0;
    pub(super) const ANCHOR_HEIGHT: f32 = 15.0;
    /// PC port (user feedback): the orbit camera's distance from the cursor as the dropper opens,
    /// metres (the probe that sets Skate 3's start is not ported).
    pub(super) const START_DISTANCE: f32 = 14.0;
    /// Field of view, degrees (an `editor_camera` value; medium).
    pub(super) const FOV: f32 = 60.0;
    /// Highlight reach around the cursor, metres (hypothesis: Skate 3 tests the cursor volume).
    pub(super) const PICK_RADIUS: f32 = 1.5;
    /// PC port: how far ahead of the skater the cursor starts, metres.
    pub(super) const START_AHEAD: f32 = 5.0;
    /// PC port (labelled): the catalogue's turning preview of the highlighted item, standing in
    /// for Skate 3's preview. Its distance ahead of the camera, metres.
    pub(super) const PREVIEW_DISTANCE: f32 = 3.0;
    /// Its size: the item's longest side, scaled to this, metres.
    pub(super) const PREVIEW_SIZE: f32 = 0.75;
    /// The most a small item is enlarged.
    pub(super) const PREVIEW_MAX_SCALE: f32 = 2.0;
    /// Where it stands across the view, from the centre to the right edge (0..1).
    pub(super) const PREVIEW_ACROSS: f32 = 0.45;
    /// Where it stands up the view, from the centre to the top edge (-1..1).
    pub(super) const PREVIEW_UP: f32 = 0.1;
    /// Turn speed, radians per second.
    pub(super) const PREVIEW_SPIN: f32 = 1.2;
    /// Its entity id in the visual snapshot: none of the world's own.
    pub(super) const PREVIEW_ENTITY: u32 = u32::MAX;
}

/// The dropper's session state.
pub(super) struct DropperSession {
    screen: ObjectDropper,
    cursor: [f32; 3],
    /// The cursor stays near this point (`editor_cursor`'s keep-near-anchor).
    anchor: [f32; 3],
    yaw: f32,
    pitch: f32,
    distance: f32,
    elevate_ramp: f32,
    held: Option<u32>,
    held_yaw: f32,
    /// Where a picked-up prop came from: B puts it back there.
    held_start: Option<[f32; 16]>,
    placed: Vec<u32>,
    highlighted: Option<u32>,
    last_position: Option<[f32; 3]>,
    /// The dropper's camera was the one submitted last frame (a change is a hard cut).
    camera_shown: bool,
    /// The catalogue's turning preview of the highlighted item (PC port), drawn only.
    preview: Option<crate::SelectedDynamicObjectVisual>,
    preview_spin: f32,
    /// L3 was held last frame (its press is an edge).
    l3_was_held: bool,
}

const fn translation(position: [f32; 3]) -> [f32; 16] {
    [
        1.0,
        0.0,
        0.0,
        0.0, //
        0.0,
        1.0,
        0.0,
        0.0, //
        0.0,
        0.0,
        1.0,
        0.0, //
        position[0],
        position[1],
        position[2],
        1.0,
    ]
}

fn object_transform(position: [f32; 3], yaw: f32) -> [f32; 16] {
    let (sin, cos) = yaw.sin_cos();
    let mut matrix = translation(position);
    matrix[0] = cos;
    matrix[2] = -sin;
    matrix[8] = sin;
    matrix[10] = cos;
    matrix
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length > f32::EPSILON {
        v.map(|x| x / length)
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

impl DropperSession {
    fn new(tabs: Vec<CatalogTab>) -> Self {
        Self {
            screen: ObjectDropper::new(tabs),
            cursor: [0.0; 3],
            anchor: [0.0; 3],
            yaw: 0.0,
            pitch: tuning::START_PITCH.to_radians(),
            distance: tuning::START_DISTANCE,
            elevate_ramp: tuning::ELEVATE_RAMP_START,
            held: None,
            held_yaw: 0.0,
            held_start: None,
            placed: Vec::new(),
            highlighted: None,
            last_position: None,
            camera_shown: false,
            preview: None,
            preview_spin: 0.0,
            l3_was_held: false,
        }
    }

    /// The orbit camera's eye.
    fn eye(&self) -> [f32; 3] {
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        [
            self.cursor[0] - self.distance * cos_pitch * sin_yaw,
            self.cursor[1] + self.distance * sin_pitch,
            self.cursor[2] - self.distance * cos_pitch * cos_yaw,
        ]
    }

    /// The camera as a NIS camera matrix: right, up, heading, position rows.
    fn camera_matrix(&self) -> [f32; 16] {
        let eye = self.eye();
        let heading = normalize(std::array::from_fn(|i| self.cursor[i] - eye[i]));
        let right = normalize(cross([0.0, 1.0, 0.0], heading));
        let up = cross(heading, right);
        [
            right[0], right[1], right[2], 0.0, //
            up[0], up[1], up[2], 0.0, //
            heading[0], heading[1], heading[2], 0.0, //
            eye[0], eye[1], eye[2], 1.0,
        ]
    }

    /// `sub_8288C310` (analog move) and `sub_8288CE40` (camera), once a frame in `FreeCam` and
    /// Manipulate. The stick is cubed as input.cfg's curve does; `dpad` is the D-pad held (up,
    /// down, left, right), which Skate 3's `ElevateUp/Down` and `ZoomIn/Out` read.
    fn update_hand(&mut self, input: &PauseMenuInput, dpad: [bool; 4], rotating: bool) {
        let [dpad_up, dpad_down, dpad_left, dpad_right] = dpad;
        let options = self.screen.options;
        let t = ((self.distance - tuning::MIN_DISTANCE)
            / (tuning::MAX_DISTANCE - tuning::MIN_DISTANCE))
            .clamp(0.0, 1.0);
        // Hypothesis: the 8-point zoom curve is taken as 1 + t until it is read.
        let scale = (1.0 + t) * options.cursor_speed;
        let stick = [input.morph_axis.powi(3), input.left_stick_y.powi(3)];
        if rotating {
            self.held_yaw += tuning::ROTATE_SPEED * stick[0];
        } else {
            // Forward is the camera's heading across the ground, (sin, cos) of its yaw; the
            // screen's right is heading x up, (-cos, sin): the producer projection's negative X
            // scale shows the camera matrix's first row on the left.
            let (sin, cos) = self.yaw.sin_cos();
            let speed = tuning::PLANAR_SPEED * scale;
            let before = self.cursor;
            self.cursor[0] += speed * (-cos * stick[0] + sin * stick[1]);
            self.cursor[2] += speed * (sin * stick[0] + cos * stick[1]);
            if stick != [0.0, 0.0] {
                let moved = [self.cursor[0] - before[0], self.cursor[2] - before[2]];
                trace(format_args!(
                    "hand: stick {stick:?} moves screen-right {:.3}, forward {:.3}",
                    moved[0] * -cos + moved[1] * sin,
                    moved[0] * sin + moved[1] * cos,
                ));
            }
        }
        let elevate = f32::from(i8::from(dpad_up) - i8::from(dpad_down));
        if elevate == 0.0 {
            self.elevate_ramp = tuning::ELEVATE_RAMP_START;
        } else {
            self.cursor[1] += tuning::ELEVATE_SPEED * scale * self.elevate_ramp * elevate;
            self.elevate_ramp =
                (self.elevate_ramp + tuning::ELEVATE_RAMP_STEP).min(tuning::ELEVATE_RAMP_MAX);
        }
        // Keep the cursor near the anchor.
        let dx = self.cursor[0] - self.anchor[0];
        let dz = self.cursor[2] - self.anchor[2];
        let horizontal = dx.hypot(dz);
        if horizontal > tuning::ANCHOR_RADIUS {
            let k = tuning::ANCHOR_RADIUS / horizontal;
            self.cursor[0] = self.anchor[0] + dx * k;
            self.cursor[2] = self.anchor[2] + dz * k;
        }
        self.cursor[1] = self.cursor[1].clamp(
            self.anchor[1] - tuning::ANCHOR_HEIGHT,
            self.anchor[1] + tuning::ANCHOR_HEIGHT,
        );
        // Camera: the dominant right-stick direction only.
        let [rx, ry] = input.right_stick.map(|v| v.powi(3));
        if rx.abs() >= ry.abs() {
            self.yaw -= tuning::YAW_SPEED * options.yaw_sign() * rx;
        } else {
            let start = tuning::START_PITCH.to_radians();
            let range = tuning::PITCH_RANGE.to_radians();
            self.pitch = (self.pitch - tuning::PITCH_SPEED * options.pitch_sign() * ry)
                .clamp(start - range, start + range);
        }
        let zoom = f32::from(i8::from(dpad_left) - i8::from(dpad_right));
        self.distance = (self.distance + tuning::ZOOM_SPEED * zoom)
            .clamp(tuning::MIN_DISTANCE, tuning::MAX_DISTANCE);
    }
}

/// Skate 3's dropper catalogue, or an empty one (no names) when Skate 3 is not linked.
fn skate3_catalogue() -> crate::skate3::object_catalogue::ObjectCatalogue {
    match crate::skate3::linked().map(|data| data.object_catalogue()) {
        Some(Ok(catalogue)) => catalogue,
        Some(Err(reason)) => {
            eprintln!("Object Dropper: Skate 3's catalogue names are unavailable: {reason}");
            crate::skate3::object_catalogue::ObjectCatalogue::default()
        }
        None => crate::skate3::object_catalogue::ObjectCatalogue::default(),
    }
}

/// The Skate 2 tab (PC port addition, labelled): every dynamic-object model of Skate 2's main
/// DMO bank. The bank carries no names; the props Skate 3 reused take their category and name
/// from Skate 3's dropper catalogue (`skate3::object_catalogue`, by the shared model id). The rest
/// go under "Other", named after their textures (`object_dropper_names`).
fn skate2_tab(
    world: &PhysicalAssemblyWorld,
    catalogue: &crate::skate3::object_catalogue::ObjectCatalogue,
    texture_names: &HashMap<(u64, u32), String>,
) -> Result<CatalogTab, SelectedLiveError> {
    let living = world
        .grind_services
        .living_world()
        .lock()
        .map_err(|_| error("living world lock"))?;
    let items = living
        .dmo_models
        .dynamic_object_models()
        .map(|model| {
            let (category, name) = catalogue.props.get(&model.model_id).map_or_else(
                || {
                    let key = (
                        model.asset.plan().static_plan().asset().decoded.asset_id,
                        model.render_model.entry_index(),
                    );
                    let name = texture_names
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| format!("Object {:08X}", model.model_id >> 32));
                    (OTHER.to_owned(), name)
                },
                |prop| (prop.category.clone(), prop.name.clone()),
            );
            (category, CatalogItem { name, model_id: model.model_id })
        })
        .collect();
    drop(living);
    Ok(tab("Skate 2", catalogue, items))
}

/// The Skate 3 tab (PC port addition, labelled): Skate 3's dropper catalogue, each prop whose
/// model is held, as Skate 3 groups and names it. The props Skate 3 shares with Skate 2 spawn
/// Skate 2's model; the rest come from Skate 3's own DMO bank (`skate3::dmo_bank`), loaded beside
/// Skate 2's when the setting is on and Skate 3 is linked. Bank models the catalogue does not list
/// go under "Other". Without Skate 3 the tab is empty and the games menu shows it as unavailable.
fn skate3_tab(
    world: &PhysicalAssemblyWorld,
    catalogue: &crate::skate3::object_catalogue::ObjectCatalogue,
) -> Result<CatalogTab, SelectedLiveError> {
    let living = world
        .grind_services
        .living_world()
        .lock()
        .map_err(|_| error("living world lock"))?;
    let mut items: Vec<(String, CatalogItem)> = catalogue
        .props
        .iter()
        .filter(|(id, _)| living.dmo_models.dropper_model(**id).is_some())
        .map(|(id, prop)| {
            (
                prop.category.clone(),
                CatalogItem { name: prop.name.clone(), model_id: *id },
            )
        })
        .collect();
    items.extend(
        living
            .dmo_models
            .skate3_models()
            .filter(|model| !catalogue.props.contains_key(&model.model_id))
            .map(|model| {
                (
                    OTHER.to_owned(),
                    CatalogItem {
                        name: format!("Object {:08X}", model.model_id >> 32),
                        model_id: model.model_id,
                    },
                )
            }),
    );
    drop(living);
    Ok(tab("Skate 3", catalogue, items))
}

/// One tab: the items grouped by category in the catalogue's order ("Other" last), each sorted
/// by name with repeated names numbered.
fn tab(
    name: &str,
    catalogue: &crate::skate3::object_catalogue::ObjectCatalogue,
    items: Vec<(String, CatalogItem)>,
) -> CatalogTab {
    let mut by_category: HashMap<String, Vec<CatalogItem>> = HashMap::new();
    for (category, item) in items {
        by_category.entry(category).or_default().push(item);
    }
    let order = catalogue
        .categories
        .iter()
        .cloned()
        .chain(std::iter::once(OTHER.to_owned()));
    let mut categories = Vec::new();
    for category in order {
        let Some(mut items) = by_category.remove(&category) else {
            continue;
        };
        items.sort_by(|a, b| a.name.cmp(&b.name));
        number_repeats(&mut items);
        categories.push(CatalogCategory { name: category, items });
    }
    if std::env::var_os("SKATE2_TRACE_OBJECT_DROPPER").is_some() {
        for category in &categories {
            eprintln!(
                "object dropper: {name} {} ({}): {}",
                category.name,
                category.items.len(),
                category
                    .items
                    .iter()
                    .map(|i| format!("{} {:016x}", i.name, i.model_id))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    CatalogTab {
        name: name.into(),
        categories,
    }
}

/// The preview's draw: the model scaled to [`tuning::PREVIEW_SIZE`], turned by `spin` and
/// centred in front of the camera (rows: right, up, heading, eye) to the right of the list.
fn preview_visual(
    model: &crate::living_world_grind_services::dmo_models::LwDynamicObjectModel,
    camera: &[f32; 16],
    spin: f32,
    fov_degrees: f32,
) -> crate::SelectedDynamicObjectVisual {
    // The `right` row points to the screen's left (the matrix is the NIS camera's), so the
    // preview steps against it.
    let row = |i: usize| [camera[i * 4], camera[i * 4 + 1], camera[i * 4 + 2]];
    let (right, up, heading, eye) = (row(0), row(1), row(2), row(3));
    let size: [f32; 3] = std::array::from_fn(|i| model.bbox_max[i] - model.bbox_min[i]);
    let centre: [f32; 3] =
        std::array::from_fn(|i| f32::midpoint(model.bbox_max[i], model.bbox_min[i]));
    let longest = size.iter().copied().fold(0.0_f32, f32::max).max(0.01);
    let scale = (tuning::PREVIEW_SIZE / longest).min(tuning::PREVIEW_MAX_SCALE);
    let (turn_sin, turn_cos) = spin.sin_cos();
    let axes = [
        [turn_cos * scale, 0.0, -turn_sin * scale],
        [0.0, scale, 0.0],
        [turn_sin * scale, 0.0, turn_cos * scale],
    ];
    let tan_up = (fov_degrees.to_radians() * 0.5).tan();
    let tan_across = tan_up * 16.0 / 9.0;
    let d = tuning::PREVIEW_DISTANCE;
    let anchor: [f32; 3] = std::array::from_fn(|i| {
        eye[i] + heading[i] * d - right[i] * tuning::PREVIEW_ACROSS * tan_across * d
            + up[i] * tuning::PREVIEW_UP * tan_up * d
    });
    let origin: [f32; 3] = std::array::from_fn(|i| {
        anchor[i] - (centre[0] * axes[0][i] + centre[1] * axes[1][i] + centre[2] * axes[2][i])
    });
    crate::SelectedDynamicObjectVisual {
        entity_id: tuning::PREVIEW_ENTITY,
        asset_id: model.asset.plan().static_plan().asset().decoded.asset_id,
        render_model_entry: model.render_model.entry_index(),
        part_transform: [
            axes[0][0], axes[0][1], axes[0][2], 0.0, //
            axes[1][0], axes[1][1], axes[1][2], 0.0, //
            axes[2][0], axes[2][1], axes[2][2], 0.0, //
            origin[0], origin[1], origin[2], 1.0,
        ],
        opacity_parameters: crate::LivingWorldOpacityParameters::default(),
        opacity_settings: crate::LivingWorldOpacitySettings {
            enabled: false,
            fade_in_frames: 0.0,
        },
        simulation_center_velocity: [0.0; 4],
    }
}

/// The category of the Skate 2 props Skate 3's catalogue does not name.
const OTHER: &str = "Other";

/// Two models of one name (variants of a prop) read `Name 1`, `Name 2`.
fn number_repeats(items: &mut [CatalogItem]) {
    let mut start = 0;
    while start < items.len() {
        let end = start
            + items[start..]
                .iter()
                .take_while(|i| i.name == items[start].name)
                .count();
        if end - start > 1 {
            for (n, item) in items[start..end].iter_mut().enumerate() {
                item.name = format!("{} {}", item.name, n + 1);
            }
        }
        start = end;
    }
}

/// Hand-prop drive while held (`SetHandProp` 0x82e7b418's DMO half): the body follows its target
/// transform, without gravity, in group 15; letting go returns it to physics in its mass group
/// (`ReleaseHandPropToPhysics` 0x82e700d0).
fn set_held(
    world: &mut PhysicalAssemblyWorld,
    id: u32,
    held: bool,
) -> Result<(), SelectedLiveError> {
    let owner = std::sync::Arc::clone(world.grind_services.living_world());
    let mut living = owner.lock().map_err(|_| error("living world lock"))?;
    let Some(object) = living
        .dmo_objects
        .as_deref_mut()
        .and_then(|objects| objects.object_mut(id))
    else {
        return Ok(());
    };
    let group = if held {
        object.transform_type = DynamicObjectTransformType::HandProp;
        object.collision_ignore_gravity = true;
        15
    } else {
        object.transform_type = DynamicObjectTransformType::Physics;
        object.collision_ignore_gravity = false;
        if object.model.mass >= 5.5 { 14 } else { 16 }
    };
    world
        .try_set_living_world_collision_group(LivingWorldBodyKind::Dmo, &object.body, group)
        .map_err(error)?;
    object.group = group;
    Ok(())
}

fn set_target(
    world: &PhysicalAssemblyWorld,
    id: u32,
    transform: [f32; 16],
) -> Result<(), SelectedLiveError> {
    let mut living = world
        .grind_services
        .living_world()
        .lock()
        .map_err(|_| error("living world lock"))?;
    if let Some(object) = living
        .dmo_objects
        .as_deref_mut()
        .and_then(|objects| objects.object_mut(id))
    {
        if object.is_set_as_hand_prop() {
            object.target_transform = transform;
        }
    }
    Ok(())
}

/// `sub_82889940` with the Collision option: the held prop overlaps no other dynamic object.
fn placement_clear(world: &PhysicalAssemblyWorld, id: u32) -> Result<bool, SelectedLiveError> {
    let living = world
        .grind_services
        .living_world()
        .lock()
        .map_err(|_| error("living world lock"))?;
    let Some(objects) = living.dmo_objects.as_deref() else {
        return Ok(true);
    };
    let Some(object) = objects.object(id) else {
        return Ok(true);
    };
    let bodies = world
        .try_model_volume_test_dynamic_objects(&object.model, object.target_transform)
        .map_err(error)?;
    Ok(bodies.iter().all(|body| objects.owner_of(body) == id))
}

impl<T, C> SelectedLiveSession<T, C> {
    /// An open dropper (past its wait) takes the pad's front-end input.
    pub(super) fn object_dropper_captures(&self) -> bool {
        self.object_dropper
            .as_ref()
            .is_some_and(|d| !matches!(d.screen.mode, Mode::Closed | Mode::Waiting { .. }))
    }

    /// LB's quick menu shows the B Object Dropper row: the setting is on with Skate 3 linked,
    /// offline, out of the main menu, and the dropper is closed.
    pub(super) fn object_dropper_offered(&self) -> bool {
        crate::ui::gameplay_modes::object_dropper()
            && self.online.game.is_none()
            && self.main_menu.is_none()
            && self
                .object_dropper
                .as_ref()
                .is_none_or(|d| matches!(d.screen.mode, Mode::Closed))
    }

    /// The dropper's camera, for the visual snapshot.
    pub(super) fn object_dropper_camera(&self) -> Option<crate::nis::manager::NisCamera> {
        let dropper = self
            .object_dropper
            .as_ref()
            .filter(|_| self.object_dropper_captures())?;
        let near_plane = self
            .inner
            .world
            .as_ref()?
            .local
            .try_camera_producer_projection()
            .ok()?
            .near_plane;
        Some(crate::nis::manager::NisCamera {
            matrix: Some(dropper.camera_matrix()),
            fov: tuning::FOV * crate::ui::options::field_of_view_scale(),
            near_plane,
        })
    }

    /// The submitted presentation camera while the dropper is open: its orbit camera, held
    /// still between ticks, with a hard cut as it opens and closes.
    pub(super) fn object_dropper_camera_submission(
        &mut self,
        camera: &mut crate::presentation_restore::camera::CameraSubmission,
    ) {
        let view = self.object_dropper_camera();
        let Some(dropper) = self.object_dropper.as_mut() else {
            return;
        };
        let shown = view.is_some();
        let cut = shown != dropper.camera_shown;
        dropper.camera_shown = shown;
        for frame in &mut camera.frames {
            if let Some(view) = view.and_then(|view| view.matrix.map(|matrix| (matrix, view.fov))) {
                let matrix = crate::skeleton_root_transforms::SkeletonRootMatrix::known(view.0);
                frame.matrix = matrix;
                frame.previous_matrix = matrix;
                frame.velocity =
                    crate::skeleton_root_transforms::SkeletonRootVector::known([0.0; 4]);
                frame.angular_velocity =
                    crate::skeleton_root_transforms::SkeletonRootVector::known([0.0; 4]);
                frame.field_of_view = view.1;
            }
            frame.hard_cut |= cut;
        }
    }

    /// The dropper's HUD (PC port), `None` while it is closed.
    pub fn object_dropper_hud(&self) -> Option<Hud> {
        let dropper = self.object_dropper.as_ref()?;
        dropper.screen.hud(dropper.highlighted.is_some())
    }

    /// One frame. `open` is LB held with B pressed (the LB list's B row); `blocked` is a pause,
    /// hub or popup over the game.
    #[expect(
        clippy::too_many_lines,
        reason = "one per-frame dropper step, kept in Skate 3 order"
    )]
    pub(super) fn update_object_dropper(
        &mut self,
        input: PauseMenuInput,
        lb_held: bool,
        pad: crate::ui::object_dropper::DropperPad,
        open: bool,
        blocked: bool,
        dt: f32,
    ) -> Result<(), SelectedLiveError> {
        let enabled = crate::ui::gameplay_modes::object_dropper()
            && self.online.game.is_none()
            && self.main_menu.is_none();
        if self.object_dropper.is_none() {
            if !(enabled && open && !blocked) {
                return Ok(());
            }
            // The props Skate 3 does not name are named after their textures (PC port).
            let texture_names = self
                .inner
                .assets
                .as_ref()
                .map(|assets| super::object_dropper_names::texture_names(&assets.mounts))
                .transpose()
                .unwrap_or_else(|reason| {
                    eprintln!("Object Dropper: Skate 2 prop names are unavailable: {reason}");
                    None
                })
                .unwrap_or_default();
            let catalogue = skate3_catalogue();
            let tabs = self
                .inner
                .try_with_selected_queued_frame(|frame, _, _| -> Result<_, SelectedLiveError> {
                    Ok(vec![
                        skate2_tab(frame.world, &catalogue, &texture_names)?,
                        skate3_tab(frame.world, &catalogue)?,
                    ])
                })
                .map_err(error)??;
            self.object_dropper = Some(Box::new(DropperSession::new(tabs)));
        }
        let position = {
            let player = self
                .inner
                .player
                .as_ref()
                .ok_or_else(|| error("player absent"))?;
            let actor = player
                .selected
                .actor
                .as_deref()
                .ok_or_else(|| error("Actor absent"))?;
            super::local_skater_position(self.inner.world.as_ref().map(|w| &w.world), actor)?
        };
        let bailed = {
            let player = self
                .inner
                .player
                .as_ref()
                .ok_or_else(|| error("player absent"))?;
            let actor = player
                .selected
                .actor
                .as_deref()
                .ok_or_else(|| error("Actor absent"))?;
            let physical = actor.cached_physical_allocation().map_err(error)?;
            let output = physical
                .owner()
                .phys_out()
                .lock()
                .map_err(|_| error("PhysOut lock"))?;
            output.try_state_output().map_err(error)?.is_wiping_out
        };
        let dropper = self.object_dropper.as_mut().expect("created above");
        // Props that are gone (a map change, a reset) leave the session's list.
        let existing = self
            .inner
            .try_with_selected_queued_frame(|frame, _, _| -> Result<Vec<u32>, SelectedLiveError> {
                let living = frame
                    .world
                    .grind_services
                    .living_world()
                    .lock()
                    .map_err(|_| error("living world lock"))?;
                Ok(living
                    .dmo_objects
                    .as_deref()
                    .map_or_else(Vec::new, |objects| {
                        objects
                            .ids()
                            .into_iter()
                            .filter(|&id| objects.object(id).is_some_and(|o| o.dropped))
                            .collect()
                    }))
            })
            .map_err(error)??;
        let before = dropper.placed.len();
        dropper.placed.retain(|id| existing.contains(id));
        if dropper.held.is_some_and(|id| !existing.contains(&id)) {
            dropper.held = None;
        }
        if before > 0
            && dropper.placed.is_empty()
            && dropper.held.is_none()
            && matches!(dropper.screen.mode, Mode::Closed)
        {
            dropper.screen.clear_history();
        }
        if open && enabled && !blocked && matches!(dropper.screen.mode, Mode::Closed) {
            trace(format_args!("LB + B: waiting for the skater to stop"));
            dropper.screen.request_open();
            dropper.last_position = None;
        }
        if let Mode::Waiting { .. } = dropper.screen.mode {
            let speed_squared = dropper.last_position.map_or(f32::MAX, |last| {
                (0..3)
                    .map(|i| (position[i] - last[i]) / dt)
                    .map(|v| v * v)
                    .sum()
            });
            dropper.last_position = Some(position);
            // The camera-start probe (`sub_82515A38`) is not ported: the start is above the skater.
            dropper.screen.update_wait(
                WaitFacts {
                    speed_squared,
                    bailed,
                    camera_start: true,
                },
                dt,
            );
            if !matches!(dropper.screen.mode, Mode::Waiting { .. } | Mode::Closed) {
                // PC port: the camera-start probe is not ported. The orbit starts facing the
                // game camera's heading, the cursor a little ahead of the skater.
                let forward = self
                    .inner
                    .world
                    .as_ref()
                    .and_then(|world| world.local.try_camera_producer_projection().ok())
                    .map_or([0.0, 0.0, 1.0], |projection| {
                        projection.camera_matrix.columns()[2].xyz
                    });
                let dropper = self.object_dropper.as_mut().expect("created above");
                dropper.yaw = forward[0].atan2(forward[2]);
                dropper.pitch = tuning::START_PITCH.to_radians();
                let (sin, cos) = dropper.yaw.sin_cos();
                dropper.cursor = [
                    position[0] + tuning::START_AHEAD * sin,
                    position[1],
                    position[2] + tuning::START_AHEAD * cos,
                ];
                dropper.anchor = position;
                trace(format_args!("opened at {position:?}, yaw {}", dropper.yaw));
            }
        } else if self.object_dropper_captures() && !blocked {
            let dropper = self.object_dropper.as_mut().expect("created above");
            let l3 = pad.left_stick_in && !dropper.l3_was_held;
            dropper.l3_was_held = pad.left_stick_in;
            let rotating =
                matches!(dropper.screen.mode, Mode::Manipulate { .. }) && input.triggers[1] > 0.5;
            if matches!(dropper.screen.mode, Mode::FreeCam | Mode::Manipulate { .. }) {
                dropper.update_hand(&input, pad.dpad, rotating);
            }
            let screen_input = Input {
                lb_held,
                a: input.select,
                b: input.cancel,
                x: input.misc,
                y: input.option,
                start: input.start,
                back: input.back,
                up: input.dpad_up || input.up,
                down: input.dpad_down || input.down,
                left: input.dpad_left || input.left,
                right: input.dpad_right || input.right,
                lt: input.left_shift,
                rt: input.right_shift,
                rt_held: input.triggers[1] > 0.5,
                l3,
            };
            // In FreeCam and Manipulate the D-pad moves the cursor and camera, not a menu.
            let screen_input =
                if matches!(dropper.screen.mode, Mode::FreeCam | Mode::Manipulate { .. }) {
                    Input {
                        up: false,
                        down: false,
                        left: false,
                        right: false,
                        ..screen_input
                    }
                } else {
                    screen_input
                };
            let cursor = dropper.cursor;
            let held = dropper.held;
            let placed = dropper.placed.clone();
            let (highlighted, layout) = self
                .inner
                .try_with_selected_queued_frame(|frame, _, _| -> Result<_, SelectedLiveError> {
                    let living = frame
                        .world
                        .grind_services
                        .living_world()
                        .lock()
                        .map_err(|_| error("living world lock"))?;
                    let highlighted = living.dmo_objects.as_deref().and_then(|objects| {
                        placed
                            .iter()
                            .filter(|&&id| Some(id) != held)
                            .filter_map(|&id| objects.object(id).map(|o| (id, o.transform)))
                            .map(|(id, t)| (id, (t[12] - cursor[0]).hypot(t[14] - cursor[2])))
                            .filter(|(_, d)| *d <= tuning::PICK_RADIUS)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(id, _)| id)
                    });
                    drop(living);
                    let dropper_layout = self_layout(frame.world, &placed, held)?;
                    Ok((highlighted, dropper_layout))
                })
                .map_err(error)??;
            let dropper = self.object_dropper.as_mut().expect("created above");
            dropper.highlighted = highlighted;
            let before = dropper.screen.mode;
            dropper
                .screen
                .update(screen_input, highlighted.is_some(), &layout);
            if dropper.screen.mode != before {
                trace(format_args!("{before:?} -> {:?}", dropper.screen.mode));
            }
        }
        self.apply_object_dropper_requests()?;
        self.update_object_dropper_preview(dt)?;
        // The held prop follows the cursor.
        if let Some(dropper) = self.object_dropper.as_ref()
            && let Some(id) = dropper.held
        {
            let transform = object_transform(dropper.cursor, dropper.held_yaw);
            self.inner
                .try_with_selected_queued_frame(|frame, _, _| {
                    set_target(frame.world, id, transform)
                })
                .map_err(error)??;
        }
        Ok(())
    }

    /// The catalogue preview: the highlighted item turning beside the list, in front of the
    /// dropper camera.
    fn update_object_dropper_preview(&mut self, dt: f32) -> Result<(), SelectedLiveError> {
        let Some(dropper) = self.object_dropper.as_mut() else {
            return Ok(());
        };
        let Some(model_id) = dropper.screen.highlighted_item() else {
            dropper.preview = None;
            dropper.preview_spin = 0.0;
            return Ok(());
        };
        dropper.preview_spin =
            (dropper.preview_spin + dt * tuning::PREVIEW_SPIN) % std::f32::consts::TAU;
        let camera = dropper.camera_matrix();
        let spin = dropper.preview_spin;
        let fov = tuning::FOV * crate::ui::options::field_of_view_scale();
        let preview = self
            .inner
            .try_with_selected_queued_frame(|frame, _, _| -> Result<_, SelectedLiveError> {
                let living = frame
                    .world
                    .grind_services
                    .living_world()
                    .lock()
                    .map_err(|_| error("living world lock"))?;
                Ok(living
                    .dmo_models
                    .dropper_model(model_id)
                    .map(|model| preview_visual(model, &camera, spin, fov)))
            })
            .map_err(error)??;
        if let Some(dropper) = self.object_dropper.as_mut() {
            dropper.preview = preview;
        }
        Ok(())
    }

    /// The catalogue preview to draw this frame (PC port), if any.
    pub(super) fn object_dropper_preview(&self) -> Option<crate::SelectedDynamicObjectVisual> {
        self.object_dropper.as_ref()?.preview
    }

    #[expect(clippy::too_many_lines, reason = "one arm per screen request")]
    fn apply_object_dropper_requests(&mut self) -> Result<(), SelectedLiveError> {
        let Some(dropper) = self.object_dropper.as_mut() else {
            return Ok(());
        };
        let requests = std::mem::take(&mut dropper.screen.requests);
        for request in requests {
            trace(format_args!("{request:?}"));
            match request {
                Request::Sound(_) => {}
                Request::Pin(pin) => {
                    let player = self
                        .inner
                        .player
                        .as_ref()
                        .ok_or_else(|| error("player absent"))?;
                    let actor = player
                        .selected
                        .actor
                        .as_deref()
                        .ok_or_else(|| error("Actor absent"))?;
                    actor.try_set_pinned(pin).map_err(error)?;
                }
                Request::Snapshot => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    let (placed, held) = (dropper.placed.clone(), dropper.held);
                    let layout = self
                        .inner
                        .try_with_selected_queued_frame(|frame, _, _| {
                            self_layout(frame.world, &placed, held)
                        })
                        .map_err(error)??;
                    self.object_dropper
                        .as_mut()
                        .expect("checked")
                        .screen
                        .push_undo(layout);
                }
                Request::Spawn { model_id } => self.dropper_spawn(model_id, true)?,
                Request::Clone => {
                    let dropper = self.object_dropper.as_ref().expect("checked");
                    if let Some(id) = dropper.highlighted {
                        let model = self
                            .inner
                            .try_with_selected_queued_frame(
                                |frame, _, _| -> Result<Option<u64>, SelectedLiveError> {
                                    let living = frame
                                        .world
                                        .grind_services
                                        .living_world()
                                        .lock()
                                        .map_err(|_| error("living world lock"))?;
                                    Ok(living
                                        .dmo_objects
                                        .as_deref()
                                        .and_then(|o| o.object(id))
                                        .map(|o| o.model.model_id))
                                },
                            )
                            .map_err(error)??;
                        if let Some(model_id) = model {
                            self.dropper_spawn(model_id, true)?;
                        }
                    }
                }
                Request::PickUp => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    if let Some(id) = dropper.highlighted {
                        dropper.held = Some(id);
                        let start = self
                            .inner
                            .try_with_selected_queued_frame(
                                |frame, _, _| -> Result<Option<[f32; 16]>, SelectedLiveError> {
                                    set_held(frame.world, id, true)?;
                                    let living = frame
                                        .world
                                        .grind_services
                                        .living_world()
                                        .lock()
                                        .map_err(|_| error("living world lock"))?;
                                    Ok(living
                                        .dmo_objects
                                        .as_deref()
                                        .and_then(|o| o.object(id))
                                        .map(|o| o.transform))
                                },
                            )
                            .map_err(error)??;
                        let dropper = self.object_dropper.as_mut().expect("checked");
                        dropper.held_start = start;
                        if let Some(t) = start {
                            dropper.cursor = [t[12], t[13], t[14]];
                            dropper.held_yaw = t[8].atan2(t[10]);
                        }
                    }
                }
                Request::Delete => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    let target = dropper.held.take().or(dropper.highlighted);
                    if let Some(id) = target {
                        dropper.placed.retain(|&p| p != id);
                        self.dropper_remove(&[id])?;
                    }
                }
                Request::Place { keep_clone } => {
                    let dropper = self.object_dropper.as_ref().expect("checked");
                    let collision = dropper
                        .screen
                        .options
                        .has(crate::ui::object_dropper::option_bits::COLLISION);
                    if let Some(id) = dropper.held {
                        let clear = !collision
                            || self
                                .inner
                                .try_with_selected_queued_frame(|frame, _, _| {
                                    placement_clear(frame.world, id)
                                })
                                .map_err(error)??;
                        if clear {
                            self.inner
                                .try_with_selected_queued_frame(|frame, _, _| {
                                    set_held(frame.world, id, false)
                                })
                                .map_err(error)??;
                            let dropper = self.object_dropper.as_mut().expect("checked");
                            dropper.held = None;
                            dropper.held_start = None;
                            if keep_clone {
                                let model_id = self
                                    .inner
                                    .try_with_selected_queued_frame(
                                        |frame, _, _| -> Result<Option<u64>, SelectedLiveError> {
                                            let living = frame
                                                .world
                                                .grind_services
                                                .living_world()
                                                .lock()
                                                .map_err(|_| error("living world lock"))?;
                                            Ok(living
                                                .dmo_objects
                                                .as_deref()
                                                .and_then(|o| o.object(id))
                                                .map(|o| o.model.model_id))
                                        },
                                    )
                                    .map_err(error)??;
                                if let Some(model_id) = model_id {
                                    self.dropper_spawn(model_id, true)?;
                                }
                            }
                        } else {
                            // Invalid spot: nothing is placed and the prop stays in the hand.
                            let dropper = self.object_dropper.as_mut().expect("checked");
                            dropper.screen.mode = Mode::Manipulate {
                                held: Held::New,
                                rotating: false,
                            };
                        }
                    }
                }
                Request::LetGo { remove } => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    if let Some(id) = dropper.held.take() {
                        let start = dropper.held_start.take();
                        if remove {
                            dropper.placed.retain(|&p| p != id);
                            self.dropper_remove(&[id])?;
                        } else {
                            if let Some(start) = start {
                                self.inner
                                    .try_with_selected_queued_frame(|frame, _, _| {
                                        set_target(frame.world, id, start)
                                    })
                                    .map_err(error)??;
                            }
                            self.inner
                                .try_with_selected_queued_frame(|frame, _, _| {
                                    set_held(frame.world, id, false)
                                })
                                .map_err(error)??;
                        }
                    }
                }
                Request::ResetObject => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    dropper.held_yaw = 0.0;
                }
                Request::ResetAll => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    let mut ids = std::mem::take(&mut dropper.placed);
                    ids.extend(dropper.held.take());
                    self.dropper_remove(&ids)?;
                }
                Request::Restore(layout) => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    let mut ids = std::mem::take(&mut dropper.placed);
                    ids.extend(dropper.held.take());
                    self.dropper_remove(&ids)?;
                    for placed in layout {
                        self.dropper_spawn_at(placed.model_id, &placed.transform)?;
                    }
                }
                Request::Exit => {
                    let dropper = self.object_dropper.as_mut().expect("checked");
                    if let Some(id) = dropper.held.take() {
                        dropper.placed.retain(|&p| p != id);
                        self.dropper_remove(&[id])?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Spawns a prop at the cursor into the hand.
    fn dropper_spawn(&mut self, model_id: u64, into_hand: bool) -> Result<(), SelectedLiveError> {
        let dropper = self.object_dropper.as_ref().expect("dropper open");
        let transform = object_transform(dropper.cursor, dropper.held_yaw);
        let Some(id) = self.dropper_spawn_at(model_id, &transform)? else {
            self.object_dropper
                .as_mut()
                .expect("dropper open")
                .screen
                .spawn_refused();
            return Ok(());
        };
        if into_hand {
            self.inner
                .try_with_selected_queued_frame(|frame, _, _| set_held(frame.world, id, true))
                .map_err(error)??;
            let dropper = self.object_dropper.as_mut().expect("dropper open");
            dropper.held = Some(id);
            dropper.held_start = None;
        }
        Ok(())
    }

    fn dropper_spawn_at(
        &mut self,
        model_id: u64,
        transform: &[f32; 16],
    ) -> Result<Option<u32>, SelectedLiveError> {
        let spawned = self
            .inner
            .try_with_selected_queued_frame(
                |frame, _, _| -> Result<Option<u32>, SelectedLiveError> {
                    let (Some(living), Some(recipes)) =
                        (frame.living_world, frame.living_world_recipes.as_ref())
                    else {
                        return Ok(None);
                    };
                    living
                        .try_spawn_dropped(
                            frame.world,
                            frame.actor,
                            frame.cvars,
                            recipes,
                            model_id,
                            transform,
                            DYNAMIC_OBJECT_LIMIT,
                        )
                        .map_err(|e| error(format!("{e}")))
                },
            )
            .map_err(error)??;
        trace(format_args!("spawn {model_id:#018x} -> {spawned:?}"));
        if let Some(id) = spawned {
            self.object_dropper
                .as_mut()
                .expect("dropper open")
                .placed
                .push(id);
        }
        Ok(spawned)
    }

    fn dropper_remove(&mut self, ids: &[u32]) -> Result<(), SelectedLiveError> {
        if ids.is_empty() {
            return Ok(());
        }
        self.inner
            .try_with_selected_queued_frame(|frame, _, _| -> Result<(), SelectedLiveError> {
                let (Some(living), Some(recipes)) =
                    (frame.living_world, frame.living_world_recipes.as_ref())
                else {
                    return Ok(());
                };
                living
                    .try_remove_dropped(frame.world, frame.actor, frame.cvars, recipes, ids)
                    .map_err(|e| error(format!("{e}")))
            })
            .map_err(error)?
    }
}

fn self_layout(
    world: &PhysicalAssemblyWorld,
    placed: &[u32],
    held: Option<u32>,
) -> Result<Vec<Placed>, SelectedLiveError> {
    let living = world
        .grind_services
        .living_world()
        .lock()
        .map_err(|_| error("living world lock"))?;
    let Some(objects) = living.dmo_objects.as_deref() else {
        return Ok(Vec::new());
    };
    Ok(placed
        .iter()
        .filter(|id| Some(**id) != held)
        .filter_map(|&id| objects.object(id))
        .map(|object| Placed {
            model_id: object.model.model_id,
            transform: object.transform,
        })
        .collect())
}

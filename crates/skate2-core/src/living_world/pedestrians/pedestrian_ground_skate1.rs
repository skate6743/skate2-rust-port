//! The ground under a pedestrian in Skate 1's city, which its own rule finds:
//! `Pedestrian::Hack_ForcePositionToGroundPlane` 0x82B297B0 with
//! `Manager::ValidateYWithPhysicsLineTest` 0x82AF83B0. That game's walk mesh lies up to a few
//! metres off its collision, out of the reach of Skate 2's short line.
use crate::{
    collision_line_collection::CollisionLineInput,
    collision_line_numeric::HostCollisionLineNumeric,
    collision_mesh_line::CollisionMeshLineNearest,
    pedestrian_ground_dmo_batches::GroundDmoProbeFacts,
    reckoning_numeric::HostReckoningNumeric,
    simulation_assembly_backend::constraint_session::world_line_query::{
        SimulationWorldLineHit, SimulationWorldLineQueries,
    },
    simulation_dmo_assembly_part_session::dynamic_pool::{
        SimulationDmoAssemblyHandle, SimulationDmoAssemblyPool,
    },
    skeleton_root_transforms::SkeletonRootVector,
    static_ground_pool::StaticGroundPool,
};

/// The vertical line's half length.
const HALF_LINE: f32 = 15.0;
/// `VolumeLineSegIntersectResult pGroundProjection[64]`.
const MOST_SURFACES: usize = 64;
/// The next surface down is searched from this far under the last one.
const PAST_A_SURFACE: f32 = 0.01;

/// A surface on the line.
#[derive(Clone)]
pub(crate) struct Ground {
    pub(crate) position: [f32; 4],
    pub(crate) normal: [f32; 4],
    pub(crate) surface_id: u32,
    pub(crate) owner: Option<SimulationDmoAssemblyHandle>,
}

/// Whether the loaded city is Skate 1's.
pub(crate) fn in_its_city() -> bool {
    crate::skate3::district_active() && crate::skate1::active()
}

/// The surface nearest the walk mesh's height at the pedestrian, or nearest the pedestrian off
/// the mesh. `None` leaves the pedestrian at its height.
pub(crate) fn find(
    facts: &GroundDmoProbeFacts<'_>,
    queries: &SimulationWorldLineQueries,
    ground: &StaticGroundPool,
    dmos: &SimulationDmoAssemblyPool,
) -> Result<Option<Ground>, String> {
    let mut at = facts.core_position;
    if !facts.ignore_nav_mesh
        && let Some(height) = facts.mesh_cell.height_at(at, &mut HostReckoningNumeric)?
    {
        at[1] = height;
    }
    let numeric = &mut HostCollisionLineNumeric;
    let of_the_world = nearest(at[1], |from, to| {
        let hit = ground.try_run_line_test(line(at, from, to), numeric).map_err(|e| format!("pedestrian ground line: {e:?}"))?;
        surface(hit.hit_count, hit.line_parameter, hit.position, hit.normal, hit.surface_id, None)
    })?;
    let numeric = &mut HostCollisionLineNumeric;
    let of_an_object = nearest(at[1], |from, to| {
        of_a_pool(dmos.try_line_query(line(at, from, to), numeric).map_err(|e| format!("pedestrian object line: {e:?}"))?)
    })?;
    let numeric = &mut HostCollisionLineNumeric;
    let of_a_vehicle = nearest(at[1], |from, to| {
        of_a_pool(queries.vehicle.try_line_query(line(at, from, to), numeric).map_err(|e| format!("pedestrian vehicle line: {e:?}"))?)
    })?;
    Ok([of_the_world, of_an_object, of_a_vehicle]
        .into_iter()
        .flatten()
        .min_by(|a, b| distance(a, at[1]).total_cmp(&distance(b, at[1]))))
}

fn line(at: [f32; 4], from: f32, to: f32) -> CollisionLineInput {
    CollisionLineInput {
        start: SkeletonRootVector::known([at[0], from, at[2], at[3]]),
        end: SkeletonRootVector::known([at[0], to, at[2], at[3]]),
        fatness: 0.0,
    }
}

fn of_a_pool(hit: SimulationWorldLineHit) -> Result<Option<(f32, Ground)>, String> {
    let CollisionMeshLineNearest { position, normal, line_parameter, surface_id, owner, hit_count, .. } = hit;
    surface(hit_count, line_parameter, position, normal, surface_id, owner)
}

fn surface(
    hits: u32,
    parameter: f32,
    position: SkeletonRootVector,
    normal: SkeletonRootVector,
    surface_id: u16,
    owner: Option<SimulationDmoAssemblyHandle>,
) -> Result<Option<(f32, Ground)>, String> {
    if hits == 0 {
        return Ok(None);
    }
    Ok(Some((parameter, Ground {
        position: position.known_lanes().ok_or("pedestrian ground position unknown")?,
        normal: normal.known_lanes().ok_or("pedestrian ground normal unknown")?,
        surface_id: u32::from(surface_id),
        owner,
    })))
}

fn distance(ground: &Ground, height: f32) -> f32 {
    (ground.position[1] - height).abs()
}

/// Of the surfaces a line down through `height` meets, the one nearest it; one at the line's
/// start does not count. `first` gives the first surface between two heights, and how far along.
fn nearest(
    height: f32,
    mut first: impl FnMut(f32, f32) -> Result<Option<(f32, Ground)>, String>,
) -> Result<Option<Ground>, String> {
    let (mut from, to) = (height + HALF_LINE, height - HALF_LINE);
    let mut best: Option<Ground> = None;
    for _ in 0..MOST_SURFACES {
        if from <= to {
            break;
        }
        let Some((parameter, ground)) = first(from, to)? else { break };
        let met = ground.position[1];
        if parameter != 0.0 && best.as_ref().is_none_or(|best| distance(&ground, height) < distance(best, height)) {
            best = Some(ground);
        }
        // Everything further down is further away.
        if met <= height {
            break;
        }
        from = met.min(from) - PAST_A_SURFACE;
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The height chosen among surfaces at the given heights.
    fn chosen(height: f32, surfaces: &[f32]) -> Option<f32> {
        let first = |from: f32, to: f32| {
            let met = surfaces.iter().copied().filter(|met| (to..=from).contains(met)).max_by(f32::total_cmp);
            Ok(met.map(|met| {
                let ground = Ground { position: [0.0, met, 0.0, 0.0], normal: [0.0, 1.0, 0.0, 0.0], surface_id: 0, owner: None };
                ((from - met) / (from - to), ground)
            }))
        };
        nearest(height, first).expect("no line fails").map(|ground| ground.position[1])
    }

    #[test]
    fn the_surface_nearest_the_walk_mesh_is_the_ground() {
        // The mesh 1.9 m under the pavement.
        assert_eq!(chosen(-54.7, &[-52.8]), Some(-52.8));
        // A box 1.6 m high, a roof and a cellar around the pavement.
        assert_eq!(chosen(0.02, &[1.6, 4.0, 0.0, -3.0]), Some(0.0));
        assert_eq!(chosen(0.0, &[0.4, -0.3]), Some(-0.3));
        assert_eq!(chosen(0.0, &[0.3, -0.4]), Some(0.3));
    }

    #[test]
    fn a_surface_at_the_start_or_past_the_line_is_no_ground() {
        assert_eq!(chosen(0.0, &[HALF_LINE]), None);
        assert_eq!(chosen(0.0, &[HALF_LINE, 2.0]), Some(2.0));
        assert_eq!(chosen(0.0, &[HALF_LINE + 1.0, -HALF_LINE - 1.0]), None);
        assert_eq!(chosen(0.0, &[]), None);
    }
}

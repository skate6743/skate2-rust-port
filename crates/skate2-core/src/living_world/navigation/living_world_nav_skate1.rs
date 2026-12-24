//! Skate 1's navigation mesh (`0x00eb0012`) as a MeshStore tile of the linked games' kind.
//!
//! A tile is a 128 m square of one height field: 33 rows of 33 points about 4 m apart, the first
//! row the high z side's, and two triangle cells in each square between them. The record gives the edges
//! per side (+20) and its points (+24, 12 bytes each), edges (+28) and cells (+32, 36 bytes each),
//! all from its own start. An edge holds its two points and the cell on each of its sides
//! (`0xffff` on the tile's border); a cell its points, its edges, three neighbours, its centroid
//! and at +32 its cost, of Skate 2's scale: 0 where people walk, 0.5 on the road, 1 closed.
//!
//! PC port: a cell takes the turn of the other tiles' cells, and its neighbour across a side is
//! the edge's other cell, as its own list of neighbours is in another order than its edges. The
//! original finds the neighbouring tile's cell by the number of its own (`GetFarNeighbor`); the
//! tiles' border edges meet end to end, so the MeshStore links them as it does Skate 3's.

use super::{Builder, LayerAssetError, LinkedWorld, NO_CELL, NavAssetError, NavPowerTile, word};

/// The most edges per side a tile's 16-bit numbers reach.
const MOST_EDGES: usize = 147;
const POINT: usize = 12;
const EDGE: usize = 36;
const CELL: usize = 36;

pub(crate) fn read(bytes: &[u8]) -> Result<NavPowerTile, NavAssetError> {
    let side = word(bytes, 20)? as usize;
    if side == 0 || side > MOST_EDGES {
        return Err(LayerAssetError::NodeIndex.into());
    }
    let table = |at| word(bytes, at).map(|start| start as usize);
    let (points, edges, cells) = (table(24)?, table(28)?, table(32)?);
    let mut builder = Builder::default();
    for point in 0..(side + 1) * (side + 1) {
        let at = points + point * POINT;
        let axis = |axis: usize| word(bytes, at + axis * 4).map(f32::from_bits);
        builder.points.push([axis(0)?, axis(1)?, axis(2)?]);
    }
    let (edge_count, cell_count) = (side * (3 * side + 2), side * side * 2);
    for cell in 0..cell_count {
        let at = cells + cell * CELL;
        let mut corners = shorts(bytes, at)?;
        for corner in corners {
            check(corner, builder.points.len())?;
        }
        if turn(corners.map(|corner| builder.points[corner as usize])) > 0.0 {
            corners.swap(1, 2);
        }
        let own_edges = shorts(bytes, at + 6)?;
        for side in 0..3 {
            let ends = [corners[side], corners[(side + 1) % 3]];
            let mut across = NO_CELL;
            for edge in own_edges {
                check(edge, edge_count)?;
                let record = edges + edge as usize * EDGE;
                let (points, sides) = (pair(bytes, record)?, pair(bytes, record + 4)?);
                if points != ends && points != [ends[1], ends[0]] {
                    continue;
                }
                let other = if sides[0] as usize == cell { sides[1] } else { sides[0] };
                if other == u32::from(u16::MAX) {
                    builder.border_edges.push((index(cell * 3 + side), ends));
                } else {
                    check(other, cell_count)?;
                    across = other;
                }
            }
            builder.across.push(across);
        }
        builder.cells.push((corners, f32::from_bits(word(bytes, at + 32)?)));
    }
    let (mut low, mut high) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for point in &builder.points {
        for axis in 0..3 {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    builder.bounds = Some((low, high));
    Ok(builder.finish(LinkedWorld::Skate1))
}

/// Which way round a triangle's points go, seen from above: below 0 for the other tiles' cells.
fn turn([a, b, c]: [[f32; 3]; 3]) -> f32 {
    (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0])
}

fn check(id: u32, count: usize) -> Result<(), NavAssetError> {
    if (id as usize) < count { Ok(()) } else { Err(NavAssetError::Index { index: id, count: index(count) }) }
}

#[expect(clippy::cast_possible_truncation, reason = "a tile's numbers are 16-bit")]
const fn index(number: usize) -> u32 {
    number as u32
}

fn pair(bytes: &[u8], at: usize) -> Result<[u32; 2], NavAssetError> {
    let both = word(bytes, at)?;
    Ok([both >> 16, both & 0xffff])
}

fn shorts(bytes: &[u8], at: usize) -> Result<[u32; 3], NavAssetError> {
    let half = |at: usize| {
        let field = bytes.get(at..at + 2).ok_or(LayerAssetError::Truncated { required: at + 2, actual: bytes.len() })?;
        Ok::<_, LayerAssetError>(u32::from(u16::from_be_bytes([field[0], field[1]])))
    };
    Ok([half(at)?, half(at + 2)?, half(at + 4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tile of one 128 m square: its two cells share the diagonal from point 1 to point 2.
    fn record(west: f32, costs: [f32; 2]) -> Vec<u8> {
        let mut bytes = vec![0_u8; 40];
        let mut put = |at: usize, value: u32| bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
        put(20, 1);
        put(24, 40);
        put(28, 40 + 4 * 12);
        put(32, 40 + 4 * 12 + 5 * 36);
        for (x, y, z) in [(0.0, 0.0, 128.0), (128.0, 0.0, 128.0), (0.0, 4.0, 0.0), (128.0, 4.0, 0.0)] {
            for value in [west + x, y, z] {
                bytes.extend(f32::to_be_bytes(value));
            }
        }
        for (points, cells) in [([0, 1], [0, u16::MAX]), ([0, 2], [0, u16::MAX]), ([1, 2], [0, 1]), ([2, 3], [1, u16::MAX]), ([1, 3], [u16::MAX, 1])] {
            bytes.extend(points.into_iter().chain(cells).flat_map(u16::to_be_bytes));
            bytes.extend([0_u8; 28]);
        }
        // Points, edges and the neighbours, which are in no order of the edges.
        for (numbers, cost) in [([0, 1, 2, 0, 1, 2, 1, u16::MAX, u16::MAX], costs[0]), ([1, 3, 2, 2, 4, 3, u16::MAX, u16::MAX, 0], costs[1])] {
            bytes.extend(numbers.into_iter().flat_map(u16::to_be_bytes));
            bytes.extend([0_u8; 14]);
            bytes.extend(cost.to_be_bytes());
        }
        bytes
    }

    #[test]
    fn a_square_is_two_cells_that_reach_each_other() {
        let tile = read(&record(0.0, [0.0, 0.5])).expect("a tile");
        assert_eq!(tile.cells.len(), 2);
        for cell in 0..2_u32 {
            let points = tile.cell_points(cell).expect("a cell");
            assert!(turn(points.map(|[x, y, z, _]| [x, y, z])) < 0.0);
            let neighbours = tile.cell_neighbours(cell).expect("a cell");
            assert_eq!(neighbours.iter().filter(|&&across| across == 1 - cell).count(), 1);
            assert_eq!(neighbours.iter().filter(|&&across| across == NO_CELL).count(), 2);
            let side = neighbours.iter().position(|&across| across == 1 - cell).expect("the diagonal");
            let ends = tile.edge_points(tile.cell_edges(cell).expect("a cell")[side]).expect("an edge");
            assert!(ends.iter().all(|end| (end[0] == 128.0) == (end[2] == 128.0)), "{ends:?}");
        }
        assert_eq!(tile.get_cell([10.0, 0.0, 100.0], f32::MAX).map(|cell| (cell.id, cell.fixed_cost)), Some((0, 0.0)));
        assert_eq!(tile.get_cell([120.0, 0.0, 10.0], f32::MAX).map(|cell| (cell.id, cell.fixed_cost)), Some((1, 0.5)));
        assert!(tile.get_cell([130.0, 0.0, 10.0], f32::MAX).is_none());
    }

    #[test]
    fn neighbouring_tiles_link_and_other_games_tiles_do_not() {
        let (west, east) = (read(&record(-128.0, [0.0; 2])).expect("a tile"), read(&record(0.0, [0.0; 2])).expect("a tile"));
        assert_eq!((west.slot_of(&east), east.slot_of(&west)), (Some(2), Some(1)));
        west.stitch(2, &east);
        assert!(west.cell_neighbours(1).expect("a cell").contains(&(2 << 29)));
        assert!(east.cell_neighbours(0).expect("a cell").contains(&(1 << 29 | 1)));
        let mut skate3 = read(&record(0.0, [0.0; 2])).expect("a tile");
        skate3.world = LinkedWorld::Skate3;
        assert_eq!(west.slot_of(&skate3), None);
    }

    #[test]
    fn a_damaged_record_is_refused() {
        let good = record(0.0, [0.0; 2]);
        assert!(read(&good[..good.len() - 1]).is_err());
        let mut damaged = good;
        damaged[23] = 0;
        assert!(read(&damaged).is_err(), "no edges");
        damaged[23] = 200;
        assert!(read(&damaged).is_err(), "more edges than its numbers reach");
    }

    /// With `SKATE1_DATA`: the city's 231 tiles, every cell's neighbour reaching it back, and
    /// every border edge between two of them linked.
    #[test]
    #[ignore = "needs Skate 1's data"]
    fn the_citys_ground_is_one_mesh() {
        use skate2_formats::{
            rw4::Arena,
            skate1_stream::{NAV_MESH, WORLD},
            stream::{CollectionMap, StreamFile, decode_arena},
        };
        let Some(root) = std::env::var_os("SKATE1_DATA") else { return };
        let data = crate::skate1::Skate1Data::open(std::path::Path::new(&root), std::env::var_os("SKATE1_INDEX").map(Into::into)).expect("Skate 1's data");
        let served = |name: &str| {
            let path = format!("data\\content\\world\\stream\\{WORLD}\\{name}");
            data.stream.read(&path).expect("a served file").unwrap_or_else(|error| panic!("{path}: {error}"))
        };
        let map = CollectionMap::parse(&served(&format!("{WORLD}_Sim.xsm"))).expect("the collections");
        let (mut tiles, mut seen) = (Vec::new(), std::collections::HashSet::new());
        for collection in &map.collections {
            let bytes = served(&format!("{}.xsf", collection.filename));
            for asset in &StreamFile::parse(&bytes, collection.asset_count).expect("a collection").assets {
                let resources = decode_arena(&bytes[asset.data_range.clone()]).expect("an arena").resources;
                let arena = Arena::parse(&resources).expect("an arena");
                for entry in arena.dictionary.iter().filter(|entry| entry.type_id == NAV_MESH) {
                    let tile = read(arena.object_bytes(&resources, entry).expect("a record")).expect("a tile");
                    assert!(seen.insert(tile.tile), "{:?} twice", tile.tile);
                    tiles.push(tile);
                }
            }
        }
        assert_eq!(tiles.len(), 231);
        for (number, tile) in tiles.iter().enumerate() {
            assert_eq!(tile.cells.len(), 2048);
            assert_eq!(tile.borders.len(), 128);
            for other in &tiles[number + 1..] {
                if let Some(slot) = tile.slot_of(other) {
                    tile.stitch(slot, other);
                }
            }
        }
        let mut open = 0;
        for tile in &tiles {
            let neighbours: Vec<usize> = tiles.iter().filter_map(|other| tile.slot_of(other)).collect();
            for border in &tile.borders {
                let across = tile.across[border.edge as usize].load(std::sync::atomic::Ordering::Relaxed);
                assert_eq!(across != NO_CELL, neighbours.contains(&border.slot));
                open += usize::from(across == NO_CELL);
            }
            for cell in 0..2048 {
                for across in tile.cell_neighbours(cell).expect("a cell").into_iter().filter(|across| across >> 29 == 0) {
                    assert!(tile.cell_neighbours(across).expect("a cell").contains(&cell));
                }
            }
        }
        assert_eq!(open, 4736, "border edges at the city's end");
    }
}

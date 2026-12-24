//! A linked Skate 1 disc's city, served as a Skate 2 world stream.
//!
//! Skate 1 streams its city from one file set (`BAM.xst`, `.xsm`, `.xss`, `.xsf`; table version 2)
//! whose collections hold simulation, model and texture arenas together, each arena one `RefPack`
//! blob. Skate 2 streams three (`_Sim`, `_Pres`, `_Tex`; version 3), one file per collection, each
//! arena behind a [`crate::stream::CompressedArenaHeader`]. [`Skate1Stream`] answers for the three
//! sets under [`WORLD`]'s name and makes each file from the disc's bytes when it is read; nothing
//! is written. `docs/skate-1-data.md` describes the layouts and the choices.

use crate::{
    hash::rw_hash64_string,
    host_path,
    pegasus::{LocationDescData, TriggerInstanceData},
    refpack,
    stream::{AssetToc, BaseResourceDescriptor, CollectionMapEntry, CollectionSpace, CollectionSpaceEntry},
    stream_xml::TileRecords,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError, RwLock},
};

/// The world's stream name. Skate 2's own city is `BAM` too.
pub const WORLD: &str = "SanVanSkate1";
const FOLDER: &str = "data\\content\\world\\stream\\SanVanSkate1\\";
/// The collection grid, as Skate 2's: 200 m cells centred on odd multiples of 100.
const CELL: i32 = 200;
const CELL_CENTER: i32 = 100;
/// What the served collections' names have before the cell's centre: Skate 2's city has cells at
/// the same centres, and a collection's ID is its name's hash.
const NAME: &str = "skate1_";

const BLOCK_HEADER: usize = 24;
const BLOCK_DATA: usize = 32;
const ARENA_HEADER: usize = 80;
const FILE_HEADER: usize = 32;
const SPACE_ENTRY: usize = 80;
const NO_PARENT: u64 = 0xe171_e1ab_fedb_69ed;
/// The simulation copy of a model arena is an asset of its own, with the arena's first resource
/// alone.
const SIMULATION_COPY: u64 = 0x5349_4d00_0000_0000;
/// An object type and a registration type no reader takes.
const UNUSED_TYPE: u32 = 0x00eb_fffe;
const FIRST_PART_TYPE: u32 = 0x00eb_0064;
const ARENA_ASSET: u32 = 0xab32_9a6a;

const CLUSTERED_MESH: u32 = 0x0008_0006;
/// A collision mesh's KD-tree, before its nodes.
const TREE_HEADER: u32 = 48;
const VOLUME: u32 = 0x0008_0001;
const SPLINES: u32 = 0x00eb_0004;
const LOCATIONS: u32 = 0x00eb_0009;
const COLLISION_MODEL: u32 = 0x00eb_000a;
const TABLE_OF_CONTENTS: u32 = 0x00eb_000b;
const INSTANCES: u32 = 0x00eb_000d;
const TRIGGERS: u32 = 0x00eb_0019;
/// A painted square of the ground: its quadtree's and key table's numbers in the arena, then its
/// layer.
const PAINTED_TILE: u32 = 0x00eb_000f;
const PAINTED_TREE: u32 = 0x00eb_0010;
const PAINTED_TABLE: u32 = 0x00eb_0011;
/// The painted layers the simulation is served: how many people there are to be, their classes, the
/// cars' classes and how many cars.
pub const POPULATION_LAYERS: [u32; 4] = [2, 3, 4, 5];
/// What the first word of a served layer's 64-bit id has over the layer, which Skate 1's has alone:
/// Skate 2's layers have the same ids, and other names for their regions.
pub const PAINTED_LAYER: u32 = 0x5331_0000;
/// The pedestrians' ground and the roads: the first is Skate 1's own record, the second Skate 2's.
pub const NAV_MESH: u32 = 0x00eb_0012;
const ROADS: u32 = 0x00eb_0013;
/// What the first word of these objects' registered ids is changed by, for ids of Skate 1's own:
/// most of its painted squares and half its road records have the ids of San Vanelona's.
const REGISTERED_ID: u32 = 0x5331_0000;
/// The layer that names the colour cube a place is graded with.
const COLOUR_LAYER: u32 = 19;
/// What an instance list of trigger volumes begins with. The same volumes are in a [`TRIGGERS`]
/// object beside it; as instances their boxes would stand solid in the city.
const TRIGGER_INSTANCES: u32 = 0x46db_86e5;
const GPU_RESOURCES: std::ops::RangeInclusive<u32> = 0x0001_0030..=0x0001_0033;

/// The three stream files of a Skate 2 world.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Simulation,
    Presentation,
    Texture,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Simulation, Self::Presentation, Self::Texture];

    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Simulation => "Sim",
            Self::Presentation => "Pres",
            Self::Texture => "Tex",
        }
    }

    fn from_suffix(suffix: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.suffix().eq_ignore_ascii_case(suffix))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Class {
    Simulation,
    Model,
    Texture,
}

/// Where the disc keeps one arena: its first copy in the stream file, or a mission's.
#[derive(Clone, Copy, Debug)]
enum Place {
    Stream { offset: u64, stored: u32 },
    /// By its number in [`Sources::missions`].
    Mission(usize),
}

#[derive(Clone, Debug)]
struct Asset {
    id: u64,
    resources: [BaseResourceDescriptor; 5],
    class: Class,
    place: Place,
}

/// One of the disc's challenge arenas (`data\content\missions`): the volumes and locators of a
/// challenge, which Skate 1 streams in with it. The city is served with them in the cell they
/// stand in.
#[derive(Clone, Debug)]
pub struct Mission {
    id: u64,
    arena: Vec<u8>,
    /// The cell it is served in: its first volume's.
    pub cell: (i32, i32),
    /// Its locators.
    pub locations: Vec<LocationDescData>,
    /// Its volumes' local identities.
    pub volumes: BTreeSet<u64>,
}

impl Mission {
    /// Takes a mission's unpacked file, named `name`.
    ///
    /// # Errors
    ///
    /// A file that is not an arena with a volume.
    pub fn open(name: &str, arena: Vec<u8>) -> Result<Self, String> {
        let (mut locations, mut volumes, mut cell) = (Vec::new(), BTreeSet::new(), None);
        for (kind, object) in objects(&arena)? {
            match kind {
                LOCATIONS => locations.push(LocationDescData::parse(object).map_err(|error| format!("{error:?}"))?),
                TRIGGERS => {
                    for volume in TriggerInstanceData::parse(object).map_err(|error| format!("{error:?}"))?.instances {
                        let bounds = volume.bounding_box;
                        cell.get_or_insert(Skate1Stream::cell_of([0, 1, 2].map(|axis| (bounds.minimum[axis] + bounds.maximum[axis]) * 0.5)));
                        volumes.insert(volume.local_guid);
                    }
                }
                _ => {}
            }
        }
        let cell = cell.ok_or("it has no volume")?;
        let id = rw_hash64_string(&format!("{NAME}mission_{}", name.to_ascii_lowercase()));
        Ok(Self { id, arena, cell, locations, volumes })
    }
}

impl Asset {
    /// The bytes of its resources in a stream file of `kind`.
    fn resources_in(&self, kind: Kind) -> [BaseResourceDescriptor; 5] {
        let mut resources = self.resources;
        if kind == Kind::Simulation {
            for resource in &mut resources[1..] {
                resource.size = 0;
            }
        }
        resources
    }

    fn id_in(&self, kind: Kind) -> u64 {
        if kind == Kind::Simulation && self.class == Class::Model { self.id ^ SIMULATION_COPY } else { self.id }
    }

    fn stored_in(&self, kind: Kind) -> usize {
        ARENA_HEADER + self.resources_in(kind).iter().map(|resource| resource.size as usize).sum::<usize>()
    }

    fn stride_in(&self, kind: Kind) -> usize {
        (BLOCK_DATA + self.stored_in(kind)).next_multiple_of(16)
    }
}

/// One of the disc's collections: a cell at high or low detail, or the city's shared textures.
#[derive(Clone, Debug)]
struct Cell {
    /// Its centre and its `.xss` record; none for the shared collection.
    space: Option<(i32, i32, CollectionSpaceEntry)>,
    offset: u64,
    count: u32,
}

impl Cell {
    fn high(&self) -> bool {
        self.space.as_ref().is_some_and(|(_, _, entry)| entry.lod == 0)
    }

    fn name(&self, kind: Kind) -> Option<String> {
        let (x, z, entry) = self.space.as_ref()?;
        Some(format!("c{}_{NAME}{x}_{z}_{}", kind.suffix(), if entry.lod == 0 { "high" } else { "low" }))
    }
}

/// One collection of the served files.
#[derive(Clone, Debug)]
struct Served {
    name: String,
    id: u64,
    /// Its detail level and hulls.
    space: CollectionSpaceEntry,
    assets: Vec<u32>,
    size: usize,
}

#[derive(Debug, Default)]
struct Files {
    collections: Vec<Served>,
    by_name: HashMap<String, usize>,
}

#[derive(Debug)]
struct Index {
    assets: Vec<Asset>,
    files: [Files; 3],
    /// Each tile's selection in each file, by the tile's high collection name.
    records: [HashMap<u64, Vec<usize>>; 3],
}

/// What a disc's city is read from.
#[derive(Clone, Debug)]
pub struct Sources {
    /// `data\content\world\stream\BAM.xsf`, on the disc.
    pub stream: PathBuf,
    pub assets: Vec<u8>,
    pub collections: Vec<u8>,
    pub space: Vec<u8>,
    pub locations: Vec<u8>,
    /// `data\stream\BAM.xml`: each tile's collections at high and low detail.
    pub tiles: Vec<u8>,
    /// Local identities of the instances the game removes as it opens its locked areas; the city
    /// is served with every area open.
    pub removed_instances: BTreeSet<u64>,
    /// The challenges' arenas the city is served with.
    pub missions: Vec<Mission>,
    /// The file that keeps where the disc's arenas are, which takes a walk of the 2 GB stream to
    /// find; none walks it each time.
    pub kept: Option<PathBuf>,
}

/// An arena in the stream file: its identity, and where its bytes are and how many.
type Block = (u64, u64, u32);
const BLOCK_SIZE: usize = 20;
const KEPT_MAGIC: &[u8; 8] = b"S1INDEX1";
const KEPT_HEADER: usize = 24;

/// FNV-1a over the parts in turn.
fn checksum<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> u64 {
    parts.into_iter().flatten().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

/// The kept file: its magic, the disc's checksum and its own blocks', then each collection's
/// blocks in turn.
fn write_kept(disc: u64, cells: &[Vec<Block>]) -> Vec<u8> {
    let blocks: Vec<u8> = cells
        .iter()
        .flatten()
        .flat_map(|(id, offset, stored)| id.to_be_bytes().into_iter().chain(offset.to_be_bytes()).chain(stored.to_be_bytes()))
        .collect();
    [KEPT_MAGIC.as_slice(), &disc.to_be_bytes(), &checksum([blocks.as_slice()]).to_be_bytes(), &blocks].concat()
}

/// A kept file's blocks for collections of `counts` blocks; none when it is another disc's or
/// damaged.
fn read_kept(bytes: &[u8], disc: u64, counts: &[usize], length: u64) -> Option<Vec<Vec<Block>>> {
    let blocks = bytes.get(KEPT_HEADER..)?;
    let whole = blocks.len() == counts.iter().sum::<usize>() * BLOCK_SIZE;
    if !whole || !bytes.starts_with(KEPT_MAGIC) || long(bytes, 8).ok()? != disc || long(bytes, 16).ok()? != checksum([blocks]) {
        return None;
    }
    let mut held = blocks.chunks_exact(BLOCK_SIZE).map(|block| Some((long(block, 0).ok()?, long(block, 8).ok()?, word(block, 16).ok()?)));
    counts
        .iter()
        .map(|&count| held.by_ref().take(count).map(|block| block.filter(|(_, offset, stored)| offset.checked_add(u64::from(*stored)).is_some_and(|end| end <= length))).collect())
        .collect()
}

/// A Skate 1 disc's city as Skate 2 stream files. [`Skate1Stream::prepare`], or the first
/// table or collection read, finds where the disc's arenas are.
pub struct Skate1Stream {
    sources: Sources,
    descriptors: HashMap<u64, [BaseResourceDescriptor; 5]>,
    cells: Vec<Cell>,
    index: OnceLock<Result<Index, String>>,
    /// Collection files last read in ranges, newest first.
    recent: Mutex<VecDeque<(String, Arc<Vec<u8>>)>>,
    /// The colour layer of the arenas read so far, by arena.
    colours: RwLock<HashMap<u64, Vec<ColourTile>>>,
}

/// A square of the colour layer: a quadtree whose leaves each name one of `keys`.
#[derive(Debug, PartialEq)]
struct ColourTile {
    centre: [f32; 2],
    half: [f32; 2],
    /// Each node's children, by (-x, -z), (-x, +z), (+x, -z) and (+x, +z), then a leaf's key.
    nodes: Vec<[u16; 5]>,
    keys: Vec<u32>,
}

impl ColourTile {
    const NO_CHILD: u16 = u16::MAX;

    /// The colour layer's squares in an arena.
    fn all(arena: &[u8]) -> Result<Vec<Self>, String> {
        let objects = objects(arena)?;
        let object = |number: u32| objects.get(number as usize).map(|&(_, bytes)| bytes).ok_or("a painted square without its tree");
        let mut tiles = Vec::new();
        for &(kind, record) in &objects {
            if kind == PAINTED_TILE && word(record, 8)? == COLOUR_LAYER {
                tiles.push(Self::read(object(word(record, 0)?)?, object(word(record, 4)?)?)?);
            }
        }
        Ok(tiles)
    }

    fn read(tree: &[u8], table: &[u8]) -> Result<Self, String> {
        let pair = |at: usize| Ok::<_, String>([f32::from_bits(word(tree, at)?), f32::from_bits(word(tree, at + 4)?)]);
        let (nodes, first) = (word(tree, 32)? as usize, word(tree, 36)? as usize);
        let node = |number: usize| {
            let at = first + number * 10;
            let bytes = tree.get(at..at + 10).ok_or("truncated")?;
            Ok(std::array::from_fn(|field| u16::from_be_bytes([bytes[field * 2], bytes[field * 2 + 1]])))
        };
        let (keys, entries) = (word(table, 4)? as usize, word(table, 12)? as usize);
        Ok(Self {
            centre: pair(0)?,
            half: pair(16)?,
            nodes: (0..nodes).map(node).collect::<Result<_, String>>()?,
            keys: (0..keys).map(|key| word(table, word(table, entries + key * 8)? as usize)).collect::<Result<_, _>>()?,
        })
    }

    fn key_at(&self, point: [f32; 2]) -> Option<u32> {
        let (mut centre, mut half) = (self.centre, self.half);
        if (0..2).any(|axis| (point[axis] - centre[axis]).abs() > half[axis]) {
            return None;
        }
        let mut node = self.nodes.first()?;
        // A tree is no deeper than it has nodes.
        for _ in 0..self.nodes.len() {
            let upper = [0, 1].map(|axis| point[axis] > centre[axis]);
            let child = node[usize::from(upper[0]) * 2 + usize::from(upper[1])];
            if child == Self::NO_CHILD {
                break;
            }
            for axis in 0..2 {
                half[axis] /= 2.0;
                centre[axis] += if upper[axis] { half[axis] } else { -half[axis] };
            }
            node = self.nodes.get(usize::from(child))?;
        }
        self.keys.get(usize::from(node[4])).copied()
    }
}

const RECENT_FILES: usize = 4;

impl std::fmt::Debug for Skate1Stream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Skate1Stream").field("stream", &self.sources.stream).field("cells", &self.cells.len()).finish_non_exhaustive()
    }
}

impl Skate1Stream {
    /// Takes the disc's tables; no collection is read.
    ///
    /// # Errors
    ///
    /// A table that is not Skate 1's.
    pub fn open(sources: Sources) -> Result<Self, String> {
        let toc = AssetToc::parse(&sources.assets).map_err(|error| format!("BAM.xst: {error:?}"))?;
        let descriptors = toc.assets.iter().map(|asset| (asset.id, asset.resources)).collect();
        let space = CollectionSpace::parse(&sources.space).map_err(|error| format!("BAM.xss: {error:?}"))?;
        let cells = collections(&sources.collections, &space)?;
        Ok(Self { sources, descriptors, cells, index: OnceLock::new(), recent: Mutex::new(VecDeque::new()), colours: RwLock::new(HashMap::new()) })
    }

    /// Reads where everything is, which a first use would otherwise wait for.
    ///
    /// # Errors
    ///
    /// The disc's read error, or a stream that is not as its tables describe it.
    pub fn prepare(&self) -> Result<(), String> {
        self.index().map(|_| ())
    }

    /// The region of the colour layer at (`x`, `z`), which names the colour cube the place is
    /// graded with; `None` where the arenas read so far paint none.
    #[must_use]
    pub fn colour_region(&self, x: f32, z: f32) -> Option<u32> {
        self.colours.read().unwrap_or_else(PoisonError::into_inner).values().flatten().find_map(|tile| tile.key_at([x, z]))
    }

    fn index(&self) -> Result<&Index, String> {
        self.index.get_or_init(|| self.build_index()).as_ref().map_err(Clone::clone)
    }

    /// Whether `path` is one of the served files, by its name alone.
    #[must_use]
    pub fn holds(&self, path: &str) -> bool {
        match served(path) {
            Some(File::Table(..) | File::Locations) => true,
            Some(File::Collection(kind, name)) => self.index().is_ok_and(|index| index.files[kind as usize].by_name.contains_key(&name)),
            None => false,
        }
    }

    /// A served file's bytes; `None` for any other path.
    ///
    /// # Errors
    ///
    /// The disc's read error, or an arena that is not as its table describes it.
    pub fn read(&self, path: &str) -> Option<Result<Vec<u8>, String>> {
        Some(match served(path)? {
            File::Locations => Ok(self.sources.locations.clone()),
            File::Table(kind, table) => self.index().map(|index| match table {
                Table::Assets => asset_table(index, kind),
                Table::Collections => collection_table(&index.files[kind as usize]),
                Table::Space => space_table(&index.files[kind as usize]),
            }),
            File::Collection(kind, name) => {
                let index = match self.index() {
                    Ok(index) => index,
                    Err(error) => return Some(Err(error)),
                };
                let files = &index.files[kind as usize];
                let collection = &files.collections[*files.by_name.get(&name)?];
                self.collection(index, kind, collection)
            }
        })
    }

    /// [`Self::read`], keeping the file for the reads of its other ranges.
    ///
    /// # Errors
    ///
    /// As [`Self::read`].
    pub fn read_shared(&self, path: &str) -> Option<Result<Arc<Vec<u8>>, String>> {
        let key = path.to_ascii_lowercase();
        {
            let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = recent.iter().position(|(held, _)| *held == key) {
                let held = recent.remove(at)?;
                let bytes = Arc::clone(&held.1);
                recent.push_front(held);
                return Some(Ok(bytes));
            }
        }
        let bytes = match self.read(path)? {
            Ok(bytes) => Arc::new(bytes),
            Err(error) => return Some(Err(error)),
        };
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        recent.push_front((key, Arc::clone(&bytes)));
        recent.truncate(RECENT_FILES);
        Some(Ok(bytes))
    }

    /// The records a focus on the file of type `suffix` selects from: each tile of the disc's
    /// stream XML with the collections it names, a cell at high detail in place of its low one.
    #[must_use]
    pub fn records(&self, suffix: &str) -> TileRecords {
        let records = Kind::from_suffix(suffix).zip(self.index().ok()).map(|(kind, index)| index.records[kind as usize].clone());
        TileRecords::authored(suffix, NAME, (CELL, CELL_CENTER), records.unwrap_or_default())
    }

    /// The centres of the cells at high detail.
    pub fn high_cells(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.cells.iter().filter(|cell| cell.high()).filter_map(|cell| cell.space.as_ref().map(|(x, z, _)| (*x, *z)))
    }

    /// The centre of the cell `point` is in.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn cell_of(point: [f32; 3]) -> (i32, i32) {
        let center = |value: f32| (value / CELL as f32).floor() as i32 * CELL + CELL_CENTER;
        (center(point[0]), center(point[2]))
    }

    /// The compiled locations of a cell at high detail, whose spawn points `BAM.loc` leaves out;
    /// empty for a cell the city does not have.
    ///
    /// # Errors
    ///
    /// The disc's read error, or an arena that is not as its table describes it.
    pub fn cell_locations(&self, (x, z): (i32, i32)) -> Result<Vec<LocationDescData>, String> {
        let index = self.index()?;
        let files = &index.files[Kind::Simulation as usize];
        let Some(&number) = files.by_name.get(&format!("csim_{NAME}{x}_{z}_high")) else { return Ok(Vec::new()) };
        let mut file = host_path::open(&self.sources.stream).map_err(|error| format!("BAM.xsf: {error}"))?;
        let mut found = Vec::new();
        for &asset in &files.collections[number].assets {
            let arena = self.arena(&mut file, &index.assets[asset as usize])?;
            for (_, object) in objects(&arena)?.into_iter().filter(|(kind, _)| *kind == LOCATIONS) {
                found.push(LocationDescData::parse(object).map_err(|error| format!("cell {x}, {z}: {error:?}"))?);
            }
        }
        Ok(found)
    }

    fn build_index(&self) -> Result<Index, String> {
        let started = std::time::Instant::now();
        let held = self.blocks()?;
        let mut assets: Vec<Asset> = Vec::new();
        let mut numbers: HashMap<u64, u32> = HashMap::new();
        let mut contents: Vec<Vec<u32>> = Vec::with_capacity(self.cells.len());
        for blocks in held {
            let mut cell = Vec::with_capacity(blocks.len());
            for (id, offset, stored) in blocks {
                let number = match numbers.get(&id) {
                    Some(&number) => number,
                    None => {
                        let resources = *self.descriptors.get(&id).ok_or_else(|| format!("BAM.xst has no asset {id:016x}"))?;
                        let class = match (resources[2].size, resources[2].alignment) {
                            (0, _) => Class::Simulation,
                            (_, 0x1000) => Class::Texture,
                            _ => Class::Model,
                        };
                        let number = u32::try_from(assets.len()).map_err(|_| "too many assets")?;
                        assets.push(Asset { id, resources, class, place: Place::Stream { offset, stored } });
                        numbers.insert(id, number);
                        number
                    }
                };
                cell.push(number);
            }
            contents.push(cell);
        }
        for (number, mission) in self.sources.missions.iter().enumerate() {
            let stands_in = |cell: &Cell| cell.high() && cell.space.as_ref().is_some_and(|(x, z, _)| (*x, *z) == mission.cell);
            let Some(cell) = self.cells.iter().position(stands_in) else { continue };
            let mut resources = [BaseResourceDescriptor { size: 0, alignment: 1 }; 5];
            resources[0] = BaseResourceDescriptor { size: size_word(mission.arena.len())?, alignment: 16 };
            contents[cell].push(u32::try_from(assets.len()).map_err(|_| "too many assets")?);
            assets.push(Asset { id: mission.id, resources, class: Class::Simulation, place: Place::Mission(number) });
        }
        let mut files: [Files; 3] = Default::default();
        let mut cell_collections: [HashMap<usize, usize>; 2] = Default::default();
        for (kind, wanted) in [(Kind::Simulation, [Class::Simulation, Class::Model]), (Kind::Presentation, [Class::Model; 2])] {
            for (number, cell) in self.cells.iter().enumerate() {
                let (Some(name), Some((_, _, space))) = (cell.name(kind), cell.space.as_ref()) else { continue };
                if kind == Kind::Simulation && !cell.high() {
                    continue;
                }
                let held: Vec<u32> = contents[number].iter().copied().filter(|&asset| wanted.contains(&assets[asset as usize].class)).collect();
                if !held.is_empty() {
                    cell_collections[kind as usize].insert(number, files[kind as usize].collections.len());
                    files[kind as usize].push(name, space.clone(), held, &assets, kind);
                }
            }
        }
        // The disc repeats a texture in every cell that draws it. The served file holds each
        // once, in a collection for the set of cells it is in, which a tile selects with any of
        // them.
        let mut sharing: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
        for (number, cell) in contents.iter().enumerate() {
            for &asset in cell.iter().filter(|&&asset| assets[asset as usize].class == Class::Texture) {
                sharing.entry(asset).or_default().insert(number);
            }
        }
        let mut groups: BTreeMap<BTreeSet<usize>, Vec<u32>> = BTreeMap::new();
        for (asset, cells) in sharing {
            groups.entry(cells).or_default().push(asset);
        }
        let mut cell_textures: HashMap<usize, Vec<usize>> = HashMap::new();
        for (cells, held) in groups {
            let number = files[Kind::Texture as usize].collections.len();
            let space = union_space(cells.iter().filter_map(|&cell| self.cells[cell].space.as_ref().map(|(_, _, space)| space)));
            for cell in cells {
                cell_textures.entry(cell).or_default().push(number);
            }
            files[Kind::Texture as usize].push(format!("cTex_{NAME}{number}"), space, held, &assets, Kind::Texture);
        }
        let mut index = Index { assets, files, records: Default::default() };
        self.select_tiles(&mut index, &cell_collections, &cell_textures)?;
        eprintln!(
            "skate 1: {} cells, {} assets, {} Sim, {} Pres and {} Tex collections in {:.0} ms",
            self.cells.len(),
            index.assets.len(),
            index.files[0].collections.len(),
            index.files[1].collections.len(),
            index.files[2].collections.len(),
            started.elapsed().as_secs_f64() * 1000.
        );
        Ok(index)
    }

    /// Every collection's asset blocks: the ones kept from an earlier walk of this disc, else from
    /// their headers, which are then kept.
    fn blocks(&self) -> Result<Vec<Vec<Block>>, String> {
        let mut file = host_path::open(&self.sources.stream).map_err(|error| format!("BAM.xsf: {error}"))?;
        let length = file.seek(SeekFrom::End(0)).map_err(|error| format!("BAM.xsf: {error}"))?;
        let disc = checksum([self.sources.assets.as_slice(), &self.sources.collections, &length.to_be_bytes()]);
        let counts: Vec<usize> = self.cells.iter().map(|cell| cell.count as usize).collect();
        if let Some(kept) = self.sources.kept.as_ref().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| read_kept(&bytes, disc, &counts, length)) {
            return Ok(kept);
        }
        let walked = self.walk(&mut file)?;
        if let Some(path) = &self.sources.kept {
            let part = path.with_extension("part");
            if let Err(error) = std::fs::write(&part, write_kept(disc, &walked)).and_then(|()| std::fs::rename(&part, path)) {
                eprintln!("skate 1: {}: {error}", path.display());
            }
        }
        Ok(walked)
    }

    /// Every collection's asset blocks from their headers alone, in the file's order: a hard disk
    /// or an optical image's then turns under the reads instead of seeking to each.
    fn walk(&self, file: &mut host_path::GameFile) -> Result<Vec<Vec<Block>>, String> {
        let mut cells = vec![Vec::new(); self.cells.len()];
        let mut order: Vec<usize> = (0..self.cells.len()).collect();
        order.sort_by_key(|&number| self.cells[number].offset);
        for number in order {
            let cell = &self.cells[number];
            let mut at = cell.offset;
            for _ in 0..cell.count {
                let mut header = [0_u8; BLOCK_HEADER];
                read_at(file, at, &mut header)?;
                let (stored, data, stride) = (word(&header, 8)?, word(&header, 12)?, word(&header, 16)?);
                if stride == 0 || (data as usize) < BLOCK_HEADER {
                    return Err(format!("BAM.xsf: malformed asset block at {at:#x}"));
                }
                cells[number].push((long(&header, 0)?, at + u64::from(data), stored));
                at += u64::from(stride);
            }
        }
        Ok(cells)
    }

    /// Each tile's records. A tile the XML lists takes the collections it names, a cell at low
    /// detail only where the same cell is not named at high detail; the city's shared textures
    /// belong to every tile.
    fn select_tiles(&self, index: &mut Index, collections: &[HashMap<usize, usize>; 2], textures: &HashMap<usize, Vec<usize>>) -> Result<(), String> {
        let named: HashMap<(i32, i32, bool), usize> =
            self.cells.iter().enumerate().filter_map(|(number, cell)| cell.space.as_ref().map(|(x, z, entry)| ((*x, *z, entry.lod == 0), number))).collect();
        let shared: Vec<usize> = self.cells.iter().enumerate().filter(|(_, cell)| cell.space.is_none()).map(|(number, _)| number).collect();
        for tile in tiles(&self.sources.tiles)? {
            let high: BTreeSet<(i32, i32)> = tile.cells.iter().filter(|(_, _, high)| *high).map(|(x, z, _)| (*x, *z)).collect();
            let mut seen = HashSet::new();
            let selected: Vec<usize> = tile
                .cells
                .iter()
                .filter(|(x, z, detailed)| *detailed || !high.contains(&(*x, *z)))
                .filter_map(|cell| named.get(cell).copied())
                .filter(|cell| seen.insert(*cell))
                .collect();
            for kind in [Kind::Simulation, Kind::Presentation] {
                let held = selected.iter().filter_map(|cell| collections[kind as usize].get(cell).copied()).collect();
                index.records[kind as usize].insert(tile_id(kind, tile.center), held);
            }
            let held: BTreeSet<usize> = selected.iter().chain(&shared).filter_map(|cell| textures.get(cell)).flatten().copied().collect();
            index.records[Kind::Texture as usize].insert(tile_id(Kind::Texture, tile.center), held.into_iter().collect());
        }
        Ok(())
    }

    fn collection(&self, index: &Index, kind: Kind, collection: &Served) -> Result<Vec<u8>, String> {
        let mut file = host_path::open(&self.sources.stream).map_err(|error| format!("BAM.xsf: {error}"))?;
        let mut bytes = Vec::with_capacity(FILE_HEADER + collection.size);
        bytes.extend_from_slice(b"SFIL");
        for value in [3, 0, 0, FILE_HEADER as u32, 0, 0, 0] {
            bytes.extend_from_slice(&u32::to_be_bytes(value));
        }
        for &number in &collection.assets {
            let asset = &index.assets[number as usize];
            let arena = self.arena(&mut file, asset)?;
            let resources = asset.resources_in(kind);
            let start = bytes.len();
            let (stored, stride) = (asset.stored_in(kind), asset.stride_in(kind));
            bytes.extend_from_slice(&asset.id_in(kind).to_be_bytes());
            for value in [stored, BLOCK_DATA, stride] {
                bytes.extend_from_slice(&size_word(value)?.to_be_bytes());
            }
            bytes.resize(start + BLOCK_DATA, 0);
            for resource in resources {
                for value in [resource.size, resource.size, 0, 0] {
                    bytes.extend_from_slice(&value.to_be_bytes());
                }
            }
            let first = self.first_resource(asset, kind, &arena)?;
            bytes.extend_from_slice(&first);
            if kind != Kind::Simulation {
                bytes.extend_from_slice(&arena[first.len()..]);
            }
            bytes.resize(start + stride, 0);
        }
        Ok(bytes)
    }

    /// The arena's first resource, which holds its objects, as the served file has it.
    fn first_resource(&self, asset: &Asset, kind: Kind, arena: &[u8]) -> Result<Vec<u8>, String> {
        let mut first = arena.get(..asset.resources_in(kind)[0].size as usize).ok_or("arena shorter than its table says")?.to_vec();
        match kind {
            Kind::Simulation => translate(&mut first, true, &self.sources.removed_instances),
            Kind::Presentation => translate(&mut first, false, &self.sources.removed_instances),
            Kind::Texture => Ok(()),
        }
        .map_err(|error| format!("asset {:016x}: {error}", asset.id))?;
        Ok(first)
    }

    /// An asset's arena, unpacked: its resources one after another.
    fn arena(&self, file: &mut host_path::GameFile, asset: &Asset) -> Result<Vec<u8>, String> {
        let (offset, stored) = match asset.place {
            Place::Stream { offset, stored } => (offset, stored),
            Place::Mission(number) => return Ok(self.sources.missions[number].arena.clone()),
        };
        let mut packed = vec![0_u8; stored as usize];
        read_at(file, offset, &mut packed)?;
        let bytes = refpack::decompress(&packed).map_err(|error| format!("asset {:016x}: {error}", asset.id))?;
        let expected: usize = asset.resources.iter().map(|resource| resource.size as usize).sum();
        if bytes.len() != expected {
            return Err(format!("asset {:016x} unpacks to {} bytes, its table says {expected}", asset.id, bytes.len()));
        }
        if asset.class == Class::Simulation && !self.colours.read().unwrap_or_else(PoisonError::into_inner).contains_key(&asset.id) {
            let tiles = ColourTile::all(&bytes).map_err(|error| format!("asset {:016x}: {error}", asset.id))?;
            self.colours.write().unwrap_or_else(PoisonError::into_inner).insert(asset.id, tiles);
        }
        Ok(bytes)
    }
}

impl Files {
    fn push(&mut self, name: String, space: CollectionSpaceEntry, assets: Vec<u32>, all: &[Asset], kind: Kind) {
        let id = rw_hash64_string(&name);
        let size = assets.iter().map(|&asset| all[asset as usize].stride_in(kind)).sum();
        self.by_name.insert(name.to_ascii_lowercase(), self.collections.len());
        self.collections.push(Served { space: CollectionSpaceEntry { id, ..space }, id, name, assets, size });
    }
}

#[derive(Clone, Copy, Debug)]
enum Table {
    Assets,
    Collections,
    Space,
}

enum File {
    Table(Kind, Table),
    Collection(Kind, String),
    Locations,
}

/// The served file a virtual path names. A collection's name is not checked here.
fn served(path: &str) -> Option<File> {
    let folder = path.get(..FOLDER.len())?;
    if !folder.replace('/', "\\").eq_ignore_ascii_case(FOLDER) {
        return None;
    }
    let (stem, extension) = path[FOLDER.len()..].rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    if let Some((world, suffix)) = stem.rsplit_once('_')
        && world.eq_ignore_ascii_case(WORLD)
    {
        let kind = Kind::from_suffix(suffix)?;
        return match extension.as_str() {
            "xst" => Some(File::Table(kind, Table::Assets)),
            "xsm" => Some(File::Table(kind, Table::Collections)),
            "xss" => Some(File::Table(kind, Table::Space)),
            "loc" if kind == Kind::Simulation => Some(File::Locations),
            _ => None,
        };
    }
    if extension != "xsf" {
        return None;
    }
    let name = stem.to_ascii_lowercase();
    let kind = Kind::from_suffix(name.strip_prefix('c')?.split('_').next()?)?;
    Some(File::Collection(kind, name))
}

fn tile_id(kind: Kind, (x, z): (i32, i32)) -> u64 {
    rw_hash64_string(&format!("c{}_{NAME}{x}_{z}_high", kind.suffix()))
}

/// The disc's collection map (version 2: 40-byte records without names) with each collection's
/// `.xss` record.
#[allow(clippy::cast_possible_truncation)]
fn collections(map: &[u8], space: &CollectionSpace) -> Result<Vec<Cell>, String> {
    if map.get(..4) != Some(b"CMAP") || word(map, 4)? != 2 {
        return Err("BAM.xsm is not Skate 1's collection map".into());
    }
    let spaces: HashMap<u64, &CollectionSpaceEntry> = space.collections.iter().map(|entry| (entry.id, entry)).collect();
    let mut cells = Vec::new();
    for number in 0..word(map, 16)? as usize {
        let at = 32 + number * 40;
        let id = long(map, at)?;
        let entry = spaces.get(&id).map(|&entry| {
            let center = |axis: usize| ((entry.hull_min[axis] + entry.hull_max[axis]) * 0.5).round() as i32;
            (center(0), center(2), entry.clone())
        });
        cells.push(Cell { space: entry, offset: u64::from(word(map, at + 16)?), count: word(map, at + 24)? });
    }
    if !cells.iter().any(Cell::high) {
        return Err("BAM.xss places none of BAM.xsm's collections".into());
    }
    Ok(cells)
}

fn union_space<'a>(entries: impl Iterator<Item = &'a CollectionSpaceEntry>) -> CollectionSpaceEntry {
    let mut union: Option<CollectionSpaceEntry> = None;
    for entry in entries {
        let Some(held) = union.as_mut() else {
            union = Some(CollectionSpaceEntry { lod: 0, ..entry.clone() });
            continue;
        };
        for axis in 0..4 {
            held.hull_min[axis] = held.hull_min[axis].min(entry.hull_min[axis]);
            held.hull_max[axis] = held.hull_max[axis].max(entry.hull_max[axis]);
            held.geometry_min[axis] = held.geometry_min[axis].min(entry.geometry_min[axis]);
            held.geometry_max[axis] = held.geometry_max[axis].max(entry.geometry_max[axis]);
        }
    }
    union.unwrap_or(CollectionSpaceEntry { id: 0, lod: 0, hull_min: [0.; 4], hull_max: [0.; 4], geometry_min: [0.; 4], geometry_max: [0.; 4] })
}

struct Tile {
    center: (i32, i32),
    cells: Vec<(i32, i32, bool)>,
}

/// `BAM.xml`: `<StreamTile>`s of a `<Center>x, z</Center>` and a `<Collections>` list of names
/// (`c-1500_-2700_high`).
#[allow(clippy::cast_possible_truncation)]
fn tiles(xml: &[u8]) -> Result<Vec<Tile>, String> {
    let text = std::str::from_utf8(xml).map_err(|_| "BAM.xml is not text")?;
    let field = |tile: &str, name: &str| {
        let start = tile.find(&format!("<{name}>"))? + name.len() + 2;
        Some(tile[start..].split(&format!("</{name}>")).next()?.to_owned())
    };
    let mut tiles = Vec::new();
    for tile in text.split("<StreamTile>").skip(1) {
        let center = field(tile, "Center").ok_or("BAM.xml: a tile without a centre")?;
        let (x, z) = center.split_once(',').ok_or("BAM.xml: a tile's centre")?;
        let number = |text: &str| text.trim().parse::<f32>().map(|value| value.round() as i32).map_err(|_| "BAM.xml: a tile's centre");
        let cells = field(tile, "Collections").unwrap_or_default();
        let cells = cells.split(',').filter_map(|name| {
            let mut parts = name.trim().strip_prefix('c')?.split('_');
            let (x, z, detail) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?);
            Some((x, z, detail.eq_ignore_ascii_case("high")))
        });
        tiles.push(Tile { center: (number(x)?, number(z)?), cells: cells.collect() });
    }
    if tiles.is_empty() {
        return Err("BAM.xml lists no tile".into());
    }
    Ok(tiles)
}

fn asset_table(index: &Index, kind: Kind) -> Vec<u8> {
    let listed: BTreeSet<u32> = index.files[kind as usize].collections.iter().flat_map(|collection| collection.assets.iter().copied()).collect();
    let mut bytes = Vec::with_capacity(24 + listed.len() * 64);
    bytes.extend_from_slice(b"ATOC");
    for value in [3, 0, 0, u32::try_from(listed.len()).unwrap_or(0), 0] {
        bytes.extend_from_slice(&u32::to_be_bytes(value));
    }
    for number in listed {
        let asset = &index.assets[number as usize];
        let resources = asset.resources_in(kind);
        bytes.extend_from_slice(&asset.id_in(kind).to_be_bytes());
        bytes.extend_from_slice(&ARENA_ASSET.to_be_bytes());
        bytes.extend_from_slice(&resources.iter().map(|resource| resource.size).sum::<u32>().to_be_bytes());
        for resource in resources {
            bytes.extend_from_slice(&resource.size.to_be_bytes());
            bytes.extend_from_slice(&resource.alignment.to_be_bytes());
        }
        bytes.extend_from_slice(&[0; 8]);
    }
    bytes
}

fn collection_table(files: &Files) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"CMAP");
    for value in [3, 0, 0, u32::try_from(files.collections.len()).unwrap_or(0), 2, 0, 0] {
        bytes.extend_from_slice(&u32::to_be_bytes(value));
    }
    for collection in &files.collections {
        let entry = CollectionMapEntry {
            id: collection.id,
            parent_id: NO_PARENT,
            payload_offset: FILE_HEADER as u32,
            payload_size: u32::try_from(collection.size).unwrap_or(0),
            asset_count: u32::try_from(collection.assets.len()).unwrap_or(0),
            filename: collection.name.clone(),
            name_offset: 0,
            alignment_pad: 0,
        };
        bytes.extend_from_slice(&entry.id.to_be_bytes());
        bytes.extend_from_slice(&entry.parent_id.to_be_bytes());
        for value in [entry.payload_offset, entry.payload_size, entry.asset_count] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        let mut name = entry.filename.into_bytes();
        name.resize(64, 0);
        bytes.extend_from_slice(&name);
        bytes.extend_from_slice(&[0; 12]);
    }
    bytes
}

fn space_table(files: &Files) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(24 + files.collections.len() * SPACE_ENTRY);
    bytes.extend_from_slice(b"CSPA");
    for value in [3, 0, 0, u32::try_from(files.collections.len()).unwrap_or(0), 0] {
        bytes.extend_from_slice(&u32::to_be_bytes(value));
    }
    for collection in &files.collections {
        bytes.extend_from_slice(&collection.id.to_be_bytes());
        bytes.extend_from_slice(&[collection.space.lod, 0, 0, 0, 0, 0, 0, 0]);
        let space = &collection.space;
        for value in [space.hull_min, space.hull_max, space.geometry_min, space.geometry_max].iter().flatten() {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
    }
    bytes
}

/// Rewrites the first resource of one of the disc's loose world models in place, as the
/// presentation's arenas are.
///
/// # Errors
///
/// When it is not an arena or one of its objects is malformed.
pub fn translate_loose(first: &mut [u8]) -> Result<(), String> {
    translate(first, false, &BTreeSet::new())
}

/// Rewrites a Skate 1 arena's first resource in place as one Skate 2's readers take, for the
/// simulation or the presentation: the objects the other half (or neither) reads are left
/// unregistered, collision mesh headers and instance records take Skate 2's order, and painted
/// layers, the ground and the roads ids of their own.
fn translate(bytes: &mut [u8], simulation: bool, removed: &BTreeSet<u64>) -> Result<(), String> {
    if bytes.get(1..4) != Some(b"RW4") {
        return Err("not an arena".into());
    }
    if simulation {
        for resource in 1..5 {
            put(bytes, 68 + resource * 8, 0)?;
        }
    }
    let kept = |kind: u32| match kind {
        TABLE_OF_CONTENTS | INSTANCES => true,
        CLUSTERED_MESH | VOLUME | SPLINES | LOCATIONS | COLLISION_MODEL | TRIGGERS => simulation,
        PAINTED_TILE | PAINTED_TREE | PAINTED_TABLE | NAV_MESH | ROADS => simulation,
        kind if kind >> 16 == 0x00eb => !simulation && matches!(kind, 0x00eb_0000 | 0x00eb_0001 | 0x00eb_0005),
        _ => !simulation,
    };
    let (count, dictionary) = (word(bytes, 36)? as usize, word(bytes, 48)? as usize);
    let mut unread = BTreeSet::new();
    for number in 0..count {
        let entry = dictionary + number * 24;
        let start = word(bytes, entry)? as usize;
        let skipped = match word(bytes, entry + 20)? {
            INSTANCES => word(bytes, start)? == TRIGGER_INSTANCES,
            PAINTED_TILE => !POPULATION_LAYERS.contains(&word(bytes, start + 8)?),
            _ => false,
        };
        if skipped {
            unread.insert(size_word(number)?);
        }
    }
    for number in 0..count {
        let entry = dictionary + number * 24;
        let (start, size, kind) = (word(bytes, entry)? as usize, word(bytes, entry + 8)? as usize, word(bytes, entry + 20)?);
        if !kept(kind) || unread.contains(&size_word(number)?) {
            if simulation && GPU_RESOURCES.contains(&kind) {
                put(bytes, entry, 0)?;
                put(bytes, entry + 8, 0)?;
            }
            put(bytes, entry + 20, UNUSED_TYPE)?;
            continue;
        }
        if GPU_RESOURCES.contains(&kind) {
            continue;
        }
        let object = bytes.get_mut(start..start + size).ok_or("an object outside its arena")?;
        match kind {
            CLUSTERED_MESH => clustered_mesh(object, u32::try_from(start).map_err(|_| "arena too large")?)?,
            INSTANCES => instances(object, simulation, removed)?,
            PAINTED_TILE => {
                let layer = word(object, 8)?;
                put(object, 8, PAINTED_LAYER | layer)?;
            }
            TABLE_OF_CONTENTS => contents(object, |kind, object| kept(kind) && !unread.contains(&object))?,
            _ => {}
        }
    }
    Ok(())
}

/// Skate 1's collision mesh header has the same fields as Skate 2's from the KD-tree pointer on,
/// 16 bytes later or in another order, and its pointers count from the arena; a cluster has no
/// size of its own.
fn clustered_mesh(mesh: &mut [u8], arena_offset: u32) -> Result<(), String> {
    let malformed = || "malformed collision mesh".to_owned();
    let source: [u8; 0x60] = mesh.get(..0x60).and_then(|header| header.try_into().ok()).ok_or_else(malformed)?;
    let size = word(&source, 0x4c)?;
    let relative = |pointer: u32| pointer.checked_sub(arena_offset).filter(|offset| *offset < size).ok_or_else(malformed);
    let (tree, table, clusters) = (relative(word(&source, 0x30)?)?, relative(word(&source, 0x34)?)?, word(&source, 0x38)?);
    if size as usize > mesh.len() || clusters == 0 {
        return Err(malformed());
    }
    put(mesh, 48, tree)?;
    put(mesh, 52, table)?;
    put(mesh, 56, word(&source, 0x48)?)?;
    mesh[60..62].copy_from_slice(&source[0x50..0x52]);
    mesh[62..64].copy_from_slice(&source[0x57..0x59]);
    for (to, from) in [(64, 0x38), (68, 0x3c), (72, 0x40), (76, 0x44), (80, 0x4c)] {
        put(mesh, to, word(&source, from)?)?;
    }
    mesh[84..89].copy_from_slice(&source[0x52..0x57]);
    // The tree's own pointer is its offset in the tree, moved as the mesh was; a tree without
    // nodes holds whatever its memory did.
    let nodes = if word(mesh, tree as usize + 4)? == 0 { TREE_HEADER } else { relative(word(mesh, tree as usize)?)? } + tree;
    put(mesh, tree as usize, nodes)?;
    let (tree_end, table_end) = (nodes as usize + word(mesh, tree as usize + 4)? as usize * 32, table as usize + clusters as usize * 4);
    if tree_end > size as usize || table_end > size as usize {
        return Err(malformed());
    }
    for number in 0..clusters as usize {
        let start = word(mesh, table as usize + number * 4)? as usize;
        let end = if number + 1 < clusters as usize { word(mesh, table as usize + (number + 1) * 4)? } else { size } as usize;
        let length = end.checked_sub(start).and_then(|length| u16::try_from(length).ok()).filter(|length| *length >= 16).ok_or_else(malformed)?;
        let cluster = mesh.get_mut(start..end).ok_or_else(malformed)?;
        let (vertices, normals, compression) = (cluster[8], cluster[9], cluster[10]);
        cluster[8..10].copy_from_slice(&length.to_be_bytes());
        cluster[10] = vertices;
        cluster[11] = normals;
        cluster[12] = compression;
    }
    Ok(())
}

/// Skate 1's instance record gives the two models before the identities and has no embedded
/// data. The simulation's copy names no render model: its arena holds none.
fn instances(object: &mut [u8], simulation: bool, removed: &BTreeSet<u64>) -> Result<(), String> {
    let (count, first) = (word(object, 4)? as usize, word(object, 12)? as usize);
    for number in 0..count {
        let at = first + number * 160 + 96;
        let record: [u8; 64] = object.get(at..at + 64).and_then(|record| record.try_into().ok()).ok_or("an instance outside its object")?;
        let gone = removed.contains(&long(&record, 16)?);
        let (render, collision) = (word(&record, 0)?, word(&record, 4)?);
        object[at..at + 32].copy_from_slice(&record[8..40]);
        put(object, at + 32, if simulation || gone { 0 } else { render })?;
        put(object, at + 36, if simulation && !gone { collision } else { 0 })?;
        put(object, at + 40, 0)?;
        object[at + 44..at + 60].copy_from_slice(&record[40..56]);
        put(object, at + 60, 0)?;
    }
    Ok(())
}

/// Leaves the registrations of the objects [`translate`] did not keep unread, and gives those both
/// games' cities have under one id another ([`REGISTERED_ID`]).
fn contents(object: &mut [u8], kept: impl Fn(u32, u32) -> bool) -> Result<(), String> {
    let (count, first) = (word(object, 0)? as usize, word(object, 4)? as usize);
    for number in 0..count {
        let at = first + number * 24 + 16;
        // Types from 0x00eb0064 name parts of an object registered beside it.
        let kind = word(object, at)?;
        if kind < FIRST_PART_TYPE && !kept(kind, word(object, at + 4)?) {
            put(object, at, UNUSED_TYPE)?;
        } else if matches!(kind, PAINTED_TILE | NAV_MESH | ROADS) {
            let id = word(object, at - 8)?;
            put(object, at - 8, id ^ REGISTERED_ID)?;
        }
    }
    Ok(())
}

/// An arena's objects, each by its type, in the order of its dictionary.
fn objects(arena: &[u8]) -> Result<Vec<(u32, &[u8])>, String> {
    if arena.get(1..4) != Some(b"RW4") {
        return Err("not an arena".into());
    }
    let (count, dictionary) = (word(arena, 36)? as usize, word(arena, 48)? as usize);
    (0..count)
        .map(|number| {
            let entry = dictionary + number * 24;
            let (start, size) = (word(arena, entry)? as usize, word(arena, entry + 8)? as usize);
            // An object of another resource has its place there: only its type is read.
            Ok((word(arena, entry + 20)?, arena.get(start..start + size).unwrap_or_default()))
        })
        .collect()
}

fn read_at(file: &mut host_path::GameFile, at: u64, bytes: &mut [u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(bytes)).map_err(|error| format!("BAM.xsf at {at:#x}: {error}"))
}

fn word(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes.get(at..at + 4).map(|field| u32::from_be_bytes(field.try_into().expect("4 bytes"))).ok_or_else(|| "truncated".to_owned())
}

fn long(bytes: &[u8], at: usize) -> Result<u64, String> {
    bytes.get(at..at + 8).map(|field| u64::from_be_bytes(field.try_into().expect("8 bytes"))).ok_or_else(|| "truncated".to_owned())
}

fn put(bytes: &mut [u8], at: usize, value: u32) -> Result<(), String> {
    bytes.get_mut(at..at + 4).ok_or("truncated")?.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

fn size_word(value: usize) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| "a collection too large".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A served collision mesh's triangles, and those without area.
    fn triangles(object: &[u8]) -> Result<(usize, usize), String> {
        let mesh = crate::collision::ClusteredMesh::parse(object).map_err(|error| format!("{error:?}"))?;
        let ranges = mesh.kd_tree(object).and_then(|tree| tree.leaf_ranges_for_aabb(object, [f32::MIN; 3], [f32::MAX; 3])).map_err(|error| format!("{error:?}"))?;
        let triangles = mesh.triangles_for_leaf_ranges(object, &ranges).map_err(|error| format!("{error:?}"))?;
        let inside = |point: &[f32; 3]| (0..3).all(|axis| (mesh.bounding_box_min[axis] - 0.01..=mesh.bounding_box_max[axis] + 0.01).contains(&point[axis]));
        if let Some(triangle) = triangles.iter().find(|triangle| !triangle.vertices.iter().all(inside)) {
            return Err(format!("a triangle outside its mesh: {:?}", triangle.vertices));
        }
        if triangles.is_empty() || triangles.len() < mesh.unit_count as usize {
            return Err(format!("{} triangles of {} units", triangles.len(), mesh.unit_count));
        }
        let flat = |[a, b, c]: &[[f32; 3]; 3]| {
            let edge = |to: &[f32; 3]| [0, 1, 2].map(|axis| to[axis] - a[axis]);
            let (one, other) = (edge(b), edge(c));
            [(1, 2), (2, 0), (0, 1)].iter().all(|&(i, j)| one[i] * other[j] - one[j] * other[i] == 0.0)
        };
        Ok((triangles.len(), triangles.iter().filter(|triangle| flat(&triangle.vertices)).count()))
    }

    /// With `SKATE1_DATA` (a disc image or folder): every arena of the disc converts for each file
    /// it is served in, and its collision meshes, locators and volumes read as Skate 2's, each
    /// mesh's triangles inside its bounds.
    #[test]
    #[ignore = "requires external SKATE1_DATA"]
    fn every_arena_of_the_disc_is_served() {
        let Some(root) = std::env::var_os("SKATE1_DATA").map(PathBuf::from) else { return };
        let on_disc = |relative: &str| relative.split('\\').fold(root.clone(), |path, part| path.join(part));
        let read = |extension: &str| host_path::read(&on_disc(&format!("data\\content\\world\\stream\\BAM.{extension}"))).expect("a stream table");
        let mut mounts = crate::mount::MountSet::new();
        mounts.push(crate::mount::MountedBig::open(on_disc("data\\big\\miscload.big"), false).expect("miscload.big"));
        let stream = Skate1Stream::open(Sources {
            stream: on_disc("data\\content\\world\\stream\\BAM.xsf"),
            assets: read("xst"),
            collections: read("xsm"),
            space: read("xss"),
            locations: read("loc"),
            tiles: mounts.read_path("data\\stream\\BAM.xml").expect("BAM.xml"),
            removed_instances: BTreeSet::new(),
            missions: Vec::new(),
            kept: std::env::var_os("SKATE1_INDEX").map(PathBuf::from),
        })
        .expect("the disc's stream");
        let index = stream.index().expect("the disc's index");
        let next = std::sync::atomic::AtomicUsize::new(0);
        let check = || {
            let mut file = host_path::open(&stream.sources.stream).expect("BAM.xsf");
            let (mut served, mut failures) = ([0_usize; 8], Vec::new());
            while let Some(asset) = index.assets.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                let kinds: &[Kind] = match asset.class {
                    Class::Simulation => &[Kind::Simulation],
                    Class::Model => &[Kind::Simulation, Kind::Presentation],
                    Class::Texture => &[Kind::Texture],
                };
                for &kind in kinds {
                    let result = stream.arena(&mut file, asset).and_then(|arena| stream.first_resource(asset, kind, &arena)).and_then(|first| {
                        for (object_kind, object) in objects(&first)? {
                            match object_kind {
                                CLUSTERED_MESH => {
                                    let (triangles, flat) = triangles(object).map_err(|error| format!("asset {:016x}: {error}", asset.id))?;
                                    served[3] += triangles;
                                    served[4] += flat;
                                }
                                LOCATIONS => LocationDescData::parse(object).map(|_| ()).map_err(|error| format!("{error:?}"))?,
                                TRIGGERS => TriggerInstanceData::parse(object).map(|_| ()).map_err(|error| format!("{error:?}"))?,
                                NAV_MESH => served[5] += 1,
                                ROADS => served[6] += 1,
                                PAINTED_TILE => {
                                    let layer = word(object, 8)?;
                                    if !POPULATION_LAYERS.iter().any(|population| layer == PAINTED_LAYER | population) {
                                        return Err(format!("asset {:016x}: painted layer {layer:#x} is served", asset.id));
                                    }
                                    served[7] += 1;
                                }
                                _ => {}
                            }
                        }
                        Ok(())
                    });
                    served[kind as usize] += 1;
                    failures.extend(result.err());
                }
            }
            (served, failures)
        };
        let parts: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..6).map(|_| scope.spawn(check)).collect();
            workers.into_iter().map(|worker| worker.join().expect("a worker")).collect()
        });
        let served = parts.iter().fold([0; 8], |sum, (part, _)| [0, 1, 2, 3, 4, 5, 6, 7].map(|kind| sum[kind] + part[kind]));
        let failures: Vec<&String> = parts.iter().flat_map(|(_, failures)| failures).collect();
        println!("{:?} arenas in the Sim, Pres and Tex files, {} refused; {} collision triangles, {} without area", &served[..3], failures.len(), served[3], served[4]);
        assert!(failures.is_empty(), "{failures:#?}");
        assert_eq!(served[5..], [231, 91, 1304], "the pedestrians' ground, the road records and the painted squares of who is where");
        let painted: usize = stream.colours.read().expect("no worker failed").values().map(Vec::len).sum();
        assert_eq!(painted, 344, "squares of the colour layer");
        // Zen Plaza, the Library and the Parkade.
        for (locator, region) in [("Z_Zen", 0x88), ("Z_Library", 0x8c), ("Z_Parkade", 0x8a)] {
            let table = crate::location::LocationTable::parse(&stream.sources.locations).expect("BAM.loc");
            let place = table.locations.iter().find(|location| location.name.eq_ignore_ascii_case(locator)).expect(locator).transform;
            assert_eq!(stream.colour_region(place[12], place[14]), Some(region), "{locator}");
        }
    }

    #[test]
    fn a_colour_square_is_read_down_to_its_leaves() {
        let words = |values: &[u32]| values.iter().flat_map(|value| value.to_be_bytes()).collect::<Vec<u8>>();
        let mut tree = words(&[(-1088.0_f32).to_bits(), (-2240.0_f32).to_bits(), 0, 0, 64.0_f32.to_bits(), 64.0_f32.to_bits(), 0, 0, 5, 48, 0, 0]);
        let leaf = |key| [u16::MAX, u16::MAX, u16::MAX, u16::MAX, key];
        for node in [[1, 2, 3, 4, u16::MAX], leaf(0), leaf(1), leaf(0), leaf(u16::MAX)] {
            tree.extend(node.iter().flat_map(|field: &u16| field.to_be_bytes()));
        }
        let table = words(&[2, 2, 0, 20, 36, 36, 1, 40, 1, 0x89, 0x88]);
        // The table's entries start at 20, a key's place and a count each.
        let tile = ColourTile::read(&tree, &table).expect("a square");
        assert_eq!(tile.keys, [0x89, 0x88]);
        assert_eq!(tile.key_at([-1100.0, -2250.0]), Some(0x89));
        assert_eq!(tile.key_at([-1100.0, -2230.0]), Some(0x88));
        assert_eq!(tile.key_at([-1080.0, -2250.0]), Some(0x89));
        assert_eq!(tile.key_at([-1080.0, -2230.0]), None, "an unpainted leaf");
        assert_eq!(tile.key_at([-1000.0, -2240.0]), None, "outside the square");
        assert!(ColourTile::read(&tree[..60], &table).is_err());
    }

    #[test]
    fn a_kept_index_is_read_only_whole_and_for_its_own_disc() {
        let cells = vec![vec![(7, 128, 40), (0x8000_0000_0000_0001, 256, 100)], Vec::new(), vec![(7, 512, 40)]];
        let kept = write_kept(11, &cells);
        assert_eq!(kept.len(), KEPT_HEADER + 3 * BLOCK_SIZE);
        assert_eq!(read_kept(&kept, 11, &[2, 0, 1], 552), Some(cells));
        assert_eq!(read_kept(&kept, 12, &[2, 0, 1], 552), None, "another disc's");
        assert_eq!(read_kept(&kept, 11, &[2, 0, 2], 552), None, "other collections");
        assert_eq!(read_kept(&kept, 11, &[2, 0, 1], 551), None, "a block past the stream's end");
        assert_eq!(read_kept(&kept[..kept.len() - 1], 11, &[2, 0, 1], 552), None, "cut short");
        assert_eq!(read_kept(&[], 11, &[2, 0, 1], 552), None, "empty");
        let mut damaged = kept;
        damaged[KEPT_HEADER + 3] ^= 1;
        assert_eq!(read_kept(&damaged, 11, &[2, 0, 1], 552), None, "damaged");
    }
}

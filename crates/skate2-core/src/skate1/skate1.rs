//! PC port addition: a linked Skate 1 disc, played as downloadable content. The player picks
//! Skate 1's `default.xex` or disc image on the Downloadable Content screen ("Link Skate 1
//! Data"); its `data` is read in place.
//!
//! What it adds, beside a linked Skate 3 data folder or without one:
//! - Skate 1's city as an additional world standing where San Vanelona does, as a Skate 3 district
//!   does (`crate::skate3::is_district_world`), its stream served by
//!   [`skate2_formats::skate1_stream`].
//! - Its places as challenge map teleports and free skate locations, with its own census of
//!   pedestrians and traffic (`population`).
//! - The online Map Pool's Skate 1: a free skate at each spot, one over the whole city, its 26
//!   Spot Battles and its 9 online games of S.K.A.T.E., which run Skate 2's own over Skate 1's
//!   spots ([`Skate1Data::graft_online_challenges`]).
//!
//! `docs/skate-1-data.md` has the formats and the rules.

pub mod materials;
pub(crate) mod population;

use crate::{
    challenge::{
        attrib_db::{AttribDb, Attribute, Element, ForeignNode, Synthesis},
        keys::{class, hash64, hash_value32},
    },
    online::catalog::shared_place_key,
    skate3::{District, DistrictSpec, OnlineSpot, Spot, decode_strings, open, record_reference},
};
use materials::WorldMaterial;
use skate2_formats::{
    host_path,
    localization::string_hash,
    location::LocationTable,
    mount::MountSet,
    pegasus::LocationDescData,
    skate1_stream::{Mission, Skate1Stream, Sources, WORLD},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// The city, as the shared world functions take a district.
pub const SPEC: DistrictSpec = DistrictSpec {
    key: "skate1_sanvan",
    world: "",
    stream: WORLD,
    render_location: "",
    proxy: "",
    title: "San Van",
    // The sky, and the city past the streamed cells.
    loose: &[
        "data\\content\\world\\models\\DIST_skybox_Textures.rx2",
        "data\\content\\world\\models\\DIST_skybox.rx2",
        "data\\content\\world\\models\\DIST_ProxyWorld_Textures.rx2",
        "data\\content\\world\\models\\DIST_ProxyWorld.rx2",
    ],
};
/// The name of the collection [`SPEC`]'s loose models are held in.
pub const LOOSE_COLLECTION: &str = "skate1_loose";

/// The Downloadable Content screen's row.
pub const PACK_TITLE: &str = "Skate 1";
pub const PACK_DESCRIPTION: &str = "Skate 1's San Van with its spots as challenge map teleports, and the online Map Pool's Skate 1: its free skates, its 26 Spot Battles and its 9 games of S.K.A.T.E.";

const STREAM: &str = "data\\content\\world\\stream\\BAM";
const DATABASE: &str = "data\\db\\skater.vlt";
/// The archives read, where the disc has them: the city's tiles and the places' boundaries, the
/// strings, the sky, the challenges' arenas.
const ARCHIVES: [&str; 5] = ["data\\big\\miscload.big", "data\\big\\miscgame.big", "data\\big\\miscboot.big", "data\\big\\english.big", "data\\big\\missions.big"];
const TILES: &str = "data\\stream\\BAM.xml";
const MISSIONS: &str = "data\\content\\missions";
const ENGLISH: &str = "data\\fe\\languages\\english\\LANGUAGE_English";

/// Skate 1's `challenges` fields.
mod field {
    pub const NAME: u64 = 0x942a_b8ae_e4b4_14ed;
    /// `LocationID`: the string id of the battle's name.
    pub const LOCATION_ID: u64 = 0xc95d_cfb6_0acf_8393;
    pub const SKATE_ATTEMPT_SPAWN_POINT: u64 = 0xa27c_d826_db41_c688;
    /// `Location`: the observers' locator.
    pub const LOCATION: u64 = 0xf1c6_d5fa_4a23_951e;
    pub const VISUAL_INDICATORS: u64 = 0x7ae8_fef7_7a54_bb91;
    pub const OTS_SCORING_BOUNDARY: u64 = 0x232a_8bed_9679_d405;
    pub const TIME_LIMIT: u64 = 0xf89b_fdfc_8899_0f17;
    pub const NUM_ROUNDS: u64 = 0xb273_83eb_9213_09de;
    /// S.K.A.T.E.'s: `SkateWaitingLocation`, `SpotVolumes`, `ScoringBoundary`,
    /// `UserAttemptTimeOut`, and the name of the challenge's arena.
    pub const SKATE_WAITING_LOCATION: u64 = 0xb7a5_a36f_aec1_c220;
    pub const SPOT_VOLUMES: u64 = 0x00ec_6afd_7f8a_76d8;
    pub const SCORING_BOUNDARY: u64 = 0xfc7c_6353_408b_885c;
    pub const USER_ATTEMPT_TIME_OUT: u64 = 0x4187_fc11_6f50_e4bb;
    pub const MISSION: u64 = 0x6266_ab67_d97a_c208;
    pub const TITLE: u64 = 0xe2a5_0788_b6c2_0c92;
    /// The instances a location has while it is locked (`tUnlockableInstanceID`).
    pub const LOCKED_INSTANCES: u64 = 0xb01e_ffde_4f11_cfdb;
}

/// The Skate 2 fields a battle sets, on the challenge, its global data and its local data.
mod skate2 {
    pub const GLOBAL_DATA: u64 = 0x2449_1bf0_0316_aa45;
    pub const LOCAL_DATA: u64 = 0xd7bb_2b16_0caf_8ed6;
    pub const TITLE: u64 = 0xe2a5_0788_b6c2_0c92;
    pub const DEBUG_NAME: u64 = 0xfaa8_1ec4_261f_c04c;
    pub const DESCRIPTION: u64 = 0x6b0b_d2ba_e508_b742;
    pub const REQUIRED_CHALLENGE_HULL: u64 = 0x876b_f081_9aa5_8858;
    pub const FE_LARGE_IMAGE: u64 = 0x7974_27ed_230c_9980;
    pub const SPOT_VOLUMES: u64 = 0x00ec_6afd_7f8a_76d8;
    pub const SCORING_BOUNDARY: u64 = 0xfc7c_6353_408b_885c;
    pub const START_LOCATION: u64 = 0xe9b6_99e3_1f7c_45ca;
    pub const MAP_START_LOCATION: u64 = 0xa6e8_9247_15a1_5cec;
    pub const TURN_BASED_ATTEMPT_SPAWN_POINT: u64 = 0x5382_98df_635d_3f72;
    pub const TURN_BASED_WAITING_LOCATION: u64 = 0x8357_b4a9_1366_b98e;
    pub const CONTEST_CUMULATIVE_SCORING: u64 = 0xbf51_d1ae_70a1_a24e;
    pub const INTRO_PRESENTATION_EVENTS: u64 = 0xbc45_6e59_56e1_ef68;
    pub const MANUAL_WALK_CONNECT_IN_SPOT_VOLUMES: u64 = 0x0a67_5615_20c8_5c04;
    pub const NUM_SEQUENCES_TO_END_TURN: u64 = 0xbeba_1d8b_453f_8137;
    pub const NIS_FLYTHROUGH_DEFINITION: u64 = 0x8132_5b07_7445_a249;
    pub const CHALLENGE_BOUNDARY: u64 = 0xb894_8105_0d48_4ed9;
    pub const TURN_BASED_START_VOLUME: u64 = 0xed8c_312e_a6b4_662f;
    pub const SKATE_CHALLENGE_PATHS: u64 = 0x94e9_e347_4802_a0f5;
}

/// The parents of Skate 1's battles for one console and for online play, a pair of which share
/// their attempt locator; the online one names the battle's boundary file.
const LOCAL_BATTLES: &str = "ownthespot_multi_offline";
const ONLINE_BATTLES: &str = "ownthespot_online";
/// The parent of its online games of S.K.A.T.E.
const ONLINE_SKATES: &str = "skate_online";
/// The template of the locked areas' records.
const LOCKED_AREAS: u64 = 0xbc5f_68b2_ae65_f212;

/// Skate 2's `eChallengeTypes` of a free skate and its network challenge type.
const FREE_SKATE: (i32, u8) = (22, skate2_net::protocol::challenge::ONLINE_FREE_SKATE);

/// Which of Skate 2's games one of Skate 1's runs as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rules {
    SpotBattle,
    Skate,
}

impl Rules {
    /// Its `eChallengeTypes` (`OwnTheSpot`, `SKATE`) and its network challenge type.
    const fn kind(self) -> (i32, u8) {
        match self {
            Self::SpotBattle => (9, skate2_net::protocol::challenge::OWN_THE_SPOT),
            Self::Skate => (4, skate2_net::protocol::challenge::SKATE),
        }
    }

    /// Skate 2's online challenge it is a copy of (Skate 3's games run as the same ones).
    const fn template(self) -> &'static str {
        match self {
            Self::SpotBattle => "f_1a_24_ots_svm13_rockgap_ol",
            Self::Skate => "ol_skate_01_ot_plazastairs",
        }
    }

    /// What ends a game's key, which only players whose games run the same script may share.
    /// Skate 3 Community Edition has other keys for its battles, which run Skate 3's script. A
    /// game of S.K.A.T.E. takes a spot entry before its turn is live; the first builds with
    /// Skate 1's games did not, and had these keys without the suffix.
    const fn key_suffix(self) -> &'static str {
        match self {
            Self::SpotBattle => "",
            Self::Skate => "_2",
        }
    }

    /// The template's fields a copy does not have: what is about the template's own spot.
    const fn dropped(self) -> &'static [u64] {
        match self {
            Self::SpotBattle => &[skate2::INTRO_PRESENTATION_EVENTS, skate2::DEBUG_NAME, skate2::DESCRIPTION],
            Self::Skate => &[
                skate2::INTRO_PRESENTATION_EVENTS,
                skate2::DEBUG_NAME,
                skate2::DESCRIPTION,
                skate2::TURN_BASED_START_VOLUME,
                skate2::SKATE_CHALLENGE_PATHS,
            ],
        }
    }
}
/// The element of a volume reference (a `char*` and the volume's 64-bit id at 8) and of
/// Skate 2's visual indicator, whose locator is at 24.
const VOLUME_SIZE: u16 = 16;
const INDICATOR_LOCATOR: u32 = 24;

/// The battles the original's Party Play lists first, by `LocationID`; the numbered ones follow.
const FIRST_BATTLES: [&str; 6] = [
    "ID_LOCATION_MP_WAREHOUSESTEPS",
    "ID_LOCATION_MP_SPOTBATTLE_FINANCIAL_MATRIXRAIL",
    "ID_LOCATION_MP_SPOTBATTLE_MINIMEGA",
    "ID_LOCATION_MP_SPOTBATTLE_GARBAGECHUTE",
    "ID_LOCATION_MP_X_GAMES",
    "ID_LOCATION_MP_D_WAY_MEGAPARK",
];

/// The free skate spots (`BAM.loc`'s `Z_` locators) and their titles.
const SPOTS: [(&str, &str); 22] = [
    ("Z_ArtGallery", "Art Gallery"),
    ("Z_Cathedral", "Cathedral"),
    ("Z_CityHall", "City Hall"),
    ("Z_Community", "Community Center"),
    ("Z_DIYPark", "DIY Skate Park"),
    ("Z_Dyrdek", "Dyrdek"),
    ("Z_Joel", "Joel"),
    ("Z_Library", "Library"),
    ("Z_Matrix", "Matrix Plaza"),
    ("Z_MegaPark", "Mega Park"),
    ("Z_Monument", "Monument"),
    ("Z_Parkade", "Parkade"),
    ("Z_PJMansion", "PJ Mansion"),
    ("Z_PlanB", "Plan B"),
    ("Z_Regs", "Regs"),
    ("Z_School", "School"),
    ("Z_SkatePlaza", "Skate Plaza"),
    ("Z_Slappys", "Slappy's"),
    ("Z_UrbanResTop", "Urban Res Top"),
    ("Z_Warehouse", "Warehouse"),
    ("Z_XGames", "X Games"),
    ("Z_Zen", "Zen"),
];
/// The other teleports: the subway stations and the skate shops.
const STATIONS: [(&str, &str); 12] = [
    ("Financial_subway1001_spawn", "Subway: Financial 1"),
    ("Financial_subway1002_spawn", "Subway: Financial 2"),
    ("Old_Town_subway1001_spawn", "Subway: Old Town 1"),
    ("Old_Town_subway1002_spawn", "Subway: Old Town 2"),
    ("Old_Town_subway1003_spawn", "Subway: Old Town 3"),
    ("suburbs_subway1001_spawn", "Subway: Suburbs 1"),
    ("suburbs_subway1002_spawn", "Subway: Suburbs 2"),
    ("suburbs_subway1003_spawn", "Subway: Suburbs 3"),
    ("Urban_Res_ArtGallery_subway_spawn", "Subway: Art Gallery"),
    ("Financial_skateshop1001_spawn", "Skate Shop: Financial"),
    ("Urban_Res_skateshop1001_spawn", "Skate Shop: Urban Res"),
    ("old_town_punkshop_spawn", "Skate Shop: Old Town Punk Shop"),
];
/// The free skate over the whole city, its title and the spot its players start at: Skate 3
/// Community Edition's place, as the spots' are.
const WHOLE_CITY: (&str, &str, &str) = ("whole_sanvanelonaskate1", "All of San Van", "Z_Community");

/// Why a folder is not Skate 1's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skate1Error {
    /// The file picked is not in Skate 1's folder.
    NotSkate1(String),
    /// A file of Skate 1's could not be read.
    Read(String),
}

impl std::fmt::Display for Skate1Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSkate1(why) => write!(f, "is not a Skate 1 game folder ({why})"),
            Self::Read(why) => write!(f, "could not be read ({why})"),
        }
    }
}

impl std::error::Error for Skate1Error {}

/// A volume a game names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Volume {
    name: String,
    id: u64,
}

/// One of Skate 1's Spot Battles or games of S.K.A.T.E.
#[derive(Clone, Debug)]
struct Game {
    rules: Rules,
    /// Its `challenges` key in the game's database: its place's key online.
    key: u64,
    name: String,
    title: String,
    /// The skater's start, and where the others wait (eight spawn points).
    attempt: String,
    observers: String,
    indicators: Vec<String>,
    /// The spot: a battle's scoring volumes, or the volumes a trick is set through.
    spot: Vec<Volume>,
    /// The volume around it.
    limit: Volume,
    /// The cells its own arenas are served in, whose locators can stand in others.
    served: Vec<(i32, i32)>,
    time_limit: f32,
    rounds: i32,
    /// `data\boundary\<name>.xml`.
    boundary: String,
}

/// A linked Skate 1 disc or folder.
pub struct Skate1Data {
    /// The folder holding `data`, or the disc image.
    pub root: PathBuf,
    /// Skate 1's own archives and loose files.
    pub mounts: Arc<MountSet>,
    /// Its city as a Skate 2 stream.
    pub stream: Arc<Skate1Stream>,
    /// Its database.
    pub db: Arc<AttribDb>,
    /// Its world materials by collection.
    materials: HashMap<u64, WorldMaterial>,
    pub district: District,
    /// The online games, by title with the city's first.
    pub online: Vec<OnlineSpot>,
    games: Vec<Game>,
    /// `BAM.loc`'s transforms by `GetHashValue32(name)`.
    locators: HashMap<u32, [f32; 16]>,
    /// The compiled locations of the cells read, by cell.
    cells: Mutex<HashMap<(i32, i32), Arc<Vec<LocationDescData>>>>,
}

impl std::fmt::Debug for Skate1Data {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Skate1Data").field("root", &self.root).field("online", &self.online.len()).finish_non_exhaustive()
    }
}

fn on_disc(root: &Path, relative: &str) -> PathBuf {
    host_path::on_disk(&root.join(relative.replace('\\', std::path::MAIN_SEPARATOR_STR)))
}

/// Whether `root` is Skate 1's folder: its city's stream, which no other game keeps loose, its
/// database and its tiles' archive.
///
/// # Errors
///
/// [`Skate1Error::NotSkate1`] naming the first file missing.
pub fn validate(root: &Path) -> Result<(), Skate1Error> {
    let stream = ["xst", "xsm", "xss", "xsf", "loc"].map(|extension| format!("{STREAM}.{extension}"));
    for relative in stream.iter().map(String::as_str).chain([DATABASE, "data\\db\\skater.bin", ARCHIVES[0]]) {
        if !host_path::is_file(&on_disc(root, relative)) {
            return Err(Skate1Error::NotSkate1(format!("no {relative}")));
        }
    }
    Ok(())
}

/// Skate 1's names are in capitals ("ARE YOU NUTS?"), the menus' in title case.
fn title_case(name: &str) -> String {
    if name.chars().any(char::is_lowercase) {
        return name.to_owned();
    }
    let mut starts = true;
    name.chars()
        .map(|c| {
            if c.is_alphabetic() {
                let c = if starts { c } else { c.to_lowercase().next().unwrap_or(c) };
                starts = false;
                c
            } else {
                starts = starts || matches!(c, ' ' | '-' | '/');
                c
            }
        })
        .collect()
}

/// The original's order of the battles.
fn order(location: &str) -> usize {
    if let Some(at) = FIRST_BATTLES.iter().position(|first| *first == location) {
        return at;
    }
    let number = location.strip_prefix("ID_LOCATION_MP_FP_U1_OWNSPOT_").and_then(|number| number.parse::<usize>().ok());
    FIRST_BATTLES.len() + number.unwrap_or(usize::from(u8::MAX))
}

/// Each element's name (its `char*` at `at`).
fn names(value: Attribute<'_>, db: &AttribDb, at: u32) -> Vec<String> {
    (0..value.len()).filter_map(|index| db.text_at(value.data(index)?.offset_by(at))).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn volumes(value: Attribute<'_>, db: &AttribDb) -> Vec<Volume> {
    (0..value.len())
        .filter_map(|index| {
            let id = u64::from_be_bytes(value.value_bytes(index)?.get(8..16)?.try_into().ok()?);
            let name = db.text_at(value.data(index)?).unwrap_or_default().to_owned();
            (id != 0).then_some(Volume { name, id })
        })
        .collect()
}

/// Skate 1's battles for one console, each with its title and the boundary of its online twin,
/// then its online games of S.K.A.T.E. A game whose spot stands in no arena the city is served
/// with (`missions`, for S.K.A.T.E.) is left out.
fn games(db: &AttribDb, strings: &HashMap<u32, String>, locators: &HashMap<u32, [f32; 16]>, missions: &[Mission]) -> Vec<Game> {
    let text = |key, field| db.attribute(class::CHALLENGES, key, field).and_then(|value| value.text(0)).map(str::to_owned);
    let of = |parent: &str| {
        let parent = hash64(parent);
        db.collections(class::CHALLENGES).iter().copied().filter(move |&key| db.parent(class::CHALLENGES, key) == Some(parent))
    };
    let english = |id: &str| strings.get(&string_hash(id.as_bytes())).filter(|title| !title.is_empty()).map(|title| title_case(title));
    let boundaries: HashMap<String, String> =
        of(ONLINE_BATTLES).filter_map(|key| Some((text(key, field::SKATE_ATTEMPT_SPAWN_POINT)?, text(key, field::NAME)?))).collect();
    let mut found: Vec<(usize, Game)> = Vec::new();
    for (rules, key) in of(LOCAL_BATTLES).map(|key| (Rules::SpotBattle, key)).chain(of(ONLINE_SKATES).map(|key| (Rules::Skate, key))) {
        let value = |field| db.attribute(class::CHALLENGES, key, field);
        let number = |field| value(field).and_then(|value| value.f32(0)).unwrap_or_default();
        let volumes = |field| value(field).map(|value| volumes(value, db)).unwrap_or_default();
        let Some(name) = text(key, field::NAME) else { continue };
        let location = text(key, field::LOCATION_ID).unwrap_or_default();
        let attempt = text(key, field::SKATE_ATTEMPT_SPAWN_POINT).unwrap_or_default();
        let (observers, spot, limit, time_limit, rounds) = match rules {
            Rules::SpotBattle => (
                field::LOCATION,
                volumes(field::OTS_SCORING_BOUNDARY),
                None,
                number(field::TIME_LIMIT),
                value(field::NUM_ROUNDS).and_then(|value| value.i32(0)).unwrap_or_default(),
            ),
            Rules::Skate => {
                (field::SKATE_WAITING_LOCATION, volumes(field::SPOT_VOLUMES), volumes(field::SCORING_BOUNDARY).pop(), number(field::USER_ATTEMPT_TIME_OUT), 1)
            }
        };
        let observers = text(key, observers).unwrap_or_default();
        let title = text(key, field::TITLE)
            .filter(|_| rules == Rules::Skate)
            .and_then(|id| english(&id))
            .or_else(|| english(&location))
            .unwrap_or_else(|| name.clone());
        let placed = |name: &str| locators.contains_key(&hash_value32(name));
        let stands = rules == Rules::SpotBattle || spot.iter().all(|volume| missions.iter().any(|mission| mission.volumes.contains(&volume.id)));
        let Some(limit) = limit.or_else(|| spot.first().cloned()).filter(|_| placed(&attempt) && placed(&observers) && stands && time_limit > 0.0 && rounds > 0) else {
            eprintln!("skate 1 data: {name} lacks a locator, its spot or its rules");
            continue;
        };
        let place = format!("skate1_{name}");
        found.push((order(&location), Game {
            rules,
            key: hash64(&format!("skate2-native/{place}{}", rules.key_suffix())),
            title,
            boundary: boundaries.get(&attempt).filter(|_| rules == Rules::SpotBattle).cloned().unwrap_or_else(|| name.clone()),
            indicators: value(field::VISUAL_INDICATORS).map(|value| names(value, db, 4)).unwrap_or_default(),
            name: place,
            attempt,
            observers,
            served: missions.iter().filter(|mission| spot.iter().any(|volume| mission.volumes.contains(&volume.id))).map(|mission| mission.cell).collect(),
            spot,
            limit,
            time_limit,
            rounds,
        }));
    }
    found.sort_by(|(a, one), (b, other)| (one.rules.kind().0 != 9, a, &one.name).cmp(&(other.rules.kind().0 != 9, b, &other.name)));
    found.into_iter().map(|(_, game)| game).collect()
}

/// The arenas of the online games of S.K.A.T.E., which the city's stream does not hold.
fn missions(db: &AttribDb, mounts: &MountSet) -> Vec<Mission> {
    let parent = hash64(ONLINE_SKATES);
    db.collections(class::CHALLENGES)
        .iter()
        .filter(|&&key| db.parent(class::CHALLENGES, key) == Some(parent))
        .filter_map(|&key| {
            let name = db.attribute(class::CHALLENGES, key, field::MISSION)?.text(0)?.to_owned();
            let read = mounts.read_path(&format!("{MISSIONS}\\{name}.rx2")).map_err(|error| error.to_string());
            read.and_then(|arena| Mission::open(&name, arena)).map_err(|error| eprintln!("skate 1 data: {name}: {error}")).ok()
        })
        .collect()
}

/// The local identities of the locked areas' own instances.
fn locked_instances(db: &AttribDb) -> BTreeSet<u64> {
    db.collections(class::CHALLENGES)
        .iter()
        .filter(|&&key| db.parent(class::CHALLENGES, key) == Some(LOCKED_AREAS))
        .filter_map(|&key| db.attribute(class::CHALLENGES, key, field::LOCKED_INSTANCES))
        .flat_map(|value| (0..value.len()).filter_map(move |index| Some(u64::from_be_bytes(value.value_bytes(index)?.get(8..16)?.try_into().ok()?))))
        .collect()
}

impl Skate1Data {
    /// Opens the Skate 1 folder or disc image `root`. The city's index is kept in the file `kept`
    /// once it was made ([`Skate1Stream::prepare`]).
    ///
    /// # Errors
    ///
    /// [`Skate1Error`] when it is not Skate 1's, or its database or stream tables cannot be read.
    pub fn open(root: &Path, kept: Option<PathBuf>) -> Result<Self, Skate1Error> {
        validate(root)?;
        let read = |relative: &str| host_path::read(&on_disc(root, relative)).map_err(|error| Skate1Error::Read(format!("{relative}: {error}")));
        let mut mounts = MountSet::new();
        for relative in ARCHIVES {
            let path = on_disc(root, relative);
            if host_path::is_file(&path) {
                mounts.push(open(&path).map_err(|error| Skate1Error::Read(error.to_string()))?);
            }
        }
        mounts.set_loose_root(root);
        let db = AttribDb::load(&mounts, &[DATABASE]).map_err(|error| Skate1Error::Read(error.to_string()))?;
        let mut strings = HashMap::new();
        let english = mounts
            .read_path(&format!("{ENGLISH}_HISTOGRAM.BIN"))
            .and_then(|histogram| Ok((histogram, mounts.read_path(&format!("{ENGLISH}_Global.BIN"))?)))
            .map_err(|error| error.to_string())
            .and_then(|(histogram, global)| decode_strings(&histogram, &global, &mut strings));
        if let Err(error) = english {
            eprintln!("skate 1 data: English strings: {error}");
        }
        let locations = read(&format!("{STREAM}.loc"))?;
        let table = LocationTable::parse(&locations).map_err(|error| Skate1Error::Read(format!("BAM.loc: {error}")))?;
        let mut locators: HashMap<u32, [f32; 16]> = table.locations.iter().rev().map(|location| (hash_value32(&location.name), location.transform)).collect();
        let missions = missions(&db, &mounts);
        for location in missions.iter().flat_map(|mission| &mission.locations).flat_map(|held| &held.locations) {
            if let Some(name) = &location.name {
                locators.entry(hash_value32(name)).or_insert(location.transform);
            }
        }
        let games = games(&db, &strings, &locators, &missions);
        let stream = Skate1Stream::open(Sources {
            stream: on_disc(root, &format!("{STREAM}.xsf")),
            assets: read(&format!("{STREAM}.xst"))?,
            collections: read(&format!("{STREAM}.xsm"))?,
            space: read(&format!("{STREAM}.xss"))?,
            locations,
            tiles: mounts.read_path(TILES).map_err(|error| Skate1Error::Read(format!("{TILES}: {error}")))?,
            removed_instances: locked_instances(&db),
            missions,
            kept,
        })
        .map_err(Skate1Error::Read)?;
        let render_location = hash64(SPEC.key);
        let spots = SPOTS
            .iter()
            .chain(&STATIONS)
            .filter_map(|&(locator, title)| {
                let transform = *locators.get(&hash_value32(locator))?;
                let name = locator.to_ascii_lowercase();
                Some(Spot { key: hash64(&format!("skate1/{name}")), name, title: title.to_owned(), locator: locator.to_owned(), transform })
            })
            .collect();
        let materials = materials::read(&db);
        let online = online_places(&games, &locators, render_location);
        let battles = games.iter().filter(|game| game.rules == Rules::SpotBattle).count();
        eprintln!("skate 1 data: {} online places, {battles} of them Spot Battles and {} S.K.A.T.E.", online.len(), games.len() - battles);
        Ok(Self {
            root: root.to_owned(),
            mounts: Arc::new(mounts),
            stream: Arc::new(stream),
            db: Arc::new(db),
            materials,
            district: District { spec: SPEC, render_location, spots },
            online,
            games,
            locators,
            cells: Mutex::new(HashMap::new()),
        })
    }

    /// The world material of a `material_model` collection, or the default one, which a name
    /// without a collection takes.
    #[must_use]
    pub fn material(&self, collection: u64) -> Option<&WorldMaterial> {
        self.materials.get(&collection).or_else(|| self.materials.get(&hash64("default")))
    }

    /// The online place with this key.
    #[must_use]
    pub fn online_spot(&self, key: u64) -> Option<&OnlineSpot> {
        self.online.iter().find(|spot| spot.key == key)
    }

    /// The online places of a network challenge type, in order.
    #[must_use]
    pub fn online_spots(&self, net_type: u8) -> Vec<&OnlineSpot> {
        self.online.iter().filter(|spot| spot.net_type == net_type).collect()
    }

    fn game(&self, key: u64) -> Option<&Game> {
        self.games.iter().find(|game| game.key == key)
    }

    /// The boundary file of the online place with this key (`data\boundary\<name>.xml`): a
    /// game's, where the disc has the file; a free skate has none, as in Skate 3 Community Edition.
    #[must_use]
    pub fn boundary(&self, key: u64) -> Option<&str> {
        self.game(key).map(|game| game.boundary.as_str())
    }

    /// `BAM.loc`'s transforms by `GetHashValue32(name)`.
    #[must_use]
    pub fn locator_transforms(&self) -> &HashMap<u32, [f32; 16]> {
        &self.locators
    }

    /// The cell's compiled locations, read once.
    fn cell_locations(&self, cell: (i32, i32)) -> Arc<Vec<LocationDescData>> {
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = cells.get(&cell) {
            return Arc::clone(held);
        }
        let read = Arc::new(self.stream.cell_locations(cell).unwrap_or_else(|error| {
            eprintln!("skate 1 data: {error}");
            Vec::new()
        }));
        cells.insert(cell, Arc::clone(&read));
        read
    }

    /// The compiled locations the rounds of the places `keys` find their spawn points among: those
    /// of the cells their locators stand in and their arenas are served in, which a round may ask
    /// for before the cells are in.
    #[must_use]
    pub fn locations_of(&self, keys: impl IntoIterator<Item = u64>) -> Vec<Arc<Vec<LocationDescData>>> {
        let mut cells = BTreeSet::new();
        let mut found = Vec::new();
        for game in keys.into_iter().filter_map(|key| self.game(key)) {
            let named = [&game.observers, &game.attempt].into_iter().chain(&game.indicators);
            let stand = named.filter_map(|name| self.locators.get(&hash_value32(name))).map(|transform| Skate1Stream::cell_of([transform[12], transform[13], transform[14]]));
            for cell in stand.chain(game.served.iter().copied()) {
                if cells.insert(cell) {
                    found.push(self.cell_locations(cell));
                }
            }
        }
        found
    }

    /// Where a player of the place starts without a spawn point of its own: beside the locator,
    /// then behind, on a 1.2 m grid across its heading.
    #[must_use]
    pub fn grid_spawn(transform: [f32; 16], player: u8) -> [f32; 16] {
        const STEP: f32 = 1.2;
        const PLACES: [(f32, f32); 8] = [(0., 0.), (1., 0.), (-1., 0.), (0., -1.), (1., -1.), (-1., -1.), (2., 0.), (-2., 0.)];
        let (across, back) = PLACES[usize::from(player) % PLACES.len()];
        let mut spawn = transform;
        for axis in [0, 2] {
            spawn[12 + axis] += (across * transform[axis] + back * transform[8 + axis]) * STEP;
        }
        spawn
    }

    /// PC port: each game as a challenge of the challenge system's database `db`: Skate 2's online
    /// challenge of its kind ([`Rules::template`]: its state graph, rules and messages) over the
    /// game's own spot, starts, turn time and rounds. A battle's turn scores every line landed in
    /// the spot, as in Skate 3 Community Edition, and `challenge::script_fixes` runs its end as
    /// Skate 3's Spot Battle and S.K.A.T.E.'s turns from Skate 1's starts. Returns how many
    /// joined.
    pub fn graft_online_challenges(&self, db: &mut AttribDb) -> usize {
        let joined = self.games.iter().filter(|game| graft(db, game)).count();
        if joined < self.games.len() {
            eprintln!("skate 1 data: {} games cannot join the challenge system", self.games.len() - joined);
        }
        joined
    }

    /// Whether the place with this key is a game of S.K.A.T.E.
    #[must_use]
    pub fn is_skate(&self, key: u64) -> bool {
        self.game(key).is_some_and(|game| game.rules == Rules::Skate)
    }

    /// The title of the game with this key.
    #[must_use]
    pub fn game_title(&self, key: u64) -> Option<&str> {
        self.game(key).map(|game| game.title.as_str())
    }
}

/// The free skates and games as online places: the whole city first, then each kind in its own
/// order.
fn online_places(games: &[Game], locators: &HashMap<u32, [f32; 16]>, render_location: u64) -> Vec<OnlineSpot> {
    let place = |key, (game_type, net_type): (i32, u8), name: String, title: &str, location: &str| {
        Some(OnlineSpot {
            key,
            game_type,
            net_type,
            name,
            title: title.to_owned(),
            location: location.to_owned(),
            stream: SPEC.stream,
            render_location,
            transform: *locators.get(&hash_value32(location))?,
        })
    };
    let free = |name: String, title: &str, location: &str| place(shared_place_key(&name), FREE_SKATE, name, title, location);
    let mut places = Vec::with_capacity(1 + SPOTS.len() + games.len());
    let (name, title, start) = WHOLE_CITY;
    places.extend(free(name.to_owned(), title, start));
    places.extend(SPOTS.iter().filter_map(|(locator, title)| free(format!("skate1_free_{}", locator.to_ascii_lowercase()), title, locator)));
    places.extend(games.iter().filter_map(|game| place(game.key, game.rules.kind(), game.name.clone(), &game.title, &game.observers)));
    places
}

/// Whether an online place's name is the free skate over the whole city.
#[must_use]
pub fn is_whole_city(name: &str) -> bool {
    name == WHOLE_CITY.0
}

/// The game as a challenge of `db` ([`Skate1Data::graft_online_challenges`]); false when it
/// cannot join.
fn graft(db: &mut AttribDb, game: &Game) -> bool {
    let template = hash64(game.rules.template());
    let reference = |db: &AttribDb, field| db.attribute(class::CHALLENGES, template, field).and_then(|value| value.ref_spec(0));
    let (Some((global_class, global)), Some((local_class, local))) = (reference(db, skate2::GLOBAL_DATA), reference(db, skate2::LOCAL_DATA)) else {
        return false;
    };
    // The template's own marker, whose look an indicator keeps over its locator.
    let Some(marker) = db.attribute(class::CHALLENGES, template, field::VISUAL_INDICATORS).and_then(|value| value.value_bytes(0)) else { return false };
    let (Ok(count), Ok(marker_size)) = (u16::try_from(game.indicators.len()), u16::try_from(marker.len())) else { return false };
    let Ok(spot_count) = u16::try_from(game.spot.len()) else { return false };

    let volume = |volume: &Volume| [[0; 8], volume.id.to_be_bytes()].concat();
    let spot: Vec<u8> = game.spot.iter().flat_map(volume).collect();
    let spot_names: Vec<(u32, String)> = game.spot.iter().zip(0..).map(|(volume, index)| (index * u32::from(VOLUME_SIZE), volume.name.clone())).collect();
    let indicators = marker.repeat(game.indicators.len());
    let indicator_names: Vec<(u32, String)> =
        game.indicators.iter().zip(0..).map(|(name, index)| (index * u32::from(marker_size) + INDICATOR_LOCATOR, name.clone())).collect();

    let mut synthesis = Synthesis::default();
    let title = synthesis.text_value(&format!("#{}", game.title));
    let name = synthesis.text_value(&game.name);
    let attempt = synthesis.text_value(&game.attempt);
    let observers = synthesis.text_value(&game.observers);
    let image = synthesis.text_value(crate::skate3::LOCATION_IMAGE);
    let no_hulls = synthesis.array(4, &[] as &[Element<'_>]);
    let spot = synthesis.raw_array(spot_count, VOLUME_SIZE, &spot, &spot_names);
    let limit = synthesis.value(&volume(&game.limit), &[(0, game.limit.name.clone())]);
    let markers = synthesis.raw_array(count, marker_size, &indicators, &indicator_names);
    let time_limit = synthesis.word(game.time_limit.to_be_bytes());
    let global_data = synthesis.value(&record_reference(global_class, game.key), &[]);
    let globals = vec![(field::LOCATION, observers), (skate2::FE_LARGE_IMAGE, image)];
    let mut own = vec![
        (field::NAME, name),
        (skate2::TITLE, title),
        (skate2::GLOBAL_DATA, global_data),
        (skate2::REQUIRED_CHALLENGE_HULL, no_hulls),
        (skate2::SPOT_VOLUMES, spot),
        (field::VISUAL_INDICATORS, markers),
        (skate2::TURN_BASED_ATTEMPT_SPAWN_POINT, attempt),
        (skate2::TURN_BASED_WAITING_LOCATION, observers),
        (field::TIME_LIMIT, time_limit),
    ];
    let mut locals = Vec::new();
    match game.rules {
        Rules::Skate => own.push((skate2::CHALLENGE_BOUNDARY, limit)),
        Rules::SpotBattle => {
            let Some(flythrough) = db.attribute(local_class, local, skate2::NIS_FLYTHROUGH_DEFINITION).and_then(|value| value.value_bytes(0)) else {
                return false;
            };
            let rounds = synthesis.word(game.rounds.to_be_bytes());
            let cumulative = synthesis.word([1, 0, 0, 0]);
            let one = synthesis.word(1_i32.to_be_bytes());
            let no_scene = synthesis.value(&flythrough, &[]);
            let local_data = synthesis.value(&record_reference(local_class, game.key), &[]);
            own.extend([
                (skate2::LOCAL_DATA, local_data),
                (skate2::SCORING_BOUNDARY, limit),
                (skate2::START_LOCATION, observers),
                (skate2::MAP_START_LOCATION, observers),
                (field::NUM_ROUNDS, rounds),
                (skate2::CONTEST_CUMULATIVE_SCORING, cumulative),
            ]);
            locals.extend([
                (skate2::MANUAL_WALK_CONNECT_IN_SPOT_VOLUMES, spot),
                (skate2::NUM_SEQUENCES_TO_END_TURN, one),
                (skate2::NIS_FLYTHROUGH_DEFINITION, no_scene),
            ]);
        }
    }
    let nodes = db.synthesize(synthesis);
    let set = |values: &[(u64, usize)]| -> Vec<(u64, ForeignNode)> { values.iter().map(|&(field, index)| (field, nodes[index])).collect() };
    db.graft(global_class, game.key, global, &[], &set(&globals))
        && (locals.is_empty() || db.graft(local_class, game.key, local, &[], &set(&locals)))
        && db.graft(class::CHALLENGES, game.key, template, game.rules.dropped(), &set(&own))
}

static LINKED: RwLock<Option<Arc<Skate1Data>>> = RwLock::new(None);
static IS_LINKED: AtomicBool = AtomicBool::new(false);

/// The Skate 1 data the player linked, if any.
#[must_use]
pub fn linked() -> Option<Arc<Skate1Data>> {
    if !is_linked() {
        return None;
    }
    LINKED.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Whether Skate 1 data is linked, without the lock [`linked`] takes.
#[must_use]
pub fn is_linked() -> bool {
    IS_LINKED.load(Ordering::Acquire)
}

/// The host linked (or unlinked) Skate 1 data.
pub fn set_linked(data: Option<Arc<Skate1Data>>) {
    let held = data.is_some();
    if !held {
        IS_LINKED.store(false, Ordering::Release);
    }
    *LINKED.write().unwrap_or_else(PoisonError::into_inner) = data;
    IS_LINKED.store(held, Ordering::Release);
    crate::skate3::count_link();
}

/// Whether a world stream is Skate 1's city.
#[must_use]
pub fn is_world(stream: &str) -> bool {
    stream.eq_ignore_ascii_case(WORLD)
}

/// Whether a presentation collection is Skate 1's: one the stream serves or the loose one.
#[must_use]
pub fn is_collection(name: &str) -> bool {
    name == LOOSE_COLLECTION || name.contains("_skate1_")
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether Skate 1's city is loaded in San Vanelona's place.
#[must_use]
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The session's world this frame.
pub fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::challenge::{keys::hash32, runtime::StateGraph};

    #[test]
    fn a_name_in_capitals_reads_in_title_case() {
        assert_eq!(title_case("ARE YOU NUTS?"), "Are You Nuts?");
        assert_eq!(title_case("NO MAN'S LAND"), "No Man's Land");
        assert_eq!(title_case("30 STAIR RAIL"), "30 Stair Rail");
        assert_eq!(title_case("Fun Track"), "Fun Track");
    }

    #[test]
    fn the_named_battles_come_before_the_numbered_ones() {
        let mut ids = ["ID_LOCATION_MP_FP_U1_OWNSPOT_10", "ID_LOCATION_MP_X_GAMES", "ID_LOCATION_MP_FP_U1_OWNSPOT_02", "ID_LOCATION_MP_WAREHOUSESTEPS"];
        ids.sort_by_key(|id| order(id));
        assert_eq!(ids, ["ID_LOCATION_MP_WAREHOUSESTEPS", "ID_LOCATION_MP_X_GAMES", "ID_LOCATION_MP_FP_U1_OWNSPOT_02", "ID_LOCATION_MP_FP_U1_OWNSPOT_10"]);
    }

    #[test]
    fn players_start_beside_a_locator() {
        let mut locator = [0.0; 16];
        (locator[0], locator[5], locator[10], locator[15]) = (1.0, 1.0, 1.0, 1.0);
        let at = |player| {
            let spawn = Skate1Data::grid_spawn(locator, player);
            (spawn[12], spawn[14])
        };
        assert_eq!(at(0), (0.0, 0.0));
        let places: BTreeSet<(u32, u32)> = (0..8).map(at).map(|(x, z)| (x.to_bits(), z.to_bits())).collect();
        assert_eq!(places.len(), 8);
        assert!((1..8).all(|player| at(player).0.hypot(at(player).1) > 1.1));
    }

    /// With `SKATE1_DATA` (a disc image or folder) and `SKATE2_GAME_ROOT`: the disc's places, and
    /// every game as one of Skate 2's challenge system with a spawn point for each player.
    #[test]
    #[ignore = "needs Skate 1's data"]
    fn the_games_join_the_challenge_system() {
        let (Some(root), Some(game)) = (std::env::var_os("SKATE1_DATA"), std::env::var_os("SKATE2_GAME_ROOT")) else { return };
        let kept = std::env::temp_dir().join(format!("skate1_index_{}.bin", std::process::id()));
        for from in ["the disc", "the kept file"] {
            let data = Skate1Data::open(Path::new(&root), Some(kept.clone())).expect("Skate 1's data");
            let started = std::time::Instant::now();
            data.stream.prepare().expect("the city's index");
            println!("the index from {from}: {:.1} s", started.elapsed().as_secs_f32());
        }
        let data = Skate1Data::open(Path::new(&root), Some(kept.clone())).expect("Skate 1's data");
        data.stream.prepare().expect("the city's index");
        std::fs::remove_file(&kept).expect("the index was kept");
        let kinds = [Rules::SpotBattle, Rules::Skate].map(|rules| data.games.iter().filter(|game| game.rules == rules).count());
        assert_eq!((kinds, data.online.len(), data.district.spots.len()), ([26, 9], 58, 34));
        for game in &data.games {
            println!("{:?} {} \"{}\" {} s", game.rules, game.name, game.title, game.time_limit);
        }
        let mut mounts = MountSet::new();
        mounts.push(open(&Path::new(&game).join("data").join("db").join("db.big")).expect("Skate 2's database"));
        let mut db = AttribDb::load_career(&mounts).expect("Skate 2's challenges");
        assert_eq!(data.graft_online_challenges(&mut db), 35);
        for game in &data.games {
            let value = |field| db.attribute(class::CHALLENGES, game.key, field).unwrap_or_else(|| panic!("{} has no {field:016x}", game.name));
            assert_eq!(value(field::TIME_LIMIT).f32(0), Some(game.time_limit));
            assert_eq!(value(skate2::TURN_BASED_ATTEMPT_SPAWN_POINT).text(0), Some(game.attempt.as_str()));
            assert_eq!(value(skate2::TURN_BASED_WAITING_LOCATION).text(0), Some(game.observers.as_str()));
            assert_eq!(volumes(value(skate2::SPOT_VOLUMES), &db), game.spot);
            assert_eq!(names(value(field::VISUAL_INDICATORS), &db, INDICATOR_LOCATOR), game.indicators);
            assert_eq!(value(skate2::REQUIRED_CHALLENGE_HULL).len(), 0);
            match game.rules {
                Rules::SpotBattle => {
                    assert_eq!(value(field::NUM_ROUNDS).i32(0), Some(3));
                    assert_eq!(value(skate2::CONTEST_CUMULATIVE_SCORING).bool(0), Some(true));
                    let (local_class, local) = value(skate2::LOCAL_DATA).ref_spec(0).expect("local data");
                    assert_eq!(db.attribute(local_class, local, skate2::NUM_SEQUENCES_TO_END_TURN).and_then(|value| value.i32(0)), Some(1));
                }
                Rules::Skate => {
                    assert_eq!(volumes(value(skate2::CHALLENGE_BOUNDARY), &db), [game.limit.clone()]);
                    let start = volumes(value(skate2::TURN_BASED_START_VOLUME), &db);
                    assert!(start.iter().all(|volume| volume.id == 0), "{}: the parent's empty volume, not the template's: {start:?}", game.name);
                }
            }
            let places = data.locations_of([game.key]);
            let spawns = |name: &str| {
                places.iter().flat_map(|cell| cell.iter()).flat_map(|held| &held.locations).find(|held| held.name.as_deref() == Some(name)).map(|held| held.sub_location_count)
            };
            assert!(spawns(&game.observers) >= Some(8), "{}: {:?}", game.name, spawns(&game.observers));
            assert!(spawns(&game.attempt).is_some(), "{}", game.name);
        }
        // A game of S.K.A.T.E.'s waiting states take the spot entries its live ones do.
        let skates: Vec<(u64, String)> = data.games.iter().filter(|game| game.rules == Rules::Skate).map(|game| (game.key, game.name.clone())).collect();
        let entries = |key| {
            let graph = StateGraph::gather(&db, key);
            ["wait_for_leader", "wait_for_scoring", "wait_for_follower", "wait_for_copy"].map(|name| {
                let state = graph.state_by_hash(hash32(name)).unwrap_or_else(|| panic!("no {name}"));
                let kind = hash32("cMsgTriggerEnterCollision");
                graph.states[state].handlers.iter().filter(|handler| handler.kind == kind).map(|handler| handler.key).collect::<Vec<u64>>()
            })
        };
        let [none, leader, none_either, follower] = entries(skates[0].0);
        assert!(none.is_empty() && none_either.is_empty(), "Skate 2's own waiting states take none");
        set_linked(Some(Arc::new(data)));
        let linked: Vec<_> = skates.iter().map(|(key, name)| (name, entries(*key))).collect();
        set_linked(None);
        for (name, entries) in linked {
            assert_eq!(entries, [leader.clone(), leader.clone(), follower.clone(), follower.clone()], "{name}");
        }
    }
}

//! What the moderation panel remembers (PC port addition, [`crate::panel`]): every sign-in, the
//! sessions (the server's games) players were in, their chat lines, and each day's totals for the
//! panel's Stats page. The server's loop only sends what happened ([`Event`]); a thread of its own
//! ([`start`]) keeps it and writes it, so neither a slow disk nor a browser holds the server up.
//!
//! The files sit in [`FOLDER`], beside the ban lists, a JSON object a line:
//! - `<day>.jsonl` (sign-ins and sessions) and `<day>-chat.jsonl` (chat lines), a file for each UTC
//!   day: sign-ins stay [`LOGIN_DAYS`] days and chat [`CHAT_DAYS`], less when they pass
//!   [`MAX_LOG_BYTES`], and what a day has past [`MAX_DAY_BYTES`] is not kept.
//! - `players.jsonl`: the machines players signed in from, by the hardware IDs their games sent
//!   ([`crate::hardware`]), with the names used on each. The last line for a machine counts.
//! - `days.jsonl`: each finished day's totals. They and `players.jsonl` are kept for good.
//!
//! Only `<day>.jsonl` and the ban lists name an address, and no page shows one.

use crate::hardware::{self, DIGEST_BYTES, HardwareId};
use crate::json::{self, Value};
use crate::moderation::MAX_BAN_IDS;
use crate::protocol::leave;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The files' folder, beside the ban lists.
pub const FOLDER: &str = "server-logs";
/// How many days sign-ins (with their sessions) and chat lines are kept.
pub const LOGIN_DAYS: u64 = 90;
pub const CHAT_DAYS: u64 = 30;
/// The most a day's file holds, and all the files of one kind together.
const MAX_DAY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;
/// The most machines known, and names kept of one.
const MAX_PCS: usize = 50_000;
const MAX_NAMES: usize = 20;
/// The most different words counted a day, and those a finished day keeps.
const MAX_WORDS: usize = 5_000;
const KEPT_WORDS: usize = 100;
/// How often the players online are counted, for the busiest hours.
const SAMPLE: Duration = Duration::from_secs(5 * 60);

pub const DAY: u64 = 24 * 60 * 60;

/// The two kinds of day file.
const LOGINS: usize = 0;
const CHAT: usize = 1;

/// How a sign-in ended, past the reasons a player leaves for ([`leave`]).
pub mod end {
    /// The server stopped with the player signed in.
    pub const STOPPED: u8 = 252;
    /// An IP or HWID ban closed its connection.
    pub const BANNED: u8 = 253;
    /// Its machine is HWID-banned: it never got in.
    pub const REFUSED: u8 = 254;
}

/// Who a chat line reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// The game's members.
    Sent,
    /// No one: it holds a word of the server's list.
    Held,
    /// Only its sender, who is chat-shadowbanned.
    Alone,
}

impl Fate {
    const fn word(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Held => "held",
            Self::Alone => "alone",
        }
    }
}

/// Something that happened on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A player signed in, or was `refused` as its machine is HWID-banned. `pc` is the machine's
    /// number here, which the server leaves 0; a line read back has the number and no `hardware`.
    SignIn { user: u64, name: String, version: String, skate3: bool, address: IpAddr, pc: u32, hardware: Vec<HardwareId>, refused: bool },
    SignOut { user: u64, reason: u8 },
    /// A game was made, or its challenge or privacy changed.
    Place { game: u32, challenge_type: u8, challenge_key: u64, private: bool },
    /// Its host made the game a tournament.
    Tournament { game: u32 },
    Join { game: u32, user: u64 },
    Leave { game: u32, user: u64, reason: u8 },
    Close { game: u32 },
    Chat { game: u32, user: u64, text: String, fate: Fate },
    /// A challenge came to its results.
    Finished,
    /// A player's custom item was uploaded for the others.
    Item,
    /// How many players were on, every [`SAMPLE`].
    Online(u64),
}

impl Event {
    /// The event as its file's line.
    fn line(&self, at: u64) -> String {
        let mut line = format!("{{\"at\": {at}, \"event\": ");
        let _ = match self {
            Self::SignIn { user, name, version, skate3, address, pc, refused, .. } => write!(
                line,
                "\"in\", \"user\": {user}, \"name\": {}, \"version\": {}, \"skate\": {}, \"address\": {}, \"pc\": {pc}, \"refused\": {}",
                json::quote(name),
                json::quote(version),
                if *skate3 { 3 } else { 2 },
                json::quote(&address.to_string()),
                u8::from(*refused),
            ),
            Self::SignOut { user, reason } => write!(line, "\"out\", \"user\": {user}, \"reason\": {reason}"),
            Self::Place { game, challenge_type, challenge_key, private } => {
                write!(line, "\"place\", \"game\": {game}, \"type\": {challenge_type}, \"key\": {challenge_key}, \"private\": {}", u8::from(*private))
            }
            Self::Tournament { game } => write!(line, "\"tournament\", \"game\": {game}"),
            Self::Join { game, user } => write!(line, "\"join\", \"game\": {game}, \"user\": {user}"),
            Self::Leave { game, user, reason } => write!(line, "\"leave\", \"game\": {game}, \"user\": {user}, \"reason\": {reason}"),
            Self::Close { game } => write!(line, "\"close\", \"game\": {game}"),
            Self::Chat { game, user, text, fate } => {
                write!(line, "\"chat\", \"game\": {game}, \"user\": {user}, \"text\": {}, \"fate\": \"{}\"", json::quote(text), fate.word())
            }
            Self::Finished => write!(line, "\"finished\""),
            Self::Item => write!(line, "\"item\""),
            Self::Online(count) => write!(line, "\"online\", \"count\": {count}"),
        };
        line.push_str("}\n");
        line
    }

    /// The event a file's line holds, and when it was; `None` for a line that is not one, as a
    /// line cut short is.
    fn read(line: &str) -> Option<(u64, Self)> {
        let fields = json::object(line)?;
        let number = |name: &str| json::number(&fields, name);
        let small = |name: &str| number(name).and_then(|value| u8::try_from(value).ok());
        let game = || number("game").and_then(|value| u32::try_from(value).ok());
        let text = |name: &str| json::text(&fields, name).to_owned();
        let event = match json::text(&fields, "event") {
            "in" => Self::SignIn {
                user: number("user")?,
                name: text("name"),
                version: text("version"),
                skate3: number("skate") == Some(3),
                address: json::text(&fields, "address").parse().ok()?,
                pc: u32::try_from(number("pc")?).ok()?,
                hardware: Vec::new(),
                refused: number("refused") == Some(1),
            },
            "out" => Self::SignOut { user: number("user")?, reason: small("reason")? },
            "place" => Self::Place { game: game()?, challenge_type: small("type")?, challenge_key: number("key")?, private: number("private") == Some(1) },
            "tournament" => Self::Tournament { game: game()? },
            "join" => Self::Join { game: game()?, user: number("user")? },
            "leave" => Self::Leave { game: game()?, user: number("user")?, reason: small("reason")? },
            "close" => Self::Close { game: game()? },
            "chat" => {
                let fate = [Fate::Held, Fate::Alone].into_iter().find(|fate| fate.word() == json::text(&fields, "fate")).unwrap_or(Fate::Sent);
                Self::Chat { game: game()?, user: number("user")?, text: text("text"), fate }
            }
            "finished" => Self::Finished,
            "item" => Self::Item,
            "online" => Self::Online(number("count")?),
            _ => return None,
        };
        Some((number("at")?, event))
    }

    const fn log(&self) -> usize {
        if matches!(self, Self::Chat { .. }) { CHAT } else { LOGINS }
    }
}

/// A machine players sign in from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pc {
    /// Its first sign-in.
    pub first: u64,
    /// The names used on it, the last used first.
    pub names: Vec<String>,
    /// The hardware IDs its games sent, over time.
    pub hardware: Vec<HardwareId>,
}

/// One sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    /// The id the server gave the player for it, no other sign-in's.
    pub user: u64,
    pub pc: u32,
    pub name: String,
    pub version: String,
    pub skate3: bool,
    pub address: IpAddr,
    pub at: u64,
    /// When it ended and why ([`leave`], [`end`]); `None` while the player is on.
    pub until: Option<(u64, u8)>,
}

/// A game of the server's, from its making to its close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub at: u64,
    pub until: Option<u64>,
    pub private: bool,
    pub tournament: bool,
    /// Its challenge's type and key, the last it was at, and since when.
    pub place: (u8, u64),
    placed: u64,
    /// Everyone who was in it, by their sign-in, in the order they first joined.
    pub members: Vec<u64>,
    inside: u64,
}

/// A chat line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub at: u64,
    pub game: u32,
    pub user: u64,
    pub text: String,
    pub fate: Fate,
}

/// What a day, or several, came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Each machine that was on: its seconds, its chat lines and its game (2 or 3).
    pub players: BTreeMap<u32, [u64; 3]>,
    /// Each challenge played: the games that went to it, and the seconds they stayed.
    pub places: BTreeMap<(u8, u64), [u64; 2]>,
    /// For each UTC hour, the players counted in its samples and how many samples there were.
    pub hours: [[u64; 2]; 24],
    /// [`Self::SESSIONS`] and the rest.
    pub counts: [u64; 6],
    /// The most players on at once, and when.
    pub peak: [u64; 2],
    /// The longest session's seconds, with its challenge's type and key.
    pub longest_session: [u64; 3],
    /// The longest sign-in's seconds, and its machine.
    pub longest_stay: [u64; 2],
    /// The most players in one game at once, with its challenge's type and key.
    pub biggest: [u64; 3],
    pub words: HashMap<String, u64>,
}

impl Totals {
    pub const SESSIONS: usize = 0;
    pub const FINISHED: usize = 1;
    pub const KICKED: usize = 2;
    pub const TOURNAMENTS: usize = 3;
    pub const ITEMS: usize = 4;
    pub const LINES: usize = 5;

    /// Adds another day's.
    pub fn add(&mut self, other: &Self) {
        for (&pc, [seconds, lines, game]) in &other.players {
            let held = self.players.entry(pc).or_default();
            *held = [held[0] + seconds, held[1] + lines, held[2].max(*game)];
        }
        for (&place, [games, seconds]) in &other.places {
            let held = self.places.entry(place).or_default();
            *held = [held[0] + games, held[1] + seconds];
        }
        for (held, hour) in self.hours.iter_mut().zip(other.hours) {
            *held = [held[0] + hour[0], held[1] + hour[1]];
        }
        for (held, count) in self.counts.iter_mut().zip(other.counts) {
            *held += count;
        }
        self.peak = self.peak.max(other.peak);
        self.longest_session = self.longest_session.max(other.longest_session);
        self.longest_stay = self.longest_stay.max(other.longest_stay);
        self.biggest = self.biggest.max(other.biggest);
        for (word, count) in &other.words {
            *self.words.entry(word.clone()).or_default() += count;
        }
    }

    /// Counts the words of a chat line that say something.
    fn say(&mut self, text: &str) {
        for word in text.split(|character: char| !character.is_alphanumeric() && character != '\'') {
            let word = word.trim_matches('\'').to_lowercase();
            if word.chars().count() < 3 || PLAIN_WORDS.contains(&word.as_str()) || (self.words.len() >= MAX_WORDS && !self.words.contains_key(&word)) {
                continue;
            }
            *self.words.entry(word).or_default() += 1;
        }
    }

    /// The words said most, the most said first.
    #[must_use]
    pub fn top_words(&self, count: usize) -> Vec<(&str, u64)> {
        let mut words: Vec<(&str, u64)> = self.words.iter().map(|(word, &count)| (word.as_str(), count)).collect();
        words.sort_by_key(|&(word, count)| (Reverse(count), word));
        words.truncate(count);
        words
    }

    /// The day as a line of `days.jsonl`.
    fn line(&self, day: u64) -> String {
        let list = |rows: Vec<Vec<u64>>| format!("{rows:?}");
        let words: Vec<String> = self.top_words(KEPT_WORDS).into_iter().map(|(word, count)| format!("[{}, {count}]", json::quote(word))).collect();
        format!(
            "{{\"day\": {}, \"players\": {}, \"places\": {}, \"hours\": {:?}, \"counts\": {:?}, \"peak\": {:?}, \"longest_session\": {:?}, \"longest_stay\": {:?}, \"biggest\": {:?}, \"words\": [{}]}}\n",
            json::quote(&date(day)),
            list(self.players.iter().map(|(&pc, row)| [&[u64::from(pc)], &row[..]].concat()).collect()),
            list(self.places.iter().map(|(&(kind, key), row)| [&[u64::from(kind), key], &row[..]].concat()).collect()),
            self.hours,
            self.counts,
            self.peak,
            self.longest_session,
            self.longest_stay,
            self.biggest,
            words.join(", "),
        )
    }

    fn read(line: &str) -> Option<(u64, Self)> {
        let fields = json::object(line)?;
        let rows = |name: &str| -> Vec<Vec<u64>> { list(json::field(&fields, name)).iter().map(|row| numbers(Some(row))).collect() };
        let words = list(json::field(&fields, "words")).iter().filter_map(|pair| match list(Some(pair)) {
            [Value::Text(word), Value::Number(count)] => Some((word.clone(), count.parse().ok()?)),
            _ => None,
        });
        let mut hours = [[0; 2]; 24];
        for (hour, row) in hours.iter_mut().zip(rows("hours")) {
            *hour = fixed(&row);
        }
        let totals = Self {
            players: rows("players").iter().filter_map(|row| Some((u32::try_from(*row.first()?).ok()?, fixed(&row[1..])))).collect(),
            places: rows("places").iter().filter_map(|row| Some(((u8::try_from(*row.first()?).ok()?, *row.get(1)?), fixed(&row[2..])))).collect(),
            hours,
            counts: fixed(&numbers(json::field(&fields, "counts"))),
            peak: fixed(&numbers(json::field(&fields, "peak"))),
            longest_session: fixed(&numbers(json::field(&fields, "longest_session"))),
            longest_stay: fixed(&numbers(json::field(&fields, "longest_stay"))),
            biggest: fixed(&numbers(json::field(&fields, "biggest"))),
            words: words.collect(),
        };
        Some((day_of(json::text(&fields, "day"))?, totals))
    }
}

/// Words too plain for the most said one.
const PLAIN_WORDS: [&str; 48] = [
    "the", "and", "you", "that", "this", "for", "are", "was", "not", "but", "have", "has", "had", "with", "can", "can't", "just", "it's", "its", "i'm", "don't", "what", "your", "all", "get", "got",
    "one", "how", "out", "now", "too", "who", "why", "when", "where", "they", "there", "then", "will", "would", "from", "did", "does", "she", "her", "him", "his", "were",
];

fn list(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::List(values)) => values,
        _ => &[],
    }
}

/// A list's whole numbers.
fn numbers(value: Option<&Value>) -> Vec<u64> {
    list(value).iter().filter_map(|value| if let Value::Number(text) = value { text.parse().ok() } else { None }).collect()
}

/// The first `N` of `row`, zeroes for those it lacks.
fn fixed<const N: usize>(row: &[u64]) -> [u64; N] {
    std::array::from_fn(|index| row.get(index).copied().unwrap_or(0))
}

/// Now, in Unix seconds.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// A day's year, month and day of the month: days count from 1 January 1970.
#[must_use]
pub const fn civil(day: u64) -> (u64, u64, u64) {
    // Years counted from March, in 400-year eras of 146 097 days (Howard Hinnant's
    // `civil_from_days`).
    let shifted = day + 719_468;
    let (era, of_era) = (shifted / 146_097, shifted % 146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let from_march = (5 * of_year + 2) / 153;
    let month = if from_march < 10 { from_march + 3 } else { from_march - 9 };
    (year + era * 400 + if month <= 2 { 1 } else { 0 }, month, of_year - (153 * from_march + 2) / 5 + 1)
}

/// A day as `2026-12-29`.
#[must_use]
pub fn date(day: u64) -> String {
    let (year, month, day) = civil(day);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The day `text` names as [`date`] writes it.
#[must_use]
pub fn day_of(text: &str) -> Option<u64> {
    let mut parts = text.split('-').map(|part| part.parse::<u64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    (year / 400 * 146_097 + year % 400 * 365 + year % 400 / 4 - year % 400 / 100 + of_year).checked_sub(719_468)
}

/// A day file being written.
#[derive(Debug, Default)]
struct DayFile {
    day: u64,
    file: Option<File>,
    /// Its length, and whether the console was told that it is full.
    bytes: u64,
    full: bool,
}

/// Everything kept. Its readers take what they need under the lock ([`Shared`]) and let it go.
#[derive(Debug, Default)]
pub struct Records {
    /// Where the files are; without a folder everything is only remembered.
    folder: Option<PathBuf>,
    files: [DayFile; 2],
    pub(crate) pcs: BTreeMap<u32, Pc>,
    /// The machine each hardware ID was first seen on.
    by_digest: HashMap<[u8; DIGEST_BYTES], u32>,
    next_pc: u32,
    /// The sign-ins, oldest first; `first_login` have gone before them.
    pub(crate) logins: VecDeque<Login>,
    first_login: u64,
    by_user: HashMap<u64, u64>,
    pub(crate) sessions: BTreeMap<u32, Session>,
    /// The chat lines, oldest first; `first_line` have gone before them.
    pub(crate) chat: VecDeque<Line>,
    pub(crate) first_line: u64,
    /// Each day's totals; those up to `finished` are in `days.jsonl`.
    pub(crate) days: BTreeMap<u64, Totals>,
    finished: u64,
    online: u64,
    /// The console was told that a file could not be written.
    failing: bool,
}

/// The records as the thread that keeps them and the panel's share them.
pub type Shared = Arc<Mutex<Records>>;

impl Records {
    /// The records the files in `folder` hold, its old files deleted. What was going on when the
    /// server stopped is closed as of the last thing it wrote.
    ///
    /// # Errors
    /// The folder could not be made or read.
    pub fn open(folder: &Path, now: u64) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let mut records = Self { folder: Some(folder.to_owned()), next_pc: 1, ..Self::default() };
        let text = |name: &str| std::fs::read(folder.join(name)).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
        let players = text("players.jsonl");
        for line in players.lines() {
            if let Some((number, pc)) = read_pc(line) {
                records.pcs.insert(number, pc);
            }
        }
        for (&number, pc) in &records.pcs {
            for id in &pc.hardware {
                records.by_digest.entry(id.digest).or_insert(number);
            }
        }
        // A machine's older lines go.
        if players.lines().count() > records.pcs.len() {
            let whole: String = records.pcs.iter().map(|(&number, pc)| pc_line(number, pc)).collect();
            let _ = crate::moderation::write_whole(&folder.join("players.jsonl"), &whole);
        }
        records.days = text("days.jsonl").lines().filter_map(Totals::read).collect();
        records.finished = records.days.last_key_value().map_or(0, |(&day, _)| day);
        let last = |totals: &Totals| totals.players.last_key_value().map_or(0, |(&pc, _)| pc);
        let highest = records.days.values().map(last).chain(records.pcs.last_key_value().map(|(&pc, _)| pc)).max();
        records.next_pc = highest.map_or(1, |pc| pc.saturating_add(1));
        records.prune(now)?;
        let mut stopped = 0;
        for (day, log) in day_files(folder)? {
            for line in text(&file_name(day, log)).lines() {
                if let Some((at, event)) = Event::read(line) {
                    stopped = at.max(stopped);
                    records.apply(at, event);
                }
            }
        }
        let on: Vec<Event> = records.logins.iter().filter(|login| login.until.is_none()).map(|login| Event::SignOut { user: login.user, reason: end::STOPPED }).collect();
        let open = records.sessions.iter().filter(|(_, session)| session.until.is_none()).map(|(&game, _)| Event::Close { game });
        for event in on.into_iter().chain(open.collect::<Vec<_>>()) {
            records.write(event.log(), stopped / DAY, &event.line(stopped));
            records.apply(stopped, event);
        }
        records.finish_days(now / DAY);
        Ok(records)
    }

    /// The highest number a session has had: the server's games go on from it, so that no two
    /// sessions share one.
    #[must_use]
    pub fn last_session(&self) -> u32 {
        self.sessions.last_key_value().map_or(0, |(&game, _)| game)
    }

    /// Keeps `event`: a line for the console when a file cannot be written or is full.
    pub fn record(&mut self, at: u64, mut event: Event) -> Option<String> {
        self.turn_day(at);
        let log = event.log();
        // What only ends something always finds room: there is no more of it than was let in.
        if self.files[log].day == at / DAY && self.files[log].bytes >= MAX_DAY_BYTES && !matches!(event, Event::SignOut { .. } | Event::Close { .. }) {
            let told = std::mem::replace(&mut self.files[log].full, true);
            return (!told).then(|| format!("server logs: {} is full: nothing more is added to it", file_name(at / DAY, log)));
        }
        let mut failed = None;
        if let Event::SignIn { name, pc, hardware, .. } = &mut event {
            (*pc, failed) = self.pc_of(at, name, hardware);
        }
        let failed = self.write(log, at / DAY, &event.line(at)).or(failed);
        self.apply(at, event);
        match failed {
            Some(error) if !std::mem::replace(&mut self.failing, true) => {
                Some(format!("server logs: {FOLDER} could not be written ({error}): they are only remembered until the server stops"))
            }
            _ => None,
        }
    }

    /// Counts the players on now.
    pub fn sample(&mut self, at: u64) -> Option<String> {
        self.record(at, Event::Online(self.online))
    }

    /// The sign-in the server gave this user id.
    #[must_use]
    pub fn login(&self, user: u64) -> Option<&Login> {
        self.logins.get(usize::try_from(self.by_user.get(&user)?.checked_sub(self.first_login)?).ok()?)
    }

    /// The machine's sign-ins, the latest first.
    pub fn logins_of(&self, pc: u32) -> impl Iterator<Item = &Login> {
        self.logins.iter().rev().filter(move |login| login.pc == pc)
    }

    /// The machine most of these hardware IDs were seen on.
    #[must_use]
    pub fn pc_with(&self, digests: impl Iterator<Item = [u8; DIGEST_BYTES]>) -> Option<(u32, usize)> {
        let mut shared: BTreeMap<u32, usize> = BTreeMap::new();
        for pc in digests.filter_map(|digest| self.by_digest.get(&digest)) {
            *shared.entry(*pc).or_default() += 1;
        }
        shared.into_iter().max_by_key(|&(pc, count)| (count, Reverse(pc)))
    }

    /// The totals of the days from `from`, with the time of the players still on.
    #[must_use]
    pub fn totals(&self, from: u64, now: u64) -> Totals {
        let mut totals = Totals::default();
        for day in self.days.range(from..).map(|(_, day)| day) {
            totals.add(day);
        }
        for login in self.logins.iter().filter(|login| login.until.is_none()) {
            let seconds = now.saturating_sub(login.at);
            totals.players.entry(login.pc).or_insert([0, 0, if login.skate3 { 3 } else { 2 }])[0] += seconds;
            totals.longest_stay = totals.longest_stay.max([seconds, u64::from(login.pc)]);
        }
        totals
    }

    /// The number of the machine a game signed in from: the one at least half of its hardware IDs
    /// were seen on, so a new system install or part changes nothing and a disk moved to another
    /// machine does not make the two one. It takes the name and the IDs it lacked.
    fn pc_of(&mut self, at: u64, name: &str, hardware: &[HardwareId]) -> (u32, Option<io::Error>) {
        let known = self.pc_with(hardware.iter().map(|id| id.digest)).filter(|(_, shared)| shared * 2 >= hardware.len()).map(|(pc, _)| pc);
        let number = known.unwrap_or_else(|| {
            let number = self.next_pc.max(1);
            self.next_pc = number.saturating_add(1);
            while self.pcs.len() >= MAX_PCS {
                self.pcs.pop_first();
                let first = self.pcs.first_key_value().map_or(0, |(&first, _)| first);
                self.by_digest.retain(|_, pc| *pc >= first);
            }
            self.pcs.insert(number, Pc { first: at, ..Pc::default() });
            number
        });
        let Some(pc) = self.pcs.get_mut(&number) else { return (number, None) };
        let before = (pc.names.first().cloned(), pc.hardware.len());
        pc.names.retain(|known| known != name);
        pc.names.insert(0, name.to_owned());
        pc.names.truncate(MAX_NAMES);
        for id in hardware {
            if pc.hardware.len() < MAX_BAN_IDS && pc.hardware.iter().all(|known| known.digest != id.digest) {
                pc.hardware.push(*id);
                self.by_digest.entry(id.digest).or_insert(number);
            }
        }
        if before == (Some(name.to_owned()), pc.hardware.len()) {
            return (number, None);
        }
        let line = pc_line(number, pc);
        // Counted with the day's sign-ins, so that made-up machines run out of room with them.
        self.files[LOGINS].bytes += line.len() as u64;
        (number, self.append("players.jsonl", &line).err())
    }

    /// Adds `event` to what is remembered and, unless `days.jsonl` has the day, to its totals.
    fn apply(&mut self, at: u64, event: Event) {
        let mut beside = Totals::default();
        let day = if at / DAY > self.finished { self.days.entry(at / DAY).or_default() } else { &mut beside };
        match event {
            Event::SignIn { user, name, version, skate3, address, pc, refused, .. } => {
                self.by_user.insert(user, self.first_login + self.logins.len() as u64);
                self.logins.push_back(Login { user, pc, name, version, skate3, address, at, until: refused.then_some((at, end::REFUSED)) });
                if !refused {
                    self.online += 1;
                    day.players.entry(pc).or_default()[2] = if skate3 { 3 } else { 2 };
                    day.peak = day.peak.max([self.online, at]);
                }
            }
            Event::SignOut { user, reason } => {
                let Some(index) = self.by_user.get(&user).and_then(|number| usize::try_from(number.checked_sub(self.first_login)?).ok()) else { return };
                let Some(login) = self.logins.get_mut(index).filter(|login| login.until.is_none()) else { return };
                login.until = Some((at, reason));
                self.online = self.online.saturating_sub(1);
                let seconds = at.saturating_sub(login.at);
                let row = day.players.entry(login.pc).or_default();
                *row = [row[0] + seconds, row[1], if login.skate3 { 3 } else { 2 }];
                day.longest_stay = day.longest_stay.max([seconds, u64::from(login.pc)]);
            }
            Event::Place { game, challenge_type, challenge_key, private } => {
                let place = (challenge_type, challenge_key);
                let session = self.sessions.entry(game).or_insert_with(|| {
                    day.counts[Totals::SESSIONS] += 1;
                    day.places.entry(place).or_default()[0] += 1;
                    Session { at, until: None, private, tournament: false, place, placed: at, members: Vec::new(), inside: 0 }
                });
                session.private = private;
                if session.place != place {
                    day.places.entry(session.place).or_default()[1] += at.saturating_sub(session.placed);
                    day.places.entry(place).or_default()[0] += 1;
                    (session.place, session.placed) = (place, at);
                }
            }
            Event::Tournament { game } => {
                day.counts[Totals::TOURNAMENTS] += 1;
                if let Some(session) = self.sessions.get_mut(&game) {
                    session.tournament = true;
                }
            }
            Event::Join { game, user } => {
                let Some(session) = self.sessions.get_mut(&game) else { return };
                if !session.members.contains(&user) {
                    session.members.push(user);
                }
                session.inside += 1;
                day.biggest = day.biggest.max([session.inside, u64::from(session.place.0), session.place.1]);
            }
            Event::Leave { game, reason, .. } => {
                day.counts[Totals::KICKED] += u64::from(reason == leave::KICKED_BY_HOST);
                if let Some(session) = self.sessions.get_mut(&game) {
                    session.inside = session.inside.saturating_sub(1);
                }
            }
            Event::Close { game } => {
                let Some(session) = self.sessions.get_mut(&game).filter(|session| session.until.is_none()) else { return };
                session.until = Some(at);
                day.places.entry(session.place).or_default()[1] += at.saturating_sub(session.placed);
                day.longest_session = day.longest_session.max([at.saturating_sub(session.at), u64::from(session.place.0), session.place.1]);
            }
            Event::Chat { game, user, text, fate } => {
                day.counts[Totals::LINES] += 1;
                if let Some(pc) = self.by_user.get(&user).and_then(|number| self.logins.get(usize::try_from(number.checked_sub(self.first_login)?).ok()?)).map(|login| login.pc) {
                    day.players.entry(pc).or_default()[1] += 1;
                }
                if fate == Fate::Sent {
                    day.say(&text);
                }
                self.chat.push_back(Line { at, game, user, text, fate });
            }
            Event::Finished => day.counts[Totals::FINISHED] += 1,
            Event::Item => day.counts[Totals::ITEMS] += 1,
            Event::Online(count) => {
                let hour = &mut day.hours[usize::try_from(at % DAY / 3600).unwrap_or(0)];
                *hour = [hour[0] + count, hour[1] + 1];
            }
        }
    }

    /// Ends the days before this one, and lets go of what is too old.
    fn turn_day(&mut self, at: u64) {
        let today = at / DAY;
        if self.finished + 1 < today && self.days.range(self.finished + 1..today).next().is_some() {
            self.finish_days(today);
            let _ = self.prune(at);
        }
    }

    /// Writes the totals of the days before `today` to `days.jsonl`.
    fn finish_days(&mut self, today: u64) {
        let ended: Vec<u64> = self.days.range(self.finished + 1..today.max(self.finished + 1)).map(|(&day, _)| day).collect();
        for day in ended {
            if let Some(totals) = self.days.get(&day) {
                let _ = self.append("days.jsonl", &totals.line(day));
            }
            self.finished = day;
        }
    }

    /// Lets go of the sign-ins and chat lines past their days, and deletes their files; the oldest
    /// before that when the files of their kind pass [`MAX_LOG_BYTES`].
    fn prune(&mut self, now: u64) -> io::Result<()> {
        let mut from = [LOGIN_DAYS, CHAT_DAYS].map(|days| (now / DAY).saturating_sub(days));
        if let Some(folder) = &self.folder {
            let files = day_files(folder)?;
            for (log, from) in from.iter_mut().enumerate() {
                let mut bytes = 0;
                for &(day, _) in files.iter().rev().filter(|(_, of)| *of == log) {
                    let path = folder.join(file_name(day, log));
                    bytes += std::fs::metadata(&path).map_or(0, |metadata| metadata.len());
                    if day < *from || bytes > MAX_LOG_BYTES {
                        *from = (*from).max(day + 1);
                        std::fs::remove_file(&path)?;
                    }
                }
            }
        }
        let [logins, chat] = from.map(|day| day * DAY);
        while let Some(login) = self.logins.front().filter(|login| login.at < logins && login.until.is_some()) {
            self.by_user.remove(&login.user);
            self.logins.pop_front();
            self.first_login += 1;
        }
        self.sessions.retain(|_, session| session.until.is_none() || session.at >= logins);
        while self.chat.front().is_some_and(|line| line.at < chat) {
            self.chat.pop_front();
            self.first_line += 1;
        }
        Ok(())
    }

    /// Adds a line to a day's file: what kept it from being written.
    fn write(&mut self, log: usize, day: u64, line: &str) -> Option<io::Error> {
        if self.files[log].day != day {
            self.files[log] = DayFile { day, ..DayFile::default() };
        }
        let folder = self.folder.as_ref()?;
        let held = &mut self.files[log];
        if held.file.is_none() {
            match OpenOptions::new().create(true).append(true).open(folder.join(file_name(day, log))) {
                Ok(file) => {
                    held.bytes = held.bytes.max(file.metadata().map_or(0, |metadata| metadata.len()));
                    held.file = Some(file);
                }
                Err(error) => {
                    held.bytes += line.len() as u64;
                    return Some(error);
                }
            }
        }
        held.bytes += line.len() as u64;
        held.file.as_mut()?.write_all(line.as_bytes()).err()
    }

    fn append(&self, name: &str, line: &str) -> io::Result<()> {
        let Some(folder) = &self.folder else { return Ok(()) };
        OpenOptions::new().create(true).append(true).open(folder.join(name))?.write_all(line.as_bytes())
    }
}

/// A machine as a line of `players.jsonl`.
fn pc_line(number: u32, pc: &Pc) -> String {
    let names: Vec<String> = pc.names.iter().map(|name| json::quote(name)).collect();
    let hardware: Vec<String> = pc.hardware.iter().map(|id| format!("\"{} {}\"", id.kind, hardware::hex(&id.digest))).collect();
    format!("{{\"pc\": {number}, \"first\": {}, \"names\": [{}], \"hardware\": [{}]}}\n", pc.first, names.join(", "), hardware.join(", "))
}

fn read_pc(line: &str) -> Option<(u32, Pc)> {
    let fields = json::object(line)?;
    let texts = |name: &str| list(json::field(&fields, name)).iter().filter_map(|value| if let Value::Text(text) = value { Some(text.clone()) } else { None });
    let hardware = texts("hardware").filter_map(|text| {
        let (kind, digest) = text.split_once(' ')?;
        Some(HardwareId { kind: kind.parse().ok()?, digest: hardware::from_hex(digest)? })
    });
    let pc = Pc { first: json::number(&fields, "first").unwrap_or(0), names: texts("names").collect(), hardware: hardware.collect() };
    Some((u32::try_from(json::number(&fields, "pc")?).ok()?, pc))
}

fn file_name(day: u64, log: usize) -> String {
    format!("{}{}.jsonl", date(day), if log == CHAT { "-chat" } else { "" })
}

/// The folder's day files: each day's sign-ins, then its chat, the oldest day first.
fn day_files(folder: &Path) -> io::Result<Vec<(u64, usize)>> {
    let mut files: Vec<(u64, usize)> = std::fs::read_dir(folder)?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let name = name.strip_suffix(".jsonl")?;
            Some(name.strip_suffix("-chat").map_or_else(|| (day_of(name), LOGINS), |day| (day_of(day), CHAT)))
        })
        .filter_map(|(day, log)| Some((day?, log)))
        .collect();
    files.sort_unstable();
    Ok(files)
}

/// Keeps what the server's loop sends on a thread of its own, and counts the players on every
/// [`SAMPLE`]. The thread ends with the sender.
///
/// # Errors
/// The thread could not start.
pub fn start(records: Shared, log: impl Fn(&str) + Send + 'static) -> io::Result<Sender<Event>> {
    let (events, queue) = mpsc::channel();
    std::thread::Builder::new().name("server logs".into()).spawn(move || {
        let mut sampled = Instant::now();
        loop {
            let received = queue.recv_timeout(SAMPLE.saturating_sub(sampled.elapsed()));
            let mut records = records.lock().unwrap_or_else(PoisonError::into_inner);
            let told = match received {
                Ok(event) => records.record(unix_now(), event),
                Err(RecvTimeoutError::Timeout) => {
                    sampled = Instant::now();
                    records.sample(unix_now())
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            drop(records);
            if let Some(line) = told {
                log(&line);
            }
        }
    })?;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::kind;
    use crate::protocol::challenge;

    /// Noon on 29 December 2026, UTC.
    const NOON: u64 = 1_798_545_600;

    fn machine(serial: &str) -> Vec<HardwareId> {
        vec![HardwareId::of(kind::MACHINE_ID, &format!("{serial}-0123456789abcdef")), HardwareId::of(kind::BOARD_SERIAL, serial)]
    }

    fn sign_in(user: u64, name: &str, hardware: Vec<HardwareId>) -> Event {
        let address = "203.0.113.7".parse().unwrap();
        Event::SignIn { user, name: name.into(), version: "test".into(), skate3: user % 2 == 0, address, pc: 0, hardware, refused: false }
    }

    fn chat(user: u64, text: &str, fate: Fate) -> Event {
        Event::Chat { game: 7, user, text: text.into(), fate }
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("skate2-net-records-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    /// Two players' evening in one session.
    fn evening(records: &mut Records, at: u64) {
        let place = |key| Event::Place { game: 7, challenge_type: challenge::ONLINE_FREE_SKATE, challenge_key: key, private: true };
        for (after, event) in [
            (0, sign_in(1, "Old Moss", machine("MOSS-PF2ABC12"))),
            (10, sign_in(2, "Tin \"Lid\"", machine("LID-MBX1H5T9"))),
            (20, place(11)),
            (20, Event::Join { game: 7, user: 1 }),
            (30, Event::Join { game: 7, user: 2 }),
            (40, chat(1, "Lol, the rail! lol", Fate::Sent)),
            (50, chat(2, "a \\ \"bad\" word\u{e9}", Fate::Held)),
            (60, chat(2, "hello?", Fate::Alone)),
            (80, place(12)),
            (90, Event::Finished),
            (95, Event::Item),
            (96, Event::Tournament { game: 7 }),
            (100, Event::Leave { game: 7, user: 2, reason: leave::KICKED_BY_HOST }),
            (110, Event::SignOut { user: 2, reason: leave::QUIT }),
        ] {
            assert_eq!(records.record(at + after, event), None);
        }
    }

    #[test]
    fn dates_go_there_and_back() {
        for (day, text) in [(0, "1970-01-01"), (NOON / DAY, "2026-12-29"), (11_016, "2000-02-29"), (11_017, "2000-03-01"), (20_819, "2027-01-01")] {
            assert_eq!((date(day).as_str(), day_of(text)), (text, Some(day)));
        }
        assert!((0..60_000).all(|day| day_of(&date(day)) == Some(day)));
        for text in ["", "2026-12", "2026-13-01", "2026-12-32", "1969-12-31", "2026-12-29-1", "players", "99999999999999999999-01-01"] {
            assert_eq!(day_of(text), None, "{text}");
        }
    }

    #[test]
    fn a_restart_reads_back_what_was_kept_and_closes_what_was_open() {
        let folder = folder("restart");
        let mut records = Records::open(&folder, NOON).unwrap();
        evening(&mut records, NOON);
        assert_eq!(records.sample(NOON + 300), None);
        let read = Records::open(&folder, NOON + 1_000).unwrap();
        assert_eq!((&read.chat, &read.pcs), (&records.chat, &records.pcs));
        assert_eq!(read.login(2), records.login(2));
        assert_eq!(read.login(2).unwrap().until, Some((NOON + 110, leave::QUIT)));
        assert_eq!(read.login(1).unwrap().until, Some((NOON + 300, end::STOPPED)), "as of the last thing written");
        assert_eq!(read.sessions[&7].until, Some(NOON + 300));
        assert_eq!((read.sessions[&7].members.as_slice(), read.sessions[&7].private, read.last_session()), (&[1, 2][..], true, 7));
        let totals = read.totals(0, NOON + 1_000);
        assert_eq!(totals.players, BTreeMap::from([(1, [300, 1, 2]), (2, [100, 2, 3])]));
        assert_eq!(totals.places, BTreeMap::from([((8, 11), [1, 60]), ((8, 12), [1, 220])]), "the time at each place");
        assert_eq!(totals.counts, [1, 1, 1, 1, 1, 3]);
        assert_eq!((totals.peak, totals.biggest, totals.hours[12]), ([2, NOON + 10], [2, 8, 11], [1, 1]));
        assert_eq!((totals.longest_stay, totals.longest_session), ([300, 1], [280, 8, 12]));
        assert_eq!(totals.top_words(2), [("lol", 2), ("rail", 1)], "no held line and no plain word counts");
        // Read again, nothing is counted twice; the next day the day is finished and still the same.
        for now in [NOON + 2_000, NOON + DAY, NOON + 2 * DAY] {
            let again = Records::open(&folder, now).unwrap();
            assert_eq!(again.totals(0, now), totals);
            assert_eq!(again.logins, read.logins);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn old_days_go_and_their_totals_stay() {
        let folder = folder("age");
        let mut records = Records::open(&folder, NOON).unwrap();
        evening(&mut records, NOON);
        records.record(NOON + 120, Event::SignOut { user: 1, reason: leave::QUIT });
        records.record(NOON + 120, Event::Close { game: 7 });
        let totals = records.totals(0, NOON);
        let files = || day_files(&folder).unwrap();
        assert_eq!(files(), [(NOON / DAY, LOGINS), (NOON / DAY, CHAT)]);
        records.sample(NOON + DAY);
        records.sample(NOON + (CHAT_DAYS + 1) * DAY);
        assert!(records.chat.is_empty() && records.first_line == 3 && records.logins.len() == 2, "chat goes first");
        assert!(!files().contains(&(NOON / DAY, CHAT)) && files().contains(&(NOON / DAY, LOGINS)));
        records.sample(NOON + (LOGIN_DAYS + 1) * DAY);
        assert!(records.logins.is_empty() && records.sessions.is_empty() && records.login(1).is_none());
        records.record(NOON + (LOGIN_DAYS + 1) * DAY, sign_in(3, "Back", machine("LID-MBX1H5T9")));
        assert_eq!(records.login(3).map(|login| login.pc), Some(2), "a machine is known again however long it was away");
        for held in [records, Records::open(&folder, NOON + (LOGIN_DAYS + 1) * DAY).unwrap()] {
            let mut kept = held.totals(0, NOON);
            assert_eq!(kept.players.remove(&1), totals.players.get(&1).copied());
            assert_eq!((kept.places, kept.counts, kept.words), (totals.places.clone(), totals.counts, totals.words.clone()));
            assert_eq!(held.pcs[&2].names, ["Back", "Tin \"Lid\""]);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_machine_is_told_by_most_of_its_hardware() {
        let mut records = Records::default();
        let (board, disk) = (machine("BOARD-PF2ABC12"), HardwareId::of(kind::DISK, "ata-Disk_S3Z1NB0K123456X"));
        let uuid = HardwareId::of(kind::SYSTEM_UUID, "4c4c4544-0042-3510-8058-b7c04f4a3532");
        let first = [board.clone(), vec![disk, uuid]].concat();
        records.record(NOON, sign_in(1, "One", first.clone()));
        let reinstalled = vec![HardwareId::of(kind::MACHINE_ID, "fresh-install-0123456789abcdef"), first[1], disk, uuid];
        records.record(NOON, sign_in(2, "Two", reinstalled));
        records.record(NOON, sign_in(3, "Three", [machine("OTHER-MBX1H5T9"), vec![disk]].concat()));
        records.record(NOON, sign_in(4, "Four", machine("OTHER-MBX1H5T9")));
        let pcs: Vec<u32> = records.logins.iter().map(|login| login.pc).collect();
        assert_eq!(pcs, [1, 1, 2, 2], "a new system is the same machine, a machine with its old disk is not");
        assert_eq!((records.pcs[&1].names.as_slice(), records.pcs[&1].hardware.len()), (&["Two".to_owned(), "One".to_owned()][..], 5));
    }

    #[test]
    fn a_full_day_takes_no_more_but_still_ends_what_is_open() {
        let mut records = Records::default();
        records.record(NOON, sign_in(1, "One", machine("BOARD-PF2ABC12")));
        records.files[LOGINS].bytes = MAX_DAY_BYTES;
        assert!(records.record(NOON, sign_in(2, "Two", machine("OTHER-MBX1H5T9"))).unwrap().contains("2026-12-29.jsonl is full"));
        assert_eq!(records.record(NOON, sign_in(3, "Two", machine("OTHER-MBX1H5T9"))), None, "said once");
        assert_eq!(records.record(NOON, chat(1, "still here", Fate::Sent)), None);
        assert_eq!((records.logins.len(), records.chat.len()), (1, 1), "the chat has a file of its own");
        records.record(NOON + 5, Event::SignOut { user: 1, reason: leave::QUIT });
        assert_eq!(records.login(1).unwrap().until, Some((NOON + 5, leave::QUIT)));
        records.record(NOON + DAY, sign_in(4, "Two", machine("OTHER-MBX1H5T9")));
        assert_eq!(records.logins.len(), 2, "the next day has room again");
    }

    #[test]
    fn a_broken_line_is_passed_over() {
        let folder = folder("broken");
        let mut records = Records::open(&folder, NOON).unwrap();
        evening(&mut records, NOON);
        let path = folder.join(file_name(NOON / DAY, CHAT));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("not a line\n{{\"at\": 1, \"event\": \"new\"}}\n\u{0}\n{}", &text[..text.len() - 20])).unwrap();
        std::fs::write(folder.join("notes.txt"), "mine").unwrap();
        let read = Records::open(&folder, NOON).unwrap();
        assert_eq!((read.chat.len(), read.logins.len()), (2, 2), "all but the line cut short");
        assert!(folder.join("notes.txt").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

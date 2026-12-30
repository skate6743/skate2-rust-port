//! The dedicated server's moderation (PC port addition): the ban lists the server checks
//! datagrams, chat lines, matchmaking and sign-ins against, and the settings and key of its
//! moderation panel ([`crate::panel`]). A ban holds an IP address, as a nickname changes at will;
//! a hardware ban holds the hardware IDs of a machine ([`crate::hardware`]). A ban the panel made
//! names when and why.
//!
//! The files sit together in the folder of `server-config.json`: beside the server's executable
//! or, when only it holds one, the working directory. They stay with the server: git ignores
//! them and an update never replaces them.

use crate::hardware::{self, DIGEST_BYTES, HardwareId};
use crate::json::{self, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The server's settings: the moderation panel's port, `"moderation_panel_port": 8080`.
pub const CONFIG_FILE: &str = "server-config.json";
/// The moderation panel's key, on one line.
pub const KEY_FILE: &str = "moderation-key.txt";
/// The chat-shadowbanned addresses: their chat lines reach only themselves.
pub const CHAT_SHADOWBANS_FILE: &str = "chat-shadowbans.json";
/// The matchmaking-shadowbanned addresses: they play alone. Matchmaking and the lobby browser
/// offer them no game and no one a game they are in, and one in a game with others is taken out
/// of it.
pub const MATCHMAKING_SHADOWBANS_FILE: &str = "matchmaking-shadowbans.json";
/// The custom-items-shadowbanned addresses: the custom items their players wear (a Skate 3
/// Community Edition game's own textures, meshes and pictures) reach no one else.
pub const ITEM_SHADOWBANS_FILE: &str = "custom-items-shadowbans.json";
/// The banned addresses: the server ignores every datagram from them.
pub const IP_BANS_FILE: &str = "ip-bans.json";
/// The hardware-banned machines: no game signs in from one.
pub const HARDWARE_BANS_FILE: &str = "hwid-bans.json";
/// The most hardware IDs one hardware ban holds: the machine's at the ban, and those its game
/// signed in with since.
pub const MAX_BAN_IDS: usize = 64;
/// The fewest characters a panel key holds, and the most.
pub const MIN_KEY_CHARACTERS: usize = 16;
const MAX_KEY_CHARACTERS: usize = 256;

/// The folder of the moderation files.
#[must_use]
pub fn folder() -> PathBuf {
    let config = crate::server::server_file(CONFIG_FILE);
    match config.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// An address as kicks and bans hold it: the IPv4 address an IPv6 socket reports as
/// `::ffff:a.b.c.d` is that IPv4 address.
#[must_use]
pub fn address(ip: IpAddr) -> IpAddr {
    ip.to_canonical()
}

/// `server-config.json`'s moderation panel port; `Ok(None)` without the file or the setting.
///
/// # Errors
/// The file could not be read or does not read as a JSON object, or its port is not one from 1
/// to 65535.
pub fn panel_port(path: &Path) -> Result<Option<u16>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{} could not be read: {error}", path.display())),
    };
    let fields = json::object(&text).ok_or_else(|| format!("{} does not read as a JSON object", path.display()))?;
    let Some((_, value)) = fields.iter().find(|(key, _)| key == "moderation_panel_port") else { return Ok(None) };
    let port = match value {
        Value::Number(text) | Value::Text(text) => text.trim().parse::<u16>().ok().filter(|&port| port != 0),
        _ => None,
    };
    port.map(Some).ok_or_else(|| format!("{}: moderation_panel_port is not a port from 1 to 65535", path.display()))
}

/// Whether a key may hold the character: one a URL carries as it is.
fn key_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

/// The moderation panel's key, kept as its SHA-256: a request's key is compared by its hash, in
/// time that does not depend on where the two differ.
#[derive(Clone)]
pub struct PanelKey([u8; 32]);

impl std::fmt::Debug for PanelKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PanelKey(..)")
    }
}

impl PanelKey {
    /// The key a key file's text holds: the text, white space around it left out.
    ///
    /// # Errors
    /// Why the text is no key: a key is 16 to 256 letters, digits, `-`, `_`, `.` or `~`.
    pub fn from_text(text: &str) -> Result<Self, String> {
        let key = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
        if !(MIN_KEY_CHARACTERS..=MAX_KEY_CHARACTERS).contains(&key.len()) {
            return Err(format!("a key holds {MIN_KEY_CHARACTERS} to {MAX_KEY_CHARACTERS} characters"));
        }
        if !key.bytes().all(key_character) {
            return Err("a key holds only letters, digits, -, _, . and ~".into());
        }
        Ok(Self(hash(key)))
    }

    /// The key in the file at `path`.
    ///
    /// # Errors
    /// The file could not be read, or holds no key ([`Self::from_text`]).
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| format!("{} could not be read: {error}", path.display()))?;
        Self::from_text(&text).map_err(|why| format!("{}: {why}", path.display()))
    }

    /// Whether `candidate` is the key.
    #[must_use]
    pub fn matches(&self, candidate: &str) -> bool {
        same(hash(candidate), self.0)
    }

    /// What a signed-in browser's cookie holds: drawn from the key, so that it stands until the
    /// key changes, and no way back to it.
    #[must_use]
    pub fn cookie(&self) -> String {
        self.cookie_hash().iter().fold(String::with_capacity(64), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
    }

    /// Whether `candidate` is this key's [`Self::cookie`].
    #[must_use]
    pub fn matches_cookie(&self, candidate: &str) -> bool {
        same(hash(candidate), hash(&self.cookie()))
    }

    fn cookie_hash(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"skate2 moderation panel cookie\0");
        hash.update(self.0);
        hash.finalize().into()
    }
}

/// Whether two hashes are the same, in time that does not depend on where they differ.
fn same(a: [u8; 32], b: [u8; 32]) -> bool {
    a.iter().zip(b).fold(0, |difference, (a, b)| difference | (a ^ b)) == 0
}

fn hash(text: &str) -> [u8; 32] {
    let mut hash = [0; 32];
    hash.copy_from_slice(&Sha256::digest(text.as_bytes()));
    hash
}

/// A file's modification time and length, to tell when it changed.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    std::fs::metadata(path).ok().map(|metadata| (metadata.modified().unwrap_or(UNIX_EPOCH), metadata.len()))
}

/// Writes `text` beside the file at `path`, then puts it in the file's place, so the file is never
/// left half written: the file's [`stamp`] after.
pub(crate) fn write_whole(path: &Path, text: &str) -> io::Result<Option<(SystemTime, u64)>> {
    let mut written = path.as_os_str().to_owned();
    written.push(".new");
    let written = PathBuf::from(written);
    std::fs::write(&written, text)?;
    std::fs::rename(&written, path)?;
    Ok(stamp(path))
}

/// The most characters of a ban's reason.
pub const REASON_CHARACTERS: usize = 120;

/// The bans the server keeps: three shadowbans, and two that keep a player off it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BanKind {
    Chat,
    Matchmaking,
    Items,
    Ip,
    Hardware,
}

impl BanKind {
    pub const ALL: [Self; 5] = [Self::Chat, Self::Matchmaking, Self::Items, Self::Ip, Self::Hardware];

    /// What the ban is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat shadowban",
            Self::Matchmaking => "matchmaking shadowban",
            Self::Items => "custom items shadowban",
            Self::Ip => "IP ban",
            Self::Hardware => "HWID ban",
        }
    }

    /// What a player under it is.
    #[must_use]
    pub const fn banned(self) -> &'static str {
        match self {
            Self::Chat => "chat-shadowbanned",
            Self::Matchmaking => "matchmaking-shadowbanned",
            Self::Items => "custom-items-shadowbanned",
            Self::Ip => "IP-banned",
            Self::Hardware => "HWID-banned",
        }
    }

    /// The file its bans are kept in.
    #[must_use]
    pub const fn file(self) -> &'static str {
        match self {
            Self::Chat => CHAT_SHADOWBANS_FILE,
            Self::Matchmaking => MATCHMAKING_SHADOWBANS_FILE,
            Self::Items => ITEM_SHADOWBANS_FILE,
            Self::Ip => IP_BANS_FILE,
            Self::Hardware => HARDWARE_BANS_FILE,
        }
    }
}

/// What a ban list keeps with an address: the name it was banned under and, for a ban the panel
/// made, when (Unix seconds) and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ban {
    pub name: String,
    pub at: Option<u64>,
    pub reason: String,
}

impl Ban {
    /// A ban with no date and no reason, as one written by hand may be.
    #[must_use]
    pub fn of(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    /// The ban a file's object holds.
    fn read(fields: &[(String, Value)]) -> Self {
        Self { name: json::text(fields, "name").to_owned(), at: json::number(fields, "at"), reason: json::text(fields, "reason").to_owned() }
    }

    /// Its fields as a file's object holds them, without the braces.
    fn fields(&self) -> String {
        let mut text = format!("\"name\": {}", json::quote(&self.name));
        if let Some(at) = self.at {
            let _ = write!(text, ", \"at\": {at}");
        }
        if !self.reason.is_empty() {
            let _ = write!(text, ", \"reason\": {}", json::quote(&self.reason));
        }
        text
    }
}

/// A list of banned addresses with what each was banned under ([`Ban`]): a JSON object of
/// `"address": "name"` pairs or, with a date or a reason, `"address": {"name": "...", "at": <Unix
/// seconds>, "reason": "..."}`. The file is read again when it changes, so a ban added or lifted by
/// hand applies without a restart; a file that no longer reads as such a list leaves the bans as
/// they were, and a file that is gone lifts them all.
#[derive(Debug, Default)]
pub struct BanList {
    path: Option<PathBuf>,
    /// The file's modification time and length at the last read or write.
    stamp: Option<(SystemTime, u64)>,
    bans: BTreeMap<IpAddr, Ban>,
}

impl BanList {
    /// The list in the file at `path`, read at its first [`Self::refresh`].
    #[must_use]
    pub fn from_file(path: PathBuf) -> Self {
        Self { path: Some(path), stamp: None, bans: BTreeMap::new() }
    }

    /// A list of these bans, with no file.
    #[must_use]
    pub fn from_bans<'a>(bans: impl IntoIterator<Item = (IpAddr, &'a str)>) -> Self {
        Self { path: None, stamp: None, bans: bans.into_iter().map(|(ip, name)| (address(ip), Ban::of(name))).collect() }
    }

    /// The file the list is kept in.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.bans.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bans.is_empty()
    }

    /// Whether `ip` is banned.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        !self.bans.is_empty() && self.bans.contains_key(&address(ip))
    }

    /// The bans, by address.
    pub fn iter(&self) -> impl Iterator<Item = (IpAddr, &Ban)> {
        self.bans.iter().map(|(&ip, ban)| (ip, ban))
    }

    /// Reads the file again when it changed or went since the last read or write: what changed,
    /// for the server's console.
    pub fn refresh(&mut self) -> Option<String> {
        let path = self.path.as_ref()?;
        let stamp = stamp(path);
        if stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        if stamp.is_none() {
            if self.bans.is_empty() {
                return None;
            }
            self.bans.clear();
            return Some(format!("{} is gone: its bans are lifted", path.display()));
        }
        let Some((bans, unread)) = std::fs::read_to_string(path).ok().and_then(|text| parse(&text)) else {
            return Some(format!(
                "{} does not read as a JSON object of \"address\": \"name\" pairs: the {} bans in force stay",
                path.display(),
                self.bans.len()
            ));
        };
        self.bans = bans;
        let unread = if unread == 0 { String::new() } else { format!(" ({unread} of its entries name no IP address and are passed over)") };
        Some(format!("{}: {} bans{unread}", path.display(), self.bans.len()))
    }

    /// Bans `ip` and writes the file: `None` when it was banned already, else whether the file
    /// was written (when it was not, the ban holds until the server stops).
    pub fn insert(&mut self, ip: IpAddr, ban: Ban) -> Option<io::Result<()>> {
        let ip = address(ip);
        if self.bans.contains_key(&ip) {
            return None;
        }
        self.bans.insert(ip, ban);
        Some(self.save())
    }

    /// Lifts the ban on `ip` and writes the file: `None` when it was not banned, else the ban and
    /// whether the file was written (when it was not, the ban stays lifted until the server
    /// stops).
    pub fn remove(&mut self, ip: IpAddr) -> Option<(Ban, io::Result<()>)> {
        let ban = self.bans.remove(&address(ip))?;
        Some((ban, self.save()))
    }

    fn save(&mut self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        self.stamp = write_whole(path, &self.text())?;
        Ok(())
    }

    fn text(&self) -> String {
        if self.bans.is_empty() {
            return "{}\n".into();
        }
        let mut text = String::from("{\n");
        for (index, (ip, ban)) in self.bans.iter().enumerate() {
            let separator = if index + 1 < self.bans.len() { "," } else { "" };
            let value = if *ban == Ban::of(&ban.name) { json::quote(&ban.name) } else { format!("{{{}}}", ban.fields()) };
            let _ = writeln!(text, "  {}: {value}{separator}", json::quote(&ip.to_string()));
        }
        text.push_str("}\n");
        text
    }
}

/// A list file's bans, and how many of its entries name no IP address; `None` for text that is
/// no JSON object.
fn parse(text: &str) -> Option<(BTreeMap<IpAddr, Ban>, usize)> {
    let mut bans = BTreeMap::new();
    let mut unread = 0;
    for (key, value) in json::object(text)? {
        let Ok(ip) = key.trim().parse::<IpAddr>() else {
            unread += 1;
            continue;
        };
        let ban = match value {
            Value::Text(name) => Ban::of(&name),
            Value::Object(fields) => Ban::read(&fields),
            _ => Ban::default(),
        };
        bans.insert(address(ip), ban);
    }
    Some((bans, unread))
}

/// A hardware ban: what the machine was banned under, the address its game last came from, and
/// the digests of its hardware IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareBan {
    pub ban: Ban,
    pub address: Option<IpAddr>,
    pub digests: BTreeSet<[u8; DIGEST_BYTES]>,
}

/// What a hardware ban came to.
#[derive(Debug)]
pub enum HardwareBanned {
    /// The machine is banned now, under this ban id; whether the file was written (when it was
    /// not, the ban holds until the server stops).
    New(String, io::Result<()>),
    /// One of its hardware IDs was banned already, under this ban id, which took its other IDs.
    Already(String),
}

/// The hardware-banned machines (`hwid-bans.json`): a JSON object of bans, each under an id of its
/// own, `"id": {"name": "...", "address": "...", "hardware": ["<64 hexadecimal digits>", ...]}`,
/// with a [`Ban`]'s `"at"` and `"reason"` when it has them.
/// A game that signs in with any one of a ban's hardware IDs is refused, and its other IDs join
/// the ban ([`Self::absorb`]), so a ban outlives a new system install or a changed part. The file
/// is read again when it changes, as a [`BanList`]'s is: a hand edit applies without a restart, a
/// file that no longer reads as such bans leaves them as they were, and a file that is gone lifts
/// them all.
#[derive(Debug, Default)]
pub struct HardwareBans {
    path: Option<PathBuf>,
    /// The file's modification time and length at the last read or write.
    stamp: Option<(SystemTime, u64)>,
    bans: BTreeMap<String, HardwareBan>,
}

impl HardwareBans {
    /// The bans in the file at `path`, read at its first [`Self::refresh`].
    #[must_use]
    pub fn from_file(path: PathBuf) -> Self {
        Self { path: Some(path), stamp: None, bans: BTreeMap::new() }
    }

    /// These bans, by id, with no file.
    #[must_use]
    pub fn from_bans(bans: impl IntoIterator<Item = (String, HardwareBan)>) -> Self {
        Self { path: None, stamp: None, bans: bans.into_iter().collect() }
    }

    /// The file the bans are kept in.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.bans.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bans.is_empty()
    }

    /// The bans, by id.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &HardwareBan)> {
        self.bans.iter().map(|(id, ban)| (id.as_str(), ban))
    }

    /// The id of the ban one of `ids` is under, and that hardware ID.
    #[must_use]
    pub fn matching(&self, ids: &[HardwareId]) -> Option<(&str, HardwareId)> {
        ids.iter().find_map(|hardware| {
            self.bans.iter().find(|(_, ban)| ban.digests.contains(&hardware.digest)).map(|(id, _)| (id.as_str(), *hardware))
        })
    }

    /// Reads the file again when it changed or went since the last read or write: what changed,
    /// for the server's console.
    pub fn refresh(&mut self) -> Option<String> {
        let path = self.path.as_ref()?;
        let stamp = stamp(path);
        if stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        if stamp.is_none() {
            if self.bans.is_empty() {
                return None;
            }
            self.bans.clear();
            return Some(format!("{} is gone: its hardware bans are lifted", path.display()));
        }
        let Some((bans, unread)) = std::fs::read_to_string(path).ok().and_then(|text| parse_hardware(&text)) else {
            return Some(format!("{} does not read as a JSON object of hardware bans: the {} bans in force stay", path.display(), self.bans.len()));
        };
        self.bans = bans;
        let unread = if unread == 0 { String::new() } else { format!(" ({unread} of its entries hold no hardware ID and are passed over)") };
        Some(format!("{}: {} hardware bans{unread}", path.display(), self.bans.len()))
    }

    /// Bans the machine whose game signed in with `ids` (at least one), as its game came from
    /// `from`, and writes the file. A machine banned already keeps its ban, which takes the IDs it
    /// lacked.
    pub fn insert(&mut self, ban: Ban, from: Option<IpAddr>, ids: &[HardwareId]) -> HardwareBanned {
        if let Some((id, _)) = self.matching(ids) {
            let id = id.to_owned();
            if self.bans.get_mut(&id).is_some_and(|ban| take_ids(ban, ids) > 0) {
                let _ = self.save();
            }
            return HardwareBanned::Already(id);
        }
        let id = self.new_id();
        let digests = ids.iter().map(|hardware| hardware.digest).take(MAX_BAN_IDS).collect();
        self.bans.insert(id.clone(), HardwareBan { ban, address: from.map(address), digests });
        let written = self.save();
        HardwareBanned::New(id, written)
    }

    /// Puts a ban [`Self::remove`] lifted back under its id, and writes the file.
    ///
    /// # Errors
    ///
    /// When the file cannot be written: the ban is then in force until the server stops.
    pub fn restore(&mut self, id: &str, ban: HardwareBan) -> io::Result<()> {
        self.bans.entry(id.to_owned()).or_insert(ban);
        self.save()
    }

    /// Adds the hardware IDs a banned machine's game signed in with to its ban, which then names
    /// the address the game came from, and writes the file: how many IDs were new (a ban holds at
    /// most [`MAX_BAN_IDS`]) and whether the file was written; `None` when nothing changed.
    pub fn absorb(&mut self, id: &str, from: IpAddr, ids: &[HardwareId]) -> Option<(usize, io::Result<()>)> {
        let ban = self.bans.get_mut(id)?;
        let added = take_ids(ban, ids);
        let from = address(from);
        if added == 0 && ban.address == Some(from) {
            return None;
        }
        ban.address = Some(from);
        Some((added, self.save()))
    }

    /// Lifts the ban with this id and writes the file: `None` when there is no such ban, else the
    /// ban and whether the file was written (when it was not, the ban stays lifted until the
    /// server stops).
    pub fn remove(&mut self, id: &str) -> Option<(HardwareBan, io::Result<()>)> {
        let ban = self.bans.remove(id)?;
        Some((ban, self.save()))
    }

    /// An id no ban has: 16 hexadecimal digits from the system's random source.
    fn new_id(&self) -> String {
        let mut counter = u64::try_from(self.bans.len()).unwrap_or(u64::MAX);
        loop {
            let value = getrandom::u64().unwrap_or_else(|_| {
                counter = counter.wrapping_add(1);
                counter
            });
            let id = format!("{value:016x}");
            if !self.bans.contains_key(&id) {
                return id;
            }
        }
    }

    fn save(&mut self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        self.stamp = write_whole(path, &self.text())?;
        Ok(())
    }

    fn text(&self) -> String {
        if self.bans.is_empty() {
            return "{}\n".into();
        }
        let mut text = String::from("{\n");
        for (index, (id, ban)) in self.bans.iter().enumerate() {
            let _ = writeln!(text, "  {}: {{", json::quote(id));
            let _ = writeln!(text, "    {},", ban.ban.fields());
            if let Some(address) = ban.address {
                let _ = writeln!(text, "    \"address\": {},", json::quote(&address.to_string()));
            }
            text.push_str("    \"hardware\": [");
            for (position, digest) in ban.digests.iter().enumerate() {
                let separator = if position + 1 < ban.digests.len() { "," } else { "" };
                let _ = write!(text, "\n      \"{}\"{separator}", hardware::hex(digest));
            }
            text.push_str(if ban.digests.is_empty() { "]\n" } else { "\n    ]\n" });
            let separator = if index + 1 < self.bans.len() { "," } else { "" };
            let _ = writeln!(text, "  }}{separator}");
        }
        text.push_str("}\n");
        text
    }
}

/// Adds `ids` to the ban, which holds at most [`MAX_BAN_IDS`]: how many were new.
fn take_ids(ban: &mut HardwareBan, ids: &[HardwareId]) -> usize {
    let before = ban.digests.len();
    for hardware in ids {
        if ban.digests.len() >= MAX_BAN_IDS {
            break;
        }
        ban.digests.insert(hardware.digest);
    }
    ban.digests.len() - before
}

/// A hardware ban file's bans, and how many of its entries hold no hardware ID; `None` for text
/// that is no JSON object.
fn parse_hardware(text: &str) -> Option<(BTreeMap<String, HardwareBan>, usize)> {
    let mut bans = BTreeMap::new();
    let mut unread = 0;
    for (id, value) in json::object(text)? {
        let Value::Object(fields) = value else {
            unread += 1;
            continue;
        };
        let from = json::text(&fields, "address").trim().parse::<IpAddr>().ok().map(address);
        let digests: BTreeSet<[u8; DIGEST_BYTES]> = match json::field(&fields, "hardware") {
            Some(Value::List(values)) => values
                .iter()
                .filter_map(|value| match value {
                    Value::Text(text) => hardware::from_hex(text),
                    _ => None,
                })
                .take(MAX_BAN_IDS)
                .collect(),
            _ => BTreeSet::new(),
        };
        if digests.is_empty() {
            unread += 1;
            continue;
        }
        bans.insert(id, HardwareBan { ban: Ban::read(&fields), address: from, digests });
    }
    Some((bans, unread))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::kind;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// A machine's hardware IDs: a machine id and a baseboard serial number.
    fn machine(serial: &str) -> Vec<HardwareId> {
        vec![HardwareId::of(kind::MACHINE_ID, &format!("{serial}-0123456789abcdef")), HardwareId::of(kind::BOARD_SERIAL, serial)]
    }

    #[test]
    fn a_hardware_ban_reads_back_what_it_writes_and_takes_the_ids_its_machine_comes_back_with() {
        let path = std::env::temp_dir().join(format!("skate2-net-hwid-bans-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut bans = HardwareBans::from_file(path.clone());
        assert_eq!(bans.refresh(), None, "no file: no bans");
        let troll = machine("TROLL-PF2ABC12");
        let HardwareBanned::New(id, written) = bans.insert(Ban::of("Troll \"1\""), Some(ip("::ffff:203.0.113.7")), &troll) else { panic!("a new ban") };
        assert!(written.is_ok());
        assert_eq!(bans.matching(&troll[1..]).map(|(ban, matched)| (ban.to_owned(), matched)), Some((id.clone(), troll[1])));
        assert!(bans.matching(&machine("SOMEONE-MBX1H5T9")).is_none());
        // A new system install: a new machine id, the same baseboard.
        let reinstalled = vec![HardwareId::of(kind::MACHINE_ID, "fresh-install-0123456789abcdef"), troll[1]];
        assert_eq!(bans.matching(&reinstalled).map(|(ban, _)| ban.to_owned()), Some(id.clone()));
        assert_eq!(bans.absorb(&id, ip("198.51.100.4"), &reinstalled).map(|(added, written)| (added, written.is_ok())), Some((1, true)));
        assert!(bans.absorb(&id, ip("198.51.100.4"), &reinstalled).is_none(), "nothing new");
        assert!(matches!(bans.insert(Ban::of("Again"), Some(ip("198.51.100.4")), &reinstalled), HardwareBanned::Already(already) if already == id));
        let mut read = HardwareBans::from_file(path.clone());
        assert!(read.refresh().unwrap().contains(": 1 hardware bans"));
        let held: Vec<(String, HardwareBan)> = read.iter().map(|(id, ban)| (id.to_owned(), ban.clone())).collect();
        assert_eq!(held.len(), 1);
        let (held_id, ban) = &held[0];
        assert_eq!((held_id, ban.ban.name.as_str()), (&id, "Troll \"1\""));
        assert_eq!(ban.address, Some(ip("198.51.100.4")), "the address its game last came from");
        assert_eq!(ban.digests.len(), 3);
        assert!(read.matching(&reinstalled[..1]).is_some(), "the new install's machine id is banned too");
        let (lifted, written) = bans.remove(&id).unwrap();
        assert_eq!((lifted.ban.name.as_str(), written.is_ok()), ("Troll \"1\"", true));
        assert!(bans.remove(&id).is_none());
        assert!(bans.restore(&id, lifted.clone()).is_ok(), "a lift is undone");
        assert_eq!(bans.remove(&id).map(|(ban, _)| ban), Some(lifted));
        assert!(read.refresh().is_some());
        assert!(read.is_empty(), "a lift reaches the other reader");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read.refresh(), None, "a file gone with no bans in it says nothing");
    }

    #[test]
    fn a_hardware_ban_holds_a_bounded_number_of_ids() {
        let mut bans = HardwareBans::default();
        let many: Vec<HardwareId> = (0..MAX_BAN_IDS + 8).map(|index| HardwareId::of(kind::DISK, &format!("ata-Disk_{index:08}"))).collect();
        let HardwareBanned::New(id, _) = bans.insert(Ban::of("Hoarder"), Some(ip("192.0.2.9")), &many[..4]) else { panic!("a new ban") };
        assert_eq!(bans.absorb(&id, ip("192.0.2.9"), &many).map(|(added, _)| added), Some(MAX_BAN_IDS - 4));
        assert_eq!(bans.iter().next().map(|(_, ban)| ban.digests.len()), Some(MAX_BAN_IDS));
    }

    #[test]
    fn a_hand_written_hardware_ban_applies_and_a_broken_edit_changes_nothing() {
        let path = std::env::temp_dir().join(format!("skate2-net-hwid-bans-edit-{}.json", std::process::id()));
        let disk = HardwareId::of(kind::DISK, "ata-Disk_S3Z1NB0K123456X");
        let text = format!(
            "\u{feff}{{\n  \"mine\": {{\"name\": \"Hand\", \"hardware\": [\"{}\", \"not a digest\"]}},\n  \"none\": {{\"name\": \"Nothing\", \"hardware\": []}},\n  \"flat\": \"x\"\n}}\n",
            hardware::hex(&disk.digest).to_uppercase()
        );
        std::fs::write(&path, text).unwrap();
        let mut bans = HardwareBans::from_file(path.clone());
        let read = bans.refresh().unwrap();
        assert!(read.contains(": 1 hardware bans") && read.contains("2 of its entries"), "{read}");
        assert_eq!(bans.matching(&[disk]).map(|(ban, _)| ban), Some("mine"));
        assert_eq!(bans.iter().map(|(_, ban)| (ban.ban.name.as_str(), ban.address)).collect::<Vec<_>>(), [("Hand", None)]);
        std::fs::write(&path, "{\"mine\": {").unwrap();
        assert!(bans.refresh().unwrap().contains("the 1 bans in force stay"));
        assert_eq!(bans.len(), 1);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_ban_list_reads_back_what_it_writes() {
        let path = std::env::temp_dir().join(format!("skate2-net-bans-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut list = BanList::from_file(path.clone());
        assert_eq!(list.refresh(), None, "no file: no bans");
        let troll = Ban { name: "Troll \"1\"".into(), at: Some(1_798_562_868), reason: "Said \"no\"\nto <b>".into() };
        assert!(list.insert(ip("203.0.113.7"), troll.clone()).unwrap().is_ok());
        assert!(list.insert(ip("::ffff:203.0.113.7"), Ban::of("Again")).is_none(), "the same IPv4 address");
        assert!(list.insert(ip("2001:db8::1"), Ban::of("Six")).unwrap().is_ok());
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"2001:db8::1\": \"Six\""), "a ban with no more than a name is written as ever");
        let mut read = BanList::from_file(path.clone());
        assert!(read.refresh().is_some());
        assert_eq!(read.iter().collect::<Vec<_>>(), [(ip("203.0.113.7"), &troll), (ip("2001:db8::1"), &Ban::of("Six"))]);
        assert!(read.contains(ip("::ffff:203.0.113.7")));
        let (lifted, written) = list.remove(ip("203.0.113.7")).unwrap();
        assert_eq!((lifted, written.is_ok()), (troll, true));
        assert!(list.remove(ip("203.0.113.7")).is_none());
        assert!(read.refresh().is_some());
        assert!(!read.contains(ip("203.0.113.7")), "a lift reaches the other reader");
        std::fs::remove_file(&path).unwrap();
        assert!(read.refresh().is_some());
        assert!(read.is_empty(), "a file that is gone lifts every ban");
    }

    #[test]
    fn a_hand_edit_applies_and_a_broken_one_changes_nothing() {
        let path = std::env::temp_dir().join(format!("skate2-net-bans-edit-{}.json", std::process::id()));
        std::fs::write(&path, "\u{feff}{\n  \"198.51.100.2\": \"Spammer\",\n  \"not an address\": \"x\",\n  \"198.51.100.3\": null\n}\n").unwrap();
        let mut list = BanList::from_file(path.clone());
        let read = list.refresh().unwrap();
        assert!(read.contains("2 bans") && read.contains("1 of its entries"), "{read}");
        assert!(list.contains(ip("198.51.100.2")) && list.contains(ip("198.51.100.3")));
        std::fs::write(&path, "{\"198.51.100.2\": \"Spammer\",").unwrap();
        assert!(list.refresh().unwrap().contains("the 2 bans in force stay"));
        assert_eq!(list.len(), 2);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_key_is_long_and_carried_by_a_url_as_it_is() {
        let key = PanelKey::from_text("\u{feff}  mychosenkeysomewherefromtxtfile\r\n").unwrap();
        assert!(key.matches("mychosenkeysomewherefromtxtfile"));
        assert!(!key.matches("mychosenkeysomewherefromtxtfil"));
        assert!(!key.matches(""));
        let cookie = key.cookie();
        assert!(cookie.len() == 64 && key.matches_cookie(&cookie) && !key.matches(&cookie), "a browser's cookie is no key");
        assert!(!key.matches_cookie(&cookie[1..]) && !key.matches_cookie("") && !key.matches_cookie("mychosenkeysomewherefromtxtfile"));
        assert_ne!(cookie, PanelKey::from_text("mychosenkeysomewherefromtxtfil2").unwrap().cookie());
        assert!(PanelKey::from_text("short-key").is_err());
        assert!(PanelKey::from_text("sixteen chars ok").is_err(), "no spaces");
        assert!(PanelKey::from_text("key&admin=1&x=yz0").is_err());
        assert!(PanelKey::from_text(&"k".repeat(257)).is_err());
        assert!(PanelKey::from_text("A-z_0.9~A-z_0.9~").is_ok());
        assert_eq!(format!("{key:?}"), "PanelKey(..)", "the key is never printed");
    }

    #[test]
    fn the_panel_port_comes_from_the_server_config() {
        let path = std::env::temp_dir().join(format!("skate2-net-server-config-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(panel_port(&path), Ok(None));
        for (text, port) in [("{\"moderation_panel_port\": 8080}", Ok(Some(8080))), ("{\"moderation_panel_port\": \"8081\"}", Ok(Some(8081))), ("{}", Ok(None))] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(panel_port(&path), port, "{text}");
        }
        for text in ["{\"moderation_panel_port\": 0}", "{\"moderation_panel_port\": 70000}", "{\"moderation_panel_port\": 80.5}", "port = 8080"] {
            std::fs::write(&path, text).unwrap();
            assert!(panel_port(&path).is_err(), "{text}");
        }
        std::fs::remove_file(&path).unwrap();
    }
}

//! The moderation panel (PC port addition): an HTTP page at `/moderationpanel` on the port
//! `server-config.json` names ([`crate::moderation`]). It lists the signed-in players and the
//! bans in force: a ticked player, or the player of a ticked ban, can be chat-shadowbanned,
//! matchmaking-shadowbanned, custom-items-shadowbanned, IP-banned or HWID-banned, and a ticked ban
//! lifted. A browser without the panel's cookie gets a form that asks for the key in `moderation-key.txt`, hidden as it is
//! typed; the key opens the panel and leaves the cookie, so the browser is asked once. The key
//! stands in no address and on no page, for whoever watches the screen. An address that sent
//! [`MAX_FAILURES`] wrong keys is turned away for the rest of [`FAILURE_WINDOW`], whatever key it
//! sends. The page runs no script, loads nothing else and is never cached, and it shows no
//! player's address and no hardware ID: its boxes send references that the panel keeps for the
//! addresses and hardware bans it listed.
//!
//! The same port serves the public statistics at [`STATS_PATH`] ([`crate::stats`]) to anyone,
//! with or without a key file: no address, no private game, no matchmaking-shadowbanned player's
//! game, no one outside the games it lists.
//!
//! The panel serves on threads of its own and asks the server's loop for what it shows and does
//! ([`Request`]), so the loop never waits on a browser.

use crate::moderation::{self, PanelKey};
use crate::stats::{self, Stats};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Read, Write as _};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The panel's path.
pub const PATH: &str = "/moderationpanel";
/// The cookie a signed-in browser holds ([`PanelKey::cookie`]), and how long it keeps it: the
/// longest browsers do.
const COOKIE: &str = "skate2_moderation";
const COOKIE_TIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);
/// The public statistics' path.
pub const STATS_PATH: &str = "/serverstats";
/// How long one reading of the statistics answers every request: a stream of requests asks the
/// server's loop at most once in this time.
const STATS_TIME: Duration = Duration::from_secs(1);
/// Connections served at once; one past them is closed unanswered.
const MAX_CONNECTIONS: usize = 8;
/// How long a request may take to arrive whole, and one read or write to wait.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest request line and headers, and the longest form.
const MAX_HEAD: usize = 8 * 1024;
const MAX_BODY: usize = 16 * 1024;
/// Wrong keys an address may send in a window before its requests are refused for the rest of
/// it.
pub const MAX_FAILURES: u32 = 10;
pub const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// The addresses whose wrong keys are counted at most: past them the oldest count is forgotten.
const MAX_COUNTED: usize = 4096;
/// How long the panel waits for the server's loop to answer.
const ANSWER_TIME: Duration = Duration::from_secs(2);
/// How long an action's outcome waits to be shown on the page.
const NOTICE_TIME: Duration = Duration::from_secs(60);
/// The most players or bans one action takes.
const MAX_TARGETS: usize = 512;
/// How long the page's references to the addresses it listed are kept since they were last
/// listed.
const SHOWN_TIME: Duration = Duration::from_secs(60 * 60);

/// What the panel asks of the server's loop.
#[derive(Debug)]
pub enum Request {
    /// What the page shows.
    View(Sender<View>),
    /// An action: the answer is its outcome, for the page.
    Act(Action, Sender<String>),
    /// The public statistics.
    Stats(Sender<Stats>),
}

/// An action of the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Chat-shadowbans these addresses, each under the name it was shown with.
    ChatShadowban(Vec<(IpAddr, String)>),
    /// Matchmaking-shadowbans these addresses, each under the name it was shown with.
    MatchmakingShadowban(Vec<(IpAddr, String)>),
    /// Custom-items-shadowbans these addresses, each under the name it was shown with.
    ItemShadowban(Vec<(IpAddr, String)>),
    /// Bans these addresses, each under the name it was shown with.
    IpBan(Vec<(IpAddr, String)>),
    /// Bans the machines of the players these addresses and names were shown for: the hardware IDs
    /// their games signed in with.
    HwidBan(Vec<(IpAddr, String)>),
    /// Lifts these chat shadowbans, matchmaking shadowbans, custom items shadowbans and IP bans,
    /// and the hardware bans with these ids.
    Lift { chat: Vec<IpAddr>, matchmaking: Vec<IpAddr>, items: Vec<IpAddr>, ip: Vec<IpAddr>, hardware: Vec<String> },
}

impl Action {
    fn is_empty(&self) -> bool {
        match self {
            Self::ChatShadowban(players)
            | Self::MatchmakingShadowban(players)
            | Self::ItemShadowban(players)
            | Self::IpBan(players)
            | Self::HwidBan(players) => players.is_empty(),
            Self::Lift { chat, matchmaking, items, ip, hardware } => {
                chat.is_empty() && matchmaking.is_empty() && items.is_empty() && ip.is_empty() && hardware.is_empty()
            }
        }
    }
}

/// A signed-in player, as the page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Player {
    pub name: String,
    pub address: IpAddr,
    /// The game version its hello named.
    pub version: String,
    /// A Skate 3 Community Edition game (its connect asked for the custom items extension), else
    /// a Skate 2 game: a Skate 3 client names Skate 2's version to join.
    pub skate3: bool,
    /// Its game, and whether it hosts it.
    pub game: Option<(u32, bool)>,
    /// How long it has been connected.
    pub online: Duration,
    /// How many hardware IDs its game signed in with.
    pub hardware_ids: usize,
    pub chat_shadowbanned: bool,
    pub matchmaking_shadowbanned: bool,
    pub items_shadowbanned: bool,
}

/// A hardware ban, as the page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareBanRow {
    pub id: String,
    pub name: String,
    /// The address its machine's game last came from: the address bans its row's tick gives.
    pub address: Option<IpAddr>,
}

/// What the page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub players: Vec<Player>,
    pub games: usize,
    pub chat_shadowbans: Vec<(IpAddr, String)>,
    pub matchmaking_shadowbans: Vec<(IpAddr, String)>,
    pub item_shadowbans: Vec<(IpAddr, String)>,
    pub ip_bans: Vec<(IpAddr, String)>,
    pub hardware_bans: Vec<HardwareBanRow>,
}

/// What a box on the page stands for: an address, or a hardware ban (its id, and the address its
/// machine's game last came from).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Address(IpAddr),
    HardwareBan(String, Option<IpAddr>),
}

impl Target {
    /// The address the box's bans take.
    fn address(&self) -> Option<IpAddr> {
        match self {
            Self::Address(address) => Some(*address),
            Self::HardwareBan(_, address) => *address,
        }
    }
}

/// A line for the server's console.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

struct Panel {
    /// The moderation panel's key; without one only the statistics are served.
    key: Option<PanelKey>,
    requests: Sender<Request>,
    /// The statistics last read, and when.
    stats: Mutex<Option<(Instant, Vec<u8>)>>,
    /// Each address's wrong keys in its window, and when the first came.
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    /// The last action's outcome, shown on the next page.
    notice: Mutex<Option<(Instant, String)>>,
    /// What the page's references are drawn from, new at each start, so that a reference tells
    /// nothing of its address.
    salt: [u8; 32],
    /// The addresses and hardware bans the page listed, under the references its boxes send in
    /// their place, and when each was last listed.
    shown: Mutex<HashMap<String, (Target, Instant)>>,
    log: Log,
}

/// Opens the panel at `address` and serves it on threads of its own; the server's loop answers
/// its requests from `requests`. Without a key only the statistics are served. The address it
/// listens at.
///
/// # Errors
/// The system's random source failed, or the port could not be opened.
pub fn start(address: SocketAddr, key: Option<PanelKey>, requests: Sender<Request>, log: Log) -> io::Result<SocketAddr> {
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|error| io::Error::other(format!("the system's random source failed: {error}")))?;
    let listener = TcpListener::bind(address)?;
    let listening = listener.local_addr()?;
    let panel = Arc::new(Panel {
        key,
        requests,
        stats: Mutex::default(),
        failures: Mutex::default(),
        notice: Mutex::default(),
        salt,
        shown: Mutex::default(),
        log,
    });
    std::thread::Builder::new().name("moderation panel".into()).spawn(move || serve(&listener, &panel))?;
    Ok(listening)
}

/// A connection being served, counted until it ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn serve(listener: &TcpListener, panel: &Arc<Panel>) {
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Out of descriptors or the like: wait a moment rather than spin.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let slot = Slot(Arc::clone(&active));
        let panel = Arc::clone(panel);
        // A thread that cannot start drops the connection and its slot with it.
        let _ = std::thread::Builder::new().name("moderation request".into()).spawn(move || {
            let _slot = slot;
            connection(&panel, stream);
        });
    }
}

fn connection(panel: &Panel, mut stream: TcpStream) {
    let Ok(peer) = stream.peer_addr() else { return };
    let started = Instant::now();
    if stream.set_read_timeout(Some(IO_TIMEOUT)).is_err() || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err() {
        return;
    }
    let response = match read_request(&mut stream, started + REQUEST_TIME) {
        Ok(request) => panel.respond(moderation::address(peer.ip()), &request, Instant::now()),
        Err(Some(status)) => Response::status(status),
        Err(None) => return,
    };
    let _ = stream.write_all(&response.bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

#[derive(Debug, PartialEq, Eq)]
struct HttpRequest {
    method: String,
    path: String,
    query: String,
    /// The `Cookie` header's text.
    cookies: String,
    body: Vec<u8>,
}

/// A request's line, headers and body: `Err(Some(status))` for one to refuse, `Err(None)` for a
/// connection that closed or stalled before a whole request came.
fn read_request(stream: &mut impl Read, deadline: Instant) -> Result<HttpRequest, Option<u16>> {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    let mut read = |data: &mut Vec<u8>| -> Result<(), Option<u16>> {
        if Instant::now() >= deadline {
            return Err(None);
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => Err(None),
            Ok(count) => {
                data.extend_from_slice(&chunk[..count]);
                Ok(())
            }
        }
    };
    let head_end = loop {
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        if data.len() > MAX_HEAD {
            return Err(Some(431));
        }
        read(&mut data)?;
    };
    if head_end > MAX_HEAD {
        return Err(Some(431));
    }
    let head = std::str::from_utf8(&data[..head_end]).map_err(|_| Some(400))?;
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(Some(400));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Some(400));
    }
    let mut length = 0;
    let mut cookies = String::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Some(400))?;
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse::<usize>().map_err(|_| Some(400))?;
        } else if name.eq_ignore_ascii_case("cookie") {
            value.trim().clone_into(&mut cookies);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            // Only a body of a stated length is taken.
            return Err(Some(400));
        }
    }
    if length > MAX_BODY {
        return Err(Some(413));
    }
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut body = data.split_off(head_end + 4);
    while body.len() < length {
        read(&mut body)?;
    }
    body.truncate(length);
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    Ok(HttpRequest { method, path: path.to_owned(), query: query.to_owned(), cookies, body })
}

impl Panel {
    fn respond(&self, peer: IpAddr, request: &HttpRequest, now: Instant) -> Response {
        if request.path == STATS_PATH {
            return if request.method == "GET" { self.stats(now) } else { Response::status(405) };
        }
        // Without a key file there is no panel.
        let Some(key) = self.key.as_ref().filter(|_| request.path == PATH) else { return Response::status(404) };
        match request.method.as_str() {
            // An address that still carries a key, as the panel's once did, leaves the address bar.
            "GET" if !request.query.is_empty() => Response::see_other(PATH),
            "GET" => match self.admit(peer, key, request, now) {
                Ok(()) => self.page(now),
                Err(refused) => refused,
            },
            "POST" => {
                let form = String::from_utf8_lossy(&request.body);
                if let Some((_, typed)) = fields(&form).into_iter().find(|(name, _)| name == "key") {
                    return self.sign_in(peer, key, typed.trim(), now);
                }
                match self.admit(peer, key, request, now) {
                    Ok(()) => self.act(&form, now),
                    Err(refused) => refused,
                }
            }
            _ => Response::status(405),
        }
    }

    /// The public statistics, read from the server's loop at most once in [`STATS_TIME`].
    fn stats(&self, now: Instant) -> Response {
        let mut kept = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, body)) = kept.as_ref()
            && now.saturating_duration_since(*at) < STATS_TIME
        {
            return Response::json(body.clone());
        }
        let (reply, answer) = mpsc::channel();
        if self.requests.send(Request::Stats(reply)).is_err() {
            return Response::status(503);
        }
        let Ok(stats) = answer.recv_timeout(ANSWER_TIME) else { return Response::status(503) };
        let body = stats::json(&stats).into_bytes();
        *kept = Some((now, body.clone()));
        Response::json(body)
    }

    /// Lets a browser that holds the panel's cookie in; the form that asks for the key for any
    /// other. A wrong cookie counts as a wrong key and is taken back, so that a browser left with
    /// one from an earlier key counts once.
    fn admit(&self, peer: IpAddr, key: &PanelKey, request: &HttpRequest, now: Instant) -> Result<(), Response> {
        let held = request.cookies.split(';').filter_map(|cookie| cookie.trim().split_once('=')).find(|(name, _)| *name == COOKIE).map(|(_, value)| value);
        match self.check(peer, held.map(|held| key.matches_cookie(held)), now) {
            Checked::Right => Ok(()),
            Checked::None => Err(Response::sign_in(200, None)),
            Checked::Wrong => Err(Response::sign_in(403, Some("Sign in again.")).with_cookie("", Duration::ZERO)),
            Checked::Refused => Err(Response::refused()),
        }
    }

    /// Takes the key typed into the form: the browser goes back to the page with the panel's
    /// cookie, or to the form.
    fn sign_in(&self, peer: IpAddr, key: &PanelKey, typed: &str, now: Instant) -> Response {
        match self.check(peer, Some(key.matches(typed)), now) {
            Checked::Right => Response::see_other(PATH).with_cookie(&key.cookie(), COOKIE_TIME),
            Checked::Wrong | Checked::None => Response::sign_in(403, Some("That is not the key.")),
            Checked::Refused => Response::refused(),
        }
    }

    /// Counts an address's wrong keys: `right` says whether the key or cookie it sent is the
    /// panel's, and is none for a request that sent neither. What an address that sent too many
    /// sends is not even told right from wrong.
    fn check(&self, peer: IpAddr, right: Option<bool>, now: Instant) -> Checked {
        let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
        failures.retain(|_, (_, first)| now.saturating_duration_since(*first) < FAILURE_WINDOW);
        if failures.get(&peer).is_some_and(|(count, _)| *count >= MAX_FAILURES) {
            return Checked::Refused;
        }
        match right {
            None => return Checked::None,
            Some(true) => {
                failures.remove(&peer);
                return Checked::Right;
            }
            Some(false) => {}
        }
        let (count, _) = failures.entry(peer).or_insert((0, now));
        *count += 1;
        if *count == MAX_FAILURES {
            (self.log)(&format!(
                "moderation panel: {peer} sent {MAX_FAILURES} wrong keys and is refused for {} minutes",
                FAILURE_WINDOW.as_secs() / 60
            ));
        }
        if failures.len() > MAX_COUNTED {
            let oldest = failures.iter().min_by_key(|(_, (_, first))| *first).map(|(&address, _)| address);
            if let Some(oldest) = oldest {
                failures.remove(&oldest);
            }
        }
        Checked::Wrong
    }

    fn page(&self, now: Instant) -> Response {
        let (reply, answer) = mpsc::channel();
        if self.requests.send(Request::View(reply)).is_err() {
            return Response::status(503);
        }
        let Ok(view) = answer.recv_timeout(ANSWER_TIME) else { return Response::status(503) };
        let notice = self.notice.lock().unwrap_or_else(PoisonError::into_inner).take();
        let notice = notice.filter(|(at, _)| now.saturating_duration_since(*at) < NOTICE_TIME).map(|(_, text)| text);
        self.list(&view, now);
        Response::html(render(&view, notice.as_deref(), &|address: IpAddr| self.reference(address), &|id: &str| self.ban_reference(id)))
    }

    /// The page's reference to `address`: the same at every listing, and no way back to the
    /// address without the panel's salt.
    fn reference(&self, address: IpAddr) -> String {
        self.salted(&address.to_string())
    }

    /// The page's reference to the hardware ban with this id, drawn alike.
    fn ban_reference(&self, id: &str) -> String {
        self.salted(&format!("hardware ban {id}"))
    }

    fn salted(&self, text: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(self.salt);
        hash.update(text);
        hash.finalize()[..12].iter().fold(String::with_capacity(24), |mut reference, byte| {
            let _ = write!(reference, "{byte:02x}");
            reference
        })
    }

    /// Keeps the references to the addresses and hardware bans `view` lists, for the forms its
    /// page posts.
    fn list(&self, view: &View, now: Instant) {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        shown.retain(|_, (_, listed)| now.saturating_duration_since(*listed) < SHOWN_TIME);
        let shadowbans = view.chat_shadowbans.iter().chain(&view.matchmaking_shadowbans).chain(&view.item_shadowbans);
        let bans = shadowbans.chain(&view.ip_bans).map(|(address, _)| *address);
        for address in view.players.iter().map(|player| player.address).chain(bans) {
            shown.insert(self.reference(address), (Target::Address(address), now));
        }
        for ban in &view.hardware_bans {
            shown.insert(self.ban_reference(&ban.id), (Target::HardwareBan(ban.id.clone(), ban.address), now));
        }
    }

    /// Does what the form asks and sends the browser back to the page, where its outcome shows
    /// once: reloading that page does nothing again.
    fn act(&self, form: &str, now: Instant) -> Response {
        let asked = {
            let shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
            action(form, |reference| shown.get(reference).map(|(target, _)| target.clone()))
        };
        let outcome = match asked {
            Err(outcome) => outcome.to_owned(),
            Ok(action) => {
                let (reply, answer) = mpsc::channel();
                if self.requests.send(Request::Act(action, reply)).is_err() {
                    return Response::status(503);
                }
                answer.recv_timeout(ANSWER_TIME).unwrap_or_else(|_| "The server did not answer in time: refresh to see what it did.".into())
            }
        };
        *self.notice.lock().unwrap_or_else(PoisonError::into_inner) = Some((now, outcome));
        Response::see_other(PATH)
    }
}

/// What [`Panel::check`] made of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checked {
    Right,
    Wrong,
    /// It sent neither a key nor a cookie.
    None,
    /// Its address sent too many wrong keys.
    Refused,
}

/// The action a posted form asks: its `action`, and the players (`reference|name`) or bans
/// (`kind|reference|name`, the kind `chat`, `matchmaking`, `items`, `ip` or `hwid`) it ticked,
/// `target` giving what each reference stands for. A ban takes the ticked players and the players of the
/// ticked bans (a hardware ban's: the address its machine's game last came from), each address
/// under the name it was shown with, once; a lift takes the ticked bans. The outcome for the page
/// instead when it ticked none the panel still knows.
fn action(form: &str, target: impl Fn(&str) -> Option<Target>) -> Result<Action, &'static str> {
    let fields = fields(form);
    let values = |name: &'static str| fields.iter().filter(move |(field, _)| field == name).map(|(_, value)| value.as_str()).take(MAX_TARGETS);
    let bans = || {
        values("ban").filter_map(|ban| {
            let mut parts = ban.splitn(3, '|');
            Some((parts.next()?, parts.next()?, parts.next().unwrap_or_default()))
        })
    };
    let players = || -> Vec<(IpAddr, String)> {
        let ticked = values("player").filter_map(|player| player.split_once('|')).chain(bans().map(|(_, reference, name)| (reference, name)));
        let mut targets: Vec<(IpAddr, String)> = Vec::new();
        for (reference, name) in ticked {
            let Some(ip) = target(reference).and_then(|target| target.address()) else { continue };
            let name: String = name.chars().filter(|character| !character.is_control()).take(crate::protocol::NICKNAME_CHARACTERS).collect();
            if !targets.iter().any(|target| target.0 == ip && target.1 == name) {
                targets.push((ip, name));
            }
        }
        targets
    };
    let action = match values("action").next() {
        Some("chat-shadowban") => Action::ChatShadowban(players()),
        Some("matchmaking-shadowban") => Action::MatchmakingShadowban(players()),
        Some("item-shadowban") => Action::ItemShadowban(players()),
        Some("ip-ban") => Action::IpBan(players()),
        Some("hwid-ban") => Action::HwidBan(players()),
        Some("lift") => {
            let (mut chat, mut matchmaking, mut items, mut ip, mut hardware) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for (kind, reference, _) in bans() {
                match (kind, target(reference)) {
                    ("chat", Some(found)) => chat.extend(found.address()),
                    ("matchmaking", Some(found)) => matchmaking.extend(found.address()),
                    ("items", Some(found)) => items.extend(found.address()),
                    ("ip", Some(found)) => ip.extend(found.address()),
                    ("hwid", Some(Target::HardwareBan(id, _))) => hardware.push(id),
                    _ => {}
                }
            }
            Action::Lift { chat, matchmaking, items, ip, hardware }
        }
        _ => return Err("Nothing was ticked."),
    };
    if !action.is_empty() {
        return Ok(action);
    }
    let ticked = values("player").chain(values("ban")).next().is_some();
    Err(if ticked { "The page was out of date: refresh it and tick again." } else { "Nothing was ticked." })
}

/// A query's or form's `name=value` pairs, `+` and `%XX` decoded.
fn fields(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(name), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        index += 1;
        let escaped = (byte == b'%')
            .then(|| bytes.get(index..index + 2))
            .flatten()
            .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
        match (byte, escaped) {
            (_, Some(escaped)) => {
                decoded.push(escaped);
                index += 2;
            }
            (b'+', None) => decoded.push(b' '),
            (byte, None) => decoded.push(byte),
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// An answer: its status, the page it sends the browser on to, the cookie it leaves, its body,
/// and whether any page may read it (the public statistics).
#[derive(Debug)]
struct Response {
    status: u16,
    content_type: &'static str,
    location: Option<String>,
    cookie: Option<String>,
    body: Vec<u8>,
    public: bool,
}

impl Response {
    fn status(status: u16) -> Self {
        Self { status, content_type: "text/plain; charset=utf-8", location: None, cookie: None, body: reason(status).as_bytes().to_vec(), public: false }
    }

    fn html(page: String) -> Self {
        Self { status: 200, content_type: "text/html; charset=utf-8", location: None, cookie: None, body: page.into_bytes(), public: false }
    }

    fn json(body: Vec<u8>) -> Self {
        Self { status: 200, content_type: "application/json; charset=utf-8", location: None, cookie: None, body, public: true }
    }

    fn see_other(location: &str) -> Self {
        Self { status: 303, content_type: "text/plain; charset=utf-8", location: Some(location.to_owned()), cookie: None, body: Vec::new(), public: false }
    }

    /// The form that asks for the key, `notice` above it.
    fn sign_in(status: u16, notice: Option<&str>) -> Self {
        Self { status, ..Self::html(render_sign_in(notice)) }
    }

    /// The form for an address that sent too many wrong keys.
    fn refused() -> Self {
        Self::sign_in(429, Some(&format!("Too many wrong keys: try again in {} minutes.", FAILURE_WINDOW.as_secs() / 60)))
    }

    /// Leaves the panel's cookie for `time`, none of it to take the cookie back. No script reads
    /// it, no other page's address gets it, and no other site's form sends it.
    fn with_cookie(mut self, value: &str, time: Duration) -> Self {
        self.cookie = Some(format!("{COOKIE}={value}; Path={PATH}; Max-Age={}; HttpOnly; SameSite=Lax", time.as_secs()));
        self
    }

    /// The answer as sent: never cached, framed or followed by a referrer, and running nothing
    /// but its own styles; the public statistics readable from any page's script.
    fn bytes(&self) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {} {}\r\nContent-Type: {}\r\n", self.status, reason(self.status), self.content_type);
        if let Some(location) = &self.location {
            let _ = write!(head, "Location: {location}\r\n");
        }
        if let Some(cookie) = &self.cookie {
            let _ = write!(head, "Set-Cookie: {cookie}\r\n");
        }
        if self.public {
            head.push_str("Access-Control-Allow-Origin: *\r\n");
        }
        head.push_str(
            "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'\r\n",
        );
        let _ = write!(head, "Content-Length: {}\r\nConnection: close\r\n\r\n", self.body.len());
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// `text` for an HTML page, in its text or a quoted attribute.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            character => escaped.push(character),
        }
    }
    escaped
}

fn count(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn duration(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {:02} min", seconds / 3600, seconds / 60 % 60),
    }
}

const STYLE: &str = "\
:root{color-scheme:light dark;--bg:#f4f5f7;--card:#fff;--text:#1b1f24;--muted:#5f6b77;--line:#dfe3e8;--accent:#1f6feb;--danger:#cf222e;--tag:#eef1f4}
@media (prefers-color-scheme:dark){:root{--bg:#111418;--card:#1a1f25;--text:#e4e8ec;--muted:#93a0ad;--line:#2b323a;--accent:#58a6ff;--danger:#ff6b6b;--tag:#242b33}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:14px/1.5 system-ui,-apple-system,\"Segoe UI\",Roboto,sans-serif}
main{max-width:1120px;margin:0 auto;padding:24px 16px 48px}
h1{font-size:22px;margin:0}
h2{font-size:15px;margin:28px 0 10px}
a{color:var(--accent)}
.meta{margin:4px 0 0;color:var(--muted)}
.notice{margin:16px 0 0;padding:10px 14px;background:var(--card);border:1px solid var(--line);border-left:4px solid var(--accent);border-radius:6px}
.layout{display:flex;gap:16px;align-items:flex-start}
.table{flex:1;min-width:0;overflow-x:auto;background:var(--card);border:1px solid var(--line);border-radius:8px}
table{width:100%;border-collapse:collapse}
th,td{padding:9px 12px;text-align:left;border-bottom:1px solid var(--line);white-space:nowrap}
th{font-size:12px;font-weight:600;color:var(--muted)}
tbody tr:last-child td{border-bottom:0}
td.pick{width:1%}
td.empty{padding:22px;text-align:center;color:var(--muted)}
.tag{padding:2px 8px;border-radius:999px;background:var(--tag);color:var(--muted);font-size:12px}
label{cursor:pointer}
.actions{flex:none;width:200px;position:sticky;top:16px;display:flex;flex-direction:column;gap:8px}
.sign-in{display:flex;gap:8px;margin:16px 0 0;max-width:420px}
.sign-in input{flex:1;min-width:0;font:inherit;padding:9px 12px;border-radius:6px;border:1px solid var(--line);background:var(--card);color:var(--text)}
.actions hr{width:100%;margin:0;border:0;border-top:1px solid var(--line)}
button{font:inherit;font-weight:600;padding:9px 12px;border-radius:6px;border:1px solid var(--line);background:var(--card);color:var(--text);cursor:pointer;text-align:left}
button:hover{border-color:var(--accent)}
button.danger{color:var(--danger);border-color:var(--danger)}
@media (max-width:720px){.layout{flex-direction:column}.actions{position:static;width:100%;flex-direction:row;flex-wrap:wrap}}
";

/// The actions that ban the ticked players, or the players of the ticked bans.
const BAN_BUTTONS: &str = "<button type=\"submit\" name=\"action\" value=\"chat-shadowban\">Chat Shadowban</button>\
     <button type=\"submit\" name=\"action\" value=\"matchmaking-shadowban\">Matchmaking Shadowban</button>\
     <button type=\"submit\" name=\"action\" value=\"item-shadowban\">Custom Items Shadowban</button>\
     <button type=\"submit\" name=\"action\" value=\"ip-ban\" class=\"danger\">IP Ban</button>\
     <button type=\"submit\" name=\"action\" value=\"hwid-ban\" class=\"danger\">HWID Ban</button>";

/// A page's start, up to its heading.
fn head() -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n<title>Moderation Panel</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n\
         <header><h1>Moderation Panel</h1>"
    )
}

/// The form that asks for the key, which shows as dots as it is typed.
fn render_sign_in(notice: Option<&str>) -> String {
    let mut page = head();
    page.push_str("</header>\n");
    if let Some(notice) = notice {
        let _ = writeln!(page, "<p class=\"notice\">{}</p>", escape(notice));
    }
    let _ = write!(
        page,
        "<form method=\"post\" action=\"{PATH}\" class=\"sign-in\">\n\
         <input type=\"password\" name=\"key\" placeholder=\"Key\" aria-label=\"Key\" autocomplete=\"current-password\" required autofocus>\n\
         <button type=\"submit\">Sign In</button>\n</form>\n</main>\n</body>\n</html>\n"
    );
    page
}

/// The page: `reference` and `ban_reference` give what a box sends for an address and for a
/// hardware ban, neither of which the page shows.
fn render(view: &View, notice: Option<&str>, reference: &dyn Fn(IpAddr) -> String, ban_reference: &dyn Fn(&str) -> String) -> String {
    let mut page = head();
    page.reserve(16 * 1024);
    let _ = write!(
        page,
        "<p class=\"meta\">{} &middot; {} &middot; <a href=\"{PATH}\">Refresh</a></p></header>\n",
        count(view.players.len(), "player online", "players online"),
        count(view.games, "game", "games"),
    );
    if let Some(notice) = notice {
        let _ = writeln!(page, "<p class=\"notice\">{}</p>", escape(notice));
    }
    let _ = write!(
        page,
        "<section>\n<h2>Players</h2>\n<form method=\"post\" action=\"{PATH}\" class=\"layout\">\n<div class=\"table\"><table>\n\
         <thead><tr><th></th><th>Name</th><th>Client</th><th>Game</th><th>Online for</th><th>Version</th><th>HWIDs</th><th>Chat</th><th>Matchmaking</th><th>Custom Items</th></tr></thead>\n<tbody>\n"
    );
    if view.players.is_empty() {
        page.push_str("<tr><td class=\"empty\" colspan=\"10\">No one is signed in.</td></tr>\n");
    }
    let tag = |shadowbanned: bool| if shadowbanned { "<span class=\"tag\">shadowbanned</span>" } else { "" };
    for (index, player) in view.players.iter().enumerate() {
        let game = match player.game {
            Some((game, true)) => format!("{game} (host)"),
            Some((game, false)) => game.to_string(),
            None => "-".to_owned(),
        };
        let _ = writeln!(
            page,
            "<tr><td class=\"pick\"><input type=\"checkbox\" id=\"p{index}\" name=\"player\" value=\"{}\"></td><td><label for=\"p{index}\">{}</label></td>\
             <td>{}</td><td>{game}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&format!("{}|{}", reference(player.address), player.name)),
            escape(&player.name),
            if player.skate3 { "Skate 3" } else { "Skate 2" },
            duration(player.online),
            escape(&player.version),
            player.hardware_ids,
            tag(player.chat_shadowbanned),
            tag(player.matchmaking_shadowbanned),
            tag(player.items_shadowbanned),
        );
    }
    let _ = write!(page, "</tbody>\n</table></div>\n<div class=\"actions\">{BAN_BUTTONS}</div>\n</form>\n</section>\n");
    let bans: Vec<(&str, &str, String, &str)> = view
        .chat_shadowbans
        .iter()
        .map(|(address, name)| ("chat", "Chat shadowban", reference(*address), name.as_str()))
        .chain(view.matchmaking_shadowbans.iter().map(|(address, name)| ("matchmaking", "Matchmaking shadowban", reference(*address), name.as_str())))
        .chain(view.item_shadowbans.iter().map(|(address, name)| ("items", "Custom items shadowban", reference(*address), name.as_str())))
        .chain(view.ip_bans.iter().map(|(address, name)| ("ip", "IP ban", reference(*address), name.as_str())))
        .chain(view.hardware_bans.iter().map(|ban| ("hwid", "HWID ban", ban_reference(&ban.id), ban.name.as_str())))
        .collect();
    let _ = write!(
        page,
        "<section>\n<h2>Bans</h2>\n<form method=\"post\" action=\"{PATH}\" class=\"layout\">\n<div class=\"table\"><table>\n\
         <thead><tr><th></th><th>Ban</th><th>Name</th></tr></thead>\n<tbody>\n"
    );
    if bans.is_empty() {
        page.push_str("<tr><td class=\"empty\" colspan=\"3\">No one is banned.</td></tr>\n");
    }
    for (index, (kind, label, reference, name)) in bans.iter().enumerate() {
        let _ = writeln!(
            page,
            "<tr><td class=\"pick\"><input type=\"checkbox\" id=\"b{index}\" name=\"ban\" value=\"{}\"></td>\
             <td><label for=\"b{index}\">{label}</label></td><td>{}</td></tr>",
            escape(&format!("{kind}|{reference}|{name}")),
            escape(name),
        );
    }
    let _ = write!(
        page,
        "</tbody>\n</table></div>\n<div class=\"actions\"><button type=\"submit\" name=\"action\" value=\"lift\">Lift Ban</button><hr>{BAN_BUTTONS}</div>\n\
         </form>\n</section>\n</main>\n</body>\n</html>\n"
    );
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "test-key-0123456789";
    /// The hardware ban the served page lists.
    const EVADER: &str = "5c1f0a9e2b7d4e31";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn request(method: &str, target: &str, body: &str) -> HttpRequest {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        HttpRequest { method: method.into(), path: path.into(), query: query.into(), cookies: String::new(), body: body.as_bytes().to_vec() }
    }

    /// The request as the browser of a signed-in moderator sends it.
    fn signed_in(request: HttpRequest) -> HttpRequest {
        HttpRequest { cookies: format!("{COOKIE}={}", PanelKey::from_text(KEY).unwrap().cookie()), ..request }
    }

    fn get(target: &str) -> HttpRequest {
        request("GET", target, "")
    }

    fn post(target: &str, form: &str) -> HttpRequest {
        request("POST", target, form)
    }

    /// Runs `test` against a panel whose server's loop shows one player and one ban and answers
    /// every action alike: the actions it was asked.
    fn served(test: impl FnOnce(&Panel)) -> Vec<Action> {
        served_with(Some(PanelKey::from_text(KEY).unwrap()), test)
    }

    fn served_with(key: Option<PanelKey>, test: impl FnOnce(&Panel)) -> Vec<Action> {
        let (requests, receiver) = mpsc::channel();
        let panel = Panel {
            key,
            requests,
            stats: Mutex::default(),
            failures: Mutex::default(),
            notice: Mutex::default(),
            salt: [7; 32],
            shown: Mutex::default(),
            log: Arc::new(|_: &str| {}),
        };
        let view = View {
            players: vec![Player {
                name: "O'Neil".into(),
                address: ip("10.0.0.2"),
                version: "<script>alert(1)</script>".into(),
                skate3: true,
                game: Some((3, true)),
                online: Duration::from_secs(75),
                hardware_ids: 2,
                chat_shadowbanned: true,
                matchmaking_shadowbanned: false,
                items_shadowbanned: false,
            }],
            games: 1,
            chat_shadowbans: vec![(ip("198.51.100.2"), "Spammer".into())],
            matchmaking_shadowbans: vec![(ip("198.51.100.3"), "Lurker".into())],
            item_shadowbans: vec![(ip("198.51.100.5"), "Painter".into())],
            ip_bans: Vec::new(),
            hardware_bans: vec![HardwareBanRow { id: EVADER.into(), name: "Evader".into(), address: Some(ip("198.51.100.4")) }],
        };
        let server = std::thread::spawn(move || {
            let mut actions = Vec::new();
            while let Ok(request) = receiver.recv() {
                match request {
                    Request::View(reply) => {
                        let _ = reply.send(view.clone());
                    }
                    Request::Act(action, reply) => {
                        actions.push(action);
                        let _ = reply.send("Done & dusted.".into());
                    }
                    Request::Stats(reply) => {
                        let game = crate::stats::PublicGame {
                            challenge_type: crate::protocol::challenge::SKATE,
                            challenge_key: 7,
                            activity: None,
                            in_progress: true,
                            players: vec!["O'Neil".into()],
                        };
                        let _ = reply.send(Stats { players_online: 2, games: vec![game] });
                    }
                }
            }
            actions
        });
        test(&panel);
        drop(panel);
        server.join().unwrap()
    }

    #[test]
    fn the_statistics_need_no_key_and_name_no_address() {
        for key in [Some(PanelKey::from_text(KEY).unwrap()), None] {
            served_with(key, |panel| {
                let now = Instant::now();
                let response = panel.respond(ip("203.0.113.5"), &get(STATS_PATH), now);
                assert_eq!((response.status, response.content_type), (200, "application/json; charset=utf-8"));
                let body = String::from_utf8(response.body.clone()).unwrap();
                assert!(body.contains("\"players_online\": 2") && body.contains("\"challenge_type\": \"S.K.A.T.E.\"") && body.contains("\"players\": [\"O'Neil\"]"));
                assert!(!body.contains("10.0.0.2"));
                assert!(String::from_utf8(response.bytes()).unwrap().contains("Access-Control-Allow-Origin: *"));
                assert_eq!(panel.respond(ip("203.0.113.5"), &post(STATS_PATH, ""), now).status, 405);
                for _ in 0..MAX_FAILURES + 2 {
                    assert_eq!(panel.respond(ip("203.0.113.5"), &get(STATS_PATH), now).status, 200, "counted as no wrong key");
                }
            });
        }
        served_with(None, |panel| {
            for request in [get(PATH), post(PATH, &format!("key={KEY}")), signed_in(get(PATH))] {
                assert_eq!(panel.respond(ip("192.0.2.1"), &request, Instant::now()).status, 404, "no key file, no panel");
            }
        });
    }

    #[test]
    fn a_browser_without_the_cookie_gets_the_form_and_nothing_else() {
        let actions = served(|panel| {
            let (peer, now) = (ip("198.51.100.9"), Instant::now());
            let response = panel.respond(peer, &get(PATH), now);
            let page = String::from_utf8(response.body.clone()).unwrap();
            assert_eq!((response.status, response.cookie.as_deref()), (200, None));
            assert!(page.contains("<input type=\"password\" name=\"key\"") && page.contains(&format!("action=\"{PATH}\"")), "{page}");
            assert!(!page.contains("O&#39;Neil") && !page.contains("Spammer"), "no player or ban shows");
            // A key in the address, even the right one, opens nothing and leaves the address bar.
            for target in [format!("{PATH}?key={KEY}"), format!("{PATH}?key=wrong")] {
                let response = panel.respond(peer, &get(&target), now);
                assert_eq!((response.status, response.location.as_deref(), response.cookie), (303, Some(PATH), None), "{target}");
            }
            for target in [format!("/?key={KEY}"), format!("{PATH}/")] {
                assert_eq!(panel.respond(peer, &get(&target), now).status, 404, "{target}");
            }
            let posted = panel.respond(peer, &post(&format!("{PATH}?key={KEY}"), "action=ip-ban&player=10.0.0.2%7CGuest"), now);
            assert!(posted.status == 200 && String::from_utf8(posted.body).unwrap().contains("type=\"password\""));
        });
        assert!(actions.is_empty(), "nothing was done");
    }

    #[test]
    fn the_typed_key_leaves_a_cookie_that_opens_the_page_until_the_key_changes() {
        let mut held = String::new();
        served(|panel| {
            let (owner, now) = (ip("192.0.2.1"), Instant::now());
            let wrong = panel.respond(owner, &post(PATH, "key=not-the-key"), now);
            assert_eq!((wrong.status, wrong.cookie.as_deref()), (403, None));
            assert!(String::from_utf8(wrong.body).unwrap().contains("That is not the key."));
            let response = panel.respond(owner, &post(PATH, &format!("key=+{KEY}%0D%0A")), now);
            assert_eq!((response.status, response.location.as_deref()), (303, Some(PATH)));
            let sent = String::from_utf8(response.bytes()).unwrap();
            assert!(!sent.contains(KEY), "the cookie is not the key");
            let line = sent.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap();
            for attribute in ["; HttpOnly", "; SameSite=Lax", "; Path=/moderationpanel", "; Max-Age=34560000"] {
                assert!(line.contains(attribute), "{line}");
            }
            line.split(';').next().unwrap().clone_into(&mut held);
            let browser = HttpRequest { cookies: format!("theme=dark; {held}; other=1"), ..get(PATH) };
            let page = panel.respond(owner, &browser, now);
            assert_eq!(page.status, 200);
            let page = String::from_utf8(page.body).unwrap();
            assert!(page.contains("O&#39;Neil") && !page.contains(KEY) && !page.contains(held.split_once('=').unwrap().1));
        });
        served_with(Some(PanelKey::from_text("another-key-0123456789").unwrap()), |panel| {
            let response = panel.respond(ip("192.0.2.1"), &HttpRequest { cookies: held, ..get(PATH) }, Instant::now());
            assert_eq!(response.status, 403);
            assert!(response.cookie.unwrap().contains("Max-Age=0"), "the old cookie is taken back");
        });
    }

    #[test]
    fn ten_wrong_keys_shut_an_address_out_for_the_window() {
        served(|panel| {
            let (attacker, owner, now) = (ip("203.0.113.5"), ip("192.0.2.1"), Instant::now());
            for _ in 0..MAX_FAILURES * 2 {
                assert_eq!(panel.respond(attacker, &get(PATH), now).status, 200, "the form alone counts as no wrong key");
            }
            // Typed keys and made-up cookies count alike.
            for guess in 0..MAX_FAILURES {
                let request = if guess % 2 == 0 {
                    post(PATH, &format!("key=guess-{guess:016}"))
                } else {
                    HttpRequest { cookies: format!("{COOKIE}={guess:064x}"), ..get(PATH) }
                };
                assert_eq!(panel.respond(attacker, &request, now).status, 403);
            }
            let right = post(PATH, &format!("key={KEY}"));
            assert_eq!(panel.respond(attacker, &right, now).status, 429, "not even the key opens it now");
            assert_eq!(panel.respond(attacker, &signed_in(get(PATH)), now).status, 429);
            assert_eq!(panel.respond(owner, &right, now).status, 303, "another address is not shut out");
            assert_eq!(panel.respond(attacker, &right, now + FAILURE_WINDOW).status, 303, "the window ends");
        });
    }

    #[test]
    fn the_page_lists_players_and_bans_without_their_addresses_and_escapes_what_players_sent() {
        served(|panel| {
            let response = panel.respond(ip("192.0.2.1"), &signed_in(get(PATH)), Instant::now());
            assert_eq!(response.status, 200);
            let page = String::from_utf8(response.body.clone()).unwrap();
            assert!(page.contains(&format!("value=\"{}|O&#39;Neil\"", panel.reference(ip("10.0.0.2")))), "{page}");
            assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !page.contains("<script"));
            assert!(page.contains("<td>Skate 3</td><td>3 (host)</td>") && page.contains("1 min") && page.contains(">shadowbanned<"));
            assert!(page.contains(&format!("value=\"chat|{}|Spammer\"", panel.reference(ip("198.51.100.2")))));
            assert!(page.contains(&format!("value=\"matchmaking|{}|Lurker\"", panel.reference(ip("198.51.100.3")))) && page.contains(">Matchmaking shadowban<"));
            assert_eq!(page.matches("value=\"matchmaking-shadowban\"").count(), 2, "for the players and for the bans' players");
            assert!(page.contains(&format!("value=\"items|{}|Painter\"", panel.reference(ip("198.51.100.5")))) && page.contains(">Custom items shadowban<"));
            assert_eq!(page.matches("value=\"item-shadowban\"").count(), 2);
            assert!(page.contains(&format!("value=\"hwid|{}|Evader\"", panel.ban_reference(EVADER))) && page.contains(">HWID ban<"));
            assert_eq!(page.matches("value=\"hwid-ban\"").count(), 2);
            assert!(page.contains("<th>HWIDs</th>") && page.contains("<td>2</td>"), "how many hardware IDs the player's game sent");
            assert!(
                !page.contains("10.0.0.2") && !page.contains("198.51.100.2") && !page.contains("198.51.100.3") && !page.contains("198.51.100.4") && !page.contains("198.51.100.5"),
                "no address shows, not even in the source"
            );
            assert!(!page.contains(EVADER), "nor a hardware ban's id");
            assert!(page.contains(&format!("action=\"{PATH}\"")) && !page.contains(KEY));
            let sent = String::from_utf8(response.bytes()).unwrap();
            for header in ["Cache-Control: no-store", "Referrer-Policy: no-referrer", "Content-Security-Policy: default-src 'none'", "X-Frame-Options: DENY"] {
                assert!(sent.contains(header), "{header}");
            }
        });
    }

    #[test]
    fn a_posted_form_does_what_it_ticked_and_goes_back_to_the_page() {
        let actions = served(|panel| {
            let (owner, now) = (ip("192.0.2.1"), Instant::now());
            let (page, act) = (signed_in(get(PATH)), |form: &str| signed_in(post(PATH, form)));
            let (player, ban, lurker) = (panel.reference(ip("10.0.0.2")), panel.reference(ip("198.51.100.2")), panel.reference(ip("198.51.100.3")));
            let shown_after = |form: &str| {
                assert_eq!(panel.respond(owner, &act(form), now).status, 303);
                String::from_utf8(panel.respond(owner, &page, now).body).unwrap()
            };
            let early = shown_after(&format!("player={player}%7CO%27Neil&action=chat-shadowban"));
            assert!(early.contains("The page was out of date"), "a reference the page has not listed yet is refused");
            assert!(!String::from_utf8(panel.respond(owner, &page, now).body).unwrap().contains("out of date"), "the outcome shows once");
            let unlisted = panel.reference(ip("10.0.0.3"));
            let posted = panel.respond(owner, &act(&format!("player={player}%7CO%27Neil&player={unlisted}%7CBob&player=junk&action=chat-shadowban")), now);
            assert_eq!((posted.status, posted.location.as_deref()), (303, Some(PATH)));
            assert!(String::from_utf8(panel.respond(owner, &page, now).body).unwrap().contains("<p class=\"notice\">Done &amp; dusted.</p>"));
            shown_after(&format!("action=ip-ban&player={player}%7CO%27Neil"));
            shown_after(&format!("action=matchmaking-shadowban&player={player}%7CO%27Neil"));
            // A ban's player takes another ban, once however many of its bans were ticked.
            shown_after(&format!("action=matchmaking-shadowban&ban=chat%7C{ban}%7CSpammer&ban=ip%7C{ban}%7CSpammer"));
            shown_after(&format!("action=ip-ban&player={player}%7CO%27Neil&ban=matchmaking%7C{lurker}%7CLurker"));
            shown_after(&format!("action=lift&ban=chat%7C{ban}&ban=ip%7C{player}&ban=bogus"));
            shown_after(&format!("action=lift&ban=matchmaking%7C{lurker}%7CLurker"));
            let painter = panel.reference(ip("198.51.100.5"));
            shown_after(&format!("action=item-shadowban&player={player}%7CO%27Neil"));
            shown_after(&format!("action=lift&ban=items%7C{painter}%7CPainter"));
            let evader = panel.ban_reference(EVADER);
            shown_after(&format!("action=hwid-ban&player={player}%7CO%27Neil"));
            // A hardware ban's row gives the address its machine's game last came from.
            shown_after(&format!("action=ip-ban&ban=hwid%7C{evader}%7CEvader"));
            shown_after(&format!("action=lift&ban=hwid%7C{evader}%7CEvader&ban=hwid%7C{player}%7CO%27Neil"));
            assert!(shown_after("action=ip-ban").contains("Nothing was ticked."));
            assert_eq!(panel.respond(owner, &signed_in(request("DELETE", PATH, "")), now).status, 405);
        });
        assert_eq!(
            actions,
            [
                Action::ChatShadowban(vec![(ip("10.0.0.2"), "O'Neil".into())]),
                Action::IpBan(vec![(ip("10.0.0.2"), "O'Neil".into())]),
                Action::MatchmakingShadowban(vec![(ip("10.0.0.2"), "O'Neil".into())]),
                Action::MatchmakingShadowban(vec![(ip("198.51.100.2"), "Spammer".into())]),
                Action::IpBan(vec![(ip("10.0.0.2"), "O'Neil".into()), (ip("198.51.100.3"), "Lurker".into())]),
                Action::Lift { chat: vec![ip("198.51.100.2")], matchmaking: Vec::new(), items: Vec::new(), ip: vec![ip("10.0.0.2")], hardware: Vec::new() },
                Action::Lift { chat: Vec::new(), matchmaking: vec![ip("198.51.100.3")], items: Vec::new(), ip: Vec::new(), hardware: Vec::new() },
                Action::ItemShadowban(vec![(ip("10.0.0.2"), "O'Neil".into())]),
                Action::Lift { chat: Vec::new(), matchmaking: Vec::new(), items: vec![ip("198.51.100.5")], ip: Vec::new(), hardware: Vec::new() },
                Action::HwidBan(vec![(ip("10.0.0.2"), "O'Neil".into())]),
                Action::IpBan(vec![(ip("198.51.100.4"), "Evader".into())]),
                Action::Lift { chat: Vec::new(), matchmaking: Vec::new(), items: Vec::new(), ip: Vec::new(), hardware: vec![EVADER.into()] },
            ]
        );
    }

    #[test]
    fn a_request_is_read_whole_and_one_too_large_is_refused() {
        let deadline = Instant::now() + REQUEST_TIME;
        let read = |text: &[u8]| read_request(&mut &text[..], deadline);
        assert_eq!(
            read(b"POST /moderationpanel?key=k HTTP/1.1\r\nHost: x\r\ncookie: a=b; c=d\r\ncontent-length: 5\r\n\r\nab=cdEXTRA"),
            Ok(HttpRequest { method: "POST".into(), path: PATH.into(), query: "key=k".into(), cookies: "a=b; c=d".into(), body: b"ab=cd".to_vec() })
        );
        assert_eq!(read(b"GET / HTTP/1.1\r\n\r\n").map(|request| request.path), Ok("/".into()));
        assert_eq!(read(b"GET / HTTP/1.1\r\nHost: x\r\n"), Err(None), "closed before the headers ended");
        assert_eq!(read(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nshort"), Err(None), "closed before the body ended");
        assert_eq!(read(&[&b"GET / HTTP/1.1\r\nX: "[..], &[b'a'; MAX_HEAD], b"\r\n\r\n"].concat()), Err(Some(431)));
        assert_eq!(read(b"POST / HTTP/1.1\r\nContent-Length: 99999\r\n\r\n"), Err(Some(413)));
        assert_eq!(read(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"), Err(Some(400)));
        assert_eq!(read(b"GET /\r\n\r\n"), Err(Some(400)));
        assert_eq!(read(b"GET / HTTP/1.1\r\nno colon\r\n\r\n"), Err(Some(400)));
        assert_eq!(
            fields("key=a%2Bb+c&x&%zz=%4&&n=%C3%A9"),
            [("key".into(), "a+b c".into()), ("x".into(), String::new()), ("%zz".into(), "%4".into()), ("n".into(), "\u{e9}".into())]
        );
    }
}

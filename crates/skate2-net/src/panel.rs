//! The moderation panel (PC port addition): HTTP pages under `/moderationpanel` on the port
//! `server-config.json` names ([`crate::moderation`]). They show who is signed in and in which
//! session, the live chat, and what the server kept of the sign-ins, sessions and chat before
//! ([`crate::records`]); a ticked player, or the player of a ticked ban, can be banned any way
//! there is ([`BanKind`]), signed in or not, with a reason, and a ticked ban lifted. The pages
//! themselves are [`pages`].
//!
//! A browser without the panel's cookie gets a form that asks for the key in
//! `moderation-key.txt`, hidden as it is typed; the key opens the panel and leaves the cookie, so
//! the browser is asked once. The key stands in no address and on no page, for whoever watches the
//! screen. An address that sent [`MAX_FAILURES`] wrong keys is turned away for the rest of
//! [`FAILURE_WINDOW`], whatever key it sends.
//!
//! Every name, chat line, version and reason on a page is escaped, and a page runs no script but
//! the panel's own (a nonce, new for each page), loads nothing else and is never cached. It shows
//! no player's address and no hardware ID: its boxes send the server's number for the sign-in,
//! or a reference to the ban that only this panel can tell. Its forms carry a word drawn at each
//! start, so no page but the panel's own can have it act.
//!
//! The same port serves the public statistics at [`STATS_PATH`] ([`crate::stats`]) to anyone,
//! with or without a key file: no address, no private game, no matchmaking-shadowbanned player's
//! game, no one outside the games it lists.
//!
//! The panel serves on threads of its own and asks the server's loop for what it shows and does
//! ([`Request`]), so the loop never waits on a browser.

mod pages;

use crate::hardware::{DIGEST_BYTES, HardwareId};
use crate::moderation::{self, Ban, BanKind, PanelKey, REASON_CHARACTERS};
use crate::records::{Records, Shared};
use crate::stats::{self, Stats};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::{self, Read, Write as _};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The panel's path.
pub const PATH: &str = "/moderationpanel";
/// The cookie a signed-in browser holds ([`PanelKey::cookie`]), and how long it keeps it: the
/// longest browsers do.
const COOKIE: &str = "skate2_moderation";
const COOKIE_TIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);
/// The cookie that names the browser's time zone, in minutes ahead of UTC: the panel's script
/// sets it. shortcut: one offset for every time a page shows, so times from the other side of a
/// clock change are an hour off; send the zone's name once a time zone table is at hand.
const ZONE_COOKIE: &str = "skate2_zone";
/// The furthest a time zone is from UTC, in minutes.
const MAX_ZONE: i64 = 14 * 60;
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
const MAX_BODY: usize = 64 * 1024;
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

/// What the panel asks of the server's loop.
#[derive(Debug)]
pub enum Request {
    /// What the page shows.
    View(Sender<View>),
    /// An action: the answer is what came of it.
    Act(Action, Sender<Outcome>),
    /// The public statistics.
    Stats(Sender<Stats>),
}

/// An action of the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Ban { kind: BanKind, players: Vec<Target>, reason: String },
    Lift(Vec<BanId>),
    /// Puts lifted bans back.
    Restore(Vec<BanRow>),
}

/// What came of an action, for the page, and the action that takes it back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    pub undo: Option<Action>,
}

/// A player to ban: the name for the ban, the address last signed in from and the hardware IDs
/// known of the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub address: Option<IpAddr>,
    pub hardware: Vec<HardwareId>,
}

/// A ban: one on an address, or a hardware ban by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BanId {
    Address(BanKind, IpAddr),
    Hardware(String),
}

/// A ban in force.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BanRow {
    pub id: BanId,
    pub ban: Ban,
    /// The address it is on or, for a hardware ban, the one its machine's game last came from.
    pub address: Option<IpAddr>,
    /// A hardware ban's hardware IDs.
    pub digests: BTreeSet<[u8; DIGEST_BYTES]>,
}

impl BanRow {
    const fn kind(&self) -> BanKind {
        match self.id {
            BanId::Address(kind, _) => kind,
            BanId::Hardware(_) => BanKind::Hardware,
        }
    }
}

/// A signed-in player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Player {
    /// The id the server gave the sign-in.
    pub user: u64,
    pub name: String,
    pub address: IpAddr,
    /// The game version its hello named.
    pub version: String,
    /// A Skate 3 Community Edition game (its connect asked for the custom items extension), else
    /// a Skate 2 game: a Skate 3 client names Skate 2's version to join.
    pub skate3: bool,
    /// How long it has been connected.
    pub online: Duration,
    /// The hardware IDs its game signed in with.
    pub hardware: Vec<HardwareId>,
}

/// A game players are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub number: u32,
    /// Its challenge's type and key.
    pub place: (u8, u64),
    pub private: bool,
    pub tournament: bool,
    /// Past lobby skate: its challenge loads, runs or shows its results.
    pub in_progress: bool,
    pub max_players: u8,
    pub host: Option<u64>,
    /// Its members' ids, in join order.
    pub members: Vec<u64>,
}

/// Who is on, where, and the bans in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub players: Vec<Player>,
    pub games: Vec<Game>,
    pub bans: Vec<BanRow>,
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
    /// The last action's outcome, shown on the next page, and its number if it can be undone.
    notice: Mutex<Option<(Instant, String, Option<u64>)>>,
    /// What takes the last action back, under its number.
    undo: Mutex<Option<(u64, Action)>>,
    /// How many pages and actions there have been.
    counted: AtomicU64,
    /// What the pages' references, nonces and form word are drawn from, new at each start, so
    /// that a reference tells nothing of its address.
    salt: [u8; 32],
    /// What the server keeps of its players ([`crate::records`]).
    records: Shared,
    log: Log,
}

/// Opens the panel at `address` and serves it on threads of its own; the server's loop answers
/// its requests from `requests`. Without a key only the statistics are served. The address it
/// listens at.
///
/// # Errors
/// The system's random source failed, or the port could not be opened.
pub fn start(address: SocketAddr, key: Option<PanelKey>, requests: Sender<Request>, records: Shared, log: Log) -> io::Result<SocketAddr> {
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
        undo: Mutex::default(),
        counted: AtomicU64::new(0),
        salt,
        records,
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
        let Some(key) = &self.key else { return Response::status(404) };
        let Some(view) = request.path.strip_prefix(PATH).and_then(pages::View::at) else { return Response::status(404) };
        let query = fields(&request.query);
        match request.method.as_str() {
            // An address that still carries a key, as the panel's once did, leaves the address bar.
            "GET" if query.iter().any(|(name, _)| name == "key") || view == pages::View::Online && !query.is_empty() => Response::see_other(PATH),
            "GET" => match self.admit(peer, key, request, now) {
                Ok(()) => self.page(view, query, zone(&request.cookies), now),
                Err(refused) => refused,
            },
            "POST" if view == pages::View::Online => {
                let form = fields(&String::from_utf8_lossy(&request.body));
                if let Some((_, typed)) = form.iter().find(|(name, _)| name == "key") {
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
        let Some(stats) = self.ask(Request::Stats) else { return Response::status(503) };
        let body = stats::json(&stats).into_bytes();
        *kept = Some((now, body.clone()));
        Response::json(body)
    }

    /// Lets a browser that holds the panel's cookie in; the form that asks for the key for any
    /// other. A wrong cookie counts as a wrong key and is taken back, so that a browser left with
    /// one from an earlier key counts once.
    fn admit(&self, peer: IpAddr, key: &PanelKey, request: &HttpRequest, now: Instant) -> Result<(), Response> {
        match self.check(peer, cookie(&request.cookies, COOKIE).map(|held| key.matches_cookie(held)), now) {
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

    /// Asks the server's loop, which answers what `request` makes of the reply's sender.
    fn ask<T>(&self, request: impl FnOnce(Sender<T>) -> Request) -> Option<T> {
        let (reply, answer) = mpsc::channel();
        self.requests.send(request(reply)).ok()?;
        answer.recv_timeout(ANSWER_TIME).ok()
    }

    fn records(&self) -> MutexGuard<'_, Records> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn page(&self, at: pages::View, query: Vec<(String, String)>, zone: i64, now: Instant) -> Response {
        // The new chat lines come from the records alone: the loop is not asked every few seconds.
        let new_lines = at == pages::View::NewLines;
        let Some(view) = (if new_lines { Some(View::default()) } else { self.ask(Request::View) }) else { return Response::status(503) };
        let notice = if new_lines { None } else { self.notice.lock().unwrap_or_else(PoisonError::into_inner).take() };
        let notice = notice.filter(|(at, ..)| now.saturating_duration_since(*at) < NOTICE_TIME).map(|(_, text, undo)| (text, undo));
        let nonce = self.salted(&format!("nonce {}", self.counted.fetch_add(1, Ordering::Relaxed)));
        let (records, reference) = (self.records(), |id: &BanId| self.reference(id));
        let page = pages::Page::new(at, &view, &records, query, zone * 60, notice, self.salted(FORM_WORD), &reference);
        if new_lines {
            return Response { body: page.new_lines().into_bytes(), ..Response::status(200) };
        }
        Response { nonce: Some(nonce.clone()), ..Response::html(page.html(&nonce)) }
    }

    /// The pages' reference to a ban: the same on each, and no way back to its address without
    /// the panel's salt.
    fn reference(&self, id: &BanId) -> String {
        self.salted(&match id {
            BanId::Address(kind, address) => format!("{} on {address}", kind.name()),
            BanId::Hardware(id) => format!("hardware ban {id}"),
        })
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

    /// Does what the form asks and sends the browser back to the page it came from, where the
    /// outcome shows once: reloading that page does nothing again.
    fn act(&self, form: &[(String, String)], now: Instant) -> Response {
        let value = |name: &str| form.iter().find(|(field, _)| field == name).map_or("", |(_, value)| value.as_str());
        let ours = value("word") == self.salted(FORM_WORD);
        if ours && value("action") == "out" {
            return Response::see_other(PATH).with_cookie("", Duration::ZERO);
        }
        let asked = if ours { self.asked(form) } else { Err(OUT_OF_DATE) };
        let outcome = match asked {
            Err(told) => Outcome { text: told.to_owned(), undo: None },
            Ok(action) => self.ask(|reply| Request::Act(action, reply)).unwrap_or_else(|| Outcome {
                text: "The server did not answer in time: refresh to see what it did.".into(),
                undo: None,
            }),
        };
        // An undo is not undone in turn.
        let undo = outcome.undo.filter(|_| value("action") != "undo").map(|action| (self.counted.fetch_add(1, Ordering::Relaxed), action));
        *self.notice.lock().unwrap_or_else(PoisonError::into_inner) = Some((now, outcome.text, undo.as_ref().map(|(number, _)| *number)));
        *self.undo.lock().unwrap_or_else(PoisonError::into_inner) = undo;
        Response::see_other(back(value("back")))
    }

    /// The action a form asks: its `action` with the players (`player`, a sign-in's id, or `pc`, a
    /// machine's number) and bans (`ban`, a reference) it ticked, or the one ban `lift` names. A
    /// ban takes the ticked players and the players of the ticked bans, each once. The outcome for
    /// the page instead when it ticked none the panel still knows.
    fn asked(&self, form: &[(String, String)]) -> Result<Action, &'static str> {
        let values = |name: &'static str| form.iter().filter(move |(field, _)| field == name).map(|(_, value)| value.as_str()).take(MAX_TARGETS);
        let asked = values("action").next().unwrap_or_default();
        if asked == "undo" {
            let mut undo = self.undo.lock().unwrap_or_else(PoisonError::into_inner);
            let ours = values("undo").next().is_some_and(|number| undo.as_ref().is_some_and(|(kept, _)| kept.to_string() == number));
            return undo.take_if(|_| ours).map(|(_, action)| action).ok_or("Something else was done since: that can no longer be undone.");
        }
        let view = self.ask(Request::View).ok_or("The server did not answer in time: nothing was done.")?;
        let ban = |reference: &str| view.bans.iter().find(|ban| self.reference(&ban.id) == reference);
        if let Some(reference) = values("lift").next() {
            return ban(reference).map(|ban| Action::Lift(vec![ban.id.clone()])).ok_or(OUT_OF_DATE);
        }
        let mut players: Vec<Target> = Vec::new();
        let mut lifted: Vec<BanId> = Vec::new();
        {
            let records = self.records();
            let user = |user: u64| {
                let on = view.players.iter().find(|player| player.user == user);
                on.map(|player| Target { name: player.name.clone(), address: Some(player.address), hardware: player.hardware.clone() }).or_else(|| {
                    let login = records.login(user)?;
                    let hardware = records.pcs.get(&login.pc).map(|pc| pc.hardware.clone()).unwrap_or_default();
                    Some(Target { name: login.name.clone(), address: Some(login.address), hardware })
                })
            };
            let ticked = values("player").filter_map(|id| user(id.parse().ok()?));
            let pcs = values("pc").filter_map(|number| {
                let number = number.parse().ok()?;
                records.logins_of(number).next().and_then(|login| user(login.user)).or_else(|| {
                    let pc = records.pcs.get(&number)?;
                    Some(Target { name: pc.names.first()?.clone(), address: None, hardware: pc.hardware.clone() })
                })
            });
            let banned = values("ban").filter_map(ban).map(|ban| {
                let hardware = pages::pc_of(&records, ban).and_then(|pc| records.pcs.get(&pc)).map(|pc| pc.hardware.clone()).unwrap_or_default();
                Target { name: ban.ban.name.clone(), address: ban.address, hardware }
            });
            for target in ticked.chain(pcs).chain(banned) {
                if !players.iter().any(|known| known.name == target.name && known.address == target.address) {
                    players.push(target);
                }
            }
            lifted.extend(values("ban").filter_map(ban).map(|ban| ban.id.clone()));
        }
        let ticked = ["player", "pc", "ban"].into_iter().any(|name| values(name).next().is_some());
        let none = if ticked { OUT_OF_DATE } else { "Nothing was ticked." };
        if asked == "lift" {
            return if lifted.is_empty() { Err(none) } else { Ok(Action::Lift(lifted)) };
        }
        let kind = BanKind::ALL.into_iter().find(|&kind| pages::code(kind) == asked).ok_or("Nothing was asked.")?;
        let reason: String = values("reason").next().unwrap_or_default().trim().chars().filter(|character| !character.is_control()).take(REASON_CHARACTERS).collect();
        if players.is_empty() { Err(none) } else { Ok(Action::Ban { kind, players, reason }) }
    }
}

/// What a form's word is drawn from ([`Panel::salted`]).
const FORM_WORD: &str = "form";
/// The outcome of a form from before the server's start, or that ticked what is gone.
const OUT_OF_DATE: &str = "The page was out of date: tick again.";

/// The page a form goes back to: one of the panel's, as [`pages::Page`] writes its address.
fn back(asked: &str) -> &str {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/?&=%._~-".contains(&byte);
    let ours = asked.strip_prefix(PATH).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if ours && asked.bytes().all(plain) { asked } else { PATH }
}

fn cookie<'a>(cookies: &'a str, name: &str) -> Option<&'a str> {
    cookies.split(';').filter_map(|cookie| cookie.trim().split_once('=')).find(|(held, _)| *held == name).map(|(_, value)| value)
}

/// The browser's time zone, in minutes ahead of UTC.
fn zone(cookies: &str) -> i64 {
    cookie(cookies, ZONE_COOKIE).and_then(|minutes| minutes.parse::<i64>().ok()).unwrap_or(0).clamp(-MAX_ZONE, MAX_ZONE)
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
/// the nonce of the script it runs, and whether any page may read it (the public statistics).
#[derive(Debug)]
struct Response {
    status: u16,
    content_type: &'static str,
    location: Option<String>,
    cookie: Option<String>,
    body: Vec<u8>,
    nonce: Option<String>,
    public: bool,
}

impl Response {
    fn status(status: u16) -> Self {
        Self { status, content_type: "text/plain; charset=utf-8", location: None, cookie: None, body: reason(status).as_bytes().to_vec(), nonce: None, public: false }
    }

    fn html(page: String) -> Self {
        Self { status: 200, content_type: "text/html; charset=utf-8", location: None, cookie: None, body: page.into_bytes(), nonce: None, public: false }
    }

    fn json(body: Vec<u8>) -> Self {
        Self { status: 200, content_type: "application/json; charset=utf-8", location: None, cookie: None, body, nonce: None, public: true }
    }

    fn see_other(location: &str) -> Self {
        Self { status: 303, content_type: "text/plain; charset=utf-8", location: Some(location.to_owned()), cookie: None, body: Vec::new(), nonce: None, public: false }
    }

    /// The form that asks for the key, `notice` above it.
    fn sign_in(status: u16, notice: Option<&str>) -> Self {
        Self { status, ..Self::html(pages::sign_in(notice)) }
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
    /// but its own styles and the script its nonce names, which reaches this server alone; the
    /// public statistics readable from any page's script.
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
        let script = self.nonce.as_ref().map(|nonce| format!("script-src 'nonce-{nonce}'; connect-src 'self'; ")).unwrap_or_default();
        let _ = write!(
            head,
            "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; {script}form-action 'self'; frame-ancestors 'none'; base-uri 'none'\r\n",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::kind;
    use crate::protocol::{challenge, leave};
    use crate::records::{Event, Fate, unix_now};

    /// What a stranger may put in any text a page shows.
    const NASTY: &str = "<script>alert(1)</script>\"'><img src=x>&amp;";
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

    fn hardware(serial: &str) -> Vec<HardwareId> {
        vec![HardwareId::of(kind::BOARD_SERIAL, &format!("{serial}-PF2ABC12")), HardwareId::of(kind::MACHINE_ID, &format!("{serial}-0123456789abcdef"))]
    }

    /// The player signed in and the one hardware-banned, each of whom said something in session 3.
    fn records() -> Records {
        let (mut records, now) = (Records::default(), unix_now());
        let sign_in = |user, name: &str, address, hardware| Event::SignIn {
            user,
            name: name.into(),
            version: NASTY.into(),
            skate3: true,
            address: ip(address),
            pc: 0,
            hardware,
            refused: false,
        };
        let chat = |user, text: &str, fate| Event::Chat { game: 3, user, text: text.into(), fate };
        for event in [
            sign_in(1, "O'Neil", "10.0.0.2", hardware("ONEIL")),
            sign_in(2, NASTY, "198.51.100.4", hardware("EVADER")),
            Event::Place { game: 3, challenge_type: challenge::ONLINE_FREE_SKATE, challenge_key: 326_571_255_016_410_850, private: true },
            Event::Join { game: 3, user: 1 },
            Event::Join { game: 3, user: 2 },
            chat(1, "hello there", Fate::Sent),
            chat(2, NASTY, Fate::Held),
            Event::Leave { game: 3, user: 2, reason: leave::QUIT },
            Event::SignOut { user: 2, reason: leave::QUIT },
        ] {
            assert_eq!(records.record(now, event), None);
        }
        records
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
            undo: Mutex::default(),
            counted: AtomicU64::new(0),
            salt: [7; 32],
            records: Arc::new(Mutex::new(records())),
            log: Arc::new(|_: &str| {}),
        };
        let ban = |id: BanId, address: &str, name: &str, reason: &str| BanRow {
            ban: Ban { name: name.into(), at: Some(unix_now()), reason: reason.into() },
            digests: if matches!(id, BanId::Hardware(_)) { hardware("EVADER").iter().map(|id| id.digest).collect() } else { BTreeSet::new() },
            id,
            address: Some(ip(address)),
        };
        let listed = |kind, address: &str, name, reason| ban(BanId::Address(kind, ip(address)), address, name, reason);
        let view = View {
            players: vec![Player {
                user: 1,
                name: "O'Neil".into(),
                address: ip("10.0.0.2"),
                version: NASTY.into(),
                skate3: true,
                online: Duration::from_secs(75),
                hardware: hardware("ONEIL"),
            }],
            games: vec![Game {
                number: 3,
                place: (challenge::ONLINE_FREE_SKATE, 326_571_255_016_410_850),
                private: true,
                tournament: false,
                in_progress: false,
                max_players: 8,
                host: Some(1),
                members: vec![1],
            }],
            bans: vec![
                listed(BanKind::Chat, "198.51.100.2", "Spammer", NASTY),
                listed(BanKind::Matchmaking, "198.51.100.3", "Lurker", ""),
                listed(BanKind::Chat, "10.0.0.2", "O'Neil", ""),
                ban(BanId::Hardware(EVADER.into()), "198.51.100.4", NASTY, ""),
            ],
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
                        let undo = Some(Action::Lift(vec![BanId::Hardware(EVADER.into())]));
                        let _ = reply.send(Outcome { text: "Done & dusted.".into(), undo });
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
            for target in [format!("{PATH}/chat?key={KEY}&session=1"), format!("{PATH}?a=b")] {
                assert_eq!(panel.respond(peer, &get(&target), now).location.as_deref(), Some(PATH), "{target}");
            }
            for target in ["/chat", "/chat/new?after=0", "/logins", "/bans", "/stats", "/search?q=a", "/player?id=1"] {
                let page = String::from_utf8(panel.respond(peer, &get(&format!("{PATH}{target}")), now).body).unwrap();
                assert!(page.contains("type=\"password\"") && !page.contains("hello there") && !page.contains("O&#39;Neil"), "{target}");
            }
            for target in [format!("/?key={KEY}"), format!("{PATH}/"), format!("{PATH}/new"), format!("{PATH}chat")] {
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

    const VIEWS: [&str; 12] = [
        "",
        "/chat",
        "/chat?session=3",
        "/logins",
        "/logins?show=on&find=neil",
        "/bans",
        "/stats",
        "/stats?months=0",
        "/search?q=script",
        "/search?in=chat&session=3",
        "/player?id=1",
        "/player?id=2",
    ];

    fn shown(panel: &Panel, target: &str) -> String {
        let response = panel.respond(ip("192.0.2.1"), &signed_in(get(&format!("{PATH}{target}"))), Instant::now());
        assert_eq!(response.status, 200, "{target}");
        String::from_utf8(response.body).unwrap()
    }

    #[test]
    fn no_page_runs_what_players_wrote_or_shows_an_address() {
        let hidden = ["10.0.0.2", "198.51.100", EVADER, KEY, &crate::hardware::hex(&hardware("ONEIL")[0].digest), &crate::hardware::hex(&hardware("EVADER")[0].digest)].map(str::to_owned);
        served(|panel| {
            for target in VIEWS {
                let page = shown(panel, target);
                assert_eq!((page.matches("<script").count(), page.matches("<img").count()), (1, 0), "{target}: the panel's own script alone");
                assert!(!page.contains("alert(1)</script>") && !page.contains("&amp;amp;amp;"), "{target}");
                for hidden in &hidden {
                    assert!(!page.contains(hidden.as_str()), "{target} shows {hidden}");
                }
            }
            let lines = shown(panel, "/chat/new?after=0&session=&find=");
            assert!(lines.starts_with("2\n<tr>") && lines.contains("hello there") && lines.contains("&lt;script&gt;") && !lines.contains("<script"), "{lines}");
            // What was searched for comes back into the page, and into its links and forms.
            let sought = format!("/search?q={}&in={}&from=%22%3E%3Cimg%3E&session=%22%3E%3Cimg%3E", "%22%3E%3Cimg%3E%0D%0AX%3A+1", "%22%3E%3Cimg%3E");
            for target in [sought.as_str(), "/logins?find=%22%3E%3Cimg%3E&day=%3Cimg%3E&show=%22%3E%3Cimg", "/chat?find=%22%3E%3Cimg%3E", "/bans?kind=%22%3E%3Cimg%3E&find=%3Cimg%3E", "/player?id=%3Cimg%3E", "/stats?months=%3Cimg%3E"] {
                assert!(!shown(panel, target).contains("<img"), "{target}");
            }
        });
    }

    #[test]
    fn a_page_is_sent_with_the_one_script_it_may_run_and_nothing_is_kept_of_it() {
        served(|panel| {
            let sent = |target: &str| String::from_utf8(panel.respond(ip("192.0.2.1"), &signed_in(get(target)), Instant::now()).bytes()).unwrap();
            let nonce = |sent: &str| sent.split_once("script-src 'nonce-").unwrap().1.split('\'').next().unwrap().to_owned();
            let (one, other) = (sent(PATH), sent(PATH));
            assert_ne!(nonce(&one), nonce(&other), "each page has a nonce of its own");
            assert!(one.contains(&format!("<script nonce=\"{}\">", nonce(&one))));
            for header in ["Cache-Control: no-store", "Referrer-Policy: no-referrer", "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-", "X-Frame-Options: DENY"] {
                assert!(one.contains(header), "{header}");
            }
            let form = String::from_utf8(panel.respond(ip("192.0.2.1"), &get(PATH), Instant::now()).bytes()).unwrap();
            assert!(!form.contains("script"), "the form that asks for the key runs none");
        });
    }

    #[test]
    fn the_pages_show_who_is_on_where_and_what_was_kept() {
        served(|panel| {
            let has = |target: &str, texts: &[&str]| {
                let page = shown(panel, target);
                for text in texts {
                    assert!(page.contains(text), "{target} lacks {text}: {page}");
                }
            };
            has("", &["Session 3: Freeskate, The Rez: Midtown", "<span>Private</span><span>1 of 8</span>", "O&#39;Neil</a> <span class=\"tag\">host</span>", "1 min", "Chat shadowban</span></td>", "name=\"player\" value=\"1\""]);
            has("/chat", &["hello there", "(Not sent: listed word)", "data-next=\"2\"", "<optgroup label=\"Now\"><option value=\"3\">3: Freeskate, The Rez: Midtown"]);
            has("/logins", &["Online now", ">Quit<", "2 sign-ins"]);
            has("/logins?find=neil", &["1 sign-in<"]);
            has("/bans", &["All kinds (4)", "Chat shadowban (2)", "Spammer", ">Lurker<", "value=\"lift\""]);
            has("/search?q=hello", &["<h2>Chat <span class=\"dim\">1</span></h2>"]);
            has("/search?q=nothing+like+it", &["Nothing found."]);
            has("/player?id=1", &["<h1>O&#39;Neil</h1>", "in <a href=\"/moderationpanel/chat?session=3\">session 3</a>", "name=\"lift\"", "2 kept", "hello there"]);
            has("/player?id=9", &["No such player is kept."]);
            has("/stats", &["<b>1</b><span>Online now</span>", "<b>2</b><span>Ever</span>", "The Rez: Midtown", "hello", "Different players a day"]);
            assert_eq!(shown(panel, "/chat/new?after=2&session=&find="), "2\n", "nothing new");
            assert_eq!(shown(panel, "/chat/new?after=99999999999999999999&session=4&find="), "2\n");
        });
    }

    #[test]
    fn times_are_the_browser_s() {
        assert_eq!((zone("a=1; skate2_zone=60"), zone("skate2_zone=-99999"), zone("skate2_zone=x"), zone("")), (60, -MAX_ZONE, 0, 0));
        served(|panel| {
            let browser = |cookies: &str| {
                let request = signed_in(get(&format!("{PATH}/bans")));
                let request = HttpRequest { cookies: format!("{}; {cookies}", request.cookies), ..request };
                String::from_utf8(panel.respond(ip("192.0.2.1"), &request, Instant::now()).body).unwrap()
            };
            let clock = |page: &str| page.split_once("Today, ").unwrap().1[..5].to_owned();
            let (utc, ahead) = (clock(&browser("")), clock(&browser("skate2_zone=30")));
            let minutes = |clock: &str| clock[..2].parse::<u32>().unwrap() * 60 + clock[3..].parse::<u32>().unwrap();
            assert!([30, 31].contains(&((minutes(&ahead) + 1440 - minutes(&utc)) % 1440)), "{utc} {ahead}");
        });
    }

    #[test]
    fn a_posted_form_does_what_it_ticked_and_goes_back_to_its_page() {
        let oneil = || Target { name: "O'Neil".into(), address: Some(ip("10.0.0.2")), hardware: hardware("ONEIL") };
        let evader = || Target { name: NASTY.into(), address: Some(ip("198.51.100.4")), hardware: hardware("EVADER") };
        let lurker = || Target { name: "Lurker".into(), address: Some(ip("198.51.100.3")), hardware: Vec::new() };
        let lurking = || BanId::Address(BanKind::Matchmaking, ip("198.51.100.3"));
        let actions = served(|panel| {
            let (owner, now, word) = (ip("192.0.2.1"), Instant::now(), panel.salted(FORM_WORD));
            let act = |form: &str| panel.respond(owner, &signed_in(post(PATH, &format!("word={word}&{form}"))), now);
            let shown_after = |form: &str| {
                assert_eq!(act(form).status, 303);
                shown(panel, "")
            };
            // A signed-in player, one who is gone, a machine and the players of bans, each once.
            assert!(shown_after("player=1&player=1&player=2&pc=1&player=77&player=junk&action=ip&reason=+Because%0A+").contains("<span>Done &amp; dusted.</span>"));
            assert!(!shown(panel, "").contains("dusted"), "the outcome shows once");
            let (hwid, matchmaking) = (panel.reference(&BanId::Hardware(EVADER.into())), panel.reference(&lurking()));
            shown_after(&format!("ban={hwid}&ban={matchmaking}&action=chat&reason={}", "x".repeat(500)));
            shown_after(&format!("ban={hwid}&ban={matchmaking}&action=lift"));
            shown_after(&format!("pc=1&lift={matchmaking}"));
            // Undone by the button of the outcome alone, once.
            let page = shown_after("player=1&action=hwid");
            let number = page.split_once("name=\"undo\" value=\"").unwrap().1.split('"').next().unwrap().to_owned();
            assert!(!shown_after(&format!("action=undo&undo={number}")).contains("name=\"undo\""), "an undo is not undone");
            assert!(shown_after(&format!("action=undo&undo={number}")).contains("can no longer be undone"));
            for (form, told) in [("action=ip", "Nothing was ticked."), ("action=lift", "Nothing was ticked."), ("player=77&action=ip", "out of date"), ("ban=10.0.0.2&action=lift", "out of date"), ("player=1&action=x", "Nothing was asked.")] {
                assert!(shown_after(form).contains(told), "{form}");
            }
            // Back to the page the form was on, never to another site.
            for (from, to) in [("/logins?find=a%20b", "/logins?find=a%20b"), ("", ""), ("evil", ""), ("/x\r\nSet-Cookie: a=b", "")] {
                let encoded = format!("{PATH}{from}").bytes().map(|byte| format!("%{byte:02X}")).collect::<Vec<_>>().concat();
                let posted = act(&format!("action=ip&back={encoded}"));
                assert_eq!(posted.location, Some(format!("{PATH}{to}")), "{from}");
            }
            assert_eq!(act("action=ip&back=https%3A%2F%2Fexample.com%2Fmoderationpanel").location.as_deref(), Some(PATH));
            assert_eq!(panel.respond(owner, &signed_in(post(&format!("{PATH}/bans"), "")), now).status, 405);
            assert_eq!(panel.respond(owner, &signed_in(request("DELETE", PATH, "")), now).status, 405);
        });
        let ban = |kind, players, reason: &str| Action::Ban { kind, players, reason: reason.into() };
        assert_eq!(
            actions,
            [
                ban(BanKind::Ip, vec![oneil(), evader()], "Because"),
                ban(BanKind::Chat, vec![evader(), lurker()], &"x".repeat(REASON_CHARACTERS)),
                Action::Lift(vec![BanId::Hardware(EVADER.into()), lurking()]),
                Action::Lift(vec![lurking()]),
                ban(BanKind::Hardware, vec![oneil()], ""),
                Action::Lift(vec![BanId::Hardware(EVADER.into())]),
            ]
        );
    }

    /// The cookie comes with a form another site had the browser send; the panel's word does not.
    #[test]
    fn a_form_without_the_panel_s_word_does_nothing() {
        let actions = served(|panel| {
            let (owner, now) = (ip("192.0.2.1"), Instant::now());
            for form in ["player=1&action=ip", "word=&player=1&action=ip", "word=000000000000000000000000&player=1&action=ip", "action=out"] {
                let posted = panel.respond(owner, &signed_in(post(PATH, form)), now);
                assert_eq!((posted.status, posted.cookie), (303, None), "{form}");
                assert!(shown(panel, "").contains("out of date"), "{form}");
            }
            let word = panel.salted(FORM_WORD);
            assert!(shown(panel, "").contains(&word));
            let out = panel.respond(owner, &signed_in(post(PATH, &format!("word={word}&action=out"))), now);
            assert!(out.status == 303 && out.cookie.unwrap().contains("Max-Age=0"), "signed out");
            let stranger = panel.respond(owner, &post(PATH, &format!("word={word}&player=1&action=ip")), now);
            assert!(String::from_utf8(stranger.body).unwrap().contains("type=\"password\""), "nor the word without the cookie");
        });
        assert!(actions.is_empty(), "nothing was done");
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

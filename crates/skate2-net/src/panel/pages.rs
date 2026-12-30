//! The moderation panel's pages ([`super`]), written whole from what the server's loop answered
//! ([`super::View`]) and what it kept ([`Records`]). Names, chat lines, versions, reasons and what
//! was searched for come from strangers: each goes through [`escape`] on its way into a page.

use super::{BanId, BanRow, Game, PATH, Player};
use crate::moderation::{BanKind, REASON_CHARACTERS};
use crate::protocol::leave;
use crate::records::{DAY, Fate, Line, Login, Records, Session, Totals, civil, day_of, end, unix_now};
use crate::stats::{UNKNOWN, challenge_name, challenge_type_name};
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::net::IpAddr;

const STYLE: &str = include_str!("../../data/panel.css");
const SCRIPT: &str = include_str!("../../data/panel.js");
/// Rows a list shows at first, and how many more each time it is asked.
const ROWS: usize = 100;
/// Chat lines, alike.
const CHAT_ROWS: usize = 300;
/// The most rows any list shows.
const MAX_ROWS: usize = 5_000;
/// Rows of each kind a search for everything shows.
const FOUND: usize = 8;
/// The gap between two groups of a table's rows.
const GAP: &str = "<tbody class=\"gap\"><tr><td></td></tr></tbody>";

/// Which page a path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Online,
    Chat,
    /// The chat lines after a number, for the live chat: no page of its own.
    NewLines,
    Logins,
    Bans,
    Stats,
    Search,
    Player,
}

impl View {
    /// The page at `path`, past [`PATH`].
    pub fn at(path: &str) -> Option<Self> {
        [Self::Online, Self::Chat, Self::NewLines, Self::Logins, Self::Bans, Self::Stats, Self::Search, Self::Player].into_iter().find(|view| view.path() == path)
    }

    const fn path(self) -> &'static str {
        match self {
            Self::Online => "",
            Self::Chat => "/chat",
            Self::NewLines => "/chat/new",
            Self::Logins => "/logins",
            Self::Bans => "/bans",
            Self::Stats => "/stats",
            Self::Search => "/search",
            Self::Player => "/player",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::Chat | Self::NewLines => "Chat",
            Self::Logins => "Logins",
            Self::Bans => "Bans",
            Self::Stats => "Stats",
            Self::Search => "Search",
            Self::Player => "Player",
        }
    }
}

/// What a form and an address call a kind of ban.
pub const fn code(kind: BanKind) -> &'static str {
    match kind {
        BanKind::Chat => "chat",
        BanKind::Matchmaking => "matchmaking",
        BanKind::Items => "items",
        BanKind::Ip => "ip",
        BanKind::Hardware => "hwid",
    }
}

const fn label(kind: BanKind) -> &'static str {
    match kind {
        BanKind::Chat => "Chat shadowban",
        BanKind::Matchmaking => "Matchmaking shadowban",
        BanKind::Items => "Custom items shadowban",
        BanKind::Ip => "IP ban",
        BanKind::Hardware => "HWID ban",
    }
}

/// The machine a ban is on: a hardware ban's by its hardware IDs, another's by the latest sign-in
/// from its address under its name.
pub fn pc_of(records: &Records, ban: &BanRow) -> Option<u32> {
    if !ban.digests.is_empty() {
        return records.pc_with(ban.digests.iter().copied()).map(|(pc, _)| pc);
    }
    records.logins.iter().rev().find(|login| Some(login.address) == ban.address && login.name == ban.ban.name).map(|login| login.pc)
}

/// `text` for an HTML page, in its text or a quoted attribute.
pub fn escape(text: &str) -> String {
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

/// `text` for an address's query.
fn encode(text: &str) -> String {
    text.bytes().fold(String::with_capacity(text.len()), |mut encoded, byte| {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
        encoded
    })
}

/// A number with its thousands apart.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn count(count: usize, one: &str) -> String {
    format!("{} {one}{}", grouped(count as u64), if count == 1 { "" } else { "s" })
}

fn length(seconds: u64) -> String {
    let minutes = seconds / 60;
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h {:02} min", grouped(minutes / 60), minutes % 60) }
}

fn hours(seconds: u64) -> String {
    if seconds < 36_000 { format!("{}.{} h", seconds / 3600, seconds % 3600 / 360) } else { format!("{} h", grouped(seconds / 3600)) }
}

fn mode(challenge_type: u8) -> &'static str {
    challenge_type_name(challenge_type)
}

fn map(key: u64) -> &'static str {
    let name = challenge_name(key);
    if name == UNKNOWN { "Unknown place" } else { name }
}

/// A challenge by its type and place.
fn about((challenge_type, key): (u8, u64), tournament: bool) -> String {
    format!("{}{}, {}", escape(mode(challenge_type)), if tournament { " tournament" } else { "" }, escape(map(key)))
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];

fn month(day: u64) -> &'static str {
    MONTHS[usize::try_from(civil(day).1).unwrap_or(1) - 1]
}

/// A day as `29 Dec`.
fn short_date(day: u64) -> String {
    format!("{} {}", civil(day).2, &month(day)[..3])
}

/// A day as `Tuesday 29 December`.
fn long_date(day: u64) -> String {
    format!("{} {} {}", WEEKDAYS[usize::try_from(day % 7).unwrap_or(0)], civil(day).2, month(day))
}

/// How a sign-in ended.
const fn ended(reason: u8) -> &'static str {
    match reason {
        leave::QUIT => "Quit",
        leave::LOST_CONNECTION => "Lost connection",
        leave::KICKED_FOR_INACTIVITY | leave::KICKED_FOR_IDLE => "Idle",
        leave::KICKED_FOR_CHAT => "Dropped: chat",
        leave::KICKED_FOR_FLOOD => "Dropped: flood",
        leave::KICKED_FOR_ITEMS => "Dropped: items",
        end::STOPPED => "Server stopped",
        end::BANNED => "Banned",
        end::REFUSED => "Refused: HWID ban",
        _ => "Dropped",
    }
}

/// A list's options, the one whose value is `chosen` selected: values and names as they are.
fn options(list: impl IntoIterator<Item = (String, String)>, chosen: &str) -> String {
    list.into_iter().fold(String::new(), |mut text, (value, name)| {
        let _ = write!(text, "<option value=\"{}\"{}>{}</option>", escape(&value), if value == chosen { " selected" } else { "" }, escape(&name));
        text
    })
}

fn pairs<const N: usize>(list: [(&str, &str); N]) -> impl Iterator<Item = (String, String)> {
    list.into_iter().map(|(value, name)| (value.to_owned(), name.to_owned()))
}

fn none(text: &str) -> String {
    format!("<p class=\"none\">{text}</p>")
}

fn game(skate3: bool, version: &str) -> String {
    format!("<span class=\"tag\">Skate {}</span> <span class=\"dim\">{}</span>", if skate3 { 3 } else { 2 }, escape(version))
}

fn head(title: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n<title>{title}</title>\n<style>\n{STYLE}</style>\n</head>\n"
    )
}

/// The form that asks for the key, which shows as dots as it is typed.
pub fn sign_in(notice: Option<&str>) -> String {
    let notice = notice.map(|notice| format!("<p role=\"alert\">{}</p>\n", escape(notice))).unwrap_or_default();
    format!(
        "{}<body>\n<main class=\"signin\">\n<h1>Moderation</h1>\n<form method=\"post\" action=\"{PATH}\">\n\
         <input type=\"password\" name=\"key\" placeholder=\"Key\" aria-label=\"Key\" autocomplete=\"current-password\" required autofocus>\n\
         <button>Sign in</button>\n</form>\n{notice}</main>\n</body>\n</html>\n",
        head("Moderation")
    )
}

/// A page being written.
pub struct Page<'a> {
    at: View,
    view: &'a super::View,
    records: &'a Records,
    /// Its address's fields.
    query: Vec<(String, String)>,
    /// How far the browser's time is ahead of UTC, in seconds.
    zone: i64,
    /// The last action's outcome, and its number if it can be undone.
    notice: Option<(String, Option<u64>)>,
    /// A form of the page shows the outcome.
    told: Cell<bool>,
    /// What the panel knows its own forms by.
    word: String,
    reference: &'a dyn Fn(&BanId) -> String,
    now: u64,
}

impl<'a> Page<'a> {
    #[expect(clippy::too_many_arguments, reason = "what a page is made of")]
    pub fn new(
        at: View,
        view: &'a super::View,
        records: &'a Records,
        query: Vec<(String, String)>,
        zone: i64,
        notice: Option<(String, Option<u64>)>,
        word: String,
        reference: &'a dyn Fn(&BanId) -> String,
    ) -> Self {
        Self { at, view, records, query, zone, notice, told: Cell::new(false), word, reference, now: unix_now() }
    }

    /// The whole page, its script under `nonce`.
    pub fn html(&self, nonce: &str) -> String {
        let body = match self.at {
            View::Online => self.online(),
            View::Chat | View::NewLines => self.chat(),
            View::Logins => self.logins(),
            View::Bans => self.bans(),
            View::Stats => self.stats(),
            View::Search => self.search(),
            View::Player => self.player(),
        };
        // An outcome no form of the page shows gets one of its own.
        let told = if self.notice.is_some() && !self.told.get() { format!("<form method=\"post\" action=\"{PATH}\">{}{}</form>", self.hidden(), self.told()) } else { String::new() };
        let tabs = [(View::Online, self.view.players.len()), (View::Chat, 0), (View::Logins, 0), (View::Bans, self.view.bans.len()), (View::Stats, 0)];
        let tabs: String = tabs
            .into_iter()
            .map(|(view, count)| {
                let current = if view == self.at { " aria-current=\"page\"" } else { "" };
                let count = if matches!(view, View::Online | View::Bans) { format!(" <span>{count}</span>") } else { String::new() };
                format!("<a href=\"{PATH}{}\"{current}>{}{count}</a>", view.path(), view.title())
            })
            .collect::<Vec<_>>().concat();
        let look = "Search players, chat, logins, bans";
        format!(
            "{}<body data-zone=\"{}\"{}>\n<div id=\"app\">\n<header class=\"top\"><div class=\"wrap\"><b>Moderation</b><nav>{tabs}</nav>\
             <form role=\"search\" action=\"{PATH}/search\"><input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"{look}\" aria-label=\"{look}\"><button>Search</button></form>\
             <form method=\"post\" action=\"{PATH}\">{}<button class=\"text out\" name=\"action\" value=\"out\">Sign out</button></form></div></header>\n\
             <main class=\"wrap\">\n{body}{told}\n</main>\n</div>\n<script nonce=\"{nonce}\">\n{SCRIPT}</script>\n</body>\n</html>\n",
            head(&format!("{} - Moderation", self.at.title())),
            self.zone / 60,
            if self.at == View::Chat { " class=\"chat\"" } else { "" },
            escape(if self.at == View::Search { self.field("q") } else { "" }),
            self.hidden(),
        )
    }

    // ---- The page's address ----

    fn field(&self, name: &str) -> &str {
        self.query.iter().find(|(field, _)| field == name).map_or("", |(_, value)| value.trim())
    }

    /// The page's own address with `name` set to `value`, as an attribute holds it.
    fn with(&self, name: &str, value: &str) -> String {
        let kept = self.query.iter().filter(|(field, value)| field != name && !value.is_empty()).map(|(field, value)| (field.as_str(), value.as_str()));
        let mut address = format!("{PATH}{}", self.at.path());
        for (index, (field, value)) in kept.chain((!value.is_empty()).then_some((name, value))).enumerate() {
            let _ = write!(address, "{}{}={}", if index == 0 { '?' } else { '&' }, encode(field), encode(value));
        }
        escape(&address)
    }

    /// The day the address names, or the browser's today.
    fn day_field(&self, name: &str) -> Option<u64> {
        day_of(self.field(name))
    }

    /// How many rows the address asks for.
    fn shown(&self, first: usize) -> usize {
        self.field("shown").parse().unwrap_or(first).clamp(first, MAX_ROWS)
    }

    fn more(&self, shown: usize, step: usize, name: &str) -> String {
        if shown >= MAX_ROWS {
            return format!("<div class=\"more dim\">No more than {MAX_ROWS} are shown: pick a day or a name.</div>");
        }
        format!("<div class=\"more\"><a href=\"{}\">{name}</a></div>", self.with("shown", &(shown + step).to_string()))
    }

    /// Whether what was typed into `field` is in one of `texts`.
    fn finds<'t>(&self, field: &str, texts: impl IntoIterator<Item = &'t str>) -> bool {
        let find = self.field(field).to_lowercase();
        find.is_empty() || texts.into_iter().any(|text| text.to_lowercase().contains(&find))
    }

    // ---- Times, in the browser's zone ----

    const fn local(&self, at: u64) -> u64 {
        at.saturating_add_signed(self.zone)
    }

    /// When a local day begins.
    const fn midnight(&self, day: u64) -> u64 {
        (day * DAY).saturating_add_signed(-self.zone)
    }

    const fn day(&self, at: u64) -> u64 {
        self.local(at) / DAY
    }

    fn clock(&self, at: u64) -> String {
        let minutes = self.local(at) % DAY / 60;
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    }

    /// `Today, 21:40`, `28 Dec, 21:40` or, past a year, `28 Dec 2025, 21:40`.
    fn when(&self, at: u64) -> String {
        let (day, today) = (self.day(at), self.day(self.now));
        let date = match today.saturating_sub(day) {
            0 => "Today".to_owned(),
            1..300 => short_date(day),
            _ => format!("{} {}", short_date(day), civil(day).0),
        };
        format!("{date}, {}", self.clock(at))
    }

    fn day_name(&self, day: u64) -> String {
        match self.day(self.now).checked_sub(day) {
            Some(0) => format!("Today, {}", long_date(day)),
            Some(1) => format!("Yesterday, {}", long_date(day)),
            _ => long_date(day),
        }
    }

    /// From one time to another, without an end when there is none yet.
    fn span(&self, from: u64, to: Option<u64>) -> String {
        to.map_or_else(|| self.clock(from), |to| format!("{} to {}", self.clock(from), self.clock(to)))
    }

    // ---- People ----

    /// A name, with a link to the page of its machine.
    fn person(pc: Option<u32>, name: &str) -> String {
        pc.map_or_else(|| escape(name), |pc| format!("<a href=\"{PATH}/player?id={pc}\">{}</a>", escape(name)))
    }

    /// Who signed in under this id.
    fn user(&self, user: u64) -> String {
        self.records.login(user).map_or_else(|| "someone".to_owned(), |login| Self::person(Some(login.pc), &login.name))
    }

    /// A machine by the name last used on it.
    fn pc(&self, pc: u32) -> String {
        self.records.pcs.get(&pc).and_then(|known| known.names.first()).map_or_else(|| "someone".to_owned(), |name| Self::person(Some(pc), name))
    }

    /// The names used on a machine but `name`, the most `most` of them.
    fn others(&self, pc: u32, name: &str, most: usize) -> String {
        let names: Vec<String> = self.records.pcs.get(&pc).into_iter().flat_map(|pc| &pc.names).filter(|other| *other != name).map(|other| escape(other)).collect();
        let more = names.len().saturating_sub(most);
        format!("{}{}", names[..names.len() - more].join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
    }

    fn also(&self, pc: u32, name: &str, most: usize) -> String {
        let others = self.others(pc, name, most);
        if others.is_empty() { others } else { format!("<span class=\"also\">also</span> {others}") }
    }

    /// The bans that catch a game from one of these addresses with one of these hardware IDs.
    fn bans_on(&self, addresses: &BTreeSet<IpAddr>, hardware: &[crate::hardware::HardwareId]) -> Vec<&'a BanRow> {
        let on = |ban: &&BanRow| match &ban.id {
            BanId::Address(_, address) => addresses.contains(address),
            BanId::Hardware(_) => hardware.iter().any(|id| ban.digests.contains(&id.digest)),
        };
        self.view.bans.iter().filter(on).collect()
    }

    fn bans_on_pc(&self, pc: u32) -> Vec<&'a BanRow> {
        let addresses = self.records.logins_of(pc).map(|login| login.address).collect();
        self.bans_on(&addresses, self.records.pcs.get(&pc).map_or(&[], |pc| &pc.hardware))
    }

    fn marks(bans: &[&BanRow]) -> String {
        bans.iter().map(|ban| tag(ban.kind())).collect::<Vec<_>>().join(" ")
    }

    // ---- Forms ----

    /// What every form that acts carries: the panel's word, and the page to come back to. The
    /// disabled button is what Enter in the reason would press.
    fn hidden(&self) -> String {
        format!(
            "<button disabled hidden></button><input type=\"hidden\" name=\"word\" value=\"{}\"><input type=\"hidden\" name=\"back\" value=\"{}\">",
            self.word,
            self.with("", ""),
        )
    }

    fn told(&self) -> String {
        let Some((text, undo)) = self.notice.as_ref().filter(|_| !self.told.replace(true)) else { return String::new() };
        let undo = undo.map(|number| format!("<input type=\"hidden\" name=\"undo\" value=\"{number}\"><button class=\"text\" name=\"action\" value=\"undo\">Undo</button>")).unwrap_or_default();
        format!("<div class=\"act done\" role=\"status\"><span>{}</span>{undo}<button type=\"button\" class=\"text\" data-do=\"close\">Close</button></div>", escape(text))
    }

    /// The reason and a button for each kind of ban but those in `held`.
    fn ban_buttons(held: &[BanKind]) -> String {
        let mut text = format!("<input name=\"reason\" maxlength=\"{REASON_CHARACTERS}\" placeholder=\"Reason, kept with the ban\" aria-label=\"Reason, kept with the ban\">");
        for kind in BanKind::ALL.into_iter().filter(|kind| !held.contains(kind)) {
            let red = if matches!(kind, BanKind::Ip | BanKind::Hardware) { " class=\"red\"" } else { "" };
            let _ = write!(text, "<button name=\"action\" value=\"{}\"{red}>{}</button>", code(kind), label(kind));
        }
        text
    }

    /// A list whose ticked rows are acted on, the outcome of the last action under it.
    fn list(&self, body: &str, lift: bool) -> String {
        format!(
            "<form method=\"post\" action=\"{PATH}\" class=\"list\">{}{body}<div class=\"act ticked\" role=\"group\" aria-label=\"What to do with the ticked players\">\
             <div class=\"who\"><b></b> <span></span> &nbsp;<button type=\"button\" class=\"text\" data-do=\"untick\">Untick</button></div>{}{}</div>{}</form>",
            self.hidden(),
            if lift { "<button name=\"action\" value=\"lift\">Lift ban</button>" } else { "" },
            Self::ban_buttons(&[]),
            self.told(),
        )
    }

    // ---- Tables ----

    fn tick(field: &str, value: &str, name: &str, what: &str) -> String {
        let (name, what) = (escape(name), escape(what));
        format!("<td class=\"tick\"><label><input type=\"checkbox\" name=\"{field}\" value=\"{value}\" data-name=\"{name}\" aria-label=\"Tick {name}{what}\"></label></td>")
    }

    fn login_table(&self, logins: &[&Login], page: bool) -> String {
        let mut rows = String::new();
        let mut day = None;
        for login in logins {
            if day.replace(self.day(login.at)) != Some(self.day(login.at)) {
                let _ = write!(
                    rows,
                    "{}<tbody><tr class=\"group\"><td colspan=\"7\"><div><b>{}</b></div></td></tr>",
                    if rows.is_empty() { String::new() } else { format!("</tbody>{GAP}") },
                    self.day_name(self.day(login.at)),
                );
            }
            let refused = matches!(login.until, Some((_, end::REFUSED)));
            let _ = write!(
                rows,
                "<tr>{}<td class=\"name\">{}</td><td class=\"nw r\">{}</td><td class=\"nw l2\">{}</td><td class=\"nw r l2\">{}</td><td class=\"nw l2 g\">{}</td><td class=\"fill l3\">{}</td></tr>",
                Self::tick("player", &login.user.to_string(), &login.name, ""),
                Self::person(Some(login.pc), &login.name),
                self.span(login.at, login.until.filter(|_| !refused).map(|(at, _)| at)),
                Self::status(login),
                if refused { String::new() } else { self.stayed(login) },
                game(login.skate3, &login.version),
                self.also(login.pc, &login.name, 3),
            );
        }
        format!(
            "<table{}><thead><tr><th class=\"tick\"></th><th>Name</th><th>Time</th><th>Status</th><th>Stayed</th><th>Game</th><th>Other names on that PC</th></tr></thead>{rows}</tbody></table>",
            if page { " class=\"page\"" } else { "" },
        )
    }

    fn status(login: &Login) -> String {
        match login.until {
            None => "<span class=\"on\">Online now</span>".to_owned(),
            Some((_, end::REFUSED)) => format!("<span class=\"no\">{}</span>", ended(end::REFUSED)),
            Some((_, reason)) => ended(reason).to_owned(),
        }
    }

    fn stayed(&self, login: &Login) -> String {
        length(login.until.map_or(self.now, |(at, _)| at).saturating_sub(login.at))
    }

    fn ban_table(&self, bans: &[&BanRow], page: bool) -> String {
        let rows: String = bans
            .iter()
            .map(|row| {
                let name = &row.ban.name;
                format!(
                    "<tr>{}<td class=\"name\">{}</td><td class=\"nw r\">{}</td><td class=\"nw l2\">{}</td><td class=\"fill l3\">{}</td></tr>",
                    Self::tick("ban", &(self.reference)(&row.id), name, &format!(", {}", label(row.kind()))),
                    if name.is_empty() { "<span class=\"dim\">no name</span>".to_owned() } else { Self::person(pc_of(self.records, row), name) },
                    row.ban.at.map_or_else(|| "<span class=\"dim\">not kept</span>".to_owned(), |at| self.when(at)),
                    tag(row.kind()),
                    escape(&row.ban.reason),
                )
            })
            .collect::<Vec<_>>().concat();
        format!(
            "<table{}><thead><tr><th class=\"tick\"></th><th>Name</th><th>Since</th><th>Ban</th><th>Reason</th></tr></thead><tbody>{rows}</tbody></table>",
            if page { " class=\"page\"" } else { "" },
        )
    }

    /// The rows of chat lines: with each line's session, and its day, if asked.
    fn chat_rows<'l>(&self, lines: impl IntoIterator<Item = &'l Line>, session: bool, day: bool) -> String {
        lines.into_iter().fold(String::new(), |mut rows, line| {
            let name = self.records.login(line.user).map_or("someone", |login| login.name.as_str());
            let start: String = line.text.chars().take(40).collect();
            let place = self.records.sessions.get(&line.game).map(|session| about(session.place, session.tournament)).unwrap_or_default();
            let number = line.game;
            let session = if session { format!("<td class=\"nw s\"><a href=\"{PATH}/chat?session={number}\" title=\"{place}\" aria-label=\"Session {number}\">{number}</a></td>") } else { String::new() };
            let _ = write!(
                rows,
                "<tr>{}<td class=\"nw t\">{}</td>{session}<td class=\"name\">{}</td><td class=\"fill said\">{}</td></tr>",
                Self::tick("player", &line.user.to_string(), name, &format!(", who wrote: {start}")),
                if day { self.when(line.at) } else { self.clock(line.at) },
                self.user(line.user),
                said(line),
            );
            rows
        })
    }

    fn chat_table<'l>(&self, lines: impl IntoIterator<Item = &'l Line>, session: bool, day: bool) -> String {
        format!(
            "<table class=\"talk\"><thead><tr><th class=\"tick\"></th><th>Time</th>{}<th>Name</th><th>Line</th></tr></thead><tbody>{}</tbody></table>",
            if session { "<th>Session</th>" } else { "" },
            self.chat_rows(lines, session, day),
        )
    }

    fn people_table(&self, pcs: &[u32]) -> String {
        let mut logins: HashMap<u32, (usize, &Login)> = pcs.iter().filter_map(|&pc| Some((pc, (0, self.records.logins_of(pc).next()?)))).collect();
        for login in &self.records.logins {
            if let Some((count, _)) = logins.get_mut(&login.pc) {
                *count += 1;
            }
        }
        let rows: String = pcs
            .iter()
            .filter_map(|&pc| {
                let name = self.records.pcs.get(&pc)?.names.first()?;
                let (count, last) = logins.get(&pc).map_or((0, None), |&(count, login)| (count, Some(login)));
                let on = match last {
                    Some(login) if login.until.is_none() => "<span class=\"on\">Online now</span>".to_owned(),
                    Some(login) => self.when(login.at),
                    None => "<span class=\"dim\">older</span>".to_owned(),
                };
                Some(format!(
                    "<tr>{}<td class=\"name\">{}</td><td class=\"nw r\">{on}</td><td class=\"nw l2\">{count}<span class=\"also\"> sign-ins</span></td><td class=\"nw l3\">{}</td><td class=\"fill l3\">{}</td></tr>",
                    Self::tick("pc", &pc.to_string(), name, ""),
                    Self::person(Some(pc), name),
                    Self::marks(&self.bans_on_pc(pc)),
                    self.also(pc, name, 20),
                ))
            })
            .collect();
        format!(
            "<table><thead><tr><th class=\"tick\"></th><th>Name</th><th>Last on</th><th>Sign-ins</th><th>Bans in force</th><th>Other names on that PC</th></tr></thead><tbody>{rows}</tbody></table>"
        )
    }

    // ---- Pages ----

    fn online(&self) -> String {
        let players = &self.view.players;
        if players.is_empty() {
            return none("No one is signed in.");
        }
        let row = |player: &Player, host: bool| {
            format!(
                "<tr>{}<td class=\"name\">{}{}</td><td class=\"nw r\">{}</td><td class=\"nw l2\">{}</td><td class=\"fill l3\">{}</td></tr>",
                Self::tick("player", &player.user.to_string(), &player.name, ""),
                Self::person(self.records.login(player.user).map(|login| login.pc), &player.name),
                if host { " <span class=\"tag\">host</span>" } else { "" },
                length(player.online.as_secs()),
                game(player.skate3, &player.version),
                Self::marks(&self.bans_on(&BTreeSet::from([player.address]), &player.hardware)),
            )
        };
        let group = |game: &Game| {
            let members = game.members.iter().filter_map(|member| players.iter().find(|player| player.user == *member));
            let age = self.records.sessions.get(&game.number).map(|session| format!("<span>{}</span>", length(self.now.saturating_sub(session.at)))).unwrap_or_default();
            format!(
                "<tbody><tr class=\"group\"><td colspan=\"5\"><div><b class=\"what\">Session {}: {}</b><span>{}</span><span>{} of {}</span>{age}<span>{}</span>\
                 <a class=\"go\" href=\"{PATH}/chat?session={}\">Chat</a></div></td></tr>{}</tbody>",
                game.number,
                about(game.place, game.tournament),
                if game.private { "Private" } else { "Public" },
                game.members.len(),
                game.max_players,
                if game.in_progress { "In a game" } else { "Skating" },
                game.number,
                members.map(|player| row(player, game.host == Some(player.user))).collect::<String>(),
            )
        };
        let mut groups: Vec<String> = self.view.games.iter().map(group).collect();
        let inside: BTreeSet<u64> = self.view.games.iter().flat_map(|game| &game.members).copied().collect();
        let loose: Vec<String> = players.iter().filter(|player| !inside.contains(&player.user)).map(|player| row(player, false)).collect();
        if !loose.is_empty() {
            groups.push(format!(
                "<tbody><tr class=\"group\"><td colspan=\"5\"><div><b>In no session</b><span>{}</span></div></td></tr>{}</tbody>",
                count(loose.len(), "player"),
                loose.concat(),
            ));
        }
        let table = format!(
            "<table class=\"page\"><thead><tr><th class=\"tick\"></th><th>Name</th><th>Online for</th><th>Game</th><th>Bans in force</th></tr></thead>{}</table>",
            groups.join(GAP)
        );
        self.list(&table, false)
    }

    fn logins(&self) -> String {
        let day = self.day_field("day");
        let show = self.field("show");
        let mut days: Vec<u64> = self.records.logins.iter().rev().map(|login| self.day(login.at)).collect();
        days.dedup();
        let names = |login: &'a Login| self.records.pcs.get(&login.pc).into_iter().flat_map(|pc| &pc.names).chain([&login.name]).map(String::as_str);
        let found: Vec<&Login> = self
            .records
            .logins
            .iter()
            .rev()
            .filter(|login| day.is_none_or(|day| self.day(login.at) == day))
            .filter(|login| match show {
                "on" => login.until.is_none(),
                "refused" => matches!(login.until, Some((_, end::REFUSED))),
                _ => true,
            })
            .filter(|login| self.finds("find", names(login)))
            .collect();
        let shown = self.shown(ROWS);
        let filters = format!(
            "<form class=\"filters\"><label>Day <select name=\"day\">{}</select></label><label>Show <select name=\"show\">{}</select></label>\
             <label class=\"wide\">Name <input type=\"search\" name=\"find\" value=\"{}\"></label><span class=\"dim end\">{}</span></form>",
            options(pairs([("", "All days")]).chain(days.into_iter().map(|day| (crate::records::date(day), self.day_name(day)))), &day.map(crate::records::date).unwrap_or_default()),
            options(pairs([("", "All sign-ins"), ("on", "Online now"), ("refused", "Refused")]), show),
            escape(self.field("find")),
            count(found.len(), "sign-in"),
        );
        if found.is_empty() {
            return filters + &none(if self.records.logins.is_empty() { "No one has signed in yet." } else { "No sign-in matches." });
        }
        let more = if found.len() > shown { self.more(shown, ROWS, &format!("Show {ROWS} more")) } else { String::new() };
        filters + &self.list(&(self.login_table(&found[..found.len().min(shown)], true) + &more), false)
    }

    /// The bans, the latest first.
    fn latest_bans(&self) -> Vec<&'a BanRow> {
        let mut bans: Vec<&BanRow> = self.view.bans.iter().collect();
        bans.sort_by_key(|row| Reverse(row.ban.at));
        bans
    }

    fn bans(&self) -> String {
        let all = &self.view.bans;
        let chosen = self.field("kind");
        let names = |row: &'a BanRow| pc_of(self.records, row).and_then(|pc| self.records.pcs.get(&pc)).into_iter().flat_map(|pc| &pc.names).map(String::as_str);
        let found: Vec<&BanRow> = self
            .latest_bans()
            .into_iter()
            .filter(|row| chosen.is_empty() || code(row.kind()) == chosen)
            .filter(|row| self.finds("find", [row.ban.name.as_str(), row.ban.reason.as_str()].into_iter().chain(names(row))))
            .take(MAX_ROWS)
            .collect();
        let kinds = BanKind::ALL.into_iter().map(|kind| (code(kind).to_owned(), format!("{} ({})", label(kind), all.iter().filter(|row| row.kind() == kind).count())));
        let filters = format!(
            "<form class=\"filters\"><label>Ban <select name=\"kind\">{}</select></label><label class=\"wide\">Name or reason <input type=\"search\" name=\"find\" value=\"{}\"></label></form>",
            options([(String::new(), format!("All kinds ({})", all.len()))].into_iter().chain(kinds), chosen),
            escape(self.field("find")),
        );
        if found.is_empty() {
            return filters + &none(if all.is_empty() { "No one is banned." } else { "No ban matches." });
        }
        filters + &self.list(&self.ban_table(&found, true), true)
    }

    /// The session the address names.
    fn session_field(&self) -> Option<(u32, Option<&'a Session>)> {
        let number = self.field("session").parse().ok()?;
        Some((number, self.records.sessions.get(&number)))
    }

    /// Whether the chat page the address names shows this line: one of its session or else of its
    /// day, which holds what was typed.
    fn shows(&self, line: &Line, session: Option<u32>, day: u64) -> bool {
        session.map_or_else(|| self.day(line.at) == day, |session| line.game == session)
            && self.finds("find", [line.text.as_str(), self.records.login(line.user).map_or("", |login| login.name.as_str())])
    }

    fn chat(&self) -> String {
        let today = self.day(self.now);
        let named = self.session_field();
        let (number, session) = (named.map(|(number, _)| number), named.and_then(|(_, session)| session));
        let day = self.day_field("day").or_else(|| session.map(|session| self.day(session.at))).unwrap_or(today);
        let live = session.map_or(number.is_none() && day == today, |session| session.until.is_none());
        let mut days: Vec<u64> = [today].into_iter().chain(self.records.chat.iter().rev().map(|line| self.day(line.at))).chain([day]).collect();
        days.sort_unstable_by_key(|&day| Reverse(day));
        days.dedup();
        let on_day = self.records.sessions.iter().rev().filter(|(_, session)| self.day(session.at) <= day && day <= self.day(session.until.unwrap_or(self.now)));
        let (open, over): (Vec<_>, Vec<_>) = on_day.partition(|(_, session)| session.until.is_none());
        let chosen = number.map(|number| number.to_string()).unwrap_or_default();
        let group = |name: &str, sessions: &[(&u32, &Session)]| {
            // The names are escaped with their options.
            let rows = sessions.iter().map(|(number, session)| {
                let cup = if session.tournament { " tournament" } else { "" };
                (number.to_string(), format!("{number}: {}{cup}, {}", mode(session.place.0), map(session.place.1)))
            });
            if sessions.is_empty() { String::new() } else { format!("<optgroup label=\"{name}\">{}</optgroup>", options(rows, &chosen)) }
        };
        let filters = format!(
            "<form class=\"filters\"><label class=\"wide\">Session <select name=\"session\"><option value=\"\">All sessions</option>{}{}</select></label>\
             <label>Day <select name=\"day\">{}</select></label><label>Find <input type=\"search\" name=\"find\" value=\"{}\" placeholder=\"Name or words\"></label></form>",
            group("Now", &open),
            group("Over", &over),
            options(
                days.into_iter().map(|day| if day == today { (String::new(), "Today, live".to_owned()) } else { (crate::records::date(day), self.day_name(day)) }),
                &if day == today { String::new() } else { crate::records::date(day) },
            ),
            escape(self.field("find")),
        );
        let note = session.map(|session| self.session_note(number.unwrap_or(0), session)).unwrap_or_default();
        let found: Vec<&Line> = self.records.chat.iter().rev().filter(|line| self.shows(line, number, day)).collect();
        let shown = self.shown(CHAT_ROWS);
        let next = self.records.first_line + self.records.chat.len() as u64;
        let new = [("session", chosen.as_str()), ("find", self.field("find"))].map(|(name, value)| format!("{name}={}&", encode(value))).concat();
        let ask = if live { format!(" data-next=\"{next}\" data-new=\"{}\"", escape(&format!("{PATH}/chat/new?{new}after="))) } else { String::new() };
        let lines = if found.is_empty() {
            none(if !self.field("find").is_empty() {
                "No line matches."
            } else if live {
                "No chat yet. New lines show up here by themselves."
            } else {
                "No chat was kept."
            })
        } else {
            let more = if found.len() > shown { self.more(shown, CHAT_ROWS, "Show earlier lines") } else { String::new() };
            let over_a_day = session.is_some_and(|session| self.day(session.at) != self.day(session.until.unwrap_or(self.now)));
            more + &self.chat_table(found.into_iter().take(shown).rev(), number.is_none(), over_a_day)
        };
        let lines = format!(
            "<div class=\"lines\" tabindex=\"0\" aria-label=\"Chat\"{ask}>{lines}</div><div class=\"newest\" hidden><button type=\"button\" class=\"text\" data-do=\"newest\"></button></div>"
        );
        filters + &note + &self.list(&lines, false)
    }

    /// A session in a line over its chat, with everyone who was in it.
    fn session_note(&self, number: u32, session: &Session) -> String {
        let host = self.view.games.iter().find(|game| game.number == number).and_then(|game| game.host);
        let members: Vec<String> =
            session.members.iter().map(|&member| self.user(member) + if host == Some(member) { " <span class=\"tag\">host</span>" } else { "" }).collect();
        format!(
            "<div class=\"about\"><b>{}</b>, {}, {}{}. {}</div>",
            about(session.place, session.tournament),
            if session.private { "private" } else { "public" },
            if session.until.is_none() { "since " } else { "" },
            self.span(session.at, session.until),
            members.join(", "),
        )
    }

    /// The lines after the number the address names: the next number, then their rows.
    pub fn new_lines(&self) -> String {
        let first = self.records.first_line;
        let next = first + self.records.chat.len() as u64;
        let after = self.field("after").parse().unwrap_or(next);
        let session = self.session_field().map(|(number, _)| number);
        let from = usize::try_from(after.saturating_sub(first)).unwrap_or(usize::MAX).min(self.records.chat.len());
        let today = self.day(self.now);
        // A line just before midnight still comes.
        let lines = self.records.chat.range(from..).filter(|line| self.shows(line, session, today) || self.shows(line, session, today - 1));
        format!("{next}\n{}", self.chat_rows(lines, session.is_none(), false))
    }

    fn search(&self) -> String {
        let (within, query) = (self.field("in"), self.field("q"));
        let (from, to) = (self.day_field("from").map(|day| self.midnight(day)), self.day_field("to").map(|day| self.midnight(day + 1)));
        let in_time = |at: u64| from.is_none_or(|from| at >= from) && to.is_none_or(|to| at < to);
        let dated = from.is_some() || to.is_some();
        let filters = format!(
            "<form class=\"filters\"><input type=\"hidden\" name=\"q\" value=\"{}\"><label>In <select name=\"in\">{}</select></label>\
             <label>Session <input name=\"session\" inputmode=\"numeric\" size=\"5\" value=\"{}\" placeholder=\"Any\"></label>\
             <label>From <input type=\"date\" name=\"from\" value=\"{}\"></label><label>To <input type=\"date\" name=\"to\" value=\"{}\"></label></form>",
            escape(query),
            options(pairs([("", "Everything"), ("players", "Players"), ("chat", "Chat"), ("logins", "Logins"), ("bans", "Bans")]), within),
            escape(self.field("session")),
            escape(self.field("from")),
            escape(self.field("to")),
        );
        let named = self.session_field();
        if query.is_empty() && named.is_none() && !dated && within.is_empty() {
            return filters + &none("Type a name, or words from the chat or a ban's reason.");
        }
        let members: Option<BTreeSet<u64>> = named.map(|(_, session)| session.map(|session| session.members.iter().copied().collect()).unwrap_or_default());
        let inside = |user: u64| members.as_ref().is_none_or(|members| members.contains(&user));
        let on: BTreeSet<u32> = self.records.logins.iter().filter(|login| in_time(login.at) && inside(login.user)).map(|login| login.pc).collect();
        let narrowed = dated || named.is_some();
        let on_pc = |pc: u32| !narrowed || on.contains(&pc);
        let mut parts = String::new();
        let most = if within.is_empty() { FOUND } else { self.shown(ROWS) };
        let mut part = |kind: &str, title: &str, found: usize, table: String| {
            if found == 0 {
                return;
            }
            let more = match (found > most, within.is_empty()) {
                (false, _) => String::new(),
                (true, true) => format!("<div class=\"more\"><a href=\"{}\">All {}</a></div>", self.with("in", kind), grouped(found as u64)),
                (true, false) => self.more(most, ROWS, &format!("Show {ROWS} more")),
            };
            let _ = write!(parts, "<h2>{title} <span class=\"dim\">{}</span></h2>{table}{more}", grouped(found as u64));
        };
        let wants = |kind: &str| within.is_empty() || within == kind;
        if wants("players") {
            let mut found: Vec<u32> =
                self.records.pcs.iter().filter(|(pc, known)| on_pc(**pc) && self.finds("q", known.names.iter().map(String::as_str))).map(|(&pc, _)| pc).collect();
            // The machines last heard of first, as their numbers tell for those of a like time.
            let mut last: HashMap<u32, u64> = HashMap::new();
            for login in &self.records.logins {
                last.insert(login.pc, login.at);
            }
            found.sort_by_key(|pc| Reverse((last.get(pc).copied().unwrap_or(0), *pc)));
            part("players", "Players", found.len(), self.people_table(&found[..found.len().min(most)]));
        }
        if wants("chat") {
            let session = named.map(|(number, _)| number);
            let name = |line: &Line| self.records.login(line.user).map_or("", |login| login.name.as_str());
            let found: Vec<&Line> = self
                .records
                .chat
                .iter()
                .rev()
                .filter(|line| in_time(line.at) && session.is_none_or(|session| line.game == session) && self.finds("q", [line.text.as_str(), name(line)]))
                .collect();
            part("chat", "Chat", found.len(), self.chat_table(found.iter().take(most).copied(), true, true));
        }
        if wants("logins") {
            let found: Vec<&Login> = self.records.logins.iter().rev().filter(|login| in_time(login.at) && inside(login.user) && self.finds("q", [login.name.as_str()])).collect();
            part("logins", "Logins", found.len(), self.login_table(&found[..found.len().min(most)], false));
        }
        if wants("bans") {
            let found: Vec<&BanRow> = self
                .latest_bans()
                .into_iter()
                .filter(|row| self.finds("q", [row.ban.name.as_str(), row.ban.reason.as_str()]))
                .filter(|row| !dated || row.ban.at.is_some_and(in_time))
                .filter(|row| named.is_none() || pc_of(self.records, row).is_some_and(on_pc))
                .collect();
            part("bans", "Bans", found.len(), self.ban_table(&found[..found.len().min(most)], false));
        }
        filters + &if parts.is_empty() { none("Nothing found.") } else { self.list(&parts, wants("bans")) }
    }

    fn player(&self) -> String {
        let Some((pc, known)) = self.field("id").parse().ok().and_then(|pc: u32| Some((pc, self.records.pcs.get(&pc)?))) else { return none("No such player is kept.") };
        let name = known.names.first().map_or("", String::as_str);
        let logins: Vec<&Login> = self.records.logins_of(pc).collect();
        let users: BTreeSet<u64> = logins.iter().map(|login| login.user).collect();
        let addresses: BTreeSet<IpAddr> = logins.iter().map(|login| login.address).collect();
        let near: BTreeSet<u32> = self.records.logins.iter().filter(|login| login.pc != pc && addresses.contains(&login.address)).map(|login| login.pc).collect();
        let on = self.view.players.iter().any(|player| users.contains(&player.user));
        let place = self.view.games.iter().find(|game| game.members.iter().any(|member| users.contains(member)));
        let state = match (on, place) {
            (_, Some(game)) => format!(
                "<span class=\"on\">Online</span>, in <a href=\"{PATH}/chat?session={}\">session {}</a>, {}",
                game.number,
                game.number,
                about(game.place, game.tournament),
            ),
            (true, None) => "<span class=\"on\">Online</span>, in no session".to_owned(),
            (false, None) => "<span class=\"dim\">Not online</span>".to_owned(),
        };
        let others = self.others(pc, name, usize::MAX);
        let near = if near.is_empty() {
            String::new()
        } else {
            let near: Vec<String> = near.into_iter().take(20).map(|pc| self.pc(pc)).collect();
            format!("<dt>At the same address</dt><dd>{} <span class=\"dim\">(an IP ban hits them too)</span></dd>", near.join(", "))
        };
        let last = logins.first().map(|login| format!("<dt>Game</dt><dd>{}</dd>", game(login.skate3, &login.version))).unwrap_or_default();
        let mut page = format!(
            "<div class=\"person\"><div class=\"head\"><h1>{}</h1><span>{state}</span></div><dl><dt>Other names on that PC</dt><dd>{}</dd>{near}{last}\
             <dt>First seen</dt><dd>{} {} {}</dd><dt>Hardware IDs</dt><dd>{} kept</dd></dl>",
            escape(name),
            if others.is_empty() { "<span class=\"dim\">None</span>" } else { &others },
            civil(self.day(known.first)).2,
            month(self.day(known.first)),
            civil(self.day(known.first)).0,
            known.hardware.len(),
        );
        let bans = self.bans_on_pc(pc);
        let held: Vec<BanKind> = bans.iter().map(|ban| ban.kind()).collect();
        let rows: String = bans
            .iter()
            .map(|row| {
                format!(
                    "<tr><td class=\"nw\">{}</td><td class=\"nw r\">{}</td><td class=\"fill l2\">{}</td><td class=\"nw r\"><button class=\"text\" name=\"lift\" value=\"{}\">Lift</button></td></tr>",
                    tag(row.kind()),
                    row.ban.at.map_or_else(|| "<span class=\"dim\">date not kept</span>".to_owned(), |at| self.when(at)),
                    escape(&row.ban.reason),
                    (self.reference)(&row.id),
                )
            })
            .collect::<Vec<_>>().concat();
        let rows = if rows.is_empty() { "<p class=\"dim\">None</p>".to_owned() } else { format!("<table class=\"notick\"><tbody>{rows}</tbody></table>") };
        let _ = write!(
            page,
            "<h2>Bans in force</h2><form method=\"post\" action=\"{PATH}\" class=\"list\">{}<input type=\"hidden\" name=\"pc\" value=\"{pc}\">{rows}<div class=\"do\">{}</div>{}</form>",
            self.hidden(),
            Self::ban_buttons(&held),
            self.told(),
        );
        page + &self.player_sessions(&users) + &self.player_chat(&users, name) + &self.player_logins(&logins, name) + "</div>"
    }

    fn player_sessions(&self, users: &BTreeSet<u64>) -> String {
        let played = self.records.sessions.iter().rev().filter(|(_, session)| session.members.iter().any(|member| users.contains(member)));
        let rows: String = played
            .take(FOUND)
            .map(|(number, session)| {
                let mut with: Vec<String> = session.members.iter().filter(|member| !users.contains(member)).map(|&member| self.user(member)).collect();
                with.dedup();
                let more = with.len().saturating_sub(FOUND);
                format!(
                    "<tr><td class=\"nw\"><a href=\"{PATH}/chat?session={number}\">{number}</a></td><td class=\"nw r\">{}{}</td><td class=\"nw l2\">{}</td><td class=\"fill l3\">{}{}</td></tr>",
                    self.when(session.at),
                    session.until.map(|at| format!(" to {}", self.clock(at))).unwrap_or_default(),
                    about(session.place, session.tournament),
                    with[..with.len() - more].join(", "),
                    if more > 0 { format!(" and {more} more") } else { String::new() },
                )
            })
            .collect::<Vec<_>>().concat();
        let head = "<thead><tr><th>Session</th><th>Time</th><th>Played</th><th>With</th></tr></thead>";
        format!("<h2>Sessions</h2>{}", if rows.is_empty() { "<p class=\"dim\">None kept</p>".to_owned() } else { format!("<table class=\"notick\">{head}<tbody>{rows}</tbody></table>") })
    }

    fn player_chat(&self, users: &BTreeSet<u64>, name: &str) -> String {
        let lines: Vec<&Line> = self.records.chat.iter().rev().filter(|line| users.contains(&line.user)).collect();
        let rows: String = lines
            .iter()
            .take(FOUND)
            .map(|line| {
                let number = line.game;
                format!(
                    "<tr><td class=\"nw l2\">{}</td><td class=\"nw r l2\"><a href=\"{PATH}/chat?session={number}\">Session {number}</a></td><td class=\"fill said\">{}</td></tr>",
                    self.when(line.at),
                    said(line)
                )
            })
            .collect::<Vec<_>>().concat();
        table_or_none("Chat", &rows, lines.len(), &format!("{PATH}/search?in=chat&q={}", encode(name)))
    }

    fn player_logins(&self, logins: &[&Login], name: &str) -> String {
        let rows: String = logins
            .iter()
            .take(FOUND)
            .map(|login| {
                let refused = matches!(login.until, Some((_, end::REFUSED)));
                format!(
                    "<tr><td class=\"nw\">{}{}</td><td class=\"nw r\">{}</td><td class=\"nw l2\">{}</td><td class=\"fill r l2\">{}</td></tr>",
                    self.when(login.at),
                    login.until.filter(|_| !refused).map(|(at, _)| format!(" to {}", self.clock(at))).unwrap_or_default(),
                    if refused { String::new() } else { self.stayed(login) },
                    Self::status(login),
                    if login.name == name { String::new() } else { format!("as {}", escape(&login.name)) },
                )
            })
            .collect::<Vec<_>>().concat();
        table_or_none("Logins", &rows, logins.len(), &format!("{PATH}/logins?find={}", encode(name)))
    }

    // ---- Stats ----

    fn stats(&self) -> String {
        let today = self.now / DAY;
        let mut last: BTreeMap<u32, u64> = BTreeMap::new();
        for (&day, totals) in &self.records.days {
            last.extend(totals.players.keys().map(|&pc| (pc, day)));
        }
        let since = |days: u64| last.values().filter(|&&day| day + days > today).count();
        let counts = [
            (self.view.players.len(), "Online now"),
            (since(30), "Last month"),
            (since(91), "Last 3 months"),
            (since(182), "Last 6 months"),
            (since(365), "Last 12 months"),
            (last.len(), "Ever"),
        ];
        let counts: String = counts.into_iter().map(|(number, name)| format!("<div><b>{}</b><span>{name}</span></div>", grouped(number as u64))).collect::<Vec<_>>().concat();
        let counts = format!("<div class=\"box counts\">{counts}</div>");
        let Some((&first, _)) = self.records.days.first_key_value() else {
            return counts + &none("Nothing counted yet. The rest shows up once people play.");
        };
        let months = match self.field("months") {
            "0" => 0,
            "3" => 3,
            "6" => 6,
            "12" => 12,
            _ => 1,
        };
        let from = match months {
            0 => 0,
            1 => today.saturating_sub(29),
            3 => today.saturating_sub(90),
            6 => today.saturating_sub(181),
            _ => today.saturating_sub(364),
        };
        let totals = self.records.totals(from, self.now);
        let filters = format!(
            "<form class=\"filters\"><label>Below, show <select name=\"months\">{}</select></label><span class=\"dim end\">Counted since {} {} {}, by PC: a new name does not count twice</span></form>",
            options(pairs([("1", "Last month"), ("3", "Last 3 months"), ("6", "Last 6 months"), ("12", "Last 12 months"), ("0", "All time")]), &months.to_string()),
            civil(first).2,
            month(first),
            civil(first).0,
        );
        let mut longest: Vec<(u32, u64)> = totals.players.iter().map(|(&pc, row)| (pc, row[0])).collect();
        longest.sort_by_key(|&(pc, seconds)| (Reverse(seconds), pc));
        let longest: Vec<Bar> = longest.into_iter().take(3).map(|(pc, seconds)| (format!("<b>{}</b>", self.pc(pc)), seconds, hours(seconds))).collect();
        let mut maps: HashMap<&str, [u64; 2]> = HashMap::new();
        let mut modes: HashMap<&str, u64> = HashMap::new();
        for (&(challenge_type, key), &[sessions, seconds]) in &totals.places {
            let held = maps.entry(map(key)).or_default();
            *held = [held[0] + sessions, held[1] + seconds];
            *modes.entry(mode(challenge_type)).or_default() += sessions;
        }
        let mut maps: Vec<Bar> =
            maps.into_iter().map(|(name, [sessions, seconds])| (escape(name), sessions, format!("{}, <span class=\"dim\">{}</span>", grouped(sessions), hours(seconds)))).collect();
        let mut modes: Vec<Bar> = modes.into_iter().map(|(name, sessions)| (escape(name), sessions, grouped(sessions))).collect();
        for list in [&mut maps, &mut modes] {
            list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            list.truncate(FOUND);
        }
        let of = |game: u64| totals.players.values().filter(|row| row[2] == game).count() as u64;
        let all = (of(2) + of(3)).max(1);
        let mut games: Vec<Bar> = [3, 2].map(|game| (format!("Skate {game}"), of(game), format!("{}%", (of(game) * 100 + all / 2) / all))).into();
        games.sort_by_key(|bar| Reverse(bar.1));
        let (title, columns) = self.columns(months, first, today);
        let zone = usize::try_from((self.zone + 1800).div_euclid(3600).rem_euclid(24)).unwrap_or(0);
        let busiest: Vec<Column> = (0..24)
            .map(|hour| {
                let [sum, samples] = totals.hours[(hour + 24 - zone) % 24];
                let name = format!("{hour:02}:00");
                (name.clone(), if hour % 6 == 0 { name } else { String::new() }, sum * 10 / samples.max(1))
            })
            .collect();
        format!(
            "{counts}{filters}<div class=\"boxes\"><div class=\"box all\">{}</div><div>{}{}</div><div>{}{}</div><div class=\"box all\">{}</div>\
             <div class=\"box all\"><h2>For fun</h2><dl class=\"fun\">{}</dl></div></div>",
            chart(title, "players", &columns, grouped),
            bars("Most popular maps", "sessions, time played", &maps),
            bars("Game", "players", &games),
            bars("Longest playtime", "top 3", &longest),
            bars("Most played modes", "sessions", &modes),
            chart("Busiest hours, players on at once on average", "players", &busiest, |tenths| format!("{}.{}", tenths / 10, tenths % 10)),
            self.facts(&totals),
        )
    }

    /// The different players of each day, week or month of the last `months` (0: all since the
    /// first), the oldest first. The days are UTC's, as they are counted.
    fn columns(&self, months: u64, first: u64, today: u64) -> (&'static str, Vec<Column>) {
        let players = |from: u64, to: u64| {
            let days = self.records.days.range(from..=to).map(|(_, day)| day);
            days.flat_map(|day| day.players.keys()).collect::<BTreeSet<_>>().len() as u64
        };
        match months {
            1 => {
                let day = |ago: u64| {
                    let day = today - ago;
                    let tick = if ago % 7 == 0 { short_date(day) } else { String::new() };
                    (format!("{} {}", &WEEKDAYS[usize::try_from(day % 7).unwrap_or(0)][..3], short_date(day)), tick, players(day, day))
                };
                ("Different players a day", (0..30).rev().map(day).collect())
            }
            3 | 6 => {
                let week = |ago: u64| {
                    let day = today - ago * 7;
                    let tick = if ago % months == 0 { short_date(day) } else { String::new() };
                    (format!("Week to {}", short_date(day)), tick, players(day - 6, day))
                };
                ("Different players a week", (0..months * 13 / 3).rev().map(week).collect())
            }
            _ => {
                let month_of = |day: u64| civil(day).0 * 12 + civil(day).1 - 1;
                let last = month_of(today);
                // A whole history past five years shows its latest five.
                let from = if months == 0 { month_of(first).max(last - 59) } else { last - 11 };
                let every = (last - from) / 12 + 1;
                let start = |month: u64| day_of(&format!("{}-{}-1", month / 12, month % 12 + 1)).unwrap_or(0);
                let column = |month: u64| {
                    let name = MONTHS[usize::try_from(month % 12).unwrap_or(0)];
                    let tick = if (last - month) % every == 0 { name[..3].to_owned() } else { String::new() };
                    (format!("{name} {}", month / 12), tick, players(start(month), start(month + 1) - 1))
                };
                ("Different players a month", (from..=last).map(column).collect())
            }
        }
    }

    fn facts(&self, totals: &Totals) -> String {
        let counted = |index: usize| grouped(totals.counts[index]);
        let place = |[_, challenge_type, key]: [u64; 3]| about((u8::try_from(challenge_type).unwrap_or(u8::MAX), key), false);
        let together: u64 = totals.players.values().map(|row| row[0]).sum();
        let talker = totals.players.iter().max_by_key(|(pc, row)| (row[1], Reverse(**pc))).filter(|(_, row)| row[1] > 0);
        let named = self.records.pcs.iter().filter(|(pc, _)| totals.players.contains_key(pc)).max_by_key(|(pc, known)| (known.names.len(), Reverse(**pc)));
        let facts = [
            ("Skated by everyone together", Some(if together < 2 * DAY { hours(together) } else { format!("{}, that is {} days", hours(together), grouped(together / DAY)) })),
            ("Sessions", Some(counted(Totals::SESSIONS))),
            ("Challenges finished", Some(counted(Totals::FINISHED))),
            ("Most on at once", (totals.peak[0] > 0).then(|| format!("{}, {} at {}", totals.peak[0], long_date(self.day(totals.peak[1])), self.clock(totals.peak[1])))),
            ("Longest session", (totals.longest_session[0] > 0).then(|| format!("{}, {}", length(totals.longest_session[0]), place(totals.longest_session)))),
            (
                "Longest stay in one go",
                (totals.longest_stay[0] > 0).then(|| format!("{}, {}", self.pc(u32::try_from(totals.longest_stay[1]).unwrap_or(0)), length(totals.longest_stay[0]))),
            ),
            (
                "Biggest session",
                (totals.biggest[0] > 0).then(|| format!("{}, {}", count(usize::try_from(totals.biggest[0]).unwrap_or(0), "player"), place(totals.biggest))),
            ),
            ("Tournaments held", Some(counted(Totals::TOURNAMENTS))),
            ("Chat lines", Some(counted(Totals::LINES))),
            ("Talks the most", talker.map(|(&pc, row)| format!("{}, {}", self.pc(pc), count(usize::try_from(row[1]).unwrap_or(0), "line")))),
            ("Most said word", totals.top_words(1).first().map(|(word, times)| format!("{}, {}", escape(word), count(usize::try_from(*times).unwrap_or(0), "time")))),
            ("Most names on one PC", named.filter(|(_, known)| known.names.len() > 1).map(|(&pc, known)| format!("{}, {} names", self.pc(pc), known.names.len()))),
            ("Kicked by hosts", Some(counted(Totals::KICKED))),
            ("Custom items shared", Some(counted(Totals::ITEMS))),
        ];
        facts.into_iter().filter_map(|(name, fact)| Some(format!("<dt>{name}</dt><dd>{}</dd>", fact?))).collect()
    }
}

fn tag(kind: BanKind) -> String {
    format!("<span class=\"tag red\">{}</span>", label(kind))
}

/// A chat line's text, and who it reached when not the session.
fn said(line: &Line) -> String {
    let note = match line.fate {
        Fate::Sent => "",
        Fate::Held => " <span class=\"dim\">(Not sent: listed word)</span>",
        Fate::Alone => " <span class=\"dim\">(Only they saw this)</span>",
    };
    escape(&line.text) + note
}

/// A part of a player's page: its rows, and a link to all of them when there are more.
fn table_or_none(title: &str, rows: &str, all: usize, link: &str) -> String {
    if rows.is_empty() {
        return format!("<h2>{title}</h2><p class=\"dim\">None kept</p>");
    }
    let more = if all > FOUND { format!("<div class=\"more\"><a href=\"{}\">All {}</a></div>", escape(link), grouped(all as u64)) } else { String::new() };
    format!("<h2>{title}</h2><table class=\"notick\"><tbody>{rows}</tbody></table>{more}")
}

/// A bar: its name as HTML, its number, and the number in words as HTML.
type Bar = (String, u64, String);
/// A column: its name, the name under it if any, and its number.
type Column = (String, String, u64);

/// `part` of `whole` as a percentage with a tenth.
fn percent(part: u64, whole: u64) -> String {
    let tenths = part * 1000 / whole.max(1);
    format!("{}.{}%", tenths / 10, tenths % 10)
}

fn bars(title: &str, note: &str, list: &[Bar]) -> String {
    let most = list.first().map_or(1, |bar| bar.1);
    let rows: String =
        list.iter().map(|(name, number, text)| format!("<li><span>{name}</span><i style=\"--w:{}\"></i><span class=\"num\">{text}</span></li>", percent(*number, most))).collect::<Vec<_>>().concat();
    format!("<div class=\"box\"><h2>{title}<span class=\"end\">{note}</span></h2><ol class=\"bars\">{rows}</ol></div>")
}

/// Columns over their names: the highest is told in the heading, and the one pointed at.
fn chart(title: &str, one: &str, list: &[Column], number: impl Fn(u64) -> String) -> String {
    let tell = |column: &Column| format!("{}: {}", column.0, number(column.2));
    let Some(top) = list.iter().rev().max_by_key(|column| column.2) else { return String::new() };
    let columns: String = list.iter().map(|column| format!("<i style=\"--h:{}\" data-tell=\"{} {one}\"></i>", percent(column.2, top.2), tell(column))).collect::<Vec<_>>().concat();
    let ticks: String = list.iter().map(|column| format!("<span>{}</span>", column.1)).collect::<Vec<_>>().concat();
    format!(
        "<h2>{title}<span class=\"end\">Highest, {}</span></h2><div class=\"cols\" role=\"img\" aria-label=\"{title}. {}\">{columns}</div><div class=\"ticks\" aria-hidden=\"true\">{ticks}</div>",
        tell(top),
        list.iter().map(tell).collect::<Vec<_>>().join(", "),
    )
}

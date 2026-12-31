//! The dedicated server (`skate2-pc --server`): sign-in, matchmaking and every game, in the
//! role EA's "RB" servers had. A game's server owns its session state and barriers
//! (`GameReset`, `GameChallengeLoaded`, `GameSyncPoint`, `GameComplete`, results) and relays
//! the players' recipes, replay frames and challenge facts; it simulates nothing.
//!
//! [`ServerCore`] is the logic over datagrams; [`run`] puts it on a socket.

mod items;
mod tournament;

use crate::ce_items::{self, ItemRef};
use crate::crypto::{Build, Handshake, KEY_BYTES, PROOF_BYTES, Session};
use crate::frames::{AckState, FrameReceiver, encode_for};
use crate::hardware::{self, HardwareId};
use crate::moderation::{self, Ban, BanKind, BanList, HardwareBanned, HardwareBans, PanelKey};
use crate::panel;
use crate::protocol::{
    ClientMessage, FactsNotes, GameAttributes, GameResult, IDLE_INACTIVITY, INACTIVITY, LobbyInfo, MAX_LOBBIES, MAX_PLAYERS, Phase, PlayNow, PlayNowMode, PlayerInfo,
    PlayerStats,
    ServerMessage, challenge, challenge_proposal, leave, lobby_code, option, play_now, proposal, refuse, request, reset, timer, valid_chat, valid_nickname,
};
use crate::records::{self, Event, Fate, Records};
use crate::stats;
use crate::transport::{self, Endpoint, PROTOCOL_VERSION, kind, read_header};
use crate::words::WordList;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use items::DEFAULT_ITEM_CACHE_MB;

/// What a message asks that only the game host peer may: start the challenge, make the game
/// private or public, kick a player, hand the game to another player, set a challenge option, end
/// the challenge, set the next challenge, or change challenge or location.
fn host_only(message: &ClientMessage) -> Option<&'static str> {
    match message {
        ClientMessage::GameRequest { request: request::START_GAME, .. } => Some("start the challenge"),
        ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, .. } => Some("change the game's privacy"),
        ClientMessage::GameRequest { request: request::KICK_PLAYER, .. } => Some("kick a player"),
        ClientMessage::GameRequest { request: request::MAKE_HOST, .. } => Some("hand the game to another player"),
        ClientMessage::GameRequest { request: request::SET_CHALLENGE_OPTION, .. } => Some("set a challenge option"),
        ClientMessage::GameRequest { request: request::END_CHALLENGE, .. } => Some("end the challenge"),
        ClientMessage::ResetAttributes(_) => Some("set the next challenge"),
        ClientMessage::RequestChange { .. } => Some("change the challenge"),
        ClientMessage::Tournament(_) => Some("run a tournament"),
        _ => None,
    }
}

/// The port the server listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 32_082;
/// Connections one server accepts.
pub const MAX_CONNECTIONS: usize = 512;
/// How long players may take to load a challenge before it starts without them.
const LOAD_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a round barrier waits for a player before going on without them.
const SYNC_TIMEOUT: Duration = Duration::from_secs(45);
/// How long the results wait for a player's `GameComplete` and `GameResults`.
const RESULTS_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a `Stalled` report counts (PC port addition): a round that still waits sends its
/// report again every second, so an old report, from a wait that has ended, joins no later one.
const STALL_REPORT_FRESH: Duration = Duration::from_secs(3);
/// `GameTimer(DisplayResults)`: seconds the results board shows.
const DISPLAY_RESULTS: u64 = 4;
/// How long after `GameExitPostChallenge` the server waits for the host's next attributes.
const NEXT_CHALLENGE_GRACE: Duration = Duration::from_secs(5);
/// `GameChange`'s countdown before the game moves.
const CHANGE_DELAY: Duration = Duration::from_secs(2);
/// How long the members a freeskate activity is proposed to have to accept it.
const PROPOSAL_TIME: Duration = Duration::from_secs(15);
/// How long an accepted activity waits for the members still on their way into the game's world
/// (who joined during the proposal), so that it starts with them.
const ARRIVAL_WAIT: Duration = Duration::from_secs(5);
/// How long the members a challenge is proposed to have to vote on it, and how long after a
/// member's challenge proposal the server takes its next (PC port additions).
const CHALLENGE_PROPOSAL_TIME: Duration = challenge_proposal::TIME;
const CHALLENGE_PROPOSAL_SPACING: Duration = challenge_proposal::SPACING;
/// The chat flood limit: the lines a member's chat may relay in any `CHAT_WINDOW`; more are
/// dropped.
const CHAT_LINES: usize = 5;
const CHAT_WINDOW: Duration = Duration::from_secs(10);
/// The most connections one IP address holds: players behind one router share it.
const MAX_CONNECTIONS_PER_IP: usize = 8;
/// How long an accepted connection may go without signing in: the game sends its hello the
/// moment it is accepted, so one that only keeps the connection alive is not the game.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10);
/// The ticks of replay frames a connection may send: the game sends 60 a second, however many a
/// run holds, and more at once after a stall. A run past that is dropped before it is decoded, as
/// a lost one is: what a run costs to decode, and to code again for every other member, goes with
/// its ticks.
const FRAME_RATE: Rate = Rate { per_second: 90.0, burst: 240.0 };
/// The bytes of facts a connection may send: the game sends about ten a tick (under 1 KB a
/// second), and every other participant takes them all. A connection sending more is not running
/// the game and is dropped (`leave::KICKED_FOR_FLOOD`), as no round can go on past a tick of
/// facts it lacks.
const FACTS_RATE: Rate = Rate { per_second: 32_768.0, burst: 131_072.0 };
/// The reliable messages a connection may send: the game's facts every tick and a few others. A
/// connection sending more is not running the game and is dropped (`leave::KICKED_FOR_FLOOD`).
const MESSAGE_RATE: Rate = Rate { per_second: 240.0, burst: 600.0 };
/// How often a connection may matchmake: the game asks again only once its search ended, so a
/// player's few quick retries pass and a stream of them does not churn the lobbies.
const PLAY_NOW_RATE: Rate = Rate { per_second: 1.0, burst: 4.0 };
/// How often a connection may ask for the lobby browser's listing: the game asks as the browser
/// opens and on its refresh, at most once a second; past this the requests go unanswered.
const LOBBY_LIST_RATE: Rate = Rate { per_second: 1.0, burst: 5.0 };
/// How often a host may have its tournament do something: the game sends one command a click.
/// Each sends the whole bracket to every member, up to forty, so past this they go undone.
const TOURNAMENT_RATE: Rate = Rate { per_second: 5.0, burst: 30.0 };
/// How often an address may try a lobby code (PC port addition): a few typing slips pass, while
/// trying codes until one names a private game takes days.
const JOIN_CODE_RATE: Rate = Rate { per_second: 0.2, burst: 5.0 };
/// The addresses whose lobby code tries the server keeps count of; past this many it starts the
/// count again.
const JOIN_CODE_ADDRESSES: usize = 4096;

/// Ids, seeds and sessions: the system's random source, so no player can work out another's id
/// or a coming seed from its own; a xorshift generator stands in without one.
#[derive(Clone, Debug)]
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        if let Ok(value) = getrandom::u64() {
            return value;
        }
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn next_u32(&mut self) -> u32 {
        u32::try_from(self.next() >> 32).unwrap_or_default()
    }
}

/// A sending rate: tokens a second, and the most kept.
#[derive(Clone, Copy, Debug)]
struct Rate {
    per_second: f32,
    burst: f32,
}

/// A token bucket of a [`Rate`].
#[derive(Debug)]
struct Bucket {
    tokens: f32,
    at: Instant,
}

impl Bucket {
    fn full(rate: Rate, now: Instant) -> Self {
        Self { tokens: rate.burst, at: now }
    }

    /// Takes a token, refilled at the rate since the last take; `false` when none is left.
    fn take(&mut self, rate: Rate, now: Instant) -> bool {
        self.take_many(rate, now, 1.0)
    }

    /// Takes `amount` tokens at once (the custom items' bytes); `false`, taking none, when fewer
    /// are left.
    fn take_many(&mut self, rate: Rate, now: Instant, amount: f32) -> bool {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f32();
        self.tokens = elapsed.mul_add(rate.per_second, self.tokens).min(rate.burst);
        self.at = now;
        if self.tokens < amount {
            return false;
        }
        self.tokens -= amount;
        true
    }
}

/// A duration in whole milliseconds, as messages carry it.
fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

/// The next id of a counter that wraps, passing over 0 and the ids still in use: four billion
/// connections or games on, the counter comes round to ids that may still be held.
fn next_id(counter: &mut u32, in_use: impl Fn(u32) -> bool) -> u32 {
    let mut id = *counter;
    while id == 0 || in_use(id) {
        id = id.wrapping_add(1);
    }
    *counter = id.wrapping_add(1);
    id
}

#[derive(Debug)]
struct User {
    id: u64,
    name: String,
    /// The game version its hello named, which the lobby browser's games match.
    version: String,
    game: Option<u32>,
    /// The online challenges its build has (`Content`, PC port addition): matchmaking and the
    /// lobby browser offer it only games at them. Before it says, every game.
    content: Option<BTreeSet<u64>>,
    /// The hardware IDs its game signed in with (PC port addition, `crate::hardware`).
    hardware: Vec<HardwareId>,
}

#[derive(Debug)]
struct Connection {
    addr: SocketAddr,
    nonce: u64,
    /// The accept datagram, sent again for a repeated connect.
    accept: Vec<u8>,
    /// When the handshake accepted it, for [`SIGN_IN_TIMEOUT`].
    opened: Instant,
    endpoint: Endpoint,
    user: Option<User>,
    /// The replay frames ([`FRAME_RATE`]), facts ([`FACTS_RATE`]), reliable messages
    /// ([`MESSAGE_RATE`]), matchmaking requests ([`PLAY_NOW_RATE`]), lobby listings
    /// ([`LOBBY_LIST_RATE`]) and tournament commands ([`TOURNAMENT_RATE`]) it may still send.
    frames: Bucket,
    facts: Bucket,
    messages: Bucket,
    play_now: Bucket,
    lobby_list: Bucket,
    tournament_commands: Bucket,
    /// The custom items extension's state, for a connection whose connect asked for it and
    /// whose accept granted it (PC port addition); `None` for every other, a Skate 2 game's.
    items: Option<items::ItemConnection>,
    /// Its connect asked for the custom items extension, which only a Skate 3 Community Edition
    /// game does: the moderation panel lists it as a Skate 3 client (PC port addition).
    skate3: bool,
    /// Its game takes challenge proposals (`challenge_proposal::READY`, PC port addition): the
    /// server sends `ServerMessage::ChallengeProposal`, which an older game cannot decode, to no
    /// other.
    proposals: bool,
    /// Its connect asked for tournaments (`ce_items::FEATURE_TOURNAMENT`, PC port addition): only
    /// such a connection is offered or let into a tournament's game.
    tournaments: bool,
}

#[derive(Debug)]
struct Member {
    connection: u32,
    user_id: u64,
    name: String,
    slot: u8,
    recipe: Option<Arc<Vec<u8>>>,
    /// When the server last took the member's recipe.
    recipe_at: Option<Instant>,
    frames: FrameReceiver,
    /// What this member holds of each other member's frames, by their user id.
    holds: HashMap<u64, AckState>,
    acked_own: Option<(u32, u32)>,
    /// When the member last sent a replay frame or said it had none to send.
    alive: Instant,
    /// When the server last took a replay frame of the member's.
    frames_at: Option<Instant>,
    /// The server holds the member's recipe and a replay frame: its skater is in the game's
    /// world, so its chat lines are relayed and a challenge started now takes it.
    in_world: bool,
    /// When the member's chat lines in the flood limit's window were relayed.
    chat_sent: VecDeque<Instant>,
    /// A run of its frames failed to decode and was logged; later ones are only dropped.
    bad_frames_logged: bool,
    /// The custom items it announced (PC port addition), and when the server took them.
    items: Option<Vec<ItemRef>>,
    items_at: Option<Instant>,
    /// When it last proposed a challenge (PC port addition, [`CHALLENGE_PROPOSAL_SPACING`]).
    proposed_at: Option<Instant>,
}

#[derive(Debug)]
enum GamePhase {
    LobbySkate,
    Loading { participants: Vec<u64>, loaded: BTreeSet<u64>, deadline: Instant },
    /// `table`: the players the challenge started with, as its `GameReset` numbered them.
    /// `stalls`: each participant's last `Stalled` report, the player and tick its round waits on,
    /// and when it came.
    Challenge { table: [u64; MAX_PLAYERS], participants: Vec<u64>, rounds: BTreeMap<u32, (BTreeSet<u64>, Instant)>, complete: BTreeSet<u64>, results: BTreeMap<u64, GameResult>, all_complete: bool, deadline: Option<Instant>, stalls: BTreeMap<u64, (u64, u32, Instant)> },
    Results { participants: Vec<u64>, until: Instant },
    NextChallenge { participants: Vec<u64>, until: Instant },
}

/// A freeskate activity proposed in an online free skate (`Message_GameProposal`).
#[derive(Debug)]
struct Proposal {
    activity: u64,
    proposer: u64,
    /// The members in the game's world as it was proposed: it starts once every one of them
    /// still in the game has accepted it.
    invited: BTreeSet<u64>,
    accepted: BTreeSet<u64>,
    deadline: Instant,
    /// When every member it was proposed to had accepted: the start waits from then, at most
    /// [`ARRIVAL_WAIT`], for the members still on their way into the game's world.
    accepted_at: Option<Instant>,
}

/// A challenge proposed to the game's members (`ClientMessage::ChallengeProposal`, PC port
/// addition), as Skate 3's game server keeps one (TU3 `Proposal`, made at 0x82dc54b0).
#[derive(Debug)]
struct ChallengeProposal {
    /// Which of the game's proposals it is: a vote names it, so one sent for a proposal that has
    /// ended counts for no later one.
    id: u32,
    challenge_type: u8,
    challenge_key: u64,
    proposer: u64,
    /// The members in the game's world as it was proposed, whose votes decide it; one who leaves
    /// the game no longer counts.
    voters: BTreeSet<u64>,
    /// The voters who accepted it, its proposer from the start, and those who declined it. A
    /// vote stands: no voter is in both.
    accepted: BTreeSet<u64>,
    declined: BTreeSet<u64>,
    deadline: Instant,
}

#[derive(Debug)]
struct Game {
    id: u32,
    attributes: GameAttributes,
    members: Vec<Member>,
    /// The game host peer (PC port: the server keeps it, where the original's was the first
    /// member): the member who made the game, then each member the host hands it to; when the host
    /// leaves, the first member in join order whose skater is in the game's world, else the first
    /// member ([`Game::next_host`]).
    host: Option<u64>,
    phase: GamePhase,
    session: u32,
    change: Option<(u8, u64, Instant)>,
    /// The addresses of the players its host kicked (PC port addition): the lobby browser and
    /// matchmaking hide the game from them, and it takes none of them again, whatever name they
    /// come back under.
    kicked: BTreeSet<IpAddr>,
    /// The freeskate activity proposed and not yet started or timed out.
    proposal: Option<Proposal>,
    /// The freeskate activity the challenge is, from its load until the game is back in lobby
    /// skate: no matchmaking or lobby browser offers the game meanwhile.
    activity: Option<u64>,
    /// The host's Infinite Rounds (`option::INFINITE_ROUNDS`, PC port addition): a Spot Battle
    /// started with it on has no last round.
    infinite_rounds: bool,
    /// The host's Round Lock (`option::ROUND_LOCK`, PC port addition): the round start every
    /// round of a 1-Up begins at, from 1; 0 without one.
    round_lock: u32,
    /// The host's Custom Physics (`option::CUSTOM_PHYSICS`, PC port addition).
    custom_physics: bool,
    /// Whether the host lets the members propose challenges (`option::PROPOSALS`, PC port
    /// addition): on from the game's making, as Skate 3's `allow_proposals` is.
    proposals: bool,
    /// The challenge proposed and neither passed nor ended (PC port addition). Lobby skate's:
    /// never with a change of challenge counting down, nor with a freeskate activity proposed.
    challenge_proposal: Option<ChallengeProposal>,
    /// How many challenges its members have proposed: the last proposal's id.
    proposed: u32,
    /// The session of the challenge the host ended (`request::END_CHALLENGE`), told once.
    ended: Option<u32>,
    /// The session of the Spot Battle or 1-Up whose participants were told a player waits to
    /// join it (`ChallengeJoining`, PC port addition): the first state one of them sends
    /// restarts it.
    joining: Option<u32>,
    /// The members who left the challenge in play, or were taken out of it: they wait for its
    /// end and join no restart of it. A 1-Up's participant who leaves the game during it stays
    /// here, and so does one who comes back from the address it left from
    /// (`left_addresses`): a 1-Up gives a joiner the most letters of its players still in it,
    /// so leaving and joining again would shed letters, or undo an elimination.
    left_challenge: BTreeSet<u64>,
    /// The addresses of the 1-Up participants who left the game during it.
    left_addresses: BTreeSet<IpAddr>,
    /// The game's lobby code (PC port addition, [`lobby_code`]): no other game has it.
    code: u32,
    /// A restart took the place of a battle its host had ended: the battle it loads is ended
    /// again as it starts.
    end_again: bool,
    /// The challenge loading or in play is a Spot Battle loaded again for a joiner
    /// (`restart_with`), whose battle before it had started.
    restarted: bool,
    /// The tournament the game's host runs (PC port addition).
    tournament: Option<tournament::Tournament>,
    /// Its challenge and privacy as [`crate::records`] last heard them.
    recorded: Option<(u8, u64, bool)>,
}

impl Game {
    fn host(&self) -> Option<u64> {
        self.host.filter(|&host| self.member(host).is_some())
    }

    /// The member who becomes the host when the host leaves: the first in join order (the player
    /// list's order) whose skater is in the game's world, as a player still on its way in cannot
    /// yet use the hub, else the first.
    fn next_host(&self) -> Option<u64> {
        self.members.iter().find(|member| member.in_world).or_else(|| self.members.first()).map(|member| member.user_id)
    }

    /// The freeskate activity under way.
    const fn activity(&self) -> Option<u64> {
        self.activity
    }

    /// The members in the game's world, in join order.
    fn in_world(&self) -> Vec<u64> {
        self.members.iter().filter(|member| member.in_world).map(|member| member.user_id).collect()
    }

    fn member(&self, user_id: u64) -> Option<&Member> {
        self.members.iter().find(|member| member.user_id == user_id)
    }

    fn member_mut(&mut self, user_id: u64) -> Option<&mut Member> {
        self.members.iter_mut().find(|member| member.user_id == user_id)
    }

    fn free_slot(&self) -> Option<u8> {
        (0..self.attributes.max_players.into())
            .filter_map(|slot| u8::try_from(slot).ok())
            .find(|slot| self.members.iter().all(|member| member.slot != *slot))
    }

    fn players(&self) -> Vec<PlayerInfo> {
        self.members.iter().map(|member| PlayerInfo { user_id: member.user_id, slot: member.slot, name: member.name.clone() }).collect()
    }

    /// The members' nicknames in slot order, as the lobby browser's Players popup lists them.
    fn names(&self) -> Vec<String> {
        let mut members: Vec<&Member> = self.members.iter().collect();
        members.sort_by_key(|member| member.slot);
        members.into_iter().map(|member| member.name.clone()).collect()
    }

    fn phase_code(&self) -> Phase {
        match self.phase {
            GamePhase::LobbySkate => Phase::LobbySkate,
            GamePhase::Loading { .. } => Phase::LoadingChallenge,
            GamePhase::Challenge { .. } => Phase::Challenge,
            GamePhase::Results { .. } | GamePhase::NextChallenge { .. } => Phase::Results,
        }
    }

    fn full(&self) -> bool {
        self.members.len() >= usize::from(self.attributes.max_players)
    }

    /// How long the member may send neither a replay frame nor `Busy`, and the reason it is kicked
    /// with after that: [`INACTIVITY`] while the challenge in play has it as a participant, else
    /// [`IDLE_INACTIVITY`].
    fn inactivity(&self, user_id: u64) -> (Duration, u8) {
        match &self.phase {
            GamePhase::Challenge { participants, .. } if participants.contains(&user_id) => (INACTIVITY, leave::KICKED_FOR_INACTIVITY),
            _ => (IDLE_INACTIVITY, leave::KICKED_FOR_IDLE),
        }
    }

    /// Whether the game plays a Spot Battle (PC port addition), from its load until the game is
    /// back in lobby skate: its host's end waits for its next turn, where it ends as its last
    /// round's end does, and the members who left it can enter it again.
    fn spot_battle(&self) -> bool {
        self.attributes.challenge_type == challenge::OWN_THE_SPOT && self.activity.is_none() && !matches!(self.phase, GamePhase::LobbySkate)
    }

    /// Whether the game plays a 1-Up (PC port addition), from its load until the game is back in
    /// lobby skate.
    fn one_up(&self) -> bool {
        self.attributes.challenge_type == challenge::ONE_UP && self.activity.is_none() && !matches!(self.phase, GamePhase::LobbySkate)
    }

    /// Whether the challenge the game plays takes in the members who join the game during it
    /// (PC port addition): a Spot Battle at its next turn, a 1-Up at its next run.
    fn takes_joiners(&self) -> bool {
        self.tournament.is_none() && (self.spot_battle() || self.one_up())
    }

    /// The members a Spot Battle or 1-Up in play takes in at its next turn or run (PC port
    /// addition): those
    /// whose skater is in the game's world and who play no part in it (they joined during it, or
    /// were not yet in the world at its start), but for the ones who left it.
    fn joiners(&self) -> Vec<u64> {
        let participants = self.participants();
        self.members
            .iter()
            .filter(|member| member.in_world && !participants.contains(&member.user_id) && !self.left_challenge.contains(&member.user_id))
            .map(|member| member.user_id)
            .collect()
    }

    /// The challenge's participants from its load until the game is back in lobby skate.
    fn participants(&self) -> &[u64] {
        match &self.phase {
            GamePhase::Loading { participants, .. }
            | GamePhase::Challenge { participants, .. }
            | GamePhase::Results { participants, .. }
            | GamePhase::NextChallenge { participants, .. } => participants,
            GamePhase::LobbySkate => &[],
        }
    }

    /// Whether `viewer` sees nothing of `source`'s skater: from a challenge's load until the game
    /// is back in lobby skate, its participants see nothing of the members in lobby skate (who
    /// joined during it, were not yet in the world at its start, did not load it, or left it), as
    /// in the original. Those members watch the participants (PC port addition), whom their game
    /// shows as ghosts.
    fn hidden_from(&self, source: u64, viewer: u64) -> bool {
        let participants = self.participants();
        participants.contains(&viewer) && !participants.contains(&source)
    }

    /// The attributes a player joining now loads into: the game's, or the pending `GameChange`'s
    /// challenge and location, where every member is about to go.
    fn upcoming_attributes(&self) -> GameAttributes {
        let mut attributes = self.attributes.clone();
        if let Some((challenge_type, challenge_key, _)) = self.change {
            attributes.challenge_type = challenge_type;
            attributes.challenge_key = challenge_key;
        }
        attributes
    }

    /// Takes out of a participant's facts what they claim of the round that did not happen: a
    /// player still in it as gone, or an end its host did not give. A game names either only once
    /// the server has told it so, and a player who left never comes back into the same challenge,
    /// so what a game notes itself always stays.
    fn keep_true_notes(&self, notes: &mut FactsNotes) {
        let GamePhase::Challenge { table, participants, .. } = &self.phase else { return };
        notes.left.retain(|&index| table.get(usize::from(index)).is_some_and(|player| *player != 0 && !participants.contains(player)));
        notes.ended &= self.ended == Some(self.session);
    }

    /// The challenge's player table: the participants in slot order from index 0, with no gap
    /// a departed player's slot would leave (the challenge scripts number their skaters 0 to
    /// `GetNumOnlineSkaters() - 1`).
    fn slots(&self, participants: &[u64]) -> [u64; MAX_PLAYERS] {
        let mut members: Vec<&Member> = self.members.iter().filter(|member| participants.contains(&member.user_id)).collect();
        members.sort_by_key(|member| member.slot);
        let mut slots = [0; MAX_PLAYERS];
        for (slot, member) in slots.iter_mut().zip(members) {
            *slot = member.user_id;
        }
        slots
    }
}

/// A line for the server's console.
pub type Log = Box<dyn FnMut(&str) + Send>;

/// The server's logic over datagrams.
pub struct ServerCore {
    build: Build,
    connections: HashMap<u32, Connection>,
    by_addr: HashMap<SocketAddr, u32>,
    games: BTreeMap<u32, Game>,
    next_connection: u32,
    next_game: u32,
    random: Random,
    outgoing: Vec<(SocketAddr, Vec<u8>)>,
    log: Log,
    /// The words no nickname may hold and no relayed chat line holds (`badwords.txt`).
    words: WordList,
    /// The chat-shadowbanned addresses (`chat-shadowbans.json`): a member's chat line from one
    /// comes back to it alone.
    chat_shadowbans: BanList,
    /// The matchmaking-shadowbanned addresses (`matchmaking-shadowbans.json`): a player from one
    /// plays alone. Matchmaking and the lobby browser offer it no game and no one a game it is in,
    /// the statistics leave its game out, and one in a game with others is taken out of it.
    matchmaking_shadowbans: BanList,
    /// The custom-items-shadowbanned addresses (`custom-items-shadowbans.json`): the others see a
    /// player from one without its custom items.
    item_shadowbans: BanList,
    /// The banned addresses (`ip-bans.json`): no datagram from one is read or answered.
    ip_bans: BanList,
    /// The hardware-banned machines (`hwid-bans.json`): no game signs in from one, and one signed
    /// in when its machine is banned is closed; neither is answered, as a banned address is not.
    hardware_bans: HardwareBans,
    /// Where what happens goes for the moderation panel's logs ([`crate::records`]).
    records: Option<Sender<Event>>,
    /// When the ban lists' files were last looked at for changes.
    bans_checked: Option<Instant>,
    /// The lobby code tries each address may still make ([`JOIN_CODE_RATE`]).
    code_tries: HashMap<IpAddr, Bucket>,
    /// The custom items extension's cache and uploads (PC port addition).
    items: items::ItemStore,
}

impl ServerCore {
    /// A server of `build`, which only clients of the same build connect to.
    #[must_use]
    pub fn new(seed: u64, build: Build, log: Log) -> Self {
        Self {
            build,
            connections: HashMap::new(),
            by_addr: HashMap::new(),
            games: BTreeMap::new(),
            next_connection: 1,
            next_game: 1,
            random: Random(seed | 1),
            outgoing: Vec::new(),
            log,
            words: WordList::default(),
            chat_shadowbans: BanList::default(),
            matchmaking_shadowbans: BanList::default(),
            item_shadowbans: BanList::default(),
            ip_bans: BanList::default(),
            hardware_bans: HardwareBans::default(),
            records: None,
            bans_checked: None,
            code_tries: HashMap::new(),
            items: items::ItemStore::new(DEFAULT_ITEM_CACHE_MB),
        }
    }

    /// The word list nicknames and chat lines are checked against.
    pub fn set_words(&mut self, words: WordList) {
        self.words = words;
    }

    /// The chat-shadowbanned, the matchmaking-shadowbanned and the banned addresses (PC port
    /// addition).
    pub fn set_bans(&mut self, chat_shadowbans: BanList, matchmaking_shadowbans: BanList, ip_bans: BanList) {
        self.chat_shadowbans = chat_shadowbans;
        self.matchmaking_shadowbans = matchmaking_shadowbans;
        self.ip_bans = ip_bans;
        self.bans_checked = None;
    }

    /// The custom-items-shadowbanned addresses (PC port addition).
    pub fn set_item_shadowbans(&mut self, item_shadowbans: BanList) {
        self.item_shadowbans = item_shadowbans;
        self.bans_checked = None;
    }

    /// The hardware-banned machines (PC port addition).
    pub fn set_hardware_bans(&mut self, hardware_bans: HardwareBans) {
        self.hardware_bans = hardware_bans;
        self.bans_checked = None;
    }

    /// Sends what happens from now on to `records`, whose last session was numbered `last`: the
    /// games go on from it (PC port addition).
    pub fn set_records(&mut self, records: Sender<Event>, last: u32) {
        self.records = Some(records);
        self.next_game = last.wrapping_add(1);
    }

    fn record(&self, event: Event) {
        if let Some(records) = &self.records {
            let _ = records.send(event);
        }
    }

    /// Records the game's challenge and privacy if they changed since they last were.
    fn record_place(&mut self, game_id: u32) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let GameAttributes { challenge_type, challenge_key, private, .. } = game.attributes;
        if game.recorded.replace((challenge_type, challenge_key, private)) != Some((challenge_type, challenge_key, private)) {
            self.record(Event::Place { game: game_id, challenge_type, challenge_key, private });
        }
    }

    /// Connections signed in.
    #[must_use]
    pub fn players(&self) -> usize {
        self.connections.values().filter(|connection| connection.user.is_some()).count()
    }

    #[must_use]
    pub fn games(&self) -> usize {
        self.games.len()
    }

    /// The datagrams due to be sent, with their destinations.
    pub fn take_outgoing(&mut self) -> Vec<(SocketAddr, Vec<u8>)> {
        std::mem::take(&mut self.outgoing)
    }

    /// A datagram from `addr`. One from a banned address is not even read: the server never
    /// answers it.
    pub fn receive(&mut self, addr: SocketAddr, datagram: &[u8], now: Instant) {
        if self.ip_bans.contains(addr.ip()) {
            return;
        }
        let Some((header, mut reader)) = read_header(datagram) else { return };
        if header.version != PROTOCOL_VERSION {
            if header.kind == kind::CONNECT
                && let Ok(nonce) = reader.u64()
            {
                self.outgoing.push((addr, transport::reject_datagram(nonce, refuse::VERSION)));
            }
            return;
        }
        match header.kind {
            kind::CONNECT => {
                let (Ok(nonce), Ok(key)) = (reader.u64(), transport::read_key(&mut reader)) else { return };
                let Ok(proof) = reader.raw(PROOF_BYTES) else { return };
                // What follows the proof is the custom items extension, or nothing a Skate 2 game
                // or an older client sends.
                let rest = reader.raw(reader.remaining()).unwrap_or_default();
                self.connect(addr, nonce, &key, proof, ce_items::read_extension(rest), now);
            }
            kind::DATA => {
                let Ok(id) = reader.u32() else { return };
                let Some(connection) = self.connections.get_mut(&id).filter(|connection| connection.addr == addr) else { return };
                match connection.endpoint.receive_datagram(datagram, now) {
                    Ok(true) => self.drain(id, now),
                    Ok(false) => {}
                    Err(_) => self.drop_connection(id, leave::LOST_CONNECTION, now),
                }
            }
            kind::DISCONNECT => {
                let Ok(id) = reader.u32() else { return };
                let quit = self
                    .connections
                    .get_mut(&id)
                    .filter(|connection| connection.addr == addr)
                    .is_some_and(|connection| connection.endpoint.open_disconnect(datagram).is_some());
                if quit {
                    self.drop_connection(id, leave::QUIT, now);
                }
            }
            _ => {}
        }
    }

    fn connect(&mut self, addr: SocketAddr, nonce: u64, key: &[u8; KEY_BYTES], proof: &[u8], features: Option<u32>, now: Instant) {
        // A client of another build cannot prove itself: it has to update.
        if !self.build.verify_connect(nonce, key, proof) {
            self.outgoing.push((addr, transport::reject_datagram(nonce, refuse::BUILD)));
            return;
        }
        if let Some(&id) = self.by_addr.get(&addr) {
            let connection = &self.connections[&id];
            if connection.nonce == nonce {
                self.outgoing.push((addr, connection.accept.clone()));
                return;
            }
            // The same address reconnecting: the old connection is gone.
            self.drop_connection(id, leave::LOST_CONNECTION, now);
        }
        if self.connections.len() >= MAX_CONNECTIONS
            || self.connections.values().filter(|connection| connection.addr.ip() == addr.ip()).count() >= MAX_CONNECTIONS_PER_IP
        {
            self.outgoing.push((addr, transport::reject_datagram(nonce, refuse::FULL)));
            return;
        }
        let Some(handshake) = Handshake::new() else {
            (self.log)("no system random source: a connection refused");
            self.outgoing.push((addr, transport::reject_datagram(nonce, refuse::FULL)));
            return;
        };
        let id = next_id(&mut self.next_connection, |id| self.connections.contains_key(&id));
        let Some(session) = Session::server(self.build, &handshake, key, nonce, id) else { return };
        let server_key = handshake.public();
        let mut accept = transport::accept_datagram(nonce, id, &server_key, &self.build.accept_proof(nonce, id, key, &server_key));
        let grant = self.grant(features);
        if let Some(grant) = grant {
            let mut writer = crate::codec::Writer::new();
            grant.write(&mut writer);
            accept.extend_from_slice(writer.as_slice());
        }
        self.connections.insert(
            id,
            Connection {
                addr,
                nonce,
                accept: accept.clone(),
                opened: now,
                endpoint: Endpoint::new(id, session, now),
                user: None,
                frames: Bucket::full(FRAME_RATE, now),
                facts: Bucket::full(FACTS_RATE, now),
                messages: Bucket::full(MESSAGE_RATE, now),
                play_now: Bucket::full(PLAY_NOW_RATE, now),
                lobby_list: Bucket::full(LOBBY_LIST_RATE, now),
                tournament_commands: Bucket::full(TOURNAMENT_RATE, now),
                items: grant
                    .filter(|grant| grant.features & ce_items::FEATURE_ITEMS != 0)
                    .map(|grant| items::ItemConnection::new(grant.features & ce_items::FEATURE_BIG_ITEMS != 0, now)),
                skate3: features.is_some(),
                proposals: false,
                tournaments: grant.is_some_and(|grant| grant.features & ce_items::FEATURE_TOURNAMENT != 0),
            },
        );
        self.by_addr.insert(addr, id);
        self.outgoing.push((addr, accept));
        (self.log)(&format!("connection {id} from {addr}"));
    }

    fn drain(&mut self, id: u32, now: Instant) {
        loop {
            let Some(connection) = self.connections.get_mut(&id) else { return };
            let (bytes, reliable) = if let Some(bytes) = connection.endpoint.take_reliable() {
                (bytes, true)
            } else if let Some(bytes) = connection.endpoint.take_unreliable() {
                (bytes, false)
            } else {
                return;
            };
            // A connection granted the extension may send its item messages; on any other an item
            // tag does not decode, like any message the game never sends.
            if connection.items.is_some() && ce_items::is_item_message(&bytes) {
                self.item_message(id, &bytes, reliable, now);
                continue;
            }
            match ClientMessage::decode(&bytes) {
                Ok(message) => self.handle(id, message, reliable, now),
                // The game sends nothing it cannot decode, reliable or not.
                Err(error) => {
                    (self.log)(&format!("connection {id} sent a message that does not decode ({error}): dropped"));
                    self.drop_connection(id, leave::LOST_CONNECTION, now);
                    return;
                }
            }
        }
    }

    fn send(&mut self, id: u32, message: &ServerMessage) {
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.endpoint.send_reliable(&message.encode());
        }
    }

    fn send_unreliable(&mut self, id: u32, message: &ServerMessage) {
        if let Some(connection) = self.connections.get_mut(&id) {
            let bytes = message.encode();
            // A frame coded whole for a player without a baseline may not fit a datagram.
            if bytes.len() > transport::MAX_UNRELIABLE {
                connection.endpoint.send_reliable(&bytes);
            } else {
                connection.endpoint.send_unreliable(bytes);
            }
        }
    }

    fn broadcast(&mut self, game: u32, message: &ServerMessage, except: Option<u64>) {
        let Some(targets) = self.games.get(&game).map(|game| {
            game.members.iter().filter(|member| Some(member.user_id) != except).map(|member| member.connection).collect::<Vec<_>>()
        }) else {
            return;
        };
        let bytes = message.encode();
        for target in targets {
            if let Some(connection) = self.connections.get_mut(&target) {
                connection.endpoint.send_reliable(&bytes);
            }
        }
    }

    fn user_id(&self, id: u32) -> Option<u64> {
        self.connections.get(&id)?.user.as_ref().map(|user| user.id)
    }

    fn game_of(&self, id: u32) -> Option<u32> {
        self.connections.get(&id)?.user.as_ref()?.game
    }

    /// The address a connection's datagrams come from, as kicks and bans hold it.
    fn address(&self, id: u32) -> Option<IpAddr> {
        self.connections.get(&id).map(|connection| moderation::address(connection.addr.ip()))
    }

    fn handle(&mut self, id: u32, message: ClientMessage, reliable: bool, now: Instant) {
        if reliable && self.connections.get_mut(&id).is_some_and(|connection| !connection.messages.take(MESSAGE_RATE, now)) {
            (self.log)(&format!("connection {id} sent reliable messages faster than the game does: dropped"));
            self.drop_connection(id, leave::KICKED_FOR_FLOOD, now);
            return;
        }
        let Some(user_id) = self.user_id(id) else {
            // The game's first message is its hello, on the reliable channel, and it sends nothing
            // else until it is welcomed: it pings and acknowledges frames only once signed in.
            if reliable && let ClientMessage::Hello { nickname, game_version, hardware } = &message {
                self.hello(id, nickname, game_version, hardware, now);
            } else {
                (self.log)(&format!("connection {id} sent something before signing in: dropped"));
                self.drop_connection(id, leave::KICKED_BEFORE_SIGN_IN, now);
            }
            return;
        };
        // The game asks these only while the server's messages so far make it the host, and stops
        // the moment it asks to hand the game on; the host changes only by its own hand or when it
        // leaves, after which its requests find it in no game: a member asking them while another
        // member is the host is not running the game.
        if let Some(asked) = host_only(&message)
            && let Some(game) = self.game_of(id)
            && !self.is_host(game, user_id)
        {
            let name = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| user.name.clone()).unwrap_or_default();
            (self.log)(&format!("{name} asked to {asked} in game {game}, of which it is not the host: connection {id} dropped"));
            self.drop_connection(id, leave::KICKED_FOR_HOST_REQUEST, now);
            return;
        }
        match message {
            ClientMessage::Hello { .. } | ClientMessage::CancelPlayNow => {}
            ClientMessage::PlayNow(request) => {
                if self.connections.get_mut(&id).is_some_and(|connection| connection.play_now.take(PLAY_NOW_RATE, now)) {
                    self.play_now(id, user_id, &request, now);
                } else {
                    self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
                }
            }
            ClientMessage::ListLobbies if reliable => {
                if self.connections.get_mut(&id).is_some_and(|connection| connection.lobby_list.take(LOBBY_LIST_RATE, now)) {
                    let lobbies = self.lobbies(id);
                    self.send(id, &ServerMessage::Lobbies(lobbies));
                }
            }
            ClientMessage::JoinLobby { game } if reliable => {
                if self.connections.get_mut(&id).is_some_and(|connection| connection.play_now.take(PLAY_NOW_RATE, now)) {
                    self.join_lobby(id, user_id, game, now);
                } else {
                    self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
                }
            }
            ClientMessage::JoinByCode { code } if reliable => {
                let Some(address) = self.address(id) else { return };
                if self.code_tries.len() >= JOIN_CODE_ADDRESSES && !self.code_tries.contains_key(&address) {
                    self.code_tries.clear();
                }
                if self.code_tries.entry(address).or_insert_with(|| Bucket::full(JOIN_CODE_RATE, now)).take(JOIN_CODE_RATE, now) {
                    self.join_by_code(id, user_id, code, now);
                } else {
                    self.send(id, &ServerMessage::PlayNowResult { result: play_now::TOO_MANY_TRIES });
                }
            }
            ClientMessage::Content(challenges) if reliable => {
                if let Some(user) = self.connections.get_mut(&id).and_then(|connection| connection.user.as_mut()) {
                    user.content = Some(challenges.into_iter().collect());
                }
            }
            ClientMessage::LeaveGame => self.leave_game(id, leave::QUIT, now),
            ClientMessage::Ping { time } if !reliable => self.send_unreliable(id, &ServerMessage::Pong { time }),
            ClientMessage::Frames(run) => {
                self.mark_alive(id, user_id, now);
                if self.connections.get_mut(&id).is_some_and(|connection| connection.frames.take_many(FRAME_RATE, now, f32::from(run.count))) {
                    self.relay_frames(id, user_id, &run, now);
                }
            }
            ClientMessage::Busy => self.mark_alive(id, user_id, now),
            ClientMessage::FrameAcks(acks) if !reliable => self.frame_acks(id, user_id, &acks),
            message if reliable => {
                if let ClientMessage::Facts { data, .. } = &message
                    && let Some(connection) = self.connections.get_mut(&id)
                    && !connection.facts.take_many(FACTS_RATE, now, items::tokens(data.len()))
                {
                    (self.log)(&format!("connection {id} sent more facts than the game does: dropped"));
                    self.drop_connection(id, leave::KICKED_FOR_FLOOD, now);
                    return;
                }
                // Only a game that takes challenge proposals sends one of their messages
                // (`challenge_proposal::READY` the first): from then on the server sends it
                // theirs, starting with the proposal its game has open.
                if matches!(message, ClientMessage::ChallengeProposal { .. })
                    && let Some(connection) = self.connections.get_mut(&id)
                    && !std::mem::replace(&mut connection.proposals, true)
                {
                    self.tell_open_challenge_proposal(id, user_id, now);
                }
                let Some(game) = self.game_of(id) else { return };
                if let ClientMessage::Tournament(command) = message {
                    if self.connections.get_mut(&id).is_some_and(|connection| connection.tournament_commands.take(TOURNAMENT_RATE, now)) {
                        self.tournament_command(id, game, command, now);
                    }
                } else {
                    self.game_message(game, user_id, message, now);
                }
            }
            _ => {}
        }
    }

    fn mark_alive(&mut self, id: u32, user_id: u64, now: Instant) {
        let Some(game_id) = self.game_of(id) else { return };
        if let Some(member) = self.games.get_mut(&game_id).and_then(|game| game.member_mut(user_id)) {
            member.alive = now;
        }
    }

    fn hello(&mut self, id: u32, nickname: &str, version: &str, hardware: &[HardwareId], now: Instant) {
        // The game signs in only with what its nickname prompt makes.
        if !valid_nickname(nickname) {
            (self.log)(&format!("connection {id} signed in with a nickname the game cannot make ({} bytes): dropped", nickname.len()));
            self.drop_connection(id, leave::KICKED_FOR_NICKNAME, now);
            return;
        }
        if self.words.holds_word(nickname) {
            (self.log)(&format!("connection {id} signed in as {nickname}, which holds a listed word: dropped"));
            self.drop_connection(id, leave::KICKED_FOR_NICKNAME, now);
            return;
        }
        // Met with the same silence as a banned machine, so a game hears nothing of the check.
        if let Some(flaw) = hardware::flaw(hardware) {
            if let Some(addr) = self.forget(id, now) {
                (self.log)(&format!("connection {id} from {addr} signed in as {nickname} with {flaw}: refused"));
            }
            return;
        }
        if self.refuse_banned_machine(id, nickname, version, hardware, now) {
            return;
        }
        let user_id = loop {
            let candidate = self.random.next();
            if candidate != 0 && self.connections.values().all(|c| c.user.as_ref().is_none_or(|user| user.id != candidate)) {
                break candidate;
            }
        };
        let name = nickname.to_owned();
        (self.log)(&format!("connection {id} signed in as {name} ({user_id:016x}, {} hardware IDs)", hardware.len()));
        self.record_sign_in(id, user_id, nickname, version, hardware, false);
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.user = Some(User { id: user_id, name, version: version.to_owned(), game: None, content: None, hardware: hardware.to_vec() });
        }
        self.send(id, &ServerMessage::Welcome { user_id });
    }

    /// Refuses a sign-in from a hardware-banned machine (PC port addition) without a word: the
    /// connection is forgotten, so its game hears nothing after the handshake and fails to sign in
    /// as against a server that is down. The hardware IDs it brought join the ban. Whether it was
    /// refused.
    fn refuse_banned_machine(&mut self, id: u32, nickname: &str, version: &str, hardware: &[HardwareId], now: Instant) -> bool {
        let Some((ban, matched)) = self.hardware_bans.matching(hardware).map(|(ban, matched)| (ban.to_owned(), matched)) else { return false };
        let Some(address) = self.address(id) else { return false };
        let learned = match self.hardware_bans.absorb(&ban, address, hardware) {
            Some((0, _)) | None => String::new(),
            Some((added, Ok(()))) => format!("; {added} more of its hardware IDs join the ban"),
            Some((added, Err(error))) => {
                format!("; {added} more of its hardware IDs join the ban until the server stops ({} could not be written: {error})", moderation::HARDWARE_BANS_FILE)
            }
        };
        let banned_as = self.hardware_bans.iter().find(|(held, _)| *held == ban).map(|(_, held)| held.ban.name.clone()).unwrap_or_default();
        (self.log)(&format!(
            "connection {id} from {address} signed in as {nickname} on a machine hardware-banned as {banned_as} (ban {ban}, by its {}){learned}: refused",
            hardware::kind::name(matched.kind)
        ));
        let user_id = self.random.next();
        self.record_sign_in(id, user_id, nickname, version, hardware, true);
        self.forget(id, now);
        true
    }

    fn record_sign_in(&self, id: u32, user: u64, name: &str, version: &str, hardware: &[HardwareId], refused: bool) {
        let Some(connection) = self.connections.get(&id) else { return };
        let (address, skate3) = (moderation::address(connection.addr.ip()), connection.skate3);
        self.record(Event::SignIn { user, name: name.to_owned(), version: version.to_owned(), skate3, address, pc: 0, hardware: hardware.to_vec(), refused });
    }

    /// `StateOnlinePlayNow`: `FindExistingServers` 0x8276f8a0 with `BuildFilters` 0x8276d2f8's
    /// filters (version, challenge type, ranking, not private, not full; quick unranked
    /// matches leave free skates out) and its `ChallengeKeyPreference` 0x8276c550, whose fit
    /// table takes a chosen location only (1 at its own key, -1, no match, at every other key)
    /// and, with none chosen, every location of the type alike (0.5); then `CreateNewServer`
    /// 0x82767cf8 for everything but a quick match, at the chosen location or the one the game
    /// picked. A free skate or private game is never ranked (`DoPlayNow` 0x827736b8). The search
    /// must be of the player's own version, a free skate searched as one and a challenge as one;
    /// a game with no one in it is never offered, nor one whose host kicked a player from the
    /// searcher's address, nor one playing a freeskate activity, nor one a matchmaking-shadowbanned
    /// player is in, and a matchmaking-shadowbanned searcher is offered none (PC port additions).
    fn play_now(&mut self, id: u32, user_id: u64, play: &PlayNow, now: Instant) {
        let Some((version, name)) = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| (user.version.clone(), user.name.clone())) else { return };
        let Some(address) = self.address(id) else { return };
        let free_skate = play.challenge_type == challenge::ONLINE_FREE_SKATE;
        let consistent = play.game_version == version
            && match play.mode {
                PlayNowMode::Quick => true,
                PlayNowMode::Custom => !free_skate,
                PlayNowMode::Freeskate => free_skate,
            };
        if !consistent {
            (self.log)(&format!("connection {id} searched inconsistently (mode {:?}, type {})", play.mode, play.challenge_type));
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
            return;
        }
        if self.game_of(id).is_some() {
            self.leave_game(id, leave::QUIT, now);
        }
        let ranked = play.ranked && !play.private && !free_skate;
        // A matchmaking-shadowbanned player finds no game: a Join makes a game of its own.
        let shadowbanned = self.matchmaking_shadowbans.contains(address);
        if shadowbanned && !play.create && !play.private {
            (self.log)(&format!("{name} searched, matchmaking-shadowbanned: offered no game"));
        }
        let content = self.connections.get(&id).and_then(|c| c.user.as_ref()).and_then(|user| user.content.as_ref());
        let found = if play.create || play.private || shadowbanned {
            None
        } else {
            // A game whose location is changing is matched on where it is going.
            let mut candidates: Vec<&Game> = self
                .games
                .values()
                .filter(|game| {
                    let attributes = game.upcoming_attributes();
                    attributes.game_version == version
                        && !attributes.private
                        && attributes.ranked == ranked
                        && !game.members.is_empty()
                        && !game.full()
                        && !game.kicked.contains(&address)
                        && !self.shadowbanned_member(game)
                        && game.activity.is_none()
                        && game.tournament.is_none()
                        && content.is_none_or(|content| content.contains(&attributes.challenge_key))
                        && match play.mode {
                            PlayNowMode::Quick => ranked || attributes.challenge_type != challenge::ONLINE_FREE_SKATE,
                            PlayNowMode::Custom | PlayNowMode::Freeskate => {
                                attributes.challenge_type == play.challenge_type
                                    && play.challenge_key.is_none_or(|key| key == attributes.challenge_key)
                            }
                        }
                })
                .collect();
            // The fuller game first, then the older.
            candidates.sort_by_key(|game| (std::cmp::Reverse(game.members.len()), game.id));
            candidates.first().map(|game| game.id)
        };
        let location = play.challenge_key.unwrap_or(play.fallback_key);
        let game = match found {
            Some(game) => game,
            None if play.mode == PlayNowMode::Quick || location == 0 => {
                self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
                return;
            }
            None => {
                let game = next_id(&mut self.next_game, |id| self.games.contains_key(&id));
                let session = self.random.next_u32();
                let code = self.new_lobby_code();
                self.games.insert(
                    game,
                    Game {
                        id: game,
                        attributes: GameAttributes {
                            game_version: version,
                            challenge_type: play.challenge_type,
                            challenge_key: location,
                            private: play.private,
                            max_players: u8::try_from(MAX_PLAYERS).unwrap_or(u8::MAX),
                            ranked,
                        },
                        members: Vec::new(),
                        host: None,
                        phase: GamePhase::LobbySkate,
                        session,
                        change: None,
                        kicked: BTreeSet::new(),
                        proposal: None,
                        activity: None,
                        infinite_rounds: false,
                        round_lock: 0,
                        custom_physics: false,
                        proposals: true,
                        challenge_proposal: None,
                        proposed: 0,
                        ended: None,
                        joining: None,
                        left_challenge: BTreeSet::new(),
                        left_addresses: BTreeSet::new(),
                        code,
                        end_again: false,
                        restarted: false,
                        tournament: None,
                        recorded: None,
                    },
                );
                self.record_place(game);
                (self.log)(&format!("game {game} created: type {} challenge {location:016x}", play.challenge_type));
                game
            }
        };
        self.join(id, user_id, game, now, false);
    }

    /// A lobby code no game has (PC port addition).
    fn new_lobby_code(&mut self) -> u32 {
        loop {
            let code = lobby_code::FIRST + self.random.next_u32() % (lobby_code::LAST - lobby_code::FIRST + 1);
            if !self.games.values().any(|game| game.code == code) {
                return code;
            }
        }
    }

    /// The Online options' Join By Code (PC port addition): the game with the code, private or
    /// not, where the player's game can play it (its version and challenge) and it has room; else
    /// `PlayNowResult` says why. A code no game has is a search that found none; a game that
    /// would not take the player in (its host kicked one from the address, or a shadowban) reads
    /// the same.
    fn join_by_code(&mut self, id: u32, user_id: u64, code: u32, now: Instant) {
        let Some((version, content)) = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| (user.version.clone(), user.content.clone())) else { return };
        let Some(address) = self.address(id) else { return };
        let found = self.games.values().find(|game| lobby_code::valid(code) && game.code == code && !game.members.is_empty());
        let Some(game) = found else {
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
            return;
        };
        let game_id = game.id;
        if self.game_of(id) == Some(game_id) {
            return;
        }
        let attributes = game.upcoming_attributes();
        let refused = attributes.game_version != version || attributes.ranked || (game.tournament.is_some() && !self.connections[&id].tournaments) || content.is_some_and(|content| !content.contains(&attributes.challenge_key));
        let hidden = game.kicked.contains(&address) || self.matchmaking_shadowbans.contains(address) || self.shadowbanned_member(game);
        let result = if hidden {
            play_now::NO_MATCH
        } else if refused {
            play_now::REFUSED
        } else if game.activity.is_some() {
            play_now::BUSY
        } else if game.full() {
            play_now::FULL
        } else {
            play_now::JOINED
        };
        if result != play_now::JOINED {
            self.send(id, &ServerMessage::PlayNowResult { result });
            return;
        }
        if self.game_of(id).is_some() {
            self.leave_game(id, leave::QUIT, now);
        }
        let name = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| user.name.clone()).unwrap_or_default();
        (self.log)(&format!("{name} joins game {game_id} by its lobby code"));
        self.join(id, user_id, game_id, now, true);
    }

    /// Sends the game's lobby code to its host (PC port addition).
    fn send_lobby_code(&mut self, game_id: u32) {
        let Some(game) = self.games.get(&game_id) else { return };
        let Some(connection) = game.host().and_then(|host| game.member(host)).map(|member| member.connection) else { return };
        let code = game.code;
        self.send(connection, &ServerMessage::LobbyCode { code });
    }

    /// Whether the lobby browser lists a game to a player of `version` at `address`: public,
    /// unranked, of the version, wherever a location change is taking it, not one whose host
    /// kicked a player from the address, with no freeskate activity under way, at a challenge the
    /// player's build has (`content`), and with neither the player nor a member
    /// matchmaking-shadowbanned (PC port additions); a tournament's game only to a connection that
    /// has them (`tournaments`).
    fn listed(&self, game: &Game, version: &str, address: IpAddr, content: Option<&BTreeSet<u64>>, tournaments: bool) -> Option<GameAttributes> {
        let attributes = game.upcoming_attributes();
        (attributes.game_version == version
            && (tournaments || game.tournament.is_none())
            && !attributes.private
            && !attributes.ranked
            && !game.members.is_empty()
            && !game.kicked.contains(&address)
            && game.activity.is_none()
            && content.is_none_or(|content| content.contains(&attributes.challenge_key))
            && !self.matchmaking_shadowbans.contains(address)
            && !self.shadowbanned_member(game))
        .then_some(attributes)
    }

    /// Whether a member of the game plays from a matchmaking-shadowbanned address (PC port
    /// addition): matchmaking and the lobby browser then offer the game to no one, and the
    /// statistics leave it out.
    fn shadowbanned_member(&self, game: &Game) -> bool {
        !self.matchmaking_shadowbans.is_empty()
            && game.members.iter().any(|member| self.address(member.connection).is_some_and(|address| self.matchmaking_shadowbans.contains(address)))
    }

    /// The lobby browser's listing (PC port addition): every game it lists to the player, the
    /// ones with room first, then the fuller and the older.
    fn lobbies(&self, id: u32) -> Vec<LobbyInfo> {
        let Some(user) = self.connections.get(&id).and_then(|c| c.user.as_ref()) else { return Vec::new() };
        let Some(address) = self.address(id) else { return Vec::new() };
        let tournaments = self.connections[&id].tournaments;
        let mut lobbies: Vec<(&Game, GameAttributes)> = self
            .games
            .values()
            .filter_map(|game| Some((game, self.listed(game, &user.version, address, user.content.as_ref(), tournaments)?)))
            .collect();
        lobbies.sort_by_key(|(game, _)| (game.full(), std::cmp::Reverse(game.members.len()), game.id));
        lobbies
            .into_iter()
            .take(MAX_LOBBIES)
            .map(|(game, attributes)| LobbyInfo {
                game: game.id,
                challenge_type: attributes.challenge_type,
                challenge_key: attributes.challenge_key,
                players: u8::try_from(game.members.len()).unwrap_or(u8::MAX),
                max_players: attributes.max_players,
                phase: game.phase_code(),
                names: game.names(),
            })
            .collect()
    }

    /// The lobby browser's A (PC port addition): the game, if the browser still lists it and it
    /// has room; else `PlayNowResult` says why, as matchmaking would.
    fn join_lobby(&mut self, id: u32, user_id: u64, game_id: u32, now: Instant) {
        if self.game_of(id) == Some(game_id) {
            return;
        }
        if self.game_of(id).is_some() {
            self.leave_game(id, leave::QUIT, now);
        }
        let Some((version, content)) = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| (user.version.clone(), user.content.clone())) else { return };
        let Some(address) = self.address(id) else { return };
        let tournaments = self.connections[&id].tournaments;
        let full = self.games.get(&game_id).filter(|game| self.listed(game, &version, address, content.as_ref(), tournaments).is_some()).map(Game::full);
        match full {
            None => self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH }),
            Some(true) => self.send(id, &ServerMessage::PlayNowResult { result: play_now::FULL }),
            Some(false) => self.join(id, user_id, game_id, now, false),
        }
    }

    /// Puts the player in the game; `by_code`: through its lobby code, which a private game
    /// takes too (PC port addition).
    fn join(&mut self, id: u32, user_id: u64, game_id: u32, now: Instant, by_code: bool) {
        let Some(name) = self.connections.get(&id).and_then(|c| c.user.as_ref()).map(|user| user.name.clone()) else { return };
        let Some(address) = self.address(id) else { return };
        let shadowbanned = self.matchmaking_shadowbans.contains(address) || self.games.get(&game_id).is_some_and(|game| self.shadowbanned_member(game));
        let Some(game) = self.games.get_mut(&game_id) else { return };
        // A private game takes no one after the player who made it: matchmaking never offers one,
        // and nothing else may put a player in. PC port: but for its lobby code.
        if game.attributes.private && !game.members.is_empty() && !by_code {
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::FULL });
            return;
        }
        // Nor does a game take a player from an address its host kicked one from: matchmaking and
        // the lobby browser never offer it to one.
        if game.kicked.contains(&address) {
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
            return;
        }
        // Nor does a game with players take a matchmaking-shadowbanned player, or anyone while one
        // is in it: neither is offered it (PC port addition).
        if shadowbanned && !game.members.is_empty() {
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::NO_MATCH });
            return;
        }
        let Some(slot) = game.free_slot().filter(|_| !game.full()) else {
            self.send(id, &ServerMessage::PlayNowResult { result: play_now::FULL });
            return;
        };
        // The player who makes the game is its host.
        if game.host().is_none() {
            game.host = Some(user_id);
        }
        if game.one_up() && game.left_addresses.contains(&address) {
            game.left_challenge.insert(user_id);
        }
        game.members.push(Member {
            connection: id,
            user_id,
            name: name.clone(),
            slot,
            recipe: None,
            recipe_at: None,
            frames: FrameReceiver::default(),
            holds: HashMap::new(),
            acked_own: None,
            alive: now,
            frames_at: None,
            in_world: false,
            chat_sent: VecDeque::new(),
            bad_frames_logged: false,
            items: None,
            items_at: None,
            proposed_at: None,
        });
        let joined = ServerMessage::GameJoined {
            game: game_id,
            slot,
            attributes: game.upcoming_attributes(),
            players: game.players(),
            phase: game.phase_code(),
            participants: game.participants().to_vec(),
            host: game.host().unwrap_or(user_id),
        };
        let recipes: Vec<(u64, Arc<Vec<u8>>)> =
            game.members.iter().filter_map(|member| Some((member.user_id, Arc::clone(member.recipe.as_ref()?)))).collect();
        // The options the host set reach the joiner before any challenge it could load. Custom
        // Physics goes off or on, so a client learns the server has the option and offers it;
        // so do Proposals, after which a game that takes challenge proposals says so
        // (`challenge_proposal::READY`).
        let options: Vec<ServerMessage> = [
            game.infinite_rounds.then_some(ServerMessage::ChallengeOption { option: option::INFINITE_ROUNDS, value: 1 }),
            (game.round_lock != 0).then_some(ServerMessage::ChallengeOption { option: option::ROUND_LOCK, value: game.round_lock }),
            Some(ServerMessage::ChallengeOption { option: option::CUSTOM_PHYSICS, value: u32::from(game.custom_physics) }),
            Some(ServerMessage::ChallengeOption { option: option::PROPOSALS, value: u32::from(game.proposals) }),
        ]
        .into_iter()
        .flatten()
        .collect();
        // A freeskate activity being proposed is shown to the joiner too, whom it takes if its
        // skater is in the game's world by the start.
        let pending = game.proposal.as_ref().map(|pending| ServerMessage::GameProposal {
            kind: proposal::BROADCAST,
            activity: pending.activity,
            user_id: pending.proposer,
            timeout: millis(pending.deadline.saturating_duration_since(now)),
        });
        if let Some(connection) = self.connections.get_mut(&id)
            && let Some(user) = connection.user.as_mut()
        {
            user.game = Some(game_id);
        }
        self.send(id, &ServerMessage::PlayNowResult { result: play_now::JOINED });
        self.send(id, &joined);
        for option in &options {
            self.send(id, option);
        }
        for (owner, data) in recipes {
            self.send(id, &ServerMessage::Recipe { user_id: owner, data: data.to_vec() });
        }
        // The custom items of the members that have them, for a joiner that has the extension.
        self.send_manifests(id, game_id);
        if let Some(pending) = pending {
            self.send(id, &pending);
        }
        self.broadcast(game_id, &ServerMessage::PlayerJoin(PlayerInfo { user_id, slot, name: name.clone() }), Some(user_id));
        (self.log)(&format!("{name} joined game {game_id} in slot {slot}"));
        self.record(Event::Join { game: game_id, user: user_id });
        self.tournament_joined(game_id, user_id, now);
        if self.games.get(&game_id).and_then(Game::host) == Some(user_id) {
            self.send_lobby_code(game_id);
        }
    }

    fn leave_game(&mut self, id: u32, reason: u8, now: Instant) {
        self.items_leave(id);
        let Some(user_id) = self.user_id(id) else { return };
        let Some(game_id) = self.game_of(id) else { return };
        if let Some(user) = self.connections.get_mut(&id).and_then(|c| c.user.as_mut()) {
            user.game = None;
        }
        let address = self.address(id);
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let name = game.member(user_id).map(|member| member.name.clone()).unwrap_or_default();
        if game.one_up() && (game.participants().contains(&user_id) || game.left_challenge.contains(&user_id)) {
            game.left_challenge.insert(user_id);
            game.left_addresses.extend(address);
        }
        game.members.retain(|member| member.user_id != user_id);
        for member in &mut game.members {
            member.holds.remove(&user_id);
        }
        let empty = game.members.is_empty();
        self.record(Event::Leave { game: game_id, user: user_id, reason });
        if empty {
            self.games.remove(&game_id);
            self.record(Event::Close { game: game_id });
            (self.log)(&format!("{name} left game {game_id}, which closed"));
            return;
        }
        let Some(game) = self.games.get_mut(&game_id) else { return };
        // The host's leave hands the game to the next host, whom every member hears of after the
        // leave.
        let new_host = (game.host == Some(user_id)).then(|| game.next_host()).flatten();
        if let Some(host) = new_host {
            game.host = Some(host);
        }
        let host_name = new_host.and_then(|host| game.member(host)).map(|member| member.name.clone());
        (self.log)(&format!("{name} left game {game_id} (reason {reason})"));
        self.broadcast(game_id, &ServerMessage::PlayerLeave { user_id, reason }, None);
        if let Some(host) = new_host {
            (self.log)(&format!("game {game_id}'s host is now {}", host_name.unwrap_or_default()));
            self.broadcast(game_id, &ServerMessage::HostChanged { user_id: host }, None);
            self.send_lobby_code(game_id);
        }
        self.tournament_left(game_id, user_id, reason == leave::KICKED_BY_HOST, now);
        self.remove_participant(game_id, user_id, now);
    }

    fn drop_connection(&mut self, id: u32, reason: u8, now: Instant) {
        self.leave_game(id, reason, now);
        if let Some(mut connection) = self.connections.remove(&id) {
            if let Some(user) = &connection.user {
                self.record(Event::SignOut { user: user.id, reason });
            }
            self.by_addr.remove(&connection.addr);
            if let Some(datagram) = connection.endpoint.disconnect_datagram(reason) {
                self.outgoing.push((connection.addr, datagram));
            }
            (self.log)(&format!("connection {id} closed (reason {reason})"));
        }
    }

    fn is_host(&self, game: u32, user_id: u64) -> bool {
        self.games.get(&game).and_then(Game::host) == Some(user_id)
    }

    fn game_message(&mut self, game_id: u32, user_id: u64, message: ClientMessage, now: Instant) {
        match message {
            // The game sends its skater as it enters the world, and again as the player leaves the
            // pre-game Edit Skater (PC port addition): the new one replaces it for every member
            // and for later joiners. One closer than RECIPE_SPACING to the last is dropped, so no
            // member can keep the others building skaters.
            ClientMessage::Recipe(data) => {
                let data = Arc::new(data);
                let Some(member) = self.games.get_mut(&game_id).and_then(|game| game.member_mut(user_id)) else { return };
                if member.recipe_at.is_some_and(|at| now.saturating_duration_since(at) < RECIPE_SPACING) {
                    return;
                }
                let changed = member.recipe.replace(Arc::clone(&data)).is_some();
                member.recipe_at = Some(now);
                let name = member.name.clone();
                self.broadcast(game_id, &ServerMessage::Recipe { user_id, data: data.to_vec() }, Some(user_id));
                if changed {
                    (self.log)(&format!("{name} changed skater in game {game_id}"));
                } else {
                    self.mark_in_world(game_id, user_id);
                }
            }
            ClientMessage::Chat(text) => self.chat(game_id, user_id, text, now),
            ClientMessage::GameRequest { request, value } => self.game_request(game_id, user_id, request, value, now),
            ClientMessage::ResetAttributes(attributes) => {
                if self.is_host(game_id, user_id) {
                    let attributes = self.games.get(&game_id).is_some_and(|game| game.tournament.is_none()).then_some(attributes);
                    self.next_challenge(game_id, attributes, now);
                }
            }
            // No change of location while a freeskate activity is proposed (`HubStateOnlineHost::
            // OnEvent` offers Host Options only without a proposal). The host's change overrides
            // a challenge its members vote on, as Skate 3's game server has it
            // (`challenge_proposal::OVERRIDDEN`).
            ClientMessage::RequestChange { challenge_type, challenge_key } => {
                let Some(game) = self.games.get(&game_id) else { return };
                if game.host() != Some(user_id) || !matches!(game.phase, GamePhase::LobbySkate) || game.change.is_some() || game.proposal.is_some() || game.tournament_runs() {
                    return;
                }
                self.end_challenge_proposal(game_id, challenge_proposal::OVERRIDDEN);
                self.begin_change(game_id, challenge_type, challenge_key, now);
            }
            ClientMessage::GameProposal { kind: proposal::PROPOSE, activity } => self.propose_activity(game_id, user_id, activity, now),
            ClientMessage::GameProposal { kind: proposal::ACCEPT, activity } => self.accept_activity(game_id, user_id, activity, now),
            ClientMessage::ChallengeProposal { kind: challenge_proposal::PROPOSE, challenge_type, challenge_key, .. } => {
                self.propose_challenge(game_id, user_id, challenge_type, challenge_key, now);
            }
            ClientMessage::ChallengeProposal { kind: challenge_proposal::ACCEPT, id, .. } => self.vote_on_challenge(game_id, user_id, id, true, now),
            ClientMessage::ChallengeProposal { kind: challenge_proposal::DECLINE, id, .. } => self.vote_on_challenge(game_id, user_id, id, false, now),
            ClientMessage::ChallengeLoaded => {
                if let Some(GamePhase::Loading { participants, loaded, .. }) = self.games.get_mut(&game_id).map(|game| &mut game.phase)
                    && participants.contains(&user_id)
                {
                    loaded.insert(user_id);
                }
                self.advance(game_id, now);
            }
            // A participant waits at one sync point at a time, so its arrivals hold at most one
            // round open.
            ClientMessage::SyncPoint { round } => {
                if let Some(GamePhase::Challenge { participants, rounds, .. }) = self.games.get_mut(&game_id).map(|game| &mut game.phase)
                    && participants.contains(&user_id)
                    && !rounds.values().any(|(arrived, _)| arrived.contains(&user_id))
                {
                    rounds.entry(round).or_insert_with(|| (BTreeSet::new(), now + SYNC_TIMEOUT)).0.insert(user_id);
                }
                self.advance(game_id, now);
            }
            ClientMessage::Complete => {
                if let Some(GamePhase::Challenge { participants, complete, deadline, .. }) = self.games.get_mut(&game_id).map(|game| &mut game.phase)
                    && participants.contains(&user_id)
                {
                    complete.insert(user_id);
                    deadline.get_or_insert(now + RESULTS_TIMEOUT);
                }
                self.advance(game_id, now);
            }
            ClientMessage::Results(result) => {
                if let Some(GamePhase::Challenge { participants, results, .. }) = self.games.get_mut(&game_id).map(|game| &mut game.phase)
                    && participants.contains(&user_id)
                {
                    results.insert(user_id, result);
                }
                self.advance(game_id, now);
            }
            ClientMessage::Facts { tick, stint, mut notes, data } => {
                let Some(game) = self.games.get(&game_id) else { return };
                let Some(slot) = game.member(user_id).map(|member| member.slot) else { return };
                game.keep_true_notes(&mut notes);
                self.relay_to_participants(game_id, user_id, &ServerMessage::Facts { slot, tick, stint, notes, data });
            }
            ClientMessage::Vote { score } => self.relay_to_participants(game_id, user_id, &ServerMessage::Vote { user_id, score }),
            // Leave Challenge (PC port addition): the challenge goes on without the participant,
            // as without one who left the game, and the participant waits in its pre-game lobby
            // with the members in lobby skate.
            ClientMessage::LeaveChallenge => {
                let Some(game) = self.games.get(&game_id) else { return };
                if !game.participants().contains(&user_id) {
                    return;
                }
                let name = game.member(user_id).map(|member| member.name.clone()).unwrap_or_default();
                (self.log)(&format!("{name} left game {game_id}'s challenge"));
                if let Some(game) = self.games.get_mut(&game_id) {
                    game.left_challenge.insert(user_id);
                }
                self.broadcast(game_id, &ServerMessage::ChallengeLeave { user_id }, None);
                self.tournament_left_challenge(game_id, user_id);
                self.remove_participant(game_id, user_id, now);
            }
            ClientMessage::Stalled { user_id: stalled, tick } => self.stalled(game_id, user_id, stalled, tick, now),
            ClientMessage::Carry { session, data } => self.restart_with(game_id, user_id, session, data, now),
            ClientMessage::EnterChallenge => self.enter_challenge(game_id, user_id),
            _ => {}
        }
    }

    /// Enter Challenge (PC port addition): a member who left the Spot Battle in play, or was taken
    /// out of it, joins it again at its next turn, as a member who joins the game during it does
    /// (`announce_joiners`). Once its host has ended it, or every participant has completed it,
    /// it takes no one in, and the member waits for its end. A battle loading again for a joiner
    /// takes the member in at its next turn after the load.
    fn enter_challenge(&mut self, game_id: u32, user_id: u64) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let open = match game.phase {
            GamePhase::Loading { .. } => !game.end_again,
            GamePhase::Challenge { all_complete, .. } => !all_complete && game.ended != Some(game.session),
            _ => false,
        };
        if !open || !game.spot_battle() || game.tournament.is_some() || game.participants().contains(&user_id) || !game.left_challenge.remove(&user_id) {
            return;
        }
        let name = game.member(user_id).map(|member| member.name.clone()).unwrap_or_default();
        (self.log)(&format!("{name} entered game {game_id}'s challenge again"));
        self.announce_joiners(game_id);
    }

    /// A S.K.A.T.E. participant's report that its round waits for another's facts at a tick (PC
    /// port addition): once every other participant, at least two of them, has reported the same
    /// player at the same tick within [`STALL_REPORT_FRESH`], that player's game has parted from
    /// theirs (whose set trick a player copied decides whose turn comes next, so a game that
    /// parted holds every round), and the challenge goes on without the player as after Leave
    /// Challenge. Each participant counts once, by the connection it signed in on. Every console
    /// then disconnects the player at the same tick: the facts the player sent before reach every
    /// one of them ahead of the leave, and none after it.
    fn stalled(&mut self, game_id: u32, reporter: u64, stalled: u64, tick: u32, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        if game.attributes.challenge_type != challenge::SKATE {
            return;
        }
        let GamePhase::Challenge { participants, stalls, .. } = &mut game.phase else { return };
        if reporter == stalled || !participants.contains(&reporter) || !participants.contains(&stalled) {
            return;
        }
        stalls.insert(reporter, (stalled, tick, now));
        let others: Vec<u64> = participants.iter().copied().filter(|&participant| participant != stalled).collect();
        let waiting = |participant: &u64| {
            stalls.get(participant).is_some_and(|&(player, at, when)| player == stalled && at == tick && now.saturating_duration_since(when) <= STALL_REPORT_FRESH)
        };
        if others.len() < 2 || !others.iter().all(waiting) {
            return;
        }
        stalls.clear();
        let name = game.member(stalled).map(|member| member.name.clone()).unwrap_or_default();
        (self.log)(&format!("{name} left game {game_id}'s challenge: every other player's round waited on their facts at tick {tick}"));
        game.left_challenge.insert(stalled);
        self.broadcast(game_id, &ServerMessage::ChallengeLeave { user_id: stalled }, None);
        self.remove_participant(game_id, stalled, now);
    }

    /// A member is in the game's world once the server holds both its recipe and a replay frame,
    /// the moment the other members can see its skater: `ChatEnabled` tells it.
    fn mark_in_world(&mut self, game_id: u32, user_id: u64) {
        let Some(member) = self.games.get_mut(&game_id).and_then(|game| game.member_mut(user_id)) else { return };
        if member.in_world || member.recipe.is_none() || member.acked_own.is_none() {
            return;
        }
        member.in_world = true;
        let connection = member.connection;
        self.send(connection, &ServerMessage::ChatEnabled);
        self.announce_joiners(game_id);
    }

    /// A Spot Battle or 1-Up in play takes in the members waiting to join it (PC port addition,
    /// user request), where the original left them in its pre-game lobby until its end: its
    /// participants hear that one waits (`ChallengeJoining`), once a challenge, and the first
    /// whose challenge ends a turn or run sends the challenge's state (`ClientMessage::Carry`),
    /// from which the server starts it again with the waiting members in it (`restart_with`).
    fn announce_joiners(&mut self, game_id: u32) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let playing = matches!(game.phase, GamePhase::Challenge { all_complete: false, .. });
        if !playing || !game.takes_joiners() || game.joining == Some(game.session) || game.joiners().is_empty() {
            return;
        }
        game.joining = Some(game.session);
        let session = game.session;
        let connections: Vec<u32> = game.participants().iter().filter_map(|&participant| game.member(participant)).map(|member| member.connection).collect();
        (self.log)(&format!("game {game_id}: a player waits to join challenge {session}"));
        for connection in connections {
            self.send(connection, &ServerMessage::ChallengeJoining);
        }
    }

    /// `ClientMessage::Carry` (PC port addition): the battle's state at the turn it has just
    /// ended, or the 1-Up's where its next run was about to be set up, from the first
    /// participant to get there. The challenge loads again, a new challenge of the game, for its
    /// participants and every member waiting to join it, after `data` for all of them to start
    /// from. The console that sent it holds its challenge there, so the restart comes even if
    /// the waiting member has left since. A battle its host had ended is ended again once it
    /// has started.
    fn restart_with(&mut self, game_id: u32, user_id: u64, session: u32, data: Vec<u8>, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        if session != game.session
            || game.joining != Some(session)
            || !matches!(game.phase, GamePhase::Challenge { all_complete: false, .. })
            || !game.participants().contains(&user_id)
        {
            return;
        }
        let mut participants = game.participants().to_vec();
        let joiners = game.joiners();
        participants.extend(&joiners);
        participants.truncate(MAX_PLAYERS);
        game.end_again = game.ended == Some(session);
        game.restarted = true;
        game.session = game.session.wrapping_add(1);
        game.joining = None;
        let session = game.session;
        let slots = game.slots(&participants);
        let count = participants.len();
        game.phase = GamePhase::Loading { participants, loaded: BTreeSet::new(), deadline: now + LOAD_TIMEOUT };
        let seed = self.random.next_u32();
        (self.log)(&format!("game {game_id}: challenge {session} loading, the challenge before it with {} more, {count} in all", joiners.len()));
        self.broadcast(game_id, &ServerMessage::ChallengeCarry(data), None);
        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, seed, session, participants: slots, activity: 0 }, None);
    }

    /// A member's chat line, to every member of its game (the sender too). The game is the one
    /// the server put the member in, so no line reaches another game; a line the game's prompt
    /// cannot make drops the connection; one sent before `ChatEnabled`, past the flood limit or
    /// holding a word of the server's list is dropped, and a chat-shadowbanned member's comes back
    /// to it alone.
    fn chat(&mut self, game_id: u32, user_id: u64, text: String, now: Instant) {
        let Some(member) = self.games.get_mut(&game_id).and_then(|game| game.member_mut(user_id)) else { return };
        if !valid_chat(&text) {
            let (connection, name) = (member.connection, member.name.clone());
            (self.log)(&format!("{name} sent a chat line the game cannot make ({} bytes): connection {connection} dropped", text.len()));
            self.drop_connection(connection, leave::KICKED_FOR_CHAT, now);
            return;
        }
        if !member.in_world {
            return;
        }
        while member.chat_sent.front().is_some_and(|&sent| now.saturating_duration_since(sent) >= CHAT_WINDOW) {
            member.chat_sent.pop_front();
        }
        if member.chat_sent.len() >= CHAT_LINES {
            return;
        }
        member.chat_sent.push_back(now);
        let (name, connection) = (member.name.clone(), member.connection);
        if self.words.holds_word(&text) {
            (self.log)(&format!("chat in game {game_id} from {name} held back: it holds a listed word"));
            self.record(Event::Chat { game: game_id, user: user_id, text, fate: Fate::Held });
            return;
        }
        // A chat-shadowbanned member sees its line go through, as any line does; no one else sees
        // it (PC port addition).
        if self.address(connection).is_some_and(|address| self.chat_shadowbans.contains(address)) {
            (self.log)(&format!("chat in game {game_id} from {name}, chat-shadowbanned, to them alone: {text}"));
            self.record(Event::Chat { game: game_id, user: user_id, text: text.clone(), fate: Fate::Alone });
            self.send(connection, &ServerMessage::Chat { user_id, text });
            return;
        }
        (self.log)(&format!("chat in game {game_id} from {name}: {text}"));
        self.record(Event::Chat { game: game_id, user: user_id, text: text.clone(), fate: Fate::Sent });
        self.broadcast(game_id, &ServerMessage::Chat { user_id, text }, None);
    }

    /// A participant's facts or vote, to the challenge's other participants.
    fn relay_to_participants(&mut self, game_id: u32, user_id: u64, message: &ServerMessage) {
        let Some(game) = self.games.get(&game_id) else { return };
        if !matches!(game.phase, GamePhase::Challenge { .. }) || !game.participants().contains(&user_id) {
            return;
        }
        let targets: Vec<u32> = game
            .members
            .iter()
            .filter(|member| member.user_id != user_id && game.participants().contains(&member.user_id))
            .map(|member| member.connection)
            .collect();
        let bytes = message.encode();
        for target in targets {
            if let Some(connection) = self.connections.get_mut(&target) {
                connection.endpoint.send_reliable(&bytes);
            }
        }
    }

    /// Loads the game's challenge, from lobby skate, for these of its members.
    fn load_challenge(&mut self, game_id: u32, participants: Vec<u64>, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let seed = self.random.next_u32();
        game.session = game.session.wrapping_add(1);
        game.left_challenge.clear();
        game.left_addresses.clear();
        game.end_again = false;
        game.restarted = false;
        let session = game.session;
        let slots = game.slots(&participants);
        game.phase = GamePhase::Loading { participants, loaded: BTreeSet::new(), deadline: now + LOAD_TIMEOUT };
        (self.log)(&format!("game {game_id}: challenge {session} loading"));
        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, seed, session, participants: slots, activity: 0 }, None);
    }

    fn game_request(&mut self, game_id: u32, user_id: u64, kind: u8, value: u64, now: Instant) {
        if !self.is_host(game_id, user_id) {
            return;
        }
        // A tournament starts and ends its matches itself, under the stock options.
        if self.games.get(&game_id).is_some_and(|game| game.tournament.is_some())
            && (matches!(kind, request::START_GAME | request::END_CHALLENGE)
                || (kind == request::SET_CHALLENGE_OPTION && value & 0xff != u64::from(option::CUSTOM_PHYSICS)))
        {
            return;
        }
        match kind {
            // FrontEndState_OnlineHubMenu::GoToStartChallenge 0x826617a0: two participants (one
            // for Spot Battle, Hall of Meat and Death Race, `challenge::min_participants`), the members in the
            // game's world; one still on its way in stays in lobby skate, apart. No challenge
            // starts while the location changes. The start overrides a challenge the members
            // vote on (`challenge_proposal::OVERRIDDEN`), which is lobby skate's.
            request::START_GAME => {
                let Some(game) = self.games.get(&game_id) else { return };
                let participants: Vec<u64> = game.members.iter().filter(|member| member.in_world).map(|member| member.user_id).collect();
                if !matches!(game.phase, GamePhase::LobbySkate)
                    || participants.len() < challenge::min_participants(game.attributes.challenge_type)
                    || game.attributes.challenge_type == challenge::ONLINE_FREE_SKATE
                    || game.change.is_some()
                {
                    return;
                }
                self.end_challenge_proposal(game_id, challenge_proposal::OVERRIDDEN);
                self.load_challenge(game_id, participants, now);
            }
            request::CHANGE_PRIVATE_STATUS => {
                let Some(game) = self.games.get_mut(&game_id) else { return };
                if game.attributes.private == (value != 0) {
                    return;
                }
                game.attributes.private = value != 0;
                if game.attributes.private {
                    game.attributes.ranked = false;
                }
                self.broadcast(game_id, &ServerMessage::PrivacyChanged { private: value != 0 }, None);
            }
            request::KICK_PLAYER => {
                let Some((target, name)) = self.games.get(&game_id).and_then(|game| game.member(value)).map(|member| (member.connection, member.name.clone())) else { return };
                if value == user_id {
                    return;
                }
                // The kicked player's address stays out of the game, under any name (PC port
                // addition).
                if let Some(address) = self.address(target)
                    && let Some(game) = self.games.get_mut(&game_id)
                {
                    game.kicked.insert(address);
                    (self.log)(&format!("game {game_id}'s host kicked {name}: the game takes no one from {address} again"));
                }
                self.send(target, &ServerMessage::Kicked { reason: leave::KICKED_BY_HOST });
                self.leave_game(target, leave::KICKED_BY_HOST, now);
            }
            // PC port addition: the host's Challenge Options. An option changes in lobby skate
            // only: each member hears it before the load of any challenge it could play (its
            // messages come in order), so every console runs a challenge under the same options.
            request::SET_CHALLENGE_OPTION => {
                let Some(game) = self.games.get_mut(&game_id) else { return };
                let (kind, setting) = (u8::try_from(value & 0xff).unwrap_or(0), value >> 8);
                // Custom Physics and Proposals are the game's: the host sets them in any phase.
                if !matches!(kind, option::CUSTOM_PHYSICS | option::PROPOSALS) && !matches!(game.phase, GamePhase::LobbySkate) {
                    return;
                }
                let told = match kind {
                    option::INFINITE_ROUNDS => {
                        let on = setting != 0;
                        if game.attributes.challenge_type != challenge::OWN_THE_SPOT || game.infinite_rounds == on {
                            return;
                        }
                        game.infinite_rounds = on;
                        (self.log)(&format!("game {game_id}'s host turned infinite rounds {}", if on { "on" } else { "off" }));
                        u32::from(on)
                    }
                    // A 1-Up's Round Lock, not while the game changes to another challenge, whose
                    // request has let it go.
                    option::ROUND_LOCK => {
                        let Some(round) = u32::try_from(setting).ok().filter(|&round| round <= option::MAX_ROUND_LOCK) else { return };
                        if game.attributes.challenge_type != challenge::ONE_UP || game.change.is_some() || game.round_lock == round {
                            return;
                        }
                        game.round_lock = round;
                        (self.log)(&format!("game {game_id}'s host set the round lock to {round}"));
                        round
                    }
                    option::CUSTOM_PHYSICS => {
                        let on = setting != 0;
                        if game.custom_physics == on {
                            return;
                        }
                        game.custom_physics = on;
                        (self.log)(&format!("game {game_id}'s host turned custom physics {}", if on { "on" } else { "off" }));
                        u32::from(on)
                    }
                    // Skate 3's `GameRequest` 0xC ("Changing AllowProposals").
                    option::PROPOSALS => {
                        let on = setting != 0;
                        if game.proposals == on {
                            return;
                        }
                        game.proposals = on;
                        (self.log)(&format!("game {game_id}'s host turned challenge proposals {}", if on { "on" } else { "off" }));
                        u32::from(on)
                    }
                    _ => return,
                };
                // Turned off, the proposal open ends with them.
                if kind == option::PROPOSALS && told == 0 {
                    self.end_challenge_proposal(game_id, challenge_proposal::OVERRIDDEN);
                }
                self.broadcast(game_id, &ServerMessage::ChallengeOption { option: kind, value: told }, None);
            }
            // PC port addition: the host ends the challenge in play, of any type, once. A Spot
            // Battle in play ends at its next turn as its last round's end does: every member
            // hears it, and the participants' consoles carry it to the tick they all end at. One
            // loading again for a joiner is ended again as it starts. Any other challenge, and a
            // challenge still loading, goes back to lobby skate at once, as one every participant
            // left does: every member hears the end, then the reset. A challenge every participant
            // has completed ends by itself.
            request::END_CHALLENGE => {
                let Some(game) = self.games.get_mut(&game_id) else { return };
                let session = game.session;
                if game.ended == Some(session) {
                    return;
                }
                let spot_battle = game.spot_battle();
                match game.phase {
                    GamePhase::Challenge { all_complete: false, .. } if spot_battle => {
                        game.ended = Some(session);
                        (self.log)(&format!("game {game_id}'s host ended challenge {session}"));
                        self.broadcast(game_id, &ServerMessage::ChallengeEnded, None);
                    }
                    GamePhase::Loading { .. } if spot_battle && game.restarted => {
                        if !game.end_again {
                            game.end_again = true;
                            (self.log)(&format!("game {game_id}'s host ended challenge {session} as it loads again"));
                        }
                    }
                    GamePhase::Loading { .. } | GamePhase::Challenge { all_complete: false, .. } => {
                        game.ended = Some(session);
                        game.phase = GamePhase::LobbySkate;
                        game.activity = None;
                        game.end_again = false;
                        (self.log)(&format!("game {game_id}'s host ended challenge {session}, back to lobby skate"));
                        self.broadcast(game_id, &ServerMessage::ChallengeEnded, None);
                        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
                    }
                    _ => {}
                }
            }
            // PC port addition: the host hands the game to another member, the host from now on
            // for every member, in any phase. A member no longer in the game (gone as the request
            // crossed its leave) leaves the host as it was, which the asker hears again: its game
            // stopped acting as the host when it asked.
            request::MAKE_HOST => {
                let Some(game) = self.games.get_mut(&game_id) else { return };
                let target = game.member(value).filter(|_| value != user_id).map(|member| member.name.clone());
                let Some(name) = target else {
                    if let Some(connection) = game.member(user_id).map(|member| member.connection) {
                        self.send(connection, &ServerMessage::HostChanged { user_id });
                    }
                    return;
                };
                game.host = Some(value);
                (self.log)(&format!("game {game_id}'s host handed it to {name}"));
                self.broadcast(game_id, &ServerMessage::HostChanged { user_id: value }, None);
                self.send_lobby_code(game_id);
            }
            _ => {}
        }
    }

    /// `GoToStartFreeskateActivity` 0x8266c728's `Message_GameProposal(PT_Propose)` (PC port
    /// addition: the original's game server is not in the game): in an online free skate's lobby
    /// skate, with no change of location counting down, no activity or challenge proposed and at
    /// least two members in its world, the proposer one of them, the activity is proposed to
    /// every member in its world (`PT_Broadcast`, with the time left to accept), the proposer
    /// having accepted.
    fn propose_activity(&mut self, game_id: u32, user_id: u64, activity: u64, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let invited: BTreeSet<u64> = game.in_world().into_iter().collect();
        if game.proposal.is_some() {
            return;
        }
        if game.attributes.challenge_type != challenge::ONLINE_FREE_SKATE
            || !matches!(game.phase, GamePhase::LobbySkate)
            || game.change.is_some()
            || game.challenge_proposal.is_some()
            || game.tournament.is_some()
            || activity == 0
            || !invited.contains(&user_id)
            || invited.len() < 2
        {
            // The proposer hears its proposal went nowhere, as one no one accepted does; with
            // another under way it hears that one's broadcast instead.
            if let Some(connection) = game.member(user_id).map(|member| member.connection) {
                self.send(connection, &ServerMessage::GameProposal { kind: proposal::TIMEOUT, activity, user_id: 0, timeout: 0 });
            }
            return;
        }
        let name = game.member(user_id).map(|member| member.name.clone()).unwrap_or_default();
        game.proposal = Some(Proposal {
            activity,
            proposer: user_id,
            invited,
            accepted: BTreeSet::from([user_id]),
            deadline: now + PROPOSAL_TIME,
            accepted_at: None,
        });
        (self.log)(&format!("{name} proposed the activity {} in game {game_id}", stats::challenge_name(activity)));
        let message = ServerMessage::GameProposal { kind: proposal::BROADCAST, activity, user_id, timeout: millis(PROPOSAL_TIME) };
        self.broadcast(game_id, &message, None);
    }

    /// `PT_Accept` of the proposed activity: every member hears who accepted it
    /// (`ID_ONLINE_EVENT_FREESKATE_ACCEPTED`), and it starts once every member it was proposed to
    /// has.
    fn accept_activity(&mut self, game_id: u32, user_id: u64, activity: u64, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(pending) = game.proposal.as_mut().filter(|pending| pending.activity == activity) else { return };
        if !pending.accepted.insert(user_id) {
            return;
        }
        let message = ServerMessage::GameProposal { kind: proposal::ACCEPT, activity, user_id, timeout: 0 };
        self.broadcast(game_id, &message, None);
        self.advance(game_id, now);
    }

    /// The proposed activity in lobby skate: the members it was proposed to who left no longer
    /// count; it ends unstarted (`PT_Timeout`) once its time runs out, its proposer leaves or
    /// fewer than two members are in the game's world. Once every member it was proposed to has
    /// accepted, it loads for every member in the game's world, waiting at most [`ARRIVAL_WAIT`]
    /// for those on their way in; a member not in it by then missed it (`PT_Missed`).
    fn advance_proposal(&mut self, game_id: u32, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        if !matches!(game.phase, GamePhase::LobbySkate) {
            return;
        }
        let in_world = game.in_world();
        let arriving = game.members.iter().any(|member| !member.in_world);
        let Some(pending) = game.proposal.as_mut() else { return };
        pending.invited.retain(|invited| game.members.iter().any(|member| member.user_id == *invited));
        let accepted = pending.invited.iter().all(|invited| pending.accepted.contains(invited));
        let activity = pending.activity;
        let over = !in_world.contains(&pending.proposer) || in_world.len() < 2 || (!accepted && now >= pending.deadline);
        if over {
            game.proposal = None;
            (self.log)(&format!("game {game_id}: the activity {} was not accepted", stats::challenge_name(activity)));
            self.broadcast(game_id, &ServerMessage::GameProposal { kind: proposal::TIMEOUT, activity, user_id: 0, timeout: 0 }, None);
            return;
        }
        if !accepted {
            return;
        }
        let since = *pending.accepted_at.get_or_insert(now);
        if arriving && now.saturating_duration_since(since) < ARRIVAL_WAIT {
            return;
        }
        game.proposal = None;
        game.activity = Some(activity);
        game.left_challenge.clear();
        game.left_addresses.clear();
        game.end_again = false;
        game.restarted = false;
        let seed = self.random.next_u32();
        game.session = game.session.wrapping_add(1);
        let session = game.session;
        let slots = game.slots(&in_world);
        let missed: Vec<u32> = game.members.iter().filter(|member| !in_world.contains(&member.user_id)).map(|member| member.connection).collect();
        game.phase = GamePhase::Loading { participants: in_world, loaded: BTreeSet::new(), deadline: now + LOAD_TIMEOUT };
        (self.log)(&format!("game {game_id}: the activity {} loading ({session})", stats::challenge_name(activity)));
        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, seed, session, participants: slots, activity }, None);
        for connection in missed {
            self.send(connection, &ServerMessage::GameProposal { kind: proposal::MISSED, activity, user_id: 0, timeout: 0 });
        }
    }

    /// `GameChange`: the game moves to the challenge once its countdown ends, as every member
    /// hears.
    fn begin_change(&mut self, game_id: u32, challenge_type: u8, challenge_key: u64, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        // The Round Lock is one 1-Up's: each member lets it go with this change, as here.
        if (challenge_type, challenge_key) != (game.attributes.challenge_type, game.attributes.challenge_key) {
            game.round_lock = 0;
        }
        game.change = Some((challenge_type, challenge_key, now + CHANGE_DELAY));
        let delay = millis(CHANGE_DELAY);
        self.broadcast(game_id, &ServerMessage::GameChange { challenge_type, challenge_key, delay }, None);
    }

    /// Whether the member on `connection` could accept a proposal of the challenge: its game
    /// takes challenge proposals and has the challenge (every challenge, before it has said
    /// which it has).
    fn can_accept(&self, connection: u32, challenge_key: u64) -> bool {
        self.connections.get(&connection).is_some_and(|connection| {
            connection.proposals && connection.user.as_ref().and_then(|user| user.content.as_ref()).is_none_or(|content| content.contains(&challenge_key))
        })
    }

    /// A message about the game's proposed challenge, to its voters whose game takes such
    /// messages; the others, who cannot vote, hear nothing of it.
    fn tell_voters(&mut self, game_id: u32, voters: &BTreeSet<u64>, message: &ServerMessage) {
        let Some(game) = self.games.get(&game_id) else { return };
        let targets: Vec<u32> = game.members.iter().filter(|member| voters.contains(&member.user_id)).map(|member| member.connection).collect();
        let bytes = message.encode();
        for target in targets {
            if let Some(connection) = self.connections.get_mut(&target).filter(|connection| connection.proposals) {
                connection.endpoint.send_reliable(&bytes);
            }
        }
    }

    /// The game's open challenge proposal, to a voter whose game has only now said it takes
    /// challenge proposals (its `READY` crossed the broadcast): the broadcast, with the time left.
    fn tell_open_challenge_proposal(&mut self, id: u32, user_id: u64, now: Instant) {
        let Some(pending) = self.game_of(id).and_then(|game| self.games.get(&game)).and_then(|game| game.challenge_proposal.as_ref()) else { return };
        if !pending.voters.contains(&user_id) {
            return;
        }
        let message = ServerMessage::ChallengeProposal {
            kind: challenge_proposal::BROADCAST,
            id: pending.id,
            challenge_type: pending.challenge_type,
            challenge_key: pending.challenge_key,
            user_id: pending.proposer,
            value: millis(pending.deadline.saturating_duration_since(now)),
        };
        self.send(id, &message);
    }

    /// A member proposes a challenge or location for the game to move to (PC port addition, as
    /// Skate 3's Online Challenge Map does: its game server's `Message_GameProposal(PT_Propose)`,
    /// TU3 0x82dcb190 and 0x82dc54b0). In lobby skate, while the host allows proposals, with no
    /// change of challenge counting down and nothing else proposed, it is proposed to the game's
    /// members (`BROADCAST`, with the time left to vote), the proposer having accepted: they are
    /// its voters, and it passes once more than half of them have accepted
    /// (`advance_challenge_proposal`). Any other is refused, the proposer hearing why
    /// (`REFUSED`): so is one that more than half of the voters could never accept, and one too
    /// soon after the member's last.
    fn propose_challenge(&mut self, game_id: u32, user_id: u64, challenge_type: u8, challenge_key: u64, now: Instant) {
        use challenge_proposal::refusal;
        let Some(game) = self.games.get(&game_id) else { return };
        let Some(member) = game.member(user_id) else { return };
        let (connection, name) = (member.connection, member.name.clone());
        let voters: BTreeSet<u64> = game.members.iter().map(|member| member.user_id).collect();
        let able = game.members.iter().filter(|member| self.can_accept(member.connection, challenge_key)).count();
        let refused = if !matches!(game.phase, GamePhase::LobbySkate) {
            Some(refusal::IN_CHALLENGE)
        } else if !game.proposals {
            Some(refusal::DISABLED)
        } else if game.change.is_some() {
            Some(refusal::MOVING)
        } else if game.challenge_proposal.is_some() || game.proposal.is_some() {
            Some(refusal::BUSY)
        } else if game.attributes.ranked || challenge_key == 0 || !member.in_world || !self.can_accept(connection, challenge_key) {
            Some(refusal::INVALID)
        } else if (challenge_type, challenge_key) == (game.attributes.challenge_type, game.attributes.challenge_key) {
            Some(refusal::ALREADY_THERE)
        } else if member.proposed_at.is_some_and(|at| now.saturating_duration_since(at) < CHALLENGE_PROPOSAL_SPACING) {
            Some(refusal::TOO_SOON)
        } else if able <= voters.len() / 2 {
            Some(refusal::TOO_FEW_VOTERS)
        } else {
            None
        };
        if let Some(reason) = refused {
            let message = ServerMessage::ChallengeProposal { kind: challenge_proposal::REFUSED, id: 0, challenge_type, challenge_key, user_id, value: u32::from(reason) };
            self.send(connection, &message);
            return;
        }
        let Some(game) = self.games.get_mut(&game_id) else { return };
        game.proposed = game.proposed.wrapping_add(1);
        let id = game.proposed;
        if let Some(member) = game.member_mut(user_id) {
            member.proposed_at = Some(now);
        }
        game.challenge_proposal = Some(ChallengeProposal {
            id,
            challenge_type,
            challenge_key,
            proposer: user_id,
            voters: voters.clone(),
            accepted: BTreeSet::from([user_id]),
            declined: BTreeSet::new(),
            deadline: now + CHALLENGE_PROPOSAL_TIME,
        });
        (self.log)(&format!("{name} proposed the challenge {} in game {game_id} to its {} members", stats::challenge_name(challenge_key), voters.len()));
        let message = ServerMessage::ChallengeProposal { kind: challenge_proposal::BROADCAST, id, challenge_type, challenge_key, user_id, value: millis(CHALLENGE_PROPOSAL_TIME) };
        self.tell_voters(game_id, &voters, &message);
        // A proposer alone in the game is more than half of its voters.
        self.advance_challenge_proposal(game_id, now);
    }

    /// A voter's `ACCEPT` or `DECLINE` of the proposal `id` names, while it is open: every voter
    /// hears who voted, and the proposal passes or ends as the votes then stand. A vote stands,
    /// and a game without the challenge cannot accept it.
    fn vote_on_challenge(&mut self, game_id: u32, user_id: u64, id: u32, accept: bool, now: Instant) {
        let Some(game) = self.games.get(&game_id) else { return };
        let Some(pending) = game.challenge_proposal.as_ref().filter(|pending| pending.id == id) else { return };
        let Some(connection) = game.member(user_id).map(|member| member.connection) else { return };
        if now >= pending.deadline || !pending.voters.contains(&user_id) || pending.accepted.contains(&user_id) || pending.declined.contains(&user_id) {
            return;
        }
        let (challenge_type, challenge_key, voters) = (pending.challenge_type, pending.challenge_key, pending.voters.clone());
        if accept && !self.can_accept(connection, challenge_key) {
            return;
        }
        let Some(pending) = self.games.get_mut(&game_id).and_then(|game| game.challenge_proposal.as_mut()) else { return };
        let kind = if accept {
            pending.accepted.insert(user_id);
            challenge_proposal::ACCEPT
        } else {
            pending.declined.insert(user_id);
            challenge_proposal::DECLINE
        };
        self.tell_voters(game_id, &voters, &ServerMessage::ChallengeProposal { kind, id, challenge_type, challenge_key, user_id, value: 0 });
        self.advance_challenge_proposal(game_id, now);
    }

    /// The proposed challenge in lobby skate (PC port addition; Skate 3's game server counts the
    /// votes the same way, TU3 0x82dc57a0 and 0x82dcddf8). The voters who left the game no
    /// longer count. Once more than half of its voters have accepted it, the game changes to it
    /// as by its host's change (`GameChange`). It ends unpassed (`TIMEOUT`) once its time runs
    /// out, its proposer leaves, or too few of the voters yet to vote could accept it for it to
    /// pass.
    fn advance_challenge_proposal(&mut self, game_id: u32, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(pending) = game.challenge_proposal.as_mut() else { return };
        pending.voters.retain(|voter| game.members.iter().any(|member| member.user_id == *voter));
        let voters = pending.voters.clone();
        pending.accepted.retain(|voter| voters.contains(voter));
        pending.declined.retain(|voter| voters.contains(voter));
        let (challenge_type, challenge_key) = (pending.challenge_type, pending.challenge_key);
        let needed = voters.len() / 2 + 1;
        let accepted = pending.accepted.len();
        let expired = now >= pending.deadline;
        let proposer_left = !voters.contains(&pending.proposer);
        let undecided: Vec<u32> = game
            .members
            .iter()
            .filter(|member| voters.contains(&member.user_id) && !pending.accepted.contains(&member.user_id) && !pending.declined.contains(&member.user_id))
            .map(|member| member.connection)
            .collect();
        let reachable = accepted + undecided.iter().filter(|&&connection| self.can_accept(connection, challenge_key)).count();
        if proposer_left {
            self.end_challenge_proposal(game_id, challenge_proposal::TIMEOUT);
        } else if accepted >= needed {
            if let Some(game) = self.games.get_mut(&game_id) {
                game.challenge_proposal = None;
            }
            (self.log)(&format!("game {game_id}: the proposed challenge {} passed, {accepted} of {} accepting", stats::challenge_name(challenge_key), voters.len()));
            self.begin_change(game_id, challenge_type, challenge_key, now);
        } else if expired || reachable < needed {
            self.end_challenge_proposal(game_id, challenge_proposal::TIMEOUT);
        }
    }

    /// Ends the game's proposed challenge unpassed, if one is open: its voters hear `kind`,
    /// `challenge_proposal::TIMEOUT` or `challenge_proposal::OVERRIDDEN`.
    fn end_challenge_proposal(&mut self, game_id: u32, kind: u8) {
        let Some(ended) = self.games.get_mut(&game_id).and_then(|game| game.challenge_proposal.take()) else { return };
        let why = if kind == challenge_proposal::OVERRIDDEN { "was overridden by the host" } else { "did not pass" };
        (self.log)(&format!("game {game_id}: the proposed challenge {} {why}", stats::challenge_name(ended.challenge_key)));
        let message = ServerMessage::ChallengeProposal { kind, id: ended.id, challenge_type: ended.challenge_type, challenge_key: ended.challenge_key, user_id: 0, value: 0 };
        self.tell_voters(game_id, &ended.voters, &message);
    }

    /// A participant left: the barriers stop waiting for them.
    fn remove_participant(&mut self, game_id: u32, user_id: u64, now: Instant) {
        if let Some(game) = self.games.get_mut(&game_id) {
            match &mut game.phase {
                GamePhase::Loading { participants, loaded, .. } => {
                    participants.retain(|participant| *participant != user_id);
                    loaded.remove(&user_id);
                }
                GamePhase::Challenge { participants, rounds, complete, results, stalls, .. } => {
                    participants.retain(|participant| *participant != user_id);
                    for (arrived, _) in rounds.values_mut() {
                        arrived.remove(&user_id);
                    }
                    complete.remove(&user_id);
                    results.remove(&user_id);
                    stalls.remove(&user_id);
                    stalls.retain(|_, &mut (stalled, _, _)| stalled != user_id);
                }
                GamePhase::Results { participants, .. } | GamePhase::NextChallenge { participants, .. } => {
                    participants.retain(|participant| *participant != user_id);
                }
                GamePhase::LobbySkate => {}
            }
        }
        self.advance(game_id, now);
    }

    /// Moves a game on once its barrier is met or timed out.
    fn advance(&mut self, game_id: u32, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let fewest = tournament::fewest(game.tournament.is_some(), game.attributes.challenge_type);
        match &mut game.phase {
            GamePhase::Loading { participants, loaded, deadline } => {
                let everyone = participants.iter().all(|participant| loaded.contains(participant));
                if !(everyone || now >= *deadline) {
                    return;
                }
                if let Some(tournament) = &mut game.tournament {
                    tournament.not_loaded(&participants.iter().copied().filter(|participant| !loaded.contains(participant)).collect::<Vec<_>>());
                }
                participants.retain(|participant| loaded.contains(participant));
                if participants.len() < fewest {
                    (self.log)(&format!("game {game_id}: challenge cancelled, too few players loaded"));
                    game.phase = GamePhase::LobbySkate;
                    game.activity = None;
                    let session = game.session;
                    self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
                    return;
                }
                let participants = std::mem::take(participants);
                let slots = game.slots(&participants);
                let seed = self.random.next_u32();
                let session = game.session;
                let activity = game.activity.unwrap_or(0);
                game.phase = GamePhase::Challenge {
                    table: slots,
                    participants,
                    rounds: BTreeMap::new(),
                    complete: BTreeSet::new(),
                    results: BTreeMap::new(),
                    all_complete: false,
                    deadline: None,
                    stalls: BTreeMap::new(),
                };
                let end_again = std::mem::take(&mut game.end_again) && game.spot_battle();
                if end_again {
                    game.ended = Some(session);
                }
                (self.log)(&format!("game {game_id}: challenge {session} started"));
                self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::CHALLENGE, seed, session, participants: slots, activity }, None);
                if end_again {
                    self.broadcast(game_id, &ServerMessage::ChallengeEnded, None);
                }
                self.announce_joiners(game_id);
            }
            GamePhase::Challenge { participants, rounds, complete, results, all_complete, deadline, .. } => {
                if participants.is_empty() {
                    (self.log)(&format!("game {game_id}: challenge {} ended, every participant left it", game.session));
                    game.phase = GamePhase::LobbySkate;
                    game.activity = None;
                    let session = game.session;
                    self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
                    return;
                }
                let released: Vec<u32> = rounds
                    .iter()
                    .filter(|(_, (arrived, round_deadline))| participants.iter().all(|participant| arrived.contains(participant)) || now >= *round_deadline)
                    .map(|(round, _)| *round)
                    .collect();
                for round in &released {
                    rounds.remove(round);
                }
                let timed_out = deadline.is_some_and(|deadline| now >= deadline);
                let send_complete = !*all_complete && (participants.iter().all(|participant| complete.contains(participant)) || timed_out);
                if send_complete {
                    *all_complete = true;
                    *deadline = Some(now + RESULTS_TIMEOUT);
                }
                let finished = *all_complete && (participants.iter().all(|participant| results.contains_key(participant)) || deadline.is_some_and(|deadline| now >= deadline));
                let rows: Option<Vec<PlayerStats>> = finished.then(|| {
                    participants
                        .iter()
                        .map(|participant| PlayerStats {
                            user_id: *participant,
                            result: results.get(participant).copied().unwrap_or_default(),
                            wager: -1,
                            ..PlayerStats::default()
                        })
                        .collect()
                });
                if rows.is_some() {
                    let participants = participants.clone();
                    game.phase = GamePhase::Results { participants, until: now + Duration::from_secs(DISPLAY_RESULTS) };
                }
                for round in released {
                    self.broadcast(game_id, &ServerMessage::SyncPoint { round }, None);
                }
                if send_complete {
                    self.broadcast(game_id, &ServerMessage::AllPlayersComplete, None);
                }
                if let Some(rows) = rows {
                    self.tournament_result(game_id, &rows, now);
                    (self.log)(&format!("game {game_id}: results"));
                    self.record(Event::Finished);
                    self.broadcast(game_id, &ServerMessage::FinalResults(rows), None);
                    self.broadcast(game_id, &ServerMessage::GameTimer { kind: timer::DISPLAY_RESULTS, value: DISPLAY_RESULTS }, None);
                }
            }
            GamePhase::Results { participants, until } => {
                if now >= *until {
                    let participants = std::mem::take(participants);
                    game.phase = GamePhase::NextChallenge { participants, until: now + NEXT_CHALLENGE_GRACE };
                    self.broadcast(game_id, &ServerMessage::ExitPostChallenge, None);
                }
            }
            GamePhase::NextChallenge { until, .. } => {
                if now >= *until {
                    self.next_challenge(game_id, None, now);
                }
            }
            GamePhase::LobbySkate => {
                if let Some((challenge_type, challenge_key, at)) = game.change
                    && now >= at
                {
                    game.change = None;
                    game.attributes.challenge_type = challenge_type;
                    game.attributes.challenge_key = challenge_key;
                    let attributes = game.attributes.clone();
                    let session = game.session;
                    self.broadcast(game_id, &ServerMessage::GameAttributes(attributes), None);
                    self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
                }
                self.advance_proposal(game_id, now);
                self.advance_challenge_proposal(game_id, now);
            }
        }
    }

    /// The host's `GameResetAttributes` (or none in time): the next challenge's attributes and
    /// back to lobby skate.
    fn next_challenge(&mut self, game_id: u32, attributes: Option<GameAttributes>, _now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        if !matches!(game.phase, GamePhase::Results { .. } | GamePhase::NextChallenge { .. }) {
            return;
        }
        if let Some(attributes) = attributes
            && attributes.challenge_type == game.attributes.challenge_type
        {
            // The Round Lock is one 1-Up's: each member lets it go with the new attributes.
            if game.attributes.challenge_key != attributes.challenge_key {
                game.round_lock = 0;
            }
            game.attributes.challenge_key = attributes.challenge_key;
        }
        game.phase = GamePhase::LobbySkate;
        game.activity = None;
        let attributes = game.attributes.clone();
        let session = game.session;
        self.broadcast(game_id, &ServerMessage::GameAttributes(attributes), None);
        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
    }

    /// A player's run of frames: kept as baselines, then coded for each other player against the
    /// frames that player holds. Until the server holds the player's recipe its runs go nowhere and
    /// are not acknowledged: the game sends its recipe with its first runs, and no one could show
    /// the skater without it. Every member sees every other (PC port addition): from a
    /// challenge's load until the game is back in lobby skate, its participants and the members in
    /// lobby skate (who joined during it, were not yet in the world at its start, did not load it,
    /// or left it) each show the other side as ghosts, where the original showed neither the other.
    fn relay_frames(&mut self, id: u32, user_id: u64, run: &crate::frames::EncodedRun, now: Instant) {
        let Some(game_id) = self.game_of(id) else { return };
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(source) = game.members.iter().position(|member| member.user_id == user_id && member.recipe.is_some()) else { return };
        let decoded = match game.members[source].frames.decode(run) {
            Ok(Some(decoded)) => decoded,
            Ok(None) => return,
            Err(error) => {
                let member = &mut game.members[source];
                if !std::mem::replace(&mut member.bad_frames_logged, true) {
                    (self.log)(&format!("{}: bad frames: {error}", member.name));
                }
                return;
            }
        };
        game.members[source].acked_own = game.members[source].frames.ack();
        game.members[source].frames_at = Some(now);
        let slot = game.members[source].slot;
        let mut sends = Vec::new();
        for member in &game.members {
            if member.user_id == user_id || game.hidden_from(user_id, member.user_id) || game.apart_in_tournament(&game.members[source], member) {
                continue;
            }
            let acks = member.holds.get(&user_id).copied().unwrap_or_default();
            if let Some(run) = encode_for(&decoded, game.members[source].frames.ring(), &acks) {
                sends.push((member.connection, ServerMessage::RemoteFrames { slot, run }));
            }
        }
        let ack = game.members[source].acked_own.map(|(latest, mask)| ServerMessage::FrameAck { latest, mask });
        for (target, message) in sends {
            self.send_unreliable(target, &message);
        }
        if let Some(ack) = ack
            && let Some(connection) = self.connections.get_mut(&id)
        {
            connection.endpoint.send_deferred(ack.encode(), now);
        }
        self.mark_in_world(game_id, user_id);
    }

    fn frame_acks(&mut self, id: u32, user_id: u64, acks: &[(u8, u32, u32)]) {
        let Some(game_id) = self.game_of(id) else { return };
        let Some(game) = self.games.get_mut(&game_id) else { return };
        // An ack names the newest frame the player holds of a slot's member, one the server
        // relayed: one of a frame the server holds none of is about the slot's member before (a
        // player who left, acknowledged before the player heard so) or too old to code against.
        let sources: Vec<(u64, u32, u32)> = acks
            .iter()
            .filter_map(|&(slot, latest, mask)| {
                let source = game.members.iter().find(|member| member.slot == slot)?;
                source.frames.ring().get(latest).map(|_| (source.user_id, latest, mask))
            })
            .collect();
        let Some(member) = game.member_mut(user_id) else { return };
        for (source, latest, mask) in sources {
            member.holds.entry(source).or_default().update(latest, mask);
        }
    }

    /// Timers and connection upkeep, then every connection's datagrams.
    pub fn update(&mut self, now: Instant) {
        if self.bans_checked.is_none_or(|checked| now.saturating_duration_since(checked) >= BAN_CHECK) {
            self.refresh_bans(now);
        }
        let lost: Vec<u32> = self.connections.iter().filter(|(_, c)| c.endpoint.timed_out(now)).map(|(&id, _)| id).collect();
        for id in lost {
            self.drop_connection(id, leave::LOST_CONNECTION, now);
        }
        let unsigned: Vec<u32> = self
            .connections
            .iter()
            .filter(|(_, c)| c.user.is_none() && now.saturating_duration_since(c.opened) >= SIGN_IN_TIMEOUT)
            .map(|(&id, _)| id)
            .collect();
        for id in unsigned {
            (self.log)(&format!("connection {id} never signed in: dropped"));
            self.drop_connection(id, leave::KICKED_BEFORE_SIGN_IN, now);
        }
        let games: Vec<u32> = self.games.keys().copied().collect();
        for game in games {
            self.advance(game, now);
            self.advance_tournament(game, now);
            self.record_place(game);
        }
        // A game that stops sending replay frames, without saying it has none to send, is
        // frozen or paused: `KR_KickedForInactivity`, after as long as its place in the game
        // allows (`Game::inactivity`).
        let inactive: Vec<(u32, String, Duration, u8)> = self
            .games
            .values()
            .flat_map(|game| game.members.iter().map(move |member| (member, game.inactivity(member.user_id))))
            .filter(|(member, (limit, _))| now.saturating_duration_since(member.alive) >= *limit)
            .map(|(member, (limit, reason))| (member.connection, member.name.clone(), limit, reason))
            .collect();
        for (id, name, limit, reason) in inactive {
            (self.log)(&format!("{name} sent nothing for {} s: kicked for inactivity (reason {reason})", limit.as_secs()));
            self.send(id, &ServerMessage::Kicked { reason });
            self.leave_game(id, reason, now);
        }
        self.update_items(now);
        for connection in self.connections.values_mut() {
            for datagram in connection.endpoint.poll(now) {
                self.outgoing.push((connection.addr, datagram));
            }
        }
    }

    /// Reads the ban lists' files again where they changed; an address the IP bans now hold
    /// loses its connections, a player the matchmaking shadowbans now hold leaves any game it
    /// shares, and the custom items of one the custom items shadowbans now hold go from it.
    fn refresh_bans(&mut self, now: Instant) {
        self.bans_checked = Some(now);
        if let Some(line) = self.chat_shadowbans.refresh() {
            (self.log)(&line);
        }
        let matchmaking = self.matchmaking_shadowbans.refresh();
        if let Some(line) = &matchmaking {
            (self.log)(line);
        }
        let item_shadowbans = self.item_shadowbanned();
        if let Some(line) = self.item_shadowbans.refresh() {
            (self.log)(&line);
            self.item_shadowbans_changed(&item_shadowbans);
        }
        if let Some(line) = self.ip_bans.refresh() {
            (self.log)(&line);
            self.close_banned(now);
        }
        if let Some(line) = self.hardware_bans.refresh() {
            (self.log)(&line);
            self.close_hardware_banned(now);
        }
        // After the IP bans' closes: a banned address is never answered, not even to be taken out.
        if matchmaking.is_some() {
            self.isolate_shadowbanned(now);
        }
    }

    /// Closes every connection from a banned address without a word to it: the server only stops
    /// answering, and its game's other members see it lose its connection. The connections closed.
    fn close_banned(&mut self, now: Instant) -> usize {
        let banned: Vec<u32> =
            self.connections.iter().filter(|(_, connection)| self.ip_bans.contains(connection.addr.ip())).map(|(&id, _)| id).collect();
        for &id in &banned {
            if let Some(addr) = self.forget(id, now) {
                (self.log)(&format!("connection {id} from {addr} closed: its address is banned"));
            }
        }
        banned.len()
    }

    /// Closes a connection without a word (PC port addition, for the bans): nothing more is sent
    /// to it and what it still sends finds no connection, so its game reads a server that went
    /// silent (`Disconnect::TimedOut`), as it reads one that never answered. A game it was in sees
    /// it leave as a lost connection. Where it came from.
    fn forget(&mut self, id: u32, now: Instant) -> Option<SocketAddr> {
        self.leave_game(id, leave::LOST_CONNECTION, now);
        let connection = self.connections.remove(&id)?;
        if let Some(user) = &connection.user {
            self.record(Event::SignOut { user: user.id, reason: records::end::BANNED });
        }
        self.by_addr.remove(&connection.addr);
        Some(connection.addr)
    }

    /// Closes, without a word, every connection whose game signed in from a hardware-banned
    /// machine (PC port addition), as an IP ban does: its game reads a server gone silent, and
    /// its game's other members see it leave as a lost connection. The connections closed.
    fn close_hardware_banned(&mut self, now: Instant) -> usize {
        if self.hardware_bans.is_empty() {
            return 0;
        }
        let banned: Vec<(u32, String)> = self
            .connections
            .iter()
            .filter_map(|(&id, connection)| connection.user.as_ref().map(|user| (id, user)))
            .filter(|(_, user)| self.hardware_bans.matching(&user.hardware).is_some())
            .map(|(id, user)| (id, user.name.clone()))
            .collect();
        for (id, name) in &banned {
            (self.log)(&format!("{name} plays on a hardware-banned machine: connection {id} closed"));
            self.forget(*id, now);
        }
        banned.len()
    }

    /// Bans the machine with these hardware IDs, as the panel's logs know the player's (PC port
    /// addition): the outcome for the page, and the ban's id when it is new.
    fn hardware_ban(&mut self, address: Option<IpAddr>, ban: Ban, hardware: &[HardwareId]) -> (String, Option<String>) {
        let name = ban.name.clone();
        if hardware.is_empty() {
            return (format!("No hardware ID of {name} is known: use IP Ban."), None);
        }
        match self.hardware_bans.insert(ban, address, hardware) {
            HardwareBanned::New(id, Ok(())) => {
                (self.log)(&format!("moderation panel: {name} is HWID-banned (ban {id}, {} hardware IDs)", hardware.len()));
                (format!("{name} is HWID-banned."), Some(id))
            }
            HardwareBanned::New(id, Err(error)) => {
                let file = moderation::HARDWARE_BANS_FILE;
                (self.log)(&format!("moderation panel: {name} is HWID-banned (ban {id}) until the server stops: {file} could not be written ({error})"));
                (format!("{name} is HWID-banned until the server stops: {file} could not be written ({error})."), Some(id))
            }
            HardwareBanned::Already(_) => (format!("{name} was HWID-banned already."), None),
        }
    }

    /// Takes every matchmaking-shadowbanned player out of a game it shares (PC port addition), so
    /// that none ever plays with anyone: its connection closes as a lost one, its game shows the
    /// usual notice, and the game's other members see it leave. Of a game of none but
    /// shadowbanned players the first member stays. The players taken out.
    fn isolate_shadowbanned(&mut self, now: Instant) -> usize {
        if self.matchmaking_shadowbans.is_empty() {
            return 0;
        }
        let mut taken: Vec<(u32, String, u32)> = Vec::new();
        for game in self.games.values().filter(|game| game.members.len() > 1) {
            let shadowbanned: Vec<&Member> = game
                .members
                .iter()
                .filter(|member| self.address(member.connection).is_some_and(|address| self.matchmaking_shadowbans.contains(address)))
                .collect();
            let kept = usize::from(shadowbanned.len() == game.members.len());
            taken.extend(shadowbanned.into_iter().skip(kept).map(|member| (member.connection, member.name.clone(), game.id)));
        }
        for (connection, name, game) in &taken {
            (self.log)(&format!("{name} is matchmaking-shadowbanned and shared game {game}: connection {connection} closed as lost"));
            self.drop_connection(*connection, leave::LOST_CONNECTION, now);
        }
        taken.len()
    }

    /// The moderation panel's request (PC port addition), answered on its channel.
    pub fn moderate(&mut self, request: panel::Request, now: Instant) {
        match request {
            panel::Request::View(reply) => {
                let _ = reply.send(self.moderation_view(now));
            }
            panel::Request::Act(action, reply) => {
                let outcome = self.moderation_action(action, now);
                let _ = reply.send(outcome);
            }
            panel::Request::Stats(reply) => {
                let _ = reply.send(self.public_stats());
            }
        }
    }

    /// The public statistics (PC port addition): how many players are signed in, and every game
    /// that is not private and has no matchmaking-shadowbanned member, with its players' nicknames
    /// in join order, oldest game first.
    fn public_stats(&self) -> stats::Stats {
        let games = self
            .games
            .values()
            .filter(|game| !game.attributes.private && !game.members.is_empty() && !self.shadowbanned_member(game))
            .map(|game| stats::PublicGame {
                challenge_type: game.attributes.challenge_type,
                challenge_key: game.attributes.challenge_key,
                activity: game.activity(),
                in_progress: !matches!(game.phase, GamePhase::LobbySkate),
                players: game.members.iter().map(|member| member.name.clone()).collect(),
            })
            .collect();
        stats::Stats { players_online: self.players(), games }
    }

    /// The signed-in players, by name, the games they are in and the bans in force.
    fn moderation_view(&self, now: Instant) -> panel::View {
        let mut players: Vec<panel::Player> = self
            .connections
            .values()
            .filter_map(|connection| {
                let user = connection.user.as_ref()?;
                Some(panel::Player {
                    user: user.id,
                    name: user.name.clone(),
                    address: moderation::address(connection.addr.ip()),
                    version: user.version.clone(),
                    skate3: connection.skate3,
                    online: now.saturating_duration_since(connection.opened),
                    hardware: user.hardware.clone(),
                })
            })
            .collect();
        players.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then(a.address.cmp(&b.address)));
        let games = self.games.values().map(|game| panel::Game {
            number: game.id,
            place: (game.attributes.challenge_type, game.attributes.challenge_key),
            private: game.attributes.private,
            tournament: game.tournament.is_some(),
            in_progress: !matches!(game.phase, GamePhase::LobbySkate),
            max_players: game.attributes.max_players,
            host: game.host(),
            members: game.members.iter().map(|member| member.user_id).collect(),
        });
        let mut bans: Vec<panel::BanRow> = Vec::new();
        for (kind, list) in self.ban_lists() {
            bans.extend(list.iter().map(|(address, ban)| panel::BanRow { id: panel::BanId::Address(kind, address), ban: ban.clone(), address: Some(address), digests: BTreeSet::new() }));
        }
        bans.extend(self.hardware_bans.iter().map(|(id, held)| panel::BanRow {
            id: panel::BanId::Hardware(id.to_owned()),
            ban: held.ban.clone(),
            address: held.address,
            digests: held.digests.clone(),
        }));
        panel::View { games: games.collect(), players, bans }
    }

    /// The lists that ban addresses.
    fn ban_lists(&self) -> [(BanKind, &BanList); 4] {
        [
            (BanKind::Chat, &self.chat_shadowbans),
            (BanKind::Matchmaking, &self.matchmaking_shadowbans),
            (BanKind::Items, &self.item_shadowbans),
            (BanKind::Ip, &self.ip_bans),
        ]
    }

    /// The list that keeps `kind`; the hardware bans are no list of addresses.
    const fn ban_list(&mut self, kind: BanKind) -> Option<&mut BanList> {
        match kind {
            BanKind::Chat => Some(&mut self.chat_shadowbans),
            BanKind::Matchmaking => Some(&mut self.matchmaking_shadowbans),
            BanKind::Items => Some(&mut self.item_shadowbans),
            BanKind::Ip => Some(&mut self.ip_bans),
            BanKind::Hardware => None,
        }
    }

    /// Does what the panel asks: what came of it, for the page. A list's file edited by hand since
    /// it was last read is read first, so the action does not write over the edit.
    fn moderation_action(&mut self, action: panel::Action, now: Instant) -> panel::Outcome {
        self.refresh_bans(now);
        let item_shadowbans = self.item_shadowbanned();
        let mut outcome = Vec::new();
        let undo = match action {
            panel::Action::Ban { kind, players, reason } => {
                let mut banned = Vec::new();
                for panel::Target { name, address, hardware } in players {
                    let ban = Ban { name: name.clone(), at: Some(records::unix_now()), reason: reason.clone() };
                    let Some(list) = self.ban_list(kind) else {
                        let (told, id) = self.hardware_ban(address, ban, &hardware);
                        outcome.push(told);
                        banned.extend(id.map(panel::BanId::Hardware));
                        continue;
                    };
                    let Some(address) = address else {
                        outcome.push(format!("No address of {name} is kept: use HWID Ban."));
                        continue;
                    };
                    let written = list.insert(address, ban);
                    if written.is_some() {
                        banned.push(panel::BanId::Address(kind, address));
                    }
                    let state = kind.banned();
                    outcome.push(self.moderated(written, address, format!("{name} is {state}"), format!("{name} was {state} already."), kind.file()));
                }
                (!banned.is_empty()).then_some(panel::Action::Lift(banned))
            }
            panel::Action::Lift(bans) => {
                let mut lifted = Vec::new();
                for id in bans {
                    match &id {
                        panel::BanId::Address(kind, address) => {
                            let (kind, address) = (*kind, *address);
                            let Some((ban, written)) = self.ban_list(kind).and_then(|list| list.remove(address)) else {
                                outcome.push(format!("A ticked {} was not in force.", kind.name()));
                                continue;
                            };
                            outcome.push(self.moderated(Some(written), address, format!("The {} on {} is lifted", kind.name(), ban.name), String::new(), kind.file()));
                            lifted.push(panel::BanRow { id, ban, address: Some(address), digests: BTreeSet::new() });
                        }
                        panel::BanId::Hardware(ban_id) => {
                            let Some((held, written)) = self.hardware_bans.remove(ban_id) else {
                                outcome.push("A ticked HWID ban was not in force.".to_owned());
                                continue;
                            };
                            let name = &held.ban.name;
                            outcome.push(match written {
                                Ok(()) => {
                                    (self.log)(&format!("moderation panel: the HWID ban on {name} is lifted (ban {ban_id})"));
                                    format!("The HWID ban on {name} is lifted.")
                                }
                                Err(error) => {
                                    let file = moderation::HARDWARE_BANS_FILE;
                                    (self.log)(&format!("moderation panel: the HWID ban on {name} is lifted (ban {ban_id}) until the server stops: {file} could not be written ({error})"));
                                    format!("The HWID ban on {name} is lifted until the server stops: {file} could not be written ({error}).")
                                }
                            });
                            lifted.push(panel::BanRow { id, ban: held.ban, address: held.address, digests: held.digests });
                        }
                    }
                }
                (!lifted.is_empty()).then_some(panel::Action::Restore(lifted))
            }
            panel::Action::Restore(bans) => {
                for row in bans {
                    let name = row.ban.name.clone();
                    let written = match row.id {
                        panel::BanId::Address(kind, address) => self.ban_list(kind).and_then(|list| list.insert(address, row.ban)),
                        panel::BanId::Hardware(id) => {
                            Some(self.hardware_bans.restore(&id, moderation::HardwareBan { ban: row.ban, address: row.address, digests: row.digests }))
                        }
                    };
                    (self.log)(&format!("moderation panel: a lifted ban on {name} is back"));
                    outcome.push(match written {
                        Some(Err(error)) => format!("{name} is banned again until the server stops: the file could not be written ({error})."),
                        _ => format!("{name} is banned again."),
                    });
                }
                None
            }
        };
        match self.isolate_shadowbanned(now) {
            0 => {}
            1 => outcome.push("1 player was taken out of a game with others.".into()),
            taken => outcome.push(format!("{taken} players were taken out of games with others.")),
        }
        self.item_shadowbans_changed(&item_shadowbans);
        match self.close_banned(now) + self.close_hardware_banned(now) {
            0 => {}
            1 => outcome.push("1 connection closed.".into()),
            closed => outcome.push(format!("{closed} connections closed.")),
        }
        panel::Outcome { text: outcome.join(" "), undo }
    }

    /// A ban's or lift's outcome for the page, which shows no address, logged with the address
    /// when it changed a list: `unchanged` when there was nothing to change; when its file could
    /// not be written, the change holds until the server stops.
    fn moderated(&mut self, written: Option<std::io::Result<()>>, address: IpAddr, change: String, unchanged: String, file: &str) -> String {
        match written {
            None => unchanged,
            Some(Ok(())) => {
                (self.log)(&format!("moderation panel: {change} ({address})"));
                format!("{change}.")
            }
            Some(Err(error)) => {
                (self.log)(&format!("moderation panel: {change} ({address}) until the server stops: {file} could not be written ({error})"));
                format!("{change} until the server stops: {file} could not be written ({error}).")
            }
        }
    }
}

/// How long after a member's recipe the server takes another of it.
const RECIPE_SPACING: Duration = Duration::from_secs(2);

/// How often the ban lists' files are looked at for changes made by hand.
const BAN_CHECK: Duration = Duration::from_secs(1);

/// How often the server prints its player, game and traffic counts.
const STATUS_INTERVAL: Duration = Duration::from_secs(60);

/// The datagrams one pass of the server reads before it sends what they made: past this a stream
/// of datagrams would hold every reply back.
const MAX_BATCH: usize = 64;

/// Lines waiting for the console, past which the newest are dropped.
const CONSOLE_BACKLOG: usize = 1024;

/// The server's console: a thread of its own prints the lines, so a console that stops taking
/// them (a selection held in a Windows console, Ctrl+S, a terminal that closed) neither holds the
/// server up nor ends it. Past [`CONSOLE_BACKLOG`] waiting lines the newest are dropped.
#[derive(Clone)]
struct Console(Option<std::sync::mpsc::SyncSender<String>>);

impl Console {
    fn start() -> Self {
        let (lines, queue) = std::sync::mpsc::sync_channel::<String>(CONSOLE_BACKLOG);
        let printer = std::thread::Builder::new().name("console".into()).spawn(move || {
            let mut stdout = std::io::stdout();
            for line in queue {
                let _ = writeln!(stdout, "{line}");
            }
        });
        Self(printer.is_ok().then_some(lines))
    }

    fn line(&self, line: &str) {
        match &self.0 {
            Some(lines) => {
                let _ = lines.try_send(line.to_owned());
            }
            None => {
                let _ = writeln!(std::io::stdout(), "{line}");
            }
        }
    }
}

/// Datagrams and payload bytes since the last status line, and the datagrams the socket could
/// not hand over.
#[derive(Default)]
struct Traffic {
    received: (u64, u64),
    sent: (u64, u64),
    unreadable: u64,
}

impl Traffic {
    fn received(&mut self, length: usize) {
        self.received.0 += 1;
        self.received.1 += length as u64;
    }

    fn sent(&mut self, length: usize) {
        self.sent.0 += 1;
        self.sent.1 += length as u64;
    }

    fn report(&self, elapsed: Duration) -> String {
        let seconds = elapsed.as_secs_f64().max(1.0);
        #[expect(clippy::cast_precision_loss, reason = "rates for display")]
        let rate = |(count, bytes): (u64, u64)| format!("{:.1} KB/s ({:.0} datagrams/s)", bytes as f64 / 1024.0 / seconds, count as f64 / seconds);
        let unreadable = if self.unreadable == 0 { String::new() } else { format!(", {} unreadable", self.unreadable) };
        format!("in {}, out {}{unreadable}", rate(self.received), rate(self.sent))
    }
}

/// How the server listens.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    /// The build the server is; clients of others are refused.
    pub build: Build,
    /// The custom items cache in MiB (`--item-cache-mb`, PC port addition); 0 turns the extension
    /// off. [`DEFAULT_ITEM_CACHE_MB`] by default.
    pub item_cache_mb: u64,
}

/// The value of `--item-cache-mb <N>` (or `--item-cache-mb=<N>`) among a command line's arguments:
/// [`DEFAULT_ITEM_CACHE_MB`] without it (PC port addition).
///
/// # Errors
/// The option has no value or a value that is not a whole number of MiB.
pub fn parse_item_cache_mb(arguments: &[String]) -> Result<u64, String> {
    let mut value = None;
    for (index, argument) in arguments.iter().enumerate() {
        if argument == "--item-cache-mb" {
            value = Some(arguments.get(index + 1).map(String::as_str));
        } else if let Some(attached) = argument.strip_prefix("--item-cache-mb=") {
            value = Some(Some(attached));
        }
    }
    match value {
        None => Ok(DEFAULT_ITEM_CACHE_MB),
        Some(text) => text.and_then(|text| text.parse().ok()).ok_or_else(|| "--item-cache-mb takes a whole number of MiB (0 turns custom items off)".to_owned()),
    }
}

/// Runs the server until the process ends.
///
/// # Errors
/// The socket could not be bound or set up.
pub fn run(config: &ServerConfig) -> std::io::Result<()> {
    let socket = UdpSocket::bind(config.bind)?;
    socket.set_nonblocking(true)?;
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0x5eed, |time| {
        #[expect(clippy::cast_possible_truncation, reason = "the low bits seed the generator")]
        let nanos = time.as_nanos() as u64;
        nanos
    });
    let console = Console::start();
    let log = console.clone();
    let mut core = ServerCore::new(seed, config.build, Box::new(move |line| log.line(line)));
    console.line(&format!("skate2-pc dedicated server listening on {} (build {})", socket.local_addr()?, config.build.id()));
    let words = WordList::beside_server();
    let path = words.path().map(|path| path.display().to_string()).unwrap_or_default();
    console.line(&if words.is_empty() {
        format!("word list {path}: no words, so nicknames and chat are not filtered until it has some")
    } else {
        format!("word list {path}: {} words", words.len())
    });
    core.set_words(words);
    core.set_item_cache_mb(config.item_cache_mb);
    console.line(&if config.item_cache_mb == 0 {
        "custom items for Skate 3 Community Edition clients: off".to_owned()
    } else {
        format!("custom items for Skate 3 Community Edition clients: cache of {} MiB", config.item_cache_mb)
    });
    let folder = moderation::folder();
    let mut chat_shadowbans = BanList::from_file(folder.join(moderation::CHAT_SHADOWBANS_FILE));
    let mut matchmaking_shadowbans = BanList::from_file(folder.join(moderation::MATCHMAKING_SHADOWBANS_FILE));
    let mut item_shadowbans = BanList::from_file(folder.join(moderation::ITEM_SHADOWBANS_FILE));
    let mut ip_bans = BanList::from_file(folder.join(moderation::IP_BANS_FILE));
    for list in [&mut chat_shadowbans, &mut matchmaking_shadowbans, &mut item_shadowbans, &mut ip_bans] {
        let read = list.refresh();
        let path = list.path().map(|path| path.display().to_string()).unwrap_or_default();
        console.line(&read.unwrap_or_else(|| format!("{path}: no bans")));
    }
    core.set_bans(chat_shadowbans, matchmaking_shadowbans, ip_bans);
    core.set_item_shadowbans(item_shadowbans);
    let mut hardware_bans = HardwareBans::from_file(folder.join(moderation::HARDWARE_BANS_FILE));
    let read = hardware_bans.refresh();
    let path = hardware_bans.path().map(|path| path.display().to_string()).unwrap_or_default();
    console.line(&read.unwrap_or_else(|| format!("{path}: no hardware bans")));
    core.set_hardware_bans(hardware_bans);
    let panel = start_panel(config.bind, &folder, &console, &mut core);
    let mut buffer = [0_u8; 2048];
    let mut last_status = Instant::now();
    let mut traffic = Traffic::default();
    loop {
        let mut received = false;
        for _ in 0..MAX_BATCH {
            match socket.recv_from(&mut buffer) {
                Ok((length, addr)) => {
                    received = true;
                    traffic.received(length);
                    core.receive(addr, &buffer[..length], Instant::now());
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                // Windows reports an earlier datagram's ICMP port-unreachable here.
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                // A datagram the socket could not hand over whole (Windows refuses one longer than
                // the buffer, WSAEMSGSIZE): lost, as any other.
                Err(_) => traffic.unreadable += 1,
            }
        }
        let now = Instant::now();
        core.update(now);
        if let Some(requests) = &panel {
            while let Ok(request) = requests.try_recv() {
                core.moderate(request, now);
            }
        }
        for (addr, datagram) in core.take_outgoing() {
            traffic.sent(datagram.len());
            // A send that fails (an unreachable peer) is a lost datagram like any other.
            let _ = socket.send_to(&datagram, addr);
        }
        let elapsed = now.saturating_duration_since(last_status);
        if elapsed >= STATUS_INTERVAL {
            last_status = now;
            console.line(&format!("{} players online, {} games, {}", core.players(), core.games(), traffic.report(elapsed)));
            traffic = Traffic::default();
        }
        if !received {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Opens the moderation panel at the server's address when `server-config.json` names its port,
/// with the public statistics; without a key in `moderation-key.txt` only the statistics: the
/// requests it sends the server's loop. With the key the server keeps the panel's logs.
fn start_panel(bind: SocketAddr, folder: &Path, console: &Console, core: &mut ServerCore) -> Option<Receiver<panel::Request>> {
    let config = folder.join(moderation::CONFIG_FILE);
    let port = match moderation::panel_port(&config) {
        Ok(Some(port)) => port,
        Ok(None) => {
            console.line(&format!("moderation panel and server stats: off, as {} names no moderation_panel_port", config.display()));
            return None;
        }
        Err(why) => {
            console.line(&format!("moderation panel and server stats: off, as {why}"));
            return None;
        }
    };
    let key = match PanelKey::read(&folder.join(moderation::KEY_FILE)) {
        Ok(key) => Some(key),
        Err(why) => {
            console.line(&format!("moderation panel: off, as {why}"));
            None
        }
    };
    let panel_on = key.is_some();
    let logs = folder.join(records::FOLDER);
    let records = if panel_on {
        Records::open(&logs, records::unix_now()).unwrap_or_else(|error| {
            console.line(&format!("server logs: {} could not be read ({error}): they are only remembered until the server stops", logs.display()));
            Records::default()
        })
    } else {
        Records::default()
    };
    let last = records.last_session();
    let records = Arc::new(Mutex::new(records));
    let (requests, receiver) = std::sync::mpsc::channel();
    let log = console.clone();
    match panel::start(SocketAddr::new(bind.ip(), port), key, requests, Arc::clone(&records), Arc::new(move |line: &str| log.line(line))) {
        Ok(address) => {
            if panel_on {
                let log = console.clone();
                match records::start(records, move |line| log.line(line)) {
                    Ok(events) => core.set_records(events, last),
                    Err(error) => console.line(&format!("server logs: off, as their thread could not start ({error})")),
                }
                console.line(&format!("server logs in {}", logs.display()));
                console.line(&format!("moderation panel on http://{address}{}, which asks for the key in {}", panel::PATH, moderation::KEY_FILE));
            }
            console.line(&format!("server stats on http://{address}{}", panel::STATS_PATH));
            Some(receiver)
        }
        Err(error) => {
            console.line(&format!("moderation panel and server stats: off, as they could not start on port {port} ({error})"));
            None
        }
    }
}

/// Where the server keeps a file of its own (`badwords.txt`, `server-config.json`): beside its
/// executable or, when only the working directory holds the file, there.
#[must_use]
pub fn server_file(name: &str) -> PathBuf {
    let beside = std::env::current_exe().ok().and_then(|executable| Some(executable.parent()?.join(name)));
    let working = std::env::current_dir().ok().map(|directory| directory.join(name));
    match (beside, working) {
        (Some(beside), Some(working)) if !beside.is_file() && working.is_file() => working,
        (Some(beside), _) => beside,
        (None, working) => working.unwrap_or_else(|| PathBuf::from(name)),
    }
}

/// Parses `ip:port`, `ip` or `:port` into the address to bind.
#[must_use]
pub fn parse_bind(text: Option<&str>) -> Option<SocketAddr> {
    let text = text.unwrap_or("").trim();
    if text.is_empty() {
        return Some(SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)));
    }
    if let Ok(addr) = text.parse::<SocketAddr>() {
        return Some(addr);
    }
    if let Some(port) = text.strip_prefix(':') {
        return Some(SocketAddr::from(([0, 0, 0, 0], port.parse().ok()?)));
    }
    let ip: std::net::IpAddr = text.parse().ok()?;
    Some(SocketAddr::new(ip, DEFAULT_PORT))
}

//! The server's part of a tournament (PC port addition; `docs/online/tournaments.md`): who plays,
//! commentates or watches, the host's commands, and the matches one after the other. Each game of
//! a match is a challenge of the game with the match's two players as its participants; everyone
//! else is in lobby skate meanwhile and watches them, as during any challenge.

use super::{Game, GamePhase, Member, ServerCore};
use crate::ce_items;
use crate::hardware::HardwareId;
use crate::protocol::{GameAttributes, MAX_MEMBERS, MAX_PLAYERS, PlayerStats, ServerMessage, challenge, option, reset};
use crate::records::Event;
use crate::stats;
use crate::tournament::{
    Bracket, Command, EVERY_GROUP, GROUPS, MAX_ENTRANTS, NONE, Person, Phase, Role, Setting, Stage, State, plays, refusal, seats_for, seeded,
};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// The break before a match, and before the next game of one; the first match's.
const MATCH_BREAK: Duration = Duration::from_secs(20);
const GAME_BREAK: Duration = Duration::from_secs(5);
/// How long a match waits for a player who is not there before it is forfeited.
const ABSENT_TIME: Duration = Duration::from_secs(120);
/// How long a match whose players are there waits for the commentators' games to load its place.
const COMMENTATOR_WAIT: Duration = Duration::from_secs(30);
/// A member's game is in the world, not loading it, while its last replay frame is this recent.
const FRAMES_FRESH: Duration = Duration::from_secs(1);
/// After a change of location, how long until a member's frames can only be from the new place:
/// a game goes there as it hears of the change, and sends none as it loads.
const SETTLE: Duration = Duration::from_secs(3);
/// A match drawn this many games in a row holds the tournament for the host to decide it.
const MOST_DRAWS: u8 = 3;
/// A player whose game did not load a match's challenge this many times forfeits it.
const MOST_FAILED_LOADS: u8 = 2;
/// While some match is on, how many members in lobby skate see one another: with both players of
/// the match, a game shows seven others at most, as in any other game.
const WATCHERS_TOGETHER: u8 = 6;

/// A person of the tournament: a member, or an entrant of the running bracket who has left.
#[derive(Debug)]
struct Entry {
    id: u8,
    /// `None` while the entrant is out of the game.
    user_id: Option<u64>,
    name: String,
    role: Role,
    /// Where its game plays from, by which an entrant who comes back is known: each sign-in has
    /// another user id.
    address: IpAddr,
    hardware: Vec<HardwareId>,
    /// The host kicked it: its matches are not waited for.
    kicked: bool,
}

#[derive(Debug)]
enum Stand {
    Idle,
    Break { until: Instant },
    /// `commentators`: when it starts without them.
    Waiting { until: Instant, commentators: Instant },
    /// The game's challenge `session` is a game of the match between these players; `over` once its result is
    /// counted, while its results show.
    Playing { session: u32, users: [u64; 2], over: bool },
}

#[derive(Debug)]
pub(super) struct Tournament {
    phase: Phase,
    stand: Stand,
    hold: bool,
    people: Vec<Entry>,
    next_id: u8,
    settings: [Setting; GROUPS],
    bracket: Bracket,
    /// The host has arranged the first round: who joins takes a free seat, and no one moves.
    arranged: bool,
    draws: u8,
    failed_loads: [u8; 2],
    /// The game is changing to the match's place.
    moving: bool,
    /// From when a member's replay frames are from the game's place.
    settled: Instant,
}

impl Tournament {
    fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Setup,
            stand: Stand::Idle,
            hold: false,
            people: Vec::new(),
            next_id: 0,
            settings: [Setting::default(); GROUPS],
            bracket: Bracket::new(seeded(&[])),
            arranged: false,
            draws: 0,
            failed_loads: [0; 2],
            moving: false,
            settled: now,
        }
    }

    fn entry(&self, user_id: u64) -> Option<&Entry> {
        self.people.iter().find(|entry| entry.user_id == Some(user_id))
    }

    fn entry_mut(&mut self, user_id: u64) -> Option<&mut Entry> {
        self.people.iter_mut().find(|entry| entry.user_id == Some(user_id))
    }

    pub(super) fn role(&self, user_id: u64) -> Option<Role> {
        self.entry(user_id).map(|entry| entry.role)
    }

    fn players(&self) -> Vec<u8> {
        self.people.iter().filter(|entry| entry.role == Role::Player).map(|entry| entry.id).collect()
    }

    /// The first round for the players there are now, in setup. An arranged one keeps every seat
    /// that still has its player; the rest take the free ones, in twice the seats when too few.
    fn seat(&mut self) {
        let players = self.players();
        let settings: Vec<Option<Setting>> = self.bracket.matches.iter().map(|held| held.setting).collect();
        let seeds = if self.arranged {
            let mut seeds = self.bracket.seeds.clone();
            for seat in &mut seeds {
                *seat = seat.filter(|id| players.contains(id));
            }
            let mut unseated: Vec<u8> = players.iter().copied().filter(|&id| !seeds.contains(&Some(id))).collect();
            if seeds.len() < seats_for(players.len()) {
                seeds.resize(seats_for(players.len()), None);
            }
            // A first round match with no one in it first, so that no one walks through who
            // need not.
            for pass in 0..2 {
                for seat in 0..seeds.len() {
                    if seeds[seat].is_none() && (pass == 1 || seeds[seat ^ 1].is_none()) && !unseated.is_empty() {
                        seeds[seat] = Some(unseated.remove(0));
                    }
                }
            }
            // Half the seats would do: those players keep their order.
            if seats_for(players.len()) < seeds.len() {
                seeds.retain(Option::is_some);
                seeds.resize(seats_for(players.len()), None);
            }
            seeds
        } else {
            seeded(&players)
        };
        self.bracket = Bracket::new(seeds);
        // The matches are the same ones while the bracket's size is.
        if self.bracket.matches.len() == settings.len() {
            for (held, setting) in self.bracket.matches.iter_mut().zip(settings) {
                held.setting = setting;
            }
        }
    }

    fn setting(&self, index: usize) -> Setting {
        let held = &self.bracket.matches[index];
        held.setting.unwrap_or(self.settings[usize::from(held.group)])
    }

    /// The next match's break, or the next game's of the match under way.
    fn rest(&mut self, now: Instant) {
        let under_way = self.bracket.current().is_some_and(|(index, _)| self.bracket.matches[index].wins != [0; 2]) || self.draws > 0;
        self.stand = Stand::Break { until: now + if under_way { GAME_BREAK } else { MATCH_BREAK } };
    }

    fn decide(&mut self, index: usize, side: usize, forfeit: bool) {
        self.bracket.matches[index].winner = Some(side);
        self.bracket.matches[index].forfeit = forfeit;
        self.draws = 0;
        self.failed_loads = [0; 2];
    }

    /// A game of the current match won by the player in seat `side`.
    fn win(&mut self, side: usize) {
        let Some((index, _)) = self.bracket.current() else { return };
        let best_of = self.setting(index).best_of;
        let wins = &mut self.bracket.matches[index].wins[side];
        *wins += 1;
        let done = *wins > best_of / 2;
        self.draws = 0;
        if done {
            self.decide(index, side, false);
        }
    }

    /// The match's players and commentators whose games did not load its challenge in time.
    pub(super) fn not_loaded(&mut self, missing: &[u64]) {
        if let Stand::Playing { users, .. } = self.stand {
            for (user, failed) in users.iter().zip(&mut self.failed_loads) {
                *failed += u8::from(missing.contains(user));
            }
        }
    }

    fn state(&self, now: Instant) -> State {
        let left = |until: Instant| super::millis(until.saturating_duration_since(now));
        let (stage, remaining) = match self.stand {
            Stand::Idle => (Stage::Idle, 0),
            Stand::Break { until } => (Stage::Break, left(until)),
            Stand::Waiting { until, .. } => (Stage::Waiting, left(until)),
            // The bracket is at the next match already.
            Stand::Playing { over: true, .. } => (Stage::Break, 0),
            Stand::Playing { .. } => (Stage::Playing, 0),
        };
        State {
            phase: self.phase,
            stage,
            hold: self.hold,
            remaining,
            current: self.bracket.current().filter(|_| self.phase == Phase::Running).and_then(|(index, _)| u8::try_from(index).ok()).unwrap_or(NONE),
            champion: self.bracket.champion().filter(|_| self.phase == Phase::Done).unwrap_or(NONE),
            people: self
                .people
                .iter()
                .map(|entry| Person { id: entry.id, user_id: entry.user_id.unwrap_or(0), role: entry.role, name: entry.name.clone() })
                .collect(),
            seeds: self.bracket.seeds.iter().map(|seat| seat.unwrap_or(NONE)).collect(),
            settings: self.settings,
            matches: State::matches_of(&self.bracket),
        }
    }
}

/// The seat of a challenge's winner: the better rank its own game gave each player, else the
/// higher score; `None` for a draw.
fn winner(rows: &[PlayerStats], users: [u64; 2]) -> Option<usize> {
    let [a, b] = users.map(|user| rows.iter().find(|row| row.user_id == user).map(|row| row.result).unwrap_or_default());
    let rank = |ranking: u16| if ranking == 0 { u16::MAX } else { ranking };
    match rank(a.ranking).cmp(&rank(b.ranking)).then(b.score.cmp(&a.score)) {
        std::cmp::Ordering::Less => Some(0),
        std::cmp::Ordering::Greater => Some(1),
        std::cmp::Ordering::Equal => None,
    }
}

impl Game {
    /// Whether the member's game is in the world at the game's place, loading nothing.
    fn settled(&self, user_id: u64, from: Instant, now: Instant) -> bool {
        self.member(user_id).is_some_and(|member| {
            member.in_world && now >= from && member.frames_at.is_some_and(|at| at >= from && now.saturating_duration_since(at) <= FRAMES_FRESH)
        })
    }

    /// Whether a tournament keeps `source`'s skater from `viewer`, neither of them playing a
    /// match: a commentator has none, and of a crowd each sees the few beside it, so that forty
    /// members do not each show, or are not each sent, all the others.
    pub(super) fn apart_in_tournament(&self, source: &Member, viewer: &Member) -> bool {
        let Some(tournament) = &self.tournament else { return false };
        tournament.role(source.user_id) == Some(Role::Commentator)
            || (self.members.len() > MAX_PLAYERS
                && !self.participants().contains(&source.user_id)
                && source.slot / WATCHERS_TOGETHER != viewer.slot / WATCHERS_TOGETHER)
    }

    /// Whether a tournament's matches are under way: its host moves the game no other way.
    pub(super) fn tournament_runs(&self) -> bool {
        self.tournament.as_ref().is_some_and(|tournament| tournament.phase == Phase::Running)
    }
}

impl ServerCore {
    /// The features a connect that asked for them gets.
    pub(super) fn grant(&self, features: Option<u32>) -> Option<ce_items::Grant> {
        let asked = features?;
        let mut granted = asked & ce_items::FEATURE_TOURNAMENT;
        if self.items_enabled() && asked & ce_items::FEATURE_ITEMS != 0 {
            granted |= asked & (ce_items::FEATURE_ITEMS | ce_items::FEATURE_BIG_ITEMS);
        }
        (granted != 0).then(|| ce_items::Grant::server(granted))
    }

    fn refuse_tournament(&mut self, connection: u32, reason: u8) {
        self.send(connection, &ServerMessage::TournamentRefused { reason, user_id: 0, challenge_key: 0 });
    }

    /// A member of the game whose build lacks one of the challenges the command has its matches
    /// play, with that challenge: moving there would leave it behind.
    fn lacking(&self, game_id: u32, command: Command) -> Option<(u64, u64)> {
        let game = self.games.get(&game_id)?;
        let tournament = game.tournament.as_ref()?;
        let keys: Vec<u64> = match command {
            Command::Start if tournament.phase == Phase::Setup => {
                (0..tournament.bracket.matches.len()).map(|index| tournament.setting(index).challenge_key).filter(|&key| key != 0).collect()
            }
            Command::Round { setting, .. } | Command::Match { setting: Some(setting), .. } => vec![setting.challenge_key],
            _ => return None,
        };
        game.members.iter().find_map(|member| {
            let content = self.connections.get(&member.connection)?.user.as_ref()?.content.as_ref()?;
            keys.iter().find(|key| !content.contains(key)).map(|&key| (member.user_id, key))
        })
    }

    fn tell_tournament(&mut self, game_id: u32, now: Instant) {
        let Some(state) = self.games.get(&game_id).and_then(|game| game.tournament.as_ref()).map(|tournament| tournament.state(now)) else { return };
        self.broadcast(game_id, &ServerMessage::Tournament(Box::new(state)), None);
    }

    /// The host's command: `Open` in any game of its, the rest in a tournament's.
    pub(super) fn tournament_command(&mut self, id: u32, game_id: u32, command: Command, now: Instant) {
        if command == Command::Open {
            self.open_tournament(id, game_id, now);
            return;
        }
        if let Some((user_id, challenge_key)) = self.lacking(game_id, command) {
            self.send(id, &ServerMessage::TournamentRefused { reason: refusal::MISSING, user_id, challenge_key });
            return;
        }
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(tournament) = game.tournament.as_mut() else { return };
        let setup = tournament.phase == Phase::Setup;
        let mut recall = false;
        match command {
            Command::Open => return,
            Command::SetRole { user_id, role } => {
                let players = tournament.players().len();
                let Some(entry) = tournament.entry_mut(user_id) else { return };
                // A bracket under way keeps its players and takes no other.
                if entry.role == role || (!setup && (entry.role == Role::Player || role == Role::Player)) {
                    return;
                }
                if role == Role::Player && players >= MAX_ENTRANTS {
                    self.refuse_tournament(id, refusal::FULL);
                    return;
                }
                entry.role = role;
                if setup {
                    tournament.seat();
                }
            }
            Command::Swap { a, b } => {
                let (a, b) = (usize::from(a), usize::from(b));
                if !setup || a.max(b) >= tournament.bracket.seeds.len() {
                    return;
                }
                tournament.bracket.seeds.swap(a, b);
                tournament.arranged = true;
            }
            Command::Shuffle => {
                if !setup {
                    return;
                }
                let mut players = tournament.players();
                for left in (1..players.len()).rev() {
                    let pick = usize::try_from(self.random.next_u32()).unwrap_or(0) % (left + 1);
                    players.swap(left, pick);
                }
                let Some(tournament) = self.games.get_mut(&game_id).and_then(|game| game.tournament.as_mut()) else { return };
                tournament.bracket.seeds = seeded(&players);
                tournament.arranged = true;
            }
            // The matches under way have somewhere to go.
            Command::Round { setting, .. } | Command::Match { setting: Some(setting), .. } if !setup && setting.challenge_key == 0 => return,
            Command::Round { group, setting } => {
                if group == EVERY_GROUP {
                    tournament.settings = [setting; GROUPS];
                } else if let Some(held) = tournament.settings.get_mut(usize::from(group)) {
                    *held = setting;
                }
            }
            Command::Match { index, setting } => {
                let Some(held) = tournament.bracket.matches.get_mut(usize::from(index)) else { return };
                held.setting = setting;
            }
            Command::Start => {
                if let Some(reason) = start(tournament, now) {
                    self.refuse_tournament(id, reason);
                    return;
                }
            }
            Command::Hold => {
                if tournament.phase != Phase::Running {
                    return;
                }
                tournament.hold = true;
            }
            Command::Award { index, side } => {
                let current = tournament.bracket.current().filter(|_| tournament.phase == Phase::Running);
                if current.is_none_or(|(at, _)| at != usize::from(index)) {
                    return;
                }
                tournament.decide(usize::from(index), usize::from(side), true);
                tournament.rest(now);
                recall = true;
            }
            Command::Replay => {
                if setup {
                    return;
                }
                let under_way = tournament.bracket.current().map(|(index, _)| index).filter(|&index| {
                    matches!(tournament.stand, Stand::Playing { .. }) || tournament.bracket.matches[index].wins != [0; 2]
                });
                let Some(index) = under_way.or_else(|| tournament.bracket.decided()) else { return };
                let held = &mut tournament.bracket.matches[index];
                (held.wins, held.winner, held.forfeit) = ([0; 2], None, false);
                (tournament.draws, tournament.failed_loads) = (0, [0; 2]);
                tournament.phase = Phase::Running;
                tournament.rest(now);
                recall = true;
            }
            Command::Reset => {
                if setup {
                    return;
                }
                tournament.phase = Phase::Setup;
                (tournament.stand, tournament.hold) = (Stand::Idle, false);
                (tournament.draws, tournament.failed_loads) = (0, [0; 2]);
                tournament.people.retain(|entry| entry.user_id.is_some());
                for held in &mut tournament.bracket.matches {
                    (held.wins, held.winner, held.forfeit) = ([0; 2], None, false);
                }
                tournament.seat();
                recall = true;
            }
        }
        (self.log)(&format!("game {game_id}'s host ran the tournament: {command:?}"));
        if recall {
            self.recall(game_id);
        }
        self.tell_tournament(game_id, now);
    }

    fn open_tournament(&mut self, id: u32, game_id: u32, now: Instant) {
        let Some(game) = self.games.get(&game_id).filter(|game| game.tournament.is_none()) else { return };
        let old = game.members.iter().any(|member| self.connections.get(&member.connection).is_none_or(|connection| !connection.tournaments));
        if old {
            self.refuse_tournament(id, refusal::OLD_GAME);
            return;
        }
        if !matches!(game.phase, GamePhase::LobbySkate) || game.change.is_some() || game.proposal.is_some() {
            self.refuse_tournament(id, refusal::NOT_NOW);
            return;
        }
        self.end_challenge_proposal(game_id, crate::protocol::challenge_proposal::OVERRIDDEN);
        let Some(game) = self.games.get_mut(&game_id) else { return };
        // A tournament's challenges run under the stock options but the round lock, which each
        // match's setting has, and its members propose none.
        let mut told = Vec::new();
        if std::mem::take(&mut game.infinite_rounds) {
            told.push(option::INFINITE_ROUNDS);
        }
        if std::mem::take(&mut game.proposals) {
            told.push(option::PROPOSALS);
        }
        game.attributes.ranked = false;
        game.attributes.max_players = u8::try_from(MAX_MEMBERS).unwrap_or(u8::MAX);
        let mut tournament = Tournament::new(now);
        // The place the game is at is the first choice for every match, where one can be played.
        let GameAttributes { challenge_type, challenge_key, .. } = game.attributes;
        if plays(challenge_type) {
            let round_lock = u8::try_from(game.round_lock).unwrap_or(0);
            tournament.settings = [Setting { challenge_type, challenge_key, best_of: 1, round_lock }; GROUPS];
        }
        game.tournament = Some(tournament);
        let members: Vec<u64> = game.members.iter().map(|member| member.user_id).collect();
        let attributes = game.attributes.clone();
        (self.log)(&format!("game {game_id} is a tournament's lobby"));
        self.record(Event::Tournament { game: game_id });
        for option in told {
            self.broadcast(game_id, &ServerMessage::ChallengeOption { option, value: 0 }, None);
        }
        self.broadcast(game_id, &ServerMessage::GameAttributes(attributes), None);
        for user_id in members {
            self.enter_tournament(game_id, user_id);
        }
        self.tell_tournament(game_id, now);
    }

    /// Puts a member in the tournament: an entrant of the running bracket who comes back has its
    /// place again; anyone else is a player while the bracket is arranged and has room, or
    /// watches.
    fn enter_tournament(&mut self, game_id: u32, user_id: u64) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(tournament) = game.tournament.as_mut() else { return };
        let Some((connection, name)) = game.members.iter().find(|member| member.user_id == user_id).map(|member| (member.connection, member.name.clone())) else {
            return;
        };
        let Some(connection) = self.connections.get(&connection) else { return };
        let address = crate::moderation::address(connection.addr.ip());
        let hardware = connection.user.as_ref().map(|user| user.hardware.clone()).unwrap_or_default();
        let back = tournament.people.iter_mut().find(|entry| {
            entry.user_id.is_none() && entry.name == name && (entry.address == address || entry.hardware.iter().any(|id| hardware.contains(id)))
        });
        if let Some(entry) = back {
            entry.user_id = Some(user_id);
            (self.log)(&format!("{name} is back in game {game_id}'s tournament"));
            return;
        }
        let setup = tournament.phase == Phase::Setup;
        let role = if setup && tournament.players().len() < MAX_ENTRANTS { Role::Player } else { Role::Watcher };
        while tournament.next_id >= crate::tournament::PENDING || tournament.people.iter().any(|entry| entry.id == tournament.next_id) {
            tournament.next_id = if tournament.next_id >= crate::tournament::PENDING { 0 } else { tournament.next_id + 1 };
        }
        let id = tournament.next_id;
        tournament.next_id += 1;
        tournament.people.push(Entry { id, user_id: Some(user_id), name, role, address, hardware, kicked: false });
        if setup {
            tournament.seat();
        }
    }

    /// A member joined the game.
    pub(super) fn tournament_joined(&mut self, game_id: u32, user_id: u64, now: Instant) {
        self.enter_tournament(game_id, user_id);
        self.tell_tournament(game_id, now);
    }

    /// A member left the game, or its host kicked it. The bracket under way keeps its place.
    pub(super) fn tournament_left(&mut self, game_id: u32, user_id: u64, kicked: bool, now: Instant) {
        let Some(tournament) = self.games.get_mut(&game_id).and_then(|game| game.tournament.as_mut()) else { return };
        let setup = tournament.phase == Phase::Setup;
        let Some(entry) = tournament.entry_mut(user_id) else { return };
        if setup || entry.role != Role::Player {
            tournament.people.retain(|entry| entry.user_id != Some(user_id));
        } else {
            entry.user_id = None;
            entry.kicked = kicked;
        }
        if setup {
            tournament.seat();
        }
        self.tell_tournament(game_id, now);
    }

    /// A player of the match in play left its challenge by the pause menu: the other wins that
    /// game. One whose game could not load the challenge says the same.
    pub(super) fn tournament_left_challenge(&mut self, game_id: u32, user_id: u64) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(tournament) = game.tournament.as_mut() else { return };
        let Stand::Playing { users, .. } = tournament.stand else { return };
        let Some(side) = users.iter().position(|&user| user == user_id) else { return };
        match game.phase {
            GamePhase::Loading { .. } => tournament.failed_loads[side] += 1,
            GamePhase::Challenge { all_complete: false, .. } => tournament.win(1 - side),
            _ => {}
        }
    }

    /// The results of a challenge: the match's game is won, or drawn and played again.
    pub(super) fn tournament_result(&mut self, game_id: u32, rows: &[PlayerStats], now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let session = game.session;
        let Some(tournament) = game.tournament.as_mut() else { return };
        let Stand::Playing { session: playing, users, ref mut over } = tournament.stand else { return };
        if playing != session || std::mem::replace(over, true) {
            return;
        }
        if let Some(side) = winner(rows, users) {
            tournament.win(side);
        } else {
            tournament.draws += 1;
            if tournament.draws >= MOST_DRAWS {
                (tournament.hold, tournament.draws) = (true, 0);
            }
        }
        self.tell_tournament(game_id, now);
    }

    /// Takes the game back to lobby skate from a challenge that does not go on.
    fn recall(&mut self, game_id: u32) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        if matches!(game.phase, GamePhase::LobbySkate) {
            return;
        }
        game.phase = GamePhase::LobbySkate;
        game.activity = None;
        let session = game.session;
        self.broadcast(game_id, &ServerMessage::GameReset { kind: reset::LOBBY_SKATE, seed: 0, session, participants: [0; MAX_PLAYERS], activity: 0 }, None);
    }

    /// Moves a tournament under way on: the match over to its result, the break before the next,
    /// the game to its place, its players awaited, its start.
    pub(super) fn advance_tournament(&mut self, game_id: u32, now: Instant) {
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(tournament) = game.tournament.as_mut().filter(|tournament| tournament.phase == Phase::Running) else { return };
        let lobby = matches!(game.phase, GamePhase::LobbySkate);
        if let Stand::Playing { users, .. } = tournament.stand {
            if lobby {
                tournament.rest(now);
            } else {
                let short = match &game.phase {
                    GamePhase::Loading { participants, .. } | GamePhase::Challenge { participants, all_complete: false, .. } => {
                        !users.iter().all(|user| participants.contains(user))
                    }
                    _ => false,
                };
                if !short {
                    return;
                }
                tournament.rest(now);
                self.recall(game_id);
            }
            self.tell_tournament(game_id, now);
            return;
        }
        if !lobby || game.change.is_some() {
            return;
        }
        if std::mem::take(&mut tournament.moving) {
            tournament.settled = now + SETTLE;
        }
        let Some((index, seats)) = tournament.bracket.current() else {
            tournament.phase = Phase::Done;
            (tournament.stand, tournament.hold) = (Stand::Idle, false);
            let champion = tournament.bracket.champion().and_then(|id| tournament.people.iter().find(|entry| entry.id == id));
            (self.log)(&format!("game {game_id}'s tournament is over: {} won it", champion.map_or("no one", |entry| &entry.name)));
            self.tell_tournament(game_id, now);
            return;
        };
        if tournament.hold {
            return;
        }
        match tournament.stand {
            Stand::Break { until } if now >= until => {
                let Setting { challenge_type, challenge_key, .. } = tournament.setting(index);
                if (challenge_type, challenge_key) != (game.attributes.challenge_type, game.attributes.challenge_key) {
                    tournament.moving = true;
                    (self.log)(&format!("game {game_id}'s tournament goes to {}", stats::challenge_name(challenge_key)));
                    self.begin_change(game_id, challenge_type, challenge_key, now);
                    return;
                }
                tournament.stand = Stand::Waiting { until: now + ABSENT_TIME, commentators: now + COMMENTATOR_WAIT };
            }
            Stand::Waiting { until, commentators } => {
                let settled = tournament.settled;
                let entrants = seats.map(|id| tournament.people.iter().find(|entry| entry.id == id));
                let users = entrants.map(|entry| entry.and_then(|entry| entry.user_id));
                let here = users.map(|user| user.is_some_and(|user| game.members.iter().any(|member| member.user_id == user)));
                let failed = tournament.failed_loads.map(|failed| failed >= MOST_FAILED_LOADS);
                let kicked = entrants.map(|entry| entry.is_none_or(|entry| entry.kicked));
                let waiting: Vec<u64> =
                    tournament.people.iter().filter(|entry| entry.role == Role::Commentator).filter_map(|entry| entry.user_id).collect();
                let round_lock = u32::from(tournament.setting(index).round_lock);
                let game = &*game;
                let ready = users.map(|user| user.is_some_and(|user| game.settled(user, settled, now)));
                let gone = [0, 1].map(|side| kicked[side] || failed[side] || (now >= until && !ready[side]));
                if gone[0] || gone[1] {
                    // Of two who did not come, one who is in the game goes through, else the
                    // first seat's: the bracket needs someone in the next match.
                    let side = usize::from(gone[0] && (!gone[1] || (here[1] && !here[0])));
                    self.forfeit(game_id, index, side, now);
                } else if let [Some(a), Some(b)] = users
                    && ready == [true; 2]
                    && (now >= commentators || waiting.iter().all(|&user| game.settled(user, settled, now)))
                {
                    self.play_match(game_id, [a, b], round_lock, now);
                } else {
                    return;
                }
            }
            _ => return,
        }
        self.tell_tournament(game_id, now);
    }

    /// The match goes to the player in seat `side`: the other did not come.
    fn forfeit(&mut self, game_id: u32, index: usize, side: usize, now: Instant) {
        let Some(tournament) = self.games.get_mut(&game_id).and_then(|game| game.tournament.as_mut()) else { return };
        tournament.decide(index, side, true);
        tournament.rest(now);
        (self.log)(&format!("game {game_id}'s tournament: match {index} is forfeited"));
    }

    fn play_match(&mut self, game_id: u32, users: [u64; 2], round_lock: u32, now: Instant) {
        if let Some(game) = self.games.get_mut(&game_id)
            && game.round_lock != round_lock
        {
            game.round_lock = round_lock;
            self.broadcast(game_id, &ServerMessage::ChallengeOption { option: option::ROUND_LOCK, value: round_lock }, None);
        }
        self.load_challenge(game_id, users.to_vec(), now);
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let session = game.session;
        if let Some(tournament) = game.tournament.as_mut() {
            tournament.stand = Stand::Playing { session, users, over: false };
        }
    }
}

/// `Command::Start`: why it does not, or `None`.
fn start(tournament: &mut Tournament, now: Instant) -> Option<u8> {
    match tournament.phase {
        Phase::Setup => {
            if tournament.players().len() < 2 {
                return Some(refusal::TOO_FEW);
            }
            if (0..tournament.bracket.matches.len()).any(|index| tournament.setting(index).challenge_key == 0) {
                return Some(refusal::NO_CHALLENGE);
            }
            tournament.phase = Phase::Running;
            tournament.stand = Stand::Break { until: now + GAME_BREAK };
        }
        Phase::Running => match &mut tournament.stand {
            Stand::Break { until } => *until = now,
            Stand::Waiting { until, .. } => *until = now + ABSENT_TIME,
            _ => {}
        },
        Phase::Done => return Some(refusal::NOT_NOW),
    }
    tournament.hold = false;
    None
}

/// A tournament's match needs both of its players, whatever its challenge takes otherwise.
pub(super) const fn fewest(tournament: bool, challenge_type: u8) -> usize {
    if tournament { 2 } else { challenge::min_participants(challenge_type) }
}

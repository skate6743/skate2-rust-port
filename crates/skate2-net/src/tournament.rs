//! Tournaments (PC port addition; `docs/online/tournaments.md`): a double elimination bracket of
//! one-against-one matches a game's host runs with its members, played one at a time while the
//! others watch. Here are the bracket's rules and the messages; `server/tournament.rs` runs one.
//!
//! Only a client that asked for [`crate::ce_items::FEATURE_TOURNAMENT`] at connect is ever in a
//! tournament's game or sent one of these messages.

use crate::codec::{DecodeError, DecodeResult, Reader, Writer};
use crate::protocol::{MAX_MEMBERS, MAX_NAME, challenge, option};

/// The messages' tags: above the game's own and below the custom items' (`0xC0`).
pub const TAG: u8 = 0xB0;
pub const REFUSED_TAG: u8 = 0xB1;

/// The most players a bracket holds; the rest of a tournament's members commentate or watch.
pub const MAX_ENTRANTS: usize = 32;
/// The rounds a bracket can have, as the host sets them: the winners' five, the losers' eight
/// and the grand final. A smaller bracket uses the first of each.
pub const GROUPS: usize = 14;
const LOSERS: u8 = 5;
const GRAND_FINAL: u8 = 13;
/// `Command::Round`'s group for every round at once.
pub const EVERY_GROUP: u8 = 0xff;
/// On the wire, a seat no one takes, no winner, no current match or no champion.
pub const NONE: u8 = 0xff;
/// On the wire, a seat whose player earlier matches have yet to decide.
pub const PENDING: u8 = 0xfe;
/// The longest match, in games.
pub const MAX_BEST_OF: u8 = 7;
/// The most people a tournament names: its members, and the entrants who left it.
const MAX_PEOPLE: usize = MAX_MEMBERS + MAX_ENTRANTS;

/// Why the server does not do what the host asked (`ServerMessage::TournamentRefused`).
pub mod refusal {
    /// A member's game knows no tournaments.
    pub const OLD_GAME: u8 = 0;
    /// The game is not in lobby skate, or changing location.
    pub const NOT_NOW: u8 = 1;
    /// Fewer than two players.
    pub const TOO_FEW: u8 = 2;
    /// A round has no challenge.
    pub const NO_CHALLENGE: u8 = 3;
    /// The bracket is full.
    pub const FULL: u8 = 4;
    /// A member's game does not have a challenge a match plays.
    pub const MISSING: u8 = 5;
}

/// Whether a tournament's matches play this type of challenge.
#[must_use]
pub const fn plays(challenge_type: u8) -> bool {
    matches!(challenge_type, challenge::ONE_UP | challenge::OWN_THE_SPOT | challenge::BEST_TRICK | challenge::JAM)
}

/// What a match plays: the challenge (key 0 until the host picks one), the most games, and the
/// round a 1-Up starts every one of its rounds at (`option::ROUND_LOCK`; 0: each at its own).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub challenge_type: u8,
    pub challenge_key: u64,
    pub best_of: u8,
    pub round_lock: u8,
}

impl Default for Setting {
    fn default() -> Self {
        Self { challenge_type: challenge::ONE_UP, challenge_key: 0, best_of: 1, round_lock: 0 }
    }
}

impl Setting {
    fn write(self, w: &mut Writer) {
        w.u8(self.challenge_type);
        w.u64(self.challenge_key);
        w.u8(self.best_of);
        w.u8(self.round_lock);
    }

    fn read(r: &mut Reader<'_>) -> DecodeResult<Self> {
        let setting = Self { challenge_type: r.u8()?, challenge_key: r.u64()?, best_of: r.u8()?, round_lock: r.u8()? };
        let most_locks = if setting.challenge_type == challenge::ONE_UP { option::MAX_ROUND_LOCK } else { 0 };
        if !plays(setting.challenge_type)
            || setting.best_of % 2 == 0
            || setting.best_of > MAX_BEST_OF
            || u32::from(setting.round_lock) > most_locks
        {
            return Err(DecodeError("tournament setting"));
        }
        Ok(setting)
    }
}

/// What a member does in the tournament.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Player,
    Commentator,
    Watcher,
}

impl Role {
    const fn code(self) -> u8 {
        match self {
            Self::Player => 0,
            Self::Commentator => 1,
            Self::Watcher => 2,
        }
    }

    fn read(r: &mut Reader<'_>) -> DecodeResult<Self> {
        Ok(match r.u8()? {
            0 => Self::Player,
            1 => Self::Commentator,
            2 => Self::Watcher,
            _ => return Err(DecodeError("tournament role")),
        })
    }
}

/// What the host asks (`ClientMessage::Tournament`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The game becomes a tournament's lobby.
    Open,
    SetRole { user_id: u64, role: Role },
    /// Trades the players of two seats of the first round, either of them empty or not.
    Swap { a: u8, b: u8 },
    /// Draws the first round at random.
    Shuffle,
    /// What a round plays, or [`EVERY_GROUP`].
    Round { group: u8, setting: Setting },
    /// What one match plays instead of its round's; `None`: its round's again.
    Match { index: u8, setting: Option<Setting> },
    /// Starts the tournament, goes on after a hold, or cuts the break before a match short.
    Start,
    /// No further match starts until [`Command::Start`].
    Hold,
    /// The current match goes to the player in seat `side`.
    Award { index: u8, side: u8 },
    /// Plays the match in play, or the last one decided, again from the start.
    Replay,
    /// Back to the setup, the results gone.
    Reset,
}

impl Command {
    pub(crate) fn write(self, w: &mut Writer) {
        match self {
            Self::Open => w.u8(0),
            Self::SetRole { user_id, role } => {
                w.u8(1);
                w.u64(user_id);
                w.u8(role.code());
            }
            Self::Swap { a, b } => {
                w.u8(2);
                w.u8(a);
                w.u8(b);
            }
            Self::Shuffle => w.u8(3),
            Self::Round { group, setting } => {
                w.u8(4);
                w.u8(group);
                setting.write(w);
            }
            Self::Match { index, setting } => {
                w.u8(5);
                w.u8(index);
                write_optional(w, setting);
            }
            Self::Start => w.u8(6),
            Self::Hold => w.u8(7),
            Self::Award { index, side } => {
                w.u8(8);
                w.u8(index);
                w.u8(side);
            }
            Self::Replay => w.u8(9),
            Self::Reset => w.u8(10),
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> DecodeResult<Self> {
        Ok(match r.u8()? {
            0 => Self::Open,
            1 => Self::SetRole { user_id: r.u64()?, role: Role::read(r)? },
            2 => Self::Swap { a: r.u8()?, b: r.u8()? },
            3 => Self::Shuffle,
            4 => Self::Round { group: r.u8()?, setting: Setting::read(r)? },
            5 => Self::Match { index: r.u8()?, setting: read_optional(r)? },
            6 => Self::Start,
            7 => Self::Hold,
            8 => {
                let (index, side) = (r.u8()?, r.u8()?);
                if side > 1 {
                    return Err(DecodeError("tournament side"));
                }
                Self::Award { index, side }
            }
            9 => Self::Replay,
            10 => Self::Reset,
            _ => return Err(DecodeError("tournament command")),
        })
    }
}

fn write_optional(w: &mut Writer, setting: Option<Setting>) {
    w.bool(setting.is_some());
    if let Some(setting) = setting {
        setting.write(w);
    }
}

fn read_optional(r: &mut Reader<'_>) -> DecodeResult<Option<Setting>> {
    Ok(if r.bool()? { Some(Setting::read(r)?) } else { None })
}

/// Where a seat's player comes from.
#[derive(Clone, Copy, Debug)]
enum Source {
    Seed(usize),
    Winner(usize),
    Loser(usize),
    /// The same seat of the grand final, once the losers' champion has won it: both have then
    /// lost one match, and a last one decides.
    Again(usize, usize),
}

/// Who has a seat of a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seat {
    Pending,
    /// No one: the other seat's player goes through unplayed.
    Empty,
    /// An entrant, by its id in the tournament.
    Entrant(u8),
}

impl Seat {
    const fn code(self) -> u8 {
        match self {
            Self::Pending => PENDING,
            Self::Empty => NONE,
            Self::Entrant(id) => id,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Match {
    /// Its round, of [`GROUPS`].
    pub group: u8,
    sources: [Source; 2],
    /// The games each seat has won.
    pub wins: [u8; 2],
    pub winner: Option<usize>,
    /// It was decided without a last game: a player did not come, or the host awarded it.
    pub forfeit: bool,
    /// What it plays instead of its round's.
    pub setting: Option<Setting>,
}

/// A double elimination bracket. Its matches are in the order they are played: each comes after
/// the ones its players come from.
#[derive(Clone, Debug)]
pub struct Bracket {
    /// The first round's seats, two a match; a power of two of them.
    pub seeds: Vec<Option<u8>>,
    pub matches: Vec<Match>,
}

/// The first round's seats for a number of players.
#[must_use]
pub fn seats_for(players: usize) -> usize {
    players.max(2).next_power_of_two()
}

/// The first round of `players` in order of seed: the first seeds meet last, and the seats left
/// over are theirs to walk through.
#[must_use]
pub fn seeded(players: &[u8]) -> Vec<Option<u8>> {
    let mut order = vec![0];
    while order.len() < seats_for(players.len()) {
        let last = order.len() * 2 - 1;
        order = order.into_iter().flat_map(|seed| [seed, last - seed]).collect();
    }
    order.into_iter().map(|seed| players.get(seed).copied()).collect()
}

impl Bracket {
    #[must_use]
    pub fn new(seeds: Vec<Option<u8>>) -> Self {
        let mut matches: Vec<Match> = Vec::new();
        let mut add = |group: u8, pairs: Vec<[Source; 2]>| -> Vec<usize> {
            pairs
                .into_iter()
                .map(|sources| {
                    matches.push(Match { group, sources, wins: [0; 2], winner: None, forfeit: false, setting: None });
                    matches.len() - 1
                })
                .collect()
        };
        let pairs = |sources: Vec<Source>| -> Vec<[Source; 2]> { sources.chunks_exact(2).map(|pair| [pair[0], pair[1]]).collect() };
        let mut upper = add(0, pairs((0..seeds.len()).map(Source::Seed).collect()));
        let mut lower: Vec<Source> = upper.iter().map(|&index| Source::Loser(index)).collect();
        let mut round = 1;
        while upper.len() > 1 {
            upper = add(round, pairs(upper.iter().map(|&index| Source::Winner(index)).collect()));
            // The losers' bracket plays two rounds for each of the winners': its own players
            // first, then those left against the winners' round's losers, taken from the other
            // end so that players who have met do not meet again at once.
            let own = add(LOSERS + 2 * (round - 1), pairs(lower));
            let met = own.iter().zip(upper.iter().rev()).map(|(&own, &dropped)| [Source::Winner(own), Source::Loser(dropped)]).collect();
            lower = add(LOSERS + 2 * (round - 1) + 1, met).into_iter().map(Source::Winner).collect();
            round += 1;
        }
        let last = add(GRAND_FINAL, vec![[Source::Winner(upper[0]), lower[0]]])[0];
        add(GRAND_FINAL, vec![[Source::Again(last, 0), Source::Again(last, 1)]]);
        Self { seeds, matches }
    }

    /// Who has each match's seats, as the results so far have it.
    #[must_use]
    pub fn seats(&self) -> Vec<[Seat; 2]> {
        let mut seats: Vec<[Seat; 2]> = Vec::with_capacity(self.matches.len());
        let mut outcomes: Vec<[Seat; 2]> = Vec::with_capacity(self.matches.len());
        for held in &self.matches {
            let seat = |source: Source| match source {
                Source::Seed(seed) => self.seeds[seed].map_or(Seat::Empty, Seat::Entrant),
                Source::Winner(from) => outcomes[from][0],
                Source::Loser(from) => outcomes[from][1],
                Source::Again(from, side) => match self.matches[from].winner {
                    Some(1) => seats[from][side],
                    Some(_) => Seat::Empty,
                    None => Seat::Pending,
                },
            };
            let [a, b] = held.sources.map(seat);
            outcomes.push(match (held.winner, a, b) {
                (Some(0), ..) => [a, b],
                (Some(_), ..) => [b, a],
                (None, Seat::Pending, _) | (None, _, Seat::Pending) | (None, Seat::Entrant(_), Seat::Entrant(_)) => [Seat::Pending; 2],
                (None, Seat::Empty, other) | (None, other, Seat::Empty) => [other, Seat::Empty],
            });
            seats.push([a, b]);
        }
        seats
    }

    /// The match to play now, or in play, and its two entrants; `None` once all are decided.
    #[must_use]
    pub fn current(&self) -> Option<(usize, [u8; 2])> {
        self.seats().into_iter().enumerate().find_map(|(index, seats)| match seats {
            [Seat::Entrant(a), Seat::Entrant(b)] if self.matches[index].winner.is_none() => Some((index, [a, b])),
            _ => None,
        })
    }

    /// The tournament's winner, once every match is decided.
    #[must_use]
    pub fn champion(&self) -> Option<u8> {
        if self.current().is_some() {
            return None;
        }
        let last = self.decided()?;
        match self.seats()[last][self.matches[last].winner?] {
            Seat::Entrant(id) => Some(id),
            _ => None,
        }
    }

    /// The last match decided.
    #[must_use]
    pub fn decided(&self) -> Option<usize> {
        self.matches.iter().rposition(|held| held.winner.is_some())
    }
}

/// How far the tournament is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The host arranges the bracket.
    Setup,
    Running,
    /// It has a champion.
    Done,
}

/// What the current match waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Nothing: no match is on.
    Idle,
    /// The break before it, for `remaining` milliseconds.
    Break,
    /// Its players to be in the game's world at its place, forfeiting it in `remaining`.
    Waiting,
    Playing,
}

/// One person of a tournament: a member, or an entrant who has left the game (user id 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub id: u8,
    pub user_id: u64,
    pub role: Role,
    pub name: String,
}

/// A match as the members see it: seats hold an entrant's id, [`NONE`] or [`PENDING`], `winner`
/// the seat or [`NONE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchState {
    pub group: u8,
    pub seats: [u8; 2],
    pub wins: [u8; 2],
    pub winner: u8,
    pub forfeit: bool,
    pub setting: Option<Setting>,
}

/// The whole tournament (`ServerMessage::Tournament`), to every member at each change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub phase: Phase,
    pub stage: Stage,
    /// The host has stopped it after the match in play.
    pub hold: bool,
    pub remaining: u32,
    /// The current match, or [`NONE`].
    pub current: u8,
    /// The champion's id, or [`NONE`].
    pub champion: u8,
    pub people: Vec<Person>,
    /// The first round's seats: an entrant's id or [`NONE`].
    pub seeds: Vec<u8>,
    pub settings: [Setting; GROUPS],
    pub matches: Vec<MatchState>,
}

impl State {
    /// The bracket's part of the state.
    #[must_use]
    pub fn matches_of(bracket: &Bracket) -> Vec<MatchState> {
        bracket
            .matches
            .iter()
            .zip(bracket.seats())
            .map(|(held, seats)| MatchState {
                group: held.group,
                seats: seats.map(Seat::code),
                wins: held.wins,
                winner: held.winner.and_then(|side| u8::try_from(side).ok()).unwrap_or(NONE),
                forfeit: held.forfeit,
                setting: held.setting,
            })
            .collect()
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u8(match self.phase {
            Phase::Setup => 0,
            Phase::Running => 1,
            Phase::Done => 2,
        });
        w.u8(match self.stage {
            Stage::Idle => 0,
            Stage::Break => 1,
            Stage::Waiting => 2,
            Stage::Playing => 3,
        });
        w.bool(self.hold);
        w.u32(self.remaining);
        w.u8(self.current);
        w.u8(self.champion);
        w.varint(self.people.len() as u64);
        for person in &self.people {
            w.u8(person.id);
            w.u64(person.user_id);
            w.u8(person.role.code());
            w.string(&person.name);
        }
        w.bytes(&self.seeds);
        for setting in self.settings {
            setting.write(w);
        }
        w.varint(self.matches.len() as u64);
        for held in &self.matches {
            w.u8(held.group);
            w.raw(&held.seats);
            w.raw(&held.wins);
            w.u8(held.winner);
            w.bool(held.forfeit);
            write_optional(w, held.setting);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> DecodeResult<Self> {
        let phase = match r.u8()? {
            0 => Phase::Setup,
            1 => Phase::Running,
            2 => Phase::Done,
            _ => return Err(DecodeError("tournament phase")),
        };
        let stage = match r.u8()? {
            0 => Stage::Idle,
            1 => Stage::Break,
            2 => Stage::Waiting,
            3 => Stage::Playing,
            _ => return Err(DecodeError("tournament stage")),
        };
        let (hold, remaining, current, champion) = (r.bool()?, r.u32()?, r.u8()?, r.u8()?);
        let people = (0..r.len(MAX_PEOPLE)?)
            .map(|_| Ok(Person { id: r.u8()?, user_id: r.u64()?, role: Role::read(r)?, name: r.string(MAX_NAME)? }))
            .collect::<DecodeResult<_>>()?;
        let seeds = r.bytes(MAX_ENTRANTS)?.to_vec();
        let mut settings = [Setting::default(); GROUPS];
        for setting in &mut settings {
            *setting = Setting::read(r)?;
        }
        let matches = (0..r.len(2 * MAX_ENTRANTS)?)
            .map(|_| {
                let group = r.u8()?;
                if usize::from(group) >= GROUPS {
                    return Err(DecodeError("tournament round"));
                }
                Ok(MatchState { group, seats: [r.u8()?, r.u8()?], wins: [r.u8()?, r.u8()?], winner: r.u8()?, forfeit: r.bool()?, setting: read_optional(r)? })
            })
            .collect::<DecodeResult<_>>()?;
        Ok(Self { phase, stage, hold, remaining, current, champion, people, seeds, settings, matches })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Plays a bracket out, `win` picking each match's winning seat, and returns the losses of
    /// every entrant and the matches played.
    fn play(players: u8, mut win: impl FnMut(usize, [u8; 2]) -> usize) -> (Bracket, BTreeMap<u8, u32>, usize) {
        let mut bracket = Bracket::new(seeded(&(0..players).collect::<Vec<_>>()));
        let mut losses: BTreeMap<u8, u32> = (0..players).map(|id| (id, 0)).collect();
        let mut played = 0;
        while let Some((index, seats)) = bracket.current() {
            assert_ne!(seats[0], seats[1]);
            assert!(seats.iter().all(|id| losses[id] < 2), "a player out of the tournament has a seat");
            assert_eq!(bracket.champion(), None);
            let side = win(index, seats);
            bracket.matches[index].winner = Some(side);
            *losses.get_mut(&seats[1 - side]).unwrap() += 1;
            played += 1;
            assert!(played < 64);
        }
        (bracket, losses, played)
    }

    /// Every size of bracket, whoever wins: each player but the champion loses exactly twice, so
    /// a tournament of n takes 2n-2 matches, one more when the champion lost one.
    #[test]
    fn everyone_but_the_champion_loses_twice() {
        for players in 2..=32 {
            for rule in 0..6_usize {
                let mut turn = rule;
                let (bracket, losses, played) = play(players, |index, seats| match rule {
                    0 => 0,
                    1 => 1,
                    2 => usize::from(seats[1] < seats[0]),
                    3 => usize::from(seats[1] > seats[0]),
                    _ => {
                        turn = (turn * 31 + index + usize::from(seats[0])) % 1009;
                        turn % 2
                    }
                });
                let champion = bracket.champion().expect("a champion");
                let lost = losses[&champion];
                assert!(lost < 2);
                assert!(losses.iter().all(|(&id, &lost)| id == champion || lost == 2), "{players} players, rule {rule}: {losses:?}");
                assert_eq!(played, 2 * usize::from(players) - 2 + lost as usize);
            }
        }
    }

    #[test]
    fn a_full_bracket_has_63_matches_and_every_round() {
        let bracket = Bracket::new(seeded(&(0..32).collect::<Vec<_>>()));
        assert_eq!(bracket.matches.len(), 63);
        assert!((0..GROUPS).all(|group| bracket.matches.iter().any(|held| usize::from(held.group) == group)));
    }

    /// The seats left over go to the first seeds, one a match, and the first two seeds meet last.
    #[test]
    fn seeds_are_spread() {
        assert_eq!(seeded(&[0, 1, 2, 3, 4]), [Some(0), None, Some(3), Some(4), Some(1), None, Some(2), None]);
        for players in 2..=32_u8 {
            let seeds = seeded(&(0..players).collect::<Vec<_>>());
            assert!(seeds.chunks(2).all(|pair| pair.iter().any(Option::is_some)));
        }
    }

    /// The host may leave a first round match empty: it is passed over.
    #[test]
    fn empty_matches_are_passed_over() {
        let mut bracket = Bracket::new(vec![Some(0), None, None, None, Some(1), Some(2), Some(3), Some(4)]);
        let mut played = 0;
        while let Some((index, _)) = bracket.current() {
            bracket.matches[index].winner = Some(0);
            played += 1;
        }
        assert!(bracket.champion().is_some());
        assert_eq!(played, 8);
    }

    #[test]
    fn the_state_survives_the_wire() {
        let mut bracket = Bracket::new(seeded(&[0, 1, 2]));
        let jam = Setting { challenge_type: challenge::JAM, challenge_key: 77, best_of: 3, round_lock: 0 };
        bracket.matches[1].setting = Some(Setting { round_lock: 2, ..Setting::default() });
        bracket.matches[1].winner = Some(1);
        let state = State {
            phase: Phase::Running,
            stage: Stage::Break,
            hold: true,
            remaining: 9_000,
            current: 2,
            champion: NONE,
            people: vec![Person { id: 4, user_id: 99, role: Role::Commentator, name: "Mic".into() }],
            seeds: vec![0, NONE, 1, 2],
            settings: [jam; GROUPS],
            matches: State::matches_of(&bracket),
        };
        let mut w = Writer::new();
        state.write(&mut w);
        let mut r = Reader::new(w.as_slice());
        assert_eq!(State::read(&mut r), Ok(state));
        assert!(r.is_empty());
    }

    #[test]
    fn a_setting_the_game_cannot_play_does_not_decode() {
        for bad in [
            Setting { challenge_type: challenge::SKATE, ..Setting::default() },
            Setting { best_of: 2, ..Setting::default() },
            Setting { best_of: 9, ..Setting::default() },
            Setting { round_lock: 33, ..Setting::default() },
            Setting { challenge_type: challenge::OWN_THE_SPOT, round_lock: 1, ..Setting::default() },
        ] {
            let mut w = Writer::new();
            Command::Round { group: 0, setting: bad }.write(&mut w);
            assert!(Command::read(&mut Reader::new(w.as_slice())).is_err());
        }
    }
}

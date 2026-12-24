//! Tournaments on the server (`docs/online/tournaments.md`): the lobby, the matches one after the
//! other, who sees whom, players who go and come back, and the host's hand on it all.

use super::{Net, frame, free_skate, play};
use crate::frames::INTERVAL;
use crate::protocol::{ClientMessage, GameResult, LobbyInfo, PlayNowMode, ServerMessage, challenge, leave, option, play_now, request, reset};
use crate::tournament::{Command, EVERY_GROUP, MAX_ENTRANTS, NONE, Phase, Role, Setting, Stage, State, refusal};
use std::net::SocketAddr;

const JAM: Setting = Setting { challenge_type: challenge::JAM, challenge_key: 0x99, best_of: 1, round_lock: 0 };

struct Event {
    net: Net,
    /// The clients in the lobby, the host first, with their user ids.
    clients: Vec<(usize, u64)>,
    tick: u32,
    state: Option<State>,
}

impl Event {
    /// A free skate of `players`, opened as a tournament, whose matches all play `setting`.
    fn new(players: usize, setting: Setting) -> Self {
        let mut event = Self { net: Net::new(), clients: Vec::new(), tick: 0, state: None };
        event.join("P0");
        event.command(Command::Open);
        event.skate(300);
        for player in 1..players {
            event.join(&format!("P{player}"));
        }
        event.command(Command::Round { group: EVERY_GROUP, setting });
        event.skate(300);
        event
    }

    fn connect(&mut self, name: &str) -> usize {
        let client = self.net.add(name);
        self.net.tournaments.push(client);
        self.net.run(50);
        client
    }

    fn join(&mut self, name: &str) -> usize {
        let client = self.connect(name);
        self.enter(client);
        client
    }

    /// The client makes the game, or joins it from the lobby browser, and skates in it.
    fn enter(&mut self, client: usize) {
        if self.clients.is_empty() {
            self.net.send(client, &free_skate(true, None));
        } else {
            self.net.send(client, &ClientMessage::ListLobbies);
            self.net.run(50);
            let game = self.listed(client).expect("the tournament is listed").game;
            self.net.send(client, &ClientMessage::JoinLobby { game });
        }
        self.net.send(client, &ClientMessage::Recipe(vec![1; 40]));
        self.net.run(50);
        let user = self.net.messages(client).into_iter().find_map(|message| match message {
            ServerMessage::GameJoined { slot, players, .. } => players.iter().find(|player| player.slot == slot).map(|player| player.user_id),
            _ => None,
        });
        self.clients.push((client, user.expect("joined")));
    }

    fn listed(&mut self, client: usize) -> Option<LobbyInfo> {
        self.net.messages(client).into_iter().find_map(|message| match message {
            ServerMessage::Lobbies(mut lobbies) => lobbies.pop(),
            _ => None,
        })
    }

    fn command(&mut self, command: Command) {
        let host = self.clients[0].0;
        self.net.send(host, &ClientMessage::Tournament(command));
    }

    /// Every client skates for `ms`, but for the ones whose game is stopped.
    fn skate(&mut self, ms: u64) {
        for _ in 0..ms / 100 {
            for &(client, _) in &self.clients {
                if !self.net.frozen.contains(&client) {
                    let frames: Vec<_> = (self.tick..self.tick + INTERVAL).map(frame).collect();
                    self.net.clients[client].1.send_frames(&frames);
                }
            }
            self.tick += INTERVAL;
            self.net.run(100);
        }
        // Only the host's messages are kept: what the others hear is taken as it is tested.
        let host = self.clients[0].0;
        let state = self.net.clients[host].2.iter().rev().find_map(|event| match event {
            crate::client::ClientEvent::Message(ServerMessage::Tournament(state)) => Some((**state).clone()),
            _ => None,
        });
        self.state = state.or(self.state.take());
    }

    fn state(&self) -> &State {
        self.state.as_ref().expect("the tournament's state")
    }

    fn user_of(&self, id: u8) -> u64 {
        self.state().people.iter().find(|person| person.id == id).expect("a person").user_id
    }

    fn client_of(&self, user: u64) -> usize {
        self.clients.iter().find(|(_, held)| *held == user).expect("a client").0
    }

    /// Skates until the current match plays, and returns its players.
    fn await_match(&mut self) -> [u64; 2] {
        for _ in 0..400 {
            if self.state().stage == Stage::Playing {
                let seats = self.state().matches[usize::from(self.state().current)].seats;
                return seats.map(|id| self.user_of(id));
            }
            self.skate(100);
        }
        panic!("no match started: {:?}", self.state());
    }

    fn load(&mut self, users: [u64; 2]) {
        for user in users {
            let client = self.client_of(user);
            self.net.send(client, &ClientMessage::ChallengeLoaded);
        }
        self.skate(100);
    }

    /// Plays the game under way out, the player in seat `side` ranked first.
    fn finish(&mut self, users: [u64; 2], side: usize) {
        self.load(users);
        for (seat, user) in users.into_iter().enumerate() {
            let client = self.client_of(user);
            let ranking = if seat == side { 1 } else { 2 };
            self.net.send(client, &ClientMessage::Complete);
            self.net.send(client, &ClientMessage::Results(GameResult { ranking, score: 10, ..GameResult::default() }));
        }
        self.skate(200);
    }
}

/// Four players play a whole tournament out, moving to the match's place first; each match takes
/// its two players and no other, and the winner of every match is the champion.
#[test]
fn a_tournament_plays_from_the_first_match_to_its_champion() {
    let mut event = Event::new(4, JAM);
    assert_eq!(event.state().phase, Phase::Setup);
    assert_eq!(event.state().seeds.len(), 4);
    event.command(Command::Start);
    event.skate(200);
    assert_eq!(event.state().phase, Phase::Running);
    let champion = event.clients[2].1;
    let mut played = 0;
    while event.state().phase == Phase::Running {
        for &(client, _) in &event.clients.clone() {
            event.net.events(client);
        }
        let users = event.await_match();
        let watcher = event.clients.iter().find(|(_, user)| !users.contains(user)).unwrap().0;
        assert!(event.net.messages(watcher).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, participants, .. }
            if participants.iter().filter(|&&user| user != 0).count() == 2 && users.iter().all(|user| participants.contains(user)))));
        let side = users.iter().position(|&user| user == champion).unwrap_or(0);
        event.finish(users, side);
        assert_ne!(event.state().stage, Stage::Playing, "the results show, and the bracket is at the next match");
        played += 1;
        assert!(played <= 7);
        event.skate(12_000);
    }
    assert_eq!(played, 6, "the champion lost no match");
    assert_eq!(event.state().phase, Phase::Done);
    assert_eq!(event.user_of(event.state().champion), champion);
}

/// The best of three goes to the first to win two games; a draw is played again.
#[test]
fn a_match_of_several_games_and_a_draw() {
    let mut event = Event::new(2, Setting { best_of: 3, ..JAM });
    event.command(Command::Start);
    for (side, wins) in [(0, [1, 0]), (1, [1, 1])] {
        let users = event.await_match();
        event.finish(users, side);
        assert_eq!(event.state().matches[0].wins, wins);
        event.skate(10_000);
    }
    let users = event.await_match();
    event.load(users);
    for user in users {
        let client = event.client_of(user);
        event.net.send(client, &ClientMessage::Complete);
        event.net.send(client, &ClientMessage::Results(GameResult { ranking: 1, score: 5, ..GameResult::default() }));
    }
    event.skate(200);
    assert_eq!(event.state().matches[0].wins, [1, 1], "a draw");
    event.skate(10_000);
    let users = event.await_match();
    event.finish(users, 1);
    assert_eq!((event.state().matches[0].wins, event.state().matches[0].winner), ([1, 2], 1));
}

/// A 1-Up's round lock is its match's own, at the place before it too, and is told before the match
/// loads.
#[test]
fn a_1up_starts_its_rounds_where_its_match_says() {
    let one_up = |challenge_key, round_lock| Setting { challenge_type: challenge::ONE_UP, challenge_key, best_of: 1, round_lock };
    let mut event = Event::new(2, one_up(0x55, 2));
    event.command(Command::Match { index: 1, setting: Some(one_up(0x66, 2)) });
    event.command(Command::Match { index: 2, setting: Some(one_up(0x66, 0)) });
    event.command(Command::Start);
    let mut heard = Vec::new();
    for _ in 0..3 {
        let users = event.await_match();
        // The second seat wins each: the grand final's is the losers' side's, so a last match decides.
        event.finish(users, 1);
        heard.extend(event.net.messages(event.clients[1].0).into_iter().filter_map(|message| match message {
            ServerMessage::ChallengeOption { option: option::ROUND_LOCK, value } => Some(Some(value)),
            ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. } => Some(None),
            _ => None,
        }));
        event.skate(12_000);
    }
    assert_eq!(heard, [Some(2), None, Some(2), None, Some(0), None]);
}

/// A player who drops out has two minutes to come back and play the match again; after that the
/// other goes through, and the one who comes back later still has the losers' bracket.
#[test]
fn a_player_who_drops_out_is_waited_for_then_forfeits() {
    let mut event = Event::new(3, JAM);
    event.command(Command::Start);
    let users = event.await_match();
    event.load(users);
    let gone = users.iter().position(|&user| user != event.clients[0].1).unwrap();
    let client = event.client_of(users[gone]);
    event.net.send(client, &ClientMessage::LeaveGame);
    event.clients.retain(|&(held, _)| held != client);
    event.skate(30_000);
    assert_eq!(event.state().stage, Stage::Waiting);
    // It comes back on a new sign-in and has its seat again.
    let (addr, name) = (event.net.clients[client].0, format!("P{client}"));
    event.net.clients[client].1.disconnect();
    event.net.run(50);
    let again = event.net.add_at(&name, crate::crypto::Build::DEVELOPMENT, SocketAddr::from((addr.ip(), 4001)));
    event.net.tournaments.push(again);
    event.net.run(50);
    event.enter(again);
    event.skate(1_000);
    let users = event.await_match();
    assert!(users.contains(&event.clients.last().unwrap().1), "back in its seat");
    // Gone for good.
    event.load(users);
    let side = users.iter().position(|&user| user == event.clients.last().unwrap().1).unwrap();
    event.net.send(again, &ClientMessage::LeaveGame);
    event.clients.pop();
    let index = usize::from(event.state().current);
    event.skate(100_000);
    assert_eq!(event.state().matches[index].winner, NONE);
    event.skate(50_000);
    assert_eq!(usize::from(event.state().matches[index].winner), 1 - side);
    assert!(event.state().matches[index].forfeit);
}

/// Leaving the challenge by the menu gives the game to the other player.
#[test]
fn leaving_a_match_s_challenge_loses_it() {
    let mut event = Event::new(2, JAM);
    event.command(Command::Start);
    let users = event.await_match();
    event.load(users);
    let client = event.client_of(users[0]);
    event.net.send(client, &ClientMessage::LeaveChallenge);
    event.skate(200);
    assert_eq!(event.state().matches[0].winner, 1);
}

/// The host arranges the first round, gives out the roles, holds, awards, replays and resets.
#[test]
fn the_host_runs_the_tournament() {
    let mut event = Event::new(5, JAM);
    let before = event.state().seeds.clone();
    assert_eq!(before.len(), 8);
    event.command(Command::Swap { a: 0, b: 2 });
    event.skate(100);
    assert_eq!((event.state().seeds[0], event.state().seeds[2]), (before[2], before[0]));
    // A commentator has no seat.
    let mic = event.clients[4].1;
    event.command(Command::SetRole { user_id: mic, role: Role::Commentator });
    event.skate(100);
    assert_eq!(event.state().seeds.len(), 4);
    assert!(event.state().people.iter().any(|person| person.user_id == mic && person.role == Role::Commentator));
    event.command(Command::Shuffle);
    event.skate(100);
    let mut seeds = event.state().seeds.clone();
    seeds.sort_unstable();
    assert!(seeds.iter().all(|&id| event.user_of(id) != mic));
    // Awarded while it waits, and the hold keeps the next from starting.
    event.command(Command::Start);
    event.command(Command::Hold);
    event.command(Command::Award { index: 0, side: 1 });
    event.skate(30_000);
    assert_eq!((event.state().matches[0].winner, event.state().current, event.state().stage), (1, 1, Stage::Break));
    event.command(Command::Replay);
    event.command(Command::Start);
    event.skate(100);
    assert_eq!((event.state().matches[0].winner, event.state().current, event.state().hold), (NONE, 0, false));
    // The match in play, stopped by the reset.
    let users = event.await_match();
    event.load(users);
    event.net.messages(event.clients[1].0);
    event.command(Command::Reset);
    event.skate(100);
    assert_eq!(event.state().phase, Phase::Setup);
    assert!(event.net.messages(event.clients[1].0).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })));
}

/// The host's own Start Challenge and changes of place do nothing while matches run.
#[test]
fn the_game_s_own_requests_leave_a_tournament_alone() {
    let mut event = Event::new(2, JAM);
    let host = event.clients[0].0;
    event.net.messages(host);
    event.net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    event.command(Command::Start);
    event.net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 7 });
    event.skate(3_000);
    assert!(!event.net.messages(host).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. } | ServerMessage::GameChange { .. })));
}

/// A match shows its players to everyone and no one to them; a commentator is never shown.
#[test]
fn who_sees_whom_in_a_match() {
    let mut event = Event::new(4, JAM);
    let mic = event.clients[3].1;
    event.command(Command::SetRole { user_id: mic, role: Role::Commentator });
    event.command(Command::Start);
    let users = event.await_match();
    event.load(users);
    for &(client, _) in &event.clients.clone() {
        event.net.events(client);
    }
    event.skate(500);
    for &(client, user) in &event.clients.clone() {
        let mut seen: Vec<u64> = event
            .net
            .events(client)
            .into_iter()
            .filter_map(|message| match message {
                crate::client::ClientEvent::Frame { user_id, .. } => Some(user_id),
                _ => None,
            })
            .collect();
        seen.sort_unstable();
        seen.dedup();
        let mut expected: Vec<u64> = users.iter().copied().filter(|&other| other != user).collect();
        if user == mic {
            expected.extend(event.clients.iter().map(|&(_, other)| other).filter(|other| *other != mic && !users.contains(other)));
        }
        expected.sort_unstable();
        assert_eq!(seen, expected);
    }
}

/// Thirty-two players and eight more fit; no one is shown more than seven skaters.
#[test]
fn a_full_lobby() {
    let mut event = Event::new(40, JAM);
    assert_eq!(event.state().seeds.iter().filter(|&&id| id != NONE).count(), MAX_ENTRANTS);
    assert_eq!(event.state().matches.len(), 63);
    assert_eq!(event.state().people.iter().filter(|person| person.role == Role::Watcher).count(), 8);
    let late = event.connect("Late");
    event.net.send(late, &ClientMessage::ListLobbies);
    event.net.run(50);
    let lobby = event.listed(late).expect("listed");
    assert_eq!((lobby.players, lobby.max_players), (40, 40));
    event.net.send(late, &ClientMessage::JoinLobby { game: lobby.game });
    event.net.run(50);
    assert!(event.net.messages(late).contains(&ServerMessage::PlayNowResult { result: play_now::FULL }));
    event.command(Command::Start);
    let users = event.await_match();
    event.load(users);
    for &(client, _) in &event.clients.clone() {
        event.net.events(client);
    }
    event.skate(300);
    for &(client, _) in &event.clients.clone() {
        let mut seen: Vec<u64> = event
            .net
            .events(client)
            .into_iter()
            .filter_map(|message| match message {
                crate::client::ClientEvent::Frame { user_id, .. } => Some(user_id),
                _ => None,
            })
            .collect();
        seen.sort_unstable();
        seen.dedup();
        assert!(!seen.is_empty() && seen.len() <= 7, "{} skaters", seen.len());
    }
}

/// A game that knows no tournaments is offered none, and keeps its own game from becoming one.
#[test]
fn a_game_without_tournaments_stays_out() {
    let mut event = Event::new(2, JAM);
    let plain = event.net.add("Plain");
    event.net.run(50);
    event.net.send(plain, &ClientMessage::ListLobbies);
    event.net.run(50);
    assert!(event.listed(plain).is_none());
    event.net.send(plain, &free_skate(false, None));
    event.net.run(50);
    assert!(event.net.messages(plain).iter().any(|message| matches!(message, ServerMessage::GameJoined { slot: 0, players, .. } if players.len() == 1)));

    let mut net = Net::new();
    let (host, guest) = (net.add("Host"), net.add("Guest"));
    net.tournaments.push(host);
    net.run(50);
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(50);
    net.send(guest, &play(PlayNowMode::Custom, false, None));
    net.run(50);
    net.send(host, &ClientMessage::Tournament(Command::Open));
    net.run(50);
    assert!(net.messages(host).contains(&ServerMessage::TournamentRefused { reason: refusal::OLD_GAME, user_id: 0, challenge_key: 0 }));
}

/// It does not start without two players, a challenge for every round, and every member having it.
#[test]
fn what_a_tournament_needs_to_start() {
    let refused = |event: &mut Event| {
        event.command(Command::Start);
        event.skate(100);
        let host = event.clients[0].0;
        event.net.messages(host).into_iter().find_map(|message| match message {
            ServerMessage::TournamentRefused { reason, user_id, challenge_key } => Some((reason, user_id, challenge_key)),
            _ => None,
        })
    };
    let mut alone = Event::new(1, JAM);
    assert_eq!(refused(&mut alone), Some((refusal::TOO_FEW, 0, 0)));
    let mut event = Event::new(2, Setting::default());
    assert_eq!(refused(&mut event), Some((refusal::NO_CHALLENGE, 0, 0)));
    event.command(Command::Round { group: EVERY_GROUP, setting: JAM });
    let (guest, user) = event.clients[1];
    event.net.send(guest, &ClientMessage::Content(vec![1, 2]));
    event.skate(100);
    assert_eq!(refused(&mut event), Some((refusal::MISSING, user, JAM.challenge_key)));
    assert_eq!(event.state().phase, Phase::Setup);
    // A place it has starts; one it has not is refused under way too, and changes nothing.
    event.command(Command::Round { group: EVERY_GROUP, setting: Setting { challenge_key: 2, ..JAM } });
    assert_eq!(refused(&mut event), None);
    assert_eq!(event.state().phase, Phase::Running);
    event.command(Command::Match { index: 0, setting: Some(JAM) });
    event.skate(100);
    assert!(event.net.messages(event.clients[0].0).contains(&ServerMessage::TournamentRefused { reason: refusal::MISSING, user_id: user, challenge_key: JAM.challenge_key }));
    assert_eq!(event.state().matches[0].setting, None);
}

/// Every command sends the whole bracket to every member: a stream of them is not done, and the
/// host's next click is.
#[test]
fn a_stream_of_commands_is_not_done() {
    let mut event = Event::new(3, JAM);
    let guest = event.clients[1].0;
    event.net.messages(guest);
    for _ in 0..150 {
        event.command(Command::Shuffle);
    }
    event.skate(1000);
    let told = event.net.messages(guest).iter().filter(|message| matches!(message, ServerMessage::Tournament(_))).count();
    assert!((10..45).contains(&told), "{told} brackets sent");
    event.skate(1000);
    event.command(Command::Start);
    event.skate(300);
    assert_eq!(event.state().phase, Phase::Running);
}

/// Only the host runs it.
#[test]
fn a_guest_s_command_drops_it() {
    let mut event = Event::new(2, JAM);
    let guest = event.clients[1].0;
    event.net.send(guest, &ClientMessage::Tournament(Command::Start));
    event.clients.pop();
    event.skate(200);
    assert!(event.net.messages(event.clients[0].0).iter().any(|message| matches!(message, ServerMessage::PlayerLeave { reason: leave::KICKED_FOR_HOST_REQUEST, .. })));
    assert_eq!(event.state().people.len(), 1);
}

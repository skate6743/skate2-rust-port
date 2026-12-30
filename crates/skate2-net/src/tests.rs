//! The client and server cores talking over a simulated network.

use crate::ce_items;
use crate::codec::Writer;
use crate::client::{ClientCore, ClientEvent, Disconnect};
use crate::crypto::{Build, Handshake, Session};
use crate::frames::{HEADER_WORDS, INTERVAL, NetFrame};
use crate::protocol::{
    ClientMessage, FactsNotes, GameAttributes, GameResult, LobbyInfo, MAX_PLAYERS, Phase, PlayNow, PlayNowMode, ServerMessage, challenge, challenge_proposal,
    leave, option, play_now, proposal, refuse, request, reset,
};
use crate::hardware::{self, HardwareId};
use crate::moderation::{Ban, BanKind, BanList, HardwareBans};
use crate::panel::{Action, BanId, BanRow, Request, Target};
use crate::records::{Event, Fate, end};
use crate::server::ServerCore;
use crate::transport::{self, Endpoint, kind};
use crate::words::WordList;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

struct Net {
    server: ServerCore,
    clients: Vec<(SocketAddr, ClientCore, Vec<ClientEvent>)>,
    /// Every datagram either way, as a packet capture would see it.
    wire: Vec<Vec<u8>>,
    /// The bytes the server sent each address.
    received_bytes: HashMap<SocketAddr, usize>,
    now: Instant,
    /// Milliseconds run, for each client's `Busy` every quarter second (a game with no frame
    /// to send).
    elapsed: u64,
    /// The clients whose game has stopped: they say no `Busy`, while their connection goes on.
    frozen: Vec<usize>,
    /// The clients that ask for tournaments at connect, as a Skate 3 Community Edition game does.
    tournaments: Vec<usize>,
}

impl Net {
    fn new() -> Self {
        Self {
            server: ServerCore::new(7, Build::DEVELOPMENT, Box::new(|_| {})),
            clients: Vec::new(),
            wire: Vec::new(),
            received_bytes: HashMap::new(),
            now: Instant::now(),
            elapsed: 0,
            frozen: Vec::new(),
            tournaments: Vec::new(),
        }
    }

    fn add(&mut self, name: &str) -> usize {
        self.add_build(name, Build::DEVELOPMENT)
    }

    fn add_build(&mut self, name: &str, build: Build) -> usize {
        let host = u8::try_from(self.clients.len() + 1).expect("few clients");
        self.add_at(name, build, SocketAddr::from(([10, 0, 0, host], 4000)))
    }

    /// Each client's game runs on a machine of its own.
    fn add_at(&mut self, name: &str, build: Build, addr: SocketAddr) -> usize {
        let hardware = machine(&format!("TEST-MACHINE-{}", self.clients.len()));
        self.add_client(name, build, addr, hardware)
    }

    /// A client whose game signs in with these hardware IDs.
    fn add_machine(&mut self, name: &str, addr: SocketAddr, hardware: Vec<HardwareId>) -> usize {
        self.add_client(name, Build::DEVELOPMENT, addr, hardware)
    }

    fn add_client(&mut self, name: &str, build: Build, addr: SocketAddr, hardware: Vec<HardwareId>) -> usize {
        let core = ClientCore::new(self.clients.len() as u64 + 100, name, "test", hardware, build, self.now);
        self.clients.push((addr, core, Vec::new()));
        self.clients.len() - 1
    }

    /// Runs the network for `ms` milliseconds in 5 ms steps.
    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 5 {
            self.now += Duration::from_millis(5);
            self.elapsed += 5;
            for (index, (addr, core, _)) in self.clients.iter_mut().enumerate() {
                if self.elapsed % 250 == 0 && !self.frozen.contains(&index) {
                    core.send(&ClientMessage::Busy);
                }
                core.update(self.now);
                for mut datagram in core.take_outgoing() {
                    if self.tournaments.contains(&index) && transport::read_header(&datagram).is_some_and(|(header, _)| header.kind == kind::CONNECT) {
                        let mut extension = Writer::new();
                        ce_items::write_extension(&mut extension, ce_items::FEATURE_TOURNAMENT);
                        datagram.extend_from_slice(extension.as_slice());
                    }
                    self.server.receive(*addr, &datagram, self.now);
                    self.wire.push(datagram);
                }
            }
            self.server.update(self.now);
            for (addr, datagram) in self.server.take_outgoing() {
                if let Some((_, core, _)) = self.clients.iter_mut().find(|(client, _, _)| *client == addr) {
                    core.receive(&datagram, self.now);
                }
                *self.received_bytes.entry(addr).or_default() += datagram.len();
                self.wire.push(datagram);
            }
            for (_, core, events) in &mut self.clients {
                events.extend(core.take_events());
            }
        }
    }

    fn send(&mut self, client: usize, message: &ClientMessage) {
        self.clients[client].1.send(message);
    }

    fn events(&mut self, client: usize) -> Vec<ClientEvent> {
        std::mem::take(&mut self.clients[client].2)
    }

    fn messages(&mut self, client: usize) -> Vec<ServerMessage> {
        self.events(client)
            .into_iter()
            .filter_map(|event| match event {
                ClientEvent::Message(message) => Some(message),
                _ => None,
            })
            .collect()
    }
}

fn play(mode: PlayNowMode, create: bool, key: Option<u64>) -> ClientMessage {
    ClientMessage::PlayNow(PlayNow {
        mode,
        ranked: false,
        challenge_type: challenge::SKATE,
        challenge_key: key,
        private: false,
        create,
        fallback_key: 0xabc,
        game_version: "test".into(),
    })
}

/// A free skate search: Join (or Create) at `key`, or at any location.
fn free_skate(create: bool, key: Option<u64>) -> ClientMessage {
    ClientMessage::PlayNow(PlayNow {
        mode: PlayNowMode::Freeskate,
        ranked: false,
        challenge_type: challenge::ONLINE_FREE_SKATE,
        challenge_key: key,
        private: false,
        create,
        fallback_key: 0xabc,
        game_version: "test".into(),
    })
}

fn frame(tick: u32) -> NetFrame {
    let mut header = [0; HEADER_WORDS];
    header[48] = tick;
    NetFrame {
        tick,
        header,
        pose: (tick % INTERVAL == INTERVAL - 1).then(|| vec![[1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.5, 0.0, 1.0]; 133]),
        twist: [0.5; 4],
        camera: vec![1.0; 8],
        audio_floats: vec![0.25; 64],
        audio_words: vec![3; 16],
        hud: vec![0; 15],
    }
}

#[test]
fn players_find_each_other_and_play_a_challenge() {
    let mut net = Net::new();
    let host = net.add("Host");
    let guest = net.add("Guest");
    net.run(100);
    let user_of = |events: Vec<ClientEvent>| {
        events
            .into_iter()
            .find_map(|event| match event {
                ClientEvent::SignedIn { user_id } => Some(user_id),
                _ => None,
            })
            .expect("signed in")
    };
    let host_id = user_of(net.events(host));
    let guest_id = user_of(net.events(guest));

    // A quick match finds nothing and creates nothing.
    net.send(guest, &play(PlayNowMode::Quick, false, None));
    net.run(100);
    assert!(net.messages(guest).contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }));

    net.send(host, &play(PlayNowMode::Custom, true, Some(0x55)));
    net.send(host, &ClientMessage::Recipe(vec![7; 5000]));
    net.run(100);
    let joined = net.messages(host);
    assert!(joined.iter().any(|message| matches!(message, ServerMessage::GameJoined { slot: 0, phase: Phase::LobbySkate, .. })));

    net.send(guest, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    let guest_messages = net.messages(guest);
    assert!(guest_messages.iter().any(|message| matches!(message, ServerMessage::GameJoined { slot: 1, players, attributes, .. }
        if players.len() == 2 && players[0].user_id == host_id && attributes.challenge_key == 0x55)));
    assert!(guest_messages.contains(&ServerMessage::Recipe { user_id: host_id, data: vec![7; 5000] }));
    assert!(net.messages(host).iter().any(|message| matches!(message, ServerMessage::PlayerJoin(player) if player.user_id == guest_id)));

    // Runs of frames reach the other player, shrinking once acknowledged; the game sends its
    // recipe with its first runs.
    net.send(guest, &ClientMessage::Recipe(vec![8; 100]));
    for run in 0..40 {
        let frames: Vec<NetFrame> = (run * INTERVAL..(run + 1) * INTERVAL).map(frame).collect();
        net.clients[guest].1.send_frames(&frames);
        net.run(45);
    }
    let frames: Vec<NetFrame> = net
        .events(host)
        .into_iter()
        .filter_map(|event| match event {
            ClientEvent::Frame { user_id, frame, .. } if user_id == guest_id => Some(*frame),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 120);
    assert_eq!(frames[119].header[48], 119);

    // A challenge takes the members in the game's world: a recipe and a replay frame each.
    net.clients[host].1.send_frames(&[frame(0)]);
    net.run(100);
    net.events(host);
    net.events(guest);
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    for player in [host, guest] {
        assert!(net.messages(player).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, participants, .. }
            if participants[0] == host_id && participants[1] == guest_id)));
    }
    net.send(host, &ClientMessage::ChallengeLoaded);
    net.run(100);
    assert!(net.messages(guest).is_empty());
    net.send(guest, &ClientMessage::ChallengeLoaded);
    net.run(100);
    for player in [host, guest] {
        assert!(net.messages(player).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::CHALLENGE, .. })));
    }

    // Facts go to the other participant, in order.
    for tick in 0..30 {
        net.send(host, &ClientMessage::Facts { tick, stint: 0, notes: FactsNotes::default(), data: tick.to_le_bytes().to_vec() });
    }
    net.run(200);
    let facts: Vec<u32> = net
        .events(guest)
        .into_iter()
        .filter_map(|event| match event {
            ClientEvent::Facts { user_id, tick, .. } if user_id == host_id => Some(tick),
            _ => None,
        })
        .collect();
    assert_eq!(facts, (0..30).collect::<Vec<_>>());

    // A round barrier releases once both arrive.
    net.send(host, &ClientMessage::SyncPoint { round: 1 });
    net.run(100);
    assert!(net.messages(host).is_empty());
    net.send(guest, &ClientMessage::SyncPoint { round: 1 });
    net.run(100);
    assert!(net.messages(host).contains(&ServerMessage::SyncPoint { round: 1 }));

    for player in [host, guest] {
        net.send(player, &ClientMessage::Complete);
    }
    net.run(100);
    assert!(net.messages(host).contains(&ServerMessage::AllPlayersComplete));
    net.send(host, &ClientMessage::Results(GameResult { score: 1, ranking: 1, ..GameResult::default() }));
    net.send(guest, &ClientMessage::Results(GameResult { score: 0, ranking: 2, ..GameResult::default() }));
    net.run(100);
    let results = net.messages(guest);
    assert!(results.iter().any(|message| matches!(message, ServerMessage::FinalResults(rows) if rows.len() == 2)));

    // The board shows, then the game goes back to lobby skate.
    net.run(16_000);
    let after = net.messages(guest);
    assert!(after.contains(&ServerMessage::ExitPostChallenge));
    assert!(after.iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })));

    // The guest leaves; the host hears it and the game stays open.
    net.send(guest, &ClientMessage::LeaveGame);
    net.run(100);
    assert!(net.messages(host).contains(&ServerMessage::PlayerLeave { user_id: guest_id, reason: leave::QUIT }));
    assert_eq!(net.server.games(), 1);
}

fn left_for(messages: &[ServerMessage], why: u8) -> bool {
    messages.iter().any(|message| matches!(message, ServerMessage::PlayerLeave { reason, .. } if *reason == why))
}

fn left(messages: &[ServerMessage]) -> bool {
    messages.iter().any(|message| matches!(message, ServerMessage::PlayerLeave { .. }))
}

fn kicked_for(messages: &[ServerMessage], why: u8) -> bool {
    messages.iter().any(|message| matches!(message, ServerMessage::Kicked { reason } if *reason == why))
}

fn kicked(messages: &[ServerMessage]) -> bool {
    messages.iter().any(|message| matches!(message, ServerMessage::Kicked { .. }))
}

/// The other players' rounds wait for a participant's facts: one whose game says nothing for five
/// seconds is kicked, and told why.
#[test]
fn a_challenge_s_silent_player_is_kicked_for_inactivity() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    net.frozen.push(guest);
    net.run(4_500);
    assert!(!left(&net.messages(host)), "four and a half seconds are no inactivity");
    net.run(1_000);
    assert!(left_for(&net.messages(host), leave::KICKED_FOR_INACTIVITY));
    assert!(kicked_for(&net.messages(guest), leave::KICKED_FOR_INACTIVITY));
}

/// No round waits on a member in lobby skate: a game that stops for a while (a load, a hitch, a
/// window that is not drawn) stays in, and only one that stays stopped for a minute is kicked.
#[test]
fn lobby_skate_keeps_a_player_whose_game_stops_for_a_while() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    for stop in [2_500, 9_000, 30_000] {
        net.frozen.push(guest);
        net.run(stop);
        net.frozen.clear();
        net.run(1_000);
        assert!(!left(&net.messages(host)), "the guest's game stopped for {stop} ms");
        assert!(!kicked(&net.messages(guest)), "the guest's game stopped for {stop} ms");
    }
    net.frozen.push(guest);
    net.run(59_000);
    assert!(!left(&net.messages(host)));
    net.run(2_000);
    assert!(left_for(&net.messages(host), leave::KICKED_FOR_IDLE));
    assert!(kicked_for(&net.messages(guest), leave::KICKED_FOR_IDLE), "the kick names the minute's limit, not a challenge's");
}

/// A link that drops for a few seconds in lobby skate says no more than a stopped game: the
/// member stays in. One that stays down is lost, as any connection silent for ten seconds.
#[test]
fn lobby_skate_keeps_a_player_through_a_short_loss_of_its_link() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    let address = net.clients[guest].0;
    // Nothing reaches the server from the guest, nor the guest from the server.
    net.clients[guest].0 = SocketAddr::from(([10, 9, 9, 9], 4000));
    net.run(5_000);
    net.clients[guest].0 = address;
    net.run(2_000);
    assert!(!left(&net.messages(host)), "five seconds without the guest's datagrams");
    assert!(net.events(guest).iter().all(|event| !matches!(event, ClientEvent::Disconnected(_))));
    net.clients[guest].0 = SocketAddr::from(([10, 9, 9, 9], 4000));
    net.run(9_000);
    assert!(!left(&net.messages(host)));
    net.run(2_000);
    assert!(left_for(&net.messages(host), leave::LOST_CONNECTION));
}

/// A member in lobby skate while others play a challenge is no participant of it: its game
/// stopping holds no round up.
#[test]
fn a_member_waiting_out_a_challenge_is_kept_while_its_game_stops() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest", "Third"]);
    let (host, third) = (clients[0], clients[2]);
    challenge(&mut net, &clients[..2]);
    net.messages(third);
    net.frozen.push(third);
    net.run(10_000);
    assert!(!left(&net.messages(host)));
    assert!(!kicked(&net.messages(third)));
}

fn infinite_rounds(on: bool) -> ClientMessage {
    ClientMessage::GameRequest { request: request::SET_CHALLENGE_OPTION, value: u64::from(option::INFINITE_ROUNDS) | u64::from(on) << 8 }
}

fn options_heard(messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ChallengeOption { option: option::INFINITE_ROUNDS, value } => Some(*value),
            _ => None,
        })
        .collect()
}

/// A Spot Battle's host turns Infinite Rounds on and off in lobby skate: every member hears each
/// change once, a member who joins later hears it on, and nothing changes once the battle loads.
#[test]
fn the_host_s_infinite_rounds_reaches_every_member_and_later_joiners() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &infinite_rounds(true));
    net.send(host, &infinite_rounds(true));
    net.run(100);
    assert_eq!(options_heard(&net.messages(host)), [1]);
    assert_eq!(options_heard(&net.messages(guest)), [1]);
    net.send(host, &infinite_rounds(false));
    net.run(100);
    assert_eq!(options_heard(&net.messages(guest)), [0]);
    net.send(host, &infinite_rounds(true));
    net.run(100);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &ClientMessage::PlayNow(PlayNow { challenge_type: challenge::OWN_THE_SPOT, ..match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => request,
        _ => unreachable!("a search"),
    } }));
    net.run(100);
    let heard = net.messages(late);
    let joined = heard.iter().position(|message| matches!(message, ServerMessage::GameJoined { .. })).expect("the joiner joins in lobby skate");
    assert_eq!(options_heard(&heard[joined..]), [1], "after the game it joined");
    net.messages(host);
    challenge(&mut net, &[host, guest]);
    net.send(host, &infinite_rounds(false));
    net.run(100);
    assert!(options_heard(&net.messages(guest)).is_empty(), "the battle in play keeps the rounds it loaded with");
}

fn custom_physics(on: bool) -> ClientMessage {
    ClientMessage::GameRequest { request: request::SET_CHALLENGE_OPTION, value: u64::from(option::CUSTOM_PHYSICS) | u64::from(on) << 8 }
}

fn custom_physics_heard(messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ChallengeOption { option: option::CUSTOM_PHYSICS, value } => Some(*value),
            _ => None,
        })
        .collect()
}

/// The host's Custom Physics is the game's: every member hears its state as it joins (off too: a
/// client offers the option only on a server that says so), each change once, a later joiner
/// hears it on, and the host changes it while a challenge plays too.
#[test]
fn the_host_s_custom_physics_reaches_every_member_in_any_phase() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &custom_physics(true));
    net.send(host, &custom_physics(true));
    net.run(100);
    assert_eq!(custom_physics_heard(&net.messages(host)), [1]);
    assert_eq!(custom_physics_heard(&net.messages(guest)), [1]);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &ClientMessage::PlayNow(PlayNow { challenge_type: challenge::OWN_THE_SPOT, ..match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => request,
        _ => unreachable!("a search"),
    } }));
    net.run(100);
    let heard = net.messages(late);
    let joined = heard.iter().position(|message| matches!(message, ServerMessage::GameJoined { .. })).expect("the joiner joins in lobby skate");
    assert_eq!(custom_physics_heard(&heard[joined..]), [1], "after the game it joined");
    net.messages(host);
    net.messages(guest);
    challenge(&mut net, &[host, guest, late]);
    net.send(host, &custom_physics(false));
    net.run(100);
    assert_eq!(custom_physics_heard(&net.messages(guest)), [0], "while the battle plays");
}

/// A joiner hears Custom Physics off too.
#[test]
fn a_joiner_hears_custom_physics_off_too() {
    let mut net = Net::new();
    lobby_with_ids(&mut net, &["Host"], challenge::OWN_THE_SPOT);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &ClientMessage::PlayNow(PlayNow { challenge_type: challenge::OWN_THE_SPOT, ..match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => request,
        _ => unreachable!("a search"),
    } }));
    net.run(100);
    let heard = net.messages(late);
    let joined = heard.iter().position(|message| matches!(message, ServerMessage::GameJoined { .. })).expect("the joiner joins in lobby skate");
    assert_eq!(custom_physics_heard(&heard[joined..]), [0]);
}

fn round_lock(round: u32) -> ClientMessage {
    ClientMessage::GameRequest { request: request::SET_CHALLENGE_OPTION, value: u64::from(option::ROUND_LOCK) | u64::from(round) << 8 }
}

fn locks_heard(messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ChallengeOption { option: option::ROUND_LOCK, value } => Some(*value),
            _ => None,
        })
        .collect()
}

/// A 1-Up's host locks its rounds to one round start in lobby skate: every member hears each
/// change once and a member who joins later hears the lock; the game's change to another
/// challenge lets it go, so a later joiner hears none.
#[test]
fn the_host_s_round_lock_reaches_every_member_until_the_challenge_changes() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::ONE_UP);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &round_lock(2));
    net.send(host, &round_lock(2));
    net.run(100);
    assert_eq!(locks_heard(&net.messages(host)), [2]);
    assert_eq!(locks_heard(&net.messages(guest)), [2]);
    net.send(host, &round_lock(0));
    net.send(host, &round_lock(option::MAX_ROUND_LOCK + 1));
    net.send(host, &round_lock(3));
    net.run(100);
    assert_eq!(locks_heard(&net.messages(guest)), [0, 3], "a round past the highest is not taken");
    let late = net.add("Late");
    net.run(100);
    let search = |challenge_type| match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => ClientMessage::PlayNow(PlayNow { challenge_type, ..request }),
        message => message,
    };
    net.send(late, &search(challenge::ONE_UP));
    net.run(100);
    let heard = net.messages(late);
    let joined = heard.iter().position(|message| matches!(message, ServerMessage::GameJoined { .. })).expect("the joiner joins in lobby skate");
    assert_eq!(locks_heard(&heard[joined..]), [3], "after the game it joined");
    // Another challenge: the lock goes with the request, and no one is told a setting.
    net.messages(host);
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::ONE_UP, challenge_key: 0x1234_5678 });
    net.send(host, &round_lock(1));
    net.run(100);
    assert!(locks_heard(&net.messages(host)).is_empty(), "no lock is set while the game changes");
    let later = net.add("Later");
    net.run(100);
    net.send(later, &search(challenge::ONE_UP));
    net.run(100);
    let heard = net.messages(later);
    assert!(heard.iter().any(|message| matches!(message, ServerMessage::GameJoined { .. })));
    assert!(locks_heard(&heard).is_empty(), "the new challenge has no lock");
}

/// The Round Lock is a 1-Up's alone.
#[test]
fn the_round_lock_is_a_one_up_s() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    net.send(players[0].0, &round_lock(1));
    net.run(100);
    assert!(locks_heard(&net.messages(players[1].0)).is_empty());
}

/// Infinite Rounds is the host's alone to set, and a Spot Battle's alone.
#[test]
fn infinite_rounds_is_the_host_s_and_a_spot_battle_s() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    net.send(players[1].0, &infinite_rounds(true));
    net.run(100);
    assert!(dropped_for_host_request(&net.events(players[1].0)));
    assert!(options_heard(&net.messages(players[0].0)).is_empty());
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    net.send(clients[0], &infinite_rounds(true));
    net.run(100);
    assert!(options_heard(&net.messages(clients[1])).is_empty(), "the lobby's challenge has no rounds to lift");
}

fn spot_battle_search() -> ClientMessage {
    match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => ClientMessage::PlayNow(PlayNow { challenge_type: challenge::OWN_THE_SPOT, ..request }),
        message => message,
    }
}

/// The resets a client heard: kind, session and table.
fn resets(messages: &[ServerMessage]) -> Vec<(u8, u32, [u64; MAX_PLAYERS])> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::GameReset { kind, session, participants, .. } => Some((*kind, *session, *participants)),
            _ => None,
        })
        .collect()
}

/// The clients in the game's world, then the first's challenge, loaded by every one: its session.
fn challenge_session(net: &mut Net, clients: &[usize]) -> u32 {
    for &client in clients {
        enter(net, client);
    }
    net.send(clients[0], &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    let session = resets(&net.messages(clients[0])).last().expect("the challenge loads").1;
    for &client in clients {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    for &client in clients {
        net.events(client);
    }
    session
}

/// A member's user id after it signed in.
fn late_joiner(net: &mut Net, name: &str) -> (usize, u64) {
    let client = net.add(name);
    net.run(100);
    let user_id = signed_in(&net.events(client)).expect("signed in");
    net.send(client, &spot_battle_search());
    net.run(100);
    (client, user_id)
}

fn joining_heard(messages: &[ServerMessage]) -> usize {
    messages.iter().filter(|message| matches!(message, ServerMessage::ChallengeJoining)).count()
}

/// A Spot Battle in play, with or without its rounds, is found as any challenge in play is.
#[test]
fn a_spot_battle_is_joined_in_play() {
    for infinite in [false, true] {
        let mut net = Net::new();
        let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
        let (host, guest) = (players[0].0, players[1].0);
        net.send(host, &infinite_rounds(infinite));
        net.run(100);
        challenge(&mut net, &[host, guest]);
        let late = net.add("Late");
        net.run(100);
        net.send(late, &spot_battle_search());
        net.run(100);
        assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameJoined { phase: Phase::Challenge, .. })), "infinite rounds {infinite}");
    }
}

/// A member who joins a Spot Battle in play joins the battle: once its skater is in the game's
/// world the participants hear that it waits, once; the first state one of them sends restarts
/// the battle, a new challenge of the game, for them and the joiner, after that state.
#[test]
fn a_spot_battle_in_play_takes_a_joiner_in_from_a_participant_s_state() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    let ((host, host_id), (guest, guest_id)) = (players[0], players[1]);
    let session = challenge_session(&mut net, &[host, guest]);
    let state = vec![3, 1, 4, 1, 5];
    net.send(guest, &ClientMessage::Carry { session, data: state.clone() });
    net.run(100);
    assert!(resets(&net.messages(host)).is_empty(), "no one waits: a state restarts nothing");
    let (late, late_id) = late_joiner(&mut net, "Late");
    assert_eq!(joining_heard(&net.messages(host)), 0, "a joiner not yet in the world waits for nothing");
    enter(&mut net, late);
    assert_eq!(joining_heard(&net.messages(host)), 1);
    assert_eq!(joining_heard(&net.messages(guest)), 1);
    assert_eq!(joining_heard(&net.messages(late)), 0, "the participants' to act on");
    net.send(late, &ClientMessage::Carry { session, data: vec![9] });
    net.send(guest, &ClientMessage::Carry { session: session.wrapping_add(5), data: vec![9] });
    net.run(100);
    assert!(resets(&net.messages(host)).is_empty(), "neither a member outside the battle nor another challenge's state restarts it");
    // The host's datagrams reach the server first: its state is the one the battle restarts from.
    net.send(host, &ClientMessage::Carry { session, data: state.clone() });
    net.send(guest, &ClientMessage::Carry { session, data: vec![8, 8] });
    net.run(100);
    let table = {
        let mut table = [0; MAX_PLAYERS];
        table[..3].copy_from_slice(&[host_id, guest_id, late_id]);
        table
    };
    for client in [host, guest, late] {
        let heard = net.messages(client);
        let carry = heard.iter().position(|message| *message == ServerMessage::ChallengeCarry(state.clone())).expect("the first state sent");
        let reset = heard.iter().position(|message| matches!(message, ServerMessage::GameReset { .. })).expect("the battle loads again");
        assert!(carry < reset, "the state comes ahead of the load");
        assert_eq!(heard.iter().filter(|message| matches!(message, ServerMessage::ChallengeCarry(_))).count(), 1, "the second state is the old challenge's");
        assert_eq!(resets(&heard), [(reset::LOAD_CHALLENGE, session.wrapping_add(1), table)]);
    }
    for client in [host, guest, late] {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    for client in [host, guest, late] {
        assert_eq!(resets(&net.messages(client)), [(reset::CHALLENGE, session.wrapping_add(1), table)]);
    }
}

/// A 1-Up search at any location.
fn one_up_search() -> ClientMessage {
    match play(PlayNowMode::Custom, false, None) {
        ClientMessage::PlayNow(request) => ClientMessage::PlayNow(PlayNow { challenge_type: challenge::ONE_UP, ..request }),
        message => message,
    }
}

/// A member who joins a 1-Up in play joins it as one who joins a Spot Battle does: the
/// participants hear that it waits, and the first state one of them sends restarts the 1-Up, a
/// new challenge of the game, for them and the joiner, after that state.
#[test]
fn a_one_up_in_play_takes_a_joiner_in_from_a_participant_s_state() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::ONE_UP);
    let ((host, host_id), (guest, guest_id)) = (players[0], players[1]);
    let session = challenge_session(&mut net, &[host, guest]);
    let late = net.add("Late");
    net.run(100);
    let late_id = signed_in(&net.events(late)).expect("signed in");
    net.send(late, &one_up_search());
    net.run(100);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameJoined { phase: Phase::Challenge, .. })));
    enter(&mut net, late);
    assert_eq!(joining_heard(&net.messages(host)), 1);
    assert_eq!(joining_heard(&net.messages(guest)), 1);
    let state = vec![2, 1, 1, 0];
    net.send(guest, &ClientMessage::Carry { session, data: state.clone() });
    net.run(100);
    let mut table = [0; MAX_PLAYERS];
    table[..3].copy_from_slice(&[host_id, guest_id, late_id]);
    for client in [host, guest, late] {
        let heard = net.messages(client);
        assert!(heard.contains(&ServerMessage::ChallengeCarry(state.clone())));
        assert_eq!(resets(&heard), [(reset::LOAD_CHALLENGE, session.wrapping_add(1), table)]);
    }
}

/// A 1-Up participant who leaves the game during it and comes back, as the same player or from
/// the address it left from, waits for its end: a 1-Up gives a joiner the most letters of its
/// players still in it, so leaving and joining again would shed letters. A player from another
/// address joins it.
#[test]
fn a_one_up_participant_who_leaves_and_comes_back_waits_for_its_end() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::ONE_UP);
    let ((host, host_id), (guest, guest_id), (third, _)) = (players[0], players[1], players[2]);
    let session = challenge_session(&mut net, &[host, guest, third]);
    net.send(third, &ClientMessage::LeaveGame);
    net.run(100);
    net.send(third, &one_up_search());
    net.run(100);
    assert!(net.messages(third).iter().any(|message| matches!(message, ServerMessage::GameJoined { phase: Phase::Challenge, .. })));
    enter(&mut net, third);
    assert_eq!(joining_heard(&net.messages(host)), 0, "the same player");
    net.send(third, &ClientMessage::LeaveGame);
    net.run(100);
    let back = net.add_at("Back", Build::DEVELOPMENT, SocketAddr::new(net.clients[third].0.ip(), 4001));
    net.run(100);
    net.send(back, &one_up_search());
    net.run(100);
    enter(&mut net, back);
    assert_eq!(joining_heard(&net.messages(host)), 0, "from the address the player left from");
    let other = net.add("Other");
    net.run(100);
    let other_id = signed_in(&net.events(other)).expect("signed in");
    net.send(other, &one_up_search());
    net.run(100);
    enter(&mut net, other);
    assert_eq!(joining_heard(&net.messages(host)), 1, "another address");
    net.send(host, &ClientMessage::Carry { session, data: vec![2] });
    net.run(100);
    let mut table = [0; MAX_PLAYERS];
    table[..3].copy_from_slice(&[host_id, guest_id, other_id]);
    assert_eq!(resets(&net.messages(guest)), [(reset::LOAD_CHALLENGE, session.wrapping_add(1), table)]);
}

/// The lobby code a client heard last.
fn lobby_code_heard(messages: &[ServerMessage]) -> Option<u32> {
    messages.iter().rev().find_map(|message| match message {
        ServerMessage::LobbyCode { code } => Some(*code),
        _ => None,
    })
}

fn play_now_results(messages: &[ServerMessage]) -> Vec<u8> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::PlayNowResult { result } => Some(*result),
            _ => None,
        })
        .collect()
}

/// A game's lobby code (PC port addition) reaches its host alone, and each member the game is
/// handed to; anyone with it joins the game, private as it is, and a code no game has finds none.
#[test]
fn a_lobby_code_takes_a_friend_into_a_private_game() {
    let mut net = Net::new();
    let host = net.add("Host");
    let friend = net.add("Friend");
    let stranger = net.add("Stranger");
    net.run(100);
    let private = match play(PlayNowMode::Custom, true, None) {
        ClientMessage::PlayNow(request) => ClientMessage::PlayNow(PlayNow { private: true, ..request }),
        message => message,
    };
    net.send(host, &private);
    net.run(100);
    let joined_game = |messages: &[ServerMessage]| {
        messages.iter().find_map(|message| match message {
            ServerMessage::GameJoined { game, .. } => Some(*game),
            _ => None,
        })
    };
    let heard = net.messages(host);
    let code = lobby_code_heard(&heard).expect("the host hears the code");
    let private_game = joined_game(&heard).expect("the host's game");
    assert!(crate::protocol::lobby_code::valid(code));
    net.send(stranger, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    let stranger_game = joined_game(&net.messages(stranger)).expect("a search with none to join makes a game");
    assert_ne!(stranger_game, private_game, "no search finds the private game");
    let wrong = if code == crate::protocol::lobby_code::LAST { code - 1 } else { code + 1 };
    net.send(friend, &ClientMessage::JoinByCode { code: wrong });
    net.send(friend, &ClientMessage::JoinByCode { code: 42 });
    net.run(100);
    assert_eq!(play_now_results(&net.messages(friend)), [play_now::NO_MATCH, play_now::NO_MATCH]);
    net.send(friend, &ClientMessage::JoinByCode { code });
    net.run(100);
    let heard = net.messages(friend);
    assert_eq!(play_now_results(&heard), [play_now::JOINED]);
    assert!(heard.iter().any(|message| matches!(message, ServerMessage::GameJoined { .. })));
    assert_eq!(lobby_code_heard(&heard), None, "a member who is not the host hears no code");
    let friend_id = heard
        .iter()
        .find_map(|message| match message {
            ServerMessage::GameJoined { players, slot, .. } => players.iter().find(|player| player.slot == *slot).map(|player| player.user_id),
            _ => None,
        })
        .expect("the friend's own row");
    net.send(host, &ClientMessage::GameRequest { request: request::MAKE_HOST, value: friend_id });
    net.run(100);
    assert_eq!(lobby_code_heard(&net.messages(friend)), Some(code), "the new host hears the game's code");
    net.send(friend, &ClientMessage::LeaveGame);
    net.run(100);
    assert_eq!(lobby_code_heard(&net.messages(host)), Some(code), "and the next host after a leave");
}

/// An address tries a few lobby codes in a row, then waits.
#[test]
fn lobby_code_tries_are_few() {
    let mut net = Net::new();
    let guesser = net.add("Guesser");
    net.run(100);
    for code in 0..6 {
        net.send(guesser, &ClientMessage::JoinByCode { code: 100_000 + code });
    }
    net.run(100);
    let results = play_now_results(&net.messages(guesser));
    assert_eq!(results.len(), 6);
    assert_eq!(results[5], play_now::TOO_MANY_TRIES);
    assert!(results[..5].iter().all(|&result| result == play_now::NO_MATCH));
}

/// A participant who left the battle waits for its end: a restart takes in the joiner, not them,
/// and the battle that restart starts takes them in no more than the one before.
#[test]
fn a_restart_leaves_out_the_players_who_left_the_battle() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let ((host, host_id), (guest, guest_id), (third, _)) = (players[0], players[1], players[2]);
    let session = challenge_session(&mut net, &[host, guest, third]);
    net.send(third, &ClientMessage::LeaveChallenge);
    net.run(100);
    assert_eq!(joining_heard(&net.messages(host)), 0, "the member who left is no joiner");
    let (late, late_id) = late_joiner(&mut net, "Late");
    enter(&mut net, late);
    assert_eq!(joining_heard(&net.messages(host)), 1);
    assert_eq!(joining_heard(&net.messages(third)), 0);
    net.send(host, &ClientMessage::Carry { session, data: vec![1] });
    net.run(100);
    let mut table = [0; MAX_PLAYERS];
    table[..3].copy_from_slice(&[host_id, guest_id, late_id]);
    assert_eq!(resets(&net.messages(guest)), [(reset::LOAD_CHALLENGE, session.wrapping_add(1), table)]);
    for client in [host, guest, late] {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    let restarted = session.wrapping_add(1);
    assert_eq!(resets(&net.messages(host)), [(reset::LOAD_CHALLENGE, restarted, table), (reset::CHALLENGE, restarted, table)]);
    assert_eq!(joining_heard(&net.messages(guest)), 0, "the member who left is still no joiner");
}

/// A member who left the battle enters it again (Enter Challenge): the participants hear that a
/// player waits to join it, and the next restart takes the member in. A member who did not leave
/// it, one who has entered already, and one whose battle the host ended enter nothing.
#[test]
fn a_member_who_left_the_battle_enters_it_again_at_its_next_restart() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let ((host, host_id), (guest, guest_id), (third, third_id)) = (players[0], players[1], players[2]);
    let session = challenge_session(&mut net, &[host, guest, third]);
    net.send(guest, &ClientMessage::EnterChallenge);
    net.run(100);
    assert_eq!(joining_heard(&net.messages(host)), 0, "a participant has nothing to enter");
    net.send(third, &ClientMessage::LeaveChallenge);
    net.run(100);
    net.messages(host);
    net.messages(guest);
    net.send(third, &ClientMessage::EnterChallenge);
    net.send(third, &ClientMessage::EnterChallenge);
    net.run(100);
    assert_eq!(joining_heard(&net.messages(host)), 1);
    assert_eq!(joining_heard(&net.messages(guest)), 1);
    assert_eq!(joining_heard(&net.messages(third)), 0, "the participants' to act on");
    net.send(guest, &ClientMessage::Carry { session, data: vec![2] });
    net.run(100);
    let mut table = [0; MAX_PLAYERS];
    table[..3].copy_from_slice(&[host_id, guest_id, third_id]);
    for client in [host, guest, third] {
        assert_eq!(resets(&net.messages(client)), [(reset::LOAD_CHALLENGE, session.wrapping_add(1), table)]);
    }
    // A battle its host ended takes no one in.
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    challenge_session(&mut net, &[host, guest, third]);
    net.send(third, &ClientMessage::LeaveChallenge);
    net.send(host, &ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 });
    net.run(100);
    net.send(third, &ClientMessage::EnterChallenge);
    net.run(100);
    assert_eq!(joining_heard(&net.messages(host)), 0);
    assert_eq!(joining_heard(&net.messages(guest)), 0);
}

/// Another challenge (S.K.A.T.E. here) the host ends goes back to lobby skate at once, loading or
/// in play: every member hears the end, then the reset; the end is told once.
#[test]
fn the_host_ends_any_other_challenge_back_to_lobby_skate() {
    let end = ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 };
    let ended = |messages: &[ServerMessage]| {
        let at = |found: fn(&ServerMessage) -> bool| messages.iter().position(found);
        (
            messages.iter().filter(|message| matches!(message, ServerMessage::ChallengeEnded)).count(),
            at(|message| matches!(message, ServerMessage::ChallengeEnded)),
            at(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })),
        )
    };
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    net.send(guest, &ClientMessage::Complete);
    net.send(host, &end);
    net.send(host, &end);
    net.run(100);
    for client in [host, guest] {
        let (count, told, reset) = ended(&net.messages(client));
        assert_eq!(count, 1);
        assert!(told.is_some() && told < reset, "the end, then the reset");
    }
    // Still loading.
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    net.messages(guest);
    net.send(host, &end);
    net.run(100);
    let (count, _, reset) = ended(&net.messages(guest));
    assert!(count == 1 && reset.is_some(), "a challenge loading ends too");
    // Every participant complete: it ends by itself.
    challenge(&mut net, &clients);
    for client in [host, guest] {
        net.send(client, &ClientMessage::Complete);
    }
    net.run(100);
    net.messages(guest);
    net.send(host, &end);
    net.run(100);
    assert_eq!(ended(&net.messages(guest)).0, 0);
}

/// Only a Spot Battle or a 1-Up takes joiners in: another challenge's joiner waits in its
/// pre-game lobby.
#[test]
fn another_challenge_in_play_takes_no_joiner_in() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    challenge(&mut net, &clients);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    enter(&mut net, late);
    assert_eq!(joining_heard(&net.messages(clients[0])), 0);
}

/// A battle its host ended, restarted for a joiner before it got to its end, is ended again as
/// it starts.
#[test]
fn a_restart_of_a_battle_its_host_ended_ends_again() {
    let ended = |messages: &[ServerMessage]| messages.iter().filter(|message| matches!(message, ServerMessage::ChallengeEnded)).count();
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &infinite_rounds(true));
    net.run(100);
    let session = challenge_session(&mut net, &[host, guest]);
    let (late, _) = late_joiner(&mut net, "Late");
    enter(&mut net, late);
    net.send(host, &ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 });
    net.run(100);
    assert_eq!(ended(&net.messages(guest)), 1);
    net.messages(late);
    net.send(guest, &ClientMessage::Carry { session, data: vec![1] });
    net.run(100);
    for client in [host, guest, late] {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    for client in [guest, late] {
        let heard = net.messages(client);
        let started = heard.iter().position(|message| matches!(message, ServerMessage::GameReset { kind: reset::CHALLENGE, .. })).expect("the battle starts again");
        assert_eq!(ended(&heard[started..]), 1, "ended once it has started");
        assert_eq!(ended(&heard[..started]), 0);
    }
    net.send(host, &ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 });
    net.run(100);
    assert_eq!(ended(&net.messages(guest)), 0, "an end already told");
}

/// The host ends an infinite battle in play: every member hears it, once; no other battle and no
/// other member ends one.
#[test]
fn the_host_ends_an_infinite_spot_battle_once() {
    let end = ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 };
    let ended = |messages: &[ServerMessage]| messages.iter().filter(|message| matches!(message, ServerMessage::ChallengeEnded)).count();
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(host, &infinite_rounds(true));
    net.send(host, &end);
    net.run(100);
    assert_eq!(ended(&net.messages(guest)), 0, "lobby skate has no challenge to end");
    challenge(&mut net, &[host, guest]);
    net.send(host, &end);
    net.send(host, &end);
    net.run(100);
    assert_eq!(ended(&net.messages(host)), 1);
    assert_eq!(ended(&net.messages(guest)), 1);
    assert_eq!(ended(&net.messages(third)), 1, "the member waiting in its pre-game lobby hears it too");
    net.send(guest, &end);
    net.run(100);
    assert!(dropped_for_host_request(&net.events(guest)));
    // A battle with its rounds ends at its host's word too, at its next turn: no reset follows.
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::OWN_THE_SPOT);
    challenge(&mut net, &[players[0].0, players[1].0]);
    net.send(players[0].0, &end);
    net.run(100);
    let heard = net.messages(players[1].0);
    assert_eq!(ended(&heard), 1);
    assert!(resets(&heard).is_empty(), "the battle ends itself");
}

/// A banned player's game is told nothing: its connection ends as one whose link went silent
/// does, after the transport's ten seconds, so its notice is a timeout's.
#[test]
fn a_banned_player_s_connection_ends_as_one_that_timed_out() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Troll"]);
    let troll = clients[1];
    let (reply, answer) = std::sync::mpsc::channel();
    net.server.moderate(Request::Act(banning(BanKind::Ip, IpAddr::from([10, 0, 0, 2]), "Troll"), reply), net.now);
    answer.recv().expect("an outcome");
    net.run(9_000);
    assert!(!net.events(troll).iter().any(|event| matches!(event, ClientEvent::Disconnected(_))), "nothing tells it sooner");
    net.run(2_000);
    let ends: Vec<ClientEvent> = net.events(troll).into_iter().filter(|event| matches!(event, ClientEvent::Disconnected(_))).collect();
    assert_eq!(ends, [ClientEvent::Disconnected(Disconnect::TimedOut)]);
}

/// Signs every name in and puts them in one custom game, the first its host.
fn lobby(net: &mut Net, names: &[&str]) -> Vec<usize> {
    let clients: Vec<usize> = names.iter().map(|name| net.add(name)).collect();
    net.run(100);
    net.send(clients[0], &play(PlayNowMode::Custom, true, None));
    net.run(100);
    for &client in &clients[1..] {
        net.send(client, &play(PlayNowMode::Custom, false, None));
        net.run(100);
    }
    for &client in &clients {
        net.events(client);
    }
    clients
}

fn dropped_for_host_request(events: &[ClientEvent]) -> bool {
    events.iter().any(|event| matches!(event, ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_HOST_REQUEST))))
}

#[test]
fn a_guest_asking_what_only_the_host_may_is_dropped() {
    let attributes = GameAttributes { game_version: "test".into(), challenge_type: challenge::SKATE, challenge_key: 0x77, private: false, max_players: 6, ranked: false };
    let host_only = [
        ClientMessage::GameRequest { request: request::START_GAME, value: 0 },
        ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 },
        ClientMessage::GameRequest { request: request::KICK_PLAYER, value: 0 },
        ClientMessage::GameRequest { request: request::MAKE_HOST, value: 0 },
        ClientMessage::ResetAttributes(attributes),
        ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x77 },
    ];
    for message in host_only {
        let mut net = Net::new();
        let clients = lobby(&mut net, &["Host", "Guest"]);
        let (host, guest) = (clients[0], clients[1]);
        net.send(guest, &message);
        net.run(300);
        assert!(dropped_for_host_request(&net.events(guest)), "{message:?}");
        assert_eq!(net.server.players(), 1, "{message:?}: the guest's connection is gone");
        let seen = net.messages(host);
        assert!(seen.iter().any(|seen| matches!(seen, ServerMessage::PlayerLeave { reason: leave::KICKED_FOR_HOST_REQUEST, .. })), "{message:?}");
        assert!(
            !seen.iter().any(|seen| matches!(
                seen,
                ServerMessage::GameReset { .. } | ServerMessage::PrivacyChanged { .. } | ServerMessage::GameChange { .. } | ServerMessage::Kicked { .. } | ServerMessage::HostChanged { .. }
            )),
            "{message:?}: nothing it asked happened"
        );
    }
}

#[test]
fn the_host_and_a_player_who_left_are_never_dropped_for_host_requests() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["First", "Second", "Third"]);
    let (first, second, third) = (clients[0], clients[1], clients[2]);
    // Requests a host sends after leaving are about no game: ignored.
    net.send(first, &ClientMessage::LeaveGame);
    net.send(first, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.send(first, &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 });
    net.run(300);
    assert!(!dropped_for_host_request(&net.events(first)));
    // The next member is the host now; it starts, then asks again out of turn, ignored.
    enter(&mut net, second);
    enter(&mut net, third);
    net.send(second, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(300);
    for client in [second, third] {
        let events = net.events(client);
        assert!(!dropped_for_host_request(&events));
        assert!(events.iter().any(|event| matches!(event, ClientEvent::Message(ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. }))));
    }
    net.send(second, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.send(second, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x77 });
    net.run(300);
    assert!(!dropped_for_host_request(&net.events(second)));
    assert_eq!(net.server.players(), 3);
    // Back in the game, the old host is its last member: a guest.
    net.send(first, &play(PlayNowMode::Custom, false, None));
    net.run(300);
    net.events(first);
    net.send(first, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(300);
    assert!(dropped_for_host_request(&net.events(first)));
    assert_eq!(net.server.players(), 2);
}

/// PC port addition: the host hands the game to another member; every member hears of it, a
/// player joining later is told, the new host acts as the host and the old one no longer may.
#[test]
fn the_host_hands_the_game_to_another_member_who_alone_acts_as_its_host() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["First", "Second", "Third"], challenge::SKATE);
    let [(first, first_id), (second, second_id), (third, third_id)] = players[..] else { panic!("three players") };
    for client in [first, second, third] {
        enter(&mut net, client);
    }
    for client in [first, second, third] {
        net.events(client);
    }
    net.send(first, &ClientMessage::GameRequest { request: request::MAKE_HOST, value: second_id });
    net.run(300);
    for client in [first, second, third] {
        assert!(net.messages(client).contains(&ServerMessage::HostChanged { user_id: second_id }), "every member hears of the new host");
    }
    // A player joining now is told who the host is.
    let late = net.add("Late");
    net.run(100);
    net.events(late);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(300);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameJoined { host, players, .. } if *host == second_id && players[0].user_id == first_id)));
    // The new host kicks a player as the host.
    net.send(second, &ClientMessage::GameRequest { request: request::KICK_PLAYER, value: third_id });
    net.run(300);
    assert!(net.messages(third).iter().any(|message| matches!(message, ServerMessage::Kicked { reason: leave::KICKED_BY_HOST })));
    assert!(!dropped_for_host_request(&net.events(second)));
    // The old host asking what only the host may is no longer the host's.
    net.send(first, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(300);
    assert!(dropped_for_host_request(&net.events(first)));
    assert!(!net.messages(second).iter().any(|message| matches!(message, ServerMessage::GameReset { .. })), "no challenge started");
}

/// PC port addition: a host leaving hands the game to the first member in join order whose skater
/// is in the game's world, which every member hears after the leave.
#[test]
fn the_host_leaving_hands_the_game_to_the_first_member_in_its_world() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["First", "Second", "Third"], challenge::SKATE);
    let [(first, _), (second, second_id), (third, third_id)] = players[..] else { panic!("three players") };
    // The second is still on its way into the world; the third is in it.
    enter(&mut net, third);
    net.events(second);
    net.events(third);
    net.send(first, &ClientMessage::LeaveGame);
    net.run(300);
    for client in [second, third] {
        let seen = net.messages(client);
        let leave = seen.iter().position(|message| matches!(message, ServerMessage::PlayerLeave { .. }));
        let host = seen.iter().position(|message| *message == ServerMessage::HostChanged { user_id: third_id });
        assert!(leave.is_some() && host > leave, "the leave, then the new host: {seen:?}");
    }
    net.send(third, &ClientMessage::GameRequest { request: request::MAKE_HOST, value: second_id });
    net.run(300);
    assert!(!dropped_for_host_request(&net.events(third)), "the new host may hand the game on");
    assert!(net.messages(second).contains(&ServerMessage::HostChanged { user_id: second_id }));
}

/// PC port addition: a hand to a member that left as it crossed, or to the host itself, leaves the
/// host as it was, and the host hears so; it is still the host.
#[test]
fn a_hand_to_no_other_member_leaves_the_host_as_it_was() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["First", "Second"], challenge::SKATE);
    let [(first, first_id), (second, second_id)] = players[..] else { panic!("two players") };
    net.send(second, &ClientMessage::LeaveGame);
    net.run(100);
    net.events(first);
    for target in [second_id, first_id] {
        net.send(first, &ClientMessage::GameRequest { request: request::MAKE_HOST, value: target });
        net.run(300);
        assert_eq!(
            net.messages(first).iter().filter(|message| matches!(message, ServerMessage::HostChanged { .. })).cloned().collect::<Vec<_>>(),
            [ServerMessage::HostChanged { user_id: first_id }],
            "{target}"
        );
    }
    net.send(first, &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 });
    net.run(300);
    let events = net.events(first);
    assert!(!dropped_for_host_request(&events));
    assert!(events.contains(&ClientEvent::Message(ServerMessage::PrivacyChanged { private: true })));
}

#[test]
fn a_nickname_the_prompt_cannot_make_drops_the_connection() {
    let longest = "y".repeat(crate::protocol::NICKNAME_CHARACTERS);
    let mut net = Net::new();
    let fits = net.add(&longest);
    let bad: Vec<usize> = ["x".repeat(crate::protocol::NICKNAME_CHARACTERS + 1), String::new(), " Padded".into(), "Tab\tName".into(), "Caf\u{e9}".into(), "Rob!".into(), "---".into()]
        .iter()
        .map(|name| net.add(name))
        .collect();
    net.run(300);
    assert!(net.events(fits).iter().any(|event| matches!(event, ClientEvent::SignedIn { .. })), "the longest nickname signs in");
    for client in bad {
        assert_eq!(net.events(client), vec![ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_NICKNAME))]);
    }
    assert_eq!(net.server.players(), 1);
}

#[test]
fn a_nickname_holding_a_listed_word_drops_the_connection() {
    let mut net = Net::new();
    net.server.set_words(WordList::from_words(["faggot", "nigga"]));
    let fine = net.add("Rob");
    let listed: Vec<usize> = ["F4GG0T", "big n1ggggg4", "x-f a g o t-x"].iter().map(|name| net.add(name)).collect();
    net.run(300);
    assert!(net.events(fine).iter().any(|event| matches!(event, ClientEvent::SignedIn { .. })));
    for client in listed {
        assert_eq!(net.events(client), vec![ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_NICKNAME))]);
    }
    assert_eq!(net.server.players(), 1);
}

/// A client speaking the transport itself, to send what the game never does.
struct Raw {
    addr: SocketAddr,
    endpoint: Endpoint,
}

impl Raw {
    fn connect(net: &mut Net, host: u8) -> Self {
        let addr = SocketAddr::from(([10, 0, 9, host], 5000));
        let handshake = Handshake::new().expect("random source");
        let (nonce, key) = (u64::from(host) + 900, handshake.public());
        net.server.receive(addr, &transport::connect_datagram(nonce, &key, &Build::DEVELOPMENT.connect_proof(nonce, &key)), net.now);
        let (_, accept) = net.server.take_outgoing().into_iter().find(|(to, _)| *to == addr).expect("accepted");
        let (_, mut reader) = transport::read_header(&accept).expect("accept");
        assert_eq!(reader.u64().unwrap(), nonce);
        let connection = reader.u32().unwrap();
        let server = transport::read_key(&mut reader).unwrap();
        let session = Session::client(Build::DEVELOPMENT, &handshake, &server, nonce, connection).expect("keys");
        Self { addr, endpoint: Endpoint::new(connection, session, net.now) }
    }

    /// Sends `message`; what came back: the server's messages, and the reason it closed the
    /// connection with if it did.
    fn send(&mut self, net: &mut Net, message: &ClientMessage, reliable: bool) -> (Vec<ServerMessage>, Option<u8>) {
        self.send_bytes(net, message.encode(), reliable)
    }

    fn send_bytes(&mut self, net: &mut Net, bytes: Vec<u8>, reliable: bool) -> (Vec<ServerMessage>, Option<u8>) {
        if reliable {
            self.endpoint.send_reliable(&bytes);
        } else {
            assert!(self.endpoint.send_unreliable(bytes));
        }
        for datagram in self.endpoint.poll(net.now) {
            net.server.receive(self.addr, &datagram, net.now);
        }
        net.server.update(net.now);
        let mut messages = Vec::new();
        let mut closed = None;
        for (to, datagram) in net.server.take_outgoing() {
            let Some((header, _)) = transport::read_header(&datagram).filter(|_| to == self.addr) else { continue };
            match header.kind {
                kind::DATA => {
                    if self.endpoint.receive_datagram(&datagram, net.now).unwrap_or(false) {
                        while let Some(bytes) = self.endpoint.take_reliable() {
                            messages.extend(ServerMessage::decode(&bytes).ok());
                        }
                    }
                }
                kind::DISCONNECT => closed = closed.or(self.endpoint.open_disconnect(&datagram)),
                _ => {}
            }
        }
        (messages, closed)
    }
}

#[test]
fn nothing_comes_before_the_hello() {
    let mut net = Net::new();
    let hello = ClientMessage::Hello { nickname: "Polite".into(), game_version: "test".into(), hardware: machine("POLITE-PC-1") };
    let mut polite = Raw::connect(&mut net, 1);
    let (messages, closed) = polite.send(&mut net, &hello, true);
    assert_eq!(closed, None);
    assert!(messages.iter().any(|message| matches!(message, ServerMessage::Welcome { .. })));
    assert_eq!(polite.send(&mut net, &ClientMessage::Ping { time: 1 }, false).1, None, "signed in, it pings");
    assert_eq!(polite.send(&mut net, &hello, true).1, None, "a second hello changes nothing");
    let mut pinger = Raw::connect(&mut net, 2);
    assert_eq!(pinger.send(&mut net, &ClientMessage::Ping { time: 1 }, false).1, Some(leave::KICKED_BEFORE_SIGN_IN));
    let mut early = Raw::connect(&mut net, 3);
    assert_eq!(early.send(&mut net, &play(PlayNowMode::Quick, false, None), true).1, Some(leave::KICKED_BEFORE_SIGN_IN));
    let mut unreliable = Raw::connect(&mut net, 4);
    assert_eq!(unreliable.send(&mut net, &hello, false).1, Some(leave::KICKED_BEFORE_SIGN_IN), "the game's hello is reliable");
    let mut garbage = Raw::connect(&mut net, 5);
    assert_eq!(garbage.send_bytes(&mut net, vec![0xee, 1, 2, 3], true).1, Some(leave::LOST_CONNECTION));
    assert_eq!(net.server.players(), 1);
}

#[test]
fn a_message_that_does_not_decode_drops_the_connection() {
    let mut net = Net::new();
    let mut player = Raw::connect(&mut net, 1);
    let (messages, _) = player.send(&mut net, &ClientMessage::Hello { nickname: "Fuzzer".into(), game_version: "test".into(), hardware: machine("FUZZER-PC-1") }, true);
    assert!(messages.iter().any(|message| matches!(message, ServerMessage::Welcome { .. })));
    assert_eq!(player.send_bytes(&mut net, vec![15, 1], false).1, Some(leave::LOST_CONNECTION), "a ping cut short");
    assert_eq!(net.server.players(), 0);
}

#[test]
fn a_connection_that_never_signs_in_is_dropped() {
    let mut net = Net::new();
    let mut idle = Raw::connect(&mut net, 1);
    let mut closed = None;
    for _ in 0..48 {
        net.now += transport::KEEPALIVE;
        // Its keepalives reach the server: only the missing hello can end it.
        for datagram in idle.endpoint.poll(net.now) {
            net.server.receive(idle.addr, &datagram, net.now);
        }
        net.server.update(net.now);
        for (to, datagram) in net.server.take_outgoing() {
            if to == idle.addr && transport::read_header(&datagram).is_some_and(|(header, _)| header.kind == kind::DISCONNECT) {
                closed = closed.or(idle.endpoint.open_disconnect(&datagram));
            }
        }
    }
    assert_eq!(closed, Some(leave::KICKED_BEFORE_SIGN_IN));
}

#[test]
fn a_game_made_private_takes_no_one_new() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Friend"]);
    let (host, friend) = (clients[0], clients[1]);
    net.send(host, &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 });
    net.run(200);
    let stranger = net.add("Stranger");
    net.run(200);
    net.send(stranger, &play(PlayNowMode::Quick, false, None));
    net.run(200);
    net.send(stranger, &play(PlayNowMode::Custom, false, None));
    net.run(200);
    let seen = net.messages(stranger);
    assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }), "a quick match finds no public game");
    assert!(seen.iter().any(|message| matches!(message, ServerMessage::GameJoined { players, .. } if players.len() == 1)), "a custom join makes its own game");
    for client in [host, friend] {
        assert!(!net.messages(client).iter().any(|message| matches!(message, ServerMessage::PlayerJoin(_))), "no one joined the private game");
    }
    // Public again, it takes players again.
    net.send(host, &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 0 });
    net.run(200);
    let late = net.add("Late");
    net.run(200);
    net.send(late, &play(PlayNowMode::Quick, false, None));
    net.run(200);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameJoined { players, .. } if players.len() == 3)));
}

#[test]
fn another_build_is_refused_before_it_signs_in() {
    let mut net = Net::new();
    let stale = net.add_build("Stale", Build::new([5; 32]));
    let current = net.add("Current");
    net.run(500);
    assert_eq!(net.events(stale), vec![ClientEvent::Disconnected(Disconnect::Refused(refuse::BUILD))]);
    assert!(net.events(current).iter().any(|event| matches!(event, ClientEvent::SignedIn { .. })));
    assert_eq!(net.server.players(), 1);
}

#[test]
fn a_packet_capture_reads_no_message() {
    let mut net = Net::new();
    let host = net.add("WiresharkMe");
    let guest = net.add("Snoopy");
    net.run(300);
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(200);
    net.send(guest, &play(PlayNowMode::Custom, false, None));
    net.run(500);
    assert_eq!(net.server.players(), 2, "both signed in, so both names crossed the wire");
    assert!(net.wire.len() > 10);
    for name in [&b"WiresharkMe"[..], b"Snoopy"] {
        assert!(!net.wire.iter().any(|datagram| datagram.windows(name.len()).any(|window| window == name)), "a name in the clear");
    }
}

#[test]
fn an_unreachable_server_times_out() {
    let mut core = ClientCore::new(1, "Alone", "test", machine("ALONE-PC-1"), Build::DEVELOPMENT, Instant::now());
    let start = Instant::now();
    core.update(start);
    assert_eq!(core.take_outgoing().len(), 1);
    core.update(start + Duration::from_secs(9));
    assert_eq!(core.take_events(), vec![ClientEvent::Disconnected(Disconnect::Unreachable)]);
}

fn chats(messages: &[ServerMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::Chat { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The guest's recipe and a replay frame, after which the server enables its chat.
fn enter(net: &mut Net, client: usize) {
    net.send(client, &ClientMessage::Recipe(vec![1; 64]));
    net.clients[client].1.send_frames(&[frame(0)]);
    net.run(100);
}

#[test]
fn chat_reaches_only_the_lobby_and_only_once_the_player_is_in() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    let other = net.add("Other");
    net.run(100);
    net.send(other, &play(PlayNowMode::Custom, true, None));
    net.run(100);
    net.events(other);
    // Before its recipe and a replay frame reach the server, nothing is relayed.
    net.send(guest, &ClientMessage::Chat("too early".into()));
    net.run(100);
    assert!(chats(&net.messages(host)).is_empty());
    assert!(chats(&net.messages(guest)).is_empty());
    enter(&mut net, guest);
    assert!(net.messages(guest).contains(&ServerMessage::ChatEnabled));
    net.send(guest, &ClientMessage::Chat("hi all".into()));
    net.run(100);
    assert_eq!(chats(&net.messages(host)), ["hi all"]);
    assert_eq!(chats(&net.messages(guest)), ["hi all"], "the sender sees its line come back");
    assert!(chats(&net.messages(other)).is_empty(), "another game hears nothing");
}

#[test]
fn a_chat_line_the_prompt_cannot_make_drops_the_connection() {
    for line in ["".to_owned(), " padded".to_owned(), "two\nlines".to_owned(), "\u{44f}".to_owned()] {
        let mut net = Net::new();
        let clients = lobby(&mut net, &["Host", "Guest"]);
        let (host, guest) = (clients[0], clients[1]);
        enter(&mut net, guest);
        net.send(guest, &ClientMessage::Chat(line.clone()));
        net.run(300);
        assert!(
            net.events(guest).iter().any(|event| matches!(event, ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_CHAT)))),
            "{line:?}"
        );
        assert!(chats(&net.messages(host)).is_empty(), "{line:?}");
    }
}

#[test]
fn a_chat_line_holding_a_listed_word_is_not_relayed() {
    let mut net = Net::new();
    net.server.set_words(WordList::from_words(["nigga"]));
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    enter(&mut net, guest);
    net.send(guest, &ClientMessage::Chat("lol n 1 g g g g 4".into()));
    net.send(guest, &ClientMessage::Chat("n\u{ef}gg\u{e4}".into()));
    net.send(guest, &ClientMessage::Chat("gg".into()));
    net.run(300);
    assert_eq!(chats(&net.messages(host)), ["gg"]);
    let events = net.events(guest);
    assert!(!events.iter().any(|event| matches!(event, ClientEvent::Disconnected(_))), "the sender stays connected");
    let lines: Vec<String> = events
        .into_iter()
        .filter_map(|event| match event {
            ClientEvent::Message(ServerMessage::Chat { text, .. }) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["gg"], "the sender does not see the held line either");
}

#[test]
fn chat_relays_five_lines_in_ten_seconds() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    enter(&mut net, guest);
    for index in 0..7 {
        net.send(guest, &ClientMessage::Chat(format!("line {index}")));
    }
    net.run(200);
    assert_eq!(chats(&net.messages(host)).len(), 5);
    net.run(10_000);
    net.send(guest, &ClientMessage::Chat("later".into()));
    net.run(200);
    assert_eq!(chats(&net.messages(host)), ["later"]);
}

fn frames_heard(net: &mut Net, client: usize) -> usize {
    net.events(client).iter().filter(|event| matches!(event, ClientEvent::Frame { .. })).count()
}

/// The clients in the game's world, then the first's challenge, loaded by every one.
fn challenge(net: &mut Net, clients: &[usize]) {
    for &client in clients {
        enter(net, client);
    }
    net.send(clients[0], &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    for &client in clients {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    for &client in clients {
        net.events(client);
    }
}

#[test]
fn lobby_skate_watches_a_challenge_that_sees_nothing_of_it() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    let (players, participants) = net
        .messages(late)
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::GameJoined { phase: Phase::Challenge, players, participants, .. } => Some((players, participants)),
            _ => None,
        })
        .expect("the joiner joins during the challenge");
    assert_eq!(participants, [players[0].user_id, players[1].user_id], "the joiner hears who plays the challenge");
    enter(&mut net, late);
    for client in [host, guest, late] {
        net.events(client);
    }
    for tick in 1..20 {
        net.clients[host].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, guest) > 0, "a participant sees the other");
    assert!(frames_heard(&mut net, late) > 0, "lobby skate watches the participants");
    for tick in 1..20 {
        net.clients[late].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert_eq!(frames_heard(&mut net, host), 0, "no participant sees lobby skate");
    assert_eq!(frames_heard(&mut net, guest), 0);
    // The challenge ends; back in lobby skate everyone sees everyone.
    for &client in &clients {
        net.send(client, &ClientMessage::Complete);
    }
    net.run(100);
    net.send(host, &ClientMessage::Results(GameResult { score: 1, ranking: 1, ..GameResult::default() }));
    net.send(guest, &ClientMessage::Results(GameResult { score: 0, ranking: 2, ..GameResult::default() }));
    net.run(16_000);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })));
    net.events(host);
    for tick in 20..40 {
        net.clients[late].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, host) > 0);
}

#[test]
fn a_participant_who_leaves_the_challenge_waits_in_lobby_skate() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest", "Third"]);
    let (host, guest, third) = (clients[0], clients[1], clients[2]);
    challenge(&mut net, &clients);
    net.send(guest, &ClientMessage::LeaveChallenge);
    net.run(100);
    let left = |messages: &[ServerMessage]| messages.iter().find_map(|message| match message {
        ServerMessage::ChallengeLeave { user_id } => Some(*user_id),
        _ => None,
    });
    let (to_host, to_guest) = (net.messages(host), net.messages(guest));
    let leaver = left(&to_host).expect("the participants hear of the leave");
    assert_eq!(left(&to_guest), Some(leaver), "the leaver hears it too");
    assert!(!to_host.iter().any(|message| matches!(message, ServerMessage::PlayerLeave { .. })), "the leaver stays in the game");
    assert_eq!(left(&net.messages(third)), Some(leaver));
    // A second leave, and a barrier, from a member no longer playing the challenge count for nothing.
    net.send(guest, &ClientMessage::LeaveChallenge);
    net.send(guest, &ClientMessage::Complete);
    net.run(100);
    assert!(!net.messages(host).iter().any(|message| matches!(message, ServerMessage::ChallengeLeave { .. } | ServerMessage::AllPlayersComplete)));
    // The leaver watches the challenge; the challenge sees nothing of the leaver.
    for tick in 1..20 {
        net.clients[host].1.send_frames(&[frame(tick)]);
        net.clients[guest].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, guest) > 0);
    assert!(frames_heard(&mut net, third) > 0, "the third participant sees the host");
    assert_eq!(frames_heard(&mut net, host), 0, "no participant sees the leaver");
    // The two left finish without the leaver.
    for client in [host, third] {
        net.send(client, &ClientMessage::Complete);
    }
    net.run(100);
    net.send(host, &ClientMessage::Results(GameResult { score: 1, ranking: 1, ..GameResult::default() }));
    net.send(third, &ClientMessage::Results(GameResult { score: 0, ranking: 2, ..GameResult::default() }));
    net.run(100);
    let rows = net.messages(host).into_iter().find_map(|message| match message {
        ServerMessage::FinalResults(rows) => Some(rows),
        _ => None,
    });
    assert_eq!(rows.map(|rows| rows.len()), Some(2), "the board holds the players who finished");
}

#[test]
fn a_challenge_every_participant_left_goes_back_to_lobby_skate() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    net.send(host, &ClientMessage::LeaveChallenge);
    net.run(100);
    assert!(!net.messages(guest).iter().any(|message| matches!(message, ServerMessage::GameReset { .. })), "one player still plays it");
    net.send(guest, &ClientMessage::LeaveChallenge);
    net.run(100);
    for client in [host, guest] {
        let messages = net.messages(client);
        assert!(messages.iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })));
        assert!(!messages.iter().any(|message| matches!(message, ServerMessage::FinalResults(_))), "no board for a challenge no one finished");
    }
    for tick in 1..20 {
        net.clients[host].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, guest) > 0, "back in lobby skate the two see each other");
}

/// `lobby`'s players in a game of `challenge_type`, each with the user id it signed in as.
fn lobby_with_ids(net: &mut Net, names: &[&str], challenge_type: u8) -> Vec<(usize, u64)> {
    let clients: Vec<usize> = names.iter().map(|name| net.add(name)).collect();
    net.run(100);
    let ids: Vec<u64> = clients
        .iter()
        .map(|&client| {
            net.events(client)
                .into_iter()
                .find_map(|event| match event {
                    ClientEvent::SignedIn { user_id } => Some(user_id),
                    _ => None,
                })
                .expect("signed in")
        })
        .collect();
    let search = |create| match play(PlayNowMode::Custom, create, None) {
        ClientMessage::PlayNow(request) => ClientMessage::PlayNow(PlayNow { challenge_type, ..request }),
        message => message,
    };
    net.send(clients[0], &search(true));
    net.run(100);
    for &client in &clients[1..] {
        net.send(client, &search(false));
        net.run(100);
    }
    for &client in &clients {
        net.events(client);
    }
    clients.into_iter().zip(ids).collect()
}

#[test]
fn every_other_skate_player_waiting_on_one_takes_that_player_out_of_the_challenge() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third", "Modded"], challenge::SKATE);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    let (modded, modded_id) = players[3];
    let left = |messages: &[ServerMessage]| messages.iter().any(|message| matches!(message, ServerMessage::ChallengeLeave { user_id } if *user_id == modded_id));
    // Two of the three waiting is not every one of them, nor are reports of different ticks.
    for &(client, _) in &players[..2] {
        net.send(client, &ClientMessage::Stalled { user_id: modded_id, tick: 500 });
    }
    net.send(players[2].0, &ClientMessage::Stalled { user_id: modded_id, tick: 499 });
    net.run(100);
    assert!(!left(&net.messages(players[0].0)), "the players do not agree yet");
    net.send(players[2].0, &ClientMessage::Stalled { user_id: modded_id, tick: 500 });
    net.run(100);
    for &(client, _) in &players[..3] {
        assert!(left(&net.messages(client)), "every other player hears the player go");
    }
    assert!(left(&net.messages(modded)), "the player hears it too");
    // Its facts no longer reach the challenge.
    net.send(modded, &ClientMessage::Facts { tick: 500, stint: 1, notes: FactsNotes::default(), data: vec![1] });
    net.run(100);
    assert!(!net.messages(players[0].0).iter().any(|message| matches!(message, ServerMessage::Facts { .. })));
}

#[test]
fn one_waiting_player_takes_no_one_out() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::SKATE);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    net.send(players[0].0, &ClientMessage::Stalled { user_id: players[1].1, tick: 40 });
    net.run(100);
    assert!(!net.messages(players[1].0).iter().any(|message| matches!(message, ServerMessage::ChallengeLeave { .. })), "a lone report proves nothing");
}

#[test]
fn an_old_report_counts_for_nothing() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::SKATE);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    let (third, third_id) = players[2];
    let left = |messages: &[ServerMessage]| messages.iter().any(|message| matches!(message, ServerMessage::ChallengeLeave { .. }));
    // The host's round waited, then ran on: its report, seconds old, joins no later one.
    net.send(players[0].0, &ClientMessage::Stalled { user_id: third_id, tick: 70 });
    net.run(4_000);
    net.send(players[1].0, &ClientMessage::Stalled { user_id: third_id, tick: 70 });
    net.run(100);
    assert!(!left(&net.messages(third)), "a report from a wait that ended");
    // A round still waiting reports again, and the two agree.
    net.send(players[0].0, &ClientMessage::Stalled { user_id: third_id, tick: 70 });
    net.run(100);
    assert!(left(&net.messages(third)));
}

#[test]
fn a_spot_battle_takes_no_one_out_for_a_wait() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    for &(client, _) in &players[..2] {
        net.send(client, &ClientMessage::Stalled { user_id: players[2].1, tick: 90 });
    }
    net.run(100);
    assert!(!net.messages(players[2].0).iter().any(|message| matches!(message, ServerMessage::ChallengeLeave { .. })), "only S.K.A.T.E.'s turns follow its tricks");
}

#[test]
fn a_challenge_takes_only_the_members_in_the_world() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest", "Coming"]);
    let (host, guest, coming) = (clients[0], clients[1], clients[2]);
    enter(&mut net, host);
    // One member in the world is not two.
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    assert!(!net.messages(guest).iter().any(|message| matches!(message, ServerMessage::GameReset { .. })));
    enter(&mut net, guest);
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    let participants = net
        .messages(coming)
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, participants, .. } => Some(participants),
            _ => None,
        })
        .expect("the challenge loads");
    assert_eq!(participants.iter().filter(|&&participant| participant != 0).count(), 2, "the member still coming in stays out");
}

#[test]
fn spot_battle_and_hall_of_meat_start_with_one_player() {
    for (challenge_type, alone) in [(challenge::OWN_THE_SPOT, true), (challenge::HALL_OF_MEAT, true), (challenge::SKATE, false)] {
        let mut net = Net::new();
        let host = lobby_with_ids(&mut net, &["Host"], challenge_type)[0].0;
        enter(&mut net, host);
        net.events(host);
        net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
        net.run(100);
        let loads = net.messages(host).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. }));
        assert_eq!(loads, alone, "challenge type {challenge_type}");
        if !alone {
            continue;
        }
        net.send(host, &ClientMessage::ChallengeLoaded);
        net.run(100);
        assert!(
            net.messages(host).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::CHALLENGE, .. })),
            "challenge type {challenge_type}: the challenge starts once its one player loaded"
        );
    }
}

#[test]
fn a_player_joining_while_the_location_changes_goes_where_the_game_goes() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let host = clients[0];
    enter(&mut net, host);
    enter(&mut net, clients[1]);
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x99 });
    net.run(100);
    // No challenge starts while the location changes.
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    assert!(!net.messages(host).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. })));
    // A search for the new location finds the game, and the joiner loads the new location.
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, Some(0x99)));
    net.run(100);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameJoined { attributes, .. } if attributes.challenge_key == 0x99)));
    net.run(2_500);
    assert!(net.messages(late).iter().any(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOBBY_SKATE, .. })));
}

#[test]
fn one_address_holds_at_most_eight_connections() {
    let mut net = Net::new();
    let home: Vec<usize> = (0..9_u16).map(|port| net.add_at(&format!("Home{port}"), Build::DEVELOPMENT, SocketAddr::from(([10, 0, 7, 1], 6000 + port)))).collect();
    net.run(300);
    let mut refused = 0;
    for player in home {
        if net.events(player).contains(&ClientEvent::Disconnected(Disconnect::Refused(refuse::FULL))) {
            refused += 1;
        }
    }
    assert_eq!(refused, 1);
    assert_eq!(net.server.players(), 8);
}

#[test]
fn reliable_messages_far_faster_than_the_game_sends_drop_the_connection() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Flooder"]);
    for _ in 0..2000 {
        net.send(clients[1], &ClientMessage::Vote { score: 1 });
    }
    net.run(1000);
    assert!(net.events(clients[1]).contains(&ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_FLOOD))));
    assert_eq!(net.server.players(), 1);
}

#[test]
fn replay_frames_past_the_game_s_ticks_are_dropped_however_many_a_run_holds() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Fast"], challenge::SKATE);
    let (host, fast) = (players[0].0, players[1]);
    enter(&mut net, host);
    enter(&mut net, fast.0);
    net.events(host);
    let mut heard = 0;
    let mut sent = 0;
    for _ in 0..20 {
        for _ in 0..5 {
            let run: Vec<NetFrame> = (sent..sent + 8).map(|tick| frame(1000 + tick)).collect();
            net.clients[fast.0].1.send_frames(&run);
            sent += 8;
        }
        net.run(50);
        heard += net.events(host).iter().filter(|event| matches!(event, ClientEvent::Frame { user_id, .. } if *user_id == fast.1)).count();
    }
    assert_eq!(sent, 800);
    assert!((60..=340).contains(&heard), "{heard} ticks of a second's 800 were relayed");
    assert_eq!(net.server.players(), 2, "frames past the limit are only lost");
}

/// The ticks whose facts a player heard from another.
fn facts_heard(events: Vec<ClientEvent>, from: u64) -> Vec<(u32, FactsNotes)> {
    events
        .into_iter()
        .filter_map(|event| match event {
            ClientEvent::Facts { user_id, tick, notes, .. } if user_id == from => Some((tick, notes)),
            _ => None,
        })
        .collect()
}

#[test]
fn facts_far_larger_than_the_game_s_drop_the_connection() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Flooder"], challenge::SKATE);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    for tick in 0..200 {
        net.send(clients[2], &ClientMessage::Facts { tick, stint: 1, notes: FactsNotes::default(), data: vec![7; 16 * 1024] });
    }
    net.run(3000);
    assert!(net.events(clients[2]).contains(&ClientEvent::Disconnected(Disconnect::Closed(leave::KICKED_FOR_FLOOD))));
    let heard = facts_heard(net.events(clients[1]), players[2].1).len();
    assert!(heard <= 8, "the others took {heard} of them");
    assert_eq!(net.server.players(), 2, "and are still in the game");
}

#[test]
fn a_round_s_facts_and_a_long_stall_s_backlog_all_arrive() {
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest"], challenge::SKATE);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    challenge(&mut net, &clients);
    net.events(clients[1]);
    // A bail's saved pose in each second of play, four times what the game's ticks take.
    let mut tick = 0;
    let mut play = |net: &mut Net, ticks: u32| {
        for _ in 0..ticks {
            let size = if tick % 60 == 0 { 1300 } else { 40 };
            net.send(clients[0], &ClientMessage::Facts { tick, stint: 1, notes: FactsNotes::default(), data: vec![7; size] });
            tick += 1;
        }
    };
    let mut heard = Vec::new();
    for _ in 0..100 {
        play(&mut net, 6);
        net.run(100);
        heard.extend(facts_heard(net.events(clients[1]), players[0].1));
    }
    play(&mut net, 480);
    net.run(3000);
    heard.extend(facts_heard(net.events(clients[1]), players[0].1));
    assert_eq!(heard.iter().map(|(tick, _)| *tick).collect::<Vec<_>>(), (0..1080).collect::<Vec<_>>());
    assert_eq!(net.server.players(), 2);
}

#[test]
fn a_player_s_notes_name_only_who_left_and_an_end_the_host_gave() {
    let end = ClientMessage::GameRequest { request: request::END_CHALLENGE, value: 0 };
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::OWN_THE_SPOT);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    let (host, guest, third) = (clients[0], clients[1], clients[2]);
    challenge(&mut net, &clients);
    let noted = |net: &mut Net, tick: u32| {
        let notes = FactsNotes { left: vec![0, 1, 2, 7], ended: true, ..FactsNotes::default() };
        net.send(guest, &ClientMessage::Facts { tick, stint: 1, notes, data: vec![1] });
        net.run(100);
        let heard = facts_heard(net.events(host), players[1].1);
        assert_eq!(heard.len(), 1, "the facts themselves arrive");
        (heard[0].1.left.clone(), heard[0].1.ended)
    };
    assert_eq!(noted(&mut net, 1), (vec![], false), "everyone plays and the battle goes on");
    net.send(third, &ClientMessage::LeaveChallenge);
    net.run(100);
    assert_eq!(noted(&mut net, 2), (vec![2], false), "the third player left, by the number the challenge gave them");
    net.send(host, &end);
    net.run(100);
    assert_eq!(noted(&mut net, 3), (vec![2], true));
}

#[test]
fn replay_frames_reach_no_one_before_the_recipe() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    for tick in 1..20 {
        net.clients[guest].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert_eq!(frames_heard(&mut net, host), 0);
    assert!(net.events(guest).iter().all(|event| !matches!(event, ClientEvent::Disconnected(_))), "the frames only kept it in the game");
    net.send(guest, &ClientMessage::Recipe(vec![1; 64]));
    net.run(100);
    for tick in 20..40 {
        net.clients[guest].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, host) > 0);
}

#[test]
fn a_participant_waits_at_one_sync_point_at_a_time() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    let synced = |messages: Vec<ServerMessage>| -> Vec<u32> {
        messages
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::SyncPoint { round } => Some(round),
                _ => None,
            })
            .collect()
    };
    net.send(host, &ClientMessage::SyncPoint { round: 1 });
    for round in 2..50 {
        net.send(host, &ClientMessage::SyncPoint { round });
    }
    net.run(100);
    net.send(guest, &ClientMessage::SyncPoint { round: 1 });
    net.run(100);
    assert_eq!(synced(net.messages(host)), [1]);
    assert_eq!(synced(net.messages(guest)), [1]);
    net.send(guest, &ClientMessage::SyncPoint { round: 2 });
    net.run(100);
    assert!(synced(net.messages(guest)).is_empty(), "the host's arrival at round 2 came while it waited at round 1");
}

#[test]
fn frames_past_the_game_s_rate_are_not_relayed() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    enter(&mut net, clients[0]);
    net.events(clients[1]);
    for tick in 1..=600 {
        net.clients[clients[0]].1.send_frames(&[frame(tick)]);
    }
    net.run(1000);
    let heard = frames_heard(&mut net, clients[1]);
    assert!((200..=340).contains(&heard), "{heard} of 600 frames sent at once relayed");
    // At the game's own pace every frame goes through.
    for tick in 601..=660 {
        net.clients[clients[0]].1.send_frames(&[frame(tick)]);
        net.run(15);
    }
    assert!(frames_heard(&mut net, clients[1]) >= 55);
}

fn recipes_heard(messages: Vec<ServerMessage>) -> Vec<Vec<u8>> {
    messages.into_iter().filter_map(|message| match message {
        ServerMessage::Recipe { data, .. } => Some(data),
        _ => None,
    }).collect()
}

/// The pre-game Edit Skater's new look (PC port addition) replaces the member's recipe for every
/// member and for the players who join later.
#[test]
fn a_changed_skater_reaches_every_member_and_later_joiners() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    net.send(guest, &ClientMessage::Recipe(vec![1; 64]));
    net.run(2100);
    net.send(guest, &ClientMessage::Recipe(vec![2; 64]));
    net.run(100);
    assert_eq!(recipes_heard(net.messages(host)), vec![vec![1; 64], vec![2; 64]]);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert_eq!(recipes_heard(net.messages(late)), vec![vec![2; 64]]);
}

/// A recipe within two seconds of the member's last reaches no one.
#[test]
fn a_recipe_soon_after_the_last_and_an_unchanged_privacy_reach_no_one() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    net.send(clients[1], &ClientMessage::Recipe(vec![1; 64]));
    net.run(100);
    net.send(clients[1], &ClientMessage::Recipe(vec![2; 64]));
    net.send(clients[0], &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 0 });
    net.run(100);
    let heard = net.messages(clients[0]);
    let recipes: Vec<&Vec<u8>> = heard.iter().filter_map(|message| match message {
        ServerMessage::Recipe { data, .. } => Some(data),
        _ => None,
    }).collect();
    assert_eq!(recipes, vec![&vec![1; 64]]);
    assert!(!heard.iter().any(|message| matches!(message, ServerMessage::PrivacyChanged { .. })));
    net.send(clients[0], &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 });
    net.run(100);
    assert!(net.messages(clients[1]).contains(&ServerMessage::PrivacyChanged { private: true }));
}

#[test]
fn a_stream_of_matchmaking_finds_nothing() {
    let mut net = Net::new();
    let player = net.add("Searcher");
    net.run(100);
    net.events(player);
    for key in 1..=10 {
        net.send(player, &play(PlayNowMode::Custom, true, Some(key)));
    }
    net.run(100);
    let results: Vec<u8> = net.messages(player).into_iter().filter_map(|message| match message {
        ServerMessage::PlayNowResult { result } => Some(result),
        _ => None,
    }).collect();
    assert_eq!(results.iter().filter(|&&result| result == play_now::JOINED).count(), 4, "{results:?}");
    assert_eq!(results.iter().filter(|&&result| result == play_now::NO_MATCH).count(), 6);
    assert_eq!(net.server.games(), 1, "each game it made and left closed");
}

#[test]
fn player_ids_are_not_a_sequence() {
    let mut net = Net::new();
    let ids: Vec<u64> = (0..4).map(|n| net.add(&format!("P{n}"))).collect::<Vec<_>>().into_iter().map(|player| {
        net.run(50);
        net.events(player).into_iter().find_map(|event| match event {
            ClientEvent::SignedIn { user_id } => Some(user_id),
            _ => None,
        }).expect("signed in")
    }).collect();
    let mut generator = ids[0];
    generator ^= generator << 13;
    generator ^= generator >> 7;
    generator ^= generator << 17;
    assert_ne!(ids[1], generator, "the next id follows from the last");
}

fn listing(messages: &[ServerMessage]) -> Option<Vec<LobbyInfo>> {
    messages.iter().rev().find_map(|message| match message {
        ServerMessage::Lobbies(lobbies) => Some(lobbies.clone()),
        _ => None,
    })
}

fn joined_game(messages: &[ServerMessage]) -> Option<(u32, usize)> {
    messages.iter().find_map(|message| match message {
        ServerMessage::GameJoined { game, players, .. } => Some((*game, players.len())),
        _ => None,
    })
}

/// A player whose build lacks a game's challenge (`Content`, PC port addition) is never offered
/// the game: the lobby browser leaves it out, quick match passes it over and the browser's join
/// refuses it. Once the build has the challenge, quick match finds it.
#[test]
fn a_game_at_a_challenge_the_build_lacks_is_never_offered() {
    let mut net = Net::new();
    lobby(&mut net, &["Host"]);
    let player = net.add("Player");
    net.run(100);
    net.events(player);
    net.send(player, &ClientMessage::ListLobbies);
    net.run(100);
    let game = listing(&net.messages(player)).and_then(|listed| listed.first().cloned()).expect("the host's game");
    net.send(player, &ClientMessage::Content(vec![0x123]));
    net.send(player, &ClientMessage::ListLobbies);
    net.send(player, &play(PlayNowMode::Quick, false, None));
    net.send(player, &ClientMessage::JoinLobby { game: game.game });
    net.run(100);
    let seen = net.messages(player);
    assert_eq!(listing(&seen), Some(Vec::new()));
    assert_eq!(seen.iter().filter(|message| **message == ServerMessage::PlayNowResult { result: play_now::NO_MATCH }).count(), 2);
    assert_eq!(joined_game(&seen), None);
    net.send(player, &ClientMessage::Content(vec![0x123, game.challenge_key]));
    net.send(player, &play(PlayNowMode::Quick, false, None));
    net.run(100);
    assert_eq!(joined_game(&net.messages(player)).map(|(id, _)| id), Some(game.game));
}

#[test]
fn the_lobby_browser_lists_the_public_games_and_joins_one() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let loner = net.add("Loner");
    net.run(100);
    let mut private = play(PlayNowMode::Custom, true, Some(0x99));
    if let ClientMessage::PlayNow(request) = &mut private {
        request.private = true;
    }
    net.send(loner, &private);
    net.run(100);
    let (private_game, _) = joined_game(&net.messages(loner)).expect("the private game");
    let browser = net.add("Browser");
    net.run(100);
    net.send(browser, &ClientMessage::ListLobbies);
    net.run(100);
    let listed = listing(&net.messages(browser)).expect("a listing");
    assert_eq!(listed.len(), 1, "the private game is not listed");
    let game = listed[0].clone();
    assert_eq!(
        (game.challenge_type, game.challenge_key, game.players, usize::from(game.max_players), game.phase),
        (challenge::SKATE, 0xabc, 2, MAX_PLAYERS, Phase::LobbySkate)
    );
    assert_eq!(game.names, ["Host", "Guest"], "its players' nicknames in slot order");
    net.send(browser, &ClientMessage::JoinLobby { game: game.game });
    net.run(100);
    let seen = net.messages(browser);
    assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::JOINED }));
    assert_eq!(joined_game(&seen), Some((game.game, 3)));
    assert!(net.messages(clients[0]).iter().any(|message| matches!(message, ServerMessage::PlayerJoin(player) if player.name == "Browser")));
    let stranger = net.add("Stranger");
    net.run(100);
    for target in [private_game, game.game.wrapping_add(1000)] {
        net.send(stranger, &ClientMessage::JoinLobby { game: target });
        net.run(1_100);
        let seen = net.messages(stranger);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }), "{target}");
        assert_eq!(joined_game(&seen), None, "{target}");
    }
}

#[test]
fn a_game_holds_eight_players_and_the_browser_says_when_it_is_full() {
    let mut net = Net::new();
    let names: Vec<String> = (1..=MAX_PLAYERS).map(|n| format!("Player{n}")).collect();
    let clients = lobby(&mut net, &names.iter().map(String::as_str).collect::<Vec<_>>());
    net.run(200);
    assert_eq!(clients.len(), MAX_PLAYERS);
    assert_eq!(net.server.games(), 1, "all eight are in the host's game");
    let ninth = net.add("Ninth");
    net.run(100);
    net.send(ninth, &ClientMessage::ListLobbies);
    net.run(100);
    let listed = listing(&net.messages(ninth)).expect("a listing");
    assert_eq!((listed.len(), usize::from(listed[0].players), usize::from(listed[0].max_players)), (1, MAX_PLAYERS, MAX_PLAYERS));
    assert_eq!(listed[0].names, names, "every player's nickname");
    net.send(ninth, &ClientMessage::JoinLobby { game: listed[0].game });
    net.run(100);
    let seen = net.messages(ninth);
    assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::FULL }));
    assert_eq!(joined_game(&seen), None);
}

#[test]
fn the_lobby_browser_asks_only_after_the_hello() {
    let mut net = Net::new();
    let mut early = Raw::connect(&mut net, 1);
    assert_eq!(early.send(&mut net, &ClientMessage::ListLobbies, true).1, Some(leave::KICKED_BEFORE_SIGN_IN));
    let mut joiner = Raw::connect(&mut net, 2);
    assert_eq!(joiner.send(&mut net, &ClientMessage::JoinLobby { game: 1 }, true).1, Some(leave::KICKED_BEFORE_SIGN_IN));
    let mut player = Raw::connect(&mut net, 3);
    player.send(&mut net, &ClientMessage::Hello { nickname: "Browser".into(), game_version: "test".into(), hardware: machine("BROWSER-PC-1") }, true);
    let (messages, closed) = player.send(&mut net, &ClientMessage::ListLobbies, true);
    assert_eq!((listing(&messages), closed), (Some(Vec::new()), None));
    assert_eq!(player.send(&mut net, &ClientMessage::ListLobbies, false), (Vec::new(), None), "the game asks on the reliable channel");
}

#[test]
fn a_stream_of_lobby_listings_is_answered_at_the_game_s_pace() {
    let mut net = Net::new();
    let browser = net.add("Browser");
    net.run(100);
    for _ in 0..20 {
        net.send(browser, &ClientMessage::ListLobbies);
    }
    net.run(100);
    let answered = net.messages(browser).iter().filter(|message| matches!(message, ServerMessage::Lobbies(_))).count();
    assert_eq!(answered, 5);
    net.run(1_000);
    net.send(browser, &ClientMessage::ListLobbies);
    net.run(100);
    assert!(listing(&net.messages(browser)).is_some(), "a second later the next is answered");
    assert_eq!(net.server.players(), 1, "only unanswered, never dropped");
}

#[test]
fn a_search_at_one_location_never_joins_a_game_at_another() {
    let mut net = Net::new();
    let lower = net.add("Lower");
    let upper = net.add("Upper");
    let second = net.add("Second");
    let anywhere = net.add("Anywhere");
    net.run(100);
    // Join at a location no game is at starts a public game there, even with another location's
    // free skate open.
    net.send(lower, &free_skate(false, Some(0x10)));
    net.run(100);
    let (lower_game, players) = joined_game(&net.messages(lower)).expect("a game at the first location");
    assert_eq!(players, 1);
    net.send(upper, &free_skate(false, Some(0x20)));
    net.run(100);
    let seen = net.messages(upper);
    let (upper_game, players) = joined_game(&seen).expect("a game at the second location");
    assert_ne!(upper_game, lower_game, "the other location's game is not joined");
    assert_eq!(players, 1);
    assert!(seen.iter().any(|message| matches!(message, ServerMessage::GameJoined { attributes, .. } if attributes.challenge_key == 0x20)));
    // Join at a location a game is at joins that game, and Join at any location the fuller one.
    net.send(second, &free_skate(false, Some(0x10)));
    net.run(100);
    assert_eq!(joined_game(&net.messages(second)), Some((lower_game, 2)));
    net.send(anywhere, &free_skate(false, None));
    net.run(100);
    assert_eq!(joined_game(&net.messages(anywhere)), Some((lower_game, 3)));
    assert_eq!(net.server.games(), 2);
}

#[test]
fn a_challenge_search_at_one_location_never_joins_a_game_at_another() {
    let mut net = Net::new();
    let host = net.add("Host");
    let elsewhere = net.add("Elsewhere");
    net.run(100);
    net.send(host, &play(PlayNowMode::Custom, false, Some(0x55)));
    net.run(100);
    let (host_game, _) = joined_game(&net.messages(host)).expect("a game at the chosen location");
    net.send(elsewhere, &play(PlayNowMode::Custom, false, Some(0x66)));
    net.run(100);
    let seen = net.messages(elsewhere);
    let (game, players) = joined_game(&seen).expect("a game at the other location");
    assert_ne!(game, host_game);
    assert_eq!(players, 1);
    // A quick match still finds a public challenge game anywhere.
    let quick = net.add("Quick");
    net.run(100);
    net.send(quick, &play(PlayNowMode::Quick, false, None));
    net.run(100);
    assert!(joined_game(&net.messages(quick)).is_some_and(|(game, players)| game == host_game && players == 2));
}

#[test]
fn a_search_that_does_not_add_up_finds_nothing_and_changes_nothing() {
    let mut net = Net::new();
    let host = net.add("Host");
    let searcher = net.add("Searcher");
    net.run(100);
    net.send(host, &free_skate(false, Some(0x10)));
    net.send(host, &ClientMessage::Recipe(vec![1; 100]));
    net.run(100);
    let (game, _) = joined_game(&net.messages(host)).expect("the free skate");
    net.send(searcher, &play(PlayNowMode::Custom, false, Some(0x55)));
    net.run(1_100);
    let (own, _) = joined_game(&net.messages(searcher)).expect("the searcher's own game");
    // A free skate searched as a challenge, a challenge searched as a free skate, another
    // version, and a game made with no location.
    let mut requests = Vec::new();
    for (mode, challenge_type, version, key, fallback) in [
        (PlayNowMode::Custom, challenge::ONLINE_FREE_SKATE, "test", Some(0x10), 0xabc),
        (PlayNowMode::Freeskate, challenge::SKATE, "test", Some(0x55), 0xabc),
        (PlayNowMode::Freeskate, challenge::ONLINE_FREE_SKATE, "other", Some(0x10), 0xabc),
        (PlayNowMode::Custom, challenge::SKATE, "test", None, 0),
    ] {
        requests.push(ClientMessage::PlayNow(PlayNow {
            mode,
            ranked: false,
            challenge_type,
            challenge_key: key,
            private: false,
            create: key.is_none(),
            fallback_key: fallback,
            game_version: version.into(),
        }));
    }
    // The inconsistent ones are refused before the searcher leaves its game; the one with no
    // location leaves it (a search leaves the game first) and makes none.
    for (request, games) in requests.iter().zip([2, 2, 2, 1]) {
        net.send(searcher, request);
        net.run(1_100);
        let seen = net.messages(searcher);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }), "{request:?}");
        assert_eq!(joined_game(&seen), None, "{request:?}");
        assert_eq!(net.server.games(), games, "{request:?}");
    }
    assert_ne!(own, game);
    assert!(net.messages(host).iter().all(|message| !matches!(message, ServerMessage::PlayerJoin(_))), "no one joined the free skate");
}

#[test]
fn a_free_skate_is_never_ranked() {
    let mut net = Net::new();
    let host = net.add("Host");
    net.run(100);
    let mut request = free_skate(false, Some(0x10));
    if let ClientMessage::PlayNow(play) = &mut request {
        play.ranked = true;
    }
    net.send(host, &request);
    net.run(100);
    assert!(net.messages(host).iter().any(|message| matches!(message, ServerMessage::GameJoined { attributes, .. } if !attributes.ranked)));
}

#[test]
fn an_ack_for_a_slot_s_last_member_leaves_its_next_member_coded_against_its_frames() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Watcher", "Leaver"]);
    let (host, watcher, leaver) = (clients[0], clients[1], clients[2]);
    let joiner = net.add("Joiner");
    net.run(100);
    net.events(joiner);
    // The leaver's game has run far longer than the joiner's: its ticks are far past the joiner's.
    let run = |first: u32| (first..first + INTERVAL).map(frame).collect::<Vec<_>>();
    net.send(leaver, &ClientMessage::Recipe(vec![1; 64]));
    for first in (100_000..100_012).step_by(3) {
        net.clients[leaver].1.send_frames(&run(first));
        net.run(45);
    }
    // Clear of the quarter-second Busy, which would carry the acks at once.
    while net.elapsed % 250 != 100 {
        net.run(5);
    }
    // Both players decode the leaver's newest run. The host's ack of it rides on its next message;
    // the watcher's waits for a datagram while the leaver leaves and the joiner takes its slot.
    net.clients[leaver].1.send_frames(&run(100_012));
    net.run(5);
    net.send(host, &ClientMessage::Busy);
    net.send(leaver, &ClientMessage::LeaveGame);
    net.send(joiner, &play(PlayNowMode::Custom, false, None));
    net.run(200);
    assert!(net.messages(joiner).iter().any(|message| matches!(message, ServerMessage::GameJoined { slot: 2, .. })), "the joiner has the leaver's slot");
    net.send(joiner, &ClientMessage::Recipe(vec![2; 64]));
    for first in (10..22).step_by(3) {
        net.clients[joiner].1.send_frames(&run(first));
        net.run(45);
    }
    let bytes = |net: &Net, client: usize| net.received_bytes.get(&net.clients[client].0).copied().unwrap_or(0);
    let before = (bytes(&net, host), bytes(&net, watcher));
    for first in (22..82).step_by(3) {
        net.clients[joiner].1.send_frames(&run(first));
        net.run(45);
    }
    let (to_host, to_watcher) = (bytes(&net, host) - before.0, bytes(&net, watcher) - before.1);
    assert!(frames_heard(&mut net, watcher) > 0);
    assert!(to_watcher < 2 * to_host, "the joiner's runs reach the watcher coded whole: {to_watcher} bytes against the host's {to_host}");
}

fn signed_in(events: &[ClientEvent]) -> Option<u64> {
    events.iter().find_map(|event| match event {
        ClientEvent::SignedIn { user_id } => Some(*user_id),
        _ => None,
    })
}

#[test]
fn a_kicked_player_never_sees_or_joins_that_game_again_under_any_name() {
    let mut net = Net::new();
    let host = net.add("Host");
    let guest = net.add("Guest");
    net.run(100);
    let guest_id = signed_in(&net.events(guest)).expect("the guest signs in");
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(100);
    net.send(guest, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    let (game, _) = joined_game(&net.messages(guest)).expect("the guest joins");
    net.send(host, &ClientMessage::GameRequest { request: request::KICK_PLAYER, value: guest_id });
    net.run(100);
    assert!(net.messages(guest).iter().any(|message| matches!(message, ServerMessage::Kicked { reason: leave::KICKED_BY_HOST })));
    // The player, and its address on a new connection under another name, alike.
    let renamed = net.add_at("Renamed", Build::DEVELOPMENT, SocketAddr::from(([10, 0, 0, 2], 4001)));
    net.run(100);
    for client in [guest, renamed] {
        net.events(client);
        net.send(client, &ClientMessage::ListLobbies);
        net.run(1_100);
        assert_eq!(listing(&net.messages(client)), Some(Vec::new()), "the browser does not list the game");
        net.send(client, &ClientMessage::JoinLobby { game });
        net.run(1_100);
        let seen = net.messages(client);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }));
        assert_eq!(joined_game(&seen), None, "a join by its id is refused");
        net.send(client, &play(PlayNowMode::Quick, false, None));
        net.run(1_100);
        let seen = net.messages(client);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }), "matchmaking does not find it");
        assert_eq!(joined_game(&seen), None);
    }
    // A player from another address finds and joins the game as before.
    let stranger = net.add("Stranger");
    net.run(100);
    net.send(stranger, &ClientMessage::ListLobbies);
    net.run(100);
    assert_eq!(listing(&net.messages(stranger)).map(|lobbies| lobbies.len()), Some(1));
    net.send(stranger, &ClientMessage::JoinLobby { game });
    net.run(100);
    assert_eq!(joined_game(&net.messages(stranger)), Some((game, 2)));
}

#[test]
fn a_chat_shadowbanned_player_s_lines_come_back_to_it_alone() {
    let mut net = Net::new();
    net.server.set_bans(BanList::from_bans([(IpAddr::from([10, 0, 0, 2]), "Guest")]), BanList::default(), BanList::default());
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    enter(&mut net, host);
    enter(&mut net, guest);
    net.send(guest, &ClientMessage::Chat("you all stink".into()));
    net.run(300);
    assert!(chats(&net.messages(host)).is_empty(), "no one else sees it");
    assert_eq!(chats(&net.messages(guest)), ["you all stink"], "it looks sent to its sender");
    net.send(host, &ClientMessage::Chat("hi".into()));
    net.run(300);
    assert_eq!(chats(&net.messages(guest)), ["hi"], "it still reads the others");
}

#[test]
fn a_banned_address_is_never_answered() {
    let mut net = Net::new();
    net.server.set_bans(BanList::default(), BanList::default(), BanList::from_bans([(IpAddr::from([10, 0, 0, 1]), "Banned")]));
    let banned = net.add("Banned");
    let other = net.add("Other");
    net.run(1_000);
    assert_eq!(net.received_bytes.get(&net.clients[banned].0), None, "not one datagram back");
    assert!(signed_in(&net.events(banned)).is_none());
    assert!(signed_in(&net.events(other)).is_some());
    assert_eq!(net.server.players(), 1);
}

/// The panel's ban of the player signed in from `address` under `name`.
fn banning(kind: BanKind, address: IpAddr, name: &str) -> Action {
    Action::Ban { kind, players: vec![Target { name: name.into(), address: Some(address), hardware: Vec::new() }], reason: String::new() }
}

fn names(bans: &[BanRow]) -> Vec<(BanId, &str)> {
    bans.iter().map(|row| (row.id.clone(), row.ban.name.as_str())).collect()
}

/// Each ban and lift comes with what takes it back, a ban with its date and reason too.
#[test]
fn a_ban_and_a_lift_are_undone() {
    let mut net = Net::new();
    net.add_machine("Troll", SocketAddr::from(([10, 0, 0, 1], 4000)), machine("TROLL-PF2ABC12"));
    net.run(100);
    let ask = |net: &mut Net, action: Action| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::Act(action, reply), net.now);
        answer.recv().expect("an outcome")
    };
    let bans = |net: &mut Net| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::View(reply), net.now);
        answer.recv().expect("a view").bans
    };
    let troll = Target { name: "Troll".into(), address: Some(IpAddr::from([10, 0, 0, 1])), hardware: machine("TROLL-PF2ABC12") };
    for kind in BanKind::ALL {
        let ban = Action::Ban { kind, players: vec![troll.clone()], reason: "Why not".into() };
        let undo = ask(&mut net, ban.clone()).undo.expect("a ban is undone");
        assert_eq!(ask(&mut net, ban.clone()).undo, None, "a ban that was there is not");
        let held = bans(&mut net);
        let [BanRow { ban: Ban { name, at: Some(_), reason }, .. }] = held.as_slice() else { panic!("{held:?}") };
        assert_eq!((name.as_str(), reason.as_str()), ("Troll", "Why not"));
        let back = ask(&mut net, undo.clone()).undo.expect("a lift is undone");
        assert_eq!((bans(&mut net), ask(&mut net, undo.clone()).undo), (Vec::new(), None));
        assert_eq!(ask(&mut net, back).text, "Troll is banned again.");
        assert_eq!(bans(&mut net), held, "as it was");
        ask(&mut net, undo);
    }
}

/// What the panel's logs are told of an evening: who signed in and out and why, the games and who
/// was in them, and each chat line with who it reached.
#[test]
fn the_server_records_sign_ins_games_and_chat() {
    let mut net = Net::new();
    let (events, heard) = std::sync::mpsc::channel();
    net.server.set_records(events, 40);
    net.server.set_words(WordList::from_words(["listedword"]));
    net.server.set_bans(BanList::from_bans([(IpAddr::from([10, 0, 0, 3]), "Muted")]), BanList::default(), BanList::default());
    let clients = lobby(&mut net, &["Host", "Guest", "Muted"]);
    let events: Vec<Event> = heard.try_iter().collect();
    let users: Vec<u64> = events.iter().filter_map(|event| if let Event::SignIn { user, .. } = event { Some(*user) } else { None }).collect();
    let [host, guest, muted] = users[..] else { panic!("three sign in: {events:?}") };
    assert!(matches!(&events[0], Event::SignIn { name, address, skate3: false, refused: false, hardware, .. }
        if name == "Host" && *address == IpAddr::from([10, 0, 0, 1]) && !hardware.is_empty()));
    let Event::Place { game: 41, challenge_type: challenge::SKATE, challenge_key: first, private: false } = events[3] else { panic!("the game's number goes on: {events:?}") };
    assert_eq!(events[4..], [host, guest, muted].map(|user| Event::Join { game: 41, user }));
    for &client in &clients {
        enter(&mut net, client);
    }
    net.send(clients[1], &ClientMessage::Chat("hi all".into()));
    net.run(1_100);
    net.send(clients[1], &ClientMessage::Chat("a listedword".into()));
    net.send(clients[2], &ClientMessage::Chat("anyone".into()));
    net.run(1_100);
    let chat = |user: u64, text: &str, fate: Fate| Event::Chat { game: 41, user, text: text.into(), fate };
    assert_eq!(heard.try_iter().collect::<Vec<_>>(), [chat(guest, "hi all", Fate::Sent), chat(guest, "a listedword", Fate::Held), chat(muted, "anyone", Fate::Alone)]);
    let key = first ^ 1;
    net.send(clients[0], &ClientMessage::GameRequest { request: request::CHANGE_PRIVATE_STATUS, value: 1 });
    net.run(100);
    net.send(clients[0], &ClientMessage::RequestChange { challenge_type: challenge::ONE_UP, challenge_key: key });
    net.run(12_000);
    let place = |challenge_type: u8, challenge_key: u64| Event::Place { game: 41, challenge_type, challenge_key, private: true };
    let changes: Vec<Event> = heard.try_iter().collect();
    assert_eq!(changes, [place(challenge::SKATE, first), place(challenge::ONE_UP, key)]);
    net.send(clients[0], &ClientMessage::GameRequest { request: request::KICK_PLAYER, value: guest });
    net.run(100);
    let (reply, _answer) = std::sync::mpsc::channel();
    net.server.moderate(Request::Act(banning(BanKind::Ip, IpAddr::from([10, 0, 0, 3]), "Muted"), reply), net.now);
    let ends: Vec<Event> = heard.try_iter().collect();
    assert!(ends.contains(&Event::Leave { game: 41, user: guest, reason: leave::KICKED_BY_HOST }), "{ends:?}");
    assert!(ends.contains(&Event::SignOut { user: muted, reason: end::BANNED }), "{ends:?}");
    assert!(!ends.contains(&Event::Close { game: 41 }));
    net.server.moderate(Request::Act(banning(BanKind::Ip, IpAddr::from([10, 0, 0, 1]), "Host"), std::sync::mpsc::channel().0), net.now);
    let ends: Vec<Event> = heard.try_iter().collect();
    assert_eq!(ends.last(), Some(&Event::SignOut { user: host, reason: end::BANNED }));
    assert!(ends.contains(&Event::Close { game: 41 }));
}

#[test]
fn an_ip_ban_closes_the_address_s_connections_without_a_word_and_a_lift_lets_it_back() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Troll"]);
    let (host, troll) = (clients[0], clients[1]);
    let troll_address = IpAddr::from([10, 0, 0, 2]);
    let ask = |net: &mut Net, action: Action| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::Act(action, reply), net.now);
        answer.recv().expect("an outcome").text
    };
    let outcome = ask(&mut net, banning(BanKind::Ip, troll_address, "Troll"));
    assert_eq!(outcome, "Troll is IP-banned. 1 connection closed.", "the page shows no address");
    assert_eq!(ask(&mut net, banning(BanKind::Ip, troll_address, "Troll")), "Troll was IP-banned already.");
    let before = net.received_bytes.get(&net.clients[troll].0).copied();
    net.run(1_000);
    assert!(net.messages(host).iter().any(|message| matches!(message, ServerMessage::PlayerLeave { reason: leave::LOST_CONNECTION, .. })));
    assert_eq!(net.received_bytes.get(&net.clients[troll].0).copied(), before, "nothing more reaches the banned address");
    assert!(!net.events(troll).iter().any(|event| matches!(event, ClientEvent::Disconnected(Disconnect::Closed(_)))), "it is not told");
    let (reply, answer) = std::sync::mpsc::channel();
    net.server.moderate(Request::View(reply), net.now);
    let view = answer.recv().expect("a view");
    assert_eq!(view.players.iter().map(|player| player.name.as_str()).collect::<Vec<_>>(), ["Host"]);
    assert_eq!(names(&view.bans), [(BanId::Address(BanKind::Ip, troll_address), "Troll")]);
    assert_eq!(
        ask(&mut net, Action::Lift(vec![BanId::Address(BanKind::Chat, troll_address), BanId::Address(BanKind::Ip, troll_address)])),
        "A ticked chat shadowban was not in force. The IP ban on Troll is lifted."
    );
    let back = net.add_at("Back", Build::DEVELOPMENT, SocketAddr::from(([10, 0, 0, 2], 4001)));
    net.run(500);
    assert!(signed_in(&net.events(back)).is_some(), "the address connects again");
}

/// A matchmaking-shadowbanned player sees no game and joins none, and no one else is offered a
/// game it made: each plays alone, even with another shadowbanned player searching.
#[test]
fn a_matchmaking_shadowbanned_player_is_offered_no_game_and_no_one_is_offered_theirs() {
    let mut net = Net::new();
    let banned = [(IpAddr::from([10, 0, 0, 2]), "Troll"), (IpAddr::from([10, 0, 0, 3]), "Other")];
    net.server.set_bans(BanList::default(), BanList::from_bans(banned), BanList::default());
    let host = net.add("Host");
    let troll = net.add("Troll");
    let other = net.add("Other");
    let stranger = net.add("Stranger");
    net.run(100);
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(100);
    let (host_game, _) = joined_game(&net.messages(host)).expect("the host's game");
    let mut own = Vec::new();
    for client in [troll, other] {
        net.events(client);
        net.send(client, &ClientMessage::ListLobbies);
        net.send(client, &play(PlayNowMode::Quick, false, None));
        net.run(100);
        let seen = net.messages(client);
        assert_eq!(listing(&seen), Some(Vec::new()), "the browser lists nothing");
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }), "quick match finds nothing");
        net.send(client, &ClientMessage::JoinLobby { game: host_game });
        net.run(1_100);
        let seen = net.messages(client);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }));
        assert_eq!(joined_game(&seen), None, "a join by its id is refused");
        net.send(client, &play(PlayNowMode::Custom, false, None));
        net.run(1_100);
        let (game, players) = joined_game(&net.messages(client)).expect("a Join makes a game of its own");
        assert_eq!(players, 1);
        own.push(game);
    }
    assert_ne!(own[0], own[1], "not even with each other");
    net.send(stranger, &ClientMessage::ListLobbies);
    net.run(100);
    let listed = listing(&net.messages(stranger)).map(|lobbies| lobbies.iter().map(|lobby| lobby.game).collect::<Vec<_>>());
    assert_eq!(listed, Some(vec![host_game]), "no one else is shown the shadowbanned players' games");
    for game in own {
        net.send(stranger, &ClientMessage::JoinLobby { game });
        net.run(1_100);
        let seen = net.messages(stranger);
        assert!(seen.contains(&ServerMessage::PlayNowResult { result: play_now::NO_MATCH }));
        assert_eq!(joined_game(&seen), None, "nor joins one by its id");
    }
    net.send(stranger, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert_eq!(joined_game(&net.messages(stranger)), Some((host_game, 2)), "matchmaking passes them over");
    let (reply, answer) = std::sync::mpsc::channel();
    net.server.moderate(Request::Stats(reply), net.now);
    let games: Vec<Vec<String>> = answer.recv().expect("the statistics").games.into_iter().map(|game| game.players).collect();
    assert_eq!(games, [vec!["Host".to_owned(), "Stranger".to_owned()]], "the statistics leave their games out");
}

/// A matchmaking shadowban takes its player out of the game it shares, at once: its connection
/// closes as a lost one, as any, and the others play on. Back under any name it plays alone, in a
/// game the statistics leave out, until the shadowban is lifted.
#[test]
fn a_matchmaking_shadowban_takes_its_player_out_of_a_shared_game_at_once() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Troll", "Guest", "Third"]);
    let (troll, guest) = (clients[0], clients[1]);
    let troll_address = IpAddr::from([10, 0, 0, 1]);
    let ask = |net: &mut Net, action: Action| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::Act(action, reply), net.now);
        answer.recv().expect("an outcome").text
    };
    let public_games = |net: &mut Net| -> Vec<Vec<String>> {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::Stats(reply), net.now);
        answer.recv().expect("the statistics").games.into_iter().map(|game| game.players).collect()
    };
    assert_eq!(
        ask(&mut net, banning(BanKind::Matchmaking, troll_address, "Troll")),
        "Troll is matchmaking-shadowbanned. 1 player was taken out of a game with others."
    );
    net.run(500);
    assert!(net.events(troll).contains(&ClientEvent::Disconnected(Disconnect::Closed(leave::LOST_CONNECTION))), "nothing names the ban");
    assert!(net.messages(guest).iter().any(|message| matches!(message, ServerMessage::PlayerLeave { reason: leave::LOST_CONNECTION, .. })));
    assert_eq!(public_games(&mut net), [vec!["Guest".to_owned(), "Third".to_owned()]], "the others play on");
    let back = net.add_at("Back", Build::DEVELOPMENT, SocketAddr::from(([10, 0, 0, 1], 4001)));
    net.run(100);
    net.send(back, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert_eq!(joined_game(&net.messages(back)).map(|(_, players)| players), Some(1), "back under another name, alone");
    assert_eq!(public_games(&mut net).len(), 1, "the statistics leave its game out");
    let (reply, answer) = std::sync::mpsc::channel();
    net.server.moderate(Request::View(reply), net.now);
    let view = answer.recv().expect("a view");
    assert_eq!(names(&view.bans), [(BanId::Address(BanKind::Matchmaking, troll_address), "Troll")]);
    assert!(view.players.iter().any(|player| player.name == "Back" && player.address == troll_address));
    assert_eq!(
        ask(&mut net, banning(BanKind::Matchmaking, troll_address, "Back")),
        "Back was matchmaking-shadowbanned already.",
        "a player alone is left where it is"
    );
    assert_eq!(
        ask(&mut net, Action::Lift(vec![BanId::Address(BanKind::Matchmaking, troll_address)])),
        "The matchmaking shadowban on Troll is lifted."
    );
    assert_eq!(public_games(&mut net).len(), 2, "listed again");
}

/// A matchmaking shadowban written into its file by hand takes its player out of the game it
/// shares within a second, as one from the panel does.
#[test]
fn a_matchmaking_shadowban_written_by_hand_applies_within_a_second() {
    let path = std::env::temp_dir().join(format!("skate2-net-matchmaking-shadowbans-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut net = Net::new();
    net.server.set_bans(BanList::default(), BanList::from_file(path.clone()), BanList::default());
    let clients = lobby(&mut net, &["Host", "Troll"]);
    let (host, troll) = (clients[0], clients[1]);
    std::fs::write(&path, "{\"10.0.0.2\": \"Troll\"}").unwrap();
    net.run(1_100);
    assert!(net.events(troll).contains(&ClientEvent::Disconnected(Disconnect::Closed(leave::LOST_CONNECTION))));
    assert!(net.messages(host).iter().any(|message| matches!(message, ServerMessage::PlayerLeave { .. })));
    std::fs::remove_file(&path).unwrap();
}

/// A machine's hardware IDs, as `hardware::local` reads them: a machine id and a baseboard serial
/// number.
fn machine(serial: &str) -> Vec<HardwareId> {
    vec![HardwareId::of(hardware::kind::MACHINE_ID, &format!("{serial}-0123456789abcdef")), HardwareId::of(hardware::kind::BOARD_SERIAL, serial)]
}

/// Whether the server met the client's sign-in with silence, as it meets a hardware-banned
/// machine: nothing after the handshake, so the game times out as against a server that is down.
fn ignored(net: &mut Net, client: usize) -> bool {
    let bytes = |net: &Net| net.received_bytes.get(&net.clients[client].0).copied();
    net.run(500);
    let handshake = bytes(net);
    let signed = signed_in(&net.events(client)).is_some();
    net.run(10_500);
    !signed && bytes(net) == handshake && net.events(client) == [ClientEvent::Disconnected(Disconnect::TimedOut)]
}

/// A game signs in only with hardware IDs a game could have read: without any, or with ones that
/// cannot be, the server meets it with the silence a banned machine gets. A sign-in with no room
/// for them (an older game's) does not decode.
#[test]
fn a_sign_in_without_valid_hardware_ids_is_refused_in_silence() {
    let mut net = Net::new();
    let good = machine("GOOD-PF2ABC12");
    let flawed = [
        ("none", Vec::new()),
        ("a kind before the first", vec![HardwareId { kind: 0, ..good[0] }]),
        ("a kind after the last", vec![good[0], HardwareId { kind: hardware::kind::DISK + 1, ..good[1] }]),
        ("zeroes", vec![HardwareId { digest: [0; hardware::DIGEST_BYTES], ..good[0] }]),
        ("one real and one filled in", vec![good[0], HardwareId { digest: [0xab; hardware::DIGEST_BYTES], ..good[1] }]),
        ("one twice", vec![good[0], good[0]]),
    ];
    for (index, (what, hardware)) in flawed.into_iter().enumerate() {
        let host = u8::try_from(index + 1).expect("few clients");
        let client = net.add_machine("Flawed", SocketAddr::from(([10, 0, 1, host], 4000)), hardware);
        assert!(ignored(&mut net, client), "{what}");
    }
    let mut older = Raw::connect(&mut net, 1);
    assert_eq!(older.send_bytes(&mut net, vec![0, 3, b'R', b'o', b'b', 2, b'v', b'1'], true).1, Some(leave::LOST_CONNECTION));
    assert_eq!(net.server.players(), 0);
    let client = net.add_machine("Good", SocketAddr::from(([10, 0, 1, 100], 4000)), good);
    net.run(500);
    assert!(signed_in(&net.events(client)).is_some());
}

/// The panel's HWID Ban closes the player's connection at once, without a word, as an IP ban
/// does; no game signs in from that machine again, under any name or from any address, and none
/// is told why. A new system install (a new machine id) is caught by the IDs the machine keeps,
/// and its new ID joins the ban. Another machine behind the same address signs in, and a lift
/// lets the banned one back.
#[test]
fn a_hwid_ban_keeps_a_machine_from_signing_in_until_it_is_lifted() {
    let mut net = Net::new();
    let ask = |net: &mut Net, action: Action| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::Act(action, reply), net.now);
        answer.recv().expect("an outcome").text
    };
    let view = |net: &mut Net| {
        let (reply, answer) = std::sync::mpsc::channel();
        net.server.moderate(Request::View(reply), net.now);
        answer.recv().expect("a view")
    };
    let troll_address = IpAddr::from([10, 0, 0, 2]);
    let host = net.add("Host");
    let troll = net.add_machine("Troll", SocketAddr::new(troll_address, 4000), machine("TROLL-PF2ABC12"));
    net.run(100);
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(100);
    net.send(troll, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert!(joined_game(&net.messages(troll)).is_some_and(|(_, players)| players == 2));
    net.events(host);
    let players = view(&mut net).players;
    assert_eq!(players.iter().map(|player| (player.name.as_str(), player.hardware.len())).collect::<Vec<_>>(), [("Host", 2), ("Troll", 2)]);
    assert_eq!(
        ask(&mut net, banning(BanKind::Hardware, troll_address, "Nobody")),
        "No hardware ID of Nobody is known: use IP Ban."
    );
    // Its address does not have to be known.
    let target = Target { name: "Troll".into(), address: None, hardware: machine("TROLL-PF2ABC12") };
    let ban = || Action::Ban { kind: BanKind::Hardware, players: vec![target.clone()], reason: String::new() };
    assert_eq!(ask(&mut net, ban()), "Troll is HWID-banned. 1 connection closed.");
    let before = net.received_bytes.get(&net.clients[troll].0).copied();
    net.run(1_000);
    assert!(net.messages(host).iter().any(|message| matches!(message, ServerMessage::PlayerLeave { reason: leave::LOST_CONNECTION, .. })));
    assert_eq!(net.received_bytes.get(&net.clients[troll].0).copied(), before, "nothing more reaches the banned machine");
    net.run(10_000);
    assert_eq!(net.events(troll), [ClientEvent::Disconnected(Disconnect::TimedOut)], "it is not told");
    let back = net.add_machine("Back", SocketAddr::from(([10, 0, 0, 7], 4000)), machine("TROLL-PF2ABC12"));
    assert!(ignored(&mut net, back), "not under another name from another address");
    let reinstalled = vec![HardwareId::of(hardware::kind::MACHINE_ID, "fresh-install-0123456789abcdef"), machine("TROLL-PF2ABC12")[1]];
    let fresh = net.add_machine("Fresh", SocketAddr::from(([10, 0, 0, 8], 4000)), reinstalled.clone());
    assert!(ignored(&mut net, fresh), "nor after a new system install");
    let new_board = net.add_machine("NewBoard", SocketAddr::from(([10, 0, 0, 9], 4000)), vec![reinstalled[0], HardwareId::of(hardware::kind::BOARD_SERIAL, "NEWBOARD-MBX1H5T9")]);
    assert!(ignored(&mut net, new_board), "the new install's machine id joined the ban");
    let other = net.add_machine("Other", SocketAddr::new(troll_address, 4001), machine("SOMEONE-W1N4A0"));
    net.run(500);
    assert!(signed_in(&net.events(other)).is_some(), "another machine behind the troll's address signs in");
    let bans = view(&mut net).bans;
    assert_eq!(bans.iter().map(|ban| (ban.ban.name.as_str(), ban.address)).collect::<Vec<_>>(), [("Troll", Some(IpAddr::from([10, 0, 0, 9])))], "the address it last came from");
    assert_eq!(ask(&mut net, ban()), "Troll was HWID-banned already.");
    assert_eq!(view(&mut net).bans, bans, "and the ban keeps the address it last came from");
    let lift = |ban: &BanId| Action::Lift(vec![ban.clone()]);
    assert_eq!(ask(&mut net, lift(&bans[0].id)), "The HWID ban on Troll is lifted.");
    assert_eq!(ask(&mut net, lift(&bans[0].id)), "A ticked HWID ban was not in force.");
    let lifted = net.add_machine("Lifted", SocketAddr::from(([10, 0, 0, 7], 4001)), machine("TROLL-PF2ABC12"));
    net.run(500);
    assert!(signed_in(&net.events(lifted)).is_some(), "the machine signs in again");
}

/// A hardware ban written into its file by hand closes its machine's connection within a second,
/// without a word.
#[test]
fn a_hwid_ban_written_by_hand_applies_within_a_second() {
    let path = std::env::temp_dir().join(format!("skate2-net-hwid-bans-server-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut net = Net::new();
    net.server.set_hardware_bans(HardwareBans::from_file(path.clone()));
    net.add("Host");
    let troll_machine = machine("TROLL-PF2ABC12");
    let troll = net.add_machine("Troll", SocketAddr::from(([10, 0, 0, 2], 4000)), troll_machine.clone());
    net.run(100);
    assert!(signed_in(&net.events(troll)).is_some());
    std::fs::write(&path, format!("{{\"by-hand\": {{\"name\": \"Troll\", \"hardware\": [\"{}\"]}}}}", hardware::hex(&troll_machine[1].digest))).unwrap();
    net.run(1_100);
    assert_eq!(net.server.players(), 1);
    net.run(11_000);
    assert_eq!(net.events(troll), [ClientEvent::Disconnected(Disconnect::TimedOut)]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_change_asked_during_a_challenge_changes_nothing() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    challenge(&mut net, &clients);
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x77 });
    net.run(2_100);
    assert!(
        !net.messages(guest).iter().any(|message| matches!(message, ServerMessage::GameChange { .. } | ServerMessage::GameReset { .. })),
        "the challenge goes on"
    );
    for &client in &clients {
        net.send(client, &ClientMessage::Complete);
    }
    net.run(100);
    assert!(net.messages(guest).contains(&ServerMessage::AllPlayersComplete));
}

/// A freeskate activity of the tests' location.
const ACTIVITY: u64 = 0x433d_b94f_fbfa_c4a9;

/// Signs every name in and puts them in one online free skate, the first its host, each in the
/// game's world.
fn free_skate_lobby(net: &mut Net, names: &[&str]) -> Vec<usize> {
    let clients: Vec<usize> = names.iter().map(|name| net.add(name)).collect();
    net.run(100);
    net.send(clients[0], &free_skate(true, Some(0x77)));
    net.run(100);
    for &client in &clients[1..] {
        net.send(client, &free_skate(false, Some(0x77)));
        net.run(100);
    }
    for &client in &clients {
        enter(net, client);
    }
    for &client in &clients {
        net.events(client);
    }
    clients
}

fn proposals(messages: &[ServerMessage]) -> Vec<(u8, u64, u64)> {
    messages
        .iter()
        .filter_map(|message| match *message {
            ServerMessage::GameProposal { kind, activity, user_id, .. } => Some((kind, activity, user_id)),
            _ => None,
        })
        .collect()
}

fn activity_reset(messages: &[ServerMessage], wanted: u8) -> Option<Vec<u64>> {
    messages.iter().find_map(|message| match message {
        ServerMessage::GameReset { kind, participants, activity: ACTIVITY, .. } if *kind == wanted => {
            Some(participants.iter().copied().filter(|&participant| participant != 0).collect())
        }
        _ => None,
    })
}

#[test]
fn an_activity_every_member_accepts_loads_for_everyone_and_hides_the_game() {
    let mut net = Net::new();
    let clients = free_skate_lobby(&mut net, &["Host", "Guest", "Third"]);
    let (host, guest, third) = (clients[0], clients[1], clients[2]);
    net.send(guest, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    let mut proposer = None;
    for &client in &clients {
        let heard = net.messages(client);
        let broadcast = heard.iter().find_map(|message| match *message {
            ServerMessage::GameProposal { kind: proposal::BROADCAST, activity: ACTIVITY, user_id, timeout } => Some((user_id, timeout)),
            _ => None,
        });
        let (user_id, timeout) = broadcast.expect("every member hears the proposal");
        assert!(timeout > 10_000, "with the time left to accept");
        proposer = Some(user_id);
    }
    // No second proposal and no change of location while one is under way.
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: 0x88 });
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::ONLINE_FREE_SKATE, challenge_key: 0x99 });
    net.run(2_100);
    let heard = net.messages(third);
    assert!(proposals(&heard).is_empty(), "the second proposal is refused");
    assert!(!heard.iter().any(|message| matches!(message, ServerMessage::GameChange { .. })), "the change waits for no proposal");
    net.send(host, &ClientMessage::GameProposal { kind: proposal::ACCEPT, activity: ACTIVITY });
    net.run(100);
    let heard = net.messages(guest);
    assert!(proposals(&heard).iter().any(|&(kind, _, user_id)| kind == proposal::ACCEPT && Some(user_id) != proposer), "everyone hears who accepted");
    assert!(activity_reset(&heard, reset::LOAD_CHALLENGE).is_none(), "the third member has not accepted");
    net.send(third, &ClientMessage::GameProposal { kind: proposal::ACCEPT, activity: ACTIVITY });
    net.run(100);
    for &client in &clients {
        let participants = activity_reset(&net.messages(client), reset::LOAD_CHALLENGE).expect("the activity loads");
        assert_eq!(participants.len(), 3);
    }
    // Neither the lobby browser nor matchmaking offers the game while the activity runs.
    let browser = net.add("Browser");
    net.run(100);
    net.send(browser, &ClientMessage::ListLobbies);
    net.run(100);
    assert_eq!(listing(&net.messages(browser)), Some(Vec::new()));
    net.send(browser, &free_skate(false, Some(0x77)));
    net.run(100);
    assert_eq!(joined_game(&net.messages(browser)).map(|(_, players)| players), Some(1), "a game of its own");
    for &client in &clients {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    for &client in &clients {
        assert!(activity_reset(&net.messages(client), reset::CHALLENGE).is_some(), "the challenge is the activity");
    }
}

#[test]
fn an_activity_not_every_member_accepts_times_out() {
    let mut net = Net::new();
    let clients = free_skate_lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(15_100);
    for &client in &clients {
        let heard = net.messages(client);
        assert!(proposals(&heard).iter().any(|&(kind, activity, _)| kind == proposal::TIMEOUT && activity == ACTIVITY));
        assert!(activity_reset(&heard, reset::LOAD_CHALLENGE).is_none());
    }
    // A new activity may now be proposed.
    net.send(guest, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    assert!(proposals(&net.messages(host)).iter().any(|&(kind, ..)| kind == proposal::BROADCAST));
}

#[test]
fn a_proposal_needs_an_online_free_skate_and_two_members_in_its_world() {
    let mut net = Net::new();
    let clients = lobby(&mut net, &["Host", "Guest"]);
    for &client in &clients {
        enter(&mut net, client);
    }
    net.events(clients[1]);
    net.send(clients[0], &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    assert!(proposals(&net.messages(clients[1])).is_empty(), "a challenge game has no activities");
    assert_eq!(proposals(&net.messages(clients[0])), vec![(proposal::TIMEOUT, ACTIVITY, 0)], "the proposer hears it went nowhere");
    let mut net = Net::new();
    let alone = net.add("Alone");
    net.run(100);
    net.send(alone, &free_skate(true, Some(0x77)));
    net.run(100);
    enter(&mut net, alone);
    net.events(alone);
    net.send(alone, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    assert_eq!(proposals(&net.messages(alone)), vec![(proposal::TIMEOUT, ACTIVITY, 0)], "no one to propose it to");
}

#[test]
fn a_member_joining_during_the_proposal_hears_it_and_takes_part() {
    let mut net = Net::new();
    let clients = free_skate_lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &free_skate(false, Some(0x77)));
    net.run(100);
    let heard = proposals(&net.messages(late));
    assert!(heard.iter().any(|&(kind, activity, _)| kind == proposal::BROADCAST && activity == ACTIVITY), "the joiner sees the proposal");
    enter(&mut net, late);
    net.send(guest, &ClientMessage::GameProposal { kind: proposal::ACCEPT, activity: ACTIVITY });
    net.run(100);
    for client in [host, guest, late] {
        let participants = activity_reset(&net.messages(client), reset::LOAD_CHALLENGE).expect("the two invited accepted");
        assert_eq!(participants.len(), 3, "the joiner takes part");
    }
}

#[test]
fn an_accepted_activity_waits_a_little_for_a_member_on_its_way_in() {
    let mut net = Net::new();
    let clients = free_skate_lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &free_skate(false, Some(0x77)));
    net.run(100);
    net.events(late);
    net.send(guest, &ClientMessage::GameProposal { kind: proposal::ACCEPT, activity: ACTIVITY });
    net.run(1_000);
    assert!(activity_reset(&net.messages(host), reset::LOAD_CHALLENGE).is_none(), "the start waits for the joiner");
    net.run(5_000);
    let participants = activity_reset(&net.messages(host), reset::LOAD_CHALLENGE).expect("then starts without it");
    assert_eq!(participants.len(), 2);
    assert!(proposals(&net.messages(late)).iter().any(|&(kind, ..)| kind == proposal::MISSED), "the joiner missed it");
}

/// A challenge the tests' games are not at.
const PROPOSED: u64 = 0x5150;

fn propose(challenge_key: u64) -> ClientMessage {
    ClientMessage::ChallengeProposal { kind: challenge_proposal::PROPOSE, id: 0, challenge_type: challenge::SKATE, challenge_key }
}

/// `ACCEPT` or `DECLINE` of the proposal `id` names, or `READY`.
fn vote(kind: u8, id: u32) -> ClientMessage {
    ClientMessage::ChallengeProposal { kind, id, challenge_type: 0, challenge_key: 0 }
}

fn allow_proposals(on: bool) -> ClientMessage {
    ClientMessage::GameRequest { request: request::SET_CHALLENGE_OPTION, value: u64::from(option::PROPOSALS) | u64::from(on) << 8 }
}

fn allowed_heard(messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ChallengeOption { option: option::PROPOSALS, value } => Some(*value),
            _ => None,
        })
        .collect()
}

/// What a client heard of challenge proposals: each message's type, proposal, member and value.
fn challenge_proposals(messages: &[ServerMessage]) -> Vec<(u8, u32, u64, u32)> {
    messages
        .iter()
        .filter_map(|message| match *message {
            ServerMessage::ChallengeProposal { kind, id, user_id, value, .. } => Some((kind, id, user_id, value)),
            _ => None,
        })
        .collect()
}

/// The proposal a client heard broadcast.
fn broadcast_id(messages: &[ServerMessage]) -> Option<u32> {
    challenge_proposals(messages).into_iter().find(|&(kind, ..)| kind == challenge_proposal::BROADCAST).map(|(_, id, ..)| id)
}

/// Why the proposals a client made were refused.
fn refusals(messages: &[ServerMessage]) -> Vec<u8> {
    challenge_proposals(messages)
        .into_iter()
        .filter(|&(kind, ..)| kind == challenge_proposal::REFUSED)
        .map(|(.., value)| u8::try_from(value).expect("a refusal's reason"))
        .collect()
}

fn changes(messages: &[ServerMessage]) -> Vec<(u8, u64)> {
    messages
        .iter()
        .filter_map(|message| match *message {
            ServerMessage::GameChange { challenge_type, challenge_key, .. } => Some((challenge_type, challenge_key)),
            _ => None,
        })
        .collect()
}

/// Signs every name in and puts them in one S.K.A.T.E. game, the first its host, each in the
/// game's world. Every game but those of `old` (by index) says it takes challenge proposals.
fn proposal_lobby(net: &mut Net, names: &[&str], old: &[usize]) -> Vec<(usize, u64)> {
    let players = lobby_with_ids(net, names, challenge::SKATE);
    for (index, &(client, _)) in players.iter().enumerate() {
        enter(net, client);
        if !old.contains(&index) {
            net.send(client, &vote(challenge_proposal::READY, 0));
        }
    }
    net.run(100);
    for &(client, _) in &players {
        net.events(client);
    }
    players
}

/// Whether the host allows proposals is the game's: every member hears it as it joins, on from
/// the game's making, and each change once, in any phase.
#[test]
fn every_member_hears_whether_the_host_allows_proposals() {
    let mut net = Net::new();
    let host = net.add("Host");
    net.run(100);
    net.send(host, &play(PlayNowMode::Custom, true, None));
    net.run(100);
    let heard = net.messages(host);
    let joined = heard.iter().position(|message| matches!(message, ServerMessage::GameJoined { .. })).expect("the host's game");
    assert_eq!(allowed_heard(&heard[joined..]), [1], "on from the game's making");
    let guest = net.add("Guest");
    net.run(100);
    net.send(guest, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert_eq!(allowed_heard(&net.messages(guest)), [1]);
    net.send(host, &allow_proposals(false));
    net.send(host, &allow_proposals(false));
    net.run(100);
    assert_eq!(allowed_heard(&net.messages(host)), [0]);
    assert_eq!(allowed_heard(&net.messages(guest)), [0]);
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    assert_eq!(allowed_heard(&net.messages(late)), [0], "a later joiner hears it off");
    challenge(&mut net, &[host, guest, late]);
    net.send(host, &allow_proposals(true));
    net.run(100);
    assert_eq!(allowed_heard(&net.messages(guest)), [1], "while the challenge plays");
}

/// A challenge proposed in a game of three: every member hears it with its proposer and the time
/// left, the proposer has accepted, and the first other member to accept makes it more than
/// half: the game changes as by its host's change.
#[test]
fn a_proposal_more_than_half_of_the_members_accept_changes_the_game() {
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let mut id = None;
    for &(client, _) in &players {
        let heard = net.messages(client);
        let (_, proposal, proposer, left) =
            challenge_proposals(&heard).into_iter().find(|&(kind, ..)| kind == challenge_proposal::BROADCAST).expect("every member hears the proposal");
        assert_eq!(proposer, players[1].1, "with its proposer");
        assert!(left > 14_000 && left <= 15_000, "and the fifteen seconds to vote: {left}");
        assert!(changes(&heard).is_empty(), "one of three is not more than half");
        id = Some(proposal);
    }
    let id = id.expect("a proposal");
    net.send(third, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    for &(client, _) in &players {
        let heard = net.messages(client);
        assert!(challenge_proposals(&heard).contains(&(challenge_proposal::ACCEPT, id, players[2].1, 0)), "every member hears who accepted");
        assert_eq!(changes(&heard), [(challenge::SKATE, PROPOSED)], "two of three: the game changes");
    }
    // The proposal is over: the host's accept is about nothing.
    net.send(host, &vote(challenge_proposal::ACCEPT, id));
    net.run(2_100);
    let heard = net.messages(host);
    assert!(challenge_proposals(&heard).is_empty());
    assert!(heard.iter().any(|message| matches!(message, ServerMessage::GameAttributes(attributes) if attributes.challenge_key == PROPOSED)), "the game is at the proposed challenge");
}

/// In a game of two the other member has to accept: alone, the proposer is half. Unaccepted, the
/// proposal ends when its fifteen seconds are up, and the next can then be made.
#[test]
fn in_a_game_of_two_the_other_member_has_to_accept() {
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest"], &[]);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(guest, &propose(PROPOSED));
    net.run(14_800);
    let heard = net.messages(host);
    let id = broadcast_id(&heard).expect("the host hears the proposal");
    assert!(!challenge_proposals(&heard).iter().any(|&(kind, ..)| kind == challenge_proposal::TIMEOUT), "still open");
    net.run(300);
    for &(client, _) in &players {
        let heard = net.messages(client);
        assert!(challenge_proposals(&heard).contains(&(challenge_proposal::TIMEOUT, id, 0, 0)), "it ends unpassed");
        assert!(changes(&heard).is_empty());
    }
    // An accept of the proposal that ended counts for nothing, nor for the next one.
    net.send(host, &vote(challenge_proposal::ACCEPT, id));
    net.send(host, &propose(PROPOSED));
    net.run(100);
    let next = broadcast_id(&net.messages(guest)).expect("the host's own proposal");
    assert_ne!(next, id);
    assert!(changes(&net.messages(host)).is_empty(), "the proposer alone is half of two");
    net.send(guest, &vote(challenge_proposal::ACCEPT, next));
    net.run(100);
    assert_eq!(changes(&net.messages(host)), [(challenge::SKATE, PROPOSED)], "both accepted");
}

/// Of four members three have to accept. A member who declines is heard by every voter, a vote
/// stands, and once too few are left to make it more than half the proposal ends at once.
#[test]
fn four_members_need_three_and_declines_end_a_proposal_early() {
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third", "Fourth"], &[]);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    net.send(clients[1], &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(clients[0])).expect("proposed");
    net.send(clients[2], &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert!(changes(&net.messages(clients[0])).is_empty(), "two of four are not more than half");
    net.send(clients[3], &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert_eq!(changes(&net.messages(clients[0])), [(challenge::SKATE, PROPOSED)], "three of four are");

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third", "Fourth"], &[]);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    net.send(clients[1], &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(clients[3])).expect("proposed");
    net.send(clients[0], &vote(challenge_proposal::DECLINE, id));
    net.run(100);
    let heard = challenge_proposals(&net.messages(clients[3]));
    assert_eq!(heard, [(challenge_proposal::DECLINE, id, players[0].1, 0)], "every voter hears who declined; two could still accept");
    net.send(clients[0], &vote(challenge_proposal::ACCEPT, id));
    net.send(clients[2], &vote(challenge_proposal::DECLINE, id));
    net.run(100);
    let heard = net.messages(clients[3]);
    assert_eq!(
        challenge_proposals(&heard),
        [(challenge_proposal::DECLINE, id, players[2].1, 0), (challenge_proposal::TIMEOUT, id, 0, 0)],
        "the host's decline stands, and the one voter left cannot make three"
    );
    assert!(changes(&heard).is_empty());
}

/// One challenge is proposed at a time: a second is refused, its proposer hearing so.
#[test]
fn one_challenge_is_proposed_at_a_time() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(0));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::INVALID], "a proposal of no challenge");
    net.send(guest, &propose(PROPOSED));
    net.send(third, &propose(0x77));
    net.run(100);
    assert_eq!(refusals(&net.messages(third)), [refusal::BUSY]);
    assert_eq!(challenge_proposals(&net.messages(host)).len(), 1, "the first alone is proposed");
}

/// No challenge is proposed while the game is about to change, of where the game is, nor out of
/// lobby skate.
#[test]
fn no_proposal_while_the_game_changes_or_plays() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest"], &[]);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x99 });
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::MOVING]);
    net.run(2_100);
    net.send(guest, &propose(0x99));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::ALREADY_THERE]);
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::IN_CHALLENGE], "as the challenge loads");
    for &(client, _) in &players {
        net.send(client, &ClientMessage::ChallengeLoaded);
    }
    net.run(100);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::IN_CHALLENGE], "and as it plays");
}

/// A member's next proposal waits twenty seconds from its last, so that another member gets a
/// turn; another member's does not wait.
#[test]
fn a_member_s_next_proposal_waits_for_the_others() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(guest)).expect("proposed");
    net.send(host, &vote(challenge_proposal::DECLINE, id));
    net.send(third, &vote(challenge_proposal::DECLINE, id));
    net.run(100);
    assert!(challenge_proposals(&net.messages(guest)).contains(&(challenge_proposal::TIMEOUT, id, 0, 0)), "declined by both");
    net.send(guest, &propose(0x77));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::TOO_SOON]);
    net.send(third, &propose(0x77));
    net.run(100);
    assert!(broadcast_id(&net.messages(guest)).is_some(), "another member's turn");
    net.run(20_000);
    net.messages(guest);
    net.send(guest, &propose(0x88));
    net.run(100);
    assert!(broadcast_id(&net.messages(guest)).is_some(), "twenty seconds on");
}

/// A member whose skater is not yet in the game's world is a voter, but proposes nothing.
#[test]
fn a_member_on_its_way_in_votes_but_does_not_propose() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = lobby_with_ids(&mut net, &["Host", "Guest", "Third"], challenge::SKATE);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    for client in [host, guest] {
        enter(&mut net, client);
    }
    for &(client, _) in &players {
        net.send(client, &vote(challenge_proposal::READY, 0));
    }
    net.run(100);
    for &(client, _) in &players {
        net.events(client);
    }
    net.send(third, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(third)), [refusal::INVALID]);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("a member, so a voter");
    net.send(third, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert_eq!(changes(&net.messages(host)), [(challenge::SKATE, PROPOSED)]);
}

/// A game that never said it takes challenge proposals (an older build) is sent none of their
/// messages, which it could not decode. It still counts among the voters: with one of two
/// members such, no proposal could pass and none is taken; with one of three, the other two
/// pass theirs, and the older game changes with them.
#[test]
fn a_game_that_takes_no_proposals_hears_none_and_still_counts() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest"], &[0]);
    let (old, guest) = (players[0].0, players[1].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::TOO_FEW_VOTERS], "the one who could accept is half");
    assert!(challenge_proposals(&net.messages(old)).is_empty());

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[0]);
    let (old, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("proposed to the games that take proposals");
    net.send(third, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    let heard = net.messages(old);
    assert!(challenge_proposals(&heard).is_empty(), "nothing an older game cannot decode");
    assert_eq!(changes(&heard), [(challenge::SKATE, PROPOSED)], "it changes with the game");
}

/// The host's own change of challenge, its start of the challenge and its turning proposals off
/// each end the open proposal as overridden.
#[test]
fn the_host_overrides_a_proposal() {
    use challenge_proposal::refusal;
    let overridden = |heard: &[ServerMessage], id: u32| challenge_proposals(heard).contains(&(challenge_proposal::OVERRIDDEN, id, 0, 0));
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("proposed");
    net.send(host, &ClientMessage::RequestChange { challenge_type: challenge::SKATE, challenge_key: 0x99 });
    net.run(100);
    let heard = net.messages(third);
    assert!(overridden(&heard, id));
    assert_eq!(changes(&heard), [(challenge::SKATE, 0x99)], "the host's challenge, not the proposed one");
    net.send(third, &vote(challenge_proposal::ACCEPT, id));
    net.run(2_100);
    assert!(changes(&net.messages(third)).is_empty(), "an accept after it changes nothing");

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("proposed");
    net.send(host, &ClientMessage::GameRequest { request: request::START_GAME, value: 0 });
    net.run(100);
    let heard = net.messages(third);
    assert!(overridden(&heard, id));
    let ended = heard.iter().position(|message| matches!(message, ServerMessage::ChallengeProposal { .. })).expect("overridden");
    let load = heard.iter().position(|message| matches!(message, ServerMessage::GameReset { kind: reset::LOAD_CHALLENGE, .. })).expect("the challenge loads");
    assert!(ended < load, "before the challenge loads");

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("proposed");
    net.send(host, &allow_proposals(false));
    net.run(100);
    let heard = net.messages(third);
    assert!(overridden(&heard, id));
    assert_eq!(allowed_heard(&heard), [0]);
    net.send(third, &propose(0x88));
    net.run(100);
    assert_eq!(refusals(&net.messages(third)), [refusal::DISABLED]);
}

/// The voters who leave the game no longer count: two of four accepting are two of three once
/// another has left, and the game changes. A proposal whose proposer leaves ends.
#[test]
fn the_voters_who_leave_no_longer_count() {
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third", "Fourth"], &[]);
    let clients: Vec<usize> = players.iter().map(|&(client, _)| client).collect();
    net.send(clients[1], &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(clients[0])).expect("proposed");
    net.send(clients[2], &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert!(changes(&net.messages(clients[0])).is_empty(), "two of four");
    net.send(clients[3], &ClientMessage::LeaveGame);
    net.run(100);
    assert_eq!(changes(&net.messages(clients[0])), [(challenge::SKATE, PROPOSED)], "two of the three still there");

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (guest, third) = (players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(third)).expect("proposed");
    net.send(guest, &ClientMessage::LeaveGame);
    net.run(100);
    let heard = net.messages(third);
    assert!(challenge_proposals(&heard).contains(&(challenge_proposal::TIMEOUT, id, 0, 0)), "it ends with its proposer gone");
    assert!(changes(&heard).is_empty());
}

/// A game without the proposed challenge cannot accept it, and where no more than half of the
/// members have it, it is not proposed at all; nor does a game propose a challenge it lacks.
#[test]
fn a_game_without_the_challenge_cannot_accept_it() {
    use challenge_proposal::refusal;
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest) = (players[0].0, players[1].0);
    net.send(host, &ClientMessage::Content(vec![0xabc]));
    net.run(100);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(host)).expect("two of three could accept it");
    net.send(host, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    let heard = net.messages(guest);
    assert!(challenge_proposals(&heard).iter().all(|&(kind, ..)| kind == challenge_proposal::BROADCAST), "the accept of a game without it counts for nothing");
    assert!(changes(&heard).is_empty());

    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(host, &ClientMessage::Content(vec![0xabc]));
    net.send(third, &ClientMessage::Content(vec![0xabc]));
    net.run(100);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(guest)), [refusal::TOO_FEW_VOTERS]);
    net.send(host, &propose(PROPOSED));
    net.run(100);
    assert_eq!(refusals(&net.messages(host)), [refusal::INVALID]);
}

/// Only the members at the proposal vote on it. A member who joins during the vote hears nothing
/// of it, and its accept counts for nothing. A voter whose game says only then that it takes
/// proposals hears the open one with the time left, and votes.
#[test]
fn only_the_members_at_the_proposal_vote_on_it() {
    let mut net = Net::new();
    let players = proposal_lobby(&mut net, &["Host", "Guest", "Third"], &[2]);
    let (host, guest, third) = (players[0].0, players[1].0, players[2].0);
    net.send(guest, &propose(PROPOSED));
    net.run(100);
    let id = broadcast_id(&net.messages(host)).expect("proposed");
    assert!(challenge_proposals(&net.messages(third)).is_empty(), "its game has not said it takes proposals");
    let late = net.add("Late");
    net.run(100);
    net.send(late, &play(PlayNowMode::Custom, false, None));
    net.run(100);
    net.send(late, &vote(challenge_proposal::READY, 0));
    net.send(late, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert!(challenge_proposals(&net.messages(late)).is_empty(), "the joiner is no voter");
    assert!(changes(&net.messages(host)).is_empty(), "nor does its accept count");
    net.send(third, &vote(challenge_proposal::READY, 0));
    net.run(100);
    let heard = challenge_proposals(&net.messages(third));
    let &(_, _, proposer, left) = heard.iter().find(|&&(kind, proposal, ..)| kind == challenge_proposal::BROADCAST && proposal == id).expect("the open proposal");
    assert_eq!(proposer, players[1].1);
    assert!(left < 15_000, "with the time left: {left}");
    net.send(third, &vote(challenge_proposal::ACCEPT, id));
    net.run(100);
    assert_eq!(changes(&net.messages(host)), [(challenge::SKATE, PROPOSED)], "two of the three voters");
}

/// A proposed challenge and a proposed freeskate activity are never open together.
#[test]
fn a_challenge_and_an_activity_are_not_proposed_together() {
    use challenge_proposal::refusal;
    let location = |challenge_key| ClientMessage::ChallengeProposal { kind: challenge_proposal::PROPOSE, id: 0, challenge_type: challenge::ONLINE_FREE_SKATE, challenge_key };
    let mut net = Net::new();
    let clients = free_skate_lobby(&mut net, &["Host", "Guest"]);
    let (host, guest) = (clients[0], clients[1]);
    for &client in &clients {
        net.send(client, &vote(challenge_proposal::READY, 0));
    }
    net.send(guest, &location(0x99));
    net.run(100);
    assert!(broadcast_id(&net.messages(host)).is_some(), "a location is proposed as a challenge is");
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    assert_eq!(proposals(&net.messages(host)), vec![(proposal::TIMEOUT, ACTIVITY, 0)], "no activity during the vote");
    net.run(15_000);
    net.messages(host);
    net.send(host, &ClientMessage::GameProposal { kind: proposal::PROPOSE, activity: ACTIVITY });
    net.run(100);
    assert!(proposals(&net.messages(guest)).iter().any(|&(kind, ..)| kind == proposal::BROADCAST));
    net.send(host, &location(0x99));
    net.run(100);
    assert_eq!(refusals(&net.messages(host)), [refusal::BUSY], "no challenge while an activity is proposed");
}

mod items;
mod tournament;

//! The custom items extension on the server (`docs/online/ce-items.md`), with raw clients that
//! speak the transport themselves: a Skate 3 Community Edition client (which asks for the
//! extension at connect) and a plain one (a Skate 2 game).

use super::{banning, machine, play};
use crate::ce_items::tests::{Item, Texture};
use crate::ce_items::{self, CHUNK, FEATURE_BIG_ITEMS, FEATURE_ITEMS, Grant, Hash, ItemClientMessage, ItemRef, ItemServerMessage, MAX_PENDING_REQUESTS};
use crate::codec::Writer;
use crate::crypto::{Build, Handshake, KEY_BYTES, PROOF_BYTES, Session};
use crate::moderation::{BanKind, BanList};
use crate::panel::{Action, BanId, Request};
use crate::protocol::{ClientMessage, PlayNowMode, ServerMessage, leave};
use crate::server::{self, ServerCore};
use crate::transport::{self, Endpoint, kind};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

struct Peer {
    addr: SocketAddr,
    endpoint: Endpoint,
    signed: bool,
    user_id: Option<u64>,
    nonce: u64,
    key: [u8; KEY_BYTES],
    server_key: [u8; KEY_BYTES],
    connection: u32,
    accept: Vec<u8>,
    /// What followed the accept's proof.
    grant: Option<Grant>,
    items: Vec<ItemServerMessage>,
    others: Vec<ServerMessage>,
    /// Messages that began with an item tag, whatever they held.
    item_tagged: usize,
    closed: Option<u8>,
}

struct World {
    server: ServerCore,
    now: Instant,
    elapsed: u64,
    peers: Vec<Peer>,
}

fn item_bytes(n: u32) -> Vec<u8> {
    let mut item = Item::minimal();
    item.name = format!("item {n}").into_bytes();
    item.textures = vec![Texture::bc1(0, 64, 64)];
    item.bytes()
}

/// An item of three chunks.
fn big_item(n: u32) -> Vec<u8> {
    let mut item = Item::minimal();
    item.name = format!("big item {n}").into_bytes();
    item.textures = vec![Texture::bc1(0, 256, 256)];
    item.bytes()
}

fn sha(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn reference(key: u64, bytes: &[u8]) -> ItemRef {
    ItemRef { key, hash: sha(bytes), size: u32::try_from(bytes.len()).unwrap() }
}

impl World {
    fn new() -> Self {
        Self { server: ServerCore::new(7, Build::DEVELOPMENT, Box::new(|_| {})), now: Instant::now(), elapsed: 0, peers: Vec::new() }
    }

    /// A connection; a CE one asks for the extension, with `features` as given.
    fn connect_with(&mut self, extension: Option<&[u8]>) -> usize {
        let index = self.peers.len();
        let addr = SocketAddr::from(([10, 0, 8, u8::try_from(index + 1).unwrap()], 6000));
        let handshake = Handshake::new().expect("random source");
        let (nonce, key) = (index as u64 + 500, handshake.public());
        let mut datagram = transport::connect_datagram(nonce, &key, &Build::DEVELOPMENT.connect_proof(nonce, &key));
        datagram.extend_from_slice(extension.unwrap_or_default());
        self.server.receive(addr, &datagram, self.now);
        let accept = self.server.take_outgoing().into_iter().find(|(to, _)| *to == addr).expect("accepted").1;
        let (_, mut reader) = transport::read_header(&accept).expect("accept");
        assert_eq!(reader.u64().unwrap(), nonce);
        let connection = reader.u32().unwrap();
        let server_key = transport::read_key(&mut reader).unwrap();
        reader.raw(PROOF_BYTES).unwrap();
        let rest = reader.raw(reader.remaining()).unwrap();
        let session = Session::client(Build::DEVELOPMENT, &handshake, &server_key, nonce, connection).expect("keys");
        self.peers.push(Peer {
            addr,
            endpoint: Endpoint::new(connection, session, self.now),
            signed: false,
            user_id: None,
            nonce,
            key,
            server_key,
            connection,
            accept: accept.clone(),
            grant: Grant::read(rest),
            items: Vec::new(),
            others: Vec::new(),
            item_tagged: 0,
            closed: None,
        });
        index
    }

    fn connect(&mut self, ce: bool) -> usize {
        if ce { self.connect_asking(FEATURE_ITEMS) } else { self.connect_with(None) }
    }

    fn connect_asking(&mut self, features: u32) -> usize {
        let mut writer = Writer::new();
        ce_items::write_extension(&mut writer, features);
        self.connect_with(Some(writer.as_slice()))
    }

    /// Signs the peers in and puts them in one game, the first its host.
    fn game(&mut self, ce: &[bool]) -> Vec<usize> {
        let peers: Vec<usize> = ce.iter().map(|&ce| self.connect(ce)).collect();
        for &peer in &peers {
            let hello = ClientMessage::Hello { nickname: format!("Peer{peer}"), game_version: "test".into(), hardware: machine(&format!("PEER-PC-{peer}")) };
            self.send(peer, &hello);
            self.run(100);
            self.peers[peer].signed = true;
        }
        self.send(peers[0], &play(PlayNowMode::Custom, true, None));
        self.run(100);
        for &peer in &peers[1..] {
            self.send(peer, &play(PlayNowMode::Custom, false, None));
            self.run(100);
        }
        for &peer in &peers {
            self.items(peer);
            self.peers[peer].others.clear();
        }
        peers
    }

    fn send(&mut self, peer: usize, message: &ClientMessage) {
        self.peers[peer].endpoint.send_reliable(&message.encode());
    }

    fn item(&mut self, peer: usize, message: &ItemClientMessage) {
        self.peers[peer].endpoint.send_reliable(&message.encode());
    }

    /// Sends a whole item as chunks, in order.
    fn upload(&mut self, peer: usize, bytes: &[u8]) {
        let hash = sha(bytes);
        for (index, data) in bytes.chunks(CHUNK).enumerate() {
            self.item(peer, &ItemClientMessage::Chunk { hash, offset: u32::try_from(index * CHUNK).unwrap(), data: data.to_vec() });
        }
    }

    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 5 {
            self.now += Duration::from_millis(5);
            self.elapsed += 5;
            for peer in &mut self.peers {
                if peer.signed && peer.closed.is_none() && self.elapsed % 250 == 0 {
                    peer.endpoint.send_reliable(&ClientMessage::Busy.encode());
                }
                for datagram in peer.endpoint.poll(self.now) {
                    self.server.receive(peer.addr, &datagram, self.now);
                }
            }
            self.server.update(self.now);
            for (to, datagram) in self.server.take_outgoing() {
                let Some(peer) = self.peers.iter_mut().find(|peer| peer.addr == to) else { continue };
                let Some((header, _)) = transport::read_header(&datagram) else { continue };
                match header.kind {
                    kind::DATA => {
                        if peer.endpoint.receive_datagram(&datagram, self.now).unwrap_or(false) {
                            while let Some(bytes) = peer.endpoint.take_reliable() {
                                if ce_items::is_item_message(&bytes) {
                                    peer.item_tagged += 1;
                                    peer.items.push(ItemServerMessage::decode(&bytes).expect("a valid item message"));
                                } else if let Ok(message) = ServerMessage::decode(&bytes) {
                                    if let ServerMessage::Welcome { user_id } = message {
                                        peer.user_id = Some(user_id);
                                    }
                                    peer.others.push(message);
                                }
                            }
                        }
                    }
                    kind::DISCONNECT => peer.closed = peer.closed.or(peer.endpoint.open_disconnect(&datagram)),
                    _ => {}
                }
            }
        }
    }

    fn items(&mut self, peer: usize) -> Vec<ItemServerMessage> {
        std::mem::take(&mut self.peers[peer].items)
    }

    /// The chunks of `items` as one item's bytes, or `None` if they do not make one whole item.
    fn reassemble(items: &[ItemServerMessage], hash: Hash) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut total = None;
        for message in items {
            if let ItemServerMessage::Chunk { hash: of, total: size, offset, data } = message
                && *of == hash
            {
                assert_eq!(*offset as usize, bytes.len(), "chunks in order");
                total = Some(*size as usize);
                bytes.extend_from_slice(data);
            }
        }
        (total == Some(bytes.len())).then_some(bytes)
    }
}

#[test]
fn a_connect_without_the_extension_gets_the_accept_it_always_did() {
    let mut world = World::new();
    let plain = world.connect(false);
    let peer = &world.peers[plain];
    let old = transport::accept_datagram(peer.nonce, peer.connection, &peer.server_key, &Build::DEVELOPMENT.accept_proof(peer.nonce, peer.connection, &peer.key, &peer.server_key));
    assert_eq!(peer.accept, old);
    assert_eq!(peer.grant, None);
    // Another magic, another version, a longer or shorter extension, or a feature no server has: none either.
    let mut wrong = Writer::new();
    wrong.raw(b"S3CX");
    wrong.u8(1);
    wrong.u32(1);
    let mut version = Writer::new();
    version.raw(b"S3CE");
    version.u8(2);
    version.u32(1);
    let mut longer = Writer::new();
    ce_items::write_extension(&mut longer, 1);
    longer.u8(0);
    let mut other_feature = Writer::new();
    ce_items::write_extension(&mut other_feature, 4);
    for extension in [wrong, version, longer, other_feature] {
        let index = world.connect_with(Some(extension.as_slice()));
        let peer = &world.peers[index];
        assert_eq!(peer.accept.len(), old.len(), "no grant");
        assert_eq!(peer.grant, None);
    }
}

#[test]
fn a_connect_with_the_extension_gets_the_grant_after_the_same_accept() {
    let mut world = World::new();
    let ce = world.connect(true);
    let peer = &world.peers[ce];
    let old = transport::accept_datagram(peer.nonce, peer.connection, &peer.server_key, &Build::DEVELOPMENT.accept_proof(peer.nonce, peer.connection, &peer.key, &peer.server_key));
    assert_eq!(peer.accept[..old.len()], old[..]);
    assert_eq!(peer.grant, Some(Grant::server(FEATURE_ITEMS)));
    assert_eq!(peer.accept.len(), old.len() + 21);
    // A repeated connect gets the cached accept again, grant included.
    let mut writer = Writer::new();
    ce_items::write_extension(&mut writer, FEATURE_ITEMS);
    let mut again = transport::connect_datagram(peer.nonce, &peer.key, &Build::DEVELOPMENT.connect_proof(peer.nonce, &peer.key));
    again.extend_from_slice(writer.as_slice());
    let (addr, accept) = (peer.addr, peer.accept.clone());
    world.server.receive(addr, &again, world.now);
    assert_eq!(world.server.take_outgoing(), vec![(addr, accept)]);
}

#[test]
fn a_server_with_the_cache_at_zero_grants_nothing() {
    let mut world = World::new();
    world.server.set_item_cache_mb(0);
    let ce = world.connect(true);
    let peer = &world.peers[ce];
    let old = transport::accept_datagram(peer.nonce, peer.connection, &peer.server_key, &Build::DEVELOPMENT.accept_proof(peer.nonce, peer.connection, &peer.key, &peer.server_key));
    assert_eq!(peer.accept, old);
    assert_eq!(peer.grant, None);
    // Without the grant its item messages do not decode.
    world.send(ce, &ClientMessage::Hello { nickname: "Ce".into(), game_version: "test".into(), hardware: machine("CE-PC-1") });
    world.run(100);
    world.peers[ce].signed = true;
    world.item(ce, &ItemClientMessage::Manifest(Vec::new()));
    world.run(100);
    assert_eq!(world.peers[ce].closed, Some(leave::LOST_CONNECTION));
}

#[test]
fn the_cache_option_is_read_from_the_command_line() {
    let arguments = |list: &[&str]| list.iter().map(|argument| (*argument).to_owned()).collect::<Vec<_>>();
    assert_eq!(server::parse_item_cache_mb(&arguments(&["1.2.3.4:5"])), Ok(256));
    assert_eq!(server::parse_item_cache_mb(&arguments(&["--item-cache-mb", "64"])), Ok(64));
    assert_eq!(server::parse_item_cache_mb(&arguments(&[":32082", "--item-cache-mb=0"])), Ok(0));
    assert!(server::parse_item_cache_mb(&arguments(&["--item-cache-mb"])).is_err());
    assert!(server::parse_item_cache_mb(&arguments(&["--item-cache-mb", "lots"])).is_err());
    assert!(server::parse_item_cache_mb(&arguments(&["--item-cache-mb", "-1"])).is_err());
}

#[test]
fn an_item_message_on_a_plain_connection_drops_it() {
    let mut world = World::new();
    let peers = world.game(&[false, false]);
    world.item(peers[1], &ItemClientMessage::Request { hash: [1; 32] });
    world.run(100);
    assert_eq!(world.peers[peers[1]].closed, Some(leave::LOST_CONNECTION), "as any message that does not decode");
    assert_eq!(world.peers[peers[0]].closed, None);
}

#[test]
fn an_item_message_on_the_unreliable_channel_drops_the_connection() {
    let mut world = World::new();
    let peers = world.game(&[true, true]);
    assert!(world.peers[peers[1]].endpoint.send_unreliable(ItemClientMessage::Request { hash: [1; 32] }.encode()));
    world.run(100);
    assert_eq!(world.peers[peers[1]].closed, Some(leave::KICKED_FOR_ITEMS));
}

#[test]
fn manifests_reach_the_members_that_have_the_extension_and_no_other() {
    let mut world = World::new();
    let peers = world.game(&[true, true, false]);
    let (owner, other, plain) = (peers[0], peers[1], peers[2]);
    let items = vec![reference(0xCE5C_0001, &item_bytes(1)), reference(0xCE5E_0002, &item_bytes(2))];
    world.item(owner, &ItemClientMessage::Manifest(items.clone()));
    world.run(100);
    let user_id = world.peers[owner].user_id.unwrap();
    assert_eq!(world.items(other), vec![ItemServerMessage::Manifest { user_id, items: items.clone() }]);
    assert!(world.items(owner).is_empty(), "not back to its sender");
    assert_eq!(world.peers[plain].item_tagged, 0);
    // One closer than the recipe spacing to the last is ignored; a later one replaces it.
    world.item(owner, &ItemClientMessage::Manifest(Vec::new()));
    world.run(100);
    assert_eq!(world.items(other), []);
    world.run(2_000);
    world.item(owner, &ItemClientMessage::Manifest(Vec::new()));
    world.run(100);
    assert_eq!(world.items(other), vec![ItemServerMessage::Manifest { user_id, items: Vec::new() }]);
    world.run(2_000);
    world.item(owner, &ItemClientMessage::Manifest(items.clone()));
    world.run(100);
    world.items(other);
    // A joiner with the extension gets the stored manifests; one without gets none.
    let late_ce = world.connect(true);
    let late_plain = world.connect(false);
    for late in [late_ce, late_plain] {
        world.send(late, &ClientMessage::Hello { nickname: format!("Late{late}"), game_version: "test".into(), hardware: machine(&format!("LATE-PC-{late}")) });
        world.run(100);
        world.peers[late].signed = true;
        world.send(late, &play(PlayNowMode::Custom, false, None));
        world.run(200);
    }
    assert_eq!(world.items(late_ce), vec![ItemServerMessage::Manifest { user_id, items }]);
    assert_eq!(world.peers[late_plain].item_tagged, 0);
    assert_eq!(world.peers[plain].item_tagged, 0);
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

/// A game from before big items leaves the server at a manifest with one, so it hears of the
/// others only: when the manifest comes and when it joins later.
#[test]
fn a_big_item_is_announced_to_the_games_that_take_it() {
    let mut world = World::new();
    let (owner, old) = (world.connect_asking(FEATURE_ITEMS | FEATURE_BIG_ITEMS), world.connect(true));
    let (new, late_old) = (world.connect_asking(FEATURE_ITEMS | FEATURE_BIG_ITEMS), world.connect(true));
    assert_eq!(world.peers[owner].grant, Some(Grant::server(FEATURE_ITEMS | FEATURE_BIG_ITEMS)));
    assert_eq!(world.peers[old].grant, Some(Grant::server(FEATURE_ITEMS)));
    let join = |world: &mut World, peer: usize| {
        world.send(peer, &ClientMessage::Hello { nickname: format!("Peer{peer}"), game_version: "test".into(), hardware: machine(&format!("PEER-PC-{peer}")) });
        world.run(100);
        world.peers[peer].signed = true;
        world.send(peer, &play(PlayNowMode::Custom, peer == owner, None));
        world.run(200);
    };
    for peer in [owner, old, new] {
        join(&mut world, peer);
    }
    let small = reference(1, &item_bytes(1));
    let big = ItemRef { size: 9 << 20, ..reference(2, &item_bytes(2)) };
    world.item(owner, &ItemClientMessage::Manifest(vec![big, small]));
    world.run(100);
    join(&mut world, late_old);
    let user_id = world.peers[owner].user_id.unwrap();
    assert_eq!(world.items(new), vec![ItemServerMessage::Manifest { user_id, items: vec![big, small] }]);
    for peer in [old, late_old] {
        assert_eq!(world.items(peer), vec![ItemServerMessage::Manifest { user_id, items: vec![small] }]);
    }
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

/// A custom items shadowban takes its player's custom items from the others at once: an empty
/// manifest and the skater again, a later joiner hears of none and a request finds none. What the
/// player puts on next stays home too, nothing tells it, and a lift shows what it wears by then.
#[test]
fn a_custom_items_shadowban_takes_the_players_items_from_the_others_until_it_is_lifted() {
    let mut world = World::new();
    let peers = world.game(&[true, true, false]);
    let (troll, other, plain) = (peers[0], peers[1], peers[2]);
    let address = world.peers[troll].addr.ip();
    let user_id = world.peers[troll].user_id.unwrap();
    let (first, second) = (item_bytes(1), item_bytes(2));
    let manifest = |bytes: &[u8]| vec![reference(0xCE5C_0001, bytes)];
    let ban = || banning(BanKind::Items, address, "Troll");
    let ask = |world: &mut World, action: Action| {
        let (reply, answer) = std::sync::mpsc::channel();
        world.server.moderate(Request::Act(action, reply), world.now);
        world.run(100);
        answer.recv().expect("an outcome").text
    };
    let recipes = |world: &mut World, peer: usize| -> Vec<Vec<u8>> {
        let others = std::mem::take(&mut world.peers[peer].others);
        others.into_iter().filter_map(|message| if let ServerMessage::Recipe { data, .. } = message { Some(data) } else { None }).collect()
    };
    world.send(troll, &ClientMessage::Recipe(vec![7; 20]));
    world.item(troll, &ItemClientMessage::Manifest(manifest(&first)));
    world.run(100);
    assert_eq!(world.items(other), vec![ItemServerMessage::Manifest { user_id, items: manifest(&first) }]);
    assert_eq!(recipes(&mut world, other), [vec![7; 20]]);
    recipes(&mut world, plain);

    assert_eq!(ask(&mut world, ban()), "Troll is custom-items-shadowbanned.");
    assert_eq!(world.items(other), vec![ItemServerMessage::Manifest { user_id, items: Vec::new() }]);
    assert_eq!(recipes(&mut world, other), [vec![7; 20]], "the skater again, for games to build without the items");
    assert_eq!((world.peers[plain].item_tagged, recipes(&mut world, plain).len()), (0, 0), "a Skate 2 game never showed any");
    world.item(other, &ItemClientMessage::Request { hash: sha(&first) });
    world.run(100);
    assert_eq!(world.items(other), vec![ItemServerMessage::Unavailable { hash: sha(&first) }]);
    world.run(2_000);
    world.item(troll, &ItemClientMessage::Manifest(manifest(&second)));
    world.run(100);
    assert_eq!(world.items(other), vec![ItemServerMessage::Manifest { user_id, items: Vec::new() }]);
    let late = world.connect(true);
    world.send(late, &ClientMessage::Hello { nickname: "Late".into(), game_version: "test".into(), hardware: machine("LATE-PC") });
    world.run(100);
    world.peers[late].signed = true;
    world.send(late, &play(PlayNowMode::Custom, false, None));
    world.run(200);
    assert_eq!(world.items(late), vec![ItemServerMessage::Manifest { user_id, items: Vec::new() }]);
    assert!(world.items(troll).is_empty() && recipes(&mut world, troll).is_empty(), "nothing tells the player");
    assert_eq!(ask(&mut world, ban()), "Troll was custom-items-shadowbanned already.");
    assert!(world.items(other).is_empty(), "nothing changed, nothing sent");

    let lift = Action::Lift(vec![BanId::Address(BanKind::Items, address)]);
    assert_eq!(ask(&mut world, lift), "The custom items shadowban on Troll is lifted.");
    for peer in [other, late] {
        assert_eq!(world.items(peer), vec![ItemServerMessage::Manifest { user_id, items: manifest(&second) }]);
    }
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

/// One written into its file by hand applies within a second, and goes with the file.
#[test]
fn a_custom_items_shadowban_written_by_hand_applies_within_a_second() {
    let path = std::env::temp_dir().join(format!("skate2-net-custom-items-shadowbans-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut world = World::new();
    world.server.set_item_shadowbans(BanList::from_file(path.clone()));
    let peers = world.game(&[true, true]);
    let user_id = world.peers[peers[0]].user_id.unwrap();
    let items = vec![reference(0xCE5C_0001, &item_bytes(1))];
    world.item(peers[0], &ItemClientMessage::Manifest(items.clone()));
    world.run(100);
    world.items(peers[1]);
    let address: IpAddr = world.peers[peers[0]].addr.ip();
    std::fs::write(&path, format!("{{\"{address}\": \"Troll\"}}")).unwrap();
    world.run(1_100);
    assert_eq!(world.items(peers[1]), vec![ItemServerMessage::Manifest { user_id, items: Vec::new() }]);
    std::fs::remove_file(&path).unwrap();
    world.run(1_100);
    assert_eq!(world.items(peers[1]), vec![ItemServerMessage::Manifest { user_id, items }]);
}

#[test]
fn an_item_is_uploaded_once_checked_and_sent_in_chunks_to_whoever_asks() {
    let mut world = World::new();
    let peers = world.game(&[true, true, true]);
    let (owner, first, second) = (peers[0], peers[1], peers[2]);
    let bytes = big_item(1);
    assert!(bytes.len() > 2 * CHUNK);
    let item = reference(0xCE5C_0001, &bytes);
    world.item(owner, &ItemClientMessage::Manifest(vec![item]));
    world.run(100);
    world.item(first, &ItemClientMessage::Request { hash: item.hash });
    world.run(100);
    assert_eq!(world.items(owner), vec![ItemServerMessage::Upload { hash: item.hash }]);
    assert_eq!(world.server.uploads_in_progress(), 1);
    world.upload(owner, &bytes);
    world.run(500);
    assert_eq!(world.server.uploads_in_progress(), 0);
    let received = world.items(first);
    assert_eq!(World::reassemble(&received, item.hash), Some(bytes.clone()));
    assert!(received.iter().all(|message| matches!(message, ItemServerMessage::Chunk { .. } | ItemServerMessage::Manifest { .. })));
    assert_eq!(world.server.cached_item_bytes(), bytes.len());
    // The next one is served from the cache: the owner is not asked again.
    world.item(second, &ItemClientMessage::Request { hash: item.hash });
    world.run(500);
    assert_eq!(world.items(owner), []);
    assert_eq!(World::reassemble(&world.items(second), item.hash), Some(bytes));
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

#[test]
fn bytes_that_are_not_the_announced_item_end_the_request_and_silence_the_owner() {
    for bad in ["hash", "structure"] {
        let mut world = World::new();
        let peers = world.game(&[true, true, true]);
        let (owner, first, second) = (peers[0], peers[1], peers[2]);
        let good = item_bytes(1);
        let sent = if bad == "hash" { item_bytes(2) } else { vec![7; 300] };
        let announced = if bad == "hash" { ItemRef { size: u32::try_from(sent.len()).unwrap(), ..reference(1, &good) } } else { reference(1, &sent) };
        world.item(owner, &ItemClientMessage::Manifest(vec![announced]));
        world.run(100);
        for waiter in [first, second] {
            world.item(waiter, &ItemClientMessage::Request { hash: announced.hash });
        }
        world.run(100);
        world.items(first);
        world.items(second);
        let hash = announced.hash;
        world.item(owner, &ItemClientMessage::Chunk { hash, offset: 0, data: sent });
        world.run(200);
        assert_eq!(world.items(first), vec![ItemServerMessage::Unavailable { hash }], "{bad}");
        assert_eq!(world.items(second), vec![ItemServerMessage::Unavailable { hash }], "{bad}");
        assert_eq!(world.server.cached_item_bytes(), 0);
        // Its later manifests are ignored: no one hears of them, and it is not asked again.
        world.run(2_000);
        world.item(owner, &ItemClientMessage::Manifest(vec![reference(2, &item_bytes(3))]));
        world.run(100);
        assert!(world.items(first).is_empty(), "{bad}");
        assert!(world.peers[owner].closed.is_none());
    }
}

#[test]
fn a_chunk_out_of_order_or_past_the_size_of_an_upload_in_progress_drops_the_owner() {
    for case in ["offset", "past the size"] {
        let mut world = World::new();
        let peers = world.game(&[true, true]);
        let bytes = item_bytes(1);
        let item = reference(1, &bytes);
        world.item(peers[0], &ItemClientMessage::Manifest(vec![item]));
        world.run(100);
        world.item(peers[1], &ItemClientMessage::Request { hash: item.hash });
        world.run(100);
        let chunk = if case == "offset" {
            ItemClientMessage::Chunk { hash: item.hash, offset: 100, data: bytes[..100].to_vec() }
        } else {
            ItemClientMessage::Chunk { hash: item.hash, offset: 0, data: vec![0; bytes.len() + 1] }
        };
        world.item(peers[0], &chunk);
        world.run(100);
        assert_eq!(world.peers[peers[0]].closed, Some(leave::KICKED_FOR_ITEMS), "{case}");
        assert_eq!(world.items(peers[1]).last(), Some(&ItemServerMessage::Unavailable { hash: item.hash }), "{case}");
        assert_eq!(world.server.uploads_in_progress(), 0);
    }
}

#[test]
fn a_chunk_of_no_upload_in_progress_is_ignored() {
    let mut world = World::new();
    let peers = world.game(&[true, true]);
    let bytes = item_bytes(1);
    let item = reference(1, &bytes);
    // Never asked.
    world.item(peers[0], &ItemClientMessage::Chunk { hash: item.hash, offset: 0, data: bytes.clone() });
    world.run(100);
    assert_eq!(world.peers[peers[0]].closed, None);
    // An upload that timed out meanwhile: the owner cannot know while its chunks are in flight.
    world.item(peers[0], &ItemClientMessage::Manifest(vec![item]));
    world.run(100);
    world.items(peers[1]);
    world.item(peers[1], &ItemClientMessage::Request { hash: item.hash });
    world.run(100);
    assert_eq!(world.items(peers[0]), vec![ItemServerMessage::Upload { hash: item.hash }]);
    world.run(19_000);
    assert!(world.items(peers[1]).is_empty(), "no chunk for 19 s: still waiting");
    world.run(2_000);
    assert_eq!(world.items(peers[1]), vec![ItemServerMessage::Unavailable { hash: item.hash }]);
    assert_eq!(world.server.uploads_in_progress(), 0);
    world.upload(peers[0], &bytes);
    world.run(100);
    assert_eq!(world.peers[peers[0]].closed, None, "a chunk of an upload the server ended is ignored");
    assert_eq!(world.server.cached_item_bytes(), 0);
    assert_eq!(world.items(peers[1]), []);
}

#[test]
fn a_request_for_an_item_no_other_member_of_the_game_announced_is_unavailable() {
    let mut world = World::new();
    let game = world.game(&[true, true]);
    let elsewhere = world.game(&[true, true]);
    let bytes = item_bytes(1);
    let item = reference(1, &bytes);
    let own = reference(2, &item_bytes(2));
    world.item(elsewhere[0], &ItemClientMessage::Manifest(vec![item]));
    world.item(game[1], &ItemClientMessage::Manifest(vec![own]));
    world.run(100);
    world.items(game[1]);
    // Announced in another game only, by the requester itself only, or by no one: unavailable.
    for hash in [item.hash, own.hash, [9; 32]] {
        world.item(game[1], &ItemClientMessage::Request { hash });
    }
    world.run(100);
    let unavailable = |hash| ItemServerMessage::Unavailable { hash };
    assert_eq!(world.items(game[1]), vec![unavailable(item.hash), unavailable(own.hash), unavailable([9; 32])]);
    // A cached item is no file host either.
    world.server.preload_item(bytes);
    world.item(game[1], &ItemClientMessage::Request { hash: item.hash });
    world.run(100);
    assert_eq!(world.items(game[1]), vec![unavailable(item.hash)]);
    assert_eq!(world.server.uploads_in_progress(), 0);
}

#[test]
fn a_connection_may_have_only_so_many_requests_pending() {
    let mut world = World::new();
    let peers = world.game(&[true, true, true]);
    let all: Vec<Vec<u8>> = (0..40).map(item_bytes).collect();
    for bytes in &all {
        world.server.preload_item(bytes.clone());
    }
    let refs: Vec<ItemRef> = all.iter().enumerate().map(|(index, bytes)| reference(index as u64 + 1, bytes)).collect();
    world.item(peers[0], &ItemClientMessage::Manifest(refs[..24].to_vec()));
    world.item(peers[1], &ItemClientMessage::Manifest(refs[24..].to_vec()));
    world.run(100);
    world.items(peers[2]);
    for item in &refs[..=MAX_PENDING_REQUESTS] {
        world.item(peers[2], &ItemClientMessage::Request { hash: item.hash });
    }
    world.run(500);
    let received = world.items(peers[2]);
    let unavailable: Vec<&ItemServerMessage> = received.iter().filter(|message| matches!(message, ItemServerMessage::Unavailable { .. })).collect();
    assert_eq!(unavailable.len(), 1, "the request past the cap, and only it");
    let whole = refs[..MAX_PENDING_REQUESTS].iter().filter(|item| World::reassemble(&received, item.hash).is_some()).count();
    assert_eq!(whole, MAX_PENDING_REQUESTS);
}

#[test]
fn an_owner_leaving_mid_upload_ends_the_request() {
    let mut world = World::new();
    let peers = world.game(&[true, true]);
    let bytes = big_item(1);
    let item = reference(1, &bytes);
    world.item(peers[0], &ItemClientMessage::Manifest(vec![item]));
    world.run(100);
    world.items(peers[1]);
    world.item(peers[1], &ItemClientMessage::Request { hash: item.hash });
    world.run(100);
    world.item(peers[0], &ItemClientMessage::Chunk { hash: item.hash, offset: 0, data: bytes[..CHUNK].to_vec() });
    world.run(100);
    assert_eq!(world.server.uploads_in_progress(), 1);
    world.send(peers[0], &ClientMessage::LeaveGame);
    world.run(100);
    assert_eq!(world.items(peers[1]), vec![ItemServerMessage::Unavailable { hash: item.hash }]);
    assert_eq!(world.server.uploads_in_progress(), 0);
    assert_eq!(world.peers[peers[0]].closed, None, "it only left the game");
}

#[test]
fn the_cache_drops_the_least_recently_used_beyond_its_size() {
    let mut world = World::new();
    let peers = world.game(&[true, true]);
    let all: Vec<Vec<u8>> = (0..3).map(item_bytes).collect();
    let size = all[0].len();
    assert!(all.iter().all(|bytes| bytes.len() == size));
    world.server.set_item_cache_bytes(size * 2 + size / 2);
    let refs: Vec<ItemRef> = all.iter().enumerate().map(|(index, bytes)| reference(index as u64 + 1, bytes)).collect();
    world.item(peers[0], &ItemClientMessage::Manifest(refs.clone()));
    world.run(100);
    world.items(peers[1]);
    world.server.preload_item(all[0].clone());
    world.server.preload_item(all[1].clone());
    // Serving the first makes it the most recently used.
    world.item(peers[1], &ItemClientMessage::Request { hash: refs[0].hash });
    world.run(200);
    assert_eq!(World::reassemble(&world.items(peers[1]), refs[0].hash), Some(all[0].clone()));
    world.server.preload_item(all[2].clone());
    assert_eq!(world.server.cached_item_bytes(), size * 2);
    // The second was dropped: its owner is asked again. The first and third come from the cache.
    for item in &refs {
        world.item(peers[1], &ItemClientMessage::Request { hash: item.hash });
    }
    world.run(300);
    assert_eq!(world.items(peers[0]), vec![ItemServerMessage::Upload { hash: refs[1].hash }]);
    let received = world.items(peers[1]);
    assert_eq!(World::reassemble(&received, refs[0].hash), Some(all[0].clone()));
    assert_eq!(World::reassemble(&received, refs[2].hash), Some(all[2].clone()));
    assert_eq!(World::reassemble(&received, refs[1].hash), None);
}

#[test]
fn an_address_is_sent_so_many_item_bytes_in_its_hour() {
    let mut world = World::new();
    let peers = world.game(&[true, true]);
    let all: Vec<Vec<u8>> = (1..=3).map(item_bytes).collect();
    let size = all[0].len() as u64;
    assert!(all.iter().all(|bytes| bytes.len() as u64 == size));
    world.server.set_item_allowance((size * 2, Duration::from_secs(2)), (size * 100, Duration::from_secs(60)));
    let refs: Vec<ItemRef> = all.iter().enumerate().map(|(index, bytes)| reference(index as u64 + 1, bytes)).collect();
    for bytes in &all {
        world.server.preload_item(bytes.clone());
    }
    world.item(peers[0], &ItemClientMessage::Manifest(refs.clone()));
    world.run(100);
    world.items(peers[1]);
    for item in &refs {
        world.item(peers[1], &ItemClientMessage::Request { hash: item.hash });
    }
    world.run(300);
    let received = world.items(peers[1]);
    assert_eq!(World::reassemble(&received, refs[0].hash), Some(all[0].clone()));
    assert_eq!(World::reassemble(&received, refs[1].hash), Some(all[1].clone()));
    assert!(received.contains(&ItemServerMessage::Unavailable { hash: refs[2].hash }), "past the address's bytes");
    assert_eq!(World::reassemble(&received, refs[2].hash), None, "nothing of it is sent");
    world.run(2_000);
    world.item(peers[1], &ItemClientMessage::Request { hash: refs[2].hash });
    world.run(300);
    assert_eq!(World::reassemble(&world.items(peers[1]), refs[2].hash), Some(all[2].clone()), "the next window");
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

#[test]
fn the_server_sends_so_many_item_bytes_in_its_day_to_every_address_together() {
    let mut world = World::new();
    let peers = world.game(&[true, true, true]);
    let bytes = item_bytes(1);
    let size = bytes.len() as u64;
    world.server.set_item_allowance((size * 100, Duration::from_secs(60)), (size, Duration::from_secs(2)));
    let item = reference(1, &bytes);
    world.server.preload_item(bytes.clone());
    world.item(peers[0], &ItemClientMessage::Manifest(vec![item]));
    world.run(100);
    for peer in [peers[1], peers[2]] {
        world.items(peer);
        world.item(peer, &ItemClientMessage::Request { hash: item.hash });
    }
    world.run(300);
    assert_eq!(World::reassemble(&world.items(peers[1]), item.hash), Some(bytes.clone()));
    assert_eq!(world.items(peers[2]), vec![ItemServerMessage::Unavailable { hash: item.hash }], "another address, the server's bytes spent");
    world.run(2_000);
    world.item(peers[2], &ItemClientMessage::Request { hash: item.hash });
    world.run(300);
    assert_eq!(World::reassemble(&world.items(peers[2]), item.hash), Some(bytes), "the next window");
    assert!(world.peers.iter().all(|peer| peer.closed.is_none()));
}

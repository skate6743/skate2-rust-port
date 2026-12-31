//! The server's part of the custom items extension (PC port addition; `docs/online/ce-items.md`):
//! the manifests of the members that have it, the item cache, the uploads in progress and the
//! paced sending of items to the members that asked, within the item bytes the connections of one
//! address may be sent in an hour and the server may send in a day. A connection that was not
//! granted the extension has no state here and is never sent an item message.

use super::{Bucket, MESSAGE_RATE, Member, Rate, RECIPE_SPACING, ServerCore};
use crate::ce_items::{
    CHUNK, Hash, ItemClientMessage, ItemRef, ItemServerMessage, MAX_PENDING_REQUESTS, MAX_UPLOAD_BYTES, MAX_UPLOADS, check_item, small_items,
};
use crate::protocol::{ServerMessage, leave};
use crate::records::Event;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The default size of the item cache, in MiB; 0 turns the extension off.
pub const DEFAULT_ITEM_CACHE_MB: u64 = 256;
/// The item requests a connection may make: past this they are answered `ItemUnavailable`.
const REQUEST_RATE: Rate = Rate { per_second: 16.0, burst: 64.0 };
/// The uploaded bytes a connection may send; past this it is dropped as a flood.
const UPLOAD_RATE: Rate = Rate { per_second: 2_097_152.0, burst: 8_388_608.0 };
/// The item bytes the server sends a connection.
const SEND_RATE: Rate = Rate { per_second: 2_097_152.0, burst: 2_097_152.0 };
/// Item chunks are sent only while fewer reliable fragments than this wait for their ack, so the
/// game's own messages never queue behind much item data.
const SEND_WINDOW: usize = 128;
/// An upload with no chunk for this long ends without the item.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(20);
/// The uploads one member may owe at once.
const MAX_UPLOADS_PER_OWNER: usize = 4;
/// The item bytes the connections of one address may be sent in an hour.
const ADDRESS_BYTES: u64 = 512 * 1024 * 1024;
const ADDRESS_WINDOW: Duration = Duration::from_secs(60 * 60);
/// The item bytes the server may send in a day, every connection's together: the most the
/// extension adds to the host's transfer.
const SERVER_BYTES: u64 = 40 * 1024 * 1024 * 1024;
const SERVER_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);
/// The addresses counted at once; past it the addresses whose hour ended are forgotten, then
/// every address.
const ADDRESSES: usize = 4096;

/// What a connection granted the extension keeps.
#[derive(Debug)]
pub(super) struct ItemConnection {
    requests: Bucket,
    uploaded: Bucket,
    sent: Bucket,
    /// The items being sent to it, in order of request.
    queue: VecDeque<SendJob>,
    /// It uploaded bytes that were not its announced item: its manifests are ignored and no
    /// one is asked to upload to it again.
    sent_bad: bool,
    /// It was granted [`FEATURE_BIG_ITEMS`](crate::ce_items::FEATURE_BIG_ITEMS).
    big: bool,
}

impl ItemConnection {
    pub(super) fn new(big: bool, now: Instant) -> Self {
        Self {
            requests: Bucket::full(REQUEST_RATE, now),
            uploaded: Bucket::full(UPLOAD_RATE, now),
            sent: Bucket::full(SEND_RATE, now),
            queue: VecDeque::new(),
            sent_bad: false,
            big,
        }
    }
}

#[derive(Debug)]
struct SendJob {
    hash: Hash,
    data: Arc<Vec<u8>>,
    offset: usize,
}

#[derive(Debug)]
struct CacheEntry {
    data: Arc<Vec<u8>>,
    /// When it was last cached or requested, on the store's own clock.
    used: u64,
}

/// An item being uploaded by a member the server asked for it.
#[derive(Debug)]
struct Upload {
    owner: u32,
    /// The size the owner's manifest gave.
    size: u32,
    data: Vec<u8>,
    last: Instant,
    /// The connections waiting for the item.
    waiters: Vec<u32>,
}

/// Item bytes sent in a window of time, which starts with the first item sent after the last
/// window ended.
#[derive(Debug)]
struct Window {
    start: Instant,
    sent: u64,
}

impl Window {
    const fn new(now: Instant) -> Self {
        Self { start: now, sent: 0 }
    }

    fn ended(&self, length: Duration, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= length
    }

    /// The bytes of `limit` left, in a new window once this one ended.
    fn left(&mut self, limit: u64, length: Duration, now: Instant) -> u64 {
        if self.ended(length, now) {
            *self = Self::new(now);
        }
        limit.saturating_sub(self.sent)
    }
}

/// Which limit kept an item from being sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spent {
    /// The connections of the address were sent their hour's item bytes.
    Address,
    /// The server sent its day's item bytes; `first` for the day's first item refused.
    Server { first: bool },
}

/// The cache, the uploads in progress and the item bytes sent.
#[derive(Debug)]
pub(super) struct ItemStore {
    /// The cache's most bytes; 0 means the extension is off.
    cap: usize,
    cache: HashMap<Hash, CacheEntry>,
    cached_bytes: usize,
    clock: u64,
    uploads: HashMap<Hash, Upload>,
    /// What the connections of one address may be sent in a window, and the windows.
    address_bytes: u64,
    address_window: Duration,
    addresses: HashMap<IpAddr, Window>,
    /// What the server may send in a window, and the window, from the first item sent.
    server_bytes: u64,
    server_window: Duration,
    server: Option<Window>,
    /// The server's window ran out and the log said so.
    server_spent: bool,
}

impl ItemStore {
    pub(super) fn new(cache_mb: u64) -> Self {
        let mut store = Self {
            cap: 0,
            cache: HashMap::new(),
            cached_bytes: 0,
            clock: 0,
            uploads: HashMap::new(),
            address_bytes: ADDRESS_BYTES,
            address_window: ADDRESS_WINDOW,
            addresses: HashMap::new(),
            server_bytes: SERVER_BYTES,
            server_window: SERVER_WINDOW,
            server: None,
            server_spent: false,
        };
        store.set_cap(usize::try_from(cache_mb.saturating_mul(1024 * 1024)).unwrap_or(usize::MAX));
        store
    }

    pub(super) const fn enabled(&self) -> bool {
        self.cap > 0
    }

    fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
        self.evict(None);
    }

    /// Drops the least recently used items until the cache fits, but never `keep`.
    fn evict(&mut self, keep: Option<Hash>) {
        while self.cached_bytes > self.cap {
            let Some(oldest) = self.cache.iter().filter(|(hash, _)| Some(**hash) != keep).min_by_key(|(_, entry)| entry.used).map(|(hash, _)| *hash)
            else {
                break;
            };
            if let Some(entry) = self.cache.remove(&oldest) {
                self.cached_bytes -= entry.data.len();
            }
        }
    }

    fn insert(&mut self, hash: Hash, data: Arc<Vec<u8>>) {
        if data.len() > self.cap {
            return;
        }
        self.clock += 1;
        self.cached_bytes += data.len();
        if let Some(old) = self.cache.insert(hash, CacheEntry { data, used: self.clock }) {
            self.cached_bytes -= old.data.len();
        }
        self.evict(Some(hash));
    }

    /// A cached item, taken as used now.
    fn take(&mut self, hash: &Hash) -> Option<Arc<Vec<u8>>> {
        self.clock += 1;
        let entry = self.cache.get_mut(hash)?;
        entry.used = self.clock;
        Some(Arc::clone(&entry.data))
    }

    /// The bytes of the items in the cache.
    #[cfg(test)]
    pub(super) const fn cached_bytes(&self) -> usize {
        self.cached_bytes
    }

    /// Counts `bytes` of an item sent to `address` when both the address's window and the
    /// server's have them left; otherwise counts nothing and says which limit kept it.
    fn allow(&mut self, address: IpAddr, bytes: u64, now: Instant) -> Result<(), Spent> {
        let (server_bytes, server_window) = (self.server_bytes, self.server_window);
        let server = self.server.get_or_insert_with(|| Window::new(now));
        if server.ended(server_window, now) {
            self.server_spent = false;
        }
        if server.left(server_bytes, server_window, now) < bytes {
            let first = !std::mem::replace(&mut self.server_spent, true);
            return Err(Spent::Server { first });
        }
        if !self.addresses.contains_key(&address) && self.addresses.len() >= ADDRESSES {
            let length = self.address_window;
            self.addresses.retain(|_, window| !window.ended(length, now));
            if self.addresses.len() >= ADDRESSES {
                self.addresses.clear();
            }
        }
        let window = self.addresses.entry(address).or_insert_with(|| Window::new(now));
        if window.left(self.address_bytes, self.address_window, now) < bytes {
            return Err(Spent::Address);
        }
        window.sent += bytes;
        server.sent += bytes;
        Ok(())
    }
}

fn hash_prefix(hash: &Hash) -> String {
    use std::fmt::Write as _;
    hash[..4].iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A length in bytes as a bucket's token count.
pub(super) fn tokens(length: usize) -> f32 {
    f32::from(u16::try_from(length).unwrap_or(u16::MAX))
}

impl ServerCore {
    /// The size of the custom items cache in MiB (PC port addition); 0 turns the extension off:
    /// no connect is granted it from then on.
    pub fn set_item_cache_mb(&mut self, mb: u64) {
        self.items.set_cap(usize::try_from(mb.saturating_mul(1024 * 1024)).unwrap_or(usize::MAX));
    }

    /// Sets the cache size in bytes (the tests' small caches).
    #[cfg(test)]
    pub(crate) fn set_item_cache_bytes(&mut self, bytes: usize) {
        self.items.set_cap(bytes);
    }

    /// Sets the item bytes an address may be sent in its window and the server may send in its
    /// own (the tests' small limits and short windows).
    #[cfg(test)]
    pub(crate) fn set_item_allowance(&mut self, address: (u64, Duration), server: (u64, Duration)) {
        (self.items.address_bytes, self.items.address_window) = address;
        (self.items.server_bytes, self.items.server_window) = server;
    }

    /// Whether the server grants the extension.
    pub(super) const fn items_enabled(&self) -> bool {
        self.items.enabled()
    }

    fn send_item(&mut self, id: u32, message: &ItemServerMessage) {
        if let Some(connection) = self.connections.get_mut(&id) {
            let small = match message {
                ItemServerMessage::Manifest { user_id, items } if connection.items.as_ref().is_some_and(|connection| !connection.big) => {
                    Some(ItemServerMessage::Manifest { user_id: *user_id, items: small_items(items) })
                }
                _ => None,
            };
            connection.endpoint.send_reliable(&small.as_ref().unwrap_or(message).encode());
        }
    }

    fn item_capable(&self, id: u32) -> bool {
        self.connections.get(&id).is_some_and(|connection| connection.items.is_some())
    }

    /// An item message from a connection granted the extension.
    pub(super) fn item_message(&mut self, id: u32, bytes: &[u8], reliable: bool, now: Instant) {
        if !reliable {
            (self.log)(&format!("connection {id} sent an item message on the unreliable channel: dropped"));
            self.drop_connection(id, leave::KICKED_FOR_ITEMS, now);
            return;
        }
        let message = match ItemClientMessage::decode(bytes) {
            Ok(message) => message,
            Err(error) => {
                (self.log)(&format!("connection {id} sent an item message that does not decode ({error}): dropped"));
                self.drop_connection(id, leave::LOST_CONNECTION, now);
                return;
            }
        };
        // They count with the game's own reliable messages.
        if self.connections.get_mut(&id).is_some_and(|connection| !connection.messages.take(MESSAGE_RATE, now)) {
            (self.log)(&format!("connection {id} sent reliable messages faster than the game does: dropped"));
            self.drop_connection(id, leave::KICKED_FOR_FLOOD, now);
            return;
        }
        let Some(user_id) = self.user_id(id) else {
            (self.log)(&format!("connection {id} sent something before signing in: dropped"));
            self.drop_connection(id, leave::KICKED_BEFORE_SIGN_IN, now);
            return;
        };
        match message {
            ItemClientMessage::Manifest(items) => self.item_manifest(id, user_id, items, now),
            ItemClientMessage::Request { hash } => self.item_request(id, user_id, hash, now),
            ItemClientMessage::Chunk { hash, offset, data } => self.item_chunk(id, hash, offset, &data, now),
        }
    }

    /// The custom-items-shadowbanned addresses.
    pub(super) fn item_shadowbanned(&self) -> Vec<IpAddr> {
        self.item_shadowbans.iter().map(|(address, _)| address).collect()
    }

    /// The items the others are told a member wears: its last manifest, or an empty one from a
    /// custom-items-shadowbanned address, on which a game draws the player without any.
    fn shown_items(&self, member: &Member) -> Option<Vec<ItemRef>> {
        let items = member.items.as_ref()?;
        let shadowbanned = self.address(member.connection).is_some_and(|address| self.item_shadowbans.contains(address));
        Some(if shadowbanned { Vec::new() } else { items.clone() })
    }

    /// The custom items shadowbans were `before`: the others that have the extension hear what
    /// each member whose address went in or out wears now, then get its skater again, which their
    /// games build anew without its items, or with them.
    pub(super) fn item_shadowbans_changed(&mut self, before: &[IpAddr]) {
        let mut due = Vec::new();
        for game in self.games.values() {
            for member in &game.members {
                let changed = self.address(member.connection).is_some_and(|address| before.contains(&address) != self.item_shadowbans.contains(address));
                let Some(items) = self.shown_items(member).filter(|_| changed) else { continue };
                for other in game.members.iter().filter(|other| other.user_id != member.user_id && self.item_capable(other.connection)) {
                    due.push((other.connection, member.user_id, items.clone(), member.recipe.clone()));
                }
            }
        }
        for (id, user_id, items, recipe) in due {
            self.send_item(id, &ItemServerMessage::Manifest { user_id, items });
            if let Some(recipe) = recipe {
                self.send(id, &ServerMessage::Recipe { user_id, data: recipe.to_vec() });
            }
        }
    }

    /// A member's announced items replace its last and reach the game's other members that have
    /// the extension; a member sending them closer than [`RECIPE_SPACING`], or one that sent bad
    /// item bytes, is ignored.
    fn item_manifest(&mut self, id: u32, user_id: u64, items: Vec<ItemRef>, now: Instant) {
        let Some(game_id) = self.game_of(id) else { return };
        if self.connections.get(&id).and_then(|connection| connection.items.as_ref()).is_none_or(|items| items.sent_bad) {
            return;
        }
        let Some(game) = self.games.get_mut(&game_id) else { return };
        let Some(member) = game.member_mut(user_id) else { return };
        if member.items_at.is_some_and(|at| now.saturating_duration_since(at) < RECIPE_SPACING) {
            return;
        }
        member.items = Some(items);
        member.items_at = Some(now);
        let others: Vec<u32> = game.members.iter().filter(|member| member.user_id != user_id).map(|member| member.connection).collect();
        let shown = self.games.get(&game_id).and_then(|game| game.members.iter().find(|member| member.user_id == user_id)).and_then(|member| self.shown_items(member));
        let Some(items) = shown else { return };
        let targets: Vec<u32> = others.into_iter().filter(|&target| self.item_capable(target)).collect();
        let message = ItemServerMessage::Manifest { user_id, items };
        for target in targets {
            self.send_item(target, &message);
        }
    }

    fn item_request(&mut self, id: u32, user_id: u64, hash: Hash, now: Instant) {
        let allowed = self
            .connections
            .get_mut(&id)
            .and_then(|connection| connection.items.as_mut())
            .is_some_and(|items| items.requests.take(REQUEST_RATE, now));
        // The members of the requester's game that announced the item, with its size.
        let listed: Vec<(u32, u32)> = self
            .game_of(id)
            .and_then(|game| self.games.get(&game))
            .map(|game| {
                game.members
                    .iter()
                    .filter(|member| member.user_id != user_id)
                    .filter_map(|member| Some((member.connection, self.shown_items(member)?.iter().find(|item| item.hash == hash)?.size)))
                    .collect()
            })
            .unwrap_or_default();
        if !allowed || listed.is_empty() {
            self.send_item(id, &ItemServerMessage::Unavailable { hash });
            return;
        }
        let Some(items) = self.connections.get(&id).and_then(|connection| connection.items.as_ref()) else { return };
        let waiting = |upload: &Upload| upload.waiters.contains(&id);
        // The same request again changes nothing.
        if items.queue.iter().any(|job| job.hash == hash) || self.items.uploads.get(&hash).is_some_and(waiting) {
            return;
        }
        if items.queue.len() + self.items.uploads.values().filter(|upload| waiting(upload)).count() >= MAX_PENDING_REQUESTS {
            self.send_item(id, &ItemServerMessage::Unavailable { hash });
            return;
        }
        if let Some(data) = self.items.take(&hash) {
            self.queue_item(id, hash, data, now);
            return;
        }
        if let Some(upload) = self.items.uploads.get_mut(&hash) {
            upload.waiters.push(id);
            return;
        }
        // The first member that announced it and has not sent bad bytes is asked for it, if the
        // server can take another upload.
        let owner = listed.iter().copied().find(|&(owner, _)| self.connections.get(&owner).and_then(|c| c.items.as_ref()).is_some_and(|items| !items.sent_bad));
        let uploading: u64 = self.items.uploads.values().map(|upload| u64::from(upload.size)).sum();
        let fits = |(owner, size): (u32, u32)| {
            self.items.uploads.len() < MAX_UPLOADS
                && uploading + u64::from(size) <= u64::from(MAX_UPLOAD_BYTES)
                && self.items.uploads.values().filter(|upload| upload.owner == owner).count() < MAX_UPLOADS_PER_OWNER
        };
        let Some((owner, size)) = owner.filter(|&asked| fits(asked)) else {
            self.send_item(id, &ItemServerMessage::Unavailable { hash });
            return;
        };
        self.items.uploads.insert(hash, Upload { owner, size, data: Vec::new(), last: now, waiters: vec![id] });
        self.send_item(owner, &ItemServerMessage::Upload { hash });
    }

    /// Queues an item for a connection when its address's hour and the server's day still have
    /// the item's bytes, all of them counted now; otherwise the connection hears it is
    /// unavailable.
    fn queue_item(&mut self, id: u32, hash: Hash, data: Arc<Vec<u8>>, now: Instant) {
        let Some(address) = self.address(id).filter(|_| self.item_capable(id)) else { return };
        match self.items.allow(address, data.len() as u64, now) {
            Ok(()) => {
                if let Some(items) = self.connections.get_mut(&id).and_then(|connection| connection.items.as_mut()) {
                    items.queue.push_back(SendJob { hash, data, offset: 0 });
                }
            }
            Err(spent) => {
                if spent == (Spent::Server { first: true }) {
                    (self.log)(&format!(
                        "custom items: the server sent the {} GiB it may send in {} h; no item goes out until that count starts again",
                        self.items.server_bytes >> 30,
                        self.items.server_window.as_secs() / 3600
                    ));
                }
                self.send_item(id, &ItemServerMessage::Unavailable { hash });
            }
        }
    }

    /// A chunk of an upload. One naming no upload this connection owes (never asked, or one the
    /// server already ended: the client cannot know while its chunks are in flight) is ignored,
    /// but its bytes count against the upload rate; one of an upload in progress that is out of
    /// order or runs past the item's size drops the connection.
    fn item_chunk(&mut self, id: u32, hash: Hash, offset: u32, data: &[u8], now: Instant) {
        let within_rate = self
            .connections
            .get_mut(&id)
            .and_then(|connection| connection.items.as_mut())
            .is_some_and(|items| items.uploaded.take_many(UPLOAD_RATE, now, tokens(data.len())));
        if !within_rate {
            (self.log)(&format!("connection {id} uploaded item bytes faster than allowed: dropped"));
            self.drop_connection(id, leave::KICKED_FOR_FLOOD, now);
            return;
        }
        let Some(upload) = self.items.uploads.get_mut(&hash).filter(|upload| upload.owner == id) else { return };
        let taken = upload.data.len();
        if usize::try_from(offset).ok() != Some(taken) || taken + data.len() > upload.size as usize {
            (self.log)(&format!("connection {id} sent a chunk of item {} out of order or past its size: dropped", hash_prefix(&hash)));
            self.drop_connection(id, leave::KICKED_FOR_ITEMS, now);
            return;
        }
        upload.data.extend_from_slice(data);
        upload.last = now;
        if upload.data.len() == upload.size as usize {
            self.finish_upload(hash, now);
        }
    }

    /// A whole upload: kept and sent to its waiters if it is the announced bytes and a valid
    /// item, else refused and its owner marked.
    fn finish_upload(&mut self, hash: Hash, now: Instant) {
        let Some(upload) = self.items.uploads.remove(&hash) else { return };
        let digest: Hash = Sha256::digest(&upload.data).into();
        let verdict = if digest == hash { check_item(&upload.data).map_err(|error| error.0) } else { Err("its SHA-256 is not the announced one") };
        let name = self.connections.get(&upload.owner).and_then(|connection| connection.user.as_ref()).map(|user| user.name.clone()).unwrap_or_default();
        match verdict {
            Ok(()) => {
                (self.log)(&format!("{name} uploaded item {} ({} bytes), checked", hash_prefix(&hash), upload.data.len()));
                self.record(Event::Item);
                let data = Arc::new(upload.data);
                self.items.insert(hash, Arc::clone(&data));
                for waiter in upload.waiters {
                    self.queue_item(waiter, hash, Arc::clone(&data), now);
                }
            }
            Err(why) => {
                (self.log)(&format!("item {} from {name} refused ({why}); its later manifests are ignored", hash_prefix(&hash)));
                if let Some(items) = self.connections.get_mut(&upload.owner).and_then(|connection| connection.items.as_mut()) {
                    items.sent_bad = true;
                }
                for waiter in upload.waiters {
                    self.send_item(waiter, &ItemServerMessage::Unavailable { hash });
                }
            }
        }
    }

    /// Ends an upload without the item: its waiters are told.
    fn fail_upload(&mut self, hash: Hash) {
        let Some(upload) = self.items.uploads.remove(&hash) else { return };
        for waiter in upload.waiters {
            self.send_item(waiter, &ItemServerMessage::Unavailable { hash });
        }
    }

    /// A member leaving its game or its connection dropping takes its queue and its waits with
    /// it; the uploads it owed end without the item.
    pub(super) fn items_leave(&mut self, id: u32) {
        if let Some(items) = self.connections.get_mut(&id).and_then(|connection| connection.items.as_mut()) {
            items.queue.clear();
        }
        for upload in self.items.uploads.values_mut() {
            upload.waiters.retain(|&waiter| waiter != id);
        }
        let owed: Vec<Hash> = self.items.uploads.iter().filter(|(_, upload)| upload.owner == id).map(|(hash, _)| *hash).collect();
        for hash in owed {
            self.fail_upload(hash);
        }
    }

    /// The items the members of a game wear, for a member joining it.
    pub(super) fn send_manifests(&mut self, id: u32, game: u32) {
        if !self.item_capable(id) {
            return;
        }
        let Some(game) = self.games.get(&game) else { return };
        let manifests: Vec<(u64, Vec<ItemRef>)> = game.members.iter().filter_map(|member| Some((member.user_id, self.shown_items(member)?))).collect();
        for (user_id, items) in manifests {
            self.send_item(id, &ItemServerMessage::Manifest { user_id, items });
        }
    }

    /// Sends the next chunks of every queue the connection's window and rate allow, and ends the
    /// uploads that stopped.
    pub(super) fn update_items(&mut self, now: Instant) {
        let stopped: Vec<Hash> =
            self.items.uploads.iter().filter(|(_, upload)| now.saturating_duration_since(upload.last) >= UPLOAD_TIMEOUT).map(|(hash, _)| *hash).collect();
        for hash in stopped {
            if let Some(upload) = self.items.uploads.get(&hash) {
                let owner = self.connections.get(&upload.owner).and_then(|connection| connection.user.as_ref()).map(|user| user.name.clone()).unwrap_or_default();
                (self.log)(&format!("item {} upload from {owner} refused (no chunk for {} s)", hash_prefix(&hash), UPLOAD_TIMEOUT.as_secs()));
            }
            self.fail_upload(hash);
        }
        for connection in self.connections.values_mut() {
            let Some(items) = connection.items.as_mut() else { continue };
            while connection.endpoint.unacknowledged() < SEND_WINDOW {
                let Some(job) = items.queue.front_mut() else { break };
                let end = (job.offset + CHUNK).min(job.data.len());
                if !items.sent.take_many(SEND_RATE, now, tokens(end - job.offset)) {
                    break;
                }
                let message = ItemServerMessage::Chunk {
                    hash: job.hash,
                    total: u32::try_from(job.data.len()).unwrap_or(u32::MAX),
                    offset: u32::try_from(job.offset).unwrap_or(u32::MAX),
                    data: job.data[job.offset..end].to_vec(),
                };
                connection.endpoint.send_reliable(&message.encode());
                job.offset = end;
                if end == job.data.len() {
                    items.queue.pop_front();
                }
            }
        }
    }

    /// Puts an item in the cache as an upload would (the tests').
    #[cfg(test)]
    pub(crate) fn preload_item(&mut self, data: Vec<u8>) -> Hash {
        let hash: Hash = Sha256::digest(&data).into();
        self.items.insert(hash, Arc::new(data));
        hash
    }

    /// The bytes held in the cache (the tests').
    #[cfg(test)]
    pub(crate) const fn cached_item_bytes(&self) -> usize {
        self.items.cached_bytes()
    }

    /// The uploads in progress (the tests').
    #[cfg(test)]
    pub(crate) fn uploads_in_progress(&self) -> usize {
        self.items.uploads.len()
    }
}

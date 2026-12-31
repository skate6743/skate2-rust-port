# Custom items of Skate 3 Community Edition clients (PC port addition)

Not in the original game. Skate 3 Community Edition (a native Skate 3 port that joins this server's games as a client) lets a player
wear items from cosmetics packs: their own textures on the game's clothes, and their own meshes (props, belts, piercings, gloves).
A player who lacks the pack sees that part missing. With this extension the server carries the item to the CE players who lack it.
Skate 2 games never take part:

- **Asked for, never assumed.** A CE client asks for the extension at connect (below). A Skate 2 game asks for nothing, so its
  connection is unchanged to the byte: no extension in its accept datagram, no item message to or from it, its recipes, frames
  and facts relayed exactly as before. An item message on a connection that did not ask (or was not granted) does not decode and
  drops the connection, as any message that does not decode does.
- **Opaque to the game, checked by the server.** The server never builds an item. It relays bytes whose SHA-256 the owner
  announced, and checks their container's structure (bounds, counts, sizes) before relaying them, so a malformed item is stopped
  at the server too. The receiving CE client checks everything again before it uses a byte (its own parser, no third-party
  decoders: no PNG, glTF, or compressed data crosses the wire).
- **Bounded.** Every count and size is capped; uploads, requests and the cache have limits; a connection breaking the protocol is
  dropped.

The server operator can turn the extension off (`--item-cache-mb 0`): the server then grants nothing and CE clients play without
it, as with a server that predates it.

## Asking for it: the handshake

All integers little-endian; `varint` is LEB128 (`codec.rs`).

**CONNECT** (`transport::connect_datagram`) may end with an extension after the 16-byte proof:

| Bytes | Field |
| --- | --- |
| 4 | `"S3CE"` |
| 1 | extension version, 1 |
| 4 | features asked, u32: bit 0 = items ([`FEATURE_ITEMS`]), bit 1 = tournaments ([`FEATURE_TOURNAMENT`], [`tournaments.md`](tournaments.md)), bit 4 = items up to 30 MiB ([`FEATURE_BIG_ITEMS`]; with bit 0 only) |

A server that predates this ignores bytes after the proof (it reads nonce, key, proof and stops), so a CE client connects to it as
any client and simply gets no extension back. A connect without exactly these 9 trailing bytes, or with another magic or version,
is a connect without the extension.

**ACCEPT** (`transport::accept_datagram`) ends with the grant, only when the connect asked for a feature the server has on:

| Bytes | Field |
| --- | --- |
| 4 | `"S3CE"` |
| 1 | extension version, 1 |
| 4 | features granted, u32 (bit 0 items, bit 1 tournaments, bit 4 items up to 30 MiB): those asked for that the server has on |
| 4 | most bytes of one item ([`MAX_ITEM`], 30 MiB; [`SMALL_ITEM`], 8 MiB, without bit 4) |
| 4 | most bytes of the items one player announces ([`MAX_MANIFEST_BYTES`], 64 MiB; [`SMALL_MANIFEST_BYTES`], 32 MiB, without bit 4) |
| 4 | the chunk size ([`CHUNK`], 16 KiB) |

**Big items** (bit 4). CE games from before it refuse a manifest with an item over 8 MiB or 32 MiB in all and leave the server, so a
connection without the bit is sent every manifest without the items past those sizes ([`small_items`]). A mesh past what those games
take (65,535 points, 65,536 triangles) reaches them in a smaller item: they refuse that item and draw the game's own.

The grant is not covered by the accept's proof: stripping it only turns the feature off. The accept datagram is cached per
connection as today (a repeated connect gets the same bytes).

## Messages

Only on a connection granted [`FEATURE_ITEMS`], only on the reliable channel (an unreliable one drops the connection). Tags from
`0xC0` (the game's own messages use 0..25 and the server's 0..31, so no tag is shared). Every decoder refuses trailing bytes.

`hash` = 32 raw bytes (SHA-256 of the item's bytes). `item ref` = `key u64`, `hash`, `size varint` (1..=[`MAX_ITEM`]): `key` is the id
the player's look names for the part (a material id `0xCE5C...`, or a model id `0xCE5E...` for a mesh wear style), opaque to the
server.

Client to server:

| Tag | Message | Fields | Limits |
| --- | --- | --- | --- |
| `0xC0` | `ItemManifest` | `varint count`, then `count` item refs | count <= [`MAX_MANIFEST_ITEMS`] (24); keys distinct; sizes summed <= [`MAX_MANIFEST_BYTES`] |
| `0xC1` | `ItemRequest` | `hash` | |
| `0xC2` | `ItemChunk` | `hash`, `offset varint`, `bytes data` | 1 <= data <= [`CHUNK`] |

Server to client:

| Tag | Message | Fields |
| --- | --- | --- |
| `0xC0` | `ItemManifest` | `user_id u64`, `varint count`, item refs (as above) |
| `0xC1` | `ItemUpload` | `hash`: send this item |
| `0xC2` | `ItemChunk` | `hash`, `total varint`, `offset varint`, `bytes data` (offset + data <= total <= [`MAX_ITEM`]) |
| `0xC3` | `ItemUnavailable` | `hash`: the request ends without the item |

## What the server does

- **Manifest.** Taken from a member of a game whose connection has the feature, at most one every 2 s (`RECIPE_SPACING`; one sooner
  is ignored). It replaces the member's last and is relayed to the game's other members that have the feature; a member joining
  later gets every stored manifest after the recipes (`join`), if it has the feature. An empty manifest is allowed (it wears none).
  A member the server caught sending bad item bytes (below) has its manifests ignored from then on.
- **Request.** From a member in a game, for a hash that the manifest of another member of the same game lists; otherwise
  `ItemUnavailable`. At most [`MAX_PENDING_REQUESTS`] (32) per connection queued or waiting; more get `ItemUnavailable`. A request
  bucket (16 a second, 64 burst) past which requests are answered `ItemUnavailable`.
  - In the cache: queued for sending to the requester.
  - Being uploaded: the requester waits for it.
  - Otherwise the server picks an owner: the first other member of the game with the feature whose manifest lists the hash and which
    has not sent bad bytes, sends it `ItemUpload`, and records the upload (its size: the owner's manifest's). At most
    [`MAX_UPLOADS`] (64) uploads at once and [`MAX_UPLOAD_BYTES`] (128 MiB) of their sizes summed, at most 4 per owner; past
    these, `ItemUnavailable`.
- **Custom items shadowban** (`custom-items-shadowbans.json`, or the moderation panel: [implementation.md](implementation.md)).
  The manifest of a member at such an address is kept but goes to the others, joiners too, as an empty one, and a request for what it
  lists is `ItemUnavailable`. When the shadowban comes or goes during a game, the others that have the extension get the member's
  manifest as it now shows and then its `Recipe` again, so that their games build its skater anew. The member is told nothing.
- **Upload chunks.** A chunk naming a hash for which this connection has no upload in progress (never asked, or one the server
  already ended: timed out, refused, or ended when the owner left its game) is ignored, because the client cannot know an upload
  ended while its chunks are in flight. A chunk of an upload in progress from this connection must come in order (`offset` = the
  bytes taken so far) and stay within the size; otherwise the connection is dropped (`leave::KICKED_FOR_ITEMS`, a new code 12,
  also used for an item message on the unreliable channel) and the upload ends `ItemUnavailable` for its waiters. Every chunk's
  bytes, ignored ones too, count against the connection's upload bytes: 2 MiB a second, 8 MiB burst; past that the
  connection is dropped as a flood (`KICKED_FOR_FLOOD`). A complete upload is kept only if its SHA-256 is the hash and
  [`check_item`] passes; otherwise its waiters get `ItemUnavailable` and the owner is marked as sending bad item bytes (logged).
  An upload with no chunk for 20 s ends `ItemUnavailable`.
- **Sending.** Each connection has a queue of items to send; `update` sends the next chunks while the connection's reliable
  fragments in flight (`Endpoint::unacknowledged`) are under 128 and its item send bucket (2 MiB a second, 2 MiB burst) allows,
  so the game's own messages never wait behind much item data.
- **Limits on what is sent.** An item is queued for a member only while the connections of the
  member's address have been sent less than 512 MiB of items in their hour and the server less
  than 40 GiB in its day, the item's whole size counted when it is queued; otherwise the member
  gets `ItemUnavailable`. Each window starts with the first item sent after the last one ended.
  The day's limit bounds what the extension adds to the host's transfer: at most 1,200 GiB in a
  30-day month. The server logs once when a day's limit is reached.
- **Cache.** Complete, checked items by hash, least recently used dropped first beyond the configured size (default 256 MiB;
  `--item-cache-mb`). A cached item is sent only to a member of a game where another member's manifest lists it, so the server is no
  file host.
- **Leaving.** A member leaving its game or its connection dropping takes its queue and waits with it; uploads it owed end
  `ItemUnavailable` for their waiters.

Settled by the implementation (`crates/skate2-net/src/server/items.rs`):

- A request for a hash the connection already has queued or waits on is ignored (no answer).
- A connection's pending requests are its send queue plus the uploads it waits on.
- `ServerCore::new` has the extension on (256 MiB); `set_item_cache_mb(0)` turns it off.
- An item larger than the cache is sent to its waiters but not kept.
- An upload that times out does not mark its owner; only bytes that fail the SHA-256 or `check_item` do.
- An item message is checked in this order: the reliable channel (else `KICKED_FOR_ITEMS`), decoding (else `LOST_CONNECTION`),
  the reliable message bucket (`MESSAGE_RATE`, else `KICKED_FOR_FLOOD`), signed in.
- A stored manifest goes to a joiner even when it is empty.
- The CE client asks again for an item the server answered `ItemUnavailable` (5, 10 and 15 s later, while a member still wears it):
  an owner busy with four uploads, or the cap on uploads, ends a request this way.

## The item container: `S3CI` version 1

What one pack entry is on the wire: its fields and its files already decoded, so the receiver runs no image or mesh decoder on
received bytes. Little-endian; `str` = `u8 length` + bytes. [`check_item`] (server) and the CE client's reader check all of this; a
single failure refuses the whole item.

| Field | Type | Check |
| --- | --- | --- |
| magic | 4 bytes | `"S3CI"` |
| version | u16 | 1 |
| flags | u16 | bit 0 rope, 1 over_clothes, 2 base_under, 3 wear_style, 4 pbr, 5 normal_opengl; other bits 0 |
| pack id | str | 1..=64 bytes of `A-Z a-z 0-9 _ . -` |
| key | str | 1..=128 bytes of `A-Z a-z 0-9 _ . - ( )` and space |
| name | str | 0..=64 bytes, `0x20..=0x7E` except `"` and `\` |
| slot | str | 0..=32 bytes of `A-Z a-z _` |
| location | str | 0..=32 bytes of `a-z _` |
| model | u64 | |
| material | u64 | |
| base_under_material | u64 | |
| cloth | f32 | finite, 0..=0.5 |
| texture count | u8 | <= 6 |
| each texture: role | u8 | 0 image, 1 normal, 2 roughness, 3 metallic, 4 ao, 5 emissive; no role twice |
| format | u8 | 1 BC1, 3 BC3 |
| width, height | u16, u16 | powers of two, 4..=1024 |
| data | | exactly (width / 4) x (height / 4) x (8 for BC1, 16 for BC3) bytes: mip 0 only |
| mesh count | u8 | <= 2 |
| each mesh: role | u8 | 0 mesh, 1 skin mesh; no role twice |
| joint count | u8 | J |
| joint names | J x str | 1..=48 bytes of `A-Z a-z 0-9 _` |
| vertex count | u32 | 1..=300000 |
| index count | u32 | 3..=600000, a multiple of 3 |
| positions | vertex count x 3 f32 | finite, each within -8..=8 |
| normals | vertex count x 3 f32 | finite, each within -2..=2 |
| uvs | vertex count x 2 f32 | finite, each within -64..=64 |
| joints, weights | only when J > 0: vertex count x 4 u8, then vertex count x 4 f32 | each joint < J; each weight finite, 0..=1 |
| indices | index count x u32 | each < vertex count |
| end | | no byte after the last field |

Also: an item that is not a wear style (flag 3) has a texture of role 0; a wear style has a mesh of role 0.

What the CE client does with it is its own (Skate 3 CE's `research/ONLINE.md`, "Custom items between players").

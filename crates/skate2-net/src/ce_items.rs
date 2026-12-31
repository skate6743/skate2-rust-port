//! Custom items of Skate 3 Community Edition clients (PC port addition; `docs/online/ce-items.md`).
//!
//! A CE client asks for the extension at connect and the server grants it in its accept; the
//! two then exchange content-addressed item blobs through the server: a manifest of what a
//! player wears, requests by SHA-256, uploads in chunks. Nothing here touches a Skate 2 game's
//! connection, which asks for nothing and so is granted nothing. [`check_item`] is the server's
//! structural check of the `S3CI` container before it relays a byte of it.

use crate::codec::{DecodeError, DecodeResult, Reader, Writer};

/// The extension's marker, at the end of a connect (the features asked) and of an accept (the
/// grant).
pub const EXTENSION_MAGIC: [u8; 4] = *b"S3CE";
/// The extension's version.
pub const EXTENSION_VERSION: u8 = 1;
/// Feature bit 0: custom items.
pub const FEATURE_ITEMS: u32 = 1;
/// Feature bit 1: tournaments (`crate::tournament`), which hold more members than another game
/// and have messages of their own.
pub const FEATURE_TOURNAMENT: u32 = 2;
/// Feature bit 4: items up to [`MAX_ITEM`]. A game that does not ask for it is from before them:
/// it takes [`SMALL_ITEM`] and [`SMALL_MANIFEST_BYTES`] at most and leaves the server at a
/// manifest past them, so it is told of the items within them only ([`small_items`]).
pub const FEATURE_BIG_ITEMS: u32 = 16;
/// The most bytes of one item.
pub const MAX_ITEM: u32 = 30 * 1024 * 1024;
/// The most bytes of one item for a game without [`FEATURE_BIG_ITEMS`].
pub const SMALL_ITEM: u32 = 8 * 1024 * 1024;
/// The most items one player announces.
pub const MAX_MANIFEST_ITEMS: usize = 24;
/// The most bytes of the items one player announces, summed.
pub const MAX_MANIFEST_BYTES: u32 = 64 * 1024 * 1024;
/// The same for a game without [`FEATURE_BIG_ITEMS`].
pub const SMALL_MANIFEST_BYTES: u32 = 32 * 1024 * 1024;
/// The most bytes of an item one chunk carries.
pub const CHUNK: usize = 16 * 1024;
/// The requests one connection may have queued or waiting.
pub const MAX_PENDING_REQUESTS: usize = 32;
/// The uploads the server takes at once.
pub const MAX_UPLOADS: usize = 64;
/// The bytes of the uploads in progress, summed over their declared sizes.
pub const MAX_UPLOAD_BYTES: u32 = 128 * 1024 * 1024;
/// A SHA-256 digest.
pub const HASH_BYTES: usize = 32;

/// The bytes after a connect's proof that ask for features: magic, version, features.
const CONNECT_EXTENSION_BYTES: usize = 9;
/// The bytes after an accept's proof that grant them.
const GRANT_BYTES: usize = 21;

/// The lowest tag of an item message; the game's own messages use 0..25 and the server's 0..31.
const FIRST_TAG: u8 = 0xC0;

/// A SHA-256 digest of an item's bytes.
pub type Hash = [u8; HASH_BYTES];

/// The features a connect asks for, read from the bytes after its proof: exactly the extension
/// with the right magic and version, else `None` (a connect without it, as an older client or a
/// Skate 2 game sends).
#[must_use]
pub fn read_extension(rest: &[u8]) -> Option<u32> {
    if rest.len() != CONNECT_EXTENSION_BYTES {
        return None;
    }
    let mut reader = Reader::new(rest);
    if reader.raw(4).ok()? != EXTENSION_MAGIC || reader.u8().ok()? != EXTENSION_VERSION {
        return None;
    }
    reader.u32().ok()
}

/// The extension a CE client puts after its connect's proof.
pub fn write_extension(writer: &mut Writer, features: u32) {
    writer.raw(&EXTENSION_MAGIC);
    writer.u8(EXTENSION_VERSION);
    writer.u32(features);
}

/// What an accept grants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The features granted.
    pub features: u32,
    /// The most bytes of one item.
    pub max_item: u32,
    /// The most bytes of the items one player announces.
    pub max_manifest: u32,
    /// The chunk size.
    pub chunk: u32,
}

impl Grant {
    /// What this server grants for `features`.
    #[must_use]
    pub const fn server(features: u32) -> Self {
        let (max_item, max_manifest) =
            if features & FEATURE_BIG_ITEMS == 0 { (SMALL_ITEM, SMALL_MANIFEST_BYTES) } else { (MAX_ITEM, MAX_MANIFEST_BYTES) };
        Self { features, max_item, max_manifest, chunk: 16 * 1024 }
    }

    /// The grant as it ends an accept datagram.
    pub fn write(&self, writer: &mut Writer) {
        writer.raw(&EXTENSION_MAGIC);
        writer.u8(EXTENSION_VERSION);
        writer.u32(self.features);
        writer.u32(self.max_item);
        writer.u32(self.max_manifest);
        writer.u32(self.chunk);
    }

    /// The grant read from the bytes after an accept's proof: exactly 21 bytes with the right
    /// magic and version, else `None` (no grant).
    #[must_use]
    pub fn read(rest: &[u8]) -> Option<Self> {
        if rest.len() != GRANT_BYTES {
            return None;
        }
        let mut reader = Reader::new(rest);
        if reader.raw(4).ok()? != EXTENSION_MAGIC || reader.u8().ok()? != EXTENSION_VERSION {
            return None;
        }
        Some(Self { features: reader.u32().ok()?, max_item: reader.u32().ok()?, max_manifest: reader.u32().ok()?, chunk: reader.u32().ok()? })
    }
}

/// Whether a message's first byte is an item tag.
#[must_use]
pub fn is_item_message(bytes: &[u8]) -> bool {
    bytes.first().is_some_and(|&tag| tag >= FIRST_TAG)
}

/// One item a player announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemRef {
    /// The id the player's look names for the part: opaque to the server.
    pub key: u64,
    /// The SHA-256 of the item's bytes.
    pub hash: Hash,
    /// The item's bytes, 1..=[`MAX_ITEM`].
    pub size: u32,
}

fn read_hash(reader: &mut Reader<'_>) -> DecodeResult<Hash> {
    let mut hash = [0; HASH_BYTES];
    hash.copy_from_slice(reader.raw(HASH_BYTES)?);
    Ok(hash)
}

fn write_refs(writer: &mut Writer, items: &[ItemRef]) {
    writer.varint(items.len() as u64);
    for item in items {
        writer.u64(item.key);
        writer.raw(&item.hash);
        writer.varint(u64::from(item.size));
    }
}

/// A manifest's items, within every limit: the count, each size, distinct keys, the sum.
fn read_refs(reader: &mut Reader<'_>) -> DecodeResult<Vec<ItemRef>> {
    let count = usize::try_from(reader.varint()?).map_err(|_| DecodeError("item count out of range"))?;
    // Each ref is at least 8 + 32 + 1 bytes: no count the rest cannot hold is believed.
    if count > MAX_MANIFEST_ITEMS || count.saturating_mul(HASH_BYTES + 9) > reader.remaining() {
        return Err(DecodeError("item count out of range"));
    }
    let mut items: Vec<ItemRef> = Vec::with_capacity(count);
    let mut total = 0_u64;
    for _ in 0..count {
        let key = reader.u64()?;
        let hash = read_hash(reader)?;
        let size = reader.varint()?;
        if size == 0 || size > u64::from(MAX_ITEM) {
            return Err(DecodeError("item size out of range"));
        }
        if items.iter().any(|item| item.key == key) {
            return Err(DecodeError("duplicate item key"));
        }
        total += size;
        if total > u64::from(MAX_MANIFEST_BYTES) {
            return Err(DecodeError("items too large together"));
        }
        items.push(ItemRef { key, hash, size: u32::try_from(size).map_err(|_| DecodeError("item size out of range"))? });
    }
    Ok(items)
}

/// The items of a manifest that a game without [`FEATURE_BIG_ITEMS`] is told of.
#[must_use]
pub fn small_items(items: &[ItemRef]) -> Vec<ItemRef> {
    let mut left = SMALL_MANIFEST_BYTES;
    let fits = |item: &&ItemRef| {
        let fits = item.size <= SMALL_ITEM.min(left);
        if fits {
            left -= item.size;
        }
        fits
    };
    items.iter().filter(fits).copied().collect()
}

/// An offset or size varint, at most [`MAX_ITEM`].
fn read_extent(reader: &mut Reader<'_>) -> DecodeResult<u32> {
    let value = reader.varint()?;
    u32::try_from(value).ok().filter(|&value| value <= MAX_ITEM).ok_or(DecodeError("item extent out of range"))
}

/// What a client of the extension sends the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemClientMessage {
    /// `0xC0`: what the player wears (it replaces the last).
    Manifest(Vec<ItemRef>),
    /// `0xC1`: asks for an item another member announced.
    Request { hash: Hash },
    /// `0xC2`: a piece of an item the server asked this client for, in order.
    Chunk { hash: Hash, offset: u32, data: Vec<u8> },
}

impl ItemClientMessage {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        match self {
            Self::Manifest(items) => {
                writer.u8(0xC0);
                write_refs(&mut writer, items);
            }
            Self::Request { hash } => {
                writer.u8(0xC1);
                writer.raw(hash);
            }
            Self::Chunk { hash, offset, data } => {
                writer.u8(0xC2);
                writer.raw(hash);
                writer.varint(u64::from(*offset));
                writer.bytes(data);
            }
        }
        writer.into_vec()
    }

    /// # Errors
    /// An unknown tag, a limit broken, or a message that is truncated or has bytes after it.
    pub fn decode(bytes: &[u8]) -> DecodeResult<Self> {
        let mut reader = Reader::new(bytes);
        let message = match reader.u8()? {
            0xC0 => Self::Manifest(read_refs(&mut reader)?),
            0xC1 => Self::Request { hash: read_hash(&mut reader)? },
            0xC2 => {
                let hash = read_hash(&mut reader)?;
                let offset = read_extent(&mut reader)?;
                let data = reader.bytes(CHUNK)?;
                if data.is_empty() {
                    return Err(DecodeError("empty chunk"));
                }
                Self::Chunk { hash, offset, data: data.to_vec() }
            }
            _ => return Err(DecodeError("unknown item message")),
        };
        reader.finish()?;
        Ok(message)
    }
}

/// What the server sends a client of the extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemServerMessage {
    /// `0xC0`: what a member of the game wears.
    Manifest { user_id: u64, items: Vec<ItemRef> },
    /// `0xC1`: send this item (in chunks, in order).
    Upload { hash: Hash },
    /// `0xC2`: a piece of an item asked for; `offset + data.len() <= total`.
    Chunk { hash: Hash, total: u32, offset: u32, data: Vec<u8> },
    /// `0xC3`: the request ends without the item.
    Unavailable { hash: Hash },
}

impl ItemServerMessage {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::with_capacity(match self {
            Self::Chunk { data, .. } => data.len() + 64,
            _ => 64,
        });
        match self {
            Self::Manifest { user_id, items } => {
                writer.u8(0xC0);
                writer.u64(*user_id);
                write_refs(&mut writer, items);
            }
            Self::Upload { hash } => {
                writer.u8(0xC1);
                writer.raw(hash);
            }
            Self::Chunk { hash, total, offset, data } => {
                writer.u8(0xC2);
                writer.raw(hash);
                writer.varint(u64::from(*total));
                writer.varint(u64::from(*offset));
                writer.bytes(data);
            }
            Self::Unavailable { hash } => {
                writer.u8(0xC3);
                writer.raw(hash);
            }
        }
        writer.into_vec()
    }

    /// # Errors
    /// An unknown tag, a limit broken, or a message that is truncated or has bytes after it.
    pub fn decode(bytes: &[u8]) -> DecodeResult<Self> {
        let mut reader = Reader::new(bytes);
        let message = match reader.u8()? {
            0xC0 => Self::Manifest { user_id: reader.u64()?, items: read_refs(&mut reader)? },
            0xC1 => Self::Upload { hash: read_hash(&mut reader)? },
            0xC2 => {
                let hash = read_hash(&mut reader)?;
                let total = read_extent(&mut reader)?;
                let offset = read_extent(&mut reader)?;
                let data = reader.bytes(CHUNK)?;
                if total == 0 || data.is_empty() || u64::from(offset) + data.len() as u64 > u64::from(total) {
                    return Err(DecodeError("chunk outside its item"));
                }
                Self::Chunk { hash, total, offset, data: data.to_vec() }
            }
            0xC3 => Self::Unavailable { hash: read_hash(&mut reader)? },
            _ => return Err(DecodeError("unknown item message")),
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Texture roles: image, normal, roughness, metallic, ambient occlusion, emissive.
const TEXTURE_ROLES: u8 = 6;
/// The most points and the most indices (200,000 triangles) of one mesh.
const MAX_VERTICES: usize = 300_000;
const MAX_INDICES: usize = 600_000;
const FLAG_WEAR_STYLE: u16 = 1 << 3;
/// The flags that are defined: bits 0..=5.
const FLAGS_MASK: u16 = 0x3F;

fn name_char(byte: u8, extra: &[u8]) -> bool {
    byte.is_ascii_alphanumeric() || extra.contains(&byte)
}

/// A `u8`-length string of `min..=max` bytes, each satisfying `allowed`.
fn check_string(reader: &mut Reader<'_>, min: usize, max: usize, allowed: impl Fn(u8) -> bool) -> DecodeResult<()> {
    let length = usize::from(reader.u8()?);
    if length < min || length > max {
        return Err(DecodeError("item string length out of range"));
    }
    if !reader.raw(length)?.iter().all(|&byte| allowed(byte)) {
        return Err(DecodeError("item string has a character that is not allowed"));
    }
    Ok(())
}

/// Reads `count` little-endian floats, each finite and within `-limit..=limit`.
fn check_floats(reader: &mut Reader<'_>, count: usize, low: f32, high: f32) -> DecodeResult<()> {
    let bytes = reader.raw(count.checked_mul(4).ok_or(DecodeError("item size overflow"))?)?;
    for chunk in bytes.chunks_exact(4) {
        let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !value.is_finite() || value < low || value > high {
            return Err(DecodeError("item float out of range"));
        }
    }
    Ok(())
}

/// The structural check of an `S3CI` version 1 item container: every field, every range, the
/// exact sizes, no byte after the last field. Sizes and counts are checked against the bytes
/// that remain before anything is read or allocated for them. A single failure refuses the
/// whole item.
///
/// # Errors
/// The first rule the bytes break.
pub fn check_item(bytes: &[u8]) -> Result<(), DecodeError> {
    let mut reader = Reader::new(bytes);
    if reader.raw(4)? != b"S3CI" {
        return Err(DecodeError("item magic"));
    }
    if reader.u16()? != 1 {
        return Err(DecodeError("item version"));
    }
    let flags = reader.u16()?;
    if flags & !FLAGS_MASK != 0 {
        return Err(DecodeError("item flags"));
    }
    check_string(&mut reader, 1, 64, |byte| name_char(byte, b"_.-"))?;
    check_string(&mut reader, 1, 128, |byte| name_char(byte, b"_.-() "))?;
    check_string(&mut reader, 0, 64, |byte| (0x20..=0x7E).contains(&byte) && byte != b'"' && byte != b'\\')?;
    check_string(&mut reader, 0, 32, |byte| byte.is_ascii_alphabetic() || byte == b'_')?;
    check_string(&mut reader, 0, 32, |byte| byte.is_ascii_lowercase() || byte == b'_')?;
    // model, material, base_under_material
    reader.raw(24)?;
    check_floats(&mut reader, 1, 0.0, 0.5)?;
    let textures = reader.u8()?;
    if textures > TEXTURE_ROLES {
        return Err(DecodeError("item texture count"));
    }
    let mut roles = 0_u8;
    for _ in 0..textures {
        let role = reader.u8()?;
        if role >= TEXTURE_ROLES || roles & (1 << role) != 0 {
            return Err(DecodeError("item texture role"));
        }
        roles |= 1 << role;
        let block = match reader.u8()? {
            1 => 8_usize,
            3 => 16,
            _ => return Err(DecodeError("item texture format")),
        };
        let (width, height) = (reader.u16()?, reader.u16()?);
        for side in [width, height] {
            if !side.is_power_of_two() || !(4..=1024).contains(&side) {
                return Err(DecodeError("item texture size"));
            }
        }
        reader.raw(usize::from(width / 4) * usize::from(height / 4) * block)?;
    }
    let meshes = reader.u8()?;
    if meshes > 2 {
        return Err(DecodeError("item mesh count"));
    }
    let mut mesh_roles = 0_u8;
    for _ in 0..meshes {
        let role = reader.u8()?;
        if role > 1 || mesh_roles & (1 << role) != 0 {
            return Err(DecodeError("item mesh role"));
        }
        mesh_roles |= 1 << role;
        check_mesh(&mut reader)?;
    }
    reader.finish()?;
    if flags & FLAG_WEAR_STYLE == 0 && roles & 1 == 0 {
        return Err(DecodeError("item without an image"));
    }
    if flags & FLAG_WEAR_STYLE != 0 && mesh_roles & 1 == 0 {
        return Err(DecodeError("wear style without a mesh"));
    }
    Ok(())
}

fn check_mesh(reader: &mut Reader<'_>) -> DecodeResult<()> {
    let joints = usize::from(reader.u8()?);
    for _ in 0..joints {
        check_string(reader, 1, 48, |byte| name_char(byte, b"_"))?;
    }
    let vertices = usize::try_from(reader.u32()?).map_err(|_| DecodeError("item vertex count"))?;
    let indices = usize::try_from(reader.u32()?).map_err(|_| DecodeError("item index count"))?;
    if !(1..=MAX_VERTICES).contains(&vertices) || !(3..=MAX_INDICES).contains(&indices) || indices % 3 != 0 {
        return Err(DecodeError("item mesh counts"));
    }
    check_floats(reader, vertices * 3, -8.0, 8.0)?;
    check_floats(reader, vertices * 3, -2.0, 2.0)?;
    check_floats(reader, vertices * 2, -64.0, 64.0)?;
    if joints > 0 {
        if reader.raw(vertices * 4)?.iter().any(|&joint| usize::from(joint) >= joints) {
            return Err(DecodeError("item joint index"));
        }
        check_floats(reader, vertices * 4, 0.0, 1.0)?;
    }
    let bytes = reader.raw(indices * 4)?;
    for chunk in bytes.chunks_exact(4) {
        let index = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if usize::try_from(index).map_or(true, |index| index >= vertices) {
            return Err(DecodeError("item index out of range"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A writer of items for the tests: a container with parts that can each be broken.
    pub(crate) struct Item {
        pub magic: [u8; 4],
        pub version: u16,
        pub flags: u16,
        pub pack: Vec<u8>,
        pub key: Vec<u8>,
        pub name: Vec<u8>,
        pub slot: Vec<u8>,
        pub location: Vec<u8>,
        pub cloth: f32,
        pub textures: Vec<Texture>,
        pub meshes: Vec<Mesh>,
        pub trailing: Vec<u8>,
    }

    pub(crate) struct Texture {
        pub role: u8,
        pub format: u8,
        pub width: u16,
        pub height: u16,
        pub data_len: usize,
    }

    pub(crate) struct Mesh {
        pub role: u8,
        pub joints: Vec<Vec<u8>>,
        pub vertices: u32,
        pub indices: u32,
        pub positions: f32,
        pub normals: f32,
        pub uvs: f32,
        pub joint_index: u8,
        pub weight: f32,
        pub index: u32,
    }

    impl Mesh {
        pub fn new(role: u8, joints: usize) -> Self {
            Self {
                role,
                joints: (0..joints).map(|joint| format!("joint_{joint}").into_bytes()).collect(),
                vertices: 3,
                indices: 3,
                positions: 1.0,
                normals: 1.0,
                uvs: 0.5,
                joint_index: 0,
                weight: 0.25,
                index: 2,
            }
        }
    }

    impl Texture {
        pub fn bc1(role: u8, width: u16, height: u16) -> Self {
            Self { role, format: 1, width, height, data_len: usize::from(width / 4) * usize::from(height / 4) * 8 }
        }
    }

    impl Item {
        /// A texture-only item, the smallest valid one.
        pub fn minimal() -> Self {
            Self {
                magic: *b"S3CI",
                version: 1,
                flags: 0,
                pack: b"pack_1.x-y".to_vec(),
                key: b"Shirt (red) 01".to_vec(),
                name: b"A shirt".to_vec(),
                slot: b"top_Shirt".to_vec(),
                location: b"upper_body".to_vec(),
                cloth: 0.25,
                textures: vec![Texture::bc1(0, 4, 4)],
                meshes: Vec::new(),
                trailing: Vec::new(),
            }
        }

        pub fn skinned() -> Self {
            Self { flags: 1 << 3, textures: Vec::new(), meshes: vec![Mesh::new(0, 0), Mesh::new(1, 2)], ..Self::minimal() }
        }

        pub fn bytes(&self) -> Vec<u8> {
            let mut writer = Writer::new();
            writer.raw(&self.magic);
            writer.u16(self.version);
            writer.u16(self.flags);
            for text in [&self.pack, &self.key, &self.name, &self.slot, &self.location] {
                writer.u8(u8::try_from(text.len()).unwrap());
                writer.raw(text);
            }
            writer.u64(0xCE5E_0000_0000_0001);
            writer.u64(0xCE5C_0000_0000_0002);
            writer.u64(0);
            writer.f32(self.cloth);
            writer.u8(u8::try_from(self.textures.len()).unwrap());
            for texture in &self.textures {
                writer.u8(texture.role);
                writer.u8(texture.format);
                writer.u16(texture.width);
                writer.u16(texture.height);
                writer.raw(&vec![0xA5; texture.data_len]);
            }
            writer.u8(u8::try_from(self.meshes.len()).unwrap());
            for mesh in &self.meshes {
                writer.u8(mesh.role);
                writer.u8(u8::try_from(mesh.joints.len()).unwrap());
                for joint in &mesh.joints {
                    writer.u8(u8::try_from(joint.len()).unwrap());
                    writer.raw(joint);
                }
                writer.u32(mesh.vertices);
                writer.u32(mesh.indices);
                let vertices = mesh.vertices as usize;
                for _ in 0..vertices * 3 {
                    writer.f32(mesh.positions);
                }
                for _ in 0..vertices * 3 {
                    writer.f32(mesh.normals);
                }
                for _ in 0..vertices * 2 {
                    writer.f32(mesh.uvs);
                }
                if !mesh.joints.is_empty() {
                    for _ in 0..vertices * 4 {
                        writer.u8(mesh.joint_index);
                    }
                    for _ in 0..vertices * 4 {
                        writer.f32(mesh.weight);
                    }
                }
                for _ in 0..mesh.indices {
                    writer.u32(mesh.index);
                }
            }
            writer.raw(&self.trailing);
            writer.into_vec()
        }
    }

    fn hash(seed: u8) -> Hash {
        [seed; HASH_BYTES]
    }

    fn refs(count: usize) -> Vec<ItemRef> {
        (0..count)
            .map(|index| {
                let index = u8::try_from(index).unwrap();
                ItemRef { key: 0xCE5C_0000 + u64::from(index), hash: hash(index), size: 100 + u32::from(index) }
            })
            .collect()
    }

    #[test]
    fn the_connect_extension_round_trips_and_only_exactly() {
        let mut writer = Writer::new();
        write_extension(&mut writer, FEATURE_ITEMS);
        let bytes = writer.into_vec();
        assert_eq!(bytes.len(), 9);
        assert_eq!(read_extension(&bytes), Some(FEATURE_ITEMS));
        assert_eq!(read_extension(&[]), None);
        assert_eq!(read_extension(&bytes[..8]), None);
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(read_extension(&longer), None);
        let mut wrong_magic = bytes.clone();
        wrong_magic[0] = b'X';
        assert_eq!(read_extension(&wrong_magic), None);
        let mut wrong_version = bytes;
        wrong_version[4] = 2;
        assert_eq!(read_extension(&wrong_version), None);
    }

    #[test]
    fn the_grant_round_trips() {
        let grant = Grant::server(FEATURE_ITEMS | FEATURE_BIG_ITEMS);
        let mut writer = Writer::new();
        grant.write(&mut writer);
        let bytes = writer.into_vec();
        assert_eq!(bytes.len(), 21);
        assert_eq!(Grant::read(&bytes), Some(grant));
        assert_eq!((grant.max_item, grant.max_manifest), (MAX_ITEM, MAX_MANIFEST_BYTES));
        let old = Grant::server(FEATURE_ITEMS);
        assert_eq!((old.max_item, old.max_manifest), (8 << 20, 32 << 20), "what a game from before big items holds to");
        assert_eq!(grant.chunk, 16 * 1024);
        assert_eq!(Grant::read(&bytes[..20]), None);
        let mut wrong = bytes;
        wrong[4] = 9;
        assert_eq!(Grant::read(&wrong), None);
    }

    #[test]
    fn item_tags_are_told_from_the_games_messages() {
        assert!(is_item_message(&[0xC0]));
        assert!(is_item_message(&[0xFF, 1]));
        assert!(!is_item_message(&[0xBF]));
        assert!(!is_item_message(&[25]));
        assert!(!is_item_message(&[]));
    }

    #[test]
    fn every_item_message_round_trips() {
        let client = [
            ItemClientMessage::Manifest(Vec::new()),
            ItemClientMessage::Manifest(refs(MAX_MANIFEST_ITEMS)),
            ItemClientMessage::Request { hash: hash(7) },
            ItemClientMessage::Chunk { hash: hash(8), offset: 16_384, data: vec![1; CHUNK] },
            ItemClientMessage::Chunk { hash: hash(8), offset: 0, data: vec![9] },
        ];
        for message in client {
            assert_eq!(ItemClientMessage::decode(&message.encode()), Ok(message));
        }
        let server = [
            ItemServerMessage::Manifest { user_id: 77, items: refs(3) },
            ItemServerMessage::Manifest { user_id: 77, items: Vec::new() },
            ItemServerMessage::Upload { hash: hash(1) },
            ItemServerMessage::Chunk { hash: hash(2), total: 40_000, offset: 32_768, data: vec![3; 7_232] },
            ItemServerMessage::Unavailable { hash: hash(4) },
        ];
        for message in server {
            assert_eq!(ItemServerMessage::decode(&message.encode()), Ok(message));
        }
    }

    #[test]
    fn a_manifest_over_a_limit_is_refused() {
        let manifest = |items: &[ItemRef]| ItemClientMessage::Manifest(items.to_vec()).encode();
        assert!(ItemClientMessage::decode(&manifest(&refs(MAX_MANIFEST_ITEMS + 1))).is_err(), "count");
        let mut zero = refs(1);
        zero[0].size = 0;
        assert!(ItemClientMessage::decode(&manifest(&zero)).is_err(), "empty item");
        zero[0].size = MAX_ITEM + 1;
        assert!(ItemClientMessage::decode(&manifest(&zero)).is_err(), "item too large");
        zero[0].size = MAX_ITEM;
        assert!(ItemClientMessage::decode(&manifest(&zero)).is_ok(), "the largest item");
        let mut duplicate = refs(2);
        duplicate[1].key = duplicate[0].key;
        assert!(ItemClientMessage::decode(&manifest(&duplicate)).is_err(), "duplicate keys");
        let mut heavy = refs(3);
        for item in &mut heavy {
            item.size = MAX_ITEM;
        }
        assert!(ItemClientMessage::decode(&manifest(&heavy)).is_err(), "3 x 30 MiB is over 64 MiB");
        heavy.truncate(2);
        assert!(ItemClientMessage::decode(&manifest(&heavy)).is_ok(), "2 x 30 MiB is under it");
        // A count the rest of the message cannot hold, with nothing allocated for it.
        assert!(ItemClientMessage::decode(&[0xC0, 24]).is_err());
        assert!(ItemServerMessage::decode(&[0xC0, 1, 0, 0, 0, 0, 0, 0, 0, 24]).is_err());
    }

    #[test]
    fn a_game_from_before_big_items_is_told_of_the_small_ones() {
        let mut items = refs(7);
        for (item, size) in items.iter_mut().zip([SMALL_ITEM + 1, SMALL_ITEM, SMALL_ITEM, SMALL_ITEM, SMALL_ITEM - 1, 2, 1]) {
            item.size = size;
        }
        let told = small_items(&items);
        assert_eq!(told.iter().map(|item| item.size).collect::<Vec<_>>(), [SMALL_ITEM, SMALL_ITEM, SMALL_ITEM, SMALL_ITEM - 1, 1]);
        assert_eq!(small_items(&told), told, "nothing else is left out");
    }

    #[test]
    fn a_mesh_has_200_000_triangles_and_300_000_points_at_most() {
        let sized = |vertices: u32, indices: u32| {
            let mut item = Item::skinned();
            item.meshes = vec![Mesh { vertices, indices, ..Mesh::new(0, 0) }];
            check_item(&item.bytes())
        };
        assert_eq!(sized(300_000, 600_000), Ok(()));
        assert!(sized(300_001, 600_000).is_err(), "points");
        assert!(sized(300_000, 600_003).is_err(), "triangles");
    }

    #[test]
    fn a_chunk_over_a_limit_is_refused() {
        let chunk = |offset: u32, data: Vec<u8>| ItemClientMessage::Chunk { hash: hash(1), offset, data }.encode();
        assert!(ItemClientMessage::decode(&chunk(0, Vec::new())).is_err(), "empty");
        assert!(ItemClientMessage::decode(&chunk(0, vec![0; CHUNK + 1])).is_err(), "larger than a chunk");
        assert!(ItemClientMessage::decode(&chunk(MAX_ITEM + 1, vec![0; 1])).is_err(), "offset past the largest item");
        let server = |total: u32, offset: u32, data: Vec<u8>| ItemServerMessage::Chunk { hash: hash(1), total, offset, data }.encode();
        assert!(ItemServerMessage::decode(&server(10, 5, vec![0; 6])).is_err(), "past its total");
        assert!(ItemServerMessage::decode(&server(10, 5, vec![0; 5])).is_ok());
        assert!(ItemServerMessage::decode(&server(MAX_ITEM + 1, 0, vec![0; 5])).is_err(), "total over the largest item");
        assert!(ItemServerMessage::decode(&server(10, 0, Vec::new())).is_err(), "empty");
        assert!(ItemServerMessage::decode(&server(0, 0, vec![1])).is_err(), "zero total");
    }

    #[test]
    fn trailing_bytes_and_unknown_tags_are_refused() {
        for message in [
            ItemClientMessage::Manifest(refs(2)).encode(),
            ItemClientMessage::Request { hash: hash(1) }.encode(),
            ItemClientMessage::Chunk { hash: hash(1), offset: 0, data: vec![1, 2] }.encode(),
        ] {
            let mut longer = message.clone();
            longer.push(0);
            assert!(ItemClientMessage::decode(&longer).is_err());
            assert!(ItemClientMessage::decode(&message[..message.len() - 1]).is_err(), "truncated");
        }
        for message in [
            ItemServerMessage::Upload { hash: hash(1) }.encode(),
            ItemServerMessage::Unavailable { hash: hash(1) }.encode(),
            ItemServerMessage::Manifest { user_id: 1, items: refs(1) }.encode(),
            ItemServerMessage::Chunk { hash: hash(1), total: 2, offset: 0, data: vec![1] }.encode(),
        ] {
            let mut longer = message;
            longer.push(0);
            assert!(ItemServerMessage::decode(&longer).is_err());
        }
        assert!(ItemClientMessage::decode(&[0xC3]).is_err(), "the server's Unavailable is not a client message");
        assert!(ItemClientMessage::decode(&[0xC9]).is_err());
        assert!(ItemServerMessage::decode(&[0xC4]).is_err());
        assert!(ItemClientMessage::decode(&[]).is_err());
    }

    #[test]
    fn a_minimal_and_a_skinned_item_pass() {
        assert_eq!(check_item(&Item::minimal().bytes()), Ok(()));
        assert_eq!(check_item(&Item::skinned().bytes()), Ok(()));
        let mut full = Item::minimal();
        full.flags = 0x3F & !(1 << 3);
        full.textures = (0..6).map(|role| Texture { role, format: 3, width: 1024, height: 8, data_len: 256 * 2 * 16 }).collect();
        full.meshes = vec![Mesh::new(1, 1)];
        full.name = Vec::new();
        full.slot = Vec::new();
        full.location = Vec::new();
        assert_eq!(check_item(&full.bytes()), Ok(()));
    }

    fn refused(edit: impl FnOnce(&mut Item)) -> bool {
        let mut item = Item::minimal();
        edit(&mut item);
        check_item(&item.bytes()).is_err()
    }

    fn refused_skinned(edit: impl FnOnce(&mut Item)) -> bool {
        let mut item = Item::skinned();
        edit(&mut item);
        check_item(&item.bytes()).is_err()
    }

    #[test]
    fn an_item_that_breaks_a_header_rule_is_refused() {
        assert!(refused(|item| item.magic = *b"S3CJ"));
        assert!(refused(|item| item.version = 2));
        assert!(refused(|item| item.version = 0));
        assert!(refused(|item| item.flags = 1 << 6));
        assert!(refused(|item| item.flags = 0x8000));
        assert!(refused(|item| item.pack = Vec::new()));
        assert!(refused(|item| item.pack = vec![b'a'; 65]));
        assert!(refused(|item| item.pack = b"pack 1".to_vec()));
        assert!(refused(|item| item.pack = b"pack(1)".to_vec()));
        assert!(refused(|item| item.key = Vec::new()));
        assert!(refused(|item| item.key = vec![b'a'; 129]));
        assert!(refused(|item| item.key = b"Shirt/01".to_vec()));
        assert!(refused(|item| item.name = vec![b'a'; 65]));
        assert!(refused(|item| item.name = b"say \"hi\"".to_vec()));
        assert!(refused(|item| item.name = b"back\\slash".to_vec()));
        assert!(refused(|item| item.name = vec![0x7F]));
        assert!(refused(|item| item.name = vec![0x1F]));
        assert!(refused(|item| item.slot = vec![b'a'; 33]));
        assert!(refused(|item| item.slot = b"top1".to_vec()));
        assert!(refused(|item| item.location = vec![b'a'; 33]));
        assert!(refused(|item| item.location = b"Upper".to_vec()));
        assert!(refused(|item| item.location = b"up-per".to_vec()));
    }

    #[test]
    fn an_item_that_breaks_a_cloth_or_texture_rule_is_refused() {
        assert!(refused(|item| item.cloth = f32::NAN));
        assert!(refused(|item| item.cloth = f32::INFINITY));
        assert!(refused(|item| item.cloth = -0.01));
        assert!(refused(|item| item.cloth = 0.51));
        assert!(!refused(|item| item.cloth = 0.5));
        assert!(refused(|item| item.textures = (0..7).map(|_| Texture::bc1(0, 4, 4)).collect()));
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 4, 4), Texture::bc1(0, 4, 4)]), "a role twice");
        assert!(refused(|item| item.textures = vec![Texture::bc1(6, 4, 4)]), "an unknown role");
        assert!(refused(|item| item.textures[0].format = 2));
        assert!(refused(|item| item.textures[0].format = 0));
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 6, 4)]), "not a power of two");
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 4, 12)]));
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 2, 4)]), "too small");
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 4, 0)]));
        assert!(refused(|item| item.textures = vec![Texture::bc1(0, 2048, 4)]), "too big");
        assert!(refused(|item| item.textures[0].data_len -= 1), "data one byte short");
        assert!(refused(|item| item.textures[0].data_len += 1), "data one byte long");
        assert!(refused(|item| item.textures[0].format = 3), "BC3 data of a BC1 size");
        assert!(refused(|item| item.textures = vec![Texture::bc1(1, 4, 4)]), "no image role");
        assert!(refused(|item| item.textures = Vec::new()));
    }

    #[test]
    fn an_item_that_breaks_a_mesh_rule_is_refused() {
        assert!(refused_skinned(|item| item.meshes.push(Mesh::new(0, 0))), "three meshes");
        assert!(refused_skinned(|item| item.meshes[1].role = 0), "a role twice");
        assert!(refused_skinned(|item| item.meshes[1].role = 2));
        assert!(refused_skinned(|item| item.meshes[0].vertices = 0));
        assert!(refused_skinned(|item| item.meshes[0].indices = 0));
        assert!(refused_skinned(|item| item.meshes[0].indices = 4), "not a multiple of three");
        assert!(refused_skinned(|item| item.meshes[0].positions = f32::NAN));
        assert!(refused_skinned(|item| item.meshes[0].positions = f32::INFINITY));
        assert!(refused_skinned(|item| item.meshes[0].positions = 8.5));
        assert!(refused_skinned(|item| item.meshes[0].positions = -8.5));
        assert!(!refused_skinned(|item| item.meshes[0].positions = -8.0));
        assert!(refused_skinned(|item| item.meshes[0].normals = 2.5));
        assert!(refused_skinned(|item| item.meshes[0].uvs = 65.0));
        assert!(refused_skinned(|item| item.meshes[0].uvs = f32::NEG_INFINITY));
        assert!(refused_skinned(|item| item.meshes[1].joint_index = 2), "joint 2 of 2");
        assert!(refused_skinned(|item| item.meshes[1].weight = 1.5));
        assert!(refused_skinned(|item| item.meshes[1].weight = -0.1));
        assert!(refused_skinned(|item| item.meshes[1].weight = f32::NAN));
        assert!(refused_skinned(|item| item.meshes[0].index = 3), "index at the vertex count");
        assert!(refused_skinned(|item| item.meshes[1].joints[0] = Vec::new()), "an empty joint name");
        assert!(refused_skinned(|item| item.meshes[1].joints[0] = vec![b'a'; 49]));
        assert!(refused_skinned(|item| item.meshes[1].joints[0] = b"a b".to_vec()));
        assert!(!refused_skinned(|item| item.textures = vec![Texture::bc1(0, 4, 4)]), "a wear style may carry a texture too");
        assert!(refused_skinned(|item| drop(item.meshes.remove(0))), "a wear style without a mesh of role 0");
        assert!(refused_skinned(|item| item.flags = 0), "not a wear style, no image");
    }

    #[test]
    fn an_item_with_a_trailing_byte_is_refused() {
        assert!(refused(|item| item.trailing = vec![0]));
        assert!(refused_skinned(|item| item.trailing = vec![0]));
    }

    #[test]
    fn a_huge_declared_size_is_refused_before_anything_is_read() {
        let mut item = Item::skinned();
        item.meshes = vec![Mesh::new(0, 0)];
        let mut bytes = item.bytes();
        // The vertex count field of the only mesh follows its role and joint count.
        let at = bytes.len() - (3 * 3 * 4 * 2 + 3 * 2 * 4 + 3 * 4) - 8;
        bytes[at..at + 4].copy_from_slice(&65_535_u32.to_le_bytes());
        assert!(check_item(&bytes).is_err());
    }

    #[test]
    fn an_item_cut_short_anywhere_fails_without_panicking() {
        for item in [Item::minimal(), Item::skinned()] {
            let bytes = item.bytes();
            assert_eq!(check_item(&bytes), Ok(()));
            for length in 0..bytes.len() {
                assert!(check_item(&bytes[..length]).is_err(), "cut at {length}");
            }
        }
    }
}

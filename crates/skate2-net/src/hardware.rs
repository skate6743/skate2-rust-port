//! The hardware IDs a game signs in with (PC port addition), which the server's hardware bans hold
//! ([`crate::moderation::HardwareBans`]). Each is read from the machine, passed over when it is a
//! placeholder that firmware or a virtual machine gives many machines alike, and sent only as its
//! digest: HMAC-SHA-256 under a key of this game's own, over what it was read from and its value.
//! The server never learns a serial number, and no other program's IDs of the machine match these.
//! The digests travel in the sign-in (`ClientMessage::Hello`), inside the session's encryption; the
//! server takes no sign-in without them ([`flaw`]).
//!
//! What is read:
//! - Windows: the installation's `MachineGuid`; from the firmware's SMBIOS table, which Windows
//!   keeps in the registry readable without administrator rights, the system UUID, the system's
//!   serial number and the baseboard's serial number.
//! - Linux: `/etc/machine-id`; the SMBIOS values where `/sys/class/dmi/id` lets the player read
//!   them (most systems keep them for root alone); the fixed ATA and NVMe disks' model and serial
//!   numbers (`/dev/disk/by-id`).
//! - macOS: the platform device's UUID and serial number, as `ioreg` prints them.
//!
//! What is not: network adapters' MAC addresses (a setting changes them, and VPNs and docks come
//! and go), the processor and graphics card (a model, shared by every machine with one), volume
//! serial numbers (a format changes them) and removable drives (they move between machines).

use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// The most IDs one sign-in carries.
pub const MAX_IDS: usize = 16;
/// An ID's digest's bytes.
pub const DIGEST_BYTES: usize = 32;

/// The fewest different bytes a digest holds: 32 random bytes hold about 30, and fewer than this
/// never in practice.
const DIGEST_VARIETY: usize = 16;

/// The key the IDs are hashed under, this game's alone.
const KEY: &[u8] = b"skate2-pc hardware id v1";

/// What an ID was read from.
pub mod kind {
    /// Windows' `MachineGuid`, Linux's `/etc/machine-id`: made as the system was installed.
    pub const MACHINE_ID: u8 = 1;
    /// SMBIOS's system UUID (structure type 1).
    pub const SYSTEM_UUID: u8 = 2;
    /// SMBIOS's system serial number (type 1).
    pub const SYSTEM_SERIAL: u8 = 3;
    /// SMBIOS's baseboard serial number (type 2).
    pub const BOARD_SERIAL: u8 = 4;
    /// A fixed disk's model and serial number.
    pub const DISK: u8 = 5;

    /// The kind's name, for the server's console.
    #[must_use]
    pub const fn name(kind: u8) -> &'static str {
        match kind {
            MACHINE_ID => "machine id",
            SYSTEM_UUID => "system UUID",
            SYSTEM_SERIAL => "system serial number",
            BOARD_SERIAL => "baseboard serial number",
            DISK => "disk",
            _ => "unknown",
        }
    }
}

/// One hardware ID as it travels: what it was read from, and its digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HardwareId {
    pub kind: u8,
    pub digest: [u8; DIGEST_BYTES],
}

impl HardwareId {
    /// The ID of `value`, read from `kind`: the digest of the kind and the value as
    /// [`normalize`] gives it.
    #[must_use]
    pub fn of(kind: u8, value: &str) -> Self {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(KEY).expect("HMAC takes a key of any length");
        mac.update(&[kind]);
        mac.update(normalize(value).as_bytes());
        let mut digest = [0; DIGEST_BYTES];
        digest.copy_from_slice(&mac.finalize().into_bytes());
        Self { kind, digest }
    }
}

/// What is wrong with the hardware IDs a game signed in with, for the server's console; `None` for
/// IDs as [`local`] gives them. A digest made up at random passes: only the machine it came from
/// could tell.
#[must_use]
pub fn flaw(ids: &[HardwareId]) -> Option<&'static str> {
    if ids.is_empty() {
        Some("no hardware IDs")
    } else if ids.iter().any(|id| !(kind::MACHINE_ID..=kind::DISK).contains(&id.kind)) {
        Some("a hardware ID of an unknown kind")
    } else if ids.iter().map(|id| id.digest).collect::<BTreeSet<_>>().len() < ids.len() {
        Some("the same hardware ID twice")
    } else if ids.iter().any(|id| id.digest.iter().collect::<BTreeSet<_>>().len() < DIGEST_VARIETY) {
        Some("a hardware ID that is no digest")
    } else {
        None
    }
}

/// A digest in lowercase hexadecimal, as the ban list holds it.
#[must_use]
pub fn hex(digest: &[u8; DIGEST_BYTES]) -> String {
    digest.iter().fold(String::with_capacity(DIGEST_BYTES * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A digest from its hexadecimal, either case.
#[must_use]
pub fn from_hex(text: &str) -> Option<[u8; DIGEST_BYTES]> {
    let text = text.trim().as_bytes();
    if text.len() != DIGEST_BYTES * 2 || !text.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut digest = [0; DIGEST_BYTES];
    for (byte, pair) in digest.iter_mut().zip(text.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(digest)
}

/// A value as it is hashed: NULs dropped, white space around it left out and each run inside it
/// one space, letters in uppercase.
fn normalize(value: &str) -> String {
    let value: String = value.chars().filter(|&character| character != '\0').collect();
    value.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase()
}

/// Whether a serial number tells one machine from another: not a placeholder firmware leaves
/// ("To be filled by O.E.M.", "Default string", "System Serial Number", "0123456789",
/// "00000000"), and of at least 4 letters or digits, 3 of them different.
#[must_use]
pub fn real_serial(value: &str) -> bool {
    const HOLDS: [&str; 17] = [
        "tobefilled",
        "filledbyoem",
        "defaultstring",
        "serialnumber",
        "systemserial",
        "chassisserial",
        "baseboardserial",
        "productname",
        "notspecified",
        "notapplicable",
        "notavailable",
        "notsupported",
        "noassettag",
        "unknown",
        "invalid",
        "default",
        "none",
    ];
    const RUNS: &str = "0123456789abcdefghijklmnopqrstuvwxyz";
    let squashed: String = value.chars().filter(char::is_ascii_alphanumeric).map(|character| character.to_ascii_lowercase()).collect();
    let different = squashed.bytes().collect::<BTreeSet<u8>>().len();
    let reversed: String = squashed.chars().rev().collect();
    squashed.len() >= 4
        && different >= 3
        && !HOLDS.iter().any(|placeholder| squashed.contains(placeholder))
        && !RUNS.contains(&squashed)
        && !RUNS.contains(&reversed)
        && !["empty", "null", "system", "string", "serial", "oemoem"].contains(&squashed.as_str())
}

/// Whether a system UUID tells one machine from another: not all one byte (`00…`, `FF…`), not the
/// counting pattern many boards share (`03000200-0400-0500-0006-000700080009`, every byte below
/// 16), and of at least 4 different bytes.
#[must_use]
pub fn real_uuid(bytes: &[u8; 16]) -> bool {
    bytes.iter().collect::<BTreeSet<_>>().len() >= 4 && !bytes.iter().all(|&byte| byte < 0x10)
}

/// Whether a machine id is one: at least 16 hexadecimal digits, not all one digit.
#[must_use]
pub fn real_machine_id(value: &str) -> bool {
    let digits: Vec<u8> = value.bytes().filter(u8::is_ascii_hexdigit).map(|digit| digit.to_ascii_lowercase()).collect();
    digits.len() >= 16 && digits.iter().collect::<BTreeSet<_>>().len() > 1
}

/// A UUID's 16 bytes from its text (32 hexadecimal digits, dashes between them or not).
#[must_use]
pub fn uuid_bytes(text: &str) -> Option<[u8; 16]> {
    let digits: Vec<u8> = text.trim().bytes().filter(|&byte| byte != b'-').collect();
    if digits.len() != 32 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut bytes = [0; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}

/// A system UUID as SMBIOS holds it, in its text (the text Linux gives in `product_uuid`): from
/// SMBIOS 2.6 the first three fields are little-endian.
fn uuid_text(bytes: &[u8; 16], version: (u8, u8)) -> String {
    let mut ordered = *bytes;
    if version >= (2, 6) {
        ordered[0..4].reverse();
        ordered[4..6].reverse();
        ordered[6..8].reverse();
    }
    let mut text = String::with_capacity(36);
    for (index, byte) in ordered.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The IDs an SMBIOS table holds, the placeholders passed over: the system UUID and serial number
/// (structure type 1) and the first baseboard's serial number (type 2). `version`: the table's
/// SMBIOS version, major and minor.
#[must_use]
pub fn smbios_ids(table: &[u8], version: (u8, u8)) -> Vec<HardwareId> {
    let mut ids = Vec::new();
    let mut board = false;
    let mut at = 0;
    while let Some(&[structure, length, ..]) = table.get(at..at + 4) {
        let length = usize::from(length);
        let Some(formatted) = table.get(at..at + length).filter(|_| length >= 4) else { break };
        // The structure's strings follow its formatted part, each ended by a NUL and the set by
        // another.
        let start = at + length;
        let Some(end) = table.get(start..).and_then(|rest| rest.windows(2).position(|pair| pair == [0, 0])) else { break };
        let strings = &table[start..start + end];
        let string = |offset: usize| -> Option<String> {
            let index = usize::from(*formatted.get(offset)?);
            let text = strings.split(|&byte| byte == 0).nth(index.checked_sub(1)?)?;
            Some(String::from_utf8_lossy(text).into_owned())
        };
        match structure {
            1 => {
                if let Some(serial) = string(0x07).filter(|serial| real_serial(serial)) {
                    ids.push(HardwareId::of(kind::SYSTEM_SERIAL, &serial));
                }
                if let Some(uuid) = formatted.get(0x08..0x18).and_then(|uuid| <[u8; 16]>::try_from(uuid).ok()).filter(real_uuid) {
                    ids.push(HardwareId::of(kind::SYSTEM_UUID, &uuid_text(&uuid, version)));
                }
            }
            2 if !board => {
                board = true;
                if let Some(serial) = string(0x07).filter(|serial| real_serial(serial)) {
                    ids.push(HardwareId::of(kind::BOARD_SERIAL, &serial));
                }
            }
            127 => break,
            _ => {}
        }
        at = start + end + 2;
    }
    ids
}

/// Whether a `/dev/disk/by-id` name is a whole fixed disk's: an ATA or NVMe disk, not one of its
/// partitions, and not a virtual machine's disk, whose serial number many machines share.
#[must_use]
pub fn fixed_disk_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("ata-") || lower.starts_with("nvme-")) && !lower.contains("-part") && !["qemu", "vmware", "virtual"].iter().any(|word| lower.contains(word))
}

/// The IDs in what `ioreg` prints of a Mac's platform device, a `"name" = "value"` line each: its
/// hardware UUID and its serial number.
#[cfg(any(target_os = "macos", test))]
fn ioreg_ids(text: &str) -> Vec<HardwareId> {
    let value = |name: &str| text.lines().find_map(|line| line.trim().strip_prefix('"')?.strip_prefix(name)?.strip_prefix("\" = \"")?.strip_suffix('"'));
    let mut ids = Vec::new();
    if let Some(uuid) = value("IOPlatformUUID").filter(|uuid| uuid_bytes(uuid).is_some_and(|bytes| real_uuid(&bytes))) {
        ids.push(HardwareId::of(kind::SYSTEM_UUID, uuid));
    }
    if let Some(serial) = value("IOPlatformSerialNumber").filter(|serial| real_serial(serial)) {
        ids.push(HardwareId::of(kind::SYSTEM_SERIAL, serial));
    }
    ids
}

/// This machine's hardware IDs, read once: at most [`MAX_IDS`], no digest twice.
#[must_use]
pub fn local() -> Vec<HardwareId> {
    static LOCAL: OnceLock<Vec<HardwareId>> = OnceLock::new();
    LOCAL
        .get_or_init(|| {
            let mut seen = BTreeSet::new();
            let mut ids = read();
            ids.retain(|id| seen.insert(id.digest));
            ids.truncate(MAX_IDS);
            ids
        })
        .clone()
}

#[cfg(windows)]
fn read() -> Vec<HardwareId> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut ids = Vec::new();
    if let Ok(guid) = machine.open_subkey(r"SOFTWARE\Microsoft\Cryptography").and_then(|key| key.get_value::<String, _>("MachineGuid"))
        && real_machine_id(&guid)
    {
        ids.push(HardwareId::of(kind::MACHINE_ID, &guid));
    }
    // `RawSMBIOSData`: the calling method, the SMBIOS major and minor version, the DMI revision,
    // the table's length (32 bits, little-endian), then the table.
    if let Ok(value) = machine.open_subkey(r"SYSTEM\CurrentControlSet\Services\mssmbios\Data").and_then(|key| key.get_raw_value("SMBiosData")) {
        let data: &[u8] = &value.bytes;
        if let (Some(&major), Some(&minor), Some(length), Some(table)) =
            (data.get(1), data.get(2), data.get(4..8).and_then(|length| <[u8; 4]>::try_from(length).ok()), data.get(8..))
        {
            let length = usize::try_from(u32::from_le_bytes(length)).unwrap_or(usize::MAX).min(table.len());
            ids.extend(smbios_ids(&table[..length], (major, minor)));
        }
    }
    ids
}

#[cfg(target_os = "linux")]
fn read() -> Vec<HardwareId> {
    let text = |path: &str| std::fs::read_to_string(path).ok().map(|text| text.trim().to_owned());
    let mut ids = Vec::new();
    if let Some(id) = text("/etc/machine-id").or_else(|| text("/var/lib/dbus/machine-id")).filter(|id| real_machine_id(id)) {
        ids.push(HardwareId::of(kind::MACHINE_ID, &id));
    }
    if let Some(uuid) = text("/sys/class/dmi/id/product_uuid").filter(|uuid| uuid_bytes(uuid).is_some_and(|bytes| real_uuid(&bytes))) {
        ids.push(HardwareId::of(kind::SYSTEM_UUID, &uuid));
    }
    for (path, kind) in [("/sys/class/dmi/id/product_serial", kind::SYSTEM_SERIAL), ("/sys/class/dmi/id/board_serial", kind::BOARD_SERIAL)] {
        if let Some(serial) = text(path).filter(|serial| real_serial(serial)) {
            ids.push(HardwareId::of(kind, &serial));
        }
    }
    let mut disks: Vec<String> = std::fs::read_dir("/dev/disk/by-id")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let device = std::fs::read_link(entry.path()).ok()?.file_name()?.to_str()?.to_owned();
            let removable = std::fs::read_to_string(format!("/sys/block/{device}/removable")).ok()?;
            (fixed_disk_name(&name) && removable.trim() == "0").then_some(name)
        })
        .collect();
    disks.sort();
    ids.extend(disks.iter().map(|name| HardwareId::of(kind::DISK, name)));
    ids
}

/// By its full path, so that no other program named `ioreg` on the player's `PATH` answers.
#[cfg(target_os = "macos")]
fn read() -> Vec<HardwareId> {
    std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .map_or_else(|_| Vec::new(), |output| ioreg_ids(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn read() -> Vec<HardwareId> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    /// An SMBIOS structure: its type, its formatted part after the 4-byte header, its strings.
    fn structure(kind: u8, formatted: &[u8], strings: &[&str]) -> Vec<u8> {
        let mut bytes = vec![kind, u8::try_from(formatted.len() + 4).unwrap(), 0x00, 0x01];
        bytes.extend_from_slice(formatted);
        for string in strings {
            bytes.extend_from_slice(string.as_bytes());
            bytes.push(0);
        }
        if strings.is_empty() {
            bytes.push(0);
        }
        bytes.push(0);
        bytes
    }

    /// A type 1 structure's formatted part: manufacturer, product, version and serial strings 1
    /// to 4, then the UUID.
    fn system(uuid: [u8; 16]) -> Vec<u8> {
        let mut formatted = vec![1, 2, 3, 4];
        formatted.extend_from_slice(&uuid);
        formatted.extend_from_slice(&[6, 5, 6]);
        formatted
    }

    const UUID: [u8; 16] = [0x44, 0x45, 0x4c, 0x4c, 0x37, 0x00, 0x10, 0x4d, 0x80, 0x52, 0xb4, 0xc0, 0x4f, 0x4d, 0x31, 0x32];

    #[test]
    fn the_digest_is_keyed_normalized_and_kept_apart_by_kind() {
        let id = HardwareId::of(kind::BOARD_SERIAL, "  pf2abc\u{0}12 \t x ");
        assert_eq!(id, HardwareId::of(kind::BOARD_SERIAL, "PF2ABC12 X"), "case, NULs and white space are passed over");
        assert_ne!(id.digest, HardwareId::of(kind::SYSTEM_SERIAL, "PF2ABC12 X").digest, "the same text read from elsewhere is another ID");
        assert_ne!(id.digest[..], Sha256::digest(b"PF2ABC12 X")[..], "not a bare hash of the value");
        assert_eq!(from_hex(&hex(&id.digest)), Some(id.digest));
        assert_eq!(from_hex(&hex(&id.digest).to_uppercase()), Some(id.digest));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex(&"g".repeat(64)), None);
    }

    #[test]
    fn placeholders_are_no_ids() {
        for placeholder in [
            "To be filled by O.E.M.",
            "Default string",
            "System Serial Number",
            "Base Board Serial Number",
            "Chassis Serial Number",
            "Not Specified",
            "N/A",
            "None",
            "0123456789",
            "123456789",
            "987654321",
            "00000000",
            "FFFFFFFFFFFF",
            "........",
            "OEM",
            "Unknown",
            "INVALID",
            "  ",
            "1212",
        ] {
            assert!(!real_serial(placeholder), "{placeholder:?}");
        }
        for serial in ["PF2ABC12", "/7XJ2K12/CN1296317T00RS/", "MBX-1H5T9", "S467NX0M123456", "W1N4A0"] {
            assert!(real_serial(serial), "{serial:?}");
        }
        assert!(!real_uuid(&[0; 16]));
        assert!(!real_uuid(&[0xff; 16]));
        assert!(!real_uuid(&uuid_bytes("03000200-0400-0500-0006-000700080009").unwrap()));
        assert!(!real_uuid(&uuid_bytes("00020003-0004-0005-0006-000700080009").unwrap()));
        assert!(real_uuid(&UUID));
        assert!(real_uuid(&uuid_bytes("00000000-0000-0000-0000-ac1f6b123456").unwrap()), "a board that puts its MAC address in it");
        assert!(real_machine_id("3f2a9c0e7b2d4a6f8e1d5c3b2a190807"));
        assert!(real_machine_id("{6BA7B810-9DAD-11D1-80B4-00C04FD430C8}"));
        assert!(!real_machine_id("00000000-0000-0000-0000-000000000000"));
        assert!(!real_machine_id("abc"));
    }

    #[test]
    fn an_smbios_table_gives_the_system_uuid_and_serials() {
        let mut table = structure(0, &[1, 2, 0, 3], &["Vendor", "1.0", "01/01/2020"]);
        table.extend(structure(1, &system(UUID), &["Maker", "Model", "1.0", "PF2ABC12", "SKU", "Family"]));
        table.extend(structure(2, &[1, 2, 3, 4], &["Maker", "Board", "1.0", "MBX-1H5T9"]));
        table.extend(structure(2, &[1, 2, 3, 4], &["Maker", "Board", "1.0", "SECOND-BOARD-1"]));
        table.extend(structure(127, &[], &[]));
        table.extend(structure(2, &[1, 2, 3, 4], &["After", "The", "End", "NEVER-READ-9"]));
        let ids = smbios_ids(&table, (3, 4));
        assert_eq!(
            ids,
            [
                HardwareId::of(kind::SYSTEM_SERIAL, "PF2ABC12"),
                HardwareId::of(kind::SYSTEM_UUID, "4C4C4544-0037-4D10-8052-B4C04F4D3132"),
                HardwareId::of(kind::BOARD_SERIAL, "MBX-1H5T9"),
            ]
        );
        assert_eq!(uuid_text(&UUID, (2, 5)), "44454c4c-3700-104d-8052-b4c04f4d3132", "before 2.6 the bytes are in order");
    }

    #[test]
    fn an_smbios_table_s_placeholders_and_breaks_give_nothing() {
        let mut table = structure(1, &system([0xff; 16]), &["Maker", "Model", "1.0", "To be filled by O.E.M."]);
        table.extend(structure(2, &[1, 2, 3, 0], &["Maker", "Board", "1.0"]));
        assert_eq!(smbios_ids(&table, (3, 0)), [], "placeholders, and a serial string index of 0");
        let whole = structure(1, &system(UUID), &["Maker", "Model", "1.0", "PF2ABC12"]);
        for cut in 0..whole.len() - 1 {
            let ids = smbios_ids(&whole[..cut], (3, 0));
            assert!(ids.is_empty(), "a structure cut short at {cut} gives nothing");
        }
        assert_eq!(smbios_ids(&structure(1, &[1, 2], &["A", "B"]), (3, 0)), [], "a type 1 too short for its serial and UUID");
        assert_eq!(smbios_ids(&[1, 2, 0, 0, 0, 0], (3, 0)), [], "a length under the header's");
    }

    #[test]
    fn only_whole_fixed_disks_count() {
        for name in ["ata-Samsung_SSD_860_EVO_500GB_S3Z1NB0K123456X", "nvme-Samsung_SSD_970_EVO_Plus_1TB_S4EWNX0N123456", "nvme-eui.0025385b71b07e2f"] {
            assert!(fixed_disk_name(name), "{name}");
        }
        for name in [
            "ata-Samsung_SSD_860_EVO_500GB_S3Z1NB0K123456X-part1",
            "usb-SanDisk_Cruzer_Blade_4C530001-0:0",
            "mmc-SD32G_0x1234abcd",
            "wwn-0x5002538e40a1b2c3",
            "ata-QEMU_HARDDISK_QM00001",
            "nvme-VMware_Virtual_NVMe_Disk_VMware_NVME_0000",
            "scsi-0QEMU_QEMU_HARDDISK_drive-scsi0",
            "dm-uuid-LVM-abc",
        ] {
            assert!(!fixed_disk_name(name), "{name}");
        }
    }

    #[test]
    fn a_mac_s_platform_device_gives_its_uuid_and_serial() {
        let text = "+-o J316sAP  <class IOPlatformExpertDevice, id 0x100000226, registered, matched, active>\n    {\n      \"IOPlatformSerialNumber\" = \"C02XK1ABJG5H\"\n      \"IOPlatformUUID\" = \"4C4C4544-0037-4D10-8052-B4C04F4D3132\"\n      \"manufacturer\" = <\"Apple Inc.\">\n    }\n";
        assert_eq!(ioreg_ids(text), [HardwareId::of(kind::SYSTEM_UUID, "4C4C4544-0037-4D10-8052-B4C04F4D3132"), HardwareId::of(kind::SYSTEM_SERIAL, "C02XK1ABJG5H")]);
        assert_eq!(ioreg_ids("\"IOPlatformUUID\" = \"00000000-0000-0000-0000-000000000000\"\n\"IOPlatformSerialNumber\" = \"0\""), []);
        assert_eq!(ioreg_ids(""), []);
    }

    #[test]
    fn only_ids_a_game_could_have_read_have_no_flaw() {
        let ids = [HardwareId::of(kind::MACHINE_ID, "3f2a9c0e7b2d4a6f8e1d5c3b2a190807"), HardwareId::of(kind::BOARD_SERIAL, "MBX-1H5T9")];
        assert_eq!(flaw(&ids), None);
        assert_eq!(flaw(&ids[..1]), None);
        assert_eq!(flaw(&[]), Some("no hardware IDs"));
        for kind in [0, kind::DISK + 1, u8::MAX] {
            assert_eq!(flaw(&[ids[0], HardwareId { kind, ..ids[1] }]), Some("a hardware ID of an unknown kind"));
        }
        assert_eq!(flaw(&[ids[0], ids[1], ids[0]]), Some("the same hardware ID twice"));
        assert_eq!(flaw(&[ids[0], HardwareId { kind: kind::DISK, ..ids[0] }]), Some("the same hardware ID twice"), "under another kind too");
        let mut patterned = [0; DIGEST_BYTES];
        assert_eq!(flaw(&[HardwareId { digest: patterned, ..ids[0] }]), Some("a hardware ID that is no digest"));
        for (index, byte) in patterned.iter_mut().enumerate() {
            *byte = u8::try_from(index % 8).unwrap();
        }
        assert_eq!(flaw(&[ids[0], HardwareId { digest: patterned, ..ids[1] }]), Some("a hardware ID that is no digest"));
    }

    /// The server takes this machine's sign-in: on every system a release is built for, the game
    /// reads at least one ID.
    #[test]
    fn this_machine_s_ids_are_few_and_read_once() {
        let ids = local();
        assert_eq!(flaw(&ids), None);
        assert!(ids.len() <= MAX_IDS);
        assert_eq!(ids.iter().map(|id| id.digest).collect::<BTreeSet<_>>().len(), ids.len(), "no digest twice");
        assert_eq!(local(), ids);
    }
}

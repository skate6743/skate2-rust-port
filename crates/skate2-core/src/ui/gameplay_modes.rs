//! PC port addition: Physics Settings and Weather Settings as the game follows them at once.
//! Options publishes the rows here; the simulation, renderer and mixer read one atomic word, so
//! a mode that is off costs nothing beyond that read.
pub use skate2_formats::skater_profile::{Difficulty, OffboardPhysics, PcGameplayModes, PhysicsMode, RAIN_VOLUME_STEPS, Weather};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

/// The modes packed a byte each: physics, difficulty, weather, then rain volume with Puddle
/// Physics in its top bit.
static MODES: AtomicU32 = AtomicU32::new(pack(PcGameplayModes {
    physics: PhysicsMode::Skate2,
    difficulty: Difficulty::Normal,
    weather: Weather::Vanilla,
    rain_volume: RAIN_VOLUME_STEPS,
    puddle_physics: false,
    online_speed: false,
    shuv_bounce: false,
    offboard_physics: OffboardPhysics::Same,
    object_dropper: false,
}));
/// Online Speed, beside the packed word (whose bits are all in use).
static ONLINE_SPEED: AtomicBool = AtomicBool::new(false);
/// Pre-patch Shuvit Bounce, beside the packed word. Off (TU3's selection) until Options
/// publishes the profile's rows, and in tests, which never publish.
static SHUV_BOUNCE: AtomicBool = AtomicBool::new(false);
/// Off-board Physics, beside the packed word: `OffboardPhysics` as its byte.
static OFFBOARD_PHYSICS: AtomicU8 = AtomicU8::new(OffboardPhysics::Same as u8);
/// Object Dropper, beside the packed word.
static OBJECT_DROPPER: AtomicBool = AtomicBool::new(false);

const fn pack(modes: PcGameplayModes) -> u32 {
    modes.physics as u32 | (modes.difficulty as u32) << 8 | (modes.weather as u32) << 16 | (modes.rain_volume as u32) << 24
        | (modes.puddle_physics as u32) << 31
}

/// The rows' values, which the game follows from the next frame.
pub fn publish(mut modes: PcGameplayModes) {
    if let Some((weather, 0)) = diagnostic_weather() {
        modes.weather = weather;
    }
    if let Some((physics, difficulty)) = diagnostic_physics() {
        modes.physics = physics;
        modes.difficulty = difficulty.unwrap_or(modes.difficulty);
    }
    if let Some(shuv_bounce) = diagnostic_shuv_bounce() {
        modes.shuv_bounce = shuv_bounce;
    }
    if let Some(offboard) = diagnostic_offboard_physics() {
        modes.offboard_physics = offboard;
    }
    if let Some(dropper) = diagnostic_object_dropper() {
        modes.object_dropper = dropper;
    }
    if cfg!(not(test)) {
        MODES.store(pack(modes), Ordering::Relaxed);
        ONLINE_SPEED.store(modes.online_speed, Ordering::Relaxed);
        SHUV_BOUNCE.store(modes.shuv_bounce, Ordering::Relaxed);
        OFFBOARD_PHYSICS.store(modes.offboard_physics as u8, Ordering::Relaxed);
        OBJECT_DROPPER.store(modes.object_dropper, Ordering::Relaxed);
    }
}

/// `SKATE2_DIAGNOSTIC_WEATHER=<weather>[@<tick>]` (a Weather Settings label, spaces optional):
/// that weather from boot, or picked live once that many simulation ticks have completed.
fn diagnostic_weather() -> Option<(Weather, u32)> {
    static PICK: std::sync::OnceLock<Option<(Weather, u32)>> = std::sync::OnceLock::new();
    *PICK.get_or_init(|| {
        use crate::ui::options::Labelled;
        let text = std::env::var("SKATE2_DIAGNOSTIC_WEATHER").ok()?;
        let (name, tick) = text.split_once('@').map_or((text.as_str(), Some(0)), |(name, tick)| (name, tick.parse().ok()));
        let compact = |label: &str| label.replace(' ', "").to_ascii_lowercase();
        let weather = Weather::ALL.into_iter().find(|weather| compact(weather.label()) == compact(name))?;
        Some((weather, tick?))
    })
}

/// `SKATE2_DIAGNOSTIC_PHYSICS=<physics>[:<difficulty>]` (Physics Settings labels, spaces
/// optional): those picks from boot.
fn diagnostic_physics() -> Option<(PhysicsMode, Option<Difficulty>)> {
    static PICK: std::sync::OnceLock<Option<(PhysicsMode, Option<Difficulty>)>> = std::sync::OnceLock::new();
    *PICK.get_or_init(|| {
        use crate::ui::options::Labelled;
        let text = std::env::var("SKATE2_DIAGNOSTIC_PHYSICS").ok()?;
        let compact = |label: &str| label.replace(' ', "").to_ascii_lowercase();
        let (physics, difficulty) = text.split_once(':').map_or((text.as_str(), None), |(p, d)| (p, Some(d)));
        let physics = [PhysicsMode::Skate2, PhysicsMode::Skate3].into_iter().find(|mode| compact(mode.label()) == compact(physics))?;
        let difficulty = difficulty.and_then(|name| {
            [Difficulty::Easy, Difficulty::Normal, Difficulty::Hardcore, Difficulty::Motorized]
                .into_iter()
                .find(|difficulty| compact(difficulty.label()) == compact(name))
        });
        Some((physics, difficulty))
    })
}

/// `SKATE2_DIAGNOSTIC_SHUV_BOUNCE=on|off`: Pre-patch Shuvit Bounce from boot, whatever the
/// profile holds.
fn diagnostic_shuv_bounce() -> Option<bool> {
    static PICK: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *PICK.get_or_init(|| match std::env::var("SKATE2_DIAGNOSTIC_SHUV_BOUNCE").ok()?.trim().to_ascii_lowercase().as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    })
}

/// `SKATE2_DIAGNOSTIC_OFFBOARD_PHYSICS=same|skate2|skate3`: Off-board Physics from boot,
/// whatever the profile holds.
fn diagnostic_offboard_physics() -> Option<OffboardPhysics> {
    static PICK: std::sync::OnceLock<Option<OffboardPhysics>> = std::sync::OnceLock::new();
    *PICK.get_or_init(|| {
        use crate::ui::options::Labelled;
        let text = std::env::var("SKATE2_DIAGNOSTIC_OFFBOARD_PHYSICS").ok()?;
        let compact = |label: &str| label.replace(' ', "").to_ascii_lowercase();
        OffboardPhysics::ALL.into_iter().find(|mode| compact(mode.label()) == compact(&text))
    })
}

/// `SKATE2_DIAGNOSTIC_OBJECT_DROPPER=on|off`: Object Dropper from boot, whatever the profile
/// holds.
fn diagnostic_object_dropper() -> Option<bool> {
    static PICK: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *PICK.get_or_init(|| match std::env::var("SKATE2_DIAGNOSTIC_OBJECT_DROPPER").ok()?.trim().to_ascii_lowercase().as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    })
}

/// With each completed simulation tick: a live diagnostic weather pick reaching its tick.
pub fn diagnostic_tick(tick: u32) {
    if let Some((weather, at)) = diagnostic_weather()
        && at > 0
        && tick == at
    {
        publish(PcGameplayModes { weather, ..current() });
    }
}

/// The rows as last published.
#[must_use]
pub fn current() -> PcGameplayModes {
    let word = MODES.load(Ordering::Relaxed);
    let byte = |shift: u32| (word >> shift) as u8;
    PcGameplayModes {
        physics: if byte(0) == PhysicsMode::Skate3 as u8 { PhysicsMode::Skate3 } else { PhysicsMode::Skate2 },
        difficulty: match byte(8) {
            0 => Difficulty::Easy,
            2 => Difficulty::Hardcore,
            3 => Difficulty::Motorized,
            _ => Difficulty::Normal,
        },
        weather: Weather::ALL.get(usize::from(byte(16))).copied().unwrap_or_default(),
        rain_volume: (byte(24) & 0x7F).min(RAIN_VOLUME_STEPS),
        puddle_physics: word >> 31 != 0,
        online_speed: ONLINE_SPEED.load(Ordering::Relaxed),
        shuv_bounce: SHUV_BOUNCE.load(Ordering::Relaxed),
        offboard_physics: OffboardPhysics::ALL
            .get(usize::from(OFFBOARD_PHYSICS.load(Ordering::Relaxed)))
            .copied()
            .unwrap_or_default(),
        object_dropper: OBJECT_DROPPER.load(Ordering::Relaxed),
    }
}

/// The physics the local skater plays with: Skate 3's only while Skate 3 data is linked.
#[must_use]
pub fn physics() -> PhysicsMode {
    match current().physics {
        PhysicsMode::Skate3 if crate::skate3::is_linked() => PhysicsMode::Skate3,
        _ => PhysicsMode::Skate2,
    }
}

/// The physics the local skater walks with off the board: the riding physics unless Off-board
/// Physics picks one, and Skate 3's only while Skate 3 data is linked.
#[must_use]
pub fn offboard_physics() -> PhysicsMode {
    match current().offboard_physics {
        OffboardPhysics::Same => physics(),
        OffboardPhysics::Skate2 => PhysicsMode::Skate2,
        OffboardPhysics::Skate3 if crate::skate3::is_linked() => PhysicsMode::Skate3,
        OffboardPhysics::Skate3 => PhysicsMode::Skate2,
    }
}

/// PC port addition: Skate 3's Object Dropper is picked and a Skate 3 data folder is linked.
#[must_use]
pub fn object_dropper() -> bool {
    OBJECT_DROPPER.load(Ordering::Relaxed) && crate::skate3::is_linked()
}

/// Skate 3's difficulty, which applies with Skate 3's physics.
#[must_use]
pub fn difficulty() -> Difficulty {
    current().difficulty
}

/// The sky over the city.
#[must_use]
pub fn weather() -> Weather {
    current().weather
}

/// The Skate 3 physics player's settings: all of Skate 3 at the picked difficulty, or none of it
/// (Skate 2) when Skate 2 physics is picked or no Skate 3 data is linked. `skate3` is the riding
/// physics; `skate3_offboard` the walking physics, which Off-board Physics may set apart.
#[must_use]
pub fn skate3_settings() -> crate::ui::gameplay::GameplaySettings {
    use crate::ui::gameplay::{Difficulty as Tuning, GameplaySettings};
    let skate3 = physics() == PhysicsMode::Skate3;
    let skate3_offboard = offboard_physics() == PhysicsMode::Skate3;
    // Same as the riding physics leaves the walking physics unset.
    let offboard_skate3 = (skate3_offboard != skate3).then_some(skate3_offboard);
    if !skate3 && !skate3_offboard {
        return GameplaySettings::default();
    }
    let difficulty = match difficulty() {
        Difficulty::Easy => Tuning::Easy,
        Difficulty::Normal => Tuning::Normal,
        Difficulty::Hardcore => Tuning::Hardcore,
        Difficulty::Motorized => Tuning::Motorized,
    };
    GameplaySettings { skate3, offboard_skate3, difficulty, airtime_slow_motion: false }
}

/// Puddle Physics is on.
#[must_use]
pub fn puddle_physics() -> bool {
    current().puddle_physics
}

/// Online Speed is picked: offline play runs at the online lockstep's usual pace, without slow
/// motion, as `OnlineNetwork::UpdateInputRate` 0x8278e4b8 kept a connected game between 61 and
/// 62 Hz.
#[must_use]
pub fn online_speed() -> bool {
    ONLINE_SPEED.load(Ordering::Relaxed)
}

/// Pre-patch Shuvit Bounce is picked: the Skate 3 player's KnownAir selects as Skate 3 1.0 did
/// (`0x82D5FF10`), without the two dismount bails TU3 added, so getting off the board just
/// before landing (a 360 shove-it into a grab, Y late) bounces the skater up instead of bailing.
#[must_use]
pub fn shuv_bounce() -> bool {
    SHUV_BOUNCE.load(Ordering::Relaxed)
}

/// The rain's loudness as a fraction of the sound effects' volume.
#[must_use]
pub fn rain_volume() -> f32 {
    f32::from(current().rain_volume) / f32::from(RAIN_VOLUME_STEPS)
}

impl crate::ui::options::Labelled for PhysicsMode {
    fn label(self) -> &'static str {
        match self {
            Self::Skate2 => "Skate 2",
            Self::Skate3 => "Skate 3",
        }
    }
}
impl crate::ui::options::Labelled for OffboardPhysics {
    fn label(self) -> &'static str {
        match self {
            Self::Same => "Same",
            Self::Skate2 => "Skate 2",
            Self::Skate3 => "Skate 3",
        }
    }
}
impl crate::ui::options::Labelled for Difficulty {
    fn label(self) -> &'static str {
        match self {
            Self::Easy => "Easy",
            Self::Normal => "Normal",
            Self::Hardcore => "Hardcore",
            Self::Motorized => "Motorized",
        }
    }
}
impl crate::ui::options::Labelled for Weather {
    fn label(self) -> &'static str {
        match self {
            Self::Vanilla => "Vanilla",
            Self::Drizzle => "Drizzle",
            Self::Rain => "Rain",
            Self::Storm => "Storm",
            Self::AfterRain => "After Rain",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_pack_and_unpack() {
        let modes = PcGameplayModes { physics: PhysicsMode::Skate3, difficulty: Difficulty::Motorized, weather: Weather::Storm, rain_volume: 4, puddle_physics: true, online_speed: true, shuv_bounce: true, offboard_physics: OffboardPhysics::Skate3, object_dropper: true };
        let word = pack(modes);
        assert_eq!(word & 0xff, 1);
        assert_eq!(word >> 8 & 0xff, 3);
        assert_eq!(word >> 16 & 0xff, 3);
        assert_eq!(word >> 24 & 0x7f, 4);
        assert_eq!(word >> 31, 1);
    }
}

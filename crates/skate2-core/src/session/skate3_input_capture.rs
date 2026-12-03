//! Observe the same hardware poll used by Skate 2, before conversion/remapping.
use crate::input_pad::{
    XboxPadSample,
    device::{PadCapabilitiesResult, PadPlatform, PadStateResult, PadVibration},
};

pub(super) struct CapturePad<'a, P> {
    pub(super) platform: &'a mut P,
    pub(super) samples: &'a mut [Option<XboxPadSample>; 4],
}

/// While the PC park editor is open the game reads every pad idle (B held while `brake`: a
/// riding skater puts its foot down and stops), so the skater stays put as the world runs; the
/// editor reads `real`, what the pads actually sent.
pub(crate) struct IdlePad<'a, P> {
    pub(crate) platform: &'a mut P,
    pub(crate) real: [Option<XboxPadSample>; 4],
    pub(crate) brake: bool,
}

impl<P: PadPlatform> PadPlatform for IdlePad<'_, P> {
    type Error = P::Error;
    fn get_state(&mut self, index: u32) -> Result<PadStateResult, Self::Error> {
        let result = self.platform.get_state(index)?;
        if let Some(slot) = self.real.get_mut(index as usize) {
            *slot = if result.status == 0 { result.state.map(|(_, sample)| sample) } else { None };
        }
        let buttons = if self.brake { 1 << 13 } else { 0 };
        let idle = XboxPadSample { buttons, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 };
        Ok(PadStateResult { status: result.status, state: result.state.map(|(packet, _)| (packet, idle)) })
    }
    fn get_capabilities(
        &mut self,
        index: u32,
        flags: u32,
    ) -> Result<PadCapabilitiesResult, Self::Error> {
        self.platform.get_capabilities(index, flags)
    }
    fn set_state(&mut self, index: u32, vibration: PadVibration) -> Result<u32, Self::Error> {
        self.platform.set_state(index, vibration)
    }
}

impl<P: PadPlatform> PadPlatform for CapturePad<'_, P> {
    type Error = P::Error;
    fn get_state(&mut self, index: u32) -> Result<PadStateResult, Self::Error> {
        let result = self.platform.get_state(index)?;
        if let Some(slot) = self.samples.get_mut(index as usize) {
            *slot = if result.status == 0 {
                result.state.map(|(_, sample)| sample)
            } else {
                None
            };
        }
        Ok(result)
    }
    fn get_capabilities(
        &mut self,
        index: u32,
        flags: u32,
    ) -> Result<PadCapabilitiesResult, Self::Error> {
        self.platform.get_capabilities(index, flags)
    }
    fn set_state(&mut self, index: u32, vibration: PadVibration) -> Result<u32, Self::Error> {
        self.platform.set_state(index, vibration)
    }
}

/// PC port, Off-board Physics: the pad polls left in a mount pulse. A hop-on hands the skater,
/// still on foot, to the riding physics, whose hand-over teleport swallows the Y that asked for
/// it; the next polls give that physics a press of its own: Y released, then held.
static MOUNT_PULSE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Polls of the pulse with Y released, then with Y held.
const MOUNT_PULSE_RELEASED: u32 = 2;
const MOUNT_PULSE_HELD: u32 = 4;
const MOUNT_BUTTON: u16 = 0x8000;

/// Start a mount pulse on the local pad from the next poll.
pub(crate) fn start_mount_pulse() {
    MOUNT_PULSE.store(MOUNT_PULSE_RELEASED + MOUNT_PULSE_HELD, std::sync::atomic::Ordering::Relaxed);
}

/// This poll's step of a running mount pulse: `Some(true)` holds Y, `Some(false)` releases it.
pub(crate) fn take_mount_pulse() -> Option<bool> {
    use std::sync::atomic::Ordering;
    let left = MOUNT_PULSE.load(Ordering::Relaxed);
    if left == 0 {
        return None;
    }
    MOUNT_PULSE.store(left - 1, Ordering::Relaxed);
    Some(left <= MOUNT_PULSE_HELD)
}

/// The local pad with Y forced released or held for a mount pulse; every other pad and input as
/// the platform gives it.
pub(crate) struct MountPulsePad<'a, P> {
    pub(crate) platform: &'a mut P,
    pub(crate) index: u32,
    pub(crate) held: bool,
}

impl<P: PadPlatform> PadPlatform for MountPulsePad<'_, P> {
    type Error = P::Error;
    fn get_state(&mut self, index: u32) -> Result<PadStateResult, Self::Error> {
        let mut result = self.platform.get_state(index)?;
        if index == self.index
            && let Some((_, sample)) = result.state.as_mut()
        {
            sample.buttons = if self.held { sample.buttons | MOUNT_BUTTON } else { sample.buttons & !MOUNT_BUTTON };
        }
        Ok(result)
    }
    fn get_capabilities(
        &mut self,
        index: u32,
        flags: u32,
    ) -> Result<PadCapabilitiesResult, Self::Error> {
        self.platform.get_capabilities(index, flags)
    }
    fn set_state(&mut self, index: u32, vibration: PadVibration) -> Result<u32, Self::Error> {
        self.platform.set_state(index, vibration)
    }
}

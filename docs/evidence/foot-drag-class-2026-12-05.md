# The foot drag: manual brake tail scrape, foot brake and dismount drag — December 5, 2026

## Native (Skate 2)

- `SFXObj_Contacts::CheckForStops` `0x8253fea8` makes a `Csis::Class_foot_drag`
  (`Csis::System::Alloc(0x3C)`, `Class::CreateInstance(&gClass_foot_dragHandle, ...)`, the handle
  bound to `Class_foot_dragId` and the create retried when it fails) while the skater foot brakes
  (`mbIsFootBraking`), manual brakes (`mbIsManualBraking`), drags in a grass or dirt power slide
  (`PlayDragForPowerSlide` `0x8251d8c0`) or, local only, touches down in a dismount
  (`mIsDismountContact`), and none exists yet.
- `UpdateStops` `0x8251f7d0` sends the members each update (`Class::SetMemberData`), and once
  none of those holds releases the class (`Class::Release`, `System::Free`) and clears
  `mpFootOrBoardDrag`. `Destroy` `0x8251c108` does not touch it.
- `Csis::Class_foot_dragStruct` (0x38 bytes): `volume`, `dry`, `wet`, `azimuth`, `pitch`,
  `lowPass`, `highPass`, `speed`, `surface`, `enter_Volume`, `exit_Fast_Volume`,
  `exit_Slow_Volume`, `loop_Volume`, `parts`. `parts` is 1 unless the skater foot brakes or power
  slides, so a manual brake plays the scrape's own parts.
- The class is declared in `SK8_AEMS_skateboard.csi` and played by `FOOT_DRAG.abk`'s module
  (both in `data\audio\skateboard.big`).
- The manual brake comes from the right stick: a magnitude over 0.9 is the `ManualBrake` intent;
  the manual graphs turn it into the `ManualBrake` animation attribute, processed flag 0x8C4
  bit 29, `PhysOut_State` +0x36, the presentation's skater bit and `mbIsManualBraking`. Its
  surface is wheel 2's stopping material (`GetFootDragSurface` `0x8251d098`), smooth concrete
  read as rough.

## Skate 3 (TU3)

- `CheckForStops` `0x824bb540` and `UpdateStops` `0x824beee8` keep the same class, keys and
  speed, but no longer call `PlayDragForPowerSlide`: the drag is the foot brake
  (`SFXCTL_PlayerPhysics` +0x150, the skater's bit 0x10000000 from `PhysOut_State` +0x34), the
  manual brake (+0x153, bit 0x08000000 from +0x36) or the local dismount contact (+0x136).
  `UpdateParams` (`0x824b0da8`, 0x824b0f5c..0x824b0f70) and `FillSkaterData` (`0x827a1b78`) give
  the bits.
- Its mixer outputs (wet 18, filters 16 and 17, pitch 22) are those of Skate 3's contacts mixer.

## The port

- The members were computed but the class was never created, so neither physics mode played any
  of these drags. `CheckForStops` now creates `Class_foot_drag` with the members in struct order,
  `UpdateStops` sends them each update and releases the class when the drag ends.
- With Skate 3 physics a power slide does not drag, as in TU3. The port keeps Skate 2's contacts
  mixer under both physics modes, so it keeps Skate 2's output numbers.
- Port difference: `Destroy` (the state's detach) also releases the class, so a drag cannot keep
  looping while the state is detached.
- Skate 3 physics publishes `PhysOut_State` +0x36 from its processed flag bit 29, which its
  `ManualBrake` animation attribute sets.

## Verification

- `player::contacts::tests::foot_drag_members_follow_the_class_struct` passes.
- Release build, `--live-controls-demo downhill-manual` (A to push, then every 180 frames the
  right stick fully back for 35 frames, then a held manual), 1000 frames, `SKATE2_TRACE_AUDIO`:
  - Skate 2 physics: `Class_foot_drag` created at each full-stick phase (every 3.0 s) with
    `parts` 1 and the board's speed member (1690, then 93 as the board slows); `FOOT_DRAG.abk`
    played its samples while the board was rolling, and the class was released between phases.
  - Skate 3 physics (Skate 3 data linked, 789 Skate 3 ground ticks): the same, created every
    3.0 s with `parts` 1; nine `FOOT_DRAG.abk` samples played during the first brake (speed
    member 1475). Later brakes came with the board stopped (speed member 0) and played none.

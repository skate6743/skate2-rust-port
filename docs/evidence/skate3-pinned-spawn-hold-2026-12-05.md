# Skate 3 physics: speed after a pinned spawn (Party Play restart) — December 5, 2026

## Symptom

With Skate 3 physics, restarting a Party Play challenge sometimes left the skater sliding a short
way with the foot brake down during the next turn's countdown, and creeping slowly once it ended.

## What happens

- The spawn reset zeroes every board body (`reset_physical`), so no speed is carried over from
  before the restart.
- The ordinary teleport (`82DB8998`) adds 0.1 m of world-Y clearance, so the board drops for about
  ten frames and lands with a small horizontal speed from the contact (about 0.01 to 0.02 m/s).
- On that landing the pump (`CalcPumpForce` `82D933D0`, tag 8) acts along the board's forward
  velocity, so it pushes in whatever direction that small speed has. In a traced airborne restart
  (KnownAir at 5.76 m/s) it took the board from -0.012 to -0.368 m/s over 15 frames, and the
  speed model's reset bit (`flags_1360` bit 31) then kept that speed as its target.
- The countdown pin gives `ForceBrake`. The Skate 3 motion graph first plays
  `Brake.Stationary.Into` (34 frames), which publishes no brake bits, so no brake force (tag 2)
  is queued until `Motion.ForceBrake`. In that run the board slid 0.14 m before it held.
- After `Motion.ForceBrake` the brake force (input force 50) flips sign each frame around a speed
  of about +-0.03 m/s; the low-speed linear drag keeps the board in place, and whatever velocity is
  left when the pin ends carries on (0.027 m/s in that run).
- How far it slides depends on the landing: in the traced runs the turn change stayed within
  1 mm, the game-start spawn slid 24 mm and the airborne restart slid 0.14 m.

## The native spawn hold

- Ground `ConsiderPinning` (TU3 `82D39A18`, port `riding::grounded::state::corrections`) holds a
  human player's board at the X/Z captured at its first wheel contact after Ground Enter, for up
  to 90 frames after a teleport (the hold must begin before frame 30), while the player gives no
  input: the processed flag 2472 bit 23, the `NoInput` attribute, must be set from frame 1.
- `Actor::GenerateActionGraphIntents` (TU3 `82594310`) skips `ActionGraphInputListener::Fill`
  while the actor is pinned (flags 0x4000000, unless the gesture byte is set) and inserts only
  `ForceBrake`. Fill is what emits `NoInput` (`8259ADC8`), so a pinned skater never reports it
  and the hold never begins. Skate 2 has the same chain (`ConsiderPinning` `82d8dc58`, processed
  0x8C8 bit 24), but its brake stops the board on its own.

## The port

- Port difference: the pinned actor policy (`skate3_actor_input.rs`) now also inserts `NoInput`, so
  `ConsiderPinning` holds the spawned board through the landing.
- Port difference: while `ConsiderPinning` holds the board (`pinning_2727`), the Ground update sets
  the speed model's target to zero and clears its reset bit, so the hold does not leave a target
  speed latched from the landing for the speed model to restore once the pin ends.
- `SKATE2_TRACE_SKATE3_GROUND_FORCES` prints each ground tick's queued forces by tag, the speed
  model target, `NoInput`, frames since teleport, the hold's state and the pump.
- `SKATE2_DIAGNOSTIC_PARTY_PLAY_RESTART=<metres>` (with `SKATE2_DIAGNOSTIC_PARTY_PLAY`) presses
  Start once the first turn's push reaches that distance, then Restart Challenge and Yes, with the
  skater still rolling.

## Verification

Release build, Party Play at the Skate 3 ditch with Skate 3 physics and Skate 3 data linked,
`SKATE2_DIAGNOSTIC_PARTY_PLAY_RESTART=19` (the restart taken while airborne), board positions
measured along the spawn heading:

| Spawn | Before | After |
|---|---|---|
| Airborne restart (KnownAir, 5.76 / 7.38 m/s) | slid 0.14 m backward, held by `Motion.ForceBrake`, then crept at 0.027 m/s after the countdown | held within 2 mm of the landing point; speed 0.0000 from about ten frames after landing, through the countdown and after it |
| Turn change (next player) | within 1 mm | within 0.1 mm |
| Game-start spawn | slid 24 mm backward before `Motion.ForceBrake` | within 0.8 mm |

- `NoInput` (2472 bit 23) is set from the first frame after the teleport; the hold captures the
  landing point at the first wheel contact and holds until frame 90; `Motion.ForceBrake` holds the
  board from there to the end of the countdown.
- The motion graph takes the same route as before (`Brake.Stationary.Into`, `.Cyc`,
  `Motion.ForceBrake`, `Brake.Stationary.Out`), and the first push after the countdown gives the
  same speeds on the same frames (0.445 then 1.22 m/s).
- With only the `NoInput` change, the speed model kept a 0.0072 m/s target latched from the
  landing and the board crept at 0.007 m/s after the countdown; with the target cleared during the
  hold, the target stays 0 and the board does not move until the push.

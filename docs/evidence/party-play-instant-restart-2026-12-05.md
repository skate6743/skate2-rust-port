# Party Play: Instant Restart (LB+B) in a Spot Battle — December 5, 2026

A PC port addition, by request. It is no part of the original game.

## What it is

In a Party Play Spot Battle, LB's quick menu offers **Instant Restart** with B in its options row
(where an online game's pre-game lobby offers Spectate). Party Play has no session marker
(`CreateSessionMarker` `0x82729c28`), so the quick menu opens for it alone, its marker rows
unusable. B restarts the battle: every score back to 0, round 1, the first player moved to the
spawn, with no flythrough, no Press A dialog and a countdown of 2, 1 in place of 3, 2, 1.

It is offered, and taken, exactly when the start hub's Restart Challenge would restart the
battle: the start hub can open (`StateManagerFrontEnd::mbDisableBackpackAndPauseMenu` clear), and
the battle's `restartchallenge` handler would act (its own condition: `IsOnline` false and
`LockOut` false, which they are from the battle's first `reset` until a restart or an abandon).

## How it restarts

The restart is the start hub's own (`RetrySelectedCallback` `0x8265ea20`:
`RestartMainChallenge(0, false)`). The battle's script (every Spot Battle's `skate2_ots_online`
graph) takes `cMsgRestartChallenge` in its `global` state (`564781B821FCA630`): `DoRestart`,
`LockOut`, then `challenge_cleanup`, whose `stateenter` (`256F3A139E88A167`) goes on to `reset`
when `DoRestart` is set. The flythrough (`setup` to `nis_flythrough`) is not on that path.
`reset` (`77065C3F6237701A`) sets the first round up, `wait_for_players` (`099798683EF7517E`)
moves on to `countdown`, which moves the first player to the spawn.

## The first turn

Offline, `countdown`'s `teleporttransitionfinished` (`A25636CBBBD33D97`) opens the turn
player's Press A dialog (`FrontEnd.OpenPressADialog`); its A sends `cMsgHUDComplete`, whose
`countdown` handler (`7E019FE0081DBE72`) starts the turn's three seconds
(`ChallengeTimer.AddHUDCountdownTimer(3.0)`, `HUD2.StartCountdown`). After an Instant Restart
(`World::instant_countdown`, the restarted graph, until that handler runs once) the port runs
`teleporttransitionfinished` without the dialog and the `hudcomplete` handler at once with two
seconds (`script_fixes::INSTANT_SOURCE`). The countdown HUD shows the timer's time rounded up to
whole seconds, so it counts 2, 1. A Press A dialog open when B is pressed closes with the
restart. Later turns keep the dialog and the three seconds.

## Code

`crates/skate2-core/src/challenge/system.rs` (`instant_restart`, `instant_restartable`),
`challenge/runtime.rs` (`instant_countdown`), `challenge/script_fixes.rs` (`INSTANT_SOURCE`),
`session/selected_session_career.rs` (`career_instant_restart`), `ui/phonelist.rs`
(`MarkerHudSnapshot::instant_restart`), `apps/skate2-pc/src/marker_ui.rs` (the quick menu's B row).

## Verified

Unit test `an_instant_restart_s_first_turn_counts_two_seconds_with_no_press_a` (the wrapper over
stand-ins for the two handlers). Not yet seen in a game.

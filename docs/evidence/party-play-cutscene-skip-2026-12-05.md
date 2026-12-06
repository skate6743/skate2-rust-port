# Party Play: A skips a cutscene at any time — December 5, 2026

A PC port addition, by request. It is no part of the original game.

## The original

`FrontEndState_NIS::ReceiveInput` (`0x826484a0`) takes A as `SkipNIS(false)` (`0x828a2f10`),
which sends `cMsgNISSkip` only when the scene allows a skip (`RunBasicNIS`'s `skipEnabled`). The
presentation side takes it (`ReceiveNISSkipMsg` `0x828615f0`) only when `IsNISSkippable`
(`0x828608f0`) agrees: the scene has loaded, its directory record lets it be skipped, and a spot
intro, pro challenge intro or story scene has played two seconds.

## The change

While the game mode is Party Play (`GM_PartyPlay`, 2), A skips every scene in play:

- `SkipNIS` sends the skip whatever the scene's `skipEnabled` (`NisSystem::set_any_time_skip`,
  set each frame from the challenge system's game mode).
- The skip is taken from the scene's load on, with no two seconds first: a scene that is loaded
  or loading and whose directory record lets it be skipped. A scene still loading is stopped as
  soon as it has loaded (`UpdateNIS` stops a scene marked for a kill only once its load state is
  idle).

Scenes the directory marks unskippable stay so. An online game still plays its scenes through.

## Code

`crates/skate2-core/src/nis/manager.rs` (`skip_nis`, `is_nis_skippable_any_time`,
`ToPresentation::Skip`), `session/selected_session_public_facade.rs`.

## Verified

Unit test `party_play_skips_a_scene_at_any_time` (a story scene that allows no skip, skipped in
its first frames; one skipped while loading). Not yet seen in a game.

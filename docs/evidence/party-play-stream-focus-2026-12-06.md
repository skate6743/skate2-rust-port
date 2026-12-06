# Party Play: the world streamed around the first player — December 6, 2026

## Symptom

In Party Play, a later player skating far from the start (seen at Skate 3's The Ditch) sometimes
skated past the district's low-detail proxy models instead of the full ones.

## Cause

The presentation stream focus, which picks the world's high-detail Pres and Tex collections,
followed the first player's skater (`SelectedVisualSnapshot::stream_focus_position` read the
first player's `published_root_position`). On a later player's turn, the first player's skater
stays where it was left, so the high-detail tiles around the later player were not selected once
they were far enough from it. Where no high collection is registered, the tile's proxy draws.

The simulation focus already followed the player whose turn it is (`local_skater_position`:
`SkaterManager::GetLocal`).

## Native

- Skate 2, `Pres_LocalPlayerStreamerController::UpdateStreamer` 0x8277d3d8:
  `SkaterPresentation::GetLocalIndex`, then `GetSkaterRoot` of that skater, then
  `cGameAssetManager::MoveStreamFocus(.., flags 255)`.
- Skate 3 TU3, the same function at 0x8272aa88: the local index inlined (the first skater entry
  whose flags hold 0x400000), then that skater's root, then `MoveStreamFocus(.., 255)`.

Party Play's `SetLocalIndex` moves the local index to the player whose turn it is.

## Fix

The focus now reads the root of the skater `SkaterPresentation::GetLocalIndex` names
(`SelectedSession::local_index_presentation`: the local party skater, else the first player),
after the NIS's frozen focus, map travel and online spectating, as before.

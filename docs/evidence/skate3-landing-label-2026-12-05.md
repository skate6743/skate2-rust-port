# Skate 3 physics: the clean and sketchy landing label — December 5, 2026

A PC port addition, by request: Skate 3's label, drawn on Skate 2's HUD.

## Skate 3 (TU3)

- `TricksBackEnd` keeps two landing flags, +0x98 sketchy and +0x99 clean. On a frame whose air
  has finished with a landing, they take the air's own flags (`0x82773c00`); a trick's begin
  clears both (`PhysOutModule_Hud::Update`, `0x8277560c`).
- `Tricks.GetGeneralInfo()` (`0x825c2d90`) hands the trick display the sequence score, its text,
  the sketchy flag, the clean flag and the line's time left.
- trickdisplay2's `UpdateTrickScoring`, with a score shown, plays `sketchy` on `mcScore` and
  `mSketchy` when the sketchy flag is set and it has not played since the score last cleared
  (`mLastSketchy`), else `clean` on `mcScore` likewise (`mLastClean`), the label placed past the
  score's text (`_x` = the score text's width). With no score both latches reset.
- `clean`: three copies of the label, a solid blue one (add 0x009fc7), a pale blue one and the
  white text, fade in over six frames, then slide right at 0.95, 0.6 and 0.4 per frame as they
  fade out over 12, 16 and 20 frames. `sketchy`: three red copies (add 0xc71313; grey scale 0,
  0x53 and 0xa8 falling to 0, 0 and 0x53) drift apart and turn as they fade over 26, 32 and 38
  frames, and the score text fades from add 0xfec7b3 back to white over 29 frames.

## The port

- `TricksBackend::skate3_landing` holds the flags (from `PhysicsFrame::skate3_landing_grade`,
  published only under Skate 3 physics), set on a landing and cleared by a trick's begin.
- The score movie plays the label from its `UpdateTrickScoring` (`update_score`) with the same
  latches, as three copies of Skate 2's line title text placed in `mcScore` past the score
  (from the drawn ends of the score text, on its baseline), with Skate 3's curves: the clean
  fade-in values and places as its keyframes have them, the rest as lines and quadratic ease-outs
  that meet its end values and lengths. Skate 2's score glow is left as it is.
- The text is `ID_SCORING_HUD_CLEAN` / `ID_SCORING_HUD_SKETCHY` where a linked Skate 3 data folder
  supplies them, otherwise "Clean" and "Sketchy".

## Code

`crates/skate2-core/src/ui/trick_backend.rs`, `apps/skate2-pc/src/marker_ui/score_landing.rs`,
`apps/skate2-pc/src/marker_ui/score_movie.rs`.

## Verified

Unit tests `skate3_landing_flags_follow_each_landing_until_the_next_trick`,
`the_curves_follow_skate3_s_timelines`, `the_score_tint_fades_back_to_white`. Not yet seen in a
game: the label's size and place beside the score are unchecked.

//! PC port addition (user request): Skate 3's clean and sketchy landing label beside the score.
//!
//! Skate 3's trickdisplay2 `UpdateTrickScoring`, while a score shows, plays the landing its
//! `Tricks.GetGeneralInfo()` reports once until the score clears (`mLastSketchy`,
//! `mLastClean`), sketchy before clean: `mcScore`'s `clean` (three copies of the label, a solid
//! blue one, a pale blue one and the white text, fading in over six frames, then each sliding
//! right as it fades) or `mSketchy`'s `sketchy` (three red copies drifting apart and turning as
//! they fade), with `mcScore`'s `sketchy` tinting the score red. Skate 2's movie has none of
//! them: the label here is its line title's text, the layers placed in `mcScore` past the score,
//! with Skate 3's curves (their end values and lengths as its timelines have them).
use super::super::clips::{Child, Clip};
use super::{Assets, RenderResult};
use skate2_core::ui::trick_backend::LandingGrade;
use skate2_formats::apt::{Character, Matrix};

/// `mcScore`'s depths for the label's layers, bottom to top, above its own (1 and 2).
const DEPTHS: [i32; 3] = [10, 11, 12];
/// The score text in `mcScore`, and the space between it and the label.
const SCORE_TEXT: &str = "labelText";
const GAP: f32 = 4.;

/// `clean`'s first six frames: every layer's alpha.
const CLEAN_FADE_IN: [u8; 7] = [0, 0x43, 0x7c, 0xac, 0xd1, 0xed, 0xff];

/// A layer of `clean`: its colour (scale, add), its place in the first six frames, then its
/// slide per frame and the frames it takes to fade out.
struct CleanLayer {
    scale: u32,
    add: u32,
    fade_in_x: [f32; 7],
    slide: f32,
    fade_out: u32,
}

/// `mCleanColor`, `mCleanPale`, `mCleanText`.
const CLEAN: [CleanLayer; 3] = [
    CleanLayer { scale: 0x00_0000, add: 0x00_9fc7, fade_in_x: [-4., -1.65, 0.35, 2., 3.3, 4.3, 4.9], slide: 0.95, fade_out: 12 },
    CleanLayer { scale: 0x7f_7f7f, add: 0x00_9fc7, fade_in_x: [-4., -2.6, -1.45, -0.45, 0.3, 0.9, 1.25], slide: 0.6, fade_out: 16 },
    CleanLayer { scale: 0xff_ffff, add: 0, fade_in_x: [-4., -3.5, -3.05, -2.7, -2.45, -2.25, -2.1], slide: 0.4, fade_out: 20 },
];

/// A layer of `sketchy`: its grey scale from and to, the frames it fades over, and where it
/// drifts and how far it turns by then.
struct SketchyLayer {
    grey: [u8; 2],
    frames: u32,
    drift: [f32; 2],
    turn: f32,
}

/// `mSketchy`'s three layers (depths 1, 3, 5), each with the add colour 0xc71313.
const SKETCHY_ADD: u32 = 0xc7_1313;
const SKETCHY: [SketchyLayer; 3] = [
    SketchyLayer { grey: [0, 0], frames: 26, drift: [13.15, 3.], turn: -0.057 },
    SketchyLayer { grey: [0x53, 0], frames: 32, drift: [6.75, 0.75], turn: 0.044 },
    SketchyLayer { grey: [0xa8, 0x53], frames: 38, drift: [3.65, -1.85], turn: -0.022 },
];

/// `mcScore`'s `sketchy`: the score from the add colour 0xfec7b3 back to its own over these frames.
const SKETCHY_SCORE_ADD: u32 = 0xfe_c7b3;
const SKETCHY_SCORE_FRAMES: u32 = 29;

#[derive(Default)]
pub(super) struct LandingLabel {
    /// `mLastClean`, `mLastSketchy`.
    last_clean: bool,
    last_sketchy: bool,
    /// The label in play, the frames since it started and where it stands in `mcScore`.
    playing: Option<(LandingGrade, u32, [f32; 2])>,
}

impl LandingLabel {
    /// `UpdateTrickScoring` with a score shown: the landing's label, once until the score clears.
    pub(super) fn score_shown(&mut self, assets: &Assets, score: &mut Clip, title: &Child, landing: Option<LandingGrade>) -> RenderResult<()> {
        match landing {
            Some(LandingGrade::Sketchy) if !self.last_sketchy => {
                self.last_sketchy = true;
                self.start(assets, score, title, LandingGrade::Sketchy)
            }
            Some(LandingGrade::Clean) if !self.last_clean => {
                self.last_clean = true;
                self.start(assets, score, title, LandingGrade::Clean)
            }
            _ => Ok(()),
        }
    }

    /// `UpdateTrickScoring` with no score: `ResetLastClean`, `ResetLastSketchy`.
    pub(super) fn score_cleared(&mut self) {
        self.last_clean = false;
        self.last_sketchy = false;
    }

    fn start(&mut self, assets: &Assets, score: &mut Clip, title: &Child, grade: LandingGrade) -> RenderResult<()> {
        let (id, fallback) = match grade {
            LandingGrade::Clean => ("ID_SCORING_HUD_CLEAN", "Clean"),
            LandingGrade::Sketchy => ("ID_SCORING_HUD_SKETCHY", "Sketchy"),
        };
        let text: Vec<u16> = assets.localize(id).unwrap_or_else(|_| fallback.to_owned()).encode_utf16().collect();
        let mut label = title.clone();
        label.entry.name = None;
        label.entry.matrix = Matrix { a: 1., b: 0., c: 0., d: 1., tx: 0., ty: 0. };
        label.clip.visible = true;
        label.clip.text = Some(text);
        let [_, score_right, score_baseline] = extent(assets, text_child(score)?)?;
        let [label_left, _, label_baseline] = extent(assets, &label)?;
        let place = [score_right + GAP - label_left, score_baseline - label_baseline];
        for depth in DEPTHS {
            score.children.insert(depth, label.clone());
        }
        text_child(score)?.entry.colour_scale = u32::MAX;
        text_child(score)?.entry.colour_bias = 0;
        self.playing = Some((grade, 0, place));
        if !self.show(score) {
            self.stop(score);
        }
        Ok(())
    }

    /// One frame of the movie: the label's next frame, and the label gone once it has played, or
    /// once `mcScore` no longer holds it (the movie placed it anew).
    pub(super) fn tick(&mut self, score: &mut Clip) {
        let Some((grade, frame, _)) = self.playing.as_mut() else { return };
        *frame += 1;
        let length = match grade {
            LandingGrade::Clean => CLEAN.iter().map(|layer| 6 + layer.fade_out).max(),
            LandingGrade::Sketchy => SKETCHY.iter().map(|layer| layer.frames).chain([SKETCHY_SCORE_FRAMES]).max(),
        };
        if Some(*frame) > length || !self.show(score) {
            self.stop(score);
        }
    }

    fn stop(&mut self, score: &mut Clip) {
        self.playing = None;
        for depth in DEPTHS {
            score.children.remove(&depth);
        }
    }

    /// The label's layers at its frame; false where `mcScore` no longer holds one of them.
    fn show(&self, score: &mut Clip) -> bool {
        let Some((grade, frame, [x, y])) = self.playing else { return true };
        for (layer, depth) in DEPTHS.into_iter().enumerate() {
            let (offset, turn, alpha, scale, add) = match grade {
                LandingGrade::Clean => clean(&CLEAN[layer], frame),
                LandingGrade::Sketchy => sketchy(&SKETCHY[layer], frame),
            };
            let Some(child) = score.children.get_mut(&depth) else { return false };
            let straight = (1. - turn * turn).sqrt();
            child.entry.matrix = Matrix { a: straight, b: turn, c: -turn, d: straight, tx: x + offset[0], ty: y + offset[1] };
            child.entry.colour_scale = (u32::from(alpha) << 24) | scale;
            child.entry.colour_bias = add;
        }
        if grade == LandingGrade::Sketchy && frame <= SKETCHY_SCORE_FRAMES
            && let Ok(text) = text_child(score)
        {
            #[expect(clippy::cast_precision_loss, reason = "frame counts")]
            let s = frame as f32 / SKETCHY_SCORE_FRAMES as f32;
            text.entry.colour_scale = 0xff00_0000 | grey(lerp(0., 255., s));
            text.entry.colour_bias = scaled(SKETCHY_SCORE_ADD, 1. - s);
        }
        true
    }
}

/// A `clean` layer at a frame: its offset, turn, alpha, scale and add colour.
fn clean(layer: &CleanLayer, frame: u32) -> ([f32; 2], f32, u8, u32, u32) {
    let (x, alpha) = match usize::try_from(frame) {
        Ok(early) if early < CLEAN_FADE_IN.len() => (layer.fade_in_x[early], CLEAN_FADE_IN[early]),
        _ => {
            let out = frame - 6;
            #[expect(clippy::cast_precision_loss, reason = "frame counts")]
            let left = 1. - (out as f32 / layer.fade_out as f32).min(1.);
            #[expect(clippy::cast_precision_loss, reason = "frame counts")]
            let x = layer.fade_in_x[6] + layer.slide * out.min(layer.fade_out) as f32;
            (x, channel(255. * left))
        }
    };
    ([x, 0.], 0., alpha, layer.scale, layer.add)
}

/// A `sketchy` layer at a frame: eased out to its drift and turn as it fades.
fn sketchy(layer: &SketchyLayer, frame: u32) -> ([f32; 2], f32, u8, u32, u32) {
    #[expect(clippy::cast_precision_loss, reason = "frame counts")]
    let s = (frame as f32 / layer.frames as f32).min(1.);
    let left = (1. - s) * (1. - s);
    let eased = 1. - left;
    let grey_value = lerp(f32::from(layer.grey[0]), f32::from(layer.grey[1]), eased);
    ([layer.drift[0] * eased, layer.drift[1] * eased], layer.turn * eased, channel(255. * left), grey(grey_value), SKETCHY_ADD)
}

fn lerp(from: f32, to: f32, s: f32) -> f32 {
    (to - from).mul_add(s, from)
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to a colour channel")]
fn channel(value: f32) -> u8 {
    value.round().clamp(0., 255.) as u8
}

fn grey(value: f32) -> u32 {
    let v = u32::from(channel(value));
    (v << 16) | (v << 8) | v
}

/// Each channel of an RGB colour scaled.
fn scaled(rgb: u32, s: f32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |out, shift| {
        let value = f32::from(u8::try_from((rgb >> shift) & 0xff).unwrap_or(0));
        out | (u32::from(channel(value * s)) << shift)
    })
}

fn text_child(score: &mut Clip) -> RenderResult<&mut Child> {
    score.children.values_mut().find(|child| child.entry.name.as_deref() == Some(SCORE_TEXT)).ok_or_else(|| "score text absent".into())
}

/// A placed text's left and right ends and its baseline in its parent, as the HUD draws it: from
/// its bounds' corner, moved by its alignment, its glyphs at the font's ascent.
fn extent(assets: &Assets, child: &Child) -> RenderResult<[f32; 3]> {
    let Character::Text(text) = child.clip.definition(assets)? else { return Err("not a text".into()) };
    let font = match assets.movies[child.clip.asset].movie.characters.get(text.font_id as usize) {
        Some(Some(Character::Font { name, .. })) => assets.apt_font(name)?,
        _ => return Err("text font absent".into()),
    };
    let scale = font.scale.map(|s| s * text.height);
    let units = child.clip.text.as_deref().unwrap_or_default();
    let length: f32 = units.iter().filter_map(|&unit| font.metrics.mapped_glyph(unit)).map(|glyph| glyph.advance * scale[0]).sum();
    let width = text.bounds.right - text.bounds.left;
    let align = match text.alignment {
        1 => width - length,
        2 => (width - length) * 0.5,
        _ => 0.,
    };
    let left = text.bounds.left + align;
    let m = child.entry.matrix;
    Ok([left.mul_add(m.a, m.tx), (left + length).mul_add(m.a, m.tx), font.metrics.ascent.mul_add(scale[1], text.bounds.top).mul_add(m.d, m.ty)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The curves meet Skate 3's keyframes: `clean`'s layers at its frames 11, 16, 17 and their
    /// ends, `sketchy`'s at frames 11, 16 and theirs.
    #[test]
    fn the_curves_follow_skate3_s_timelines() {
        let alpha = |(_, _, alpha, _, _): ([f32; 2], f32, u8, u32, u32)| alpha;
        let x = |(offset, _, _, _, _): ([f32; 2], f32, u8, u32, u32)| offset[0];
        assert_eq!(CLEAN.iter().map(|layer| alpha(clean(layer, 1))).collect::<Vec<_>>(), [0x43; 3]);
        assert_eq!(CLEAN.iter().map(|layer| alpha(clean(layer, 6))).collect::<Vec<_>>(), [0xff; 3]);
        assert_eq!(CLEAN.iter().map(|layer| alpha(clean(layer, 7))).collect::<Vec<_>>(), [0xea, 0xef, 0xf2]);
        assert_eq!(CLEAN.iter().map(|layer| alpha(clean(layer, 6 + layer.fade_out))).collect::<Vec<_>>(), [0; 3]);
        assert!((x(clean(&CLEAN[0], 7)) - 5.85).abs() < 0.01);
        assert!((x(clean(&CLEAN[2], 26)) - 6.).abs() < 0.2);
        assert_eq!(SKETCHY.iter().map(|layer| alpha(sketchy(layer, 0))).collect::<Vec<_>>(), [0xff; 3]);
        assert_eq!(SKETCHY.iter().map(|layer| alpha(sketchy(layer, layer.frames))).collect::<Vec<_>>(), [0; 3]);
        let near = |value: u8, native: u8| value.abs_diff(native) <= 10;
        assert!(near(alpha(sketchy(&SKETCHY[0], 1)), 0xed) && near(alpha(sketchy(&SKETCHY[0], 6)), 0x9e));
        assert!(near(alpha(sketchy(&SKETCHY[2], 6)), 0xba));
        assert!((x(sketchy(&SKETCHY[0], 13)) - 9.8).abs() < 0.3);
    }

    #[test]
    fn the_score_tint_fades_back_to_white() {
        assert_eq!(scaled(SKETCHY_SCORE_ADD, 1.), SKETCHY_SCORE_ADD);
        assert_eq!(scaled(SKETCHY_SCORE_ADD, 0.), 0);
        assert_eq!(grey(255.), 0xff_ffff);
    }
}

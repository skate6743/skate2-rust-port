//! PC port addition (labelled, optional; setting "Object Dropper", default Off): Skate 3's world
//! Object Dropper, front-end screen 55 ("od", vtable 0x82301A58, dispatcher `sub_825C61F8`), with
//! its quick menu (screen 56, `objectquickmenu.apt`). Skate 2 has no such screen; nothing here
//! runs unless the setting is on and Skate 3 data is linked (`gameplay_modes::object_dropper`).
//!
//! This owner is the screen's state only: modes, buttons, options, the undo stack and the
//! budget. The session spawns, picks up and removes the world objects it asks for, pins the
//! skater and drives the camera. Evidence: the Skate 3 recomp image (`TheSim` [0x830CFD94], `GodHand`
//! TheSim+292); see the shared notes' "STAGE 1+2 SPEC". Confidence is exact unless marked.

/// `sub_82515A38`'s wait: gives up after 4 s (exact).
pub const WAIT_TIMEOUT: f32 = 4.0;
/// The wait keeps going while speed² > 0.0025 (0.05 m/s, exact).
pub const STILL_SPEED_SQUARED: f32 = 0.0025;
/// Dynamic objects the dropper may hold in the world, world DMOs included (exact).
pub const DYNAMIC_OBJECT_LIMIT: usize = 47;
/// Full-layout snapshots the undo stack keeps (exact).
pub const UNDO_DEPTH: usize = 6;

/// GodHand+6060 option bits (exact).
pub mod option_bits {
    pub const SNAP: u8 = 0x80;
    pub const COLLISION: u8 = 0x40;
    pub const INVERT_X: u8 = 0x20;
    pub const INVERT_Y: u8 = 0x10;
    /// Always-analog rotation; forced on at world entry.
    pub const ANALOG_ROTATE: u8 = 0x08;
}

/// The quick menu's Options page rows in native order (exact).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionRow {
    Snap,
    InvertY,
    InvertX,
    CursorSpeed,
    Collision,
}
impl OptionRow {
    pub const ALL: [Self; 5] = [
        Self::Snap,
        Self::InvertY,
        Self::InvertX,
        Self::CursorSpeed,
        Self::Collision,
    ];
}

/// GodHand+6060 and +6064. Kept for the session only (user decision; nothing is saved).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub bits: u8,
    /// 0.5..=1.5 in 0.1 steps, default 1.0.
    pub cursor_speed: f32,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            bits: option_bits::SNAP | option_bits::COLLISION,
            cursor_speed: 1.0,
        }
    }
}
impl Options {
    /// `sub_825C5B78`, world entry: snap off, collision on, analog rotation on. Invert and
    /// cursor speed are kept.
    pub fn enter_world(&mut self) {
        self.bits =
            (self.bits & !option_bits::SNAP) | option_bits::COLLISION | option_bits::ANALOG_ROTATE;
    }
    #[must_use]
    pub const fn has(&self, bit: u8) -> bool {
        self.bits & bit != 0
    }
    /// The camera's yaw multiplier (GodHand+6004): -1 when inverted.
    #[must_use]
    pub const fn yaw_sign(&self) -> f32 {
        if self.has(option_bits::INVERT_X) {
            -1.0
        } else {
            1.0
        }
    }
    /// The camera's pitch multiplier (GodHand+6008).
    #[must_use]
    pub const fn pitch_sign(&self) -> f32 {
        if self.has(option_bits::INVERT_Y) {
            -1.0
        } else {
            1.0
        }
    }
    /// The slider's bar count: `int((speed - 0.4999) * 10)`, clamped to 0..=10.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=10 first"
    )]
    #[must_use]
    pub fn slider(&self) -> u8 {
        ((self.cursor_speed - 0.4999) * 10.0).clamp(0.0, 10.0) as u8
    }
    /// Left (`-1`) or right (`1`) on a row.
    pub fn adjust(&mut self, row: OptionRow, direction: i8) {
        let toggle = |bits: &mut u8, bit: u8| *bits ^= bit;
        match row {
            OptionRow::Snap => toggle(&mut self.bits, option_bits::SNAP),
            OptionRow::InvertY => toggle(&mut self.bits, option_bits::INVERT_Y),
            OptionRow::InvertX => toggle(&mut self.bits, option_bits::INVERT_X),
            OptionRow::Collision => toggle(&mut self.bits, option_bits::COLLISION),
            OptionRow::CursorSpeed => {
                let tenths = (self.cursor_speed * 10.0).round() + f32::from(direction.signum());
                self.cursor_speed = tenths.clamp(5.0, 15.0) / 10.0;
            }
        }
    }
}

/// One catalogue entry: a DMO model the world's model manager holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogItem {
    /// Localized name (`ID_SKATEPARK_OBJECT_*`, or the Skate 2 model's name).
    pub name: String,
    /// `ModelMan::mModelMap` key.
    pub model_id: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogCategory {
    pub name: String,
    pub items: Vec<CatalogItem>,
}
/// A catalogue tab: Skate 3's `dmo1`, and the PC port's labelled "Skate 2" tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogTab {
    pub name: String,
    pub categories: Vec<CatalogCategory>,
}

/// A placed object, as the undo stack snapshots it.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub model_id: u64,
    pub transform: [f32; 16],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickRow {
    Colour,
    Branding,
    Style,
    Options,
    Copy,
    Paste,
    Undo,
    Redo,
}
impl QuickRow {
    pub const ALL: [Self; 8] = [
        Self::Colour,
        Self::Branding,
        Self::Style,
        Self::Options,
        Self::Copy,
        Self::Paste,
        Self::Undo,
        Self::Redo,
    ];
}

/// What the held object is: a new one from the catalogue, or one picked up from the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    New,
    PickedUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogLevel {
    /// PC port addition (labelled): the top menu, one row per game (Skate 2, Skate 3), shown
    /// when there is more than one tab. Skate 3's catalogue starts at its categories.
    Games,
    Categories,
    Items,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Not open.
    Closed,
    /// LB + B pressed; the skater is pinned and the screen waits for them to stop.
    Waiting {
        elapsed: f32,
    },
    FreeCam,
    Catalog {
        tab: usize,
        category: usize,
        item: usize,
        level: CatalogLevel,
        swapping: bool,
    },
    Manipulate {
        held: Held,
        rotating: bool,
    },
    QuickMenu {
        row: usize,
        under: Under,
    },
    QuickOptions {
        row: usize,
        under: Under,
    },
    /// Colour (64 tints), Branding (7 brands) or Style list, opened from the quick menu.
    QuickList {
        row: QuickRow,
        index: usize,
        under: Under,
    },
    /// Back's Reset All confirmation; `yes` is the highlighted answer.
    ConfirmReset {
        yes: bool,
        under: Under,
    },
}

/// The mode a quick-menu page returns to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Under {
    FreeCam,
    Manipulate(Held),
}
impl Under {
    const fn mode(self) -> Mode {
        match self {
            Self::FreeCam => Mode::FreeCam,
            Self::Manipulate(held) => Mode::Manipulate {
                held,
                rotating: false,
            },
        }
    }
}

/// PC port (setting "Object Dropper"): the held pad states the hand reads each frame, which the
/// front-end sample does not carry: the left stick pressed and the D-pad held (up, down, left,
/// right).
#[derive(Clone, Copy, Debug, Default)]
pub struct DropperPad {
    pub left_stick_in: bool,
    pub dpad: [bool; 4],
}

/// One frame's buttons, edges unless named `_held`, read from the drained PRES sample.
#[derive(Clone, Copy, Debug, Default)]
#[expect(clippy::struct_excessive_bools, reason = "one flag per pad button")]
pub struct Input {
    pub lb_held: bool,
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub start: bool,
    pub back: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub lt: bool,
    pub rt: bool,
    pub rt_held: bool,
    pub l3: bool,
}

/// The world facts the wait step reads each frame.
#[derive(Clone, Copy, Debug)]
pub struct WaitFacts {
    pub speed_squared: f32,
    pub bailed: bool,
    /// The `GodHand` camera-start probe (`sub_82515A38`) found a start.
    pub camera_start: bool,
}

/// What the session must do for the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Sound(&'static str),
    /// `Pin(true/false)` on the local skater.
    Pin(bool),
    /// Spawn the model into the hand; `None` from the session means the budget refused it.
    Spawn {
        model_id: u64,
    },
    /// Pick up the highlighted world object.
    PickUp,
    /// Clone the highlighted object into the hand (LB + A).
    Clone,
    /// Delete the highlighted (`FreeCam`) or held (Manipulate) object.
    Delete,
    /// Place the held object; `keep_clone` with LB held.
    Place {
        keep_clone: bool,
    },
    /// B in Manipulate: a new object is removed, a picked-up one stays where it is.
    LetGo {
        remove: bool,
    },
    /// L3: put the held object back upright at its start.
    ResetObject,
    /// Remove every object the dropper placed this session.
    ResetAll,
    /// Restore a layout from the undo stack.
    Restore(Vec<Placed>),
    /// Snapshot the layout before an edit (the session answers with `push_undo`).
    Snapshot,
    /// `GodHand` shutdown and streaming reset.
    Exit,
}

/// The dropper screen.
#[derive(Debug)]
pub struct ObjectDropper {
    pub mode: Mode,
    pub options: Options,
    pub tabs: Vec<CatalogTab>,
    undo: Vec<Vec<Placed>>,
    redo: Vec<Vec<Placed>>,
    /// Work for the session, drained each frame.
    pub requests: Vec<Request>,
    /// LB held this frame: the HUD shows the shifted controls, as Skate 3's legend does.
    lb_held: bool,
}

impl ObjectDropper {
    #[must_use]
    pub fn new(tabs: Vec<CatalogTab>) -> Self {
        Self {
            mode: Mode::Closed,
            options: Options::default(),
            tabs,
            undo: Vec::new(),
            redo: Vec::new(),
            requests: Vec::new(),
            lb_held: false,
        }
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        !matches!(self.mode, Mode::Closed)
    }

    /// The LB list's B row: plays `sp_object_dropper`, pins the skater and starts the wait.
    pub fn request_open(&mut self) {
        if matches!(self.mode, Mode::Closed) {
            self.requests.push(Request::Sound("sp_object_dropper"));
            self.requests.push(Request::Pin(true));
            self.mode = Mode::Waiting { elapsed: 0.0 };
        }
    }

    /// The wait step, once a frame while `Waiting`.
    pub fn update_wait(&mut self, facts: WaitFacts, dt: f32) {
        let Mode::Waiting { elapsed } = self.mode else {
            return;
        };
        let elapsed = elapsed + dt;
        if facts.bailed || elapsed >= WAIT_TIMEOUT {
            self.requests.push(Request::Pin(false));
            self.mode = Mode::Closed;
        } else if facts.speed_squared > STILL_SPEED_SQUARED {
            self.mode = Mode::Waiting { elapsed };
        } else if facts.camera_start {
            self.options.enter_world();
            self.mode = Mode::FreeCam;
        } else {
            // The probe's bounds check failed: the screen does not open.
            self.requests.push(Request::Pin(false));
            self.mode = Mode::Closed;
        }
    }

    /// The session answers `Snapshot` with the current layout.
    pub fn push_undo(&mut self, layout: Vec<Placed>) {
        if self.undo.len() == UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.undo.push(layout);
        self.redo.clear();
    }

    /// Forget the session's layouts (map change or Reset All).
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// `sub_825D02C0`'s enable rules for the world dropper.
    #[must_use]
    pub fn row_enabled(&self, row: QuickRow, under: Under) -> bool {
        match row {
            // Props are not colourizable or styleable; with nothing held there is no target.
            QuickRow::Colour | QuickRow::Style => under == Under::FreeCam,
            QuickRow::Branding | QuickRow::Options => true,
            // No group select in the world: nothing to copy, so no clipboard to paste.
            QuickRow::Copy | QuickRow::Paste => false,
            QuickRow::Undo => !self.undo.is_empty(),
            QuickRow::Redo => !self.redo.is_empty(),
        }
    }

    fn next_row(&self, from: usize, step: isize, under: Under) -> usize {
        let count = QuickRow::ALL.len();
        let mut row = from;
        for _ in 0..count {
            row = if step < 0 {
                (row + count - 1) % count
            } else {
                (row + 1) % count
            };
            if self.row_enabled(QuickRow::ALL[row], under) {
                return row;
            }
        }
        from
    }

    fn first_row(&self, under: Under) -> usize {
        self.next_row(QuickRow::ALL.len() - 1, 1, under)
    }

    /// The session's layout, for redo of an undo. Called with the current layout.
    fn undo_step(&mut self, current: Vec<Placed>) {
        if let Some(layout) = self.undo.pop() {
            self.redo.push(current);
            self.requests.push(Request::Restore(layout));
        }
    }
    fn redo_step(&mut self, current: Vec<Placed>) {
        if let Some(layout) = self.redo.pop() {
            self.undo.push(current);
            self.requests.push(Request::Restore(layout));
        }
    }

    /// One frame of an open screen. `layout` is the current placed set (for undo/redo);
    /// `highlighted` says the cursor is over a world object.
    pub fn update(&mut self, input: Input, highlighted: bool, layout: &[Placed]) {
        self.lb_held = input.lb_held;
        match self.mode {
            Mode::Closed | Mode::Waiting { .. } => {}
            Mode::FreeCam => self.free_cam(input, highlighted),
            Mode::Catalog { .. } => self.catalog(input),
            Mode::Manipulate { held, .. } => self.manipulate(input, held),
            Mode::QuickMenu { row, under } => self.quick_menu(input, row, under, layout),
            Mode::QuickOptions { row, under } => {
                if input.b {
                    self.mode = Mode::QuickMenu { row: 3, under };
                } else if input.up || input.down {
                    let count = OptionRow::ALL.len();
                    let row = if input.up {
                        (row + count - 1) % count
                    } else {
                        (row + 1) % count
                    };
                    self.mode = Mode::QuickOptions { row, under };
                } else if input.left || input.right {
                    self.options
                        .adjust(OptionRow::ALL[row], if input.left { -1 } else { 1 });
                }
            }
            Mode::QuickList { row, index, under } => {
                let count = match row {
                    QuickRow::Colour => 64,
                    QuickRow::Branding => 7,
                    _ => 3,
                };
                // The colour grid is 8 x 8; the lists move one row at a time.
                let (step, side) = if row == QuickRow::Colour {
                    (8, 1)
                } else {
                    (1, 0)
                };
                let back = QuickRow::ALL.iter().position(|r| *r == row).unwrap_or(0);
                if input.b || input.a {
                    // With no colourizable target, A applies nothing and B reverts nothing.
                    self.mode = Mode::QuickMenu { row: back, under };
                } else {
                    let index = if input.up {
                        index.checked_sub(step).unwrap_or(index)
                    } else if input.down && index + step < count {
                        index + step
                    } else if input.left && side > 0 && index % 8 > 0 {
                        index - 1
                    } else if input.right && side > 0 && index % 8 < 7 {
                        index + 1
                    } else {
                        index
                    };
                    self.mode = Mode::QuickList { row, index, under };
                }
            }
            Mode::ConfirmReset { yes, under } => {
                if input.left || input.right || input.up || input.down {
                    self.mode = Mode::ConfirmReset { yes: !yes, under };
                } else if input.a {
                    if yes {
                        self.requests.push(Request::Snapshot);
                        self.requests.push(Request::ResetAll);
                        self.mode = Mode::FreeCam;
                    } else {
                        self.mode = under.mode();
                    }
                } else if input.b {
                    self.mode = under.mode();
                }
            }
        }
    }

    fn free_cam(&mut self, input: Input, highlighted: bool) {
        if input.a && highlighted {
            self.requests.push(Request::Snapshot);
            if input.lb_held {
                self.requests.push(Request::Clone);
                self.mode = Mode::Manipulate {
                    held: Held::New,
                    rotating: false,
                };
            } else {
                self.requests.push(Request::PickUp);
                self.mode = Mode::Manipulate {
                    held: Held::PickedUp,
                    rotating: false,
                };
            }
        } else if input.y && highlighted {
            self.requests.push(Request::Snapshot);
            self.requests.push(Request::Delete);
        } else if input.x {
            self.mode = self.catalog_entry(false);
        } else if input.b {
            self.requests.push(Request::Sound("sp_object_dropper_exit"));
            self.requests.push(Request::Exit);
            self.requests.push(Request::Pin(false));
            self.mode = Mode::Closed;
        } else if input.start {
            self.mode = Mode::QuickMenu {
                row: self.first_row(Under::FreeCam),
                under: Under::FreeCam,
            };
        } else if input.back {
            self.mode = Mode::ConfirmReset {
                yes: false,
                under: Under::FreeCam,
            };
        }
    }

    /// The catalogue as X opens it: the game menu with more than one tab, else the categories.
    fn catalog_entry(&self, swapping: bool) -> Mode {
        Mode::Catalog {
            tab: 0,
            category: 0,
            item: 0,
            level: if self.tabs.len() > 1 {
                CatalogLevel::Games
            } else {
                CatalogLevel::Categories
            },
            swapping,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one catalog level switch, kept whole"
    )]
    fn catalog(&mut self, input: Input) {
        let Mode::Catalog {
            tab,
            category,
            item,
            level,
            swapping,
        } = self.mode
        else {
            return;
        };
        let tabs = self.tabs.len();
        let categories = self.tabs.get(tab).map_or(0, |t| t.categories.len());
        let items = self
            .tabs
            .get(tab)
            .and_then(|t| t.categories.get(category))
            .map_or(0, |c| c.items.len());
        let back_to = if swapping {
            Mode::Manipulate {
                held: Held::New,
                rotating: false,
            }
        } else {
            Mode::FreeCam
        };
        let mut next = self.mode;
        match level {
            CatalogLevel::Games => {
                if input.a && categories > 0 {
                    next = Mode::Catalog {
                        tab,
                        category: 0,
                        item: 0,
                        level: CatalogLevel::Categories,
                        swapping,
                    };
                } else if input.b {
                    next = back_to;
                } else if input.up && tab > 0 {
                    next = Mode::Catalog {
                        tab: tab - 1,
                        category,
                        item,
                        level,
                        swapping,
                    };
                } else if input.down && tab + 1 < tabs {
                    next = Mode::Catalog {
                        tab: tab + 1,
                        category,
                        item,
                        level,
                        swapping,
                    };
                }
            }
            CatalogLevel::Categories => {
                if input.a && categories > 0 {
                    next = Mode::Catalog {
                        tab,
                        category,
                        item: 0,
                        level: CatalogLevel::Items,
                        swapping,
                    };
                } else if input.b {
                    next = if tabs > 1 {
                        Mode::Catalog {
                            tab,
                            category: 0,
                            item: 0,
                            level: CatalogLevel::Games,
                            swapping,
                        }
                    } else {
                        back_to
                    };
                } else if input.up && category > 0 {
                    next = Mode::Catalog {
                        tab,
                        category: category - 1,
                        item,
                        level,
                        swapping,
                    };
                } else if input.down && category + 1 < categories {
                    next = Mode::Catalog {
                        tab,
                        category: category + 1,
                        item,
                        level,
                        swapping,
                    };
                }
            }
            CatalogLevel::Items => {
                if input.a && item < items {
                    let model_id = self.tabs[tab].categories[category].items[item].model_id;
                    if swapping {
                        self.requests.push(Request::LetGo { remove: true });
                    } else {
                        self.requests.push(Request::Snapshot);
                    }
                    self.requests.push(Request::Spawn { model_id });
                    next = Mode::Manipulate {
                        held: Held::New,
                        rotating: false,
                    };
                } else if input.b {
                    next = Mode::Catalog {
                        tab,
                        category,
                        item: 0,
                        level: CatalogLevel::Categories,
                        swapping,
                    };
                } else if input.up && item > 0 {
                    next = Mode::Catalog {
                        tab,
                        category,
                        item: item - 1,
                        level,
                        swapping,
                    };
                } else if input.down && item + 1 < items {
                    next = Mode::Catalog {
                        tab,
                        category,
                        item: item + 1,
                        level,
                        swapping,
                    };
                }
            }
        }
        self.mode = next;
    }

    fn manipulate(&mut self, input: Input, held: Held) {
        let rotating = input.rt_held;
        if input.a {
            self.requests.push(Request::Place {
                keep_clone: input.lb_held,
            });
            if !input.lb_held {
                self.mode = Mode::FreeCam;
                return;
            }
        } else if input.b {
            self.requests.push(Request::LetGo {
                remove: held == Held::New,
            });
            self.mode = Mode::FreeCam;
            return;
        } else if input.y {
            self.requests.push(Request::Delete);
            self.mode = Mode::FreeCam;
            return;
        } else if input.x {
            self.mode = self.catalog_entry(true);
            return;
        } else if input.l3 {
            self.requests.push(Request::ResetObject);
        } else if input.start {
            let under = Under::Manipulate(held);
            self.mode = Mode::QuickMenu {
                row: self.first_row(under),
                under,
            };
            return;
        } else if input.back {
            self.mode = Mode::ConfirmReset {
                yes: false,
                under: Under::Manipulate(held),
            };
            return;
        }
        self.mode = Mode::Manipulate { held, rotating };
    }

    fn quick_menu(&mut self, input: Input, row: usize, under: Under, layout: &[Placed]) {
        if input.b || input.start {
            self.mode = under.mode();
        } else if input.up {
            self.mode = Mode::QuickMenu {
                row: self.next_row(row, -1, under),
                under,
            };
        } else if input.down {
            self.mode = Mode::QuickMenu {
                row: self.next_row(row, 1, under),
                under,
            };
        } else if input.a && self.row_enabled(QuickRow::ALL[row], under) {
            match QuickRow::ALL[row] {
                row @ (QuickRow::Colour | QuickRow::Branding | QuickRow::Style) => {
                    self.mode = Mode::QuickList {
                        row,
                        index: 0,
                        under,
                    };
                }
                QuickRow::Options => self.mode = Mode::QuickOptions { row: 0, under },
                QuickRow::Undo => {
                    self.undo_step(layout.to_vec());
                    self.mode = under.mode();
                }
                QuickRow::Redo => {
                    self.redo_step(layout.to_vec());
                    self.mode = under.mode();
                }
                QuickRow::Copy | QuickRow::Paste => {}
            }
        }
    }

    /// The catalogue item under the highlight, while the item list is up (its preview's model).
    #[must_use]
    pub fn highlighted_item(&self) -> Option<u64> {
        let Mode::Catalog {
            tab,
            category,
            item,
            level: CatalogLevel::Items,
            ..
        } = self.mode
        else {
            return None;
        };
        Some(
            self.tabs
                .get(tab)?
                .categories
                .get(category)?
                .items
                .get(item)?
                .model_id,
        )
    }

    /// The session refused a spawn (budget, or the model is not resident): back to `FreeCam`.
    pub fn spawn_refused(&mut self) {
        if matches!(
            self.mode,
            Mode::Manipulate {
                held: Held::New,
                ..
            }
        ) {
            self.mode = Mode::FreeCam;
        }
    }

    /// The map changed or the game is leaving the world: everything placed goes, as in Skate 3.
    pub fn reset_session(&mut self) {
        if !matches!(self.mode, Mode::Closed) {
            self.requests.push(Request::Pin(false));
        }
        self.mode = Mode::Closed;
        self.clear_history();
    }
}

impl QuickRow {
    const fn label(self) -> &'static str {
        match self {
            Self::Colour => "Colour",
            Self::Branding => "Branding",
            Self::Style => "Style",
            Self::Options => "Options",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
        }
    }
}

/// A button in the HUD: the Skate 2 glyph (`button_<glyph>.Texture`) and its label, a HAL id or a
/// `#` literal.
pub type HudButton = (&'static str, String);

/// What the PC port draws for the dropper (labelled: Skate 3's `objectdropper.apt` is not played).
/// Skate 2's own front-end parts carry it: the letterbox (its title and bottom `button_menu`)
/// while the hand is out, and the phone list (`phonelist`, the screen Skate 3's dropper quick
/// menu also is) for the catalogue and the quick menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hud {
    /// The letterbox's title and up to four buttons.
    Bar {
        title: String,
        buttons: Vec<HudButton>,
    },
    /// A phone list over the letterbox: title, rows (text, enabled) and the highlighted row.
    List {
        title: String,
        rows: Vec<(String, bool)>,
        selected: usize,
        buttons: Vec<HudButton>,
    },
}

fn button(glyph: &'static str, label: &str) -> HudButton {
    (glyph, label.to_owned())
}

fn list(title: &str, rows: Vec<(String, bool)>, selected: usize, buttons: Vec<HudButton>) -> Hud {
    Hud::List {
        title: title.to_owned(),
        rows,
        selected,
        buttons,
    }
}

impl ObjectDropper {
    /// The HUD for the current mode, `None` while closed. `highlighted` says the cursor is over
    /// a placed object.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per dropper screen, as the Skate 3 HUD switch"
    )]
    pub fn hud(&self, highlighted: bool) -> Option<Hud> {
        let on = |bit| if self.options.has(bit) { "On" } else { "Off" };
        let select = || button("A", "ID_COMMON_SELECT");
        let back = || button("B", "ID_COMMON_BACK");
        Some(match self.mode {
            Mode::Closed => return None,
            Mode::Waiting { .. } => Hud::Bar {
                title: "OBJECT DROPPER".into(),
                buttons: Vec::new(),
            },
            Mode::FreeCam => Hud::Bar {
                title: "OBJECT DROPPER".into(),
                buttons: match (self.lb_held, highlighted) {
                    (true, true) => vec![
                        button("A", "#Clone"),
                        button("Y", "#Delete"),
                        button("Back", "#Reset all"),
                        button("Start", "#Menu"),
                    ],
                    (true, false) => vec![button("Back", "#Reset all"), button("Start", "#Menu")],
                    (false, true) => vec![
                        button("A", "#Pick up"),
                        button("X", "#Objects"),
                        button("L_Bumper", "#More"),
                        button("B", "#Exit"),
                    ],
                    (false, false) => vec![
                        button("X", "#Objects"),
                        button("DPad_UpDown", "#Height"),
                        button("L_Bumper", "#More"),
                        button("B", "#Exit"),
                    ],
                },
            },
            Mode::Manipulate { held, rotating } => {
                let let_go = if held == Held::New {
                    "#Cancel"
                } else {
                    "#Let go"
                };
                Hud::Bar {
                    title: if rotating { "ROTATE" } else { "MOVE" }.into(),
                    buttons: if rotating {
                        vec![button("Stick_Left", "#Rotate"), button("A", "#Place")]
                    } else if self.lb_held {
                        vec![
                            button("A", "#Place and clone"),
                            button("X", "#Swap"),
                            button("Y", "#Delete"),
                            button("L3_Click", "#Reset"),
                        ]
                    } else {
                        vec![
                            button("A", "#Place"),
                            button("R_Trigger", "#Rotate"),
                            button("L_Bumper", "#More"),
                            button("B", let_go),
                        ]
                    },
                }
            }
            Mode::Catalog {
                tab,
                category,
                item,
                level,
                ..
            } => {
                let tab_ref = self.tabs.get(tab);
                let category_ref = tab_ref.and_then(|t| t.categories.get(category));
                match level {
                    CatalogLevel::Games => list(
                        "OBJECTS",
                        self.tabs
                            .iter()
                            .map(|t| {
                                if t.categories.is_empty() {
                                    (format!("{} (not available yet)", t.name), false)
                                } else {
                                    (t.name.clone(), true)
                                }
                            })
                            .collect(),
                        tab,
                        vec![select(), back()],
                    ),
                    CatalogLevel::Categories => list(
                        tab_ref.map_or("", |t| t.name.as_str()),
                        tab_ref.map_or_else(Vec::new, |t| {
                            t.categories
                                .iter()
                                .map(|c| (c.name.clone(), !c.items.is_empty()))
                                .collect()
                        }),
                        category,
                        vec![select(), back()],
                    ),
                    CatalogLevel::Items => list(
                        category_ref.map_or("", |c| c.name.as_str()),
                        category_ref.map_or_else(Vec::new, |c| {
                            c.items.iter().map(|i| (i.name.clone(), true)).collect()
                        }),
                        item,
                        vec![button("A", "#Drop"), back()],
                    ),
                }
            }
            Mode::QuickMenu { row, under } => list(
                "MENU",
                QuickRow::ALL
                    .iter()
                    .map(|&r| (r.label().to_owned(), self.row_enabled(r, under)))
                    .collect(),
                row,
                vec![select(), back()],
            ),
            Mode::QuickOptions { row, .. } => list(
                "OPTIONS",
                OptionRow::ALL
                    .iter()
                    .map(|r| {
                        let text = match r {
                            OptionRow::Snap => format!("Snapping: {}", on(option_bits::SNAP)),
                            OptionRow::InvertY => {
                                format!("Invert Y: {}", on(option_bits::INVERT_Y))
                            }
                            OptionRow::InvertX => {
                                format!("Invert X: {}", on(option_bits::INVERT_X))
                            }
                            OptionRow::Collision => {
                                format!("Collision: {}", on(option_bits::COLLISION))
                            }
                            OptionRow::CursorSpeed => {
                                format!("Cursor Speed: {}/10", self.options.slider())
                            }
                        };
                        (text, true)
                    })
                    .collect(),
                row,
                vec![button("DPad_Arrows", "#Change"), back()],
            ),
            Mode::QuickList { row, index, .. } => {
                let count = match row {
                    QuickRow::Colour => 64,
                    QuickRow::Branding => 7,
                    _ => 3,
                };
                // Skate 3's entries (`ID_SKATEPARK_BRAND_*`, the `fe_park_itemtypes` visual
                // types); the colour grid's 64 tints show as their number (PC port text).
                let rows: Vec<(String, bool)> = match row {
                    QuickRow::Branding => BRANDS.iter().map(|b| ((*b).to_owned(), false)).collect(),
                    QuickRow::Style => STYLES.iter().map(|s| ((*s).to_owned(), false)).collect(),
                    _ => vec![(format!("{} {}/{count}", row.label(), index + 1), false)],
                };
                let selected = if rows.len() > 1 { index } else { 0 };
                list(row.label(), rows, selected, vec![back()])
            }
            Mode::ConfirmReset { yes, .. } => list(
                "RESET ALL OBJECTS?",
                vec![("Yes".into(), true), ("No".into(), true)],
                usize::from(!yes),
                vec![select(), back()],
            ),
        })
    }
}

/// Branding's rows: Skate 3's `ID_SKATEPARK_BRAND_OFF`, `_LOCAL`, `_ONLINE` and
/// `_USERCREATED1..4` (`GetNumBrands` = 7), as PC port text.
const BRANDS: [&str; 7] = [
    "Off",
    "Local",
    "Online",
    "User Created 1",
    "User Created 2",
    "User Created 3",
    "User Created 4",
];
/// Style's rows: the `fe_park_itemtypes` visual types (`ID_SKATEPARK_VISUALTYPE_*`).
const STYLES: [&str; 3] = ["Downtown", "Industrial", "University"];

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs() -> Vec<CatalogTab> {
        let item = |name: &str, model_id| CatalogItem {
            name: name.into(),
            model_id,
        };
        vec![
            CatalogTab {
                name: "dmo1".into(),
                categories: vec![CatalogCategory {
                    name: "Barriers".into(),
                    items: vec![item("a", 1), item("b", 2)],
                }],
            },
            CatalogTab {
                name: "Skate 2".into(),
                categories: vec![CatalogCategory {
                    name: "Props".into(),
                    items: vec![item("c", 3)],
                }],
            },
        ]
    }
    fn press(f: impl FnOnce(&mut Input)) -> Input {
        let mut input = Input::default();
        f(&mut input);
        input
    }
    fn open() -> ObjectDropper {
        let mut dropper = ObjectDropper::new(tabs());
        dropper.request_open();
        dropper.update_wait(
            WaitFacts {
                speed_squared: 0.0,
                bailed: false,
                camera_start: true,
            },
            1.0 / 60.0,
        );
        dropper.requests.clear();
        dropper
    }

    #[test]
    fn wait_keeps_going_while_moving_and_gives_up_at_four_seconds() {
        let mut dropper = ObjectDropper::new(tabs());
        dropper.request_open();
        assert_eq!(
            dropper.requests,
            [Request::Sound("sp_object_dropper"), Request::Pin(true)]
        );
        dropper.requests.clear();
        let moving = WaitFacts {
            speed_squared: 0.01,
            bailed: false,
            camera_start: true,
        };
        for _ in 0..239 {
            dropper.update_wait(moving, 1.0 / 60.0);
        }
        assert!(matches!(dropper.mode, Mode::Waiting { .. }));
        dropper.update_wait(moving, 1.0 / 60.0 + 0.001);
        assert_eq!(dropper.mode, Mode::Closed);
        assert_eq!(dropper.requests, [Request::Pin(false)]);
    }

    #[test]
    fn opening_forces_snap_off_and_keeps_invert_and_speed() {
        let mut dropper = ObjectDropper::new(tabs());
        dropper.options.bits = option_bits::SNAP | option_bits::INVERT_X;
        dropper.options.cursor_speed = 1.3;
        dropper.request_open();
        dropper.update_wait(
            WaitFacts {
                speed_squared: 0.0,
                bailed: false,
                camera_start: true,
            },
            0.1,
        );
        assert_eq!(dropper.mode, Mode::FreeCam);
        assert_eq!(
            dropper.options.bits,
            option_bits::INVERT_X | option_bits::COLLISION | option_bits::ANALOG_ROTATE
        );
        assert!((dropper.options.cursor_speed - 1.3).abs() < 1e-6);
    }

    #[test]
    fn cursor_speed_slider_steps_and_clamps() {
        let mut options = Options::default();
        assert_eq!(options.slider(), 5);
        for _ in 0..8 {
            options.adjust(OptionRow::CursorSpeed, 1);
        }
        assert!((options.cursor_speed - 1.5).abs() < 1e-6);
        assert_eq!(options.slider(), 10);
        for _ in 0..12 {
            options.adjust(OptionRow::CursorSpeed, -1);
        }
        assert_eq!(options.slider(), 0);
    }

    #[test]
    fn catalogue_spawns_into_the_hand_and_b_removes_a_new_object() {
        let mut dropper = open();
        dropper.update(press(|i| i.x = true), false, &[]);
        // Games menu, then the first game's categories, then its items.
        dropper.update(press(|i| i.a = true), false, &[]);
        dropper.update(press(|i| i.a = true), false, &[]);
        dropper.update(press(|i| i.down = true), false, &[]);
        dropper.update(press(|i| i.a = true), false, &[]);
        assert_eq!(
            dropper.requests,
            [Request::Snapshot, Request::Spawn { model_id: 2 }]
        );
        dropper.requests.clear();
        dropper.update(press(|i| i.b = true), false, &[]);
        assert_eq!(dropper.requests, [Request::LetGo { remove: true }]);
        assert_eq!(dropper.mode, Mode::FreeCam);
    }

    #[test]
    fn games_menu_first_with_more_than_one_tab() {
        let mut dropper = open();
        dropper.tabs.push(CatalogTab {
            name: "Skate 3".into(),
            categories: Vec::new(),
        });
        dropper.update(press(|i| i.x = true), false, &[]);
        assert!(matches!(
            dropper.mode,
            Mode::Catalog {
                level: CatalogLevel::Games,
                ..
            }
        ));
        let Some(Hud::List { rows, .. }) = dropper.hud(false) else {
            panic!("the games menu is a list");
        };
        assert_eq!(rows.len(), 3);
        assert!(!rows[2].1, "an empty game is shown but not selectable");
        // An empty game does not open.
        dropper.update(press(|i| i.down = true), false, &[]);
        dropper.update(press(|i| i.down = true), false, &[]);
        dropper.update(press(|i| i.a = true), false, &[]);
        assert!(matches!(
            dropper.mode,
            Mode::Catalog {
                tab: 2,
                level: CatalogLevel::Games,
                ..
            }
        ));
        // B from a game's categories goes back to the games menu, then out.
        dropper.update(press(|i| i.up = true), false, &[]);
        dropper.update(press(|i| i.a = true), false, &[]);
        dropper.update(press(|i| i.b = true), false, &[]);
        assert!(matches!(
            dropper.mode,
            Mode::Catalog {
                tab: 1,
                level: CatalogLevel::Games,
                ..
            }
        ));
        dropper.update(press(|i| i.b = true), false, &[]);
        assert_eq!(dropper.mode, Mode::FreeCam);
        // One tab: the catalogue starts at its categories.
        dropper.tabs.truncate(1);
        dropper.update(press(|i| i.x = true), false, &[]);
        assert!(matches!(
            dropper.mode,
            Mode::Catalog {
                level: CatalogLevel::Categories,
                ..
            }
        ));
    }

    #[test]
    fn lb_shows_the_shifted_bar() {
        let mut dropper = open();
        dropper.update(press(|i| i.lb_held = true), true, &[]);
        let Some(Hud::Bar { buttons, .. }) = dropper.hud(true) else {
            panic!("free cam is a bar");
        };
        assert_eq!(buttons[0], ("A", "#Clone".to_owned()));
        assert!(buttons.len() <= 4);
    }

    #[test]
    fn picked_up_object_stays_on_b() {
        let mut dropper = open();
        dropper.update(press(|i| i.a = true), true, &[]);
        assert_eq!(dropper.requests, [Request::Snapshot, Request::PickUp]);
        dropper.requests.clear();
        dropper.update(press(|i| i.b = true), true, &[]);
        assert_eq!(dropper.requests, [Request::LetGo { remove: false }]);
    }

    #[test]
    fn quick_menu_skips_disabled_rows_and_undo_keeps_six() {
        let mut dropper = open();
        dropper.update(press(|i| i.start = true), false, &[]);
        // Colour is the first enabled row with nothing held.
        assert_eq!(
            dropper.mode,
            Mode::QuickMenu {
                row: 0,
                under: Under::FreeCam
            }
        );
        dropper.mode = Mode::QuickMenu {
            row: 3,
            under: Under::FreeCam,
        };
        dropper.update(press(|i| i.down = true), false, &[]);
        // Copy, Paste, Undo and Redo are all off: wraps to Colour.
        assert_eq!(
            dropper.mode,
            Mode::QuickMenu {
                row: 0,
                under: Under::FreeCam
            }
        );
        for n in 0..8 {
            dropper.push_undo(vec![Placed {
                model_id: n,
                transform: [0.0; 16],
            }]);
        }
        assert_eq!(dropper.undo.len(), UNDO_DEPTH);
        dropper.mode = Mode::QuickMenu {
            row: 6,
            under: Under::FreeCam,
        };
        dropper.update(press(|i| i.a = true), false, &[]);
        assert_eq!(
            dropper.requests,
            [Request::Restore(vec![Placed {
                model_id: 7,
                transform: [0.0; 16]
            }])]
        );
        assert!(dropper.row_enabled(QuickRow::Redo, Under::FreeCam));
    }

    #[test]
    fn exit_unpins_and_reset_all_confirms() {
        let mut dropper = open();
        dropper.update(press(|i| i.back = true), false, &[]);
        dropper.update(press(|i| i.left = true), false, &[]);
        dropper.update(press(|i| i.a = true), false, &[]);
        assert_eq!(dropper.requests, [Request::Snapshot, Request::ResetAll]);
        dropper.requests.clear();
        dropper.update(press(|i| i.b = true), false, &[]);
        assert_eq!(
            dropper.requests,
            [
                Request::Sound("sp_object_dropper_exit"),
                Request::Exit,
                Request::Pin(false)
            ]
        );
        assert!(!dropper.is_open());
    }
}

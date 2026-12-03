//! PC port addition (labelled, optional; setting "Object Dropper"): the Object Dropper's HUD.
//! Skate 3's `objectdropper.apt` is not played. Skate 2's own front-end parts carry the
//! `ObjectDropper::hud` view instead:
//! - the letterbox (asset 11, `letterbox::LetterBox`): its page title and bottom `button_menu`
//!   (`map_movie::configure_button_items`, the map's `UpdateLetterBox` layout) while the hand is
//!   out;
//! - the phone list (`phonelist.apt`, `contacts_movie::ASSET`, the screen Skate 3's own dropper
//!   quick menu is) for the catalogue, the quick menu and the reset confirmation, laid out as
//!   `contacts_movie` lays out its menu page (`menu` / `menu_scrollbar`, six rows, the
//!   `ITEMLABEL_PhoneList*` rows, the `HelveticaBold` 16 button bar).
use super::{
    assets::Assets,
    clips::Clip,
    contacts_movie::{ASSET as PHONE, PICKER},
    letterbox::LetterBox,
    map_movie,
};
use crate::gpu_renderer::RenderResult;
use skate2_core::ui::object_dropper::{Hud, HudButton};

/// Rows the phone's menu page shows before it scrolls.
const PHONE_ROWS: usize = 6;
/// `contacts_movie`'s menu-page scrollbar length.
const SCROLLBAR_LENGTH: f32 = 247.;
pub(super) struct ObjectDropperMovie {
    pub letterbox: LetterBox,
    /// The phone list; hidden until a list opens, and again after its outro.
    pub phone: Clip,
    shown: Option<Hud>,
    phone_open: bool,
    /// The phone page's title and row count: a change re-lays the page.
    page: Option<(String, usize)>,
    /// First visible row.
    start: usize,
}

impl ObjectDropperMovie {
    pub fn new(assets: &Assets) -> RenderResult<Self> {
        let mut phone = Clip::new(assets, PHONE, 0)?;
        phone.visible = false;
        Ok(Self {
            letterbox: LetterBox::new(assets)?,
            phone,
            shown: None,
            phone_open: false,
            page: None,
            start: 0,
        })
    }

    pub const fn open(&self) -> bool {
        self.shown.is_some()
    }

    pub fn tick(&mut self, assets: &Assets) -> RenderResult<()> {
        self.letterbox.tick(assets)?;
        if self.phone.visible {
            self.phone.tick(assets)?;
        }
        let mut calls = Vec::new();
        self.phone.take_calls(&mut calls);
        for call in calls {
            match call {
                "ContactsIntro" => {}
                "ContactsOutro" => {
                    if !self.phone_open {
                        self.phone.visible = false;
                    }
                }
                _ => return Err(format!("unknown Object Dropper phone callback {call}").into()),
            }
        }
        Ok(())
    }

    /// The dropper's HUD this frame, `None` to take it down.
    pub fn update(&mut self, assets: &Assets, hud: Option<&Hud>) -> RenderResult<()> {
        if hud == self.shown.as_ref() {
            return Ok(());
        }
        match hud {
            None => {
                self.letterbox.enable(assets, false)?;
                self.close_phone(assets)?;
            }
            Some(Hud::Bar { title, buttons }) => {
                self.letterbox.enable(assets, true)?;
                self.letterbox.set_title(title)?;
                self.set_bar(assets, buttons)?;
                self.close_phone(assets)?;
            }
            Some(Hud::List {
                title,
                rows,
                selected,
                buttons,
            }) => {
                self.letterbox.enable(assets, true)?;
                // The phone's header names the page; the letterbox title would sit under it.
                self.letterbox.set_title("")?;
                self.set_bar(assets, &[])?;
                let opening = !self.phone_open;
                if opening {
                    self.phone = Clip::new(assets, PHONE, 0)?;
                    self.phone_open = true;
                    self.page = None;
                }
                self.populate(assets, title, rows, *selected, buttons)?;
                if opening {
                    self.phone.goto(assets, "intro")?;
                }
            }
        }
        self.shown = hud.cloned();
        Ok(())
    }

    fn set_bar(&mut self, assets: &Assets, buttons: &[HudButton]) -> RenderResult<()> {
        let items: Vec<(&str, &str)> = buttons.iter().map(|(b, l)| (*b, l.as_str())).collect();
        map_movie::configure_button_items(
            self.letterbox
                .clip
                .named(&["mcLetterbox", "mInfo", "mcBottomMenu", "mButtonMenu"])?,
            assets,
            &items,
            0xffff_ffec,
        )
    }

    fn close_phone(&mut self, assets: &Assets) -> RenderResult<()> {
        if std::mem::take(&mut self.phone_open) {
            self.phone.goto(assets, "outro")?;
        }
        self.page = None;
        Ok(())
    }

    /// `contacts_movie`'s menu page, with the dropper's rows.
    fn populate(
        &mut self,
        assets: &Assets,
        title: &str,
        rows: &[(String, bool)],
        selected: usize,
        buttons: &[HudButton],
    ) -> RenderResult<()> {
        let page = (title.to_owned(), rows.len());
        let changed = self.page.as_ref() != Some(&page);
        if changed {
            self.start = 0;
        }
        self.page = Some(page);
        let scrolling = rows.len() > PHONE_ROWS;
        let quick = self.phone.named(&["mcQuickMenu"])?;
        if changed {
            quick.goto(assets, if scrolling { "menu_scrollbar" } else { "menu" })?;
        }
        let header: Vec<u16> = title.encode_utf16().collect();
        quick.named(&["mcTextHeader", "labelText"])?.text = Some(header.clone());
        quick.named(&["mcTextHeader", "labelText_glow"])?.text = Some(header);
        self.start = self.start.min(selected);
        if selected >= self.start + PHONE_ROWS {
            self.start = selected + 1 - PHONE_ROWS;
        }
        let rows: Vec<(&str, bool)> = rows.iter().map(|(t, e)| (t.as_str(), *e)).collect();
        let picker = quick.named(&["mMenuPicker", "mMenuPicker"])?;
        if changed {
            picker.named(&["mItemGroup"])?.children.clear();
        }
        picker
            .properties
            .insert("picker_item_asset".into(), PICKER.to_string());
        picker.properties.insert(
            "picker_item_export".into(),
            if scrolling {
                "ITEMLABEL_PhoneListShort"
            } else {
                "ITEMLABEL_PhoneListLong"
            }
            .into(),
        );
        picker
            .properties
            .insert("picker_item_offset".into(), "38".into());
        map_movie::update_picker(picker, assets, &rows, selected, self.start, PHONE_ROWS, false)?;
        if scrolling {
            map_movie::update_scrollbar(
                quick.named(&["mScrollbar"])?,
                assets,
                rows.len(),
                PHONE_ROWS,
                self.start,
                SCROLLBAR_LENGTH,
            )?;
        }
        let items: Vec<(&str, &str)> = buttons.iter().map(|(b, l)| (*b, l.as_str())).collect();
        map_movie::styled_button_items(
            quick.named(&["mBottomPanel", "mButtonMenu"])?,
            assets,
            &items,
            0xffc6_e4fc, // contacts_movie: 0xff00_0000 | 13_034_748
            true,
            "HelveticaBold",
            16.,
        )
    }
}

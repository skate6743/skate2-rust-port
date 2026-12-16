//! PC port: the system's clipboard, which the online hub's Copy Code puts the lobby code on.
//! On Linux the program that copied text hands it to each paste, so the clipboard opens on the
//! first copy and stays open for the life of the game. Wayland's clipboard goes through the
//! compositor's data control protocol where the compositor has one, otherwise through X11
//! (XWayland); a desktop with neither takes no copy.

#[derive(Default)]
pub(crate) struct Clipboard {
    clipboard: Option<arboard::Clipboard>,
}

impl Clipboard {
    /// `text` goes on the clipboard.
    pub(crate) fn copy(&mut self, text: &str) -> Result<(), arboard::Error> {
        let mut clipboard = self.clipboard.take().map_or_else(arboard::Clipboard::new, Ok)?;
        let copied = clipboard.set_text(text);
        self.clipboard = Some(clipboard);
        copied
    }
}

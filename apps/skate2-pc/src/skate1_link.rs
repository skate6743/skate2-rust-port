//! PC port addition: the Skate 1 disc linked on the Downloadable Content screen (Link Skate 1
//! Data, `config.json`'s `skate1_data`; `skate2_core::skate1`). The player picks Skate 1's
//! `default.xex` or disc image; an image is read in place as the folder. A launch opens it again,
//! and its city's stream joins the game's mounts.
use crate::dlc_link::LinkProgress;
use skate2_core::{
    skate1::{self, Skate1Data, Skate1Error},
    skate3::folder_of_pick,
    ui::{dlc_menu::Pack, game_config::GameConfig},
};
use skate2_formats::mount::MountSet;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};

/// What the picker's thread sends: whether a file was picked, then its folder opened as Skate 1's.
enum Picked {
    File(bool),
    Opened(PathBuf, Result<Skate1Data, Skate1Error>),
}

pub(crate) struct Skate1Link {
    mounts: Arc<MountSet>,
    picker: Option<mpsc::Receiver<Picked>>,
}

/// Where the city's index is kept: beside `config.json`.
fn kept_index() -> Option<PathBuf> {
    GameConfig::path().ok().map(|path| path.with_file_name("skate1_index.bin"))
}

impl Skate1Link {
    fn install(&self, data: Skate1Data) {
        // The index is read before a world or a lobby waits for it.
        let stream = Arc::clone(&data.stream);
        let prepare = move || {
            if let Err(error) = stream.prepare() {
                eprintln!("skate 1 data: {error}");
            }
        };
        if let Err(error) = std::thread::Builder::new().name("skate 1 index".into()).spawn(prepare) {
            eprintln!("skate 1 data: the index thread could not start: {error}");
        }
        self.mounts.set_skate1(Some(Arc::clone(&data.stream)));
        skate1::set_linked(Some(Arc::new(data)));
    }

    /// Launch: the disc `config.json` links, when it still opens as Skate 1's; one that does not
    /// leaves the file.
    pub(crate) fn mount_linked(mounts: &Arc<MountSet>) -> Self {
        let link = Self { mounts: Arc::clone(mounts), picker: None };
        let mut config = GameConfig::load();
        if config.skate1_data.is_empty() {
            return link;
        }
        let root = PathBuf::from(&config.skate1_data);
        match Skate1Data::open(&root, kept_index()) {
            Ok(data) => {
                eprintln!("skate 1 data: {}", root.display());
                link.install(data);
            }
            Err(error) => {
                eprintln!("skate 1 data {} {error}: unlinked", root.display());
                config.skate1_data.clear();
                if let Err(error) = config.save() {
                    eprintln!("config.json could not be saved: {error}");
                }
            }
        }
        link
    }

    /// The row the screen lists while linked.
    pub(crate) fn pack(&self) -> Option<Pack> {
        skate1::is_linked().then(|| Pack { title: skate1::PACK_TITLE.to_owned(), description: skate1::PACK_DESCRIPTION.to_owned() })
    }

    /// Link Skate 1 Data: the picker opens on a thread of its own, which then reads the disc.
    /// macOS keeps its dialogs on the main thread, which waits for the picker there.
    pub(crate) fn open_picker(&mut self) {
        if self.picker.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let work = move || {
            let file = rfd::FileDialog::new()
                .set_title("Link Skate 1 Data: pick Skate 1's default.xex or disc image")
                .add_filter("Skate 1 default.xex or disc image", &["xex", "iso"])
                .pick_file();
            let _ = sender.send(Picked::File(file.is_some()));
            let Some(file) = file else { return };
            let image = if skate2_formats::disc::is_image(&file) { skate2_formats::disc::check_image(&file).map_err(Skate1Error::Read) } else { Ok(()) };
            let root = folder_of_pick(&file);
            // A disc's first link walks its whole stream, up to half a minute on a hard disk.
            let opened = image.and_then(|()| Skate1Data::open(&root, kept_index())).and_then(|data| match data.stream.prepare() {
                Ok(()) => Ok(data),
                Err(error) => Err(Skate1Error::Read(error)),
            });
            let _ = sender.send(Picked::Opened(root, opened));
        };
        if cfg!(target_os = "macos") {
            work();
        } else if let Err(error) = std::thread::Builder::new().name("skate 1 picker".into()).spawn(work) {
            eprintln!("skate 1 data picker could not start: {error}");
            let (sender, failed) = mpsc::channel();
            let _ = sender.send(Picked::File(false));
            self.picker = Some(failed);
            return;
        }
        self.picker = Some(receiver);
    }

    /// The picker's progress since the last call: the file picked, then the disc linked.
    pub(crate) fn poll(&mut self) -> Option<LinkProgress> {
        let message = match self.picker.as_ref()?.try_recv() {
            Ok(message) => message,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.picker = None;
                return Some(LinkProgress::Picked(false));
            }
        };
        match message {
            Picked::File(picked) => {
                if !picked {
                    self.picker = None;
                }
                Some(LinkProgress::Picked(picked))
            }
            Picked::Opened(root, opened) => {
                self.picker = None;
                Some(self.link(&root, opened))
            }
        }
    }

    fn link(&mut self, root: &std::path::Path, opened: Result<Skate1Data, Skate1Error>) -> LinkProgress {
        let folder = root.display().to_string();
        let data = match opened {
            Ok(data) => data,
            Err(error) => return LinkProgress::Linked(format!("#Skate 1 data was not linked:^^- {folder} {error}"), false),
        };
        let battles = data.online_spots(skate2_net::protocol::challenge::OWN_THE_SPOT).len();
        let skates = data.online_spots(skate2_net::protocol::challenge::SKATE).len();
        let free_skates = data.online_spots(skate2_net::protocol::challenge::ONLINE_FREE_SKATE).len();
        let mut text = format!(
            "#Skate 1 data was linked:^^- {} ({} teleports)^- {free_skates} Freeskates, {battles} Spot Battles and {skates} S.K.A.T.E. in the Map Pool's Skate 1",
            data.district.spec.title,
            data.district.spots.len()
        );
        self.install(data);
        let mut config = GameConfig::load();
        config.skate1_data = folder;
        if let Err(error) = config.save() {
            text.push_str(&format!("^^config.json could not be saved ({error}): the data stays linked until the game closes."));
        }
        LinkProgress::Linked(text, true)
    }

    /// X on the Skate 1 row: its city leaves the mounts and `config.json` forgets the disc.
    pub(crate) fn unlink(&mut self) -> String {
        skate1::set_linked(None);
        self.mounts.set_skate1(None);
        if let Some(kept) = kept_index() {
            let _ = std::fs::remove_file(kept);
        }
        let mut config = GameConfig::load();
        config.skate1_data.clear();
        let mut text = String::from("#Skate 1 data was unlinked.");
        if let Err(error) = config.save() {
            text.push_str(&format!("^^config.json could not be saved ({error}): it links again at the next launch."));
        }
        text
    }
}

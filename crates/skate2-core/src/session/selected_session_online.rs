//! Online play in the live session: the connection to the dedicated server (signing in, as
//! `StateOnlineSignIn` 0x8275df08 does with FESL), matchmaking (`StateOnlinePlayNow`), the game
//! a player joins (`StateOnlineGame`: lobby skate at the game's location, players joining and
//! leaving) and the remote skaters, which show the replay frames their owners send.

#[path = "online/activity.rs"]
mod activity;
#[path = "online/challenge_proposal.rs"]
mod challenge_proposal;
#[path = "online/online_challenge.rs"]
mod online_challenge;
#[path = "online/online_dmos.rs"]
mod online_dmos;
#[path = "online/lobby_hud.rs"]
mod lobby_hud;
#[path = "online/lobby_browser.rs"]
mod lobby_browser;
#[path = "online/online_hub.rs"]
mod online_hub;
#[path = "online/online_menu.rs"]
mod online_menu;
#[path = "online/remote_skater.rs"]
mod remote_skater;
#[path = "online/spectate.rs"]
mod spectate;
#[path = "online/edit_skater.rs"]
mod edit_skater;
#[path = "online/whole_maps.rs"]
mod whole_maps;

use super::{SelectedLiveError, SelectedLiveSession, SelectedLiveStage};
use crate::online::chat::{ChatOutcome, ChatPrompt};
use crate::online::event_log::{EventLog, EventText};
use crate::ui::online_config::OnlineConfig;
use remote_skater::RemoteSkater;
use skate2_net::client::{Client, ClientEvent, Disconnect};
use skate2_net::frames::{HEADER_WORDS, INTERVAL, MAX_RUN, NetFrame, PLAYING_INTERVAL};
use skate2_net::protocol::{
    ClientMessage, GameAttributes, Phase, PlayNow, PlayNowMode, PlayerInfo, ServerMessage, challenge, play_now, refuse, request, timer, valid_chat,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn error(e: impl std::fmt::Display) -> SelectedLiveError {
    SelectedLiveError::failed(SelectedLiveStage::Visual, format!("online: {e}"))
}

fn trace(message: std::fmt::Arguments<'_>) {
    if std::env::var_os("SKATE2_TRACE_ONLINE").is_some() {
        eprintln!("online: {message}");
    }
}

/// The world location (an `fe_locations` key) and world file of a challenge in the database;
/// none for the main world (`IsMainWorldLocation` 0x828a95b8: the invalid key or a missing
/// collection).
fn database_world(db: &crate::challenge::attrib_db::AttribDb, challenge: u64) -> Option<(u64, String)> {
    let (class, global) = db.attribute(CHALLENGES, challenge, GLOBAL_DATA)?.ref_spec(0)?;
    let (_, location) = db.attribute(class, global, WORLD_LOCATION)?.ref_spec(0)?;
    if location == u64::MAX || !db.has_collection(FE_LOCATIONS, location) {
        return None;
    }
    let file = db.attribute(FE_LOCATIONS, location, WORLD_FILE)?.text(0)?;
    Some((location, file.to_owned()))
}

/// `Fesl::HubSingle::ConnInstance()->GetStatus()` as the port has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SignIn {
    #[default]
    Offline,
    Connecting,
    SignedIn,
    Failed(Disconnect),
}

/// A matchmaking request the front end makes (`StateMessage_EnterOnlineGame`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchRequest {
    pub mode: PlayNowMode,
    pub ranked: bool,
    pub challenge_type: u8,
    pub challenge_key: Option<u64>,
    pub private: bool,
    pub create: bool,
    pub fallback_key: u64,
}

/// Why a game ended under the player: its notice names it under its text, as `Reason: …` (PC
/// port addition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossReason {
    /// Nothing came from the server for the transport's timeout, or the server closed the
    /// connection as a lost one. A banned address is never answered again and is told nothing, so
    /// its game ends with this reason, as any game whose link went silent.
    TimedOut,
    /// `leave::KICKED_BY_HOST`.
    KickedByHost,
    /// A kick with a reason this build does not know.
    Kicked,
    /// `leave::KICKED_FOR_INACTIVITY`: a challenge's participant whose game sent nothing for
    /// `skate2_net::protocol::INACTIVITY`.
    ChallengeTimeout,
    /// `leave::KICKED_FOR_IDLE`: any other member whose game sent nothing for
    /// `skate2_net::protocol::IDLE_INACTIVITY`.
    InactivityTimeout,
    /// `leave::KICKED_FOR_FLOOD`.
    Flood,
    /// `leave::KICKED_FOR_CHAT`.
    Chat,
    /// `leave::KICKED_FOR_HOST_REQUEST`.
    HostRequest,
    /// The socket failed.
    Network,
    /// A server message the game could not follow (`online_unplayable`).
    GameError,
}

impl LossReason {
    /// The reason a connection that ended gives a game. Whatever the server closes without a
    /// reason of the player's own doing reads as a timeout.
    pub(super) fn of(disconnect: &Disconnect) -> Self {
        use skate2_net::protocol::leave;
        match disconnect {
            Disconnect::Closed(leave::KICKED_FOR_FLOOD) => Self::Flood,
            Disconnect::Closed(leave::KICKED_FOR_CHAT) => Self::Chat,
            Disconnect::Closed(leave::KICKED_FOR_HOST_REQUEST) => Self::HostRequest,
            Disconnect::Network(_) => Self::Network,
            Disconnect::TimedOut | Disconnect::Unreachable | Disconnect::Refused(_) | Disconnect::Closed(_) => Self::TimedOut,
        }
    }

    /// The reason of `ServerMessage::Kicked`.
    pub(super) const fn of_kick(reason: u8) -> Self {
        use skate2_net::protocol::leave;
        match reason {
            leave::KICKED_BY_HOST => Self::KickedByHost,
            leave::KICKED_FOR_INACTIVITY => Self::ChallengeTimeout,
            leave::KICKED_FOR_IDLE => Self::InactivityTimeout,
            _ => Self::Kicked,
        }
    }

    /// The reason's name on the notice. The timeouts name the server's limits.
    #[must_use]
    pub fn name(self) -> String {
        use skate2_net::protocol::{IDLE_INACTIVITY, INACTIVITY};
        match self {
            Self::TimedOut => "Connection timed out".to_owned(),
            Self::KickedByHost => "Kicked by host".to_owned(),
            Self::Kicked => "Kicked".to_owned(),
            Self::ChallengeTimeout => format!("{} second challenge timeout", INACTIVITY.as_secs()),
            Self::InactivityTimeout => format!("{} second inactivity timeout", IDLE_INACTIVITY.as_secs()),
            Self::Flood => "Too many messages".to_owned(),
            Self::Chat => "Invalid chat message".to_owned(),
            Self::HostRequest => "Host-only request".to_owned(),
            Self::Network => "Network error".to_owned(),
            Self::GameError => "Game error".to_owned(),
        }
    }
}

/// What the front end hears of the connection and matchmaking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnlineNotice {
    /// Sign-in failed (`ID_ONLINE_SIGNIN_FAILED_EA_SERVER`).
    SignInFailed,
    /// A quick match found nothing (`SER_PLAYNOW_NO_MATCH`).
    NoMatch,
    /// Matchmaking failed (`SER_PLAYNOW_NO_RB`, a full game).
    MatchFailed,
    /// The game ended under the player (`SER_GAME_DISCONNECTED`), and why.
    Disconnected(LossReason),
    /// The player was kicked (`SER_GAME_KICKED`): by the game host, or by the server for its
    /// game saying nothing (`eONLINE_ERROR_KICKED_FOR_INACTIVITY`).
    Kicked(LossReason),
    /// The server is another build of the game (`refuse::BUILD`, `refuse::VERSION`): the game has
    /// to update. The original had no such notice (Xbox LIVE updated the title).
    UpdateRequired,
    /// The server does not take the nickname (`leave::KICKED_FOR_NICKNAME`): one with a word of its
    /// list. PC port addition, as the nickname is.
    NicknameNotPermitted,
    /// Join By Code found no game to join (PC port addition): the server's `PlayNowResult`.
    CodeJoinFailed(u8),
    /// The game is at a challenge this build lacks, joined or moved to (`SER_GAME_DLC_REQUIRED`).
    DlcRequired,
}

/// A player of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlinePlayer {
    pub user_id: u64,
    pub slot: u8,
    pub name: String,
}

/// The game the player is in.
pub(super) struct OnlineGame {
    pub(super) id: u32,
    pub(super) local_slot: u8,
    pub(super) attributes: GameAttributes,
    /// In join order, the player list's.
    pub(super) players: Vec<OnlinePlayer>,
    /// The game host peer as the server last said (`GameJoined`, `HostChanged`; PC port: the
    /// server keeps it, where the original's was the first player).
    host: Option<u64>,
    /// PC port addition: the local host asked the server to hand the game to this player
    /// (`online_make_host`); the console acts as the host no more until the server names the host.
    handing_to: Option<u64>,
    pub(super) phase: Phase,
    /// The members playing the challenge in progress, as the server last said: a player waiting
    /// in its pre-game lobby watches them as ghosts (PC port addition).
    pub(super) participants: Vec<u64>,
    remotes: BTreeMap<u64, RemoteSkater>,
    /// Recipes that arrived before the world could build them.
    recipes: BTreeMap<u64, Vec<u8>>,
    /// Players whose join has been announced (`OnlineEventLog::OnMessage` 0x82619e80 announces
    /// a joiner once its skater can show).
    announced: Vec<u64>,
    /// The local skater is in the game's world.
    pub(super) entered: bool,
    character_sent: bool,
    /// When the local recipe last went: the server takes none within two seconds of the last.
    character_sent_at: Option<std::time::Instant>,
    /// PC port: the local skater's rig and LOD as sent, whose skeleton the default skater takes
    /// for a remote skater whose own look this console cannot build (one wearing a linked
    /// Skate 3 data folder's clothing that this console lacks, `crate::skate3`).
    own_rig: Option<(Arc<crate::presentation_restore::skater::SkaterRig>, u8)>,
    /// The server holds the local recipe and a replay frame (`ChatEnabled`): T opens the chat.
    chat_enabled: bool,
    /// The last frame's header flags, for a pose sample after a teleport.
    last_teleport: bool,
    /// The camera rotation last sent, whose side of the quaternion the next one keeps.
    last_camera_rotation: Option<[f32; 4]>,
    /// PC port (user request): the host's Infinite Rounds as the server last said
    /// (`ChallengeOption`): a Spot Battle started with it on has no last round.
    pub(super) infinite_rounds: bool,
    /// PC port (user request): the host's Round Lock as the server last said (`ChallengeOption`):
    /// the round start every round of the game's 1-Up begins at, from 1; 0 without one. It is one
    /// 1-Up's: a change of the game's challenge lets it go, here as on the server.
    pub(super) round_lock: u32,
    /// The host ended the challenge in play (`ChallengeEnded`); a challenge's load clears it.
    pub(super) challenge_ended: bool,
    /// Every participant completed the challenge in play (`AllPlayersComplete`): it ends by
    /// itself. Any reset clears it.
    pub(super) all_complete: bool,
    /// PC port addition: the local player left the challenge in play (Leave Challenge, or the
    /// server took them out of it) and waits in its pre-game lobby; a reset that has them play,
    /// or the game back in lobby skate, clears it.
    pub(super) left_challenge: bool,
    /// The local player asked to enter that challenge again (Enter Challenge), which it does at
    /// its next turn; cleared with `left_challenge`.
    pub(super) entering: bool,
    /// PC port addition: the game's lobby code, which the server tells its host (`LobbyCode`).
    pub(super) lobby_code: Option<u32>,
}

impl OnlineGame {
    /// The game host peer: the server's, or the player this console's hand is going to.
    fn host(&self) -> Option<u64> {
        self.handing_to.or(self.host)
    }

    /// PC port: a challenge of any type from its load until every participant has completed it,
    /// while its host has not ended it: the host's End Challenge is offered.
    fn end_offered(&self) -> bool {
        matches!(self.phase, Phase::LoadingChallenge | Phase::Challenge) && !self.challenge_ended && !self.all_complete
    }

    /// PC port: the local player left a Spot Battle that still plays, its skater is in the game's
    /// world and it has not yet asked to enter it again: Enter Challenge is offered. A Spot Battle
    /// alone takes a player in during it (`ClientMessage::EnterChallenge`).
    fn enter_offered(&self) -> bool {
        self.attributes.challenge_type == skate2_net::protocol::challenge::OWN_THE_SPOT
            && self.left_challenge
            && !self.entering
            && self.entered
            && self.end_offered()
    }

    fn name(&self, user_id: u64) -> String {
        self.players.iter().find(|player| player.user_id == user_id).map(|player| player.name.clone()).unwrap_or_default()
    }
}

/// The session's online state.
#[derive(Default)]
pub(super) struct Online {
    client: Option<Client>,
    pub(super) sign_in: SignIn,
    pub(super) user_id: Option<u64>,
    nickname: String,
    pub(super) searching: Option<MatchRequest>,
    /// Join By Code's lobby code, while the server looks for its game (PC port addition).
    pub(super) code_join: Option<u32>,
    pub(super) game: Option<OnlineGame>,
    /// A game joined from the front end or the single player hub, entered once the fade covers.
    pub(super) start: Option<[f32; 16]>,
    pub(super) event_log: EventLog,
    notices: Vec<OnlineNotice>,
    /// `SKATE2_DIAGNOSTIC_ONLINE` made its request.
    diagnostic_requested: bool,
    /// The challenge round in progress.
    round: Option<online_challenge::Round>,
    /// `Net::ResumeGame` holds: no pause state stops the simulation.
    pub(super) network_resumed: bool,
    /// `SKATE2_DIAGNOSTIC_ONLINE_START`: completed ticks in lobby skate before the host starts
    /// the game's challenge.
    diagnostic_lobby_ticks: u32,
    /// `SKATE2_DIAGNOSTIC_ONLINE_MAKE_HOST`: completed ticks in lobby skate before the host hands
    /// the game to the next player.
    diagnostic_host_ticks: u32,
    /// `SKATE2_DIAGNOSTIC_ONLINE_FRAME_DUMP`: the local frames sent, written raw.
    frame_dump: Option<std::io::BufWriter<std::fs::File>>,
    /// The online screen over the Online options.
    screen: Option<online_menu::MatchScreen>,
    /// The Lobby Browser over the Online options.
    browser: Option<lobby_browser::Browser>,
    /// The front end's English strings by `StringHash`, for the lists' order.
    titles: Option<Arc<BTreeMap<u32, String>>>,
    /// The online hub and the Host Options screens over it.
    hub: online_hub::Hub,
    /// `mIsChangingLocation`: the host's `GameChange` counting down, to its type and challenge.
    changing_location: Option<(u8, u64)>,
    /// `OnlineBackEnd::mPostEventTime`: when the results board leaves.
    results_deadline: Option<std::time::Instant>,
    /// How many times FE state 8's online display has opened.
    results_instance: u32,
    /// `cLocationManager`'s global locators, for each player's spawn location.
    pub(super) locations: Option<Arc<super::career::locations::LocationManager>>,
    /// PC port: the same over the linked Skate 3 data's global locators, for a Skate 3 game's.
    pub(super) skate3_locations: Option<Arc<super::career::locations::LocationManager>>,
    /// PC port: the compiled locations of a Skate 1 game's cells, by its key.
    pub(super) skate1_locations: Option<(u64, Arc<super::career::locations::LocationManager>)>,
    /// The wipeout limit last given to the physics (`sync_turn_bail_limit`).
    turn_bail_limit: Option<f32>,
    /// The lobby skate HUD, and whether `SetupLobbyHUD` runs again.
    lobby_hud: lobby_hud::LobbyHud,
    lobby_hud_dirty: bool,
    /// What the submitted camera shows in place of the game camera.
    view: Option<online_challenge::OnlineView>,
    /// Skate During Turn Wait (PC port addition): the local skater skated freely through the last
    /// tick while another player's turn played.
    pub(super) free_skating: bool,
    /// Skate During Turn Wait: the session marker the local skater set while it waited, kept from
    /// one wait of the round to the next (`swap_turn_wait_marker`).
    pub(super) turn_wait_marker: Option<crate::session_marker::SessionMarker>,
    /// The challenge's own session marker, held back while the wait's stands in its place; the
    /// inner none is a game without one (a Spot Battle, S.K.A.T.E.).
    pub(super) held_marker: Option<Option<crate::session_marker::SessionMarker>>,
    /// When the game last sent a replay frame or `Busy`: the server drops a game that sends
    /// neither for two seconds.
    alive_sent: Option<std::time::Instant>,
    /// Whether the connection was last told the game is loading (a travel streams its
    /// destination), so its thread keeps the game alive through a stalled frame.
    loading_told: bool,
    /// The facts waiting to go out with the run of replay frames being gathered.
    outbox: Vec<ClientMessage>,
    /// The local skater's replay frames since the last run went out.
    run: Vec<NetFrame>,
    /// The trick HUD's view of the local skater that its replay frames carry, and whether the
    /// last tick could not take it (traced once a time it starts failing).
    hud: crate::online::hud_record::HudRecorder,
    hud_unrecorded: bool,
    /// The other player whose skater the trick HUD follows this tick (`Online.SwitchCamera`).
    pub(super) hud_followed: Option<u64>,
    /// The game's invisible boundaries while its area is held (`InvisibleBoundaryManager`).
    pub(super) boundaries: Option<Arc<crate::challenge::invisible_boundary::InvisibleBoundaries>>,
    /// The game's challenge hulls and the static objects `Dmo::SimManager` places from them.
    dmos: online_dmos::OnlineDmos,
    /// The chat prompt while it is open.
    chat: Option<ChatPrompt>,
    /// The nickname the single player hub's Sign In asks for when `online-config.json` has none.
    nickname_prompt: Option<crate::ui::profile_name::Prompt>,
    /// `SKATE2_DIAGNOSTIC_ONLINE_CHAT` sent its line.
    diagnostic_chat_sent: bool,
    /// The pause menu's Leave Challenge answered yes (PC port addition).
    leave_challenge: bool,
    /// The other player the console watches from the pre-game lobby (PC port addition).
    spectate: Option<spectate::Spectate>,
    /// LB held on the front end's last sample: LB's quick menu while the console watches, whose
    /// skater takes no input (PC port addition).
    pub(super) spectate_bumper: bool,
    /// The pre-game Edit Skater is opening or open (PC port addition).
    pub(super) edit_skater: bool,
    /// The freeskate activity proposed, its overlay and sign-up, and the profile's completed
    /// activities.
    activity: activity::Activities,
    /// PC port addition: whether the game's members may propose challenges, and the notice of a
    /// proposal that went nowhere.
    proposals: challenge_proposal::ChallengeProposals,
    /// PC port: the state the Spot Battle about to load starts from (`ChallengeCarry`), one the
    /// server loads again for a player who joined it in play.
    carry: Option<Vec<u8>>,
}

impl Online {
    /// Whether the player is signed in (`CONNECTION_READY`).
    pub(super) fn signed_in(&self) -> bool {
        self.sign_in == SignIn::SignedIn
    }

    pub(super) fn take_notices(&mut self) -> Vec<OnlineNotice> {
        std::mem::take(&mut self.notices)
    }

    /// A message now, after the facts waiting for the run of replay frames.
    fn send(&mut self, message: ClientMessage) {
        let mut messages = std::mem::take(&mut self.outbox);
        messages.push(message);
        if let Some(client) = &self.client {
            client.send_tick(messages, Vec::new());
        }
    }

    /// The tick's facts, sent with the run of replay frames.
    fn queue(&mut self, message: ClientMessage) {
        self.outbox.push(message);
    }

    /// The facts waiting and the run of replay frames gathered, together.
    fn send_run(&mut self) {
        let messages = std::mem::take(&mut self.outbox);
        let frames = std::mem::take(&mut self.run);
        if let Some(client) = &self.client
            && (!frames.is_empty() || !messages.is_empty())
        {
            client.send_tick(messages, frames);
        }
    }
}

const GM_ONLINE_FREE_SKATE: u32 = 4;

/// A presentation frame's header as replay frames carry it, without `peerId` (words 40 and 41):
/// each console writes the sender's id there on receipt.
fn net_header(header: &[u8]) -> [u32; HEADER_WORDS] {
    let mut words = [0_u32; HEADER_WORDS];
    for (word, chunk) in words.iter_mut().zip(header.chunks_exact(4)) {
        *word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    words[40..42].fill(0);
    words
}
/// How long the game goes without a replay frame before it says `Busy`.
const BUSY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
/// How long after its last recipe the game sends another: the server drops one within two
/// seconds of the last.
const RECIPE_SPACING: std::time::Duration = std::time::Duration::from_millis(2500);
const SIM_LOCATIONS: &str = "data\\content\\world\\stream\\BAM\\BAM_Sim.loc";
/// `challenges`, its `Name` and `GlobalData`, and `challenge_global_data.Location`.
const CHALLENGES: u64 = 0x8876_E0B5_5674_0E36;
const CHALLENGE_NAME: u64 = 0x942A_B8AE_E4B4_14ED;
const GLOBAL_DATA: u64 = 0x2449_1BF0_0316_AA45;
const LOCATION: u64 = 0xF1C6_D5FA_4A23_951E;
/// `challenge_global_data`'s world location, an `fe_locations` RefSpec, and that location's
/// `WorldFile`.
const WORLD_LOCATION: u64 = 0x6C81_4DB5_9F16_EBD2;
const FE_LOCATIONS: u64 = 0xDDCD_6BC2_3255_E508;
const WORLD_FILE: u64 = 0x116C_A244_49C4_CE44;
/// The audio's ids of remote skaters (`SkaterData`'s player index, by which
/// `CSTATEMGR_Player::UpdateParams` 0x82556c60 keeps each skater's sounds in one state): their
/// game slots past the SkaterManager's eight Actors, so none shares the local skater's (always 0)
/// or an AI skater's.
const REMOTE_AUDIO_IDS: u32 = 8;
/// The most opacity a challenge's player shows with to a player waiting in its pre-game lobby,
/// and a player waiting there with to a challenge's player (PC port addition).
const LOBBY_GHOST_OPACITY: f32 = 0.4;

impl<T, C> SelectedLiveSession<T, C> {
    /// Signs in with `online-config.json`'s nickname and server, unless already signed in or
    /// signing in. The Online screen asks whenever it opens.
    pub(super) fn online_sign_in(&mut self) {
        if matches!(self.online.sign_in, SignIn::Connecting | SignIn::SignedIn) {
            return;
        }
        let config = OnlineConfig::load();
        if !config.has_nickname() {
            return;
        }
        trace(format_args!("signing in to {} as {}", config.server(), config.nickname.trim()));
        self.online.nickname = config.nickname.trim().to_owned();
        self.online.client = Some(Client::connect(config.server(), &self.online.nickname, crate::online::GAME_VERSION));
        self.online.loading_told = false;
        self.online.sign_in = SignIn::Connecting;
    }

    /// The nickname was saved: signs in again under it when signed in under another, as the
    /// server knows a player by the nickname it signed in with; in a game or a search, the new one
    /// waits for the next sign-in.
    pub(super) fn online_nickname_changed(&mut self) {
        if matches!(self.online.sign_in, SignIn::Connecting | SignIn::SignedIn) {
            if self.online.game.is_some() || self.online.searching.is_some() || self.online.code_join.is_some() || OnlineConfig::load().nickname.trim() == self.online.nickname {
                return;
            }
            trace(format_args!("signing in again under the new nickname"));
            self.online.client = None;
            self.online.sign_in = SignIn::Offline;
            self.online.user_id = None;
        }
        self.online_sign_in();
    }

    /// The front end's matchmaking request (`StateOnlinePlayNow::DoPlayNow` 0x827736b8 or
    /// `DoQuickMatch` 0x827737d0).
    pub(super) fn online_play_now(&mut self, request: MatchRequest) {
        if !self.online.signed_in() || self.online.searching.is_some() || self.online.code_join.is_some() || self.online.game.is_some() {
            return;
        }
        trace(format_args!("play now {request:?}"));
        self.online.send(ClientMessage::PlayNow(PlayNow {
            mode: request.mode,
            ranked: request.ranked,
            challenge_type: request.challenge_type,
            challenge_key: request.challenge_key,
            private: request.private,
            create: request.create,
            fallback_key: request.fallback_key,
            game_version: crate::online::GAME_VERSION.to_owned(),
        }));
        self.online.searching = Some(request);
    }

    /// Everything the client heard since the last frame.
    pub(super) fn update_online(&mut self) -> Result<(), SelectedLiveError> {
        let events = self.online.client.as_ref().map(Client::poll).unwrap_or_default();
        for event in events {
            match event {
                ClientEvent::SignedIn { user_id } => {
                    trace(format_args!("signed in as {user_id:016x}"));
                    self.online.sign_in = SignIn::SignedIn;
                    self.online.user_id = Some(user_id);
                    self.online_send_content()?;
                }
                ClientEvent::Disconnected(reason) => {
                    trace(format_args!("disconnected: {reason:?} (build {})", skate2_net::crypto::Build::current().id()));
                    let update = matches!(reason, Disconnect::Refused(refuse::BUILD | refuse::VERSION));
                    let nickname = reason == Disconnect::Closed(skate2_net::protocol::leave::KICKED_FOR_NICKNAME);
                    let loss = LossReason::of(&reason);
                    let had_game = self.online.game.is_some();
                    self.online.client = None;
                    self.online.searching = None;
                    self.online.code_join = None;
                    self.online.sign_in = SignIn::Failed(reason);
                    self.online.user_id = None;
                    if had_game {
                        self.online_game_lost(OnlineNotice::Disconnected(loss))?;
                    } else {
                        self.online.notices.push(if update {
                            OnlineNotice::UpdateRequired
                        } else if nickname {
                            OnlineNotice::NicknameNotPermitted
                        } else {
                            OnlineNotice::SignInFailed
                        });
                    }
                    // The server takes another version: look for it again and offer it again,
                    // even if the player said No to it.
                    if update {
                        self.update_request = Some(crate::ui::update_prompt::UpdateRequest::Check);
                        if let Some(menu) = self.main_menu.as_mut() {
                            menu.update_declined = None;
                        }
                    }
                }
                ClientEvent::Frame { user_id, frame, run_end } => {
                    let tick = self.completed_frames;
                    // Net::PauseGame holds this console's ticks: an arrival then is not paced.
                    let paced = self.online.network_resumed;
                    if let Some(remote) = self.online.game.as_mut().and_then(|game| game.remotes.get_mut(&user_id)) {
                        remote.receive(tick, *frame, paced, run_end);
                    }
                }
                ClientEvent::Facts { user_id, tick, stint, notes, data } => self.online_facts(user_id, tick, stint, notes, &data),
                ClientEvent::Message(message) => {
                    if let Err(e) = self.online_message(message) {
                        self.online_unplayable(&e)?;
                    }
                }
            }
        }
        if std::mem::take(&mut self.online.leave_challenge) {
            self.online_leave_challenge()?;
        }
        if self.online.game.as_ref().is_some_and(|game| game.entered) {
            self.online.event_log.update();
        }
        if self.online.game.is_some() {
            let now = std::time::Instant::now();
            if self.online.alive_sent.is_none_or(|sent| now.saturating_duration_since(sent) >= BUSY_INTERVAL) {
                self.online.send(ClientMessage::Busy);
                self.online.alive_sent = Some(now);
            }
        }
        let loading = self.online.game.is_some() && self.map_travel.is_some() && !self.map_travel_dispatched;
        if loading != self.online.loading_told
            && let Some(client) = self.online.client.as_ref()
        {
            client.set_loading(loading);
            self.online.loading_told = loading;
        }
        self.update_online_spectate()?;
        self.update_online_activities();
        self.update_online_edit_skater()?;
        self.update_network_pause()?;
        self.update_online_round()?;
        self.sync_turn_bail_limit()?;
        self.update_spectator_spots();
        self.update_online_lobby_hud();
        self.update_online_results();
        self.online_diagnostic_chat();
        self.online_diagnostic()
    }

    /// A game this console cannot follow (a challenge its data lacks, from another build or a
    /// made-up message, or a round it cannot build): left as a lost connection leaves a game, so
    /// nothing the server or another player sends ends the session.
    fn online_unplayable(&mut self, reason: &dyn std::fmt::Display) -> Result<(), SelectedLiveError> {
        self.online_leave_unplayable(reason, OnlineNotice::Disconnected(LossReason::GameError), OnlineNotice::MatchFailed)
    }

    /// `SetupGame` (0x82778530) of a game at a challenge this build lacks, joined or moved to by
    /// the host (`CheckChallenge` false): `ThrowError(SE_ONL_GAME_ERROR, SER_GAME_DLC_REQUIRED)`
    /// and `LeaveGame`, back to the Online options with `ShowErrorDialog`'s (0x825735d0)
    /// `eSk8FEPopup_Online_Error_DLC_Required` (`ID_DLC_REQUIRED`).
    fn online_lacks_challenge(&mut self, attributes: &GameAttributes) -> Result<(), SelectedLiveError> {
        self.online_leave_unplayable(
            &format_args!("the game is at a challenge this build lacks ({:016x})", attributes.challenge_key),
            OnlineNotice::DlcRequired,
            OnlineNotice::DlcRequired,
        )
    }

    fn online_leave_unplayable(&mut self, reason: &dyn std::fmt::Display, lost: OnlineNotice, failed: OnlineNotice) -> Result<(), SelectedLiveError> {
        eprintln!("online: leaving the game: {reason}");
        self.online.send(ClientMessage::LeaveGame);
        self.online.searching = None;
        self.online.code_join = None;
        if self.online.game.is_some() {
            return self.online_game_lost(lost);
        }
        self.online.notices.push(failed);
        Ok(())
    }

    /// Whether the game's challenge is one of its type's online challenges in this build's data
    /// (the list the menus offer): any other is one this console cannot load.
    fn online_challenge_known(&mut self, attributes: &GameAttributes) -> Result<bool, SelectedLiveError> {
        if attributes.challenge_type == challenge::ONLINE_FREE_SKATE && self.online_is_whole_map(attributes.challenge_key)? {
            return Ok(true);
        }
        self.online_data()?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        let challenges = crate::online::catalog::online_challenges(db, attributes.challenge_type, &|name| self.online_location_known(name), &|title| title.to_owned());
        // PC port: or one of the linked Skate 3 data's games of the type.
        Ok(challenges.iter().any(|challenge| challenge.key == attributes.challenge_key)
            || Self::linked_online_spot(attributes.challenge_key).is_some_and(|spot| spot.net_type == attributes.challenge_type))
    }

    /// PC port: the online challenges this build has, every type's, sent once signed in so the
    /// server's matchmaking and lobby browser offer only games at them, as `ChallengeKeyPreference`
    /// (0x8276c678) fits the original's search to the console's own challenges.
    pub(super) fn online_send_content(&mut self) -> Result<(), SelectedLiveError> {
        self.online_data()?;
        let whole_maps = self.online_whole_maps()?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        let mut challenges: Vec<u64> = (0..challenge::COUNT)
            .flat_map(|net_type| crate::online::catalog::online_challenges(db, net_type, &|name| self.online_location_known(name), &|title| title.to_owned()))
            .map(|online| online.key)
            .collect();
        challenges.extend(whole_maps.iter().map(|map| map.listed.key));
        // PC port: the linked Skate 1 and Skate 3 data's games, which only consoles that have it
        // are offered.
        if let Some(data) = crate::skate1::linked() {
            challenges.extend(data.online.iter().map(|spot| spot.key));
        }
        if let Some(data) = crate::skate3::linked() {
            challenges.extend(data.online.iter().map(|spot| spot.key));
        }
        challenges.sort_unstable();
        challenges.dedup();
        trace(format_args!("this build has {} online challenges", challenges.len()));
        self.online.send(ClientMessage::Content(challenges));
        Ok(())
    }

    /// `SKATE2_DIAGNOSTIC_ONLINE_START`: the challenge asked for after that many lobby ticks,
    /// counted while every other player's skater shows, as the server starts a challenge only
    /// with the members in the game's world, and with as many as its type plays with.
    fn online_diagnostic_start(&mut self) {
        let Some(game) = self.online.game.as_ref() else { return };
        let fewest = skate2_net::protocol::challenge::min_participants(game.attributes.challenge_type);
        if self.online.round.is_some() || game.players.len() < fewest || !game.remotes.values().all(RemoteSkater::visible) {
            return;
        }
        let Some(start) = std::env::var("SKATE2_DIAGNOSTIC_ONLINE_START").ok().and_then(|ticks| ticks.parse::<u32>().ok()) else { return };
        self.online.diagnostic_lobby_ticks += 1;
        if self.online.diagnostic_lobby_ticks == start {
            trace(format_args!("diagnostic start challenge"));
            self.online_start_challenge();
        }
    }

    /// `SKATE2_DIAGNOSTIC_ONLINE_CHAT`: the line, sent once the game's chat is enabled.
    fn online_diagnostic_chat(&mut self) {
        if self.online.diagnostic_chat_sent || !self.online.game.as_ref().is_some_and(|game| game.chat_enabled) {
            return;
        }
        if let Ok(line) = std::env::var("SKATE2_DIAGNOSTIC_ONLINE_CHAT") {
            self.online.diagnostic_chat_sent = true;
            trace(format_args!("diagnostic chat: {line}"));
            self.online.send(ClientMessage::Chat(line));
        }
    }

    /// T (PC port addition): the chat prompt opens in the game's world once the server enabled the
    /// player's chat, unless Show Lobby Chat is off or Edit Skater is up.
    pub fn online_open_chat(&mut self) {
        if self.online.chat.is_none()
            && !self.online.edit_skater
            && self.options_menu.show_lobby_chat()
            && self.online.game.as_ref().is_some_and(|game| game.entered && game.chat_enabled)
        {
            self.online.chat = Some(ChatPrompt::default());
        }
    }

    /// The open chat prompt's line and cursor.
    #[must_use]
    pub fn online_chat_prompt(&self) -> Option<ChatPrompt> {
        self.online.chat.clone()
    }

    /// Whether the chat prompt takes the keyboard.
    pub(super) fn online_chat_open(&self) -> bool {
        self.online.chat.is_some()
    }

    /// The open nickname prompt.
    #[must_use]
    pub fn online_nickname_prompt(&self) -> Option<crate::ui::profile_name::Prompt> {
        self.online.nickname_prompt.clone()
    }

    /// Whether the nickname prompt takes the keyboard.
    pub(super) fn online_nickname_prompt_open(&self) -> bool {
        self.online.nickname_prompt.is_some()
    }

    /// A key in the open nickname prompt: Enter saves the nickname, as the Online options' prompt
    /// does, and signs in under it; Escape closes it unsaved.
    pub(super) fn online_nickname_input(&mut self, input: crate::ui::extras::TextInput) {
        let Some(prompt) = self.online.nickname_prompt.as_mut() else { return };
        prompt.input(input);
        if prompt.take_cancelled() {
            self.online.nickname_prompt = None;
            return;
        }
        let Some(nickname) = prompt.take_accepted() else { return };
        let nickname = nickname.trim().to_owned();
        match (OnlineConfig { nickname, ..OnlineConfig::load() }).save() {
            Ok(()) => {
                self.online.nickname_prompt = None;
                self.online_nickname_changed();
                self.online_signing_in();
            }
            Err(e) => prompt.error = Some(format!("Could not save online-config.json: {e}")),
        }
    }

    /// A key in the open chat prompt; Enter sends its line.
    pub(super) fn online_chat_input(&mut self, input: crate::ui::extras::TextInput) {
        let Some(prompt) = self.online.chat.as_mut() else { return };
        match prompt.input(input) {
            ChatOutcome::Open => {}
            ChatOutcome::Closed => self.online.chat = None,
            ChatOutcome::Send(line) => {
                self.online.chat = None;
                self.online.send(ClientMessage::Chat(line));
            }
        }
    }

    /// A member's chat line from the server, into the event log and the console window as
    /// `[name]: line`; with Show Lobby Chat off, nowhere.
    fn online_chat(&mut self, user_id: u64, text: &str) {
        if !self.options_menu.show_lobby_chat() {
            return;
        }
        let Some(game) = self.online.game.as_ref() else { return };
        let Some(player) = game.players.iter().find(|player| player.user_id == user_id) else { return };
        if !valid_chat(text) {
            return;
        }
        crate::online::chat::print_to_console(&player.name, text);
        for line in crate::online::chat::lines(&player.name, text) {
            self.online.event_log.add(EventText::chat(line));
        }
    }

    /// `StateOnlineGame::LobbySkate` (0x82777820): its HUD opens when lobby skate starts in the
    /// game's world and closes when a challenge loads, the skater travels or the game ends;
    /// `SetupLobbyHUD` runs on entering, as players join and leave, and as the game's challenge
    /// starts and ends around a player who joined during it.
    fn update_online_lobby_hud(&mut self) {
        let lobby = self.online.round.is_none() && self.map_travel.is_none() && self.online.game.as_ref().is_some_and(|game| game.entered);
        if lobby != self.online.lobby_hud.is_open() {
            if lobby {
                self.online.lobby_hud.open();
                self.online.lobby_hud_dirty = true;
            } else {
                self.online.lobby_hud.close();
            }
        }
        if lobby
            && std::mem::take(&mut self.online.lobby_hud_dirty)
            && let Some(game) = self.online.game.as_ref()
        {
            let rows: Vec<lobby_hud::LobbyRow> = game
                .players
                .iter()
                .map(|player| lobby_hud::LobbyRow { name: player.name.clone(), local: Some(player.user_id) == self.online.user_id })
                .collect();
            let in_progress = game.phase != Phase::LobbySkate;
            let freeskate = game.attributes.challenge_type == challenge::ONLINE_FREE_SKATE;
            let variant = lobby_hud::variant(in_progress, freeskate, game.attributes.ranked, rows.len());
            self.online.lobby_hud.setup(&rows, variant);
        }
        let row = self.inner.bound_input.as_ref().and_then(|input| u32::try_from(input.player_index()).ok()).unwrap_or(0);
        let stance_regular = self
            .inner
            .player
            .as_ref()
            .and_then(|player| player.selected.owners.services.settings.try_stance_byte(row).ok())
            .is_none_or(|stance| stance != 0);
        self.online.lobby_hud.update(crate::challenge::system::FRONT_END_UPDATE_DT, stance_regular);
    }

    /// `Net::ResumeGame` (0x82791ca8) while the local skater plays in the game's world, and
    /// `Net::PauseGame` (0x82791a88) while it loads, travels or shows the results, as the
    /// game's states call them; and the network game the Simulation's rate reads.
    fn update_network_pause(&mut self) -> Result<(), SelectedLiveError> {
        let loading = self.online.round.as_ref().is_some_and(|round| !round.running());
        let resumed = self.online.game.as_ref().is_some_and(|game| game.entered) && self.map_travel.is_none() && !loading;
        if resumed != self.online.network_resumed
            && let Some(input) = self.inner.bound_input.as_ref()
        {
            input.try_set_network_resumed(resumed).map_err(error)?;
            self.online.network_resumed = resumed;
        }
        // StateOnlineGame::SetupInitalGameInfo sets sGameInfo.isNetworkGame (0x8275dba8) and
        // GameModule::BackToSP clears it (0x8273dac8): no slow motion in an online game, and the
        // network game's solver passes.
        let online = self.online.game.as_ref().is_some_and(|game| game.entered);
        if let Some(owner) = self.inner.world.as_ref() {
            let mut world = owner.world.lock().map_err(|_| error("world lock poisoned"))?;
            world.sim_rate.lock().map_err(|_| error("sim rate lock poisoned"))?.set_online_game(online);
            // The same flag's sGhostSystemEnabled and isNetworkGame, from SetupInitalGameInfo to
            // BackToSP: no skater touches a board online, an off-board skater's own included, and a
            // spawn or teleport keeps normal collision.
            let in_game = self.online.game.is_some();
            world.set_online_game_culling(in_game);
            if let Some(services) = world.physical_world_services() {
                services.game_info().try_set_online_game(in_game).map_err(|e| error(format!("{e:?}")))?;
            }
        }
        // Net::IsInOnlineGame (0x82559b80): the flow's STATE_OnlineGame, which a scene's load reads.
        if let Some(career) = self.career.as_mut() {
            career.nis.set_online_game(self.online.game.is_some());
        }
        Ok(())
    }

    /// `SKATE2_DIAGNOSTIC_ONLINE=create:<type>[:<challenge>]` or `join:<type>[:<challenge>]`: signs
    /// in from the main menu and creates or joins a custom match of the network challenge type at
    /// the named challenge, else its first. `list` prints every type's online challenges.
    fn online_diagnostic(&mut self) -> Result<(), SelectedLiveError> {
        let Ok(spec) = std::env::var("SKATE2_DIAGNOSTIC_ONLINE") else { return Ok(()) };
        if self.online.diagnostic_requested || self.online.game.is_some() || self.online.searching.is_some() {
            return Ok(());
        }
        if !self.main_menu.as_ref().is_some_and(|menu| menu.settled && !menu.leaving) {
            return Ok(());
        }
        if spec == "list" {
            self.online.diagnostic_requested = true;
            for net_type in 0..challenge::COUNT {
                for listed in self.online_challenge_list_all(net_type)? {
                    let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
                    let name = db.attribute(CHALLENGES, listed.key, CHALLENGE_NAME).and_then(|name| name.text(0)).unwrap_or_default();
                    eprintln!("online challenge type {net_type} {name} at {}: {}", listed.location, listed.title);
                }
            }
            return Ok(());
        }
        match self.online.sign_in {
            SignIn::Offline => {
                self.online_sign_in();
                return Ok(());
            }
            SignIn::SignedIn => {}
            SignIn::Connecting | SignIn::Failed(_) => return Ok(()),
        }
        let mut parts = spec.split(':');
        let create = parts.next() == Some("create");
        let challenge_type = parts.next().and_then(|text| text.parse().ok()).unwrap_or(challenge::SKATE);
        let challenges = self.online_challenge_list_all(challenge_type)?;
        let named = parts.next().map(crate::challenge::keys::hash64);
        let key = challenges
            .iter()
            .find(|challenge| named.is_none_or(|key| challenge.key == key))
            .map(|challenge| challenge.key)
            .ok_or_else(|| error(format!("no online challenge of type {challenge_type} {named:x?}")))?;
        trace(format_args!("diagnostic {} of type {challenge_type} at {key:016x}", if create { "create" } else { "join" }));
        self.online.diagnostic_requested = true;
        self.online_play_now(MatchRequest {
            mode: if challenge_type == challenge::ONLINE_FREE_SKATE { PlayNowMode::Freeskate } else { PlayNowMode::Custom },
            ranked: false,
            challenge_type,
            challenge_key: create.then_some(key),
            private: false,
            create,
            fallback_key: key,
        });
        Ok(())
    }

    fn online_message(&mut self, message: ServerMessage) -> Result<(), SelectedLiveError> {
        match message {
            ServerMessage::PlayNowResult { result } => {
                trace(format_args!("play now result {result}"));
                if result != play_now::JOINED {
                    if self.online.searching.take().is_some() {
                        self.online.notices.push(if result == play_now::NO_MATCH { OnlineNotice::NoMatch } else { OnlineNotice::MatchFailed });
                    } else if self.online.code_join.take().is_some() {
                        self.online.notices.push(OnlineNotice::CodeJoinFailed(result));
                    } else {
                        self.lobby_join_failed(result);
                    }
                }
            }
            ServerMessage::Lobbies(lobbies) => self.online_lobbies(&lobbies)?,
            ServerMessage::GameJoined { game, slot, attributes, players, phase, participants, host } => {
                self.online_game_joined(game, slot, attributes, players, phase, participants, host)?;
            }
            ServerMessage::GameAttributes(attributes) => {
                if !self.online_challenge_known(&attributes)? {
                    return self.online_lacks_challenge(&attributes);
                }
                // A game joined but not yet entered (the front end's fade still covers the join)
                // goes where its attributes now say: its location changed in between.
                if self.online.start.is_some()
                    && let Some(slot) = self.online.game.as_ref().map(|game| game.local_slot)
                {
                    self.online.start = Some(self.online_location(&attributes, slot)?);
                }
                if let Some(game) = self.online.game.as_mut() {
                    // Another challenge (the host's next one) is another location: the lobby reset
                    // that follows takes a player in lobby skate there too, as it does the
                    // challenge's players.
                    if game.attributes.challenge_key != attributes.challenge_key {
                        self.online.changing_location.get_or_insert((attributes.challenge_type, attributes.challenge_key));
                    }
                    // PC port: the Round Lock is one 1-Up's, and goes with it as on the server.
                    if (game.attributes.challenge_type, game.attributes.challenge_key) != (attributes.challenge_type, attributes.challenge_key) {
                        game.round_lock = 0;
                    }
                    game.attributes = attributes;
                }
            }
            ServerMessage::GameReset { kind, seed, session, participants, activity } => self.online_game_reset(kind, seed, session, &participants, activity)?,
            ServerMessage::GameProposal { kind, activity, user_id, timeout } => self.online_proposal(kind, activity, user_id, timeout)?,
            ServerMessage::ChallengeProposal { kind, id, challenge_type, challenge_key, user_id, value } => {
                self.online_challenge_proposal(kind, id, challenge_type, challenge_key, user_id, value)?;
            }
            ServerMessage::Vote { user_id, score } => self.online_vote(user_id, score),
            ServerMessage::SyncPoint { round } => self.online_sync_point_released(round)?,
            ServerMessage::AllPlayersComplete => self.online_all_players_complete(),
            ServerMessage::FinalResults(rows) => self.online_final_results(&rows)?,
            ServerMessage::GameTimer { kind: timer::DISPLAY_RESULTS, value } => self.online_results_timer(value),
            ServerMessage::ExitPostChallenge => self.online_exit_post_challenge(),
            ServerMessage::PrivacyChanged { private } => {
                if let Some(game) = self.online.game.as_mut() {
                    game.attributes.private = private;
                    let key = if private { "ID_ONLINE_EVENT_PRIVATE_SESSION" } else { "ID_ONLINE_EVENT_PUBLIC_SESSION" };
                    let host = game.host().map(|host| game.name(host)).unwrap_or_default();
                    self.online.event_log.add(EventText::named(key, &host));
                }
            }
            ServerMessage::PlayerJoin(player) => self.online_player_join(&player),
            ServerMessage::PlayerLeave { user_id, reason } => self.online_player_leave(user_id, reason),
            ServerMessage::Recipe { user_id, data } => self.online_recipe(user_id, data)?,
            // `OnlineBackEnd::ShowErrorDialog(eOnlineErrorCode)` (0x8257d068) has a dialog for each
            // `KickReason`; the server's own kick is not the host's.
            ServerMessage::Kicked { reason } => self.online_game_lost(OnlineNotice::Kicked(LossReason::of_kick(reason)))?,
            ServerMessage::GameChange { challenge_type, challenge_key, .. } => self.online_game_change(challenge_type, challenge_key)?,
            ServerMessage::ChatEnabled => {
                if let Some(game) = self.online.game.as_mut() {
                    game.chat_enabled = true;
                }
            }
            ServerMessage::Chat { user_id, text } => self.online_chat(user_id, &text),
            ServerMessage::ChallengeLeave { user_id } => self.online_challenge_leave(user_id)?,
            ServerMessage::HostChanged { user_id } => self.online_host_changed(user_id),
            ServerMessage::ChallengeOption { option, value } => self.online_challenge_option(option, value),
            ServerMessage::ChallengeEnded => self.online_challenge_ended(),
            ServerMessage::ChallengeJoining => self.online_challenge_joining(),
            ServerMessage::ChallengeCarry(data) => self.online_challenge_carry(data),
            ServerMessage::LobbyCode { code } => {
                if let Some(game) = self.online.game.as_mut() {
                    game.lobby_code = Some(code);
                }
            }
            message => trace(format_args!("unhandled {message:?}")),
        }
        Ok(())
    }

    /// `OnEvent(OE_GameJoined)` and `SetupGame` 0x82778530: the game's players and host, then the
    /// game's location once the front end's fade covers.
    #[expect(clippy::too_many_arguments, reason = "GameJoined's fields")]
    fn online_game_joined(&mut self, id: u32, slot: u8, attributes: GameAttributes, players: Vec<PlayerInfo>, phase: Phase, participants: Vec<u64>, host: u64) -> Result<(), SelectedLiveError> {
        trace(format_args!("joined game {id} in slot {slot}: {attributes:?}, {} players, {phase:?}", players.len()));
        if !self.online_challenge_known(&attributes)? {
            return self.online_lacks_challenge(&attributes);
        }
        self.online.searching = None;
        self.online.code_join = None;
        self.online.screen = None;
        self.online.browser = None;
        self.online_end_spectate()?;
        self.online_clear_activities();
        self.online.proposals = challenge_proposal::ChallengeProposals::default();
        self.online_load_completed_activities();
        let local = self.online.user_id;
        let remotes = players
            .iter()
            .filter(|player| Some(player.user_id) != local)
            .map(|player| (player.user_id, RemoteSkater::new(player.user_id, player.slot)))
            .collect();
        let start = self.online_location(&attributes, slot)?;
        self.online.game = Some(OnlineGame {
            id,
            local_slot: slot,
            attributes,
            players: players.into_iter().map(|player| OnlinePlayer { user_id: player.user_id, slot: player.slot, name: player.name }).collect(),
            host: Some(host),
            handing_to: None,
            phase,
            participants,
            remotes,
            recipes: BTreeMap::new(),
            announced: Vec::new(),
            entered: false,
            character_sent: false,
            character_sent_at: None,
            own_rig: None,
            chat_enabled: false,
            last_teleport: false,
            last_camera_rotation: None,
            infinite_rounds: false,
            round_lock: 0,
            challenge_ended: false,
            all_complete: false,
            left_challenge: false,
            entering: false,
            lobby_code: None,
        });
        self.online.chat = None;
        self.online.event_log.clear();
        if let Some(menu) = self.main_menu.as_mut() {
            menu.leaving = true;
        } else {
            // From the single player hub: the game in play unloads under the fade
            // (`online_enter_from_play`).
            self.close_online_hub()?;
        }
        self.online.start = Some(start);
        self.frontend_fade.cover();
        Ok(())
    }

    /// Where a player of the game starts (`Net::GetStreamerPosition` 0x82784318 for
    /// `CalcRealStreamerPosition`'s player index): the challenge's `Location`'s spawn location of
    /// that index (`cLocationManager::GetSpawnLocation`, a slot past the sixth at the sixth's),
    /// or the location itself (`challenge_global_data.Location` in `BAM_Sim.loc`) where the
    /// global locators lack it.
    fn online_location(&mut self, attributes: &GameAttributes, player: u8) -> Result<[f32; 16], SelectedLiveError> {
        self.online_spawn(attributes.challenge_key, player)
    }

    /// Where a player of the challenge `challenge` starts, as [`Self::online_location`]: an
    /// activity's own location for its players (`GetStreamerPosition` with the activity key).
    pub(super) fn online_spawn(&mut self, challenge: u64, player: u8) -> Result<[f32; 16], SelectedLiveError> {
        if let Some(spot) = Self::linked_online_spot(challenge) {
            return self.linked_online_spawn(&spot, player);
        }
        let challenge = self.online_data_challenge(challenge)?;
        let location = self.online_key_location_name(challenge)?;
        if self.online.locations.is_none() {
            let mounts = Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts);
            self.online.locations = Some(Arc::new(super::career::locations::LocationManager::with_global_locations(&mounts).map_err(error)?));
        }
        let hash = crate::challenge::keys::hash_value32(&location);
        if let Some(spawn) = self.online.locations.as_ref().and_then(|locations| locations.online_spawn_location(hash, i32::from(player))) {
            return Ok(spawn);
        }
        Ok(self.online_key_location(challenge)?.1)
    }

    /// The challenge's `challenge_global_data.Location` and its transform in `BAM_Sim.loc`
    /// (`cLocationManager::GetLocationPosition`).
    fn online_challenge_location(&mut self, attributes: &GameAttributes) -> Result<(String, [f32; 16]), SelectedLiveError> {
        self.online_key_location(attributes.challenge_key)
    }

    /// PC port: the linked Skate 3 or Skate 1 data's online game with this key (`crate::skate3`,
    /// `crate::skate1`).
    fn linked_online_spot(challenge: u64) -> Option<crate::skate3::OnlineSpot> {
        crate::skate3::linked_online_spot(challenge)
    }

    /// A linked game's start for a player.
    fn linked_online_spawn(&mut self, spot: &crate::skate3::OnlineSpot, player: u8) -> Result<[f32; 16], SelectedLiveError> {
        if crate::skate1::is_world(spot.stream) { self.skate1_online_spawn(spot, player) } else { self.skate3_online_spawn(spot, player) }
    }

    /// A Skate 1 battle's players start at their spawn points of its observers' locator, as the
    /// round places them; a free skate's, whose locators have none, round theirs.
    fn skate1_online_spawn(&mut self, spot: &crate::skate3::OnlineSpot, player: u8) -> Result<[f32; 16], SelectedLiveError> {
        if self.online.skate1_locations.as_ref().is_none_or(|(key, _)| *key != spot.key) {
            let data = crate::skate1::linked().ok_or_else(|| error("skate 1 data unlinked"))?;
            let locations = super::career::locations::LocationManager::with_compiled_locations(&data.locations_of([spot.key]));
            self.online.skate1_locations = Some((spot.key, Arc::new(locations)));
        }
        let hash = crate::challenge::keys::hash_value32(&spot.location);
        Ok(self
            .online
            .skate1_locations
            .as_ref()
            .and_then(|(_, locations)| locations.online_spawn_location(hash, i32::from(player)))
            .unwrap_or_else(|| crate::skate1::Skate1Data::grid_spawn(spot.transform, player)))
    }

    /// A Skate 3 game's start for a player: the spawn location of that index of its `Location`
    /// among Skate 3's global locators, read as `cLocationManager` reads the game's, else the
    /// location itself.
    fn skate3_online_spawn(&mut self, spot: &crate::skate3::OnlineSpot, player: u8) -> Result<[f32; 16], SelectedLiveError> {
        if self.online.skate3_locations.is_none() {
            let data = crate::skate3::linked().ok_or_else(|| error("skate 3 data unlinked"))?;
            self.online.skate3_locations = Some(Arc::new(super::career::locations::LocationManager::with_global_locations(&data.mounts).map_err(error)?));
        }
        let hash = crate::challenge::keys::hash_value32(&spot.location);
        Ok(self
            .online
            .skate3_locations
            .as_ref()
            .and_then(|locations| locations.online_spawn_location(hash, i32::from(player)))
            .unwrap_or(spot.transform))
    }

    fn online_key_location(&mut self, challenge: u64) -> Result<(String, [f32; 16]), SelectedLiveError> {
        if let Some(spot) = Self::linked_online_spot(challenge) {
            return Ok((spot.location, spot.transform));
        }
        let challenge = self.online_data_challenge(challenge)?;
        let location = self.online_key_location_name(challenge)?;
        let (_, table) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        if let Some(found) = table.find(&location) {
            return Ok((location, found.transform));
        }
        // An additional world's challenge: its location is a global locator, or the world's.
        let world = self.online_challenge_world(challenge)?.map_or_else(|| crate::game::DEBUG_REFERENCE_WORLD_FILE.into(), |(_, file)| file);
        let mounts = Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts);
        let transform = super::world_travel::world_location(&mounts, &world, &location)?;
        Ok((location, transform))
    }

    /// The challenge's world location (an `fe_locations` key) and its world's file; none for the
    /// main world (`IsMainWorldLocation` 0x828a95b8: the invalid key or a missing collection).
    pub(super) fn online_challenge_world(&mut self, challenge: u64) -> Result<Option<(u64, String)>, SelectedLiveError> {
        // A Skate 3 game's world is its district, lit by the district's render location.
        if let Some(spot) = Self::linked_online_spot(challenge) {
            return Ok(Some((spot.render_location, spot.stream.to_owned())));
        }
        let challenge = self.online_data_challenge(challenge)?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        Ok(database_world(db, challenge))
    }

    /// The challenge's `challenge_global_data.Location`.
    fn online_key_location_name(&mut self, challenge: u64) -> Result<String, SelectedLiveError> {
        if let Some(spot) = Self::linked_online_spot(challenge) {
            return Ok(spot.location);
        }
        let challenge = self.online_data_challenge(challenge)?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        Ok(db
            .attribute(CHALLENGES, challenge, GLOBAL_DATA)
            .and_then(|global| global.ref_spec(0))
            .and_then(|(class, key)| db.attribute(class, key, LOCATION))
            .and_then(|location| location.text(0))
            .ok_or_else(|| error(format!("challenge {challenge:016x} has no location")))?
            .to_owned())
    }

    /// `GameModule::GameLoad`'s network branch for the game's challenge, behind the travel's
    /// fade: the challenge's stream XML holds the simulation focus on the area around its
    /// location (`Net::GetStreamerPosition` for player -1), so the travel waits for the area,
    /// and its invisible boundaries load (`LoadBoundary` 0x82db0e78), both by the challenge's
    /// `Name`.
    pub(super) fn online_load_area(&mut self) -> Result<(), SelectedLiveError> {
        let Some(attributes) = self.online.game.as_ref().map(|game| game.attributes.clone()) else { return Ok(()) };
        if self.online_is_whole_map(attributes.challenge_key)? {
            trace(format_args!("online area: the whole map"));
            if let Some(terrain) = self.inner.terrain.as_mut() {
                terrain.try_set_online_area(None).map_err(|e| error(format!("{e:?}")))?;
            }
            self.online.dmos.release_area();
            return self.set_online_boundaries(Some(Arc::new(crate::challenge::invisible_boundary::InvisibleBoundaries::default())));
        }
        let (location, transform) = self.online_challenge_location(&attributes)?;
        // A Skate 3 game's area is named by its challenge in Skate 3's bank; the game has no
        // stream XML or boundary of that name, so the district's focus and edges stand. Skate 1's
        // has no stream XML either.
        let name = match Self::linked_online_spot(attributes.challenge_key) {
            Some(spot) => spot.name,
            None => {
                let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
                db.attribute(CHALLENGES, attributes.challenge_key, CHALLENGE_NAME)
                    .and_then(|name| name.text(0))
                    .ok_or_else(|| error(format!("challenge {:016x} has no name", attributes.challenge_key)))?
                    .to_owned()
            }
        };
        // A Skate 3 game's boundary is Skate 3's (`data\boundary\<name>.xml`, the same format), a
        // Skate 1 battle's Skate 1's.
        let skate1 = crate::skate1::linked().filter(|data| data.online_spot(attributes.challenge_key).is_some());
        let boundaries = if let Some(data) = skate1 {
            data.boundary(attributes.challenge_key)
                .map(|file| crate::challenge::invisible_boundary::InvisibleBoundaries::load(&data.mounts, file))
                .unwrap_or_default()
        } else {
            let mounts = match crate::skate3::linked().filter(|data| data.online_spot(attributes.challenge_key).is_some()) {
                Some(data) => Arc::clone(&data.mounts),
                None => Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts),
            };
            crate::challenge::invisible_boundary::InvisibleBoundaries::load(&mounts, &name)
        };
        trace(format_args!("online area {name} at {location}{}", if boundaries.is_empty() { ", no boundary" } else { "" }));
        if let Some(terrain) = self.inner.terrain.as_mut() {
            terrain.try_set_online_area(Some((&name, [transform[12], transform[13], transform[14]]))).map_err(|e| error(format!("{e:?}")))?;
        }
        self.online.dmos.hold_area(attributes.challenge_key, name);
        self.set_online_boundaries(Some(Arc::new(boundaries)))
    }

    /// `BackToSP` 0x8273da50 for the online area: the simulation focus follows the skater again,
    /// the challenge's hulls go and the boundaries go (`InvisibleBoundaryManager::UnloadAll`).
    fn online_clear_area(&mut self) -> Result<(), SelectedLiveError> {
        if let Some(terrain) = self.inner.terrain.as_mut() {
            terrain.try_set_online_area(None).map_err(|e| error(format!("{e:?}")))?;
        }
        self.release_online_dmos()?;
        self.set_remote_scoring_skaters(Vec::new())?;
        self.set_online_boundaries(None)
    }

    /// The boundaries `PlayerUI` tests, and the breadcrumbs through `sGameInfo`'s mirror.
    fn set_online_boundaries(&mut self, boundaries: Option<Arc<crate::challenge::invisible_boundary::InvisibleBoundaries>>) -> Result<(), SelectedLiveError> {
        if let Some(owner) = self.inner.world.as_ref() {
            let world = owner.world.lock().map_err(|_| error("world lock poisoned"))?;
            if let Some(services) = world.physical_world_services() {
                services.game_info().try_set_online_boundaries(boundaries.clone()).map_err(|e| error(format!("{e:?}")))?;
            }
        }
        self.online.boundaries = boundaries;
        Ok(())
    }

    /// The online game's boundaries while its skater skates them: in the game and not travelling,
    /// whose own teleport takes the skater from wherever it was to the spawn (the original's
    /// loading screen holds the simulation through it).
    pub(super) fn online_held_boundaries(&self) -> Option<Arc<crate::challenge::invisible_boundary::InvisibleBoundaries>> {
        if self.map_travel.is_some() || !self.online.game.as_ref().is_some_and(|game| game.entered) {
            return None;
        }
        self.online.boundaries.clone()
    }

    /// `SKATE2_TRACE_BOUNDARY`: an entered online game whose boundaries `PlayerUI` does not test
    /// this frame, and why.
    pub(super) fn trace_boundary_not_held(&self, held: bool) {
        let Some(game) = self.online.game.as_ref().filter(|game| game.entered && !held) else { return };
        eprintln!(
            "boundary frame {}: not held (entered {}, travelling {}, loaded {})",
            self.completed_frames,
            game.entered,
            self.map_travel.is_some(),
            self.online.boundaries.is_some(),
        );
    }

    /// `InvisibleBoundaryManager::Update`'s amount for the local skater this frame, at its trigger
    /// tester's base position, while an online game's boundaries are held.
    pub(super) fn online_boundary_amount(&self) -> Result<Option<f32>, SelectedLiveError> {
        let Some(boundaries) = self.online_held_boundaries() else { return Ok(None) };
        let Some(actor) = self.inner.player.as_ref().and_then(|player| player.selected.actor.as_deref()) else { return Ok(None) };
        let position = super::local_skater_base_position(self.inner.world.as_ref().map(|world| &world.world), actor)?;
        Ok(boundaries.warning_amount(position))
    }

    /// `skater.vlt` and `BAM_Sim.loc`, shared with free skate's screens, and the global locators.
    pub(super) fn online_data(&mut self) -> Result<(), SelectedLiveError> {
        let mounts = Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts);
        if self.freeskate.data.is_none() {
            let db = Arc::new(crate::challenge::attrib_db::AttribDb::load_career(&mounts).map_err(error)?);
            let table = skate2_formats::location::LocationTable::parse(&mounts.read_path(SIM_LOCATIONS).map_err(error)?).map_err(error)?;
            self.freeskate.data = Some((db, table));
        }
        if self.online.locations.is_none() {
            self.online.locations = Some(Arc::new(super::career::locations::LocationManager::with_global_locations(&mounts).map_err(error)?));
        }
        Ok(())
    }

    /// Whether a challenge's location is one this build holds, after [`Self::online_data`]: the
    /// main world's (`BAM_Sim.loc`) or a global locator, the linked downloadable content's
    /// included, where an additional world's challenges stand.
    pub(super) fn online_location_known(&self, name: &str) -> bool {
        self.freeskate.data.as_ref().is_some_and(|(_, table)| table.find(name).is_some())
            || self.online.locations.as_ref().is_some_and(|globals| globals.is_valid(crate::challenge::keys::hash_value32(name)))
    }

    /// The local skater enters the game: `StartGameModule` in `GM_OnlineFreeSkate` with the
    /// profile's created skater, travelling to the game's location behind the fade.
    /// A game joined from the single player hub, once the fade covers: the game in play unloads
    /// (`StateGameUnload`, as for the main menu) and the online game starts as from the front end.
    /// Its `GameModule::GameLoad` 0x8273c8f0 runs `AISkaterManager::LoadGame` for the network
    /// game, in which no ambient skater updates, as the front end's leave does on that path.
    pub(super) fn online_enter_from_play(&mut self) -> Result<(), SelectedLiveError> {
        let Some(start) = self.online.start.take() else { return Ok(()) };
        trace(format_args!("leaving the game in play for the online game"));
        self.unload_game()?;
        if let Some(ai) = self.inner.ai.as_ref() {
            ai.manager().load_game(true);
        }
        self.start_online_game(start)
    }

    pub(super) fn start_online_game(&mut self, start: [f32; 16]) -> Result<(), SelectedLiveError> {
        self.set_game_mode(GM_ONLINE_FREE_SKATE, None)?;
        self.start_single_player_players()?;
        self.drop_career()?;
        self.online.dmos.begin_game();
        self.freeroam_replay.reset();
        self.freeroam_replay_frame = 0;
        self.replay_visual_focuses = None;
        self.replay_frames.clear();
        self.replay_clock = None;
        self.replay_restorer = crate::presentation_restore::PresentationRestorer::new();
        self.freeskate.hulls = Some(self.online_dynamic_hulls()?);
        self.pause_menu.set_hub(crate::ui::pause_menu::StartHub::OnlineFreeSkate);
        self.load_created_skater()?;
        self.online_load_area()?;
        // GameLoad into the game challenge's world (`sGameInfo.additionalWorldLocation`): an
        // additional world's challenge loads it, a main world's unloads one held.
        let challenge = self.online.game.as_ref().map(|game| game.attributes.challenge_key);
        let world = match challenge {
            Some(challenge) => self.online_challenge_world(challenge)?,
            None => None,
        };
        self.map_travel_world = match &world {
            Some((location, file)) => self.world_operation(*location, Some(file.as_str())),
            None => self.world_operation(u64::MAX, None),
        }
        .unwrap_or_default();
        self.map_travel = Some(start);
        self.map_travel_presentation_ready = false;
        self.map_travel_dispatched = false;
        self.map_travel_on_board = true;
        if let Some(game) = self.online.game.as_mut() {
            game.entered = true;
        }
        let recipes: Vec<(u64, Vec<u8>)> = self.online.game.as_mut().map(|game| std::mem::take(&mut game.recipes).into_iter().collect()).unwrap_or_default();
        for (user_id, data) in recipes {
            self.online_recipe(user_id, data)?;
        }
        Ok(())
    }

    /// `StateOnlineGame::OnMessage(MT_GameChange)` 0x8276b060: the host's change of challenge
    /// counts down; `OnlineEventLog::AddLocationChangeMessage` 0x82639e18 tells of it with the
    /// challenge's type and name (`ID_ONLINE_EVENT_CANNOT_CHANGE_LOCATION` for an unknown one).
    fn online_game_change(&mut self, challenge_type: u8, challenge_key: u64) -> Result<(), SelectedLiveError> {
        trace(format_args!("game changes to {challenge_key:016x} (type {challenge_type})"));
        // PC port addition: the change that comes while a challenge is proposed is that
        // proposal's, passed; the host's own ends the proposal before it.
        let passed = self.online_challenge_proposal_passed();
        // FrontEndState_OnlineHubMenu::OnMessage(MT_GameChange): ResetFSAProposal (the server
        // takes no change while a proposal is under way, so none is left to end).
        self.online_reset_proposal()?;
        self.online.changing_location = Some((challenge_type, challenge_key));
        // PC port: the Round Lock is one 1-Up's; the server let it go with this change.
        if let Some(game) = self.online.game.as_mut()
            && (game.attributes.challenge_type, game.attributes.challenge_key) != (challenge_type, challenge_key)
        {
            game.round_lock = 0;
        }
        let title = self.online_challenge_list_all(challenge_type)?.into_iter().find(|challenge| challenge.key == challenge_key).map(|challenge| challenge.title);
        if !passed {
            self.online.event_log.add(EventText::plain("ID_ONLINE_EVENT_CHANGED_SETTINGS"));
        }
        self.online.event_log.add(match title {
            Some(title) => EventText::localized("ID_ONLINE_EVENT_LOCATION_CHANGE", vec![crate::online::catalog::challenge_title(challenge_type).to_owned(), title]),
            None => EventText::plain("ID_ONLINE_EVENT_CANNOT_CHANGE_LOCATION"),
        });
        Ok(())
    }

    /// `OE_PlayerJoin`: a remote skater waits for the joiner's recipe. One who joins during the
    /// local player's round waits in the pre-game lobby, which the round's players are told of (PC
    /// port addition).
    fn online_player_join(&mut self, player: &PlayerInfo) {
        trace(format_args!("{} joined in slot {}", player.name, player.slot));
        let apart = self.online_apart_from_round(player.user_id);
        let Some(game) = self.online.game.as_mut() else { return };
        game.players.retain(|known| known.user_id != player.user_id);
        game.players.push(OnlinePlayer { user_id: player.user_id, slot: player.slot, name: player.name.clone() });
        game.remotes.insert(player.user_id, RemoteSkater::new(player.user_id, player.slot));
        game.announced.retain(|&announced| announced != player.user_id);
        self.online.lobby_hud_dirty = true;
        if apart && game.entered {
            self.online.event_log.add(EventText::literal(format!("{} has joined pre-game lobby.", player.name)));
        }
    }

    /// `HandlePlayerLeave` 0x8276aa70 and `OnlineEventLog::OnEvent(OE_PlayerLeave)`: the skater
    /// goes and the log names who left. The original takes no join while a challenge runs, so a
    /// round's players never hear of a member waiting in the pre-game lobby: that member's leave is
    /// not logged to them. A host's leave is followed by the server's `HostChanged`.
    fn online_player_leave(&mut self, user_id: u64, reason: u8) {
        let apart = self.online_apart_from_round(user_id);
        self.online_round_player_left(user_id);
        let Some(game) = self.online.game.as_mut() else { return };
        let name = game.name(user_id);
        trace(format_args!("{name} left (reason {reason})"));
        game.players.retain(|player| player.user_id != user_id);
        game.participants.retain(|&participant| participant != user_id);
        game.remotes.remove(&user_id);
        game.recipes.remove(&user_id);
        game.announced.retain(|&announced| announced != user_id);
        self.online.lobby_hud_dirty = true;
        if game.entered && !apart {
            self.online.event_log.add(EventText::named("ID_ONLINE_EVENT_LEAVE", &name));
        }
    }

    /// `HostChanged` (PC port addition): the game's host as the server keeps it, after the host
    /// handed the game on or left it; the log names a new host as the original's host change
    /// (`ID_ONLINE_EVENT_HOST_CHANGE`). A hand this console asked for ends here, given or not.
    fn online_host_changed(&mut self, user_id: u64) {
        let Some(game) = self.online.game.as_mut() else { return };
        let before = game.host;
        game.host = Some(user_id);
        game.handing_to = None;
        let name = game.name(user_id);
        trace(format_args!("{name} is the host"));
        if before != Some(user_id) && game.entered {
            self.online.event_log.add(EventText::named("ID_ONLINE_EVENT_HOST_CHANGE", &name));
        }
    }

    /// PC port addition: the host hands the game to another player (`request::MAKE_HOST`). The
    /// console stops acting as the host at once: once the server has the hand, it takes no host's
    /// request from this console. The server's `HostChanged` then names the host, this console
    /// again when the player had left.
    pub fn online_make_host(&mut self, user_id: u64) {
        let local = self.online.user_id;
        let Some(game) = self.online.game.as_mut() else { return };
        if local.is_none() || game.host() != local || Some(user_id) == local || !game.players.iter().any(|player| player.user_id == user_id) {
            return;
        }
        trace(format_args!("handing the game to {}", game.name(user_id)));
        game.handing_to = Some(user_id);
        self.online.send(ClientMessage::GameRequest { request: request::MAKE_HOST, value: user_id });
    }

    /// `SKATE2_DIAGNOSTIC_ONLINE_MAKE_HOST=<ticks>`: after that many lobby ticks with every other
    /// player's skater showing, the host hands the game to the first other player in its list.
    fn online_diagnostic_make_host(&mut self) {
        let Some(ticks) = std::env::var("SKATE2_DIAGNOSTIC_ONLINE_MAKE_HOST").ok().and_then(|ticks| ticks.parse::<u32>().ok()) else { return };
        let Some(game) = self.online.game.as_ref() else { return };
        if self.online.round.is_some() || game.players.len() < 2 || !game.remotes.values().all(RemoteSkater::visible) {
            return;
        }
        self.online.diagnostic_host_ticks += 1;
        if self.online.diagnostic_host_ticks != ticks {
            return;
        }
        let local = self.online.user_id;
        let Some(target) = game.players.iter().map(|player| player.user_id).find(|&user_id| Some(user_id) != local) else { return };
        trace(format_args!("diagnostic hands the game on"));
        self.online_make_host(target);
    }

    /// `StateOnlineRecipe::LoadingRemoteRecipe` 0x8276fb40: a player's look, built once the
    /// local skater is in the game's world.
    fn online_recipe(&mut self, user_id: u64, data: Vec<u8>) -> Result<(), SelectedLiveError> {
        let Some(game) = self.online.game.as_mut() else { return Ok(()) };
        if !game.entered {
            game.recipes.insert(user_id, data);
            return Ok(());
        }
        let Some(remote) = game.remotes.get_mut(&user_id) else { return Ok(()) };
        let assets = self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?;
        trace(format_args!("{user_id:016x}'s character building ({} bytes)", data.len()));
        remote.received_recipe();
        remote.build_character(data, Arc::clone(&assets.mounts), Arc::clone(&assets.vault), assets.cvars.clone()).map_err(error)
    }

    /// The game ended under the player (lost connection, kicked): back to the main menu with
    /// the error.
    fn online_game_lost(&mut self, notice: OnlineNotice) -> Result<(), SelectedLiveError> {
        // The pre-game Edit Skater closes first, keeping what the player owns or bought.
        self.online_close_edit_skater()?;
        let entered = self.online.game.as_ref().is_some_and(|game| game.entered);
        // Lost while the fade still covers the join: the main menu, or the game in play, stays,
        // as the game it was leaving for is gone.
        if !entered && self.online.start.is_some() {
            if let Some(menu) = self.main_menu.as_mut() {
                menu.leaving = false;
            }
            self.frontend_fade.reveal();
        }
        self.close_online_hub()?;
        self.online.changing_location = None;
        self.online_clear_activities();
        self.online.proposals = challenge_proposal::ChallengeProposals::default();
        if let Err(e) = self.online_end_spectate() {
            trace(format_args!("spectating not ended: {e:?}"));
        }
        if self.online.round.take().is_some()
            && let Some(input) = self.inner.bound_input.as_ref()
        {
            input.try_set_online_pause(false).map_err(error)?;
        }
        self.online.game = None;
        self.online.chat = None;
        self.online.start = None;
        self.online.event_log.clear();
        self.online.notices.push(notice);
        self.online_clear_area()?;
        if entered && !self.main_menu_pending {
            // Once the game no longer simulates, Options and the Skate Profile end each frame
            // before the way to the main menu, under the fade that covers them: they close.
            self.pop_all_front_end_states()?;
            self.request_main_menu()?;
        }
        Ok(())
    }

    /// `IE_LeaveGame` as the game unloads.
    pub(super) fn online_leave_game(&mut self) {
        if self.online.round.take().is_some()
            && let Some(input) = self.inner.bound_input.as_ref()
        {
            let _ = input.try_set_online_pause(false);
        }
        self.online.changing_location = None;
        self.online_clear_activities();
        self.online.proposals = challenge_proposal::ChallengeProposals::default();
        if let Err(e) = self.online_end_spectate() {
            trace(format_args!("spectating not ended: {e:?}"));
        }
        self.online.hub = online_hub::Hub::default();
        self.online.chat = None;
        if self.online.game.take().is_some() {
            self.online.send(ClientMessage::LeaveGame);
        }
        if let Err(e) = self.online_clear_area() {
            trace(format_args!("online area not cleared: {e:?}"));
        }
        if self.online.network_resumed
            && let Some(input) = self.inner.bound_input.as_ref()
        {
            let _ = input.try_set_network_resumed(false);
            self.online.network_resumed = false;
        }
        self.online.start = None;
        self.online.event_log.clear();
    }

    /// The game host peer's `GameRequest`.
    /// `ChallengeOption` (PC port addition): a challenge option as the host set it. A change
    /// goes to the log of a console in the game's world; a joiner hears the options as they are
    /// before it is.
    fn online_challenge_option(&mut self, option: u8, value: u32) {
        use skate2_net::protocol::option::{INFINITE_ROUNDS, PROPOSALS, ROUND_LOCK};
        if option == PROPOSALS {
            return self.online_proposals_allowed(value != 0);
        }
        let Some(game) = self.online.game.as_mut() else { return };
        let line = match option {
            INFINITE_ROUNDS if game.infinite_rounds != (value != 0) => {
                game.infinite_rounds = value != 0;
                trace(format_args!("infinite rounds {}", if game.infinite_rounds { "on" } else { "off" }));
                if game.infinite_rounds { online_challenge::INFINITE_ROUNDS_ENABLED.to_owned() } else { online_challenge::INFINITE_ROUNDS_DISABLED.to_owned() }
            }
            ROUND_LOCK if game.round_lock != value => {
                game.round_lock = value;
                trace(format_args!("round lock {value}"));
                online_challenge::round_lock_line(value)
            }
            _ => return,
        };
        if game.entered {
            self.online.event_log.add(EventText::literal(line));
        }
    }

    /// The host menu's Challenge Options (PC port addition): Infinite Rounds on or off.
    pub(super) fn online_set_infinite_rounds(&mut self, on: bool) {
        self.online_game_request(request::SET_CHALLENGE_OPTION, u64::from(skate2_net::protocol::option::INFINITE_ROUNDS) | u64::from(on) << 8);
    }

    /// The host menu's Challenge Options (PC port addition): a 1-Up's Round Lock at a round, or
    /// off (0).
    pub(super) fn online_set_round_lock(&mut self, round: u32) {
        self.online_game_request(request::SET_CHALLENGE_OPTION, u64::from(skate2_net::protocol::option::ROUND_LOCK) | u64::from(round) << 8);
    }

    /// The host menu's End Challenge (PC port addition).
    pub(super) fn online_end_challenge(&mut self) {
        self.online_game_request(request::END_CHALLENGE, 0);
    }

    /// The pause menu's Enter Challenge (PC port addition): the server takes the local player
    /// into the Spot Battle it left at the battle's next turn, which loads it again with them in
    /// it; until then the player waits in the pre-game lobby as before.
    pub(super) fn online_enter_challenge(&mut self) {
        let Some(game) = self.online.game.as_mut().filter(|game| game.enter_offered()) else { return };
        game.entering = true;
        self.online.lobby_hud_dirty = true;
        trace(format_args!("entering the challenge again at its next turn"));
        self.online.event_log.add(EventText::literal(online_challenge::ENTERING_CHALLENGE.to_owned()));
        self.online.send(ClientMessage::EnterChallenge);
    }

    pub(super) fn online_game_request(&mut self, kind: u8, value: u64) {
        let is_host = self.online.game.as_ref().and_then(OnlineGame::host) == self.online.user_id;
        if is_host {
            self.online.send(ClientMessage::GameRequest { request: kind, value });
        }
    }

    /// Whether the game in progress is a challenge game (`Start Challenge` is offered).
    pub(super) fn online_is_challenge_game(&self) -> bool {
        self.online.game.as_ref().is_some_and(|game| game.attributes.challenge_type != challenge::ONLINE_FREE_SKATE)
    }

    /// A completed tick in an online game: the local skater's replay frame goes out, and each
    /// remote skater moves to the frame it shows now.
    pub(super) fn online_tick(&mut self) -> Result<(), SelectedLiveError> {
        let tick = self.completed_frames;
        let result = self.online_tick_frame();
        // The tick's facts wait for the run being gathered; a tick that made no frame ends it.
        if self.online.run.last().is_none_or(|frame| frame.tick != tick) {
            self.online.send_run();
        }
        result
    }

    fn online_tick_frame(&mut self) -> Result<(), SelectedLiveError> {
        // Online, a skater the challenge pins still gestures (the retail game; the debug build's
        // GenerateActionGraphIntents 0x825fda28 skips the whole fill while pinned).
        let online = self.online.game.as_ref().is_some_and(|game| game.entered);
        let diagnostic_pin = diagnostic_pin();
        // PC port addition, Skate During Turn Wait: while another player's turn shows, the local
        // skater is unpinned every tick (over any pin the challenge sends meanwhile); once it no
        // longer is, the challenge's own pin is back.
        let free = self.online_skates_while_waiting();
        let was_free = std::mem::replace(&mut self.online.free_skating, free);
        let script_pinned = self.online.round.as_ref().is_some_and(online_challenge::Round::script_pinned);
        if free != was_free {
            trace(format_args!(
                "skate during turn wait: {}",
                if free { "the local skater skates" } else if script_pinned { "the local skater is pinned again" } else { "stopped" }
            ));
        }
        if let Some(actor) = self.inner.player.as_ref().and_then(|player| player.selected.actor.as_ref()) {
            actor.try_set_pinned_gestures(online || diagnostic_pin.is_some()).map_err(|e| error(format!("{e:?}")))?;
            if let Some(pinned) = diagnostic_pin {
                actor.try_set_pinned(pinned).map_err(|e| error(format!("{e:?}")))?;
            } else if free {
                actor.try_set_pinned(false).map_err(|e| error(format!("{e:?}")))?;
            } else if was_free {
                actor.try_set_pinned(script_pinned).map_err(|e| error(format!("{e:?}")))?;
            }
        }
        let Some(game) = self.online.game.as_ref() else { return Ok(()) };
        if !game.entered || self.map_travel.is_some() {
            return Ok(());
        }
        self.online_diagnostic_start();
        self.online_diagnostic_make_host();
        self.online_diagnostic_activity();
        if self.online.game.is_none() {
            return Ok(());
        }
        let tick = self.completed_frames;
        let assets = self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?;
        let vault = Arc::clone(&assets.vault);
        let cvars = assets.cvars.clone();
        let local = match (self.inner.presentation_runtime.as_mut(), self.inner.player.as_ref().and_then(|player| player.selected.owners.presentation.as_ref())) {
            (Some(runtime), Some(presentation)) => runtime.submitted_frame(presentation, &vault).map_err(error)?,
            _ => None,
        };
        // The console's own skater's record, also while the audio takes a followed one as local.
        let audio = self.audio_own_record();
        self.record_online_hud();
        let followed = self.online.hud_followed;
        let projection = self.inner.world.as_ref().and_then(|world| world.local.try_camera_producer_projection().ok());
        // A run ends in a sample: every PLAYING_INTERVAL ticks while the local skater plays the
        // round, every INTERVAL ticks otherwise, and at a teleport and the tick after it. While
        // the other players watch the skater, every tick of its runs is a sample.
        let round = self.online.round.as_ref();
        let plays = round.is_some_and(online_challenge::Round::local_plays);
        let watched = plays && round.is_some_and(online_challenge::Round::local_followed);
        let interval = if plays { PLAYING_INTERVAL } else { INTERVAL };
        // A look the local skater still loads (the pre-game Edit Skater's) goes once it shows.
        let character_loaded = self.inner.player.as_ref().is_some_and(|player| {
            matches!(player.selected.owners.loader.phase(), crate::player::PlayerLoadPhase::Loaded { .. })
        });
        let game = self.online.game.as_mut().expect("checked");
        // The camera frame's own field of view: Gameplay Settings' Field of View (PC port addition)
        // is each console's, applied to what it shows, so a watched player's never reaches another.
        let camera = projection.map(|projection| remote_skater::camera_values(&projection.camera_matrix, projection.frame_fov_y_degrees, game.last_camera_rotation));
        if let Some(values) = camera {
            game.last_camera_rotation = Some([values[3], values[4], values[5], values[6]]);
        }
        if let Some(frame) = local {
            if !game.character_sent && character_loaded && game.character_sent_at.is_none_or(|at| at.elapsed() >= RECIPE_SPACING) {
                match remote_skater::encode_character(&frame) {
                    Ok(data) => {
                        trace(format_args!("sending our character ({} bytes)", data.len()));
                        game.own_rig = Some((Arc::clone(&frame.rig), frame.palette.skinning().lod_level));
                        if let Some(client) = &self.online.client {
                            client.send(ClientMessage::Recipe(data));
                        }
                        game.character_sent = true;
                        game.character_sent_at = Some(std::time::Instant::now());
                    }
                    Err(e) => trace(format_args!("our character cannot be sent: {e}")),
                }
            }
            let mut header = net_header(&frame.header);
            // PC port addition, Skate During Turn Wait: the other consoles show nothing of a
            // skater that skates through their players' turns.
            if self.online.free_skating {
                header[48] |= remote_skater::TURN_WAIT_FLAG;
            }
            let teleport = header[48] & 0x1000 != 0;
            let ends = tick % interval == 0 || teleport || game.last_teleport;
            let sample = watched || ends;
            game.last_teleport = teleport;
            let root = [header[36], header[37], header[38]].map(f32::from_bits);
            let (audio_floats, audio_words) = audio.map(|record| crate::online::audio_record::flatten(&crate::online::audio_record::relative_to_root(record, root))).unwrap_or_default();
            let pose = frame
                .pose
                .iter()
                .map(|sqt| {
                    let mut lanes = [0.0; 12];
                    lanes[0..4].copy_from_slice(&sqt.scale);
                    lanes[4..8].copy_from_slice(&sqt.rotation);
                    lanes[8..12].copy_from_slice(&sqt.translation);
                    lanes
                })
                .collect();
            let mut net = NetFrame { tick, header, pose: Some(pose), twist: frame.twist_ratios, camera: camera.map(|values| values.to_vec()).unwrap_or_default(), audio_floats, audio_words, hud: self.online.hud.words() };
            if let Some(path) = std::env::var_os("SKATE2_DIAGNOSTIC_ONLINE_FRAME_DUMP")
                && self.online.frame_dump.is_none()
            {
                self.online.frame_dump = std::fs::File::create(path).ok().map(std::io::BufWriter::new);
            }
            // The dump keeps every tick's pose, so any run length can be measured on it.
            if let Some(dump) = self.online.frame_dump.as_mut() {
                use std::io::Write as _;
                let record = skate2_net::frames::dump_record(&net);
                let _ = dump.write_all(&u32::try_from(record.len()).unwrap_or(0).to_le_bytes()).and_then(|()| dump.write_all(&record));
            }
            if !sample {
                net.pose = None;
            }
            // A run's later samples carry its first tick's audio floats: no restore blends them,
            // so they keep the run's rate and cost next to nothing.
            if watched && let Some(first) = self.online.run.first() {
                net.audio_floats.clone_from(&first.audio_floats);
            }
            self.online.run.push(net);
            if ends || self.online.run.len() == MAX_RUN {
                if let Some(client) = &self.online.client {
                    client.send_tick(std::mem::take(&mut self.online.outbox), std::mem::take(&mut self.online.run));
                }
                self.online.alive_sent = Some(std::time::Instant::now());
            }
        }
        let camera_position = camera.map_or([0.0; 3], |values| [values[0], values[1], values[2]]);
        // Every skater's hierarchy is the presentation's own: its head and feet are the local
        // skater's bones.
        let body_bones = self.inner.player.as_ref().and_then(|player| player.selected.owners.presentation.as_ref()).and_then(|presentation| presentation.animation.body);
        let mut followed_hud = None;
        let own_rig = game.own_rig.clone();
        let mounts = Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts);
        for remote in game.remotes.values_mut() {
            match remote.finish_character() {
                Some(Ok(took)) => trace(format_args!("{:016x}'s character built in {:.1} ms", remote.user_id, took.as_secs_f64() * 1000.0)),
                Some(Err(e)) => {
                    trace(format_args!("{:016x}'s character failed: {e}", remote.user_id));
                    remote.recipe_failed();
                }
                None => {}
            }
            // PC port: a look this console cannot build (another player's linked Skate 3
            // clothing) shows as the default skater, once, rather than not at all.
            if let Some((rig, lod)) = &own_rig
                && remote.take_default_due()
            {
                trace(format_args!("{:016x} shows as the default skater", remote.user_id));
                let built = self
                    .inner
                    .player
                    .as_ref()
                    .and_then(|player| player.selected.owners.presentation.as_ref())
                    .and_then(|presentation| presentation.animation.bone_names())
                    .ok_or_else(|| "presentation hierarchy absent".to_owned())
                    .and_then(|bone_names| {
                        let hierarchy = crate::character::CharacterHierarchy { bone_names };
                        remote.build_default_character(Arc::clone(rig), *lod, hierarchy, Arc::clone(&mounts), Arc::clone(&vault), cvars.clone())
                    });
                if let Err(e) = built {
                    trace(format_args!("{:016x}'s default skater failed: {e}", remote.user_id));
                }
            }
            let shown = remote.visible();
            if let Err(e) = remote.advance(tick, camera_position, body_bones, &vault, &cvars) {
                trace(format_args!("{:016x}: {e}", remote.user_id));
            }
            // Every remote's records are taken each tick, the followed one's for the HUD.
            let hud = remote.take_hud();
            if followed == Some(remote.user_id) {
                followed_hud = Some(hud);
            }
            if tick % 600 == 0 {
                let (held, shown, delay, pace, teleports) = remote.take_held();
                if shown > 0 {
                    trace(format_args!(
                        "{:016x}: {held} of {shown} ticks at or past the newest sample, delay {delay:.1}, pace {pace:.3}, {teleports} teleport frames",
                        remote.user_id
                    ));
                }
            }
            if remote.visible() != shown {
                trace(format_args!("{:016x} {}", remote.user_id, if shown { "no longer shows" } else { "shows" }));
            }
            if remote.visible() && !game.announced.contains(&remote.user_id) {
                game.announced.push(remote.user_id);
                let name = game.players.iter().find(|player| player.user_id == remote.user_id).map(|player| player.name.clone()).unwrap_or_default();
                self.online.event_log.add(EventText::named("ID_ONLINE_EVENT_JOIN_SKATER", &name));
            }
        }
        // The skaters the local skater's next scoring may be over: those on its own side of a
        // challenge (no ghost of the pre-game lobby), the slot order the roster's.
        let in_round = self.online.round.is_some();
        let scoring: Vec<_> = game
            .remotes
            .values()
            .filter(|remote| in_round == game.participants.contains(&remote.user_id))
            .filter_map(RemoteSkater::scoring)
            .collect();
        self.set_remote_scoring_skaters(scoring)?;
        self.show_followed_hud(followed_hud);
        Ok(())
    }

    /// The other players' skaters the local skater's scoring collects (`PhysicalAssemblyWorld`'s
    /// list, none outside an online game).
    fn set_remote_scoring_skaters(&self, skaters: Vec<crate::physical_player_phys_out::conditioners::scoring_external::RemoteScoringSkater>) -> Result<(), SelectedLiveError> {
        if let Some(owner) = self.inner.world.as_ref() {
            let world = owner.world.lock().map_err(|_| error("world lock poisoned"))?;
            *world.remote_scoring_skaters.lock().map_err(|_| error("remote scoring skaters lock poisoned"))? = skaters;
        }
        Ok(())
    }

    /// `PhysOutModule_Hud::Update`'s frame of the console's own skater this tick, for the trick
    /// HUD record its replay frame carries: the frame its own HUD shows, followed or not.
    fn record_online_hud(&mut self) {
        let frame = (|| {
            let world = self.inner.world.as_ref()?;
            let actor = self.inner.player.as_ref()?.selected.actor.as_deref()?;
            let physical = actor.cached_physical_allocation().ok()?;
            let world = world.world.lock().ok()?;
            Some(world.try_scoring_hud_frame(physical.owner()))
        })();
        match frame {
            Some(Ok(frame)) => {
                self.online.hud.record(&frame);
                self.online.hud_unrecorded = false;
            }
            Some(Err(e)) => {
                if !self.online.hud_unrecorded {
                    trace(format_args!("our trick HUD record is unavailable: {e:?}"));
                }
                self.online.hud_unrecorded = true;
            }
            None => {}
        }
    }

    /// While the console follows another player's skater, the trick HUD shows that skater's
    /// frames in place of this tick's local one (`PhysOutModule_Hud::Update` reads `GetLocal()`,
    /// which `Online.SwitchCamera` points at it), built from the records its playout passed. The
    /// local frame held back for them gives its backend commands and rate; if the followed
    /// skater went this tick, the local frame shows after all.
    fn show_followed_hud(&self, followed: Option<(Vec<crate::online::hud_record::HudStep>, Option<crate::online::hud_record::HudRecord>)>) {
        let Some(tick) = self.inner.selected_tick.as_ref() else { return };
        let Some(local) = tick.scoring_hud_held.borrow_mut().take() else { return };
        let frames = match followed {
            Some((steps, latest)) => crate::online::hud_record::followed_frames(&steps, latest.as_ref(), local, |key| self.hud_trick_name(key)),
            None => vec![local],
        };
        tick.scoring_hud_frames.borrow_mut().extend(frames);
    }

    /// A followed skater's trick's name, from this console's trick database (its own skater's):
    /// `None` for a key it does not hold.
    fn hud_trick_name(&self, key: u64) -> Option<crate::ui::trick_backend::TrickName> {
        let world = self.inner.world.as_ref()?;
        let actor = self.inner.player.as_ref()?.selected.actor.as_deref()?;
        let physical = actor.cached_physical_allocation().ok()?;
        let world = world.world.lock().ok()?;
        world.try_hud_trick_name(physical.owner(), key).ok().flatten()
    }

    /// Whether this console leaves a remote skater undrawn and unheard. While a challenge runs, its
    /// players see nothing of the members waiting in its pre-game lobby, as the original shows a
    /// challenge's players nothing of lobby skate (the server relays them none of its frames
    /// either), and a member waiting sees the challenge's players only with Show Ghost Players in
    /// pregame lobby on; to the players, one of them off their waiting spot through another's turn
    /// shows nothing either, nor does one who skates through it with Skate During Turn Wait on
    /// (its frames say so) (PC port additions).
    fn online_remote_hidden(&self, user_id: u64) -> bool {
        let Some(game) = self.online.game.as_ref() else { return false };
        let playing = game.participants.contains(&user_id);
        if self.online.round.is_some() {
            !playing || self.online_spot_hidden(user_id) || game.remotes.get(&user_id).is_some_and(RemoteSkater::turn_wait)
        } else {
            playing && !self.options_menu.show_ghost_players()
        }
    }

    /// The remote skaters' frames this tick, for the presentation's submission.
    pub(super) fn online_submitted_frames(&self) -> Vec<crate::presentation_restore::skater::SkaterFrame> {
        let Some(game) = self.online.game.as_ref() else { return Vec::new() };
        game.remotes
            .values()
            .filter(|remote| !self.online_remote_hidden(remote.user_id))
            .filter_map(RemoteSkater::shown)
            .map(|shown| crate::presentation_restore::skater::SkaterFrame {
                rig: Arc::clone(&shown.frame.rig),
                palette: Arc::clone(&shown.frame.palette),
                header: shown.frame.header,
                pose: shown.frame.pose.clone(),
                twist_ratios: shown.frame.twist_ratios,
                materials: shown.frame.materials.clone(),
            })
            .collect()
    }

    /// The remote skaters for the tick's visual snapshot, each named by the game's player whose
    /// skater it is (`SkaterPresEntity`'s constructor 0x827e5740 takes a non-empty name). Its
    /// index is the player's row on the leaderboard HUD: the round's table in a challenge, the
    /// game's players on the lobby board. A member waiting in the pre-game lobby watches the
    /// challenge's players as ghosts (PC port addition, with Show Ghost Players in pregame lobby
    /// on), drawn as the ghost technique draws a skater the camera comes close to.
    pub(super) fn online_visuals(&self) -> Vec<crate::SelectedSkaterVisual<'_>> {
        let Some(game) = self.online.game.as_ref() else { return Vec::new() };
        let round = self.online.round.as_ref();
        game.remotes
            .values()
            .filter(|remote| !self.online_remote_hidden(remote.user_id))
            .filter_map(|remote| {
                let mut visual = remote.visual()?;
                visual.name_tag = game.players.iter().position(|player| player.user_id == remote.user_id).and_then(|row| {
                    let name = &game.players[row].name;
                    let index = round.and_then(|round| round.player_index(remote.user_id)).unwrap_or(row);
                    (!name.is_empty()).then(|| crate::SkaterNameTag { name: name.clone(), index: u8::try_from(index).unwrap_or(u8::MAX) })
                });
                // A challenge's players to a member waiting in its pre-game lobby (who joined
                // during it, left it or never loaded it).
                if round.is_none() && game.participants.contains(&remote.user_id) {
                    visual.opacity = visual.opacity.min(LOBBY_GHOST_OPACITY);
                    visual.ghosted = true;
                    visual.lobby_ghost = true;
                }
                Some(visual)
            })
            .collect()
    }

    /// The remote skaters for `AudioPresentation::DoSimSubmit`, each with the audio record of its
    /// owner's replay frame. The one the console follows is the local skater, as
    /// `Online.SwitchCamera`'s `SkaterManager::SetLocalIndex` (0x82600380) makes it for
    /// `GetLocalSimIndex`: its record sounds as the player's own does in a replay, and the skater
    /// microphone follows it.
    pub(super) fn online_audio_skaters(&self) -> Vec<super::AudioSkater> {
        let Some(game) = self.online.game.as_ref() else { return Vec::new() };
        let local = self.online_audio_local().map(|remote| remote.user_id);
        game.remotes
            .values()
            .filter(|remote| !self.online_remote_hidden(remote.user_id))
            .filter_map(|remote| {
                let audio = remote.shown()?.audio.clone()?;
                Some(super::AudioSkater {
                    player_index: REMOTE_AUDIO_IDS + u32::from(remote.slot),
                    local: local == Some(remote.user_id),
                    phys_out: audio,
                    can_see_player: false,
                    ai_audio: None,
                })
            })
            .collect()
    }

    /// The remote skater that is the local one for the audio: the one the console follows, while
    /// its frames carry an audio record.
    fn online_audio_local(&self) -> Option<&RemoteSkater> {
        self.online_spectated().filter(|remote| remote.shown().is_some_and(|shown| shown.audio.is_some()))
    }

    /// Whether a remote skater is the local one for the audio, the console's own not.
    pub(super) fn online_remote_is_audio_local(&self) -> bool {
        self.online_audio_local().is_some()
    }

    /// The hips of the remote skater that is the local one for the audio, where `DoSimSubmit`
    /// reads the audio layers.
    pub(super) fn online_audio_local_hips(&self) -> Option<[f32; 3]> {
        self.online_audio_local()?.hips()
    }

    /// The players of the game in progress, for the hub and HUD.
    #[must_use]
    pub fn online_players(&self) -> Vec<OnlinePlayer> {
        self.online.game.as_ref().map(|game| game.players.clone()).unwrap_or_default()
    }

    /// `OnlineProfileManager::GetUserName`: the nickname signed in with.
    #[must_use]
    pub fn online_nickname(&self) -> String {
        self.online.nickname.clone()
    }

    /// Whether the online HUDs are open: the local skater is in an online game's world.
    #[must_use]
    pub fn online_hud_active(&self) -> bool {
        self.online.game.as_ref().is_some_and(|game| game.entered)
    }

    /// `Net::ResumeGame` holds: the game keeps simulating under the pause menu and Options, whose
    /// frames then draw as gameplay's do.
    #[must_use]
    pub fn online_simulates_under_frontend(&self) -> bool {
        self.online.network_resumed
    }

    /// The online event log's lines and whether they changed.
    pub fn take_online_event_log(&mut self) -> Option<crate::online::event_log::EventLogSnapshot> {
        self.online.event_log.take_refresh().then(|| self.online.event_log.snapshot())
    }

    /// The lobby HUD's leaderboard screen states since the last call, and `Mission.GetTitle()`
    /// in lobby skate (`MissionCmdTranslator::sMethod_GetTitle` 0x8260e208 without a main
    /// challenge).
    pub fn take_online_lobby_hud(&mut self) -> (Vec<(i32, crate::challenge::turn_hud::TurnHudView)>, crate::challenge::system::MissionTitle) {
        use crate::challenge::system::MissionTitle;
        let freeskate = self.online.game.as_ref().is_some_and(|game| game.attributes.challenge_type == challenge::ONLINE_FREE_SKATE);
        (self.online.lobby_hud.take_screen_states(), if freeskate { MissionTitle::FreeskateLobby } else { MissionTitle::Lobby })
    }

    /// Whether the local player is the game host peer.
    #[must_use]
    pub fn online_is_host(&self) -> bool {
        self.online.game.as_ref().and_then(OnlineGame::host).is_some_and(|host| Some(host) == self.online.user_id)
    }

    /// Asks to start the game's challenge (`GoToStartChallenge` 0x826617a0's `GameRequest(1)`).
    pub fn online_start_challenge(&mut self) {
        self.online_game_request(request::START_GAME, 0);
    }

    /// Kicks a player (`Net::KickPlayer` 0x8278dfc0).
    pub fn online_kick(&mut self, user_id: u64) {
        self.online_game_request(request::KICK_PLAYER, user_id);
    }

    /// Makes the game private or public (`GoToToggleSlotAccess` 0x8266c998).
    pub fn online_set_private(&mut self, private: bool) {
        self.online_game_request(request::CHANGE_PRIVATE_STATUS, u64::from(private));
    }
}

/// `SKATE2_DIAGNOSTIC_PIN=<from>:<to>`: from the `from`th tick to the `to`th the local skater is
/// pinned with an online game's gestures (an online round's countdown hold, offline); `Some`
/// while the diagnostic runs, with whether the pin is on.
fn diagnostic_pin() -> Option<bool> {
    use std::sync::{OnceLock, atomic::{AtomicU32, Ordering}};
    static RANGE: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    static TICK: AtomicU32 = AtomicU32::new(0);
    let (from, to) = (*RANGE.get_or_init(|| {
        let value = std::env::var("SKATE2_DIAGNOSTIC_PIN").ok()?;
        let (from, to) = value.split_once(':')?;
        Some((from.parse().ok()?, to.parse().ok()?))
    }))?;
    let tick = TICK.fetch_add(1, Ordering::Relaxed);
    if tick == from || tick == to {
        eprintln!("diagnostic pin {} at tick {tick}", if tick == from { "on" } else { "off" });
    }
    Some((from..to).contains(&tick))
}

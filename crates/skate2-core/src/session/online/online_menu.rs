//! The online front end from the Online options: `FrontEndState_UnrankedFreeskate` (FE state
//! 68, screen 109), `FrontEndState_UnrankedCustomMatch` (FE state 69, screen 110) and the quick
//! match's search under its loading popup, the matchmaking each starts
//! (`SendUnrankedMatchMessage` 0x826a85a0, `StateOnlinePlayNow`), the Lobby Browser (PC port
//! addition) and the notices of failed sign-ins and searches.

use super::{LossReason, MatchRequest, OnlineNotice, SelectedLiveError, SelectedLiveSession, error, trace};
use crate::online::catalog::{self, OnlineChallenge};
use crate::ui::lobby_browser::Notice;
use crate::ui::online_match::{Action, CustomMatch, FreeskateMatch, MatchChoice, SKATE1_POOL, SKATE2_POOL, SKATE3_DLC_POOL, SKATE3_POOL, Snapshot};
use crate::ui::pause_menu::PauseMenuInput;
use crate::ui::skate_reel::OnlineAction;
use skate2_formats::localization::{Histogram, LanguageCategory, string_hash};
use skate2_net::protocol::{ClientMessage, PlayNowMode, challenge, play_now};
use std::collections::BTreeMap;
use std::sync::Arc;

/// PC port: the location image a linked Skate 3 data folder's maps show.
const SKATE3_IMAGE: &str = crate::skate3::LOCATION_IMAGE;

/// The Map Pool of a linked world's games.
fn pool_of(stream: &str) -> &'static str {
    if crate::skate1::is_world(stream) {
        SKATE1_POOL
    } else if crate::skate3::is_district_stream(stream) {
        SKATE3_POOL
    } else {
        SKATE3_DLC_POOL
    }
}

/// `LanguageManager`'s English front-end strings the lists sort by.
const LANGUAGE: &str = "data\\fe\\languages\\english\\LANGUAGE_English";

/// How a matchmaking screen opens: to search, from the Online options or the single player hub;
/// in its host state from Host Options, with the session's privacy; or in that state for a member
/// who is not the host to propose from (PC port addition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreenState {
    Search,
    Host { private: bool },
    Proposing { private: bool },
}

/// The online screen from the Online options.
pub(super) enum MatchScreen {
    Custom(CustomMatch),
    Freeskate(FreeskateMatch),
    /// A quick match, or Join By Code (PC port addition), searches under the Online options'
    /// loading popup.
    Searching,
}

impl MatchScreen {
    /// The screen's state for its movie; the quick match's card has none.
    pub(super) fn snapshot(&self) -> Option<Snapshot> {
        match self {
            Self::Custom(screen) => Some(screen.snapshot()),
            Self::Freeskate(screen) => Some(screen.snapshot()),
            Self::Searching => None,
        }
    }

    /// `ScreenManager.IntroComplete`: the screen takes input.
    pub(super) fn set_ready(&mut self) {
        match self {
            Self::Custom(screen) => screen.ready = true,
            Self::Freeskate(screen) => screen.ready = true,
            Self::Searching => {}
        }
    }

    /// Whether the screen is one the hub's Propose Challenge opened, whose A proposes its
    /// choice (PC port addition).
    pub(super) const fn proposing(&self) -> bool {
        match self {
            Self::Custom(screen) => screen.is_proposing(),
            Self::Freeskate(screen) => screen.is_proposing(),
            Self::Searching => false,
        }
    }

    /// The screen's input and the sounds it played.
    pub(super) fn update(&mut self, input: PauseMenuInput) -> (Action, Vec<&'static str>) {
        match self {
            Self::Custom(screen) => (screen.update(input), screen.take_sounds()),
            Self::Freeskate(screen) => (screen.update(input), screen.take_sounds()),
            Self::Searching => (Action::None, Vec::new()),
        }
    }

    fn matchmaking_failed(&mut self) {
        match self {
            Self::Custom(screen) => screen.matchmaking_failed(),
            Self::Freeskate(screen) => screen.matchmaking_failed(),
            Self::Searching => {}
        }
    }
}

/// The notice the Online options show for a failure. A game that ended under the player names
/// why on a line of its own under the original's text (PC port addition): the popup reads a
/// label, a line break and a second label as both.
pub(super) fn notice_text(notice: &OnlineNotice) -> String {
    let with_reason = |text: &str, reason: &str| format!("{text}\n#Reason: {reason}");
    match notice {
        OnlineNotice::SignInFailed => "ID_ONLINE_SIGNIN_FAILED_EA_SERVER".to_owned(),
        OnlineNotice::NoMatch => "ID_SIDEKICK_ONLINE_QUICK_MATCH_NO_MATCH".to_owned(),
        OnlineNotice::MatchFailed => "ID_ONLINE_MATCHMAKING_NOSERVER".to_owned(),
        OnlineNotice::Disconnected(reason) => with_reason("ID_ONLINE_GAME_LEFT", &reason.name()),
        // eSk8FEPopup_Online_Error_KickedInactivity.
        OnlineNotice::Kicked(reason @ (LossReason::ChallengeTimeout | LossReason::InactivityTimeout)) => with_reason("ID_ONLINE_KICKED_INACTIVITY", &reason.name()),
        OnlineNotice::Kicked(reason) => with_reason("ID_ONLINE_KICKED_BY_GAME_HOST", &reason.name()),
        OnlineNotice::UpdateRequired => "#Your game doesn't match the server's version. Update the game to play online.".to_owned(),
        OnlineNotice::NicknameNotPermitted => "#Nickname not permitted.".to_owned(),
        // ShowErrorDialog 0x825735d0: eSk8FEPopup_Online_Error_DLC_Required, ID_EANATION and OK.
        OnlineNotice::DlcRequired => with_reason("ID_DLC_REQUIRED", "Missing content"),
        OnlineNotice::CodeJoinFailed(result) => code_join_text(*result).to_owned(),
    }
}

/// Join By Code's notice for the server's `PlayNowResult` (PC port addition).
fn code_join_text(result: u8) -> &'static str {
    match result {
        play_now::NO_MATCH => "#No lobby has that code. Check the code and try again.",
        play_now::FULL => "#That lobby is full.",
        play_now::REFUSED => "#That lobby plays another version of the game, or content your game doesn't have.",
        play_now::TOO_MANY_TRIES => "#Too many codes tried. Wait a few seconds, then try again.",
        play_now::BUSY => "#That lobby is in a freeskate activity. Try again once it ends.",
        _ => "ID_ONLINE_MATCHMAKING_NOSERVER",
    }
}

#[cfg(test)]
mod notice_tests {
    use super::{LossReason, OnlineNotice, notice_text};
    use skate2_net::client::Disconnect;
    use skate2_net::protocol::leave;

    #[test]
    fn every_game_lost_names_its_reason() {
        let reasons = [
            LossReason::TimedOut,
            LossReason::KickedByHost,
            LossReason::Kicked,
            LossReason::ChallengeTimeout,
            LossReason::InactivityTimeout,
            LossReason::Flood,
            LossReason::Chat,
            LossReason::HostRequest,
            LossReason::Network,
            LossReason::GameError,
        ];
        for reason in reasons {
            for notice in [OnlineNotice::Disconnected(reason), OnlineNotice::Kicked(reason)] {
                let text = notice_text(&notice);
                let (label, line) = text.split_once('\n').expect("two lines");
                assert!(label.starts_with("ID_ONLINE_"), "{text}");
                assert_eq!(line, format!("#Reason: {}", reason.name()));
                assert!(!reason.name().is_empty());
            }
        }
        assert_eq!(notice_text(&OnlineNotice::Kicked(LossReason::KickedByHost)), "ID_ONLINE_KICKED_BY_GAME_HOST\n#Reason: Kicked by host");
        assert_eq!(notice_text(&OnlineNotice::DlcRequired), "ID_DLC_REQUIRED\n#Reason: Missing content");
    }

    #[test]
    fn the_timeouts_name_the_server_s_limits() {
        assert_eq!(LossReason::of_kick(leave::KICKED_FOR_INACTIVITY), LossReason::ChallengeTimeout);
        assert_eq!(LossReason::of_kick(leave::KICKED_FOR_IDLE), LossReason::InactivityTimeout);
        assert_eq!(notice_text(&OnlineNotice::Kicked(LossReason::ChallengeTimeout)), "ID_ONLINE_KICKED_INACTIVITY\n#Reason: 5 second challenge timeout");
        assert_eq!(notice_text(&OnlineNotice::Kicked(LossReason::InactivityTimeout)), "ID_ONLINE_KICKED_INACTIVITY\n#Reason: 60 second inactivity timeout");
    }

    /// A ban closes the connection without a word, so the game hears a timeout; whatever else
    /// the server closes as a lost connection reads the same.
    #[test]
    fn a_ban_reads_as_a_connection_that_timed_out() {
        let timeout = "ID_ONLINE_GAME_LEFT\n#Reason: Connection timed out";
        for end in [Disconnect::TimedOut, Disconnect::Closed(leave::LOST_CONNECTION), Disconnect::Closed(leave::QUIT), Disconnect::Closed(200)] {
            assert_eq!(notice_text(&OnlineNotice::Disconnected(LossReason::of(&end))), timeout, "{end:?}");
        }
        assert_eq!(LossReason::of(&Disconnect::Closed(leave::KICKED_FOR_FLOOD)), LossReason::Flood);
        assert_eq!(LossReason::of(&Disconnect::Closed(leave::KICKED_FOR_CHAT)), LossReason::Chat);
        assert_eq!(LossReason::of(&Disconnect::Closed(leave::KICKED_FOR_HOST_REQUEST)), LossReason::HostRequest);
        assert_eq!(LossReason::of(&Disconnect::Network("socket".into())), LossReason::Network);
    }
}

impl<T, C> SelectedLiveSession<T, C> {
    /// The front end's titles in English, by `StringHash`, for the lists' order.
    fn online_titles(&mut self) -> Result<Arc<BTreeMap<u32, String>>, SelectedLiveError> {
        if let Some(titles) = &self.online.titles {
            return Ok(Arc::clone(titles));
        }
        let mounts = Arc::clone(&self.inner.assets.as_ref().ok_or_else(|| error("assets absent"))?.mounts);
        let histogram = Histogram::parse(&mounts.read_path(&format!("{LANGUAGE}_HISTOGRAM_skate2ng.BIN")).map_err(error)?).map_err(error)?;
        let mut titles = BTreeMap::new();
        for category in ["Global", "FrontEnd"] {
            let bytes = mounts.read_path(&format!("{LANGUAGE}_{category}_skate2ng.BIN")).map_err(error)?;
            let category = LanguageCategory::parse(&bytes).map_err(error)?;
            for (hash, packed) in category.packed_strings() {
                if let Ok(decoded) = histogram.unpack(packed, 16384, false)
                    && decoded.valid
                {
                    titles.entry(hash).or_insert_with(|| String::from_utf16_lossy(&decoded.units));
                }
            }
        }
        let titles = Arc::new(titles);
        self.online.titles = Some(Arc::clone(&titles));
        Ok(titles)
    }

    /// `challengeArray` and each type's locations: the unranked match types with challenges.
    pub(super) fn online_match_lists(&mut self) -> Result<Vec<(u8, Vec<OnlineChallenge>)>, SelectedLiveError> {
        self.online_data()?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        let types = catalog::unranked_match_types(db, &|name| self.online_location_known(name));
        let mut lists = Vec::with_capacity(types.len());
        for net_type in types {
            lists.push((net_type, self.online_challenge_list(net_type)?));
        }
        Ok(lists)
    }

    /// PC port: the linked data's online games of a type (`crate::skate3::OnlineSpot`) by their Map
    /// Pool, titled in English (literal text, `#`): those at Skate 3's districts, those at its
    /// downloadable content's maps, then those in Skate 1's city.
    fn online_linked_lists(net_type: u8) -> [(&'static str, Vec<OnlineChallenge>); 3] {
        let mut lists = [(SKATE3_POOL, Vec::new()), (SKATE3_DLC_POOL, Vec::new()), (SKATE1_POOL, Vec::new())];
        let (skate3, skate1) = (crate::skate3::linked(), crate::skate1::linked());
        let of_skate3 = skate3.iter().flat_map(|data| data.online_spots(net_type));
        let of_skate1 = skate1.iter().flat_map(|data| data.online_spots(net_type));
        for spot in of_skate3.chain(of_skate1) {
            let challenge = OnlineChallenge { key: spot.key, title: format!("#{}", spot.title), image: SKATE3_IMAGE.to_owned(), location: spot.location.clone() };
            let pool = pool_of(spot.stream);
            lists.iter_mut().find(|(name, _)| *name == pool).expect("a linked pool").1.push(challenge);
        }
        lists
    }

    /// Every online challenge of a type this build can play: the game's, then the linked data's.
    pub(super) fn online_challenge_list_all(&mut self, net_type: u8) -> Result<Vec<OnlineChallenge>, SelectedLiveError> {
        let mut list = self.online_challenge_list(net_type)?;
        list.extend(Self::online_linked_lists(net_type).into_iter().flat_map(|(_, challenges)| challenges));
        Ok(list)
    }

    /// The online free skate screen, with the Map Pool row while Skate 3 or Skate 1 data is linked
    /// and has online maps; in its host state, or a
    /// proposing member's, the pool of the game's own location shown.
    pub(super) fn online_freeskate_screen(&mut self, state: ScreenState) -> Result<FreeskateMatch, SelectedLiveError> {
        let locations = self.online_challenge_list(challenge::ONLINE_FREE_SKATE)?;
        let screen = match state {
            ScreenState::Host { private } => FreeskateMatch::host(locations, private),
            ScreenState::Proposing { private } => FreeskateMatch::proposing(locations, private),
            ScreenState::Search => FreeskateMatch::new(locations),
        };
        Ok(screen.with_pools(Self::online_linked_lists(challenge::ONLINE_FREE_SKATE).into(), self.online_game_pool()))
    }

    /// The unranked custom match screen, with the Map Pool row while Skate 3 or Skate 1 data is
    /// linked and has online games of its types, in the state it opens in.
    pub(super) fn online_custom_screen(&mut self, state: ScreenState) -> Result<CustomMatch, SelectedLiveError> {
        let mut lists = self.online_match_lists()?;
        let mut pools = [SKATE3_POOL, SKATE3_DLC_POOL, SKATE1_POOL].map(|name| (name, Vec::new()));
        for &(net_type, _) in &lists {
            for ((_, pool), (_, challenges)) in pools.iter_mut().zip(Self::online_linked_lists(net_type)) {
                if !challenges.is_empty() {
                    pool.push((net_type, challenges));
                }
            }
        }
        // PC port, for now: the game's own 1-Ups stay out until their online play is complete;
        // Skate 3's play Skate 3's own graph.
        lists.retain(|&(net_type, _)| net_type != challenge::ONE_UP);
        let screen = match state {
            ScreenState::Host { private } => CustomMatch::host(lists, private),
            ScreenState::Proposing { private } => CustomMatch::proposing(lists, private),
            ScreenState::Search => CustomMatch::new(lists),
        };
        Ok(screen.with_pools(pools.into(), self.online_game_pool()))
    }

    /// Whether the online game's challenge is one of the linked Skate 3 or Skate 1 data's.
    pub(super) fn online_game_is_linked(&self) -> bool {
        self.online.game.as_ref().is_some_and(|game| crate::skate3::linked_game_type(game.attributes.challenge_key).is_some())
    }

    /// The Map Pool of the online game's challenge.
    fn online_game_pool(&self) -> &'static str {
        let spot = self.online.game.as_ref().and_then(|game| crate::skate3::linked_online_spot(game.attributes.challenge_key));
        spot.map_or(SKATE2_POOL, |spot| pool_of(spot.stream))
    }

    /// Skate 2's online challenges of a type, the free skates after those over a whole map.
    pub(super) fn online_challenge_list(&mut self, net_type: u8) -> Result<Vec<OnlineChallenge>, SelectedLiveError> {
        let mut list = self.online_database_list(net_type)?;
        if net_type == challenge::ONLINE_FREE_SKATE {
            list.splice(0..0, self.online_whole_maps()?.into_iter().map(|map| map.listed));
        }
        Ok(list)
    }

    /// `GetOnlineChallengesByType` of a type, at the world's locations, sorted by English title.
    pub(super) fn online_database_list(&mut self, net_type: u8) -> Result<Vec<OnlineChallenge>, SelectedLiveError> {
        let titles = self.online_titles()?;
        self.online_data()?;
        let (db, _) = self.freeskate.data.as_ref().ok_or_else(|| error("data absent"))?;
        let localize = |label: &str| titles.get(&string_hash(label.as_bytes())).cloned().unwrap_or_else(|| label.to_owned());
        Ok(catalog::online_challenges(db, net_type, &|name| self.online_location_known(name), &localize))
    }

    /// The Online options, each front-end update: the sign-in state its rows read, the screen it
    /// asked for, and any open screen's input. The input the main menu should still see.
    pub(in super::super) fn update_online_menu(&mut self, input: PauseMenuInput, focused: bool) -> Result<PauseMenuInput, SelectedLiveError> {
        let signed_in = self.online.signed_in();
        // In a game the notices open over it (`update_online_popup`).
        let Some(menu) = self.main_menu.as_mut() else {
            self.online.screen = None;
            self.online.browser = None;
            return Ok(input);
        };
        let notices = self.online.take_notices();
        let Some(reel) = menu.skate_reel.as_mut() else {
            self.online.screen = None;
            self.online.browser = None;
            return Ok(input);
        };
        reel.signed_in = signed_in;
        let action = reel.take_online_action();
        for notice in &notices {
            // A game the browser joined but cannot play fails over the list; a lost connection
            // closes the browser for the Online options' notice.
            if matches!(notice, OnlineNotice::NoMatch | OnlineNotice::MatchFailed)
                && let Some(browser) = self.online.browser.as_mut()
            {
                browser.fail(Notice::Failed);
                continue;
            }
            if self.online.browser.take().is_some() {
                reel.ready = false;
            }
            if let Some(screen) = self.online.screen.as_mut() {
                screen.matchmaking_failed();
            }
            if matches!(self.online.screen, Some(MatchScreen::Searching)) {
                self.online.screen = None;
            }
            reel.online_notice(&notice_text(notice));
        }
        if let Some(action) = action {
            self.open_online_screen(action)?;
        }
        if self.online.browser.is_some() {
            self.update_lobby_browser(input, focused);
            return Ok(PauseMenuInput::default());
        }
        if self.online.screen.is_none() {
            return Ok(input);
        }
        if !focused {
            return Ok(PauseMenuInput::default());
        }
        if matches!(self.online.screen, Some(MatchScreen::Searching)) {
            // Popup 38 is not cancellable; the search ends in a game or a notice.
            return Ok(PauseMenuInput::default());
        }
        let Some((action, sounds)) = self.online.screen.as_mut().map(|screen| screen.update(input)) else { return Ok(PauseMenuInput::default()) };
        self.extend_menu_sounds(sounds);
        match action {
            Action::None => {}
            Action::Back => {
                self.online.screen = None;
                // The pop enters MainMenuOnlineOptions again, whose screen takes input once
                // its intro completes.
                if let Some(reel) = self.main_menu.as_mut().and_then(|menu| menu.skate_reel.as_mut()) {
                    reel.ready = false;
                }
            }
            Action::Start(choice) => self.start_match_choice(choice),
        }
        Ok(PauseMenuInput::default())
    }

    pub(super) fn extend_menu_sounds(&mut self, sounds: Vec<&'static str>) {
        if let Some(reel) = self.main_menu.as_mut().and_then(|menu| menu.skate_reel.as_mut()) {
            reel.extend_sounds(sounds);
        }
    }

    /// `GoToCustomFreeSkate`, `GoToUnrankedCustomMatch`, the quick match or the Lobby Browser.
    fn open_online_screen(&mut self, action: OnlineAction) -> Result<(), SelectedLiveError> {
        trace(format_args!("online options: {action:?}"));
        self.online.screen = Some(match action {
            OnlineAction::Freeskate => MatchScreen::Freeskate(self.online_freeskate_screen(ScreenState::Search)?),
            OnlineAction::CustomMatch => MatchScreen::Custom(self.online_custom_screen(ScreenState::Search)?),
            OnlineAction::QuickMatch => {
                if let Some(reel) = self.main_menu.as_mut().and_then(|menu| menu.skate_reel.as_mut()) {
                    reel.matching();
                }
                self.online_quick_match();
                MatchScreen::Searching
            }
            OnlineAction::LobbyBrowser => {
                self.open_lobby_browser();
                return Ok(());
            }
        });
        Ok(())
    }

    /// Join By Code's Enter (PC port addition): the game with the lobby code, under the Online
    /// options' loading popup until the game is joined or a notice says why not.
    pub(in super::super) fn online_join_by_code(&mut self, code: u32) {
        if !self.online.signed_in() || self.online.searching.is_some() || self.online.code_join.is_some() || self.online.game.is_some() {
            return;
        }
        trace(format_args!("join by code {code:06}"));
        if let Some(reel) = self.main_menu.as_mut().and_then(|menu| menu.skate_reel.as_mut()) {
            reel.joining_by_code();
        }
        self.online.send(ClientMessage::JoinByCode { code });
        self.online.code_join = Some(code);
        self.online.screen = Some(MatchScreen::Searching);
    }

    /// `DoQuickMatch` 0x827737d0 under the loading popup: any public unranked game, never a new
    /// one.
    pub(super) fn online_quick_match(&mut self) {
        self.online_play_now(MatchRequest {
            mode: PlayNowMode::Quick,
            ranked: false,
            challenge_type: challenge::SKATE,
            challenge_key: None,
            private: false,
            create: false,
            fallback_key: 0,
        });
    }

    /// `SendUnrankedMatchMessage` 0x826a85a0: Create is a private game at the chosen
    /// challenge, Join a public search of the type at the chosen location (any when none) that
    /// starts a public game there, or at one of the type's, when nothing matches.
    pub(super) fn start_match_choice(&mut self, choice: MatchChoice) {
        let fallback_key = choice.challenge_key.or_else(|| {
            let index = usize::try_from(self.completed_frames).unwrap_or(0) % choice.candidates.len().max(1);
            choice.candidates.get(index).copied()
        });
        let Some(fallback_key) = fallback_key else { return };
        self.online_play_now(MatchRequest {
            mode: choice.mode,
            ranked: false,
            challenge_type: choice.challenge_type,
            challenge_key: choice.challenge_key,
            private: choice.create,
            create: choice.create,
            fallback_key,
        });
    }

    /// The open matchmaking screen's state, for its movie.
    #[must_use]
    pub fn online_match_snapshot(&self) -> Option<Snapshot> {
        self.online.screen.as_ref()?.snapshot()
    }

    /// The matchmaking screen's or the Lobby Browser's intro completed
    /// (`ScreenManager.IntroComplete`): it takes input.
    pub fn online_match_screen_ready(&mut self) {
        if let Some(screen) = self.online.screen.as_mut() {
            screen.set_ready();
        }
        self.lobby_browser_ready();
    }
}

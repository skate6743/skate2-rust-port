//! Challenge proposals (PC port addition, after Skate 3's Online Challenge Map): a member of an
//! online game who is not its host proposes a challenge or a location from the hub's Propose
//! Challenge, the game's members vote on it from the overlay and FE state 67 a freeskate
//! activity's proposal has (`activity`), and the server moves the game once more than half of
//! them accepted (`skate2_net::protocol::challenge_proposal`). The host allows or disables
//! proposals from Host Options (`option::PROPOSALS`).
//!
//! What a member reads follows Skate 3: its `Message_GameProposal` and `Message_GameChangeBusy`
//! handlers (TU3 0x826ea0b8 and 0x826e8878) and its Challenge Map's Propose (0x82643960), in its
//! English where Skate 2's strings have no such line.

use super::activity::ChallengeVote;
use super::online_menu::notice_text;
use super::{OnlineNotice, SelectedLiveError, SelectedLiveSession, trace};
use crate::challenge::hud::CentralMessage;
use crate::online::event_log::EventText;
use crate::ui::FeSoundRequest;
use crate::ui::online_match::MatchChoice;
use skate2_net::protocol::challenge_proposal::{self, refusal};
use skate2_net::protocol::{ClientMessage, option, request};
use std::time::Instant;

/// The event log's lines for the host's word: Skate 3's `ID_ONLINE_EVENT_HOST_ALLOWS_PROPOSALS`,
/// without the Online Challenge Map it names, and `ID_ONLINE_EVENT_HOST_DISABLES_PROPOSALS`.
const PROPOSALS_ENABLED: &str = "Host has enabled proposals. Challenges may now be proposed.";
const PROPOSALS_DISABLED: &str = "Host has disabled proposals. Challenges may no longer be proposed.";
/// The event log's lines for a proposal's end: Skate 3's `ID_EVENTLOG_PROPOSAL_PASSED`,
/// `ID_EVENTLOG_PROPOSAL_FAILURE_1` and `_2`, and `ID_EVENTLOG_PROPOSAL_OVERRIDDEN`.
const PROPOSAL_PASSED: &str = "Proposal Passed!";
const PROPOSAL_FAILURE: [&str; 2] = ["The proposal has been declined.", "A new proposal can now be made."];
const PROPOSAL_OVERRIDDEN: &str = "The host has cancelled the active proposal.";
/// The central messages, as literal text with the member's name: Skate 3's
/// `ID_ONLINE_EVENT_CHALLENGE_PROPOSED` to the members a challenge is proposed to and its
/// `ID_ONLINE_OVERLAY_CHALLENGE_PROPOSED` to its proposer (as `Activity Proposed!` tells an
/// activity's), `ID_ONLINE_EVENT_PROPOSAL_ACCEPTED`, and the same of a member who declined.
pub(super) const PROPOSED_BY: &str = "#{0:s} proposed a Challenge.";
pub(super) const PROPOSED: &str = "#Challenge Proposed!";
const ACCEPTED: &str = "#{0:s} has accepted the proposal.";
const DECLINED: &str = "#{0:s} has declined the proposal.";

/// The notice for a proposal that goes nowhere, by the server's reason (`refusal`): Skate 3's
/// `ID_ONLINE_CANNOT_PROPOSE_BUSY` (popup 177), `ID_ONLINE_SESSION_MOVING` (178),
/// `ID_ONLINE_CANNOT_PROPOSE` (0xb0, its `^` a line break) and `ID_ONLINE_ALREADY_IN_CHALLENGE`
/// (0x67), then the reasons Skate 3's server has none of. A game whose challenge is on shows
/// that by itself, and says nothing.
const fn refusal_text(reason: u8) -> Option<&'static str> {
    Some(match reason {
        refusal::BUSY => "#There is already an existing proposal. Please try again later.",
        refusal::MOVING => "#Session is moving. Please try again later.",
        refusal::DISABLED => "#You cannot propose challenges.^The Host has disabled challenge proposals.",
        refusal::ALREADY_THERE => "#You are already in this challenge.",
        refusal::TOO_FEW_VOTERS => "#Too few players in this session can accept that challenge.",
        refusal::TOO_SOON => "#You proposed a challenge a moment ago. Please try again later.",
        refusal::IN_CHALLENGE => return None,
        _ => "#That challenge cannot be proposed.",
    })
}

/// The game's challenge proposals as this console knows them. The proposal open, if any, is the
/// activities' (`activity::Activities`), which share its overlay.
#[derive(Default)]
pub(super) struct ChallengeProposals {
    /// Whether the game's host allows proposals, as the server last said
    /// (`option::PROPOSALS`); none in a game whose server takes none, where nothing of them
    /// shows.
    pub(super) allowed: Option<bool>,
    /// Why a proposal went nowhere: the notice over the game or the hub until its OK
    /// (`update_online_proposal_notice`).
    pub(super) notice: Option<String>,
    /// When the server last took a proposal of this console's: it takes the next
    /// `challenge_proposal::SPACING` later.
    proposed_at: Option<Instant>,
}

impl<T, C> SelectedLiveSession<T, C> {
    /// `ChallengeOption(option::PROPOSALS)`: whether the game's host allows proposals. A server
    /// that takes proposals says so to each member as it joins, and this console answers that
    /// its game takes them too (`READY`), once a game: only then does the server tell it of one.
    /// The host's later word goes to the log of a console in the game's world.
    pub(super) fn online_proposals_allowed(&mut self, allowed: bool) {
        let Some(game) = self.online.game.as_ref() else { return };
        let entered = game.entered;
        match self.online.proposals.allowed.replace(allowed) {
            None => {
                trace(format_args!("the server takes challenge proposals: {}", if allowed { "allowed" } else { "disabled" }));
                self.online.send(ClientMessage::ChallengeProposal { kind: challenge_proposal::READY, id: 0, challenge_type: 0, challenge_key: 0 });
            }
            Some(was) if was != allowed => {
                trace(format_args!("challenge proposals {}", if allowed { "allowed" } else { "disabled" }));
                if entered {
                    let line = if allowed { PROPOSALS_ENABLED } else { PROPOSALS_DISABLED };
                    self.online.event_log.add(EventText::literal(line.to_owned()));
                }
            }
            Some(_) => {}
        }
    }

    /// Host Options' Allow or Disable Challenge Proposals (Skate 3's Host Options have the
    /// same, `GameRequest` 0xc).
    pub(super) fn online_set_proposals(&mut self, allowed: bool) {
        self.online_game_request(request::SET_CHALLENGE_OPTION, u64::from(option::PROPOSALS) | u64::from(allowed) << 8);
    }

    /// `ServerMessage::ChallengeProposal`: a challenge is proposed to this console
    /// (`BROADCAST`, `value` the milliseconds left to vote), a voter accepted or declined it,
    /// it ended unpassed (`TIMEOUT`) or by the host's word (`OVERRIDDEN`), or the server took no
    /// proposal from this console (`REFUSED`, `value` the reason). One that passes ends with the
    /// game's change (`online_challenge_proposal_passed`).
    pub(super) fn online_challenge_proposal(&mut self, kind: u8, id: u32, challenge_type: u8, challenge_key: u64, user_id: u64, value: u32) -> Result<(), SelectedLiveError> {
        trace(format_args!("challenge proposal {kind}: {id} of {challenge_key:016x} (type {challenge_type}) by {user_id:016x}, {value}"));
        let Some(game) = self.online.game.as_ref() else { return Ok(()) };
        let (entered, name) = (game.entered, game.name(user_id));
        let open = self.online_challenge_vote().is_some_and(|vote| vote.id == id);
        match kind {
            challenge_proposal::BROADCAST => {
                // This console may accept a challenge its data lists for the type, as it may
                // join a game at one (`online_challenge_known`).
                let challenge = self.online_challenge_list_all(challenge_type).ok().and_then(|list| list.into_iter().find(|challenge| challenge.key == challenge_key));
                let vote = ChallengeVote { id, challenge_type, challenge_key, known: challenge.is_some() };
                if self.online.user_id == Some(user_id) {
                    self.online.proposals.proposed_at = Some(Instant::now());
                }
                self.online_open_challenge_proposal(vote, challenge, user_id, value)?;
            }
            challenge_proposal::ACCEPT | challenge_proposal::DECLINE if open && entered => {
                let hal_id = if kind == challenge_proposal::ACCEPT { ACCEPTED } else { DECLINED };
                self.online.hub.central_messages.push(CentralMessage { hal_id: hal_id.to_owned(), colour: 0, args: [name, String::new(), String::new(), String::new()], audio_hook: 0 });
            }
            challenge_proposal::TIMEOUT | challenge_proposal::OVERRIDDEN if open => {
                self.online_end_challenge_proposal();
                if entered && kind == challenge_proposal::TIMEOUT {
                    for line in PROPOSAL_FAILURE {
                        self.online.event_log.add(EventText::literal(line.to_owned()));
                    }
                } else if entered {
                    self.online.event_log.add(EventText::literal(PROPOSAL_OVERRIDDEN.to_owned()));
                }
            }
            challenge_proposal::REFUSED => self.online_cannot_propose(u8::try_from(value).unwrap_or(refusal::INVALID)),
            _ => {}
        }
        Ok(())
    }

    /// `GameChange` while a challenge is proposed: its proposal passed (the server changes the
    /// game as by its host's change), and the log says so in place of the host's changed
    /// settings, as Skate 3's does (TU3 0x826e8878). Whether one passed.
    pub(super) fn online_challenge_proposal_passed(&mut self) -> bool {
        if !self.online_end_challenge_proposal() {
            return false;
        }
        trace(format_args!("the proposed challenge passed"));
        self.online.event_log.add(EventText::literal(PROPOSAL_PASSED.to_owned()));
        true
    }

    /// A of the screens Propose Challenge opened (FE states 69 and 68 in their host state): the
    /// challenge chosen is proposed to the game's members and the online front end exits, as
    /// Skate 3's Challenge Map pops once it proposes (TU3 0x82643a48). What the server would
    /// refuse is said here first, the screen staying for another choice: the session's own
    /// reasons (`Lobby::proposal_refusal`), the challenge the game is at (Skate 3's popup 0x67)
    /// and a proposal too soon after this console's last. A member who became the host, or whose
    /// game's challenge started, proposes nothing from them.
    pub(super) fn online_propose_challenge(&mut self, choice: &MatchChoice) -> Result<(), SelectedLiveError> {
        let Some(challenge_key) = choice.challenge_key else { return Ok(()) };
        let (Some(lobby), Some(game)) = (self.online_hub_lobby(), self.online.game.as_ref()) else { return self.close_online_hub() };
        if !lobby.proposals_offered() {
            return self.close_online_hub();
        }
        let here = (game.attributes.challenge_type, game.attributes.challenge_key) == (choice.challenge_type, challenge_key);
        let soon = self.online.proposals.proposed_at.is_some_and(|at| at.elapsed() < challenge_proposal::SPACING);
        let refused = lobby.proposal_refusal().or(here.then_some(refusal::ALREADY_THERE)).or(soon.then_some(refusal::TOO_SOON));
        if let Some(reason) = refused {
            self.online_cannot_propose(reason);
            return Ok(());
        }
        trace(format_args!("proposing the challenge {challenge_key:016x} (type {})", choice.challenge_type));
        self.online.send(ClientMessage::ChallengeProposal { kind: challenge_proposal::PROPOSE, id: 0, challenge_type: choice.challenge_type, challenge_key });
        self.close_online_hub()
    }

    /// FE state 67's A or B on a proposed challenge: this console's vote, which names the
    /// proposal's number.
    pub(super) fn online_send_challenge_vote(&mut self, accept: bool, vote: ChallengeVote) {
        trace(format_args!("{} the proposed challenge {:016x} ({})", if accept { "accepting" } else { "declining" }, vote.challenge_key, vote.id));
        let kind = if accept { challenge_proposal::ACCEPT } else { challenge_proposal::DECLINE };
        self.online.send(ClientMessage::ChallengeProposal { kind, id: vote.id, challenge_type: vote.challenge_type, challenge_key: vote.challenge_key });
    }

    /// Why nothing is proposed, as a notice over the game or the hub: from the hub's own look at
    /// the session (`Action::CannotPropose`), from the propose screens' A, or from the server
    /// (`REFUSED`).
    pub(super) fn online_cannot_propose(&mut self, reason: u8) {
        trace(format_args!("no challenge is proposed: reason {reason}"));
        if let Some(text) = refusal_text(reason) {
            self.online_proposal_notice(text.to_owned());
        }
    }

    /// D-pad up on the overlay of a proposed challenge this console's data lacks: it cannot
    /// accept it, and reads why, as Skate 3's accept does (TU3 0x82634be8, popup 0x64,
    /// `ID_DLC_REQUIRED`).
    pub(super) fn online_challenge_lacked(&mut self) {
        self.online_proposal_notice(notice_text(&OnlineNotice::DlcRequired));
    }

    /// `FrontEndManager::OpenPopup` of a notice about a challenge proposal.
    fn online_proposal_notice(&mut self, text: String) {
        self.online.hub.play(FeSoundRequest::Play("FE_SOUND_CORE_POPUP"));
        self.online.proposals.notice = Some(text);
    }
}

#[cfg(test)]
mod tests {
    use super::{refusal, refusal_text};

    #[test]
    fn every_refusal_but_a_challenge_in_play_reads_as_a_notice() {
        for reason in [refusal::BUSY, refusal::MOVING, refusal::DISABLED, refusal::ALREADY_THERE, refusal::TOO_FEW_VOTERS, refusal::TOO_SOON, refusal::INVALID, 200] {
            let text = refusal_text(reason).expect("a notice");
            assert!(text.starts_with('#') && text.len() > 2, "{reason}: literal text");
            assert!(!text.contains('\n'), "{reason}: one literal, its line break a ^");
        }
        assert_eq!(refusal_text(refusal::IN_CHALLENGE), None);
        assert_eq!(refusal_text(refusal::DISABLED).map(|text| text.matches('^').count()), Some(1));
    }
}

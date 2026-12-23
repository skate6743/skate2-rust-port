# Challenge proposals

PC port addition. Skate 2 lets only the game host peer move an online game to another challenge
or location (Host Options). Skate 3 added proposals: any player picks a challenge on its Online
Challenge Map and proposes it, the other players vote, and the game moves when the vote passes.
The port has the same for its own lobbies, on the dedicated server, with the freeskate
activities' overlay and sign-up screen as its screens. Skate 3 Community Edition clients share
the lobbies and the same messages.

What follows Skate 3 comes from its title update 3 executable (`sk83_tu3.xex`, addresses are its
virtual addresses) and from its front end's strings and movies. What Skate 3 does not have is
marked as an addition.

## What a player does

- **Propose Challenge** is on the online hub of a player who is not the host, where the host has
  Host Options. It is there in an unranked game on a server that takes proposals, while the
  game's challenge is not on. A player who waits in the pre-game lobby while the challenge plays
  has no such row.
- It opens a menu with **Match Setup** and **Freeskate Setup**: the two screens Host Options
  changes the game from, in their host state, with the Map Pool row. Their A button reads
  **Propose**.
- A sends the proposal and closes the hub. The proposer reads "Challenge Proposed!".
- Every other voter reads "<name> proposed a Challenge." and the hub closes. The overlay shows
  "Challenge Proposed!", the proposer's name and the seconds left, with one of the activities'
  icons (`hud_fa_list`). The event log is hidden while the overlay is up, as for an activity.
- Up on the D-pad opens the sign-up screen (FE state 67): the challenge's title over its
  location's image, its type, the type's description, "Proposed by:" and "Expires in:". A
  accepts, B declines. Either vote stands: the overlay then waits for the others without the
  D-pad.
- A player whose game lacks the challenge gets the missing content notice (`ID_DLC_REQUIRED`)
  on the D-pad instead of the screen, and cannot accept.
- Each vote reads "<name> has accepted the proposal." or "<name> has declined the proposal." to
  every voter.
- The event log tells how it ended:

| End | Lines |
| --- | --- |
| Passed | "Proposal Passed!", then the location line of any change of challenge |
| Not passed | "The proposal has been declined." and "A new proposal can now be made." |
| Ended by the host | "The host has cancelled the active proposal." |

- **Host Options** has **Disable Challenge Proposals** or **Allow Challenge Proposals**, the row
  reading what selecting it does. Every player's log reads "Host has enabled proposals.
  Challenges may now be proposed." or "Host has disabled proposals. Challenges may no longer be
  proposed." The host changes it in any phase of the game. Proposals are allowed in a new game.

A proposal that goes nowhere says why in a notice (title EA Nation, OK), over the hub or the
game. The game checks what it can itself before it sends anything; the server checks all of it
again.

| Reason | Notice | Skate 3 |
| --- | --- | --- |
| Another proposal is open, a challenge's or an activity's | "There is already an existing proposal. Please try again later." | popup 177, `ID_ONLINE_CANNOT_PROPOSE_BUSY` |
| The game is changing its challenge | "Session is moving. Please try again later." | popup 178, `ID_ONLINE_SESSION_MOVING` |
| The host disabled proposals | "You cannot propose challenges." / "The Host has disabled challenge proposals." | popup 0xB0, `ID_ONLINE_CANNOT_PROPOSE` |
| The game is at that challenge | "You are already in this challenge." | popup 0x67, `ID_ONLINE_ALREADY_IN_CHALLENGE` |
| No more than half of the voters could accept it | "Too few players in this session can accept that challenge." | addition |
| The player's last proposal is under 20 seconds old | "You proposed a challenge a moment ago. Please try again later." | addition |
| Not a proposal the game makes | "That challenge cannot be proposed." | addition |
| The game's challenge is loading or on | no notice: the challenge shows it | |

## Rules

The server holds the proposal, as it holds an activity's.

- One proposal is open in a game at a time, a challenge's or an activity's. No activity is
  proposed while a challenge's proposal is open, and the other way round.
- A proposal is taken only in lobby skate: not while the game's challenge loads, plays or shows
  its results, and not while a freeskate activity runs.
- None is taken while a change of challenge counts down, while the host has proposals disabled,
  or in a ranked game.
- The proposer's skater has to be in the game's world, and its own game has to have the
  challenge. A proposal of the challenge the game is at is refused.
- The voters are the game's members when the proposal is made. A player who joins later is no
  voter and hears nothing of it. A voter who leaves no longer counts.
- The proposer accepts by proposing. The proposal passes once more than half of the voters have
  accepted: both players of two, two of three, three of four, three of five, four of six.
- A voter votes once, and the vote names the proposal by its number, so a late vote for a
  proposal that has ended is no vote on the next one.
- A voter whose game lacks the challenge cannot accept. A voter on a game that takes no
  proposals cannot vote at all. A proposal that no more than half of the voters could accept is
  refused when it is made.
- Voting lasts 15 seconds, as on Skate 3's game server (its `proposaltimeout`, 15 seconds unless
  configured). A vote after that is ignored.
- It ends unpassed when its time runs out, when its proposer leaves the game, or as soon as too
  few of the voters yet to vote could accept it for it to pass.
- The host ends it by changing the game itself, by starting the game's challenge, or by
  disabling proposals.
- A proposal that passes becomes the change the host's own would be: `GameChange`, its
  countdown, then the new attributes and a lobby reset. A member whose game lacks the challenge
  leaves the game then, as for a host's change.
- A member's next proposal is taken 20 seconds after its last one that was proposed to the
  game. A refused proposal does not count.

Skate 3's client has no decline: a player there who does not accept lets the time run out.
Declining, the notice reasons marked as additions, the 20 seconds and the early end are
additions.

## Messages

All of it rides the existing protocol version: a game and a server learn of each other's support
in band, so older games keep working on a server that has proposals, and a game that has them
works on an older server.

| Message | Direction | Contents |
| --- | --- | --- |
| `ChallengeOption { option: PROPOSALS (4), value }` | server to game | Whether the host allows proposals, 0 or 1. Sent to each member as it joins, after `GameJoined`, and to every member when the host changes it. An older game ignores the option. |
| `GameRequest { SET_CHALLENGE_OPTION, PROPOSALS \| setting << 8 }` | host to server | Allows or disables proposals, in any phase. |
| `ChallengeProposal { kind, id, challenge_type, challenge_key }` (28) | game to server | `PROPOSE`, `ACCEPT`, `DECLINE` or `READY`. |
| `ChallengeProposal { kind, id, challenge_type, challenge_key, user_id, value }` (33) | server to game | `BROADCAST`, `ACCEPT`, `DECLINE`, `TIMEOUT`, `OVERRIDDEN` or `REFUSED`. |

A game that has proposals answers the first `ChallengeOption(PROPOSALS)` of each game it joins
with `READY`. The server sends message 33 only to a connection that has sent a
`ChallengeProposal` message, so a game that cannot decode it never receives it. A game on a
server that never says `ChallengeOption(PROPOSALS)` shows nothing of proposals and never sends
message 28. If a proposal is open when a voter's `READY` arrives, that voter gets its
`BROADCAST` then, with the time left.

| Kind | Value | From | Meaning |
| --- | --- | --- | --- |
| `PROPOSE` | 0 | game | Proposes `challenge_type` and `challenge_key`. `id` is 0. |
| `ACCEPT` | 1 | game, server | A voter accepts proposal `id`. The server tells every voter, with the voter's `user_id`. |
| `BROADCAST` | 2 | server | The proposal, to each voter: its `id`, its proposer in `user_id`, the milliseconds left in `value`. |
| `TIMEOUT` | 3 | server | It ended unpassed. |
| `OVERRIDDEN` | 4 | server | The host ended it. |
| `DECLINE` | 5 | game, server | A voter declines proposal `id`. The server tells every voter. |
| `REFUSED` | 6 | server | To the proposer alone: no proposal was made, `value` saying why. |
| `READY` | 7 | game | The game takes proposals. |

Kinds 0 to 4 are Skate 3's `Message_GameProposal::ProposalType`. A passed proposal has no kind
of its own: its voters hear the last `ACCEPT`, then every member hears `GameChange`.

| Refusal | Value |
| --- | --- |
| `BUSY` | 0 |
| `MOVING` | 1 |
| `DISABLED` | 2 |
| `IN_CHALLENGE` | 3 |
| `ALREADY_THERE` | 4 |
| `TOO_FEW_VOTERS` | 5 |
| `TOO_SOON` | 6 |
| `INVALID` | 7 |

The server checks them in this order: `IN_CHALLENGE`, `DISABLED`, `MOVING`, `BUSY`, `INVALID`,
`ALREADY_THERE`, `TOO_SOON`, `TOO_FEW_VOTERS`. `BUSY` and `MOVING` are Skate 3's
`GameChangeBusy` 0 and 1.

## Cases

| Case | What happens |
| --- | --- |
| A player waits in the pre-game lobby while the challenge plays | No Propose Challenge row. A proposal sent anyway is refused (`IN_CHALLENGE`). |
| Two players propose at once | The first the server reads is proposed. The second is refused (`BUSY`) and reads the notice. |
| A proposal and the host's change cross | The change ends the proposal (`OVERRIDDEN`), then counts down. A proposal that arrives after the change began is refused (`MOVING`). |
| The host starts the challenge during a vote | The vote ends (`OVERRIDDEN`) and the challenge loads. |
| The host disables proposals during a vote | The vote ends (`OVERRIDDEN`), then every member hears the option. |
| A freeskate activity is proposed during a vote | Its proposer hears the activity's `Timeout`. The vote goes on. |
| The proposer leaves or is kicked | The vote ends unpassed. |
| A voter leaves | It no longer counts: the votes needed are counted again from the voters left. |
| The host leaves | The game's next host takes over. The vote goes on. |
| A player joins during a vote | It is no voter and sees nothing of the vote. It hears the change if the vote passes. |
| Every other voter declines | The vote ends at once: it could no longer pass. |
| A voter's game lacks the challenge | The D-pad gives the notice. The server ignores an accept from that game. |
| Half of the voters or more run a game without proposals | The proposal is refused (`TOO_FEW_VOTERS`). With fewer, the others vote and those games hear only the change. |
| A vote arrives after the time ran out, or for an earlier proposal | Ignored. |
| A voter is in the hub when a proposal arrives | The hub closes, as for an activity's proposal. The proposer's own hub closed when it proposed. |
| A proposing player becomes the host | Its propose screen closes to the hub, which now has Host Options. |
| The end of a vote never reaches a game | The overlay goes when the vote's time is up, and the game drops the proposal 5 seconds later. |
| A game is on a server without proposals | No Propose Challenge row and no Host Options row. |

## In the code

| Piece | Files |
| --- | --- |
| Messages, kinds, refusals, the two durations | `crates/skate2-net/src/protocol.rs` (`challenge_proposal`, `option::PROPOSALS`) |
| Server rules | `crates/skate2-net/src/server.rs` (`propose_challenge`, `vote_on_challenge`, `advance_challenge_proposal`, `end_challenge_proposal`), tests in `tests.rs` |
| Game: proposing, votes, notices, log lines | `crates/skate2-core/src/session/online/challenge_proposal.rs` |
| Game: the overlay and sign-up shared with activities | `crates/skate2-core/src/session/online/activity.rs`, `crates/skate2-core/src/online/activities.rs` |
| Game: hub rows and the propose screens | `crates/skate2-core/src/ui/{online_hub,online_match}.rs`, `crates/skate2-core/src/session/online/{online_hub,online_menu}.rs` |
| Movies | `apps/skate2-pc/src/marker_ui/{activity_overlay,activity_signup,online_match}_movie.rs` |

## Skate 3 references

| What | Where |
| --- | --- |
| `Message_GameProposal` at the client: accepted, proposed, failed, overridden | 0x826ea0b8 |
| The overlay's title for a challenge, `ID_ONLINE_OVERLAY_CHALLENGE_PROPOSED` | 0x8266a008 |
| The proposal's end: overlay reset, sign-up popped | 0x826ea258 |
| Host's allow setting, `GameChange` and `GameChangeBusy` at the client | 0x826e8878 |
| Challenge Map: Propose, same challenge, proposals disabled | 0x82643960, 0x82643a48 |
| Accept without the content, `ID_DLC_REQUIRED` | 0x82634be8 |
| Host Options' Allow and Disable Challenge Proposals | 0x8261de88 |
| Game server: propose, votes, time out | 0x82dcb190, 0x82dd07a8, 0x82dc57a0, 0x82dc58a8, 0x82dcddf8 |

Skate 3's overlay movie has no icon; Skate 2's has, and shows a plain square without one, so a
challenge's proposal takes an activity's. Skate 3's sign-up reads Accept and Decline in its online
state. Skate 3 does not close a player's menus when a proposal arrives; the port closes the hub
as Skate 2 does for an activity's proposal, so that the overlay shows.

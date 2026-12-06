# End Challenge for every challenge type — December 5, 2026

A PC port addition, by request. It is no part of the original game.

## What changed

The host's **End Challenge** (the online hub's first item and the Start menu's first row) was
offered only while a Spot Battle without a last round (Infinite Rounds) played. It is now offered
to the host in every challenge type (Spot Battle with or without Infinite Rounds, 1-Up,
S.K.A.T.E., and the rest) from the challenge's load until every participant has completed it,
while the host has not already ended it (`OnlineGame::end_offered`).

## What it does

- **A Spot Battle** (either kind) ends as before: `GameRequest(END_CHALLENGE)`, `ChallengeEnded`
  to every member, then the participants' facts carry the end to one tick and the battle ends as
  its last round's end does ("challenge complete", the reel, the leaderboard, the results).
- **Any other type**, and any challenge still loading, goes back to lobby skate at once: the
  server sends `ChallengeEnded` (every member's log reads `The host has ended the challenge.`)
  then `GameReset(LOBBY_SKATE)`, as the end of a challenge does, and the game is in lobby skate.
- The server takes one end per challenge; a request after every participant completed it is
  ignored.

## Code

`crates/skate2-net/src/server.rs` (`request::END_CHALLENGE`),
`crates/skate2-core/src/session/selected_session_online.rs` (`OnlineGame::end_offered`).

## Verified

Unit tests `the_host_ends_any_other_challenge_back_to_lobby_skate` and
`the_host_ends_an_infinite_spot_battle_once` (the server). Not yet seen in a game. Needs the
server at protocol 18.

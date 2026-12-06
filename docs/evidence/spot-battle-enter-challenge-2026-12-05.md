# Spot Battle: Enter Challenge — December 5, 2026

A PC port addition, by request. It is no part of the original game.

## What it is

A member who left a Spot Battle in play (Leave Challenge, or taken out of it) waits in its
pre-game lobby. While the battle still plays, that member's Start menu lists **Enter Challenge**
as its first row (above the host's End Challenge, then Save Replay, Edit Skater, Game Settings,
Quit Game). A enters the battle again: the log reads `You will enter the challenge at its next
turn.`, the row goes, and the member plays from the battle's next turn, as a member who joins the
game during the battle does (`docs/evidence/spot-battle-joining-2026-11-22.md`): the
participants hear that a member waits (`ChallengeJoining`), the next turn's start sends the
battle's state (`Carry`), and the server loads the battle again with the member in it.

Before, a member who left waited for the battle's end; the server kept such a member out of the
battle's later loads for joiners (`Game::left_challenge`), which it still does until the member
asks to enter.

## When it is offered

The row shows while all of these hold (`OnlineGame::enter_offered`,
`online_enter_challenge_offered`):

- the game's challenge is a Spot Battle (the only type that takes players in during it);
- the local player left it and has not yet asked to enter;
- the local skater is in the game's world, and the local player is not in a round;
- the battle is loading or in play, its host has not ended it, and not every participant has
  completed it.

The server takes the request (`ClientMessage::EnterChallenge`, protocol 18) under its own
check of the same (`Server::enter_challenge`): a Spot Battle loading (not one about to be ended
again as it loads) or in play, not ended by its host and not completed by every participant, from
a member who left it and is no participant. Any other request is ignored.

## Edge cases

- **The battle ends as the member enters.** A request the server takes after the end (the host's
  End Challenge, or the last participant's completion) is ignored; the member waits as before and
  the lobby reset returns it to lobby skate. A request taken before the end announces the member,
  but the battle's turns no longer start once its last turn ends, so no state is carried and the
  battle ends as it would have; the lobby reset clears the wait.
- **The host ends the battle while it loads again for the member.** It is ended again as it
  starts, as for any joiner (`Game::end_again`).
- **Asking twice.** The row goes after the first A; the server takes a second request as from a
  member who no longer left (it is no longer in `left_challenge`), so it is ignored.
- **Leaving again.** Leave Challenge in the loaded battle leaves it as before, and the row comes
  back.
- **A participant's request** (one that never left) is ignored.

## Code

`crates/skate2-net/src/server.rs` (`enter_challenge`), `protocol.rs`
(`ClientMessage::EnterChallenge`), `transport.rs` (protocol 18),
`crates/skate2-core/src/session/selected_session_online.rs` (`online_enter_challenge`,
`OnlineGame::enter_offered`), `session/online/online_hub.rs`, `ui/pause_menu.rs`
(`PauseMenuOption::EnterChallenge`, `ONLINE_FREESKATE_ENTER_OPTIONS`).

## Verified

Unit tests `a_member_who_left_the_battle_enters_it_again_at_its_next_restart` (the server), and
`enter_challenge_tops_the_pre_game_lobby_s_hub_while_the_game_offers_it` (the menu). Not yet seen
in a game. Needs the server at protocol 18.

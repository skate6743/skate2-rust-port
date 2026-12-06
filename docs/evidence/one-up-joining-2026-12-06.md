# Joining a 1-Up in progress — December 6, 2026

PC port addition. A player who joins an online game while its 1-Up plays joins the 1-Up at its
next run, at the round the others are on, with as many letters as the alive player who has the
most. Spot Battles already take joiners this way (`spot-battle-enter-challenge-2026-12-05.md`);
the 1-Up uses the same restart-with-state path.

## Which 1-Ups

Skate 3's 1-Ups, which run Skate 3's own challenge graph (a linked Skate 3 data folder). Skate 2's
own 1-Ups are not offered online. A team 1-Up (`TeamsEnabled`) gives no state, so no one joins it
during play.

## Flow

1. The server marks the joiner waiting (`ServerMessage::ChallengeJoining` to the participants),
   as for a Spot Battle (`Game::takes_joiners`: Spot Battle or 1-Up, no activity, not lobby skate).
2. Each participant's console parks the 1-Up where the next run is set up: `setup_run`'s
   `stateenter` (graph key `skate3/1up/setup_run` remapped, `7FC4355EB9765223`). The first to get
   there sends its state (`ClientMessage::Carry`). A console whose 1-Up is over or between rounds
   (`ChallengeOver`, `RoundOver`) sends none and keeps waiting.
3. The server restarts the challenge for the participants and the joiners: `ChallengeCarry(data)`
   to every member, then `GameReset(LoadChallenge)`.
4. Each console reads the state by user id (`decode_one_up_carry`) and loads the 1-Up again.
   `nis_overview`'s `stateenter` (`F84603C39214FCEC`) goes straight to `setup_challenge`, so the
   intro does not play again. The loading screen closes at the first `setup_run` fade, as in any
   1-Up.
5. At the first `setup_round` (`C00A2C1293F4FB42`) the round is set up as the script sets it up,
   with `ChangeState` held back, and then the state is restored over it
   (`pc_one_up_restore`, `challenge/script_fixes.rs`):
   - each carried player's letters, elimination, best score and attempted flag;
   - each joiner: the most letters among the alive players still in the game, not eliminated,
     best score 0;
   - the round start and wait locations, kept within the rotations;
   - the players still alive, and the round's order from the next runner, with the round's leader
     and the score to beat;
   - `RoundRestarted` as it was (the native leader-disconnect restart keeps it set).
   The state then goes to `setup_run`, or to `end_round` when fewer than two players are left.

## The round's order

The order is carried from the next runner (`PlayersInRound` rotated from `RoundOrderIndex`). The
round's leader is always last in that order: the round ends when it comes back to the leader. A
joiner is put just before the leader, so the joiner runs in this round, against the leader's
score. With no leader yet, the joiner goes at the end.

If the leader has left, or fewer than two players of the round are still in the game, the round
starts again from the first carried runner over every alive player, with no leader.

## Leaving and coming back

A participant who leaves the game during the 1-Up and joins again does not join it again: the
server notes their user id and address (`Game::left_challenge`, `Game::left_addresses`) and they
wait in the pre-game lobby until the 1-Up ends. Another player from the same address waits too.

## Data

`ONE_UP_CARRY_VERSION` 2 (`session/online/online_challenge.rs`): version byte; start and wait
indices (varints); restarted flag; per player: user id (u64), letters (u8), eliminated (u8), best
score (signed varint), attempted (u8); the alive players' and the round's user ids; leader flag,
user id and score. A user id not in the game is skipped; a duplicate makes the state unreadable,
and the 1-Up then loads from its start.

## Limits

- Every console needs the same build (protocol 19).
- Highlights from before the restart are not kept.

## Tests

- `crates/skate2-net/src/tests.rs`: `a_one_up_in_play_takes_a_joiner_in_from_a_participant_s_state`,
  `a_one_up_participant_who_leaves_and_comes_back_waits_for_its_end`.
- `session/online/online_challenge.rs`: the codec's round trip, the joiner's place before the
  leader, and unreadable bytes.
- `challenge/script_fixes.rs`: the restore's letters, eliminated players, a leader who left, and
  the end with one player left.

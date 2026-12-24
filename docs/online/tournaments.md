# Tournaments (PC port addition)

Not in the original game. A game's host turns its lobby into a tournament's: a double elimination bracket of one-against-one
matches among up to 32 of its members, played one at a time while everyone else watches or skates. Members can commentate: they
hold no place in the bracket and nobody sees their skater. The rules are in `tournament.rs`, the running of one in
`server/tournament.rs`.

Only clients that ask for it take part. Skate 3 Community Edition does; a Skate 2 game does not, so nothing changes for it: it is
never listed or let into a tournament's game, never sent one of its messages, and its own games hold 8 as before.

## Asking for it

Bit 1 of the extension's features (`ce_items::FEATURE_TOURNAMENT`, [`ce-items.md`](ce-items.md)). The grant tells the client that
the server has tournaments. It does not depend on the item cache.

## Messages

Reliable channel. `setting` = `challenge type u8` (1-Up, Spot Battle, Best Trick or Jam), `challenge key u64` (0: none yet), `best of
u8` (1, 3, 5 or 7), `round lock u8` (a 1-Up's: every round of it starts at this round, 0 each at its own; 0 for the other types).

Client to server, tag `0xB0`, then the command. Only the host sends one: a guest's drops it, as any request only the host makes. A
host has 30 at once and 5 a second; the server does none past that.

| Command | Fields | |
| --- | --- | --- |
| 0 Open | | the game becomes a tournament's lobby |
| 1 SetRole | `user id u64`, `role u8` | 0 player, 1 commentator, 2 watcher |
| 2 Swap | `seat u8`, `seat u8` | trades two seats of the first round, empty ones too |
| 3 Shuffle | | draws the first round at random |
| 4 Round | `round u8` (0xff all), `setting` | what a round plays |
| 5 Match | `match u8`, `bool`, `setting` if true | what one match plays instead; false: its round's again |
| 6 Start | | starts, goes on after a hold, or cuts a break short |
| 7 Hold | | no further match starts |
| 8 Award | `match u8`, `seat u8` | the current match goes to this seat's player |
| 9 Replay | | the match under way, or the last one decided, again from the start |
| 10 Reset | | back to the setup, results gone |

Server to client:

| Tag | Fields | |
| --- | --- | --- |
| `0xB0` | the whole tournament, below | to every member at each change, and to one who joins |
| `0xB1` | `reason u8`, `user id u64`, `challenge key u64` | to the host: not done (`tournament::refusal`) |

The state: `phase u8` (setup, running, done), `stage u8` (idle, break, waiting for players, playing), `held bool`, `milliseconds left
u32` of the stage, `current match u8`, `champion u8`; `varint` people (`id u8`, `user id u64` or 0 for an entrant who has left, `role
u8`, `name`); the first round's seats (`bytes`, an id each); 14 settings, one a round; `varint` matches (`round u8`, two seats, two
`games won u8`, `winner's seat u8`, `forfeit bool`, `bool` and its own `setting`). `0xff` is none and, in a match's seat, `0xfe` a
player yet to be decided.

## The bracket

The first round has the next power of two seats; a player beside an empty seat goes through unplayed. Rounds 0..4 are the
winners', 5..12 the losers' (two for each of the winners' after the first), 13 the grand final, with a second match when the
losers' champion wins the first. Matches are in the order they are played. The first round follows the order of joining until the
host arranges it; then who joins takes a free seat.

## A match

1. A break: 5 s before the first match and between a match's games, 20 s between matches. The stage is `break`
   with no time left while the last game's results still show.
2. The game moves to the match's place, with everyone in it (`GameChange`).
3. It waits for both players to be in the world there, and up to 30 s for the commentators. A player who is not there after 120 s
   forfeits, as does one whose game fails to load the challenge twice. An entrant who comes back is known by its name with its
   address or a hardware ID, and has its place again.
4. The challenge loads with the two as its participants (`GameReset`). Everyone else is in lobby skate and watches, as during any
   challenge.
5. The better rank wins the game, or the higher score; a draw is played again, and three in a row hold the tournament for the host
   to decide. Leaving the challenge loses that game.

While it is a tournament, the game's own Start Challenge, End Challenge, challenge options (but for Custom Physics) and proposals do
nothing; its place changes only by the host's request before it starts. A 1-Up's round lock comes with its
match's setting: as the match starts the members are told it (`ChallengeOption`) where it is not the one before. Matchmaking never puts anyone in it.

## Who sees whom

A tournament's game holds 40. A client shows at most seven other skaters, so once it has more than 8 members a watcher is sent the
frames of the match's two players and of the up to five others whose slots are in its own block of six. A commentator's frames go
to no one.

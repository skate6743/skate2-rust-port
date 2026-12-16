# Lobby codes and Join By Code — December 6, 2026

PC port addition. Every online game has a six-digit lobby code. Its host copies the code from
the online hub, and anyone who has it joins the game from the Online options, private or not.

## Server

- A game gets its code when it is made (`ServerCore::new_lobby_code`): 100000 to 999999
  (`protocol::lobby_code`), random, and no other game has it. It keeps the code until it ends.
- The host hears it in `ServerMessage::LobbyCode { code }` (tag 32): the player who makes the game
  after `GameJoined`, and each member the game is handed to after `HostChanged` (Make Host, or the
  host leaving). Other members never hear it.
- `ClientMessage::JoinByCode { code }` (tag 27, reliable) joins the game with that code
  (`ServerCore::join_by_code`). A private game takes the player too (`join(.., by_code: true)`);
  matchmaking and the Lobby Browser still never offer one.
- What the player hears when the code does not take them in (`PlayNowResult`):

  | Result | When |
  |---|---|
  | `NO_MATCH` (1) | No game has the code; or the game would not take the player (its host kicked a player from the address, or a matchmaking shadowban) |
  | `FULL` (4) | The game has no free slot |
  | `REFUSED` (5) | Another game version, a ranked game, or a challenge the player's build does not have |
  | `TOO_MANY_TRIES` (6) | The address tried too many codes of late |
  | `BUSY` (7) | The game plays a freeskate activity; it takes players again when the activity ends |

- An address may try 5 codes in a row, then one every 5 seconds (`JOIN_CODE_RATE`). The server
  keeps count for at most 4096 addresses and starts the count again past that.
- The protocol version is 19.

## Game

- Online options: **Join By Code** is the last row, enabled while signed in
  (`ui/skate_reel.rs`). The Online options' board is one row pitch (39.25 units) shorter than its
  shape, for seven rows (`marker_ui/skate_reel_movie.rs`).
- Selecting it opens a prompt like the nickname prompt (`Prompt::lobby_code`,
  `ui/profile_name.rs`): it types digits only, at most six. Enter with fewer than six digits says
  so; a code starting with 0 is no lobby code. Esc closes it.
- Enter sends `JoinByCode` and shows the Online options' loading popup ("Joining the lobby...")
  until the game is joined or a notice says why not (`OnlineNotice::CodeJoinFailed`).
- Online hub: the host's menu ends with **Copy Code** (`ui/online_hub.rs`, `Target::LobbyCode`).
  A puts the code's six digits on the system's clipboard (`Action::CopyCode`;
  `apps/skate2-pc/src/clipboard.rs`, the `arboard` crate), and the item then reads **Copied to
  Clipboard** until the hub closes or the game's code changes. A copy that fails leaves it as it
  was. A ranked game has no Copy Code.
- The clipboard: Windows' own. On Linux the game hands the text to each paste, so it stays on the
  clipboard while the game runs (a clipboard manager keeps it after); Wayland's goes through the
  compositor's data control protocol where it has one, otherwise through X11 (XWayland).

## Tests

- `crates/skate2-net/src/tests.rs`: `a_lobby_code_takes_a_friend_into_a_private_game` (the host
  alone hears the code, a search does not find the private game, a wrong code finds none, the
  right code joins, the new host after Make Host and after a leave hears the code),
  `lobby_code_tries_are_few`.
- `crates/skate2-net/src/protocol.rs`: both new messages round-trip.
- `ui/profile_name.rs`: `the_lobby_code_prompt_takes_six_digits_alone`.
- `ui/online_hub.rs`: `the_host_s_copy_code_is_last_and_copies_the_lobby_code`.

# Online — the port's implementation

What the port ships for online play as of 2026-10-17: a dedicated server, the client's
sign-in and matchmaking through the original Online screens, lobbies of up to eight skaters
who see and hear each other, the in-game online hub, and challenges (S.K.A.T.E. verified end
to end) with the original HUD, results board and next-challenge loop, and the Lobby Browser (a
port addition). The rules layer and every screen follow the original ([README.md](README.md));
the netcode and the Lobby Browser are the port's own.

## Running it

- **Players** keep `online-config.json` in the save root: `nickname` (asked the first time
  Online opens, or when the file's is not one the prompt could make; 1 to 16 letters, digits,
  spaces, `-`, `_` or `'`, at least one a letter or digit) and `server` (`host:port`, or a host
  name at the server's default port; empty or
  absent for the build's default, which the game writes back as empty). Main
  menu > Online signs in; the Online options then offer Edit Nickname (the port's addition: the
  nickname prompt again, and a new nickname signs in again under it), Freeskate, Unranked (Quick
  Match or Custom Match), the offline Skate.Reel/Create-a-Spot rows, the Lobby Browser and Join
  By Code (the port's additions, [below](#the-lobby-browser) and [below](#join-by-code)). The
  native Ranked Match, Ranked Leaderboards and skate.profile Online rows are left out, and the
  board behind the rows is drawn one row shorter.
- **The default server** is compiled in: build the release with
  `SKATE2_DEFAULT_SERVER=<host:port>` (e.g. the VPS's address), or put that `host:port` in
  `release-server.txt` (ignored by git) for `build-release.bat` and `build-release.sh` to read,
  and every player whose file names no server connects there; without it the build's default is
  `127.0.0.1:32082`
  (`DEFAULT_SERVER` in `crates/skate2-core/src/ui/online_config.rs`). An `online-config.json`
  shipped beside the game with a `server` works too, but pins that address in players' files.
- **Dedicated server**: `skate2-pc --server <ip:port>` (Windows or Linux) and `skate2-server`
  (Linux, the server alone, for a host with no display) run no game, only the server: sign-in,
  matchmaking and every lobby's relays, for any number of lobbies. It logs its build id, joins
  and leaves, and a traffic line every 60 seconds. Self-hosters point `server` in their
  `online-config.json` at it. Only players on the same executable connect
  ([Builds and encryption](#builds-and-encryption)).
- **Diagnostics**: `SKATE2_TRACE_ONLINE=1` traces the client; `SKATE2_DIAGNOSTIC_ONLINE=join:<type>`
  or `create:<type>` (each with an optional `:<challenge name>`) signs in from the main menu and
  matchmakes a custom match of a network challenge type, and `list` prints every type's online
  challenges with their names, locations and titles; `SKATE2_DIAGNOSTIC_ONLINE_START=<ticks>` has the host start the challenge after
  that many lobby ticks; `SKATE2_DIAGNOSTIC_ONLINE_MAKE_HOST=<ticks>` has the host hand the game
  to the first other player in its list after that many lobby ticks with every other skater
  showing, and `SKATE2_DIAGNOSTIC_ONLINE_HUB_MAKE_HOST=<updates>` does it through the hub: Back,
  then a press every second and a half to the Player List, its first player's menu and Make
  Host, whose confirmation stays up four seconds before Yes, and
  `SKATE2_DIAGNOSTIC_ONLINE_HUB_SPECTATE=<updates>` walks a host's or a guest's hub the same way to
  the first player's Spectate; `SKATE2_DIAGNOSTIC_TURN_TRICK=<push>:<flick>[:<step>]` plays each of the
  local skater's turns; `SKATE2_DIAGNOSTIC_ONLINE_FRAME_DUMP=<path>` writes every tick's frame,
  its pose included, for `crates/skate2-net/examples/frame_stats.rs` (`<dump> [ack delay]
  [run length]`); `SKATE2_DIAGNOSTIC_NET=<delay ms>:<jitter ms>:<loss %>` delays, reorders and
  drops the client's datagrams both ways, as a long link does. With the trace on, each remote
  skater reports every ten seconds how many ticks showed it at or past its newest sample, its
  playout delay, its sender's pace and how many of its frames came with the teleport bit, and the
  round how many ticks it stalled waiting for facts.

## Where the code is

| Piece | Files |
| --- | --- |
| Wire protocol, transport, client, server | `crates/skate2-net/src/{protocol,transport,client,server}.rs` |
| Encryption, the build's secret | `crates/skate2-net/src/crypto.rs`, `apps/skate2-pc/build.rs` |
| Replay-frame codec | `crates/skate2-net/src/frames.rs` (+ `examples/frame_stats.rs`, `frame_lab.rs`) |
| Challenge facts codec | `crates/skate2-core/src/online/facts.rs` |
| Challenge catalog, event log, audio record | `crates/skate2-core/src/online/{catalog,event_log,audio_record}.rs` |
| Session: sign-in, games, frames, remote skaters | `crates/skate2-core/src/session/selected_session_online.rs`, `online/remote_skater.rs` |
| Session: challenge rounds, results | `crates/skate2-core/src/session/online/online_challenge.rs` |
| Session: Online options screens, Lobby Browser, in-game hub, lobby board | `crates/skate2-core/src/session/online/{online_menu,lobby_browser,online_hub,lobby_hud}.rs` |
| Session: freeskate activities, challenge proposals, spectating | `crates/skate2-core/src/session/online/{activity,challenge_proposal,spectate}.rs`, `crates/skate2-core/src/online/activities.rs` |
| Session: free skates over a whole map | `crates/skate2-core/src/session/online/whole_maps.rs` |
| Server statistics | `crates/skate2-net/src/stats.rs`, `crates/skate2-net/data/challenge_names.json` |
| Moderation: ban lists, panel, server logs, hardware IDs | `crates/skate2-net/src/{moderation,panel,panel/pages,records,hardware}.rs`, `crates/skate2-net/data/panel.{css,js}` |
| Front-end controllers | `crates/skate2-core/src/ui/{skate_reel,online_match,lobby_browser,online_hub}.rs` |
| Movies | `apps/skate2-pc/src/marker_ui/{online_eventlog,online_match,lobby_browser,online_hub,online_results,spectator,activity_overlay,activity_signup}_movie.rs`, `results_list.rs` (`OnlineList`) |

## The server

The server plays EA's "RB" role ([sessions-and-transport.md](sessions-and-transport.md)): no
console hosts. It signs players in by nickname and game version, matchmakes, and owns every
game's state:

- **Matchmaking** (`PlayNow`): a quick match joins any public unranked game; a custom or free
  skate Join searches public games of the type at the chosen location, or at any location when
  none is chosen (the original's `ChallengeKeyPreference` fits only the chosen key), the fuller
  and then the older first, and finding none creates a public one there; Create makes a private
  game. A search must be of the version its player signed in with, a free skate is searched only
  as one and a challenge only as one, a free skate or private game is never ranked, a game with
  no one in it is never offered, and no game is made without a location. Nor is a game at a
  challenge the player's build lacks: once signed in the game sends the server every online
  challenge its data has (`Content`, protocol 14, a PC port addition, as the original's search
  fits the console's own challenges), and quick and custom matches pass the others over. Eight players at most
  (`protocol::MAX_PLAYERS`, the original's unranked `MaxPlayerFilter`; its ranked games took 6,
  or 4 for 1-Up and S.K.A.T.E.). A private game takes no one new, one made private after players
  joined included: matchmaking never offers it, and joining refuses a private game that has
  members. A matchmaking-shadowbanned player (**Bans**, below) is offered no game, and no one is
  offered a game such a player is in.
- **Lobby list** (`ListLobbies`, answered with `Lobbies`): the public unranked games with
  members whose game version is the asker's, at the challenge a location change is taking them
  to and one the asker's build has (`Content`), with no matchmaking-shadowbanned member (and none
  to a matchmaking-shadowbanned asker), those with room first, then the fuller, then the older, at most 64
  (`protocol::MAX_LOBBIES`): each game's id, challenge type and key, players, most players,
  phase and its members' nicknames in slot order (protocol 19). `JoinLobby` joins a game the list would still show and that has room, as matchmaking
  does (`GameJoined`); otherwise `PlayNowResult` says `FULL` or `NO_MATCH` (ended, private,
  another version's, or hidden from the asker).
- **Lobby codes** (PC port addition, protocol 19): every game gets a six-digit code when it is
  made (100000 to 999999, no two games alike), which its host alone hears (`LobbyCode`, after
  `GameJoined` and after each `HostChanged` that makes a member the host). `JoinByCode` joins
  the game with that code, a private one too, as matchmaking does; otherwise `PlayNowResult`
  says `NO_MATCH` (no such game, or one hidden from the asker as the list hides it), `FULL`,
  `REFUSED` (another version's, ranked, or a challenge the asker's build lacks), `BUSY` (a
  freeskate activity plays) or `TOO_MANY_TRIES` (5 codes in a row from an address, then one
  every 5 seconds). See `docs/evidence/lobby-codes-2026-12-06.md`.
- **Sign-in**: a connection's first message must be its `Hello`, on the reliable channel, with a
  nickname the game's prompt makes (`protocol::valid_nickname`: 1 to 16 letters, digits, spaces,
  `-`, `_` or `'`, at least one a letter or digit, no space at either end) and that holds no word
  of the server's list (below); the game sends nothing else until it is welcomed (it pings and
  acknowledges frames only once signed in). Any other message before it, another nickname, or no
  hello within 10 seconds of the handshake drops the connection (`leave::KICKED_BEFORE_SIGN_IN`,
  `KICKED_FOR_NICKNAME`), and so does any message, reliable or not, that does not decode. The game
  shows "Nickname not permitted." for `KICKED_FOR_NICKNAME`, and its nickname prompt takes only
  those characters. From protocol 20 the `Hello` also carries the machine's hardware IDs (below),
  which the server requires; it meets a sign-in without valid ones, or from a hardware-banned
  machine, with silence (below), so its game's EA Nation sign-in fails as against a server that is
  down, with no word of a ban or of the check.
- **Word list** (`crates/skate2-net/src/words.rs`): `badwords.txt`, private to the server's host
  (git ignores it, no release zip carries it and an update never replaces it), beside the
  server's executable or, when only that one exists, in its working directory. One word or
  phrase a line, `#` lines skipped; the server reads it again whenever it changes and logs at
  start how many words it holds. A text and the entries are compared as `words::normalize` reads
  them: lowercase; `1`, `!`, `|` and `l` read as `i`, `4` and `@` as `a`, `3` as `e`, `0` as `o`,
  `5` and `$` as `s`, `7` as `t`, `8` as `b`, `6` and `9` as `g`; everything else but letters
  dropped, spaces too; each run of one letter cut to one. A text holding an entry anywhere is
  caught; an entry that reads as fewer than two letters is ignored. Without the file nothing is
  filtered.
- **Hardware IDs** (PC port addition, protocol 20, `crates/skate2-net/src/hardware.rs`): the game
  reads its machine's IDs once, on the connection's own thread, and signs in with at most 16 of
  them. On Windows: `MachineGuid` (`HKLM\SOFTWARE\Microsoft\Cryptography`), and from the SMBIOS
  table Windows keeps in the registry (`HKLM\SYSTEM\CurrentControlSet\Services\mssmbios\Data`,
  `SMBiosData`, readable without administrator rights) the system UUID, the system serial number
  and the first baseboard's serial number. On Linux: `/etc/machine-id` (else
  `/var/lib/dbus/machine-id`), `product_uuid`, `product_serial` and `board_serial` in
  `/sys/class/dmi/id` where the player may read them (most systems keep them for root), and each
  fixed ATA or NVMe disk's `/dev/disk/by-id` name (its model and serial number; partitions,
  removable disks and virtual machines' disks left out). On macOS: `IOPlatformUUID` and
  `IOPlatformSerialNumber`, as `/usr/sbin/ioreg` prints them. Values that firmware and virtual
  machines give many machines alike are passed over: serial numbers such as "To be filled by
  O.E.M.", "Default string", "System Serial Number", "0123456789" or one character repeated, or
  with fewer than 4 letters and digits or 3 different ones; UUIDs of one byte repeated, the
  counting pattern `03000200-0400-0500-0006-000700080009` (every byte below 16) or fewer than 4
  different bytes; machine ids of fewer than 16 hexadecimal digits or one digit repeated. Not
  read: MAC addresses, the processor and graphics card, volume serial numbers and removable
  drives. Each ID leaves the machine only as HMAC-SHA-256 under the key `skate2-pc hardware id
  v1`, over its kind (a byte: 1 machine id, 2 system UUID, 3 system serial, 4 baseboard serial, 5
  disk) and its value (NULs dropped, white space trimmed and each run one space, letters in
  uppercase; a UUID in its text form, the first three fields little-endian from SMBIOS 2.6, as
  Linux's `product_uuid` reads), and it travels inside the session's encryption. The server
  stores and compares only these digests; the panel shows how many a player sent, never them.
  A sign-in needs at least one, each of a kind above, none twice and each a digest's bytes
  (`hardware::flaw`: at least 16 of the 32 different); without that the connection is forgotten
  as a banned machine's is, and the console says why. The server cannot tell a digest a changed
  game made up from a machine's own.
- **Bans** (PC port addition, `crates/skate2-net/src/moderation.rs`): four lists of IP addresses,
  each a JSON object of `"address": {"name": ..., "at": ..., "reason": ...}` pairs: the nickname
  the address was banned under, when (Unix seconds) and why, the last two left out when unknown.
  `"address": "name"`, as older servers wrote it and a hand may, reads as well.
  `chat-shadowbans.json`: a member's chat line from one of its addresses comes back to that member
  as any line does and reaches no one else. `matchmaking-shadowbans.json`: matchmaking and the
  Lobby Browser offer a player from one of its addresses no game (a quick match finds none, a Join
  makes a game of its own, the list is empty and `JoinLobby` gets `NO_MATCH`), and offer no one a
  game such a player is in, so no one joins them, not even another shadowbanned player. A player
  in a game with others when shadowbanned, from the panel or by a hand edit of the file, is taken
  out of it at once: the server closes its connection as a lost one, so the game shows its usual
  disconnected notice and the other members see the player leave (of a game of none but
  shadowbanned players, the first member stays). Nothing names the ban to the player.
  `custom-items-shadowbans.json`: the custom items (textures, meshes and pictures) a Skate 3
  Community Edition player from one of its addresses wears reach no one else
  ([ce-items.md](ce-items.md)); the others see the player in the game's own clothes, at once when
  shadowbanned during a game, and nothing tells the player.
  `ip-bans.json`: the server reads no datagram from one of its addresses and answers none; a ban
  closes the address's connections without a word to them, and their games' other members see
  them lose their connection. The server looks at the four
  files every second and reads one again when it changed, so a hand edit applies without a
  restart; a file that no longer reads as such a list leaves the bans in force, and a deleted one
  lifts its bans. A ban holds an address, not a nickname, so it covers every player behind that
  address (a household's router, a mobile network's shared address).
  `hwid-bans.json` (hardware bans): a JSON object of bans, each under an id of its own (16
  hexadecimal digits from the system's random source), `{"name": ..., "at": ..., "reason": ...,
  "address": ..., "hardware": [<64 hexadecimal digits>, ...]}`, the address being the one its
  machine's game last came from (left out when the server no longer knew it).
  A sign-in carrying any one of a ban's hardware IDs, under any nickname and from any address,
  is forgotten without a word, and the IDs it carried that the ban lacked join it (at most 64 a
  ban), so a ban outlives a new system install or one changed part. The handshake has been
  answered by then (the IDs travel inside its encryption), but nothing after it is: what the
  game still sends finds no connection, and it times out (`Disconnect::TimedOut`) and shows the
  notice of a server that never answered, as an IP-banned player does. A player signed in on the
  machine when it is banned, from the panel or by a hand edit, is closed the same way, and the
  other members of its game see it leave as a lost connection. The file is read again when it
  changes, as the lists above are. Hardware IDs are read by the game itself, so a
  changed game that makes new ones up is held only by an IP ban, and a disk moved to another
  machine takes its ban there.
- **Moderation panel** (PC port addition, `crates/skate2-net/src/panel.rs`, its pages in
  `panel/pages.rs`): with `"moderation_panel_port": <port>` in `server-config.json` and a key in
  `moderation-key.txt` (16 to 256 letters, digits, `-`, `_`, `.` or `~`, on one line), the server
  serves `http://<server>:<port>/moderationpanel` at its own address. Its pages:
  - **Online**: the signed-in players, grouped by the session (the server's game) they are in, with
    its mode, place, members, age and whether it is private, then those in none. Each shows the time
    online, the client (Skate 3 for a Skate 3 Community Edition game, whose connect asks for the
    custom items extension, else Skate 2), its version and the bans in force.
  - **Chat** (`/chat`): today's lines as they come, or a kept day's, of every session or one, private
    ones too, with a word to find. A shadowbanned player's line is marked, as is one nobody else was
    there to read.
  - **Logins** (`/logins`): every sign-in kept, by day, with how it ended (left, lost its connection,
    kicked, banned, refused) and the other names used on that PC.
  - **Bans** (`/bans`): the bans in force with their date and reason, to lift.
  - **Stats** (`/stats`): the different PCs online now, in the last 1, 3, 6 and 12 months and ever,
    then for a chosen time the most played places and modes, the longest playtimes, the busiest
    hours and other totals.
  - **Search** (`/search`) looks through players, chat, logins and bans; **a player's page**
    (`/player`) has the PC's other names, bans, sessions and who was in them, chat and sign-ins.

  A box beside each player, sign-in or line ticks its player, whether still online or gone. Ticked
  players get a chat, matchmaking or custom items shadowban, an IP ban or a HWID ban, with a reason
  to keep with it. A ban of a player who has gone uses the address and hardware IDs the server
  logged, so it reaches back as far as the logs do; a HWID ban also covers the PCs that share a
  hardware ID with it. What an action did shows once, with an Undo for the last one.
  No page shows an IP address or a hardware ID, not even in its source: players go by the numbers
  the logs give their PCs and sign-ins, bans by a reference drawn from the address (or the hardware
  ban's id) with a secret the panel makes at each start. The logs, the ban lists' files and the
  server's console do name the addresses.
  A browser not signed in gets a form that asks for the key, which shows as dots as it is typed;
  the right key leaves a cookie and opens the page, and the browser is not asked again until the
  key changes, Sign out is pressed, or 400 days pass, the longest a browser keeps a cookie. The key
  stands in no address and on no page, so someone watching the screen never sees it: the cookie
  holds a hash drawn from the key, not the key, and a key put in the address opens nothing and is
  taken out of the address bar. An address that sends 10 wrong keys or cookies within 15 minutes is
  turned away for the rest of those 15 minutes, whatever key it sends. Keys are compared by their
  SHA-256 hashes, in time that does not depend on where two keys differ, and are never logged.
  The cookie is read by no script and sent by no other site's form (`HttpOnly`, `SameSite=Lax`,
  the panel's path only), and every action also needs a word only the panel's own pages carry.
  The pages run one script of the panel's own (`data/panel.js`: live chat, the ticked players'
  names, times in the browser's own time zone), let in by a word new to each page, so nothing in a
  name or a chat line can run; they work without it, but for live chat. They load nothing else, and
  are never cached or framed or followed by a referrer. Requests are served on threads of their own
  (8 at once, each with 10 seconds to arrive, 8 KiB of headers and a 64 KiB form at most), which
  ask the server's loop for who is on and for what to do, and read the logs without it. The panel
  speaks plain HTTP, so the key and the cookie cross the network unencrypted. Without the setting
  or a valid key the panel is off, and the server's console says why.
- **Server logs** (PC port addition, `crates/skate2-net/src/records.rs`): while the panel is on, the
  server keeps what it shows in the folder `server-logs`. Its loop only passes on what happened; a
  thread of its own writes it. `<day>.jsonl` holds a UTC day's sign-ins (with address and hardware
  IDs' PC number) and sessions, kept 90 days; `<day>-chat.jsonl` its chat lines, kept 30 days; each
  a JSON object a line, at most 8 MiB a day, the oldest days deleted once their kind passes 32 MiB.
  `players.jsonl` holds the PCs seen (at most 50,000), by hardware ID, with the names used on each,
  and `days.jsonl` each finished day's totals, for the Stats page; those two are kept for good. To
  forget everything, stop the server and delete the folder.
- **Statistics** (PC port addition, `crates/skate2-net/src/stats.rs`): with the panel's port set,
  `GET /serverstats` on it answers anyone, with no key, a JSON object: `players_online`, how many
  connections are signed in (a count, no names), and `public_games`, every public game oldest
  first, each with `challenge_type` and `challenge` by their English names (the challenges' from
  `crates/skate2-net/data/challenge_names.json`, "Unknown" for one the list lacks), `activity`
  (the freeskate activity it plays, else `null`), `in_progress` (its challenge or activity loads,
  runs or shows its results) and `players`, its members' nicknames in join order. It names no
  address, no private game and no game with a matchmaking-shadowbanned member, and is made at
  most once a second.
- **The server's files**: `server-config.json`, `moderation-key.txt`, the ban lists and the folder
  `server-logs` sit together in the folder of `server-config.json` (beside the server's executable or, when only it
  holds one, the working directory). Like `badwords.txt`, git ignores them, no release zip
  carries them and an update never replaces them.
- **Members**: the server keeps each game's host peer (the one with the host menus; PC port
  addition, where the original's host was its first player). The player who made the game is
  its host until it hands the game on (`GameRequest(MakeHost)` with the member's user id, from the
  player menu's Make Host) or leaves. When the host leaves, the host is the first member in join
  order (the Player List's order) whose skater is in the game's world, else the first member.
  `GameJoined` names the host, and `HostChanged` tells every member of a new one, after the old
  host's `PlayerLeave`. A hand to a member that left as it crossed changes nothing; the server
  then tells the asker alone that it is still the host. A member silent for 10 seconds is dropped; one that
  sends neither a replay frame nor `Busy` (a frozen or paused game) is kicked for inactivity,
  after 5 seconds while it plays a challenge and after a minute anywhere else
  ([facts.md](facts.md)).
- **Lobby state machine**: lobby skate → `GameReset(LoadChallenge)` with the seed and the
  participants (the members in the game's world: the server holds their recipe and a replay
  frame; one still joining stays in lobby skate) → every participant's `ChallengeLoaded` → `GameReset(Challenge)` → the round's
  sync points → `Complete` → `AllPlayersComplete` → `Results` → `FinalResults` and
  `GameTimer(DisplayResults)` (the board shows four seconds) → `ExitPostChallenge` → the host's next challenge
  (`ResetAttributes`) → lobby skate. Barriers time out so a dropped player cannot hang the rest.
  A challenge every participant left goes straight back to lobby skate, with no board. The board
  holds the participants still in the challenge, each line at its place among them in the
  round's order; one who left has no line.
  A console loads its round every frame, as `ChallengeLoadState` does, with or without a pause menu,
  the online hub, Options or the map open, its terrain stream pass included: a linked Skate 3
  game's hull is not held from the lobby, so it streams in during the load, and the server's
  barrier waits for every console. Only a travel to the lobby's location comes first. The load pauses the
  simulation (`kPAUSE_STATE_ONLINE`) and puts the loading screen up (`WaitForStreamer`: the
  front-end background snapped black, no pause menu or online hub opening) at the player's spawn
  point; `ChallengeLoaded` goes once the challenge's assets are in and the area there has stayed
  loaded for 16 updates. `GameReset(Challenge)` then closes every front-end screen as
  `PopAllStates` does (the pause menu, the map, Options and its music player, Skate Profile, the
  online hub), each with its `OnLeave` (Options saves nothing), and unpauses the simulation; the loading
  screen comes down once the area has stayed loaded for 16 more updates. Its `ResetGame` puts
  every player's skater at its spawn point of the challenge's location (`PlayerUI::ResetPlayer`
  0x828ad280) under the loading screen, so an air or a bail from lobby skate does not carry into
  the challenge's presentation (a bail there would draw the online challenge's Hall of Meat
  treatment over the cutscene).
  A sync point (`WaitForStreamer` from `StateOnlineGame::FilterImpl` 0x82771530) streams the
  same way every frame, whatever front-end screen is up. A travel to the game's location (the
  host's change of location, the lobby after a round) first closes every front-end screen as
  `PopAllStates` does: while the game is paused for the travel, Options and Skate Profile end
  each frame before the travel's step, under a fade that covers them (`HandleLobbySkateReset`
  0x82776f90 pops none; its `ResetGame` and `WaitForStreamer` go on under them). A game lost
  (a kick, a lost connection) closes them the same way on its way back to the main menu.
- **Leave Challenge** (PC port addition): `LeaveChallenge` takes a participant out of the
  challenge as a leave of the game would (its barriers, completion and result no longer wait
  for it, and the board leaves it out), but it stays a member: `ChallengeLeave` tells every
  member, and it waits in lobby skate apart from the challenge until the lobby reset. One from a
  member not playing the challenge is ignored, as are its later barriers and facts. In a Spot
  Battle the member can ask to play it again (`EnterChallenge`, protocol 18, below).
- **Out-of-sync removal** (PC port addition, S.K.A.T.E. only): `Stalled` (protocol 15) reports
  that a participant's round has waited four seconds at a challenge tick for another
  participant's facts. Once every other participant, at least two, has reported the same
  participant at the same tick, the server sends `ChallengeLeave` for it and takes it out of the
  challenge as `LeaveChallenge` does. A round sends its report again every second while the wait
  goes on, and a report counts for three seconds after it arrives, so one from a wait that has
  ended joins no later one. Each participant counts once (its last report), as the player its
  connection signed in as. A lone report, reports of different players or ticks, and reports in
  any other challenge type take no one out.
- **Kicks** (PC port addition): a kick closes the game to the kicked player's IP address for as
  long as the game lasts. The lobby browser no longer lists it to that address, matchmaking
  passes over it, and joining it by its id gets `NO_MATCH`, whatever nickname the address comes
  back under.
- **Host requests**: `GameRequest(StartGame)` (two or more players in the world, not in an
  online free skate, not during a location change), privacy, kick; `RequestChange` broadcasts
  `GameChange` and moves the game two seconds later. A player who joins in those two seconds
  joins at the new location (`GameJoined` carries the change's challenge), and matchmaking
  matches the game on where it is going. These, `MakeHost` and `ResetAttributes` come only from the game host peer: a member that sends one
  while another member is the host is not running the game (the game sends them only while the
  server's messages so far make it the host, and stops the moment it asks to hand the game on;
  the host changes only by its own hand or when it leaves), so its connection is dropped
  (`leave::KICKED_FOR_HOST_REQUEST`). One that arrives after its sender left the game is ignored.
- **Challenge options** (PC port addition, protocol 17): the host sets them in lobby skate
  (`GameRequest(SET_CHALLENGE_OPTION)`, told to every member and to later joiners as
  `ChallengeOption`). A Spot Battle's Infinite Rounds lifts its last round. See
  `docs/evidence/spot-battle-infinite-rounds-2026-11-22.md`. A 1-Up's Round Lock
  (`option::ROUND_LOCK`, the setting a round's number or 0) starts every round at one of the
  1-Up's round starts; it goes when the game's challenge changes. See
  `docs/evidence/one-up-round-lock-2026-11-23.md`. Custom Physics (`option::CUSTOM_PHYSICS`,
  0 or 1) is the game's, set in any phase and kept when the challenge changes: the host lets
  each player skate with its own physics settings (a Skate 3 Community Edition player's
  Realistic Mod). Every member hears its state as it joins, off too, so a client offers it only
  on a server that has it; a Skate 2 game ignores it.
- **End Challenge** (PC port addition; every challenge type since protocol 18): the host ends
  the challenge in play with `GameRequest(END_CHALLENGE)`, from its load until every participant
  has completed it, once per challenge. A Spot Battle in play gets `ChallengeEnded` to every
  member, then the participants' facts carry it to one tick (`FactsNotes::ended`) and the battle
  ends as its last round's end does. Any other type, and a challenge still loading, gets
  `ChallengeEnded` then `GameReset(LOBBY_SKATE)` at once. See
  `docs/evidence/end-challenge-any-type-2026-12-05.md`.
- **Joining a Spot Battle in play** (PC port addition, protocol 17): a member who joins one, or
  whose skater was not in the game's world at its start, plays it from its next turn, where the
  original left such a member in the pre-game lobby until the challenge's end. The participants
  hear that a member waits (`ChallengeJoining`); the first whose battle ends a turn sends the
  battle's state (`Carry`), and the server loads the battle again, a new challenge of the game,
  for its participants and the waiting members, with that state for all (`ChallengeCarry`
  ahead of `GameReset(LoadChallenge)`). A member who left the battle (Leave Challenge, or taken
  out of it) stays out of those loads and waits for its end, unless it asks to play again:
  `EnterChallenge` (protocol 18) from such a member, while the battle loads or plays and has not
  ended, makes it a waiting member as a joiner is. See
  `docs/evidence/spot-battle-joining-2026-11-22.md` and
  `docs/evidence/spot-battle-enter-challenge-2026-12-05.md`.
- **Joining a 1-Up in play** (PC port addition, protocol 19): Skate 3's 1-Ups take joiners the
  same way, at the next run's setup (`setup_run`). The restarted 1-Up skips its intro and goes on
  at the same round with every player's letters; a joiner gets the most letters an alive player
  has and runs before the round's leader. A participant who leaves during it, or another player
  from the same address, waits for its end. A team 1-Up takes no joiner. See
  `docs/evidence/one-up-joining-2026-12-06.md`.
- **Freeskate activities** (the original's game host peer held their proposals): a
  `GameProposal(Propose)` in an online free skate's lobby skate, with no change of location
  counting down, no other proposal open and at least two members in the game's world, the
  proposer one of them, is broadcast to every member (`Broadcast`, with the 15 seconds left to
  accept); any other is answered with `Timeout` to its proposer alone. Each `Accept` is broadcast.
  A member who joins while it is open hears it with the time it has left; a member who leaves no
  longer counts. It ends with `Timeout` when its time runs out unaccepted, its proposer leaves the
  world or fewer than two members remain there. Once every member it was proposed to accepted, it
  loads (`GameReset(LoadChallenge)` naming the activity) for every member in the world, waiting
  up to 5 more seconds for one still on its way in; a member not in by then gets `Missed`. The
  activity then runs as a challenge's round does. While a proposal is open the host cannot change
  the location, and while an activity runs the game is in neither matchmaking nor the Lobby
  Browser's list.
- **Challenge proposals** (PC port addition, after Skate 3's Online Challenge Map): a member
  proposes a challenge or location (`ChallengeProposal(PROPOSE)`), the game's members at that
  moment vote (`ACCEPT`, `DECLINE`) for 15 seconds, and once more than half of them have
  accepted the game changes as by its host's change (`GameChange`). One proposal is open at a
  time, a challenge's or an activity's, in lobby skate only; the host allows or disables them
  (`option::PROPOSALS`, on in a new game) and ends an open one by its own change, by starting
  the challenge or by disabling them (`OVERRIDDEN`). Anything else is refused to its proposer
  with the reason (`REFUSED`). The messages go only to games that said they take them
  (`READY`), so the protocol version is unchanged. See
  [challenge-proposals.md](challenge-proposals.md).
- **Relays**: each player's replay frames (re-encoded for each receiver against the frames that
  receiver acknowledged), challenge facts, recipes (appearance). From a challenge's load until the
  game is back in lobby skate, its participants receive nothing of the members in lobby skate (who
  joined during it, were not in the world at its start, did not load it, or left it), as the
  original showed them nothing of lobby skate; those members receive the participants' frames and
  watch them as ghosts (PC port addition). Facts go only to participants, and `GameJoined` names
  the participants to one who joins during the challenge. An acknowledgement counts only for a frame the server still
  holds of the slot's member: one a receiver sent for the slot's member before (a player who
  left, acknowledged before the receiver heard so) would otherwise stand, its ticks far past the
  new member's, and every run to that receiver would go coded whole.
- **One thread**: the server (`server::run`) handles every connection and game on one thread,
  with no pool to run short. Each pass reads at most 64 datagrams (`MAX_BATCH`) before sending
  what they made, so a stream of arrivals cannot hold every reply back, and it sleeps a
  millisecond only when nothing arrived. Its console prints from a thread of its own, so a
  console that stops taking lines (a selection held in a Windows console, a closed terminal)
  neither stalls nor ends it; a datagram the socket cannot hand over whole is dropped and counted
  in the status line ("unreadable"). Connection and game ids pass over those still in use when
  their counters wrap. `crates/skate2-net/examples/server_load.rs` runs simulated players through
  it (`[players] [seconds] [game size] [one-way delay ms] [ticks a run]`): 20 players in games of
  7 over a 30 ms link take 9 to 12% of one core, its longest pass under 2 ms; 80 take 41 to 57%.
  Every frame reached every other member of its own game and no one else.

## The Lobby Browser

The port's addition at the bottom of the Online options, enabled while signed in. It is drawn
on `unranked_custom_match`'s timeline (its intro, outro, fades, panel, glare, title and button
help), the panel without its header band, location preview and help band, its content
stretched under the title strip for the list
([evidence](../evidence/lobby-browser-2026-10-17.md#what-the-screen-reuses)):

- **The list**: the browser asks for it on opening, on X and after a failed join's notice, at
  most once a second, and again after 5 seconds without an answer. "Searching for Game
  Session..." (`mMatch`, the screen's matchmaking card) shows until it comes. Games at a
  challenge this build's data lacks are left out; an empty list reads "No online games right
  now."
- **Cards**: three in view, filling the list evenly and scrolled with the selection (up and
  down wrap), with `basic_slider` beside them when the list is longer. Each is a `mcShading`
  panel, its fades at half their height so that its text and image sit on solid black: the
  challenge's title over its location's small image (the image the custom match screen shows)
  on the left; the challenge type over the game's phase and players on the right: "Pre-Game"
  in a challenge game's lobby skate, "In Game" past it, then "(players/8)"; a free skate, which
  is no challenge, shows only its players. The selected card has the menu picker's indicator
  and selected-item colours.
- **A** joins the selected game under "Matching up with skaters...". `FULL` opens "The Server
  is Full" / "Couldn't connect: the server is full!", `NO_MATCH` "The game session you are
  attempting to join no longer exists.", and another failure or no answer within 10 seconds
  "Unable to join game session. Please try again."; OK closes the notice and asks for the list
  again.
- **Y** opens "Players" over the list: the selected game's players' nicknames, one a line in slot
  order, on sk8popup with OK, as Max Out Save's result shows; A or B closes it. While the list
  has a game, the button help reads B Back, A Join, Y Details and X Refresh.
- **B** returns to the Online options on the Lobby Browser row. A lost connection closes the
  browser and the Online options show its notice.

## Join By Code

The port's last Online options row, enabled while signed in: a popup like the nickname prompt
that types only digits, six at most. Enter sends the code (`JoinByCode`) under "Joining the
lobby..." until the game is joined or a notice says why not; Enter with fewer than six digits, or
a code starting with 0, says so in the popup; Esc closes it. The host's online hub menu ends with
the game's code (`Code: 123456`), which does nothing when pressed; a ranked game shows none. See
`docs/evidence/lobby-codes-2026-12-06.md`.

## Builds and encryption

In place of ProtoTunnel's RC4, which in Skate 2 covered only each packet's preamble window
([sessions-and-transport.md](sessions-and-transport.md) §8), the port seals every packet after
the handshake (protocol 10; protocol 9 sent the replay frames in runs, 10 added the lobby list
and eight-player games):

- **A build talks only to builds of its release.** The build scripts (`apps/build_secret.rs`, for
  `skate2-pc` and `skate2-server`) give the executable a 32-byte secret. A release build reads
  the release key from `SKATE2_RELEASE_SECRET`: `build-release.bat` (the Windows game) and
  `build-release.sh` (the Linux game and the Linux dedicated server, `skate2-server`) load it
  from `release-secret.txt`, which `tools/new_release_secret.py` writes once and which stays
  private and out of git. The secret is SHA-256 of the key and the workspace version
  (`[workspace.package] version`), so the Windows game, the Linux game and the Linux server of
  one version match, and raising the version for a release turns every older build away. A
  Windows and a Linux player run the same challenge rules: these use arithmetic, which both
  systems compute alike, and of the C library's functions only `pow` (Lua's `^` and
  `math.pow`, rounded to single precision). Without a key a
  build makes a random secret each time it is compiled (any change to the app, the crates or
  the lockfile builds it again; a rebuild with nothing changed keeps it), and only its own
  `skate2-pc --server` takes it. Any other build is refused before it signs in
  (`refuse::BUILD`; an older protocol gets `refuse::VERSION`) and its player sees "Your game
  doesn't match the server's version. Update the game to play online." on the Online screen,
  where the original showed its sign-in failures; the original has no such string (Xbox LIVE
  updated the title). The server prints the build's id (a hash that says nothing of the secret)
  when it starts: the game and server of one release show the same id. A release build updates
  itself from the project's GitHub releases, and this refusal offers the update again on the main
  menu ([../release/auto-update.md](../release/auto-update.md)).
- **Handshake.** `CONNECT` carries a nonce, the client's new X25519 key and an HMAC-SHA256 proof
  keyed by the build's secret; `ACCEPT` answers with the connection id, the server's new key and
  its own proof over both keys. The session keys come from HKDF-SHA256 over the exchange, salted
  with the build's secret: one key each way, new for every connection. A connect without a valid
  proof never makes a connection.
- **Every `DATA` and `DISCONNECT` datagram** (lobby skate, challenges, facts, recipes, every
  message) is ChaCha20-Poly1305: 8 bytes stay readable (magic, version, kind, connection id),
  then a 4-byte counter (the nonce), the encrypted body and a 16-byte tag over all of it. A
  packet capture shows no nickname, message or frame; an altered, forged or replayed datagram (a
  window of 128 counters) is dropped without hurting the connection. Sealing adds 20 bytes a
  datagram, about 1 KB/s each way for a player at a race's 53 datagrams/s.
- **Limits.** The secret is inside the executable. Someone who digs it out of the binary can
  make a client the server accepts, or sit in the middle of a connection as it starts; they
  still cannot read traffic they only captured, since each connection's keys come from its own
  exchange.

## What another player can send

- **Nothing is downloaded.** The original's recipes could name user-generated stamps (custom
  graphics) by a path its consoles fetched from EA's servers, a path anyone could point
  elsewhere. The port has no HTTP code at all: a recipe's stamps are resolved by asset id from
  the game's own files, and every look leaving or entering a console (recipe messages, replay
  files) has its stamp paths emptied and user-generated stamps dropped
  (`replay_editor_archive/characters.rs`). Colours and morphs that are no number read as neutral
  ones; a recipe may name only the game's own asset namespaces and is at most 128 KB, and its
  schema's and parts' names, which are folders of the paths its parts load from, may not lead out
  of the game's folders (`..`).
- **No addresses.** Players only ever talk to the server; no message carries an IP or port, a
  frame's `peerId` words go out zeroed, and player ids, sessions and seeds come from the
  system's random source, so no one can work out another player's id from their own. Only the
  server's console sees addresses (its connection lines).
- **Nothing ends the session.** Another console's facts read any float that is no number as
  zero; replay frames are quantized, so their values are always numbers. A game at a challenge
  this build's data lacks (a downloaded location, another build, or a made-up key from a host or
  a game's creator) is never loaded. The host's change of location to one reads "The Host has
  chosen a downloaded location that you do not have." (`AddLocationChangeMessage` 0x82639e18);
  as the game moves there, or on joining one, the console leaves it for the Online options with
  the original's notice, "You do not currently have the location needed to perform this
  action..." (`SetupGame` 0x82778530: `SER_GAME_DLC_REQUIRED`, which `ShowErrorDialog`
  0x825735d0 opens as `eSk8FEPopup_Online_Error_DLC_Required`). Any other message the game
  cannot follow leaves the game with the disconnect notice rather than ending the session
  (`online_unplayable`).
- **No one speaks for another player.** A participant's facts carry notes of the round: which
  players left it, and that its host ended it. The server lets through only those that are so: a
  player it has itself taken out of the challenge, by the number the challenge's `GameReset` gave
  them, and an end the host asked it for. A game notes either only after the server told it, so
  nothing it notes itself is taken out.
- **Server limits.** Eight connections an IP; replay frames past 90 ticks a second (bursts of 240;
  the game sends 60) are dropped before they are decoded; a pose has at most 256 bones and an
  audio list at most 512 values (Skate 2's skater has 148 bones and its audio record 123 floats);
  facts past 32 KB a second (bursts of 128 KB; the game sends under 1 KB) and
  reliable messages past 240 a second (bursts of 600) drop the connection
  (`leave::KICKED_FOR_FLOOD`); matchmaking requests and lobby joins past 1 a second (bursts of
  4) find nothing; lobby lists past 1 a second (bursts of 5) go unanswered;
  a member's recipe is relayed once a game, and its replay frames only once the server holds it
  (the game sends the recipe with its first runs; the earlier runs only keep the member in the
  game); a privacy request that changes nothing is not sent on; a participant waits at one
  round sync point at a time. The chat's own limits are under Lobby chat below.
- **Nothing piles up on the server.** A connection whose reliable data waits 10 seconds
  unacknowledged is lost like a silent one, so a peer that keeps the connection alive without
  taking it cannot grow its queue; a reliable message is at most a recipe and its header; a game
  closes with its last member and every member's state goes with it; a run of frames that does
  not decode is logged once a member.

## Online areas

As the original's `GameModule::GameLoad` network branch (0x8273be50), every online game's
challenge (a custom match's challenge, or a free-skate lobby's location challenge) has its area,
found by its `challenges.Name`:

- **Preset chunks.** `data\stream\<Name>.xml`'s first tile lists the simulation collections (its
  center and up to 16 neighbors; `tStreamFocus::Update` 0x824e1770). Before every travel into
  the game (joining, a location change, the return to lobby skate) the simulation focus is held
  at the challenge location's position (`Net::GetStreamerPosition` for player -1) with exactly
  those collections, so the travel's wait loads them all; without an XML it is the spatial
  selection there, uncapped. Nothing moves the simulation focus in an online game
  (`CreateSimStreamerController` makes none); presentation keeps following the skater, as
  `Pres_OnlineStreamerController` does (0x8277d310: the root of the skater at `GetLocalIndex`,
  the spectated one while a challenge follows another player).
- **Boundary.** `data\boundary\<Name>.xml`'s polygon (`InvisibleBoundaryManager`,
  `crates/skate2-core/src/challenge/invisible_boundary.rs`). Within 13 m of its edge
  (`kBoundaryMinWarningDistance`) the existing out-of-bounds snow, distortion and sound rise from
  0.1 to 0.5 at 5 m (`kBoundaryMaxWarningDistance`). A skater whose respawn transform is outside
  goes to its suggested breadcrumb (`PlayerUI::Update` 0x828af9f8), and breadcrumbs are kept only
  13 m or more inside (`_TestForCollisionConstraints`' network tail). The original shows no text
  for it; "Return to Challenge Area!" and the like are career and contest objectives.
- **Props.** As in the original's network game (`isNetworkGame` and `sGhostSystemEnabled`,
  `StateOnlineGame::SetupInitalGameInfo` 0x8275db08) the living world spawns nothing: the game's
  first tick resets it with spawning off (`Simulation::IsLWSpawnEnabled` 0x8289e780), so none of
  the world's own movable props (free skate's and Party Play's) are there. The props are the
  challenge hull's: the game loads its challenge's assets with asset flags 7
  (`GameModule::GameLoad` 0x8273cc44), whose DMO data registers with `Dmo::Registration`
  (`RegDMOArena` 0x828a0420, userdata 7), and `Dmo::SimManager::SpawnStatic` (0x825eb0a0) places
  each record inside the boundary as a static body (at most 50, models of 1 to 26 Parts): solid
  and grindable, but nothing knocks, pushes or grabs it. Online "Can You Spell Girl?"
  (`m_4a_01_skate_carroll_koston_ol`) so has only its hull's props, frozen (its required hull is
  the career challenge's own, `m_4a_01_skate_carroll_koston`); Party Play adds the world's props
  and the challenge's DMO setup volume (`..._DMO_ops_vol01`). The port keeps them as static
  living world objects, group 0, drawn unfaded and left out of the DMO audio, scoring, spawn
  tests and resets, which reach no `Dmo::Body`
  (`crates/skate2-core/src/session/online/online_dmos.rs`). The hull is held through every
  round (a round's challenge system loads it too, flags 7) and goes when the game is left.
- **Whole-map free skates** (PC port addition, after Skate 3 Community Edition's: "All of New
  San Van", one a linked Skate 2 downloadable content world, "All of University", "All of
  Downtown" and "All of Industrial" with linked Skate 3 data): the area is the map, so nothing
  holds the focus, which follows the skater, no boundary loads and the game has no hulls or
  objects of its own. The players start at one free skate location of the map (Waterfront, the
  content world's own, University Central, Downtown Central, Industrial Docks), in their slots.
  They lead their Map Pool's locations; Public Freeskate, which looks for the location the
  skater stands in, leaves them out. No data holds them: their key is
  `StringHash64("skate3-native/whole_<world stream>")`, Community Edition's own
  (`catalog::shared_place_key`), so its players and this game's meet in them, and a server needs
  nothing for them (`crates/skate2-core/src/session/online/whole_maps.rs`,
  `skate3::WHOLE_DISTRICTS`).
- **Free skates keyed as Community Edition's**: Skate 3's `freeskate_downtown_west` (Downtown
  NorthWest), whose name San Vanelona's Downtown West has too, and the free skates at Skate 3
  downloadable content maps stand at `StringHash64("skate3-native/<name>")`. Under the name's own
  hash the two Downtown places were one game on two maps.
- **Leaving** the game clears both (`BackToSP` 0x8273da50): career and free skate stream around
  the skater again.
- Not ported: the rest of the original's network-game rules key on `sGameInfo.isNetworkGame`,
  which the port keeps clear (its online games simulate as free skate): `RecipeMan::UnloadEverything`
  and no navmeshes, and the front end's paused frames while the snow shows
  (`FrontEndManager::ReceiveOutOfBoundaryAmountMsg`). The Simulation's rate alone answers it, as
  `StateOnlineGame::SetupInitalGameInfo` (0x8275dba8) and `GameModule::BackToSP` (0x8273dac8)
  set and clear it: no slow motion online. `Simulation::OnRequestSetSimRate` (0x8289e350) keeps
  1/60 s, and the camera's big-air `SlowMotionController` (0x82ca8e20, 0x82ca8f48) posts nothing
  ([evidence](../evidence/online-smoothness-2026-10-19.md)). The rate's online game also picks the
  solver's passes. The original's network-game physics islands (`Simulation` and `Visual`, as
  `sGhostSystemEnabled` makes them at `World::Initialize` 0x827b0f3c) run exactly
  `kMaxOnlineIterations` (25) passes a tick, where single player's `Both` island runs
  `kMaxSinglePlayerIterations` (50) (`Island::Step_UpdatePrePhysics1` 0x827b36e8;
  `HorusPipelineIslandUsingIndirectJacobians` 0x82ae2858 has no early exit). The port's online
  games keep the `Both` island and take the online count; the online islands' collision culling
  and fixed per-player islands are not ported.
- Not ported: the original's online spawns build a new skater. A challenge's start
  (`PlayerUI::ResetPlayer` 0x828ad280) and a contest round's sync point (`cMsgSpawnPlayer` in
  `StateOnlineGame::OnMessage` 0x8276ba24) both send spawn command 3, and `SkaterManager::OnCommand`
  (0x82600920) destroys the local skater and spawns a new one at the spawn point. The port keeps
  its skater and teleports it there (`TeleportPlayerNow`, which zeroes the board's and the
  skeleton's motion), as it does for every spawn of the first player. Its scoring resets there as
  a new skater's starts (`SetResetScoring`, `ScoreModule::Reset`), so neither lobby skate's
  multiplier nor its line carries into the challenge, nor one contest round's into the next.

## The netcode

The original sends only pad input and simulates every skater everywhere
([lockstep.md](lockstep.md)). The port does not: each console simulates only its own skater.

**Skaters (lobby and challenges).** Every tick the client records its skater's replay-recorder
frame (root, board speed, pose, cloth twists, audio record, game camera): the same data the
replay editor plays back, so a remote skater is a puppet that shows exactly what its owner's game
showed, including the skater's sounds. The frames go out in runs (`frames.rs`), each run one
datagram ending in a sample, the tick that carries the pose, twists, audio floats and camera: two
ticks a run (30 a second) while the player plays a challenge round (its turn, or a challenge
everyone plays at once), three (20 a second) otherwise, in lobby skate and in the crowd; a
teleport and the tick after it are samples too. Every tick of a run keeps its root, board speed,
flag words and audio words, so nothing a tick carries waits for a sample. A run is coded against
the frames the receiver acknowledged and its own ticks before: the root, board speed, pose and
camera predicted on from the two frames (or samples) before, a rotation's largest part from the
length its other three leave, the audio record's world positions (centre of mass, deck, wheels)
as offsets from the root; the 32 local header words the puppet never reads stay home. What
remains goes through an adaptive binary range coder (`range.rs`) whose contexts sort each value
by how far its prediction moved it, started afresh for every run so that a lost one never parts
the two sides. Bone rotations are 1/1024 (a tenth of a degree at worst). Measured with
`frame_stats` on a fuzzed skater: with acks 6 ticks late, 9.4 KB/s at 30 runs a second where the
per-tick frames before took 15.2 KB/s on the same recording; on a recording of every tick's pose
with acks 8 ticks late, 6.6 KB/s at 20 runs a second and 9.5 KB/s at 30; a S.K.A.T.E. game the
turn-trick diagnostic played (ordinary skating, not fuzz), acks 8 late, 3.9 KB/s at 20 and 5.6
at 30. Live in a two-player lobby skate: 5.9 KB/s and 21 datagrams a second a player, against
15.6 KB/s and 65 before; over a whole S.K.A.T.E. game on a simulated 50 ms ±20 ms link with 1%
loss, 8.4 KB/s and 27 datagrams a second a player, facts and the transport included.

Frames are unreliable; nothing waits for them. A receiver shows each skater a playout delay
behind its frames' arrivals: the recent spread of arrival times (at most 45 ticks), plus three
ticks, plus the sender's sample interval, so that while a run is lost, even with the next one late,
the moment shown still lies between the samples around it. The moment shown moves on at the
sender's pace, which the delay's own movement over the last three seconds gives: a game that
cannot keep 60 ticks a second sends fewer, and its skater moves at that pace. While the delay
changes, the moment shown runs at most a quarter faster or slower than that pace. It never passes
the newest frame, so a stream that stops resumes where it stopped. A map travel stops a game's
ticks under its fade. When the newest dozen frames all arrive later, or all earlier, than the
older arrivals allow, the two games' ticks have moved apart and the older arrivals are dropped.
Frames that come while the receiver's own ticks are held (`Net::PauseGame`: a travel, a load,
a sync point) are kept but not counted, and the first counted afterwards starts the arrivals
afresh. How far the late arrivals lay behind the median is remembered and decays by eight ticks a
minute, so a link that spikes every few seconds meets each spike with the delay the last one
set rather than with a hold. A moment whose frames were lost blends the frames around it (root slerped and lerped, pose and
camera from their samples), so packet loss and late frames neither stop a skater nor make it
jump. Over a simulated link (70 ms plus up to 30 ms each way between each console and the server,
2% of datagrams lost each way), remote skaters showed past their newest sample on 0.1% of ticks
(2.2% without the interval), at a delay of about ten ticks, before the margin grew to three. A
simulation of the playout over slower senders, stopped streams and bufferbloat is in
[the evidence](../evidence/online-smoothness-2026-10-19.md#2-the-playout).

**Under the front end.** An online game keeps simulating under the pause menu, Options and the
online hub (`Net::ResumeGame`), and those frames draw as gameplay's do, with the presentation
restored between ticks.

**Spectating and scenes.** An online game keeps simulating under a scene (`Net::ResumeGame`),
so its frames are drawn through the camera each tick submits (`CameraPresentation::DoSimSubmit`)
rather than the paused NIS path. While a scene plays (a challenge presentation's NIS) the
submitted camera is the scene's; while a challenge script follows another player
(`Online.SwitchCamera`, `SkaterManager::SetLocalIndex`) it is that player's own game camera: the
camera samples around the tick the puppet shows, blended as a replay's recorded camera is
(`CameraFrame::Lerp`), never across a teleport. A change of view is a hard cut. The samples carry
the camera frame's own field of view; Gameplay Settings' Field of View (a PC port addition) is
each console's own and applies to what that console shows, so the watched player's setting never
reaches the watcher. For the audio the
spectated skater is then the local one, as `SetLocalIndex` makes it for
`AudioPresentation::DoSimSubmit`: its frame's audio record plays as the player's own does in a
replay (stereo spread, its own wheels, the speed layers), the skater microphone follows it and the
audio layers (reverb, ambience, emitters) are read at its hips; the console's own skater sounds
as any other then. The dynamic shadow follows the spectated skater too, and so does the
presentation's stream focus (the root of the frame the puppet shows), so the city loads around
the player watched. Remote skaters' audio ids
are their slots past the SkaterManager's eight Actors, so none shares the local skater's. Scenes
cannot be skipped online, so every console runs them over the same ticks. In an online game a
scene's load does not wait for the stream focus (`UpdateLoadState` skips `IsStreamFocusLoaded`
in its states 2 and 6 while `Net::IsInOnlineGame`), so a scene snapped to the ground (Death
Race's heat starts) asks for the ground at once; a restore position still streams from the
running game's stream focus rather than the paused one.

**The spectated skater's trick HUD.** The original's `PhysOutModule_Hud::Update` (0x827c79b8)
feeds the one `TricksBackEnd` from `SkaterManager::GetLocal()`'s `PhysOut`, so while a script
follows another player the bottom-left trick display (trick name with spins, flips and stance,
multiplier, sequence and line scores, line timer, big-trick and "over" contexts) shows that
player's tricks. `SetLocalIndex` resets nothing of it (its observers are the camera, the
challenge AI and the census). Each replay frame therefore carries the owner's trick HUD record
(`crates/skate2-core/src/online/hud_record.rs`, protocol 12), the state its HUD frame holds:
- The latest trick begun or converted to, as its Vault key, never its name. The receiver builds
  the name from its own trick database, as the original built it, and a key names the same trick
  whatever game data each console has. A key the database does not hold shows no name; key 0 is
  the scoring's own "no valid trick", shown as the original shows one.
- The spins, flips, stance, multiplier, scores, line and context entries.
- A wrapping count of each HUD event (trick, sequence begun and completed, landing, interrupting
  wipeout, wipeout, reactivation, air finished).

The record is coded like the audio words, XORed against the frame before, so a tick without a
trick costs well under a bit. Events travel as counts because frames are not resent: a lost tick
only delays the next record's events; none is lost or shown twice. Where a gap hides whether an
end came before a start, the ends go first. Every record is checked on receipt, and a malformed
one is dropped as a lost one. The ranges are past anything a skater reaches: spins ±64, flips ±16,
multiplier 0..16, finite floats, no more taps than tricks, known context kinds. The sender holds
its own values to them.

Each remote skater's records are taken as its playout passes their ticks, whether or not anyone
follows it, so the HUD changes as the puppet does. Following a skater starts from its state then,
never from a burst of earlier events. Before each gameplay tick the session picks the HUD's
skater: the one `online_spectated` names, which is the same one the camera, shadow, streaming and
audio follow. That tick's local HUD frame then stays back. The followed skater's frames, at least
one a tick, take its place, and the local frame's backend commands, simulation rate and line
maximum carry over to them. When the followed skater goes (it leaves, stops arriving or the round
ends) the local frames come back at once, and the HUD carries on from the frames before, as the
original's one `TricksBackEnd` does. The choice is made per tick: any tick that does not set it
shows the local skater.

**Challenges: the facts lockstep.** A challenge script must reach the same letters, turns,
scores and results on every console. Each console runs the whole challenge script, for every
player, from the per-tick "facts" each player's console reports about its own skater: the
`MissionFrame` the script reads (tricks landed and their scores, bails, the volumes the skater is
in, its transform), only the groups the challenge type reads of another player, coded losslessly
against the player's previous tick ([facts.md](facts.md)). A challenge tick runs once the facts
of that tick have arrived from every player pacing it: in a turn-based challenge the player whose
turn it is (and anyone it is teleporting), otherwise every player; the others stand still at their
last facts and send none. The facts travel with the runs of frames, two or three ticks at a
time, so a console that runs out of another player's facts waits until six ticks of them are in
before it runs on, and then runs one challenge tick a simulation tick while up to twelve are
ready (two past that, four past thirty): the round, and the scenes it plays, keep the
simulation's pace through the link's jitter instead of stopping at every arrival. With
the seed the server's `GameReset` gave, every console runs the same ticks over the same inputs,
at the pace of the players playing them. Turn changes, set tricks, "Trick set!",
letters, "Repeated trick" and the final ranking are therefore consequences of the shared script
run, not packets: nothing else needs acknowledging. What the script does to a skater (teleports,
pins) only that skater's console carries out. A player who leaves is reported to the script as
`cMsgPlayerDisconnected` at the tick the server's leave arrives, and the script ends the round
the original way, with two corrections (`challenge/script_fixes.rs`). S.K.A.T.E.'s
`prepare_follower` skips disconnected followers and, past the end of `FollowerOrder`, started
again at the first one, so a last follower who left before their turn sent the others back to
the same set trick without end; the search now stops at the last follower and the round goes on
to `process_round`. S.K.A.T.E.'s and 1-Up's `check_players` waited, with the pause menu
disabled since `make_hud` and no one pinned, until every player the challenge started with had
a skater; a player who left during the start has none (the leave unspawns it), so the others
skated on with no menu and the round never ended. A disconnected player now counts as there,
and one whose disconnect came before `setup_skate` built `SkatersList` is marked through the
script's own `global` `playerdisconnected` handler first; the rounds then leave them out as
after a later leave. Spot Battle's and Hall of Meat's `wait_for_players` already skips
disconnected players. A Spot Battle's high score works the same way: every console's script scores
each player's lines from that player's facts and keeps the spot's top score, so the "score to
beat" each player sees comes out of the shared run rather than a packet of its own.

**Turn-based rounds** (PC port additions). In S.K.A.T.E. and Spot Battle a wipeout's automatic
respawn begins at most five seconds into the wipeout (the game info's turn bail limit caps
`MAX_AUTO_TIME`), so moves that keep the body going cannot hold the next player's turn. In every
turn-based round each console notes where the challenge teleported each player; while another
player's turn plays, a waiting player whose skater shows more than 4 m (x and z) from that spot,
once it has been within 1.5 m of it or eight seconds have passed, is neither drawn nor heard on
the other consoles, while its own console still shows it. In S.K.A.T.E. whose set trick a player
copied decides whose turn comes next, so a console whose run of the script has parted from the
others' waits on another turn than theirs, and at the handoff the others wait on its facts. A
round with no tick ready that has waited 240 simulation ticks (four seconds) at its next tick for
the same player's facts tells the server (`Stalled`, that player and the tick), and again every 60
ticks while the wait goes on; the count runs in simulation ticks, not wall-clock time. Once every
other participant's round reports the same player at the same tick, the server takes that player
out of the challenge: the other
consoles disconnect it from the challenge after its last facts, as a player who left, and read
"<name> was removed from the challenge (out of sync).", and its own console leaves the round as
Leave Challenge does and reads "You were removed from the challenge (out of sync)." A game of
two players, where each console waits on the other, removes no one.

**Contest rounds.** Best Trick and Jam start each round at a sync point
(`Online.OnlineChallengeRoundSyncPoint`): every console stops its challenge there, at a tick of
its own (each plays its own player's highlight first), pauses (`kPAUSE_STATE_ONLINE`,
`Net::PauseGame`), sends a standing facts frame with the `syncing` note and puts the loading
screen up at its spawn point (`WaitForStreamer`), then sends `SyncPoint{round}` once the area
there has stayed loaded for 16 updates and no challenge hull is loading; the consoles still on
their way run it standing still ([facts.md](facts.md#sync-points)). Once the server has the
sync point from every player, it releases them all, and every console goes on from the same tick
(the round's next run of ticks). Each console then teleports its skater to its own spawn point
of the round's start location (off the board, as the original's `cMsgTeleport` says), and its
next challenge tick delivers `cMsgOnlineSyncComplete`, the same tick everywhere. The loading
screen comes down once the area has stayed loaded for 16 more updates.
Between rounds FE state 8's online display shows the script's round board (Round Results, "Next
Round Starts in" and the script's six-second timer, nothing after the last round) until the
script closes it. As under every front-end state in an online game (`Net::ResumeGame`), the game
keeps simulating under the board, so the facts keep flowing and the script's timer runs; a Death
Race player who has finished waits on it while the others race.

**Voting.** In Spot Battle and Hall of Meat with three or more players, the other players vote on
each turn: X bad, A OK, B good, Y sick (`ChallengeVotingManager::Update`). A press goes to every
console, and the next facts of a player pacing the round carry it (`FactsNotes`,
[facts.md](facts.md)), so every console counts the same votes at the same tick, `StopVoting` averages the connected voters and the scripts agree on the players' choice.

**Lobby chat** (PC port addition; `crates/skate2-core/src/online/chat.rs`). In the game's world,
T opens the cheat code prompt's popup as "Lobby Chat": up to 200 characters, printable ASCII or
one of the accented letters both Skate 2's and Skate 3's fonts draw (`protocol::CHAT_LETTERS`:
ä, ö, ü, ß, é, ñ, ç and the like; not å, which neither game's chat font has), sent as UTF-8.
Enter sends, Esc cancels. Every member's top-left event log shows the line as `[name]: line` in
its own font, broken at spaces into lines of at most 50 characters, and the game's console
window prints it whole, from a thread of its own: a console with text selected holds whoever
writes to it. The server is what keeps it to the lobby:

- A line goes to the game the server itself put the sender in (`game_of` of the connection),
  never one the message names, so no player can reach another game's chat.
- The server enables a member's chat (`ChatEnabled`) only once it holds the member's recipe and
  a replay frame, the moment the others can see its skater; the game opens the prompt only after
  that. Earlier lines are dropped.
- A line the prompt cannot make (empty, over 200 characters, an edge space, any other
  character) drops the connection (`leave::KICKED_FOR_CHAT`); past 5 lines in 10 seconds a
  member's lines are dropped, and so is a line holding a word of the server's list, an accented letter read as the plain one (the
  sender stays connected and sees nothing). The server relays a line to every member, the sender too,
  and logs it; the name shown is the server's, never the sender's.
- Settings' Online Settings page (PC port addition, in the front end and in game) has Show Lobby
  Chat, saved as `show_lobby_chat` in `online-config.json` and on by default. Off, T opens no
  prompt and members' lines stay out of the event log and the console window; the change applies
  as the row turns.
- `SKATE2_DIAGNOSTIC_ONLINE_CHAT=<line>` sends a line once the chat is enabled.

## What follows the original

- **Online options** (`MainMenuOnlineOptions`): the rows and their enabling; Unranked's
  Quick/Custom popup; `unranked_custom_match` (Type Join/Create, Event, Location with image and
  description; Create is a private session, Join a public search that creates a public game when
  nothing matches); `unranked_custom_freeskate`; pushing either leaves the Online options state,
  whose screen plays its outro (and comes back with its intro), under the dimmer; the quick
  match's "Matching up with skaters..." loading popup (popup 38, no options, not cancellable;
  the `MatchingUpSkaters` screen is debug-menu only); the sign-in, no-match, no-server,
  disconnected and kicked notices. A notice of a game lost ends with `Reason: <name>` (PC port
  addition, `docs/evidence/online-disconnects-2026-11-22.md`); a ban's reads as a connection
  that timed out.
- **Lobby and challenges**: no AI skaters (`AISkaterManager::LoadGame` notes the network game,
  whether the game is joined from the main menu or from a game in play), and, a port change as
  in Party Play, no pedestrians or traffic.
- **Session markers**: `SessionMarker::Update` 0x828acc90 and `VerifyPosition` 0x828ab328 ask
  `Simulation::IsNetworkGame`, which holds in an online game, so security and no-skate zones
  never forbid a marker there. In its place `VerifyLocalPlayerOkToSet` 0x828ab4a0 checks the
  local skater's respawn transform (`CalcRespawnTransform` 0x825f09a8) with
  `BreadCrumbManager::IsPostionOk`. `GameReset(Challenge)` makes the game's marker anew
  (`ResetGame` with `newGame`; `CreateSessionMarker` 0x82729c28 makes none for Own the Spot,
  S.K.A.T.E. and Death Race), and `PlayerUI::ResetPlayer` 0x828ad280 puts the new marker, not
  yet valid, at the local player's spawn point of the challenge's location, a freeskate
  activity's own (forced, on the board, then `cMsgSetMarker`), so the marker takes a player back
  to the start. Every freeskate activity sets `challenge_local_data.ClearSessionMarkerOnExit`,
  which clears the marker as it completes (`cChallengeSimManager::CompleteChallenge`
  0x82da78e8).
- **Lobby**: each player starts at the location's spawn point of its player index
  (`GetStreamerPosition`). The original's online challenges are for six players and their
  locations hold six spawn points, so a seventh or eighth player (PC port addition) starts at the
  sixth's, in the lobby and in a round's teleports and sync points alike; `GetSpawnLocation`'s
  own fallback for a missing index (the first point moved 5 m along -z per index) is often in the
  ground. The top-left event log (`hud_online_eventlog2`) tells of joins,
  leaves, host changes, privacy changes and the host's location changes; the bottom-right
  lobby board ("lobbyhud", `SetupLobbyHUD`): the leaderboard titled by `Mission.GetTitle()`
  ("Challenge Lobby", or "Freeskate" in an online free skate game), each player by index with
  the local one highlighted, and "Event in Progress" while a challenge runs without the player.
  As on every leaderboard HUD in a network game (`Mission.GetIsOnlineMission`), a player's
  number sits in a box of the player's colour (`tintBox` played to the player's index) and
  each row keeps 30 for a voice icon (`kTURNIND_VOIPICON_SIZE`), which stays hidden: the port
  has no voice chat (`GetVoipStatus` answers disabled).
- **Player names** (`SkaterPresEntity::DrawName` 0x827d7fe0, app `marker_ui/online_names.rs`):
  every remote player's name over their skater, in the lobby and while a challenge shows
  them, never the local player's. The label is the skater's hips 1.3 m up
  (`kfSkaterLabelYAdjust`), projected by the scene camera; `helvetica_bold` at size 20
  (`kfSkaterLabelFontSize`) times `1 - 0.018 d` and alpha `1 - 0.03 d` for the camera's
  distance d (`kfSkaterLabelFontScale` 0.82, `kfSkaterLabelFontFade` 0.7), so a name fades out
  33 m away; centred on the 1280x720 front buffer (fitted to the window as the 3D view is) and
  coloured by `PlayersBackEnd::GetPlayerColour`'s `kOnlineColours` for the player's index (red,
  green, blue, yellow, purple, orange, teal, grey; the index of the player's leaderboard row).
  `SceneRenderView::Render` draws the names of the entities its `Cull` kept, after the meshes,
  tested against the scene's depth and writing it; none in a replay.
- **Single player hub** (Back in a career or free skate, outside a career challenge,
  `CheckForOnlineHubMenu`, which also refuses while a save is written, a quit is under way, a
  NIS plays, the sign-up poster or the press-A dialog is up, the pause menu is disabled or the
  skater is being jacked): signed in, the single player menu titled with the nickname (Friends
  (0/0), Freeskate, Skate.Reel, Create-a-Spot, Ranked, Unranked, Skate Profile; Skate.Reel,
  Create-a-Spot, Ranked and Skate Profile lead to screens the port does not open in a game and
  stay off); before signing in,
  the offline menu (Sign In, Skate.Reel, Create-a-Spot). Freeskate offers Public Freeskate (the
  online free skate location whose boundary holds the skater, else the nearest boundary's, as
  `StateOnlineFreeskateHere` picks it, then a public free skate there) and Custom Freeskate (FE
  state 68); Unranked offers Quick Match and Custom Match (FE state 69). The hub and its screens
  pause the game as the pause menu does (`gFEStateInfo` rows 44, 68 and 69), and the front end
  keeps updating and drawing over the retained world, as under the pause menu; the hub takes
  input once its screen's intro completes. The searches run
  under the hub's "matching skaters" popup (Quick Match, Public Freeskate) or the screen's own
  state and end in a game or a notice over the hub or the screen; the notice's OK closes them
  all and the game goes on (`StateOnlineFE::HandleErrorState`: `CloseAllPopups`,
  `PopToState(0)`). Sign In closes the hub and signs in under the "signing in" popup, which B
  cancels (a nickname first when `online-config.json` has none: the Online options' prompt, as
  a popup); a failed sign-in's notice shows over the game. A game joined unloads the game in
  play under the fade (`StateGameUnload`) and loads the online game as from the main menu.
- **Online hub** (Back, `FrontEndState_OnlineHubMenu`): the host's and a client's menus,
  Player List (n/7) (the original prints a literal 5; the total here is the other players of a
  full eight-player game), each player's menu with Make Host (PC port addition) and Kick Player,
  each with its Yes/No confirmation, to the host alone, Host Options
  (Match Setup and Change Location over the hub in their host states, Session Access, and in a
  challenge game Challenge Options with the challenge type's settings: a Spot Battle's Infinite
  Rounds, and a 1-Up's Round Lock, whose popup lists Off and each of the 1-Up's rounds), End
  Challenge at the top of the host's menu while any challenge plays, from its load until every
  participant has completed it, with its own confirmation, and Copy Code at the bottom of the
  host's menu, which puts the game's lobby code on the system's clipboard (PC port additions);
  Start Challenge only in a challenge lobby with another player, outside a challenge and a
  change. The original closes Host Options while a game is on and offers Kick Player only with
  no challenge on; the port keeps both open to the host while a challenge runs (PC port
  addition), so a kick or a change of access applies at once, while Match Setup and Change
  Location stay greyed until the game is back in lobby skate. A host waiting in the pre-game
  lobby is offered no Start Challenge while the game's challenge runs. The hub hides the HUD; the game
  keeps running under it (`Net::ResumeGame`).
- **Challenges**: every unranked custom match type: Spot Battle, Best Trick, Jam, S.K.A.T.E.,
  Death Race and Hall of Meat. Loading barrier, the challenge HUD, turns, letters, rounds and
  timers as in the original; contest round boards between rounds; at the end FE state 8's
  online display (`ranked_results_overall`, an `eFEScreenType_2D` screen drawn flat with its
  1280x720 backdrop filling the window, the challenge's map icon at its top left): the
  unranked board, S.K.A.T.E.'s letters, distance
  scores through `NumberToDistance` (a board of seven or eight players takes the screen's `full`
  layout, the rank-up's, without its rank-up panel: `normal` has room for six rows, and the
  letters column gains two rows like its authored six), "Returning to Lobby in" with the server's timer (a ranked
  game would say "Next Challenge Loads in"), B to leave online (with its confirmation); then the
  next challenge in the same lobby. Going back to lobby skate, the skater travels to the game's
  location behind the front end's fade, as the original's `GameModule::GameLoad` does: the
  challenge's dynamic hulls and the lobby's own (kept through the round) all unload before the
  new free-skate game loads its own (`IsAllUnloaded` 0x82da1680). A network game's
  `GenerateGameModeSignature` is 8, under which the dynamic hull manager loads no game, so none
  of the career's gates (Fun Track's, Slappy's alley) shows or blocks online, whatever the
  player's career has opened. Every reset, like `UpdateGameInfo`'s `ResetPlayers` (0x82753b44),
  and the game's unload, like `StateGameUnload`'s (0x82757dcc), put the players' scoring
  settings back, so what a challenge set ends with it: S.K.A.T.E.'s
  `ChallengeManager.SetManualsAreConnectors(false)`, under which landing in a manual ends the
  line, is undone by its script only in single player.
- **Freeskate Activities** (an online free skate's hub): Freeskate Activities, enabled in a free
  skate with another player, no challenge running, no proposal open and no change of location
  under way, lists the location's activity types in the original's order (Gap, Accumulation,
  Trick List, Simultaneous Trick, Survival, Tag), each enabled when the location has one of the
  type; a type lists its activities (up to 17) by title, a completed one marked with the flash
  glyph. Picking one opens the sign-up (FE state 67, `freeskateactivity_signup`) to propose it:
  its title, description, type and the location's image; A proposes ("Activity Proposed!"; with
  fewer than two players the "At least 2 skaters are required" popup), B goes back to the hub.
  A proposal shows everyone the activity overlay (`hud_freeskateactivity_overlay`) with its type,
  its proposer and the seconds left; every other player reads "<name> proposed an Activity.", and
  up on the D-pad opens the sign-up to accept it (A accepts, B closes it while time is left).
  Each acceptance reads "<name> has accepted the freeskate activity." The overlay hides under the
  sign-up, the hub, the pause menu and a round. A proposal no one else took reads "The Freeskate
  Activity has been declined." and "A new Activity may now be proposed."; a player who missed the
  start reads "Activity in Progress". A challenge reset, a change of location, a kick or leaving
  the game ends the proposal. The activity's round loads at the activity, every player spawning at
  its location's spawn, runs with every player's facts (challenge type 42) and ends on the
  activity's own board (a place by score, time or distance) with its status lines; finishing it
  saves it in SKATER.P (`online` savable, `completed_fsa`). A remote skater's head, feet and hips
  count for the local skater's "air over skater" goals as a local roster skater's do.
- **Challenge proposals** (PC port addition): a client's hub has Propose Challenge where the
  host has Host Options, with Match Setup and Freeskate Setup, the host's two screens, whose A
  reads Propose. A proposal takes the activity overlay titled "Challenge Proposed!" and the
  sign-up screen, whose A accepts and whose B declines; votes read as central messages, the end
  as event log lines, and a proposal that cannot be made as a notice. Host Options has Disable
  or Allow Challenge Proposals. See [challenge-proposals.md](challenge-proposals.md).

## Not implemented, or different

- **No ranked play or profile services**: the Online options leave out Ranked Match, Ranked
  Leaderboards and skate.profile Online, and the single player hub's Ranked and Skate Profile
  stay disabled; ranks, badges, EXP and cash rewards are not awarded.
- **No Xbox LIVE**: Friends shows (0/0) and is disabled; Send Friend Request and View Gamercard
  are disabled; the results board omits the gamercard and player-review bumpers; no invites.
- **Spot leaderboards**, Create-a-Spot online, Skate.Reel uploads and the freeskate screen's
  activity stats panel are not ported.
- **Map Pool** (PC port addition): with a Skate 3 data folder linked, the custom match and online
  free skate screens, and the host's options, start with a Map Pool row: Skate 2's maps, Skate 3's
  districts' (Skate 3), or the maps Skate 3's downloadable content adds (Skate 3 DLC, while a pack
  with maps is linked). A pool without games of the screen's types is left out. A console whose
  data lacks the game's challenge (no Skate 3 data, or not that pack) leaves the game with the DLC
  Required notice, as the original does for a game at downloadable content it lacks.
- **Skate 3's games** (PC port addition): Skate 3's S.K.A.T.E. (type 4), Spot Battles (53), Hall of
  Meat (31, and its battles, 33) and Death Races (19) run Skate 2's own scripts: a copy of one of
  Skate 2's online challenges with the Skate 3 game's spot, volumes, locators and scoring
  (`crate::skate3`, `ONLINE_GRAFTS`), under the Skate 3 game's own challenge key. A battle's turn
  lasts as long as in Skate 3 (15 seconds for most, from the records its battles share); a type 31
  spot keeps Skate 2's 35. A peer that builds the same games the same way can play them in the same
  session.
- **Skate 3's manual rule**: a game whose `SetManualAndWalkAsConnector` is off (fifteen Spot Battles,
  Library Exit among them) ends a line that lands in a manual, for every player, except inside the
  volumes its `ManualWalkConnectInSpotVolumes` lists; a game that sets nothing keeps manuals going.
  `cSequenceConnectorManager` does the same in both games (Skate 2 0x825be5a0, Skate 3 0x8256c918,
  `SetGlobalManualConnectorForChallenge` 0x8256c840, `AddSpotVolumes` 0x8256c738) and compares the
  volumes' ids by all 64 bits (Skate 2 0x825b405c, Skate 3 0x8256cc20): Skate 3's spot volumes share
  their low word.
- **1-Up** (PC port addition): with a Skate 3 data folder linked, the custom match and the host's
  options list 1-Up (network type 4, challenge type 32) in the Map Pool's Skate 3 maps, a type the
  original's lists leave out (`unranked_custom_match`'s `m_1upIndex`, `ranked_custom`'s
  `mOneUpIndex`) though the game ships its online challenges, their state graph and its English
  text. The game's own ten online 1-Ups (`ol_1up_01` to `ol_1up_05` and five `t_*_1up_*`) are left
  out of the Skate 2 maps for now, as their online play is not complete. Under their own script the
  leader picks one of the spots (`OneUpObject`) by skating a line through its trigger volumes, the
  followers start at it to beat the score, the round's best takes a letter, and the first to spell
  1-Up (`NumToWin`, 3) wins; the spots come round again once all are played. Skate 3's ten online
  1-Ups at the districts run Skate 3's own 1-Up: its state
  graph (`challenge_stategraph/1up`, imported with each state and handler under a key of its own,
  since it keeps some of Skate 2's 1-Up handler keys) over all of the game's own data
  (`crate::skate3`, `Skate3Data::graft_graph_game`), with what each game's local data inherits
  from Skate 3's shared local data records (`challenge_local_data_framework`: the 1-Ups' 20-second
  cumulative runs, the panel's title, the highlight). Each round starts at the next of the game's
  `StartLocationRotation`, the others waiting at its `WaitLocationRotation`; each run counts down
  3-2-1, then the challenge data's `TimeLimit` runs at once and the run's lines score through its
  objective (`1up_sequence_anywhere`) until the time is up, when the run ends and lines stop
  counting. Skate 3 numbers its objectives' activation modes one higher than Skate 2 from 1 up
  (its own mode 1 is activated by `Objectives.ActivateChallengeStartObjectives`), so an imported
  Skate 3 objective's mode is read in Skate 2's numbering: the 1-Up objective activates as each
  line begins, as Skate 3's does. A run that fails to 1-Up the round's best takes a letter and sits out the rest of the
  round. PC port: after the letter's three seconds Skate 3 holds three more under a central message
  while the round goes on ("Failed to 1-Up. You're out for this round!" to the player, "... is out
  for the Round." to the others); here that message is left out and the next run starts after the
  one second the handler waits when it has nothing to show (`script_fixes::FIXES_SOURCE`,
  `h_fix_` of the graph's `end_run` timer handler); an elimination's message and wait stay. Online
  the turn's player alone paces its turn (`facts.md`). Not ported: Skate 3's banner refresh (TU3
  0x826692F8) also plays a sound with each 1-Up letter, `1up_1_user`, `1up_u_user` or `1up_p_user`
  for the local player's letter (`HUD2.ShowSkateMessage`'s fourth argument) and `1up_1_challenger`,
  `1up_u_challenger` or `1up_p_challenger` for another player's; they are Skate 3 front-end sounds,
  which the port does not load, so the letters are silent. The letters are Skate 3's own, from its
  `fedynamic.big`: each letter board row shows
  the `mUp` letters of Skate 3's `leaderboardhud` in place of its S.K.A.T.E. letters, sized as
  Skate 3 sizes them against its own S.K.A.T.E. letters and started just past the row's name
  panel. Skate 3 sizes its row around the shorter strip; this board's backs come in fixed
  widths, so the shown back narrows until it ends as far past the 1-Up letters as they start
  past the name panel (never below the title plus 4, `SetScreenSize`'s own rule), and the board
  moves right as far. Each letter plays Skate 3's
  `hudthrowmes` banner (`apps/skate2-pc` marker UI, `Assets::skate3_hud`); when those movies
  differ from the ones translated, the game's own show. The runs score without the multiplier:
  Skate 3's `Physics::IsScoringMultiplierActive` reads the challenge's own setting (key
  0xCB837EEF50958FBB, off in its 1-Ups' local data) where Skate 2's reads the challenge type.
  The DPO panel (the run's score over the round's best) shows no icon, as Skate 3's has none, and
  the central HUD's messages take Skate 3's colours (its `hudcentral` shows a green-asked message
  through `ShowCelebratory`, in white), and its second line shows the script's modified messages
  ("<name>'s turn", a bail),
  held up until cleared when Skate 3's seventh argument asks. Skate 3's natives that
  Skate 2's binding tables lack are bound after Skate 2's (`challenge/skate3_natives.rs`), and
  those whose arguments Skate 3 changed take both forms; each console reports its own row of the
  script's final results. Such a round's facts go whole and every player's objectives are
  evaluated on every console.
- **HUD pieces**: the online timer (lock/start/hurry countdowns, the location-change countdown)
  and the "waiting for skaters" chyron.
- **Joining a game mid-challenge**: the joiner skates in the lobby until the next challenge,
  apart from the challenge's players (see Relays above), whom it watches as ghosts (PC port
  addition): drawn with the ghost technique at no more than 40% opacity, with their names and
  sounds and no deck shadow. They see nothing of it. Online Settings' Show Ghost Players in
  pregame lobby (on unless `online-config.json`'s `show_ghost_players` is false) turns the ghosts
  off. A remote skater whose frames stop for three seconds shows no
  more (its name and sounds go with it) until its frames come again; a shorter hitch leaves it
  where it was. The original takes no join while a challenge runs, so the challenge's players
  hear nothing of a member waiting in the pre-game lobby: no line when one leaves. As a port
  addition, their event log reads "<name> has joined pre-game lobby." when one joins during
  their round.
- **Spectate** (PC port addition): the player list's last row is Spectate in place of View
  Gamercard, for watching a player who waits in the pre-game lobby from there: in a free skate's
  lobby skate with no activity under way or loading, and in a challenge game's before its
  challenge or while the local player waits through one (a player in the challenge is not
  watched); greyed otherwise. It shows the player's skater from its owner's game camera, from the
  replay frames every member sends at the base rate (pose and camera samples twenty times a
  second), the city streaming around it however far it skates; the local skater stands without
  pad input meanwhile. The skate.TV overlay's B stops it, as do the player leaving or going into
  the challenge, a change of location, a challenge or activity loading with the local player, a
  travel and the game ending. LB's quick menu offers it too, as B Spectate in the options row the
  career's Contacts uses (its button B), wherever a player can be watched or one is: each B with
  LB held moves the view to the next player who can be watched, in the game's join order and
  followed by user id (a player who left is simply not in the order), and after the last one back
  to the local skater. While watching, the menu follows LB with its marker rows disabled.
- **Skate During Turn Wait** (PC port addition): Online Settings' last row, off unless
  `online-config.json`'s `skate_during_turn_wait` is true. While a turn-based round shows another
  player's turn from that player's camera (no scene playing, no Spectate, the round running and
  the challenge not teleporting the local skater), the local skater is unpinned and skates on its
  own pad and game camera; the challenge's pin (`cMsgPinPlayer`) comes back once that stops. Its
  camera draws in a corner at the left of the screen, just above the trick display and over the
  HUD, so the watched player's gap and trick notices go under it (`apps/skate2-pc`
  `gpu_renderer/pip.rs`: 30% of the window's width at the window's aspect, a second eye into its
  own targets, without PostFX; fog, shadows, audio and world streaming follow the main view);
  no corner shows while the pause menu, Options or the online hub is up. A waiting player sends
  no facts and the round reads it at its last ones, so nothing it does counts. The replay frames
  it sends meanwhile carry a flag (`remote_skater::TURN_WAIT_FLAG`, bit 0x0800 of the
  presentation's flags word, which no presentation uses), and the other consoles leave a skater
  whose frames carry it undrawn and unheard: the player whose turn it is sees nothing of it.
  Through the wait the game's session marker is the wait's own (LB with the D-pad sets it and
  goes to it, under an online free skate's rules, within the game's boundaries), kept from one
  wait of the round to the next; the challenge's marker (a Spot Battle and S.K.A.T.E. have
  none) is held back meanwhile, takes the challenge's own messages, and stands again the moment
  the wait ends. Collision stays loaded around the online game area, whose boundary still
  breadcrumbs it.
- **Edit Skater** (PC port addition): the online free skate's pause menu has Edit Skater above
  Game Settings, as the single-player hub's, enabled while the local skater is in the game's
  world with no round, travel, change of location or freeskate activity it proposed or accepted
  coming. The editor is the career's; its shop sells against the profile's career cash and
  unlocks, and what it buys comes off that cash in SKATER.P as it closes (the purchase's
  statistic is not counted, the profile's statistics not being loaded online). The game simulates
  under the editor as under the pause menu beneath it (`Net::ResumeGame`): the skater, without
  the pad's focus, brakes to a stop and idles where it stood, and its replay frames keep going
  out, so the others see it waiting there. Once the local skater has
  the look the editor left, it goes to every player again (`Recipe`, at most one every two and a
  half seconds), whose consoles build the skater again; the server replaces the member's recipe,
  so later joiners get the new one, and drops one within two seconds of the member's last. A
  round loading with the player, a change of location, a travel or the game ending closes the
  editor at once: the receipt's lines leave the skater, which keeps only what the player owns or
  bought, and the rest saves as Finish's would. The chat prompt does not open over it.
- **Leave Challenge** (PC port addition): the online challenge's pause menu has Leave Challenge
  above Quit Game while the local player's round runs and it has not finished, with a No/Yes
  confirmation. Yes ends the local round as the lobby reset does (the skater travels back to the
  game's location behind the fade) and leaves the player in the pre-game lobby, watching the
  others as ghosts. To the round's other players the leaver disconnects from the challenge
  after its last facts, as a player who left the game does, its skater goes at once, and the log
  reads "<name> has left the challenge."; the members already waiting see the leaver as itself
  again and read the same line. The leave also ends the challenge's mission music as an
  abandoned challenge does (`QuitChallenge`) and resets what the challenge gave the players'
  scoring, as the next lobby reset's `ResetPlayers` would.
- **Enter Challenge** (PC port addition): while a Spot Battle the local player left still plays,
  the pre-game lobby's Start menu lists Enter Challenge as its first row. A sends
  `EnterChallenge`, logs "You will enter the challenge at its next turn." and the player plays
  from the battle's next turn, which loads the battle again with them in it. See
  `docs/evidence/spot-battle-enter-challenge-2026-12-05.md`.
- **A round's end** (a lobby reset or Leave Challenge): the challenge system's game unload shuts
  its activities down, then the HUD manager's update runs over the deleted groups, so every
  component they bound hides (S.K.A.T.E.'s trick list, the timers, the challenge's leaderboard)
  before the system goes; overlay screens and the subtitle of a cutscene go with it. The Spot
  Battle vote's `voting` group belongs to no activity (`Online.InitVoting` makes it and only the
  script's `Online.DeInitVoting` deletes it), so the round's end ends the voting as
  `ChallengeVotingManager::DeInit` does first: a player who leaves mid-vote no longer keeps the
  voting HUD in the pre-game lobby. Every
  skater then scores as with no challenge: the multiplier a Spot Battle turns off is back and
  every trick kind is enabled. Leaving the game mid-challenge does the same through the game's
  unload.
- **Sync points**: the original's flow also preloaded the round's NIS before reporting the sync
  point; here the scene loads when the script starts it. The loading screen leaves the stream
  focus where the online game's area holds it, and shows no loading tag.
- **No replays** (a port choice, unlike the original): an online game plays no highlight reel
  (`HighlightReel.PlayHighlightReel*` answer `cMsgHighlightReelComplete` at once) and no
  presentation replay (the `REPLAY` event goes on at once), so a challenge's end goes straight
  to its results board and a contest round's to its round board.

# Take Input on Window Focus Loss — December 5, 2026

A PC port addition, by request.

## What it is

Control Settings lists **Take Input on Window Focus Loss**, On or Off, On by default (also for a
`controller_config.json` written before it, `take_input_unfocused` missing). On, the pads play
the game and its rumble reaches them while another window has the focus, once the game's window
has had the focus since it opened. Off, the pads reach the game only while its window has the
focus, as before.

The keyboard reaches the focused window alone, whatever the setting: T for the chat, a text
prompt's typing and every other key are not read while another window has the focus, so nothing
typed in another program goes to the game or its chat.

## How

The pads are read from SDL3 with `SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS` and from XInput, both of
which report while the window is in the background. The game's input focus
(`LiveSkatingClient::input_focus`) is the window's focus, or the setting with the window
focused once; it gates the pads' state and their rumble. The keyboard's handlers check the
window's own focus.

Two copies of the game on one PC both take the pad while the setting is on in both.

## Code

`crates/skate2-core/src/input/stick_settings.rs` (`ControllerSettings::background_input`),
`crates/skate2-core/src/ui/controller_config.rs` (`take_input_unfocused`),
`crates/skate2-core/src/ui/options.rs`, `apps/skate2-pc/src/marker_ui/settings_movie.rs`,
`apps/skate2-pc/src/live_skating_client.rs`.

## Verified

Unit test `take_input_on_window_focus_loss_is_on_until_turned_off_and_kept_with_the_pads` and the
controller config tests. Not yet seen in a game.

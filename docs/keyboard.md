# Keyboard and accessibility

| Key | Action |
|---|---|
| Enter | Sign in / answer the current prompt / confirm in a menu |
| Esc | Clear the field; with an empty field, cancel the login; close a menu |
| F2 | Open or close the session menu |
| F3 | Open or close the account list (switch user). Only available with two or more login users; the Account chip in the footer appears under the same condition |
| ↑ ↓, Home, End | Move through the open account or session menu (wraps around) |

The menus open with the current choice highlighted. Everything also works with the mouse.

A **Caps Lock** warning appears under a secret input while Caps Lock is on, and the active **keyboard
layout** is shown next to the power buttons. Both rely on what the compositor reports, so treat them as
untested until you have seen them under Cage.

## Keyboard layouts

Crema does not switch layouts itself; the compositor does. Cage reads the standard XKB environment variables,
so give them in the greetd command, for example:

    command = "env XKB_DEFAULT_LAYOUT=us,nl XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle cage -s -- /usr/local/bin/crema-greeter"

The layout indicator updates when the layout changes.

## Not here, on purpose

- **No show-password button.** Drawing the password as text copies it into GPUI's text layout caches, which
  Crema cannot zero. Dots are drawn from a count only, so the password never leaves its zeroized buffer.
  (Visible prompts such as a one-time code are shown as text; those are not secrets.)
- **No screen-reader support.** GPUI does not expose an accessibility tree yet. Large text works through the
  theme (`font.base_size`, `font.clock_size`).
- **No Tab focus traversal yet.** The F-keys and arrow keys cover the pickers.

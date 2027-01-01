# Theming

The greeter loads `themes/mocaccino-dark.json` (embedded) and deep-merges a user
theme over it, so a theme only needs the keys it changes.

Lookup order for the user theme: `CREMA_THEME`, then `greeter.theme` in [the config](configuration.md), then `/etc/crema/theme.json`.
Invalid or missing files fall back to the embedded default; login is never blocked by a bad theme.

Colors are `#RRGGBB` or `#RRGGBBAA`. Sections: `colors`, `shape`, `font`, `layout`; plus the optional `brand`.

## Trying a theme

Run the greeter as an ordinary user from a shell inside an existing Wayland session — no root and no
greetd needed:

    CREMA_THEME=themes/mocaccino-latte.json crema-greeter

(From a checkout, use `CREMA_THEME=themes/mocaccino-latte.json cargo run` instead.) Without
`GREETD_SOCK` the greeter opens in mock mode: the fake backend accepts password `mocaccino`
(and code `123456` in the `CREMA_MOCK_FLOW=otp` flow), power buttons only log, and state goes to
`~/.local/state/crema` ([development](development.md)). Relative `background.image` paths are
resolved from the theme file's directory, so a theme and its `wallpapers/` folder work straight
from a checkout.

## Brand

    "brand": "My Distro"

Optional label shown next to the accent dot in the header. Omit it (the default) to keep the
built-in `"MocaccinoOS"` label, set a string to override it, or set `""` to hide the text and
keep only the accent dot. Control and bidi characters are stripped from the value.

## Fonts

    "font": { "family": ["Inter", "Noto Sans", "DejaVu Sans"], "base_size": 14.0, "clock_size": 72.0 }

`family` is one name or a list of fallbacks; the first one that is installed is used, and the log records the
choice (`font Noto Sans`). Crema ships no fonts: the distribution provides them. A family without a Light
face still works; the toolkit picks the nearest weight.

## Clock

    "clock": { "time_format": "%H:%M", "date_format": null }

Both are strftime strings (chrono syntax). `date_format: null` (the default) uses the usual date layout of the
greeter's language ("Friday, 18 December", "vrijdag 18 december"). Examples: 12-hour `"%-I:%M %p"`, ISO date
`"%Y-%m-%d"`. Weekday and month names (`%A %a %B %b`) follow the language, see
[localization](localization.md). An invalid format falls back to the default.

## Background

    "background": {
      "image": "wallpapers/crema.jpg",
      "fit": "cover",
      "tint": "#0F0B0959",
      "artist": "Jane Doe",
      "artist_url": "https://example.com/jane",
      "license": "CC-BY-4.0"
    }

- `image`: absolute path, or relative to the theme file's directory. `null` keeps the plain gradient.
- `fit`: `cover` (fill, crop), `contain` (fit inside), or `fill` (stretch).
- `tint`: overlay colour drawn over the image to keep text readable. Not drawn without an image.
- `artist`: name of the image artist/author (optional, for attribution).
- `artist_url`: link to the artist or image source (optional).
- `license`: image license (optional, e.g. `"CC-BY-4.0"`, `"Pexels License"`).

Notes: there is no blur, so pre-blur the image if you want that look. The image is decoded at
full size, so resize wallpapers to your screen resolution. Under greetd the `greeter` user must
be able to read the file, so use a system path such as /usr/share/backgrounds, not a home directory.
A missing or unreadable image is logged and the gradient is used instead.

# Localization

## What is translated

| Part | How |
|---|---|
| Buttons, labels and error messages | Message catalogs (`locales/*.json`). English and Dutch are built in; more languages can be added without rebuilding |
| Date in the header | Weekday and month names for English, Dutch, German, French, Spanish and Italian, with each language's usual layout ("Vrijdag 18 december", "Freitag, 18. Dezember") |
| Session names | `Name[nl]` entries in `.desktop` files, following the Desktop Entry rules (`nl_NL`, then `nl`) |
| PAM prompts and messages ("Password:", "Your password has expired") | **Not by Crema.** They come from PAM in the system's language and are shown as received |

Not translated: log messages, the development-only mock backend, theme names.

## Which language is used

The greeter runs as the `greeter` user inside Cage, which usually has no `LANG`. So Crema looks, in order, at:

1. `CREMA_LOCALE`, then `greeter.locale` in [the config](configuration.md)
2. `LC_ALL`, `LC_MESSAGES`, `LANG` in the environment (`C` and `POSIX` mean English)
3. `/etc/locale.conf` (systemd) and `/etc/env.d/02locale` (Gentoo), both `LANG=...`
4. English

The simplest reliable setup is `greeter.locale = "nl_NL.UTF-8"` in `/etc/crema/crema.toml`. The log tells you what
was picked (`locale nl_NL`).

## Adding a language

1. Copy `locales/en.json` to `/usr/share/crema/locales/<language>.json`, for example `de.json`. For a regional
   variant use `de_AT.json`; it is applied on top of `de.json`.
2. Translate the values. Keep the `{placeholders}` (`{action}`, `{why}`, `{error}`) in each text that has them.
3. Leave out anything you have not translated yet: missing entries show the English text.
4. Set `greeter.locale` (or `CREMA_LOCALE=de`) and, to test from a checkout, `greeter.locale_dir` to your directory.

Files in that directory also override the built-in languages, so a distribution can adjust a wording.
A file that is not valid JSON is logged and ignored. A message id that does not exist anywhere is shown as the id
itself, which makes gaps easy to spot.

Keeping the built-in catalogs honest is automated: tests check that every id the code uses exists in English, that
no entry is unused, and that every shipped language has exactly the same ids and placeholders as English. If you
contribute a built-in language, add it to `embedded()` in `src/i18n.rs` and the test covers it.

## Dates

The theme's `clock.date_format` is a strftime string. Leave it `null` (the default) for the language's own
format. `%A %a %B %b %h` give localized names; the other specifiers are passed to chrono unchanged. `%p` (AM/PM)
stays English. The first letter of the date is capitalised, so Dutch "vrijdag" reads "Vrijdag".

## Fonts and scripts

Crema ships no fonts: the distribution provides them. For Chinese, Japanese, Korean, Arabic, Hebrew, Devanagari and
other scripts the matching system fonts must be installed. Right-to-left languages are shaped by the text
system, but the layout is not mirrored.

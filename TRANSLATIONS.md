# Translation guide

English is the source language and fallback. The application loads only external
GNU Gettext binary catalogs (.mo) when the selected language requires them.
The .po and .pot files are translation sources, not runtime resources.
There is no network access, locale download or embedded translation catalog.
The GTK application continues to run unprivileged.

## Catalog location

`make translations` writes `build/locale`. The installation includes all
catalogs under `$LOCALEDIR` (normally `/usr/local/share/locale` or
`/usr/share/locale`). A user can override a catalog in this location:


```text
${XDG_CONFIG_HOME:-$HOME/.config}/btrfs-gtk/
├── language
└── locales/
    └── fr/
        └── LC_MESSAGES/
            └── btrfs-gtk.mo
```

Language names are normalized (for example fr_FR.UTF-8 becomes fr-fr).
The app first attempts the exact regional variant, then the parent language.
Set Language → System language to follow GLib's system language preferences,
or choose English or a valid installed catalog. The selected ID is written
to the language file; it is applied at next launch. This avoids disrupting
an ongoing operation. Missing or unreadable catalogs and missing translations
fall back to English; an available parent catalog may be used first.

GTK's own native UI and system authentication dialogs continue to use their
system-defined locale; external program output and backend protocol diagnostics
are not automatically translated by the application language preference. The
application name in the desktop launcher and AppStream metadata is translated in
data/*.desktop and data/*.metainfo.xml; tools/build-languages.py checks that it
matches each catalog.

## Install a catalog

From this source directory, with GNU Gettext installed (French as an example):

```sh
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/btrfs-gtk"
install -d "$CONFIG/locales/fr/LC_MESSAGES"
msgfmt --check -o "$CONFIG/locales/fr/LC_MESSAGES/btrfs-gtk.mo" po/fr.po
```

Installing a user override requires no administrator permissions.
Restart the application to make it available in the Language menu.

## Add or update a translation

```sh
python3 tools/update-pot.py --domain btrfs-gtk
msginit --no-translator --locale=ca --input=po/btrfs-gtk.pot --output-file=po/ca.po
# Edit po/ca.po and set the appropriate Plural-Forms header.
# Translate the message with context "language autonym" into the language's
# native name (for instance Català).
# Add Name[ca] to data/*.desktop, <name xml:lang="ca"> to data/*.metainfo.xml
# and a translated <description> and <message xml:lang="ca"> to data/*.policy.in.
msgmerge --update po/ca.po po/btrfs-gtk.pot
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/btrfs-gtk"
install -d "$CONFIG/locales/ca/LC_MESSAGES"
msgfmt --check -o "$CONFIG/locales/ca/LC_MESSAGES/btrfs-gtk.mo" po/ca.po
```

Use UTF-8. Preserve all named placeholders, including their spelling and
braces. They may be reordered. Never translate command flags, protocol
tokens, paths, raw subprocess output or configuration keys. Use tr for
literal UI messages, mark for static UI tables, trc for context, trf! for
named formatting, and trn / trnf! for plural forms. Mark shortcut labels
with mark and render their XML using shortcuts_xml.

The extractor handles the project's current Rust localization calls; use
literal English source strings. Ship compiled .mo catalogs alongside the application. Keep .po files in the source tree.

## Acceptance checks

- cargo test --locked and cargo build --release --locked
- Start with no config/catalog: application text is English.
- Install a catalog; a matching system locale (for example fr_FR) should choose it.
- Select English and restart; select another language and restart.
- Select system language and restart; test a missing regional catalog.
- Remove or corrupt a catalog and check the fallback; check a missing msgid.
- Check zero, one and several items, reordered placeholders, narrow layouts
  and keyboard shortcuts.
- In a disposable test environment, check all destructive-operation warnings
  and confirm that language selection never changes command arguments.

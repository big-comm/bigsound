# Translations

The source language is English. `microphone/po/biglinux-microphone.pot` is the current extraction template and `microphone/po/*.po` contains locale translations.

## Rules

- The catalog holds the applet's strings (`i18nd("biglinux-microphone", …)` in its QML) and the name of the voice filter's sink (`dgettext` in the engine). BigSound's window translates through its own domain, `bigsound`.
- Add a new translatable QML or Rust source file to `microphone/po/POTFILES.in`, with paths relative to `microphone/`.
- Keep locale variants genuinely localized; do not copy `pt_BR` to `pt` or one Chinese variant to another and call it complete.
- Preserve placeholders, markup and accelerator semantics.
- Prefer short, direct language that explains the user action rather than internal implementation terminology.


## Refresh the template

After changing user-visible strings or `microphone/po/POTFILES.in`, run:

```bash
scripts/microphone/update-translations.sh
```

The helper regenerates the POT from the QML and Rust sources `POTFILES.in` lists, merges exact/fuzzy matches into existing catalogs and removes obsolete entries. Fuzzy or untranslated entries still require human review; generating a catalog is not equivalent to translating it.

## Validate catalogs

```bash
python3 scripts/microphone/validate-translations.py
```

`microphone/po/LINGUAS` is the explicit release allowlist. The current approved catalog is
`pt_BR`; English is the source fallback. Other catalogs remain in source for
completion/review and are not installed by the native package. Do not promote a
locale merely because msgfmt succeeds. The gate rejects missing/fuzzy/stale or
empty approved messages and verifies the extraction. Backend and
external-tool diagnostic messages may remain in their original language.

The Arch package compiles only approved catalogs to:

```text
/usr/share/locale/<locale>/LC_MESSAGES/biglinux-microphone.mo
```

## Review

Translations should be checked in the applet's popup. Long strings must wrap instead of clipping controls.

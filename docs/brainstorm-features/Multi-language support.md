# Multi-language support

Brainstorm, not yet a decision. It comes from reading and searching the source. Nothing was built or run, and the code sketch is untested.

## What "multi-language" covers

| Layer | Examples | Suggestion |
| --- | --- | --- |
| Interface text | Buttons, settings, menus, hover text, messages | Translate. This is the main job |
| Layout and fonts | Longer words, Japanese, Chinese, Korean | Fix along with the text |
| Site content | Tags, titles, artist names | Keep as data. Translated tag display is a separate feature |
| Stored data | Record fields, ratings, config keys, search syntax, folder names on disk | Never translate |
| Userscripts, README | `violentmonkey/`, docs | Later, each on its own |

## Blockers: logic that depends on English

These need fixing first. Each can be done while the app is still English only.

| Place | Today | What translation breaks | Fix |
| --- | --- | --- | --- |
| `toast.rs`, `Kind::of` | Colour and duration are guessed from words such as "failed" or "copied" | Every translated message becomes plain Info | The sender states the kind: `say(Kind::Error, text)` |
| `settings.rs`, `record`; `main.rs`, `update` | Import results are tested with `0 imported, 0 skipped`, `, 0 skipped` and `Scan failed` | Popups and index syncing go wrong | The scan returns counts and an outcome; text is made when shown |
| `menu.rs`, `browser.rs`, add-on `mod.rs` and `tab.rs` | Group labels such as `"Artist"` are both shown and compared | Browse and Find artist pick the wrong group | Pass an enum; translate only when drawing |
| `view.rs`, quick tags | The heading is the collapsing header's ID, and `"Other"` starts closed | Open state is lost on a language switch | `id_salt` from the category, not the title |
| `RATINGS` in `main.rs` | Shown on screen and also matched against typed words and record values | `-explicit` and rating filtering stop working | Keep `RATINGS` as data; add `rating_name(level)` for display |

Also check any other `const` text that is compared to recognise a case, such as `FANBOX` in the Pawchive tab.

## How to store translations

| Option | For | Against |
| --- | --- | --- |
| **A. Typed Rust functions (suggested)** | No new dependency; a missing translation fails the build; each add-on keeps its own | Translators edit Rust; plural rules are written by hand |
| B. Fluent (`fluent-bundle`) | Proper plurals and word order; translator-friendly files | New dependencies; missing keys show up only at run time |
| C. JSON keyed by English | Easy to edit | Arguments and plurals are hand-made; a reworded English line orphans its translations |

Option B is the better choice if outside translators or many languages are expected.

### Sketch of A

```rust
// src/lang.rs
#[derive(Clone, Copy, PartialEq)]
pub enum Lang { En, Ja }

static CURRENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub fn set(l: Lang) { CURRENT.store(l as u8, std::sync::atomic::Ordering::Relaxed); }
pub fn current() -> Lang {
    match CURRENT.load(std::sync::atomic::Ordering::Relaxed) { 1 => Lang::Ja, _ => Lang::En }
}

macro_rules! texts {
    ($($name:ident: $en:literal, $ja:literal;)*) => {$(
        pub fn $name() -> &'static str {
            match $crate::lang::current() { $crate::lang::Lang::En => $en, $crate::lang::Lang::Ja => $ja }
        }
    )*};
}
pub(crate) use texts;
```

```rust
// src/text.rs, and one text.rs in each add-on folder
crate::lang::texts! {
    save: "Save", "保存";
    cancel: "Cancel", "キャンセル";
}

// Anything with a value or a plural is an ordinary function.
pub fn images(n: usize) -> String {
    match crate::lang::current() {
        crate::lang::Lang::En => format!("{n} image{}", if n == 1 { "" } else { "s" }),
        crate::lang::Lang::Ja => format!("{n}枚"),
    }
}
```

## Add-ons

- Each folder owns its `text.rs`. Deleting the folder removes its strings, so the build rule in `Addon design and interfaces.md` still holds.
- `name()` stays as is for site names. `about()` returns translated text, and its `&'static str` signature does not change.
- Shared words (Save, Cancel, Retry, Up to …) live in the app's `text.rs`, so add-ons do not repeat them.
- The Rating, Sort and Save controls are repeated in the add-on tabs. Give shared words one function each rather than translating every copy.
- A new language is a compile error in every add-on until it is filled in. Build with all add-on folders present, because release builds leave them out and would not notice.

## Choosing the language

- Settings → General: **Language**, with *System*, *English*, *日本語*. Each name is written in its own language.
- Store it as `language` in the config file. No key means *System*.
- Detecting the system language needs a small crate (such as `sys-locale`) or a Windows API call. Fall back to English.
- The screen redraws every frame, so switching can apply at once. Messages already made, including errors from background threads, stay in the old language.

## Fonts and layout

- `style.rs` loads CJK fallbacks (`msyh.ttc`, `malgun.ttf`) from Windows paths only. A Japanese or Chinese interface would likely show boxes on Linux and macOS.
- YaHei comes first for Japanese text too, so some characters take Chinese shapes. Order the fallbacks by language: a Japanese font first for `ja`, YaHei for `zh-Hans`, JhengHei for `zh-Hant`. Apply the same to the `title` font family, and call `set_fonts` again on a switch.
- Right-to-left and complex scripts (Arabic, Hebrew, Hindi) are out of scope: egui 0.29 does not shape or reorder them.
- German or Russian text runs longer than English. Check fixed widths: the settings sidebar (`NAV`), title bar tabs, settings rows (which truncate) and fixed-size buttons.

## Tags and site content

- Danbooru tags stay English: search, folders and records depend on them.
- Pixiv already shows English tag translations. In another language they could stay English, or use that language where Pixiv has it. The API support needs checking.
- A later feature could show localised tag names (Danbooru wiki "other names") while still inserting the real tag.

## Outside the app

- Userscripts: a small table in each script, chosen by `navigator.language`. They are single files, so they keep their own strings.
- `import.log`: keep it in English so it stays easy to share in bug reports.
- Errors from the system, ffmpeg and sites arrive in their own language. Translate the sentence around them only.
- README: translate after the interface wording settles.

## Suggested order

1. Remove the blockers. English only, no visible change.
2. Add `lang.rs`, the Language setting and font ordering.
3. Move app strings to `text.rs`, one screen at a time: Settings, Library, Browser, viewer.
4. Move each add-on's strings. These can be done in parallel, once the shared words exist.
5. Fill in the second language and check the layout.
6. Userscripts and README.

## Open questions

- Which languages first? Japanese and Simplified Chinese suit the content, but someone should proofread them.
- Will outside translators contribute? This decides between A and B.
- Should tag translations follow the interface language or have their own setting?

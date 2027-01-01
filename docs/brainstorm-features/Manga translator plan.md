# Manga translator: plan

Status: proposal. Nothing here is built yet.

## Goal

- Find Japanese text in any still picture and translate it automatically.
- Draw the translation over the picture. Files on disk are never changed.
- Keep the original text style where possible.
- Use [Koharu](https://github.com/mayocream/koharu) first, and Danbooru's translation notes as the fallback.

## How it works

1. A picture is queued: the one on screen first, then the next pages, then the rest of the library in the background.
2. Koharu detects text and reads it. A page with no kana is marked "no Japanese" and is not translated.
3. Koharu translates, removes the original lettering and letters the translation.
4. The result is cached. The viewer draws it in place of the original, following zoom, pan and flip.
5. A key or button switches between original and translation.

"All pictures" includes the online viewers. Videos and animations are skipped. The cache key is the file's hash plus the settings used, so a changed setting does not show stale results.

Kanji-only text can be Japanese or Chinese. Decide per page (any kana on the page), and let the user force translation of one picture.

## Accuracy option

One setting with three levels, mapped to Koharu's settings:

| Level | Translation model | Page image sent (`vision`) | `reasoning` | Earlier pages and glossary | Rough GPU need |
| --- | --- | --- | --- | --- | --- |
| Fast | small local (1-2B) | no | off | no | CPU or weak GPU |
| Balanced (default) | 7-9B local | no | off | yes | about 8 GB |
| Accurate | 12B or larger, or an API | yes | low or higher | yes | 12-16 GB, or API cost |

The GPU figures are estimates. Measure them before showing them to users. Not every model supports vision or reasoning.

Separate switches: target language (default English), sound effects (`onomatopoeia`, off by default), and local only (never send pages or text to an API).

## Text style

- Turn on Koharu's `style` detection. It picks a lettering style for each text.
- Koharu also takes colour and writing direction from the source.
- The result is a close match, not the original font. The Danbooru fallback cannot keep style.

Showing Koharu's finished page is the simplest way to keep its style. Drawing the text ourselves with `egui` would lose much of it.

## Danbooru fallback

Used when Koharu is not installed, fails, or its model refuses a page.

- Only for pictures with a Danbooru post ID.
- Fetch the post's notes (`/notes.json`, filtered by post ID), through the existing rate limit. Keep active notes only.
- Note boxes are in the original picture's pixels, so scale them to what is drawn.
- Strip the HTML from the note text. Draw it in a plain box over the region.
- Notes are made by people, usually in English. The language setting and style option do not apply.
- Label the overlay "Danbooru notes" so the source is clear.

With neither, show the original and a short message.

## Settings and failure

- Off by default, because automatic translation uses the GPU and may cost money.
- Background work pauses during video playback and can be stopped.
- A failed page is not retried in a loop. Offer Retry.
- Koharu is a separate install under GPL-3.0. Run it as its own program. Do not copy its code into this MIT project.

## Open questions

1. **How do we drive Koharu?** Older READMEs list a headless mode and a local HTTP API. The current docs index shows MCP for agents but no HTTP API page. Check this first: the plan depends on it.
2. Can we give Koharu one picture and get back the finished page without keeping a project per picture?
3. Can it report the detected text before translating, so pages without Japanese stop early?
4. Built in, or an add-on in `src/addons/`? Release builds leave add-ons out.

## Order of work

1. Spike: translate one page through Koharu from outside its window. Answers questions 1 to 3.
2. Overlay and toggle in the viewer, with the cache.
3. Danbooru notes fallback. If the spike fails, ship this first.
4. Automatic queue and the accuracy levels.
5. Background translation of the library.

## Done when

- Opening a Japanese page shows a translation without a click.
- A page without Japanese is left alone.
- The translation stays aligned while zooming, panning and flipping.
- Without Koharu, a post with notes still shows them.

## Sources

- Koharu settings: https://koharu.rs/reference/settings
- Koharu documentation index: https://koharu.rs/llms.txt

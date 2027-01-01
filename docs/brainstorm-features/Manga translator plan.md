# Manga translator: plan

Status: built, not yet compiled or run. See [What was built](#what-was-built), which takes precedence over the sections below.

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

## What was built

The code is in `src/translate/`, part of the app rather than an add-on, so release builds have it.

Answers to the open questions, from Koharu's source (version 0.128.0, commit `4dc9805`):

1. **MCP only.** The HTTP API and headless mode are gone. While the desktop app runs it serves `http://127.0.0.1:7878/mcp`, and refuses requests with an `Origin` header.
2. **No project per picture, but one scratch project.** No tool opens or creates a project, so the user opens an empty one. Each picture is imported, processed, exported and removed. A project holding other pages is refused.
3. **Yes.** `detect` and `recognize` run first; `inpaint` and `translate` follow only when a block has kana.
4. Built in.

Differences from the plan above:

- **Accuracy levels, target language, sound effects and local only are not in this app.** The MCP `run` tool takes no settings, so they are chosen in Koharu. The app does not write Koharu's `config.toml`.
- The cache key is the file's MD5 plus a hash of `config.toml` without its `[agent]` table.
- Koharu is now MIT or Apache-2.0, not GPL-3.0. None of its code is copied.
- The add-on viewers are covered too. Pages are translated ahead in the Library, Pixiv, nhentai and Pawchive readers.
- GIFs are treated as animations and skipped.

Not done: measured GPU figures, and cleanup of cached pages for deleted pictures.

To check by hand: the MCP session against a real Koharu, that `export` joins a long strip into one file, that note boxes line up (also flipped), and a build with the add-ons removed.

Brainstorm for later:

- A named scratch project would not be needed if Koharu gained an `open_project` or single-image tool. Worth asking upstream.
- A Koharu tool that takes per-run settings would bring back the accuracy levels.
- Let the user edit a line and re-run only `translate` on that block.

## Helper program (replaces the MCP client)

The requirement is that the app runs the model itself, on local hardware only. This supersedes the MCP answers and differences above.

- `helper/` builds `donmai-translator` on Koharu's `koharu-pipeline` and renderer, pinned to one commit. No Koharu app, project or config is involved.
- The app (`src/translate/engine.rs`) starts it on the first job, sends one JSON line per page, and kills it to stop, after three idle minutes, or when a video plays.
- Only Koharu's local models can be named. Fast is Index-Translate 2B, Balanced 9B, Accurate Gemma 4 12B with page vision and low reasoning.
- Accuracy, target language and sound effects are back as settings of this app.

Still open:

- Not compiled. The helper's build is heavy and has not been tried outside Koharu's workspace.
- A GPU is required. Memory use and speed per level are not measured.
- The first download shows no progress. The helper could report Koharu's `transfers()`.
- Each page is translated alone, so names can differ between pages of one work. One project per work would keep the context.
- Long strips are not cut into pieces, which Koharu's app does on import.
- CI does not build or package the helper. Check model and runtime licenses first.

## Sources

- Koharu pipeline example: https://github.com/koharu-rs/koharu/blob/main/crates/koharu-pipeline/examples/run.rs
- Koharu MCP setup: https://github.com/koharu-rs/koharu/blob/main/packages/docs/agent/setup.mdx
- Koharu MCP tools: https://github.com/koharu-rs/koharu/blob/main/crates/koharu-agent/src/tools.rs

- Koharu settings: https://koharu.rs/reference/settings
- Koharu documentation index: https://koharu.rs/llms.txt

# MangaDex add-on: plan

Status: first build written, not yet compiled or run (see **Build state** at the end). The first attempt (`5750e4d`) was removed in `c0f297d`; the parity table's "patch 0008" column describes that removed code. Live API facts are in `docs/api/mangadex_api_documentation.md`, which wins where the two differ.

Both design rules apply. The target is full app parity in the first version, plus chapters. MangaDex is a manga board, not an image board: chapter features belong to the add-on, and without it a saved title is an ordinary work of several pictures.

## Decisions taken from the request

| Topic | Decision |
| --- | --- |
| Saved item | **One title is one library item**, holding its saved chapters (replaces "one chapter per item") |
| Tile | Always a card: cover in front, page 1 of the first chapter behind |
| Click on a tile | Reads at once: the chapter left off, or the first chapter if never read |
| Chapters | Left panel of square chapter cards, two per row, with a number jump |
| Language | Chosen in the panel, English by default |
| Save | **Save Chapter** pulls that one chapter |
| Login | Read from the browser's localStorage |
| Without the add-on | All saved pictures in order; no chapter panel, no resume |
| Downloads | Slow and queued, to stay under the limits |
| AI works | Not filtered: MangaDex cannot (accepted) |
| Tags | Each newly saved chapter is tagged and mixed into the same item |
| Missing chapters | **Download next chapter** where more exist than are saved |

## Differences

Accepted by the user: MangaDex is a manga board and needs its own support. The search results keep full parity with the other tabs, including the search bar and the tile look.

| Rule | MangaDex does | Why |
| --- | --- | --- |
| Chapter works 1: a tile opens the viewer on its cover | Opens the chapter | Requested. The cover stays as page 0 of the first chapter |
| Chapter works 2: chapter list in the sidebar | A separate left panel. The right sidebar keeps description, tags and artists | Requested |
| Chapter works 5: Save is disabled on the cover | **Save Chapter** on a tile saves the chapter a click would open; in the viewer, the open one | Requested |
| The library viewer has no chapters | With the add-on, it gets the chapter panel and resume | Requested |
| Add-ons save only through the shared inbox import | Own inbox subfolder, importer and database | A title grows chapter by chapter |
| Every tile of several pages shows its page count | Shows chapters: `saved / available` | Pages are not known without extra requests |
| Minimum likes | Minimum follows is not offered; sort by follows | The search has no such filter |
| AI works excluded | Not filtered | No tag marks them |
| Long-strip titles scroll as one column | Read page by page for now | Left for later |

## Screen design

### Results tile

```
   [page 1 of ch.1]      behind, offset up and right
 [ cover   Save Ch. ]    front
 [ title   3/42  ●  ]    saved/available chapters; ● = new since last read
 [ ▂▂▂▂▂             ]   reading progress
```

- The cover shows first. The back card fills in when its page arrives.
- No readable chapter in the language: the back card is blank and says so. A click opens the details instead.
- Page 1 is often a scanlation credits page. Shown anyway, as requested.

### Viewer

```
| [Go to ___ ]        |            page              | Back              |
| Vol 1               |                              | title, authors    |
| +-------+ +-------+ |                              | description, tags |
| | Ch. 1 | | Ch. 2 | |                              | Save Chapter      |
| | Title | | Title | |                              | Download next     |
| +-------+ +-------+ |    page bar, thumbnails      | source link       |
| +-------+ +-------+ |                              |                   |
| | Ch. 3 | |:Ch. 4:| |  (:4: = not in this language) |                  |
| [EN  v]             |                              |                   |
```

### Chapter panel

Opens and closes with the right sidebar, sliding the same way: each side has the handle, and `C` does both. Scrolls to the current chapter. Two square cards per row, under volume headings.

**Card**

- Page 1 of the chapter in front, page 2 behind, offset. A one-page chapter has no back card.
- Both pictures are cropped square, then covered by a black layer at about 60%.
- In the middle: chapter number, then the title, up to three lines with an ellipsis. No title: `Chapter 12`. The full title shows on hover.
- White text with a soft shadow. Over a pure white page, 60% black still gives about 5.7:1 contrast.
- **Save button** at the top right: an icon only, no label, with its own dark backing so it reads on any picture. Clicking it saves that chapter and does not open it.
  - States by icon: save, progress ring, queued (clock), saved (check), retry, tag model missing (wrench). Hover names the state.
  - A disabled card has no button.
  - This replaces any select mode. The same button is on the cards in the library viewer.
- The other corners hold the read and new marks. The current chapter has a blue frame (`READER_BLUE`).
- Until the pictures arrive, a plain dark card with the text, so the list is usable at once.

**Language**

- The list holds every chapter number that exists in any language, so nothing jumps when the language changes.
- The dropdown offers only languages with at least one readable chapter in this title. English is the default.
- A number missing in the chosen language is **disabled**: grey, dim, not clickable, and no pictures are fetched for it. Hover says which languages have it.
- A title without English opens in its original language if readable, else the first offered. The default stays English.
- Changing language keeps the chapter and page where possible (page limited to the new page count). If the open chapter is missing there, it stays open until another is chosen.
- `Go to`, `[`, `]` and **Download next chapter** skip disabled chapters.
- The language setting leaves the Settings page. Search results are not filtered by it.

### Fewest clicks

| Task | Action |
| --- | --- |
| Resume a title | 1 click on the tile |
| Next chapter | Turn past the last page: an end card, then turn again |
| Previous / next chapter | `[` / `]` |
| Jump | `G`, type `12` or `12.5`, `Enter` (nearest number if missing) |
| Show or hide the chapter panel | `C` |
| Save the open chapter | **Save Chapter** or `S` |
| Save the next one | **Download next chapter**, on the end card and under Save |
| Save several | Click the save icon on each chapter card; they queue |

No existing handler for `G`, `C`, `[` or `]` was found by a source search for those key names. Check again when building.

## Reading behaviour

- **Backwards:** going back from page 1 opens the previous chapter on its last page.
- **Ahead:** the next chapter starts loading near the end of the open one, through the queue.
- **Gaps:** if numbers are missing or unavailable, the end card names them before going on, for example `Chapter 8 is not available. Next: 9`. Decimal extras are not gaps.
- **Latest chapter:** the end card says you are caught up.
- **Failed page:** it has its own **Retry**; the other pages stay.
- **Read marks:** right-click a chapter card to mark it read or unread. The same menu holds the other groups.
- **Removing a saved chapter:** in that menu, with the two-step confirm that library **Delete** uses.

## Chapters

- **Feed:** ask for all languages at once (500 a page), always with `contentRating[]` and both filters below.
- **Order:** volume, then chapter number as a decimal. Chapters with no number (oneshots) sort by publish date.
- **Several groups for one number and language:** one card with a group count. Prefer the group last read in this title, then a saved copy, then the newest. The card's right-click menu picks another.
- **First chapter:** the lowest readable one in the chosen language, including 0.
- **Never listed:** external or empty chapters (`includeExternalUrl=0`, `includeEmptyPages=0`, and skip `pages: 0`).

## Reading progress

- Kept per title for saved and unsaved titles: language, chapter ID and number, page, chapters finished, time, chapter count last seen.
- Stored in `mangadex.db`, never in the shared record, so reading rewrites no saved item.
- The online viewer and the library viewer read and write the same entry. Without the add-on nothing is read or written.
- A finished chapter resumes at the next one. A chapter ID that has vanished falls back to its number.
- Account read markers are a later option.

## Library and storage

Two layers. The add-on's database knows about chapters; the shared library only sees pictures.

| Layer | Holds | Read by |
| --- | --- | --- |
| `library.db` and the JSON record | One ordinary item: `file` = cover, `pages` = every saved page in reading order, tags, authors, source | The whole app |
| `mangadex.db`, in the library folder | Titles, chapters, page files and checksums, per-chapter tags, online chapter cache, progress | The add-on only |
| `images/` | The picture files, flat, named `{id}_c{chapter}_p{n}` | Both |

- All chapter code lives in `src/addons/mangadex/`. Shared code gets no chapter panel and no chapter fields.
- The record is rebuilt from `mangadex.db` after each change. It also keeps a small `mangadex` block (chapter IDs, page counts, per-chapter tags), so a lost database can be rebuilt. Progress would be lost.
- `file` is the cover, so the library tile is the same card and two titles sharing a credits page do not collide (the shared import also matches by checksum).
- One language per saved chapter number. A second language of the same number is asked about before it is added.

### Import

1. Download into `inbox/mangadex/{title}-{chapter}/`, verify each page, and write `chapter.json` last, by renaming.
2. The add-on's importer copies new pages into `images/`, then records the chapter in one transaction.
3. It writes the item through the shared library save, then deletes the inbox folder.

- Each step can be repeated, keyed by chapter ID, so a crash is finished at the next start.
- Only new pages are copied. Nothing is renamed when an earlier chapter is added later.
- The shared scan reads only `.json` files at the top of the inbox, so an app without the add-on leaves these folders waiting.
- Shared code needs one hook in the scan and access to the library save.

### Without the add-on

Switched off or removed from the build: the item is a normal multi-page work. The existing viewer shows the cover and all saved pages, with no chapter selection or resume. Favourites, stars, notes and user tags keep working. The record stays at schema 3.

When the add-on returns, it reconciles: a deleted item removes its chapter rows, and progress stays.

### Chapters in the library

- With the add-on, the library viewer shows the same panel. Unsaved chapters have a download button.
- **Download next chapter** means the first unsaved chapter after the current one, in the chosen language.
- New chapters are looked for when a title is opened, and by a manual **Check for new chapters**. No background polling.
- Removing one chapter rebuilds the pages and tags.

## Tags

1. For each new chapter, run `predict_all` on its `quarters` pages (plus the cover the first time).
2. Store that chapter's tags and rating with it.
3. The item's tags are the union of all chapters, each at its highest score. The rating is the strongest of these and MangaDex's.
4. Keep only tags Danbooru has (`known`). If Danbooru cannot be reached, the save waits.
5. The user's own tags are never touched.

A long title will collect many tags. If search gets noisy, require a tag to appear in a share of chapters; the per-chapter scores allow that without re-tagging.

## Search

- **History:** Recently searched cards with covers, through `recent`.
- **Suggestions:** load `/manga/tag` once; colour and suggest by name, with `-` to exclude; send UUIDs.
- **Artist:** `artist:name` looks up `/author`, then searches with `authorOrArtist`.
- Rating, original language, status, demographic, sort, start page and tile size, in the shared bar. Rating maps General to `safe`, Sensitive to `suggestive`, Questionable to `erotica`, Explicit to `pornographic`. Always send `contentRating[]`.

## Login

Decided: read the signed-in session from the browser's localStorage. MangaDex keeps its token there, not in cookies.

| Browser | Where | Reading it |
| --- | --- | --- |
| Firefox | `storage/default/https+++{domain}/ls/data.sqlite`, table `data` | Value is Snappy-compressed when `compression_type` is 1; UTF-8 when `conversion_type` is 1, else UTF-16 |
| Chrome, Edge, Brave | `Local Storage/leveldb` | Needs a LevelDB reader |

- Key: `oidc.user:https://auth.{domain}/realms/mangadex:mangadex-frontend-stable`, a JSON value with `access_token`.
- Copy the files before reading, as for Pixiv's Firefox cookies. Browser choice: Auto, Firefox, Chrome.
- **Read only.** Never use or rotate the refresh token, never write to the browser, never save or log the token.
- Send it to `api.{domain}` only, never to `auth.`, `uploads.` or page servers.
- The tab shows **Sign in on MangaDex** until a token passes `GET /auth/check`. The date and domain of that success are saved (never the token), and the gate is skipped for 30 days, so signing out in the browser is not noticed until then.
- The token lasts 15 minutes. If it has expired, ask the user to open or reload MangaDex in the browser, then **Retry**.
- Reading and saving work without a token on MangaDex's side; the gate is this app's rule.
- Firefox and Chromium (Chrome, Edge, Brave; LevelDB read with `rusty-leveldb` from a copy) are both read. Chromium still needs a check on real profiles.

## Request budget

Slow on purpose. These are this app's own ceilings, below MangaDex's.

| Traffic | Ceiling |
| --- | --- |
| All API requests | 2 a second (limit about 5) |
| Page server requests (`/at-home/server`) | 30 a minute (limit 40), of which background work 20 |
| Page pictures | Saving: one at a time, 300 ms apart. Card pictures: up to three at once |
| Reading the open chapter | First in line; two pages ahead |

- One queue for the add-on, in this order: reading, **Save Chapter**, panel cards on screen, grid card backs on screen.
- Cards load only when on screen. At 20 a minute a long panel fills gradually; text shows at once.
- Cache card pictures on disk, so each is fetched once. Use data-saver pictures for cards, originals for saving.
- Several queued chapters download one after another, 5 seconds apart. The button shows **Queued**.
- On 429, pause the whole queue until `X-RateLimit-Retry-After`. On 403, stop for 10 minutes and say so. Never retry in a loop.
- Send `donmai-library/<version>`, never a browser string. A bot challenge is an error, not something to retry.

## Site details

- Domain is typed; derive `api.`, `uploads.`, `auth.`. Page server addresses come from the API.
- Item ID: `(1 << 60) | (n >> 5)`, `n` = first 8 bytes of `md5("mangadex:{manga uuid}")`.
- History and reopen take `u64`: keep hash → UUID pairs. Share links need the full UUID.
- Verify each page against the SHA-256 in its name. Page addresses last 15 minutes; ask again on failure.
- Send health reports in the background and ignore failures.
- Credit MangaDex, and show the scanlation group in the panel and the saved chapter list.

## Built for further changes

| Module in `src/addons/mangadex/` | Holds |
| --- | --- |
| `api` | Requests and parsing. No UI |
| `chapters` | Ordering, group choice, number jump. Pure, testable |
| `store`, `import` | `mangadex.db`, reading state, inbox folders |
| `auth` | Reading the browser session |
| `queue` | Slow download queue and limits |
| `panel` | Chapter cards and language, online and in the library |
| `search`, `cards` | Bar, suggestions, tiles |
| `viewer` | Online reading |
| `save` | Download queue, tagging, inbox record |

Everything sits in the add-on folder, so removing it leaves no chapter code behind. A second chaptered site can move the shared parts out then.

## Suggested order

1. `mangadex.db`, importer, and the check that the app without the add-on shows a saved title correctly.
2. API, download queue, browser login.
3. Search, suggestions, history, card tiles.
4. Viewer, chapter panel, language, progress, in both viewers.
5. **Save Chapter**, tag mixing, next-chapter download.
6. Parity rows: tile menu, Back / Forward, share links, settings, parity table.

The add-on counts as done only after all six.

## Left for later

Not part of the first version.

| Item | Note |
| --- | --- |
| Online viewer reading saved chapters from disk | Missing for image saves too. Until then it downloads them again, through the queue |
| Long-strip scrolling | Continuous column. The shared reader turns pages only |
| Remembering reading direction per title | Japanese originals still start right to left |
| Cancelling a queued or running save | Image saves have no cancel either |
| Sorting the library by last read, marking titles with new chapters | Not needed now |

Not planned: a **Save all** button (too much at once).

## Not verified

- The localStorage key comes from community scripts, and the file formats from third-party tools. Neither was tried on a real profile.
- The token check endpoint and the entry's fields need a live test.
- The app was not built or run. Code facts come from reading the source.

## Build state

Written from source reading; never compiled or run. The add-on is not done until every item here is.

| Not built yet | Note |
| --- | --- |
| Chrome, Edge and Brave login | Added later, with a browser choice in Settings; not yet tried on a real profile |
| Find similar | Tile menu and sidebar |
| Loading the next chapter ahead | |
| `S` in the library viewer | The card buttons save there |
| Cache of the online chapter list on disk | Asked for again on each open |
| Rebuilding `mangadex.db` from the record's `mangadex` block | The block is written |
| Asking before a second language of a saved number | It is added |
| `Retry-After` pause shared with the save button | A queued chapter fails and shows Retry |
| AI filter | Not possible (accepted under Differences) |

Differences from the text above, to accept or fix: `End` in the viewer goes to the end card; search tags are written with underscores (`slice_of_life`).


# Addon design and interfaces

Dec 30, 2026 · @DonmaiLibrary

**What it must look like and do on screen is in [Addon look and behaviour](<Addon look and behaviour.md>).** Read it before designing or building an add-on.

## Where add-ons fit

An add-on connects one more online site to the library. The app keeps ownership of the window, the library and the import. The add-on brings its own tab, viewer, settings and way of saving.

The app is a Rust desktop program built on `eframe`/`egui`. One `App` struct holds all state and redraws every frame. It has three core parts:

- **Library:** a folder of pictures with a JSON record each, a database, folders, search and a viewer.
- **Danbooru Browser tab:** online search and save through Danbooru’s API.
- **Import:** saving writes a picture and its record into an inbox folder, and the app imports the pair from there.

The inbox is the key boundary. An add-on never writes to the library or its database when saving: it produces the same kind of pair as the rest of the app.

![Diagram: Add-ons plug in through one trait and save through the inbox (Add-on architecture · app, trait, add-on, inbox, library)](images/chart-69cf58e2d9729ae8.png)

+ App shell · Title bar, Settings, history, menus, frame loop
+ Addon trait and registry (highlighted) · Hooks, called only while on · On/off switches
+ One add-on folder · Site API, tab, viewer, settings cards, save
+ Shared services · Viewer, reader, player, mosaic, rate limits, tag model
+ Inbox folder · Picture files, then one · JSON record
+ Library · Images, thumbnails, database
+ App shell → Addon trait and registry: calls hooks
+ Addon trait and registry ↔ One add-on folder: implements
+ One add-on folder → Shared services: uses
+ One add-on folder → Inbox folder: writes
+ Inbox folder → Library: import

## Design: structure, loading and lifecycle

An add-on is optional twice over: it can be removed from the build, and switched off while the app runs.

### Build time

Each add-on is a folder under `src/addons/` with a `mod.rs`. `build.rs` turns on an `addon_<folder>` compile flag for each folder it finds. All code outside the folder that refers to an add-on sits behind that flag, so deleting the folder should leave an app that still builds.

`addons::all()` returns a fixed, static list of the installed add-ons. There is no dynamic plugin loading.

### Run time

Each add-on has a section on the Settings tab with its switch, one-sentence description and settings cards. Only explicit choices are stored, under `addons` in the config file, so a new add-on starts on.

| Moment | What happens |
| --- | --- |
| App start | `turn_on` runs for each enabled add-on, before the first inbox scan |
| Switched on | `turn_on` resets its state to defaults and applies saved settings |
| Switched off | `turn_off` leaves its tab, drops its state and searches, and clears its API settings |
| While off | No tab, page, viewer or settings card, and no hooks except the site icon lookup |

Dropping the state closes its channels, which is how background work learns to stop. Saved settings and saved pictures stay. The shared tag model download is cancelled only if no other enabled add-on uses it.

### Inside a frame

The app draws the title bar, including add-on tabs, then exactly one page: an add-on’s tab, the Danbooru tab, Settings or the Library. Viewers are drawn over the page once the blurred backdrop is ready. `end_frame` runs for every enabled add-on, shown or not, so a tab you left stops fetching ahead.

### Threading and state

Network and decoding work runs on background threads. Results come back over channels that the add-on’s tab reads each frame. A search has a round number, which lets old jobs and history entries be recognized as stale.

An add-on’s `Addon` value holds no data. Its live state and settings are fields on `App`, compiled only when the add-on is installed.

## Interfaces

Three interfaces join an add-on to the app: the `Addon` trait the app calls, shared services the add-on calls, and the inbox record it writes.

### The `Addon` trait

The trait is `Sync + Send`. `id`, `name`, `about`, `turn_on` and `turn_off` are required. Every other method does nothing or returns nothing by default.

| Method | Purpose |
| --- | --- |
| `id`, `name`, `about` | Stable key, display name, one sentence for the panel |
| `turn_on(app, ctx)`, `turn_off(app, ctx)` | Start cleanly; stop, leaving nothing on screen or running |
| `title_tabs(app, ctx, ui)` | Tabs in the title bar, after Library and Browser |
| `tab_on(app)`, `leave_tabs(app)` | Is one of its tabs on show; leave it |
| `page(app, ctx)` | Draw the tab’s page |
| `viewing(app)`, `close_view(app)` | Is a picture open in its viewer; close it |
| `overlay(app, ctx)` | Draw its viewer over the page |
| `end_frame(app, ctx)` | Per-frame cleanup and fetch control |
| `needs_setup()` | Whether the Settings sidebar marks it as not set up |
| `settings_cards(app, ctx, ui)` | Its cards in its Settings section |
| `tagger_colour` | Its colour for the shared Tag model card, if it saves with the model |
| `tab_now(app)` | Current tab number and search, for history |
| `go_to_tab(app, ctx, tab, search)` | Restore a tab, searching again if needed |
| `post_now(app)`, `round_now(app)`, `reopen(app, ctx, post)` | Remember and reopen a post within its search |
| `browse_menu(ui, groups)` | Turn a picture’s Danbooru tags into this site’s search syntax |
| `find_artist_menu(ui, artists)` | Its “Find artist” entry for a tile’s menu |
| `library_menu(ui, groups)` | Its entry in the Library and Danbooru tile menus; `browse_menu` unless replaced |
| `browse(app, ctx, query)` | Open its tab and run that search |
| `origin_icon(site)` | Site icon on saved pictures; asked even when off |

### Shared services

| Area | What the app provides |
| --- | --- |
| Look | Tab capsules, tag chips and suggestions, branded save buttons, settings cards, submenus |
| Grid | Justified mosaic, tile scale, stacked cards for multi-page works, sharper large tiles, background decoding |
| Viewing | Zoomable viewer and sidebar, page keys, controls and thumbnails, video player |
| Downloads | Progress and cancel, fetch-ahead store, rate-limit cool-down, clipboard sources |
| Saving | Danbooru API and post download, tag model, extra-page writer |
| Memory | Config file keys, recent searches with pictures, back and forward history |

### The inbox record

When Danbooru has the picture, an add-on hands its file to the Danbooru download path, which uses Danbooru’s details. Otherwise the add-on builds a Danbooru-style record itself.

| Field | Content |
| --- | --- |
| `schema`, `post_id`, `file`, `md5` | Format version, library ID, first file and its checksum |
| `width`, `height`, `file_size`, `title`, `rating` | Basic details |
| `source`, `posted_at`, `saved_at` | Origin address and times |
| `tags`, `artists`, `ai_tags` | Tags in five categories, artists, model guesses with confidence |
| `user` | The user’s own tags and marks, empty on a new save |
| `downloaded_from`, `origin` | Site key, site ID, whether Danbooru has it, tag model used |
| `pages`, `page_md5`, `page_sizes`, `page_count` | Only for multi-page works |
| `absorb` | Only when merging: separately saved pages this record replaces |

Files are written in a fixed order: extra pages, then the first picture, then the JSON under a temporary name and renamed. The import waits until every file is present, verifies checksums and keeps the existing `user` block on a re-save.

Pictures Danbooru lacks get IDs starting at 2^40, so they never collide with Danbooru post IDs. Each site needs its own range.

## Features

Every add-on offers search, browse, view and save. What goes beyond that depends on what its site supports. This section is a summary; [Addon look and behaviour](<Addon look and behaviour.md>) has the required detail.

### Common to the add-ons

- **Search:** a tag search bar with coloured words and suggestions (Up, Down, Tab, Enter), artist search, and a clear action.
- **Filters:** sort order, minimum likes, rating limit, start page (typed or dragged) and tile size.
- **Results:** a paged justified mosaic with “Load more”, multi-page works shown as stacked cards, and recent searches with pictures.
- **Tile menu:** browse by the work’s tags or artist, save, find similar, and copy image.
- **Viewer:** zoom and pan, copy, clickable tags, a link to the source, `S` to save, and a page reader with thumbnails and right-to-left reading.
- **Library integration:** a site icon on saved pictures, and a “Browse” submenu that searches the site from a library picture’s Danbooru tags.
- **Navigation:** Back and Forward restore the tab, search and open work.
- **Filtering:** works tagged as AI-generated are excluded.

### Depending on the site

| Capability | What it does |
| --- | --- |
| Account login | Reads a browser’s session or takes a pasted one, with optional browser identity and write token |
| Domain | Typed by the user for every add-on; none is built in. Tabs show **Domain not found** until then |
| Recommendations tab | A feed with Refresh, kept separately from the search tab’s results |
| Bookmarking | Adds or removes a public bookmark on the site |
| Translated search | Pairs English words with the site’s other-language tags and shows translations |
| Animations | Plays frame animations and saves them as MP4 (uses ffmpeg) |
| Completing a work | **Update** downloads missing pages and merges separately saved ones into one item |
| Fetching ahead | Loads sharper previews and originals for what is on screen |
| Unrated content | If the site has no ratings, works show only when the limit is Explicit |

A pasted login is stored unencrypted in the app’s config file.

### Saving

1. The add-on asks whether Danbooru has the work, by the site’s ID or by the first file’s checksum.
2. If it does, the work is saved with Danbooru’s details.
3. If it does not, a local tag model suggests tags. Only tags that exist on Danbooru are kept, except that the artist may be named as on the site.
4. The pair goes to the inbox and the usual import takes it.

The Save button shows progress and state: Save, percentage, Queued, Saved, Retry, Update, or Install Tagger when the model is needed but missing. Install Tagger opens Settings and flashes the model card. It can be hidden.

## Writing an add-on

1. Create `src/addons/<name>/mod.rs`, implement `Addon`, and add it to `all()`.
2. Declare the module behind its `addon_<name>` flag, and add its check line in `build.rs`.
3. Add its state and settings fields to `App`, behind the same flag.
4. Make `turn_off` drop everything it started, and leave shared downloads alone if another add-on needs them.
5. Save only through the inbox, with a `downloaded_from` key and an unused ID range.
6. Meet every required row of [Addon look and behaviour](<Addon look and behaviour.md>), and add the add-on to its parity table.

## Where the boundary leaks

The trait covers the app’s screen-level calls, but adding an add-on still means editing shared code. These places name specific add-ons today:

| Shared part | What is hard-wired |
| --- | --- |
| `App` and startup | State, settings fields and their config loading |
| Registry and build script | The module list, `all()` and compile-flag declarations |
| Image decoding | The list of in-memory image address prefixes |
| Recent searches | A separate list and methods per site |
| Library IDs and record reading | Per-site ID functions; reading of one site’s addresses for completing works |
| Danbooru download | The warning for a mismatched file picks a site name from a short list, so a new site would be mislabelled |
| Tag model | Its card is compiled for listed add-ons, and each `turn_off` checks the others by key |

Moving these behind trait methods or a registration step would let a new add-on live almost entirely in its own folder.

These notes come from reading the source. The app was not built or run, including with an add-on folder removed.

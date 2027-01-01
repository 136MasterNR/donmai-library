<p align="center"><img src="docs/images/overview.jpg" alt="The library view with its five areas numbered" width="100%"></p>

**1** Title bar tabs · **2** Folders · **3** Search bar · **4** Picture mosaic · **5** Quick tags

A desktop picture library written in Rust with `egui`. It searches Danbooru, saves pictures with their tags, and lets you browse them offline. Optional add-ons bring in more sites. Windows is the main target.

**Contents:** [Getting started](#getting-started) · [Features](#features) · [Image viewer](#image-viewer) · [Controls](#controls-outside-the-viewer) · [Browser scripts](#browser-scripts) · [Add-ons](#add-ons): [Pixiv](#pixiv), [nhentai](#nhentai), [Pawchive](#pawchive)

## Getting started

```sh
cargo run --release
```

| What | Default location |
| --- | --- |
| Inbox (new saves land here) | `Downloads/donmai-library/inbox` |
| Library (images, thumbnails, database) | `Pictures/donmai-library` |
| App settings | `donmai-library.json` in your config folder |

The inbox and library folders can be changed in **Settings**.

**Optional extras**

- **ffmpeg** plays videos and saves animations. On Windows, Settings can download it for you (about 110 MB, checksum verified). Elsewhere, install it on `PATH`.
- **Tag model** tags pictures that Danbooru does not have. It runs on your computer and is a few hundred MB. Download it from Settings.
- **Danbooru account:** create `Pictures/donmai-library/donmai-library.secret.json` containing `{"login": "…", "api_key": "…"}`. This raises the search from 2 tags to 3. Keep this file private.

## Features

```mermaid
flowchart LR
    A[Danbooru tab] --> I[(Inbox)]
    B[Add-on tabs] --> I
    C[Browser scripts] --> I
    I -->|automatic import| L[(Library)]
    L --> V[Mosaic and viewer]
```

### Library

<p><img src="docs/images/search-bar.png" alt="Search bar with rating, sort, save as folder and tile size" width="100%"></p>

<p align="center"><img src="docs/images/tiles.jpg" alt="Mosaic tiles showing title, score and date" width="100%"></p>

- **Justified mosaic** that keeps each picture's proportions. Multi-page works show as stacked cards, and large tiles are sharpened in the background.
- **Search** tags, titles or any saved text. Tags can be typed with spaces (`spice and wolf`). Exclude with `-tag` or `-explicit`.
- **Sort** by New, Likes, Date or Size.
- **Rating limit** from General to Explicit, which hides anything stronger.
- **Folders:** keep a search as a folder (`Ctrl+S`), or add pictures to your own folders. Character and artist folders appear automatically, and Favourites comes first.
- **Folder menu:** right-click a saved folder to tint it with a colour wheel, or remove it (images are kept).
- **Quick tags:** click a tag from the current results to add it to the search. Right-click it to favourite it.
- **Tile menu:** right-click to browse the character, artist or series online, copy the image, copy its link, or delete it.
- **Safe delete:** deleted tiles offer **Undo**, and files go to the trash only at the next start.
- **Automatic import** of anything new in the inbox. An import log, skipped-file popups and **Rebuild database** are in Settings.

<p align="center">
  <img src="docs/images/folders.png" alt="Saved, character and artist folders" height="480">
  &nbsp;&nbsp;
  <img src="docs/images/quick-tags.png" alt="Quick tags grouped by series, characters and artists" height="480">
</p>

### Danbooru browser

- Tag search with coloured words, suggestions and post counts.
- Start from any page, type or drag the page number, and **Load more**.
- **Save** shows its state: Save, percentage, Queued, Saved or Retry.
- Full files for the tiles on screen are fetched ahead, so viewing and saving are quick.
- Recent searches with pictures. Each can be forgotten.

### Comfort

- **Back and Forward** restore the tab, search, folder and open picture.
- **Paste a link** (`Ctrl+V`) to open a post. A bare post number or `id:N` in a search works too.
- **Tile size** control at the end of each search bar.
- Custom title bar, fullscreen, and reopening maximised on the last monitor.
- Videos and animations play silently when you rest the pointer on their tile.
- Short, self-dismissing messages. They can be turned off.

### Manga translator

Off by default; turn it on under **Settings → Tools**. When a still picture has Japanese text, a **Translate** button appears at the top of the viewer. Press it (or `T`) to translate. It stays on for the following pictures until you close the viewer or press it again. Files are never changed; finished pages are cached in the library's `translations` folder.

- Runs through `donmai-translator`, a helper program built from [`helper/`](helper/README.md) on [Koharu](https://github.com/koharu-rs/koharu)'s libraries. It must sit next to the app, which starts and ends it. It needs a GPU.
- Every model runs on your computer; no hosted service can be chosen. Download a level's model in Settings before using it; each takes several gigabytes. Problems are written to `donmai-translator.log`, which Settings can open.
- Settings offer Fast, Balanced and Accurate, the target language, and sound effects.
- A page with no kana is left alone and gets no button. Text is looked for as soon as a picture is shown, once the level's models are downloaded.
- If translation fails, pictures that are Danbooru posts show the post's translation notes (fetched from Danbooru).
- Optionally translates the rest of the library in the background.
- The models are unloaded after three minutes without work.

## Image viewer

<p align="center"><img src="docs/images/viewer.jpg" alt="An online viewer with a multi-page work open and its controls numbered" width="100%"></p>

| # | Control |
| --- | --- |
| 1 | **Share:** copy a link that opens this post in Donmai Library |
| 2 | **Copy image** |
| 3 | **Save** to your library (`S`) |
| 4 | **Heart:** bookmark on Pixiv (Pixiv only) |
| 5 | Page number, progress bar and reading direction (`LTR` / `RTL`) |
| 6 | Previous, current and next page |
| 7 | Show or hide the sidebar |
| 8 | **Back**, details and tags |

*Shown: the Pixiv viewer. The library viewer's sidebar has its own tools, such as your tags, notes, folders, favourite and delete.*

### Mouse

| Action | Result |
| --- | --- |
| Wheel | Zoom at the cursor |
| Drag | Move the picture |
| Click the picture | Hide or show the sidebar and buttons |
| Click outside the picture | Close (when not zoomed) |
| Right-click | Fit a zoomed picture. On a fitted picture, close |
| Middle-click | Flip upside down |
| Click the left or right edge area | Turn the page |
| Click the sidebar arrow | Show or hide the sidebar |

### Keyboard

| Key | Result |
| --- | --- |
| `Esc` | Reset zoom, position and flip. Press again to close |
| `←` `→` | Previous or next page (swapped when reading right to left) |
| `PgUp` `PgDn` | Previous or next page |
| `Space` | Next page, or play and pause a video |
| `Home` `End` | First or last page |
| `M` | Mute or unmute a video |
| `D` | Denoiser on or off |
| `T` | Translate, or show the original |
| `P` | Sharp pixels (pixel art) or smooth |
| `S` | Save (online viewers) |

### Picture quality and video

- Anti-aliasing and an optional denoiser run on the graphics card. Your files are never changed.
- Videos loop, start muted and have a seek bar. On Windows, the Play/Pause media key works while a video is open and the app has focus.
- The page-turn area width is adjustable in Settings. The reading direction is remembered.

## Controls outside the viewer

| Input | Result |
| --- | --- |
| `Alt+←` / `Alt+→`, mouse side buttons | Back / Forward |
| `F11` | Fullscreen |
| `F3` | Frame timing readout (also logged to `perf.log`) |
| `Ctrl+S` | Keep the current library search as a folder |
| `Ctrl+V` | Open a pasted post link |
| `↑` `↓` `Tab` `Enter` | Pick a search suggestion (online tabs) |
| Right-click a search bar | Clear the search |
| Drag the tile size control | Resize tiles. Right-click resets |
| Right-click the rating button | Back to Sensitive |
| Right-click the sort button | Back to New |
| Double-click the title bar | Maximise or restore |

## Browser scripts

The userscripts in [`violentmonkey/`](violentmonkey) save into the same inbox. They work with Violentmonkey or Tampermonkey.

**One-time setup:** in Violentmonkey, tick *Use browser download API*. In Tampermonkey, set download mode to *Browser API* and allow `.json` and media extensions. Turn off your browser's "Ask where to save each file". Violentmonkey on Firefox cannot save into subfolders.

- **Donmai save button:** right-click a thumbnail to save it (`Shift` + right-click gives the normal menu). Badges mark saving, saved and failed. **Sync library** reads `library-index.json`, so the site knows what you already have.
- **X save image button:** replaces Grok's "Edit image" button on X with a save button for the original image.

## Add-ons

<p><img src="docs/images/tabs.png" alt="Title bar tabs for Library, Pixiv, nhentai and Pawchive" width="640"></p>

Each add-on has its own section on the **Settings** tab, with a switch to turn it on or off. Switching one off removes its tabs and stops its background work. Saved pictures and settings stay. Deleting its folder in `src/addons/` removes it from the build. **Downloads from GitHub Releases contain no add-ons**; build from source to use them.

All add-ons:

- need their site's domain typed in Settings; until then each of their tabs shows **Domain not found**;
- save with Danbooru's details when Danbooru has the picture, and with the local tag model when it does not;
- exclude works tagged as AI-generated;
- offer paged results, tile menus, **Copy image**, a page reader, a **Share** link and `S` to save;
- mark saved pictures with the site's icon, and add a "Browse" entry to library tile menus.

Developers: see [Addon design and interfaces](<docs/Addon design and interfaces.md>).

---

### Pixiv

<img src="docs/images/tab-pixiv.png" alt="Pixiv tabs in the title bar" width="240">

**Recommended** and **Browser** tabs, with artwork saving, a manga reader and ugoira.

- **Search** tags, or `artist:name` / `artist:ID`. Suggestions show English translations where available.
- **Filters:** New, Old or Popular (Popular needs Pixiv Premium), minimum likes, rating limit and start page.
- **Recommended:** your own feed, with refresh.
- **Heart:** add or remove a **public** bookmark on Pixiv.
- **Discover:** *Find similar*, and click an artist to see all their works.
- **Manga:** page through with thumbnails. **Update** downloads missing pages and merges separately saved ones.
- **Ugoira:** plays in the app and saves as MP4 (needs ffmpeg).

<img src="docs/images/pixiv-sidebar.png" alt="Pixiv sidebar with Find similar, the artist, translated tags and the source link" width="320">

**Domain:** type it in Settings. None is built in.

**Login:** choose Auto, Firefox or Chrome in Settings. Firefox is read directly. For Chrome, paste the Cookie header and User-Agent. A CSRF token field is there in case Heart cannot get one.

> Pasted logins are stored **unencrypted** in the app's settings file. Do not share it.

---

### nhentai

<img src="docs/images/tab-nhentai.png" alt="nhentai tabs in the title bar" width="120">

A **Browser** tab for the gallery server on your nhentai, with saving and a page reader. No account is needed.

- **Search** tags or `artist:name`. Quote tags that have spaces, such as `tag:"full color"`.
- **Sort** by New, Popular, Today, Week or Month.
- **Filters:** minimum favorites and start page.
- **Find similar** galleries from a tile or the viewer.
- **Domain:** type it in Settings. None is built in.

> Galleries are unrated, so they show only when the rating limit is **Explicit**.

---

### Pawchive

<img src="docs/images/tab-pawchive.png" alt="Pawchive tabs in the title bar" width="195">

**Browser** and **Artists** tabs for Pawchive's archive of creators' posts.

**Posts**

- Search words, `artist:service/id` with `tag:` words, or `post:service/creator/id`. You can paste creator and post addresses.
- Browse the newest posts, or popular by day, week or month, and step to earlier or later periods.
- Set a minimum number of creator favorites.
- **Favorite** or **Remove favorite** posts (needs a login).

**Artists**

- Search creators by name, address or tag. With no search, the most favorited come first.
- **Find artist** looks up creators from a tag's links and names. Name-only matches are marked for you to check.

**Attachments and hosts**

- **Zip files:** *Extract images* takes out pictures and videos only. Password-protected zips are supported.
- If a full-size image host is down, a banner says so and offers **Check again**.
- Some Fanbox files can be fetched directly from Fanbox.

**Settings:** type the site domain (none is built in), an optional Fanbox domain for Fanbox's own files, and cookies from Auto, Firefox or Chrome. Browsing needs no login. A pasted Cookie header is stored **unencrypted**.

> Posts are unrated, so they show only when the rating limit is **Explicit**.

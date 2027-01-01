# Add-on look and behaviour

What an add-on must look like and do on screen. [Addon design and interfaces](<Addon design and interfaces.md>) covers the code side. Both apply.

## The rule

**An add-on's tab looks and behaves like the Danbooru Browser tab.** A user who knows one tab knows them all. The site changes the data, colour and icon, not the layout or the controls.

- **Reuse the shared piece.** Do not draw your own grid, viewer, reader, chip, button or empty screen when the app has one.
- **Differ only when written down.** A missing or different feature needs a line in the add-on's brainstorm doc, under **Differences**, saying what and why, accepted by the user. "Not built yet" is not a difference.
- **Parity is the first version.** Every **Required** row below ships before the add-on counts as done.

## Reference pictures

The grid's tiles:

<img src="../images/tiles.jpg" alt="Mosaic tiles with title, score and date" width="100%">

The online viewer with a work of several pages open:

<img src="../images/viewer.jpg" alt="Online viewer with its controls numbered" width="100%">

Where a picture and the text differ, the running Danbooru tab wins.

## Screen layout

### Results

```
| title bar: [icon | tabs]                                                    |
|  ( Q  words [suggestion] [suggestion]  X | Rating v | Sort v | Page N | % ) |
|                                - Page 1 -                                   |
| [     Save] [       Save] [              Save] [     Save]                  |
| [  picture] [    picture] [           picture] [  picture]                  |
| [title  ^n  date] [ ... ]                                                   |
|                                - Page 2 -                                   |
```

### Viewer

```
| [<] |              picture, as large as fits              | Back           |
|     |                                                     | title, artist  |
|     |                                                     | actions        |
|     |        [share] [copy]   [ Save ]                    | tag chips      |
|     |        page number, progress, LTR/RTL, thumbnails   | source link    |
```

The sidebar can be hidden. The app behind is blurred.

## Title bar and tabs

- One capsule: the site's icon, then its tabs, in the site's own shades.
- **Browser** is always there. Add a feed tab (Recommended) or a people tab (Artists) when the site has one.

## Search bar

One rounded bar across the window, outlined in purple while typed in. Left to right: magnifier, words, suggestions, clear (X), rating, filters, sort, start page, tile size.

| Behaviour | Required |
| --- | --- |
| Words the site knows are coloured by tag category; excluded words are struck through | Yes |
| **Suggestions** appear after a short pause: up to five, with use counts on hover. `↑` `↓` pick, `Tab` takes, `Enter` takes a picked one | Yes, if the site has tags or names to suggest |
| Suggestions are fetched off the UI thread, cached, and within the site's rate limit | Yes |
| Translations shown beside other-language tags | If the site's tags are not English |
| `Enter` searches. Pasting into the bar, or anywhere on the tab, searches | Yes |
| X, or right-click on the bar, clears | Yes |
| `artist:` search | Yes, if the site has artists |
| Rating: right-click returns to Sensitive. Sort: right-click returns to the first entry | Yes |
| Page: type or drag. Tile size: drag, right-click resets | Yes |
| Minimum likes or favourites | If the site has a count |

A site with a fixed tag list (MangaDex) loads it once and suggests from it. "The site has no suggestion endpoint" is not a reason to leave suggestions out.

## Before and around results

| State | What shows |
| --- | --- |
| No search yet | **Recently searched** cards with pictures (`recent::list`), each removable, with **Clear** |
| No search and no history | Large magnifier, "Waiting for a search", one line of help |
| Loading | Spinner |
| Nothing found | `recent::nothing`: heading, advice, **Edit search** and **Clear search** |
| Failed | What failed, and **Retry** |
| No domain | **Domain not found**, with a way to Settings |
| Artist search | The artist's name as a heading above the grid |

## Grid

- Justified rows with `view::pack`. Pictures keep their shape. No fixed-size cells.
- A `- Page N -` line before each page. The next page loads on reaching the bottom; **Load more** is there too.
- Tile: shadow, slight zoom on hover, bottom strip with title, count and date (`tile_strip`).
- **Save button at the top right of every tile** that can be saved, with the states Save, percentage, Queued, Saved, Retry and Install Tagger. It takes the site's colour when Danbooru lacks the work.
- A work of several pages is a stacked card with its page count.
- Videos and animations play when hovered.
- Pictures beyond the screen are loaded ahead. Large tiles are sharpened.
- AI-generated works are left out, if the site marks them.

### Tile menu (right-click)

Required, in this order: **Browse <site>** (by the work's tags), **Find artist**, **Save**, **Find similar** (if the site can), **Copy link**, **Copy image**.

## Viewer

**Clicking a tile always opens the shared image viewer**, growing from the tile, with the work's pictures in it. It must never only open a side list or a text panel. Only an accepted line under **Differences** changes this.

| Part | Required |
| --- | --- |
| Zoom, drag, fit, flip, and click to hide controls, as in [the README](../../README.md#image-viewer) (`App::viewer`) | Yes |
| `Esc`, Back and clicking outside close | Yes |
| **Share**, **Copy image**, **Save** (`S`) on the picture | Yes |
| Several pages: arrows, edge areas, page keys, progress bar, `LTR` / `RTL`, thumbnails (`reader`) | Yes |
| Sidebar: **Back**, title, page count and ID, **Find similar**, artist, tag chips by category, counts, date, source link | Yes, as far as the site has them |
| Clicking a chip or the artist searches for it | Yes |
| Bookmark or favourite | If the site has accounts and the add-on supports login |
| Denoiser (`D`), sharp pixels (`P`), Translate (`T`) | Yes |
| Full-size picture replaces the preview when it arrives | Yes |

### Works with chapters

A title is not one picture work, so the viewer gets one extra level.

1. Clicking a title's tile opens the viewer on its **cover**.
2. The sidebar holds the description, tags, artists and the **chapter list**, grouped by volume, with language and group.
3. Choosing a chapter, or turning past the cover, reads it in the same viewer. The list stays in the sidebar, with the open chapter marked.
4. The last page offers the next chapter.
5. **Save** saves the open chapter. On the cover it is disabled and says to pick a chapter.
6. A title with no readable chapter still shows its cover and details, says why, and names the language asked for.

Long-strip titles scroll as one column. Japanese originals start right to left.

## Around the app

| Feature | Required |
| --- | --- |
| **Back** / **Forward** restore the tab, search and open work (`post_now`, `round_now`, `reopen`) | Yes |
| `donmai://<site>/<id>` share links and pasted site addresses open the work (`share.rs`) | Yes |
| Saved items: site icon, **Copy link** to the source, **Browse <site>** and **Find artist** in Library and Danbooru menus | Yes |
| Settings: switch, one sentence, domain card, Tag model card, "not set up" mark | Yes |
| Recent searches kept per site, with a picture | Yes |
| Status messages name the site and the work | Yes |

## Parity today

Read from the code and README, not from running the app. "-" means the site or tab has no such thing. Pawchive offers **Find artist** in place of a Browse menu. MangaDex is as of patch 0008.

| Feature | Pixiv | nhentai | Pawchive | MangaDex |
| --- | --- | --- | --- | --- |
| Shared search bar | Yes | Yes | Yes | Yes |
| Tag suggestions and coloured words | Yes | Yes | Yes | **No** |
| Artist search | Yes | Yes | Yes | **No** |
| Recent searches | Yes | Yes | Yes | **No** |
| Justified grid | Yes | Yes | Yes | Yes |
| Save on tiles | Yes | Yes | Yes | **No** |
| Tile menu | Yes | Yes | Yes | **No** |
| Tile opens the shared viewer | Yes | Yes | Yes | **No** |
| Viewer zoom, copy, share | Yes | Yes | Yes | **No** |
| Thumbnails | Yes | Yes | Yes | **No** |
| Find similar | Yes | Yes | - | - |
| Back / Forward to a work | Yes | Yes | Yes | **No** |
| Share and pasted links | Yes | Yes | Yes | **No** |
| Find artist | Yes | Yes | Yes | **No** |
| Saved-item icon and Browse menu | Yes | Yes | Yes | Yes |

Only one add-on needs to have a feature for a new add-on to consider it. Also check: accounts and hearts (Pixiv), a feed tab (Pixiv), an artists tab and attachment handling (Pawchive), **Update** for incomplete works (Pixiv).

For MangaDex, consider: **Update** to fetch new chapters of a saved title, and account follows as its feed tab. Both need a decision.

## Checklist before handing over

- [ ] Screenshots of results and viewer, side by side with the Danbooru tab.
- [ ] Every **Required** row done, or listed under **Differences** and accepted.
- [ ] Every row of the parity table updated for the new add-on.
- [ ] Every tile menu entry, key and right-click tried.
- [ ] Each empty and error state seen.
- [ ] The app builds with this add-on only, and with its folder removed.

A successful build does not show that the design was followed.

# MangaDex add-on: plan

Status: brainstorm, research done. Nothing here is built. Live API facts are in `docs/api/mangadex_api_documentation.md`, which wins where the two differ.

## Fit with the add-on rules

`docs/design-rules/Addon design and interfaces.md` applies. What MangaDex changes:

| Rule | On MangaDex | Proposal |
| --- | --- | --- |
| Domain is typed, none built in | Several hosts: `api.`, `uploads.`, `auth.`, and page servers on another domain | Type one domain and derive the first three. Take page servers from the API's answer, and the report host from the page server's domain |
| A work with pages | Manga → chapters → pages. One chapter number may exist from several groups and languages | Browse manga; open a chapter list; **one saved item is one chapter** |
| Post IDs are `u64` (`post_now`, `reopen`) | IDs are UUIDs | Hash the UUID. The tab keeps the hash → UUID pairs of its results |
| Own library ID range | No numeric ID | `(1 << 60) \| (n >> 5)`, `n` = first 8 bytes of `md5("mangadex:{chapter uuid}")`. Below Pawchive's range, above nhentai's |
| Tag search bar | Tags are a fixed list of UUIDs with names | Load `/manga/tag` once; colour and suggest by name; send UUIDs |
| Rating limit | `safe`, `suggestive`, `erotica`, `pornographic` | Map to General, Sensitive, Questionable, Explicit. Always send `contentRating[]`, because the default leaves `pornographic` out |
| Minimum likes | No likes; follows and a score from `/statistics` | Sort by follows first; decide on a minimum after the probes |
| AI works excluded | No tag marks them | Exempt MangaDex from the rule (question 5) |

## Documented limits

- About 5 requests per second per IP. `GET /at-home/server/{id}`: 40 per minute (older copies of the spec say 60).
- On 429, stop and wait. Carrying on leads to a temporary IP ban (403). `ratelimit::Limit` reads `Retry-After`; MangaDex documents `X-RateLimit-Retry-After`, a UNIX time, on limited endpoints.
- A real `User-Agent` is required and a `Via` header is refused. Hotlinked images are answered wrongly, so send no referrer.
- `offset + limit` may not pass 10,000. `limit` is usually at most 100 (500 on some feeds).
- Never send a login token to `uploads.` or to page servers.
- Use of the API requires crediting MangaDex and the scanlation groups, and forbids ads and paid services.

Source: <https://api.mangadex.org/docs/2-limitations/>

## Ideas

**First version (guest only)**

- One Browser tab: title search, included and excluded tags, original language, status, demographic, sort, rating, tile size, "Load more".
- Covers in the mosaic (`.512.jpg`), one search request with `includes[]=cover_art,author,artist`.
- Manga view: description, tags, language choice, chapter list grouped by volume, group names.
- Reader: the shared page reader, right-to-left for Japanese originals and a long strip for "Long Strip" titles.
- Save a chapter through the inbox, `downloaded_from: "mangadex"`, original quality.
- "Browse MangaDex" and "Find artist" tile menus.

**Later**

- "Data saver" switch for reading.
- Recommendations tab from latest updates or popular titles.
- Save a whole volume, queued under the page server limit.
- Update: fetch a manga's new chapters since the last save.
- Account follows. This needs a personal API client: username, password, client ID and secret, which the app would store unencrypted. Leave it out unless asked for.

## Saving

- Danbooru has no MangaDex ID to ask by, so only the first page's checksum can match, which will be rare. Expect to use the local tag model.
- Page addresses last 15 minutes. Ask again when a page fails, within the rate limit.
- Verify each page against the SHA-256 in its file name. The record's `md5` is still computed from the file.
- After each page from a server outside the site's own domain, send the documented health report, in the background; it may fail.
- The record has no field for a scanlation group. Crediting it needs a decision (below).

## Shared code an implementation must touch

`build.rs` check line; `addons::all()`; `domains::Site` and its array size; `library.rs` ID function; `App` state and settings; the other add-ons' `turn_off` (tag model check); the tag model card's compile flags; the Danbooru mismatch warning's site names; recent searches; the image address prefixes.

## Open questions for the user

1. Is a saved item one chapter, as proposed, or a volume?
2. Which translated languages by default? English only?
3. Where should the group be credited: the title, a new record field, or the tags?
4. Is account login wanted at all?
5. May MangaDex be exempt from excluding AI works? It has no way to filter them.

## Research

Done: round 1 (spec, search, ratings, sorting, errors, covers) and round 2 (hosted chapters, page servers). Next is the build, once the questions above are answered.

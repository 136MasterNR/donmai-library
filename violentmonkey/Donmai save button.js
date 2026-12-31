// ==UserScript==
// @name         Donmai save button
// @namespace    donmai-library
// @version      1.10.1
// @description  One-click save of the original file and metadata JSON into donmai-library/inbox
// @match        *://*.donmai.us/posts*
// @connect      donmai.us
// @grant        GM_download
// @grant        GM_getValue
// @grant        GM_setValue
// @grant        GM_deleteValue
// @grant        GM_listValues
// @noframes
// ==/UserScript==

/*
 * One-time setup:
 *  Violentmonkey: Settings > tick "Use browser download API" and grant the permission.
 *    (Violentmonkey on Firefox cannot save into subfolders.)
 *  Tampermonkey: Download mode "Browser API", and allow .json and media extensions.
 *  Browser: turn off "Ask where to save each file before downloading".
 */

(() => {
  'use strict';

  const SCHEMA = 3;
  const INBOX = 'donmai-library/inbox/';
  const CATEGORIES = ['artist', 'character', 'copyright', 'general', 'meta'];
  const FILE_TIMEOUT_MS = 10 * 60 * 1000;
  const JSON_TIMEOUT_MS = 60 * 1000;
  const API_TIMEOUT_MS = 30 * 1000;

  const match = location.pathname.match(/^\/posts\/(\d+)\/?$/);
  const pagePostId = match ? Number(match[1]) : null;
  const savedKey = (id) => `saved:${id}`;

  // ---- Data ----

  async function getJson(path) {
    let res;
    try {
      res = await fetch(new URL(path, location.origin), {
        credentials: 'same-origin',
        headers: { Accept: 'application/json' },
        signal: AbortSignal.timeout(API_TIMEOUT_MS),
      });
    } catch (e) {
      throw new Error(`request failed (${e.name}) for ${path}`);
    }
    if (!res.ok) throw new Error(`HTTP ${res.status} for ${path}`);
    try {
      return await res.json();
    } catch {
      throw new Error(`invalid JSON from ${path}`);
    }
  }

  function checkPost(post, postId) {
    if (!post || post.id !== postId) throw new Error('unexpected post response');
    if (!post.md5 || !post.file_url) {
      throw new Error('restricted post: md5 or file_url is missing, nothing saved');
    }
    const strings = ['file_ext', 'rating', 'source', 'created_at',
      ...CATEGORIES.map((c) => `tag_string_${c}`)];
    const numbers = ['image_width', 'image_height', 'file_size',
      'uploader_id', 'score', 'up_score', 'down_score', 'fav_count'];
    const flags = ['is_pending', 'is_flagged', 'is_deleted', 'is_banned'];
    const bad = [
      ...strings.filter((k) => typeof post[k] !== 'string'),
      ...numbers.filter((k) => typeof post[k] !== 'number'),
      ...flags.filter((k) => typeof post[k] !== 'boolean'),
    ];
    if (bad.length) throw new Error(`post is missing fields: ${bad.join(', ')}`);
    if (!/^[a-z0-9]+$/i.test(post.file_ext)) throw new Error('unexpected file_ext');
  }

  async function getArtist(name) {
    const params = new URLSearchParams({
      'search[name]': name,
      only: 'name,urls[url,is_active]',
    });
    const results = await getJson(`/artists.json?${params}`);
    if (!Array.isArray(results)) throw new Error(`unexpected artist response for ${name}`);

    const entry = results.find((a) => a.name === name);
    if (!entry) return { name, urls: [] };
    if (!Array.isArray(entry.urls)) throw new Error(`artist ${name} has no urls field`);

    return {
      name,
      urls: entry.urls.map((u) => {
        if (typeof u.url !== 'string' || typeof u.is_active !== 'boolean') {
          throw new Error(`unexpected URL fields for artist ${name}`);
        }
        return { url: u.url, active: u.is_active };
      }),
    };
  }

  async function getCommentary(postId) {
    const results = await getJson(`/artist_commentaries.json?search[post_id]=${postId}`);
    if (!Array.isArray(results)) throw new Error('unexpected commentary response');

    const entry = results.find((c) => c.post_id === postId);
    const commentary = { original_title: '', original_description: '' };
    if (!entry) return commentary;
    for (const key of Object.keys(commentary)) {
      if (typeof entry[key] !== 'string') throw new Error(`commentary is missing ${key}`);
      commentary[key] = entry[key];
    }
    return commentary;
  }

  async function getUploader(id) {
    const user = await getJson(`/users/${id}.json`);
    if (typeof user?.name !== 'string') throw new Error('unexpected uploader response');
    return { id, name: user.name };
  }

  function getStatus(post) {
    if (post.is_deleted) return 'deleted';
    if (post.is_banned) return 'banned';
    if (post.is_pending) return 'pending';
    if (post.is_flagged) return 'flagged';
    return 'active';
  }

  async function collect(postId) {
    const post = await getJson(`/posts/${postId}.json`);
    checkPost(post, postId);

    const tags = Object.fromEntries(CATEGORIES.map(
      (c) => [c, post[`tag_string_${c}`].split(' ').filter(Boolean)],
    ));

    // One at a time, to stay well within the API rate limit.
    const artists = [];
    for (const name of tags.artist) artists.push(await getArtist(name));

    const commentary = await getCommentary(postId);
    const uploader = await getUploader(post.uploader_id);
    // Posts with only a description (common for tweets) use its first line.
    const title = commentary.original_title.trim()
      || commentary.original_description.trim().split(/\r?\n/)[0];

    const file = `${postId}.${post.file_ext}`;
    return {
      fileUrl: new URL(post.file_url, location.origin).href,
      file,
      metadata: {
        schema: SCHEMA,
        post_id: postId,
        site: location.hostname,
        file,
        title,
        commentary,
        md5: post.md5,
        width: post.image_width,
        height: post.image_height,
        file_size: post.file_size,
        rating: post.rating,
        source: post.source,
        uploader,
        score: post.score,
        up_score: post.up_score,
        down_score: post.down_score,
        fav_count: post.fav_count,
        status: getStatus(post),
        posted_at: post.created_at,
        saved_at: null, // set just before the JSON is written
        tags,
        artists,
        user: { favorite: false, stars: null, tags: [], note: '' },
      },
    };
  }

  // ---- Download ----

  function download(url, filename, timeout, onProgress) {
    const name = INBOX + filename;
    return new Promise((resolve, reject) => {
      const fail = (reason) => reject(new Error(`${filename}: ${reason}`));
      GM_download({
        url,
        name,
        saveAs: false,
        conflictAction: 'overwrite',
        timeout,
        onprogress: (e) => {
          if (onProgress && e.total > 0) onProgress(Math.min(e.loaded / e.total, 1));
        },
        onload: () => resolve(),
        onerror: (e) => {
          const code = e?.error || 'unknown error';
          const details = e?.details?.current || e?.details;
          const hint = {
            not_whitelisted: 'add this extension to Tampermonkey\'s allowed list',
            not_enabled: 'enable downloads in Tampermonkey settings',
            not_permitted: 'grant Tampermonkey the downloads permission',
          }[code];
          fail([code, typeof details === 'string' ? details : '', hint]
            .filter(Boolean).join(', '));
        },
        ontimeout: () => fail('timed out'),
        onabort: () => fail('download cancelled or interrupted'),
      });
    });
  }

  async function save(postId, onProgress) {
    // Other modes drop the folder and leave loose files in Downloads.
    if (GM_info.downloadMode !== 'browser') {
      throw new Error('turn on the browser download API in your userscript manager, then reload');
    }
    const { fileUrl, file, metadata } = await collect(postId);
    await download(fileUrl, file, FILE_TIMEOUT_MS, onProgress);

    // The JSON marks the pair as ready, so it is written only after the file.
    metadata.saved_at = new Date().toISOString();
    const blobUrl = URL.createObjectURL(new Blob(
      [JSON.stringify(metadata, null, 2)],
      { type: 'application/json' },
    ));
    try {
      await download(blobUrl, `${postId}.json`, JSON_TIMEOUT_MS);
    } finally {
      setTimeout(() => URL.revokeObjectURL(blobUrl), 10000);
    }
  }

  // ---- Queue ----

  // One save at a time, so quick clicks don't hit the API rate limit.
  let queue = Promise.resolve();
  const pending = new Map();
  const warnOnLeave = (e) => {
    e.preventDefault();
    e.returnValue = '';
  };

  // Progress card for new saves. Saves queued together share one count.
  let batch = null;
  let lastCard = null;

  function joinBatch() {
    if (!batch) {
      lastCard?.close();
      batch = { card: updateCard(''), total: 0, done: 0, failed: 0 };
      lastCard = batch.card;
      batch.card.busy();
    }
    batch.total += 1;
    batch.card.saving(batch.done, batch.total);
    return batch;
  }

  function leaveBatch(current, ok) {
    current.done += 1;
    if (!ok) current.failed += 1;
    if (current.done < current.total) {
      current.card.saving(current.done, current.total);
      return;
    }
    batch = null;
    current.card.saving(current.total, current.total); // fill the bar
    current.card.finish(current.failed
      ? `Saved ${current.total - current.failed} of ${current.total}.`
      : `Saved ${current.total} of ${current.total} · 100%`);
    if (!current.failed) setTimeout(current.card.close, 4000);
  }

  // `onProgress` is given by the updater, which has its own card.
  function enqueue(postId, onProgress) {
    if (pending.has(postId)) return pending.get(postId);
    const current = onProgress ? null : joinBatch();
    const report = onProgress
      || ((fraction) => current.card.saving(current.done, current.total, fraction));
    if (!pending.size) window.addEventListener('beforeunload', warnOnLeave);
    const job = queue
      .then(() => save(postId, report))
      .then(() => {
        GM_setValue(savedKey(postId), SCHEMA);
        GM_setValue(`savedAt:${postId}`, Date.now());
        if (current) leaveBatch(current, true);
      }, (err) => {
        if (current) leaveBatch(current, false);
        throw err;
      })
      .finally(() => {
        pending.delete(postId);
        if (!pending.size) window.removeEventListener('beforeunload', warnOnLeave);
      });
    pending.set(postId, job);
    queue = job.catch(() => {});
    return job;
  }

  // ---- Sync with the library app ----

  // The app's index replaces what this script remembers. Saves made after the
  // index was generated are kept, because the app hasn't seen them yet.
  function applyIndex(index) {
    const generated = Date.parse(index?.generated_at);
    const entries = Object.entries(index?.posts ?? {});
    if (index?.type !== 'donmai-library-index' || index.schema !== 1 || Number.isNaN(generated)
      || typeof index.posts !== 'object' || Array.isArray(index.posts)
      || !entries.every(([id, v]) => /^\d+$/.test(id) && Number.isInteger(v) && v > 0)) {
      throw new Error('not a donmai-library index file');
    }
    const isNewer = (id) => GM_getValue(`savedAt:${id}`, 0) > generated;

    for (const key of GM_listValues()) {
      if (!key.startsWith('saved:')) continue;
      const id = key.slice('saved:'.length);
      if (!Object.hasOwn(index.posts, id) && !isNewer(id)) {
        GM_deleteValue(key);
        GM_deleteValue(`savedAt:${id}`);
      }
    }
    for (const [id, schema] of entries) {
      if (!isNewer(id)) GM_setValue(savedKey(id), schema);
    }
  }

  function addSyncControl(sidebar) {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = '.json';
    input.style.display = 'none';

    const link = document.createElement('button');
    link.type = 'button';
    link.textContent = 'Sync library';
    link.title = 'Choose donmai-library/library-index.json';
    link.style.cssText = 'display:block;margin:0 auto 12px;background:none;border:0;padding:0;'
      + 'font:inherit;color:var(--link-color, #0075f8);cursor:pointer;';

    link.addEventListener('click', () => input.click());
    input.addEventListener('change', async () => {
      const [file] = input.files;
      if (!file) return;
      try {
        applyIndex(JSON.parse(await file.text()));
        location.reload();
      } catch (err) {
        console.error('[donmai-save]', err);
        notify(`Sync failed: ${err.message}`);
        input.value = '';
      }
    });
    sidebar.prepend(link, input);
  }

  const syncSidebar = document.querySelector('#sidebar');
  if (syncSidebar) addSyncControl(syncSidebar);

  // ---- Right-click on thumbnails ----

  const COLORS = { saving: '#f5a623', saved: '#2e9e44', failed: '#d9363e' };
  const ICONS = { saving: '…', saved: '✓', failed: '✕' };

  // Badge in the bottom right corner of the thumbnail.
  function mark(preview, state) {
    const link = preview.querySelector('.post-preview-link');
    if (!link) return;
    let badge = link.querySelector('.donmai-save-badge');
    if (!badge) {
      badge = document.createElement('span');
      badge.className = 'donmai-save-badge';
      link.style.position = 'relative';
      link.style.display = 'inline-block';
      link.append(badge);
    }
    badge.textContent = ICONS[state];
    badge.style.cssText = 'position:absolute;right:4px;bottom:4px;width:22px;height:22px;'
      + 'border-radius:50%;text-align:center;font:bold 15px/22px sans-serif;color:#fff;'
      + `pointer-events:none;background:${COLORS[state]};`;
  }

  function notify(text) {
    const note = document.createElement('div');
    note.textContent = text;
    note.style.cssText = 'position:fixed;left:16px;bottom:16px;z-index:9999;max-width:420px;'
      + `padding:8px 14px;border-radius:6px;background:${COLORS.failed};color:#fff;`;
    document.body.append(note);
    setTimeout(() => note.remove(), 8000);
  }

  // Shift + right-click keeps the normal browser menu.
  document.addEventListener('contextmenu', async (e) => {
    if (e.shiftKey) return;
    const preview = e.target.closest?.('.post-preview-link')?.closest('article.post-preview[data-id]');
    if (!preview) return;
    e.preventDefault();
    e.stopPropagation();

    const id = Number(preview.dataset.id);
    mark(preview, 'saving');
    try {
      await enqueue(id);
      mark(preview, 'saved');
    } catch (err) {
      console.error('[donmai-save]', err);
      mark(preview, 'failed');
      notify(`Post #${id} failed: ${err.message}`);
    }
  }, true);

  for (const preview of document.querySelectorAll('article.post-preview[data-id]')) {
    if (GM_getValue(savedKey(Number(preview.dataset.id)), false)) mark(preview, 'saved');
  }

  // ---- Re-save outdated posts on this page ----

  // Older script versions stored `true`, which counts as outdated.
  function isOutdated(id) {
    const saved = GM_getValue(savedKey(id), false);
    return Boolean(saved) && saved !== SCHEMA;
  }

  // Cards stack in the bottom right.
  let cardStack = null;

  function getStack() {
    if (!cardStack) {
      cardStack = document.createElement('div');
      cardStack.style.cssText = 'position:fixed;right:16px;bottom:16px;z-index:9999;'
        + 'display:flex;flex-direction:column;gap:8px;';
      document.body.append(cardStack);
    }
    return cardStack;
  }

  // Optional card. It never blocks the page.
  function updateCard(message) {
    const make = (tag, css, text = '') => {
      const el = document.createElement(tag);
      el.style.cssText = css;
      el.textContent = text;
      return el;
    };
    const buttonCss = 'border-radius:4px;padding:4px 14px;font:inherit;font-weight:bold;cursor:pointer;';

    const card = make('div', 'width:300px;'
      + 'box-sizing:border-box;padding:14px;border:1px solid #888;border-radius:10px;'
      + 'background:var(--body-background-color, #fff);color:var(--text-color, #222);'
      + 'box-shadow:0 6px 20px rgba(0,0,0,.35);');
    const text = make('div', 'margin-bottom:10px;', message);
    const track = make('div', 'display:none;height:8px;margin-bottom:10px;border-radius:4px;'
      + 'overflow:hidden;background:rgba(128,128,128,.3);');
    const bar = make('div', 'height:100%;width:0;background:#0075f8;transition:width .3s;');
    const row = make('div', 'display:flex;justify-content:flex-end;gap:8px;');
    const dismiss = make('button', `${buttonCss}background:none;border:1px solid #888;color:inherit;`, 'Dismiss');
    const start = make('button', `${buttonCss}background:#0075f8;border:1px solid #0075f8;color:#fff;`, 'Download');
    dismiss.type = 'button';
    start.type = 'button';

    track.append(bar);
    row.append(dismiss, start);
    card.append(text, track, row);
    dismiss.addEventListener('click', () => card.remove());
    getStack().append(card);

    function busy() {
      row.style.display = 'none';
      track.style.display = 'block';
    }

    function fill(done, total, fraction) {
      bar.style.width = `${(Math.min(done + fraction, total) / total) * 100}%`;
    }

    const percent = (fraction) => (fraction ? ` · ${Math.round(fraction * 100)}%` : '');

    return {
      busy,
      close: () => card.remove(),
      saving(done, total, fraction = 0) {
        text.textContent = `Saving ${Math.min(done + 1, total)} of ${total}${percent(fraction)}`;
        fill(done, total, fraction);
      },
      onStart(run) {
        start.addEventListener('click', () => {
          busy();
          run();
        });
      },
      progress(done, total, fraction = 0) {
        text.textContent = `Downloading… ${done} / ${total}${percent(fraction)}`;
        fill(done, total, fraction);
      },
      finish(summary) {
        text.textContent = summary;
        dismiss.textContent = 'Close';
        start.style.display = 'none';
        row.style.display = 'flex';
      },
    };
  }

  async function updateOutdated() {
    if (GM_info.downloadMode !== 'browser') return;
    const previews = [...document.querySelectorAll('article.post-preview[data-id]')]
      .filter((p) => isOutdated(Number(p.dataset.id)));
    // The post being viewed goes first. It may not have a thumbnail.
    const ids = previews.map((p) => Number(p.dataset.id));
    if (pagePostId && isOutdated(pagePostId)) ids.unshift(pagePostId);

    const count = new Set(ids).size;
    if (!count) return;
    const what = count === 1 ? '1 saved post' : `${count} saved posts`;
    const card = updateCard(`${what} on this page use an older format. Download again?`);
    card.onStart(() => redownload(new Set(ids), previews, card));
  }

  async function redownload(ids, previews, card) {
    previews.forEach((p) => mark(p, 'saving'));
    let failures = 0;
    let done = 0;
    let updated = 0;
    card.progress(0, ids.size);
    for (const id of ids) {
      const shown = previews.filter((p) => Number(p.dataset.id) === id);
      // Stop after repeated failures (rate limit, downloads blocked).
      if (failures >= 3) {
        shown.forEach((p) => mark(p, 'failed'));
        continue;
      }
      if (!isOutdated(id)) { // updated meanwhile, e.g. in another tab
        shown.forEach((p) => mark(p, 'saved'));
        updated += 1;
        card.progress(++done, ids.size);
        continue;
      }
      try {
        await enqueue(id, (fraction) => card.progress(done, ids.size, fraction));
        failures = 0;
        updated += 1;
        shown.forEach((p) => mark(p, 'saved'));
      } catch (err) {
        failures += 1;
        console.error('[donmai-save]', err);
        shown.forEach((p) => mark(p, 'failed'));
        notify(`Update of post #${id} failed: ${err.message}`);
      }
      card.progress(++done, ids.size);
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
    card.finish(updated === ids.size
      ? `Updated ${updated} of ${ids.size}.`
      : `Updated ${updated} of ${ids.size}. The rest will be offered again.`);
  }

  updateOutdated();

  // ---- Button on the post page ----

  if (!pagePostId) return;

  const button = document.createElement('button');
  button.type = 'button';
  button.id = 'donmai-save-button';
  button.style.cssText = 'background:#0075f8;border:0;border-radius:4px;margin:4px 0;'
    + 'padding:4px 16px;font:inherit;font-weight:bold;color:#fff;cursor:pointer;text-align:left;';

  function show(text, title = '') {
    button.textContent = text;
    button.title = title;
  }

  let saving = false;

  button.addEventListener('click', async () => {
    if (saving) return;
    saving = true;
    button.disabled = true;
    button.style.cursor = 'progress';
    show('Saving…');
    try {
      await enqueue(pagePostId);
      show('Saved', 'Click to save again');
    } catch (e) {
      console.error('[donmai-save]', e);
      show(`Failed: ${e.message}`, 'Click to retry');
    } finally {
      saving = false;
      button.disabled = false;
      button.style.cursor = 'pointer';
    }
  });

  if (GM_getValue(savedKey(pagePostId), false)) show('Saved', 'Click to save again');
  else show('Save');

  const sidebar = document.querySelector('#sidebar');
  if (sidebar) {
    button.style.cssText += 'display:block;width:100%;text-align:center;margin:0 0 12px;';
    sidebar.prepend(button);
  } else {
    // Fallback if the page layout changes.
    button.style.cssText += 'position:fixed;right:16px;bottom:16px;z-index:9999;max-width:320px;';
    document.body.append(button);
  }
})();
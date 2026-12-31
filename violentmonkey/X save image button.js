// ==UserScript==
// @name         X save image button
// @namespace    donmai-library
// @version      2.1.0
// @description  Replaces Grok's "Edit image" button with a save button: original image and metadata JSON into donmai-library/inbox
// @match        *://x.com/*
// @match        *://twitter.com/*
// @connect      pbs.twimg.com
// @grant        GM_download
// @grant        GM_getValue
// @grant        GM_setValue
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

  const SCHEMA = 4;
  const SITE = 'x.com';
  const INBOX = 'donmai-library/inbox/';
  const FILE_TIMEOUT_MS = 10 * 60 * 1000;
  const JSON_TIMEOUT_MS = 60 * 1000;

  const PHOTO = '[data-testid="tweetPhoto"]';
  const savedKey = (postId, index) => `x:${postId}:${index}`;

  // ---- Reading the page ----

  // Text with emoji <img alt> restored and <br> as newlines.
  function readText(node) {
    let out = '';
    for (const child of node.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) out += child.textContent;
      else if (child.tagName === 'IMG') out += child.alt || '';
      else if (child.tagName === 'BR') out += '\n';
      else out += readText(child);
    }
    return out;
  }

  // The post that owns a photo: the article itself, or a quoted post inside it.
  function postContainer(photo) {
    const article = photo.closest('article');
    if (!article) throw new Error('photo is not inside a post');
    const quote = photo.closest('div[role="link"]');
    return quote && quote !== article && article.contains(quote)
      && quote.querySelector('[data-testid="User-Name"]') ? quote : article;
  }

  // Only elements that belong to this post, not to a quote nested in it.
  function scoped(container, selector) {
    const isQuote = container.matches('div[role="link"]');
    return [...container.querySelectorAll(selector)].filter((el) => {
      const nearest = el.closest('div[role="link"]');
      return isQuote ? nearest === container : !nearest || !container.contains(nearest);
    });
  }

  function collect(photo) {
    // The photo link is the reliable source of account, post id and image number.
    const href = photo.closest('a[href*="/photo/"]')?.getAttribute('href') ?? '';
    const m = href.match(/^\/([^/]+)\/status\/(\d+)\/photo\/(\d+)/);
    if (!m) throw new Error('photo link not found');
    const [, handle, postId, indexText] = m;
    const index = Number(indexText);

    const img = photo.querySelector('img');
    if (!img?.src) throw new Error('image element not found');
    const src = new URL(img.src);
    const media = src.pathname.match(/^\/media\/([\w-]+)(?:\.(\w+))?/);
    if (!media) throw new Error('unexpected image URL');
    const format = src.searchParams.get('format') || media[2] || 'jpg';
    if (!/^[a-z0-9]+$/i.test(format)) throw new Error('unexpected image format');
    const mediaUrl = `https://pbs.twimg.com/media/${media[1]}?format=${format}&name=orig`;

    const container = postContainer(photo);

    const userName = scoped(container, '[data-testid="User-Name"]')[0];
    const nameEl = userName?.firstElementChild;
    const name = (nameEl ? readText(nameEl) : '').trim();

    const textEl = scoped(container, '[data-testid="tweetText"]')[0];
    const text = textEl ? readText(textEl).trim() : '';
    const tags = textEl
      ? [...textEl.querySelectorAll('a[href^="/hashtag/"]')]
          .map((a) => a.textContent.trim().replace(/^[#＃]/, ''))
          .filter(Boolean)
      : [];
    const truncated = scoped(container, '[data-testid="tweet-text-show-more-link"]').length > 0;

    const postedAt = scoped(container, 'time[datetime]')[0]?.getAttribute('datetime') ?? null;

    const url = `https://x.com/${handle}/status/${postId}`;
    const file = `${postId}_${index}.${format}`;
    return {
      key: savedKey(postId, index),
      mediaUrl,
      file,
      metadata: {
        schema: SCHEMA,
        site: SITE,
        post_id: postId, // string: ids exceed Number.MAX_SAFE_INTEGER
        image_index: index,
        file,
        title: text.split(/\r?\n/)[0] ?? '',
        url,
        image_page_url: `${url}/photo/${index}`,
        media_url: mediaUrl,
        account: { handle, name },
        text,
        text_truncated: truncated, // timeline view cuts long posts; the post's own page has it all
        tags,
        posted_at: postedAt,
        saved_at: null, // set just before the JSON is written
        user: { favorite: false, stars: null, tags: [], note: '' },
      },
    };
  }

  // ---- Download ----

  function download(url, filename, timeout) {
    return new Promise((resolve, reject) => {
      const fail = (reason) => reject(new Error(`${filename}: ${reason}`));
      GM_download({
        url,
        name: INBOX + filename,
        saveAs: false,
        conflictAction: 'overwrite',
        timeout,
        onload: () => resolve(),
        onerror: (e) => {
          const code = e?.error || 'unknown error';
          const details = e?.details?.current || e?.details;
          fail([code, typeof details === 'string' ? details : ''].filter(Boolean).join(', '));
        },
        ontimeout: () => fail('timed out'),
        onabort: () => fail('download cancelled or interrupted'),
      });
    });
  }

  async function save({ mediaUrl, file, metadata }) {
    // Other modes drop the folder and leave loose files in Downloads.
    if (GM_info.downloadMode !== 'browser') {
      throw new Error('turn on the browser download API in your userscript manager, then reload');
    }
    await download(mediaUrl, file, FILE_TIMEOUT_MS);

    // The JSON marks the pair as ready, so it is written only after the image.
    metadata.saved_at = new Date().toISOString();
    const blobUrl = URL.createObjectURL(new Blob(
      [JSON.stringify(metadata, null, 2)],
      { type: 'application/json' },
    ));
    try {
      await download(blobUrl, file.replace(/\.[^.]+$/, '.json'), JSON_TIMEOUT_MS);
    } finally {
      setTimeout(() => URL.revokeObjectURL(blobUrl), 10000);
    }
  }

  // ---- Queue ----

  let queue = Promise.resolve();
  const pending = new Map();
  const warnOnLeave = (e) => {
    e.preventDefault();
    e.returnValue = '';
  };

  function enqueue(info) {
    if (pending.has(info.key)) return pending.get(info.key);
    if (!pending.size) window.addEventListener('beforeunload', warnOnLeave);
    const job = queue
      .then(() => save(info))
      .then(() => GM_setValue(info.key, SCHEMA))
      .finally(() => {
        pending.delete(info.key);
        if (!pending.size) window.removeEventListener('beforeunload', warnOnLeave);
      });
    pending.set(info.key, job);
    queue = job.catch(() => {});
    return job;
  }

  // ---- Buttons ----

  const ICONS = {
    idle: '<svg viewBox="0 0 24 24" width="20" height="20" fill="currentColor" aria-hidden="true">'
      + '<path d="M11 3h2v9.17l3.59-3.58L18 10l-6 6-6-6 1.41-1.41L11 12.17V3zM5 19h14v2H5z"/></svg>',
    saving: '<span style="font:bold 16px/1 sans-serif">…</span>',
    saved: '<span style="font:bold 16px/1 sans-serif;color:#4ade80">✓</span>',
    failed: '<span style="font:bold 16px/1 sans-serif;color:#f87171">✕</span>',
  };
  const TITLES = {
    idle: 'Save image', saving: 'Saving…', saved: 'Saved. Click to save again', failed: 'Failed. Click to retry',
  };

  function setState(btn, state) {
    btn._slot.innerHTML = ICONS[state];
    btn.setAttribute('aria-label', TITLES[state]);
    btn.title = TITLES[state];
    btn.dataset.state = state;
  }

  function notify(text) {
    const note = document.createElement('div');
    note.textContent = text;
    note.style.cssText = 'position:fixed;left:16px;bottom:16px;z-index:9999;max-width:420px;'
      + 'padding:8px 14px;border-radius:6px;background:#d9363e;color:#fff;';
    document.body.append(note);
    setTimeout(() => note.remove(), 8000);
  }

  async function onClick(e, btn, photo) {
    e.preventDefault();
    e.stopPropagation(); // keep X from opening the photo viewer
    if (btn.dataset.state === 'saving') return;
    setState(btn, 'saving');
    try {
      await enqueue(collect(photo));
      setState(btn, 'saved');
    } catch (err) {
      console.error('[x-save]', err);
      setState(btn, 'failed');
      notify(`Save failed: ${err.message}`);
    }
  }

  function initialState(photo) {
    try {
      return GM_getValue(collect(photo).key, false) ? 'saved' : 'idle';
    } catch {
      return 'idle';
    }
  }

  // Smallest ancestor of the photo that holds only this photo (not the header, not other photos).
  function photoGroup(photo) {
    let node = photo;
    while (node.parentElement && !node.parentElement.matches('article')) {
      const parent = node.parentElement;
      if (parent.querySelectorAll(PHOTO).length !== 1) break;
      if (parent.querySelector('[data-testid="User-Name"]')) break;
      node = parent;
    }
    return node;
  }

  // Grok's "Edit image" link comes and goes, so hide it with CSS instead of tracking it.
  const style = document.createElement('style');
  style.textContent = 'a[href*="/i/grok-redirect"][aria-label="Edit image"]{display:none!important}';
  document.documentElement.append(style);

  const BUTTON_CSS = 'position:absolute;right:8px;bottom:8px;z-index:5;width:34px;height:34px;'
    + 'box-sizing:border-box;border:1px solid rgba(0,0,0,1);border-radius:50%;display:flex;'
    + 'align-items:center;justify-content:center;cursor:pointer;color:#fff;'
    + 'background:rgba(15,20,25,.75);backdrop-filter:blur(4px);';

  function makeButton(group, photo) {
    const btn = document.createElement('div');
    btn.setAttribute('role', 'button');
    btn.tabIndex = 0;
    btn.className = 'xsave-btn';
    btn.style.cssText = BUTTON_CSS;
    if (getComputedStyle(group).position === 'static') group.style.position = 'relative';
    btn._slot = btn;
    btn.addEventListener('click', (e) => onClick(e, btn, photo), true);
    btn.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') onClick(e, btn, photo);
    });
    setState(btn, initialState(photo));
    group.append(btn);
  }

  // Image photos only: videos share the tweetPhoto wrapper but have no /photo/ link.
  const isImagePhoto = (photo) => Boolean(
    photo.querySelector('img[src*="pbs.twimg.com/media/"]')
    && photo.closest('a[href*="/photo/"]'),
  );

  function scan() {
    for (const photo of document.querySelectorAll(PHOTO)) {
      if (!isImagePhoto(photo)) continue;
      const group = photoGroup(photo);
      if (!group.querySelector('.xsave-btn')) makeButton(group, photo);
    }
  }

  let scheduled = false;
  new MutationObserver(() => {
    if (scheduled) return;
    scheduled = true;
    setTimeout(() => {
      scheduled = false;
      scan();
    }, 300);
  }).observe(document.body, { childList: true, subtree: true });
  scan();
})();

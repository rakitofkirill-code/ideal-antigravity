/* Ideal Antigravity — Clean-Room Local File UX, Dark Icon Context Menu, @path Chips & QuickLook (MIT)
 * Original clean-room implementation for Antigravity 2.40.0+ addressing all 4 core UX gaps:
 *  1. Dark Antigravity-native icon right-click menu on EVERY local file pill (`[data-uri]`, `.inline-pill`, attachments, changed files)
 *  2. >20 MiB / binary / Alt-drop @path chips + 1 GB+ in-pane Range 206 video/media streaming
 *  3. Subagent-tab image click -> QuickLook lightbox (zoom-to-cursor, pan, gallery <-/->, hover thumbnails, Esc return)
 */
const TWENTY_MIB = 20 * 1024 * 1024;
const MEDIA_EXT_RE = /\.(png|jpe?g|gif|webp|bmp|svg|ico|avif|mp4|webm|mov|mkv|avi|m4v|mp3|wav|ogg|flac|m4a|pdf)$/i;
const VIDEO_EXT_RE = /\.(mp4|webm|mov|mkv|avi|m4v)$/i;
const BINARY_DROP_EXTS = new Set([
  'exe', 'dll', 'bin', 'iso', 'zip', '7z', 'rar', 'tar', 'gz',
  'mkv', 'avi', 'mov', 'mp4', 'webm', 'm4v', 'flac', 'wav', 'mp3',
  'psd', 'blend', 'fbx', 'obj', 'glb', 'gltf', 'sqlite', 'db', 'apk', 'dmg', 'msi',
]);

let active = false;
let quickLookOverlay = null;
let quickLookToken = null;
let quickLookCleanups = [];
let quickLookSeq = 0;
let quickLookReturnFocus = null;
let quickLookGallery = [];
let quickLookIndex = 0;
let bypassSubagentClick = false;
let contextMenuEl = null;
let contextMenuCleanups = [];
let hoverCard = null;
let hoverTimer = null;
let hoverToken = null;
let hoverSeq = 0;
let activeHoverEl = null;
let activeHoverKey = null;
let unregisterMenu = null;

function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatDuration(secs) {
  if (!Number.isFinite(secs) || secs <= 0) return '';
  const total = Math.round(secs);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, '0')}`;
}

function normalizeLocalFilePath(raw) {
  if (!raw || typeof raw !== 'string') return null;
  let s = raw.trim();
  if (s.startsWith('@')) s = s.slice(1).trim();
  if (s.length >= 2 && s.startsWith('"') && s.endsWith('"')) s = s.slice(1, -1).trim();
  // Strip line-range fragments (`#L10-L20`) and query params on file:// URIs
  if (/^file:\/\//i.test(s)) {
    const hashIdx = s.indexOf('#');
    if (hashIdx > 7) s = s.slice(0, hashIdx);
    const qIdx = s.indexOf('?');
    if (qIdx > 7) s = s.slice(0, qIdx);
    try {
      const u = new URL(s);
      const decodedPath = decodeURIComponent(u.pathname || '');
      if (u.hostname && u.hostname.toLowerCase() !== 'localhost') {
        s = `\\\\${u.hostname}${decodedPath.replace(/\//g, '\\')}`;
      } else {
        s = decodedPath;
      }
    } catch {
      let rest = s.replace(/^file:\/\//i, '').replace(/^localhost\//i, '/');
      try { s = decodeURIComponent(rest); } catch { s = rest; }
    }
  } else if (/^[\\/][a-zA-Z]%3[aA]/.test(s)) {
    try { s = decodeURIComponent(s); } catch {}
  }

  if (/^[\\/][a-zA-Z]:/.test(s)) s = s.slice(1);
  if (s.startsWith('\\\\?\\UNC\\')) s = '\\\\' + s.slice(8);
  else if (s.startsWith('\\\\?\\')) s = s.slice(4);

  if (/^[a-zA-Z]:[\\/]/.test(s) || s.startsWith('\\\\')) {
    return s.replace(/\//g, '\\');
  }
  return null;
}

function resolveMaybeRelativePath(candidate) {
  const abs = normalizeLocalFilePath(candidate);
  if (abs) return abs;
  if (!candidate || typeof candidate !== 'string') return null;
  const trimmed = candidate.trim().replace(/^@/, '').replace(/^["']|["']$/g, '');
  if (
    !trimmed ||
    trimmed.length > 260 ||
    /^(https?|data|blob|mailto|javascript|plugin|conversation):/i.test(trimmed) ||
    /\s{2,}|\n/.test(trimmed)
  ) {
    return null;
  }
  const wsRoot = registry.getActiveWorkspaceRoot?.();
  if (!wsRoot || !/^[\w .@()/-]+\.[a-zA-Z0-9]{1,10}$/.test(trimmed)) return null;
  const normRoot = normalizeLocalFilePath(wsRoot);
  if (!normRoot) return null;
  const cleanRel = trimmed.replace(/^\.?\//, '').replace(/\//g, '\\');
  return `${normRoot.replace(/\\+$/, '')}\\${cleanRel}`;
}

function readFiberFilePath(el) {
  if (!el || !(el instanceof Element)) return null;
  const fk = Object.keys(el).find((k) => k.startsWith('__reactFiber$'));
  if (!fk) return null;
  let fiber = el[fk];
  for (let depth = 0; depth < 8 && fiber; depth++) {
    const props = fiber.memoizedProps || fiber.pendingProps;
    if (props && typeof props === 'object') {
      const candidates = [
        props['data-uri'],
        props.fileUri,
        props.uri,
        props.href,
        props.filePath,
        props.fsPath,
        props.path,
        props.sourceUri,
        props.uri?.fsPath,
        props.uri?.path,
        props.file?.path,
      ];
      for (const c of candidates) {
        if (typeof c === 'string') {
          const norm = normalizeLocalFilePath(c);
          if (norm) return norm;
        }
      }
    }
    fiber = fiber.return;
  }
  return null;
}

const FILE_CHIP_SELECTOR = [
  '[data-uri]',
  '.inline-pill',
  '[data-ideal-file-path]',
  '[data-file-path]',
  '[data-path]',
  'a[href^="file://"]',
  '.ideal-file-chip',
  '[data-testid="chat-mention-chip"]',
  '[data-testid="user-message-document-chip"]',
  '[data-testid="session-delivery-chip"]',
  '[data-testid="input-attachment"]',
  '[data-testid="attached-context-pill"]',
  '[data-testid="media-link-preview-tile"]',
  '[data-testid="image-strip-tile"]',
  '[data-testid="feed-image-preview-trigger"]',
  '[data-testid="browser-subagent-step-media"]',
].join(', ');

function findFileChipAndPath(target) {
  if (!target || !(target instanceof Element)) return null;
  if (target.closest('#ideal-studio-modal, #ideal-agy-quicklook, #ideal-codex-profile-panel, #ideal-file-context-menu')) {
    return null;
  }

  const chip = target.closest(FILE_CHIP_SELECTOR);
  if (chip) {
    const candidates = [
      chip.getAttribute('data-uri'),
      chip.getAttribute('data-ideal-file-path'),
      chip.getAttribute('data-file-path'),
      chip.getAttribute('data-path'),
      chip.getAttribute('href'),
      chip.closest('[data-uri]')?.getAttribute('data-uri'),
      chip.closest('a[href^="file://"]')?.getAttribute('href'),
      chip.getAttribute('title'),
      chip.querySelector('[data-uri]')?.getAttribute('data-uri'),
      chip.querySelector('a[href^="file://"]')?.getAttribute('href'),
      (chip.textContent || '').trim(),
    ];
    for (const c of candidates) {
      const norm = normalizeLocalFilePath(c);
      if (norm) return { element: chip, path: norm };
    }
    const fromFiber = readFiberFilePath(chip) || readFiberFilePath(target);
    if (fromFiber) return { element: chip, path: fromFiber };
    for (const c of candidates) {
      const rel = resolveMaybeRelativePath(c);
      if (rel) return { element: chip, path: rel };
    }
  }

  // Changed-files card rows in Antigravity 2.40.0
  const changedCard = target.closest('[data-testid="changed-files-card"]');
  if (changedCard) {
    const row = target.closest('button, a, [role="button"], li, div');
    if (row && row !== changedCard) {
      const fromFiber = readFiberFilePath(row);
      if (fromFiber) return { element: row, path: fromFiber };
      const cand = row.getAttribute('data-uri') || row.getAttribute('title') || (row.textContent || '').trim();
      const resolved = resolveMaybeRelativePath(cand);
      if (resolved) return { element: row, path: resolved };
    }
  }

  // Compact leaf text or inline `<code>` carrying a local path
  if (!target.children.length || target.tagName === 'CODE') {
    const text = (target.textContent || '').trim();
    if (text.length >= 4 && text.length <= 320) {
      const norm = normalizeLocalFilePath(text);
      if (norm) return { element: target, path: norm };
    }
  }
  return null;
}

function buildMetadataSummary(meta) {
  const parts = [formatBytes(meta.size)];
  if (meta.width && meta.height) parts.push(`${meta.width}×${meta.height}`);
  if (meta.durationSecs) parts.push(formatDuration(meta.durationSecs));
  return parts.join(' · ');
}

function showMiniToast(text) {
  const existing = document.getElementById('ideal-agy-copy-toast');
  if (existing) existing.remove();
  const t = document.createElement('div');
  t.id = 'ideal-agy-copy-toast';
  t.setAttribute('data-ideal-no-translate', '1');
  t.textContent = text;
  Object.assign(t.style, {
    position: 'fixed',
    bottom: '22px',
    left: '50%',
    transform: 'translateX(-50%)',
    zIndex: '100004',
    background: '#1e1e21',
    color: '#f0f0f2',
    border: '1px solid rgba(255,255,255,0.12)',
    borderRadius: '8px',
    padding: '6px 12px',
    fontSize: '12px',
    fontWeight: '500',
    boxShadow: '0 8px 24px rgba(0,0,0,0.45)',
    pointerEvents: 'none',
  });
  document.body.appendChild(t);
  setTimeout(() => t.remove(), 1700);
}

function insertTextIntoActiveComposer(text) {
  const activeEl = document.activeElement;
  const composer =
    (activeEl && (activeEl.matches('textarea, [contenteditable="true"]') ? activeEl : null)) ||
    document.querySelector('[contenteditable="true"][role="textbox"]') ||
    document.querySelector('textarea:not(#ideal-studio-modal textarea)');
  if (!composer) return false;

  composer.focus();
  if (composer.tagName === 'TEXTAREA' || composer.tagName === 'INPUT') {
    const start = composer.selectionStart ?? composer.value.length;
    const end = composer.selectionEnd ?? start;
    const next = composer.value.slice(0, start) + text + composer.value.slice(end);
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')?.set;
    if (setter) setter.call(composer, next);
    else composer.value = next;
    composer.selectionStart = composer.selectionEnd = start + text.length;
    composer.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  }

  try {
    document.execCommand('insertText', false, text);
    return true;
  } catch {
    composer.textContent = (composer.textContent || '') + text;
    composer.dispatchEvent(new InputEvent('input', { bubbles: true, data: text }));
    return true;
  }
}

function showMetadataChipToast(probes) {
  const barId = 'ideal-agy-drop-chips-bar';
  let bar = document.getElementById(barId);
  if (!bar) {
    bar = document.createElement('div');
    bar.id = barId;
    bar.setAttribute('data-ideal-no-translate', '1');
    Object.assign(bar.style, {
      position: 'fixed',
      bottom: '54px',
      right: '16px',
      zIndex: '99992',
      display: 'flex',
      flexDirection: 'column',
      gap: '6px',
      maxWidth: '380px',
    });
    document.body.appendChild(bar);
  }

  for (const meta of probes) {
    const chip = document.createElement('div');
    chip.className = 'ideal-file-chip';
    chip.setAttribute('data-ideal-file-path', meta.path);
    chip.setAttribute('data-ideal-no-translate', '1');
    Object.assign(chip.style, {
      background: 'rgba(24, 24, 26, 0.96)',
      color: '#efefef',
      border: '1px solid rgba(255, 255, 255, 0.12)',
      borderRadius: '10px',
      padding: '8px 12px',
      fontSize: '12px',
      display: 'flex',
      alignItems: 'center',
      justifyContent: 'space-between',
      gap: '12px',
      boxShadow: '0 10px 28px rgba(0,0,0,0.48)',
      cursor: 'pointer',
      backdropFilter: 'blur(10px)',
    });
    const info = document.createElement('div');
    info.style.minWidth = '0';
    const title = document.createElement('div');
    title.style.fontWeight = '500';
    title.style.overflow = 'hidden';
    title.style.textOverflow = 'ellipsis';
    title.style.whiteSpace = 'nowrap';
    title.textContent = `@${meta.name}`;
    const sub = document.createElement('div');
    sub.style.color = '#8e8e8e';
    sub.style.fontSize = '11px';
    sub.style.fontVariantNumeric = 'tabular-nums';
    sub.textContent = buildMetadataSummary(meta);
    info.append(title, sub);

    const previewBtn = document.createElement('button');
    previewBtn.type = 'button';
    previewBtn.textContent = 'QuickLook';
    Object.assign(previewBtn.style, {
      background: '#ececec',
      color: '#141414',
      border: 'none',
      borderRadius: '6px',
      padding: '4px 10px',
      fontSize: '11.5px',
      fontWeight: '500',
      cursor: 'pointer',
      flexShrink: '0',
    });
    previewBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      openQuickLook(meta.path);
    });

    chip.append(info, previewBtn);
    bar.appendChild(chip);

    setTimeout(() => {
      chip.remove();
      if (bar && !bar.childElementCount) bar.remove();
    }, 9000);
  }
}

// --- 1. >20 MiB / Binary / Alt-Drop Interception ---
function handleDropIntercept(ev, files) {
  if (!active || !files || !files.length) return false;
  const altHeld = !!ev.altKey;
  const resolvedPaths = files.map((f) => window.electronNative?.getPathForFile?.(f) || f.path || '');
  if (!resolvedPaths.some(Boolean)) return false;

  const shouldIntercept =
    altHeld ||
    files.some((f) => f.size > TWENTY_MIB) ||
    files.some((f) => BINARY_DROP_EXTS.has((f.name.split('.').pop() || '').toLowerCase()));

  if (!shouldIntercept) return false;

  Promise.all(
    resolvedPaths.filter(Boolean).map((p) => registry.invoke('ideal:probe-file', p).catch(() => null))
  ).then((results) => {
    const probes = results.filter(Boolean);
    if (!probes.length) return;
    const mentionText = probes
      .map((m) => (m.path.includes(' ') ? `@"${m.path}" ` : `@${m.path} `))
      .join('');
    insertTextIntoActiveComposer(mentionText);
    showMetadataChipToast(probes);
  });

  return true;
}

// --- 2. Clean-Room Streaming QuickLook Lightbox (Zoom-to-Cursor, Pan, Gallery <- / ->, Esc Return) ---
function mkQlBtn(label, onClick, primary = false) {
  const b = document.createElement('button');
  b.type = 'button';
  b.textContent = label;
  Object.assign(b.style, {
    background: primary ? '#ececec' : '#252525',
    color: primary ? '#141414' : '#e5e5e5',
    border: primary ? '1px solid #ececec' : '1px solid rgba(255,255,255,0.1)',
    borderRadius: '7px',
    height: '28px',
    padding: '0 10px',
    fontSize: '12px',
    fontWeight: '500',
    cursor: 'pointer',
    whiteSpace: 'nowrap',
  });
  b.addEventListener('click', onClick);
  return b;
}

async function openQuickLook(fileOrItem, galleryItems = null, startIndex = 0) {
  const prevFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  closeQuickLook(false);
  quickLookReturnFocus = prevFocus;

  if (Array.isArray(galleryItems) && galleryItems.length > 0) {
    quickLookGallery = galleryItems;
    quickLookIndex = Math.max(0, Math.min(galleryItems.length - 1, startIndex));
  } else {
    const item =
      typeof fileOrItem === 'string'
        ? { kind: 'file', path: fileOrItem, title: fileOrItem.split(/[\\/]/).pop() || fileOrItem }
        : fileOrItem;
    quickLookGallery = item ? [item] : [];
    quickLookIndex = 0;
  }

  if (!quickLookGallery.length) return;
  await renderQuickLookItem(quickLookIndex);
}

async function renderQuickLookItem(index) {
  for (const fn of quickLookCleanups) {
    try { fn(); } catch {}
  }
  quickLookCleanups = [];
  if (quickLookToken) {
    registry.invoke('ideal:revoke-stream', quickLookToken).catch(() => {});
    quickLookToken = null;
  }

  const seq = ++quickLookSeq;
  quickLookIndex = ((index % quickLookGallery.length) + quickLookGallery.length) % quickLookGallery.length;
  const item = quickLookGallery[quickLookIndex];
  const isRu = (registry.getSettings()?.language || 'ru') === 'ru';

  let url = item.url || '';
  let mime = item.mime || '';
  let probe = null;
  let size = 0;
  const filePath = item.path || '';

  if (filePath) {
    const [minted, probed] = await Promise.all([
      registry.invoke('ideal:mint-preview', filePath).catch(() => null),
      registry.invoke('ideal:probe-file', filePath).catch(() => null),
    ]);
    if (!active || seq !== quickLookSeq) {
      if (minted?.token) registry.invoke('ideal:revoke-stream', minted.token).catch(() => {});
      return;
    }
    if (!minted?.url) return;
    quickLookToken = minted.token;
    url = minted.url;
    mime = minted.mime || probed?.mime || '';
    probe = probed;
    size = minted.size || probed?.size || 0;
  } else if (url) {
    if (!mime) mime = VIDEO_EXT_RE.test(url) ? 'video/mp4' : 'image/png';
  } else {
    return;
  }

  if (quickLookOverlay) quickLookOverlay.remove();

  const overlay = document.createElement('div');
  overlay.id = 'ideal-agy-quicklook';
  overlay.setAttribute('data-ideal-no-translate', '1');
  Object.assign(overlay.style, {
    position: 'fixed',
    inset: '0',
    zIndex: '100000',
    background: 'rgba(10, 10, 10, 0.88)',
    backdropFilter: 'blur(12px)',
    display: 'flex',
    flexDirection: 'column',
    color: '#efefef',
    fontFamily: '"Segoe UI", system-ui, -apple-system, sans-serif',
  });

  const header = document.createElement('div');
  Object.assign(header.style, {
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: '12px',
    padding: '10px 16px',
    borderBottom: '1px solid rgba(255, 255, 255, 0.08)',
    background: '#161616',
  });

  const titleBox = document.createElement('div');
  titleBox.style.minWidth = '0';
  const titleEl = document.createElement('div');
  titleEl.style.fontWeight = '500';
  titleEl.style.fontSize = '13px';
  titleEl.style.overflow = 'hidden';
  titleEl.style.textOverflow = 'ellipsis';
  titleEl.style.whiteSpace = 'nowrap';
  const galleryTag = quickLookGallery.length > 1 ? ` (${quickLookIndex + 1} / ${quickLookGallery.length})` : '';
  titleEl.textContent = (probe?.name || item.title || filePath.split(/[\\/]/).pop() || 'Preview') + galleryTag;

  const metaEl = document.createElement('div');
  metaEl.style.fontSize = '11.5px';
  metaEl.style.color = '#8e8e8e';
  metaEl.style.fontVariantNumeric = 'tabular-nums';
  metaEl.textContent = probe ? `${buildMetadataSummary(probe)} · ${probe.mime}` : mime;
  titleBox.append(titleEl, metaEl);

  const actions = document.createElement('div');
  Object.assign(actions.style, { display: 'flex', alignItems: 'center', gap: '8px', flexShrink: '0' });

  const zoomBadge = document.createElement('span');
  Object.assign(zoomBadge.style, {
    fontSize: '11.5px',
    color: '#a3a3a3',
    fontVariantNumeric: 'tabular-nums',
    minWidth: '40px',
    textAlign: 'right',
    display: 'none',
  });
  actions.appendChild(zoomBadge);

  if (quickLookGallery.length > 1) {
    actions.appendChild(mkQlBtn('←', () => renderQuickLookItem(quickLookIndex - 1)));
    actions.appendChild(mkQlBtn('→', () => renderQuickLookItem(quickLookIndex + 1)));
  }
  if (filePath) {
    actions.appendChild(
      mkQlBtn(isRu ? 'Проводник' : 'Explorer', () => registry.invoke('shell:reveal-in-file-picker', filePath))
    );
    actions.appendChild(
      mkQlBtn(isRu ? 'Открыть' : 'Open', () => registry.invoke('ideal:open-local-file', filePath))
    );
  }
  actions.appendChild(mkQlBtn(isRu ? 'Закрыть (Esc)' : 'Close (Esc)', () => closeQuickLook(true)));
  header.append(titleBox, actions);

  const stage = document.createElement('div');
  Object.assign(stage.style, {
    flex: '1',
    position: 'relative',
    overflow: 'hidden',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    padding: '16px',
  });

  if (mime.startsWith('image/')) {
    let scale = 1;
    let tx = 0;
    let ty = 0;
    let dragging = false;
    let lastX = 0;
    let lastY = 0;

    zoomBadge.style.display = 'inline-block';
    zoomBadge.textContent = '100%';

    const img = document.createElement('img');
    img.src = url;
    img.draggable = false;
    Object.assign(img.style, {
      maxWidth: '92%',
      maxHeight: '92%',
      objectFit: 'contain',
      cursor: 'grab',
      transformOrigin: 'center center',
      borderRadius: '6px',
      boxShadow: '0 14px 44px rgba(0,0,0,0.55)',
    });
    const updateTransform = () => {
      img.style.transform = `translate(${tx}px, ${ty}px) scale(${scale})`;
      zoomBadge.textContent = `${Math.round(scale * 100)}%`;
    };
    const resetZoom = () => {
      scale = 1;
      tx = 0;
      ty = 0;
      updateTransform();
    };
    actions.insertBefore(mkQlBtn('1:1', resetZoom), actions.lastChild);

    stage.addEventListener(
      'wheel',
      (e) => {
        e.preventDefault();
        const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
        const nextScale = Math.min(12, Math.max(0.2, scale * factor));
        const rect = stage.getBoundingClientRect();
        const cx = e.clientX - (rect.left + rect.width / 2);
        const cy = e.clientY - (rect.top + rect.height / 2);
        const ratio = nextScale / scale;
        tx = cx - (cx - tx) * ratio;
        ty = cy - (cy - ty) * ratio;
        scale = nextScale;
        updateTransform();
      },
      { passive: false }
    );
    img.addEventListener('mousedown', (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      dragging = true;
      lastX = e.clientX;
      lastY = e.clientY;
      img.style.cursor = 'grabbing';
    });
    const onMouseMove = (e) => {
      if (!dragging) return;
      tx += e.clientX - lastX;
      ty += e.clientY - lastY;
      lastX = e.clientX;
      lastY = e.clientY;
      updateTransform();
    };
    const onMouseUp = () => {
      dragging = false;
      img.style.cursor = 'grab';
    };
    window.addEventListener('mousemove', onMouseMove);
    window.addEventListener('mouseup', onMouseUp);
    window.addEventListener('blur', onMouseUp);
    quickLookCleanups.push(() => {
      window.removeEventListener('mousemove', onMouseMove);
      window.removeEventListener('mouseup', onMouseUp);
      window.removeEventListener('blur', onMouseUp);
    });
    img.addEventListener('dblclick', resetZoom);
    stage.appendChild(img);
  } else if (mime.startsWith('video/')) {
    const video = document.createElement('video');
    video.src = url;
    video.controls = true;
    video.autoplay = true;
    video.preload = 'metadata';
    Object.assign(video.style, {
      maxWidth: '94%',
      maxHeight: '90%',
      borderRadius: '8px',
      background: '#000',
      boxShadow: '0 16px 48px rgba(0,0,0,0.6)',
    });
    stage.appendChild(video);
  } else if (mime.startsWith('audio/')) {
    const audio = document.createElement('audio');
    audio.src = url;
    audio.controls = true;
    audio.autoplay = true;
    audio.style.width = 'min(540px, 90%)';
    stage.appendChild(audio);
  } else if (mime === 'application/pdf') {
    const frame = document.createElement('iframe');
    frame.src = url;
    Object.assign(frame.style, {
      width: '92%',
      height: '92%',
      border: '1px solid rgba(255,255,255,0.12)',
      borderRadius: '8px',
      background: '#fff',
    });
    stage.appendChild(frame);
  } else {
    const pre = document.createElement('pre');
    Object.assign(pre.style, {
      width: '90%',
      height: '90%',
      overflow: 'auto',
      padding: '16px',
      background: '#141414',
      borderRadius: '10px',
      border: '1px solid rgba(255,255,255,0.09)',
      fontSize: '12px',
      lineHeight: '1.5',
      whiteSpace: 'pre-wrap',
      wordBreak: 'break-word',
      color: '#e5e5e5',
    });
    pre.textContent = isRu ? 'Загрузка предпросмотра…' : 'Loading preview…';
    stage.appendChild(pre);
    fetch(url, { headers: { Range: 'bytes=0-131071' } })
      .then((r) => r.text())
      .then((txt) => {
        if (seq !== quickLookSeq) return;
        pre.textContent = txt + (size > 131072 ? '\n\n… (truncated at 128 KB in QuickLook)' : '');
      })
      .catch(() => {
        if (seq !== quickLookSeq) return;
        pre.textContent = isRu
          ? `Бинарный файл (${formatBytes(size)}). Используйте «Открыть» или «Проводник» выше.`
          : `Binary file (${formatBytes(size)}). Use Open or Explorer above.`;
      });
  }

  overlay.append(header, stage);
  overlay.addEventListener('click', (e) => {
    if (e.target === stage) closeQuickLook(true);
  });
  document.body.appendChild(overlay);
  quickLookOverlay = overlay;
}

function closeQuickLook(restoreFocus = true) {
  quickLookSeq++;
  for (const fn of quickLookCleanups) {
    try { fn(); } catch {}
  }
  quickLookCleanups = [];
  if (quickLookOverlay) {
    quickLookOverlay.remove();
    quickLookOverlay = null;
  }
  if (quickLookToken) {
    registry.invoke('ideal:revoke-stream', quickLookToken).catch(() => {});
    quickLookToken = null;
  }
  quickLookGallery = [];
  quickLookIndex = 0;
  if (restoreFocus && quickLookReturnFocus?.isConnected) {
    try { quickLookReturnFocus.focus({ preventScroll: true }); } catch {}
  }
  quickLookReturnFocus = null;
}

// --- 3. Subagent-Tab Image Click Interception (Keep Subagent Tab Alive + Open Lightbox Gallery) ---
function collectMediaGalleryInContainer(container) {
  const items = [];
  const seen = new Set();
  const candidates = container.querySelectorAll(
    '[data-uri], img[src], a[href^="file://"], [data-testid="image-strip-tile"], [data-testid="media-link-preview-tile"], [data-testid="feed-image-preview-trigger"], [data-testid="browser-subagent-step-media"]'
  );
  for (const node of candidates) {
    const hit = findFileChipAndPath(node);
    if (hit && MEDIA_EXT_RE.test(hit.path)) {
      const key = `file:${hit.path.toLowerCase()}`;
      if (!seen.has(key)) {
        seen.add(key);
        items.push({
          kind: 'file',
          path: hit.path,
          title: hit.path.split(/[\\/]/).pop() || hit.path,
          el: node,
        });
      }
      continue;
    }
    const img = node.tagName === 'IMG' ? node : node.querySelector('img[src]');
    if (img?.src && (img.naturalWidth >= 48 || img.clientWidth >= 48)) {
      const key = `url:${img.src}`;
      if (!seen.has(key)) {
        seen.add(key);
        items.push({
          kind: 'url',
          url: img.src,
          mime: 'image/png',
          title: img.alt || 'Image',
          el: node,
        });
      }
    }
  }
  return items;
}

function onSubagentMediaClick(ev) {
  if (!active || bypassSubagentClick || ev.button !== 0 || ev.ctrlKey || ev.metaKey || ev.shiftKey) return;
  const target = ev.target;
  if (!(target instanceof Element)) return;
  if (target.closest('#ideal-agy-quicklook, #ideal-studio-modal, #ideal-file-context-menu')) return;

  const subTab = target.closest(
    '[data-testid="subagent-tab-content"], [data-testid="subagent-tab-conversation"], [data-testid="subagent-tab-sidebar"]'
  );
  if (!subTab) return;

  const mediaTrigger = target.closest(
    '[data-uri], .inline-pill, img[src], [data-testid="image-strip-tile"], [data-testid="media-link-preview-tile"], [data-testid="feed-image-preview-trigger"], [data-testid="browser-subagent-step-media"], a[href^="file://"]'
  );
  if (!mediaTrigger) return;

  const fileHit = findFileChipAndPath(mediaTrigger);
  const img = mediaTrigger.tagName === 'IMG' ? mediaTrigger : mediaTrigger.querySelector('img[src]');

  const isMediaFile = !!(fileHit && MEDIA_EXT_RE.test(fileHit.path));
  const isRealImage = !!(img?.src && (img.naturalWidth >= 48 || img.clientWidth >= 48));
  if (!isMediaFile && !isRealImage) return;

  ev.preventDefault();
  ev.stopPropagation();
  ev.stopImmediatePropagation();

  const gallery = collectMediaGalleryInContainer(subTab);
  let idx = gallery.findIndex((it) => {
    if (isMediaFile && it.path && it.path.toLowerCase() === fileHit.path.toLowerCase()) return true;
    if (isRealImage && it.url && it.url === img.src) return true;
    return it.el === mediaTrigger || it.el?.contains(target);
  });
  if (idx < 0) {
    const single = isMediaFile
      ? { kind: 'file', path: fileHit.path, title: fileHit.path.split(/[\\/]/).pop() }
      : { kind: 'url', url: img.src, mime: 'image/png', title: img.alt || 'Image' };
    openQuickLook(single);
    return;
  }
  openQuickLook(null, gallery, idx);
}

// --- 4. Sleek Antigravity-Native Dark Icon Right-Click Context Menu ---
const MENU_ICONS = {
  open: '<path d="M9.5 2.5h4v4"/><path d="M7.5 8.5l6-6"/><path d="M12.5 9v3.5a1 1 0 0 1-1 1h-8a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1H7"/>',
  reveal: '<path d="M2.2 4.5a1.2 1.2 0 0 1 1.2-1.2h3l1.4 1.5h4.8a1.2 1.2 0 0 1 1.2 1.2v5.8a1.2 1.2 0 0 1-1.2 1.2H3.4a1.2 1.2 0 0 1-1.2-1.2z"/>',
  copyPath: '<rect x="5.5" y="5.5" width="8" height="8" rx="1.4"/><path d="M3.5 10.5H3a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1h6.5a1 1 0 0 1 1 1v.5"/>',
  copyRel: '<path d="M3.5 3v6a2 2 0 0 0 2 2h7"/><path d="M9.5 8l3 3-3 3"/>',
  sidebar: '<rect x="2" y="2.5" width="12" height="11" rx="1.6"/><path d="M9.5 2.5v11"/>',
  quicklook: '<path d="M1.8 8s2.4-4.2 6.2-4.2S14.2 8 14.2 8s-2.4 4.2-6.2 4.2S1.8 8 1.8 8z"/><circle cx="8" cy="8" r="1.9"/>',
  mention: '<circle cx="8" cy="8" r="2.4"/><path d="M10.4 8v1.1a1.5 1.5 0 0 0 3 0V8a5.4 5.4 0 1 0-2.1 4.3"/>',
};

function findProjectRootInPath(localPath, projectName) {
  if (!localPath || !projectName) return '';
  const target = projectName.trim().toLowerCase();
  if (!target) return '';
  const parts = localPath.replace(/\//g, '\\').split('\\');
  for (let i = parts.length - 1; i >= 1; i--) {
    if (parts[i].toLowerCase() === target) {
      return parts.slice(0, i + 1).join('\\');
    }
  }
  return '';
}

function resolveWorkspaceRootForFile(filePath) {
  const existing = registry.getActiveWorkspaceRoot?.() || '';
  if (existing) return existing;

  // Read active project folder name from Antigravity's header breadcrumb (`aria-label="Project: <name>"`)
  const projEl = document.querySelector('[aria-label^="Project: "], [aria-label^="Проект: "]');
  const rawLabel = projEl?.getAttribute('aria-label') || '';
  const projectName = rawLabel.replace(/^(Project|Проект):\s*/i, '').trim();
  if (!projectName) return '';

  const fromTarget = findProjectRootInPath(filePath, projectName);
  if (fromTarget) {
    registry.invoke('ideal:set-active-workspace', fromTarget).catch(() => {});
    return fromTarget;
  }

  // Fallback: inspect other file:// pills in the active conversation belonging to this project
  for (const el of document.querySelectorAll('[data-uri^="file://"], a[href^="file://"]')) {
    const uri = el.getAttribute('data-uri') || el.getAttribute('href') || '';
    const norm = normalizeLocalFilePath(uri);
    const hit = findProjectRootInPath(norm, projectName);
    if (hit) {
      registry.invoke('ideal:set-active-workspace', hit).catch(() => {});
      return hit;
    }
  }
  return '';
}

function closeFileContextMenu() {
  for (const fn of contextMenuCleanups) {
    try { fn(); } catch {}
  }
  contextMenuCleanups = [];
  if (contextMenuEl) {
    contextMenuEl.remove();
    contextMenuEl = null;
  }
}

function showDarkFileContextMenu(x, y, entries) {
  closeFileContextMenu();
  hideHoverCard();
  window.electronNative?.closeContextMenu?.().catch?.(() => {});

  const menu = document.createElement('div');
  menu.id = 'ideal-file-context-menu';
  menu.setAttribute('role', 'menu');
  menu.setAttribute('data-ideal-no-translate', '1');
  Object.assign(menu.style, {
    position: 'fixed',
    left: `${x}px`,
    top: `${y}px`,
    minWidth: '216px',
    padding: '4px',
    borderRadius: '10px',
    background: '#18181b',
    border: '1px solid rgba(255, 255, 255, 0.11)',
    boxShadow: '0 12px 32px rgba(0, 0, 0, 0.62), 0 2px 6px rgba(0, 0, 0, 0.35)',
    zIndex: '100002',
    display: 'flex',
    flexDirection: 'column',
    gap: '1px',
    color: '#f0f0f2',
    fontFamily: '"Segoe UI", system-ui, -apple-system, sans-serif',
    userSelect: 'none',
    backdropFilter: 'blur(12px)',
  });

  const actionBtns = [];
  let focusedIdx = -1;

  const setFocusIdx = (idx) => {
    actionBtns.forEach((b, i) => {
      b.style.background = i === idx ? 'rgba(255, 255, 255, 0.09)' : 'transparent';
    });
    focusedIdx = idx;
  };

  for (const item of entries) {
    if (item.type === 'separator') {
      const sep = document.createElement('div');
      Object.assign(sep.style, {
        height: '1px',
        margin: '4px 6px',
        background: 'rgba(255, 255, 255, 0.08)',
      });
      menu.appendChild(sep);
      continue;
    }

    const enabled = item.enabled !== false;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.setAttribute('role', 'menuitem');
    btn.disabled = !enabled;
    Object.assign(btn.style, {
      display: 'flex',
      alignItems: 'center',
      gap: '10px',
      width: '100%',
      height: '31px',
      padding: '0 9px',
      border: 'none',
      borderRadius: '6px',
      background: 'transparent',
      color: enabled ? '#f0f0f2' : '#6c6c72',
      fontSize: '13px',
      fontWeight: '450',
      textAlign: 'left',
      cursor: enabled ? 'pointer' : 'default',
      transition: 'background-color 75ms ease',
      whiteSpace: 'nowrap',
    });

    const icoWrap = document.createElement('span');
    Object.assign(icoWrap.style, {
      width: '16px',
      height: '16px',
      display: 'inline-flex',
      alignItems: 'center',
      justifyContent: 'center',
      flexShrink: '0',
      color: enabled ? '#e4e4e7' : '#5c5c62',
    });
    if (item.icon) {
      icoWrap.innerHTML = `<svg aria-hidden="true" width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${item.icon}</svg>`;
    }

    const lbl = document.createElement('span');
    lbl.textContent = item.label || '';
    btn.append(icoWrap, lbl);

    if (enabled) {
      const myIdx = actionBtns.length;
      actionBtns.push(btn);
      btn.addEventListener('mouseenter', () => setFocusIdx(myIdx));
      btn.addEventListener('mouseleave', () => setFocusIdx(-1));
      btn.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        closeFileContextMenu();
        try { item.onClick?.(); } catch (err) { console.error('[IdealAgy] menu action:', err); }
      });
    }
    menu.appendChild(btn);
  }

  document.body.appendChild(menu);
  contextMenuEl = menu;

  // Clamp cleanly inside viewport after layout measurement
  const rect = menu.getBoundingClientRect();
  const clampedX = Math.max(8, Math.min(window.innerWidth - rect.width - 8, x));
  const clampedY = Math.max(8, Math.min(window.innerHeight - rect.height - 8, y));
  menu.style.left = `${clampedX}px`;
  menu.style.top = `${clampedY}px`;

  const onDown = (e) => {
    if (contextMenuEl && !contextMenuEl.contains(e.target)) closeFileContextMenu();
  };
  const onWheel = (e) => {
    if (contextMenuEl && !contextMenuEl.contains(e.target)) closeFileContextMenu();
  };
  const onKey = (e) => {
    if (!contextMenuEl) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeFileContextMenu();
    } else if (e.key === 'ArrowDown' && actionBtns.length) {
      e.preventDefault();
      setFocusIdx((focusedIdx + 1) % actionBtns.length);
    } else if (e.key === 'ArrowUp' && actionBtns.length) {
      e.preventDefault();
      setFocusIdx((focusedIdx - 1 + actionBtns.length) % actionBtns.length);
    } else if (e.key === 'Enter' && focusedIdx >= 0 && actionBtns[focusedIdx]) {
      e.preventDefault();
      actionBtns[focusedIdx].click();
    }
  };
  const onDismiss = () => closeFileContextMenu();

  window.addEventListener('mousedown', onDown, true);
  window.addEventListener('wheel', onWheel, { capture: true, passive: true });
  window.addEventListener('keydown', onKey, true);
  window.addEventListener('blur', onDismiss);
  window.addEventListener('resize', onDismiss);
  contextMenuCleanups.push(() => {
    window.removeEventListener('mousedown', onDown, true);
    window.removeEventListener('wheel', onWheel, { capture: true });
    window.removeEventListener('keydown', onKey, true);
    window.removeEventListener('blur', onDismiss);
    window.removeEventListener('resize', onDismiss);
  });
}

function onContextMenu(ev) {
  if (!active) return;
  const hit = findFileChipAndPath(ev.target);
  if (!hit?.path) return;
  const filePath = hit.path;

  ev.preventDefault();
  ev.stopPropagation();
  ev.stopImmediatePropagation();

  const isRu = (registry.getSettings()?.language || 'ru') === 'ru';
  const menuCtx = { kind: 'local-file', filePath };
  const extItems = registry.collectContextMenuItems(menuCtx) || [];
  const wsRoot = resolveWorkspaceRootForFile(filePath);
  const clickableTarget = hit.element.closest('[role="button"], button, a, [data-uri]') || hit.element;

  const entries = [
    {
      label: isRu ? 'Открыть в приложении' : 'Open in default app',
      icon: MENU_ICONS.open,
      onClick: () => registry.invoke('ideal:open-local-file', filePath),
    },
    {
      label: isRu ? 'Показать в Проводнике' : 'Show in Explorer',
      icon: MENU_ICONS.reveal,
      onClick: () => registry.invoke('shell:reveal-in-file-picker', filePath),
    },
    {
      label: isRu ? 'Копировать путь' : 'Copy path',
      icon: MENU_ICONS.copyPath,
      onClick: () => {
        registry.invoke('ideal:copy-text', filePath);
        showMiniToast(isRu ? 'Путь скопирован' : 'Path copied');
      },
    },
    {
      label: isRu ? 'Копировать относительный путь' : 'Copy relative path',
      icon: MENU_ICONS.copyRel,
      enabled: !!wsRoot,
      onClick: () => {
        registry.invoke('ideal:copy-relative-path', filePath, wsRoot);
        showMiniToast(isRu ? 'Относительный путь скопирован' : 'Relative path copied');
      },
    },
    {
      label: isRu ? 'Открыть в боковой панели' : 'Open in side panel',
      icon: MENU_ICONS.sidebar,
      onClick: () => {
        bypassSubagentClick = true;
        try {
          clickableTarget?.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window }));
        } finally {
          setTimeout(() => { bypassSubagentClick = false; }, 60);
        }
      },
    },
    { type: 'separator' },
    {
      label: isRu ? 'Быстрый просмотр (QuickLook)' : 'QuickLook preview',
      icon: MENU_ICONS.quicklook,
      onClick: () => openQuickLook(filePath),
    },
    {
      label: isRu ? 'Упомянуть в чате' : 'Mention in chat',
      icon: MENU_ICONS.mention,
      onClick: () => insertTextIntoActiveComposer(filePath.includes(' ') ? `@"${filePath}" ` : `@${filePath} `),
    },
  ];

  if (extItems.length) {
    entries.push({ type: 'separator' });
    for (const ext of extItems) {
      if (!ext || typeof ext !== 'object') continue;
      if (ext.type === 'separator') entries.push({ type: 'separator' });
      else {
        entries.push({
          label: ext.label || '',
          enabled: ext.enabled !== false,
          onClick: () => {
            if (typeof ext.onClick === 'function') ext.onClick(menuCtx);
            else if (typeof ext.action === 'function') ext.action(menuCtx);
          },
        });
      }
    }
  }

  showDarkFileContextMenu(ev.clientX, ev.clientY, entries);
}

// --- 5. Hover Thumbnail Preview for Local Files & Subagent Images ---
function hideHoverCard() {
  hoverSeq++;
  activeHoverEl = null;
  activeHoverKey = null;
  if (hoverTimer) {
    clearTimeout(hoverTimer);
    hoverTimer = null;
  }
  if (hoverCard) {
    hoverCard.remove();
    hoverCard = null;
  }
  if (hoverToken) {
    registry.invoke('ideal:revoke-stream', hoverToken).catch(() => {});
    hoverToken = null;
  }
}

function buildHoverPreviewCard(rect, isVisual) {
  const card = document.createElement('div');
  card.setAttribute('data-ideal-no-translate', '1');
  const h = isVisual ? 196 : 64;
  const top = rect.top - h - 8 >= 12 ? rect.top - h - 8 : Math.min(window.innerHeight - h - 12, rect.bottom + 8);
  Object.assign(card.style, {
    position: 'fixed',
    left: `${Math.min(window.innerWidth - 264, Math.max(12, rect.left))}px`,
    top: `${Math.max(12, top)}px`,
    width: '248px',
    background: 'rgba(22, 22, 24, 0.96)',
    border: '1px solid rgba(255, 255, 255, 0.12)',
    borderRadius: '10px',
    padding: '8px',
    zIndex: '99995',
    pointerEvents: 'none',
    color: '#efefef',
    fontSize: '11.5px',
    boxShadow: '0 12px 32px rgba(0,0,0,0.52)',
    backdropFilter: 'blur(10px)',
  });
  return card;
}

function onPointerOver(ev) {
  if (!active || quickLookOverlay || contextMenuEl) return;
  const target = ev.target;
  if (!(target instanceof Element)) return;

  const hit = findFileChipAndPath(target);
  const subTab = target.closest('[data-testid="subagent-tab-content"], [data-testid="subagent-tab-conversation"]');
  const subImg = !hit && subTab ? target.closest('img[src], [data-testid="image-strip-tile"], [data-testid="feed-image-preview-trigger"]') : null;

  const el = hit?.element || subImg;
  const imgNode = subImg ? (subImg.tagName === 'IMG' ? subImg : subImg.querySelector('img[src]')) : null;
  const key = hit ? `file:${hit.path}` : imgNode?.src ? `img:${imgNode.src}` : null;
  if (!el || !key) return;

  if (activeHoverEl && (el === activeHoverEl || activeHoverEl.contains(target))) return;
  const rect = el.getBoundingClientRect?.();
  if (!rect) return;

  hideHoverCard();
  activeHoverEl = el;
  activeHoverKey = key;
  const seq = ++hoverSeq;

  hoverTimer = setTimeout(async () => {
    if (!active || seq !== hoverSeq || activeHoverKey !== key || quickLookOverlay || contextMenuEl) return;
    try {
      if (hit) {
        const probe = await registry.invoke('ideal:probe-file', hit.path);
        if (!probe || !active || seq !== hoverSeq) return;
        const isVisual = probe.mime.startsWith('image/') || probe.mime.startsWith('video/');
        let minted = null;
        if (isVisual) {
          minted = await registry.invoke('ideal:mint-preview', hit.path);
          if (!active || seq !== hoverSeq) {
            if (minted?.token) registry.invoke('ideal:revoke-stream', minted.token).catch(() => {});
            return;
          }
        }
        const card = buildHoverPreviewCard(rect, isVisual);
        if (isVisual && minted?.url) {
          hoverToken = minted.token;
          const media = document.createElement(probe.mime.startsWith('image/') ? 'img' : 'video');
          media.src = minted.url;
          if (media.tagName === 'VIDEO') { media.muted = true; media.preload = 'metadata'; }
          Object.assign(media.style, { width: '100%', height: '136px', objectFit: 'cover', borderRadius: '6px', marginBottom: '6px', display: 'block' });
          card.appendChild(media);
        }
        const caption = document.createElement('div');
        Object.assign(caption.style, { fontWeight: '500', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });
        caption.textContent = probe.name;
        const sub = document.createElement('div');
        Object.assign(sub.style, { color: '#8e8e8e', fontSize: '11px', marginTop: '2px', fontVariantNumeric: 'tabular-nums' });
        sub.textContent = buildMetadataSummary(probe);
        card.append(caption, sub);
        document.body.appendChild(card);
        hoverCard = card;
      } else if (imgNode?.src) {
        const card = buildHoverPreviewCard(rect, true);
        const img = document.createElement('img');
        img.src = imgNode.src;
        Object.assign(img.style, { width: '100%', height: '136px', objectFit: 'cover', borderRadius: '6px', marginBottom: '6px', display: 'block' });
        const caption = document.createElement('div');
        Object.assign(caption.style, { fontWeight: '500', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });
        caption.textContent = imgNode.alt || 'QuickLook';
        const hint = document.createElement('div');
        Object.assign(hint.style, { color: '#8e8e8e', fontSize: '11px', marginTop: '2px' });
        hint.textContent = (registry.getSettings()?.language || 'ru') === 'ru' ? 'Клик — QuickLook' : 'Click to open QuickLook';
        card.append(img, caption, hint);
        document.body.appendChild(card);
        hoverCard = card;
      }
    } catch {}
  }, 360);
}

function onPointerOut(ev) {
  if (!activeHoverEl) return;
  const next = ev.relatedTarget;
  if (next instanceof Node && activeHoverEl.contains(next)) return;
  if (ev.target instanceof Node && activeHoverEl.contains(ev.target)) hideHoverCard();
}

function onKeyDown(ev) {
  if (!quickLookOverlay) return;
  if (ev.key === 'Escape') {
    ev.preventDefault();
    ev.stopPropagation();
    closeQuickLook(true);
  } else if (ev.key === 'ArrowLeft' && quickLookGallery.length > 1) {
    ev.preventDefault();
    renderQuickLookItem(quickLookIndex - 1);
  } else if (ev.key === 'ArrowRight' && quickLookGallery.length > 1) {
    ev.preventDefault();
    renderQuickLookItem(quickLookIndex + 1);
  }
}

// --- 6. >20 MiB / >200 MiB In-Pane Streaming Hook Delegate ---
async function resolveLargeFilePreview(uriObj, statObj) {
  if (!active || !registry.getSettings()?.largeFilePreviewEnabled) return null;
  const rawUri = typeof uriObj === 'string' ? uriObj : uriObj?.fsPath || uriObj?.path || uriObj?.toString?.();
  const localPath = normalizeLocalFilePath(rawUri);
  if (!localPath) return null;
  try {
    const minted = await registry.invoke('ideal:mint-preview', localPath);
    if (!minted?.url) return null;
    return {
      type: 'exists',
      data: { kind: 'binary', blobUrl: minted.url },
      version: { mtime: statObj?.mtime || minted.mtimeMs, size: statObj?.size || minted.size },
    };
  } catch {
    return null;
  }
}

return {
  enable() {
    if (active) return;
    active = true;
    registry._handleDropIntercept = handleDropIntercept;
    registry.resolveLargeFilePreview = resolveLargeFilePreview;
    window.addEventListener('contextmenu', onContextMenu, true);
    window.addEventListener('click', onSubagentMediaClick, true);
    window.addEventListener('pointerover', onPointerOver, true);
    window.addEventListener('pointerout', onPointerOut, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', hideHoverCard);
    window.addEventListener('scroll', hideHoverCard, true);
    unregisterMenu = registry.registerContextMenuProvider('skvoza-core', () => []);
  },
  openQuickLook,
  dispose() {
    active = false;
    closeFileContextMenu();
    closeQuickLook(false);
    hideHoverCard();
    registry._handleDropIntercept = null;
    registry.resolveLargeFilePreview = null;
    window.removeEventListener('contextmenu', onContextMenu, true);
    window.removeEventListener('click', onSubagentMediaClick, true);
    window.removeEventListener('pointerover', onPointerOver, true);
    window.removeEventListener('pointerout', onPointerOut, true);
    window.removeEventListener('keydown', onKeyDown, true);
    window.removeEventListener('blur', hideHoverCard);
    window.removeEventListener('scroll', hideHoverCard, true);
    if (unregisterMenu) {
      unregisterMenu();
      unregisterMenu = null;
    }
  },
};

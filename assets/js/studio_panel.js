/* Ideal Antigravity — Lazy Studio Customization & Diagnostics Panel (MIT)
 * Loaded strictly on demand when opened (Titlebar icon / Alt+Shift+S / Tray menu).
 * Follows Antigravity's native graphite Settings aesthetic (zero external CSS bloat).
 */
let rootEl = null;
let styleEl = null;
let cachedFonts = null;
let activeTab = 'appearance';
let escHandler = null;
let unsubSettings = null;
let unsubUpdater = null;
let updaterState = null;
let renderSeq = 0;
let hotkeyFeedback = { text: '', isError: false };
let protocolFeedback = { text: '', isError: false };
let previewMediaToken = null;
let previewMediaPath = '';
let previewMediaMeta = null;

const TABS = [
  {
    id: 'appearance',
    en: 'Appearance',
    ru: 'Оформление',
    icon: '<rect x="2.5" y="3" width="11" height="10" rx="2"/><circle cx="6" cy="6.5" r="1"/><path d="M3 11l3-3 2.5 2.5 2-2 2.5 2.5"/>',
  },
  {
    id: 'interface',
    en: 'Interface & Files',
    ru: 'Интерфейс и файлы',
    icon: '<rect x="2.5" y="2.5" width="11" height="11" rx="2"/><path d="M6.5 2.5v11"/><path d="M9.5 6.5h2"/><path d="M9.5 9.5h2"/>',
  },
  {
    id: 'ambient',
    en: 'Effects',
    ru: 'Эффекты',
    icon: '<path d="M8 2l1.4 3.6L13 7l-3.6 1.4L8 12l-1.4-3.6L3 7l3.6-1.4z"/>',
  },
  {
    id: 'dashboard',
    en: 'Activity & Export',
    ru: 'Статистика и ZIP',
    icon: '<path d="M2.5 12.5h11"/><path d="M4.5 10V7"/><path d="M8 10V4"/><path d="M11.5 10V6"/>',
  },
  {
    id: 'system',
    en: 'System & OAuth',
    ru: 'Система и вход',
    icon: '<circle cx="8" cy="8" r="2.2"/><path d="M8 2.2v1.6M8 12.2v1.6M2.2 8h1.6M12.2 8h1.6M3.9 3.9l1.1 1.1M11 11l1.1 1.1M12.1 3.9L11 5M5 11l-1.1 1.1"/>',
  },
];

const QUICK_PROFILES = [
  {
    id: 'stock',
    ru: 'Оригинал',
    en: 'Original',
    descRu: 'Чистый Antigravity без CSS поверх',
    descEn: 'Pure Antigravity with zero CSS overrides',
    patch: { uiStyle: 'stock', seasonalFx: 'off' },
    match: (s) => (s.uiStyle || 'stock') === 'stock' && (s.seasonalFx || 'off') === 'off',
  },
  {
    id: 'compact',
    ru: 'Компактный',
    en: 'Compact',
    descRu: 'Плотнее отступы сообщений и текста',
    descEn: 'Tighter message rhythm and density',
    patch: { uiStyle: 'compact' },
    match: (s) => s.uiStyle === 'compact',
  },
  {
    id: 'glass',
    ru: 'Мягкое стекло',
    en: 'Frosted Glass',
    descRu: 'Полупрозрачные панели (работает при выбранных обоях)',
    descEn: 'Translucent panels (active when a wallpaper is set)',
    patch: { uiStyle: 'glass' },
    match: (s) => s.uiStyle === 'glass',
  },
];

function revokePreviewMedia() {
  if (previewMediaToken) {
    registry.invoke('ideal:revoke-stream', previewMediaToken).catch(() => {});
    previewMediaToken = null;
  }
  previewMediaPath = '';
  previewMediaMeta = null;
}

function closeStudio() {
  renderSeq++;
  hotkeyFeedback = { text: '', isError: false };
  protocolFeedback = { text: '', isError: false };
  revokePreviewMedia();
  if (escHandler) {
    window.removeEventListener('keydown', escHandler, true);
    escHandler = null;
  }
  if (unsubSettings) {
    unsubSettings();
    unsubSettings = null;
  }
  if (unsubUpdater) {
    unsubUpdater();
    unsubUpdater = null;
  }
  if (rootEl) {
    rootEl.remove();
    rootEl = null;
  }
  if (styleEl) {
    styleEl.remove();
    styleEl = null;
  }
}

async function patchSettings(patch) {
  const updated = await registry.invoke('ideal:update-settings', patch);
  if (updated) {
    await registry.applySettings(updated);
    if (rootEl) renderBody();
  }
}

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'style' && typeof v === 'object') Object.assign(node.style, v);
    else if (k === 'className') node.className = v;
    else if (k.startsWith('on') && typeof v === 'function') node.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null) node.setAttribute(k, String(v));
  }
  for (const c of children) {
    if (c == null) continue;
    node.appendChild(typeof c === 'string' ? document.createTextNode(c) : c);
  }
  return node;
}

function svgIcon(inner, size = 16) {
  const wrap = document.createElement('span');
  wrap.className = 'idst-ico';
  wrap.innerHTML = `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round">${inner}</svg>`;
  return wrap;
}

function makeSwitch(checked, onChange) {
  const btn = el('button', {
    type: 'button',
    role: 'switch',
    'aria-checked': checked ? 'true' : 'false',
    className: checked ? 'idst-sw on' : 'idst-sw',
    onclick: () => onChange(!checked),
  });
  btn.appendChild(el('span', { className: 'idst-sw-knob' }));
  return btn;
}

function makeToggleRow(label, desc, checked, onChange) {
  const sw = makeSwitch(!!checked, onChange);
  return el(
    'div',
    {
      className: 'idst-row',
      onclick: (e) => {
        if (!e.target.closest('button')) onChange(!checked);
      },
    },
    el(
      'div',
      { className: 'idst-row-text' },
      el('div', { className: 'idst-row-title' }, label),
      desc ? el('div', { className: 'idst-row-desc' }, desc) : null
    ),
    sw
  );
}

function makeBtn(label, onClick, variant = 'secondary') {
  const cls =
    variant === 'primary'
      ? 'idst-btn primary'
      : variant === 'danger'
        ? 'idst-btn danger'
        : 'idst-btn';
  return el('button', { type: 'button', className: cls, onclick: onClick }, label);
}

function makeSection(title, ...items) {
  return el(
    'section',
    { className: 'idst-section' },
    title ? el('div', { className: 'idst-sec-label' }, title) : null,
    ...items
  );
}

function formatShortTime(tsMs) {
  if (!tsMs) return '';
  try {
    return new Date(tsMs).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  } catch {
    return '';
  }
}

function collectVisibleChatMessages() {
  const primarySel = [
    '[data-testid="user-message-bubble"]',
    '[data-testid="user-message"]',
    '[data-testid="live-user-turn"]',
    '[data-testid="agent-message-bubble"]',
    '[data-testid="agent-response"]',
    '[data-testid="live-agent-turn"]',
    '[data-testid="teammate-message-bubble"]',
  ].join(', ');
  const fallbackSel = '[data-message-author-role], [data-role="user"], [data-role="assistant"]';

  let candidates = Array.from(document.querySelectorAll(primarySel));
  if (!candidates.length) candidates = Array.from(document.querySelectorAll(fallbackSel));
  const selected = new Set(candidates.filter((n) => !n.closest('#ideal-studio-modal')));
  const topNodes = Array.from(selected).filter((node) => {
    let p = node.parentElement;
    while (p) {
      if (selected.has(p)) return false;
      p = p.parentElement;
    }
    return true;
  });

  const messages = [];
  for (const node of topNodes) {
    const tid = (node.getAttribute('data-testid') || '').toLowerCase();
    const roleAttr = (
      node.getAttribute('data-message-author-role') ||
      node.getAttribute('data-role') ||
      ''
    ).toLowerCase();
    const role =
      roleAttr === 'user' || tid.includes('user')
        ? 'user'
        : roleAttr === 'system'
          ? 'system'
          : 'assistant';

    const clone = node.cloneNode(true);
    clone
      .querySelectorAll(
        '[data-testid="user-message-actions"], [data-testid="bubble-floating-actions"], [data-testid="session-message-hover-actions"], button[aria-label="Copy"], .ideal-model-badge'
      )
      .forEach((junk) => junk.remove());

    const content = (clone.innerText || clone.textContent || '').trim();
    if (!content) continue;

    const timeEl = node.querySelector('time[datetime], time');
    const timestamp =
      node.getAttribute('data-timestamp') ||
      timeEl?.getAttribute('datetime') ||
      timeEl?.textContent?.trim() ||
      null;
    const modelEl = node.querySelector('[data-testid="model-selector-row-label"], [data-model-label]');
    let model =
      node.getAttribute('data-model-label') ||
      modelEl?.getAttribute('data-model-label') ||
      modelEl?.textContent?.trim() ||
      null;
    if (!model && role === 'assistant') {
      model =
        document
          .querySelector('[data-testid="model-selector-trigger"]')
          ?.getAttribute('data-model-label')
          ?.trim() || null;
    }
    messages.push({ role, content, timestamp, model });
  }
  return messages;
}

function insertTextIntoComposer(text) {
  const composer =
    document.querySelector('[contenteditable="true"][role="textbox"]') ||
    document.querySelector('textarea:not(#ideal-studio-modal textarea)');
  if (!composer) return false;
  composer.focus();
  if (composer.tagName === 'TEXTAREA') {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')?.set;
    if (setter) setter.call(composer, text);
    else composer.value = text;
    composer.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  }
  composer.textContent = text;
  composer.dispatchEvent(new InputEvent('input', { bubbles: true, data: text }));
  return true;
}

const STUDIO_CSS = `
#ideal-studio-modal{
  position:fixed;inset:0;z-index:99998;
  background:rgba(0,0,0,0.62);backdrop-filter:blur(6px);
  display:flex;align-items:center;justify-content:center;
  font-family:"Segoe UI",system-ui,-apple-system,sans-serif;
  color:#f0f0f0;-webkit-font-smoothing:antialiased;
}
#ideal-studio-modal *{box-sizing:border-box;}
.idst-dialog{
  width:min(820px,92vw);height:min(588px,86vh);
  display:flex;background:#191919;
  border:1px solid rgba(255,255,255,0.09);border-radius:16px;
  box-shadow:0 24px 64px rgba(0,0,0,0.64);overflow:hidden;
}
.idst-side{
  width:212px;flex-shrink:0;background:#141414;
  border-right:1px solid rgba(255,255,255,0.07);
  padding:16px 12px;display:flex;flex-direction:column;gap:16px;
}
.idst-brand{
  display:flex;align-items:center;gap:10px;padding:4px 8px;
}
.idst-brand-mark{
  width:24px;height:24px;border-radius:6px;background:#222222;
  border:1px solid rgba(255,255,255,0.08);
  display:inline-flex;align-items:center;justify-content:center;flex-shrink:0;
}
.idst-brand-title{font-size:13px;font-weight:500;color:#f0f0f0;line-height:1.2;}
.idst-brand-meta{font-size:11px;color:#6f6f6f;margin-top:2px;font-variant-numeric:tabular-nums;}
.idst-nav{display:flex;flex-direction:column;gap:2px;flex:1;}
.idst-nav-btn{
  height:34px;padding:0 10px;border-radius:8px;border:1px solid transparent;
  background:transparent;color:#9a9a9a;font-size:13px;font-weight:400;
  display:flex;align-items:center;gap:10px;cursor:pointer;text-align:left;
  transition:background-color 120ms ease,color 120ms ease,border-color 120ms ease;
}
.idst-nav-btn:hover{background:#1d1d1d;color:#e5e5e5;}
.idst-nav-btn.active{
  background:#232323;color:#f3f3f3;font-weight:500;
  border-color:rgba(255,255,255,0.08);
}
.idst-ico{width:16px;height:16px;display:inline-flex;align-items:center;justify-content:center;flex-shrink:0;opacity:0.86;}
.idst-side-foot{
  padding:8px 8px 2px;border-top:1px solid rgba(255,255,255,0.06);
  display:flex;align-items:center;justify-content:space-between;gap:8px;
}
.idst-seg{
  display:inline-flex;padding:2px;border-radius:8px;background:#1e1e1e;
  border:1px solid rgba(255,255,255,0.07);gap:2px;
}
.idst-seg-btn{
  height:24px;padding:0 10px;border:none;border-radius:6px;background:transparent;
  color:#8f8f8f;font-size:11.5px;font-weight:500;cursor:pointer;
  transition:background-color 120ms ease,color 120ms ease;
}
.idst-seg-btn:hover{color:#e5e5e5;}
.idst-seg-btn.active{background:#2d2d2d;color:#f3f3f3;}
.idst-main{flex:1;min-width:0;display:flex;flex-direction:column;background:#191919;}
.idst-head{
  height:56px;flex-shrink:0;padding:0 24px;
  border-bottom:1px solid rgba(255,255,255,0.07);
  display:flex;align-items:center;justify-content:space-between;gap:12px;
}
.idst-head-title{font-size:15px;font-weight:500;color:#f3f3f3;}
.idst-close{
  width:28px;height:28px;border-radius:8px;border:none;background:transparent;
  color:#9a9a9a;display:inline-flex;align-items:center;justify-content:center;
  cursor:pointer;transition:background-color 120ms ease,color 120ms ease;
}
.idst-close:hover{background:#262626;color:#f3f3f3;}
.idst-body{
  flex:1;overflow-y:auto;padding:20px 24px 24px;
  display:flex;flex-direction:column;gap:20px;
}
.idst-section{display:flex;flex-direction:column;gap:8px;}
.idst-sec-label{font-size:12px;font-weight:500;color:#8e8e8e;padding-left:2px;}
.idst-card{
  background:#202020;border:1px solid rgba(255,255,255,0.07);
  border-radius:12px;padding:14px 16px;display:flex;flex-direction:column;gap:12px;
}
.idst-row{
  background:#202020;border:1px solid rgba(255,255,255,0.07);
  border-radius:10px;padding:12px 14px;
  display:flex;align-items:center;justify-content:space-between;gap:16px;
  cursor:pointer;transition:background-color 120ms ease,border-color 120ms ease;
}
.idst-row:hover{background:#242424;border-color:rgba(255,255,255,0.11);}
.idst-row-text{min-width:0;flex:1;}
.idst-row-title{font-size:13px;font-weight:500;color:#efefef;line-height:1.35;}
.idst-row-desc{font-size:12px;color:#8c8c8c;margin-top:2px;line-height:1.35;}
.idst-sw{
  width:34px;height:20px;border-radius:10px;border:1px solid rgba(255,255,255,0.1);
  background:#2d2d2d;padding:2px;cursor:pointer;flex-shrink:0;
  display:inline-flex;align-items:center;transition:background-color 140ms ease,border-color 140ms ease;
}
.idst-sw.on{background:#ececec;border-color:#ececec;}
.idst-sw-knob{
  width:14px;height:14px;border-radius:50%;background:#9a9a9a;
  transform:translateX(0);transition:transform 140ms ease,background-color 140ms ease;
}
.idst-sw.on .idst-sw-knob{background:#141414;transform:translateX(14px);}
.idst-btn{
  height:30px;padding:0 12px;border-radius:8px;
  background:#262626;color:#eaeaea;border:1px solid rgba(255,255,255,0.09);
  font-size:12px;font-weight:500;cursor:pointer;white-space:nowrap;
  display:inline-flex;align-items:center;justify-content:center;gap:6px;
  transition:background-color 120ms ease,border-color 120ms ease,color 120ms ease;
}
.idst-btn:hover{background:#2f2f2f;border-color:rgba(255,255,255,0.16);}
.idst-btn:disabled{opacity:0.45;cursor:default;}
.idst-btn.primary{background:#ececec;color:#141414;border-color:#ececec;}
.idst-btn.primary:hover{background:#ffffff;border-color:#ffffff;}
.idst-btn.danger{background:rgba(185,28,28,0.18);color:#fca5a5;border-color:rgba(248,113,113,0.28);}
.idst-btn.danger:hover{background:rgba(185,28,28,0.3);}
.idst-input,.idst-select,.idst-textarea{
  background:#151515;color:#efefef;border:1px solid rgba(255,255,255,0.1);
  border-radius:8px;padding:6px 10px;font-size:12.5px;outline:none;
  transition:border-color 120ms ease;
}
.idst-input:focus,.idst-select:focus,.idst-textarea:focus{border-color:rgba(255,255,255,0.32);}
.idst-range{width:100%;accent-color:#ececec;cursor:pointer;}
.idst-profiles{display:grid;grid-template-columns:repeat(3,1fr);gap:8px;}
.idst-profile{
  padding:12px 14px;border-radius:10px;background:#202020;
  border:1px solid rgba(255,255,255,0.07);text-align:left;cursor:pointer;
  display:flex;flex-direction:column;gap:4px;
  transition:background-color 120ms ease,border-color 120ms ease;
}
.idst-profile:hover{background:#252525;border-color:rgba(255,255,255,0.14);}
.idst-profile.active{background:#272727;border-color:rgba(255,255,255,0.34);}
.idst-wp-preview{
  position:relative;height:96px;border-radius:8px;overflow:hidden;
  background:#141414;border:1px solid rgba(255,255,255,0.07);
}
.idst-wp-preview img,.idst-wp-preview video{
  width:100%;height:100%;object-fit:cover;display:block;
}
.idst-kpis{display:grid;grid-template-columns:repeat(3,1fr);gap:8px;}
.idst-kpi{
  background:#202020;border:1px solid rgba(255,255,255,0.07);
  border-radius:10px;padding:12px 14px;
}
.idst-kpi-label{font-size:11.5px;color:#8c8c8c;}
.idst-kpi-val{
  font-size:20px;font-weight:500;color:#f3f3f3;margin-top:4px;
  font-variant-numeric:tabular-nums;
}
.idst-kbd{
  display:inline-block;padding:2px 6px;border-radius:5px;
  background:#161616;border:1px solid rgba(255,255,255,0.1);
  color:#d4d4d4;font-family:ui-monospace,Consolas,monospace;font-size:11px;
}
.idst-status-dot{width:8px;height:8px;border-radius:50%;flex-shrink:0;}
.idst-mono{font-family:ui-monospace,Consolas,monospace;font-size:11.5px;color:#a0a0a0;word-break:break-all;}
`;

function syncStudioChrome(isRu) {
  if (!rootEl) return;
  const tabMeta = TABS.find((t) => t.id === activeTab) || TABS[0];
  const headTitle = rootEl.querySelector('#ideal-studio-heading');
  if (headTitle) headTitle.textContent = isRu ? tabMeta.ru : tabMeta.en;

  rootEl.querySelectorAll('[data-studio-tab]').forEach((b) => {
    const id = b.getAttribute('data-studio-tab');
    const meta = TABS.find((t) => t.id === id);
    const lbl = b.querySelector('.idst-nav-label');
    if (lbl && meta) lbl.textContent = isRu ? meta.ru : meta.en;
    b.classList.toggle('active', id === activeTab);
  });

  rootEl.querySelectorAll('[data-studio-lang]').forEach((b) => {
    const lang = b.getAttribute('data-studio-lang');
    b.classList.toggle('active', (isRu ? 'ru' : 'en') === lang);
  });
}

async function ensureWallpaperPreview(wpPath) {
  if (!wpPath) {
    revokePreviewMedia();
    return null;
  }
  if (previewMediaPath === wpPath && previewMediaMeta) return previewMediaMeta;
  revokePreviewMedia();
  const minted = await registry.invoke('ideal:mint-media', wpPath).catch(() => null);
  if (minted?.url) {
    previewMediaToken = minted.token || null;
    previewMediaPath = wpPath;
    previewMediaMeta = minted;
    return minted;
  }
  return null;
}

async function renderBody() {
  const body = rootEl?.querySelector('#ideal-studio-body');
  if (!body) return;
  const seq = ++renderSeq;
  body.innerHTML = '';

  const s = registry.getSettings() || {};
  const isRu = s.language === 'ru';
  syncStudioChrome(isRu);

  if (activeTab === 'appearance') {
    const profileGrid = el(
      'div',
      { className: 'idst-profiles' },
      ...QUICK_PROFILES.map((p) =>
        el(
          'button',
          {
            type: 'button',
            className: p.match(s) ? 'idst-profile active' : 'idst-profile',
            onclick: () => patchSettings(p.patch),
          },
          el('div', { className: 'idst-row-title' }, isRu ? p.ru : p.en),
          el('div', { className: 'idst-row-desc' }, isRu ? p.descRu : p.descEn)
        )
      )
    );
    body.appendChild(makeSection(isRu ? 'Быстрый стиль интерфейса' : 'Interface surface', profileGrid));

    // Live Wallpaper Card with inline miniature preview
    const wpPath = (s.wallpaperPath || '').trim();
    const wpMinted = wpPath ? await ensureWallpaperPreview(wpPath) : null;
    if (seq !== renderSeq || !rootEl) return;

    const wpOpPct = Math.round((s.wallpaperOpacity ?? 0.22) * 100);
    const wpOpVal = el('span', { className: 'idst-mono' }, `${wpOpPct}%`);
    const wpOpSlider = el('input', {
      type: 'range',
      className: 'idst-range',
      min: '5',
      max: '95',
      value: String(wpOpPct),
      oninput: (e) => { wpOpVal.textContent = `${e.target.value}%`; },
      onchange: (e) => patchSettings({ wallpaperOpacity: Number(e.target.value) / 100 }),
    });

    const wpBlurVal = el('span', { className: 'idst-mono' }, `${s.wallpaperBlur ?? 6}px`);
    const wpBlurSlider = el('input', {
      type: 'range',
      className: 'idst-range',
      min: '0',
      max: '40',
      value: String(s.wallpaperBlur ?? 6),
      oninput: (e) => { wpBlurVal.textContent = `${e.target.value}px`; },
      onchange: (e) => patchSettings({ wallpaperBlur: Number(e.target.value) }),
    });

    let wpPreviewNode = null;
    if (wpMinted?.url) {
      const media = document.createElement((wpMinted.mime || '').startsWith('video/') ? 'video' : 'img');
      media.src = wpMinted.url;
      if (media.tagName === 'VIDEO') Object.assign(media, { autoplay: true, loop: true, muted: true, playsInline: true });
      media.style.filter = `blur(${Math.min(12, Math.round((s.wallpaperBlur ?? 6) * 0.45))}px)`;
      media.style.opacity = String(Math.max(0.35, Number(s.wallpaperOpacity ?? 0.22)));
      wpPreviewNode = el('div', { className: 'idst-wp-preview' }, media);
    }

    const wpCard = el(
      'div',
      { className: 'idst-card' },
      el(
        'div',
        { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px' } },
        el(
          'div',
          { style: { minWidth: '0', flex: '1' } },
          el('div', { className: 'idst-row-title' }, isRu ? 'Фото или видео на фон' : 'Photo or video backdrop'),
          el(
            'div',
            { className: 'idst-row-desc', style: { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' } },
            wpPath || (isRu ? 'Потоковая подача agy-media:// · 0 МБ ОЗУ в выключенном состоянии' : 'Streamed via agy-media:// · 0 MB RAM when off')
          )
        ),
        el(
          'div',
          { style: { display: 'flex', gap: '8px', flexShrink: '0' } },
          makeBtn(
            isRu ? 'Выбрать файл' : 'Choose file',
            async () => {
              const p = await registry.invoke('ideal:pick-media-file');
              if (p) patchSettings({ wallpaperPath: p, uiStyle: s.uiStyle === 'stock' ? 'glass' : s.uiStyle });
            },
            wpPath ? 'secondary' : 'primary'
          ),
          wpPath ? makeBtn(isRu ? 'Убрать' : 'Clear', () => patchSettings({ wallpaperPath: '' })) : null
        )
      ),
      wpPreviewNode,
      wpPath
        ? el(
            'div',
            { style: { display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '14px' } },
            el(
              'div',
              { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
              el('div', { style: { display: 'flex', justifyContent: 'space-between' } }, el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Видимость' : 'Opacity'), wpOpVal),
              wpOpSlider
            ),
            el(
              'div',
              { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
              el('div', { style: { display: 'flex', justifyContent: 'space-between' } }, el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Размытие' : 'Blur'), wpBlurVal),
              wpBlurSlider
            )
          )
        : null
    );
    body.appendChild(makeSection(isRu ? 'Живые обои' : 'Wallpaper', wpCard));

    // Typography Card
    if (!cachedFonts) {
      cachedFonts = await registry.invoke('ideal:list-fonts').catch(() => ['Segoe UI', 'Inter', 'Consolas']);
      if (seq !== renderSeq || !rootEl) return;
    }
    const fontSel = el('select', {
      className: 'idst-select',
      style: { width: '100%' },
      onchange: (e) => patchSettings({ fontFamily: e.target.value }),
    });
    fontSel.appendChild(el('option', { value: '' }, isRu ? 'Шрифт Antigravity по умолчанию' : 'Default Antigravity font'));
    for (const f of cachedFonts) {
      const opt = el('option', { value: f }, f);
      if (s.fontFamily === f) opt.selected = true;
      fontSel.appendChild(opt);
    }

    const curFontSz = Number(s.fontSize) >= 11 ? Number(s.fontSize) : 0;
    const fontSizeVal = el('span', { className: 'idst-mono' }, curFontSz ? `${curFontSz}px` : isRu ? 'По умолчанию' : 'Default');
    const fontSizeSlider = el('input', {
      type: 'range',
      className: 'idst-range',
      min: '0',
      max: '24',
      value: String(curFontSz),
      oninput: (e) => {
        const v = Number(e.target.value);
        fontSizeVal.textContent = v >= 11 ? `${v}px` : isRu ? 'По умолчанию' : 'Default';
      },
      onchange: (e) => {
        const v = Number(e.target.value);
        patchSettings({ fontSize: v >= 11 ? v : 0 });
      },
    });

    body.appendChild(
      makeSection(
        isRu ? 'Типографика' : 'Typography',
        el(
          'div',
          { className: 'idst-card', style: { display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '16px', alignItems: 'center' } },
          el(
            'div',
            { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
            el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Системный шрифт' : 'System font'),
            fontSel
          ),
          el(
            'div',
            { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
            el('div', { style: { display: 'flex', justifyContent: 'space-between' } }, el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Размер шрифта' : 'Font size'), fontSizeVal),
            fontSizeSlider
          )
        )
      )
    );

    // Presets + Custom CSS
    const presetName = el('input', {
      type: 'text',
      className: 'idst-input',
      placeholder: isRu ? 'Название пресета' : 'Preset name',
      style: { flex: '1' },
    });
    const presetsObj = s.presets && typeof s.presets === 'object' ? s.presets : {};
    const presetEntries = Object.values(presetsObj).sort((a, b) => String(a.name || '').localeCompare(String(b.name || '')));
    const presetCard = el(
      'div',
      { className: 'idst-card' },
      el(
        'div',
        { style: { display: 'flex', gap: '8px', alignItems: 'center' } },
        presetName,
        makeBtn(
          isRu ? 'Сохранить' : 'Save',
          async () => {
            if (!presetName.value.trim()) return;
            const updated = await registry.invoke('ideal:save-preset', presetName.value.trim());
            if (updated) {
              await registry.applySettings(updated);
              renderBody();
            }
          },
          'primary'
        )
      ),
      ...presetEntries.map((p) =>
        el(
          'div',
          { style: { display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px', paddingTop: '8px', borderTop: '1px solid rgba(255,255,255,0.06)' } },
          el(
            'div',
            { style: { minWidth: '0' } },
            el('div', { className: 'idst-row-title' }, p.name),
            el('div', { className: 'idst-row-desc' }, `${p.uiStyle}${p.fontFamily ? ` · ${p.fontFamily}` : ''}`)
          ),
          el(
            'div',
            { style: { display: 'flex', gap: '6px' } },
            makeBtn(isRu ? 'Применить' : 'Apply', async () => {
              const updated = await registry.invoke('ideal:apply-preset', p.name);
              if (updated) {
                await registry.applySettings(updated);
                renderBody();
              }
            }),
            makeBtn(
              isRu ? 'Удалить' : 'Delete',
              async () => {
                const updated = await registry.invoke('ideal:delete-preset', p.name);
                if (updated) {
                  await registry.applySettings(updated);
                  renderBody();
                }
              },
              'danger'
            )
          )
        )
      )
    );
    body.appendChild(makeSection(isRu ? 'Сохранённые пресеты' : 'Saved presets', presetCard));

    const cssArea = el('textarea', {
      rows: '3',
      className: 'idst-textarea',
      placeholder: isRu ? 'Свои CSS-правила поверх Antigravity' : 'Optional CSS overrides',
      style: { width: '100%', fontFamily: 'ui-monospace, Consolas, monospace', resize: 'vertical' },
    });
    cssArea.value = s.customCss || '';
    body.appendChild(
      makeSection(
        'Custom CSS',
        el(
          'div',
          { className: 'idst-card' },
          cssArea,
          el(
            'div',
            { style: { display: 'flex', justifyContent: 'flex-end', gap: '8px' } },
            s.customCss ? makeBtn(isRu ? 'Сбросить' : 'Reset', () => patchSettings({ customCss: '' })) : null,
            makeBtn(isRu ? 'Применить CSS' : 'Apply CSS', () => patchSettings({ customCss: cssArea.value }))
          )
        )
      )
    );
  } else if (activeTab === 'interface') {
    body.appendChild(
      makeSection(
        isRu ? 'Локализация и производительность' : 'Localization & productivity',
        makeToggleRow(
          isRu ? 'Русский язык интерфейса' : 'Russian interface',
          isRu
            ? 'Мгновенный перевод без перезапуска, исключает код и имена файлов'
            : 'Instant reload-free translation excluding code blocks and file paths',
          s.language === 'ru',
          (on) => patchSettings({ language: on ? 'ru' : 'en' })
        ),
        makeToggleRow(
          isRu ? 'Локальные файлы, ПКМ-меню и QuickLook' : 'Local file menu, @path chips & QuickLook',
          isRu
            ? 'Чипы >20 МБ, бинарники, Alt-перетаскивание, предпросмотр и миниатюры'
            : '>20 MiB / binary / Alt-drop @path chips, QuickLook zoom, hover previews',
          s.skvozaFilesEnabled,
          (on) => patchSettings({ skvozaFilesEnabled: on })
        ),
        makeToggleRow(
          isRu ? 'Потоковое превью файлов >20 МБ в панели' : 'In-pane streaming preview (>20 MiB)',
          'agy-local-preview:// HTTP Range 206',
          s.largeFilePreviewEnabled,
          (on) => patchSettings({ largeFilePreviewEnabled: on })
        ),
        makeToggleRow(
          isRu ? 'Фактические бейджи моделей сабагентов' : 'Actual subagent model badges',
          isRu
            ? 'Показывает фактическую модель (≠ / ↻) отдельно от выбора модели'
            : 'Shows executed vs requested model pills without touching model matching',
          s.subagentBadgesEnabled,
          (on) => patchSettings({ subagentBadgesEnabled: on })
        ),
        makeToggleRow(
          isRu ? 'Строка TPS / ОЗУ и авто-черновики чатов' : 'TPS / RAM HUD & per-chat auto-drafts',
          isRu ? 'Не потребляет память в выключенном состоянии' : 'Zero memory usage when disabled',
          s.hudEnabled,
          (on) => patchSettings({ hudEnabled: on })
        )
      )
    );
  } else if (activeTab === 'ambient') {
    const fxOptions = [
      ['off', isRu ? 'Выкл' : 'Off'],
      ['snow', isRu ? 'Снег' : 'Snow'],
      ['aurora', isRu ? 'Сияние' : 'Aurora'],
      ['embers', isRu ? 'Искры' : 'Embers'],
    ];
    const fxSeg = el(
      'div',
      { className: 'idst-seg' },
      ...fxOptions.map(([val, lbl]) =>
        el(
          'button',
          {
            type: 'button',
            className: (s.seasonalFx || 'off') === val ? 'idst-seg-btn active' : 'idst-seg-btn',
            onclick: () => patchSettings({ seasonalFx: val }),
          },
          lbl
        )
      )
    );
    body.appendChild(
      makeSection(
        isRu ? 'Фоновые эффекты' : 'Ambient canvas',
        el(
          'div',
          { className: 'idst-card', style: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' } },
          el(
            'div',
            {},
            el('div', { className: 'idst-row-title' }, isRu ? 'Частицы на экране' : 'Ambient particles'),
            el('div', { className: 'idst-row-desc' }, isRu ? 'Пауза при скрытии окна · 0% CPU при выключении' : 'Auto-pauses when hidden · 0% CPU when off')
          ),
          fxSeg
        )
      )
    );
  } else if (activeTab === 'dashboard') {
    const [stats, mem, drafts] = await Promise.all([
      registry.invoke('ideal:get-stats').catch(() => ({})),
      registry.invoke('ideal:get-host-memory').catch(() => ({})),
      registry.invoke('ideal:list-drafts').catch(() => []),
    ]);
    if (seq !== renderSeq || !rootEl) return;

    const kpi = (label, val) =>
      el(
        'div',
        { className: 'idst-kpi' },
        el('div', { className: 'idst-kpi-label' }, label),
        el('div', { className: 'idst-kpi-val' }, String(val))
      );

    body.appendChild(
      makeSection(
        isRu ? 'Сводка процесса и сессий' : 'Process & workspace metrics',
        el(
          'div',
          { className: 'idst-kpis' },
          kpi(isRu ? 'Rust-хост ОЗУ' : 'Rust host RAM', `${mem.workingSetMb ?? 0} MB`),
          kpi(isRu ? 'Сессии' : 'Sessions', stats.brainSessions ?? 0),
          kpi(isRu ? 'Скиллы' : 'Skills', stats.installedSkills ?? 0),
          kpi(isRu ? 'Оценка токенов' : 'Est. tokens', (stats.estimatedTokensTotal ?? 0).toLocaleString()),
          kpi('Live TPS', (stats.liveTps ?? 0).toFixed(1)),
          kpi(isRu ? 'Черновики' : 'Drafts', (drafts || []).length)
        )
      )
    );

    const exportBtn = makeBtn(
      isRu ? 'Экспортировать чат и черновики в ZIP' : 'Export chat & drafts to ZIP',
      async () => {
        if (exportBtn.disabled) return;
        exportBtn.disabled = true;
        try {
          const visibleMessages = collectVisibleChatMessages();
          const chatTitle =
            document.querySelector('[data-testid="coordinator-chat-header"], h1')?.textContent?.trim() ||
            document.title ||
            'Antigravity Session';
          const chatId =
            window.location.pathname.replace(/[^a-zA-Z0-9_-]+/g, '_').replace(/^_+|_+$/g, '') || 'visible-chat';
          const res = await registry.invoke('ideal:export-current-zip', {
            chatId,
            title: chatTitle,
            url: window.location.href,
            messages: visibleMessages,
          });
          if (res?.path) {
            const fname = res.path.split(/[\\/]/).pop();
            exportBtn.textContent = (isRu ? 'Сохранено: ' : 'Saved: ') + fname;
          }
        } catch (err) {
          exportBtn.textContent = (isRu ? 'Ошибка: ' : 'Error: ') + String(err?.message || err);
        } finally {
          exportBtn.disabled = false;
        }
      },
      'primary'
    );

    const trimBtn = makeBtn(isRu ? 'Очистить рабочий набор ОЗУ' : 'Trim host RAM', async () => {
      await registry.invoke('ideal:trim-memory');
      renderBody();
    });

    body.appendChild(
      makeSection(
        isRu ? 'Действия' : 'Actions',
        el('div', { style: { display: 'flex', gap: '8px', flexWrap: 'wrap' } }, exportBtn, trimBtn)
      )
    );

    if (Array.isArray(drafts) && drafts.length) {
      const draftItems = drafts.slice(0, 8).map((d) => {
        const hist = Array.isArray(d.history) ? d.history : [];
        let restoreControls = null;
        if (hist.length > 0) {
          const verSel = el('select', { className: 'idst-select', style: { flex: '1', maxWidth: '340px' } });
          for (let i = hist.length - 1; i >= 0; i--) {
            const rev = hist[i];
            const snippet = (rev.text || '').replace(/\s+/g, ' ').slice(0, 44);
            verSel.appendChild(el('option', { value: String(i) }, `v${i + 1} (${formatShortTime(rev.timestampMs)}): ${snippet}`));
          }
          restoreControls = el(
            'div',
            { style: { display: 'flex', gap: '8px', alignItems: 'center' } },
            verSel,
            makeBtn(isRu ? 'Восстановить' : 'Restore', async () => {
              const restored = await registry.invoke('ideal:restore-draft', d.chatId, Number(verSel.value));
              if (restored?.currentText) {
                insertTextIntoComposer(restored.currentText);
                await registry.invoke('ideal:copy-text', restored.currentText);
                renderBody();
              }
            })
          );
        }
        return el(
          'div',
          { className: 'idst-card', style: { padding: '12px 14px', gap: '8px' } },
          el(
            'div',
            { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '10px' } },
            el(
              'div',
              { style: { minWidth: '0', flex: '1' } },
              el('div', { className: 'idst-row-title' }, d.chatId),
              el(
                'div',
                { className: 'idst-row-desc', style: { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' } },
                `${(d.currentText || '').slice(0, 88)} · ${hist.length} rev`
              )
            ),
            el(
              'div',
              { style: { display: 'flex', gap: '6px' } },
              makeBtn(isRu ? 'Копировать' : 'Copy', () => registry.invoke('ideal:copy-text', d.currentText || '')),
              makeBtn(
                isRu ? 'Удалить' : 'Delete',
                async () => {
                  await registry.invoke('ideal:delete-draft', d.chatId);
                  renderBody();
                },
                'danger'
              )
            )
          ),
          restoreControls
        );
      });
      body.appendChild(makeSection(isRu ? 'Черновики чатов' : 'Saved chat drafts', ...draftItems));
    }
  } else if (activeTab === 'system') {
    const [proto, updSnap] = await Promise.all([
      registry.invoke('ideal:get-protocol-status').catch(() => ({})),
      registry.invoke('ideal:updater-get-state').catch(() => updaterState),
    ]);
    if (updSnap) updaterState = updSnap;
    if (seq !== renderSeq || !rootEl) return;

    const u = updaterState || {};
    const statusLabels = {
      idle: isRu ? 'Готово к проверке' : 'Ready to check',
      checking: isRu ? 'Проверка…' : 'Checking…',
      available: isRu ? `Доступна ${u.availableVersion || ''}` : `Available ${u.availableVersion || ''}`,
      up_to_date: isRu ? 'Установлена последняя версия' : 'Up to date',
      downloading: isRu ? `Скачивание ${u.downloadPct || 0}%` : `Downloading ${u.downloadPct || 0}%`,
      ready: isRu ? `Готово к установке ${u.availableVersion || ''}` : `Ready to install ${u.availableVersion || ''}`,
      error: isRu ? 'Ошибка проверки' : 'Check error',
    };
    const uStatusTxt = statusLabels[u.status || 'idle'] || statusLabels.idle;
    const uDotCol = u.status === 'available' || u.status === 'ready' ? '#4ade80' : u.status === 'error' ? '#f87171' : '#a1a1aa';

    const repoInp = el('input', {
      type: 'text',
      className: 'idst-input',
      value: s.updateRepo || u.repo || '',
      placeholder: isRu ? 'owner/repo или https://.../latest.json' : 'owner/repo or https://.../latest.json',
      style: { flex: '1', fontFamily: 'ui-monospace, Consolas, monospace' },
    });

    const updaterNodes = [
      el(
        'div',
        { className: 'idst-card' },
        el(
          'div',
          { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px' } },
          el(
            'div',
            { style: { display: 'flex', alignItems: 'center', gap: '10px' } },
            el('span', { className: 'idst-status-dot', style: { background: uDotCol } }),
            el(
              'div',
              {},
              el('div', { className: 'idst-row-title' }, `${isRu ? 'Текущая версия' : 'Current version'}: v${u.currentVersion || '0.1.0'}`),
              el('div', { className: 'idst-row-desc' }, uStatusTxt)
            )
          ),
          el(
            'div',
            { style: { display: 'flex', gap: '8px', flexShrink: '0' } },
            makeBtn(
              isRu ? 'Проверить' : 'Check',
              async () => {
                const repoVal = repoInp.value.trim();
                await patchSettings({ updateRepo: repoVal });
                const next = await registry.invoke('ideal:updater-check', repoVal).catch(() => null);
                if (next) updaterState = next;
                if (rootEl) renderBody();
              },
              u.status === 'checking' ? 'secondary' : 'primary'
            )
          )
        ),
        el(
          'div',
          { style: { display: 'flex', gap: '8px', alignItems: 'center' } },
          repoInp,
          makeBtn(isRu ? 'Сохранить' : 'Save', () => patchSettings({ updateRepo: repoInp.value.trim() }))
        )
      ),
      makeToggleRow(
        isRu ? 'Проверять обновления при запуске' : 'Check for updates on startup',
        isRu ? 'Тихая проверка через GitHub Releases без тормозов запуска' : 'Quiet startup check via GitHub Releases',
        s.autoCheckUpdates !== false,
        (on) => patchSettings({ autoCheckUpdates: on })
      ),
      makeToggleRow(
        isRu ? 'Автоматически скачивать обновления' : 'Automatically download updates',
        isRu ? 'Загружать ZIP + проверять SHA-256 в фоне' : 'Download ZIP & verify SHA-256 in the background',
        !!s.autoDownloadUpdates,
        (on) => patchSettings({ autoDownloadUpdates: on })
      ),
    ];

    if (u.status === 'available' || u.status === 'downloading' || u.status === 'ready') {
      const dlBar =
        u.status === 'downloading' || u.status === 'ready'
          ? el(
              'div',
              { style: { height: '5px', borderRadius: '4px', background: '#2a2a2e', overflow: 'hidden' } },
              el('div', {
                style: {
                  height: '100%',
                  width: `${u.status === 'ready' ? 100 : Math.max(4, u.downloadPct || 0)}%`,
                  background: '#ececef',
                },
              })
            )
          : null;
      updaterNodes.push(
        el(
          'div',
          { className: 'idst-card' },
          el(
            'div',
            { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px' } },
            el(
              'div',
              { style: { minWidth: '0', flex: '1' } },
              el('div', { className: 'idst-row-title' }, `${u.availableVersion || ''} ${u.assetName ? '· ' + u.assetName : ''}`.trim()),
              u.releaseNotes
                ? el('div', { className: 'idst-row-desc', style: { whiteSpace: 'pre-wrap' } }, u.releaseNotes.slice(0, 320))
                : null
            ),
            u.status === 'ready'
              ? makeBtn(
                  isRu ? 'Обновить и перезапустить' : 'Update & Restart',
                  () => registry.invoke('ideal:updater-install'),
                  'primary'
                )
              : u.status !== 'downloading'
                ? makeBtn(
                    isRu ? 'Скачать' : 'Download',
                    () => registry.invoke('ideal:updater-download'),
                    'primary'
                  )
                : null
          ),
          dlBar
        )
      );
    } else if (u.status === 'error' && u.error) {
      updaterNodes.push(el('div', { style: { fontSize: '12px', color: '#f87171', paddingLeft: '4px' } }, u.error));
    }

    body.appendChild(makeSection(isRu ? 'Обновления лаунчера' : 'Launcher updates', ...updaterNodes));

    const boundSelf = !!proto?.registeredToSelf;
    const protoCard = el(
      'div',
      { className: 'idst-card' },
      el(
        'div',
        { style: { display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '12px' } },
        el(
          'div',
          { style: { display: 'flex', alignItems: 'center', gap: '10px', minWidth: '0' } },
          el('span', {
            className: 'idst-status-dot',
            style: { background: boundSelf ? '#4ade80' : '#f59e0b' },
          }),
          el(
            'div',
            {},
            el(
              'div',
              { className: 'idst-row-title' },
              boundSelf
                ? isRu
                  ? 'Протокол antigravity:// привязан к Ideal Antigravity'
                  : 'antigravity:// is bound to Ideal Antigravity'
                : isRu
                  ? 'Протокол antigravity:// ведёт на оригинальный клиент'
                  : 'antigravity:// points to official Antigravity'
            ),
            el(
              'div',
              { className: 'idst-row-desc' },
              isRu
                ? 'Возврат после входа в Google-аккаунт в браузере открывает это окно'
                : 'Google OAuth sign-in callbacks return directly to this window'
            )
          )
        ),
        el(
          'div',
          { style: { display: 'flex', gap: '8px', flexShrink: '0' } },
          !boundSelf
            ? makeBtn(
                isRu ? 'Привязать сюда' : 'Bind to Ideal',
                async () => {
                  try {
                    await registry.invoke('ideal:set-protocol-handler', 'self');
                    protocolFeedback = {
                      text: isRu ? 'Привязано к Ideal Antigravity' : 'Bound to Ideal Antigravity',
                      isError: false,
                    };
                  } catch (e) {
                    protocolFeedback = { text: String(e?.message || e), isError: true };
                  }
                  renderBody();
                },
                'primary'
              )
            : proto?.officialExe
              ? makeBtn(isRu ? 'Вернуть оригинал' : 'Restore official', async () => {
                  try {
                    await registry.invoke('ideal:set-protocol-handler', 'official');
                    protocolFeedback = {
                      text: isRu ? 'Восстановлен оригинальный Antigravity' : 'Restored official Antigravity',
                      isError: false,
                    };
                  } catch (e) {
                    protocolFeedback = { text: String(e?.message || e), isError: true };
                  }
                  renderBody();
                })
              : null
        )
      ),
      proto?.currentCommand
        ? el('div', { className: 'idst-mono', style: { paddingTop: '8px', borderTop: '1px solid rgba(255,255,255,0.06)' } }, proto.currentCommand)
        : null,
      protocolFeedback.text
        ? el('div', { style: { fontSize: '11.5px', color: protocolFeedback.isError ? '#f87171' : '#86efac' } }, protocolFeedback.text)
        : null
    );
    body.appendChild(makeSection(isRu ? 'Вход в аккаунт (OAuth)' : 'Account sign-in (OAuth)', protoCard));

    body.appendChild(
      makeSection(
        isRu ? 'Трей и память' : 'Tray & memory',
        makeToggleRow(
          isRu ? 'Сворачивать по кнопке «−» в системный трей' : 'Minimize button (−) hides to tray',
          isRu
            ? 'Кнопка «×» всегда полностью закрывает приложение; трей сохраняет бэкенд'
            : 'Close (×) always exits cleanly; tray hide keeps the backend warm',
          s.minimizeToTray,
          (on) => patchSettings({ minimizeToTray: on })
        ),
        makeToggleRow(
          isRu ? 'EcoQoS и сброс ОЗУ только в фоне' : 'Background-only EcoQoS & RAM trim',
          isRu ? 'Снижает память в трее без замедления активного окна' : 'Applies only while hidden or minimized',
          s.ecoQosEnabled,
          (on) => patchSettings({ ecoQosEnabled: on })
        )
      )
    );

    const hkToggleInp = el('input', {
      type: 'text',
      className: 'idst-input',
      value: s.hotkeyToggle || 'Alt+Shift+A',
      placeholder: 'Alt+Shift+A',
      style: { width: '100%', fontFamily: 'ui-monospace, Consolas, monospace' },
    });
    const hkStudioInp = el('input', {
      type: 'text',
      className: 'idst-input',
      value: s.hotkeyStudio || 'Alt+Shift+S',
      placeholder: 'Alt+Shift+S',
      style: { width: '100%', fontFamily: 'ui-monospace, Consolas, monospace' },
    });

    body.appendChild(
      makeSection(
        isRu ? 'Глобальные клавиши' : 'Global hotkeys',
        el(
          'div',
          { className: 'idst-card' },
          el(
            'div',
            { style: { display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '12px' } },
            el(
              'div',
              { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
              el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Показать / скрыть окно' : 'Show / hide window'),
              hkToggleInp
            ),
            el(
              'div',
              { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
              el('span', { className: 'idst-row-desc', style: { margin: '0' } }, isRu ? 'Открыть Studio' : 'Open Studio'),
              hkStudioInp
            )
          ),
          el(
            'div',
            { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px' } },
            el(
              'span',
              { style: { fontSize: '11.5px', color: hotkeyFeedback.isError ? '#f87171' : '#86efac' } },
              hotkeyFeedback.text
            ),
            makeBtn(
              isRu ? 'Применить клавиши' : 'Apply hotkeys',
              async () => {
                try {
                  hotkeyFeedback = { text: isRu ? 'Горячие клавиши обновлены' : 'Hotkeys updated', isError: false };
                  await patchSettings({
                    hotkeyToggle: hkToggleInp.value.trim(),
                    hotkeyStudio: hkStudioInp.value.trim(),
                  });
                } catch (err) {
                  hotkeyFeedback = { text: String(err?.message || err), isError: true };
                  if (rootEl) renderBody();
                }
              },
              'primary'
            )
          )
        )
      )
    );
  }
}

function openStudio(tab) {
  if (tab && TABS.some((t) => t.id === tab)) activeTab = tab;
  if (rootEl) {
    if (tab) {
      renderBody();
      return;
    }
    closeStudio();
    return;
  }
  const s = registry.getSettings() || {};
  const isRu = s.language === 'ru';

  styleEl = document.createElement('style');
  styleEl.id = 'ideal-studio-styles';
  styleEl.textContent = STUDIO_CSS;
  (document.head || document.documentElement).appendChild(styleEl);

  const backdrop = el('div', {
    id: 'ideal-studio-modal',
    'data-ideal-no-translate': '1',
    onclick: (e) => {
      if (e.target === backdrop) closeStudio();
    },
  });

  const brandMark = el('div', { className: 'idst-brand-mark' });
  brandMark.innerHTML =
    '<svg aria-hidden="true" width="14" height="14" viewBox="0 0 64 64" fill="none"><path d="M13 51C20 42 25 14 32 14C39 14 44 42 51 51C45 51 39 42 32 42C25 42 19 51 13 51Z" fill="#e8e8e8"/></svg>';

  const nav = el(
    'nav',
    { className: 'idst-nav' },
    ...TABS.map((t) =>
      el(
        'button',
        {
          type: 'button',
          className: t.id === activeTab ? 'idst-nav-btn active' : 'idst-nav-btn',
          'data-studio-tab': t.id,
          onclick: () => {
            activeTab = t.id;
            renderBody();
          },
        },
        svgIcon(t.icon, 15),
        el('span', { className: 'idst-nav-label' }, isRu ? t.ru : t.en)
      )
    )
  );

  const langSeg = el(
    'div',
    { className: 'idst-seg' },
    el(
      'button',
      {
        type: 'button',
        className: isRu ? 'idst-seg-btn active' : 'idst-seg-btn',
        'data-studio-lang': 'ru',
        onclick: () => patchSettings({ language: 'ru' }),
      },
      'RU'
    ),
    el(
      'button',
      {
        type: 'button',
        className: !isRu ? 'idst-seg-btn active' : 'idst-seg-btn',
        'data-studio-lang': 'en',
        onclick: () => patchSettings({ language: 'en' }),
      },
      'EN'
    )
  );

  const sidebar = el(
    'aside',
    { className: 'idst-side' },
    el(
      'div',
      { className: 'idst-brand' },
      brandMark,
      el(
        'div',
        {},
        el('div', { className: 'idst-brand-title' }, 'Ideal Studio'),
        el('div', { className: 'idst-brand-meta' }, 'Rust + WebView2')
      )
    ),
    nav,
    el(
      'div',
      { className: 'idst-side-foot' },
      el('span', { className: 'idst-kbd' }, s.hotkeyStudio || 'Alt+Shift+S'),
      langSeg
    )
  );

  const closeBtn = el('button', {
    id: 'ideal-studio-close',
    type: 'button',
    className: 'idst-close',
    'aria-label': isRu ? 'Закрыть' : 'Close',
    onclick: closeStudio,
  });
  closeBtn.innerHTML =
    '<svg aria-hidden="true" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M3 3l8 8M11 3l-8 8"/></svg>';

  const mainCol = el(
    'div',
    { className: 'idst-main' },
    el(
      'header',
      { className: 'idst-head' },
      el('div', { id: 'ideal-studio-heading', className: 'idst-head-title' }, ''),
      closeBtn
    ),
    el('div', { id: 'ideal-studio-body', className: 'idst-body' })
  );

  const dialog = el('div', { className: 'idst-dialog' }, sidebar, mainCol);
  backdrop.appendChild(dialog);
  document.body.appendChild(backdrop);
  rootEl = backdrop;

  escHandler = (ev) => {
    if (ev.key === 'Escape') closeStudio();
  };
  window.addEventListener('keydown', escHandler, true);
  unsubSettings = registry.subscribe('ideal:settings-updated', () => {
    if (rootEl) renderBody();
  });
  unsubUpdater = registry.subscribe('ideal:updater-state', (st) => {
    updaterState = st;
    if (rootEl && activeTab === 'system') renderBody();
  });
  renderBody();
}

return {
  open: openStudio,
  close: closeStudio,
  dispose: closeStudio,
};

/* Ideal Antigravity — Native WebView2 Preload Bridge (MIT) */
(() => {
  if (window.__IDEAL_AGY_BOOTED__) return;
  window.__IDEAL_AGY_BOOTED__ = true;

  let nextReqId = 1, currentZoom = 1, detectedWorkspaceRoot = '', settingsSeq = 0, wpSeq = 0;
  const pendingCalls = new Map(), channelListeners = new Map(), filePathMap = new WeakMap(), pendingDropResolvers = new Map();

  function emitHostEvent(ch, payload) {
    const set = channelListeners.get(ch);
    if (!set) return;
    for (const cb of Array.from(set)) try { cb(payload); } catch (e) { console.error('[IdealAgy]', ch, e); }
  }
  function subscribeChannel(ch, cb) {
    if (typeof cb !== 'function') return () => {};
    let set = channelListeners.get(ch);
    if (!set) channelListeners.set(ch, (set = new Set()));
    set.add(cb);
    return () => set.delete(cb);
  }
  window.__IDEAL_IPC_RECV__ = (msg) => {
    if (!msg || typeof msg !== 'object') return;
    if (msg.type === 'rpc_response' && msg.id != null) {
      const e = pendingCalls.get(msg.id);
      if (e) { pendingCalls.delete(msg.id); msg.error ? e.reject(new Error(String(msg.error))) : e.resolve(msg.result); }
    } else if (msg.type === 'event' && msg.channel) emitHostEvent(msg.channel, msg.payload);
  };
  window.chrome?.webview?.addEventListener?.('message', (ev) => {
    const d = ev?.data;
    if (!d || typeof d !== 'object') return;
    if (d.__agyResolvedFiles) {
      const r = pendingDropResolvers.get(d.__agyResolvedFiles);
      if (r) { pendingDropResolvers.delete(d.__agyResolvedFiles); r(Array.isArray(d.paths) ? d.paths : []); }
      return;
    }
    if (d.type === 'rpc_response' || d.type === 'event') window.__IDEAL_IPC_RECV__(d);
  });

  const isWinWebView = !!(window.chrome?.webview || /Windows/i.test(navigator.userAgent || ''));
  const CUSTOM_SCHEME_RE = /^(plugin|agy-local-preview|agy-media):\/\/(.*)$/i;
  function rewriteCustomSchemeUrl(raw) {
    if (!isWinWebView || typeof raw !== 'string') return raw;
    const m = CUSTOM_SCHEME_RE.exec(raw.trim());
    if (!m) return raw;
    const sc = m[1].toLowerCase(), rest = m[2];
    if (/^localhost(\/|$|\?)/i.test(rest)) {
      const t = rest.slice(9);
      return `http://${sc}.localhost${t.startsWith('/') || !t ? t || '/' : '/' + t}`;
    }
    return `http://${sc}.localhost/${rest}`;
  }
  if (isWinWebView) {
    const origFetch = typeof window.fetch === 'function' ? window.fetch.bind(window) : null;
    if (origFetch) window.fetch = function (inp, init) {
      const u = typeof inp === 'string' ? inp : inp instanceof URL ? inp.href : inp instanceof Request ? inp.url : null;
      if (u) { const rw = rewriteCustomSchemeUrl(u); if (rw !== u) return origFetch(inp instanceof Request ? new Request(rw, inp) : rw, init); }
      return origFetch(inp, init);
    };
    const xhrOpen = window.XMLHttpRequest?.prototype?.open;
    if (typeof xhrOpen === 'function') XMLHttpRequest.prototype.open = function (m, u, ...r) {
      return xhrOpen.call(this, m, typeof u === 'string' ? rewriteCustomSchemeUrl(u) : u instanceof URL ? rewriteCustomSchemeUrl(u.href) : u, ...r);
    };
    const origSA = Element.prototype.setAttribute;
    Element.prototype.setAttribute = function (n, v) {
      if (typeof v === 'string' && typeof n === 'string' && (n.toLowerCase() === 'src' || n.toLowerCase() === 'href') && CUSTOM_SCHEME_RE.test(v.trim())) {
        return origSA.call(this, n, rewriteCustomSchemeUrl(v));
      }
      return origSA.call(this, n, v);
    };
    const patchProp = (ctors, prop) => {
      for (const C of ctors) {
        const d = C && Object.getOwnPropertyDescriptor(C.prototype, prop);
        if (d?.set) Object.defineProperty(C.prototype, prop, {
          configurable: true, get: d.get,
          set(v) { d.set.call(this, typeof v === 'string' && CUSTOM_SCHEME_RE.test(v.trim()) ? rewriteCustomSchemeUrl(v) : v); },
        });
      }
    };
    patchProp([window.HTMLIFrameElement, window.HTMLImageElement, window.HTMLMediaElement, window.HTMLSourceElement], 'src');
    patchProp([window.HTMLAnchorElement], 'href');
  }

  function invoke(channel, ...args) {
    return new Promise((resolve, reject) => {
      const id = nextReqId++;
      pendingCalls.set(id, { resolve, reject });
      const payload = JSON.stringify({ id, channel, args });
      try {
        if (window.__ideal_wry_ipc?.postMessage) window.__ideal_wry_ipc.postMessage(payload);
        else if (window.chrome?.webview?.postMessage) window.chrome.webview.postMessage(payload);
        else { pendingCalls.delete(id); reject(new Error('WebView2 IPC transport unavailable')); }
      } catch (err) { pendingCalls.delete(id); reject(err); }
    });
  }
  const send = (ch, ...a) => { invoke(ch, ...a).catch(() => {}); };

  const kebab = (s) => s.replace(/^[A-Z]/, (c) => c.toLowerCase()).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
  const bindInv = (map) => Object.fromEntries(Object.entries(map).map(([k, ch]) => [k, (...a) => invoke(ch, ...a)]));
  const bindSub = (map) => Object.fromEntries(Object.entries(map).map(([k, ch]) => [k, (cb) => subscribeChannel(ch, cb)]));
  const bindPfx = (pfx, spec, sub = false) => Object.fromEntries(spec.split(' ').map((tok) => {
    const [k, ch] = tok.split(':');
    const base = sub && k.startsWith('on') ? k.slice(2) : k;
    const chan = pfx + (ch || kebab(pfx === 'webview:' ? base.replace('Webview', '') : base));
    return [k, sub ? (cb) => subscribeChannel(chan, cb) : (...a) => invoke(chan, ...a)];
  }));

  // Frameless Antigravity window drag, dblclick maximize & 8-edge resize
  (() => {
    let isMax = false, activeCursor = '';
    subscribeChannel('window:maximized-changed', (v) => { isMax = v === true; });
    setTimeout(() => { invoke('window:is-maximized').then((v) => { isMax = v === true; }).catch(() => {}); }, 120);
    const INTERACTIVE = 'button,a,input,select,textarea,label,[role="button"],[role="menuitem"],[role="menu"],[role="tab"],[role="option"],[contenteditable="true"],#ideal-studio-modal,#ideal-agy-titlebar-actions';
    const edgeAt = (x, y) => {
      if (isMax) return null;
      const w = window.innerWidth, h = window.innerHeight, l = x < 6, r = x >= w - 6, t = y < 6, b = y >= h - 6;
      if ((t && x < 12) || (l && y < 12)) return 'NorthWest';
      if ((t && x >= w - 12) || (r && y < 12)) return 'NorthEast';
      if ((b && x < 12) || (l && y >= h - 12)) return 'SouthWest';
      if ((b && x >= w - 12) || (r && y >= h - 12)) return 'SouthEast';
      return t ? 'North' : b ? 'South' : l ? 'West' : r ? 'East' : null;
    };
    const curMap = { North: 'ns-resize', South: 'ns-resize', East: 'ew-resize', West: 'ew-resize', NorthWest: 'nwse-resize', SouthEast: 'nwse-resize', NorthEast: 'nesw-resize', SouthWest: 'nesw-resize' };
    const isDragEl = (target, y) => {
      if (!target || !(target instanceof Element) || target.closest(INTERACTIVE)) return false;
      for (let cur = target; cur && cur !== document.documentElement; cur = cur.parentElement) {
        const cs = window.getComputedStyle(cur);
        const reg = cs.webkitAppRegion || cs.getPropertyValue('-webkit-app-region') || cs.getPropertyValue('app-region');
        if (reg === 'no-drag') return false;
        if (reg === 'drag') return true;
      }
      return y <= 36;
    };
    window.addEventListener('pointermove', (e) => {
      const c = curMap[edgeAt(e.clientX, e.clientY)] || '';
      if (c !== activeCursor) { activeCursor = c; if (document.documentElement) document.documentElement.style.cursor = c; }
    }, { passive: true, capture: true });
    window.addEventListener('mousedown', (e) => {
      if (e.button !== 0) return;
      const edge = edgeAt(e.clientX, e.clientY);
      if (edge && !(e.target instanceof Element && e.target.closest(INTERACTIVE) && e.clientY <= 36)) { e.preventDefault(); send('window:start-resize', edge); return; }
      if (isDragEl(e.target, e.clientY)) { e.preventDefault(); if (e.detail === 2) send('window:toggle-maximize'); else if (e.detail === 1) send('window:start-drag'); }
    }, true);
  })();

  // WebView2 Drag & Drop OS file path resolution
  function resolveDroppedFilePaths(files) {
    const list = Array.from(files || []);
    if (!list.length) return Promise.resolve([]);
    if (list.every((f) => filePathMap.has(f) || typeof f.path === 'string')) return Promise.resolve(list.map((f) => filePathMap.get(f) || f.path || ''));
    if (!window.chrome?.webview?.postMessageWithAdditionalObjects) return Promise.resolve(list.map((f) => f.path || ''));
    return new Promise((resolve) => {
      const token = 'drop_' + Date.now() + '_' + nextReqId++;
      const done = (paths) => { clearTimeout(timer); pendingDropResolvers.delete(token); resolve(paths); };
      const timer = setTimeout(() => done(list.map((f) => f.path || '')), 800);
      pendingDropResolvers.set(token, (paths) => {
        list.forEach((f, i) => { const p = paths[i]; if (p) { filePathMap.set(f, p); try { Object.defineProperty(f, 'path', { value: p, configurable: true }); } catch {} } });
        done(paths);
      });
      try { window.chrome.webview.postMessageWithAdditionalObjects({ __agyResolveFiles: token }, list); }
      catch { done(list.map((f) => f.path || '')); }
    });
  }

  window.addEventListener('drop', (ev) => {
    if (ev.__idealReplayed) return;
    const files = ev.dataTransfer?.files;
    if (!files?.length) return;
    const list = Array.from(files);
    if (list.every((f) => filePathMap.has(f) || typeof f.path === 'string')) {
      if (window.__IDEAL_AGY_UI__?._handleDropIntercept?.(ev, list)) { ev.preventDefault(); ev.stopImmediatePropagation(); }
      return;
    }
    ev.preventDefault(); ev.stopImmediatePropagation();
    const target = ev.target || document.body, { altKey, ctrlKey, shiftKey, metaKey, clientX, clientY } = ev;
    resolveDroppedFilePaths(list).then(() => {
      if (window.__IDEAL_AGY_UI__?._handleDropIntercept?.({ altKey, target, clientX, clientY }, list)) return;
      try {
        const dt = new DataTransfer();
        for (const f of list) dt.items.add(f);
        const replay = new DragEvent('drop', { bubbles: true, cancelable: true, clientX, clientY, altKey, ctrlKey, shiftKey, metaKey, dataTransfer: dt });
        Object.defineProperty(replay, '__idealReplayed', { value: true });
        target.dispatchEvent(replay);
      } catch {}
    });
  }, true);

  // --- Antigravity 2.40.0 Preload Bridge Parity ---
  const wcvBrowserAPI = {
    isThreeLayerStack: false,
    ...bindPfx('wcv:', 'acquire show hide setBounds:set-bounds-sync setThemeColor setPinned setAgentControlling setOverlayActive setPortalOverlayOpen elevate setDragOver demote find stopFind focusHub navigate control sendMouse sendKey insertText setViewportSize capturePage dispose pushCursorState ackRemoteControlCommand:remote-control-command-ack reclaimRemoteControl'),
    ...bindPfx('wcv:', 'onGuestEvent onZOrderChanged onShortcutForwarded onCursorChanged onRemoteControlCommand', true),
  };

  window.nativeNotifications = { ...bindPfx('notification:', 'send openSystemPreferences'), ...bindSub({ onClicked: 'notification:clicked' }) };
  window.nativeStorage = { ...bindPfx('storage:', 'getItems updateItems'), ...bindSub({ onChanged: 'storage:changed' }) };
  window.agent = bindInv({ updateActiveAgentCount: 'agent:update-active-count' });
  window.extensions = bindInv({ sendAuthorities: 'extensions:send-authorities' });
  window.dialog = {
    showOpenDialog: async (...a) => { const p = await invoke('dialog:open-workspace', ...a); if (typeof p === 'string' && p) detectedWorkspaceRoot = p; return p; },
    showOpenMultipleFolderDialog: async (...a) => { const l = await invoke('dialog:open-workspaces', ...a); if (Array.isArray(l) && typeof l[0] === 'string' && l[0]) detectedWorkspaceRoot = l[0]; return l; },
  };
  window.logs = bindInv({ getElectronLogs: 'logs:electron' });
  window.deepLink = { ...bindInv({ getStoredDeepLink: 'deep-link:get-stored' }), ...bindSub({ onDeepLink: 'deep-link' }) };
  window.electronUpdater = { ...bindPfx('updater:', 'applyUpdate:apply quitAndInstall checkForUpdates getState'), ...bindSub({ onStateChanged: 'updater:state-changed' }) };
  window.ide = bindInv({ isInstalled: 'ide:is-installed' });
  window.wsl = bindPfx('wsl:', 'getState connect');
  window.desktopMic = bindPfx('mic:', 'getAccessStatus requestAccess openSystemPreferences');
  window.sshRemote = { ...bindPfx('ssh:', 'getState listHosts connect chooseConfigFile forgetRecentHost openLocalWindow stopServer takeIntent'), ...bindPfx('ssh:', 'onProgress onIntent', true) };
  window.agyComputerPreview = {
    ...bindPfx('computer-preview:', 'open answer renew close getActive getActiveAgents getActiveAgentScopes stopAll stopAgent getFinalScreenshots dismissFinalScreenshots clearConversationFinalScreenshots openFinishedApp'),
    ...bindPfx('computer-permissions:', 'getPermissions:get openPermissionSettings:open-settings closePermissionGuide:close-guide relaunchApp:relaunch syncAgentAttention getParkedConfirmation confirmParkedOp getAppPolicies setAppPolicy getAppConsent setAppPolicyFromCard:set-app-policy revokeAllAlways'),
    ...bindPfx('computer-preview:', 'onActive onActiveAgents onActiveAgentScopes onStopAll:stopped-all onFinalScreenshots', true),
  };

  window.electronNative = {
    customWindowControls: true,
    scriptJailProtocol: 2,
    getZoomLevel: () => currentZoom,
    getPathForFile: (f) => (f && (filePathMap.get(f) || f.path)) || '',
    zoomIn: () => ((currentZoom = Math.min(3, +(currentZoom + 0.1).toFixed(2))), invoke('window:zoom-in', currentZoom)),
    zoomOut: () => ((currentZoom = Math.max(0.5, +(currentZoom - 0.1).toFixed(2))), invoke('window:zoom-out', currentZoom)),
    resetZoom: () => ((currentZoom = 1), invoke('window:reset-zoom', 1)),
    subscribeWebviewSecurityState: (id, cb) => subscribeChannel('webview:security-state-changed', (ev) => { if (!ev || ev.webContentsId === id || id == null) cb(ev); }),
    wcvBrowser: wcvBrowserAPI,
    actuatorProxy: bindPfx('actuator:', 'unary streamStart streamCancel'),
    ...bindPfx('window:', 'setTitleBarOverlay minimize maximize unmaximize isMaximized close toggleDevTools showContextMenu closeContextMenu'),
    ...bindPfx('webview:', 'respondWebviewDeviceChooser:device-chooser-response getWebviewMemoryUsage executeJavaScriptInIsolatedWorld:execute-js-isolated-world listWebviewFrames executeJavaScriptInFrameIsolatedWorld:execute-js-frame-isolated-world allowWebviewCertificate clearWebviewSiteData listWebviewCookieSites clearWebviewCookiesForSite clearAllWebviewData setWebviewDownloadDirectory:set-download-dir setWebviewAgentControlled openWebviewDownload showWebviewDownloadInFolder cancelWebviewDownload resolveWebviewDownload downloadWebviewImage setWebviewDialogPolicy handleWebviewDialog:handle-javascript-dialog getWebviewNetworkRequests clearWebviewNetworkRequests respondWebviewPrompt:prompt-response setWebviewFileChooserPolicy handleWebviewFileChooser setWebviewInputFiles resolveWebviewUploadFiles setWebviewWebMcpEnabled:webmcp-set-enabled listWebviewWebMcpTools:webmcp-list-tools callWebviewWebMcpTool:webmcp-call-tool cancelWebviewWebMcpToolCall:webmcp-cancel-tool-call'),
    ...bindInv({
      openExternal: 'shell:open-external', relaunchApp: 'app:relaunch', revealInFilePicker: 'shell:reveal-in-file-picker',
      getDefaultDownloadDirectory: 'dialog:get-default-download-dir', selectDownloadDirectory: 'dialog:select-download-dir',
      runScriptInJail: 'script-jail:run', abortScriptJail: 'script-jail:abort', warmScriptJail: 'script-jail:warm',
      listChromeProfiles: 'list-chrome-profiles', listChromeCookieSites: 'list-chrome-cookie-sites', importChromeCookiesForSite: 'import-chrome-cookies-for-site',
    }),
    ...bindSub({ onMaximizedChange: 'window:maximized-changed' }),
    ...bindPfx('webview:', 'onWebviewDeviceChooserEvent:device-chooser onWebviewOpenNewTab onWebviewFaviconUpdated onWebviewDownloadProgress onWebviewDialogOpening:javascript-dialog-opening onWebviewNetworkRequest:network-request-updated onWebviewPromptRequest onWebviewFileChooserOpened', true),
  };

  // --- Clean UI Contribution Registry & CSP-Safe Host Lazy Module Loader ---
  const loadedModules = new Map(), loadingModules = new Map(), moduleErrors = new Map(), contextMenuProviders = new Map(), toolbarActions = new Map();
  let currentSettings = null, wallpaperToken = null, lastWallpaperPath = '';

  function syncWs(cand) {
    if (cand && cand !== detectedWorkspaceRoot) {
      detectedWorkspaceRoot = cand;
      invoke('ideal:set-active-workspace', cand).catch(() => {});
    }
    return detectedWorkspaceRoot;
  }
  function detectActiveWorkspaceRoot() {
    try {
      const qs = new URLSearchParams(window.location.search);
      const fromUrl = qs.get('workspace') || qs.get('folder') || qs.get('root');
      if (fromUrl && (/^[a-zA-Z]:[\\/]/.test(fromUrl) || fromUrl.startsWith('/') || fromUrl.startsWith('file://'))) return syncWs(fromUrl);
      const el = document.querySelector('[data-workspace-path],[data-testid="workspace-trust-folder"],[data-testid="project-selector-trigger"][title]');
      if (el) {
        const cand = (el.getAttribute('data-workspace-path') || el.getAttribute('title') || el.textContent || '').trim();
        if (/^([a-zA-Z]:[\\/]|\\\\|file:\/\/\/)/.test(cand)) return syncWs(cand);
      }
    } catch {}
    return detectedWorkspaceRoot;
  }

  const registry = {
    invoke, subscribe: subscribeChannel, rewriteCustomSchemeUrl,
    getSettings: () => currentSettings, getActiveWorkspaceRoot: detectActiveWorkspaceRoot,
    registerContextMenuProvider(id, fn) { contextMenuProviders.set(id, fn); return () => contextMenuProviders.delete(id); },
    collectContextMenuItems(ctx) {
      const items = [];
      for (const fn of contextMenuProviders.values()) try { const a = fn(ctx); if (Array.isArray(a)) items.push(...a); } catch {}
      return items;
    },
    registerToolbarAction(id, spec) { toolbarActions.set(id, spec); renderToolbarDock(); return () => { toolbarActions.delete(id); renderToolbarDock(); }; },
    _registerLoadedModule(name, api, err) {
      if (err) moduleErrors.set(name, String(err)); else { moduleErrors.delete(name); loadedModules.set(name, api || {}); }
    },
    async loadModule(name) {
      if (loadedModules.has(name)) return loadedModules.get(name);
      if (loadingModules.has(name)) return loadingModules.get(name);
      const p = (async () => {
        moduleErrors.delete(name);
        const res = await invoke('ideal:load-module', name);
        if (moduleErrors.has(name)) throw new Error(moduleErrors.get(name));
        if (loadedModules.has(name)) return loadedModules.get(name);
        if (!res?.injected) throw new Error(`Lazy module "${name}" not injected`);
        const fb = {}; loadedModules.set(name, fb); return fb;
      })().finally(() => loadingModules.delete(name));
      loadingModules.set(name, p); return p;
    },
    unloadModule(name) { const m = loadedModules.get(name); if (m?.dispose) try { m.dispose(); } catch {} loadedModules.delete(name); },
    async openStudio(tab) { (await registry.loadModule('studio_panel'))?.open?.(tab); },
    async toggleLanguage() {
      const updated = await invoke('ideal:update-settings', { language: currentSettings?.language === 'ru' ? 'en' : 'ru' }).catch(() => null);
      if (updated) await registry.applySettings(updated);
      return updated;
    },
    async applySettings(s) {
      const seq = ++settingsSeq; currentSettings = s;
      syncLangToggleButton(s); applyBaseVisuals(s);
      const sync = async (cond, name, fn, arg) => {
        if (seq !== settingsSeq) return;
        if (cond) { const m = await registry.loadModule(name); if (seq === settingsSeq) m?.[fn]?.(arg); }
        else registry.unloadModule(name);
      };
      await sync(s.skvozaFilesEnabled, 'skvoza_files', 'enable', s);
      await sync(s.subagentBadgesEnabled, 'subagent_badges', 'enable', s);
      await sync(true, 'profile_analytics', 'enable', s);
      await sync(s.language === 'ru', 'i18n_ru', 'enable');
      await sync(s.hudEnabled, 'hud_telemetry', 'enable', s);
      await sync(s.seasonalFx && s.seasonalFx !== 'off', 'seasonal_fx', 'start', s.seasonalFx);
      if (seq === settingsSeq) emitHostEvent('ideal:settings-updated', s);
    },
    resolveLargeFilePreview: null, annotateSubagentModel: null, _handleDropIntercept: null,
  };
  window.__IDEAL_AGY_UI__ = registry;

  async function applyBaseVisuals(s) {
    const hasWp = !!(s.wallpaperPath?.trim()), safeFont = (s.fontFamily || '').replace(/["\\\r\n;{}]/g, '').trim();
    const hasFontSize = Number(s.fontSize) >= 11 && Number(s.fontSize) <= 24, isGlass = s.uiStyle === 'glass' && hasWp, isCompact = s.uiStyle === 'compact';
    const customCss = (s.customCss || '').trim(), needsStyle = hasWp || !!safeFont || hasFontSize || isGlass || isCompact || !!customCss;
    let styleEl = document.getElementById('ideal-agy-base-style');
    if (!needsStyle) styleEl?.remove();
    else {
      if (!styleEl) { styleEl = document.createElement('style'); styleEl.id = 'ideal-agy-base-style'; (document.head || document.documentElement).appendChild(styleEl); }
      const wpOp = Math.min(0.95, Math.max(0.05, Number(s.wallpaperOpacity ?? 0.22))), bgAlpha = Math.round((1 - Math.min(0.82, wpOp * 0.85)) * 100);
      const wpRule = hasWp ? `#root{position:relative;z-index:1;background-color:transparent!important}#root>div{background-color:color-mix(in srgb,var(--background,#131313) ${bgAlpha}%,transparent)!important}` : '';
      const stRule = isGlass ? `[data-testid="conversation-list-sidebar"],[data-testid="agent-message-bubble"],[data-testid="user-message-bubble"]{backdrop-filter:blur(14px) saturate(118%)!important;background-color:color-mix(in srgb,var(--background,#161616) 76%,transparent)!important}` : isCompact ? `body{line-height:1.36}[data-testid="agent-message-bubble"],[data-testid="user-message-bubble"]{padding-top:6px!important;padding-bottom:6px!important}` : '';
      const fontRule = safeFont ? `body,button,input,textarea{font-family:"${safeFont}",system-ui,sans-serif!important}` : '';
      const sizeRule = hasFontSize ? `:root{--font-size:${Number(s.fontSize)}px}` : '';
      styleEl.textContent = `${wpRule}${stRule}${fontRule}${sizeRule}${customCss}`;
    }
    const exWp = document.getElementById('ideal-agy-wallpaper-layer');
    if (!hasWp) {
      wpSeq++; exWp?.remove(); lastWallpaperPath = '';
      if (wallpaperToken) { invoke('ideal:revoke-stream', wallpaperToken).catch(() => {}); wallpaperToken = null; }
      return;
    }
    const wpOp = Math.min(0.95, Math.max(0.05, Number(s.wallpaperOpacity ?? 0.22)));
    if (exWp && lastWallpaperPath === s.wallpaperPath) { exWp.style.opacity = String(wpOp); exWp.style.filter = `blur(${s.wallpaperBlur ?? 6}px)`; return; }
    const seq = ++wpSeq;
    try {
      const minted = await invoke('ideal:mint-media', s.wallpaperPath);
      if (seq !== wpSeq) { if (minted?.token) invoke('ideal:revoke-stream', minted.token).catch(() => {}); return; }
      if (!minted?.url) return;
      if (wallpaperToken && wallpaperToken !== minted.token) invoke('ideal:revoke-stream', wallpaperToken).catch(() => {});
      wallpaperToken = minted.token; lastWallpaperPath = s.wallpaperPath;
      let layer = document.getElementById('ideal-agy-wallpaper-layer');
      if (!layer) {
        layer = document.createElement('div'); layer.id = 'ideal-agy-wallpaper-layer'; layer.setAttribute('data-ideal-no-translate', '1');
        Object.assign(layer.style, { position: 'fixed', inset: '0', zIndex: '0', pointerEvents: 'none', overflow: 'hidden' });
        document.body?.prepend(layer);
      }
      layer.style.opacity = String(wpOp); layer.style.filter = `blur(${s.wallpaperBlur ?? 6}px)`; layer.innerHTML = '';
      const mediaEl = document.createElement((minted.mime || '').startsWith('video/') ? 'video' : 'img');
      mediaEl.src = minted.url;
      if (mediaEl.tagName === 'VIDEO') Object.assign(mediaEl, { autoplay: true, loop: true, muted: true, playsInline: true });
      Object.assign(mediaEl.style, { width: '100%', height: '100%', objectFit: 'cover' });
      layer.appendChild(mediaEl);
    } catch {}
  }

  function renderToolbarDock() {
    if (!document.body) return;
    let dock = document.getElementById('ideal-agy-toolbar-dock');
    if (toolbarActions.size === 0) { dock?.remove(); return; }
    if (!dock) {
      dock = document.createElement('div'); dock.id = 'ideal-agy-toolbar-dock'; dock.setAttribute('data-ideal-no-translate', '1');
      Object.assign(dock.style, { position: 'fixed', bottom: '12px', left: '12px', zIndex: '99990', display: 'flex', gap: '6px' });
      document.body.appendChild(dock);
    }
    dock.innerHTML = '';
    for (const [id, spec] of toolbarActions.entries()) {
      const btn = document.createElement('button'); btn.type = 'button'; btn.dataset.idealAction = id; btn.title = spec.title || spec.label; btn.textContent = spec.label;
      Object.assign(btn.style, { background: 'rgba(24,24,24,0.9)', color: '#e5e5e5', border: '1px solid rgba(255,255,255,0.1)', borderRadius: '8px', padding: '4px 10px', fontSize: '12px', fontWeight: '500', cursor: 'pointer', backdropFilter: 'blur(8px)' });
      btn.onclick = () => spec.onClick?.();
      dock.appendChild(btn);
    }
  }

  // Pixel-accurate native titlebar controls (Studio icon + RU/EN) aligned to Antigravity's `- □ ×` buttons
  let tbObs = null;
  function findMinRect() {
    const exact=document.querySelector('button[aria-label="Minimize"],button[title="Minimize"],button[aria-label="Свернуть"],button[title="Свернуть"]');
    if(exact){const r=exact.getBoundingClientRect();if(r.height>=16&&r.height<=42&&r.width>=16&&r.top>=0&&r.top<=24)return r;}
    const topBtns=[];
    for(const b of document.querySelectorAll('button')){if(b.closest('#ideal-agy-titlebar-actions,#ideal-studio-modal'))continue;const r=b.getBoundingClientRect();if(r.top>=0&&r.bottom<=44&&r.height>=16&&r.width>=16&&r.width<=52&&r.right>=window.innerWidth-180)topBtns.push(r);}
    return topBtns.length>=3?(topBtns.sort((a,b)=>a.left-b.left),topBtns[topBtns.length-3]):null;
  }
  function posTb(){
    const bar=document.getElementById('ideal-agy-titlebar-actions');if(!bar)return false;const mr=findMinRect();
    if(!mr)return Object.assign(bar.style,{top:'4px',height:'24px',right:'106px'}),false;
    const h=Math.round(mr.height);
    Object.assign(bar.style,{top:`${Math.round(mr.top)}px`,height:`${h}px`,right:`${Math.max(96,Math.round(window.innerWidth-mr.left+4))}px`});
    for(const c of bar.children){c.style.height=`${h}px`;if(c.id==='ideal-agy-studio-trigger')c.style.width=`${h}px`;}
    return true;
  }

  function mkTbBtn(id, icon, onClick) {
    const b = document.createElement('button');
    b.id = id; b.type = 'button';
    Object.assign(b.style, {
      height: '24px', minWidth: icon ? '24px' : '28px', width: icon ? '24px' : 'auto', padding: icon ? '0' : '0 7px',
      display: 'inline-flex', alignItems: 'center', justifyContent: 'center', borderRadius: '6px', background: 'transparent',
      color: 'var(--foreground, #fafafa)', opacity: '0.68', border: 'none', fontSize: '11.5px', fontWeight: '500',
      lineHeight: '1', letterSpacing: '0.02em', fontFamily: 'inherit', cursor: 'default', WebkitAppRegion: 'no-drag',
      transition: 'background-color 120ms ease, opacity 120ms ease',
    });
    b.onmouseenter = () => { b.style.opacity = '1'; b.style.backgroundColor = 'color-mix(in srgb, currentColor 10%, transparent)'; };
    b.onmouseleave = () => { b.style.opacity = '0.68'; b.style.backgroundColor = 'transparent'; };
    b.onclick = (e) => { e.stopPropagation(); onClick(); };
    return b;
  }

  function syncLangToggleButton(s) {
    if (!document.body) return;
    let bar = document.getElementById('ideal-agy-titlebar-actions');
    if (!bar) {
      bar = document.createElement('div');
      bar.id = 'ideal-agy-titlebar-actions';
      bar.setAttribute('data-ideal-no-translate', '1');
      Object.assign(bar.style, { position: 'fixed', top: '4px', right: '106px', height: '24px', zIndex: '99991', display: 'inline-flex', alignItems: 'center', gap: '2px', WebkitAppRegion: 'no-drag' });
      const st = mkTbBtn('ideal-agy-studio-trigger', true, () => registry.openStudio().catch(() => {}));
      st.innerHTML = '<svg aria-hidden="true" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"><line x1="2.5" y1="4.5" x2="13.5" y2="4.5"/><circle cx="6" cy="4.5" r="1.5" fill="var(--background,#131313)"/><line x1="2.5" y1="11.5" x2="13.5" y2="11.5"/><circle cx="10.5" cy="11.5" r="1.5" fill="var(--background,#131313)"/></svg>';
      const lb = mkTbBtn('ideal-agy-lang-toggle', false, () => registry.toggleLanguage().catch(() => {}));
      bar.append(st, lb);
      document.body.appendChild(bar);
      window.addEventListener('resize', posTb, { passive: true });
      let tries = 0;
      tbObs = new MutationObserver(() => { if (posTb() || ++tries > 40) { tbObs?.disconnect(); tbObs = null; } });
      tbObs.observe(document.body, { childList: true, subtree: true });
      setTimeout(posTb, 250); setTimeout(posTb, 1000);
    }
    const isRu = (s?.language || 'ru') === 'ru';
    const lb = document.getElementById('ideal-agy-lang-toggle');
    if (lb) {
      lb.textContent = isRu ? 'RU' : 'EN';
      lb.title = isRu ? 'Язык: Русский (EN)' : 'Language: English (RU)';
      lb.setAttribute('aria-label', lb.title);
    }
    const st = document.getElementById('ideal-agy-studio-trigger');
    if (st) { st.title = 'Ideal Studio (Alt+Shift+S)'; st.setAttribute('aria-label', st.title); }
    posTb();
  }

  subscribeChannel('ideal:open-studio',(t)=>registry.openStudio(typeof t==='string'?t:undefined).catch(()=>{}));
  subscribeChannel('ideal:toggle-language',()=>registry.toggleLanguage().catch(()=>{}));
  subscribeChannel('ideal:settings-pushed',(s)=>{if(s)registry.applySettings(s).catch(()=>{});});
  subscribeChannel('ideal:updater-state',(u)=>{if(u?.availableVersion||loadedModules.has('launcher_updater'))registry.loadModule('launcher_updater').then((m)=>m?.onState?.(u)).catch(()=>{});});
  const boot = () => {
    detectActiveWorkspaceRoot();
    invoke('ideal:get-settings').then((s) => s && registry.applySettings(s)).catch(() => {});
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot, { once: true });
  else boot();
})();

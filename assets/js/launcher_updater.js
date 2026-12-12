/* Ideal Antigravity — Lazy Launcher Update Notification Banner (MIT)
 * Loaded on demand ONLY when an update is available, downloading, or ready.
 */
let bannerEl = null;
let lastState = null;
let unsubSettings = null;
let unsubUpdater = null;

function removeBanner() {
  if (bannerEl) {
    bannerEl.remove();
    bannerEl = null;
  }
}

function renderBanner(st) {
  if (!st || !st.availableVersion || !['available', 'downloading', 'ready'].includes(st.status)) {
    removeBanner();
    return;
  }
  lastState = st;
  const isRu = (registry.getSettings()?.language || 'ru') === 'ru';

  if (!bannerEl) {
    bannerEl = document.createElement('div');
    bannerEl.id = 'ideal-update-banner';
    bannerEl.setAttribute('data-ideal-no-translate', '1');
    Object.assign(bannerEl.style, {
      position: 'fixed',
      top: '70px',
      right: '16px',
      width: '336px',
      padding: '12px 14px',
      borderRadius: '12px',
      background: '#18181b',
      border: '1px solid rgba(255, 255, 255, 0.12)',
      boxShadow: '0 16px 40px rgba(0, 0, 0, 0.62)',
      color: '#f0f0f2',
      fontFamily: '"Segoe UI", system-ui, -apple-system, sans-serif',
      zIndex: '99994',
      display: 'flex',
      flexDirection: 'column',
      gap: '9px',
    });
    document.body.appendChild(bannerEl);
  }
  bannerEl.innerHTML = '';

  const top = document.createElement('div');
  Object.assign(top.style, { display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '8px' });

  const title = document.createElement('div');
  title.style.fontSize = '13px';
  title.style.fontWeight = '600';
  title.textContent = isRu
    ? `Доступно обновление ${st.availableVersion}`
    : `Launcher update ${st.availableVersion}`;

  const closeBtn = document.createElement('button');
  closeBtn.type = 'button';
  closeBtn.textContent = '×';
  closeBtn.title = isRu ? 'Скрыть для этой версии' : 'Skip this version';
  Object.assign(closeBtn.style, {
    width: '22px',
    height: '22px',
    borderRadius: '6px',
    border: 'none',
    background: 'transparent',
    color: '#8e8e94',
    fontSize: '16px',
    lineHeight: '1',
    cursor: 'pointer',
  });
  closeBtn.onclick = () => {
    registry.invoke('ideal:updater-skip', st.availableVersion).catch(() => {});
    removeBanner();
  };
  top.append(title, closeBtn);

  const desc = document.createElement('div');
  Object.assign(desc.style, {
    fontSize: '12px',
    color: '#9c9ca4',
    lineHeight: '1.35',
    overflow: 'hidden',
    textOverflow: 'ellipsis',
    whiteSpace: 'nowrap',
  });
  const firstNoteLine = (st.releaseNotes || '')
    .split(/\r?\n/)
    .map((l) => l.replace(/^#+\s*|[-*]\s*/, '').trim())
    .find(Boolean);
  desc.textContent =
    st.status === 'downloading'
      ? isRu
        ? `Скачивание обновления: ${st.downloadPct || 0}%`
        : `Downloading update: ${st.downloadPct || 0}%`
      : st.status === 'ready'
        ? isRu
          ? 'Готово к установке и перезапуску'
          : 'Ready to install and restart'
        : firstNoteLine || (isRu ? 'Новая версия Ideal Antigravity' : 'New version of Ideal Antigravity');

  bannerEl.append(top, desc);

  if (st.status === 'downloading' || st.status === 'ready') {
    const track = document.createElement('div');
    Object.assign(track.style, {
      height: '4px',
      borderRadius: '4px',
      background: '#2a2a2e',
      overflow: 'hidden',
    });
    const fill = document.createElement('div');
    Object.assign(fill.style, {
      height: '100%',
      width: `${st.status === 'ready' ? 100 : Math.max(4, st.downloadPct || 0)}%`,
      background: '#ececef',
      transition: 'width 150ms ease',
    });
    track.appendChild(fill);
    bannerEl.appendChild(track);
  }

  const actions = document.createElement('div');
  Object.assign(actions.style, { display: 'flex', justifyContent: 'flex-end', gap: '8px', marginTop: '2px' });

  const detailsBtn = document.createElement('button');
  detailsBtn.type = 'button';
  detailsBtn.textContent = isRu ? 'Подробнее' : 'Details';
  Object.assign(detailsBtn.style, {
    height: '28px',
    padding: '0 10px',
    borderRadius: '7px',
    background: '#252529',
    color: '#e4e4e7',
    border: '1px solid rgba(255,255,255,0.1)',
    fontSize: '12px',
    fontWeight: '500',
    cursor: 'pointer',
  });
  detailsBtn.onclick = () => registry.openStudio?.('system');

  const primaryBtn = document.createElement('button');
  primaryBtn.type = 'button';
  const isReady = st.status === 'ready';
  const isBusy = st.status === 'downloading';
  primaryBtn.disabled = isBusy;
  primaryBtn.textContent = isReady
    ? isRu
      ? 'Перезапустить'
      : 'Restart & Update'
    : isBusy
      ? isRu
        ? 'Скачивание…'
        : 'Downloading…'
      : isRu
        ? 'Обновить'
        : 'Update';
  Object.assign(primaryBtn.style, {
    height: '28px',
    padding: '0 12px',
    borderRadius: '7px',
    background: '#ececef',
    color: '#141414',
    border: 'none',
    fontSize: '12px',
    fontWeight: '600',
    cursor: isBusy ? 'default' : 'pointer',
    opacity: isBusy ? '0.6' : '1',
  });
  primaryBtn.onclick = () => {
    if (isReady) {
      registry.invoke('ideal:updater-install').catch(() => {});
    } else if (!isBusy) {
      registry.invoke('ideal:updater-download').catch(() => {});
    }
  };

  actions.append(detailsBtn, primaryBtn);
  bannerEl.appendChild(actions);
}

return {
  onState(st) {
    if (!unsubUpdater) {
      unsubUpdater = registry.subscribe('ideal:updater-state', renderBanner);
    }
    if (!unsubSettings) {
      unsubSettings = registry.subscribe('ideal:settings-pushed', () => {
        if (lastState) renderBanner(lastState);
      });
    }
    renderBanner(st);
  },
  dispose() {
    removeBanner();
    lastState = null;
    if (unsubUpdater) { unsubUpdater(); unsubUpdater = null; }
    if (unsubSettings) { unsubSettings(); unsubSettings = null; }
  },
};

/* Ideal Antigravity — Lazy TPS/Quota HUD & Per-Chat Auto-Drafts (MIT)
 * Loaded strictly when hudEnabled === true (0 MB / 0% CPU when disabled).
 */
let hudEl = null;
let pollTimer = null;
let draftTimer = null;
let lastDraftText = '';
let inputHandler = null;

function currentChatKey() {
  const path = window.location.pathname.replace(/[^a-zA-Z0-9_-]+/g, '_');
  const hash = window.location.hash.replace(/#t=[^&]+/, '').replace(/[^a-zA-Z0-9_-]+/g, '_');
  return (`chat_${path}_${hash}`).slice(0, 64) || 'chat_default';
}

function readComposerText() {
  const el =
    document.querySelector('[contenteditable="true"][role="textbox"]') ||
    document.querySelector('textarea');
  if (!el) return '';
  return el.tagName === 'TEXTAREA' ? el.value : el.textContent || '';
}

function scheduleDraftSave() {
  if (draftTimer) clearTimeout(draftTimer);
  draftTimer = setTimeout(() => {
    const text = readComposerText();
    if (!text.trim() || text === lastDraftText) return;
    lastDraftText = text;
    registry.invoke('ideal:save-draft', currentChatKey(), text).catch(() => {});
  }, 1500);
}

async function refreshHud() {
  if (!hudEl || document.hidden) return;
  try {
    const [stats, mem] = await Promise.all([
      registry.invoke('ideal:get-stats'),
      registry.invoke('ideal:get-host-memory'),
    ]);
    const quota =
      stats?.quotaRemainingPct != null ? `${Math.round(stats.quotaRemainingPct)}%` : 'OK';
    hudEl.textContent = `TPS ${(stats?.liveTps ?? 0).toFixed(1)} · RAM ${mem?.workingSetMb ?? 0} MB · Quota ${quota}`;
  } catch {}
}

return {
  enable() {
    if (hudEl) return;
    hudEl = document.createElement('div');
    hudEl.id = 'ideal-agy-hud';
    hudEl.setAttribute('data-ideal-no-translate', '1');
    Object.assign(hudEl.style, {
      position: 'fixed',
      bottom: '12px',
      right: '14px',
      zIndex: '99989',
      padding: '5px 10px',
      borderRadius: '8px',
      background: 'rgba(24, 24, 24, 0.92)',
      border: '1px solid rgba(255, 255, 255, 0.09)',
      color: '#d4d4d4',
      fontSize: '11px',
      fontVariantNumeric: 'tabular-nums',
      fontFamily: 'ui-monospace, Consolas, monospace',
      backdropFilter: 'blur(8px)',
      pointerEvents: 'none',
    });
    hudEl.textContent = 'TPS 0.0 · RAM …';
    document.body.appendChild(hudEl);

    inputHandler = () => scheduleDraftSave();
    window.addEventListener('input', inputHandler, true);
    refreshHud();
    pollTimer = setInterval(refreshHud, 4000);
  },
  dispose() {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    if (draftTimer) {
      clearTimeout(draftTimer);
      draftTimer = null;
    }
    if (inputHandler) {
      window.removeEventListener('input', inputHandler, true);
      inputHandler = null;
    }
    if (hudEl) {
      hudEl.remove();
      hudEl = null;
    }
  },
};

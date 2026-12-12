/* Ideal Antigravity — Lazy Seasonal Ambient Effects (MIT)
 * Strictly 0 MB / 0% CPU when disabled; auto-pauses when window is hidden.
 */
let canvas = null;
let rafId = null;
let resizeHandler = null;
let mode = 'off';

function teardown() {
  if (rafId != null) {
    cancelAnimationFrame(rafId);
    rafId = null;
  }
  if (resizeHandler) {
    window.removeEventListener('resize', resizeHandler);
    resizeHandler = null;
  }
  if (canvas) {
    canvas.remove();
    canvas = null;
  }
  mode = 'off';
}

return {
  start(nextMode) {
    teardown();
    if (!nextMode || nextMode === 'off') return;
    mode = nextMode;

    canvas = document.createElement('canvas');
    canvas.id = 'ideal-agy-seasonal-fx';
    canvas.setAttribute('data-ideal-no-translate', '1');
    Object.assign(canvas.style, {
      position: 'fixed',
      inset: '0',
      width: '100%',
      height: '100%',
      zIndex: '1',
      pointerEvents: 'none',
    });
    document.body.appendChild(canvas);

    const ctx = canvas.getContext('2d');
    let vw = window.innerWidth;
    let vh = window.innerHeight;
    const resize = () => {
      if (!canvas || !ctx) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      vw = window.innerWidth;
      vh = window.innerHeight;
      canvas.width = Math.round(vw * dpr);
      canvas.height = Math.round(vh * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();
    resizeHandler = resize;
    window.addEventListener('resize', resize, { passive: true });

    const count = mode === 'aurora' ? 6 : mode === 'embers' ? 32 : 28;
    const particles = Array.from({ length: count }, (_, idx) => ({
      x: Math.random() * vw,
      y: Math.random() * vh,
      r: mode === 'aurora' ? 140 + Math.random() * 140 : mode === 'snow' ? 0.7 + Math.random() * 1.1 : 1.0 + Math.random() * 1.9,
      vx: mode === 'aurora' ? (idx % 2 === 0 ? 0.18 : -0.15) : (Math.random() - 0.5) * 0.35,
      vy: mode === 'embers' ? -(0.35 + Math.random() * 0.75) : mode === 'aurora' ? 0.05 : 0.38 + Math.random() * 0.72,
      phase: Math.random() * Math.PI * 2,
      a: mode === 'aurora' ? 0.045 + Math.random() * 0.035 : mode === 'snow' ? 0.08 + Math.random() * 0.16 : 0.16 + Math.random() * 0.36,
    }));

    let frame = 0;
    let checkTick = 0;
    let nativeSnowActive = false;
    const detectNativeSnow = () => {
      for (const b of document.querySelectorAll('button')) {
        if (b.closest('#ideal-studio-modal, #ideal-agy-titlebar-actions')) continue;
        const t = (b.textContent || '').trim().toLowerCase();
        if (t.startsWith('hide snow') || t.startsWith('скрыть снег')) {
          const r = b.getBoundingClientRect();
          if (r.width > 0 && r.height > 0) return true;
        }
      }
      return false;
    };

    const tick = () => {
      if (!canvas || !ctx) return;
      if (!document.hidden) {
        if (mode === 'snow' && checkTick++ % 60 === 0) {
          nativeSnowActive = detectNativeSnow();
        }
        frame += 0.014;
        ctx.clearRect(0, 0, vw, vh);
        if (!(mode === 'snow' && nativeSnowActive)) {
          for (const p of particles) {
            if (mode === 'aurora') {
              p.x += p.vx;
              const cy = vh * 0.18 + Math.sin(frame * 0.5 + p.phase) * 36;
              if (p.x < -p.r) p.x = vw + p.r;
              if (p.x > vw + p.r) p.x = -p.r;
              const g = ctx.createRadialGradient(p.x, cy, 0, p.x, cy, p.r);
              g.addColorStop(0, `rgba(180, 210, 235, ${p.a})`);
              g.addColorStop(1, 'rgba(180, 210, 235, 0)');
              ctx.fillStyle = g;
              ctx.fillRect(p.x - p.r, cy - p.r, p.r * 2, p.r * 2);
              continue;
            }

            p.x += p.vx + Math.sin(frame + p.phase) * 0.18;
            p.y += p.vy;
            if (p.y > vh + 8) {
              p.y = -8;
              p.x = Math.random() * vw;
            } else if (p.y < -8) {
              p.y = vh + 8;
              p.x = Math.random() * vw;
            }
            if (p.x < -8) p.x = vw + 8;
            if (p.x > vw + 8) p.x = -8;

            ctx.beginPath();
            ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
            ctx.fillStyle =
              mode === 'embers'
                ? `rgba(245, 168, 92, ${p.a})`
                : `rgba(235, 238, 244, ${p.a})`;
            ctx.fill();
          }
        }
      }
      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);
  },
  dispose: teardown,
};

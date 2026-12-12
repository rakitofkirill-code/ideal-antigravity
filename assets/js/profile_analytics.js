/* Ideal Antigravity — Codex-Style Profile & Token Activity Dashboard inside Settings -> Account (MIT)
 * Uses 100% real local Antigravity telemetry from ~/.gemini/antigravity/brain/* transcript.jsonl.
 * Respects Antigravity's native "Hide name and email" toggle and instant RU <-> EN switching.
 */
let active = false;
let observer = null;
let rafPending = false;
let unsubSettings = null;
let styleEl = null;
let tooltipEl = null;
let cachedReport = null;
let fetchPromise = null;
let activeViewMode = 'daily'; // 'daily' | 'weekly' | 'cumulative'
let lastRenderKey = '';

const MONTHS_EN = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const MONTHS_RU = ['Янв', 'Фев', 'Мар', 'Апр', 'Май', 'Июн', 'Июл', 'Авг', 'Сен', 'Окт', 'Ноя', 'Дек'];

const CODEX_PROFILE_CSS = `
#ideal-codex-profile-panel{
  margin:4px 0 26px;padding:12px 0 22px;
  border-bottom:1px solid rgba(255,255,255,0.08);
  color:#f0f0f0;font-family:inherit;-webkit-font-smoothing:antialiased;
}
#ideal-codex-profile-panel *{box-sizing:border-box;}
.icp-hero{display:flex;flex-direction:column;align-items:center;text-align:center;margin-bottom:20px;}
.icp-avatar{
  width:64px;height:64px;border-radius:50%;overflow:hidden;
  background:#7c898f;color:#f7f8f8;
  display:flex;align-items:center;justify-content:center;
  font-size:23px;font-weight:500;letter-spacing:0.02em;margin-bottom:12px;
  border:1px solid rgba(255,255,255,0.1);
}
.icp-avatar img{width:100%;height:100%;object-fit:cover;display:block;}
.icp-name{font-size:18px;font-weight:600;color:#f3f3f3;line-height:1.25;}
.icp-sub{
  margin-top:4px;font-size:12.5px;color:#8a8a8a;
  display:inline-flex;align-items:center;gap:6px;
}
.icp-plan-badge{
  padding:1px 7px;border-radius:999px;font-size:11px;font-weight:500;
  color:#c8c8c8;background:rgba(255,255,255,0.06);
  border:1px solid rgba(255,255,255,0.1);
}
.icp-metrics{
  display:grid;grid-template-columns:repeat(5,minmax(0,1fr));
  border-radius:12px;background:rgba(255,255,255,0.02);
  border:1px solid rgba(255,255,255,0.08);padding:12px 4px;margin-bottom:22px;
}
.icp-metric{
  display:flex;flex-direction:column;align-items:center;justify-content:center;
  padding:2px 8px;text-align:center;position:relative;
}
.icp-metric + .icp-metric::before{
  content:'';position:absolute;left:0;top:16%;bottom:16%;width:1px;
  background:rgba(255,255,255,0.08);
}
.icp-metric-val{
  font-size:15px;font-weight:500;color:#f3f3f3;line-height:1.3;
  font-variant-numeric:tabular-nums;
}
.icp-metric-lbl{
  font-size:11px;color:#8a8a8a;margin-top:3px;line-height:1.2;
  white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%;
}
.icp-act-head{
  display:flex;align-items:center;justify-content:space-between;
  gap:12px;margin-bottom:10px;
}
.icp-sec-title{font-size:13.5px;font-weight:500;color:#efefef;}
.icp-mode-tabs{display:inline-flex;align-items:center;gap:12px;}
.icp-mode-btn{
  background:transparent;border:none;padding:2px 0;font-size:12.5px;
  color:#7c7c7c;cursor:pointer;font-weight:400;transition:color 120ms ease;
}
.icp-mode-btn:hover{color:#d0d0d0;}
.icp-mode-btn.active{color:#f3f3f3;font-weight:500;}
.icp-heat-grid{
  display:grid;grid-template-columns:repeat(52,minmax(0,1fr));
  grid-template-rows:repeat(7,1fr);grid-auto-flow:column;gap:3px;width:100%;
}
.icp-cell{
  aspect-ratio:1 / 1;border-radius:2.5px;background:#1f1f1f;
  transition:transform 80ms ease,outline-color 80ms ease;
}
.icp-cell:hover{transform:scale(1.18);outline:1px solid rgba(255,255,255,0.45);z-index:2;}
.icp-cell.l1{background:#1d344c;}
.icp-cell.l2{background:#29527a;}
.icp-cell.l3{background:#3f7bb8;}
.icp-cell.l4{background:#6cb2fa;}
.icp-months{
  position:relative;height:18px;margin-top:6px;
  font-size:11px;color:#868686;user-select:none;
}
.icp-month-lbl{position:absolute;top:0;white-space:nowrap;}
.icp-bars-wrap{
  height:92px;display:grid;grid-template-columns:repeat(52,minmax(0,1fr));
  align-items:end;gap:3px;padding-top:6px;
}
.icp-bar{
  width:100%;min-height:2px;border-radius:2px 2px 1px 1px;background:#262626;
  transition:opacity 100ms ease;
}
.icp-bar.on{background:#4f92d6;}
.icp-bar:hover{opacity:0.8;}
.icp-cum-wrap{height:92px;width:100%;padding-top:4px;}
.icp-bottom{
  display:grid;grid-template-columns:1fr 1fr;gap:28px;margin-top:22px;
}
.icp-insights{display:flex;flex-direction:column;gap:8px;margin-top:10px;}
.icp-ins-row{
  display:flex;align-items:center;justify-content:space-between;gap:12px;
  font-size:12.5px;line-height:1.4;
}
.icp-ins-k{color:#8c8c8c;}
.icp-ins-v{color:#f0f0f0;font-variant-numeric:tabular-nums;font-weight:400;}
.icp-ins-v.muted{color:#6f6f6f;}
.icp-plugins-box{
  margin-top:10px;min-height:132px;border-radius:12px;
  background:rgba(255,255,255,0.015);border:1px solid rgba(255,255,255,0.08);
  padding:14px 16px;display:flex;flex-direction:column;justify-content:center;gap:10px;
}
.icp-plugins-empty{
  display:flex;flex-direction:column;align-items:center;justify-content:center;
  gap:8px;text-align:center;color:#8a8a8a;font-size:12.5px;padding:12px 0;
}
.icp-browse-link{
  color:#d4d4d4;text-decoration:underline;text-underline-offset:2px;
  background:transparent;border:none;padding:0;font-size:12.5px;cursor:pointer;
}
.icp-browse-link:hover{color:#ffffff;}
.icp-plugin-row{display:flex;flex-direction:column;gap:4px;}
.icp-plugin-top{display:flex;justify-content:space-between;font-size:12px;}
.icp-plugin-track{height:4px;border-radius:999px;background:rgba(255,255,255,0.07);overflow:hidden;}
.icp-plugin-fill{height:100%;border-radius:999px;background:#5aa1e6;}
#ideal-codex-tooltip{
  position:fixed;z-index:100005;pointer-events:none;
  background:#1f1f1f;color:#f0f0f0;border:1px solid rgba(255,255,255,0.14);
  border-radius:7px;padding:5px 9px;font-size:11.5px;
  font-variant-numeric:tabular-nums;box-shadow:0 8px 24px rgba(0,0,0,0.45);
  white-space:nowrap;display:none;
}
`;

function formatCompactTokens(n) {
  const num = Number(n) || 0;
  if (num >= 1e9) return `${(num / 1e9).toFixed(1)}B`;
  if (num >= 1e6) return `${(num / 1e6).toFixed(1)}M`;
  if (num >= 1e3) return `${(num / 1e3).toFixed(1)}K`;
  return String(num);
}

function formatDurationCompact(secs, isRu) {
  const s = Math.max(0, Math.round(Number(secs) || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h > 0) return isRu ? `${h}ч ${m}м` : `${h}h ${m}m`;
  if (m > 0) return isRu ? `${m}м` : `${m}m`;
  return isRu ? `${s}с` : `${s}s`;
}

function formatStreak(days, isRu) {
  const d = Number(days) || 0;
  if (isRu) return `${d} дн.`;
  return d === 1 ? '1 day' : `${d} days`;
}

function showTooltip(ev, text) {
  if (!tooltipEl) {
    tooltipEl = document.createElement('div');
    tooltipEl.id = 'ideal-codex-tooltip';
    tooltipEl.setAttribute('data-ideal-no-translate', '1');
    document.body.appendChild(tooltipEl);
  }
  tooltipEl.textContent = text;
  tooltipEl.style.display = 'block';
  const r = tooltipEl.getBoundingClientRect();
  const x = Math.min(window.innerWidth - r.width - 10, Math.max(10, ev.clientX - r.width / 2));
  const y = Math.max(10, ev.clientY - r.height - 12);
  tooltipEl.style.left = `${x}px`;
  tooltipEl.style.top = `${y}px`;
}

function hideTooltip() {
  if (tooltipEl) tooltipEl.style.display = 'none';
}

function readLiveAccountIdentity(accountPane) {
  const navBtn = document.querySelector('[data-testid="settings-nav-item-Account"]');
  const paneText = accountPane?.innerText || '';
  const isHiddenBySwitch = (() => {
    const sw = accountPane?.querySelector('button[role="switch"][aria-checked="true"]');
    if (!sw) return false;
    const rowText = (sw.closest('div, label')?.parentElement?.innerText || '').toLowerCase();
    return rowText.includes('hide name') || rowText.includes('скрыть имя');
  })();

  let avatarImgSrc = '';
  let displayName = '';
  let email = '';

  if (navBtn) {
    const img = navBtn.querySelector('img[src]');
    if (img?.src) avatarImgSrc = img.src;
    const lines = (navBtn.innerText || '')
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);
    if (lines.length >= 2) {
      displayName = lines[lines.length - 2];
      email = lines[lines.length - 1];
    } else if (lines.length === 1) {
      displayName = lines[0];
    }
  }
  if (!email) {
    const mEmail = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/.exec(paneText);
    if (mEmail) email = mEmail[0];
  }
  if (!displayName || displayName.length <= 2) {
    displayName = email ? email.split('@')[0] : 'Antigravity';
  }

  let plan = 'Free';
  const planLine =
    paneText
      .split('\n')
      .find((l) => /your plan:|ваш тариф:|google ai\s+(pro|ultra|enterprise)/i.test(l)) || '';
  if (/ultra/i.test(planLine) && !/upgrade to|перейти на/i.test(planLine)) plan = 'Ultra';
  else if (/pro\b/i.test(planLine)) plan = 'Pro';
  else if (/enterprise/i.test(planLine)) plan = 'Enterprise';
  else if (/google ai pro/i.test(paneText)) plan = 'Pro';
  else if (/google ai ultra/i.test(paneText) && !/upgrade to ai ultra/i.test(paneText)) plan = 'Ultra';

  const cleanHandle = email
    ? '@' + email.split('@')[0].replace(/\.+$/, '')
    : '@' + displayName.toLowerCase().replace(/\s+/g, '');

  const words = displayName.trim().split(/\s+/).filter(Boolean);
  const initials =
    words.length >= 2
      ? (words[0][0] + words[1][0]).toUpperCase()
      : displayName.slice(0, 2).toUpperCase();

  if (isHiddenBySwitch) {
    return {
      hidden: true,
      avatarImgSrc: '',
      initials: '••',
      displayName: 'Hidden',
      handle: '@hidden',
      plan,
    };
  }
  return { hidden: false, avatarImgSrc, initials, displayName, handle: cleanHandle, plan };
}

function findAccountSettingsMount() {
  const navBtn = document.querySelector('[data-testid="settings-nav-item-Account"]');
  if (!navBtn) return null;
  const dialog =
    navBtn.closest('[role="dialog"]') ||
    navBtn.closest('.fixed') ||
    navBtn.parentElement?.parentElement?.parentElement;
  if (!dialog) return null;

  const headings = dialog.querySelectorAll('h1, h2, h3');
  for (const h of headings) {
    if (h.closest('#ideal-codex-profile-panel')) continue;
    const txt = (h.textContent || '').trim().toLowerCase();
    if (txt !== 'account' && txt !== 'аккаунт') continue;

    // Walk up past any horizontal flex header row so our panel mounts inside the full-width
    // vertical Account scroll container right beneath the top header bar (never squeezing it!).
    let headerBlock = h.parentElement;
    let container = headerBlock?.parentElement;
    for (let step = 0; step < 5 && container && container !== dialog; step++) {
      const cs = window.getComputedStyle(container);
      const isRow = cs.display.includes('flex') && cs.flexDirection === 'row';
      if (isRow) {
        headerBlock = container;
        container = container.parentElement;
        continue;
      }
      const bodyTxt = (container.innerText || '').toLowerCase();
      if (
        bodyTxt.includes('telemetry') ||
        bodyTxt.includes('телеметри') ||
        bodyTxt.includes('your plan:') ||
        bodyTxt.includes('ваш тариф:') ||
        bodyTxt.includes('hide name') ||
        bodyTxt.includes('скрыть имя')
      ) {
        return { container, headingBlock: headerBlock };
      }
      headerBlock = container;
      container = container.parentElement;
    }
  }
  return null;
}

function buildHeatmapEl(daily, isRu) {
  const wrap = document.createElement('div');
  const grid = document.createElement('div');
  grid.className = 'icp-heat-grid';

  const nonZero = daily.map((d) => d.tokens).filter((v) => v > 0).sort((a, b) => a - b);
  const q = (p) => (nonZero.length ? nonZero[Math.min(nonZero.length - 1, Math.floor(nonZero.length * p))] : 0);
  const t1 = q(0.25);
  const t2 = q(0.55);
  const t3 = q(0.82);

  const levelFor = (tok) => {
    if (!tok) return '';
    if (tok >= t3 && t3 > 0) return 'l4';
    if (tok >= t2 && t2 > 0) return 'l3';
    if (tok >= t1 && t1 > 0) return 'l2';
    return 'l1';
  };

  for (const day of daily) {
    const cell = document.createElement('div');
    const lvl = levelFor(day.tokens);
    cell.className = lvl ? `icp-cell ${lvl}` : 'icp-cell';
    const label = isRu
      ? `${day.date} · ${formatCompactTokens(day.tokens)} токенов · ${day.threads} диалогов`
      : `${day.date} · ${formatCompactTokens(day.tokens)} tokens · ${day.threads} threads`;
    cell.addEventListener('mouseenter', (e) => showTooltip(e, label));
    cell.addEventListener('mousemove', (e) => showTooltip(e, label));
    cell.addEventListener('mouseleave', hideTooltip);
    grid.appendChild(cell);
  }
  wrap.appendChild(grid);

  // Month axis labels aligned to exact 52-week columns
  const monthsRow = document.createElement('div');
  monthsRow.className = 'icp-months';
  const monthNames = isRu ? MONTHS_RU : MONTHS_EN;
  let lastMonth = -1;
  let lastCol = -4;
  for (let col = 0; col < 52; col++) {
    const item = daily[col * 7];
    if (!item?.date) continue;
    const mIdx = Number(item.date.slice(5, 7)) - 1;
    if (mIdx !== lastMonth && col - lastCol >= 3) {
      lastMonth = mIdx;
      lastCol = col;
      const sp = document.createElement('span');
      sp.className = 'icp-month-lbl';
      sp.style.left = `${(col / 52) * 100}%`;
      sp.textContent = monthNames[mIdx] || '';
      monthsRow.appendChild(sp);
    }
  }
  wrap.appendChild(monthsRow);
  return wrap;
}

function buildWeeklyBarsEl(daily, isRu) {
  const wrap = document.createElement('div');
  const bars = document.createElement('div');
  bars.className = 'icp-bars-wrap';

  const weeks = [];
  for (let w = 0; w < 52; w++) {
    const slice = daily.slice(w * 7, w * 7 + 7);
    const sum = slice.reduce((acc, d) => acc + (d.tokens || 0), 0);
    const threads = slice.reduce((acc, d) => acc + (d.threads || 0), 0);
    weeks.push({ start: slice[0]?.date || '', end: slice[slice.length - 1]?.date || '', sum, threads });
  }
  const maxW = Math.max(1, ...weeks.map((w) => w.sum));

  for (const wk of weeks) {
    const b = document.createElement('div');
    b.className = wk.sum > 0 ? 'icp-bar on' : 'icp-bar';
    const pct = wk.sum > 0 ? Math.max(6, Math.round((wk.sum / maxW) * 100)) : 3;
    b.style.height = `${pct}%`;
    const tip = isRu
      ? `${wk.start} — ${wk.end} · ${formatCompactTokens(wk.sum)} токенов`
      : `${wk.start} – ${wk.end} · ${formatCompactTokens(wk.sum)} tokens`;
    b.addEventListener('mouseenter', (e) => showTooltip(e, tip));
    b.addEventListener('mousemove', (e) => showTooltip(e, tip));
    b.addEventListener('mouseleave', hideTooltip);
    bars.appendChild(b);
  }
  wrap.appendChild(bars);

  const monthsRow = document.createElement('div');
  monthsRow.className = 'icp-months';
  const monthNames = isRu ? MONTHS_RU : MONTHS_EN;
  let lastMonth = -1;
  let lastCol = -4;
  for (let col = 0; col < 52; col++) {
    const item = daily[col * 7];
    if (!item?.date) continue;
    const mIdx = Number(item.date.slice(5, 7)) - 1;
    if (mIdx !== lastMonth && col - lastCol >= 3) {
      lastMonth = mIdx;
      lastCol = col;
      const sp = document.createElement('span');
      sp.className = 'icp-month-lbl';
      sp.style.left = `${(col / 52) * 100}%`;
      sp.textContent = monthNames[mIdx] || '';
      monthsRow.appendChild(sp);
    }
  }
  wrap.appendChild(monthsRow);
  return wrap;
}

function buildCumulativeChartEl(daily, isRu) {
  const wrap = document.createElement('div');
  const box = document.createElement('div');
  box.className = 'icp-cum-wrap';

  let running = 0;
  const pts = daily.map((d) => {
    running += d.tokens || 0;
    return { date: d.date, total: running };
  });
  const maxVal = Math.max(1, running);
  const W = 520;
  const H = 84;
  const coords = pts.map((p, i) => {
    const x = (i / Math.max(1, pts.length - 1)) * W;
    const y = H - 4 - (p.total / maxVal) * (H - 12);
    return [x, y];
  });
  const lineD = coords.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  const areaD = `${lineD} L${W},${H} L0,${H} Z`;

  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  svg.setAttribute('preserveAspectRatio', 'none');
  svg.style.width = '100%';
  svg.style.height = '100%';
  svg.innerHTML = `
    <defs>
      <linearGradient id="icpCumFill" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#6cb2fa" stop-opacity="0.32"/>
        <stop offset="100%" stop-color="#6cb2fa" stop-opacity="0.02"/>
      </linearGradient>
    </defs>
    <path d="${areaD}" fill="url(#icpCumFill)"/>
    <path d="${lineD}" fill="none" stroke="#6cb2fa" stroke-width="1.8" vector-effect="non-scaling-stroke"/>
  `;
  svg.addEventListener('mousemove', (e) => {
    const rect = svg.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
    const pt = pts[Math.round(ratio * (pts.length - 1))];
    if (pt) {
      showTooltip(
        e,
        isRu
          ? `${pt.date} · Накоплено: ${formatCompactTokens(pt.total)} токенов`
          : `${pt.date} · Cumulative: ${formatCompactTokens(pt.total)} tokens`
      );
    }
  });
  svg.addEventListener('mouseleave', hideTooltip);
  box.appendChild(svg);
  wrap.appendChild(box);

  const monthsRow = document.createElement('div');
  monthsRow.className = 'icp-months';
  const monthNames = isRu ? MONTHS_RU : MONTHS_EN;
  let lastMonth = -1;
  let lastCol = -4;
  for (let col = 0; col < 52; col++) {
    const item = daily[col * 7];
    if (!item?.date) continue;
    const mIdx = Number(item.date.slice(5, 7)) - 1;
    if (mIdx !== lastMonth && col - lastCol >= 3) {
      lastMonth = mIdx;
      lastCol = col;
      const sp = document.createElement('span');
      sp.className = 'icp-month-lbl';
      sp.style.left = `${(col / 52) * 100}%`;
      sp.textContent = monthNames[mIdx] || '';
      monthsRow.appendChild(sp);
    }
  }
  wrap.appendChild(monthsRow);
  return wrap;
}

function openPluginsFromSettings() {
  // Close Settings modal and trigger Antigravity's native Plugins tab in sidebar
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  setTimeout(() => {
    const btns = document.querySelectorAll('button, a');
    for (const b of btns) {
      const t = (b.textContent || '').trim().toLowerCase();
      if (t === 'plugins' || t === 'плагины') {
        b.click();
        break;
      }
    }
  }, 120);
}

function renderPanelContent(panel, report, identity, isRu) {
  panel.innerHTML = '';

  // 1. Centered Codex-style profile avatar, display name, @handle · Plan
  const hero = document.createElement('div');
  hero.className = 'icp-hero';

  const avatar = document.createElement('div');
  avatar.className = 'icp-avatar';
  if (identity.avatarImgSrc && !identity.hidden) {
    const img = document.createElement('img');
    img.src = identity.avatarImgSrc;
    img.alt = identity.displayName;
    avatar.appendChild(img);
  } else {
    avatar.textContent = identity.initials || 'AG';
  }

  const nameEl = document.createElement('div');
  nameEl.className = 'icp-name';
  nameEl.textContent = identity.hidden ? (isRu ? 'Скрыто' : 'Hidden') : identity.displayName;

  const subEl = document.createElement('div');
  subEl.className = 'icp-sub';
  const handleSpan = document.createElement('span');
  handleSpan.textContent = `${identity.hidden ? '@hidden' : identity.handle} ·`;
  const planPill = document.createElement('span');
  planPill.className = 'icp-plan-badge';
  planPill.textContent = identity.plan || 'Pro';
  subEl.append(handleSpan, planPill);

  hero.append(avatar, nameEl, subEl);
  panel.appendChild(hero);

  // 2. 5-Metric Horizontal Stats Bar
  const metrics = document.createElement('div');
  metrics.className = 'icp-metrics';
  const statPairs = [
    [formatCompactTokens(report.lifetimeTokens), isRu ? 'Всего токенов' : 'Lifetime tokens'],
    [formatCompactTokens(report.peakTokens), isRu ? 'Пик за сессию' : 'Peak tokens'],
    [formatDurationCompact(report.longestTaskSecs, isRu), isRu ? 'Долгая задача' : 'Longest task'],
    [formatStreak(report.currentStreakDays, isRu), isRu ? 'Текущая серия' : 'Current streak'],
    [formatStreak(report.longestStreakDays, isRu), isRu ? 'Макс. серия' : 'Longest streak'],
  ];
  for (const [val, lbl] of statPairs) {
    const m = document.createElement('div');
    m.className = 'icp-metric';
    const v = document.createElement('div');
    v.className = 'icp-metric-val';
    v.textContent = val;
    const l = document.createElement('div');
    l.className = 'icp-metric-lbl';
    l.textContent = lbl;
    m.append(v, l);
    metrics.appendChild(m);
  }
  panel.appendChild(metrics);

  // 3. Token Activity Header + Daily / Weekly / Cumulative Graph
  const actHead = document.createElement('div');
  actHead.className = 'icp-act-head';
  const actTitle = document.createElement('div');
  actTitle.className = 'icp-sec-title';
  actTitle.textContent = isRu ? 'Активность по токенам' : 'Token activity';

  const modeTabs = document.createElement('div');
  modeTabs.className = 'icp-mode-tabs';
  const modes = [
    ['daily', isRu ? 'Дни' : 'Daily'],
    ['weekly', isRu ? 'Недели' : 'Weekly'],
    ['cumulative', isRu ? 'Накопительно' : 'Cumulative'],
  ];
  for (const [id, lbl] of modes) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = activeViewMode === id ? 'icp-mode-btn active' : 'icp-mode-btn';
    btn.textContent = lbl;
    btn.onclick = () => {
      activeViewMode = id;
      lastRenderKey = '';
      renderPanelContent(panel, report, identity, isRu);
    };
    modeTabs.appendChild(btn);
  }
  actHead.append(actTitle, modeTabs);
  panel.appendChild(actHead);

  const daily = Array.isArray(report.dailyActivity) ? report.dailyActivity : [];
  if (activeViewMode === 'weekly') panel.appendChild(buildWeeklyBarsEl(daily, isRu));
  else if (activeViewMode === 'cumulative') panel.appendChild(buildCumulativeChartEl(daily, isRu));
  else panel.appendChild(buildHeatmapEl(daily, isRu));

  // 4. Bottom 2-Column Split: Activity insights + Most used plugins
  const bottom = document.createElement('div');
  bottom.className = 'icp-bottom';

  const leftCol = document.createElement('div');
  const leftTitle = document.createElement('div');
  leftTitle.className = 'icp-sec-title';
  leftTitle.textContent = isRu ? 'Сводка активности' : 'Activity insights';
  const insList = document.createElement('div');
  insList.className = 'icp-insights';

  const reasoningText = report.mostUsedReasoning
    ? `${report.mostUsedReasoning} · ${Math.round(report.mostUsedReasoningPct || 0)}%`
    : isRu
      ? 'Нет данных'
      : 'None';
  const rows = [
    [isRu ? 'Быстрый режим' : 'Fast Mode', `${Math.round(report.fastModePct || 0)}%`, false],
    [isRu ? 'Основное рассуждение' : 'Most used reasoning', reasoningText, !report.mostUsedReasoning],
    [
      isRu ? 'Изучено скиллов' : 'Skills explored',
      report.skillsExplored ? String(report.skillsExplored) : isRu ? 'Нет' : 'None',
      !report.skillsExplored,
    ],
    [
      isRu ? 'Запусков скиллов' : 'Total skills used',
      report.totalSkillsUsed ? String(report.totalSkillsUsed) : isRu ? 'Нет' : 'None',
      !report.totalSkillsUsed,
    ],
    [isRu ? 'Всего диалогов' : 'Total threads', String(report.totalThreads || 0), false],
  ];
  for (const [k, v, isMuted] of rows) {
    const r = document.createElement('div');
    r.className = 'icp-ins-row';
    const ke = document.createElement('span');
    ke.className = 'icp-ins-k';
    ke.textContent = k;
    const ve = document.createElement('span');
    ve.className = isMuted ? 'icp-ins-v muted' : 'icp-ins-v';
    ve.textContent = v;
    r.append(ke, ve);
    insList.appendChild(r);
  }
  leftCol.append(leftTitle, insList);

  const rightCol = document.createElement('div');
  const rightTitle = document.createElement('div');
  rightTitle.className = 'icp-sec-title';
  rightTitle.textContent = isRu ? 'Популярные плагины' : 'Most used plugins';
  const pluginsBox = document.createElement('div');
  pluginsBox.className = 'icp-plugins-box';

  const topPlugins = Array.isArray(report.topPlugins) ? report.topPlugins : [];
  if (!topPlugins.length) {
    const empty = document.createElement('div');
    empty.className = 'icp-plugins-empty';
    empty.innerHTML =
      '<svg aria-hidden="true" width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" opacity="0.65"><rect x="2.2" y="2.2" width="4.6" height="4.6" rx="1"/><rect x="9.2" y="2.2" width="4.6" height="4.6" rx="1"/><rect x="2.2" y="9.2" width="4.6" height="4.6" rx="1"/><rect x="9.2" y="9.2" width="4.6" height="4.6" rx="1"/></svg>';
    const line = document.createElement('div');
    line.appendChild(
      document.createTextNode(isRu ? 'Плагины ещё не использовались · ' : 'No plugins used yet · ')
    );
    const browse = document.createElement('button');
    browse.type = 'button';
    browse.className = 'icp-browse-link';
    browse.textContent = isRu ? 'Обзор' : 'Browse';
    browse.onclick = openPluginsFromSettings;
    line.appendChild(browse);
    empty.appendChild(line);
    pluginsBox.appendChild(empty);
  } else {
    const maxCalls = Math.max(1, ...topPlugins.map((p) => p.calls || 0));
    for (const pl of topPlugins) {
      const row = document.createElement('div');
      row.className = 'icp-plugin-row';
      const top = document.createElement('div');
      top.className = 'icp-plugin-top';
      const nm = document.createElement('span');
      nm.style.color = '#e6e6e6';
      nm.textContent = pl.name;
      const cnt = document.createElement('span');
      cnt.style.color = '#8c8c8c';
      cnt.style.fontVariantNumeric = 'tabular-nums';
      cnt.textContent = isRu ? `${pl.calls} выз.` : `${pl.calls} calls`;
      top.append(nm, cnt);
      const track = document.createElement('div');
      track.className = 'icp-plugin-track';
      const fill = document.createElement('div');
      fill.className = 'icp-plugin-fill';
      fill.style.width = `${Math.max(8, Math.round((pl.calls / maxCalls) * 100))}%`;
      track.appendChild(fill);
      row.append(top, track);
      pluginsBox.appendChild(row);
    }
  }
  rightCol.append(rightTitle, pluginsBox);

  bottom.append(leftCol, rightCol);
  panel.appendChild(bottom);
}

async function fetchProfileReport(force = false) {
  if (!force && cachedReport && Date.now() - cachedReport.generatedAtMs < 30000) {
    return cachedReport;
  }
  if (fetchPromise) return fetchPromise;
  fetchPromise = registry
    .invoke('ideal:get-profile-activity', force)
    .then((res) => {
      if (res && typeof res === 'object') cachedReport = res;
      return cachedReport;
    })
    .catch(() => cachedReport)
    .finally(() => {
      fetchPromise = null;
    });
  return fetchPromise;
}

async function syncProfilePanel() {
  rafPending = false;
  if (!active || !document.body) return;

  const mount = findAccountSettingsMount();
  if (!mount) {
    hideTooltip();
    return;
  }

  let panel = mount.container.querySelector('#ideal-codex-profile-panel');
  if (!panel) {
    panel = document.createElement('div');
    panel.id = 'ideal-codex-profile-panel';
    panel.setAttribute('data-ideal-no-translate', '1');
    if (mount.headingBlock && mount.headingBlock.parentElement === mount.container) {
      mount.headingBlock.insertAdjacentElement('afterend', panel);
    } else {
      mount.container.prepend(panel);
    }
    lastRenderKey = '';
  }

  const isRu = (registry.getSettings()?.language || 'ru') === 'ru';
  const identity = readLiveAccountIdentity(mount.container);
  const report = await fetchProfileReport(false);
  if (!active || !panel.isConnected || !report) return;

  const renderKey = `${isRu}|${activeViewMode}|${identity.hidden}|${identity.displayName}|${identity.plan}|${report.generatedAtMs}`;
  if (renderKey === lastRenderKey && panel.childElementCount > 0) return;
  lastRenderKey = renderKey;
  renderPanelContent(panel, report, identity, isRu);
}

function scheduleSync() {
  if (!active || rafPending) return;
  rafPending = true;
  requestAnimationFrame(syncProfilePanel);
}

return {
  enable() {
    if (active) return;
    active = true;
    if (!styleEl) {
      styleEl = document.createElement('style');
      styleEl.id = 'ideal-codex-profile-style';
      styleEl.textContent = CODEX_PROFILE_CSS;
      (document.head || document.documentElement).appendChild(styleEl);
    }
    if (document.body && typeof MutationObserver !== 'undefined') {
      observer = new MutationObserver((muts) => {
        const external = muts.some((m) => {
          const t = m.target;
          return !(t instanceof Element && t.closest('#ideal-codex-profile-panel, #ideal-codex-tooltip'));
        });
        if (external) scheduleSync();
      });
      observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-checked'] });
    }
    unsubSettings = registry.subscribe('ideal:settings-updated', () => {
      lastRenderKey = '';
      scheduleSync();
    });
    scheduleSync();
  },
  dispose() {
    active = false;
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    if (unsubSettings) {
      unsubSettings();
      unsubSettings = null;
    }
    hideTooltip();
    if (tooltipEl) {
      tooltipEl.remove();
      tooltipEl = null;
    }
    document.querySelectorAll('#ideal-codex-profile-panel').forEach((n) => n.remove());
    if (styleEl) {
      styleEl.remove();
      styleEl = null;
    }
    lastRenderKey = '';
  },
};

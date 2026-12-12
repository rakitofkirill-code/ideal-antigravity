/* Ideal Antigravity — Clean-Room Actual Subagent Model Badges (MIT)
 * Shows the actual executed model name on every subagent card (`subagent-node`) and subagent tab
 * (`subagent-tab-header-title`) with `≠` (family differs from parent), `↻` (model switched mid-run),
 * and "Модель не указана" / "Model not specified" fallback until generation starts.
 * Strictly preserves clean `modelLabel` identity so Antigravity's model selector matching never breaks.
 */
let active = false;
let observer = null;
let rafPending = false;
let latestBadge = null;
let diskQueryTimer = null;
const badgeByExecution = new Map();
const badgeByCascade = new Map();
const badgeByLabel = new Map();
const diskCacheByCascade = new Map(); // cascadeId -> { fetchedAt, info }

function setBounded(map, key, value, max = 96) {
  if (!key) return;
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  if (map.size > max) {
    const oldest = map.keys().next().value;
    if (oldest !== undefined) map.delete(oldest);
  }
}

function modelFamily(name) {
  const s = String(name || '').toLowerCase();
  if (!s) return '';
  if (s.includes('claude')) return 'claude';
  if (s.includes('gpt') || /\bo[134]\b/.test(s)) return 'gpt';
  if (s.includes('hydrogen')) return 'gemini-hydrogen';
  if (s.includes('neon')) return 'gemini-neon';
  if (s.includes('carbon')) return 'gemini-carbon';
  if (s.includes('flash')) return 'gemini-flash';
  if (s.includes('gemini')) return 'gemini';
  return s.split(/[\s_-]+/).slice(0, 2).join('-');
}

function lookupCatalogEntry(modelIdOrEnum, catalog) {
  if (modelIdOrEnum == null || !Array.isArray(catalog)) return null;
  return (
    catalog.find((item) => {
      const choice = item?.modelOrAlias?.choice;
      if (choice?.case === 'model' && choice.value === modelIdOrEnum) return true;
      if (item?.modelId && item.modelId === modelIdOrEnum) return true;
      if (item?.label && item.label === modelIdOrEnum) return true;
      return false;
    }) || null
  );
}

function resolveModelLabel(modelIdOrEnum, catalog) {
  if (modelIdOrEnum == null) return null;
  const hit = lookupCatalogEntry(modelIdOrEnum, catalog);
  if (hit?.label) return hit.label;
  return typeof modelIdOrEnum === 'string' ? modelIdOrEnum : String(modelIdOrEnum);
}

function extractActualModel(meta) {
  if (!meta) return undefined;
  if (meta.metadata?.case === 'chatModel') {
    const m = meta.metadata.value?.model;
    if (m !== undefined && m !== 0 && m !== 'UNSPECIFIED') return m;
  }
  return undefined;
}

function extractRequestedModel(meta) {
  if (!meta?.plannerConfig) return undefined;
  const pc = meta.plannerConfig;
  if (pc.planModel !== undefined && pc.planModel !== 0 && pc.planModel !== 'UNSPECIFIED') return pc.planModel;
  if (pc.requestedModel?.choice?.value !== undefined) return pc.requestedModel.choice.value;
  if (pc.modelName) return pc.modelName;
  return undefined;
}

function getParentModelFamily() {
  const trigger = document.querySelector('[data-testid="model-selector-trigger"]');
  const attr = trigger?.getAttribute('data-model-label') || trigger?.textContent || '';
  const cleaned = attr.replace(/[≠↻]/g, '').trim();
  if (cleaned) return modelFamily(cleaned);
  return latestBadge?.actualLabel ? modelFamily(latestBadge.actualLabel) : '';
}

function readFiberCascadeId(el) {
  if (!el) return '';
  const fk = Object.keys(el).find((k) => k.startsWith('__reactFiber$'));
  if (!fk) return '';
  let node = el[fk];
  for (let i = 0; i < 8 && node; i++) {
    const p = node.memoizedProps || node.pendingProps;
    const cand = p?.childCascadeId || p?.cascadeId || p?.effectiveCascadeId || p?.tabId;
    if (typeof cand === 'string' && /^[0-9a-f-]{16,}$/i.test(cand)) return cand;
    node = node.return;
  }
  return '';
}

function clearBadgePills() {
  document.querySelectorAll('.ideal-model-badge').forEach((n) => n.remove());
}

function renderBadgePill(host, text, marker, tooltip, compact = false) {
  if (!host || !(host instanceof Element)) return;
  const existing = host.querySelector(':scope > .ideal-model-badge');
  if (!text) {
    existing?.remove();
    return;
  }

  const isSwitch = marker === '↻';
  const isDiff = marker === '≠';
  const isUnknown = marker === '?';
  const displayText = marker && marker !== '?' ? `${text} ${marker}` : text;

  if (
    existing &&
    existing.getAttribute('data-ideal-marker') === (marker || '') &&
    existing.title === tooltip &&
    existing.textContent === displayText
  ) {
    return;
  }

  const pill = existing || document.createElement('span');
  pill.className = 'ideal-model-badge';
  pill.setAttribute('data-ideal-no-translate', '1');
  pill.setAttribute('data-ideal-marker', marker || '');
  pill.title = tooltip;
  pill.textContent = displayText;
  Object.assign(pill.style, {
    display: 'inline-flex',
    alignItems: 'center',
    justifyContent: 'center',
    marginLeft: '6px',
    padding: compact ? '0 5px' : '0 6px',
    height: '17px',
    maxWidth: compact ? '40px' : '168px',
    overflow: 'hidden',
    textOverflow: 'ellipsis',
    whiteSpace: 'nowrap',
    flexShrink: '0',
    borderRadius: '5px',
    fontSize: '10.5px',
    fontWeight: '500',
    lineHeight: '1',
    verticalAlign: 'middle',
    pointerEvents: 'auto',
    userSelect: 'none',
    background: isSwitch
      ? 'rgba(245, 158, 11, 0.16)'
      : isDiff
        ? 'rgba(108, 178, 250, 0.16)'
        : 'rgba(255, 255, 255, 0.06)',
    color: isSwitch ? '#fbbf24' : isDiff ? '#8bc4ff' : isUnknown ? '#787878' : '#b8b8b8',
    border: isSwitch
      ? '1px solid rgba(245, 158, 11, 0.35)'
      : isDiff
        ? '1px solid rgba(108, 178, 250, 0.35)'
        : '1px solid rgba(255, 255, 255, 0.09)',
  });
  if (!existing) host.appendChild(pill);
}

function buildSubagentBadgePayload(info, parentFamily, isRu) {
  if (!info || !info.actualLabel) {
    return {
      text: isRu ? 'Модель не указана' : 'Model not specified',
      marker: '?',
      tooltip: isRu
        ? 'Фактическая модель появится после первого ответа субагента'
        : 'Actual model will appear once the subagent completes its first generation',
    };
  }
  const subFam = info.family || modelFamily(info.actualLabel);
  const differsParent = !!(parentFamily && subFam && parentFamily !== subFam);
  const switched = !!info.switchedDuringRun;
  const marker = switched ? '↻' : differsParent || info.differsFromRequested ? '≠' : '';
  const tooltip = switched
    ? (isRu ? 'Смена модели в ходе работы: ' : 'Model switched mid-run: ') +
      (info.executedLabels || [info.actualLabel]).join(' → ')
    : differsParent
      ? isRu
        ? `Семейство модели отличается от родителя · Фактическая: ${info.actualLabel}`
        : `Model family differs from parent · Actual: ${info.actualLabel}`
      : isRu
        ? `Фактическая модель субагента: ${info.actualLabel}`
        : `Actual subagent model: ${info.actualLabel}`;
  return { text: info.actualLabel, marker, tooltip };
}

function scheduleDiskModelLookup(missingIds) {
  if (!missingIds.length || diskQueryTimer) return;
  diskQueryTimer = setTimeout(async () => {
    diskQueryTimer = null;
    if (!active) return;
    const now = Date.now();
    const toFetch = missingIds.filter((id) => {
      const c = diskCacheByCascade.get(id);
      return !c || now - c.fetchedAt > 12000;
    });
    if (!toFetch.length) return;
    const res = await registry.invoke('ideal:get-cascade-models', toFetch).catch(() => null);
    if (!active || !res || typeof res !== 'object') return;
    let changed = false;
    for (const id of toFetch) {
      const entry = res[id] || null;
      setBounded(diskCacheByCascade, id, { fetchedAt: Date.now(), info: entry });
      if (entry) changed = true;
    }
    if (changed) schedulePillSync();
  }, 140);
}

function syncVisualBadgePills() {
  rafPending = false;
  if (!active || !document.body) return;
  const isRu = (registry.getSettings()?.language || 'ru') === 'ru';
  const parentFam = getParentModelFamily();

  // 1. Main model selector trigger: only show compact `≠` / `↻` indicator when active turn differed/switched
  const trigger = document.querySelector('[data-testid="model-selector-trigger"]');
  if (trigger) {
    const attrLabel = (trigger.getAttribute('data-model-label') || '').trim();
    const labelText = attrLabel || (trigger.textContent || '').replace(/[≠↻]/g, '').trim();
    let matched = null;
    if (attrLabel && badgeByLabel.has(attrLabel)) matched = badgeByLabel.get(attrLabel);
    else if (
      latestBadge?.cleanModelLabel &&
      (!labelText || labelText === latestBadge.cleanModelLabel || labelText.includes(latestBadge.cleanModelLabel))
    ) {
      matched = latestBadge;
    }
    if (matched?.marker) {
      const tip = matched.switchedDuringRun
        ? `${isRu ? 'Смена модели' : 'Model switched'}: ${(matched.executedLabels || []).join(' → ')}`
        : `${isRu ? 'Запрошена' : 'Requested'}: ${matched.requestedLabel || 'default'} → ${matched.actualLabel}`;
      renderBadgePill(trigger, matched.marker, '', tip, true);
    } else {
      renderBadgePill(trigger, '', '', '', true);
    }
  }

  // 2. Subagent cards (`subagent-node`) and subagent tabs (`subagent-tab-header-title`)
  const missingCascadeIds = [];
  const subagentNodes = document.querySelectorAll('[data-testid="subagent-node"]');
  let activeSelectedCascadeId = '';

  for (const node of subagentNodes) {
    const cascadeId = node.getAttribute('data-cascade-id') || '';
    if (cascadeId && node.className.includes('bg-secondary')) {
      activeSelectedCascadeId = cascadeId;
    }
    const pillHost = node.firstElementChild || node;
    const liveInfo = cascadeId ? badgeByCascade.get(cascadeId) : null;
    const diskEntry = cascadeId ? diskCacheByCascade.get(cascadeId) : null;
    const info = liveInfo || diskEntry?.info || null;
    if (cascadeId && !liveInfo && (!diskEntry || Date.now() - diskEntry.fetchedAt > 15000)) {
      missingCascadeIds.push(cascadeId);
    }
    const payload = buildSubagentBadgePayload(info, parentFam, isRu);
    renderBadgePill(pillHost, payload.text, payload.marker, payload.tooltip, false);
  }

  const tabTitles = document.querySelectorAll('[data-testid="subagent-tab-header-title"]');
  for (const titleEl of tabTitles) {
    const cascadeId =
      titleEl.getAttribute('data-cascade-id') ||
      readFiberCascadeId(titleEl) ||
      activeSelectedCascadeId ||
      '';
    const host = titleEl.parentElement || titleEl;
    const liveInfo = cascadeId ? badgeByCascade.get(cascadeId) : null;
    const diskEntry = cascadeId ? diskCacheByCascade.get(cascadeId) : null;
    const info = liveInfo || diskEntry?.info || null;
    if (cascadeId && !liveInfo && (!diskEntry || Date.now() - diskEntry.fetchedAt > 15000)) {
      missingCascadeIds.push(cascadeId);
    }
    const payload = buildSubagentBadgePayload(info, parentFam, isRu);
    renderBadgePill(host, payload.text, payload.marker, payload.tooltip, false);
  }

  if (missingCascadeIds.length) {
    scheduleDiskModelLookup(Array.from(new Set(missingCascadeIds)));
  }
}

function schedulePillSync() {
  if (!active || rafPending) return;
  rafPending = true;
  requestAnimationFrame(syncVisualBadgePills);
}

/**
 * Clean-room structural hook called by Antigravity 2.40.0's model label resolver.
 * IMPORTANT: Never mutates `modelLabel` with `≠` or `↻` — preserves clean catalog label.
 */
function annotateSubagentModel(origResult, state, modelsCatalog, latestMeta) {
  if (!active || !origResult || typeof origResult !== 'object') return origResult;

  const slice = state?.trajectorySlice?.generatorMetadatasInSlice;
  const entries = Array.isArray(slice) && slice.length ? slice : latestMeta ? [latestMeta] : [];
  if (!entries.length) return origResult;

  const executedModels = [];
  for (const m of entries) {
    const actual = extractActualModel(m);
    if (actual !== undefined && !executedModels.includes(actual)) executedModels.push(actual);
  }

  const latest = latestMeta || entries[entries.length - 1];
  const actualModel = extractActualModel(latest) ?? executedModels[executedModels.length - 1];
  const requestedModel = extractRequestedModel(latest);
  if (actualModel === undefined) return origResult;

  const actualCatalogHit = lookupCatalogEntry(actualModel, modelsCatalog);
  const actualLabel =
    actualCatalogHit?.label || resolveModelLabel(actualModel, modelsCatalog) || origResult.modelLabel;
  const requestedLabel = resolveModelLabel(requestedModel, modelsCatalog);
  const executedLabels = executedModels.map((m) => resolveModelLabel(m, modelsCatalog)).filter(Boolean);
  const switchedDuringRun = executedModels.length > 1;
  const differsFromRequested =
    requestedModel !== undefined &&
    String(actualModel) !== String(requestedModel) &&
    actualLabel !== requestedLabel;

  let marker = '';
  if (switchedDuringRun) marker = '↻';
  else if (differsFromRequested) marker = '≠';

  const cleanModelLabel = actualCatalogHit?.label || origResult.modelLabel;
  const cascadeId = state?.cascadeId || state?.conversationId || state?.trajectoryId || '';
  const execId = latest?.executionId || cascadeId || 'active';
  const badgeInfo = {
    execId,
    cascadeId,
    cleanModelLabel,
    actualLabel,
    family: modelFamily(actualLabel || actualModel),
    requestedLabel,
    executedLabels,
    marker,
    switchedDuringRun,
    differsFromRequested,
    updatedAt: Date.now(),
  };

  setBounded(badgeByExecution, execId, badgeInfo);
  if (cascadeId) setBounded(badgeByCascade, cascadeId, badgeInfo);
  if (cleanModelLabel) setBounded(badgeByLabel, cleanModelLabel, badgeInfo);
  latestBadge = badgeInfo;

  schedulePillSync();

  if (cleanModelLabel === origResult.modelLabel) return origResult;
  return {
    ...origResult,
    modelLabel: cleanModelLabel,
  };
}

return {
  enable() {
    if (active) return;
    active = true;
    registry.annotateSubagentModel = annotateSubagentModel;
    if (document.body && typeof MutationObserver !== 'undefined') {
      observer = new MutationObserver((mutations) => {
        const externalChange = mutations.some((m) =>
          Array.from(m.addedNodes)
            .concat(Array.from(m.removedNodes))
            .some((n) => !(n instanceof Element && n.classList.contains('ideal-model-badge')))
        );
        if (externalChange) schedulePillSync();
      });
      observer.observe(document.body, { childList: true, subtree: true });
      schedulePillSync();
    }
  },
  getRecentBadges() {
    return Object.fromEntries(badgeByExecution.entries());
  },
  dispose() {
    active = false;
    registry.annotateSubagentModel = null;
    if (diskQueryTimer) {
      clearTimeout(diskQueryTimer);
      diskQueryTimer = null;
    }
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    latestBadge = null;
    badgeByExecution.clear();
    badgeByCascade.clear();
    badgeByLabel.clear();
    diskCacheByCascade.clear();
    clearBadgePills();
  },
};

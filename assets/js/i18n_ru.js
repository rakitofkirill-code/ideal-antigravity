/* Ideal Antigravity — Lazy Full RU/EN Live DOM Translator for WebView2 (MIT)
 * Uses MIT-licensed Russian dictionary & dynamic rules from Ivan0967pro/Rudex (see THIRD_PARTY_NOTICES.md).
 * Strictly 0 MB / 0% CPU when language === "en".
 * Preserves exact original English strings & attributes in WeakMaps for instant EN <-> RU switching without reload.
 */
const RAW_DICT = typeof __IDEAL_RU_DICT__ === 'object' && __IDEAL_RU_DICT__ ? __IDEAL_RU_DICT__ : {};
const DYN = typeof __IDEAL_RU_DYN__ === 'object' && __IDEAL_RU_DYN__ ? __IDEAL_RU_DYN__ : {};
const applyDynamicRules = typeof DYN.applyDynamicRules === 'function' ? DYN.applyDynamicRules : null;
const translateCompactDuration =
  typeof DYN.translateCompactDuration === 'function' ? DYN.translateCompactDuration : null;

// Build fast exact + normalized lookup maps lazily once when RU activates
const EXTRA_DICT = [
  ['Antigravity', 'Antigravity'],
  ['Workspace', 'Рабочее пространство'],
  ['View', 'Вид'],
  ['Window', 'Окно'],
  ['New Conversation', 'Новый диалог'],
  ['Automations', 'Автоматизации'],
  ['Plugins', 'Плагины'],
  ['Running', 'Выполняется'],
  ['Idle', 'Ожидание'],
  ['Settings', 'Настройки'],
  ['Show Less', 'Свернуть'],
  ['Show All', 'Показать все'],
  ['Not in Project', 'Вне проекта'],
  ['Continue', 'Продолжить'],
  ['One last thing before getting started…', 'Ещё кое-что перед началом…'],
  ['One last thing before getting started...', 'Ещё кое-что перед началом…'],
  ['A few things to know, and a couple settings to review.', 'Пара важных моментов и настроек перед стартом.'],
  ['Optimized for you', 'Настроено под вас'],
  ['Built to help, not hurt', 'Создано помогать, а не мешать'],
  ['You are in control', 'Всё под вашим контролем'],
  ['Help us improve Antigravity.', 'Помогите улучшить Antigravity.'],
  ['Stay up to date.', 'Будьте в курсе новостей.'],
  ['Ask anything, @ to mention, / for actions', 'Спросите что угодно, @ — упомянуть, / — команды'],
  ['Ask anything, @ to mention', 'Спросите что угодно, @ — упомянуть'],
  ['Message subagent, @ to mention, / for actions', 'Написать сабагенту, @ — упомянуть, / — команды'],
  ['Message subagent, @ to mention', 'Написать сабагенту, @ — упомянуть'],
  ['Send message', 'Отправить сообщение'],
  ['Permission preset', 'Профиль разрешений'],
  ['Knowledge Work', 'Работа с текстами'],
  ['Software Engineering', 'Разработка ПО'],
  ['QuickLook', 'Быстрый просмотр'],
  ['Hide name and email', 'Скрыть имя и эл. почту'],
  ['Hide your name, email, and profile photo from the greeting, settings, and feedback screens.', 'Скрыть имя, почту и фото профиля на экране приветствия, в настройках и форме отзывов.'],
  ['Upgrade to AI Ultra', 'Перейти на AI Ultra'],
  ['Your plan', 'Ваш тариф'],
];

const EXACT = new Map();
const LOWER = new Map();
for (const [k, v] of Object.entries(RAW_DICT)) {
  if (typeof k === 'string' && typeof v === 'string' && k && v) {
    EXACT.set(k, v);
    const lk = k.toLowerCase();
    if (!LOWER.has(lk)) LOWER.set(lk, v);
  }
}
for (const [k, v] of EXTRA_DICT) {
  if (!EXACT.has(k)) EXACT.set(k, v);
  const lk = k.toLowerCase();
  if (!LOWER.has(lk)) LOWER.set(lk, v);
}

const SKIP_TAGS = new Set([
  'SCRIPT',
  'STYLE',
  'CODE',
  'PRE',
  'TEXTAREA',
  'INPUT',
  'SVG',
  'NOSCRIPT',
  'KBD',
  'MATH',
  'CANVAS',
]);

const HARD_EXCLUDED_TESTIDS = new Set([
  'code-gutter',
  'code-gutter-diff',
  'diff-gutter-strip',
  'diff-line-content',
  'code-line',
  'vcs-commit-message',
  'webview-download-filename',
  'webview-prompt-origin',
  'file-title-name',
  'branch-pill-label',
  'branch-repo-label',
  'ssh-host-label',
  'url-security-host',
  'voice-picker-name',
  'voice-settings-name',
  'plugin-detail-footer-author',
  'plugin-detail-footer-version',
  'automation-name',
  'coordinator-card-title',
  'coordinator-settings-name',
  'conversation-title',
  'chat-title',
  'conversation-item-title',
  'sidebar-conversation-title',
  'thread-title',
  'session-title',
  'workspace-name',
  'project-name',
  'live-transcript',
  'model-selector-row-label',
]);

const EXCLUDED_SELECTOR = [
  '[data-ideal-no-translate]',
  '[data-rudex-ignore="1"]',
  '.ideal-file-chip',
  '.ideal-model-badge',
  '.monaco-editor',
  '.view-lines',
  '.cm-editor',
  '.xterm',
  '.katex',
  '.mermaid',
  '.markdown-root',
  '[data-markdown-root]',
  '[data-lexical-editor="true"]',
  '[data-testid="user-message-content"]',
  '[data-testid="user-message-bubble"]',
  'pre',
  'code',
].join(', ');

const TRANSLATABLE_ATTRS = ['placeholder', 'data-placeholder', 'title', 'aria-label', 'alt', 'data-tooltip'];

let observer = null;
let rafScheduled = false;
const dirtyRoots = new Set();
const textOriginals = new WeakMap();
const textWritten = new WeakMap();
const translatedTextNodes = new Set();
const collapsedSplitNodes = new Set();
const splitParents = new Set();
const attrOriginals = new WeakMap(); // Element -> Map<attr, origValue>
const translatedAttrElements = new Set();

function shouldSkipString(s) {
  if (!s || s.length > 600) return true;
  if (!/[A-Za-z]/.test(s)) return true;
  if (/^(https?|wss?|file|mailto|data|blob|plugin|agy-local-preview|agy-media):/i.test(s)) return true;
  if (s.includes('\\') || s.includes('≠') || s.includes('↻')) return true;
  if (/^[a-zA-Z]:[\\/]/.test(s) || /^\/(Users|home|etc|var|usr|opt|tmp)\b/.test(s)) return true;
  if (/^[\w.-]+\.(js|ts|tsx|jsx|json|rs|py|md|css|html|exe|dll|zip|png|jpg|mp4|pdf)$/i.test(s)) return true;
  return false;
}

function translateString(trimmed) {
  if (shouldSkipString(trimmed)) return null;
  let out = EXACT.get(trimmed);
  if (out) return out === trimmed ? null : out;

  // Try normalized whitespace + ASCII ellipsis / curly apostrophe variants
  const norm = trimmed.replace(/\s+/g, ' ').replace(/\u2019/g, "'");
  out = EXACT.get(norm) || LOWER.get(norm.toLowerCase());
  if (out) return out === trimmed ? null : out;

  if (norm.endsWith('...')) {
    const ell = norm.slice(0, -3) + '\u2026';
    out = EXACT.get(ell) || LOWER.get(ell.toLowerCase());
    if (out) return out === trimmed ? null : out;
  } else if (norm.endsWith('\u2026')) {
    const dots = norm.slice(0, -1) + '...';
    out = EXACT.get(dots) || LOWER.get(dots.toLowerCase());
    if (out) return out === trimmed ? null : out;
  }

  // Dynamic patterns (greetings, relative durations, step/token counts, Thought for Xs, etc.)
  if (applyDynamicRules) {
    try {
      const dyn = applyDynamicRules(norm);
      if (dyn && dyn !== norm) return dyn;
    } catch {}
  }
  if (translateCompactDuration && norm.length <= 16) {
    try {
      const dur = translateCompactDuration(norm);
      if (dur && dur !== norm) return dur;
    } catch {}
  }

  // Additional compact greetings & relative age fallback (e.g., "5h", "19h", "2m", "1d")
  const mAge = /^(\d+)\s*([smhdw])$/.exec(norm);
  if (mAge) {
    const unit = { s: 'с', m: 'мин', h: 'ч', d: 'д', w: 'нед' }[mAge[2]];
    if (unit) return `${mAge[1]}${unit}`;
  }
  const mWel = /^Welcome back,\s*(.+?)\.\s*Where should we pick up\?$/i.exec(norm);
  if (mWel) return `С возвращением, ${mWel[1]}. На чём остановимся?`;
  const mGood = /^Good to see you,\s*(.+?)\.\s*What's next\?$/i.exec(norm);
  if (mGood) return `Рад видеть, ${mGood[1]}. Что дальше?`;
  const mHey = /^Hey\s+(.+?),\s*what should we build today\?$/i.exec(norm);
  if (mHey) return `Привет, ${mHey[1]}, что соберём сегодня?`;
  const mPlan = /^Your plan:\s*(.+)$/i.exec(norm);
  if (mPlan) return `Ваш тариф: ${mPlan[1]}`;
  const mUpd = /^(\d+)\s+updates?$/i.exec(norm);
  if (mUpd) {
    const n = Number(mUpd[1]);
    const mod10 = n % 10, mod100 = n % 100;
    const word = mod10 === 1 && mod100 !== 11 ? 'обновление' : mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14) ? 'обновления' : 'обновлений';
    return `${n} ${word}`;
  }

  return null;
}

function isHardExcluded(el) {
  if (!el || el.nodeType !== 1) return true;
  if (SKIP_TAGS.has(el.tagName)) return true;
  const tid = el.getAttribute?.('data-testid');
  if (tid && HARD_EXCLUDED_TESTIDS.has(tid)) return true;
  if (el.isContentEditable || el.getAttribute?.('role') === 'textbox') return true;
  if (el.closest?.(EXCLUDED_SELECTOR)) return true;
  return false;
}

function translateElementAttrs(el) {
  if (!el || el.nodeType !== 1) return;
  if (el.closest?.('[data-ideal-no-translate], .ideal-file-chip, .ideal-model-badge')) return;
  for (const attr of TRANSLATABLE_ATTRS) {
    const val = el.getAttribute(attr);
    if (!val) continue;
    const trimmed = val.trim();
    const tr = translateString(trimmed);
    if (!tr || tr === trimmed) continue;
    let map = attrOriginals.get(el);
    if (!map) {
      map = new Map();
      attrOriginals.set(el, map);
      translatedAttrElements.add(el);
    }
    if (!map.has(attr)) map.set(attr, val);
    const nextVal = val.replace(trimmed, tr);
    if (val !== nextVal) el.setAttribute(attr, nextVal);
  }
}

function tryTranslateSplitTextElement(el) {
  if (!el || isHardExcluded(el) || splitParents.has(el)) return false;
  const children = el.childNodes;
  if (!children || children.length < 2 || children.length > 8) return false;
  const parts = [];
  for (let i = 0; i < children.length; i++) {
    if (children[i].nodeType !== 3) return false;
    parts.push(textOriginals.get(children[i]) ?? children[i].nodeValue ?? '');
  }
  const combined = parts.join('');
  const trimmed = combined.trim();
  if (!trimmed) return false;
  const tr = translateString(trimmed);
  if (!tr || tr === trimmed) return false;

  const first = children[0];
  if (!textOriginals.has(first)) {
    textOriginals.set(first, first.nodeValue ?? '');
    translatedTextNodes.add(first);
  }
  const nextVal = combined.replace(trimmed, tr);
  textWritten.set(first, nextVal);
  if (first.nodeValue !== nextVal) first.nodeValue = nextVal;

  for (let i = 1; i < children.length; i++) {
    const sib = children[i];
    if (!textOriginals.has(sib)) {
      textOriginals.set(sib, sib.nodeValue ?? '');
      translatedTextNodes.add(sib);
    }
    collapsedSplitNodes.add(sib);
    textWritten.set(sib, '');
    if (sib.nodeValue !== '') sib.nodeValue = '';
  }
  splitParents.add(el);
  return true;
}

function translateTextNode(node) {
  if (collapsedSplitNodes.has(node)) return;
  const parent = node.parentElement;
  if (!parent || isHardExcluded(parent)) return;
  const raw = node.nodeValue;
  if (!raw) return;
  // If React updated this node with new English text, refresh its stored original
  const lastW = textWritten.get(node);
  if (lastW !== undefined && raw === lastW) return;

  const trimmed = raw.trim();
  if (!trimmed) return;
  const tr = translateString(trimmed);
  if (!tr || tr === trimmed) {
    if (parent.childNodes.length >= 2) tryTranslateSplitTextElement(parent);
    return;
  }

  if (!textOriginals.has(node) || lastW !== undefined) {
    textOriginals.set(node, raw);
    translatedTextNodes.add(node);
  }
  const nextVal = raw.replace(trimmed, tr);
  textWritten.set(node, nextVal);
  if (node.nodeValue !== nextVal) node.nodeValue = nextVal;
}

function walkAndTranslate(root) {
  if (!root) return;
  if (root.nodeType === 1) {
    translateElementAttrs(root);
    if (!isHardExcluded(root)) {
      tryTranslateSplitTextElement(root);
    }
    const elWalker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
    let el;
    while ((el = elWalker.nextNode())) {
      translateElementAttrs(el);
      if (!isHardExcluded(el) && el.childNodes.length >= 2) {
        tryTranslateSplitTextElement(el);
      }
    }
    if (isHardExcluded(root)) return;
  }
  const textWalker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let node;
  while ((node = textWalker.nextNode())) {
    translateTextNode(node);
  }
}

function flushDirty() {
  rafScheduled = false;
  if (!observer) return;
  const batch = Array.from(dirtyRoots);
  dirtyRoots.clear();
  for (const r of batch) {
    if (r.isConnected) walkAndTranslate(r);
  }
}

return {
  enable() {
    if (observer) return;
    if (document.body) walkAndTranslate(document.body);
    observer = new MutationObserver((mutations) => {
      for (const m of mutations) {
        if (m.type === 'childList') {
          for (const added of m.addedNodes) {
            if (added.nodeType === 1) dirtyRoots.add(added);
            else if (added.nodeType === 3 && added.parentElement) dirtyRoots.add(added.parentElement);
          }
        } else if (m.type === 'characterData' && m.target?.parentElement) {
          dirtyRoots.add(m.target.parentElement);
        } else if (m.type === 'attributes' && m.target?.nodeType === 1) {
          translateElementAttrs(m.target);
        }
      }
      if (dirtyRoots.size && !rafScheduled) {
        rafScheduled = true;
        requestAnimationFrame(flushDirty);
      }
    });
    if (document.body) {
      observer.observe(document.body, {
        childList: true,
        subtree: true,
        characterData: true,
        attributes: true,
        attributeFilter: TRANSLATABLE_ATTRS,
      });
    }
  },
  dispose() {
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    dirtyRoots.clear();
    for (const node of translatedTextNodes) {
      const orig = textOriginals.get(node);
      if (orig !== undefined && node.isConnected) {
        node.nodeValue = orig;
      }
      textWritten.delete(node);
    }
    translatedTextNodes.clear();
    collapsedSplitNodes.clear();
    splitParents.clear();
    for (const el of translatedAttrElements) {
      const map = attrOriginals.get(el);
      if (map && el.isConnected) {
        for (const [attr, orig] of map.entries()) {
          el.setAttribute(attr, orig);
        }
      }
    }
    translatedAttrElements.clear();
  },
};

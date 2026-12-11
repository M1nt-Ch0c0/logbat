'use strict';
const $ = (id) => document.getElementById(id);
const escapeHTML = (value) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c],
  );
const icon = (name) => `<svg class="ic" aria-hidden="true" viewBox="0 0 24 24">${ICONS[name] || ''}</svg>`;
function button(label, cmd, glyph, css = 'plain') {
  return `<button class="${css}" data-do="${escapeHTML(cmd)}">${glyph ? icon(glyph) : ''}${escapeHTML(label)}</button>`;
}
function iconButton(label, cmd, glyph, css = 'iconbtn') {
  return `<button class="${css}" title="${escapeHTML(label)}" aria-label="${escapeHTML(label)}" data-do="${escapeHTML(cmd)}">${icon(glyph)}</button>`;
}
function options(list, current) {
  return list
    .map(
      ([value, label]) =>
        `<option value="${escapeHTML(value)}"${value === current ? ' selected' : ''}>${escapeHTML(label)}</option>`,
    )
    .join('');
}
const savedSettings = Object.create(null);
let prefsWrites = Promise.resolve(),
  nativePicker = false;
function persist(key, value) {
  savedSettings[key] = structuredClone(value);
  const snapshot = savedSettings[key];
  prefsWrites = prefsWrites
    .then(() => api('prefsSet', { key, value: snapshot }))
    .catch((e) => notify('偏好保存失败 · ' + e.message));
  return prefsWrites;
}
async function viewKey(files) {
  if (!files.length || files.some((f) => !f.sha256)) return null;
  const bytes = new TextEncoder().encode(
    JSON.stringify(files.map((file) => [file.path || file.name, file.sha256])),
  );
  const hash = await crypto.subtle.digest('SHA-256', bytes);
  return 'file.' + Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, '0')).join('');
}
function formatOptions(data = {}) {
  const allowed = ['delimiter', 'delimiterRegex', 'columns', 'pidAt', 'messageAt', 'levelAt', 'levels'];
  return Object.fromEntries(
    allowed.filter((key) => Object.hasOwn(data || {}, key)).map((key) => [key, data[key]]),
  );
}
function restoreSearch(value) {
  if (!value || typeof value.pattern !== 'string' || !['full', 'filtered'].includes(value.scope)) return null;
  return {
    pattern: value.pattern,
    scope: value.scope,
    regex: value.regex === true,
    caseOn: value.caseOn === true,
    after: Number.isSafeInteger(value.after) && value.after >= 0 ? value.after : null,
  };
}
function rememberView(d) {
  if (!d.key) return Promise.resolve();
  return persist(d.key, {
    rules: d.applied,
    level: d.appliedLevel,
    format: d.format,
    config: d.formatConfig || {},
    marks: [...d.bookmarks],
  });
}
async function reviveView(d) {
  d.key = await viewKey(d.files);
  const v = savedSettings[d.key];
  if (!v || !Array.isArray(v.rules) || !formats.some(([key]) => key === v.format)) return;
  const config = formatOptions(v.config);
  await api('format', { ...config, session: d.session, format: v.format });
  const r = await api('filter', { session: d.session, rules: v.rules, level: v.level });
  for (const id of v.marks || []) await api('bookmark', { session: d.session, id, on: true });
  Object.assign(d, {
    draft: structuredClone(v.rules),
    applied: structuredClone(v.rules),
    appliedLevel: v.level,
    level: v.level,
    matched: r.matched,
    format: v.format,
    formatConfig: config,
    bookmarks: new Set(v.marks || []),
  });
}
const fieldOptions = [
  ['msg', '正文'],
  ['tag', 'Tag'],
  ['pid', 'PID'],
  ['tid', 'TID'],
  ['raw', '整行'],
];
const levelOptions = [
  ['', '全部'],
  ...['V', 'D', 'I', 'W', 'E', 'F'].map((level) => [level, `${level} 及以上`]),
];
const formats = [
  ['threadtime', 'Android threadtime'],
  ['studio', 'Android Studio'],
  ['time', 'logcat -v time'],
  ['plain', '纯文本'],
  ['multi', 'logcat multi separator'],
  ['custom', '自定义分隔符'],
];
const colorValues = {
  琥珀: '#f5dca2',
  紫藤: '#dfd2ff',
  薄荷: '#bee9d6',
  珊瑚: '#fac7c6',
  水蓝: '#c3dff7',
  浅灰: '#dce0e8',
  桃粉: '#ffcbda',
  杏黄: '#fff0a3',
  翠绿: '#a6e4aa',
  青蓝: '#addfeb',
};
const menus = {
  文件: [
    ['保存工作区视图…', 'saveView', 'Archive'],
    ['恢复工作区视图…', 'restoreView', 'ArchiveRestore'],
    ['导入 LogNote 最近文件…', 'importRecent', 'History'],
    ['打开日志…', 'open', 'FolderOpen', 'O'],
    ['追加日志…', 'append', 'FilePlus2'],
    ['最近来源…', 'recent', 'History'],
    ['重新加载…', 'reload', 'FileClock'],
    ['关闭当前文件', 'closeFile', 'X', 'W'],
    ['导出日志…', 'export', 'Download', 'Shift+S'],
  ],
  编辑: [
    ['查找…', 'find', 'Search', 'F'],
    ['下一处', 'next', 'ArrowDown', 'F4'],
    ['上一处', 'prev', 'ArrowUp', 'F3'],
    ['跳转到原行…', 'jump', 'CornerDownRight', 'G'],
    ['复制选中行', 'copy', 'Copy'],
    ['切换书签', 'bookmark', 'Bookmark', 'B'],
    ['查看原文…', 'detail', 'FileText', 'Enter'],
  ],
  视图: [
    ['双窗格', 'both', 'PanelsTopLeft'],
    ['仅筛选结果', 'filtered', 'ListFilter'],
    ['仅全文', 'full', 'AlignLeft'],
    ['分离／收回全文窗口', 'detachFull', 'PanelsTopLeft'],
    ['交换两个窗格', 'swapPanes', 'ArrowLeftRight'],
    ['切换上下／左右布局', 'rotate', 'Columns2'],
    ['列与显示格式…', 'columns', 'Table2'],
    ['外观设置…', 'settings', 'Settings2'],
  ],
  筛选: [
    ['导入 LogNote 筛选式…', 'legacy', 'ListPlus'],
    ['添加字段条件', 'addFilter', 'ListPlus'],
    ['编辑筛选条件', 'filter', 'ListFilter', 'Shift+F'],
    ['清空筛选条件', 'clearFilter', 'Eraser'],
    ['仅显示书签', 'onlyBooks', 'BookmarkCheck'],
    ['保存当前预设…', 'savePreset', 'BookmarkPlus'],
    ['预设管理…', 'presets', 'Folders'],
  ],
  着色: [
    ['查看着色规则…', 'colors', 'Palette'],
    ['新建着色规则…', 'newColor', 'Paintbrush'],
  ],
  正则: [['测试表达式…', 'regex', 'Regex']],
  采集: [
    ['配置设备采集…', 'capture', 'Smartphone'],
    ['命令输入…', 'command', 'Terminal'],
    ['跟随文件…', 'followfile', 'FileClock'],
    ['查看采集状态…', 'captureStatus', 'Activity'],
    ['停止并查看分卷…', 'stop', 'Square'],
  ],
  工具: [
    ['选中行上下文…', 'selectionTool', 'ListFilter'],
    ['触发器…', 'triggers', 'Zap'],
    ['常用命令…', 'commands', 'Terminal'],
    ['日志解析格式…', 'format', 'Columns3'],
  ],
  帮助: [['菜单与快捷键…', 'help', 'Keyboard']],
};
let documents = [],
  current = null,
  recent = [],
  panelViews = [],
  lastPane = 'filtered';
let detached = null,
  contextSerial = 0;
let presets = [],
  colors = [];
let prefs = { ...{ dark: false, size: '12', compact: false, time: true, pid: false, tag: true, raw: false } };
let mode = 'both',
  horizontal = true,
  swapped = false,
  splitPercent = 50,
  liveApply = true;
let pendingOpen = null,
  menuName = '',
  modalAction = null,
  toastTimer = 0,
  fileChain = Promise.resolve();
const blankRule = () => ({
  field: 'msg',
  pattern: '',
  regex: false,
  caseOn: false,
  exclude: false,
  on: true,
});
function notify(message) {
  const node = $('toast');
  node.textContent = message;
  node.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (node.hidden = true), 3600);
}
async function jsonResponse(response) {
  let data;
  try {
    data = await response.json();
  } catch {
    throw Error(`服务返回异常（HTTP ${response.status}）`);
  }
  if (!response.ok || data.ok === false) throw Error(data.error || `请求失败（HTTP ${response.status}）`);
  return data;
}
async function api(op, payload = {}) {
  return jsonResponse(
    await window.logbatRequest('/api', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ ...payload, op }),
    }),
  );
}
function queueChange(doc, task) {
  const promise = doc.queue.then(() => {
    if (doc.closed) throw Error('日志已关闭');
    return task();
  });
  doc.queue = promise.catch(() => {});
  return promise;
}
async function upload(file) {
  const response = await window.logbatRequest('/upload', {
    method: 'POST',
    headers: { 'Content-Type': 'application/octet-stream', 'X-File-Name': encodeURIComponent(file.name) },
    body: file,
  });
  const data = await jsonResponse(response);
  if (!data.file) throw Error('上传结果缺少文件标识');
  return { id: data.file, name: file.name, size: data.size, sha256: data.sha256 };
}
function newDocument(files, backend) {
  return {
    session: backend.session,
    files,
    name: files.map((x) => x.name).join(' + '),
    draft: [],
    applied: [],
    level: '',
    appliedLevel: '',
    total: backend.total,
    matched: backend.matched,
    counts: {},
    selections: { full: new Map(), filtered: new Map() },
    copiedSpan: '',
    textRanges: {},
    follow: !files.every((f) => f.id),
    unseen: 0,
    format: 'threadtime',
    onlyBooks: false,
    bookmarks: new Set(),
    dirty: false,
    error: '',
    filterVersion: 0,
    timer: 0,
    queue: Promise.resolve(),
    closed: false,
    scroll: { full: 0, filtered: 0 },
    selection: { full: null, filtered: null },
    find: null,
  };
}
function openBackend(files) {
  return api('open', { paths: files.map((f) => f.id), names: files.map((f) => f.path || f.name) });
}
async function openSource(files) {
  const result = await openBackend(files);
  const doc = newDocument(files, result);
  try {
    await reviveView(doc);
  } catch (err) {
    await api('close', { session: doc.session });
    const fallback = await openBackend(files);
    Object.assign(doc, newDocument(files, fallback));
    doc.key = await viewKey(files);
    notify('已使用默认设置打开文件。上次视图无法恢复 · ' + err.message);
  }
  documents.push(doc);
  for (const file of files) {
    recent = [file, ...recent.filter((f) => f.id !== file.id)].slice(0, 20);
  }
  activate(doc);
  return doc;
}
function activate(doc) {
  for (const p of panelViews) p.destroy();
  panelViews = [];
  current = doc;
  lastPane = 'filtered';
  render();
}
async function askForFiles(append = false) {
  if (nativePicker) {
    const target = append ? current : null;
    const { files: picked } = await api('nativePick');
    if (picked?.length) await importUploaded(picked, target);
    return;
  }
  pendingOpen = append ? current : null;
  $('picker').value = '';
  $('picker').click();
}
async function readFiles(files, target) {
  if (!files.length) return;
  notify('正在读取日志…');
  const uploaded = [];
  for (const file of files) uploaded.push(await upload(file));
  await importUploaded(uploaded, target);
}
async function importUploaded(uploaded, target) {
  if (target && !target.files.every((f) => f.id)) throw Error('请先将采集来源保存为日志，再追加文件。');
  if (!target) {
    await openSource(uploaded);
    return;
  }
  await queueChange(target, async () => {
    const all = [...target.files, ...uploaded],
      result = await openBackend(all);
    try {
      if (target.format !== 'threadtime')
        await api('format', { session: result.session, format: target.format, ...target.formatConfig });
      const filtered = await api('filter', {
        session: result.session,
        rules: target.applied,
        level: target.appliedLevel,
      });
      for (const id of target.bookmarks) await api('bookmark', { session: result.session, id, on: true });
      const old = target.session;
      Object.assign(target, {
        session: result.session,
        files: all,
        name: all.map((f) => f.name).join(' + '),
        total: result.total,
        matched: filtered.matched,
      });
      target.key = await viewKey(all);
      await rememberView(target);
      if (current === target) render();
      await api('close', { session: old });
    } catch (err) {
      if (target.session !== result.session) await api('close', { session: result.session });
      throw err;
    }
  });
}
async function closeSource(doc) {
  if (!doc || doc.closed) return;
  await queueChange(doc, async () => {
    await api('close', { session: doc.session });
    window.logbatCapture?.afterClose(doc.session);
    doc.closed = true;
    clearTimeout(doc.timer);
    const index = documents.indexOf(doc);
    documents.splice(index, 1);
    if (current === doc) activate(documents[Math.min(index, documents.length - 1)] || null);
    else renderTabs();
  });
}
function filteredScope(doc) {
  return doc.onlyBooks ? 'bookmarks' : doc.bookmarks.size ? 'withBookmarks' : 'filtered';
}
function applyRules(doc) {
  if (!doc) return Promise.resolve();
  clearTimeout(doc.timer);
  const version = ++doc.filterVersion;
  const rules = structuredClone(doc.draft),
    level = doc.level;
  return queueChange(doc, async () => {
    if (version !== doc.filterVersion) return;
    try {
      const data = await api('filter', { session: doc.session, rules, level });
      doc.applied = rules;
      doc.appliedLevel = level;
      doc.total = data.total;
      doc.matched = data.matched;
      if (version === doc.filterVersion) {
        doc.error = '';
        doc.dirty = false;
        doc.scroll.filtered = 0;
        doc.selection.filtered = null;
        doc.selections.filtered.clear();
      }
      if (doc === current && version === doc.filterVersion) {
        renderStatus();
        renderPanes();
        renderShelf();
      }
      await rememberView(doc);
    } catch (err) {
      if (version === doc.filterVersion) {
        doc.error = err.message;
        doc.dirty = true;
      }
      if (current === doc && version === doc.filterVersion) {
        renderStatus();
        renderPanes();
      }
    }
  });
}
function editRule(doc) {
  doc.dirty = true;
  doc.error = '';
  doc.filterVersion++;
  clearTimeout(doc.timer);
  renderStatus();
  if (liveApply) doc.timer = setTimeout(() => applyRules(doc).catch((e) => notify(e.message)), 130);
}
function renderStatus() {
  const n = $('quickStatus');
  n.hidden = !current?.dirty && !current?.error;
  n.className = current?.error ? 'error' : '';
  n.textContent = current?.error
    ? `${current.error}　已保留上次有效结果。`
    : liveApply
      ? '正在更新筛选…'
      : '条件已编辑，点「应用」查看结果。';
  $('footLeft').textContent = current ? `${current.name}　·　${current.total.toLocaleString()} 行` : '';
  const row = current?.selection[lastPane];
  $('footRight').innerHTML =
    (current && !current.files.every((f) => f.id)
      ? button(current.follow ? '跟随最新' : `查看新增 ${current.unseen} 行`, 'follow', '', 'subtle')
      : '') + (row ? `原行 ${row.id}` : '');
}
function renderTop() {
  $('menus').innerHTML = Object.keys(menus)
    .map((n) => `<button data-menu="${n}" aria-haspopup="menu" aria-expanded="false">${n}</button>`)
    .join('');
  const groups = [
    ['open', 'append', 'export'],
    ['find', 'jump', 'bookmark'],
    ['filter', 'colors', 'regex'],
    ['capture', 'captureStatus', 'stop'],
    ['swapPanes', 'rotate', 'settings'],
  ];
  const all = Object.values(menus).flat();
  $('toolgroups').innerHTML = groups
    .map(
      (g) =>
        `<div class="tg">${g
          .map((c) => {
            const [label, , glyph] = all.find((i) => i[1] === c);
            return iconButton(label, c, glyph, 'toolicon');
          })
          .join('')}</div>`,
    )
    .join('');
}
function renderRules() {
  $('quickFilters').innerHTML =
    `<strong class="deckName">${icon('ListFilter')}过滤条件</strong><div class="qActions"><label class="levelControl">最低级别 <select id="quickLevel">${options(levelOptions, current?.level || '')}</select></label><label class="togline"><input id="autoApply" type="checkbox" ${liveApply ? 'checked' : ''}>自动应用</label>${!liveApply ? button('应用', 'apply', '', 'primary') : ''}${iconButton('清空过滤条件', 'clearFilter', 'Eraser')}</div>`;
  const rules = current?.draft || [];
  $('extraConditions').hidden = false;
  $('extraConditions').innerHTML =
    (rules
      .map(
        (r, i) =>
          `<div class="conditionRow" role="group" aria-label="条件 ${i + 1}"><label class="togline"><input type="checkbox" data-filter="${i}:on" ${r.on ? 'checked' : ''}>启用</label><select aria-label="字段" data-filter="${i}:field">${options(fieldOptions, r.field)}</select><select aria-label="匹配方式" data-filter="${i}:exclude">${options(
            [
              ['no', '包含'],
              ['yes', '排除'],
            ],
            r.exclude ? 'yes' : 'no',
          )}</select><input type="text" class="expr" data-filter="${i}:pattern" aria-label="匹配内容" spellcheck="false" placeholder="输入匹配内容" value="${escapeHTML(r.pattern)}"><button class="tbtn ${r.regex ? 'on' : ''}" data-do="regexFlag:${i}" aria-pressed="${r.regex}" title="正则表达式">.*</button><button class="tbtn ${r.caseOn ? 'on' : ''}" data-do="caseFlag:${i}" aria-pressed="${r.caseOn}" title="区分大小写">Aa</button>${iconButton('删除条件', 'removeRule:' + i, 'X')}</div>`,
      )
      .join('') || '<span class="noConditions">暂无字段条件</span>') +
    `<button class="plain extraAdd" data-do="addFilter" style="grid-row:${Math.max(1, rules.length)}">${icon('Plus')}加条件</button>`;
}
function renderShelf() {
  $('savedShelf').innerHTML =
    `<strong class="shelfLabel">${icon('BookmarkCheck')}已存筛选</strong><div class="presetStrip">${presets.map((r, i) => button(r.name, 'preset:' + i, 'Bookmark', 'savedChip')).join('')}${button('保存当前', 'savePreset', 'Plus', 'saveCurrent')}</div>${button('管理', 'presets', 'Settings2', 'managePresets')}`;
}
function renderTabs() {
  $('sourceTabs').innerHTML = documents
    .map(
      (d, i) =>
        `<div class="sourceTabGroup ${d === current ? 'current' : ''}"><button class="srcTab ${d === current ? 'on' : ''}" data-do="tab:${i}">${icon('FileText')}<span>${escapeHTML(d.name)}</span></button>${iconButton('关闭 ' + d.name, 'closeTab:' + i, 'X', 'tabClose')}</div>`,
    )
    .join('');
  $('modes').innerHTML = [
    ['both', '双栏', 'Columns2'],
    ['filtered', '筛选', 'ListFilter'],
    ['full', '全文', 'AlignLeft'],
  ]
    .map(([id, label, g]) => button(label, id, g, mode === id ? 'on' : ''))
    .join('');
}
function render() {
  document.body.classList.toggle('dark', prefs.dark);
  document.body.style.setProperty('--log', prefs.size + 'px');
  document.body.style.setProperty('--row', prefs.compact ? '26px' : '32px');
  renderTabs();
  renderRules();
  renderShelf();
  renderPanes();
  refreshSelectionContext();
  renderStatus();
}

const MAX_SCROLL_HEIGHT = 8_000_000;
const PAGE_STEP = 32;
function rowHeight() {
  return prefs.compact ? 26 : 32;
}
function rowColumns() {
  return prefs.raw
    ? [['raw', '原始日志']]
    : [
        ...(prefs.time ? [['time', '时间']] : []),
        ['lv', '级别'],
        ...(prefs.pid ? [['pid', 'PID']] : []),
        ...(prefs.tag ? [['tag', 'Tag']] : []),
        ['msg', '正文'],
      ];
}
function processBadge(row) {
  if (!['name', 'background'].includes(prefs.processMode) || !row.process) return '';
  const name = String(row.process),
    title = name + (row.pid ? ' · PID ' + row.pid : '');
  let style = '';
  if (prefs.processMode === 'background') {
    let hue = 0;
    for (const char of name) hue = (hue * 31 + char.codePointAt(0)) % 360;
    style = ' style="--process-hue:' + hue + '"';
  }
  return (
    '<span class="processBadge ' +
    (style ? 'colored' : '') +
    '" title="' +
    escapeHTML(title) +
    '"' +
    style +
    '>' +
    escapeHTML(name) +
    '</span>'
  );
}
function paintField(text, field, ranges) {
  const hits = ranges?.[field] || [];
  if (!hits.length) return escapeHTML(text);
  let out = '',
    at = 0;
  for (const [start, end, colorIndex] of hits) {
    if (start < at || end <= start || end > text.length) continue;
    const c = colors[colorIndex];
    if (!c) continue;
    out += escapeHTML(text.slice(at, start));
    const value = escapeHTML(text.slice(start, end)),
      color = colorValues[c.color];
    out +=
      c.style === 'under'
        ? `<span class="under" style="text-decoration-color:${color}">${value}</span>`
        : `<mark style="background:${color}">${value}</mark>`;
    at = end;
  }
  return out + escapeHTML(text.slice(at));
}
// Regex coloring is isolated so a costly expression cannot block scroll or input.
function computePaint(records) {
  if (!colors.some((c) => c.on)) return Promise.resolve({});
  return new Promise((resolve) => {
    const worker = new Worker('/paint.js');
    const timer = setTimeout(() => {
      worker.terminate();
      resolve({});
    }, 500);
    const finish = (data) => {
      clearTimeout(timer);
      worker.terminate();
      resolve(data);
    };
    worker.onmessage = (e) => finish(e.data);
    worker.onerror = () => finish({});
    worker.postMessage({ records, rules: colors });
  });
}
class LogPane {
  constructor(doc, kind) {
    this.doc = doc;
    this.kind = kind;
    this.start = -1;
    this.serial = 0;
    this.dead = false;
    this.raf = 0;
    this.cache = new Map();
    this.count = kind === 'full' ? doc.total : doc.onlyBooks ? doc.bookmarks.size : doc.matched;
    this.root = document.createElement('section');
    this.root.className = 'pane';
    const title = kind === 'full' ? '全文上下文' : doc.onlyBooks ? '仅书签' : '筛选结果';
    this.root.setAttribute('aria-label', title);
    this.root.innerHTML = `<div class="paneHead">${icon(kind === 'full' ? 'AlignLeft' : 'ListFilter')}<strong>${title}</strong><span class="count">${this.count.toLocaleString()}</span><small></small>${kind === 'full' ? iconButton('跳转到原行', 'jump', 'CornerDownRight') : iconButton('在全文定位', 'locate', 'Crosshair')}</div><div class="scroll" data-scroll="${kind}" tabindex="0"><table class="logtable"><colgroup></colgroup><thead></thead><tbody></tbody></table></div>`;
    this.scroller = this.root.querySelector('.scroll');
    this.body = this.root.querySelector('tbody');
    this.setColumns(rowColumns());
    this.scroller.addEventListener('scroll', () => {
      this.doc.scroll[kind] = this.firstVisible();
      if (!this.raf)
        this.raf = requestAnimationFrame(() => {
          this.raf = 0;
          this.requestPage();
        });
    });
    this.resize = new ResizeObserver(() => this.requestPage(true));
  }
  setColumns(fields) {
    this.columns = [['id', '原行'], ...fields];
    this.root.querySelector('colgroup').innerHTML = this.columns
      .map(([field]) => `<col class="col-${field}">`)
      .join('');
    this.root.querySelector('thead').innerHTML =
      '<tr>' + this.columns.map(([, text]) => `<th>${escapeHTML(text)}</th>`).join('') + '</tr>';
  }
  syncFormatColumns(names) {
    if (prefs.raw || !names?.length || !(prefs.allCols || this.doc.format !== 'threadtime')) return;
    const fields = names.map((name, i) => ['field' + i, name]);
    if (
      this.columns.length === fields.length + 1 &&
      fields.every(([field, name], i) => this.columns[i + 1][0] === field && this.columns[i + 1][1] === name)
    )
      return;
    this.setColumns(fields);
  }
  get physicalHeight() {
    return Math.min(MAX_SCROLL_HEIGHT, this.count * rowHeight());
  }
  get viewportHeight() {
    return Math.max(
      0,
      this.scroller.clientHeight - this.root.querySelector('thead').getBoundingClientRect().height,
    );
  }
  get pitch() {
    const logicalSpan = this.count - this.viewportHeight / rowHeight();
    return logicalSpan > 0 ? (this.physicalHeight - this.viewportHeight) / logicalSpan : rowHeight();
  }
  positionSpacers() {
    const first = Math.min(
        Math.max(0, this.count - this.viewportHeight / rowHeight()),
        this.scroller.scrollTop / this.pitch,
      ),
      n = this.records.length;
    const topPixels = this.scroller.scrollTop - (first - this.renderedStart) * rowHeight();
    const skip = Math.max(0, Math.min(n, Math.ceil(-topPixels / rowHeight())));
    const top = Math.max(0, topPixels + skip * rowHeight());
    const bottom = Math.max(0, this.physicalHeight - top - (n - skip) * rowHeight());
    if (this.displaySkip !== skip) {
      this.displaySkip = skip;
      this.drawRows(top, bottom);
    }
    this.body.firstElementChild.firstElementChild.style.height = top + 'px';
    this.body.lastElementChild.firstElementChild.style.height = bottom + 'px';
  }
  firstVisible() {
    return Math.max(0, Math.min(this.count - 1, Math.floor(this.scroller.scrollTop / this.pitch)));
  }
  spacer(height) {
    return `<tr aria-hidden="true" class="virtualSpace"><td colspan="${this.columns.length}" style="height:${height}px"></td></tr>`;
  }
  mount() {
    this.body.innerHTML = this.spacer(this.physicalHeight);
    this.scroller.scrollTop = this.doc.scroll[this.kind] * this.pitch;
    this.resize.observe(this.scroller);
    this.requestPage();
  }
  destroy() {
    this.dead = true;
    this.serial++;
    cancelAnimationFrame(this.raf);
    this.resize.disconnect();
  }
  navigate(offset) {
    this.doc.scroll[this.kind] = Math.max(0, offset);
    this.scroller.scrollTop = this.doc.scroll[this.kind] * this.pitch;
    this.requestPage(true);
  }
  async requestPage(force = false) {
    if (this.dead) return;
    const first = this.firstVisible(),
      start = Math.floor(Math.max(0, first - 12) / PAGE_STEP) * PAGE_STEP;
    const wanted = Math.min(
      300,
      Math.max(80, Math.ceil(this.scroller.clientHeight / rowHeight()) + PAGE_STEP + 32),
    );
    if (!force && start === this.start && wanted === this.wanted) {
      if (this.records?.length && this.renderedStart === start) this.positionSpacers();
      return;
    }
    this.start = start;
    this.wanted = wanted;
    const ticket = ++this.serial;
    try {
      const doc = this.doc,
        scope = this.kind === 'full' ? 'full' : filteredScope(doc),
        items = [];
      let next = start,
        total = this.count;
      do {
        const page = await api('page', {
          session: doc.session,
          scope,
          start: next,
          limit: wanted - items.length,
        });
        if (this.dead || this.serial !== ticket) return;
        this.syncFormatColumns(page.columnNames);
        total = page.total;
        items.push(...page.rows);
        if (!page.rows.length || page.next <= next) break;
        next = page.next;
      } while (items.length < wanted && next < total);
      if (this.kind === 'full' && !doc.files.every((f) => f.id)) {
        doc.total = Math.max(doc.total, total);
        total = doc.total;
      }
      this.count = total;
      this.root.querySelector('.count').textContent = total.toLocaleString();
      const ranges = await computePaint(items);
      if (this.dead || this.serial !== ticket) return;
      this.cache = new Map(items.map((row) => [Number(row.id), row]));
      this.records = items;
      this.ranges = ranges;
      this.renderedStart = start;
      this.displaySkip = -1;
      if (items.length) this.positionSpacers();
      else
        this.body.innerHTML = `<tr><td colspan="${this.columns.length}" class="empty">${this.kind === 'full' ? '此来源为空' : '当前没有匹配行'}</td></tr>`;
    } catch (err) {
      if (this.dead || this.serial !== ticket) return;
      this.start = -1;
      this.body.innerHTML = `<tr><td colspan="${this.columns.length}" class="empty">${escapeHTML(err.message)} ${button('重试', 'reloadPane:' + this.kind)}</td></tr>`;
    }
  }
  drawRows(top, bottom) {
    const items = this.records.slice(this.displaySkip),
      ranges = this.ranges;
    const selected = this.doc.selections[this.kind];
    const html = items
      .map((r, j) => {
        const decorated = ranges[r.id],
          rowColor = decorated?.$row;
        return (
          `<tr tabindex="-1" data-pane="${this.kind}" data-idx="${r.id}" data-pos="${this.renderedStart + this.displaySkip + j}" class="${selected.has(r.id) ? 'sel' : ''}" aria-selected="${selected.has(r.id)}"${rowColor !== undefined ? ` style="background:color-mix(in srgb,${colorValues[colors[rowColor]?.color] || 'transparent'} 30%,var(--bg))"` : ''}>` +
          this.columns
            .map(([field]) => {
              if (field === 'id') return `<td class="nm">${r.bookmarked ? '◆ ' : ''}${r.id}</td>`;
              let text = String(r[field] ?? ''),
                paintKey = field;
              if (field.startsWith('field')) {
                const index = Number(field.slice(5)),
                  label = this.columns[index + 1][1].toLowerCase();
                paintKey = { log: 'msg', message: 'msg', level: 'lv' }[label] || label;
                const values = r.columns;
                text =
                  Array.isArray(values) && values.length === this.columns.length - 1
                    ? values[index]
                    : index === this.columns.length - 2
                      ? r.raw
                      : '';
              }
              if (field === 'lv')
                return `<td><span class="level ${escapeHTML(text)}">${escapeHTML(text)}</span></td>`;
              const badge =
                ['raw', 'msg'].includes(field) ||
                (field.startsWith('field') && Number(field.slice(5)) === this.columns.length - 2)
                  ? processBadge(r)
                  : '';
              return `<td class="${field === 'time' ? 'tm' : field === 'tag' ? 'tagcol' : 'msg'}">${badge}${paintField(text, paintKey, decorated)}</td>`;
            })
            .join('') +
          '</tr>'
        );
      })
      .join('');
    const range = captureTextRange(this.body);
    if (range) this.doc.textRanges[this.kind] = range;
    // Install both virtual spacers with the new rows in a single DOM write.
    // Selection APIs can force layout synchronously. A zero-height intermediate
    // table would clamp a deep viewport to the first page before range restore.
    this.body.innerHTML = this.spacer(top) + html + this.spacer(bottom);
    if (!this.body.ownerDocument.getSelection()?.toString()) this.doc.textRanges[this.kind]?.(this.body);
  }
}
function renderPanes() {
  for (const p of panelViews) p.destroy();
  panelViews = [];
  const root = $('panels');
  root.replaceChildren();
  root.className = 'panels' + (horizontal ? ' horizontal' : '');
  root.style.setProperty('--pane-share', splitPercent + '%');
  if (!current) {
    if (detached && !detached.closed) detached.close();
    root.innerHTML = `<div class="noFile"><h2>打开日志文件</h2><p>选择本地文件，或将日志拖入窗口。</p>${button('打开日志', 'open', 'FolderOpen', 'primary')}</div>`;
    return;
  }
  if (detached && !detached.closed) {
    const popupRoot = detached.document.getElementById('fullRoot');
    popupRoot.replaceChildren();
    detached.document.title = current.name + ' · 全文上下文';
    detached.document.body.classList.toggle('dark', !!prefs.dark);
    detached.document.body.style.cssText = document.body.style.cssText;
    const filtered = new LogPane(current, 'filtered'),
      full = new LogPane(current, 'full');
    panelViews.push(filtered, full);
    root.append(filtered.root);
    popupRoot.append(full.root);
    filtered.mount();
    full.mount();
    return;
  }
  const scopes = mode === 'both' ? (swapped ? ['full', 'filtered'] : ['filtered', 'full']) : [mode];
  for (const kind of scopes) {
    if (panelViews.length)
      root.insertAdjacentHTML(
        'beforeend',
        `<div class="splitHandle" role="separator" tabindex="0" aria-label="调整窗格比例" aria-orientation="${horizontal ? 'vertical' : 'horizontal'}" aria-valuemin="20" aria-valuemax="80" aria-valuenow="${Math.round(splitPercent)}"></div>`,
      );
    const p = new LogPane(current, kind);
    panelViews.push(p);
    root.append(p.root);
  }
  for (const p of panelViews) p.mount();
}
function selectRow(tr, additive = false, range = false) {
  const p = panelViews.find((p) => p.kind === tr.dataset.pane),
    row = p?.cache.get(Number(tr.dataset.idx));
  if (!row) return;
  const map = current.selections[p.kind],
    prior = current.selection[p.kind];
  if (!additive && !range) map.clear();
  if (range && prior) {
    const start = Math.min(prior.pos, Number(tr.dataset.pos)),
      end = Math.max(prior.pos, Number(tr.dataset.pos));
    for (const el of p.body.querySelectorAll('[data-pos]')) {
      const pos = Number(el.dataset.pos),
        r = p.cache.get(Number(el.dataset.idx));
      if (r && pos >= start && pos <= end) map.set(r.id, r);
    }
  } else if (additive && map.has(row.id)) map.delete(row.id);
  else map.set(row.id, row);
  lastPane = p.kind;
  current.selection[p.kind] = { ...row, pos: Number(tr.dataset.pos) };
  if (!current.files.every((f) => f.id)) current.follow = false;
  for (const node of p.body.querySelectorAll('[data-idx]')) {
    const on = map.has(Number(node.dataset.idx));
    node.classList.toggle('sel', on);
    node.setAttribute('aria-selected', String(on));
  }
  renderStatus();
  refreshSelectionContext();
}
async function locate(doc, scope, offset) {
  if (!doc || !Number.isSafeInteger(offset) || offset < 0) throw Error('原行号无效');
  const visibleScope = scope === 'full' ? 'full' : filteredScope(doc);
  const page = await api('page', { session: doc.session, scope: visibleScope, start: offset, limit: 1 });
  if (!page.rows.length) throw Error('原行已超出当前范围');
  if (current !== doc) return;
  doc.selection[scope] = { ...page.rows[0], pos: offset };
  doc.selections[scope] = new Map([[page.rows[0].id, page.rows[0]]]);
  lastPane = scope;
  if (mode !== 'both' && mode !== scope) {
    mode = 'both';
    renderTabs();
    renderPanes();
  }
  const pane = panelViews.find((p) => p.kind === scope);
  pane?.navigate(offset);
  refreshSelectionContext();
  renderStatus();
}
function setSplit(value) {
  splitPercent = Math.min(80, Math.max(20, value));
  $('panels').style.setProperty('--pane-share', splitPercent + '%');
  $('panels')
    .querySelector('.splitHandle')
    ?.setAttribute('aria-valuenow', String(Math.round(splitPercent)));
}
$('panels').addEventListener('pointerdown', (e) => {
  const bar = e.target.closest('.splitHandle');
  if (!bar) return;
  e.preventDefault();
  bar.focus();
  bar.setPointerCapture(e.pointerId);
  const move = (ev) => {
    const r = $('panels').getBoundingClientRect();
    setSplit(100 * (horizontal ? (ev.clientX - r.left) / r.width : (ev.clientY - r.top) / r.height));
  };
  bar.addEventListener('pointermove', move);
  bar.addEventListener('lostpointercapture', () => bar.removeEventListener('pointermove', move), {
    once: true,
  });
});

function showDialog(title, path, body, buttons = button('完成', 'close', '', 'primary'), onSubmit = null) {
  hideMenu();
  modalAction = onSubmit;
  $('dlgTitle').textContent = title;
  $('dlgPath').textContent = path;
  $('dlgBody').innerHTML = body;
  $('dlgFoot').innerHTML = buttons;
  if (!$('dlg').open) $('dlg').showModal();
}
function closeDialog() {
  if ($('dlg').open) $('dlg').close();
  modalAction = null;
}
function dialogError(message) {
  if (!$('dlg').open) {
    notify(message);
    return;
  }
  let node = $('dlgError');
  if (!node) {
    node = document.createElement('p');
    node.id = 'dlgError';
    node.className = 'error';
    node.setAttribute('role', 'alert');
    $('dlgBody').append(node);
  }
  node.textContent = message;
}
function confirmDialog(title, path, body, label, submit) {
  showDialog(title, path, body, button('取消', 'close') + button(label, 'submit', '', 'primary'), submit);
}
function field(label, inner) {
  return `<label class="field"><span>${label}</span>${inner}</label>`;
}
function getRow() {
  const row = current?.selection[lastPane];
  if (!row) throw Error('请先选择一行日志');
  return row;
}
function requireSource() {
  if (!current) throw Error('请先打开日志文件');
  return current;
}
function downloadFile(url, name) {
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
}
function setMode(value) {
  mode = value;
  if (value !== 'both') lastPane = value;
  renderTabs();
  renderPanes();
}
async function exportDialog(doc) {
  const scopes = [
    ['filtered', '筛选命中'],
    ['full', '全文'],
    ['bookmarks', '书签行'],
  ];
  const choices = [
    ['msg', '仅消息正文'],
    ['raw', '含完整头部'],
    ['source', '来源原始字节'],
  ];
  let sources = [],
    loadSources;
  confirmDialog(
    '导出日志',
    '文件 / 导出',
    `<div class="two">${field('导出范围', `<select id="expScope">${options(scopes, 'filtered')}</select>`)}${field('行内容', `<select id="expFmt">${options(choices, prefs.raw ? 'raw' : 'msg')}</select>`)}</div><label class="field" id="sourceChoice" hidden><span>原始来源及代次</span><select id="expSource"></select></label><div id="expInfo" class="hint">文本导出保留所选范围内的原始顺序，每条消息以 LF 结尾。</div>`,
    '导出文本文件',
    async () => {
      const format = $('expFmt').value,
        scope = format === 'source' ? 'full' : $('expScope').value;
      let sourceKey;
      if (format === 'source') {
        await loadSources;
        const source = sources.find((s, j) => String(j) === $('expSource').value);
        if (!source) throw Error('请选择需要导出的来源及代次');
        sourceKey = source.key;
      }
      const reply = await queueChange(doc, () =>
        api('export', { session: doc.session, scope, format, sourceKey }),
      );
      downloadFile(reply.download, doc.name.replace(/\.[^.]+$/, '') + '-' + scope + '.log');
      closeDialog();
      notify(`导出完成 · ${reply.bytes.toLocaleString()} 字节`);
    },
  );
  $('expFmt').addEventListener('change', () => {
    const source = $('expFmt').value === 'source';
    $('expScope').disabled = source;
    $('sourceChoice').hidden = !source;
    if (source && !loadSources) {
      const select = $('expSource');
      loadSources = api('sources', { session: doc.session })
        .then((data) => {
          sources = data.sources;
          const items = sources.map((r, j) => [String(j), r.name + ' · 代 ' + r.key.generation]);
          if (sources.length !== 1) items.unshift(['', '请选择来源']);
          select.innerHTML = options(items, sources.length === 1 ? '0' : '');
        })
        .catch((e) => {
          loadSources = null;
          dialogError(e.message);
        });
    }
    if (source) $('expScope').value = 'full';
    $('expInfo').textContent = source
      ? '保留来源的原始编码、换行符和文件末尾。'
      : '文本导出保留所选范围内的原始顺序，每条消息以 LF 结尾。';
  });
}
function findDialog(doc) {
  const f = doc.find || { pattern: '', scope: lastPane, regex: false, caseOn: false };
  confirmDialog(
    '查找日志',
    '编辑 / 查找',
    field('查找内容', `<input class="expr" id="findQ" type="text" value="${escapeHTML(f.pattern)}">`) +
      field(
        '查找范围',
        `<select id="findScope">${options(
          [
            ['full', '全文'],
            ['filtered', '筛选结果'],
          ],
          f.scope,
        )}</select>`,
      ) +
      `<div class="btnrow"><label class="togline"><input type="checkbox" id="findRegex" ${f.regex ? 'checked' : ''}>正则模式</label><label class="togline"><input type="checkbox" id="findCase" ${f.caseOn ? 'checked' : ''}>区分大小写</label></div>`,
    '下一处',
    async () => {
      doc.find = {
        pattern: $('findQ').value,
        scope: $('findScope').value,
        regex: $('findRegex').checked,
        caseOn: $('findCase').checked,
        after: null,
      };
      await runFind(doc, false);
    },
  );
  $('findQ').focus();
}
async function runFind(doc, backwards) {
  if (!doc.find) {
    findDialog(doc);
    return;
  }
  const f = doc.find,
    scope = f.scope === 'full' ? 'full' : filteredScope(doc);
  if (!f.pattern) throw Error('填写查找内容');
  const hit = await queueChange(doc, () =>
    api('find', {
      session: doc.session,
      scope,
      pattern: f.pattern,
      regex: f.regex,
      caseOn: f.caseOn,
      after: f.after ?? null,
      backwards,
    }),
  );
  if (hit.id === null) {
    dialogError(f.after == null ? '此范围没有匹配行' : '此方向没有更多匹配');
    return;
  }
  f.after = hit.id;
  await locate(doc, f.scope, hit.offset);
  closeDialog();
  notify(`定位原行 ${hit.id}`);
}
async function toggleBookmark(doc) {
  const items = [...doc.selections[lastPane].values()];
  if (!items.length) items.push(getRow());
  const on = items.some((row) => !doc.bookmarks.has(row.id) && !row.bookmarked);
  await queueChange(doc, async () => {
    for (const row of items) {
      await api('bookmark', { session: doc.session, id: row.id, on });
      if (on) doc.bookmarks.add(row.id);
      else doc.bookmarks.delete(row.id);
      for (const scope of ['full', 'filtered']) {
        const entry = doc.selections[scope].get(row.id);
        if (entry) entry.bookmarked = on;
        if (doc.selection[scope]?.id === row.id) doc.selection[scope].bookmarked = on;
      }
    }
    if (current === doc) renderPanes();
    await rememberView(doc);
  });
}
async function detailDialog() {
  const doc = requireSource(),
    selected = [...doc.selections[lastPane].values()].sort((a, b) => a.id - b.id);
  if (selected.length > 1) {
    const rows = [];
    for (const r of selected) rows.push(await copyRaw(doc, r));
    if (current !== doc) return;
    showDialog(
      '选中 ' + rows.length + ' 行',
      '编辑 / 原文详情',
      '<div tabindex="0" class="summary details">' + escapeHTML(rows.join('\n')) + '</div>',
      button('复制选中行', 'copy', 'Copy') + button('完成', 'close', '', 'primary'),
    );
    return;
  }
  const r = getRow();
  if (r.truncated) {
    longDetails(current, r);
    return;
  }
  showDialog(
    `原行 ${r.id}`,
    '编辑 / 原文详情',
    `<div class="hint">${escapeHTML(current.name)} · ${new TextEncoder().encode(r.raw).length} 字节</div><div tabindex="0" class="summary details">${escapeHTML(r.raw)}</div>`,
    button('复制原文', 'copy', 'Copy') + button('完成', 'close', '', 'primary'),
  );
}
async function copySelected() {
  const doc = requireSource(),
    rows = [...doc.selections[lastPane].values()].sort((a, b) => a.id - b.id);
  let selected = window.getSelection()?.toString() || doc.copiedSpan;
  if (!selected) {
    const lines = [];
    for (const r of rows.length ? rows : [getRow()]) lines.push(await copyRaw(doc, r));
    selected = lines.join('\n');
  }
  try {
    await navigator.clipboard.writeText(selected);
    notify('已复制');
  } catch {
    showDialog(
      '复制原文',
      '编辑 / 复制',
      `<textarea id="copyText" class="expr" rows="5" readonly>${escapeHTML(selected)}</textarea>`,
    );
    $('copyText').select();
  }
}
async function testRule(doc, rule) {
  if (!rule.pattern) throw Error('请填写表达式');
  const result = await api('previewFilter', {session:doc.session,rules:[rule],level:'',limit:4});
  const examples = result.rows.map(row => `<p>#${row.id}　${escapeHTML(String(row[rule.field] ?? '').slice(0,320))}</p>`);
  return `<div class="insSection">命中预览 <span class="count">${Number(result.matched)}</span></div><div class="preview">${examples.join('') || '<p>没有匹配行</p>'}</div>`;
}
function regexDialog(doc) {
  const read = () => ({
    ...blankRule($('regexField').value),
    field: $('regexField').value,
    pattern: $('regexExpr').value,
    regex: true,
    caseOn: $('regexCase').checked,
  });
  showDialog(
    '正则测试台',
    '正则 / 测试当前来源',
    field('表达式', '<input id="regexExpr" class="expr" type="text" placeholder="例如 code[0-9]+">') +
      field('测试字段', `<select id="regexField">${options(fieldOptions, 'msg')}</select>`) +
      `<label class="togline"><input id="regexCase" type="checkbox">区分大小写</label><div id="rxResult"></div>`,
    button('测试', 'testRegex') +
      button('用于着色', 'colorRegex') +
      button('用于筛选', 'useRegex', '', 'primary'),
  );
  const footer = $('dlgFoot');
  const handle = async (event) => {
    const cmd = event.target.closest('button')?.dataset.do;
    if (!['testRegex', 'colorRegex', 'useRegex'].includes(cmd)) return;
    event.stopPropagation();
    const output = $('rxResult'),
      r = read();
    try {
      const html = await testRule(doc, r);
      if (!$('dlg').open || output !== $('rxResult')) return;
      output.innerHTML = html;
      if (cmd === 'colorRegex') colorEditor(-1, r);
      if (cmd === 'useRegex') {
        doc.draft = [r];
        doc.level = '';
        doc.onlyBooks = false;
        closeDialog();
        renderRules();
        await applyRules(doc);
      }
    } catch (e) {
      if (output === $('rxResult')) dialogError(e.message);
    }
  };
  footer.onclick = handle;
  $('dlg').addEventListener(
    'close',
    () => {
      if (footer.onclick === handle) footer.onclick = null;
    },
    { once: true },
  );
}
function listColors() {
  showDialog(
    '着色规则',
    '着色 / 管理',
    colors
      .map(
        (r, i) =>
          `<div class="listrow"><label class="togline"><input type="checkbox" data-color-enabled="${i}" ${r.on ? 'checked' : ''}><i class="swatch" style="background:${colorValues[r.color]}"></i><b>${escapeHTML(r.name)}</b></label><div>${i ? iconButton('上移', 'colorUp:' + i, 'ArrowUp') : ''}${iconButton('编辑规则', 'editColor:' + i, 'Pencil')}</div></div>`,
      )
      .join('') || '<p class="hint">尚未设置着色规则。</p>',
    button('新建规则', 'newColor', 'Plus') + button('完成', 'close', '', 'primary'),
  );
}
function colorEditor(index = -1, template = {}) {
  const r = colors[index] || { ...blankRule(), ...template, name: '', color: '琥珀', style: 'mark' };
  const read = () => ({
    ...blankRule(),
    field: $('colorField').value,
    name: $('colorName').value.trim(),
    pattern: $('colorPattern').value,
    regex: $('colorRe').checked,
    caseOn: $('colorCase').checked,
    color: $('colorValue').value,
    style: $('colorStyle').value,
  });
  showDialog(
    index < 0 ? '新建着色规则' : '编辑着色规则',
    '着色 / 编辑',
    field('名称', `<input type="text" id="colorName" value="${escapeHTML(r.name)}">`) +
      `<div class="two">${field('字段', `<select id="colorField">${options(fieldOptions, r.field)}</select>`)}${field(
        '颜色',
        `<select id="colorValue">${options(
          Object.keys(colorValues).map((x) => [x, x]),
          r.color,
        )}</select>`,
      )}</div>` +
      field(
        '匹配内容',
        `<input type="text" class="expr" id="colorPattern" value="${escapeHTML(r.pattern)}">`,
      ) +
      field(
        '着色方式',
        `<select id="colorStyle">${options(
          [
            ['mark', '文字底色'],
            ['under', '下划线'],
            ['row', '整行底色'],
          ],
          r.style,
        )}</select>`,
      ) +
      `<div class="btnrow"><label class="togline"><input id="colorRe" type="checkbox" ${r.regex ? 'checked' : ''}>正则模式</label><label class="togline"><input id="colorCase" type="checkbox" ${r.caseOn ? 'checked' : ''}>区分大小写</label></div><div id="colorPreview"></div>`,
    (index >= 0 ? button('删除规则', 'deleteColor:' + index, '', 'danger') : '') +
      button('预览', 'colorPreview') +
      button('保存规则', 'submit', '', 'primary'),
    async () => {
      const value = read();
      if (!value.name || !value.pattern) throw Error('填写规则名称与匹配内容');
      if (value.regex) new RegExp(value.pattern, 'u');
      if (index < 0) colors.push(value);
      else colors[index] = value;
      persist('colors', colors);
      renderPanes();
      listColors();
    },
  );
  $('dlgFoot').querySelector('[data-do=colorPreview]').onclick = async (e) => {
    e.stopPropagation();
    try {
      const box = $('colorPreview');
      box.innerHTML = await testRule(requireSource(), read());
    } catch (err) {
      dialogError(err.message);
    }
  };
}
function storePreset() {
  const doc = requireSource();
  confirmDialog(
    '保存筛选预设',
    '筛选 / 预设',
    field('预设名称', '<input type="text" id="presetName" autocomplete="off">'),
    '保存',
    () => {
      const name = $('presetName').value.trim();
      if (!name) throw Error('填写预设名称');
      const obj = { name, rules: structuredClone(doc.applied), level: doc.appliedLevel };
      const i = presets.findIndex((p) => p.name === name);
      if (i >= 0) presets[i] = obj;
      else presets.push(obj);
      persist('presets', presets);
      renderShelf();
      closeDialog();
    },
  );
}
function listPresets() {
  showDialog(
    '筛选预设',
    '筛选 / 预设',
    presets
      .map(
        (p, i) =>
          `<div class="listrow"><b>${escapeHTML(p.name)}</b><div>${button('替换', 'preset:' + i)} ${button('追加', 'mergePreset:' + i)} ${iconButton('删除预设', 'deletePreset:' + i, 'Trash2')}</div></div>`,
      )
      .join('') || '<p class="hint">还没有保存的筛选。</p>',
  );
}
function settings() {
  confirmDialog(
    '外观设置',
    '视图 / 外观',
    `<div class="two">${field(
      '外观主题',
      `<select id="pTheme">${options(
        [
          ['light', '浅色'],
          ['dark', '深色'],
        ],
        prefs.dark ? 'dark' : 'light',
      )}</select>`,
    )}${field(
      '行密度',
      `<select id="pDensity">${options(
        [
          ['normal', '标准'],
          ['compact', '紧凑'],
        ],
        prefs.compact ? 'compact' : 'normal',
      )}</select>`,
    )}</div>` +
      field(
        '日志字号',
        `<select id="pSize">${options(
          ['11', '12', '13', '14', '16'].map((x) => [x, x]),
          prefs.size,
        )}</select>`,
      ),
    '应用',
    () => {
      prefs.dark = $('pTheme').value === 'dark';
      prefs.compact = $('pDensity').value === 'compact';
      prefs.size = $('pSize').value;
      persist('prefs', prefs);
      closeDialog();
      render();
    },
  );
}
function columns() {
  confirmDialog(
    '列与显示格式',
    '视图 / 日志列',
    field(
      '日志显示',
      `<select id="colMode">${options(
        [
          ['split', '分栏'],
          ['raw', '整行'],
        ],
        prefs.raw ? 'raw' : 'split',
      )}</select>`,
    ) +
      `<div class="btnrow">${[
        ['allCols', '格式的全部列'],
        ['time', '时间'],
        ['pid', 'PID'],
        ['tag', 'Tag'],
      ]
        .map(
          ([k, t]) =>
            `<label class="togline"><input type="checkbox" id="col${k}" ${prefs[k] ? 'checked' : ''}>${t}</label>`,
        )
        .join('')}</div>` +
      field(
        '进程名',
        `<select id="colProcess">${options(
          [
            ['off', '不显示'],
            ['name', '进程名'],
            ['background', '进程名带背景'],
          ],
          prefs.processMode || 'off',
        )}</select>`,
      ),
    '应用',
    () => {
      prefs.raw = $('colMode').value === 'raw';
      prefs.processMode = $('colProcess').value;
      for (const k of ['allCols', 'time', 'pid', 'tag']) prefs[k] = $('col' + k).checked;
      persist('prefs', prefs);
      closeDialog();
      renderPanes();
      if (prefs.processMode !== 'off' && current && !current.files.every((f) => f.id))
        window.logbatCapture?.action('processes').catch((err) => notify(err.message));
    },
  );
}

function readLocalFiles(accept, multiple = false) {
  return new Promise((resolve) => {
    const pick = document.createElement('input');
    pick.type = 'file';
    pick.multiple = multiple;
    pick.accept = accept;
    pick.onchange = () => resolve([...pick.files]);
    pick.oncancel = () => resolve([]);
    pick.click();
  });
}
function saveView(doc) {
  if (!doc.files.every((f) => f.sha256)) throw Error('此来源需要先保存为日志文件，再保存工作区视图。');
  const view = {
    type: 'logbat.desktop.view',
    version: 1,
    files: doc.files.map(({ name, size, sha256 }) => ({ name, size, sha256 })),
    rules: doc.applied,
    level: doc.appliedLevel,
    format: doc.format,
    config: formatOptions(doc.formatConfig),
    find: restoreSearch(doc.find),
    marks: [...doc.bookmarks],
    colors,
    prefs,
  };
  const url = URL.createObjectURL(new Blob([JSON.stringify(view, null, 2)], { type: 'application/json' }));
  downloadFile(url, 'logbat-view.json');
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
function validatedView(data) {
  if (
    data?.type !== 'logbat.desktop.view' ||
    data.version !== 1 ||
    !Array.isArray(data.files) ||
    !data.files.length ||
    !data.files.every(
      (f) =>
        f &&
        typeof f.name === 'string' &&
        Number.isSafeInteger(f.size) &&
        f.size >= 0 &&
        /^[0-9a-f]{64}$/.test(f.sha256),
    ) ||
    !Array.isArray(data.rules) ||
    !data.rules.every(
      (r) =>
        r &&
        fieldOptions.some(([k]) => k === r.field) &&
        typeof r.pattern === 'string' &&
        ['regex', 'on', 'caseOn', 'exclude'].every((k) => typeof r[k] === 'boolean'),
    ) ||
    !Array.isArray(data.marks) ||
    !data.marks.every((i) => Number.isSafeInteger(i) && i >= 0) ||
    !formats.some(([k]) => k === data.format) ||
    !levelOptions.some(([k]) => k === data.level)
  )
    throw Error('工作区视图格式无效');
  return data;
}
async function restoreView() {
  const [file] = await readLocalFiles('.json');
  if (!file) return;
  if (file.size > 4 * 1024 * 1024) throw Error('工作区视图文件过大');
  const view = validatedView(JSON.parse(await file.text()));
  confirmDialog(
    '恢复工作区视图',
    '文件 / 恢复',
    `<p>选择下列原始日志以恢复其格式、筛选与书签。</p>${view.files.map((f) => `<div class="listrow">${escapeHTML(f.name)} <small>${f.size} 字节</small></div>`).join('')}`,
    '选择原始文件',
    async () => {
      const chosen = await readLocalFiles('', true);
      if (!chosen.length) return;
      const incoming = [];
      for (const f of chosen) incoming.push(await upload(f));
      const ordered = view.files.map((f) => {
        const i = incoming.findIndex((r) => r.sha256 === f.sha256 && r.size === f.size);
        if (i < 0) throw Error(`内容校验不符：${f.name}`);
        return incoming.splice(i, 1)[0];
      });
      const result = await openBackend(ordered);
      const doc = newDocument(ordered, result);
      try {
        const config = formatOptions(view.config);
        await api('format', { ...config, session: doc.session, format: view.format });
        const filtered = await api('filter', { session: doc.session, rules: view.rules, level: view.level });
        for (const id of view.marks) await api('bookmark', { session: doc.session, id, on: true });
        doc.matched = filtered.matched;
        doc.draft = structuredClone(view.rules);
        doc.applied = view.rules;
        doc.level = doc.appliedLevel = view.level;
        doc.format = view.format;
        doc.formatConfig = config;
        doc.find = restoreSearch(view.find);
        doc.key = await viewKey(ordered);
        doc.bookmarks = new Set(view.marks);
      } catch (err) {
        await api('close', { session: doc.session });
        throw err;
      }
      if (
        Array.isArray(view.colors) &&
        view.colors.every(
          (c) =>
            c &&
            Object.hasOwn(colorValues, c.color) &&
            typeof c.pattern === 'string' &&
            typeof c.name === 'string' &&
            fieldOptions.some(([k]) => k === c.field),
        )
      )
        colors = view.colors;
      if (view.prefs && typeof view.prefs === 'object') {
        const v = view.prefs;
        for (const key of ['dark', 'compact', 'time', 'pid', 'tag', 'raw', 'allCols']) {
          if (typeof v[key] === 'boolean') prefs[key] = v[key];
        }
        if (['11', '12', '13', '14', '16'].includes(v.size)) prefs.size = v.size;
        if (['off', 'name', 'background'].includes(v.processMode)) prefs.processMode = v.processMode;
      }
      documents.push(doc);
      closeDialog();
      activate(doc);
    },
  );
}
function legacyDialog(doc) {
  confirmDialog(
    '导入 LogNote 筛选式',
    '筛选 / 简式',
    field('旧版正文表达式', '<input type="text" class="expr" id="legacy" value="timeout|-ignore">') +
      '<p class="hint">竖线连接备选表达式。减号前缀排除，数字色号可生成着色规则。</p>',
    '替换字段条件',
    async () => {
      const result = await api('parseLognoteFilter', { text: $('legacy').value });
      doc.draft = result.rules;
      doc.level = '';
      colors.push(
        ...result.colors.map(({ index, pattern }) => ({
          ...blankRule(),
          name: pattern,
          pattern,
          regex: true,
          color: Object.keys(colorValues)[index],
          style: 'mark',
        })),
      );
      persist('colors', colors);
      closeDialog();
      renderRules();
      await applyRules(doc);
    },
  );
}
function keyFor(k) {
  return !k ? '' : /^(F3|F4|Enter)$/.test(k) ? k : (/Mac/.test(navigator.platform) ? '⌘' : 'Ctrl+') + k;
}
function hideMenu() {
  $('pop').hidden = true;
  menuName = '';
  document.querySelectorAll('[data-menu]').forEach((b) => {
    b.classList.remove('open');
    b.setAttribute('aria-expanded', 'false');
  });
}
function showMenu(name, anchor, items = menus[name], point = null) {
  const was = menuName;
  hideMenu();
  if (was === name && !point) return;
  menuName = name;
  const el = $('pop');
  el.setAttribute('role', 'menu');
  el.setAttribute('aria-label', name);
  el.innerHTML = items
    .map(
      ([label, cmd, g, k]) =>
        `<button role="menuitem" class="menuitem" data-do="${cmd}">${icon(g)}${escapeHTML(label)}<kbd>${keyFor(k)}</kbd></button>`,
    )
    .join('');
  el.hidden = false;
  const r = anchor?.getBoundingClientRect();
  el.style.left = Math.max(2, Math.min(point?.x ?? r.left, window.innerWidth - el.offsetWidth - 3)) + 'px';
  el.style.top = Math.max(2, Math.min(point?.y ?? r.bottom, window.innerHeight - el.offsetHeight - 3)) + 'px';
  if (anchor) {
    anchor.classList.add('open');
    anchor.setAttribute('aria-expanded', 'true');
  }
  el.querySelector('button')?.focus();
}
const captureCommands = new Set([
  'capture',
  'command',
  'followfile',
  'captureStatus',
  'stop',
  'triggers',
  'commands',
]);
let contextText = '';
async function command(name) {
  hideMenu();
  const [cmd, arg] = name.split(':'),
    i = Number(arg);
  if (captureCommands.has(cmd)) {
    await window.logbatCapture.action(cmd);
    return;
  }
  switch (cmd) {
    case 'close':
      closeDialog();
      break;
    case 'submit': {
      const submit = modalAction,
        go = $('dlgFoot').querySelector('[data-do=submit]');
      if (!submit || go?.disabled) return;
      if (go) go.disabled = true;
      try {
        await submit();
      } finally {
        if (go) go.disabled = false;
      }
      break;
    }
    case 'open':
    case 'append':
      await askForFiles(cmd === 'append');
      break;
    case 'recent': {
      const native = nativePicker ? (await api('nativeRecent')).files || [] : [];
      const entries = recent
        .map((f, j) => [f.name, 'reopen:' + j])
        .concat(
          native
            .filter((f) => !recent.some((r) => r.nativeId === f.nativeId))
            .map((f) => [f.path || f.name, 'nativeRecent:' + f.nativeId]),
        );
      showDialog(
        '最近来源',
        '文件 / 最近文件',
        entries
          .map(
            ([label, cmd]) =>
              `<div class="listrow"><strong>${escapeHTML(label)}</strong>${button('打开', cmd)}</div>`,
          )
          .join('') || '<p class="hint">还没有打开过文件。</p>',
      );
      break;
    }
    case 'nativeRecent': {
      const { file } = await api('nativeReopen', { nativeId: arg });
      closeDialog();
      await openSource([file]);
      break;
    }
    case 'reload':
      await reloadSource(requireSource());
      break;
    case 'reopen': {
      const f = recent[i];
      if (f) {
        closeDialog();
        await openSource([f]);
      }
      break;
    }
    case 'closeFile':
    case 'closeTab': {
      const doc = cmd === 'closeFile' ? current : documents[i];
      if (!doc) return;
      if (window.logbatCapture && !(await window.logbatCapture.beforeClose(doc.session))) return;
      await closeSource(doc);
      break;
    }
    case 'tab':
      if (documents[i]) activate(documents[i]);
      break;
    case 'saveView':
      saveView(requireSource());
      break;
    case 'restoreView':
      await restoreView();
      break;
    case 'export':
      await exportDialog(requireSource());
      break;
    case 'addFilter':
    case 'filter': {
      const doc = requireSource();
      if (cmd === 'addFilter' || !doc.draft.length) {
        doc.draft.push(blankRule());
        renderRules();
      }
      $('extraConditions')
        .querySelector(cmd === 'filter' ? 'input.expr' : '.conditionRow:last-of-type input.expr')
        ?.focus();
      break;
    }
    case 'removeRule': {
      const doc = requireSource();
      doc.draft.splice(i, 1);
      renderRules();
      editRule(doc);
      break;
    }
    case 'regexFlag':
    case 'caseFlag': {
      const doc = requireSource(),
        r = doc.draft[i],
        key = cmd === 'regexFlag' ? 'regex' : 'caseOn';
      r[key] = !r[key];
      renderRules();
      editRule(doc);
      break;
    }
    case 'apply':
      await applyRules(requireSource());
      break;
    case 'clearFilter': {
      const doc = requireSource();
      doc.draft = [];
      doc.level = '';
      doc.onlyBooks = false;
      renderRules();
      await applyRules(doc);
      break;
    }
    case 'legacy':
      legacyDialog(requireSource());
      break;
    case 'savePreset':
      storePreset();
      break;
    case 'presets':
      listPresets();
      break;
    case 'deletePreset':
      presets.splice(i, 1);
      persist('presets', presets);
      renderShelf();
      listPresets();
      break;
    case 'preset':
    case 'mergePreset': {
      const doc = requireSource(),
        p = presets[i];
      if (!p) return;
      doc.draft =
        cmd === 'preset'
          ? structuredClone(p.rules)
          : [...structuredClone(doc.applied), ...structuredClone(p.rules)];
      doc.level = cmd === 'preset' ? p.level : p.level || doc.level;
      doc.onlyBooks = false;
      closeDialog();
      renderRules();
      await applyRules(doc);
      break;
    }
    case 'full':
    case 'both':
    case 'filtered':
      setMode(cmd);
      break;
    case 'selectionTool':
      toggleSelectionTool();
      break;
    case 'selectionDock':
      $('inspect').classList.toggle('dockLeft');
      break;
    case 'detachFull':
      toggleDetached();
      break;
    case 'swapPanes':
      swapped = !swapped;
      setMode('both');
      break;
    case 'rotate':
      horizontal = !horizontal;
      setMode('both');
      break;
    case 'columns':
      columns();
      break;
    case 'settings':
      settings();
      break;
    case 'format':
      formatDialog(requireSource());
      break;
    case 'importRecent':
      await importRecent(requireSource());
      break;
    case 'find':
      findDialog(requireSource());
      break;
    case 'next':
    case 'prev':
      await runFind(requireSource(), cmd === 'prev');
      break;
    case 'bookmark':
      await toggleBookmark(requireSource());
      break;
    case 'onlyBooks': {
      const doc = requireSource();
      doc.onlyBooks = !doc.onlyBooks;
      doc.scroll.filtered = 0;
      if (mode === 'full') setMode('both');
      else renderPanes();
      break;
    }
    case 'jump': {
      const doc = requireSource();
      confirmDialog(
        '跳转到原行',
        '编辑 / 导航',
        field(
          '原行号（从 0 开始）',
          `<input id="goNum" type="number" min="0" max="${doc.total - 1}" value="${doc.selection.full?.id ?? 0}">`,
        ),
        '定位',
        async () => {
          const v = $('goNum').value;
          if (!v.trim()) throw Error('填写原行号');
          await locate(doc, 'full', Number(v));
          closeDialog();
        },
      );
      break;
    }
    case 'locate': {
      const doc = requireSource(),
        r = doc.selection.filtered;
      if (!r) throw Error('请先选择一条筛选结果');
      await locate(doc, 'full', r.id);
      break;
    }
    case 'follow': {
      const doc = requireSource();
      doc.follow = !doc.follow;
      if (doc.follow) {
        doc.unseen = 0;
        for (const p of panelViews) p.navigate(Math.max(0, p.count - 1));
      }
      renderStatus();
      break;
    }
    case 'reloadPane':
      panelViews.find((p) => p.kind === arg)?.requestPage(true);
      break;
    case 'detail':
      await detailDialog();
      break;
    case 'copy':
      await copySelected();
      break;
    case 'regex':
      regexDialog(requireSource());
      break;
    case 'colors':
      listColors();
      break;
    case 'newColor':
      colorEditor();
      break;
    case 'editColor':
      colorEditor(i);
      break;
    case 'colorUp':
      [colors[i], colors[i - 1]] = [colors[i - 1], colors[i]];
      persist('colors', colors);
      renderPanes();
      listColors();
      break;
    case 'deleteColor':
      colors.splice(i, 1);
      persist('colors', colors);
      renderPanes();
      listColors();
      break;
    case 'ctxColor':
      colorEditor(-1, { pattern: contextText });
      break;
    case 'ctxFind': {
      const doc = requireSource();
      doc.find = { pattern: contextText, scope: lastPane, regex: false, caseOn: false, after: null };
      findDialog(doc);
      break;
    }
    case 'ctxRemove': {
      const doc = requireSource();
      doc.draft = doc.draft.filter((r) => r.pattern !== contextText);
      renderRules();
      await applyRules(doc);
      break;
    }
    case 'ctxInclude':
    case 'ctxExclude': {
      const doc = requireSource();
      doc.draft = [
        ...structuredClone(doc.applied),
        { ...blankRule(), pattern: contextText, exclude: cmd === 'ctxExclude' },
      ];
      renderRules();
      await applyRules(doc);
      break;
    }
    case 'help':
      showDialog(
        '菜单与快捷键',
        '帮助 / 命令索引',
        Object.entries(menus)
          .map(
            ([k, items]) =>
              `<div class="helpMenu"><b>${k}</b><div>${items.map(([n, , , shortcut]) => escapeHTML(n) + (shortcut ? ` <kbd>${keyFor(shortcut)}</kbd>` : '')).join('　')}</div></div>`,
          )
          .join(''),
      );
      break;
  }
}
function dispatch(name) {
  command(name).catch((e) => dialogError(e.message));
}
document.addEventListener('click', (event) => {
  const b = event.target.closest('button');
  if (b?.dataset.menu) {
    showMenu(b.dataset.menu, b);
    return;
  }
  if (b?.dataset.do) {
    dispatch(b.dataset.do);
    return;
  }
  const tr = event.target.closest('tr[data-idx]');
  if (tr) {
    selectRow(tr, event.ctrlKey || event.metaKey, event.shiftKey);
    if (!window.getSelection()?.toString()) tr.focus({ preventScroll: true });
  }
  if (!event.target.closest('#pop')) hideMenu();
});
document.addEventListener('dblclick', (e) => {
  if (e.target.closest('tr[data-idx]')) dispatch('detail');
  if (e.target.closest('.splitHandle')) setSplit(50);
});
document.addEventListener('contextmenu', (e) => {
  const tr = e.target.closest('tr[data-idx]');
  if (!tr) return;
  e.preventDefault();
  const scope = tr.dataset.pane;
  if (!current.selections[scope].has(Number(tr.dataset.idx))) selectRow(tr);
  lastPane = scope;
  const span = window.getSelection()?.toString(),
    raw = panelViews.find((p) => p.kind === scope)?.cache.get(Number(tr.dataset.idx));
  contextText = span || raw?.msg || '';

  showMenu(
    '行操作',
    null,
    [
      ['查看原文', 'detail', 'FileText'],
      ['切换书签', 'bookmark', 'Bookmark'],
      ['复制选中行', 'copy', 'Copy'],
      ['用所选文本包含筛选', 'ctxInclude', 'ListFilter'],
      ['用所选文本排除筛选', 'ctxExclude', 'ListMinus'],
      ['查找所选文本', 'ctxFind', 'Search'],
      ['移除相同文本条件', 'ctxRemove', 'Eraser'],
      ['为所选文本着色…', 'ctxColor', 'Palette'],
    ],
    { x: e.clientX, y: e.clientY },
  );
});
function updateFilterControl(el) {
  if (!el.dataset.filter || !current) return;
  const [i, k] = el.dataset.filter.split(':'),
    r = current.draft[Number(i)];
  if (!r) return;
  r[k] = k === 'on' ? el.checked : k === 'exclude' ? el.value === 'yes' : el.value;
  editRule(current);
}
document.addEventListener('input', (e) => {
  if (e.target.matches('input.expr[data-filter]') && !e.isComposing) updateFilterControl(e.target);
});
document.addEventListener('compositionend', (e) => updateFilterControl(e.target));
document.addEventListener('change', (e) => {
  const el = e.target;
  if (el.dataset.filter && !el.matches('input.expr')) updateFilterControl(el);
  if (el.id === 'picker') {
    const files = [...el.files],
      target = pendingOpen;
    pendingOpen = null;
    fileChain = fileChain.then(() => readFiles(files, target)).catch((err) => notify(err.message));
  }
  if (el.id === 'autoApply') {
    liveApply = el.checked;
    if (!liveApply && current) {
      clearTimeout(current.timer);
      current.filterVersion++;
    }
    renderRules();
    if (liveApply && current?.dirty) dispatch('apply');
  }
  if (el.id === 'quickLevel' && current) {
    current.level = el.value;
    editRule(current);
  }
  if (el.dataset.colorEnabled !== undefined) {
    colors[Number(el.dataset.colorEnabled)].on = el.checked;
    persist('colors', colors);
    renderPanes();
  }
});
document.addEventListener('selectionchange', () => {
  if (!current) return;
  const sel = window.getSelection();
  if (!sel?.isCollapsed && sel.anchorNode?.parentElement?.closest('tr[data-pane]')) {
    current.copiedSpan = sel.toString();
    const tr = sel.anchorNode.parentElement.closest('tr[data-pane]');
    const range = captureTextRange(tr.parentElement);
    if (range) current.textRanges = { [tr.dataset.pane]: range };
    if (!current.files.every((f) => f.id)) {
      current.follow = false;
      renderStatus();
    }
  }
});
document.addEventListener('pointerdown', (e) => {
  if (current && e.target.closest('tr[data-pane]')) {
    current.copiedSpan = '';
    current.textRanges = {};
  }
});
document.addEventListener(
  'wheel',
  (e) => {
    if (current && e.deltaY < 0 && e.target.closest('[data-scroll]')) {
      current.follow = false;
      renderStatus();
    }
  },
  { passive: true },
);
document.addEventListener('dragover', (e) => {
  if (e.dataTransfer?.types.includes('Files')) e.preventDefault();
});
document.addEventListener('drop', (e) => {
  const files = [...e.dataTransfer.files];
  if (!files.length) return;
  e.preventDefault();
  const target = e.shiftKey ? current : null;
  fileChain = fileChain.then(() => readFiles(files, target)).catch((err) => notify(err.message));
});
document.addEventListener('keydown', (e) => {
  if (e.isComposing) return;
  if (menuName) {
    const items = [...$('pop').querySelectorAll('button')],
      i = items.indexOf(document.activeElement);
    if (e.key === 'Escape') {
      const b = document.querySelector(`[data-menu="${menuName}"]`);
      hideMenu();
      b?.focus();
      e.preventDefault();
      return;
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      items[(i + items.length + (e.key === 'ArrowDown' ? 1 : -1)) % items.length]?.focus();
      e.preventDefault();
      return;
    }
    if (menus[menuName] && ['ArrowLeft', 'ArrowRight'].includes(e.key)) {
      const ns = Object.keys(menus);
      const next = ns[(ns.indexOf(menuName) + ns.length + (e.key === 'ArrowRight' ? 1 : -1)) % ns.length];
      showMenu(next, document.querySelector(`[data-menu="${next}"]`));
      e.preventDefault();
      return;
    }
  }
  if ($('dlg').open) {
    if (e.key === 'Enter' && e.target.tagName === 'INPUT' && modalAction) {
      e.preventDefault();
      dispatch('submit');
    }
    return;
  }
  if (e.target.dataset.menu && e.key === 'ArrowDown') {
    e.preventDefault();
    showMenu(e.target.dataset.menu, e.target);
    return;
  }
  if (e.ctrlKey || e.metaKey) {
    const k = e.key.toLowerCase(),
      c = {
        c:
          !e.target.closest('input,textarea,[contenteditable=true]') &&
          !window.getSelection()?.toString() &&
          current?.selection[lastPane]
            ? 'copy'
            : '',
        o: 'open',
        w: 'closeFile',
        g: 'jump',
        b: 'bookmark',
        f: e.shiftKey ? 'filter' : 'find',
        s: e.shiftKey ? 'export' : '',
      }[k];
    if (c) {
      e.preventDefault();
      dispatch(c);
    }
    return;
  }
  if (e.key === 'Enter' && e.target.dataset.filter) {
    e.preventDefault();
    dispatch('apply');
    return;
  }
  if (/INPUT|SELECT|TEXTAREA/.test(e.target.tagName)) return;
  if (
    e.target.closest('.splitHandle') &&
    ['ArrowLeft', 'ArrowDown', 'ArrowUp', 'ArrowRight', 'Home'].includes(e.key)
  ) {
    e.preventDefault();
    setSplit(e.key === 'Home' ? 50 : splitPercent + (['ArrowDown', 'ArrowRight'].includes(e.key) ? 2 : -2));
    return;
  }
  if (e.key === 'F4' || e.key === 'F3') {
    e.preventDefault();
    dispatch(e.key === 'F4' ? 'next' : 'prev');
    return;
  }
  const pane = e.target.closest('[data-scroll]');
  if (!pane || !current) return;
  if (e.key === 'Enter') {
    e.preventDefault();
    dispatch('detail');
  }
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const scope = pane.dataset.scroll;
    const position = Math.max(0, (current.selection[scope]?.pos ?? -1) + (e.key === 'ArrowDown' ? 1 : -1));
    locate(current, scope, position).catch((err) => notify(err.message));
  }
});
window.logbatClient = {
  api,
  notify,
  showDialog,
  closeDialog,
  button,
  icon,
  escapeHTML,
  activeSession: () => current?.session ?? null,
  refreshProcesses(session) {
    if (current?.session === session) for (const p of panelViews) p.requestPage(true);
  },
  openSession(files, result) {
    const doc = newDocument(files, result);
    documents.push(doc);
    activate(doc);
  },
  async closeSession(session) {
    const doc = documents.find((d) => d.session === session);
    if (doc) await closeSource(doc);
  },
  refresh(session, total, matched) {
    const doc = documents.find((d) => d.session === session);
    if (!doc || doc.closed) return;
    total = Math.max(total, doc.total);
    if (!doc.follow) doc.unseen += Math.max(0, total - doc.total);
    doc.total = total;
    doc.matched = matched;
    if (doc === current) {
      for (const p of panelViews) {
        const oldCount = p.count,
          first = p.scroller.scrollTop / p.pitch;
        const n =
          p.kind === 'full'
            ? total
            : doc.onlyBooks
              ? doc.bookmarks.size
              : doc.bookmarks.size
                ? null
                : matched;
        const history = !doc.follow && p.records?.length && p.renderedStart + p.records.length < oldCount;
        if (n !== null) {
          p.count = n;
          p.root.querySelector('.count').textContent = n.toLocaleString();
        }
        if (doc.follow && n !== null) {
          p.body.insertAdjacentHTML('beforeend', p.spacer(Math.max(0, n - oldCount) * p.pitch));
          p.navigate(Math.max(0, n - 1));
        } else if (history && n !== null) {
          p.scroller.scrollTop = first * p.pitch;
          p.positionSpacers();
        } else p.requestPage(true);
      }
      renderStatus();
    }
  },
};
async function start() {
  try {
    const response = await api('prefsGet');
    Object.assign(savedSettings, response.values);
    if (response.diagnostic) notify(response.diagnostic);
    nativePicker = response.nativePicker === true;
    if (Array.isArray(savedSettings.presets)) presets = savedSettings.presets;
    if (Array.isArray(savedSettings.colors)) colors = savedSettings.colors;
    if (savedSettings.prefs) Object.assign(prefs, savedSettings.prefs);
  } catch (e) {
    notify(e.message);
  }
  renderTop();
  render();
  try {
    const pending = await api('startupFiles');
    if (pending.files?.length) await openSource(pending.files);
  } catch (e) {
    notify(e.message);
  }
}
start();

const BYTE_WINDOW = 32768;
function decodeHex(hex) {
  if (typeof hex !== 'string' || hex.length % 2) throw Error('原文片段编码无效');
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i++) bytes[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return bytes;
}
async function rawWindow(doc, row, offset, limit = BYTE_WINDOW) {
  const response = await api('lineChunk', { session: doc.session, id: row.id, offset, limit });
  return { bytes: decodeHex(response.hex), next: response.next, length: response.byteLength };
}
function longDetails(doc, row) {
  showDialog(
    `原行 ${row.id}`,
    '编辑 / 原文详情',
    `<div class="hint">${escapeHTML(doc.name)} · ${row.byteLength.toLocaleString()} 字节</div>
    <div class="btnrow">${button('行首', 'lineStart')}${button('上一段', 'linePrev')}${button('下一段', 'lineNext')}${button('行尾', 'lineEnd')}</div>
    <div class="two">${field('字节位置', '<input type="number" id="lineByte" min="0" value="0">')}${field('查找原文', '<input type="text" id="lineText" placeholder="文字">')}</div>
    <div class="btnrow">${button('定位', 'lineLocate')}${button('查找下一处', 'lineFind')}</div><div id="lineNote" class="hint"></div><pre id="lineContent" class="summary details"></pre>`,
    button('复制本段', 'copyPart', 'Copy') + button('完成', 'close', '', 'primary'),
  );
  const box = $('lineContent'),
    note = $('lineNote'),
    body = $('dlgBody');
  let offset = 0,
    end = 0,
    token = 0,
    lastPattern = '',
    lastHit = -1;
  const alive = (serial) => serial === token && $('dlg').open && $('lineContent') === box;
  async function showPart(position, serial, needle = '') {
    const start = Math.max(0, Math.min(position, row.byteLength - 1));
    const res = await rawWindow(doc, row, start),
      data = res.bytes;
    if (!alive(serial)) return;
    let from = 0,
      to = data.length;
    // Start within a multibyte rune only after arbitrary byte jumps. For
    // sequential pages leave the unfinished final rune for the next request.
    while (from < Math.min(3, to) && (data[from] & 192) === 128) from++;
    if (res.next < res.length) {
      let lead = to - 1;
      while (lead > from && (data[lead] & 192) === 128) lead--;
      const b = data[lead],
        width = b >= 240 ? 4 : b >= 224 ? 3 : b >= 194 ? 2 : 1;
      if (to - lead < width) to = lead;
    }
    offset = start + from;
    end = start + to;
    const text = new TextDecoder().decode(data.subarray(from, to));
    box.replaceChildren();
    if (needle && text.startsWith(needle)) {
      const mark = document.createElement('mark');
      mark.textContent = needle;
      box.append(mark, document.createTextNode(text.slice(needle.length)));
    } else box.textContent = text;
    $('lineByte').value = String(offset);
    note.textContent = `字节 ${offset.toLocaleString()}–${Math.max(offset, end - 1).toLocaleString()}`;
  }
  async function find(serial, pattern) {
    if (!pattern) throw Error('填写查找文字');
    const needle = new TextEncoder().encode(pattern),
      overlap = needle.length - 1;
    let readStart = lastPattern === pattern ? lastHit + 1 : 0,
      tail = new Uint8Array();
    while (readStart < row.byteLength && alive(serial)) {
      const { bytes, next } = await rawWindow(doc, row, readStart);
      if (!bytes.length || next <= readStart) break;
      const combined = new Uint8Array(tail.length + bytes.length);
      combined.set(tail);
      combined.set(bytes, tail.length);
      for (
        let at = combined.indexOf(needle[0]);
        at >= 0 && at + needle.length <= combined.length;
        at = combined.indexOf(needle[0], at + 1)
      ) {
        let i = 1;
        while (i < needle.length && combined[at + i] === needle[i]) i++;
        if (i === needle.length) {
          if (!alive(serial)) return;
          lastPattern = pattern;
          lastHit = readStart - tail.length + at;
          await showPart(lastHit, serial, pattern);
          return;
        }
      }
      tail = combined.slice(Math.max(0, combined.length - overlap));
      readStart = next;
      if (alive(serial)) note.textContent = `正在查找 · ${readStart.toLocaleString()} 字节`;
    }
    if (alive(serial)) note.textContent = '此方向没有匹配文字';
  }
  const run = (fn) => {
    const serial = ++token;
    fn(serial).catch((err) => {
      if (alive(serial)) note.textContent = err.message;
    });
  };
  body.onclick = (e) => {
    const cmd = e.target.closest('[data-do]')?.dataset.do;
    if (!cmd?.startsWith('line')) return;
    e.stopPropagation();
    if (cmd === 'lineFind') {
      run((i) => find(i, $('lineText').value));
      return;
    }
    const candidate = {
      lineStart: 0,
      lineEnd: Math.max(0, row.byteLength - BYTE_WINDOW),
      linePrev: Math.max(0, offset - BYTE_WINDOW),
      lineNext: end < row.byteLength ? end : offset,
      lineLocate: Number($('lineByte').value),
    }[cmd];
    if (Number.isSafeInteger(candidate)) run((i) => showPart(candidate, i));
  };
  $('dlgFoot').querySelector('[data-do=copyPart]').onclick = (e) => {
    e.stopPropagation();
    navigator.clipboard.writeText(window.getSelection()?.toString() || box.textContent).then(
      () => notify('已复制'),
      () => notify('请选择需要复制的文字并使用系统复制命令'),
    );
  };
  $('dlg').addEventListener(
    'close',
    () => {
      token++;
      if (body.contains(box)) body.onclick = null;
    },
    { once: true },
  );
  run((i) => showPart(0, i));
}
async function copyRaw(doc, row) {
  if (!row.truncated) return row.raw;
  // Full-source export streams through Rust; reserve the clipboard for data
  // that fits in a text transfer on this machine.
  if (row.byteLength > 16 * 1024 * 1024)
    throw Error('此行超过 16 MiB。请在原文详情中复制片段，或导出完整文件。');
  let offset = 0;
  const chunks = [],
    decoder = new TextDecoder();
  while (offset < row.byteLength) {
    const r = await rawWindow(doc, row, offset);
    if (r.next <= offset) throw Error('读取原文时没有取得后续字节');
    chunks.push(decoder.decode(r.bytes, { stream: true }));
    offset = r.next;
  }
  chunks.push(decoder.decode());
  return chunks.join('');
}

async function importRecent(doc) {
  const [file] = await readLocalFiles('.xml');
  if (!file) return;
  if (file.size > 2 * 1024 * 1024) throw Error('最近来源 XML 超过 2 MiB');
  const xml = await file.text(),
    result = await api('recentEntries', { xml });
  if (!result.entries.length) throw Error('文件中没有可导入的最近来源记录');
  const entries = result.entries;
  confirmDialog(
    '导入最近文件设置',
    '文件 / LogNote 1.2',
    field(
      '原始记录（完整路径）',
      `<select id="recentEntry">${options(
        entries.map((r, i) => [String(i), r.path]),
        '0',
      )}</select>`,
    ) +
      `<div class="summary"><p>当前来源：${escapeHTML(doc.name)}</p><p id="recentSummary" class="hint"></p></div><label class="togline"><input id="confirmLink" type="checkbox">我确认所选记录对应当前打开的文件</label>`,
    '应用到当前来源',
    async () => {
      if (!$('confirmLink').checked) throw Error('确认文件对应关系后再恢复书签');
      const entry = entries[Number($('recentEntry').value)];
      const data = await queueChange(doc, () =>
        api('importRecent', { session: doc.session, xml, recordedPath: entry.path, allowRelink: true }),
      );
      doc.level = doc.appliedLevel = data.level || '';
      doc.applied = data.rules;
      doc.draft = structuredClone(data.rules);
      doc.bookmarks = new Set(data.bookmarks);
      doc.total = data.total;
      doc.matched = data.matched;
      doc.onlyBooks = false;
      doc.dirty = false;
      doc.error = '';
      if (entry.search)
        doc.find = {
          pattern: entry.search,
          scope: 'full',
          regex: false,
          caseOn: !!data.searchCaseOn,
          after: null,
        };
      if (entry.highlight_enabled && entry.highlight && !colors.some((c) => c.name === entry.highlight))
        colors.push({
          ...blankRule(),
          name: entry.highlight,
          pattern: entry.highlight,
          color: '琥珀',
          style: 'mark',
        });
      await rememberView(doc);
      await persist('colors', colors);
      closeDialog();
      render();
      showDialog(
        '导入结果',
        '文件 / LogNote 1.2',
        `<div class="summary"><b>已恢复 ${Number(data.loaded)} 个书签</b><p class="hint">未恢复记录：${escapeHTML(JSON.stringify(data.unresolved || []))}</p><p class="hint">未导入设置：${escapeHTML((data.omitted || []).join('、') || '无')}</p></div>`,
      );
    },
  );
  function preview() {
    const v = entries[Number($('recentEntry').value)];
    $('confirmLink').checked = false;
    $('recentSummary').textContent = `筛选 ${v.show || '全部'} · ${v.bookmarks?.length || 0} 个书签`;
  }
  $('recentEntry').onchange = preview;
  preview();
}
function formatDialog(doc) {
  const conf = doc.formatConfig?.columns
    ? doc.formatConfig
    : {
        delimiter: ';',
        columns: ['PID', 'Level', 'Log'],
        pidAt: 0,
        levelAt: 1,
        messageAt: 2,
        levels: { NOTICE: 'I', ALERT: 'E' },
      };
  const fmtSelect = field('输入格式', `<select id="parseType">${options(formats, doc.format)}</select>`);
  const profiles = prefs.formatProfiles || [];
  const labels = [['', '当前配置'], ...profiles.map((record, i) => [String(i), record.name])];
  const inputs = `<div id="customFormat">${field('已存格式', `<select id="fmtProfiles">${options(labels, '')}</select>`)}${field('格式名称', '<input id="fmtName" type="text" placeholder="新格式名称">')}<div class="btnrow">${button('保存或更新格式', 'fmtSave')}${button('删除所选格式', 'fmtDelete')}</div><label class="togline"><input id="fmtDelimiterRegex" type="checkbox" ${conf.delimiterRegex ? 'checked' : ''}>正则分隔符</label>${field('分隔符', `<input type="text" class="expr" id="fmtDelimiter" value="${escapeHTML(conf.delimiter)}">`)}${field('列名称（逗号分隔）', `<input type="text" id="fmtColumns" value="${escapeHTML(conf.columns.join(','))}">`)}
  <div class="settingsGrid">${[
    ['fmtPid', 'PID 列', conf.pidAt],
    ['fmtLevel', '级别列', conf.levelAt],
    ['fmtMsg', '正文列', conf.messageAt],
  ]
    .map(([id, label, index]) =>
      field(label, `<input id="${id}" type="number" min="1" value="${index == null ? '' : index + 1}">`),
    )
    .join('')}</div>
  ${field(
    '级别映射（每行 NAME=I）',
    `<textarea id="fmtMap" class="expr" rows="2">${escapeHTML(
      Object.entries(conf.levels || {})
        .map(([k, v]) => k + '=' + v)
        .join('\n'),
    )}</textarea>`,
  )}</div>`;
  function readConfig() {
    const format = $('parseType').value;
    let config = {};
    if (format === 'custom') {
      const columns = $('fmtColumns')
          .value.split(',')
          .map((c) => c.trim()),
        delimiter = $('fmtDelimiter').value;
      if (!delimiter || columns.some((c) => !c)) throw Error('填写分隔符与所有列名称');
      function index(id, required = false) {
        const str = $(id).value;
        if (!str && !required) return null;
        const v = Number(str) - 1;
        if (!Number.isInteger(v) || v < 0 || v >= columns.length) throw Error('列序号超出范围');
        return v;
      }
      const mapping = {};
      for (const line of $('fmtMap')
        .value.split('\n')
        .filter((x) => x.trim())) {
        const m = line.trim().match(/^(.+)=([VDIWEF])$/);
        if (!m) throw Error('级别映射示例：NOTICE=I');
        mapping[m[1].trim()] = m[2];
      }
      config = {
        delimiter,
        delimiterRegex: $('fmtDelimiterRegex').checked,
        columns,
        pidAt: index('fmtPid'),
        levelAt: index('fmtLevel'),
        messageAt: index('fmtMsg', true),
        levels: mapping,
      };
    }
    return { format, config };
  }
  const sampleInput = field('试解析内容', `<textarea id="fmtInput" rows="2" class="expr"></textarea>`);
  confirmDialog(
    '日志解析格式',
    '工具 / 格式',
    fmtSelect +
      inputs +
      sampleInput +
      button('预览字段', 'formatPreview') +
      '<div id="fmtSample" class="hint"></div>',
    '应用到当前来源',
    async () => {
      const { format, config } = readConfig();
      const response = await queueChange(doc, () =>
        api('format', { session: doc.session, format, ...config }),
      );
      doc.format = format;
      doc.formatConfig = config;
      doc.matched = response.matched;
      await rememberView(doc);
      closeDialog();
      renderPanes();
    },
  );
  const sample = $('fmtInput');
  api('page', { session: doc.session, scope: 'full', start: 0, limit: 2 })
    .then((data) => {
      if (sample.isConnected && !sample.value) sample.value = data.rows.map((r) => r.raw).join('\n');
    })
    .catch((e) => {
      if (sample.isConnected) dialogError(e.message);
    });
  $('dlgBody').querySelector('[data-do=formatPreview]').onclick = async (e) => {
    e.stopPropagation();
    const output = $('fmtSample');
    let session = null;
    try {
      const { format, config } = readConfig();
      const f = await upload(new File([sample.value], 'preview.log'));
      const result = await openBackend([f]);
      session = result.session;
      const page = await api('previewFormat', { session, format, ...config, limit: 6 });
      if (output.isConnected) {
        output.innerHTML = page.rows.length
          ? `<table class="formatSample"><thead><tr>${page.columns.map((name) => `<th>${escapeHTML(name)}</th>`).join('')}</tr></thead><tbody>${page.rows.map((row) => `<tr>${row.columns.map((v) => `<td>${escapeHTML(v)}</td>`).join('')}</tr>`).join('')}</tbody></table>`
          : '样本为空';
      }
    } catch (err) {
      if (output.isConnected) output.textContent = err.message;
    } finally {
      if (session) await api('close', { session });
    }
  };
  const chooser = $('fmtProfiles');
  chooser.onchange = () => {
    if (chooser.value === '') return;
    const profile = profiles[Number(chooser.value)];
    const config = profile.config;
    $('fmtName').value = profile.name;
    $('fmtDelimiter').value = config.delimiter;
    $('fmtDelimiterRegex').checked = !!config.delimiterRegex;
    $('fmtColumns').value = config.columns.join(', ');
    for (const [id, index] of [
      ['fmtPid', config.pidAt],
      ['fmtLevel', config.levelAt],
      ['fmtMsg', config.messageAt],
    ])
      $(id).value = index == null ? '' : String(index + 1);
    $('fmtMap').value = Object.entries(config.levels || {})
      .map(([name, lv]) => name + '=' + lv)
      .join('\n');
  };
  function syncProfiles(index) {
    prefs.formatProfiles = profiles;
    persist('prefs', prefs);
    const opts = [['', '当前配置'], ...profiles.map((record, i) => [String(i), record.name])];
    chooser.innerHTML = options(opts, index);
  }
  $('dlgBody').querySelector('[data-do=fmtSave]').onclick = async (e) => {
    e.stopPropagation();
    try {
      const name = $('fmtName').value.trim(),
        { format, config } = readConfig();
      if (!name) throw Error('请填写格式名称');
      await api('previewFormat', { session: doc.session, format, ...config, limit: 1 });
      let index = profiles.findIndex((p) => p.name === name);
      if (index < 0) index = profiles.length;
      profiles[index] = { name, config };
      syncProfiles(String(index));
      $('fmtSample').textContent = '格式已保存';
    } catch (err) {
      dialogError(err.message);
    }
  };
  $('dlgBody').querySelector('[data-do=fmtDelete]').onclick = (e) => {
    e.stopPropagation();
    if (chooser.value === '') return;
    profiles.splice(Number(chooser.value), 1);
    syncProfiles('');
    $('fmtName').value = '';
  };
  function showFields() {
    $('customFormat').hidden = $('parseType').value !== 'custom';
  }
  $('parseType').onchange = showFields;
  showFields();
}

async function reloadSource(doc) {
  if (!doc.files.every((f) => f.id)) throw Error('实时来源请使用采集菜单停止或重连');
  let files;
  if (doc.files.every((f) => f.nativeId)) {
    files = [];
    for (const f of doc.files) files.push((await api('nativeReopen', { nativeId: f.nativeId })).file);
  } else {
    const selected = await readLocalFiles('', true);
    if (!selected.length) return;
    if (selected.length !== doc.files.length || selected.some((f, i) => f.name !== doc.files[i].name))
      throw Error('按原顺序重新选择当前来源的文件');
    files = [];
    for (const f of selected) files.push(await upload(f));
  }
  await queueChange(doc, async () => {
    const result = await openBackend(files),
      replacement = newDocument(files, result);
    try {
      const newKey = await viewKey(files);
      if (newKey === doc.key) await reviveView(replacement);
      else {
        await api('format', { session: replacement.session, format: doc.format, ...doc.formatConfig });
        const filtered = await api('filter', {
          session: replacement.session,
          rules: doc.applied,
          level: doc.appliedLevel,
        });
        Object.assign(replacement, {
          key: newKey,
          matched: filtered.matched,
          draft: structuredClone(doc.applied),
          applied: structuredClone(doc.applied),
          format: doc.format,
          formatConfig: doc.formatConfig,
          appliedLevel: doc.appliedLevel,
          level: doc.appliedLevel,
        });
      }
    } catch (e) {
      await api('close', { session: result.session });
      throw e;
    }
    await api('close', { session: doc.session });
    doc.closed = true;
    clearTimeout(doc.timer);
    documents.splice(documents.indexOf(doc), 1, replacement);
    if (current === doc) activate(replacement);
    else renderTabs();
  });
}

function toggleDetached() {
  requireSource();
  if (detached && !detached.closed) {
    detached.close();
    return;
  }
  const win = window.open('about:blank', '_blank', 'popup,width=900,height=600');
  if (!win) throw Error('窗口未能打开。请允许此应用打开独立窗口。');
  detached = win;
  const doc = win.document;
  doc.documentElement.lang = 'zh-CN';
  const css = doc.createElement('link');
  css.rel = 'stylesheet';
  css.href = new URL('/style.css', location.href).href;
  doc.head.append(css);
  doc.body.className = 'detachedWindow';
  doc.body.innerHTML =
    '<header class="detachedHead"><strong>全文上下文</strong>' +
    button('移回主窗口', 'detachFull', 'PanelsTopLeft') +
    '</header><div id="fullRoot" class="panels"></div>';
  doc.addEventListener('click', (e) => {
    const b = e.target.closest('[data-do]');
    if (b) {
      if (b.dataset.do !== 'detachFull') window.focus();
      dispatch(b.dataset.do);
      return;
    }
    const tr = e.target.closest('tr[data-idx]');
    if (tr) {
      selectRow(tr, e.metaKey || e.ctrlKey, e.shiftKey);
      tr.focus({ preventScroll: true });
    }
  });
  doc.addEventListener('dblclick', (e) => {
    if (e.target.closest('tr[data-idx]')) {
      window.focus();
      dispatch('detail');
    }
  });
  doc.addEventListener('keydown', (e) => {
    if (['b', 'c'].includes(e.key.toLowerCase()) && (e.ctrlKey || e.metaKey)) {
      if (e.key.toLowerCase() === 'c' && win.getSelection()?.toString()) return;
      e.preventDefault();
      dispatch(e.key.toLowerCase() === 'c' ? 'copy' : 'bookmark');
    }
  });
  win.addEventListener(
    'pagehide',
    () => {
      if (detached !== win) return;
      detached = null;
      mode = 'both';
      lastPane = 'full';
      window.focus();
      renderTabs();
      renderPanes();
      panelViews.find((p) => p.kind === 'full')?.scroller.focus({ preventScroll: true });
    },
    { once: true },
  );
  window.addEventListener(
    'pagehide',
    () => {
      if (!win.closed) win.close();
    },
    { once: true },
  );
  mode = 'both';
  renderTabs();
  renderPanes();
}

function toggleSelectionTool() {
  const aside = $('inspect');
  if (!aside.hidden) {
    aside.hidden = true;
    contextSerial++;
    return;
  }
  aside.hidden = false;
  aside.innerHTML =
    '<div class="selectionHead"><strong>选中行上下文</strong>' +
    iconButton('切换面板位置', 'selectionDock', 'ArrowLeftRight') +
    iconButton('关闭上下文', 'selectionTool', 'X') +
    '</div><div class="selectionInputs">' +
    field('前文行数', '<input id="beforeLines" type="number" min="0" max="100" value="1">') +
    field('后文行数', '<input id="afterLines" type="number" min="0" max="100" value="2">') +
    '</div><div id="selectionLines" aria-live="polite"></div>';
  aside.querySelectorAll('input').forEach((el) => el.addEventListener('input', refreshSelectionContext));
  refreshSelectionContext();
}
async function refreshSelectionContext() {
  const serial = ++contextSerial,
    box = $('selectionLines');
  if (!box || $('inspect').hidden) return;
  const doc = current,
    row = doc?.selection[lastPane];
  if (!row) {
    box.textContent = '选择一行日志以查看前后文。';
    return;
  }
  const before = Number($('beforeLines').value),
    after = Number($('afterLines').value);
  if (![before, after].every((n) => Number.isInteger(n) && n >= 0 && n <= 100)) {
    box.textContent = '输入 0 到 100 之间的行数';
    return;
  }
  const start = Math.max(0, row.id - before),
    end = Math.min(doc.total, row.id + after + 1);
  try {
    const page = await api('page', { session: doc.session, scope: 'full', start, limit: end - start });
    if (serial !== contextSerial || doc !== current) return;
    box.innerHTML = page.rows
      .map(
        (r) =>
          '<div class="contextRow" data-context-id="' +
          r.id +
          '"' +
          (r.id === row.id ? ' aria-current="true"' : '') +
          '><b>' +
          r.id +
          '</b><span>' +
          escapeHTML(r.msg || r.raw) +
          '</span></div>',
      )
      .join('');
  } catch (e) {
    if (serial === contextSerial) box.textContent = e.message;
  }
}

// Virtual pages recycle table rows. Map the endpoints to original rows before a
// repaint so scrolling or incoming log records do not clear a live text selection.
function captureTextRange(body) {
  const owner = body.ownerDocument,
    selection = owner.getSelection();
  if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
  function endpoint(node, offset) {
    const el = node.nodeType === 1 ? node : node.parentElement,
      cell = el?.closest('td');
    if (!cell || !body.contains(cell) || !cell.parentElement.dataset.idx) return null;
    const range = owner.createRange();
    range.selectNodeContents(cell);
    range.setEnd(node, offset);
    return { row: cell.parentElement.dataset.idx, column: cell.cellIndex, offset: range.toString().length };
  }
  const from = endpoint(selection.anchorNode, selection.anchorOffset),
    to = endpoint(selection.focusNode, selection.focusOffset);
  if (!from || !to) return null;
  function resolve(point, newBody) {
    const cell = newBody.querySelector('tr[data-idx="' + point.row + '"]')?.cells[point.column];
    if (!cell) return null;
    let offset = point.offset;
    const walker = owner.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const node = walker.currentNode;
      if (offset <= node.length) return [node, offset];
      offset -= node.length;
    }
    return null;
  }
  return (newBody) => {
    const a = resolve(from, newBody),
      b = resolve(to, newBody);
    if (a && b) selection.setBaseAndExtent(a[0], a[1], b[0], b[1]);
  };
}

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
  const view = {
    rules: d.applied,
    level: d.appliedLevel,
    format: d.format,
    config: d.formatConfig || {},
    marks: [...d.bookmarks],
  };
  // Large contiguous bookmarks may exceed the host's 1 MiB preferences
  // request limit. Only compact the private preference, never exported views.
  if (view.marks.length > 32_768) {
    const oversized = () =>
      new TextEncoder().encode(JSON.stringify({ op: 'prefsSet', key: d.key, value: view })).length > 1_048_576;
    if (oversized()) {
      view.markRanges = [];
      for (const id of view.marks.sort((a, b) => a - b)) {
        const last = view.markRanges.at(-1);
        if (last && id === last[1] + 1) last[1] = id;
        else view.markRanges.push([id, id]);
      }
      delete view.marks;
      if (oversized()) {
        notify('书签过多，本次更改仅保留到关闭文件。');
        return Promise.resolve();
      }
    }
  }
  return persist(d.key, view);
}
// Even 32,768 maximal safe integer IDs fit well below the 1 MiB request limit.
async function writeBookmarks(session, ids, on, committed) {
  const batchSize = 32_768;
  for (let i = 0; i < ids.length; i += batchSize) {
    const batch = ids.slice(i, i + batchSize);
    const target = batch.length === 1 ? { id: batch[0] } : { ids: batch };
    await api('bookmark', { session, ...target, on });
    committed?.(batch);
  }
}
async function reviveView(d) {
  d.key = await viewKey(d.files);
  const v = savedSettings[d.key];
  if (!v || !Array.isArray(v.rules) || !formats.some(([key]) => key === v.format)) return;
  const config = formatOptions(v.config);
  await api('format', { ...config, session: d.session, format: v.format });
  const r = await api('filter', { session: d.session, rules: v.rules, level: v.level });
  const marks = v.marks || [];
  for (const [first, last] of v.markRanges || []) {
    if (!Number.isSafeInteger(first) || !Number.isSafeInteger(last) ||
        first < 0 || last >= d.total || first > last || first <= marks.at(-1))
      throw Error('书签范围无效');
    for (let id = first; id <= last; id++) marks.push(id);
  }
  await writeBookmarks(d.session, marks, true);
  Object.assign(d, {
    draft: structuredClone(v.rules),
    applied: structuredClone(v.rules),
    appliedLevel: v.level,
    level: v.level,
    matched: r.matched,
    format: v.format,
    formatConfig: config,
    bookmarks: new Set(marks),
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
    ['打开日志…', 'open', 'FolderOpen', 'O'],
    ['追加日志…', 'append', 'FilePlus2'],
    ['最近打开…', 'recent', 'History'],
    ['重新加载…', 'reload', 'FileClock'],
    ['导出日志…', 'export', 'Download', 'Shift+S'],
    ['保存工作区…', 'saveView', 'Archive'],
    ['恢复工作区…', 'restoreView', 'ArchiveRestore'],
    ['从 XML 导入最近文件…', 'importRecent', 'History'],
    ['关闭当前文件', 'closeFile', 'X', 'W'],
  ],
  编辑: [
    ['查找…', 'find', 'Search', 'F'],
    ['下一处', 'next', 'ArrowDown', 'F4'],
    ['上一处', 'prev', 'ArrowUp', 'F3'],
    ['跳转到原行…', 'jump', 'CornerDownRight', 'G'],
    ['首行', 'firstRow', 'ArrowUp', 'PageUp'],
    ['末行', 'lastRow', 'ArrowDown', 'PageDown'],
    ['复制选中行', 'copy', 'Copy', 'C'],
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
    ['导入其他工具的筛选式…', 'legacy', 'ListPlus'],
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
  采集: [
    ['设备采集…', 'capture', 'Smartphone'],
    ['命令采集…', 'command', 'Terminal'],
    ['跟随文件…', 'followfile', 'FileClock'],
    ['查看采集状态…', 'captureStatus', 'Activity'],
    ['停止并查看分卷…', 'stop', 'Square'],
  ],
  工具: [
    ['正则测试…', 'regex', 'Regex'],
    ['选中行上下文…', 'selectionTool', 'ListFilter'],
    ['触发器…', 'triggers', 'Zap', 'T'],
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
let prefs = {
  ...{ dark: false, size: '12', compact: false, wrap: false, time: true, pid: false, tag: true, raw: false },
};
const narrowWindow = matchMedia('(max-width: 640px)');
const sideBySide = { wide: true, narrow: false };
const windowSize = () => narrowWindow.matches ? 'narrow' : 'wide';
let mode = 'both',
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
    throw Error('无法读取日志，请重试');
  }
  if (!response.ok || data.ok === false) {
    if (/regex/i.test(data.error)) throw Error('正则表达式有误');
    if (data.error === 'too many filter conditions') throw Error('筛选条件不能超过 256 条');
    throw Error(data.error || '操作失败，请重试');
  }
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
  if (!data.file) throw Error('无法读取所选文件');
  return { id: data.file, name: file.name, size: data.size, sha256: data.sha256 };
}
function newDocument(files, backend) {
  const live = !files.every((f) => f.id);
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
    selections: { full: new RowSelection(), filtered: new RowSelection() },
    follow: { full: live, filtered: live },
    unseen: { full: 0, filtered: 0 },
    filteredTail: 0,
    format: 'threadtime',
    onlyBooks: false,
    bookmarks: new Set(),
    dirty: false,
    error: '',
    filterVersion: 0,
    applyOnActivate: false,
    timer: 0,
    queue: Promise.resolve(),
    closed: false,
    scroll: { full: 0, filtered: 0 },
    selection: { full: null, filtered: null },
    find: null,
  };
}
// A page or filter can observe an append before the capture status poll.
function updateTotal(doc, total) {
  if (!doc.files.every((f) => f.id)) {
    total = Math.max(total, doc.total);
    if (!doc.follow.full) doc.unseen.full += total - doc.total;
  }
  doc.total = total;
  return total;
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
    recent = [
      file,
      ...recent.filter((f) =>
        file.nativeId ? f.nativeId !== file.nativeId : f.name !== file.name || f.sha256 !== file.sha256,
      ),
    ].slice(0, 20);
  }
  activate(doc);
  return doc;
}
function activate(doc) {
  if (current) current.lastPane = lastPane;
  current = doc;
  lastPane = mode === 'both' ? (doc?.lastPane ?? 'filtered') : mode;
  if (finding()) closeDialog();
  render();
  if (doc?.applyOnActivate) {
    doc.applyOnActivate = false;
    dispatch('apply');
  }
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
  const timer = setTimeout(() => notify('正在读取日志…'), 220);
  try {
    const uploaded = [];
    for (const file of files) uploaded.push(await upload(file));
    await importUploaded(uploaded, target);
  } finally {
    clearTimeout(timer);
    if ($('toast').textContent === '正在读取日志…') $('toast').hidden = true;
  }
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
      await writeBookmarks(result.session, [...target.bookmarks], true);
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
    else {
      renderTabs();
      renderStatus();
    }
  });
}
// A filtered range is indexed by its visible position, not by the source ID.
// Invalidate both the range and its active row when that mapping changes.
function resetFilteredSelection(doc, resetScroll = true) {
  doc.unseen.filtered = 0;
  doc.filteredTail = 0;
  doc.selection.filtered = null;
  doc.selections.filtered.clear();
  if (doc.find?.scope === 'filtered') doc.find = { ...doc.find, after: null };
  if (resetScroll) doc.scroll.filtered = 0;
}
function filteredScope(doc) {
  return doc.onlyBooks ? 'bookmarks' : doc.bookmarks.size ? 'withBookmarks' : 'filtered';
}
function publishFilter(doc) {
  if (!doc.filterPendingDisplay) return;
  doc.filterPendingDisplay = false;
  resetFilteredSelection(doc);
  if (doc === current) {
    if (mode === 'full') setMode('both');
    else {
      refreshResults(doc);
      panelViews.find((p) => p.kind === 'full')?.decorate();
    }
    renderStatus();
  }
  return rememberView(doc);
}
function applyRules(doc) {
  if (!doc) return Promise.resolve();
  clearTimeout(doc.timer);
  const version = ++doc.filterVersion;
  const rules = structuredClone(doc.draft.filter((r) => r.pattern)),
    level = doc.level;
  return queueChange(doc, async () => {
    if (version !== doc.filterVersion) return;
    try {
      const data = await api('filter', { session: doc.session, rules, level });
      // The backend has already committed this filter. Coalesce intermediate
      // paints, but never lose the last success if the next edit is invalid.
      doc.applied = rules;
      doc.appliedLevel = level;
      updateTotal(doc, data.total);
      doc.matched = data.matched;
      doc.filterPendingDisplay = true;
      if (version === doc.filterVersion) {
        doc.error = '';
        doc.dirty = false;
      }
    } catch (err) {
      if (version === doc.filterVersion) {
        doc.error = err.message;
        doc.dirty = true;
        if (doc === current) renderStatus();
      }
    }
    if (version === doc.filterVersion || !liveApply) await publishFilter(doc);
  });
}
function editRule(doc, immediate = false) {
  doc.dirty = true;
  doc.error = '';
  doc.filterVersion++;
  clearTimeout(doc.timer);
  renderStatus();
  if (!liveApply) return;
  const apply = () => applyRules(doc).catch((e) => notify(e.message));
  if (immediate) apply();
  else doc.timer = setTimeout(apply, 130);
}
function renderStatus() {
  syncChrome();
  if (current && $('dlg').open && $('expInfo')) updateExportInfo(current);
  const n = $('quickStatus');
  n.hidden = !current?.dirty && !current?.error;
  n.className = current?.error ? 'error' : '';
  n.textContent = current?.error ? current.error + '，保留上次结果' : liveApply ? '筛选中…' : '尚未应用';
  document.querySelector('.controlDeck').classList.toggle('invalid', !!current?.error);
  const row = current?.selection[lastPane];
  const count = current?.selections[lastPane].size;
  const live = current && !current.files.every((f) => f.id);
  const source = live ? window.logbatCapture?.statusLabel() : '本地文件';
  const left = current
    ? '<span class="statusDot"></span>' +
      escapeHTML(source) +
      button(formats.find(([id]) => id === current.format)?.[1] || '格式', 'format', 'Braces', 'subtle')
    : '<span class="statusDot"></span>就绪';
  const right = current
    ? (count > 1 ? '已选 ' + count.toLocaleString() + ' 行' : row ? '原行 ' + row.id.toLocaleString() : '') +
      (live
        ? '<button class="subtle" data-do="follow">' + icon('ArrowDown') + '<span></span></button>'
        : '') +
      '<button class="subtle" data-do="wrap" aria-pressed="' +
      prefs.wrap +
      '" title="关闭自动换行时，可横向滚动查看长行">' +
      icon('Wrap') +
      '自动换行</button>' +
      button('显示列', 'columns', 'Table2', 'subtle')
    : button('快捷键', 'help', 'Keyboard', 'subtle');
  for (const [node, html] of [
    [$('footLeft'), left],
    [$('footRight'), right],
  ]) {
    if (node.lastMarkup === html) continue;
    node.innerHTML = html;
    node.lastMarkup = html;
  }
  if (live) {
    const follow = $('footRight').querySelector('[data-do=follow]');
    const paused = panelViews.filter((pane) => !pane.following);
    const mixed = paused.length === 1 && panelViews.length === 2;
    const scope = paused.length === 1 ? paused[0].kind : 'full';
    const prefix = mixed ? (scope === 'full' ? '全文 · ' : '筛选 · ') : '';
    const added = current.unseen[scope];
    const label = !paused.length
      ? '跟随最新'
      : prefix + (added ? '查看新增 ' + added.toLocaleString() + ' 行' : '回到末尾');
    if (follow.lastChild.textContent !== label) follow.lastChild.textContent = label;
    follow.setAttribute('aria-pressed', String(!paused.length));
    follow.title = mixed ? prefix + '恢复跟随' : paused.length ? '跳到末尾并跟随最新日志' : '暂停跟随';
  }
  const locate = document.querySelector('.paneHead [data-do=locate]');
  if (locate) locate.disabled = !current?.selection.filtered;
  const bookmark = $('toolgroups').querySelector('[data-do=bookmark]');
  if (bookmark) {
    bookmark.disabled = !row;
    bookmark.setAttribute('aria-pressed', String(!!row && current.bookmarks.has(row.id)));
  }
}
function renderTop() {
  $('menus').innerHTML = Object.keys(menus)
    .map((n) => `<button data-menu="${n}" aria-haspopup="menu" aria-expanded="false">${n}</button>`)
    .join('');
  $('launch').innerHTML =
    `<button class="primary" data-do="open">${icon('FolderOpen')}打开文件<kbd>${keyFor('O')}</kbd></button>` +
    button('设备采集', 'capture', 'Smartphone');
}
function recentEntries(files) {
  return recent
    .map((f, i) => [f.name, f.nativeId ? 'nativeRecent:' + f.nativeId : 'reopen:' + i, f.path])
    .concat(
      files
        .filter((f) => !recent.some((r) => r.nativeId === f.nativeId))
        .map((f) => [f.name, 'nativeRecent:' + f.nativeId, f.path]),
    );
}
function renderRecent() {
  const box = $('recentFiles');
  const show = (files) => {
    const entries = recentEntries(files);
    box.innerHTML = entries.length
      ? '<div class="recentHeading">最近打开' +
        (entries.length > 3 ? button('全部', 'recent', 'History', 'subtle') : '') +
        '</div>' +
        entries
          .slice(0, 3)
          .map(
            ([name, cmd, path]) =>
              `<button data-do="${escapeHTML(cmd)}" title="${escapeHTML(path || name)}">${icon('FileText')}<span>${escapeHTML(name)}</span>${icon('ArrowRight')}</button>`,
          )
          .join('')
      : '';
  };
  show([]);
  if (nativePicker)
    api('nativeRecent')
      .then(({ files }) => show(files || []))
      .catch((err) => notify(err.message));
}
function renderRules() {
  if (!current) return;
  if (!current.draft.length) current.draft.push(blankRule());
  const rules = current.draft;
  $('quickFilters').innerHTML =
    `<label class="levelControl">最低级别<select id="quickLevel">${options(levelOptions, current.level)}</select></label>
     <label class="togline"><input id="autoApply" type="checkbox" ${liveApply ? 'checked' : ''}>自动应用</label>` +
    (!liveApply ? button('应用', 'apply', '', 'primary') : '') +
    iconButton('保存筛选预设', 'savePreset', 'Star') +
    iconButton('清空筛选', 'clearFilter', 'Eraser');
  $('extraConditions').innerHTML = rules
    .map(
      (r, i) =>
        `<div class="conditionRow" role="group" aria-label="条件 ${i + 1}">
      ${i ? '<span class="joinRule" title="同时满足所有启用的条件">且</span>' : ''}
      <input type="checkbox" title="启用条件" aria-label="启用条件 ${i + 1}" data-filter="${i}:on" ${r.on ? 'checked' : ''}>
      <div class="expression">
        <select aria-label="字段" data-filter="${i}:field">${options(fieldOptions, r.field)}</select>
        <select aria-label="匹配方式" data-filter="${i}:exclude">${options(
          [
            ['no', '包含'],
            ['yes', '排除'],
          ],
          r.exclude ? 'yes' : 'no',
        )}</select>
        <input type="text" class="expr" data-filter="${i}:pattern" aria-label="匹配内容" spellcheck="false" placeholder="筛选内容" value="${escapeHTML(r.pattern)}">
        <button class="tbtn" data-do="caseFlag:${i}" aria-pressed="${r.caseOn}" title="区分大小写">Aa</button>
        <button class="tbtn" data-do="regexFlag:${i}" aria-pressed="${r.regex}" title="正则表达式">.*</button>
        ${rules.length > 1 ? iconButton('删除条件', 'removeRule:' + i, 'X') : ''}
      </div>
      ${i === rules.length - 1 ? iconButton('添加条件', 'addFilter', 'Plus') : ''}
    </div>`,
    )
    .join('');
}
function renderShelf() {
  $('savedShelf').hidden = !presets.length;
  $('savedShelf').innerHTML = presets.length
    ? `<span>预设</span><div class="presetStrip">${presets.map((r, i) => button(r.name, 'preset:' + i, '', 'savedChip')).join('')}</div>${button('管理', 'presets', 'Settings2', 'subtle')}`
    : '';
}
function renderTabs() {
  const horizontal = sideBySide[windowSize()];
  const floating = detached && !detached.closed;
  document.querySelector('.documentBar').hidden = !current;
  document.querySelector('.controlDeck').hidden = !current || (mode === 'full' && !floating);
  $('modes').hidden = !!floating;
  $('sourceTabs').innerHTML =
    documents
      .map(
        (d, i) =>
          `<div class="sourceTabGroup ${d === current ? 'current' : ''}"><button class="srcTab" title="${escapeHTML(d.name)}" aria-pressed="${d === current}" data-do="tab:${i}">${icon(d.files[0]?.id ? 'FileText' : 'Activity')}<span>${escapeHTML(d.name)}</span></button>${iconButton('关闭 ' + d.name, 'closeTab:' + i, 'X', 'tabClose')}</div>`,
      )
      .join('') + iconButton('打开日志 · ' + keyFor('O'), 'open', 'Plus');
  $('sourceTabs').querySelector('.current')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  const live = current && !current.files.every((f) => f.id);
  $('toolgroups').innerHTML =
    (live ? button('采集状态', 'captureStatus', 'Activity', 'subtle') : '') +
    iconButton('查找 · ' + keyFor('F'), 'find', 'Search') +
    iconButton('切换书签 · ' + keyFor('B'), 'bookmark', 'Bookmark') +
    iconButton('导出日志 · ' + keyFor('Shift+S'), 'export', 'Download');
  $('modes').innerHTML = [
    ['both', horizontal ? '双栏' : '上下', horizontal ? 'Columns2' : 'PanelsTopLeft'],
    ['filtered', '筛选', 'ListFilter'],
    ['full', '全文', 'AlignLeft'],
  ]
    .map(
      ([id, label, g]) =>
        `<button aria-pressed="${mode === id}" data-do="${id}" title="${label}" aria-label="${label}">${icon(g)}<span>${label}</span></button>`,
    )
    .join('');
}
function styleWindow(body) {
  body.classList.toggle('dark', prefs.dark);
  body.classList.toggle('compact', prefs.compact);
  body.classList.toggle('wrap', prefs.wrap);
  body.style.setProperty('--log', prefs.size + 'px');
  body.style.setProperty('--row', rowHeight() + 'px');
}
// Only send changes that affect native controls. Scrolling and live log
// refreshes normally return at the first comparison.
let nativeChrome = '', chromeKey = '', chromeWrites = Promise.resolve();
function syncChrome() {
  if (!nativeChrome) return;
  const modal = $('dlg').open && !finding();
  const key = nativeChrome === 'windows' ? String(prefs.dark)
    : [modal, prefs.dark, prefs.compact, current?.session, !!current?.selection[lastPane], current?.name].join('|');
  if (key === chromeKey) return;
  chromeKey = key;
  const disabled = nativeChrome === 'mac' ? Object.values(menus).flat()
    .map(([, cmd]) => cmd).filter((cmd) => modal || !enabled(cmd)) : [];
  const state = { dark: prefs.dark, compact: prefs.compact, title: current?.name || 'Logbat', modal, disabled };
  chromeWrites = chromeWrites.then(() => window.pywebview.api.update_chrome(state))
    .catch(() => { chromeKey = ''; });
}
function applyAppearance() {
  syncChrome();
  styleWindow(document.body);
  if (detached && !detached.closed) styleWindow(detached.document.body);
  $('compact').setAttribute('aria-pressed', String(prefs.compact));
  $('appearance').innerHTML =
    iconButton(prefs.dark ? '浅色模式' : '深色模式', 'theme', prefs.dark ? 'Sun' : 'Moon') +
    iconButton('外观设置', 'settings', 'Settings2');
}
function updateAppearance(dark, compact, size, wrap = prefs.wrap) {
  const resize = wrap !== prefs.wrap || compact !== prefs.compact || size !== prefs.size;
  const anchors = resize ? panelViews.map((pane) => pane.readingAnchor()) : [];
  Object.assign(prefs, { dark, compact, size, wrap });
  applyAppearance();
  if (resize) panelViews.forEach((pane, i) => pane.restoreAnchor(anchors[i]));
  persist('prefs', prefs);
}
function render() {
  applyAppearance();
  renderTabs();
  renderRules();
  renderShelf();
  renderPanes();
  refreshSelectionContext();
  renderStatus();
}

const MAX_SCROLL_HEIGHT = 8_000_000;
const PAGE_STEP = 24;
function rowHeight() {
  return prefs.compact ? Math.max(20, Number(prefs.size) + 8) : 32;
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
function paintField(text, field, ranges, paints) {
  const hits = ranges?.[field] || [];
  if (!hits.length) return escapeHTML(text);
  let out = '',
    at = 0;
  for (const [start, end, colorIndex] of hits) {
    if (start < at || end <= start || end > text.length) continue;
    const c = paints[colorIndex];
    if (!c) continue;
    out += escapeHTML(text.slice(at, start));
    const value = escapeHTML(text.slice(start, end)),
      color = colorValues[c.color];
    out +=
      c.style === 'match'
        ? `<span class="match">${value}</span>`
        : c.style === 'under'
          ? `<span class="under" style="text-decoration-color:${color}">${value}</span>`
          : `<mark style="background:${color}">${value}</mark>`;
    at = end;
  }
  return out + escapeHTML(text.slice(at));
}
// Keep regular expressions off the UI thread. Only the newest visible page
// needs decoration, even when a previous job is still running.
class PagePainter {
  submit(records, rules, apply) {
    this.next?.apply(null);
    this.next = { records, rules, apply };
    if (!this.busy) this.run();
  }
  run() {
    const { records, rules, apply } = this.next;
    this.next = null;
    this.busy = true;
    this.worker ??= new Worker('/paint.js');
    const finish = (ranges) => {
      clearTimeout(this.timer);
      this.busy = false;
      this.worker.onmessage = this.worker.onerror = null;
      if (!ranges) {
        this.worker.terminate();
        this.worker = null;
      }
      if (this.next) {
        apply(null);
        this.run();
      } else apply(ranges);
    };
    this.timer = setTimeout(() => finish(null), 500);
    this.worker.onmessage = (e) => finish(e.data);
    this.worker.onerror = () => finish(null);
    this.worker.postMessage({ records, rules });
  }
  destroy() {
    clearTimeout(this.timer);
    this.worker?.terminate();
  }
}
class LogPane {
  constructor(doc, kind) {
    this.doc = doc;
    this.kind = kind;
    this.start = -1;
    this.dead = false;
    this.raf = 0;
    this.cache = new Map();
    this.painter = new PagePainter();
    this.count = kind === 'full' ? doc.total : doc.onlyBooks ? doc.bookmarks.size : doc.matched;
    this.root = document.createElement('section');
    this.root.className = 'pane';
    const title = kind === 'full' ? '全文上下文' : '筛选结果';
    const tools =
      kind === 'full'
        ? iconButton('跳转到原行 · ' + keyFor('G'), 'jump', 'CornerDownRight')
        : `<button class="subtle" aria-pressed="${doc.onlyBooks}" data-do="onlyBooks" title="仅显示书签">${icon('BookmarkCheck')}<span>仅书签</span></button>
         <button class="subtle locate" data-do="locate" title="在全文定位" ${doc.selection.filtered ? '' : 'disabled'}>${icon('Crosshair')}<span>在全文定位</span></button>`;
    this.root.setAttribute('aria-label', title);
    this.root.innerHTML = `<div class="paneHead">${icon(kind === 'full' ? 'AlignLeft' : 'ListFilter')}<strong>${kind === 'full' ? '全文' : title}</strong><span class="count">${this.count.toLocaleString()}</span><small></small>${tools}</div><div class="scroll" data-scroll="${kind}" tabindex="0"><table class="logtable"><colgroup></colgroup><thead></thead><tbody></tbody></table></div>`;
    this.scroller = this.root.querySelector('.scroll');
    if (mode === 'both' && (!detached || detached.closed))
      this.root.querySelector('.paneHead').title = '拖到另一个窗格上互换位置';
    this.scroller.addEventListener('focus', () => {
      if (this.dead || this.doc !== current || this.kind === lastPane) return;
      lastPane = this.kind;
      renderStatus();
      refreshSelectionContext();
    });
    this.body = this.root.querySelector('tbody');
    this.table = this.root.querySelector('table');
    this.gutter = Math.max(doc.files.every((f) => f.id) ? 55 : 76, String(doc.total).length * 7 + 29);
    this.table.addEventListener('pointerdown', (e) => this.dragColumn(e));
    this.table.addEventListener('dblclick', (e) => {
      if (e.target.matches('.colGrip')) this.resizeColumn(Number(e.target.dataset.column), null, true);
    });
    this.table.addEventListener('keydown', (e) => {
      if (!e.target.matches('.colGrip') || !['ArrowLeft', 'ArrowRight', 'Home'].includes(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
      const delta = (e.key === 'ArrowRight' ? 1 : -1) * (e.shiftKey ? 1 : 8);
      this.resizeColumn(
        Number(e.target.dataset.column),
        e.key === 'Home' ? null : e.target.parentElement.offsetWidth + delta,
        true,
      );
    });
    this.setColumns(rowColumns());
    this.scroller.addEventListener('wheel', (event) => {
      if (this.following && event.deltaY < 0 && this.scroller.scrollTop > 0) {
        this.doc.follow[this.kind] = false;
        renderStatus();
      }
    }, { passive: true });
    this.scroller.addEventListener('scroll', () => {
      // Dragging the native scrollbar or pressing Page Up bypasses wheel.
      const sc = this.scroller;
      if (
        this.following &&
        sc.scrollTop < this.pinnedTop - 1 &&
        sc.scrollTop + sc.clientHeight < sc.scrollHeight - 1
      ) {
        this.doc.follow[this.kind] = false;
        renderStatus();
      }
      if (!this.raf)
        this.raf = requestAnimationFrame(() => {
          this.raf = 0;
          this.doc.scroll[kind] = this.firstVisible();
          this.requestPage();
        });
    });
    this.scroller.addEventListener('pointerdown', (e) => beginSelection(this, e));
    this.resize = new ResizeObserver(() => {
      if (this.dead) return;
      this.updateGrips();
      if (prefs.wrap && this.records?.length && this.measuredWidth !== this.scroller.clientWidth)
        this.positionSpacers();
      if (this.following) this.pinTail();
      this.requestPage();
    });
  }
  setColumns(fields) {
    this.columns = [['id', '原行'], ...fields];
    const widths = {
      id: this.gutter + 'px',
      time: 'calc(12ch + 20px)',
      lv: '42px',
      tag: 'clamp(72px, 16cqw, 180px)',
      pid: '65px',
    };
    // All preceding columns have stable boundaries. The last column takes the
    // remaining space and can extend the horizontal scroll range independently.
    this.sizes = this.columns.slice(0, -1).map(([field, label]) => ({
      key: this.kind + ':' + field + (field.startsWith('field') ? ':' + label : ''),
      fallback: widths[field] || '104px',
      min: field === 'id' ? 46 : 36,
    }));
    this.table.querySelector('colgroup').innerHTML = this.columns
      .map(([field]) => `<col class="col-${field}">`)
      .join('');
    this.table.querySelector('thead').innerHTML =
      '<tr>' +
      this.columns
        .map(([field, text], i) => {
          const grip = this.sizes[i]
            ? `<span class="colGrip" data-column="${i}" tabindex="0" role="separator" aria-orientation="vertical" aria-label="${escapeHTML(text)}列宽" aria-valuemin="${this.sizes[i].min}" aria-valuemax="1600" title="拖动调整列宽，双击恢复默认"></span>`
            : '';
          return `<th class="head-${field}"><span class="colLabel">${escapeHTML(text)}</span>${grip}</th>`;
        })
        .join('') +
      '</tr>';
    this.applyWidths();
  }
  applyWidths() {
    const cols = this.table.querySelectorAll('col');
    const widths = this.sizes.map(({ key, min, fallback }, i) => {
      const value = prefs.widths?.[key];
      const width = Number.isFinite(value) ? Math.max(min, Math.min(1600, value)) + 'px' : fallback;
      cols[i].style.width = width;
      return width;
    });
    this.table.style.setProperty('--metadata', 'calc(' + widths.join(' + ') + ')');
  }
  updateGrips() {
    for (const el of this.table.querySelectorAll('.colGrip'))
      el.setAttribute('aria-valuenow', el.parentElement.offsetWidth);
  }
  resizeColumn(index, width, save) {
    if (this.dead) return;
    const { key, min } = this.sizes[index];
    const anchor = this.readingAnchor();
    prefs.widths ??= {};
    if (width == null) delete prefs.widths[key];
    else prefs.widths[key] = Math.max(min, Math.min(1600, Math.round(width)));
    this.applyWidths();
    if (prefs.wrap && this.records?.length) {
      this.measuredWidth = null;
      this.positionSpacers(this.scroller.scrollTop, anchor);
    }
    if (this.following) this.pinTail();
    this.updateGrips();
    if (save) persist('prefs', prefs);
  }
  dragColumn(event) {
    const grip = event.target;
    if (!grip.matches('.colGrip') || event.button !== 0 || !event.isPrimary) return;
    event.preventDefault();
    const index = Number(grip.dataset.column);
    const initial = grip.parentElement.offsetWidth;
    let frame = 0,
      delta = 0,
      moved = false;
    const move = (e) => {
      if (e.pointerId !== event.pointerId) return;
      delta = e.clientX - event.clientX;
      moved ||= Math.abs(delta) >= 2;
      if (!moved || frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        this.resizeColumn(index, initial + delta);
      });
    };
    const finish = (e) => {
      if (e.pointerId !== event.pointerId) return;
      cancelAnimationFrame(frame);
      grip.removeEventListener('pointermove', move);
      grip.removeEventListener('lostpointercapture', finish);
      grip.classList.remove('dragging');
      if (moved) this.resizeColumn(index, initial + delta, true);
    };
    grip.setPointerCapture(event.pointerId);
    grip.classList.add('dragging');
    grip.addEventListener('pointermove', move);
    grip.addEventListener('lostpointercapture', finish);
  }
  measureMessage() {
    if (prefs.wrap) return;
    let width = 86;
    for (const text of this.body.querySelectorAll('.lineText'))
      width = Math.max(width, text.offsetWidth + 14);
    // Keep a stable range when following alternating long and short messages.
    if (this.following) width = Math.max(width, this.messageWidth || 0);
    if (width === this.messageWidth) return;
    this.messageWidth = width;
    this.table.style.setProperty('--message-width', width + 'px');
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
  get following() {
    return this.doc.follow[this.kind];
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
    if (this.layout) return Math.min(this.layout.mean, MAX_SCROLL_HEIGHT / Math.max(1, this.count));
    if (this.count * rowHeight() <= MAX_SCROLL_HEIGHT) return rowHeight();
    const logicalSpan = this.count - this.viewportHeight / rowHeight();
    return logicalSpan > 0 ? (this.physicalHeight - this.viewportHeight) / logicalSpan : rowHeight();
  }
  // Only the mounted page needs exact heights. Estimate the rest from the
  // measured rows so a page of long messages cannot dominate the scrollbar.
  pixelAt(pos) {
    const page = this.layout;
    const pitch = this.pitch;
    if (!page || pos < page.start) return pos * pitch;
    const i = pos - page.start;
    const n = page.y.length - 1;
    const base = page.start * pitch;
    if (i >= n) return base + page.y[n] + (i - n) * pitch;
    const k = Math.floor(i);
    return base + page.y[k] + (i - k) * (page.y[k + 1] - page.y[k]);
  }
  positionAt(pixel) {
    const page = this.layout;
    const pitch = this.pitch;
    if (!page || pixel < page.start * pitch) return pixel / pitch;
    const y = pixel - page.start * pitch;
    let hi = page.y.length - 1,
      lo = 0;
    if (y >= page.y[hi]) return page.start + hi + (y - page.y[hi]) / pitch;
    while (hi - lo > 1) {
      const mid = (hi + lo) >>> 1;
      if (page.y[mid] <= y) lo = mid;
      else hi = mid;
    }
    return page.start + lo + (y - page.y[lo]) / (page.y[hi] - page.y[lo]);
  }
  measurePage() {
    const y = [0];
    for (const row of this.body.querySelectorAll('tr[data-pos]'))
      y.push(y.at(-1) + row.getBoundingClientRect().height);
    const mean = y.at(-1) / this.records.length;
    this.layout = { start: this.renderedStart, y, mean: Math.max(rowHeight(), mean) };
    this.measuredWidth = this.scroller.clientWidth;
  }
  readingAnchor() {
    const { scrollTop, clientHeight, scrollHeight } = this.scroller;
    const first = this.positionAt(scrollTop);
    const selected = this.doc.selection[this.kind]?.pos;
    const visible = selected >= Math.floor(first) && this.pixelAt(selected) < scrollTop + this.viewportHeight;
    const atEnd = scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;
    return { first, selected: visible ? selected : null, atEnd };
  }
  restoreAnchor(anchor) {
    this.messageWidth = 0;
    if (this.records?.length) this.measureMessage();
    this.layout = null;
    this.aim = null;
    if (this.records?.length) {
      if (prefs.wrap) this.positionSpacers(this.scroller.scrollTop, anchor);
      else this.positionSpacers(this.anchorTop(anchor));
    } else if (this.loading) this.body.innerHTML = this.spacer(this.physicalHeight);
    this.scroller.scrollTop = this.anchorTop(anchor);
    if (this.following) this.pinTail();
    this.doc.scroll[this.kind] = this.firstVisible();
    this.requestPage();
  }
  anchorTop({ first, selected, atEnd }) {
    const h = this.viewportHeight;
    const end = Math.max(0, (this.layout ? this.pixelAt(this.count) : this.physicalHeight) - h);
    if (this.following || (atEnd && selected == null)) return end;
    let top = this.pixelAt(first);
    if (selected != null) {
      const bottom = this.layout
        ? this.pixelAt(selected + 1)
        : this.pixelAt(selected + 1 - Math.floor(h / rowHeight()));
      const min = this.layout ? Math.min(this.pixelAt(selected), bottom - h) : bottom;
      top = Math.max(top, min);
    }
    return Math.min(end, Math.round(top));
  }
  positionSpacers(scrollTop = this.scroller.scrollTop, anchor) {
    if (prefs.wrap) {
      const remaining = Math.max(0, this.count - this.renderedStart - this.records.length);
      const redraw = this.displaySkip !== 0;
      if (redraw || !this.layout || this.measuredWidth !== this.scroller.clientWidth) {
        anchor ??= this.readingAnchor();
        if (redraw) {
          this.displaySkip = 0;
          this.drawRows(this.renderedStart * this.pitch, remaining * this.pitch);
        }
        this.measurePage();
        this.setSpacers(this.renderedStart * this.pitch, remaining * this.pitch);
        if (
          this.aim != null &&
          this.aim >= this.renderedStart &&
          this.aim < this.renderedStart + this.records.length
        ) {
          this.scroller.scrollTop = Math.max(0, this.pixelAt(this.aim) - this.viewportHeight / 3);
          this.aim = null;
        } else this.scroller.scrollTop = this.anchorTop(anchor);
      } else this.setSpacers(this.renderedStart * this.pitch, remaining * this.pitch);
      return;
    }
    if (this.following && this.renderedStart + this.records.length === this.count) {
      // The mounted rows are full-height even when the rest of the file is
      // compressed into MAX_SCROLL_HEIGHT. Keep all spare space above them.
      const top = Math.max(0, this.physicalHeight - this.records.length * rowHeight());
      if (this.displaySkip !== 0) {
        this.displaySkip = 0;
        this.drawRows(top, 0);
      } else this.setSpacers(top, 0);
      return;
    }
    const first = Math.min(
        Math.max(0, this.count - this.viewportHeight / rowHeight()),
        scrollTop / this.pitch,
      ),
      n = this.records.length;
    const topPixels = scrollTop - (first - this.renderedStart) * rowHeight();
    const skip = Math.max(0, Math.min(n, Math.ceil(-topPixels / rowHeight())));
    const top = Math.max(0, topPixels + skip * rowHeight());
    const bottom = Math.max(0, this.physicalHeight - top - (n - skip) * rowHeight());
    if (this.displaySkip !== skip) {
      this.displaySkip = skip;
      this.drawRows(top, bottom);
      return;
    }
    this.setSpacers(top, bottom);
  }
  setSpacers(top, bottom) {
    this.body.firstElementChild.firstElementChild.style.height = top + 'px';
    this.body.lastElementChild.firstElementChild.style.height = bottom + 'px';
  }
  firstVisible() {
    return Math.max(0, Math.min(this.count - 1, Math.floor(this.positionAt(this.scroller.scrollTop))));
  }
  spacer(height) {
    return `<tr aria-hidden="true" class="virtualSpace"><td colspan="${this.columns.length}" style="height:${height}px"></td></tr>`;
  }
  mount(initialPages) {
    this.body.innerHTML = this.spacer(this.physicalHeight);
    this.scroller.scrollTop = this.following
      ? this.physicalHeight
      : this.pixelAt(this.doc.scroll[this.kind]);
    this.resize.observe(this.scroller);
    this.requestPage(false, initialPages);
  }
  destroy() {
    this.dead = true;
    this.painter.destroy();
    cancelAnimationFrame(this.raf);
    this.resize.disconnect();
  }
  pinTail() {
    if (!this.records?.length || this.renderedStart + this.records.length !== this.count) return;
    this.scroller.scrollTop = this.scroller.scrollHeight;
    this.pinnedTop = this.scroller.scrollTop;
    this.doc.scroll[this.kind] = this.firstVisible();
  }
  async requestPage(force = false, initialPages) {
    if (this.dead) return;
    const tail = this.following;
    const visible = Math.ceil(this.scroller.clientHeight / rowHeight());
    // Near the end a compressed spacer can fit more records than the viewport.
    // Include the final page when the scrollbar reaches the bottom.
    let first = this.firstVisible();
    if (prefs.wrap) {
      const { scrollTop, scrollHeight, clientHeight } = this.scroller;
      if (this.aim != null) first = this.aim;
      else if (scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1)
        first = Math.max(0, this.count - visible);
    }
    let start = Math.floor(Math.max(0, first - 12) / PAGE_STEP) * PAGE_STEP;
    const wanted = Math.min(300, visible + PAGE_STEP + 20);
    // A shorter viewport, toolbar toggle or split drag can reuse the page.
    const covered = first + visible + 4 <= start + this.wanted || start + this.wanted >= this.count;
    if (tail) {
      if (!force && this.tailPage && this.wanted >= wanted) return;
      start = Math.max(0, this.count - wanted);
    } else if (!force && start === this.start && covered) {
      if (
        this.records?.length &&
        this.renderedStart === start &&
        !prefs.wrap &&
        this.physicalHeight < this.count * rowHeight()
      )
        this.positionSpacers();
      return;
    }
    if (this.loading) {
      this.pending = true;
      this.forceNext ||= force;
      return;
    }
    this.loading = true;
    this.tailPage = tail;
    this.start = start;
    this.wanted = wanted;
    try {
      const doc = this.doc,
        scope = this.kind === 'full' ? 'full' : filteredScope(doc),
        items = [];
      let next = start,
        total = this.count,
        matched,
        names;
      do {
        const limit = wanted - items.length;
        const key = next + ':' + limit;
        let request = initialPages?.get(key);
        if (!request) {
          request = api('page', {
            session: doc.session,
            scope: initialPages ? 'full' : scope,
            start: next,
            tail: tail && !items.length,
            limit,
          });
          initialPages?.set(key, request);
        }
        const page = await request;
        if (this.dead) return;
        names = page.columnNames;
        // If the byte limit splits a page, finish the original snapshot's
        // range with ordinary offsets instead of chasing a moving end.
        if (!tail || !items.length) {
          total = page.total;
          matched = page.matched ?? (scope === 'filtered' ? total : doc.matched);
        }
        if (tail && !items.length) start = next = page.start;
        items.push(...page.rows);
        if (!page.rows.length || page.next <= next) break;
        next = page.next;
      } while (items.length < wanted && next < total);
      // Keep the previous frame intact while reading and highlighting. A
      // slower read must still be presented when another poll is queued.
      const paints = this.paintRules();
      const ranges =
        tail && items.length && paints.length
          ? await new Promise((resolve) => this.painter.submit(items, paints, resolve))
          : null;
      if (this.dead) return;
      if (tail !== this.following || (!tail && this.forceNext)) {
        this.start = -1;
        this.tailPage = false;
        this.pending = true;
        return;
      }
      this.syncFormatColumns(names);
      this.start = start;
      if (this.kind === 'full' && !doc.files.every((f) => f.id)) {
        updateTotal(doc, total);
        if (!tail) total = doc.total;
      }
      // A tail read can show matches before the poll that reports them.
      // Scrolling through older pages must not mark new matches as seen.
      if (tail && this.kind === 'filtered' && !doc.onlyBooks && !doc.filterPendingDisplay)
        doc.filteredTail = Math.max(doc.filteredTail, matched);
      if (this.kind === 'filtered' && !doc.onlyBooks && doc.bookmarks.size) {
        const extra = total - matched;
        this.extraBookmarks = Math.max(0, Math.min(doc.bookmarks.size, extra));
        this.root.querySelector('.paneHead small').textContent =
          extra > 0 ? `${matched.toLocaleString()} 条匹配 · ${extra} 条书签` : '';
      }
      if (this.count !== total) {
        this.count = total;
        this.root.querySelector('.count').textContent = total.toLocaleString();
      }
      if (!tail && this.pending) {
        const now = this.firstVisible();
        if (!prefs.wrap && (now < start || now >= start + wanted)) {
          this.start = -1;
          return;
        }
      }
      this.cache = new Map(items.map((row) => [Number(row.id), row]));
      this.records = items;
      if (!items.length) this.lastDraw = null;
      this.paints = paints;
      this.ranges = ranges || {};
      this.renderedStart = start;
      this.displaySkip = -1;
      if (items.length) {
        this.positionSpacers();
        if (tail) this.pinTail();
        else this.decorate(paints);
      } else
        this.body.innerHTML = `<tr><td colspan="${this.columns.length}" class="empty">${!doc.total ? (doc.files.every((f) => f.id) ? '文件为空' : '等待日志…') : doc.onlyBooks ? '还没有书签' : '没有匹配行'}</td></tr>`;
    } catch (err) {
      if (this.dead) return;
      this.start = -1;
      this.tailPage = false;
      if (tail && this.records?.length) {
        notify(err.message);
        return;
      }
      this.records = null;
      this.cache.clear();
      this.body.innerHTML = `<tr><td colspan="${this.columns.length}" class="empty">${escapeHTML(err.message)} ${button('重试', 'reloadPane:' + this.kind)}</td></tr>`;
    } finally {
      this.loading = false;
      if (this.pending && !this.dead) {
        const force = this.forceNext;
        this.pending = this.forceNext = false;
        this.requestPage(force);
      }
    }
  }
  paintRules() {
    const paints = colors.filter((c) => c.on && c.pattern);
    for (const rule of this.doc.applied) {
      if (rule.on && !rule.exclude && rule.pattern) paints.push({ ...rule, style: 'match' });
    }
    return paints;
  }
  decorate(paints = this.paintRules()) {
    const records = this.records;
    if (!records?.length) return;
    const show = (ranges) => {
      if (!ranges || this.dead || this.records !== records || this.paints !== paints) return;
      this.ranges = ranges;
      this.displaySkip = -1;
      this.positionSpacers();
    };
    this.paints = paints;
    if (paints.length) this.painter.submit(records, paints, show);
    else if (Object.keys(this.ranges).length) show({});
  }
  drawRows(top, bottom) {
    const items = this.records.slice(this.displaySkip),
      ranges = this.ranges;
    const selected = this.doc.selections[this.kind];
    const html = items.map((r, j) => {
      const pos = this.renderedStart + this.displaySkip + j,
        decorated = ranges[r.id],
        rowColor = decorated?.$row;
      return (
        `<tr tabindex="-1" data-pane="${this.kind}"${r.truncated ? ' data-preview="true"' : ''} data-idx="${r.id}" data-pos="${pos}" class="${selected.has(pos) ? 'sel' : ''}" aria-selected="${selected.has(pos)}"${rowColor !== undefined ? ` style="background:color-mix(in srgb,${colorValues[this.paints[rowColor]?.color] || 'transparent'} 30%,var(--bg))"` : ''}>` +
        this.columns
          .map(([field]) => {
            if (field === 'id') return `<td class="nm${r.bookmarked ? ' bookmarked' : ''}">${r.id}</td>`;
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
            const content = badge + paintField(text, paintKey, decorated, this.paints);
            if (field === this.columns.at(-1)[0])
              return `<td class="msg"><span class="lineText">${content}</span></td>`;
            const css = field === 'time' ? 'tm' : field === 'tag' ? 'tagcol' : 'msg';
            return `<td class="${css}" title="${escapeHTML(text)}">${content}</td>`;
          })
          .join('') +
        '</tr>'
      );
    });
    // Most capture ticks only shift a few rows. Retain identical nodes,
    // including their highlights, instead of replacing the whole table.
    const start = this.renderedStart + this.displaySkip;
    const previous = this.lastDraw;
    const shift = previous ? start - previous.start : -1;
    const overlap = previous ? previous.html.length - shift : 0;
    if (
      this.following &&
      shift >= 0 &&
      overlap > 0 &&
      overlap <= html.length &&
      html.slice(0, overlap).every((value, i) => value === previous.html[i + shift])
    ) {
      for (let i = 0; i < shift; i++) this.body.children[1].remove();
      if (overlap < html.length)
        this.body.lastElementChild.insertAdjacentHTML('beforebegin', html.slice(overlap).join(''));
      this.setSpacers(top, bottom);
    } else {
      this.body.innerHTML = this.spacer(top) + html.join('') + this.spacer(bottom);
    }
    this.lastDraw = this.following ? { start, html } : null;
    this.measureMessage();
  }
}
function refreshResults(doc) {
  const index = panelViews.findIndex((p) => p.kind === 'filtered');
  if (index < 0) return;
  const old = panelViews[index];
  const next = new LogPane(doc, 'filtered');
  old.destroy();
  old.root.replaceWith(next.root);
  panelViews[index] = next;
  next.mount();
  refreshSelectionContext();
}
function renderPanes() {
  const horizontal = sideBySide[windowSize()];
  for (const p of panelViews) p.destroy();
  panelViews = [];
  const root = $('panels');
  root.replaceChildren();
  root.className = 'panels' + (horizontal ? ' horizontal' : '');
  root.style.setProperty('--pane-share', splitPercent + '%');
  root.hidden = !current;
  $('welcome').hidden = !!current;
  if (!current) {
    if (detached && !detached.closed) detached.close();
    $('inspect').hidden = true;
    renderRecent();
    return;
  }
  if (detached && !detached.closed) {
    const popupRoot = detached.document.getElementById('fullRoot');
    popupRoot.replaceChildren();
    detached.document.title = current.name + ' · 全文上下文';
    styleWindow(detached.document.body);
    const filtered = new LogPane(current, 'filtered'),
      full = new LogPane(current, 'full');
    panelViews.push(filtered, full);
    root.append(filtered.root);
    popupRoot.append(full.root);
    filtered.mount();
    full.mount();
    return;
  }
  const scopes = mode === 'both' ? (prefs.swapped ? ['full', 'filtered'] : ['filtered', 'full']) : [mode];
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
  // Only share reads during the same mount of identical, static panes.
  // Later scrolls and edits always use the current scope.
  const identical =
    panelViews.length === 2 &&
    current.files.every((f) => f.id) &&
    !current.onlyBooks &&
    !current.appliedLevel &&
    !current.applied.length &&
    !current.dirty &&
    current.total === current.matched;
  const initialPages = identical ? new Map() : null;
  for (const p of panelViews) p.mount(initialPages);
}
// Positions in the filtered pane are not source IDs. Keep intervals so that
// even a very large Shift selection needs no additional reads until copied.
class RowSelection {
  constructor() {
    this.clear();
  }
  clear() {
    this.anchor = null;
    this.ranges = [];
  }
  get size() {
    return this.ranges.reduce((n, [a, b]) => n + b - a + 1, 0);
  }
  has(pos) {
    return this.ranges.some(([a, b]) => pos >= a && pos <= b);
  }
  extend(anchor, pos, base = []) {
    this.anchor = anchor;
    const ranges = [...base, [Math.min(anchor, pos), Math.max(anchor, pos)]];
    this.ranges = [];
    for (const [a, b] of ranges.sort((left, right) => left[0] - right[0])) {
      const last = this.ranges.at(-1);
      if (last && last[1] + 1 >= a) last[1] = Math.max(last[1], b);
      else this.ranges.push([a, b]);
    }
  }
  remove(pos) {
    this.ranges = this.ranges.flatMap(([a, b]) =>
      pos < a || pos > b
        ? [[a, b]]
        : [
            [a, pos - 1],
            [pos + 1, b],
          ].filter(([lo, hi]) => lo <= hi),
    );
    this.anchor = this.ranges.at(-1)?.[1] ?? null;
  }
}
async function* selectedPages(doc, kind) {
  const selection = doc.selections[kind];
  if (!selection.size) throw Error('请先选择一行日志');
  const ranges = selection.ranges;
  const pane = panelViews.find((p) => p.kind === kind && p.doc === doc);
  const scope = kind === 'full' ? 'full' : filteredScope(doc);
  for (const [first, last] of ranges) {
    let start = first;
    while (start <= last) {
      const limit = Math.min(last - start + 1, 300);
      const index = start - pane?.renderedStart;
      const rows =
        index >= 0 && index < pane.records?.length
          ? pane.records.slice(index, index + limit)
          : (await api('page', { session: doc.session, scope, start, limit })).rows;
      if (!rows.length || doc.closed || selection.ranges !== ranges) throw Error('选区已变化，请重新选择');
      yield rows;
      start += rows.length;
    }
  }
}
async function selectedText(doc, kind) {
  const lines = [];
  for await (const rows of selectedPages(doc, kind)) {
    for (const row of rows) lines.push(row.truncated ? await copyRaw(doc, row) : row.raw);
  }
  return lines.join('\n');
}
function showSelection(p, row, pos, dragging = false) {
  lastPane = p.kind;
  p.doc.selection[p.kind] = row ? { ...row, pos } : null;
  p.doc.follow[p.kind] = false;
  syncSelection(p);
  renderStatus();
  if (!dragging) refreshSelectionContext();
}
function beginSelection(p, event) {
  const tr = event.target.closest('tr[data-pos]');
  if (!tr || event.button !== 0 || !event.isPrimary) return;
  event.preventDefault();
  const scroller = p.scroller;
  const owner = scroller.ownerDocument;
  owner.getSelection()?.removeAllRanges();
  const selection = p.doc.selections[p.kind];
  const start = Number(tr.dataset.pos);
  const anchor = event.shiftKey ? (selection.anchor ?? start) : start;
  const additive = event.ctrlKey || event.metaKey;
  const base = additive ? selection.ranges : [];
  let end = start;
  let dragging = false;
  function extend(pos) {
    const row = p.records[pos - p.renderedStart];
    if (!row) return;
    end = pos;
    selection.extend(anchor, pos, base);
    showSelection(p, row, pos, dragging);
  }
  if (additive && !event.shiftKey && selection.has(start)) {
    selection.remove(start);
    const pos = selection.anchor;
    const row = pos === null ? null : p.records[pos - p.renderedStart];
    showSelection(p, row, pos);
    if (pos !== null && !row) {
      const snapshot = selection.ranges;
      const scope = p.kind === 'full' ? 'full' : filteredScope(p.doc);
      api('page', { session: p.doc.session, scope, start: pos, limit: 1 })
        .then(({ rows }) => {
          if (!p.dead && selection.ranges === snapshot && lastPane === p.kind) showSelection(p, rows[0], pos);
        })
        .catch((err) => notify(err.message));
    }
  } else extend(start);
  scroller.focus({ preventScroll: true });

  let frame = 0;
  function track(e) {
    cancelAnimationFrame(frame);
    if (p.dead || e.pointerId !== event.pointerId) return;
    const box = scroller.getBoundingClientRect();
    const top = box.top + scroller.clientHeight - p.viewportHeight;
    const bottom = box.top + scroller.clientHeight;
    const contentEnd = Math.min(bottom, p.body.getBoundingClientRect().bottom);
    const y = Math.min(contentEnd - 1, Math.max(top + 1, e.clientY));
    const target = owner.elementFromPoint(box.left + 12, y)?.closest('tr[data-pos]');
    if (target && p.body.contains(target) && Number(target.dataset.pos) !== end) {
      if (!dragging && e.buttons === 1) scroller.setPointerCapture(e.pointerId);
      dragging = true;
      extend(Number(target.dataset.pos));
    }
    const delta = e.clientY < top ? e.clientY - top : e.clientY > bottom ? e.clientY - bottom : 0;
    if (delta) {
      const before = scroller.scrollTop;
      scroller.scrollTop += Math.sign(delta) * Math.min(32, 3 + Math.abs(delta) / 3);
      if (scroller.scrollTop !== before) frame = requestAnimationFrame(() => track(e));
    }
  }
  function finish() {
    cancelAnimationFrame(frame);
    owner.removeEventListener('pointermove', track);
    owner.removeEventListener('pointerup', finish);
    owner.removeEventListener('pointercancel', finish);
    owner.defaultView.removeEventListener('blur', finish);
    if (dragging && !p.dead) refreshSelectionContext();
  }
  owner.addEventListener('pointermove', track);
  owner.addEventListener('pointerup', finish);
  owner.addEventListener('pointercancel', finish);
  owner.defaultView.addEventListener('blur', finish);
}
function syncSelection(p) {
  p.lastDraw = null;
  const map = p.doc.selections[p.kind];
  for (const node of p.body.querySelectorAll('[data-idx]')) {
    const on = map.has(Number(node.dataset.pos));
    if (node.classList.contains('sel') === on) continue;
    node.classList.toggle('sel', on);
    node.setAttribute('aria-selected', String(on));
  }
}
async function locate(doc, scope, offset, extend = false) {
  if (!doc || !Number.isSafeInteger(offset) || offset < 0) throw Error('原行号无效');
  const selection = doc.selections[scope];
  const snapshot = selection.ranges;
  const visibleScope = scope === 'full' ? 'full' : filteredScope(doc);
  const view = panelViews.find((p) => p.kind === scope && p.doc === doc);
  const cached = view?.records?.[offset - view.renderedStart];
  const row =
    cached ||
    (await api('page', { session: doc.session, scope: visibleScope, start: offset, limit: 1 })).rows[0];
  if (current !== doc || selection.ranges !== snapshot) return;
  if (!row) throw Error('原行已超出当前范围');
  doc.follow[scope] = false;
  doc.selection[scope] = { ...row, pos: offset };
  selection.extend(extend ? (selection.anchor ?? offset) : offset, offset);
  lastPane = scope;
  if (mode !== 'both' && mode !== scope) {
    mode = 'both';
    renderTabs();
    renderPanes();
  }
  const pane = panelViews.find((p) => p.kind === scope);
  if (pane) {
    const first = pane.firstVisible();
    const visible = Math.floor(pane.viewportHeight / rowHeight());
    if (prefs.wrap) {
      const top = pane.pixelAt(offset);
      if (
        !cached ||
        top < pane.scroller.scrollTop ||
        pane.pixelAt(offset + 1) > pane.scroller.scrollTop + pane.viewportHeight
      ) {
        if (!cached) pane.aim = offset;
        pane.scroller.scrollTop = Math.max(0, top - (cached ? pane.viewportHeight / 3 : 0));
        pane.requestPage();
      }
    } else if (offset < first + 1 || offset >= first + visible - 1) {
      pane.scroller.scrollTop = Math.max(0, offset - Math.floor(visible / 3)) * pane.pitch;
      pane.requestPage();
    }
    syncSelection(pane);
  }
  pane?.scroller.focus({ preventScroll: true });
  refreshSelectionContext();
  renderStatus();
}
narrowWindow.addEventListener('change', () => {
  if (!current) return;
  const horizontal = sideBySide[windowSize()];
  $('panels').classList.toggle('horizontal', horizontal);
  $('panels').querySelector('.splitHandle')?.setAttribute('aria-orientation', horizontal ? 'vertical' : 'horizontal');
  renderTabs();
  renderStatus();
});
function swapPanes() {
  prefs.swapped = !prefs.swapped;
  persist('prefs', prefs);
  if (mode !== 'both') return setMode('both');

  // Leave the focused pane attached so keyboard navigation and selection stay put.
  const root = $('panels');
  const [first, bar, second] = root.children;
  const keepFirst = first.contains(document.activeElement);
  // Reparenting resets scroll offsets in some WebViews.
  const moved = panelViews[keepFirst ? 1 : 0].scroller;
  const { scrollLeft, scrollTop } = moved;
  if (keepFirst) root.prepend(second, bar);
  else root.append(bar, first);
  moved.scrollTo(scrollLeft, scrollTop);
  panelViews.reverse();
}
function dragPane(event) {
  const root = $('panels');
  const source = event.target.closest('.pane');
  const target = source === root.firstElementChild ? root.lastElementChild : root.firstElementChild;
  if (target === source || event.button !== 0 || !event.isPrimary || event.target.closest('button')) return;
  event.preventDefault();
  const id = event.pointerId;
  root.setPointerCapture(id);
  const controller = new AbortController();
  const options = { signal: controller.signal };
  const overTarget = (e) => source.isConnected && target.contains(document.elementFromPoint(e.clientX, e.clientY));
  const cancel = () => {
    controller.abort();
    if (root.hasPointerCapture(id)) root.releasePointerCapture(id);
    root.classList.remove('draggingPane');
    target.classList.remove('swapTarget');
  };
  root.addEventListener('pointermove', (e) => {
    if (e.pointerId !== id) return;
    root.classList.add('draggingPane');
    target.classList.toggle('swapTarget', overTarget(e));
  }, options);
  root.addEventListener('pointerup', (e) => {
    if (e.pointerId !== id) return;
    const swap = overTarget(e);
    cancel();
    if (swap) swapPanes();
  }, options);
  const interrupt = (e) => {
    if (e.pointerId === id) cancel();
  };
  root.addEventListener('pointercancel', interrupt, options);
  root.addEventListener('lostpointercapture', interrupt, options);
  window.addEventListener('blur', cancel, options);
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') cancel();
  }, options);
}
function setSplit(value) {
  splitPercent = Math.min(80, Math.max(20, value));
  $('panels').style.setProperty('--pane-share', splitPercent + '%');
  $('panels')
    .querySelector('.splitHandle')
    ?.setAttribute('aria-valuenow', String(Math.round(splitPercent)));
}
$('panels').addEventListener('pointerdown', (e) => {
  if (e.target.closest('.paneHead')) return dragPane(e);
  const bar = e.target.closest('.splitHandle');
  if (!bar) return;
  e.preventDefault();
  bar.focus();
  bar.setPointerCapture(e.pointerId);
  const move = (ev) => {
    const r = $('panels').getBoundingClientRect();
    const sideBySide = getComputedStyle($('panels')).flexDirection === 'row';
    setSplit(100 * (sideBySide ? (ev.clientX - r.left) / r.width : (ev.clientY - r.top) / r.height));
  };
  bar.addEventListener('pointermove', move);
  bar.addEventListener('lostpointercapture', () => bar.removeEventListener('pointermove', move), {
    once: true,
  });
});

function showDialog(title, body, buttons = button('完成', 'close', '', 'primary'), onSubmit = null) {
  hideMenu();
  if (finding()) closeDialog();
  $('dlg').classList.remove('inlineFind');
  modalAction = onSubmit;
  $('dlgTitle').textContent = title;
  $('dlgBody').scrollTop = 0;
  $('dlgBody').innerHTML = body;
  $('dlgFoot').innerHTML = buttons;
  if (!$('dlg').open) $('dlg').showModal();
  syncChrome();
  $('dlgBody').querySelector('input[type=text]:not(details *), input[type=number]:not(details *)')?.select();
}
$('dlg').addEventListener('close', syncChrome);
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
function confirmDialog(title, body, label, submit) {
  showDialog(title, body, button('取消', 'close') + button(label, 'submit', '', 'primary'), submit);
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
  renderStatus();
}
function updateExportInfo(doc) {
  const info = $('expInfo');
  const filtered = $('expScope').value === 'filtered';
  const pending = filtered && doc.dirty && liveApply && !doc.error;
  const submit = $('dlgFoot').querySelector('[data-do=submit]');
  // Only lift the filter wait here. An active download also disables this button.
  if (pending || submit.hasAttribute('data-wait-filter')) {
    submit.toggleAttribute('data-wait-filter', pending);
    submit.disabled = pending;
  }
  info.className = filtered && doc.dirty && !pending ? 'error' : 'hint';
  if ($('expFmt').value === 'source') {
    info.textContent = '保留来源的原始编码、换行符和文件末尾。';
  } else if (pending) {
    info.textContent = '正在更新筛选结果，请稍候。';
  } else if (filtered && doc.dirty) {
    const reason = doc.error ? '筛选条件无效' : '新条件尚未应用';
    info.textContent = `${reason}。将导出上次生效的筛选结果（${doc.matched.toLocaleString()} 行）。`;
  } else {
    info.textContent = filtered
      ? `将导出 ${doc.matched.toLocaleString()} 条筛选结果，按原行顺序排列。`
      : '按原行顺序导出，每条一行。';
  }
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
    ['source', '原始文件'],
  ];
  let sources = [],
    loadSources;
  confirmDialog(
    '导出日志',
    `<div class="two">${field('导出范围', `<select id="expScope">${options(scopes, 'filtered')}</select>`)}${field('行内容', `<select id="expFmt">${options(choices, prefs.raw ? 'raw' : 'msg')}</select>`)}</div><label class="field" id="sourceChoice" hidden><span>原文件</span><select id="expSource"></select></label><div id="expInfo" role="status"></div>`,
    '导出',
    async () => {
      const format = $('expFmt').value,
        scope = format === 'source' ? 'full' : $('expScope').value;
      let sourceKey;
      let name = doc.files.length > 1
        ? doc.files[0].name.replace(/\.[^.]+$/, '') + ' 等 ' + doc.files.length + ' 个文件.log'
        : doc.name;
      if (format === 'source') {
        await loadSources;
        const source = sources.find((s, j) => String(j) === $('expSource').value);
        if (!source) throw Error('请选择需要导出的来源及代次');
        sourceKey = source.key;
        name = source.name;
      }
      const reply = await queueChange(doc, () =>
        api('export', { session: doc.session, scope, format, sourceKey, name }),
      );
      downloadFile(reply.download, reply.filename);
      closeDialog();
      notify(`导出完成 · ${reply.bytes.toLocaleString()} 字节`);
    },
  );
  const scope = $('expScope');
  scope.focus();
  let textScope = scope.value;
  updateExportInfo(doc);
  scope.addEventListener('change', () => updateExportInfo(doc));
  $('expFmt').addEventListener('change', () => {
    const source = $('expFmt').value === 'source';
    if (!scope.disabled) textScope = scope.value;
    scope.value = source ? 'full' : textScope;
    scope.disabled = source;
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
    updateExportInfo(doc);
  });
}
function openFind(doc) {
  const f = doc.find || { pattern: '', scope: lastPane, regex: false, caseOn: false };
  const dialog = $('dlg');
  if (dialog.open) closeDialog();
  dialog.classList.add('inlineFind');
  $('dlgTitle').textContent = '查找';
  $('dlgBody').innerHTML = `<select id="findScope" aria-label="查找范围">${options(
    [
      ['full', '全文'],
      ['filtered', '筛选结果'],
    ],
    f.scope,
  )}</select>
     <input class="expr" id="findQ" aria-label="查找内容" placeholder="查找" type="text" spellcheck="false" value="${escapeHTML(f.pattern)}">
     <label class="togline"><input type="checkbox" id="findCase" ${f.caseOn ? 'checked' : ''}>区分大小写</label>
     <label class="togline"><input type="checkbox" id="findRegex" ${f.regex ? 'checked' : ''}>正则</label>`;
  $('dlgFoot').innerHTML =
    iconButton('上一处 · Shift + Enter', 'prev', 'ArrowUp') +
    iconButton('下一处 · Enter', 'submit', 'ArrowDown');
  modalAction = () => runFind(doc, false);
  dialog.show();
  $('findQ').select();
}
function finding() {
  return $('dlg').open && $('dlg').classList.contains('inlineFind');
}
async function runFind(doc, backwards) {
  const bar = finding() && $('findQ');
  if (bar) {
    $('dlgError')?.remove();
    const values = {
      pattern: bar.value,
      scope: $('findScope').value,
      regex: $('findRegex').checked,
      caseOn: $('findCase').checked,
    };
    if (Object.keys(values).some((key) => doc.find?.[key] !== values[key])) {
      doc.find = { ...values, after: null };
    }
  }
  if (!doc.find) return openFind(doc);
  const f = doc.find;
  if (!f.pattern) throw Error('请输入查找内容');
  const scope = f.scope === 'full' ? 'full' : filteredScope(doc);
  const hit = await queueChange(doc, () => api('find', { session: doc.session, ...f, scope, backwards }));
  if (doc !== current || doc.find !== f || (bar && (!finding() || bar !== $('findQ')))) return;
  if (hit.id === null) {
    dialogError(f.after == null ? '没有匹配行' : '没有更多匹配');
    return;
  }
  f.after = hit.id;
  await locate(doc, f.scope, hit.offset);
  if (bar && finding()) bar.focus();
}
async function toggleBookmark(doc) {
  const kind = lastPane;
  const ids = [];
  // Static files retain every original row. A full-pane range therefore
  // needs no page reads, unlike a filtered pane or a rolling capture.
  if (kind === 'full' && doc.files.every((file) => file.id)) {
    for (const [first, last] of doc.selections.full.ranges)
      for (let id = first; id <= last; id++) ids.push(id);
  } else {
    for await (const page of selectedPages(doc, kind))
      for (const row of page) ids.push(row.id);
  }
  if (!ids.length) throw Error('请先选择一行日志');
  await queueChange(doc, async () => {
    const on = ids.some((id) => !doc.bookmarks.has(id));
    let completed = 0;
    let failure;
    try {
      await writeBookmarks(doc.session, ids, on, (batch) => {
        for (const id of batch) {
          if (on) doc.bookmarks.add(id);
          else doc.bookmarks.delete(id);
        }
        completed += batch.length;
      });
    } catch (err) {
      if (!completed) throw err;
      failure = err;
    }
    // Only acknowledged batches affect the view, even if a later batch fails.
    for (const row of Object.values(doc.selection)) {
      if (row) row.bookmarked = doc.bookmarks.has(row.id);
    }
    if (doc.onlyBooks || ((doc.appliedLevel || doc.applied.length) && (!on || kind === 'full')))
      resetFilteredSelection(doc, false);
    if (current === doc) {
      const focused = panelViews.find((p) => p.scroller.ownerDocument.activeElement === p.scroller);
      renderPanes();
      if (focused)
        panelViews.find((p) => p.kind === focused.kind)?.scroller.focus({ preventScroll: true });
      renderStatus();
      refreshSelectionContext();
    }
    await rememberView(doc);
    if (failure) throw Error('已处理 ' + completed.toLocaleString() + ' 行，剩余书签未更新。' + failure.message);
  });
}
async function detailDialog() {
  const doc = requireSource();
  const count = doc.selections[lastPane].size;
  if (count > 1) {
    const text = await selectedText(doc, lastPane);
    if (current !== doc) return;
    showDialog(
      '选中 ' + count + ' 行',
      '<div tabindex="0" class="summary details">' + escapeHTML(text) + '</div>',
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
    `<div class="hint">${escapeHTML(current.name)} · ${new TextEncoder().encode(r.raw).length} 字节</div><div tabindex="0" class="summary details">${escapeHTML(r.raw)}</div>`,
    button('复制原文', 'copy', 'Copy') + button('完成', 'close', '', 'primary'),
  );
}
async function copySelected() {
  const selected = await selectedText(requireSource(), lastPane);
  try {
    await navigator.clipboard.writeText(selected);
    notify('已复制');
  } catch {
    showDialog(
      '复制原文',
      `<textarea id="copyText" class="expr" rows="5" readonly>${escapeHTML(selected)}</textarea>`,
    );
    $('copyText').select();
  }
}
async function testRule(doc, rule) {
  if (!rule.pattern) throw Error('请填写表达式');
  const result = await api('previewFilter', { session: doc.session, rules: [rule], level: '', limit: 4 });
  const examples = result.rows.map(
    (row) => `<p>#${row.id}　${escapeHTML(String(row[rule.field] ?? '').slice(0, 320))}</p>`,
  );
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
    $('dlgError')?.remove();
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
      if (output === $('rxResult')) {
        output.replaceChildren();
        dialogError(e.message);
      }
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
  if (doc.dirty) {
    notify(doc.error ? '请先修正筛选条件' : '请先应用筛选条件');
    return;
  }
  confirmDialog(
    '保存筛选预设',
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
      '界面密度',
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
      closeDialog();
      updateAppearance($('pTheme').value === 'dark', $('pDensity').value === 'compact', $('pSize').value);
    },
  );
}
function columns() {
  confirmDialog(
    '列与显示格式',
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
        await writeBookmarks(doc.session, view.marks, true);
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
        for (const key of ['dark', 'compact', 'wrap', 'time', 'pid', 'tag', 'raw', 'allCols']) {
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
    '导入其他工具的筛选式',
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
const globalCommands = new Set([
  'open',
  'restoreView',
  'recent',
  'settings',
  'columns',
  'colors',
  'newColor',
  'help',
  'capture',
  'command',
  'followfile',
  'triggers',
  'commands',
]);
function enabled(cmd) {
  if (!current) return globalCommands.has(cmd);
  if (['copy', 'bookmark', 'detail'].includes(cmd)) return !!current.selection[lastPane];
  const live = !current.files.every((f) => f.id);
  if (['captureStatus', 'stop'].includes(cmd)) return live;
  if (['append', 'reload', 'saveView'].includes(cmd)) return !live;
  if (['both', 'filtered', 'full', 'swapPanes', 'rotate'].includes(cmd)) return !detached || detached.closed;
  return true;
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
        `<button role="menuitem" class="menuitem" data-do="${cmd}" ${enabled(cmd) ? '' : 'disabled'}>${icon(g)}${escapeHTML(label)}<kbd>${keyFor(k)}</kbd></button>`,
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
  el.querySelector('button:enabled')?.focus();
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
      showDialog(
        '最近打开',
        recentEntries(native)
          .map(
            ([label, cmd, path]) =>
              `<div class="listrow"><strong>${escapeHTML(path || label)}</strong>${button('打开', cmd)}</div>`,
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
      if (documents[i] && documents[i] !== current) activate(documents[i]);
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
      if (mode === 'full') setMode('both');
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
      $('extraConditions').querySelector(`[data-do="${name}"]`).setAttribute('aria-pressed', r[key]);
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
      if (cmd !== mode) setMode(cmd);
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
      swapPanes();
      break;
    case 'rotate':
      sideBySide[windowSize()] = !sideBySide[windowSize()];
      setMode('both');
      break;
    case 'columns':
      columns();
      break;
    case 'wrap':
      updateAppearance(prefs.dark, prefs.compact, prefs.size, !prefs.wrap);
      renderStatus();
      break;
    case 'compact':
      updateAppearance(prefs.dark, !prefs.compact, prefs.size);
      break;
    case 'theme':
      updateAppearance(!prefs.dark, prefs.compact, prefs.size);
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
      if (finding()) $('findQ').select();
      else openFind(requireSource());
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
      resetFilteredSelection(doc);
      renderStatus();
      if (mode === 'full') setMode('both');
      else refreshResults(doc);
      break;
    }
    case 'firstRow':
    case 'lastRow': {
      const doc = requireSource();
      const pane = panelViews.find((p) => p.kind === lastPane);
      if (pane?.count) await locate(doc, lastPane, cmd === 'firstRow' ? 0 : pane.count - 1);
      break;
    }
    case 'jump': {
      const doc = requireSource();
      confirmDialog(
        '跳转到原行',
        field(
          '原行号（从 0 开始）',
          `<input id="goNum" type="number" min="0" max="${doc.total - 1}" value="${doc.selection.full?.id ?? 0}">`,
        ),
        '定位',
        async () => {
          const input = $('goNum');
          if (!input.value.trim()) throw Error('填写原行号');
          await locate(doc, 'full', Number(input.value));
          if (!$('dlg').open || $('goNum') !== input) return;
          closeDialog();
          panelViews.find((p) => p.kind === 'full')?.scroller.focus({ preventScroll: true });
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
      // Resume only the panes the reader paused. Do not touch a live sibling.
      const resume = panelViews.some((p) => !p.following);
      for (const p of panelViews) {
        if (p.following === resume) continue;
        doc.follow[p.kind] = resume;
        if (resume) {
          doc.unseen[p.kind] = 0;
          p.aim = null;
          p.requestPage(true);
        }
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
      openFind(doc);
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
        '<div class="helpMenu"><b>选行</b><div>拖动连续选择，Shift 扩选，' +
          (/Mac/.test(navigator.platform) ? '⌘' : 'Ctrl') +
          ' 点选增减。双击查看原文。</div></div>' +
          '<div class="helpMenu"><b>窗格</b><div>拖动标题栏到另一个窗格即可互换位置，按 Esc 取消。</div></div>' +
        Object.entries(menus)
          .map(
            ([k, items]) =>
              `<div class="helpMenu"><b>${k}</b><div>${items.map(([n, , , shortcut]) => escapeHTML(n) + (shortcut ? ` <kbd>${keyFor(shortcut)}</kbd>` : '')).join('　')}</div></div>`,
          )
          .join('') +
          '<p class="hint">Logbat ' + document.querySelector('meta[name=application-version]').content + '</p>',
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
  const pane = panelViews.find((p) => p.kind === scope);
  const raw = pane.cache.get(Number(tr.dataset.idx));
  const pos = Number(tr.dataset.pos);
  if (!current.selections[scope].has(pos)) {
    current.selections[scope].extend(pos, pos);
    showSelection(pane, raw, pos);
  }
  lastPane = scope;
  contextText = raw?.msg || raw?.raw || '';

  showMenu(
    '行操作',
    null,
    [
      ['查看原文', 'detail', 'FileText'],
      ['切换书签', 'bookmark', 'Bookmark'],
      ['复制选中行', 'copy', 'Copy'],
      ['包含此文本', 'ctxInclude', 'ListFilter'],
      ['排除此文本', 'ctxExclude', 'ListMinus'],
      ['查找此文本', 'ctxFind', 'Search'],
      ['移除此条件', 'ctxRemove', 'Eraser'],
      ['文本着色…', 'ctxColor', 'Palette'],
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
  if (finding() && e.target.closest('#dlg')) $('dlgError')?.remove();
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
    // The switch is global, but each tab owns its draft. Resume hidden
    // drafts on demand so enabling it does not scan every log at once.
    for (const doc of documents) {
      doc.applyOnActivate = liveApply && doc !== current && doc.dirty && !doc.error;
      if (!liveApply && doc.dirty) {
        clearTimeout(doc.timer);
        doc.filterVersion++;
        publishFilter(doc);
      }
    }
    renderRules();
    renderStatus();
    if (liveApply && current?.dirty) dispatch('apply');
  }
  if (el.id === 'quickLevel' && current) {
    current.level = el.value;
    editRule(current, true);
  }
  if (el.dataset.colorEnabled !== undefined) {
    colors[Number(el.dataset.colorEnabled)].on = el.checked;
    persist('colors', colors);
    renderPanes();
  }
});
document.addEventListener('dragover', (e) => {
  if (!e.dataTransfer?.types.includes('Files')) return;
  e.preventDefault();
  const hint = $('dropHint');
  const label = e.shiftKey && current ? '追加到当前日志' : '打开日志文件';
  if (hint.textContent !== label) hint.textContent = label;
  hint.hidden = false;
});
document.addEventListener('dragleave', (e) => {
  if (!e.relatedTarget) $('dropHint').hidden = true;
});
document.addEventListener('drop', (e) => {
  $('dropHint').hidden = true;
  const files = [...e.dataTransfer.files];
  if (!files.length) return;
  e.preventDefault();
  const target = e.shiftKey ? current : null;
  fileChain = fileChain.then(() => readFiles(files, target)).catch((err) => notify(err.message));
});
document.addEventListener('keydown', (e) => {
  if (e.isComposing) return;
  if (menuName) {
    const items = [...$('pop').querySelectorAll('button:enabled')],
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
  if (finding()) {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeDialog();
      panelViews.find((p) => p.kind === lastPane)?.scroller.focus({ preventScroll: true });
      return;
    }
    if (e.key === 'F3' || e.key === 'F4' || (e.key === 'Enter' && e.target.id === 'findQ')) {
      e.preventDefault();
      dispatch(e.key === 'F3' || e.shiftKey ? 'prev' : 'submit');
      return;
    }
  } else if ($('dlg').open) {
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
        t: 'triggers',
        pageup: 'firstRow',
        pagedown: 'lastRow',
        '`': 'filter',
        b: 'bookmark',
        f: e.shiftKey ? 'filter' : 'find',
        s: e.shiftKey ? 'export' : '',
      }[k];
    if (c) {
      e.preventDefault();
      if (enabled(c)) dispatch(c);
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
  handleRowKey(e);
});
function handleRowKey(e) {
  const pane = e.target.closest('[data-scroll]');
  if (!pane || !current) return;
  if (e.key === 'Enter') {
    e.preventDefault();
    dispatch('detail');
  }
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const scope = pane.dataset.scroll;
    const view = panelViews.find((p) => p.kind === scope);
    if (!view?.count) return;
    const next = (current.selection[scope]?.pos ?? -1) + (e.key === 'ArrowDown' ? 1 : -1);
    const position = Math.max(0, Math.min(view.count - 1, next));
    locate(current, scope, position, e.shiftKey).catch((err) => notify(err.message));
  }
}
window.logbatClient = {
  nativeMenus: () => menus,
  useNativeChrome(platform) {
    nativeChrome = platform;
    document.body.dataset.desktop = platform;
    syncChrome();
  },
  nativeCommand(cmd) {
    if ($('dlg').open && !finding()) return;
    if (['compact', 'theme'].includes(cmd) || enabled(cmd)) dispatch(cmd);
  },
  api,
  notify,
  showDialog,
  closeDialog,
  button,
  icon,
  escapeHTML,
  activeSession: () => current?.session ?? null,
  following: (session) =>
    current?.session === session && !document.hidden &&
    panelViews.some((p) => p.following) && panelViews.every((p) => !p.following || !p.loading),
  renderStatus,
  captureFormat(session, format) {
    const doc = documents.find((d) => d.session === session);
    if (!doc || doc.closed || doc.format === format) return;
    doc.format = format;
    doc.formatConfig = {};
    resetFilteredSelection(doc);
    if (doc === current) {
      renderPanes();
      renderStatus();
      refreshSelectionContext();
    }
  },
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
    total = updateTotal(doc, total);
    if (!doc.follow.filtered && !doc.onlyBooks)
      doc.unseen.filtered += Math.max(0, matched - Math.max(doc.matched, doc.filteredTail));
    doc.matched = matched;
    if (doc === current) {
      for (const p of panelViews) {
        // Keep the displayed count, rows and scroll range on one revision.
        const n =
          p.kind === 'full' ? total : doc.onlyBooks ? doc.bookmarks.size : matched + (p.extraBookmarks || 0);
        if (p.kind === 'filtered' && p.records && n === p.count && (!n || doc.onlyBooks)) {
          if (!n && total && p.body.querySelector('.empty')?.textContent === '等待日志…')
            p.body.querySelector('.empty').textContent = doc.onlyBooks ? '还没有书签' : '没有匹配行';
          continue;
        }
        if (p.following) {
          p.requestPage(true);
        } else if (p.records?.length && n > p.count) {
          // Rebase the same logical first row before the compressed scrollbar
          // changes scale. This also applies when the reader paused at the end.
          const first = p.positionAt(p.scroller.scrollTop);
          const wasLastPage = p.renderedStart + p.records.length >= p.count;
          p.count = n;
          p.root.querySelector('.count').textContent = n.toLocaleString();
          const top = p.pixelAt(first);
          p.positionSpacers(top);
          p.scroller.scrollTop = top;
          if (wasLastPage) p.requestPage(true);
        } else if (!p.records?.length || p.renderedStart + p.records.length >= p.count) p.requestPage(true);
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
    // System WebViews forward popup links to an external browser, which has
    // no reference to the current document or session.
    if (nativePicker) menus.视图 = menus.视图.filter(([, cmd]) => cmd !== 'detachFull');
    if (Array.isArray(savedSettings.presets)) presets = savedSettings.presets;
    if (Array.isArray(savedSettings.colors)) colors = savedSettings.colors;
    if (savedSettings.prefs) Object.assign(prefs, savedSettings.prefs);
    window.logbatCapture?.showCommands(savedSettings.commands);
  } catch (e) {
    notify(e.message);
  }
  renderTop();
  applyAppearance();
  try {
    const pending = await api('startupFiles');
    if (pending.files?.length) await openSource(pending.files);
  } catch (e) {
    notify(e.message);
  }
  if (!current) render();
}
window.addEventListener('DOMContentLoaded', start, { once: true });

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
      updateTotal(doc, data.total);
      doc.matched = data.matched;
      doc.onlyBooks = false;
      resetFilteredSelection(doc);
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
        `<div class="summary"><b>已恢复 ${Number(data.loaded)} 个书签</b><p class="hint">未恢复记录：${data.unresolved?.length || 0} 条</p><p class="hint">未导入设置：${escapeHTML((data.omitted || []).join('、') || '无')}</p></div>`,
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
  const fmtSelect = `<label class="parseType">输入格式<select id="parseType">${options(formats, doc.format)}</select></label>`;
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
  const sampleInput = field('日志样本', '<textarea id="fmtInput" rows="4" wrap="off" spellcheck="false" class="expr"></textarea>');
  confirmDialog(
    '日志解析格式',
    fmtSelect +
      inputs +
      sampleInput +
      '<div class="sampleHeading">解析预览' + button('刷新预览', 'formatPreview', 'Table2', 'subtle') + '</div>' +
      '<div id="fmtSample" aria-live="polite" tabindex="0"></div>',
    '应用',
    async () => {
      const { format, config } = readConfig();
      const response = await queueChange(doc, () =>
        api('format', { session: doc.session, format, ...config }),
      );
      doc.format = format;
      doc.formatConfig = config;
      doc.matched = response.matched;
      resetFilteredSelection(doc);
      await rememberView(doc);
      closeDialog();
      renderPanes();
      renderStatus();
      refreshSelectionContext();
    },
  );
  const sample = $('fmtInput');
  const output = $('fmtSample');
  let revision = 0;
  let initialSample = null;
  async function preview() {
    const request = ++revision;
    const active = () => output.isConnected && request === revision;
    let temporary = null;
    try {
      if (!sample.value) {
        output.textContent = '暂无样本';
        return;
      }
      const { format, config } = readConfig();
      // Built-in formats can preview the source directly, without a second upload.
      if (sample.value !== initialSample) {
        const f = await upload(new File([sample.value], 'preview.log'));
        if (!active()) return;
        temporary = (await openBackend([f])).session;
      }
      if (!active()) return;
      const page = await api('previewFormat', {
        session: temporary ?? doc.session, format, ...config, limit: temporary ? 6 : 3,
      });
      if (!active()) return;
      const message = config.messageAt ?? page.columns.length - 1;
      const header = page.columns.map((name) => `<th>${escapeHTML(name)}</th>`).join('');
      const rows = page.rows.map((row) => {
        const cells = row.columns.map((v, i) =>
          `<td${i === message ? ' class="messageSample"' : ''}>${escapeHTML(v)}</td>`,
        );
        return `<tr>${cells.join('')}</tr>`;
      });
      output.innerHTML = rows.length
        ? `<table class="formatSample"><thead><tr>${header}</tr></thead><tbody>${rows.join('')}</tbody></table>`
        : '暂无样本';
      output.scrollLeft = output.scrollTop = 0;
    } catch (err) {
      if (active()) output.textContent = err.message;
    } finally {
      if (temporary) await api('close', { session: temporary });
    }
  }
  api('page', { session: doc.session, scope: 'full', start: 0, limit: 3 })
    .then((data) => {
      if (!sample.isConnected || sample.value || revision) return;
      sample.value = data.rows.map((r) => r.raw).join('\n');
      initialSample = sample.value;
      return preview();
    })
    .catch((e) => {
      if (sample.isConnected) dialogError(e.message);
    });
  $('dlgBody').querySelector('[data-do=formatPreview]').onclick = (e) => {
    e.stopPropagation();
    preview().catch((err) => notify(err.message));
  };
  function invalidate() {
    ++revision;
    output.textContent = '已修改，刷新预览';
  }
  sample.oninput = invalidate;
  $('customFormat').oninput = (e) => {
    if (!['fmtName', 'fmtProfiles'].includes(e.target.id)) invalidate();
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
    preview().catch((err) => notify(err.message));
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
      notify('格式已保存');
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
  $('parseType').onchange = () => {
    showFields();
    if (initialSample !== null || sample.value) preview().catch((err) => notify(err.message));
  };
  showFields();
}

async function reloadSource(doc) {
  if (!doc.files.every((f) => f.id)) throw Error('实时来源请使用采集菜单停止或重连');
  let files;
  if (doc.files.every((f) => f.nativeId)) {
    files = [];
    for (const f of doc.files) files.push((await api('nativeReopen', { fileId: f.id })).file);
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
      // Another tab may have saved different settings for this exact file.
      // Reload this tab's view, carrying row references only for identical bytes.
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
      if (newKey && newKey === doc.key) {
        await writeBookmarks(replacement.session, [...doc.bookmarks], true);
        Object.assign(replacement, {
          bookmarks: doc.bookmarks,
          onlyBooks: doc.onlyBooks,
          scroll: doc.scroll,
          selection: doc.selection,
          selections: doc.selections,
          lastPane: current === doc ? lastPane : doc.lastPane,
          find: doc.find,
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
    } else handleRowKey(e);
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
      renderStatus();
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
  renderStatus();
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

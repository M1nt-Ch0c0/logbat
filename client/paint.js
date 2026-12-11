'use strict';
self.onmessage = (e) => {
  const { records, rules } = e.data,
    result = {};
  const matchers = rules.map((rule) => {
    if (!rule.on || !rule.pattern) return null;
    try {
      const expr = rule.regex ? rule.pattern : rule.pattern.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      return new RegExp(expr, rule.caseOn ? 'gu' : 'giu');
    } catch {
      return null;
    }
  });
  for (const row of records) {
    const values = {};
    for (let i = 0; i < rules.length; i++) {
      const r = rules[i],
        matcher = matchers[i];
      if (!matcher) continue;
      const text = String(row[r.field] ?? '');
      matcher.lastIndex = 0;
      if (r.style === 'row') {
        if (values.$row === undefined && matcher.test(text)) values.$row = i;
        continue;
      }
      const spans = values[r.field] || [];
      for (const match of text.matchAll(matcher)) {
        if (!match[0].length) continue;
        const start = match.index,
          end = start + match[0].length;
        if (!spans.some(([a, b]) => a < end && b > start)) spans.push([start, end, i]);
        if (spans.length >= 64) break;
      }
      values[r.field] = spans.sort((a, b) => a[0] - b[0]);
    }
    result[row.id] = values;
  }
  self.postMessage(result);
};

/* global document, HTMLElement, getComputedStyle, Node, innerWidth, innerHeight */
// Runs in the rendered page, both in Edge and in the installed-style WebView smoke.
export function measureFlyout() {
  const failures = [];
  const settings = [];
  const usageSpacing = [];
  const root = document.querySelector('dialog[open]') ?? document.querySelector('main');
  const visible = (el) => el.getClientRects().length && !el.closest('.sr-only, option, [hidden]');
  const record = (kind, el, actual, limit) => {
    failures.push({
      kind,
      element: el.id || el.closest('.setting-row')?.querySelector('select')?.id || el.tagName,
      text: el.textContent.trim().slice(0, 64),
      actual,
      limit,
    });
  };
  const canvas = document.createElement('canvas').getContext('2d');
  for (const el of [root, ...root.querySelectorAll('*')]) {
    if (!(el instanceof HTMLElement) || !visible(el)) continue;
    if (el.clientWidth && el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).textOverflow !== 'ellipsis') {
      record('horizontalOverflow', el, el.scrollWidth, el.clientWidth);
    }
    if (el.matches('select') && el.selectedOptions.length) {
      const style = getComputedStyle(el);
      canvas.font = style.font;
      const width = canvas.measureText(el.selectedOptions[0].text).width;
      const room = el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      if (width > room + 1 && !(style.textOverflow === 'ellipsis' && el.title))
        record('clippedOption', el, width, room);
    }
    for (const node of el.childNodes) {
      if (node.nodeType !== Node.TEXT_NODE || !node.textContent.trim()) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const rects = [...range.getClientRects()].filter((r) => r.width && r.height);
      const lines = new Set(rects.map((r) => Math.round(r.top))).size;
      const length = [...node.textContent.replace(/\s/g, '')].length;
      if (lines > 1 && length >= 2 && length / lines <= 2.25)
        record('characterStack', el, { length, lines }, '>2.25 characters/line');
      if (
        lines > 1 &&
        el.closest('button:not([data-nav]), .setting-row label, .setting-row [role=status], [role=tab]')
      ) {
        record('wrappedControlLabel', el, lines, 1);
      }
      for (let ancestor = el; ancestor; ancestor = ancestor.parentElement) {
        const css = getComputedStyle(ancestor);
        if (css.textOverflow === 'ellipsis' && ancestor.title) break;
        if (css.overflowX === 'visible') continue;
        const box = ancestor.getBoundingClientRect();
        if (rects.some((r) => r.left < box.left - 1 || r.right > box.right + 1)) {
          record('clippedText', el, Math.round(box.width), 'text fits horizontally');
          break;
        }
      }
    }
  }
  for (const [selector, max] of [
    ['.setting-row', 128],
    ['.usage-row', 96],
    ['[role=radiogroup] [role=radio]', 144],
    ['dialog tbody tr:not(:first-child)', 96],
  ]) {
    for (const row of root.querySelectorAll(selector)) {
      if (!visible(row)) continue;
      const { height } = row.getBoundingClientRect();
      if (height > max) record('rowHeight', row, height, max);
    }
  }
  for (const note of root.querySelectorAll('.usage-row > small')) {
    const row = note.parentElement;
    const next = row.nextElementSibling;
    if (!next?.matches('.usage-row') || !visible(note)) continue;
    const contentBottom = Math.max(...[...row.children].filter((el) => el !== note).map((el) => el.getBoundingClientRect().bottom));
    const box = note.getBoundingClientRect();
    const within = box.top - contentBottom;
    const between = next.firstElementChild.getBoundingClientRect().top - box.bottom;
    usageSpacing.push({ within, between });
    if (between <= within) record('usageNoteGrouping', note, { within, between }, 'next label farther than own row');
  }
  for (const row of root.querySelectorAll('.setting-row')) {
    const control = row.querySelector('select,button');
    if (!control || !visible(control)) continue;
    const width = control.getBoundingClientRect().width;
    const css = getComputedStyle(row);
    const inner = row.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
    const ratio = width / inner;
    if (ratio > 0.601) record('controlShare', control, ratio, 0.6);
    const label = row.querySelector('label');
    if (label)
      settings.push({
        id: control.id,
        height: row.getBoundingClientRect().height,
        labelWidth: label.getBoundingClientRect().width,
        controlWidth: width,
        share: ratio,
      });
  }
  for (const row of root.querySelectorAll(
    '[role=tablist], .setting-row, .usage-row, .sticky, fieldset, dialog > :last-child',
  )) {
    const children = [...row.children].filter(visible);
    for (const [i, a] of children.entries()) {
      const x = a.getBoundingClientRect();
      for (const b of children.slice(i + 1)) {
        const y = b.getBoundingClientRect();
        if (
          Math.min(x.right, y.right) - Math.max(x.left, y.left) > 1 &&
          Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top) > 1
        )
          record('overlap', row, [a.tagName, b.tagName], 0);
      }
    }
  }
  if (root.matches('dialog')) {
    for (const button of root.querySelectorAll('button')) {
      const rect = button.getBoundingClientRect();
      const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
      if (
        rect.left < 0 ||
        rect.right > innerWidth ||
        rect.top < 0 ||
        rect.bottom > innerHeight ||
        (!button.disabled && !button.contains(hit))
      )
        record('dialogActionUnreachable', button, rect.toJSON(), 'visible and hit-testable');
    }
  }
  const comparison = [...root.querySelectorAll('tbody tr:not(:first-child)')].map((row) => ({
    model: row.cells[0].textContent,
    labelWidth: row.cells[0].getBoundingClientRect().width,
    height: row.getBoundingClientRect().height,
  }));
  return { failures, settings, comparison, usageSpacing, screen: [innerWidth, innerHeight], language: document.documentElement.lang };
}

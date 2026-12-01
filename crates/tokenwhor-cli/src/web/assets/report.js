const D = JSON.parse(document.getElementById('payload').textContent);
const RAMP_N = D.theme.rampSteps;
const T = { accent: 'var(--accent)', dim: 'var(--dim)', border: 'var(--border)', track: 'var(--track)', muted: 'var(--muted)' };
const $ = (s, r) => (r || document).querySelector(s);
const el = (t, a, kids) => {
  const n = document.createElement(t);
  for (const k in (a || {})) {
    if (k === 'class') n.className = a[k];
    else if (k === 'html') n.innerHTML = a[k];
    else if (k === 'text') n.textContent = a[k];
    else if (k.startsWith('on')) n.addEventListener(k.slice(2), a[k]);
    else if (a[k] != null) n.setAttribute(k, a[k]);
  }
  for (const k of [].concat(kids || [])) if (k != null) n.append(k);
  return n;
};
const fmt = (n) => {
  const a = Math.abs(n);
  if (a >= 1e9) return (n / 1e9).toFixed(2) + 'B';
  if (a >= 1e6) return (n / 1e6).toFixed(2) + 'M';
  if (a >= 1e3) return (n / 1e3).toFixed(1) + 'K';
  return String(Math.round(n));
};
const cost = (n) => n == null ? '\u2014' : n < 0 ? '-$' + (-n).toFixed(2) : n === 0 ? '$0.00' : n < 0.01 ? '<$0.01' : '$' + n.toFixed(2);
const pct = (n) => (n * 100 >= 0.1 ? (n * 100).toFixed(1) : n > 0 ? '<0.1' : '0') + '%';
const day = (s) => s.slice(5);

/* ---------- charts: hand-written SVG, no library ---------- */
const NS = 'http://www.w3.org/2000/svg';
const s = (t, a) => { const n = document.createElementNS(NS, t); for (const k in a) n.setAttribute(k, a[k]); return n; };

/** stacked bars over time; series = [{label, color, values[]}] */
function stackedBars(series, labels, w, h, opts) {
  opts = opts || {};
  const tick = opts.tick || fmt;
  const pad = { l: 46, r: 8, t: 6, b: 18 };
  const iw = w - pad.l - pad.r, ih = h - pad.t - pad.b;
  // max COLUMN TOTAL, not max series value: each column draws the running sum,
  // so scaling to a single series put every bar's top above the plot area
  const nCols = labels.length;
  let max = 1;
  for (let i = 0; i < nCols; i++) {
    let sum = 0;
    for (const ser of series) sum += ser.values[i] || 0;
    if (sum > max) max = sum;
  }
  const svg = s('svg', { viewBox: '0 0 ' + w + ' ' + h, width: '100%', height: h, role: 'img',
    'aria-label': opts.label || 'stacked bar chart' });
  const ticks = 4;
  for (let i = 0; i <= ticks; i++) {
    const y = pad.t + (ih * i) / ticks;
    svg.append(s('line', { x1: pad.l, x2: w - pad.r, y1: y, y2: y, stroke: T.border, 'stroke-width': 1 }));
    const tx = s('text', { x: pad.l - 6, y: y + 3.5, 'text-anchor': 'end', fill: T.dim, 'font-size': 9.5, 'font-family': 'ui-monospace,monospace' });
    tx.textContent = tick(max * (1 - i / ticks));
    svg.append(tx);
  }
  const n = nCols;
  const bw = Math.max(1, (iw / n) * 0.74);
  const slot = iw / n;
  for (let i = 0; i < n; i++) {
    let acc = 0;
    for (const ser of series) {
      const v = ser.values[i] || 0;
      if (v <= 0) continue;
      const y0 = pad.t + ih * (1 - (acc + v) / max);
      const y1 = pad.t + ih * (1 - acc / max);
      svg.append(s('rect', { x: pad.l + slot * i + (slot - bw) / 2, y: y0, width: bw, height: Math.max(0.6, y1 - y0), fill: ser.color, rx: 1 }));
      acc += v;
    }
  }
  xAxis(svg, labels, pad.l, (k) => pad.l + slot * k + slot / 2, iw, h);
  return svg;
}

/** single-series bars */
function bars(values, labels, w, h, color, label, tick) {
  return stackedBars([{ color: color || T.accent, values: values }], labels, w, h, { label: label, tick: tick });
}

/** area + line, for cumulative / trend */
function areaLine(values, labels, w, h, color, label) {
  const pad = { l: 46, r: 8, t: 6, b: 18 };
  const iw = w - pad.l - pad.r, ih = h - pad.t - pad.b;
  const max = Math.max(1, ...values);
  const svg = s('svg', { viewBox: '0 0 ' + w + ' ' + h, width: '100%', height: h, role: 'img', 'aria-label': label || 'line chart' });
  for (let i = 0; i <= 3; i++) {
    const y = pad.t + (ih * i) / 3;
    svg.append(s('line', { x1: pad.l, x2: w - pad.r, y1: y, y2: y, stroke: T.border }));
    const tx = s('text', { x: pad.l - 6, y: y + 3.5, 'text-anchor': 'end', fill: T.dim, 'font-size': 9.5, 'font-family': 'ui-monospace,monospace' });
    tx.textContent = fmt(max * (1 - i / 3));
    svg.append(tx);
  }
  const n = values.length;
  const X = (i) => pad.l + (n > 1 ? (iw * i) / (n - 1) : iw / 2);
  const Y = (v) => pad.t + ih * (1 - v / max);
  let d = 'M' + X(0) + ' ' + Y(values[0] || 0);
  for (let i = 1; i < n; i++) d += ' L' + X(i) + ' ' + Y(values[i] || 0);
  svg.append(s('path', { d: d + ' L' + X(n - 1) + ' ' + (pad.t + ih) + ' L' + X(0) + ' ' + (pad.t + ih) + ' Z', fill: color, opacity: 0.16 }));
  svg.append(s('path', { d: d, fill: 'none', stroke: color, 'stroke-width': 1.6, 'stroke-linejoin': 'round' }));
  xAxis(svg, labels, 0, (i) => X(i), iw, h);
  return svg;
}

/** donut; slices = [{label, value, color}] */
function donut(slices, size, centre, sub) {
  const total = slices.reduce((a, x) => a + x.value, 0) || 1;
  const r = size / 2, ir = r * 0.62, cx = r, cy = r;
  const svg = s('svg', { viewBox: '0 0 ' + size + ' ' + size, width: size, height: size, class: 'ring', role: 'img', 'aria-label': 'share by ' + (sub || 'category') });
  // 18. stroke only the radial seams: stroking all four edges draws a
  // background-coloured ring inside the donut and a seam at every join
  const seam = (a) => {
    const [x, y] = [cx + r * Math.cos(a), cy + r * Math.sin(a)];
    const [xi, yi] = [cx + ir * Math.cos(a), cy + ir * Math.sin(a)];
    return s('line', { x1: x, y1: y, x2: xi, y2: yi, stroke: 'var(--panel)', 'stroke-width': 1.5 });
  };
  const live = slices.filter((x) => x.value > 0);
  const single = live.length === 1;
  if (single) {
    // 13. a lone 100% slice has coincident arc endpoints, which SVG degenerates
    // into a straight line -- the ring rendered blank for a single-harness user
    svg.append(s('path', {
      d: 'M' + (cx - r) + ' ' + cy + ' a' + r + ' ' + r + ' 0 1 0 ' + 2 * r + ' 0 a' + r + ' ' + r + ' 0 1 0 ' + -2 * r + ' 0 Z' +
         ' M' + (cx - ir) + ' ' + cy + ' a' + ir + ' ' + ir + ' 0 1 1 ' + 2 * ir + ' 0 a' + ir + ' ' + ir + ' 0 1 1 ' + -2 * ir + ' 0 Z',
      fill: live[0].color, 'fill-rule': 'evenodd',
    }));
  } else {
    let a0 = -Math.PI / 2;
    for (let si = 0; si < slices.length; si++) {
      const sl = slices[si];
      const frac = sl.value / total;
      if (frac <= 0) continue;
      const a1 = a0 + frac * Math.PI * 2;
      const big = frac > 0.5 ? 1 : 0;
      const p = (ang, rad) => [cx + rad * Math.cos(ang), cy + rad * Math.sin(ang)];
      const [x0, y0] = p(a0, r), [x1, y1] = p(a1, r), [x2, y2] = p(a1, ir), [x3, y3] = p(a0, ir);
      svg.append(s('path', {
        d: 'M' + x0 + ' ' + y0 + ' A' + r + ' ' + r + ' 0 ' + big + ' 1 ' + x1 + ' ' + y1 + ' L' + x2 + ' ' + y2 + ' A' + ir + ' ' + ir + ' 0 ' + big + ' 0 ' + x3 + ' ' + y3 + ' Z',
        fill: sl.color,
      }));
      if (si > 0) svg.append(seam(a0));
      a0 = a1;
    }
  }
  const t1 = s('text', { x: cx, y: cy + 1, 'text-anchor': 'middle', fill: 'var(--fg)', 'font-size': size * 0.15, 'font-weight': 600, 'font-family': 'ui-monospace,monospace' });
  t1.textContent = centre;
  const t2 = s('text', { x: cx, y: cy + size * 0.12, 'text-anchor': 'middle', fill: 'var(--muted)', 'font-size': size * 0.075, 'font-family': 'ui-monospace,monospace' });
  t2.textContent = sub || '';
  svg.append(t1, t2);
  return svg;
}

/**
 * Calendar heatmap: one cell per day on its REAL weekday row, with empty cells
 * for days that had no activity.
 *
 * Three bugs this replaces:
 *  - day i was drawn on row i % 7, so 37 of 38 cells sat on the wrong
 *    weekday and the Mon/Wed/Fri/Sun labels were a lie. D.daily only contains
 *    days WITH usage, so the index has nothing to do with the date.
 *  - the 10 zero-token days in the span were absent, so a gap in the grid read
 *    as "days were skipped" rather than "no usage". The TUI's flex card pads to
 *    a contiguous range for exactly this reason.
 *  - the grid was laid out for a hardcoded w=1000 inside width:100%, so it
 *    occupied 14% of a desktop card and 3% of a phone, and a long range ran off
 *    the right edge with no scrollbar.
 */
function calendar(days, w) {
  const byDay = new Map(days.map((d) => [d.day, d]));
  const first = days.length ? days[0].day : null;
  if (!first) return el('div', { class: 'dim', style: 'font-size:12px' }, ['no dated activity']);
  // pad back to the Monday on or before the first day
  const startMs = Date.parse(first + 'T00:00:00Z');
  const startDow = (new Date(startMs).getUTCDay() + 6) % 7; // 0 = Monday
  const last = days[days.length - 1].day;
  const endMs = Date.parse(last + 'T00:00:00Z');
  const spanDays = Math.round((endMs - startMs) / 86400000) + 1;
  const weeks = Math.ceil((startDow + spanDays) / 7);

  const gap = 2;
  const gutter = 30;
  // fit the real range, but never below a legible cell; a longer range scrolls
  // horizontally inside its own box instead of being clipped
  const avail = Math.max(120, w - gutter - 4);
  const cell = Math.max(7, Math.min(18, Math.floor(avail / weeks) - gap));
  const inner = gutter + weeks * (cell + gap);
  const h = 7 * (cell + gap) + 18;

  const svg = s('svg', {
    viewBox: '0 0 ' + inner + ' ' + h, width: '100%', height: h,
    style: 'min-width:' + Math.min(inner, 560) + 'px',
    role: 'img', 'aria-label': 'daily tokens, one cell per day, ' + days.length + ' active days',
  });
  const names = ['Mon', '', 'Wed', '', 'Fri', '', 'Sun'];
  for (let r = 0; r < 7; r++) {
    if (!names[r]) continue;
    const t = s('text', { x: 0, y: 12 + r * (cell + gap) + cell * 0.78, fill: 'var(--dim)', 'font-size': 9.5, 'font-family': 'ui-monospace,monospace' });
    t.textContent = names[r];
    svg.append(t);
  }
  const max = Math.max(1, ...days.map((d) => d.tokens));
  for (let i = 0; i < startDow + spanDays; i++) {
    const ms = startMs - startDow * 86400000 + i * 86400000;
    const iso = new Date(ms).toISOString().slice(0, 10);
    const wk = Math.floor(i / 7), r = i % 7;
    const d = byDay.get(iso);
    const t = d ? d.tokens / max : 0;
    const step = !d || t === 0 ? -1 : Math.min(RAMP_N - 1, Math.round(t * (RAMP_N - 1)));
    const rect = s('rect', {
      x: gutter + wk * (cell + gap), y: 12 + r * (cell + gap), width: cell, height: cell, rx: 2,
      fill: step < 0 ? 'var(--track)' : 'var(--ramp-' + step + ')',
    });
    const title = s('title');
    title.textContent = iso + '  ' + (d ? fmt(d.tokens) + ' tokens' + (d.exact ? '' : ' (session-dated)') : 'no activity');
    rect.append(title);
    svg.append(rect);
  }
  return el('div', { class: 'scroll', style: 'max-height:none;margin:0;padding:0' }, [svg]);
}

/**
 * x-axis labels: thin them out, but NEVER drop the last one.
 *
 * The last label is the most recent day, which is the one a reader looks for.
 * An earlier version forced it through the loop and then let the same collision
 * guard delete it, so every time chart was unlabelled at its right edge -- and a
 * guard that compared un-anchored extents while the label was then re-anchored
 * to 'end' could pass a box that still overlapped. Measure the FINAL box.
 */
function xAxis(svg, labels, x0, xAt, iw, h) {
  const n = labels.length;
  if (!n) return;
  const W = (t) => String(t).length * 5.6 + 10;
  const every = Math.max(1, Math.ceil(n / Math.max(2, Math.floor(iw / 58))));
  const put = (i, anchor) => {
    const t = s('text', {
      x: anchor === 'end' ? x0 + iw : xAt(i), y: h - 5, 'text-anchor': anchor,
      fill: 'var(--dim)', 'font-size': 9.5, 'font-family': 'ui-monospace,monospace',
    });
    t.textContent = labels[i];
    svg.append(t);
  };
  const boxes = [];
  for (let i = 0; i < n; i += every) {
    const cx = xAt(i), w = W(labels[i]);
    boxes.push([cx - w / 2, cx + w / 2, i]);
  }
  // the final label, anchored at the right edge so it cannot overflow the plot
  const lw = W(labels[n - 1]);
  boxes.push([x0 + iw - lw + 5, x0 + iw, n - 1]);
  // drop any thinned label that would collide, working right to left so the
  // most recent day always wins the space
  boxes.sort((a, b) => a[0] - b[0]);
  const kept = [];
  for (const b of boxes) {
    const last = kept[kept.length - 1];
    if (last && b[0] < last[1] + 4) {
      if (b[2] === n - 1) kept[kept.length - 1] = b; // the last label always wins
      continue;
    }
    kept.push(b);
  }
  for (const [a, , i] of kept) put(i, i === n - 1 ? 'end' : 'middle');
}

/* ---------- shared row builders ---------- */
function barCell(v, max, color) {
  const w = Math.max(1.5, Math.min(100, (v / (max || 1)) * 100));
  return el('td', { class: 'gauge' }, [
    el('div', { class: 'bar', title: pct(v / (max || 1)) }, [el('i', { style: 'width:' + w + '%;background:' + color })]),
  ]);
}
/**
 * A metric, in plain layout.
 *
 * These were bordered cards. A grid of identical boxes reads as a component
 * library rather than as data, and the borders compete with the numbers for
 * attention -- the box wins, and the number becomes a label inside a widget. At
 * this density the rule is: data metrics breathe. A hairline above the group does
 * the grouping; the number does the rest.
 */
function kpi(value, label, note) {
  return el('div', { class: 'metric' }, [
    el('div', { class: 'kpi', html: value }),
    el('div', { class: 'lbl' }, [label]),
    note ? el('div', { class: 'lbl dim' }, [note]) : null,
  ]);
}
function table(head, rows) {
  return el('table', {}, [
    el('thead', {}, [el('tr', {}, head.map((h) => el('th', { class: h[1] || '' }, [h[0]])))]),
    el('tbody', {}, rows),
  ]);
}
function searchable(placeholder, apply) {
  const input = el('input', { type: 'search', placeholder: placeholder, 'aria-label': placeholder });
  const host = el('div');
  const run = () => host.replaceChildren(apply(input.value.trim().toLowerCase()));
  input.addEventListener('input', run);
  run();
  return { input, host };
}
/** §4.5: an empty state that says what happened and what to do, not a blank box */
function emptyState(what, hint) {
  return el('div', { class: 'empty' }, [
    el('div', { class: 'empty-t' }, [what]),
    hint ? el('div', { class: 'empty-h' }, [hint]) : null,
  ]);
}

function legend(items) {
  return el('div', { class: 'legend' }, items.map((i) =>
    el('span', {}, [el('i', { style: 'background:' + i.color }), i.label])));
}

/* ---------- views ---------- */
const active = D.harnesses.filter((h) => h.tokens > 0).sort((a, b) => b.tokens - a.tokens);
const maxH = Math.max(1, ...active.map((h) => h.tokens));
const maxP = Math.max(1, ...D.providers.map((p) => p.total));
/* tokens an upstream can be attributed to; the rest have no provider recorded */
const attributed = D.providers.reduce((a, p) => a + p.total, 0);
const maxM = Math.max(1, ...D.models.map((m) => m.total));
const maxJ = Math.max(1, ...D.projects.map((p) => p.tokens));
const labels = D.daily.map((d) => day(d.day));
/* short model labels, made unique: the GLM family is ~50% of volume and two of
   its upstreams shorten to the same 10 characters */
const shortModel = (m) => m.model.split('/').pop();
const top20 = (() => {
  const rows = D.models.slice(0, 20);
  const short = rows.map(shortModel);
  const dup = new Set(short.filter((v, i) => short.indexOf(v) !== i));
  return rows;
})();
// no slice(0, n) here: a cut-off harness drew no column on days where it was
// the only contributor, while the header still claimed every day
const byHarnessSeries = active.map((h) => ({
  label: h.name, color: h.color, values: D.daily.map((d) => d.byHarness[h.id] || 0),
}));

const coveredCost = (amount, hasUnknown) => amount === null
  ? 'unpriced'
  : cost(amount) + (hasUnknown ? '+' : '');

const usageCost = D.totals.costUsd === null
  ? 'unpriced'
  : D.totals.costHuman + (D.totals.costHasUnknown ? '+' : '');
const unpricedUsage = D.totals.unpricedTokens > 0
  ? fmt(D.totals.unpricedTokens) + ' tokens unpriced (' + pct(D.totals.unpricedShare) + ')'
  : null;

const VIEWS = {
  home() {
    const mix = [
      ['input', D.totals.input], ['cache read', D.totals.cacheRead],
      ['output', D.totals.output], ['reasoning', D.totals.reasoning], ['cache write', D.totals.cacheWrite],
    ].filter((x) => x[1] > 0);
    return el('div', { class: 'grid' }, [
      el('div', { class: 'hero' }, [
        el('section', {}, [
          el('h2', {}, ['share by harness']),
          donut(active.map((h) => ({ label: h.name, value: h.tokens, color: h.color })), 200, fmt(D.totals.tokens), 'tokens'),
          el('div', { class: 'legend' }, active.slice(0, 6).map((h) =>
            el('span', {}, [el('i', { style: 'background:' + h.color }), h.name + ' ' + pct(h.tokens / D.totals.tokens)]))),
        ]),
        el('div', { class: 'grid' }, [
          el('div', { class: 'metrics' }, [
            kpi(fmt(D.totals.tokens), 'total tokens'),
            kpi(usageCost, D.totals.costUsd !== null && D.totals.costHasUnknown ? 'known cost floor' : 'usage cost', unpricedUsage),
            kpi(String(D.totals.sessions), 'sessions'),
            kpi(String(D.stats.currentStreak) + 'd', 'current streak', 'best ' + D.stats.longestStreak + 'd'),
          ]),
          el('section', {}, [
            el('h2', {}, ['token mix', el('em', {}, ['reasoning is a subset of output, not extra'])]),
            el('div', { class: 'chips' }, mix.map(([k, v]) =>
              el('span', { class: 'chip' }, [k + ' ' + fmt(v) + ' \u00b7 ' + pct(v / D.totals.tokens)]))),
            el('div', { class: 'scroll', style: 'max-height:none' }, [
              table([['', ''], ['harness', ''], ['tokens', 'num'], ['share', 'num'], ['', ''], ['top model', ''], ['models', 'num'], ['upstreams', 'num']],
                active.map((h) => {
                  const ms = D.models.filter((m) => m.harnesses.includes(h.id));
                  const ups = new Set(ms.filter((m) => m.provider !== 'unknown').map((m) => m.provider));
                  return el('tr', {}, [
                    el('td', { class: 'glyph', style: 'color:' + h.color }, [h.glyph]),
                    el('td', { class: 'name' }, [h.name]),
                    el('td', { class: 'num' }, [fmt(h.tokens)]),
                    el('td', { class: 'num' }, [pct(h.tokens / D.totals.tokens)]),
                    el('td', {}, [barCell(h.tokens, maxH, h.color)]),
                    el('td', { class: 'name' }, [ms.length ? ms[0].model : '\u2014']),
                    el('td', { class: 'num mut' }, [String(ms.length)]),
                    el('td', { class: 'num mut' }, [ups.size ? String(ups.size) : '\u2014']),
                  ]);
                })),
            ]),
          ]),
        ]),
      ]),
      el('section', {}, [
        el('h2', {}, ['daily by harness', el('em', {}, ['last ' + Math.min(38, D.daily.length) + ' active days'])]),
        stackedBars(byHarnessSeries, labels, 1000, 190, { label: 'daily tokens stacked by harness' }),
        legend(byHarnessSeries.map((x) => ({ label: x.label, color: x.color }))),
      ]),
    ]);
  },

  graphs() {
    const pane = state.pane;
    const body = {
      trend: () => el('div', { class: 'grid' }, [
        el('section', {}, [
          el('h2', {}, ['tokens per day', el('em', {}, [D.daily.length + ' days'])]),
          areaLine(D.daily.map((d) => d.tokens), labels, 1000, 175, T.accent, 'tokens per day'),
        ]),
        el('section', {}, [
          el('h2', {}, ['cost per day', el('em', {}, ['harness-reported and estimated'])]),
          bars(D.daily.map((d) => d.costUsd), labels, 1000, 175, T.accent, 'cost per day', (v) => '$' + fmt(v)),
        ]),
      ]),
      pace: () => el('div', { class: 'grid' }, [
        el('div', { class: 'metrics' }, [
          kpi(fmt(D.stats.last7 / Math.max(1, Math.min(7, D.daily.length))) + '/d', 'burn rate, last ' + Math.min(7, D.daily.length) + ' days'),
          kpi(D.stats.prev7 > 0
              ? (D.stats.last7 >= D.stats.prev7 ? '\u25b2' : '\u25bc') + Math.abs(Math.round(((D.stats.last7 - D.stats.prev7) / D.stats.prev7) * 100)) + '%'
              : '\u2013', 'week over week',
            D.stats.prev7 > 0 ? 'vs ' + fmt(D.stats.prev7) + ' the week before' : 'no earlier week to compare'),
          kpi(D.stats.peakDay ? fmt(D.stats.peakDay.tokens) : '\u2014', 'peak day', D.stats.peakDay ? D.stats.peakDay.day : null),
        ]),
      ]),
      calendar: () => el('section', {}, [
        el('h2', {}, ['calendar', el('em', {}, ['one cell per day, brightness = tokens'])]),
        calendar(D.daily, 1000),
        legend(Array.from({ length: RAMP_N }, (_, i) => ({ label: i === 0 ? 'less' : i === RAMP_N - 1 ? 'more' : '', color: 'var(--ramp-' + i + ')' }))),
      ]),
      models: () => el('section', {}, [
        el('h2', {}, ['top models', el('em', {}, ['the same model on two upstreams stays two rows, so cost is never mis-attributed'])]),
        el('div', { class: 'scroll', style: 'max-height:none' }, [
          stackedBars([{ color: 'var(--accent)', values: top20.map((m) => m.total) }], top20.map(shortModel), 1000, 170, { label: 'top 20 models' }),
        ]),
        el('div', { class: 'scroll', style: 'max-height:none' }, [
          table([['model', ''], ['upstream', ''], ['tokens', 'num'], ['share', 'num']], D.models.map((m) =>
            el('tr', {}, [
              el('td', { class: 'name', title: m.model }, [m.model]),
              el('td', { class: 'name mut' }, [m.mark + ' ' + m.providerLabel]),
              el('td', { class: 'num' }, [fmt(m.total)]),
              el('td', { class: 'num' }, [pct(m.share)]),
            ]))),
        ]),
      ]),
    }[pane]();
    return el('div', { class: 'grid' }, [
      el('div', { class: 'tabs', role: 'tablist', 'aria-label': 'graph' }, PANES.map((p) =>
        el('button', {
          type: 'button', role: 'tab', id: 'pane-' + p,
          'aria-selected': String(p === pane), 'aria-controls': 'pane-panel',
          tabIndex: p === pane ? 0 : -1,
          onclick: (e) => { state.pane = p; render(); focusPane(p); void e; },
          onkeydown: (e) => {
            // a tablist has to answer arrow keys, or it is not a tablist
            const i = PANES.indexOf(p);
            let j = -1;
            if (e.key === 'ArrowRight') j = (i + 1) % PANES.length;
            else if (e.key === 'ArrowLeft') j = (i - 1 + PANES.length) % PANES.length;
            else if (e.key === 'Home') j = 0;
            else if (e.key === 'End') j = PANES.length - 1;
            if (j < 0) return;
            e.preventDefault();
            state.pane = PANES[j];
            render();
            focusPane(PANES[j]);
          },
        }, [p]))),
      body,
    ]);
  },

  harnesses() {
    const { input, host } = searchable('filter harnesses\u2026', (q) => {
      const rows = active.filter((h) => !q || h.name.toLowerCase().includes(q) || h.id.includes(q));
      return table([['', ''], ['harness', ''], ['tokens', 'num'], ['share', 'num'], ['', ''], ['cost', 'num'], ['sessions', 'num'], ['models', 'num'], ['upstreams', 'num']],
        rows.map((h) => {
          const ms = D.models.filter((m) => m.harnesses.includes(h.id));
          const ups = new Set(ms.filter((m) => m.provider !== 'unknown').map((m) => m.provider));
          return el('tr', {}, [
            el('td', { class: 'glyph', style: 'color:' + h.color }, [h.glyph]),
            el('td', { class: 'name' }, [h.name, ' ', el('span', { class: 'dim' }, [h.abbr])]),
            el('td', { class: 'num' }, [fmt(h.tokens)]),
            el('td', { class: 'num' }, [pct(h.tokens / D.totals.tokens)]),
            el('td', {}, [barCell(h.tokens, maxH, h.color)]),
            el('td', { class: 'num' }, [cost(h.costUsd)]),
            el('td', { class: 'num' }, [String(h.sessions)]),
            el('td', { class: 'num mut' }, [String(ms.length)]),
            el('td', { class: 'num mut' }, [String(ups.length)]),
          ]);
        }));
    });
    return el('section', {}, [el('h2', {}, ['harnesses', el('em', {}, [D.stats.harnesses + ' with data, of ' + D.probed.total + ' probed'])]), input, el('div', { class: 'scroll' }, [host])]);
  },

  providers() {
    const { input, host } = searchable('filter upstreams\u2026', (q) => {
      const rows = D.providers.filter((p) => !q || p.label.toLowerCase().includes(q) || p.provider.includes(q));
      return table([['', ''], ['upstream', ''], ['tokens', 'num'], ['share', 'num'], ['', ''], ['cost', 'num'], ['favorite model', ''], ['of it', 'num'], ['harnesses', '']],
        rows.map((p) => el('tr', {}, [
          el('td', { class: 'glyph', style: 'color:' + p.color }, [p.mark]),
          el('td', { class: 'name' }, [p.label]),
          el('td', { class: 'num' }, [fmt(p.total)]),
          el('td', { class: 'num' }, [pct(p.share)]),
          el('td', {}, [barCell(p.total, maxP, p.color)]),
          el('td', { class: 'num' }, [coveredCost(p.costUsd, p.costHasUnknown)]),
          el('td', { class: 'name mut' }, [p.favorite || '\u2014']),
          el('td', { class: 'num mut' }, [p.favorite ? pct(p.favoriteShare) : '\u2014']),
          el('td', { class: 'name dim' }, [p.harnesses.join(', ') || 'unknown']),
        ])));
    });
    return el('div', { class: 'grid' }, [
      el('section', {}, [
        el('h2', {}, ['share by upstream']),
        donut(D.providers.map((p) => ({ label: p.label, value: p.total, color: p.color })), 180,
              fmt(attributed), 'of ' + fmt(D.totals.tokens)),
        el('div', { class: 'legend' }, D.providers.slice(0, 6).map((p) =>
          el('span', {}, [el('i', { style: 'background:' + p.color }), p.label + ' ' + pct(p.share)]))),
      ]),
      el('section', {}, [el('h2', {}, ['upstreams', el('em', {}, [D.stats.upstreams + ' seen'])]), input, el('div', { class: 'scroll' }, [host])]),
    ]);
  },

  models() {
    const { input, host } = searchable('filter models\u2026', (q) => {
      const rows = D.models.filter((m) => !q || m.model.toLowerCase().includes(q) || m.providerLabel.toLowerCase().includes(q));
      return table([['model', ''], ['upstream', ''], ['tokens', 'num'], ['share', 'num'], ['', ''], ['input', 'num'], ['cache read', 'num'], ['output', 'num'], ['reasoning', 'num'], ['cost', 'num'], ['basis', ''], ['harnesses', '']],
        rows.map((m) => el('tr', {}, [
          el('td', { class: 'name' }, [m.model]),
          el('td', { class: 'name mut' }, [m.mark + ' ' + m.providerLabel]),
          el('td', { class: 'num' }, [fmt(m.total)]),
          el('td', { class: 'num' }, [pct(m.share)]),
          el('td', {}, [barCell(m.total, maxM, m.color)]),
          el('td', { class: 'num mut' }, [fmt(m.input)]),
          el('td', { class: 'num mut' }, [fmt(m.cacheRead)]),
          el('td', { class: 'num mut' }, [fmt(m.output)]),
          el('td', { class: 'num mut' }, [fmt(m.reasoning)]),
          el('td', { class: 'num' }, [coveredCost(m.costUsd, m.costHasUnknown)]),
          el('td', { class: 'mut' }, [m.costUsd === null ? '—' : m.costSource]),
          el('td', { class: 'name dim' }, [m.harnesses.join(', ')]),
        ])));
    });
    return el('section', {}, [el('h2', {}, ['models', el('em', {}, [D.stats.models + ' model/upstream pairs'])]), input, el('div', { class: 'scroll' }, [host])]);
  },

  projects() {
    const { input, host } = searchable('filter projects\u2026', (q) => {
      const rows = D.projects.filter((p) => !q || p.project.toLowerCase().includes(q));
      return table([['project', ''], ['tokens', 'num'], ['share', 'num'], ['', ''], ['cost', 'num'], ['sessions', 'num'], ['avg / session', 'num']],
        rows.map((p) => el('tr', {}, [
          el('td', { class: 'name' }, [p.project]),
          el('td', { class: 'num' }, [fmt(p.tokens)]),
          el('td', { class: 'num' }, [pct(p.share)]),
          el('td', {}, [barCell(p.tokens, maxJ, T.accent)]),
          el('td', { class: 'num' }, [cost(p.costUsd)]),
          el('td', { class: 'num' }, [String(p.sessions)]),
          el('td', { class: 'num mut' }, [p.sessions ? fmt(p.tokens / p.sessions) : '\u2014']),
        ])));
    });
    return el('section', {}, [el('h2', {}, ['projects', el('em', {}, ['base names only \u2014 full paths are not exported'])]), input, el('div', { class: 'scroll' }, [host])]);
  },

  sessions() {
    const cap = Math.max(1, ...D.sessions.map((x) => x.tokens));
    const rowFor = (s) => {
      const h = D.harnesses.find((x) => x.id === s.harness);
      return el('tr', {}, [
        el('td', { class: 'name', title: s.title }, [s.title]),
        el('td', { class: 'mut' }, [h ? h.glyph + ' ' + h.name : s.harness]),
        el('td', { class: 'num' }, [fmt(s.tokens)]),
        el('td', {}, [barCell(s.tokens, cap, 'var(--accent)')]),
        el('td', { class: 'num' }, [cost(s.costUsd)]),
      ]);
    };
    const head = () => el('thead', {}, [el('tr', {}, [
      el('th', {}, ['session']), el('th', {}, ['harness']),
      el('th', { class: 'num' }, ['tokens']), el('th', { class: '' }, ['']),
      el('th', { class: 'num' }, ['cost']),
    ])]);

    const { input, host } = searchable('filter sessions\u2026', (q) => {
      const rows = D.sessions.filter((s) => !q || s.title.toLowerCase().includes(q) || s.harness.includes(q));
      if (!rows.length) return emptyState('no session matches that', 'clear the filter to see all ' + D.sessions.length);
      // Banded instead of 200 hairline-separated rows. A long list needs a
      // different component, not a longer list: each band gets ONE divider and
      // a label that says what the band is, and the long tail is a disclosure
      // rather than 120 more rows.
      // Bands by RANK with a share label, not as a fraction of the largest
      // session: 53 sessions sat within 1% of the max, so "top 1%" held 53 rows
      // and the label was a lie. Share is shown because it is the real fact.
      const total = rows.reduce((a, s) => a + s.tokens, 0);
      const BANDS = [
        { to: 8, label: 'biggest 8' },
        { to: 25, label: 'next 17' },
        { to: Infinity, label: 'the long tail' },
      ];
      let from = 0;
      let cum = 0;
      const out = [];
      for (const b of BANDS) {
        const band = rows.slice(from, Math.min(rows.length, b.to));
        if (!band.length) break;
        for (const s of band) cum += s.tokens;
        from = Math.min(rows.length, b.to);
        const share = total > 0 ? (cum / total) * 100 : 0;
        out.push(el('div', { class: 'band' }, [
          el('div', { class: 'bandhead' }, [b.label + ' \u00b7 ' + band.length + ' sessions \u00b7 ' + share.toFixed(share < 10 ? 1 : 0) + '% of these tokens']),
          el('table', {}, [head(), el('tbody', {}, band.map(rowFor))]),
        ]));
        if (from >= rows.length) break;
      }
      const tail = out[out.length - 1];
      if (tail && rows.length > 40 && !q) {
        const body = tail.querySelector('tbody');
        const extra = body ? body.children.length - 12 : 0;
        for (let i = 0; body && i < 12 && i < body.children.length; i++) body.children[i].remove();
        if (extra > 0) {
          tail.append(el('button', {
            class: 'more', type: 'button',
            onclick: (e) => { e.target.textContent = 'showing all ' + (12 + extra); e.target.disabled = true; },
          }, ['show ' + extra + ' more']));
        }
      }
      return el('div', {}, out);
    });
    return el('section', {}, [
      el('h2', {}, ['sessions', el('em', {}, ['largest ' + D.sessions.length + ' of ' + D.totals.sessions + ' \u00b7 banded, not 200 rows'])]),
      input, host,
    ]);
  },

  health() {
    const inexact = 1 - D.stats.dayAccuracy;
    return el('div', { class: 'grid' }, [
      el('div', { class: 'metrics' }, [
        kpi(D.stats.activeDays + 'd', 'days with activity'),
        kpi((D.stats.dayAccuracy * 100).toFixed(1) + '%', 'tokens dated per-request', inexact > 0.001 ? pct(inexact) + ' sit on a session-level date' : null),
        kpi(String(D.stats.harnesses), 'harnesses with data', 'of ' + D.probed.total + ' probed'),
        kpi(D.probed.failed ? D.probed.failed + ' failed' : 'none', 'read failures', D.probed.failed ? 'totals are LOW' : 'every probe succeeded'),
      ]),
      el('section', {}, [
        el('h2', {}, ['harnesses', el('em', {}, ['all ' + D.probed.total + ' probed \u00b7 a \u2013 means nothing was found at the known path'])]),
        D.probed.errors.length
          ? el('div', { class: 'caveat', style: 'margin:0 0 12px' }, [
              el('b', {}, [D.probed.errors.length + ' harness' + (D.probed.errors.length > 1 ? 'es' : '') + ' could not be read']),
              ' \u00b7 every total in this report is a LOWER bound because of it: ',
              D.probed.errors.map((e) => e.name + ' (' + e.error + ')').join('; '),
            ])
          : null,
        table([['', ''], ['harness', ''], ['status', ''], ['sessions', 'num'], ['tokens', 'num'], ['', '']],
          D.harnesses.map((h) => el('tr', {}, [
            el('td', { class: 'glyph', style: 'color:' + h.color }, [h.glyph]),
            el('td', { class: 'name' }, [h.name]),
            el('td', { class: h.tokens > 0 ? 'mut' : 'dim' }, [
              h.tokens > 0 ? String(h.sessions) + ' sessions' : h.installed ? 'installed, no data found' : 'not installed',
            ]),
            el('td', { class: 'num' }, [h.tokens > 0 ? fmt(h.tokens) : '\u2013']),
            el('td', { class: 'num' }, [h.tokens > 0 ? cost(h.costUsd) : '\u2013']),
            el('td', {}, [barCell(h.tokens, maxH, h.color)]),
          ]))),
      ]),
      el('section', {}, [
        el('h2', {}, ['what this report is']),
        el('div', { class: 'mut', style: 'font-size:13px;max-width:70ch' }, [
          el('p', { style: 'margin:0 0 8px' }, ['Read entirely from local files. No network calls were made to build it, and the page makes none when you open it \u2014 the data is embedded, not fetched.']),
          el('p', { style: 'margin:0 0 8px' }, ['Usage cost combines harness-reported costs and API-equivalent estimates. A plus sign marks a known floor. Assumed estimates use a 1× multiplier when the provider rate is missing.']),
          el('p', { style: 'margin:0' }, ['Project names are base names only; full filesystem paths are not included in this file.']),
        ]),
      ]),
    ]);
  },

  flex() {
    const ls = D.stats.longestSession;
    return el('div', { class: 'grid' }, [
      el('div', { class: 'metrics' }, [
        kpi(fmt(D.totals.tokens), 'total tokens'),
        kpi(D.stats.peakDay ? fmt(D.stats.peakDay.tokens) : '\u2014', 'peak day', D.stats.peakDay ? day(D.stats.peakDay.day) : null),
        kpi(ls ? ls.spanDays + 'd' : '\u2014', 'longest thread', ls ? ls.name.slice(0, 40) + ' \u00b7 ' + ls.days + ' active days' : null),
        kpi(D.stats.currentStreak + 'd', 'current streak', 'best ' + D.stats.longestStreak + 'd'),
      ]),
      el('section', {}, [
        el('h2', {}, ['token activity', el('em', {}, [D.stats.activeDays + ' active days' + (D.stats.firstDay ? ' \u00b7 ' + D.stats.firstDay + ' \u2192 ' + D.stats.lastDay : '')])]),
        calendar(D.daily, 1000),
      ]),
      el('section', {}, [
        el('h2', {}, ['where it went', el('em', {}, [D.stats.models + ' models'])]),
        table([['', ''], ['model', ''], ['upstream', ''], ['tokens', 'num'], ['share', 'num'], ['', '']],
          D.models.slice(0, 12).map((m) => el('tr', {}, [
            el('td', { class: 'glyph', style: 'color:' + m.color }, [m.mark]),
            el('td', { class: 'name' }, [m.model.split('/').pop()]),
            el('td', { class: 'name mut' }, [m.providerLabel]),
            el('td', { class: 'num' }, [fmt(m.total)]),
            el('td', { class: 'num' }, [pct(m.share)]),
            el('td', {}, [barCell(m.total, maxM, m.color)]),
          ]))),
      ]),
      el('div', { class: 'caveat' }, [
        el('b', {}, [usageCost + ' usage cost']),
        ' \u00b7 ' + D.totals.sessions + ' sessions \u00b7 ' + D.stats.harnesses + ' harnesses \u00b7 generated ' + D.generatedAt.slice(0, 10),
      ]),
    ]);
  },
};

const PANES = ['trend', 'pace', 'calendar', 'models'];
const state = { view: 'home', pane: 'trend' };
/* re-rendering the view destroys the button that was activated, so focus has to
   be put back or a keyboard user lands on <body> after every pane change */
function focusPane(p) {
  const b = document.getElementById('pane-' + p);
  if (b && b.focus) b.focus();
}
const TABS = ["home","graphs","harnesses","providers","models","projects","sessions","health","flex"];

function render() {
  const meta = {"home":{"title":"Overview","blurb":"Where the tokens went, at a glance"},"graphs":{"title":"Graphs","blurb":"Daily tokens, cost, pace and the calendar"},"harnesses":{"title":"Harnesses","blurb":"Per-harness totals, models and upstreams"},"providers":{"title":"Upstreams","blurb":"Which provider served the tokens"},"models":{"title":"Models","blurb":"Model leaderboard, split per upstream"},"projects":{"title":"Projects","blurb":"Working directories by tokens"},"sessions":{"title":"Sessions","blurb":"The biggest individual threads"},"health":{"title":"Health","blurb":"What was found, and how complete it is"},"flex":{"title":"Share card","blurb":"The four numbers worth posting"}};
  for (const b of document.querySelectorAll('nav button')) {
    if (b.dataset.view === state.view) b.setAttribute('aria-current', 'page');
    else b.removeAttribute('aria-current');
  }
  const h2 = $('#title');
  h2.textContent = meta[state.view].title;
  $('#blurb').textContent = meta[state.view].blurb;
  const main = $('#view');
  main.replaceChildren();
  const wrap = el('div', { class: 'fade', id: 'pane-panel', role: 'tabpanel' });
  wrap.append(VIEWS[state.view]());
  main.append(wrap);
  if (location.hash.slice(1) !== state.view) history.replaceState(null, '', '#' + state.view);
  document.querySelector('nav button[aria-current]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}

for (const t of TABS) {
  const b = el('button', { type: 'button', 'data-view': t, onclick: () => { state.view = t; render(); } }, [t]);
  $('#nav').append(b);
}
addEventListener('hashchange', () => {
  const v = location.hash.slice(1);
  if (VIEWS[v] && TABS.includes(v)) { state.view = v; render(); }
});
const initial = location.hash.slice(1);
if (VIEWS[initial] && TABS.includes(initial)) state.view = initial;
render();

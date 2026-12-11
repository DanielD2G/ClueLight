// ClueLight: checks ClueLight's colours (src/styles/cluelight-theme.css) as they land over
// Rubylight's tokens (src/styles/tokens.css): the contrast pairs Tokens.test.mjs checks, the two
// dark blocks kept equal, only colour tokens set, and no Rubylight accent left in either theme.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (name) =>
  readFileSync(new URL(`./src/styles/${name}`, import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const tokensCss = read('tokens.css');
const themeCss = read('cluelight-theme.css');

function block(css, selector, from = 0) {
  const start = css.indexOf(selector + ' {', from);
  assert.notEqual(start, -1, `no ${selector} block`);
  const body = css.slice(start + selector.length + 2, css.indexOf('}', start));
  return Object.fromEntries([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map(([, name, value]) => [name, value.trim()]));
}
const blocks = (css) => ({
  light: block(css, ':root'),
  dark: block(css, ":root[data-theme='dark']"),
  systemDark: block(css, ":root[data-theme='system']", css.indexOf('prefers-color-scheme: dark')),
});
const base = blocks(tokensCss);
const ours = blocks(themeCss);
const light = { ...base.light, ...ours.light };
const dark = { ...light, ...base.dark, ...ours.dark };
const themes = { light, dark };

function luminance(hex) {
  assert.match(hex, /^#[0-9a-f]{6}$/i, `${hex} is not a #rrggbb colour`);
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(theme, fg, bg) {
  const [a, b] = [luminance(theme[fg]), luminance(theme[bg])];
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

// The pairs Tokens.test.mjs checks.
const surfaces = ['--bg', '--panel', '--panel-raised', '--sunken', '--field'];
const tints = ['--accent-soft', '--ok-soft', '--warn-soft', '--danger-soft'];
const textPairs = [
  ...['--ink', '--ink-2', '--muted'].flatMap((fg) => [...surfaces, ...tints].map((bg) => [fg, bg])),
  ...['--ok', '--warn', '--danger', '--accent-text', '--live'].flatMap((fg) => surfaces.map((bg) => [fg, bg])),
  ['--ok', '--ok-soft'], ['--warn', '--warn-soft'], ['--danger', '--danger-soft'], ['--accent-text', '--accent-soft'],
  ['--accent-ink', '--accent'], ['--accent-ink', '--accent-strong'], ['--brand-ink', '--brand'],
  ...['--media-ink', '--media-ink-2', '--media-idle', '--media-accent-text', '--media-danger']
    .flatMap((fg) => ['--media-bg', '--media-panel', '--media-panel-raised'].map((bg) => [fg, bg])),
  ['--media-accent-ink', '--media-accent'], ['--media-accent-ink', '--media-accent-strong'],
  ['--qr-ink', '--qr-paper'],
];
const uiPairs = [
  ...surfaces.map((bg) => ['--focus', bg]),
  ...surfaces.map((bg) => ['--muted', bg]),
  ['--accent', '--panel'], ['--accent', '--bg'],
  ...['--media-ok', '--media-warn', '--media-focus', '--media-accent',
    '--media-viz-1', '--media-viz-2', '--media-viz-3', '--media-viz-4']
    .flatMap((fg) => ['--media-bg', '--media-panel'].map((bg) => [fg, bg])),
];

for (const [name, theme] of Object.entries(themes)) {
  test(`ClueLight's ${name} theme text meets 4.5:1 on every surface it is drawn on`, () => {
    const failures = textPairs.map(([fg, bg]) => [fg, bg, contrast(theme, fg, bg)]).filter(([, , ratio]) => ratio < 4.5);
    assert.deepEqual(failures.map(([fg, bg, ratio]) => `${fg} on ${bg}: ${ratio.toFixed(2)}`), []);
  });
  test(`ClueLight's ${name} theme focus rings and control outlines meet 3:1`, () => {
    const failures = uiPairs.map(([fg, bg]) => [fg, bg, contrast(theme, fg, bg)]).filter(([, , ratio]) => ratio < 3);
    assert.deepEqual(failures.map(([fg, bg, ratio]) => `${fg} on ${bg}: ${ratio.toFixed(2)}`), []);
  });
}

test("ClueLight's system dark theme is the same as its chosen dark theme", () => {
  assert.deepEqual(ours.systemDark, ours.dark);
});

test('the ClueLight theme sets only colour tokens that tokens.css has', () => {
  for (const [selector, values] of Object.entries(ours)) {
    const known = selector === 'light' ? base.light : base[selector];
    for (const [name, value] of Object.entries(values)) {
      assert.ok(name in known, `${name} (${selector}) is not in tokens.css any more`);
      assert.match(value, /#[0-9a-f]{6}\b|rgb\(/i, `${name} (${selector}) is not a colour`);
    }
  }
});

test("no Rubylight accent is left: every accent and brand token is ClueLight's", () => {
  const accent = /^--(?:accent|brand|focus$|shadow-accent|wash-accent|media-(?:accent|focus|glow|viz))/;
  for (const selector of ['light', 'dark', 'systemDark']) {
    const left = Object.keys(base[selector]).filter((name) => accent.test(name) && !(name in ours[selector]));
    assert.deepEqual(left, [], `tokens.css ${selector} accent tokens the ClueLight theme does not set`);
  }
});

test("the palette is ClueLight's Graphite and its app icon's", () => {
  assert.deepEqual([dark['--bg'], dark['--panel'], dark['--accent'], dark['--ink']], ['#0a0b0d', '#121417', '#1a9fff', '#f2f4f7']);
  assert.deepEqual([light['--brand'], light['--brand-ink'], dark['--brand'], dark['--brand-ink']], ['#0f1720', '#1a9fff', '#0f1720', '#1a9fff']);
});

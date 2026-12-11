// ClueHost: the places a user sees on every visit (the page title, the header, sign-in,
// first-run setup, browser play, and the restart, quit and update prompts) name the product
// from src/lib/cluehost.ts. An upstream merge that brings "Rubylight" back to one of them fails
// here. Other console text still says "Rubylight" on purpose (docs/rubylight-base.md).
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const read = (name) => readFile(new URL(`./${name}`, import.meta.url), 'utf8');

/** The covered files, each with the module path it imports PRODUCT from. */
const COVERED = {
  'src/App.svelte': './lib/cluehost',
  'src/components/AuthLayout.svelte': '../lib/cluehost',
  'src/pages/Login.svelte': '../lib/cluehost',
  'src/pages/Setup.svelte': '../lib/cluehost',
  'src/guest/GuestJoinCard.svelte': '../lib/cluehost',
  'src/play/Play.svelte': '../lib/cluehost',
  'src/play/PlayLaunchCurtain.svelte': '../lib/cluehost',
  'src/play/PlayLibrary.svelte': '../lib/cluehost',
  'src/play/PlayPairCard.svelte': '../lib/cluehost',
  'src/components/maintenance/host.ts': '../../lib/cluehost',
  'src/components/maintenance/HostPanel.svelte': '../../lib/cluehost',
  'src/components/maintenance/UpdatesPanel.svelte': '../../lib/cluehost',
  'src/components/settings/settings-page.ts': '../../lib/cluehost',
  'src/components/settings/SaveBar.svelte': '../../lib/cluehost',
  'src/pages/Settings.svelte': '../lib/cluehost',
  'src/pages/SettingsHome.svelte': '../lib/cluehost',
  'src/components/QuickSwitcher.svelte': '../lib/cluehost',
  'src/lib/quick-switch.ts': './cluehost',
  'src/pages/Troubleshoot.svelte': '../lib/cluehost',
};

/** The code of a file without its comments, which may still speak of the upstream project. */
function code(text) {
  return text
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .split(/\r?\n/)
    .filter((line) => !/^\s*\/\//.test(line))
    .join('\n');
}

test('the product name is ClueHost', async () => {
  const source = await read('src/lib/cluehost.ts');
  assert.equal(/export const PRODUCT = '([^']+)';/.exec(source)?.[1], 'ClueHost');
});

test('the page title names ClueHost', async () => {
  const html = await read('index.html');
  assert.match(html, /<title>ClueHost<\/title>/);
  assert.doesNotMatch(code(html), /Rubylight/);
});

test('the places a user sees on every visit name the product from cluehost.ts', async () => {
  for (const [name, module] of Object.entries(COVERED)) {
    const text = await read(name);
    assert.ok(text.includes(`import { PRODUCT } from '${module}';`), `${name} imports PRODUCT`);
    const left = code(text)
      .split('\n')
      .filter((line) => line.includes('Rubylight'));
    assert.deepEqual(left, [], `${name} names Rubylight where it should use PRODUCT`);
  }
});

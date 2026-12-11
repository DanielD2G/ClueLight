// ClueLight: the places a user sees on every visit (the page title, the header, sign-in,
// first-run setup, browser play, and the restart, quit and update prompts) name the product
// from src/lib/cluelight.ts. An upstream merge that brings "Rubylight" back to one of them fails
// here. Other console text still says "Rubylight" on purpose (cluelight/docs/branding.md).
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const read = (name) => readFile(new URL(`./${name}`, import.meta.url), 'utf8');

/** The covered files, each with the module path it imports PRODUCT from. */
const COVERED = {
  'src/App.svelte': './lib/cluelight',
  'src/components/AuthLayout.svelte': '../lib/cluelight',
  'src/pages/Login.svelte': '../lib/cluelight',
  'src/pages/Setup.svelte': '../lib/cluelight',
  'src/guest/GuestJoinCard.svelte': '../lib/cluelight',
  'src/play/Play.svelte': '../lib/cluelight',
  'src/play/PlayLaunchCurtain.svelte': '../lib/cluelight',
  'src/play/PlayLibrary.svelte': '../lib/cluelight',
  'src/play/PlayPairCard.svelte': '../lib/cluelight',
  'src/components/maintenance/host.ts': '../../lib/cluelight',
  'src/components/maintenance/HostPanel.svelte': '../../lib/cluelight',
  'src/components/maintenance/UpdatesPanel.svelte': '../../lib/cluelight',
  'src/components/settings/settings-page.ts': '../../lib/cluelight',
  'src/components/settings/SaveBar.svelte': '../../lib/cluelight',
  'src/pages/Settings.svelte': '../lib/cluelight',
  'src/pages/SettingsHome.svelte': '../lib/cluelight',
  'src/components/QuickSwitcher.svelte': '../lib/cluelight',
  'src/lib/quick-switch.ts': './cluelight',
  'src/pages/Troubleshoot.svelte': '../lib/cluelight',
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

test('the product name is ClueLight', async () => {
  const source = await read('src/lib/cluelight.ts');
  assert.equal(/export const PRODUCT = '([^']+)';/.exec(source)?.[1], 'ClueLight');
});

test('the page title names ClueLight', async () => {
  const html = await read('index.html');
  assert.match(html, /<title>ClueLight<\/title>/);
  assert.doesNotMatch(code(html), /Rubylight/);
});

test('the places a user sees on every visit name the product from cluelight.ts', async () => {
  for (const [name, module] of Object.entries(COVERED)) {
    const text = await read(name);
    assert.ok(text.includes(`import { PRODUCT } from '${module}';`), `${name} imports PRODUCT`);
    const left = code(text)
      .split('\n')
      .filter((line) => line.includes('Rubylight'));
    assert.deepEqual(left, [], `${name} names Rubylight where it should use PRODUCT`);
  }
});

// ClueLight: a build without a release source installs no updates (host/stream/src/cluelight_updates.rs).
// The Updates panel then shows the host's reason, `updates_unavailable`, ahead of Rubylight's own
// status, and offers no Check now or Install. An upstream merge that reorders the panel fails here.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const read = (name) => readFile(new URL(`./${name}`, import.meta.url), 'utf8');

test('the Updates panel shows why this build installs no updates, before anything else', async () => {
  const panel = await read('src/components/maintenance/UpdatesPanel.svelte');
  const markup = panel.slice(panel.indexOf('</script>'));
  const unavailable = markup.indexOf('{#if updates?.updates_unavailable}');
  const regular = markup.indexOf('{:else if updates}');
  assert.ok(unavailable > 0, 'the panel has no branch for updates_unavailable');
  assert.ok(regular > unavailable, "Rubylight's status must come after the unavailable branch");
  const branch = markup.slice(unavailable, regular);
  assert.match(branch, /\{updates\.updates_unavailable\}/);
  assert.doesNotMatch(branch, /<Button\b/, 'nothing to check or install without a release source');
});

test('the console reads the reason the host reports', async () => {
  const types = await read('src/lib/api/types-network.ts');
  assert.match(types, /updates_unavailable\?: string \| null;/);
});

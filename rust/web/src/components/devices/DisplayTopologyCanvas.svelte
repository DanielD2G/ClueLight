<script lang="ts">
  /**
   * The display map: each display the host lists, drawn where it sits on the Windows desktop,
   * with its mode, scale, HDR and role in the list beside it.
   *
   * When `editable` is true and Windows reports spatial coordinates for multiple displays,
   * tiles can be dragged with a pointer or nudged with arrow keys, with snapping, overlap
   * prevention, Apply, and Reset.
   */
  import Badge from '../Badge.svelte';
  import Button from '../Button.svelte';
  import EmptyState from '../EmptyState.svelte';
  import LoadState from '../LoadState.svelte';
  import Skeleton from '../Skeleton.svelte';
  import { confirm } from '../../lib/feedback.svelte';
  import type { ArrangeDisplayItem, DisplayDevice } from '../../lib/api';
  import {
    applyBoxesToDisplays,
    arrangementChanged,
    boxesFromDisplays,
    describe,
    normalizeOrigin,
    NUDGE_COARSE_PX,
    NUDGE_STEP_PX,
    nudgeBox,
    setPrimaryBox,
    snapBox,
    toArrangePayload,
    topology,
    validateBoxes,
    type LayoutBox,
    type Tile,
  } from './display-topology';

  let {
    displays,
    error = '',
    onretry,
    target,
    targetLabel = 'Streams here',
    editable = false,
    onapply,
  }: {
    /** `null` while the list loads. */
    displays: readonly DisplayDevice[] | null;
    error?: string;
    onretry?: () => Promise<void>;
    /** The display a stream is set to use: its id or its Windows name. */
    target?: string;
    targetLabel?: string;
    /** Enable interactive drag-and-drop and keyboard arrangement. */
    editable?: boolean;
    /** Persist the arranged display coordinates via the host API. */
    onapply?: (displays: ArrangeDisplayItem[]) => Promise<void>;
  } = $props();

  const initialBoxes = $derived(displays ? boxesFromDisplays(displays) : null);
  let draftBoxes = $state<LayoutBox[] | null>(null);
  let selected = $state('');
  let lit = $state('');
  let applying = $state(false);
  let announcement = $state('');
  let mapEl = $state<HTMLDivElement>();

  interface DragSession {
    id: string;
    pointerId: number;
    startClientX: number;
    startClientY: number;
    startBoxX: number;
    startBoxY: number;
    pxPerCssX: number;
    pxPerCssY: number;
    baseBoxes: LayoutBox[];
  }
  let drag = $state<DragSession | null>(null);

  // Drop stale local draft when the host display list changes (connect/disconnect/refresh).
  const initialSignature = $derived(
    initialBoxes ? initialBoxes.map((b) => `${b.id}:${b.x},${b.y},${b.width}x${b.height},${b.primary ? 1 : 0}`).join('|') : '',
  );
  let lastSignature = '';
  $effect(() => {
    if (initialSignature !== lastSignature) {
      lastSignature = initialSignature;
      draftBoxes = null;
      drag = null;
      announcement = '';
    }
  });

  const activeBoxes = $derived(draftBoxes ?? initialBoxes);
  const canArrange = $derived(Boolean(editable && onapply && initialBoxes && initialBoxes.length > 1));
  const previewDisplays = $derived(
    displays && draftBoxes ? applyBoxesToDisplays(displays, draftBoxes) : displays,
  );
  const map = $derived(previewDisplays ? topology(previewDisplays, target) : null);
  const dirty = $derived(Boolean(initialBoxes && draftBoxes && arrangementChanged(initialBoxes, draftBoxes)));
  const validationError = $derived(activeBoxes && dirty ? validateBoxes(normalizeOrigin(activeBoxes)) : null);
  const selectedTile = $derived(map?.tiles.find((t) => t.id === selected) ?? null);

  function ensureDraft(): LayoutBox[] | null {
    if (!activeBoxes) return null;
    return activeBoxes.map((b) => ({ ...b }));
  }

  function startDrag(event: PointerEvent, tile: Tile) {
    if (!canArrange || applying || event.button !== 0 || !mapEl || !map) return;
    const boxes = ensureDraft();
    if (!boxes) return;
    const box = boxes.find((b) => b.id === tile.id);
    if (!box) return;
    const rect = mapEl.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
    selected = tile.id;
    lit = tile.id;
    drag = {
      id: tile.id,
      pointerId: event.pointerId,
      startClientX: event.clientX,
      startClientY: event.clientY,
      startBoxX: box.x,
      startBoxY: box.y,
      pxPerCssX: map.bounds.spanX / rect.width,
      pxPerCssY: map.bounds.spanY / rect.height,
      baseBoxes: boxes,
    };
  }

  function moveDrag(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const dx = (event.clientX - drag.startClientX) * drag.pxPerCssX;
    const dy = (event.clientY - drag.startClientY) * drag.pxPerCssY;
    const snapped = snapBox(drag.id, drag.startBoxX + dx, drag.startBoxY + dy, drag.baseBoxes);
    draftBoxes = drag.baseBoxes.map((b) => (b.id === drag!.id ? { ...b, x: snapped.x, y: snapped.y } : { ...b }));
  }

  function endDrag(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const movedId = drag.id;
    drag = null;
    if (draftBoxes) {
      draftBoxes = normalizeOrigin(draftBoxes);
      const box = draftBoxes.find((b) => b.id === movedId);
      const tile = map?.tiles.find((t) => t.id === movedId);
      if (box && tile) {
        announcement = `${tile.name} moved to ${box.x}, ${box.y}.`;
      }
    }
  }

  function handleTileKeydown(event: KeyboardEvent, tile: Tile) {
    if (!canArrange || applying) return;
    const step = event.shiftKey ? NUDGE_COARSE_PX : NUDGE_STEP_PX;
    let dx = 0;
    let dy = 0;
    if (event.key === 'ArrowLeft') dx = -step;
    else if (event.key === 'ArrowRight') dx = step;
    else if (event.key === 'ArrowUp') dy = -step;
    else if (event.key === 'ArrowDown') dy = step;
    else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      selected = tile.id;
      return;
    } else if (event.key === 'Escape') {
      if (dirty) void confirmReset();
      return;
    } else {
      return;
    }
    event.preventDefault();
    const boxes = ensureDraft();
    if (!boxes) return;
    selected = tile.id;
    lit = tile.id;
    const next = nudgeBox(tile.id, dx, dy, boxes);
    draftBoxes = next;
    const moved = next.find((b) => b.id === tile.id);
    if (moved) {
      announcement = `${tile.name} nudged to ${moved.x}, ${moved.y}.`;
    }
  }

  function makePrimary(id: string) {
    if (!canArrange || applying) return;
    const boxes = ensureDraft();
    if (!boxes) return;
    draftBoxes = setPrimaryBox(boxes, id);
    const tile = map?.tiles.find((t) => t.id === id);
    if (tile) announcement = `${tile.name} will be the primary display. Apply the arrangement to keep this change.`;
  }

  function reset() {
    draftBoxes = null;
    drag = null;
    announcement = 'Display arrangement reset.';
  }

  /** Reset asks first when the arrangement moved: Escape and the Reset button both land here. */
  async function confirmReset() {
    if (!dirty) return;
    const ok = await confirm({
      title: 'Reset the display arrangement?',
      message: 'Your unsaved moves and the primary-display choice are lost. Rubylight keeps the arrangement it has now.',
      confirm: 'Reset',
      danger: true,
    });
    if (ok) reset();
  }

  async function apply() {
    if (!canArrange || !onapply || !activeBoxes || !dirty || validationError || applying) return;
    applying = true;
    try {
      await onapply(toArrangePayload(activeBoxes));
      draftBoxes = null;
      announcement = 'Display arrangement applied.';
    } finally {
      applying = false;
    }
  }
</script>

<div class="topology">
  {#if !map}
    {#if error && onretry}
      <LoadState {error} what="the displays" {onretry} />
    {:else if error}
      <p class="note" role="status">The displays could not be read: {error}</p>
    {:else}
      <div class="loading"><Skeleton shape="block" height="140px" label="Loading the displays" /></div>
    {/if}
  {:else if !map.tiles.length}
    <EmptyState icon="monitor" title="No display is connected">
      Rubylight creates a virtual display when a device starts a stream, if virtual displays are on.
    </EmptyState>
  {:else}
    {#if error}
      <p class="note" role="status">This may be out of date; the displays could not be read again: {error}</p>
    {/if}
    <div class="stage" class:editable={canArrange}>
      <div
        bind:this={mapEl}
        class="map"
        class:row={!map.spatial}
        style:--ratio={map.ratio}
        role={canArrange ? 'group' : undefined}
        aria-label={canArrange ? 'Interactive display arrangement' : undefined}
        aria-hidden={canArrange ? undefined : 'true'}
      >
        {#each map.tiles as tile (tile.id)}
          {#if canArrange}
            <div
              class="tile interactive"
              class:primary={tile.primary}
              class:virtual={tile.virtual}
              class:target={tile.target}
              class:lit={lit === tile.id || selected === tile.id}
              class:selected={selected === tile.id}
              class:dragging={drag?.id === tile.id}
              role="button"
              tabindex="0"
              aria-roledescription="movable display"
              aria-pressed={selected === tile.id}
              aria-label={`${tile.name}, position ${tile.x}, ${tile.y}${tile.primary ? ', primary' : ''}. Drag or use arrow keys to move.`}
              style:left="{tile.left}%"
              style:top="{tile.top}%"
              style:width="{tile.width}%"
              style:height="{tile.height}%"
              onpointerdown={(event) => startDrag(event, tile)}
              onpointermove={moveDrag}
              onpointerup={endDrag}
              onpointercancel={endDrag}
              onpointerenter={() => (lit = tile.id)}
              onpointerleave={() => { if (!drag) lit = ''; }}
              onfocus={() => { selected = tile.id; lit = tile.id; }}
              onblur={() => { if (lit === tile.id && !drag) lit = ''; }}
              onkeydown={(event) => handleTileKeydown(event, tile)}
            >
              <span class="screen">
                <span class="number">{tile.index}</span>
                {#if tile.primary}<span class="star">★</span>{/if}
              </span>
            </div>
          {:else}
            <div
              class="tile"
              class:primary={tile.primary}
              class:virtual={tile.virtual}
              class:target={tile.target}
              class:lit={lit === tile.id}
              style:left="{tile.left}%"
              style:top="{tile.top}%"
              style:width="{tile.width}%"
              style:height="{tile.height}%"
            >
              <span class="screen">
                <span class="number">{tile.index}</span>
                {#if tile.primary}<span class="star">★</span>{/if}
              </span>
            </div>
          {/if}
        {/each}
      </div>
    </div>
    {#if canArrange}
      <div class="toolbar">
        <div class="toolbar-actions">
          <Button
            size="sm"
            variant="primary"
            busy={applying}
            disabled={!dirty || applying || Boolean(validationError)}
            onclick={apply}
          >
            Apply arrangement
          </Button>
          <Button size="sm" disabled={!dirty || applying} onclick={confirmReset}>Reset</Button>
          {#if selectedTile && !selectedTile.primary}
            <Button size="sm" variant="ghost" disabled={applying} onclick={() => makePrimary(selectedTile.id)}>
              Make {selectedTile.name} primary
            </Button>
          {/if}
        </div>
        {#if validationError}
          <p class="note error" role="alert">{validationError}</p>
        {:else if announcement}
          <p class="note" role="status" aria-live="polite">{announcement}</p>
        {/if}
      </div>
    {/if}
    <ul class="list" aria-label="Displays">
      {#each map.tiles as tile (tile.id)}
        <!-- One tab stop per display: while arranging, the tile is it and the row only describes it. -->
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <li
          tabindex={canArrange ? -1 : 0}
          class:lit={lit === tile.id || selected === tile.id}
          class:target={tile.target}
          onpointerenter={() => (lit = tile.id)}
          onpointerleave={() => (lit = '')}
          onfocus={() => { lit = tile.id; if (canArrange) selected = tile.id; }}
          onblur={() => { if (lit === tile.id) lit = ''; }}
        >
          <span class="number" aria-hidden="true">{tile.index}</span>
          <span class="who">
            <span class="name">{tile.name}</span>
            <span class="facts">
              {#if tile.mode}<span class="mode">{tile.mode}</span>{/if}
              {#if map.spatial}<span class="coords">({tile.x}, {tile.y})</span>{/if}
              {#if tile.place && !tile.primary}<span>{tile.place}</span>{/if}
            </span>
            <span class="visually-hidden">{describe(tile)}</span>
          </span>
          <span class="pills" aria-hidden="true">
            {#if tile.target}<Badge tone="accent">{targetLabel}</Badge>{/if}
            {#if tile.primary}<Badge>Primary ★</Badge>{/if}
            {#if tile.scale}<Badge>{tile.scale}</Badge>{/if}
            {#if tile.hdr}<Badge tone={tile.hdr === 'on' ? 'ok' : 'neutral'}>HDR {tile.hdr}</Badge>{/if}
            <Badge>{tile.virtual ? 'Virtual' : 'Physical'}</Badge>
          </span>
        </li>
      {/each}
    </ul>
    <p class="note">
      {#if canArrange}
        Drag displays or focus one and press arrow keys (Shift for larger steps) to arrange them, then click Apply arrangement. Escape asks before resetting your unsaved moves.
      {:else if map.spatial}
        Drawn as Windows arranges the displays. To move one, use Windows’ display settings.
      {:else}
        Windows did not report where these displays sit, so they are listed in order.
      {/if}
    </p>
  {/if}
</div>

<style>
  .topology {
    display: grid;
    gap: var(--space-3);
    min-width: 0;
  }
  .stage {
    display: grid;
    place-items: center;
    padding: var(--space-5) var(--space-4);
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--sunken);
    box-shadow: var(--edge);
    min-width: 0;
  }
  .stage.editable {
    touch-action: none;
    user-select: none;
  }
  /* As wide as the panel allows, never taller than 200 px: the ratio is the desktop's own. */
  .map {
    position: relative;
    width: min(100%, calc(200px * var(--ratio)));
    aspect-ratio: var(--ratio);
  }
  .map.row {
    width: min(100%, calc(96px * var(--ratio)));
  }
  .tile {
    position: absolute;
    display: grid;
    padding: 2px;
    min-width: 0;
  }
  .tile.interactive {
    cursor: grab;
    touch-action: none;
  }
  .tile.interactive:focus-visible {
    outline: none;
  }
  .tile.interactive:focus-visible .screen {
    outline: var(--focus-width) solid var(--focus);
    outline-offset: 1px;
  }
  .tile.dragging {
    cursor: grabbing;
    z-index: var(--z-sticky);
  }
  .tile.dragging .screen {
    border-color: var(--accent);
    box-shadow: var(--shadow-raised);
  }
  .screen {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--space-1);
    min-width: 0;
    overflow: hidden;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    background: var(--panel);
    box-shadow: var(--shadow);
    color: var(--ink-2);
    font-size: var(--text-md);
    font-weight: var(--weight-semibold);
    font-variant-numeric: tabular-nums;
    transition:
      border-color var(--duration-fast) var(--ease-standard),
      background-color var(--duration-fast) var(--ease-standard);
  }
  .tile.primary .screen {
    color: var(--ink);
  }
  .tile.virtual .screen {
    border-style: dashed;
  }
  .tile.target .screen {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .tile.lit .screen,
  .tile.selected .screen {
    border-color: var(--accent);
  }
  .star {
    font-size: var(--text-xs);
    color: var(--accent-text);
  }
  .toolbar {
    display: grid;
    gap: var(--space-2);
  }
  .toolbar-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
  }
  .note.error {
    color: var(--danger);
  }
  .list {
    display: grid;
    margin: 0;
    padding: 0;
    list-style: none;
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--panel);
    min-width: 0;
  }
  li {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--space-3);
    padding: var(--space-3) var(--space-4);
    min-width: 0;
    transition: background-color var(--duration-fast) var(--ease-standard);
  }
  li + li {
    border-top: 1px solid var(--line);
  }
  li.lit,
  li:focus-visible {
    background: var(--field);
  }
  li:focus-visible {
    outline: var(--focus-width) solid var(--focus);
    outline-offset: calc(-1 * var(--focus-width));
  }
  li .number {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    background: var(--sunken);
    color: var(--ink-2);
    font-size: var(--text-sm);
    font-weight: var(--weight-semibold);
    font-variant-numeric: tabular-nums;
  }
  li.target .number {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .who {
    display: grid;
    gap: 2px;
    min-width: 0;
  }
  .name {
    color: var(--ink);
    font-size: var(--text-sm);
    font-weight: var(--weight-medium);
    overflow-wrap: anywhere;
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    color: var(--muted);
    font-size: var(--text-xs);
    line-height: 1.45;
  }
  .mode,
  .coords {
    font-variant-numeric: tabular-nums;
  }
  .pills {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--space-1);
  }
  .note {
    color: var(--muted);
    font-size: var(--text-xs);
    line-height: 1.45;
  }
  @media (max-width: 560px) {
    li {
      grid-template-columns: auto minmax(0, 1fr);
    }
    .pills {
      grid-column: 2;
      justify-content: flex-start;
    }
  }
</style>

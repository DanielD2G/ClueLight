<script lang="ts">
  import Badge from '../Badge.svelte';
  import Button from '../Button.svelte';
  import { api, type PairingAccess, type PendingPairing } from '../../lib/api';
  import { failed, notify } from '../../lib/feedback.svelte';
  import { duration, pairingSource } from '../../lib/format';
  import { refreshPending } from '../../lib/session.svelte';

  let { request, access }: { request: PendingPairing; access?: PairingAccess } = $props();

  const uid = $props.id();
  let pin = $state('');
  let busy = $state(false);
  const complete = $derived(/^\d{4}$/.test(pin));

  function typed(event: Event & { currentTarget: HTMLInputElement }) {
    pin = event.currentTarget.value.replace(/\D/g, '').slice(0, 4);
    event.currentTarget.value = pin;
  }

  async function pair(event: SubmitEvent) {
    event.preventDefault();
    if (!complete) return;
    busy = true;
    try {
      // A WebRTC device takes no access choice: it keeps its own default.
      await api.clients.pin(pin, request.uniqueid, request.name, request.webrtc ? undefined : access);
      notify(`PIN sent to ${request.name}. Check the device for the result. If it rejects the PIN, start pairing again on the device and enter its new PIN.`, 'info', 8000);
      pin = '';
    } catch (error) {
      failed('Pairing failed', error, 'danger');
    } finally {
      busy = false;
    }
    // Also after a failure: an expired request should leave the list now, not on the next poll.
    refreshPending().catch(() => {});
  }
</script>

<li>
  <form class="request" onsubmit={pair}>
    <div class="who">
      <!-- The address first and apart: the name is the device's to choose, and could name one. -->
      {#if request.address}<span class="from">Pairing request from {pairingSource(request.address)}</span>{/if}
      <span class="title">
        <span class="name">{request.name}</span>
        {#if request.webrtc}<Badge>WebRTC</Badge>{/if}
      </span>
      <span class="muted age">Requested {duration(request.age_seconds)} ago</span>
      {#if request.internet}<span class="muted">From the internet: enter its PIN only if you expect this device.</span>{/if}
    </div>
    <label class="visually-hidden" for="{uid}-pin">PIN shown on {request.name}</label>
    <div class="entry">
      <input
        id="{uid}-pin"
        class="input pin num"
        inputmode="numeric"
        autocomplete="one-time-code"
        placeholder="PIN"
        value={pin}
        oninput={typed}
      />
      <Button type="submit" variant="primary" {busy} disabled={!complete}>Pair device</Button>
    </div>
  </form>
</li>

<style>
  li {
    list-style: none;
  }
  .request {
    display: flex;
    align-items: center;
    gap: var(--space-2) var(--space-3);
    flex-wrap: wrap;
    padding: var(--space-4);
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-lg);
    background: var(--accent-soft);
    animation: arrive var(--duration-slow) var(--ease-enter);
  }
  /* A device arrives: its request slides into place once. */
  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }
  .who {
    display: grid;
    flex: 1 1 160px;
    min-width: 0;
  }
  .title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
  }
  .from {
    font-weight: var(--weight-semibold);
  }
  .name {
    font-weight: var(--weight-semibold);
    overflow-wrap: anywhere;
  }
  .age {
    font-size: var(--text-xs);
  }
  .entry {
    display: flex;
    flex-wrap: wrap;
    max-width: 100%;
    gap: var(--space-2);
  }
  /* The PIN's slot: four digits, large and evenly spaced, so a typo shows at a glance. */
  .pin {
    width: 152px;
    min-width: 0;
    height: 52px;
    border-color: var(--line-strong);
    background: var(--field);
    font-size: var(--text-xl);
    font-weight: var(--weight-semibold);
    letter-spacing: 0.32em;
    text-align: center;
    text-indent: 0.32em;
  }
  .pin::placeholder {
    color: var(--muted);
    font-family: var(--font);
    font-size: var(--text-md);
    font-weight: var(--weight-regular);
    letter-spacing: var(--tracking-label);
  }
  .entry :global(.button) {
    min-height: 52px;
  }
</style>

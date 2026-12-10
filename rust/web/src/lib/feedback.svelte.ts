// Short notices in the corner, and confirmation before destructive actions.

export type Tone = 'info' | 'ok' | 'warn' | 'danger';
export interface Toast {
  id: number;
  tone: Tone;
  message: string;
  /** How many times this same notice repeated while it was up. */
  count: number;
  /** How long it stays up before it goes on its own; 0 never expires. */
  ms: number;
}
export const toasts = $state<Toast[]>([]);
/** Notices dropped because the stack was full, until it thins out again. */
export const overflow = $state({ count: 0 });
let next = 1;

/** The most notices up at once; a new one drops the oldest that is not danger. */
const MAX_VISIBLE = 5;

/** Auto-dismiss timers, kept out of the reactive toast list. */
const timers = new Map<number, { timer: ReturnType<typeof setTimeout>; deadline: number; remaining: number }>();

export function notify(message: string, tone: Tone = 'info', ms = 4000) {
  // The same notice again collapses into the one already up: its count grows
  // and its timer restarts, instead of stacking copies of the same warning.
  const existing = toasts.find((toast) => toast.tone === tone && toast.message === message);
  if (existing) {
    existing.count += 1;
    if (tone !== 'danger' && existing.ms > 0) arm(existing.id, existing.ms);
    return;
  }
  if (toasts.length >= MAX_VISIBLE) {
    const drop = toasts.findIndex((toast) => toast.tone !== 'danger');
    if (drop >= 0) {
      dismiss(toasts[drop]!.id);
      overflow.count += 1;
    }
  }
  const id = next++;
  // A danger toast stays until dismissed: an 8-second error the user blinked past is a lost error.
  const stays = tone === 'danger' ? 0 : ms;
  toasts.push({ id, tone, message, count: 1, ms: stays });
  if (stays > 0) arm(id, stays);
}
function arm(id: number, ms: number) {
  disarm(id);
  timers.set(id, { timer: setTimeout(() => dismiss(id), ms), deadline: Date.now() + ms, remaining: ms });
}
/** Hold a toast's timer while the pointer or keyboard is on it; resumeToast restarts it. */
export function pauseToast(id: number) {
  const held = timers.get(id);
  if (!held) return;
  clearTimeout(held.timer);
  held.remaining = Math.max(0, held.deadline - Date.now());
}
export function resumeToast(id: number) {
  const held = timers.get(id);
  if (!held) return;
  held.deadline = Date.now() + held.remaining;
  held.timer = setTimeout(() => dismiss(id), held.remaining);
}
function disarm(id: number) {
  const held = timers.get(id);
  if (held) clearTimeout(held.timer);
  timers.delete(id);
}
export function dismiss(id: number) {
  disarm(id);
  const index = toasts.findIndex((toast) => toast.id === id);
  if (index >= 0) toasts.splice(index, 1);
  if (toasts.length < MAX_VISIBLE) overflow.count = 0;
}
/**
 * Report a failed action with the server's message. A timed warning by
 * default; pass 'danger' only for a failure the user must act on, whose
 * notice then stays until dismissed.
 */
export function failed(action: string, error: unknown, tone: Tone = 'warn') {
  const reason = error instanceof Error ? error.message : String(error);
  notify(`${action}: ${reason}`, tone, 8000);
}

export interface Confirmation {
  title: string;
  message: string;
  confirm: string;
  danger: boolean;
  resolve: (value: boolean) => void;
}

// `$state.raw` avoids wrapping `Confirmation` in a Svelte 5 deep reactive Proxy
// (where `dialog.current === entry` was always false in browsers, freezing
// confirmation dialogs open, issue #204); the monotonic id also guards against
// stale resolvers after a superseding confirmation.
class DialogState {
  current = $state.raw<Confirmation | null>(null);
}
export const dialog = new DialogState();
let nextDialog = 1;
let activeDialog = 0;

export function confirm(options: { title: string; message: string; confirm?: string; danger?: boolean }): Promise<boolean> {
  dialog.current?.resolve(false);
  return new Promise((resolve) => {
    const id = nextDialog++;
    activeDialog = id;
    let settled = false;
    const entry: Confirmation = {
      title: options.title,
      message: options.message,
      confirm: options.confirm ?? 'Continue',
      danger: options.danger ?? false,
      resolve: (value) => {
        if (settled) return;
        settled = true;
        if (activeDialog === id) {
          activeDialog = 0;
          dialog.current = null;
        }
        resolve(value);
      },
    };
    dialog.current = entry;
  });
}

// Short notices in the corner, and confirmation before destructive actions.

export type Tone = 'info' | 'ok' | 'warn' | 'danger';
export interface Toast {
  id: number;
  tone: Tone;
  message: string;
}
export const toasts = $state<Toast[]>([]);
let next = 1;

/** Auto-dismiss timers, kept out of the reactive toast list. */
const timers = new Map<number, { timer: ReturnType<typeof setTimeout>; deadline: number; remaining: number }>();

export function notify(message: string, tone: Tone = 'info', ms = 4000) {
  const id = next++;
  toasts.push({ id, tone, message });
  // A danger toast stays until dismissed: an 8-second error the user blinked past is a lost error.
  if (tone !== 'danger' && ms > 0) arm(id, ms);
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
}
/** Report a failed action with the server's message. */
export function failed(action: string, error: unknown) {
  const reason = error instanceof Error ? error.message : String(error);
  notify(`${action}: ${reason}`, 'danger');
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

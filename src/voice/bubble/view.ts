/** What the bubble draws. Mirrors `voice::assistant::View` (Rust). */

import type { DictationPhase } from '../voiceStore';

export type TerminalState = 'working' | 'waiting' | 'idle' | 'exited';

/** Mirrors `voice::conversation::Row`. */
export interface BubbleRow {
  number: number;
  id: string;
  name: string;
  state: TerminalState;
}

export type BubbleView =
  | { phase: 'closed' }
  | { phase: 'listing'; rows: BubbleRow[]; ms: number; voice: boolean }
  | { phase: 'dictating'; targets: string; number: number | null }
  | { phase: 'transcribing'; targets: string }
  | { phase: 'preview'; targets: string; text: string; ms: number }
  | { phase: 'sending' }
  | { phase: 'done'; message: string }
  | { phase: 'failed'; message: string }
  | { phase: 'notice'; message: string };

export const STATE_LABEL: Record<TerminalState, string> = {
  working: 'trabajando',
  waiting: 'te espera',
  idle: 'libre',
  exited: 'cerrada',
};

export const TITLES: Record<BubbleView['phase'], string> = {
  closed: '',
  listing: 'Aquí estoy',
  dictating: 'Te escucho',
  transcribing: 'Transcribiendo',
  preview: 'Listo para enviar',
  sending: 'Enviando',
  done: 'Hecho',
  failed: 'No pudo ser',
  notice: 'Ha terminado',
};

/** Which of the dictation wave's moods each phase uses. */
export function wavePhase(phase: BubbleView['phase'], listening = false): DictationPhase {
  // The list listening for «la tres» moves with the voice, like dictation.
  if (phase === 'listing' && listening) return 'recording';
  switch (phase) {
    case 'dictating':
      return 'recording';
    case 'transcribing':
    case 'sending':
      return 'transcribing';
    case 'done':
    case 'notice':
      return 'done';
    case 'failed':
      return 'error';
    case 'listing':
      return 'starting';
    default:
      return 'preview';
  }
}

/** The keys the list answers to. Only the first nine have one; the rest are
 * clicked. */
export function listHint(count: number): string {
  return count > 9 ? '1–9 o clic · 0 todas' : `1–${count} o clic · 0 todas`;
}

/** What to say, for a list that listens. Never a number past the list. */
export function voiceHint(count: number): string {
  return `Di «la ${Math.min(3, count)}», «todas» o «cancela»`;
}

/** `Control+Alt+KeyH` as a Mac spells it: `⌃⌥H`. */
export function shortcutLabel(raw: string): string {
  const parts = raw.split('+');
  const key = parts.pop() ?? '';
  const has = (...names: string[]) => parts.some((p) => names.includes(p.toLowerCase()));
  const mods = [
    has('control', 'ctrl') && '⌃',
    has('alt', 'option') && '⌥',
    has('shift') && '⇧',
    has('super', 'command', 'cmd', 'meta') && '⌘',
  ].filter(Boolean);
  return mods.join('') + key.replace(/^Key|^Digit/, '').replace('Space', 'Espacio');
}

/** A key press as the plugin spells it, or null while only modifiers are down. */
export function shortcutFromEvent(e: Pick<KeyboardEvent, 'code' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey'>): string | null {
  if (/^(Control|Alt|Shift|Meta|OS)(Left|Right)?$/.test(e.code) || !e.code) return null;
  return [e.ctrlKey && 'Control', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Super', e.code].filter(Boolean).join('+');
}

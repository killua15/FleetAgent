/** Shared dictation state: which terminals exist, which has focus, which are
 * marked, and whether dictation is on. A module store rather than a context
 * because the Terminals screen publishes into it and the controller — mounted
 * once, above every screen — reads it, and neither owns the other. */

import { useSyncExternalStore } from 'react';
import { resolveTargets, type VoiceTerminal } from './targets';

export type DictationPhase = 'idle' | 'starting' | 'recording' | 'transcribing' | 'preview' | 'done' | 'empty' | 'noTarget' | 'error';

interface Snapshot {
  open: VoiceTerminal[];
  focusedId: string | null;
  marked: ReadonlySet<string>;
  enabled: boolean;
  phase: DictationPhase;
  /** The numbers the voice bubble gave the panels, while its list is open. */
  numbers: ReadonlyMap<string, number>;
}

let state: Snapshot = { open: [], focusedId: null, marked: new Set(), enabled: true, phase: 'idle', numbers: new Map() };
const listeners = new Set<() => void>();

function update(patch: Partial<Snapshot>) {
  state = { ...state, ...patch };
  listeners.forEach((l) => l());
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function useVoiceState(): Snapshot {
  return useSyncExternalStore(subscribe, () => state);
}

export function getVoiceState(): Snapshot {
  return state;
}

/** The Terminals screen's list. Marks on terminals that are gone are dropped
 * here, so a closed terminal can never come back as a hidden target. */
export function publishTerminals(open: VoiceTerminal[]) {
  const ids = new Set(open.map((t) => t.id));
  const marked = new Set([...state.marked].filter((id) => ids.has(id)));
  const same = open.length === state.open.length && open.every((t, i) => t.id === state.open[i].id && t.name === state.open[i].name);
  if (same && marked.size === state.marked.size) return;
  update({ open, marked });
}

export function publishFocused(id: string | null) {
  if (id !== state.focusedId) update({ focusedId: id });
}

export function toggleMarked(id: string) {
  const marked = new Set(state.marked);
  if (marked.has(id)) marked.delete(id);
  else marked.add(id);
  update({ marked });
}

export function publishEnabled(enabled: boolean) {
  if (enabled !== state.enabled) update({ enabled });
}

export function publishNumbers(rows: { id: string; number: number }[]) {
  update({ numbers: new Map(rows.map((r) => [r.id, r.number])) });
}

export function setPhase(phase: DictationPhase) {
  if (phase !== state.phase) update({ phase });
}

export function currentTargets(): VoiceTerminal[] {
  return resolveTargets(state.open, state.marked, state.focusedId);
}

// ── The start/stop action, owned by the controller, callable from any button ──
let toggleHandler: (() => void) | null = null;

export function registerDictationToggle(handler: (() => void) | null) {
  toggleHandler = handler;
}

export function toggleDictation() {
  toggleHandler?.();
}

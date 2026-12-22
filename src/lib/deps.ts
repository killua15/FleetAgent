import { CARD_STATE_LABEL, type AgentCard } from '../types/cards';

/** Why a card waits, in the user's words. The backend says it in English
 * (it's also what the desk reads); the screens show it in Spanish. */
export function waitingText(reason: string): string {
  let m: RegExpMatchArray | null;
  if (reason === 'dependencies to approve in Hangar') return 'grafo por aprobar';
  if ((m = reason.match(/^asks you: (.+?) is (.+?): what should happen to this one\?$/))) return `te pregunto: ${m[1]} está en ${m[2]}`;
  if ((m = reason.match(/^waits for (.+) \((.+)\) to be done$/))) return `espera a que ${m[1]} (${m[2]}) esté hecha`;
  if ((m = reason.match(/^waits for (.+) to be merged$/))) return `espera al merge de ${m[1]}`;
  if ((m = reason.match(/^waits for (.+) \((.+)\)$/))) return `espera a ${m[1]} (${m[2]})`;
  if ((m = reason.match(/^cycle: (.+)$/))) return `ciclo: ${m[1]}`;
  if (reason.startsWith('stack limit')) return 'tope de apilado (4 sin fusionar)';
  if ((m = reason.match(/^(.+) aren't merged yet/))) return `${m[1].replace(' and ', ' y ')} sin fusionar: no puede salir de dos ramas`;
  if ((m = reason.match(/^(.+) can't be read$/))) return `${m[1]} no se puede leer`;
  if ((m = reason.match(/^(.+) is (.+)$/))) return `${m[1]} está en ${m[2]}`;
  return reason;
}

/** The branch a sync note (spec 8) is about: «up to date with dev»,
 * «updating over feat/CU-1», «behind dev: its session was told». */
export function syncBranch(note: string | null | undefined): string {
  const m = (note ?? '').match(/(?:with|over|behind) ([^\s:]+)/);
  return m ? m[1] : 'la parte de abajo';
}

/** The words for a card's sync with the part below (spec 8), or null when
 * there's nothing to say. */
export function syncChip(card: Partial<Pick<AgentCard, 'syncState' | 'syncNote' | 'state'>>): string | null {
  if (card.state === 'done') return null;
  const branch = syncBranch(card.syncNote);
  switch (card.syncState) {
    case 'conflict':
      return 'conflicto al actualizar';
    case 'updating':
      return `actualizando sobre ${branch}`;
    case 'behind':
      return `por integrar ${branch}`;
    case 'failed':
      return 'no se pudo actualizar';
    default:
      return null;
  }
}

/** The chip's words for a card: a question first, then a conflict over the
 * part below, review comments, why it waits, then its state (and what it's
 * stacked on, or what it's up to date with). */
export function cardChip(card: Pick<AgentCard, 'asking' | 'waiting' | 'state' | 'stackedOnKey' | 'depPaused'> & Partial<Pick<AgentCard, 'fixing' | 'pendingThreads' | 'syncState' | 'syncNote'>>): string {
  if (card.asking) return 'te pregunta';
  const pending = card.pendingThreads ?? 0;
  const threads = pending === 1 ? '1 hilo' : `${pending} hilos`;
  if (card.syncState === 'conflict' && card.state !== 'done') return 'conflicto al actualizar';
  if (card.fixing && pending > 0 && card.state !== 'done') return `corrigiendo · ${threads}`;
  const sync = syncChip(card);
  if (sync) return sync;
  if (card.waiting && (card.state === 'queued' || card.depPaused)) return waitingText(card.waiting);
  if (card.state === 'review' && pending > 0) return `en revisión · ${threads} sin contestar`;
  const label = CARD_STATE_LABEL[card.state];
  if (card.stackedOnKey && card.state !== 'done') return `${label} · apilada sobre ${card.stackedOnKey}`;
  if (card.syncState === 'current' && card.state !== 'done') return `${label} · al día con ${syncBranch(card.syncNote)}`;
  return label;
}

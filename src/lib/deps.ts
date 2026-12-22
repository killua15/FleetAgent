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

/** The chip's words for a card: a question first, then why it waits, then
 * its state (and what it's stacked on). */
export function cardChip(card: Pick<AgentCard, 'asking' | 'waiting' | 'state' | 'stackedOnKey' | 'depPaused'> & Partial<Pick<AgentCard, 'fixing' | 'pendingThreads'>>): string {
  if (card.asking) return 'te pregunta';
  const pending = card.pendingThreads ?? 0;
  const threads = pending === 1 ? '1 hilo' : `${pending} hilos`;
  if (card.fixing && pending > 0 && card.state !== 'done') return `corrigiendo · ${threads}`;
  if (card.waiting && (card.state === 'queued' || card.depPaused)) return waitingText(card.waiting);
  if (card.state === 'review' && pending > 0) return `en revisión · ${threads} sin contestar`;
  const label = CARD_STATE_LABEL[card.state];
  return card.stackedOnKey && card.state !== 'done' ? `${label} · apilada sobre ${card.stackedOnKey}` : label;
}

import { useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { MergeVerdict } from './MergeVerdict';
import type { AgentCard, MrThread, RoundView } from '../types/cards';

const STATE: Record<MrThread['state'], { mark: string; color: string; label: string }> = {
  pending: { mark: '●', color: 'var(--amber)', label: 'sin contestar' },
  answered: { mark: '✓', color: 'var(--grn, #34d399)', label: 'contestado' },
  resolved: { mark: '✓', color: 'var(--dim)', label: 'resuelto' },
};

/** What a round found, in Spanish. */
export function roundText(r: RoundView): string {
  if (r.none) return 'no tiene una MR abierta';
  if (r.merged) return 'se fusionó: la tarjeta está hecha';
  if (r.closed) return 'se cerró sin fusionar';
  if (r.woke) return `${r.pending === 1 ? '1 hilo sin contestar' : `${r.pending} hilos sin contestar`}: se le ha avisado`;
  if (r.pending > 0) return `${r.pending === 1 ? '1 hilo sin contestar' : `${r.pending} hilos sin contestar`} (avisado, o esperando 2 min sin comentarios)`;
  return r.ready ? 'todo contestado y cumple la política: fusiona una persona' : 'todo contestado';
}

/**
 * A card in review (spec 7): «Revisar ahora» runs a heartbeat round (reads
 * the forge, no model; wakes the session if comments wait), its threads, and
 * «¿Se podría fusionar?». Nothing here writes to the forge.
 */
export function CardReview({ card }: { card: AgentCard }) {
  const [threads, setThreads] = useState<MrThread[] | null>(null);
  const [round, setRound] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);

  const loadThreads = () =>
    invoke<MrThread[]>('card_threads', { cardId: card.id })
      .then(setThreads)
      .catch((e) => toastError(String(e)));

  const check = () => {
    setChecking(true);
    invoke<RoundView>('check_card_now', { cardId: card.id })
      .then((r) => {
        setRound(roundText(r));
        return loadThreads();
      })
      .catch((e) => setRound(String(e)))
      .finally(() => setChecking(false));
  };

  const link = { border: 'none', background: 'transparent', color: 'var(--acc, inherit)', cursor: 'pointer', padding: 0, font: 'inherit' } as const;

  return (
    <div style={{ font: '500 11.5px var(--font-ui)', color: 'var(--dim)', paddingLeft: 4, display: 'flex', flexDirection: 'column', gap: 2 }}>
      <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
        <button style={link} disabled={checking} onClick={check} title="Lee la MR en la forja, sin modelo. Si hay comentarios sin contestar, avisa a la sesión.">
          {checking ? 'revisando…' : 'Revisar ahora'}
        </button>
        {card.mrNumber !== null && (
          <button style={link} onClick={() => (threads ? setThreads(null) : loadThreads())}>
            {threads ? 'ocultar hilos' : `hilos de !${card.mrNumber}`}
          </button>
        )}
        {round && <span>{round}</span>}
      </div>
      {threads && threads.length === 0 && <span>Sin hilos.</span>}
      {threads && threads.length > 0 && (
        <ul style={{ margin: 0, paddingLeft: 14, listStyle: 'none' }}>
          {threads.map((t) => (
            <li key={t.threadId} title={t.lastOtherBody ?? ''}>
              <span style={{ color: STATE[t.state].color }}>{STATE[t.state].mark}</span> {STATE[t.state].label} · @{t.lastOtherAuthor ?? '?'}
              {t.path ? ` · ${t.path}${t.line ? `:${t.line}` : ''}` : ''} · «{(t.lastOtherBody ?? '').replace(/\s+/g, ' ').slice(0, 90)}»
            </li>
          ))}
        </ul>
      )}
      <MergeVerdict cardId={card.id} />
    </div>
  );
}

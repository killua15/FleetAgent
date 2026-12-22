import { useState } from 'react';
import { invoke } from '../lib/invoke';
import { conditionText, verdictSummary } from '../lib/policy';
import type { CardVerdict } from '../types/policy';

const MARK = { true: '✓', false: '✗', null: '?' } as const;
const COLOR = { true: 'var(--grn, #34d399)', false: 'var(--red)', null: 'var(--amber)' } as const;

/** Hangar's reason, which comes in English, in Spanish. */
function hangarReason(reason: string | null): string {
  if (!reason) return 'falta algo';
  if (reason.includes('publishes a build')) return 'su destino publica una build (ahí solo avisa)';
  if (reason.includes("doesn't merge into")) return 'su destino no tiene la regla «con condiciones»';
  if (reason.includes('not every condition')) return 'aún no se cumplen todas las condiciones';
  return reason;
}

/**
 * «¿Se podría fusionar?» for a card in review (spec 2): reads its merge
 * request and the project's policy. Reads only: there is no merge button.
 * With «Hangar puede fusionar» on (spec 9) it also says whether Hangar would
 * merge it when the agent asks, or why not.
 */
export function MergeVerdict({ cardId }: { cardId: string }) {
  const [verdict, setVerdict] = useState<CardVerdict | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const read = () => {
    setLoading(true);
    setError(null);
    invoke<CardVerdict>('merge_verdict', { cardId })
      .then(setVerdict)
      .catch((e) => setError(String(e)))
      .finally(() => setLoading(false));
  };

  return (
    <div style={{ font: '500 11.5px var(--font-ui)', color: 'var(--dim)', paddingLeft: 4 }}>
      <button
        onClick={read}
        disabled={loading}
        style={{ border: 'none', background: 'transparent', color: 'var(--acc, inherit)', cursor: 'pointer', padding: 0, font: 'inherit' }}
        title="Lee su MR en la forja y la compara con la política del proyecto. No fusiona nada."
      >
        {loading ? 'leyendo la MR…' : verdict ? `${verdictSummary(verdict)} · volver a leer` : '¿Se podría fusionar?'}
      </button>
      {error && <div style={{ color: 'var(--red)' }}>{error}</div>}
      {verdict && (
        <ul style={{ margin: '2px 0 0', paddingLeft: 14, listStyle: 'none' }}>
          {verdict.conditions.map((c, i) => (
            <li key={i}>
              <span style={{ color: COLOR[String(c.ok) as keyof typeof COLOR] }}>{MARK[String(c.ok) as keyof typeof MARK]}</span> {conditionText(c)}
            </li>
          ))}
        </ul>
      )}
      {verdict?.mergedByHangar && <div style={{ color: COLOR.true }}>fusionada por Hangar</div>}
      {verdict?.hangar && !verdict.mergedByHangar && (
        <div style={{ color: verdict.hangar.merges ? COLOR.true : 'var(--dim)' }}>
          {verdict.hangar.merges ? 'Hangar la fusionaría cuando el agente lo pida' : `Hangar no la fusionaría: ${hangarReason(verdict.hangar.reason)}`}
        </div>
      )}
    </div>
  );
}

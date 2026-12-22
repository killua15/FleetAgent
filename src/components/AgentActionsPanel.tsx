import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import type { AgentAction } from '../types/toolbox';
import styles from './AgentNotes.module.css';

const STATE_LABEL: Record<AgentAction['state'], string> = {
  proposed: 'pendiente',
  done: 'hecho',
  rejected: 'rechazado',
  failed: 'falló',
};

/**
 * PENDIENTE DE APROBAR (spec 13): what the agents proposed with Hangar's
 * tools. Nothing happens until approved here; the text can be edited first.
 */
export function AgentActionsPanel() {
  const [actions, setActions] = useState<AgentAction[]>([]);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(() => {
    invoke<AgentAction[]>('list_agent_actions').then(setActions).catch(() => setActions([]));
  }, []);

  useEffect(() => {
    load();
    const off = listen('agent-actions-changed', load);
    return () => {
      off.then((f) => f());
    };
  }, [load]);

  const decide = async (a: AgentAction, approve: boolean) => {
    setBusy(a.id);
    try {
      const done = await invoke<AgentAction>('decide_agent_action', { id: a.id, approve, text: approve ? drafts[a.id] ?? a.text : null });
      if (done.state === 'failed') toastError(`No se pudo: ${done.note ?? ''}`);
      load();
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusy(null);
    }
  };

  const pending = actions.filter((a) => a.state === 'proposed');
  const decided = actions.filter((a) => a.state !== 'proposed').slice(0, 8);
  if (actions.length === 0) return null;

  return (
    <div className={styles.notes}>
      {pending.length === 0 && <span className={styles.scope}>Nada pendiente.</span>}
      {pending.map((a) => (
        <div key={a.id} style={{ display: 'flex', flexDirection: 'column', gap: 4, paddingBottom: 6, borderBottom: '1px dashed var(--line)' }}>
          <span className={styles.text}>
            <b>{a.agentName}</b> propone: {a.summary}
            <span className={styles.scope}>
              {' '}
              · {a.projectName ? `${a.projectName} · ` : ''}
              {a.target}
            </span>
          </span>
          {a.text !== null && (
            <textarea
              rows={Math.min(8, Math.max(2, (drafts[a.id] ?? a.text).split('\n').length))}
              value={drafts[a.id] ?? a.text}
              onChange={(e) => setDrafts((d) => ({ ...d, [a.id]: e.target.value }))}
              style={{ font: '500 12px var(--font-ui)', background: 'var(--panel2)', color: 'var(--txt)', border: '1px solid var(--line)', borderRadius: 6, padding: 6 }}
            />
          )}
          <div style={{ display: 'flex', gap: 6 }}>
            <Button size="sm" disabled={busy !== null} onClick={() => void decide(a, true)}>
              {busy === a.id ? 'haciendo…' : 'Aprobar y hacerlo'}
            </Button>
            <Button size="sm" variant="outline" disabled={busy !== null} onClick={() => void decide(a, false)}>
              Rechazar
            </Button>
          </div>
        </div>
      ))}
      {decided.length > 0 && (
        <ul className={styles.list}>
          {decided.map((a) => (
            <li key={a.id} className={styles.item}>
              <span className={styles.scope}>{STATE_LABEL[a.state]}</span>
              <span className={styles.text}>
                {a.agentName}: {a.summary}
                {a.note ? ` — ${a.note}` : ''}
              </span>
              <span />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

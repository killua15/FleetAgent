import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import type { Inbox } from '../types/autonomy';
import styles from './AgentNotes.module.css';
import { everyWhileVisible } from '../lib/visibleInterval';

/**
 * BANDEJA (spec 14): everything that waits for you, from every agent. The
 * permissions a session asks through Hangar's channel are answered here (or
 * from the chat: the first answer wins); questions and proposals have their
 * own panels, counted here. «Parar todo» stops every autonomous step.
 */
export function AgentInbox() {
  const [inbox, setInbox] = useState<Inbox | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(() => {
    invoke<Inbox>('agent_inbox').then(setInbox).catch(() => setInbox(null));
  }, []);

  useEffect(() => {
    load();
    const events = ['agent-inbox-changed', 'agent-actions-changed', 'chief-proposals-changed', 'autonomy-changed', 'agent-questions-changed'];
    const offs = events.map((e) => listen(e, load));
    const stopPolling = everyWhileVisible(load, 15_000);
    return () => {
      offs.forEach((o) => o.then((f) => f()));
      stopPolling();
    };
  }, [load]);

  const answer = async (key: string, allow: boolean) => {
    setBusy(key);
    try {
      await invoke('respond_to_permission_request', { requestId: key, allow });
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusy(null);
      load();
    }
  };

  const pause = async (paused: boolean) => {
    try {
      await invoke('set_autonomy_paused', { paused });
      load();
    } catch (e) {
      toastError(String(e));
    }
  };

  if (!inbox) return null;
  const counts = [
    inbox.questions && `${inbox.questions} pregunta(s)`,
    inbox.proposals && `${inbox.proposals} propuesta(s) de agentes`,
    inbox.assignments && `${inbox.assignments} reparto(s) del jefe`,
  ].filter(Boolean);

  return (
    <div className={styles.notes}>
      <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        {inbox.paused ? (
          <>
            <span className={styles.text} style={{ color: 'var(--amber)' }}>
              ⏸ Agentes parados: ninguno actúa solo; lo que iban a hacer queda como propuesta.
            </span>
            <Button size="sm" onClick={() => void pause(false)}>
              Reanudar
            </Button>
          </>
        ) : (
          <>
            <span className={styles.text}>
              {inbox.permissions.length === 0 && counts.length === 0 ? 'Nada te espera.' : counts.length > 0 ? `También: ${counts.join(' · ')} (más abajo).` : ''}
            </span>
            <Button size="sm" variant="outline" onClick={() => void pause(true)} title="Ningún agente actúa solo hasta que reanudes. No cierra terminales.">
              ⏹ Parar todo
            </Button>
          </>
        )}
      </div>
      {inbox.permissions.map((p) => (
        <div key={p.key} style={{ display: 'flex', flexDirection: 'column', gap: 4, paddingBottom: 6, borderBottom: '1px dashed var(--line)' }}>
          <span className={styles.text}>
            <b>{p.agentName}</b> pide usar <code>{p.toolName}</code>
            {p.description ? `: ${p.description}` : ''}
          </span>
          {p.preview && <code className={styles.scope} style={{ whiteSpace: 'pre-wrap' }}>{p.preview}</code>}
          <div style={{ display: 'flex', gap: 6 }}>
            <Button size="sm" disabled={busy !== null} onClick={() => void answer(p.key, true)}>
              ✅ Aprobar
            </Button>
            <Button size="sm" variant="outline" disabled={busy !== null} onClick={() => void answer(p.key, false)}>
              ❌ Denegar
            </Button>
          </div>
        </div>
      ))}
    </div>
  );
}

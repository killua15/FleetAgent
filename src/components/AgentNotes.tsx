import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import type { AgentNote } from '../types/memory';
import styles from './AgentNotes.module.css';

/**
 * An agent's own notes (spec 3, layer 6): it saves them freely with
 * `remember`; here you see them and delete the ones that are wrong.
 */
export function AgentNotes({ agentId }: { agentId: string }) {
  const [notes, setNotes] = useState<AgentNote[]>([]);
  const [open, setOpen] = useState(false);

  const load = useCallback(() => {
    invoke<AgentNote[]>('list_agent_notes', { agentId })
      .then(setNotes)
      .catch((e) => toastError(String(e)));
  }, [agentId]);

  useEffect(() => {
    load();
    const off = listen<string>('agent-notes-changed', (e) => {
      if (e.payload === agentId) load();
    });
    return () => {
      off.then((f) => f());
    };
  }, [agentId, load]);

  const remove = (id: string) =>
    invoke('delete_agent_note', { noteId: id })
      .then(load)
      .catch((e) => toastError(String(e)));

  return (
    <div className={styles.notes}>
      <button className={styles.head} onClick={() => setOpen(!open)} disabled={notes.length === 0}>
        {open ? '▾' : '▸'} NOTAS · {notes.length === 0 ? 'ninguna todavía' : notes.length}
      </button>
      {open && (
        <ul className={styles.list}>
          {notes.map((n) => (
            <li key={n.id} className={styles.item}>
              <span className={styles.scope}>{n.projectName ?? (n.projectId ? 'proyecto' : 'general')}</span>
              <span className={styles.text}>{n.text}</span>
              <button className={styles.remove} onClick={() => remove(n.id)} title="Borrar esta nota">
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

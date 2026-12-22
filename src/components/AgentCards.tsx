import { cardChip, waitingText } from '../lib/deps';
import { CardReview } from './CardReview';
import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { useNavigation } from '../nav/NavigationProvider';
import type { AgentCard } from '../types/cards';
import type { TerminalInfo } from '../types/terminal';
import styles from './AgentNotes.module.css';

/** An agent's board cards (spec 4): state, queue place, open or forget. */
export function AgentCards({ agentId }: { agentId: string }) {
  const { navigate } = useNavigation();
  const [cards, setCards] = useState<AgentCard[]>([]);
  const [open, setOpen] = useState(true);

  const load = useCallback(() => {
    invoke<AgentCard[]>('list_agent_cards', { projectId: null, agentId })
      .then(setCards)
      .catch(() => setCards([]));
  }, [agentId]);

  useEffect(() => {
    load();
    const off = listen('agent-cards-changed', load);
    return () => {
      off.then((f) => f());
    };
  }, [load]);

  if (cards.length === 0) return null;
  const live = cards.filter((c) => c.state !== 'done');

  return (
    <div className={styles.notes}>
      <button className={styles.head} onClick={() => setOpen(!open)}>
        {open ? '▾' : '▸'} TARJETAS · {live.length}
      </button>
      {open && (
        <ul className={styles.list}>
          {cards.map((c) => (
            <li key={c.id} className={styles.item}>
              <span className={styles.scope} style={c.asking ? { color: 'var(--amber)' } : undefined} title={c.waiting ? waitingText(c.waiting) : undefined}>
                {cardChip(c)}
                {c.queuePosition ? ` ${c.queuePosition}.º` : ''}
              </span>
              <span
                className={styles.text}
                role="button"
                tabIndex={0}
                style={{ cursor: 'pointer' }}
                title={`${c.branch}${c.lastStatus ? ` · ${c.lastStatus}` : ''}${c.lastMessage ? `\n\nÚltimo mensaje: ${c.lastMessage.slice(0, 400)}` : ''}\n\nabrir su terminal`}
                onClick={() =>
                  invoke<TerminalInfo>('open_agent_card', { cardId: c.id, cols: 80, rows: 24 })
                    .then((info) => navigate('terminals', { focusTerminalId: info.id }))
                    .catch((e) => toastError(String(e)))
                }
              >
                {c.key} · {c.title}
              </span>
              <button
                className={styles.remove}
                title="Olvidar la tarjeta (no cambia nada en el gestor, la rama ni el worktree)"
                onClick={() => invoke('remove_agent_card', { cardId: c.id }).catch((e) => toastError(String(e)))}
              >
                ×
              </button>
              {(c.state === 'review' || c.mrNumber !== null) && c.state !== 'done' && (
                <div style={{ gridColumn: '1 / -1' }}>
                  <CardReview card={c} />
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

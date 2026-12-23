import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import type { LoggedMessage } from '../types/autonomy';
import styles from './AgentNotes.module.css';

const VIA: Record<string, string> = { channel: 'canal', terminal: 'terminal', inbox: 'bandeja', proposal: 'propuesta', chat: 'chat' };

/**
 * CONVERSACIÓN (spec 14): what an agent said and was told — by you, Hangar
 * or other agents — and a box to write to it. Its session wakes; with no
 * terminal open, Hangar opens its desk. The same as its Telegram topic.
 */
export function AgentConversation({ agentId }: { agentId: string }) {
  const [open, setOpen] = useState(false);
  const [messages, setMessages] = useState<LoggedMessage[]>([]);
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);

  const load = useCallback(() => {
    invoke<LoggedMessage[]>('agent_conversation', { agentId }).then(setMessages).catch(() => setMessages([]));
  }, [agentId]);

  useEffect(() => {
    load();
    const off = listen('agent-messages-changed', load);
    return () => {
      off.then((f) => f());
    };
  }, [load]);

  const send = async () => {
    const text = draft.trim();
    if (!text) return;
    setSending(true);
    try {
      await invoke<string>('send_to_agent', { agentId, text });
      setDraft('');
      load();
    } catch (e) {
      toastError(String(e));
    } finally {
      setSending(false);
    }
  };

  return (
    <div className={styles.notes}>
      <button className={styles.head} onClick={() => setOpen((o) => !o)}>
        {open ? '▾' : '▸'} CONVERSACIÓN · {messages.length}
      </button>
      {open && (
        <>
          <ul className={styles.list}>
            {messages.slice(-30).map((m) => {
              const mine = m.from.kind === 'agent' && m.from.id === agentId;
              return (
                <li key={m.id} className={styles.item} style={{ gridTemplateColumns: 'auto 1fr' }}>
                  <span className={styles.scope}>
                    {new Date(m.createdAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })} · {mine ? `→ ${m.to.label}` : `${m.from.label} →`}
                  </span>
                  <span className={styles.text}>
                    {m.text}
                    <span className={styles.scope}>
                      {' '}
                      · {VIA[m.via] ?? m.via}
                      {m.state !== 'sent' ? ` · ${m.state}` : ''}
                    </span>
                  </span>
                </li>
              );
            })}
          </ul>
          <div style={{ display: 'flex', gap: 6 }}>
            <textarea
              rows={2}
              placeholder="Escríbele… (despierta su sesión; si no tiene terminal, Hangar abre su mesa)"
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) void send();
              }}
              style={{ flex: 1, font: '500 12px var(--font-ui)', background: 'var(--panel2)', color: 'var(--txt)', border: '1px solid var(--line)', borderRadius: 6, padding: 6 }}
            />
            <Button size="sm" disabled={sending || !draft.trim()} onClick={() => void send()}>
              {sending ? 'enviando…' : 'Enviar'}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

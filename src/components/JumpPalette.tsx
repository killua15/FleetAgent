import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { TERMINAL_STATE_META, type TerminalActivity, type TerminalInfo } from '../types/terminal';
import { useNavigation } from '../nav/NavigationProvider';
import type { Agent } from '../types/agent';
import styles from './JumpPalette.module.css';

/** ⌘J — go to a terminal by typing.
 *
 * Separate from ⌘K on purpose. The command palette searches *sessions*, which
 * in a terminal-first app is the thing you look for least; this searches what's
 * actually running. Mixing them would mean the fastest path to "the panel I was
 * just in" goes through a list of things that aren't panels.
 *
 * Lives above the screens rather than inside Terminals so it works from the Git
 * panel or the file viewer — which is exactly when you don't want to navigate
 * home first and then hunt.
 */
export function JumpPalette({ open, onClose, onJump }: { open: boolean; onClose: () => void; onJump: (id: string) => void }) {
  const { navigate } = useNavigation();
  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  // Your agents ride along as "open …" rows after the terminals: the palette
  // is where you go to get to work, and opening an agent is getting to work.
  const [agents, setAgents] = useState<Agent[]>([]);
  const [activity, setActivity] = useState<Record<string, TerminalActivity>>({});
  const [query, setQuery] = useState('');
  const [highlighted, setHighlighted] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery('');
    setHighlighted(0);
    invoke<TerminalInfo[]>('list_terminals').then(setTerminals).catch(() => setTerminals([]));
    invoke<Agent[]>('list_agents').then(setAgents).catch(() => setAgents([]));
    invoke<TerminalActivity[]>('list_terminal_states')
      .then((list) => setActivity(Object.fromEntries(list.map((a) => [a.id, a]))))
      .catch(() => {});
    const unlisten = listen<TerminalActivity>('terminal-state', (event) => {
      setActivity((prev) => ({ ...prev, [event.payload.id]: event.payload }));
    });
    inputRef.current?.focus();
    return () => {
      unlisten.then((f) => f());
    };
  }, [open]);

  const q = query.trim().toLowerCase();
  const results = useMemo(() => {
    const label = (t: TerminalInfo) => t.displayName ?? t.title;
    const matched = terminals.filter(
      (t) =>
        !q ||
        label(t).toLowerCase().includes(q) ||
        t.cwd.toLowerCase().includes(q) ||
        (t.accountName ?? '').toLowerCase().includes(q) ||
        (t.agent?.name ?? '').toLowerCase().includes(q) ||
        (activity[t.id]?.title ?? '').toLowerCase().includes(q),
    );
    // Same order as the sidebar: whoever is waiting comes first, because the
    // point of a jump list is to get you to the thing that needs you.
    const rank = (t: TerminalInfo) => (activity[t.id]?.state === 'waiting' ? 0 : activity[t.id]?.state === 'working' ? 1 : 2);
    return matched.sort((a, b) => rank(a) - rank(b));
  }, [terminals, activity, q]);

  const agentRows = agents.filter((a) => !q || a.name.toLowerCase().includes(q) || a.slug.includes(q) || 'agente'.includes(q));
  const total = results.length + agentRows.length;

  if (!open) return null;

  const choose = (index: number) => {
    if (index >= results.length) {
      const agent = agentRows[index - results.length];
      if (!agent) return;
      navigate('agents', { openAgentId: agent.id });
      onClose();
      return;
    }
    const target = results[index];
    if (!target) return;
    onJump(target.id);
    onClose();
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setHighlighted((h) => Math.min(h + 1, total - 1));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setHighlighted((h) => Math.max(h - 1, 0));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      choose(highlighted);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      onClose();
    }
  };

  return (
    <div className={styles.backdrop} onClick={onClose}>
      <div className={styles.panel} onClick={(e) => e.stopPropagation()}>
        <input
          ref={inputRef}
          className={styles.input}
          placeholder="jump to a terminal…"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setHighlighted(0);
          }}
          onKeyDown={onKeyDown}
        />
        <div className={styles.results}>
          {results.map((t, i) => {
            const state = activity[t.id]?.state ?? 'idle';
            return (
              <button
                key={t.id}
                className={i === highlighted ? styles.rowActive : styles.row}
                onMouseEnter={() => setHighlighted(i)}
                onClick={() => choose(i)}
              >
                <span className={styles.dot} style={{ background: TERMINAL_STATE_META[state].color }} />
                <span className={state === 'waiting' ? styles.nameAttention : styles.name}>{t.displayName ?? t.title}</span>
                {activity[t.id]?.title && <span className={styles.agentTitle}>{activity[t.id].title}</span>}
                <span className={styles.spacer} />
                {t.agent && <span className={styles.account} style={{ color: t.agent.color }}>{t.agent.name}</span>}
                {t.accountName && <span className={styles.account}>{t.accountName}</span>}
              </button>
            );
          })}
          {agentRows.map((a, j) => {
            const i = results.length + j;
            return (
              <button key={a.id} className={i === highlighted ? styles.rowActive : styles.row} onMouseEnter={() => setHighlighted(i)} onClick={() => choose(i)}>
                <span className={styles.dot} style={{ background: a.color }} />
                <span className={styles.name}>Abrir agente: {a.name}</span>
                <span className={styles.spacer} />
                <span className={styles.account}>hangar agent {a.slug}</span>
              </button>
            );
          })}
          {total === 0 && <span className={styles.empty}>{terminals.length === 0 ? 'no terminals open' : `nothing matches “${query}”`}</span>}
        </div>
      </div>
    </div>
  );
}

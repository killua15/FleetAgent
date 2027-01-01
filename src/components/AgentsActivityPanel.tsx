import { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { useNavigation } from '../nav/NavigationProvider';
import { clockIn, clockOf, formatElapsed, formatTokens } from '../lib/agentFormat';
import type { AccountQuota } from '../types/account';
import { ACTION_VERB, type Agent, type AgentActivity, type SessionActivity } from '../types/agent';
import styles from './AgentsActivityPanel.module.css';
import { modelLabel } from '../lib/modelLabel';
import { everyWhileVisible } from '../lib/visibleInterval';

/** How often the panel re-reads while it is on screen. The state dots move on
 * events; tokens and actions come from transcripts, which this re-reads. */
const REFRESH_MS = 4000;

const STATE: Record<SessionActivity['state'], { label: string; color: string }> = {
  waiting: { label: 'te espera', color: 'var(--amber)' },
  working: { label: 'trabajando', color: 'var(--grn, #34d399)' },
  idle: { label: 'inactivo', color: 'var(--dim)' },
  exited: { label: 'cerrado', color: 'var(--dim)' },
};

const PLACE: Record<SessionActivity['place'], string> = {
  worktree: 'worktree',
  project: 'proyecto',
  directory: 'directorio',
};

/** The "now" line: the question when it waits on you, else what Claude Code
 * says it is doing, else its last action. */
function nowText(s: SessionActivity): string {
  if (s.state === 'waiting') return s.question ? `te pregunta: «${s.question}»` : 'te espera';
  if (s.now) return s.now;
  const last = s.recent[0];
  if (last) return `${ACTION_VERB[last.kind]} ${last.kind === 'other' ? last.tool : last.detail}`;
  return STATE[s.state].label;
}

/**
 * What each agent is doing, as an accordion: the agent (its sessions, its
 * account's quota and burn), its sessions (what each does now, tokens,
 * context), and each session's last actions.
 *
 * Everything comes from what Hangar and the CLI already record — no model is
 * asked for a summary, so looking costs no quota.
 */
export function AgentsActivityPanel({ agents, accountName }: { agents: Agent[]; accountName: (id: string | null) => string | null }) {
  const { navigate } = useNavigation();
  const [activity, setActivity] = useState<Record<string, AgentActivity>>({});
  const [quotas, setQuotas] = useState<Record<string, AccountQuota>>({});
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [openSession, setOpenSession] = useState<Record<string, boolean>>({});
  const timer = useRef<number | null>(null);

  useEffect(() => {
    let live = true;
    const load = () => {
      invoke<AgentActivity[]>('agents_activity')
        .then((list) => live && setActivity(Object.fromEntries(list.map((a) => [a.agentId, a]))))
        .catch(() => {});
      invoke<AccountQuota[]>('list_account_quotas')
        .then((list) => live && setQuotas(Object.fromEntries(list.map((q) => [q.accountId, q]))))
        .catch(() => {});
    };
    load();
    const stopPolling = everyWhileVisible(load, REFRESH_MS);
    // A state change shows at once instead of at the next tick.
    const unlisten = listen('terminal-state', () => {
      if (timer.current) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(load, 300);
    });
    return () => {
      live = false;
      stopPolling();
      if (timer.current) window.clearTimeout(timer.current);
      unlisten.then((f) => f());
    };
  }, []);

  // Agents someone is waiting on open by themselves the first time they do.
  useEffect(() => {
    setOpen((prev) => {
      const next = { ...prev };
      for (const a of Object.values(activity)) {
        if (next[a.agentId] === undefined && a.sessions.some((s) => s.state === 'waiting')) next[a.agentId] = true;
      }
      return next;
    });
  }, [activity]);

  if (agents.length === 0) return null;

  // Agents sharing an account, to say so on each.
  const byAccount = new Map<string, string[]>();
  for (const a of agents) if (a.accountId) byAccount.set(a.accountId, [...(byAccount.get(a.accountId) ?? []), a.name]);

  return (
    <div className={styles.acc}>
      {agents.map((agent) => {
        const sessions = activity[agent.id]?.sessions ?? [];
        const count = (state: SessionActivity['state']) => sessions.filter((s) => s.state === state).length;
        const quota = agent.accountId ? quotas[agent.accountId] : undefined;
        const session = quota?.session ?? null;
        const shared = (agent.accountId ? byAccount.get(agent.accountId) ?? [] : []).filter((n) => n !== agent.name);
        const tokens = sessions.reduce((sum, s) => sum + s.tokens, 0);
        const isOpen = open[agent.id] ?? false;
        const pct = session ? Math.round(session.pct) : null;
        const barColor = pct == null ? 'var(--dim)' : pct >= 85 ? 'var(--red)' : pct >= 60 ? 'var(--amber)' : 'var(--grn, #34d399)';
        return (
          <div key={agent.id} className={styles.agent}>
            <button className={styles.summary} onClick={() => setOpen((p) => ({ ...p, [agent.id]: !isOpen }))} aria-expanded={isOpen}>
              <span className={isOpen ? styles.chevOpen : styles.chev}>▸</span>
              <span className={styles.who}>
                <span className={styles.avatar} style={{ background: agent.color }}>
                  {agent.name.slice(0, 1).toUpperCase()}
                </span>
                <span className={styles.whoText}>
                  <b>{agent.name}</b>
                  <span className={styles.sub}>
                    {accountName(agent.accountId) ?? 'sin cuenta'}
                    {agent.model ? ` · ${modelLabel(agent.model)}` : ''}
                  </span>
                </span>
              </span>
              <span className={styles.pills}>
                {count('working') > 0 && <span className={styles.pillWork}>● {count('working')} trabajando</span>}
                {count('waiting') > 0 && <span className={styles.pillWait}>● {count('waiting')} te espera{count('waiting') > 1 ? 'n' : ''}</span>}
                {count('idle') > 0 && <span className={styles.pill}>{count('idle')} inactiva{count('idle') > 1 ? 's' : ''}</span>}
                {sessions.length === 0 && <span className={styles.pill}>sin sesiones</span>}
              </span>
              <span className={styles.quota}>
                {session ? (
                  <>
                    <span>cuota 5 h · {pct} %</span>
                    <span className={styles.bar}>
                      <i style={{ width: `${Math.min(100, session.pct)}%`, background: barColor }} />
                    </span>
                    <span className={styles.sub}>
                      {session.hoursLeft != null ? `a este ritmo se acaba a las ${clockIn(session.hoursLeft)}` : 'sin gasto ahora'}
                      {shared.length > 0 && ` · la comparte con ${shared.join(', ')}`}
                    </span>
                  </>
                ) : (
                  <span className={styles.sub}>{agent.accountId ? 'cuota sin leer todavía' : 'sin cuenta'}</span>
                )}
              </span>
              <span className={styles.num}>
                {formatTokens(tokens)} tok
                <span className={styles.sub}>{session?.burnPerHour != null && session.burnPerHour > 0 ? `≈ ${session.burnPerHour.toFixed(1)} %/h` : 'en sus sesiones'}</span>
              </span>
            </button>

            {isOpen && (
              <div className={styles.sessions}>
                {sessions.length === 0 && <span className={styles.sub}>No tiene sesiones abiertas.</span>}
                {sessions.map((s) => {
                  const sOpen = openSession[s.terminalId] ?? false;
                  return (
                    <div key={s.terminalId} className={styles.session}>
                      <button className={styles.row} onClick={() => setOpenSession((p) => ({ ...p, [s.terminalId]: !sOpen }))} aria-expanded={sOpen}>
                        <span className={styles.dot} style={{ background: STATE[s.state].color }} title={STATE[s.state].label} />
                        <span className={styles.where}>
                          <b>{s.title}</b>
                          <span className={styles.sub}>
                            {s.readOnly ? 'solo lectura' : PLACE[s.place]}
                            {formatElapsed(s.startedAt) ? ` · ${formatElapsed(s.startedAt)}` : ''}
                          </span>
                        </span>
                        <span className={s.state === 'waiting' ? styles.nowWait : styles.now}>
                          {nowText(s)}
                        </span>
                        <span className={styles.num}>
                          {formatTokens(s.tokens)} tok
                          <span className={styles.sub}>contexto {Math.round(s.contextPct)} %</span>
                        </span>
                      </button>
                      {sOpen && (
                        <div className={styles.detail}>
                          {s.recent.length === 0 ? (
                            <span className={styles.sub}>Todavía no ha hecho nada.</span>
                          ) : (
                            <ul className={styles.timeline}>
                              {s.recent.map((a, i) => (
                                <li key={i}>
                                  <span className={styles.time}>{clockOf(a.at) ?? ''}</span> {ACTION_VERB[a.kind]} {a.kind === 'other' ? a.tool : <code>{a.detail}</code>}
                                </li>
                              ))}
                            </ul>
                          )}
                          <button className={styles.link} onClick={() => navigate('terminals', { focusTerminalId: s.terminalId })}>
                            ir al terminal →
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import type { Agent } from '../types/agent';
import type { Project } from '../types/session';
import type { AgentEvent, AgentRoute, Autonomy, LoggedMessage, Triage } from '../types/autonomy';
import styles from './AgentNotes.module.css';
import field from '../screens/Agents.module.css';

const KIND_LABEL: Record<AgentRoute['matchKind'], string> = { tag: 'etiqueta', list: 'lista', text: 'en el título' };

/**
 * AUTONOMÍA (spec 14): how far the agents go alone, where you're told, the
 * triage rules, the chief's rounds, and the record of every message and event.
 */
export function AutonomyPanel({ agents, projects }: { agents: Agent[]; projects: Project[] }) {
  const [a, setA] = useState<Autonomy | null>(null);
  const [routes, setRoutes] = useState<AgentRoute[]>([]);
  const [timeline, setTimeline] = useState<LoggedMessage[]>([]);
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [tab, setTab] = useState<'rules' | 'settings' | 'log'>('rules');
  const [draft, setDraft] = useState<{ matchKind: AgentRoute['matchKind']; matchValue: string; agentId: string; projectId: string; mode: AgentRoute['mode'] }>({ matchKind: 'tag', matchValue: '', agentId: '', projectId: '', mode: 'auto' });
  const [roundBusy, setRoundBusy] = useState(false);
  const [lastRound, setLastRound] = useState<Triage | null>(null);
  const workers = agents.filter((x) => x.kind !== 'chief');
  const name = (id: string) => agents.find((x) => x.id === id)?.name ?? '¿?';
  const projectName = (id: string | null) => (id ? projects.find((p) => p.id === id)?.name ?? id : 'todos');

  const load = useCallback(() => {
    invoke<Autonomy>('autonomy_settings').then(setA).catch(() => setA(null));
    invoke<AgentRoute[]>('list_agent_routes').then(setRoutes).catch(() => setRoutes([]));
    invoke<LoggedMessage[]>('agent_timeline').then(setTimeline).catch(() => setTimeline([]));
    invoke<AgentEvent[]>('agent_events').then(setEvents).catch(() => setEvents([]));
  }, []);

  useEffect(() => {
    load();
    const offs = ['autonomy-changed', 'agent-messages-changed', 'agent-events-changed'].map((e) => listen(e, load));
    return () => offs.forEach((o) => o.then((f) => f()));
  }, [load]);

  const save = async (next: Autonomy) => {
    setA(next);
    try {
      setA(await invoke<Autonomy>('save_autonomy_settings', { settings: next }));
    } catch (e) {
      toastError(String(e));
      load();
    }
  };

  const addRule = async () => {
    if (!draft.matchValue.trim() || !draft.agentId) return;
    try {
      await invoke('save_agent_route', { input: { id: null, projectId: draft.projectId || null, matchKind: draft.matchKind, matchValue: draft.matchValue, agentId: draft.agentId, mode: draft.mode } });
      setDraft((d) => ({ ...d, matchValue: '' }));
      load();
    } catch (e) {
      toastError(String(e));
    }
  };

  const round = async () => {
    setRoundBusy(true);
    try {
      setLastRound(await invoke<Triage>('run_chief_round'));
      load();
    } catch (e) {
      toastError(String(e));
    } finally {
      setRoundBusy(false);
    }
  };

  if (!a) return null;
  const select = { font: '500 12px var(--font-ui)', background: 'var(--panel2)', color: 'var(--txt)', border: '1px solid var(--line)', borderRadius: 6, padding: '3px 6px' } as const;

  return (
    <div className={styles.notes}>
      <div className={field.skills}>
        {(['rules', 'settings', 'log'] as const).map((t) => (
          <button key={t} className={tab === t ? field.skillOn : field.skill} onClick={() => setTab(t)}>
            {t === 'rules' ? 'Reglas de reparto' : t === 'settings' ? 'Ajustes y avisos' : 'Registro'}
          </button>
        ))}
        <Button size="sm" variant="outline" disabled={roundBusy} onClick={() => void round()} title="Reparte el backlog por las reglas, busca tarjetas paradas y te deja un resumen. Lo que ninguna regla reparte va al jefe.">
          {roundBusy ? 'repartiendo…' : 'Ronda ahora'}
        </Button>
      </div>
      {lastRound && (
        <span className={styles.text}>
          Ronda: {lastRound.assigned.length} asignada(s) · {lastRound.proposed.length} propuesta(s) · {lastRound.unrouted.length} al jefe
          {lastRound.errors.length > 0 && <span style={{ color: 'var(--amber)' }}> · {lastRound.errors.join(' · ')}</span>}
        </span>
      )}

      {tab === 'rules' && (
        <>
          <span className={styles.scope}>
            Una tarea cuya etiqueta, lista o título coincide va a ese agente: sola («auto») o como propuesta para ti. Lo que ninguna regla reparte lo decide el jefe. «📌
            Siempre así» en una propuesta del jefe crea la regla.
          </span>
          <ul className={styles.list}>
            {routes.map((r) => (
              <li key={r.id} className={styles.item}>
                <span className={styles.scope}>{r.origin === 'learned' ? '📌' : '•'}</span>
                <span className={styles.text}>
                  {KIND_LABEL[r.matchKind]} <b>{r.matchKind === 'tag' ? `#${r.matchValue}` : r.matchValue}</b> → <b>{name(r.agentId)}</b>
                  <span className={styles.scope}>
                    {' '}
                    · {r.mode === 'auto' ? 'sola' : 'te la propone'} · proyecto {projectName(r.projectId)}
                  </span>
                </span>
                <button className={styles.remove} title="Borrar la regla" onClick={() => invoke('delete_agent_route', { id: r.id }).then(load).catch((e) => toastError(String(e)))}>
                  ×
                </button>
              </li>
            ))}
            {routes.length === 0 && <span className={styles.scope}>Sin reglas: reparten las etiquetas de «qué trabajo acepta» y, si no, el jefe.</span>}
          </ul>
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', alignItems: 'center' }}>
            <select style={select} value={draft.matchKind} onChange={(e) => setDraft({ ...draft, matchKind: e.target.value as AgentRoute['matchKind'] })}>
              <option value="tag">etiqueta</option>
              <option value="list">lista</option>
              <option value="text">en el título</option>
            </select>
            <input style={{ ...select, width: 120 }} placeholder={draft.matchKind === 'tag' ? '#prd' : draft.matchKind === 'list' ? 'Backend' : 'PRD'} value={draft.matchValue} onChange={(e) => setDraft({ ...draft, matchValue: e.target.value })} />
            <span className={styles.scope}>→</span>
            <select style={select} value={draft.agentId} onChange={(e) => setDraft({ ...draft, agentId: e.target.value })}>
              <option value="">agente…</option>
              {workers.map((w) => (
                <option key={w.id} value={w.id}>
                  {w.name}
                </option>
              ))}
            </select>
            <select style={select} value={draft.projectId} onChange={(e) => setDraft({ ...draft, projectId: e.target.value })}>
              <option value="">todos los proyectos</option>
              {projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
            <select style={select} value={draft.mode} onChange={(e) => setDraft({ ...draft, mode: e.target.value as AgentRoute['mode'] })}>
              <option value="auto">sola</option>
              <option value="propose">propuesta</option>
            </select>
            <Button size="sm" disabled={!draft.matchValue.trim() || !draft.agentId} onClick={() => void addRule()}>
              Añadir regla
            </Button>
          </div>
        </>
      )}

      {tab === 'settings' && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <label className={styles.text}>
            <input type="checkbox" checked={a.channel} onChange={(e) => void save({ ...a, channel: e.target.checked })} /> Canal de Hangar: los mensajes despiertan la
            sesión del agente (Claude Code) sin escribir en su terminal. <span className={styles.scope}>Se aplica a las terminales que abras desde ahora.</span>
          </label>
          <label className={styles.text}>
            <input type="checkbox" checked={a.strict} onChange={(e) => void save({ ...a, strict: e.target.checked })} /> Supervisor estricto: ninguna regla asigna sola; todo
            reparto es una propuesta para ti.
          </label>
          <label className={styles.text}>
            Límite por agente:{' '}
            <input type="number" min={1} max={500} style={{ ...select, width: 64 }} value={a.hourlyLimit} onChange={(e) => void save({ ...a, hourlyLimit: Number(e.target.value) || 1 })} /> pasos
            autónomos por hora (mensajes a otros agentes y acciones «actuar»). Pasado el límite, lo siguiente queda como propuesta.
          </label>
          <label className={styles.text}>
            Rondas del jefe (HH:MM, separadas por espacio):{' '}
            <input
              style={{ ...select, width: 140 }}
              defaultValue={a.rounds.join(' ')}
              onBlur={(e) => void save({ ...a, rounds: e.target.value.split(/[\s,]+/).filter(Boolean) })}
            />
          </label>
          <span className={field.label}>¿DÓNDE TE AVISO?</span>
          <label className={styles.text}>
            Chats conectados (Telegram, Slack, Discord):{' '}
            <select style={select} value={a.notify.chat} onChange={(e) => void save({ ...a, notify: { ...a.notify, chat: e.target.value as Autonomy['notify']['chat'] } })}>
              <option value="away">solo si no estás en el Mac</option>
              <option value="always">siempre</option>
              <option value="never">nunca</option>
            </select>
            {a.notify.chat === 'away' && (
              <>
                {' '}
                tras{' '}
                <input type="number" min={0} max={120} style={{ ...select, width: 56 }} value={a.notify.awayMinutes} onChange={(e) => void save({ ...a, notify: { ...a.notify, awayMinutes: Number(e.target.value) || 0 } })} /> min sin
                tocarlo (y si sigue sin respuesta)
              </>
            )}
          </label>
          <label className={styles.text}>
            Un permiso que nadie contesta:{' '}
            <select style={select} value={a.notify.unanswered} onChange={(e) => void save({ ...a, notify: { ...a.notify, unanswered: e.target.value as Autonomy['notify']['unanswered'] } })}>
              <option value="deny">se deniega a los 30 min (el agente espera)</option>
              <option value="keep">sigue esperando (hasta 12 h)</option>
            </select>{' '}
            <span className={styles.scope}>Nunca se aprueba solo.</span>
          </label>
        </div>
      )}

      {tab === 'log' && (
        <>
          <span className={field.label}>MENSAJES</span>
          <ul className={styles.list}>
            {timeline.slice(0, 40).map((m) => (
              <li key={m.id} className={styles.item} style={{ gridTemplateColumns: 'auto 1fr' }}>
                <span className={styles.scope}>{new Date(m.createdAt).toLocaleString([], { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })}</span>
                <span className={styles.text}>
                  <b>{m.from.label}</b> → <b>{m.to.label}</b>: {m.text.length > 220 ? `${m.text.slice(0, 220)}…` : m.text}
                  <span className={styles.scope}>
                    {' '}
                    · {m.via}
                    {m.state !== 'sent' ? ` · ${m.state}` : ''}
                  </span>
                </span>
              </li>
            ))}
            {timeline.length === 0 && <span className={styles.scope}>Todavía nadie se ha escrito.</span>}
          </ul>
          <span className={field.label}>EVENTOS</span>
          <ul className={styles.list}>
            {events
              .filter((e) => e.kind !== 'triaged')
              .slice(0, 30)
              .map((e) => (
                <li key={e.id} className={styles.item} style={{ gridTemplateColumns: 'auto 1fr' }}>
                  <span className={styles.scope}>{new Date(e.createdAt).toLocaleString([], { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })}</span>
                  <span className={styles.text}>
                    {e.summary}
                    <span className={styles.scope}> · {e.outcome ?? 'pendiente'}</span>
                  </span>
                </li>
              ))}
          </ul>
        </>
      )}
    </div>
  );
}

import { useEffect, useMemo, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import { invoke } from '../lib/invoke';
import { Button } from './ui/button';
import { toastError } from './ErrorOverlay';
import type { Account } from '../types/account';
import type { Project } from '../types/session';
import type { TerminalInfo } from '../types/terminal';
import { MODE_LABEL, PLACE_LABEL, type Agent, type Place, type WorkMode } from '../types/agent';
import styles from './AgentOpenPanel.module.css';

/**
 * "Agent + directory": pick one of your agents, any folder, and how it works
 * there. The account is the agent's — shown, never chosen here.
 *
 * Shared by the New terminal picker, the Agents screen and the palette, so the
 * rules for where an agent may edit live in one place (the backend's
 * `describe_agent_place`) and are shown the same way everywhere.
 */
export function AgentOpenPanel({
  projects,
  initialAgentId,
  onOpened,
  onManage,
}: {
  projects: Project[];
  initialAgentId?: string;
  onOpened: (info: TerminalInfo) => void;
  /** Takes the user to the Agents screen (create one, fix its account). */
  onManage?: () => void;
}) {
  const [agents, setAgents] = useState<Agent[] | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [agentId, setAgentId] = useState<string | null>(initialAgentId ?? null);
  const [path, setPath] = useState<string | null>(null);
  const [place, setPlace] = useState<Place | null>(null);
  const [placeError, setPlaceError] = useState<string | null>(null);
  const [mode, setMode] = useState<WorkMode>('read');
  const [confirmEdit, setConfirmEdit] = useState(false);
  const [worktreeName, setWorktreeName] = useState('');
  const [opening, setOpening] = useState(false);

  useEffect(() => {
    Promise.all([invoke<Agent[]>('list_agents'), invoke<Account[]>('list_accounts')])
      .then(([list, accs]) => {
        setAgents(list);
        setAccounts(accs);
        if (!initialAgentId && list.length === 1) setAgentId(list[0].id);
      })
      .catch((e) => toastError(String(e)));
  }, [initialAgentId]);

  const agent = agents?.find((a) => a.id === agentId) ?? null;
  // The chief (spec 12) works in no folder: it has its own session.
  const isChief = agent?.kind === 'chief';
  const account = accounts.find((a) => a.id === agent?.accountId) ?? null;

  // Every time the folder changes, ask the backend what it is: the modes on
  // offer come from there, not from guesses here.
  useEffect(() => {
    setPlace(null);
    setPlaceError(null);
    setConfirmEdit(false);
    if (!path) return;
    let live = true;
    invoke<Place>('describe_agent_place', { path })
      .then((p) => {
        if (!live) return;
        setPlace(p);
        setMode('read');
      })
      .catch((e) => live && setPlaceError(String(e)));
    return () => {
      live = false;
    };
  }, [path]);

  // The agent's usual folders first, then your projects — without repeats.
  const places = useMemo(() => {
    const seen = new Set<string>();
    const out: { path: string; label: string; hint: string }[] = [];
    for (const dir of agent?.dirs ?? []) {
      if (seen.has(dir)) continue;
      seen.add(dir);
      out.push({ path: dir, label: dir.split('/').pop() || dir, hint: 'habitual' });
    }
    // Its own projects first, then the rest.
    const own = agent?.projects ?? [];
    const ordered = [...projects.filter((p) => own.includes(p.id)), ...projects.filter((p) => !p.hidden && !own.includes(p.id))];
    for (const p of ordered) {
      if (seen.has(p.path)) continue;
      seen.add(p.path);
      out.push({ path: p.path, label: p.name, hint: own.includes(p.id) ? 'su proyecto' : 'proyecto' });
    }
    return out;
  }, [agent, projects]);

  const explore = async () => {
    const picked = await open({ directory: true, multiple: false, title: 'Elige la carpeta del agente' });
    if (typeof picked === 'string') setPath(picked);
  };

  const needsConfirm = mode === 'edit' && !!place?.editNeedsConfirmation;
  const canOpen = !!agent && !!agent.accountId && !!place && place.modes.includes(mode) && (!needsConfirm || confirmEdit) && !opening;

  const openChief = async () => {
    setOpening(true);
    try {
      onOpened(await invoke<TerminalInfo>('open_chief', { cols: 100, rows: 30 }));
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpening(false);
    }
  };

  const openIt = async () => {
    if (!agent || !place) return;
    setOpening(true);
    try {
      const info = await invoke<TerminalInfo>('open_agent_terminal', {
        agentId: agent.id,
        path: place.path,
        mode,
        worktreeName: mode === 'worktree' && worktreeName.trim() ? worktreeName.trim() : null,
        cols: 80,
        rows: 24,
      });
      onOpened(info);
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpening(false);
    }
  };

  if (agents === null) return <span className={styles.dim}>cargando agentes…</span>;
  if (agents.length === 0) {
    return (
      <div className={styles.empty}>
        <span>Todavía no tienes agentes. Un agente es una ficha con su cuenta, su modelo y su rol.</span>
        {onManage && (
          <Button size="sm" onClick={onManage}>
            Crear un agente
          </Button>
        )}
      </div>
    );
  }

  return (
    <div className={styles.panel}>
      <span className={styles.label}>AGENTE</span>
      <div className={styles.agentRow}>
        {agents.map((a) => (
          <button key={a.id} className={a.id === agentId ? styles.agentOn : styles.agent} onClick={() => setAgentId(a.id)}>
            <span className={styles.avatar} style={{ background: a.color }}>
              {a.name.slice(0, 1).toUpperCase()}
            </span>
            <span className={styles.agentName}>
              {a.name}
              {a.kind === 'chief' && <span className={styles.dim}> · jefe</span>}
            </span>
          </button>
        ))}
      </div>
      {agent && (
        <span className={styles.account}>
          Cuenta: <b>{account ? account.name : 'sin cuenta'}</b>
          {agent.model && <> · {agent.model}</>} — la pone el agente
          {!agent.accountId && onManage && (
            <button className={styles.link} onClick={onManage}>
              ponerle una cuenta
            </button>
          )}
        </span>
      )}

      {agent && isChief && (
        <div className={styles.actions}>
          <span className={styles.dim}>
            Es tu jefe: no trabaja en una carpeta. Reparte el backlog entre tus agentes —lee cada tarea, mira si ya está hecha y propone a quién va— y tú
            lo apruebas en Agentes › JEFE.
          </span>
          <Button size="sm" disabled={!agent.accountId || opening} onClick={() => void openChief()}>
            {opening ? 'abriendo…' : 'Hablar con el jefe'}
          </Button>
        </div>
      )}

      {agent && !isChief && (
        <>
          <span className={styles.label}>DIRECTORIO</span>
          <div className={styles.placeList}>
            {places.map((p) => (
              <button key={p.path} className={p.path === path ? styles.placeOn : styles.place} onClick={() => setPath(p.path)} title={p.path}>
                <span className={styles.placeName}>{p.label}</span>
                <span className={styles.placeHint}>{p.hint}</span>
              </button>
            ))}
            <button className={styles.place} onClick={explore}>
              <span className={styles.placeName}>Explorar…</span>
              <span className={styles.placeHint}>cualquier carpeta</span>
            </button>
          </div>
        </>
      )}

      {!isChief && placeError && <span className={styles.error}>{placeError}</span>}
      {!isChief && place && (
        <>
          <span className={styles.where}>
            <code>{place.path}</code> · {PLACE_LABEL[place.kind]}
            {place.projectName && place.kind !== 'project' && <> · del proyecto {place.projectName}</>}
          </span>
          <span className={styles.label}>CÓMO TRABAJA</span>
          <div className={styles.modes}>
            {(['read', 'edit', 'worktree'] as WorkMode[]).map((m) => {
              const available = place.modes.includes(m);
              return (
                <button
                  key={m}
                  className={m === mode ? styles.modeOn : styles.mode}
                  disabled={!available}
                  onClick={() => {
                    setMode(m);
                    setConfirmEdit(false);
                  }}
                  title={!available ? (m === 'worktree' ? 'Solo en un proyecto de Hangar con git' : undefined) : undefined}
                >
                  <span className={styles.modeName}>{MODE_LABEL[m].label}</span>
                  <span className={styles.modeHint}>{available ? MODE_LABEL[m].hint : 'añade la carpeta como proyecto para tener worktree'}</span>
                </button>
              );
            })}
          </div>
          {mode === 'worktree' && (
            <input
              className={styles.input}
              placeholder={`nombre de la rama (por defecto ${agent?.slug}-fecha)`}
              value={worktreeName}
              onChange={(e) => setWorktreeName(e.target.value)}
            />
          )}
          {needsConfirm && (
            <label className={styles.confirm}>
              <input type="checkbox" checked={confirmEdit} onChange={(e) => setConfirmEdit(e.target.checked)} />
              Esta carpeta no tiene git: lo que cambie el agente no se puede deshacer con git. Entendido.
            </label>
          )}
          <div className={styles.actions}>
            <code className={styles.console}>
              hangar agent {agent?.slug} {place.path}
              {mode === 'edit' ? ' --edit' : mode === 'worktree' ? ' --worktree' : ''}
            </code>
            <Button size="sm" disabled={!canOpen} onClick={openIt}>
              {opening ? 'abriendo…' : 'Abrir'}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

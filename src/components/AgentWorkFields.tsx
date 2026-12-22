import { useEffect, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import type { Project } from '../types/session';
import type { KnowledgeSource } from '../types/knowledge';
import type { SourceScope, TaskSource, TaskSourceLink } from '../types/task';
import styles from '../screens/Agents.module.css';

/**
 * PROYECTOS Y REPOS: the projects an agent works on. For each, its repo folder
 * and the ClickUp list it reads — both belong to the project, so changing them
 * here changes them for every agent of that project.
 */
export function AgentProjectsField({
  value,
  onChange,
  projects,
  chief,
  onProjectsChanged,
}: {
  value: string[] | null;
  onChange: (next: string[] | null) => void;
  projects: Project[];
  chief: boolean;
  onProjectsChanged: () => void;
}) {
  const [missing, setMissing] = useState<string[]>([]);
  const [sources, setSources] = useState<TaskSource[]>([]);
  const [links, setLinks] = useState<Record<string, TaskSourceLink[]>>({});
  const [scopes, setScopes] = useState<Record<string, SourceScope[] | 'loading'>>({});
  const chosen = value ?? [];

  const loadMissing = () => invoke<string[]>('missing_project_paths').then(setMissing).catch(() => setMissing([]));
  useEffect(() => {
    void loadMissing();
    invoke<TaskSource[]>('list_task_sources').then(setSources).catch(() => setSources([]));
  }, [projects]);

  const chosenKey = chosen.join(',');
  useEffect(() => {
    for (const id of chosen) {
      invoke<TaskSourceLink[]>('list_task_source_links', { projectId: id })
        .then((l) => setLinks((prev) => ({ ...prev, [id]: l })))
        .catch(() => setLinks((prev) => ({ ...prev, [id]: [] })));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chosenKey]);

  // The lists of a ClickUp source: several round-trips, so only once and only
  // when a chosen project is there to use them.
  const clickup = sources.filter((s) => s.kind === 'clickup');
  useEffect(() => {
    if (chosen.length === 0) return;
    for (const s of clickup) {
      if (scopes[s.id]) continue;
      setScopes((prev) => ({ ...prev, [s.id]: 'loading' }));
      invoke<SourceScope[]>('list_source_scopes', { sourceId: s.id })
        .then((found) => setScopes((prev) => ({ ...prev, [s.id]: found })))
        .catch(() => setScopes((prev) => ({ ...prev, [s.id]: [] })));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chosenKey, sources]);

  const toggle = (id: string) => {
    const next = chosen.includes(id) ? chosen.filter((p) => p !== id) : [...chosen, id];
    onChange(next.length ? next : null);
  };

  const moveFolder = async (project: Project) => {
    const picked = await open({ directory: true, multiple: false, defaultPath: missing.includes(project.id) ? undefined : project.path });
    if (typeof picked !== 'string') return;
    try {
      await invoke<Project>('set_project_path', { id: project.id, path: picked });
      onProjectsChanged();
      void loadMissing();
    } catch (e) {
      toastError(String(e));
    }
  };

  const setList = async (projectId: string, source: TaskSource, scopeId: string) => {
    const current = links[projectId]?.find((l) => l.sourceId === source.id);
    try {
      if (!scopeId) {
        if (current) await invoke('unlink_task_source', { projectId, sourceId: source.id });
      } else {
        await invoke('link_task_source', { projectId, sourceId: source.id, scopeId, branchTemplate: current?.branchTemplate ?? null });
      }
      const fresh = await invoke<TaskSourceLink[]>('list_task_source_links', { projectId });
      setLinks((prev) => ({ ...prev, [projectId]: fresh }));
    } catch (e) {
      toastError(String(e));
    }
  };

  // Two projects with one name are told apart by their folder.
  const twins = (p: Project) => projects.filter((o) => o.name.toLowerCase() === p.name.toLowerCase()).length > 1;

  return (
    <div className={styles.field}>
      <span className={styles.label}>PROYECTOS Y REPOS</span>
      <span className={styles.hint}>
        {chief
          ? 'Dónde reparte el trabajo: su backlog sale de estos proyectos. Sin ninguno, usa los de sus agentes.'
          : 'Con qué proyectos trabaja: el jefe solo le da tareas de estos. Sin ninguno, de cualquiera.'}
      </span>
      <div className={styles.skills}>
        {projects
          .filter((p) => !p.hidden || chosen.includes(p.id))
          .map((p) => (
            <button
              key={p.id}
              className={chosen.includes(p.id) ? styles.skillOn : styles.skill}
              onClick={() => toggle(p.id)}
              title={p.path}
            >
              {p.name}
              {twins(p) && ` · ${p.path.split('/').slice(-2).join('/')}`}
              {missing.includes(p.id) && ' ⚠'}
            </button>
          ))}
      </div>
      {chosen.map((id) => {
        const p = projects.find((x) => x.id === id);
        if (!p) return null;
        const gone = missing.includes(id);
        return (
          <div key={id} className={styles.hint} style={{ borderLeft: '2px solid var(--line)', paddingLeft: 8 }}>
            <b>{p.name}</b> — repo: <code>{p.path}</code>{' '}
            {gone ? <span className={styles.warn}>carpeta no encontrada</span> : '✓'}{' '}
            <button className={styles.skill} onClick={() => void moveFolder(p)}>
              Cambiar carpeta…
            </button>
            {clickup.map((s) => {
              const link = links[id]?.find((l) => l.sourceId === s.id);
              const found = scopes[s.id];
              return (
                <div key={s.id}>
                  lista de {s.label}:{' '}
                  <select
                    className={styles.input}
                    style={{ display: 'inline-block', width: 'auto', padding: '2px 6px' }}
                    value={link?.scopeId ?? ''}
                    disabled={found === 'loading' || found === undefined}
                    onChange={(e) => void setList(id, s, e.target.value)}
                  >
                    <option value="">{found === 'loading' ? 'cargando listas…' : 'todo lo asignado a ti (sin lista)'}</option>
                    {Array.isArray(found) && found.map((sc) => <option key={sc.id} value={sc.id}>{sc.path}</option>)}
                  </select>
                </div>
              );
            })}
          </div>
        );
      })}
      {chosen.length > 0 && (
        <span className={styles.hint}>La carpeta y la lista son del proyecto: si las cambias, cambian para todos sus agentes.</span>
      )}
    </div>
  );
}

/** DOCUMENTACIÓN: which docs sources it reads — read-only, through Hangar. */
export function AgentDocsField({ value, onChange }: { value: string[] | null; onChange: (next: string[] | null) => void }) {
  const [sources, setSources] = useState<KnowledgeSource[] | null>(null);
  useEffect(() => {
    invoke<KnowledgeSource[]>('list_knowledge_sources').then(setSources).catch(() => setSources([]));
  }, []);
  const chosen = value ?? [];
  return (
    <div className={styles.field}>
      <span className={styles.label}>DOCUMENTACIÓN</span>
      <div className={styles.skills}>
        <button className={value === null ? styles.skillOn : styles.skill} onClick={() => onChange(null)}>
          la de sus proyectos
        </button>
        {(sources ?? []).map((s) => {
          const on = chosen.includes(s.id);
          return (
            <button
              key={s.id}
              className={on ? styles.skillOn : styles.skill}
              onClick={() => {
                const next = on ? chosen.filter((id) => id !== s.id) : [...chosen, s.id];
                onChange(next.length ? next : null);
              }}
            >
              {s.label}
            </button>
          );
        })}
      </div>
      {sources?.length === 0 && <span className={styles.hint}>No hay documentación conectada: añádela en Ajustes › docs.</span>}
      <span className={styles.hint}>Solo lectura: el agente consulta, nunca escribe, y el token no sale de Hangar.</span>
    </div>
  );
}

import { useCallback, useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import { STATUS_ROLES, type RoleMap, type SourceRoles } from '../types/cards';
import styles from './MemoryRolesField.module.css';

/**
 * Which real status of each tracker plays the four roles an agent card moves
 * between (spec 4). The statuses are read from the tracker, never changed
 * here; an agent then moves only its own task, only along five steps.
 */
export function TaskRolesField({ projectId }: { projectId: string }) {
  const [sources, setSources] = useState<SourceRoles[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [dirty, setDirty] = useState<Record<string, boolean>>({});

  const load = useCallback(() => {
    setLoading(true);
    invoke<SourceRoles[]>('get_task_roles', { projectId })
      .then((s) => {
        setSources(s);
        setDirty({});
      })
      .catch((e) => toastError(String(e)))
      .finally(() => setLoading(false));
  }, [projectId]);

  useEffect(() => {
    setSources(null);
  }, [projectId]);

  const set = (sourceId: string, key: keyof RoleMap, value: string) => {
    setSources((list) => list?.map((s) => (s.sourceId === sourceId ? { ...s, map: { ...s.map, [key]: value || null } } : s)) ?? null);
    setDirty((d) => ({ ...d, [sourceId]: true }));
  };

  const save = (s: SourceRoles) =>
    invoke('save_task_roles', { projectId, sourceId: s.sourceId, map: s.map })
      .then(() => setDirty((d) => ({ ...d, [s.sourceId]: false })))
      .catch((e) => toastError(String(e)));

  return (
    <div className={styles.field}>
      <span className={styles.label}>ESTADOS PARA LOS AGENTES</span>
      <span className={styles.hint}>
        Qué estado real de tu gestor hace cada papel. Un agente solo mueve la tarea de su tarjeta, y solo así: por hacer → en marcha →
        pausa ↔ en marcha → en revisión. Nunca una tarea padre. Leer los estados no cambia nada en el gestor.
      </span>
      {!sources && (
        <div className={styles.actions}>
          <Button size="sm" variant="outline" disabled={loading} onClick={load}>
            {loading ? 'Leyendo estados…' : 'Leer los estados'}
          </Button>
        </div>
      )}
      {sources?.length === 0 && <span className={styles.note}>No hay gestores de tareas conectados.</span>}
      {sources?.map((s) => (
        <div key={s.sourceId} className={styles.role}>
          <div className={styles.roleHead}>
            <span className={styles.roleName}>{s.label}</span>
            <span className={styles.roleHow}>{s.kind}</span>
            {dirty[s.sourceId] && (
              <Button size="sm" onClick={() => save(s)}>
                Guardar
              </Button>
            )}
          </div>
          {s.kind !== 'clickup' ? (
            <span className={styles.note}>Sin estados que mover: las tarjetas funcionan, pero sin task_status.</span>
          ) : (
            STATUS_ROLES.map((r) => (
              <label key={r.key} className={styles.statusRow}>
                <span className={styles.statusName}>{r.label}</span>
                <input
                  className={styles.input}
                  list={`statuses-${s.sourceId}`}
                  value={s.map[r.key] ?? ''}
                  placeholder="estado real"
                  onChange={(e) => set(s.sourceId, r.key, e.target.value)}
                />
                <span className={styles.roleHow}>{r.hint}</span>
              </label>
            ))
          )}
          <datalist id={`statuses-${s.sourceId}`}>
            {s.statuses.map((st) => (
              <option key={st} value={st} />
            ))}
          </datalist>
          {s.note && <span className={styles.warn}>{s.note}</span>}
        </div>
      ))}
    </div>
  );
}

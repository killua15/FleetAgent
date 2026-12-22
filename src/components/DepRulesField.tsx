import { useCallback, useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import { DEP_ACTIONS, type DepAction, type SourceRules } from '../types/deps';
import styles from './MemoryRolesField.module.css';

/**
 * What happens to a card that waits on a task, by that task's status (spec
 * 6). The statuses are read from the tracker, never changed here.
 */
export function DepRulesField({ projectId }: { projectId: string }) {
  const [sources, setSources] = useState<SourceRules[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [dirty, setDirty] = useState<Record<string, boolean>>({});

  const load = useCallback(() => {
    setLoading(true);
    invoke<SourceRules[]>('get_dep_rules', { projectId })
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

  const set = (sourceId: string, status: string, action: DepAction) => {
    setSources((list) => list?.map((s) => (s.sourceId === sourceId ? { ...s, statuses: s.statuses.map((r) => (r.status === status ? { ...r, action } : r)) } : s)) ?? null);
    setDirty((d) => ({ ...d, [sourceId]: true }));
  };

  const save = (s: SourceRules) =>
    invoke('save_dep_rules', { projectId, sourceId: s.sourceId, rules: Object.fromEntries(s.statuses.map((r) => [r.status, r.action])) })
      .then(() => setDirty((d) => ({ ...d, [s.sourceId]: false })))
      .catch((e) => toastError(String(e)));

  return (
    <div className={styles.field}>
      <span className={styles.label}>DEPENDENCIAS</span>
      <span className={styles.hint}>
        Qué pasa con una tarjeta que depende de otra tarea según el estado de esa otra. Por defecto: hecha → arranca desde la base; en
        revisión → puede arrancar apilada sobre su rama (nunca sobre la tarea de un compañero); en pausa → espera y para a las que dependen;
        el resto → espera. Como mucho 4 apiladas sin fusionar. Leer los estados no cambia nada en el gestor.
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
          {s.statuses.length === 0 && <span className={styles.note}>Todavía no se ha leído ningún estado de este gestor.</span>}
          {s.statuses.map((r) => (
            <label key={r.status} className={styles.statusRow}>
              <span className={styles.statusName}>{r.status}</span>
              <select className={styles.input} value={r.action} onChange={(e) => set(s.sourceId, r.status, e.target.value as DepAction)}>
                {DEP_ACTIONS.map((a) => (
                  <option key={a.value} value={a.value}>
                    {a.label}
                    {a.value === r.default ? ' (por defecto)' : ''}
                  </option>
                ))}
              </select>
              <span className={styles.roleHow}>{r.kind ?? ''}</span>
            </label>
          ))}
          {s.note && <span className={styles.warn}>{s.note}</span>}
        </div>
      ))}
    </div>
  );
}

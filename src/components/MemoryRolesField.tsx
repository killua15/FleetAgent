import { useCallback, useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import {
  KIND_LABEL,
  KIND_PLACEHOLDER,
  ROLE_META,
  ROLE_ORDER,
  kindsFor,
  type MemoryPreview,
  type MemoryRole,
  type MemorySettings,
  type RoleEntry,
  type RoleProposal,
} from '../types/memory';
import styles from './MemoryRolesField.module.css';

/**
 * What each documentation role is in this project (spec 3): Hangar proposes,
 * the user corrects once and saves. Every role is optional. "Ver qué carga"
 * shows the very text an agent opened here would get (without its notes).
 */
export function MemoryRolesField({ projectId }: { projectId: string }) {
  const [settings, setSettings] = useState<MemorySettings | null>(null);
  const [draft, setDraft] = useState<RoleEntry[]>([]);
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState<'' | 'propose' | 'save' | 'preview'>('');
  const [notes, setNotes] = useState<string[]>([]);
  const [preview, setPreview] = useState<MemoryPreview | null>(null);

  const load = useCallback(() => {
    invoke<MemorySettings>('get_memory_settings', { projectId })
      .then((s) => {
        setSettings(s);
        setDraft(s.roles);
        setDirty(false);
        setPreview(null);
        setNotes([]);
      })
      .catch((e) => toastError(String(e)));
  }, [projectId]);

  useEffect(load, [load]);

  const change = (next: RoleEntry[]) => {
    setDraft(next);
    setDirty(true);
    setPreview(null);
  };

  const propose = async () => {
    setBusy('propose');
    try {
      const p = await invoke<RoleProposal>('propose_memory_roles', { projectId });
      setNotes(p.notes);
      if (p.entries.length === 0) {
        setNotes((n) => [...n, 'No he encontrado nada con nombres conocidos: añade los roles a mano.']);
      } else {
        change(p.entries);
      }
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusy('');
    }
  };

  const save = async () => {
    setBusy('save');
    try {
      const saved = await invoke<RoleEntry[]>('save_memory_roles', { projectId, entries: draft });
      setDraft(saved);
      setDirty(false);
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusy('');
    }
  };

  const showPreview = async () => {
    setBusy('preview');
    try {
      setPreview(await invoke<MemoryPreview>('preview_memory', { projectId, entries: draft }));
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusy('');
    }
  };

  if (!settings) return null;
  const sourceOf = (id: string | null) => settings.sources.find((s) => s.id === id) ?? null;
  const update = (index: number, patch: Partial<RoleEntry>) =>
    change(
      draft.map((e, i) => {
        if (i !== index) return e;
        const next = { ...e, ...patch };
        if (!kindsFor(sourceOf(next.sourceId)).includes(next.kind)) next.kind = kindsFor(sourceOf(next.sourceId))[0];
        return next;
      }),
    );
  const add = (role: MemoryRole) => change([...draft, { role, sourceId: null, kind: 'path', value: '', label: '' }]);

  return (
    <div className={styles.field}>
      <span className={styles.label}>MEMORIA DE LOS AGENTES</span>
      <span className={styles.hint}>
        Qué documentación cumple cada rol en este proyecto. Hangar la lee al abrir un agente: no la copia ni la
        modifica. Todos los roles son opcionales. Lo que se carga entero tiene un tope de{' '}
        {settings.budget.toLocaleString('es')} caracteres; lo que no cabe entra como índice.
      </span>
      <div className={styles.actions}>
        <Button size="sm" variant="outline" disabled={busy !== ''} onClick={propose}>
          {busy === 'propose' ? 'Buscando…' : 'Proponer'}
        </Button>
        <Button size="sm" variant="outline" disabled={busy !== ''} onClick={showPreview}>
          {busy === 'preview' ? 'Leyendo…' : 'Ver qué carga'}
        </Button>
        {dirty && (
          <>
            <Button size="sm" disabled={busy !== ''} onClick={save}>
              {busy === 'save' ? 'Guardando…' : 'Guardar'}
            </Button>
            <Button size="sm" variant="ghost" disabled={busy !== ''} onClick={load}>
              Descartar
            </Button>
          </>
        )}
      </div>
      {notes.map((n) => (
        <span key={n} className={styles.note}>
          {n}
        </span>
      ))}
      {dirty && <span className={styles.note}>Sin guardar: revisa la propuesta y pulsa Guardar.</span>}
      {ROLE_ORDER.map((role) => (
        <div key={role} className={styles.role}>
          <div className={styles.roleHead}>
            <span className={styles.roleName}>{ROLE_META[role].label}</span>
            <span className={styles.roleHow}>{ROLE_META[role].how}</span>
            <button className={styles.add} onClick={() => add(role)} title="Añadir una entrada a este rol">
              ＋
            </button>
          </div>
          {draft
            .map((e, i) => [e, i] as const)
            .filter(([e]) => e.role === role)
            .map(([e, i]) => (
              <div key={i} className={styles.entry}>
                <select
                  className={styles.select}
                  value={e.sourceId ?? ''}
                  onChange={(ev) => update(i, { sourceId: ev.target.value || null })}
                >
                  <option value="">Repo</option>
                  {settings.sources.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.label}
                    </option>
                  ))}
                </select>
                <select className={styles.select} value={e.kind} onChange={(ev) => update(i, { kind: ev.target.value as RoleEntry['kind'] })}>
                  {kindsFor(sourceOf(e.sourceId)).map((k) => (
                    <option key={k} value={k}>
                      {KIND_LABEL[k]}
                    </option>
                  ))}
                </select>
                <input
                  className={styles.input}
                  value={e.value}
                  placeholder={KIND_PLACEHOLDER[e.kind]}
                  onChange={(ev) => update(i, { value: ev.target.value })}
                />
                <button className={styles.remove} onClick={() => change(draft.filter((_, j) => j !== i))} title="Quitar">
                  ×
                </button>
              </div>
            ))}
        </div>
      ))}
      {preview && (
        <div className={styles.preview}>
          <span className={styles.previewHead}>
            {preview.chars.toLocaleString('es')} de {preview.budget.toLocaleString('es')} caracteres enteros
            {preview.loaded.length > 0 && <> · cargados: {preview.loaded.join(', ')}</>}
          </span>
          {preview.overBudget.length > 0 && (
            <span className={styles.warn}>No caben enteros y entran como índice: {preview.overBudget.join(', ')}</span>
          )}
          <pre className={styles.previewText}>{preview.text}</pre>
        </div>
      )}
    </div>
  );
}

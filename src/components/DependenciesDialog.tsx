import { useEffect, useMemo, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from './ui/dialog';
import { ORIGIN_LABEL, decisionsFor, edgeKey, type EdgeDecision, type GraphView, type TaskRef } from '../types/deps';

/**
 * The dependency graph to approve before anything starts (spec 6). Arrows
 * come from the tracker, the subtask order, an agent or you; only here do
 * they get approved — the desk can propose but never approve. Nothing is
 * written to the tracker.
 */
export function DependenciesDialog({
  open,
  projectId,
  tasks,
  extra = [],
  confirmLabel = 'Aprobar',
  onDone,
  onOpenChange,
}: {
  open: boolean;
  projectId: string;
  /** The tasks to look around (none: the project's active cards). */
  tasks?: TaskRef[];
  /** More tasks you can add an arrow to (the board's). */
  extra?: { sourceId: string; externalId: string; key: string; title: string }[];
  confirmLabel?: string;
  onDone: () => void;
  onOpenChange: (open: boolean) => void;
}) {
  const [view, setView] = useState<GraphView | null>(null);
  const [choice, setChoice] = useState<Record<string, { on: boolean; merge: boolean }>>({});
  const [added, setAdded] = useState<EdgeDecision[]>([]);
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open) return;
    setView(null);
    setAdded([]);
    invoke<GraphView>('dependency_graph', { projectId, tasks: tasks ?? null })
      .then((v) => {
        setView(v);
        setChoice(Object.fromEntries(v.edges.map((e) => [edgeKey(e), { on: e.state !== 'rejected', merge: e.mode === 'merge' }])));
      })
      .catch((e) => toastError(String(e)));
    // `tasks` is a fresh array on every render of the caller.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, projectId, JSON.stringify(tasks ?? [])]);

  const options = useMemo(() => {
    const list = (view?.nodes ?? []).map((n) => ({ sourceId: n.sourceId, externalId: n.externalId, key: n.key, title: n.title }));
    for (const t of extra) if (!list.some((n) => n.sourceId === t.sourceId && n.externalId === t.externalId)) list.push(t);
    return list;
  }, [view, extra]);
  const id = (o: { sourceId: string; externalId: string }) => `${o.sourceId}\u0001${o.externalId}`;
  const keyOf = (sourceId: string, externalId: string) => options.find((o) => o.sourceId === sourceId && o.externalId === externalId)?.key ?? externalId;

  const add = () => {
    const a = options.find((o) => id(o) === from);
    const b = options.find((o) => id(o) === to);
    if (!a || !b || id(a) === id(b)) return;
    if (a.sourceId !== b.sourceId) {
      toastError('Las dos tareas tienen que estar en el mismo gestor.');
      return;
    }
    setAdded((list) => [...list, { sourceId: a.sourceId, taskId: a.externalId, dependsOn: b.externalId, state: 'approved', mode: 'auto' }]);
    setFrom('');
    setTo('');
  };

  const confirm = () => {
    if (!view) return;
    setSaving(true);
    invoke('decide_dependencies', { projectId, decisions: decisionsFor(view.edges, choice, added) })
      .then(() => {
        onOpenChange(false);
        onDone();
      })
      .catch((e) => toastError(String(e)))
      .finally(() => setSaving(false));
  };

  const row = { display: 'flex', alignItems: 'center', gap: 8, font: '500 12px var(--font-ui)' } as const;
  const dim = { color: 'var(--dim)', font: '500 11px var(--font-ui)' } as const;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Dependencias</DialogTitle>
          <DialogDescription>
            Qué tarea espera a cuál. Lo que apruebes queda en el proyecto. Lo que desmarques no vuelve a proponerse, aunque siga en el gestor.
            Hangar no escribe nada en el gestor.
          </DialogDescription>
        </DialogHeader>
        {!view && <span style={dim}>Leyendo las tareas…</span>}
        {view && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 12, maxHeight: 440, overflow: 'auto' }}>
            {view.cycles.map((c) => (
              <span key={c.join()} style={{ ...row, color: 'var(--red)' }}>
                Ciclo: {c.join(' → ')}. Quita una flecha: sus tarjetas no arrancan hasta entonces.
              </span>
            ))}
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              {view.nodes.map((n) => (
                <span key={id(n)} style={{ ...row, paddingLeft: n.depth * 16 }}>
                  <b>{n.key}</b>
                  <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{n.title}</span>
                  <span style={n.readable ? dim : { ...dim, color: 'var(--red)' }}>{n.readable ? n.status : 'no se puede leer'}</span>
                  {n.card && <span style={dim}>· tarjeta {n.card.waiting ? `espera: ${n.card.waiting}` : n.card.stackedOnKey ? `apilada sobre ${n.card.stackedOnKey}` : n.card.state}</span>}
                </span>
              ))}
            </div>
            {view.edges.length === 0 && added.length === 0 && <span style={dim}>No hay dependencias entre estas tareas.</span>}
            {view.edges.map((e) => {
              const c = choice[edgeKey(e)] ?? { on: true, merge: false };
              return (
                <div key={edgeKey(e)} style={{ display: 'flex', flexDirection: 'column', gap: 3, padding: '8px 10px', borderRadius: 8, border: '1px solid var(--line)' }}>
                  <label style={row}>
                    <input type="checkbox" checked={c.on} onChange={(ev) => setChoice((m) => ({ ...m, [edgeKey(e)]: { ...c, on: ev.target.checked } }))} />
                    <span>
                      <b>{e.taskKey}</b> espera a <b>{e.dependsOnKey}</b>
                    </span>
                    <span style={dim}>
                      {ORIGIN_LABEL[e.origin]}
                      {e.state === 'proposed' ? ' · nueva' : e.state === 'rejected' ? ' · la quitaste' : ''}
                    </span>
                  </label>
                  {e.reason && <span style={{ ...dim, paddingLeft: 22 }}>{e.reason}</span>}
                  <label style={{ ...row, ...dim, paddingLeft: 22 }}>
                    <input type="checkbox" checked={c.merge} disabled={!c.on} onChange={(ev) => setChoice((m) => ({ ...m, [edgeKey(e)]: { ...c, merge: ev.target.checked } }))} />
                    siempre esperar al merge (no apilar)
                  </label>
                </div>
              );
            })}
            {added.map((a) => (
              <span key={edgeKey(a)} style={row}>
                <b>{keyOf(a.sourceId, a.taskId)}</b> espera a <b>{keyOf(a.sourceId, a.dependsOn)}</b>
                <span style={dim}>tuya</span>
                <Button size="sm" variant="ghost" onClick={() => setAdded((l) => l.filter((x) => edgeKey(x) !== edgeKey(a)))}>
                  quitar
                </Button>
              </span>
            ))}
            {options.length > 1 && (
              <span style={row}>
                <select value={from} onChange={(e) => setFrom(e.target.value)}>
                  <option value="">tarea…</option>
                  {options.map((o) => (
                    <option key={id(o)} value={id(o)}>
                      {o.key} · {o.title.slice(0, 40)}
                    </option>
                  ))}
                </select>
                espera a
                <select value={to} onChange={(e) => setTo(e.target.value)}>
                  <option value="">tarea…</option>
                  {options.map((o) => (
                    <option key={id(o)} value={id(o)}>
                      {o.key} · {o.title.slice(0, 40)}
                    </option>
                  ))}
                </select>
                <Button size="sm" variant="outline" disabled={!from || !to || from === to} onClick={add}>
                  + dependencia
                </Button>
              </span>
            )}
          </div>
        )}
        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            Cancelar
          </Button>
          <Button disabled={!view || saving} onClick={confirm}>
            {saving ? 'Guardando…' : confirmLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

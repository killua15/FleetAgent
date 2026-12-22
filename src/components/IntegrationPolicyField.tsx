import { useCallback, useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from './ErrorOverlay';
import { Button } from './ui/button';
import { issueText, methodLabel, warningText } from '../lib/policy';
import { NO_CONDITIONS, publishesBuild, type Conditions, type ForgeComparison, type Issue, type Policy, type PolicyView, type TargetRule } from '../types/policy';
import styles from './MemoryRolesField.module.css';

const CONDITIONS: { key: Exclude<keyof Conditions, 'labels'>; label: string }[] = [
  { key: 'approvals', label: 'aprobada por los aprobadores' },
  { key: 'comments', label: 'todos los comentarios contestados' },
  { key: 'pipeline', label: 'pipeline en verde' },
  { key: 'noConflicts', label: 'sin conflictos con el destino' },
  { key: 'notDraft', label: 'no es borrador' },
];

const row = { display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' as const };
const chip = { font: '500 11.5px var(--font-mono)', padding: '1px 7px', border: '1px solid var(--line)', borderRadius: 999, color: 'var(--dim)' };

/**
 * A project's integration policy (spec 2): protected branches, which targets
 * could be merged into and on what conditions, approvers, how it would merge.
 * Nothing merges unless «Hangar puede fusionar» is on (spec 9), and
 * «Comprobar con la forja» only reads.
 */
export function IntegrationPolicyField({ projectId }: { projectId: string }) {
  const [view, setView] = useState<PolicyView | null>(null);
  const [policy, setPolicy] = useState<Policy | null>(null);
  const [loading, setLoading] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [issues, setIssues] = useState<Issue[]>([]);
  const [forge, setForge] = useState<ForgeComparison | null>(null);
  const [checking, setChecking] = useState(false);
  const [newProtected, setNewProtected] = useState('');
  const [newTarget, setNewTarget] = useState('');
  const [newUser, setNewUser] = useState('');

  useEffect(() => {
    setView(null);
    setPolicy(null);
    setForge(null);
    setIssues([]);
    setDirty(false);
  }, [projectId]);

  const load = useCallback(() => {
    setLoading(true);
    invoke<PolicyView>('get_integration_policy', { projectId })
      .then((v) => {
        setView(v);
        setPolicy(v.policy);
        setDirty(false);
      })
      .catch((e) => toastError(String(e)))
      .finally(() => setLoading(false));
  }, [projectId]);

  if (!view || !policy) {
    return (
      <div className={styles.field}>
        <span className={styles.label}>INTEGRACIÓN</span>
        <span className={styles.hint}>
          Cómo llega el código a una rama protegida en este proyecto. Por defecto: nunca fusionar, nunca tags. Hangar dice qué le falta a cada
          MR, y solo fusiona si enciendes «Hangar puede fusionar en este proyecto».
        </span>
        <div className={styles.actions}>
          <Button size="sm" variant="outline" disabled={loading} onClick={load}>
            {loading ? 'Leyendo…' : 'Ver la política'}
          </Button>
        </div>
      </div>
    );
  }

  const change = (next: Policy) => {
    setPolicy(next);
    setDirty(true);
    setIssues([]);
  };
  const build = (pattern: string) => publishesBuild(pattern, view.fixed, view.defaultBranch);
  // On a branch that publishes a build, approvers and pipeline can't be
  // unticked: the locked boxes are what gets saved.
  const setTarget = (i: number, t: TargetRule) => {
    const fixed = build(t.pattern) ? { ...t, conditions: { ...t.conditions, approvals: true, pipeline: true } } : t;
    change({ ...policy, targets: policy.targets.map((x, j) => (j === i ? fixed : x)) });
  };
  // Labels are typed as a comma list: empty pieces are dropped when sent.
  const clean = (p: Policy): Policy => ({ ...p, ignoredAuthors: (p.ignoredAuthors ?? []).map((a) => a.trim()).filter(Boolean), targets: p.targets.map((t) => ({ ...t, conditions: { ...t.conditions, labels: t.conditions.labels.map((l) => l.trim()).filter(Boolean) } })) });
  const users = policy.approvers.users;
  const withConditions = policy.targets.filter((t) => t.merge === 'conditions' && t.pattern.trim() !== '');
  const buildTargets = withConditions.filter((t) => build(t.pattern));
  const mergeable = withConditions.filter((t) => !build(t.pattern));
  const need = policy.approvers.need;

  const save = () =>
    invoke<Issue[]>('save_integration_policy', { projectId, policy: clean(policy), defaultBranch: view.defaultBranch })
      .then((found) => {
        setIssues(found);
        if (found.length === 0) setDirty(false);
      })
      .catch((e) => toastError(String(e)));

  const compare = () => {
    setChecking(true);
    invoke<ForgeComparison>('compare_integration_policy', { projectId, policy: clean(policy) })
      .then(setForge)
      .catch((e) => toastError(String(e)))
      .finally(() => setChecking(false));
  };

  const addTarget = () => {
    const p = newTarget.trim();
    if (!p) return;
    const strict = build(p);
    change({ ...policy, targets: [...policy.targets, { pattern: p, merge: 'never', conditions: { ...NO_CONDITIONS, approvals: strict, pipeline: strict } }] });
    setNewTarget('');
  };

  return (
    <div className={styles.field}>
      <span className={styles.label}>INTEGRACIÓN</span>
      <span className={styles.hint}>
        Ningún agente sube a una rama protegida: solo se llega por MR. Lo que no tenga regla no se fusiona nunca. Quien comprueba es Hangar, no el
        agente, y solo fusiona Hangar, cuando lo permites abajo.
      </span>

      <div className={styles.role}>
        <div className={styles.roleHead}>
          <span className={styles.roleName}>Ramas protegidas</span>
        </div>
        <div style={row}>
          {view.fixed.map((b) => (
            <span key={b} style={chip} title="fija de Hangar: no se puede quitar">
              🔒 {b}
            </span>
          ))}
          {view.defaultBranch && !view.fixed.includes(view.defaultBranch) && (
            <span style={chip} title="la rama por defecto del repo">
              🔒 {view.defaultBranch}
            </span>
          )}
          {(view.forgeProtected ?? [])
            .filter((b) => !view.fixed.includes(b) && b !== view.defaultBranch)
            .map((b) => (
              <span key={b} style={chip} title="protegida en la forja">
                🔒 {b}
              </span>
            ))}
          {policy.protected.map((b) => (
            <span key={b} style={{ ...chip, color: 'var(--txt)' }}>
              {b}
              <button className={styles.remove} onClick={() => change({ ...policy, protected: policy.protected.filter((x) => x !== b) })}>
                ×
              </button>
            </span>
          ))}
        </div>
        {view.forgeProtected === null && <span className={styles.note}>Las protegidas de la forja no se pueden leer ahora.</span>}
        <div style={row}>
          <input className={styles.input} placeholder="feat/*/base" value={newProtected} onChange={(e) => setNewProtected(e.target.value)} />
          <Button
            size="sm"
            variant="outline"
            disabled={!newProtected.trim()}
            onClick={() => {
              change({ ...policy, protected: [...policy.protected, newProtected.trim()] });
              setNewProtected('');
            }}
          >
            + proteger
          </Button>
        </div>
      </div>

      <div className={styles.role}>
        <div className={styles.roleHead}>
          <span className={styles.roleName}>Fusionar por rama de destino</span>
          <span className={styles.roleHow}>sin regla: nunca</span>
        </div>
        {policy.targets.length === 0 && <span className={styles.note}>Ninguna regla: este proyecto no fusiona nada.</span>}
        {policy.targets.map((t, i) => (
          <div key={i} style={{ display: 'flex', flexDirection: 'column', gap: 4, paddingLeft: 4 }}>
            <div style={row}>
              <code style={{ minWidth: 110 }}>{t.pattern}</code>
              <select className={styles.input} value={t.merge} onChange={(e) => setTarget(i, { ...t, merge: e.target.value as TargetRule['merge'] })}>
                <option value="never">nunca</option>
                <option value="conditions">con condiciones</option>
              </select>
              {build(t.pattern) && <span className={styles.note}>publica una build</span>}
              <button className={styles.remove} title="Quitar la regla" onClick={() => change({ ...policy, targets: policy.targets.filter((_, j) => j !== i) })}>
                ×
              </button>
            </div>
            {t.merge === 'conditions' && (
              <div style={{ ...row, paddingLeft: 118 }}>
                {CONDITIONS.map((c) => {
                  const locked = build(t.pattern) && (c.key === 'approvals' || c.key === 'pipeline');
                  return (
                    <label key={c.key} className={styles.note} style={{ display: 'flex', gap: 4, alignItems: 'center' }} title={locked ? 'obligatoria: esta rama publica una build' : undefined}>
                      <input
                        type="checkbox"
                        checked={t.conditions[c.key] || locked}
                        disabled={locked}
                        onChange={(e) => setTarget(i, { ...t, conditions: { ...t.conditions, [c.key]: e.target.checked } })}
                      />
                      {c.label}
                      {locked ? ' 🔒' : ''}
                    </label>
                  );
                })}
                <input
                  className={styles.input}
                  style={{ width: 170 }}
                  placeholder="etiqueta (p. ej. QA ok)"
                  value={t.conditions.labels.join(', ')}
                  onChange={(e) =>
                    setTarget(i, {
                      ...t,
                      conditions: {
                        ...t.conditions,
                        labels: e.target.value
                          .split(',')
                          .map((l) => l.trimStart())
                          .filter((l, k, all) => l !== '' || k === all.length - 1),
                      },
                    })
                  }
                />
              </div>
            )}
          </div>
        ))}
        <div style={row}>
          <input className={styles.input} placeholder="dev, main, feat/*/base…" value={newTarget} onChange={(e) => setNewTarget(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && addTarget()} />
          <Button size="sm" variant="outline" disabled={!newTarget.trim()} onClick={addTarget}>
            + regla
          </Button>
        </div>
      </div>

      <div className={styles.role}>
        <div className={styles.roleHead}>
          <span className={styles.roleName}>Aprobadores</span>
          <span className={styles.roleHow}>una lista para todo el proyecto</span>
        </div>
        <div style={row}>
          {users.map((u) => (
            <span key={u} style={{ ...chip, color: 'var(--txt)' }}>
              @{u}
              <button className={styles.remove} onClick={() => change({ ...policy, approvers: { ...policy.approvers, users: users.filter((x) => x !== u) } })}>
                ×
              </button>
            </span>
          ))}
          <input
            className={styles.input}
            list={`members-${projectId}`}
            placeholder="usuario de la forja"
            value={newUser}
            onChange={(e) => setNewUser(e.target.value)}
            onKeyDown={(e) => {
              const u = newUser.trim().replace(/^@/, '');
              if (e.key === 'Enter' && u && !users.includes(u)) {
                change({ ...policy, approvers: { ...policy.approvers, users: [...users, u] } });
                setNewUser('');
              }
            }}
          />
          <datalist id={`members-${projectId}`}>
            {(forge?.members ?? []).map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
        </div>
        <div style={row}>
          <span className={styles.note}>hace falta</span>
          <select
            className={styles.input}
            value={need === 'all' ? 'all' : 'atLeast'}
            onChange={(e) => change({ ...policy, approvers: { ...policy.approvers, need: e.target.value === 'all' ? 'all' : { atLeast: 1 } } })}
          >
            <option value="all">todos</option>
            <option value="atLeast">al menos…</option>
          </select>
          {need !== 'all' && (
            <input
              className={styles.input}
              type="number"
              min={1}
              style={{ width: 60 }}
              value={need.atLeast}
              onChange={(e) => change({ ...policy, approvers: { ...policy.approvers, need: { atLeast: Math.max(1, Number(e.target.value) || 1) } } })}
            />
          )}
          {!forge && <span className={styles.note}>«Comprobar con la forja» trae los miembros para autocompletar.</span>}
        </div>
      </div>

      <div className={styles.role}>
        <label className={styles.roleName} style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
          <input type="checkbox" checked={policy.mergingEnabled ?? false} onChange={(e) => change({ ...policy, mergingEnabled: e.target.checked })} />
          Hangar puede fusionar en este proyecto
        </label>
        <span className={styles.note}>
          El agente de una tarjeta lo pide cuando su MR cumple la regla; Hangar lo vuelve a comprobar todo y fusiona fijado al último commit que leyó.
          Deja un comentario en la MR. Nunca aprueba, nunca crea tags y no toca el gestor de tareas.
        </span>
        {policy.mergingEnabled && (
          <>
            {mergeable.length === 0 ? (
              <span className={styles.warn}>Ninguna rama tiene la regla «con condiciones»: así Hangar no fusionará nada.</span>
            ) : (
              <span className={styles.note}>Fusionaría a: {mergeable.map((t) => t.pattern).join(', ')}.</span>
            )}
            {buildTargets.length > 0 && (
              <span className={styles.warn}>
                {buildTargets.map((t) => t.pattern).join(', ')} {buildTargets.length === 1 ? 'publica' : 'publican'} una build: ahí Hangar nunca fusiona, solo avisa
                de que cumple.
              </span>
            )}
          </>
        )}
      </div>

      <div className={styles.role}>
        <div style={row}>
          <span className={styles.roleName}>Cómo fusionaría</span>
          <select className={styles.input} value={policy.method} onChange={(e) => change({ ...policy, method: e.target.value as Policy['method'] })}>
            {(['merge', 'squash', 'ff'] as const).map((m) => (
              <option key={m} value={m}>
                {methodLabel(m)}
              </option>
            ))}
          </select>
          <label className={styles.note} style={{ display: 'flex', gap: 4, alignItems: 'center' }}>
            <input type="checkbox" checked={policy.deleteBranch} onChange={(e) => change({ ...policy, deleteBranch: e.target.checked })} />
            borrar la rama
          </label>
        </div>
        <div style={row}>
          <span className={styles.roleName}>Hilos</span>
          <select className={styles.input} value={policy.threads} onChange={(e) => change({ ...policy, threads: e.target.value as Policy['threads'] })}>
            <option value="agent_resolves">el agente los resuelve al contestar</option>
            <option value="author_resolves">solo los resuelve quien comentó</option>
          </select>
        </div>
        <div style={row}>
          <span className={styles.roleName}>Ignorar a</span>
          <input
            className={styles.input}
            style={{ flex: 1, minWidth: 200 }}
            placeholder="bots de CI, separados por comas (vacío: nadie)"
            value={(policy.ignoredAuthors ?? []).join(', ')}
            onChange={(e) => change({ ...policy, ignoredAuthors: e.target.value.split(',').map((a) => a.trim().replace(/^@/, '')).filter((a, i, all) => a !== '' || i === all.length - 1) })}
          />
        </div>
        <span className={styles.note}>Sus comentarios en las MRs de las tarjetas no despiertan a nadie.</span>
        {(view.stacks || policy.stackUpdate === 'rebase') && (
          <>
            <div style={row}>
              <span className={styles.roleName}>Partes apiladas</span>
              <select className={styles.input} value={policy.stackUpdate ?? 'merge'} onChange={(e) => change({ ...policy, stackUpdate: e.target.value as Policy['stackUpdate'] })}>
                <option value="merge">actualizar con merge (no reescribe nada)</option>
                <option value="rebase">actualizar con rebase (historia limpia, sube con force-with-lease)</option>
              </select>
            </div>
            <span className={styles.note}>Cuando la parte de abajo cambia o se fusiona, Hangar pone al día las de arriba. Una sesión abierta integra ella, siempre con merge.</span>
          </>
        )}
        <div style={row}>
          <span className={styles.roleName}>Tags</span>
          <span className={styles.note}>🔒 nunca (un tag publica en producción)</span>
        </div>
      </div>

      {issues.length > 0 && (
        <div className={styles.role}>
          {issues.map((i, k) => (
            <span key={k} className={styles.warn} style={{ color: 'var(--red)' }}>
              {issueText(i)}
            </span>
          ))}
        </div>
      )}
      {forge && (
        <div className={styles.role}>
          <span className={styles.roleName}>Con la forja</span>
          {forge.warnings.length === 0 && forge.issues.length === 0 && <span className={styles.note}>Todo cuadra con lo que dice la forja.</span>}
          {forge.issues.map((i, k) => (
            <span key={`i${k}`} className={styles.warn} style={{ color: 'var(--red)' }}>
              {issueText(i)}
            </span>
          ))}
          {forge.warnings.map((w, k) => (
            <span key={`w${k}`} className={styles.warn}>
              {warningText(w)}
            </span>
          ))}
        </div>
      )}

      <div className={styles.actions}>
        <Button size="sm" variant="outline" disabled={checking} onClick={compare}>
          {checking ? 'Leyendo la forja…' : 'Comprobar con la forja'}
        </Button>
        {dirty && (
          <>
            <Button size="sm" onClick={save}>
              Guardar
            </Button>
            <Button size="sm" variant="outline" onClick={load}>
              Descartar
            </Button>
          </>
        )}
      </div>
    </div>
  );
}

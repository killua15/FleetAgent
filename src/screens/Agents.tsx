import { useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { AppTopBar } from '../components/AppTopBar';
import { AgentOpenPanel } from '../components/AgentOpenPanel';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { toastError } from '../components/ErrorOverlay';
import { useNavigation } from '../nav/NavigationProvider';
import { providerMeta, type Account } from '../types/account';
import type { ModelOption, Project } from '../types/session';
import { modelLabel } from '../lib/modelLabel';
import type { Skill } from '../types/settings';
import type { TerminalInfo } from '../types/terminal';
import { AgentNotes } from '../components/AgentNotes';
import { AgentCards } from '../components/AgentCards';
import { AgentMachinesField } from '../components/AgentMachinesField';
import { AGENT_COLORS, CHECK_LABEL, type Agent, type AgentInput, type CheckReport } from '../types/agent';
import { slugify } from '../lib/agentFormat';
import { AgentsActivityPanel } from '../components/AgentsActivityPanel';
import { ChiefPanel } from '../components/ChiefPanel';
import { AgentDocsField, AgentProjectsField } from '../components/AgentWorkFields';
import { AgentToolsField } from '../components/AgentToolsField';
import { AgentActionsPanel } from '../components/AgentActionsPanel';
import { AgentAcceptsField } from '../components/AgentAcceptsField';
import { AgentInbox } from '../components/AgentInbox';
import { AgentConversation } from '../components/AgentConversation';
import { AutonomyPanel } from '../components/AutonomyPanel';
import styles from './Agents.module.css';

interface ConsoleCommand {
  installed: boolean;
  linkPath: string;
  target: string | null;
  onPath: boolean;
}

const EFFORTS = ['', 'low', 'medium', 'high', 'xhigh', 'max'];

function blank(accounts: Account[], used: number): AgentInput {
  const claude = accounts.find((a) => providerMeta(a.provider).name.toLowerCase().includes('claude')) ?? accounts[0];
  return {
    id: null,
    slug: '',
    name: '',
    color: AGENT_COLORS[used % AGENT_COLORS.length],
    accountId: claude?.id ?? null,
    model: null,
    effort: null,
    rolePrompt: '',
    skills: [],
    dirs: [],
    maxParallel: 3,
    domains: [],
    remoteControl: false,
    heartbeatMinutes: 10,
    kind: 'worker',
    sees: null,
    projects: null,
    docs: null,
    tools: {},
    accepts: { tags: [], about: '', events: [] },
  };
}

/**
 * Your agents: a profile with a fixed account, a model and a role, that opens
 * in any directory — from here, from New terminal, or with `hangar agent`.
 */
export function Agents() {
  const { current, navigate } = useNavigation();
  const [agents, setAgents] = useState<Agent[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [skills, setSkills] = useState<Skill[]>([]);
  const [projects, setProjects] = useState<Project[]>([]);
  const [editing, setEditing] = useState<AgentInput | null>(null);
  // The models the chosen account offers, with their versions.
  const [models, setModels] = useState<ModelOption[]>([]);
  const [otherModel, setOtherModel] = useState(false);
  const editingAccount = editing?.accountId ?? null;
  useEffect(() => {
    if (!editingAccount) {
      setModels([]);
      return;
    }
    invoke<ModelOption[]>('list_provider_models', { accountId: editingAccount })
      .then(setModels)
      .catch(() => setModels([]));
  }, [editingAccount]);
  const [slugTouched, setSlugTouched] = useState(false);
  const [saving, setSaving] = useState(false);
  const [opening, setOpening] = useState<string | null>(null);
  const [console_, setConsole] = useState<ConsoleCommand | null>(null);
  const [checks, setChecks] = useState<Record<string, CheckReport | 'running' | string>>({});

  const check = (agent: Agent) => {
    setChecks((c) => ({ ...c, [agent.id]: 'running' }));
    invoke<CheckReport>('check_agent', { agentId: agent.id })
      .then((report) => setChecks((c) => ({ ...c, [agent.id]: report })))
      .catch((e) => setChecks((c) => ({ ...c, [agent.id]: String(e) })));
  };

  const load = () =>
    Promise.all([invoke<Agent[]>('list_agents'), invoke<Account[]>('list_accounts'), invoke<Skill[]>('list_skills'), invoke<Project[]>('list_projects')])
      .then(([a, acc, sk, pr]) => {
        setAgents(a);
        setAccounts(acc);
        setSkills(sk);
        setProjects(pr);
      })
      .catch((e) => toastError(String(e)));

  useEffect(() => {
    load();
    invoke<ConsoleCommand>('console_command_status').then(setConsole).catch(() => {});
  }, []);

  // The palette's "open agent" lands here with the agent already chosen.
  const openAgentId = current.params?.openAgentId as string | undefined;
  useEffect(() => {
    if (openAgentId) setOpening(openAgentId);
  }, [openAgentId]);

  const accountName = (id: string | null) => accounts.find((a) => a.id === id)?.name ?? null;

  const save = async () => {
    if (!editing) return;
    setSaving(true);
    try {
      await invoke<Agent>('save_agent', { input: editing });
      setEditing(null);
      await load();
    } catch (e) {
      toastError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const remove = async (agent: Agent) => {
    try {
      await invoke('delete_agent', { id: agent.id });
      await load();
    } catch (e) {
      toastError(String(e));
    }
  };

  const edit = (agent: Agent) => {
    setSlugTouched(true);
    setEditing({ ...agent });
  };

  const openDesk = (agent: Agent, projectId: string) =>
    invoke<TerminalInfo>('open_agent_desk', { agentId: agent.id, projectId, cols: 100, rows: 30 })
      .then((info) => navigate('terminals', { focusTerminalId: info.id }))
      .catch((e) => toastError(String(e)));

  const duplicate = (agent: Agent) => {
    setSlugTouched(true);
    setEditing({ ...agent, id: null, name: `${agent.name} (copia)`, slug: `${agent.slug}-2`.slice(0, 40) });
  };

  const toggleConsole = async () => {
    try {
      setConsole(await invoke<ConsoleCommand>('install_console_command', { install: !console_?.installed }));
    } catch (e) {
      toastError(String(e));
    }
  };

  const set = <K extends keyof AgentInput>(key: K, value: AgentInput[K]) => setEditing((prev) => (prev ? { ...prev, [key]: value } : prev));

  return (
    <div className={styles.screen}>
      <AppTopBar />
      <div className={styles.body}>
        <section className={styles.head}>
          <div className={styles.headText}>
            <h1 className={styles.title}>Agentes</h1>
            <span className={styles.hint}>
              Cada agente tiene su cuenta fija, su modelo y su rol. Se abre en cualquier directorio: aquí, en «+ New terminal» o con <code>hangar agent</code>.
              Sin decir nada, abre en solo lectura (modo plan).
            </span>
          </div>
          <Button size="sm" onClick={() => { setSlugTouched(false); setEditing(blank(accounts, agents.length)); }}>
            + Nuevo agente
          </Button>
        </section>

        {agents.length > 0 && (
          <section className={styles.section}>
            <span className={styles.label}>BANDEJA</span>
            <AgentInbox />
          </section>
        )}

        {agents.some((a) => Object.keys(a.tools ?? {}).length > 0) && (
          <section className={styles.section}>
            <span className={styles.label}>PENDIENTE DE APROBAR</span>
            <AgentActionsPanel />
          </section>
        )}

        {(() => {
          const chief = agents.find((a) => a.kind === 'chief');
          return chief ? (
            <section className={styles.section}>
              <span className={styles.label}>JEFE</span>
              <ChiefPanel chief={chief} agents={agents} />
            </section>
          ) : null;
        })()}

        {agents.length > 0 && (
          <section className={styles.section}>
            <span className={styles.label}>AUTONOMÍA</span>
            <AutonomyPanel agents={agents} projects={projects} />
          </section>
        )}

        {agents.length > 0 && (
          <section className={styles.section}>
            <span className={styles.label}>AHORA</span>
            <AgentsActivityPanel agents={agents} accountName={accountName} />
          </section>
        )}

        <section className={styles.grid}>
          {agents.length === 0 && <span className={styles.hint}>Todavía no hay agentes.</span>}
          {agents.map((agent) => (
            <div key={agent.id} className={styles.card}>
              <div className={styles.cardTop}>
                <span className={styles.avatar} style={{ background: agent.color }}>
                  {agent.name.slice(0, 1).toUpperCase()}
                </span>
                <div className={styles.cardName}>
                  <b>
                    {agent.name}
                    {agent.kind === 'chief' && <span className={styles.hint}> · jefe</span>}
                  </b>
                  <code>hangar agent {agent.slug}</code>
                </div>
              </div>
              <div className={styles.facts}>
                <span>
                  Cuenta: {accountName(agent.accountId) ?? <span className={styles.warn}>sin cuenta</span>}
                </span>
                <span>Modelo: {agent.model ?? 'el de la cuenta'}{agent.effort ? ` · esfuerzo ${agent.effort}` : ''}</span>
                {agent.skills.length > 0 && <span>Skills: {agent.skills.join(', ')}</span>}
                <span className={styles.role}>{agent.rolePrompt.trim() || 'sin rol: solo cuenta y modelo'}</span>
              </div>
              <div className={styles.cardActions}>
                {agent.kind === 'chief' ? (
                  <Button
                    size="sm"
                    disabled={!agent.accountId}
                    onClick={() =>
                      invoke<TerminalInfo>('open_chief', { cols: 100, rows: 30 })
                        .then((info) => navigate('terminals', { focusTerminalId: info.id }))
                        .catch((e) => toastError(String(e)))
                    }
                  >
                    Hablar con el jefe
                  </Button>
                ) : (
                  <>
                <Button size="sm" onClick={() => setOpening(agent.id)} disabled={!agent.accountId}>
                  Abrir…
                </Button>
                <select
                  className={styles.deskPicker}
                  value=""
                  disabled={!agent.accountId}
                  title="La mesa del agente: una por proyecto. Reparte, para y retoma sus tarjetas, y te dice cómo va cada una. No edita."
                  onChange={(e) => e.target.value && openDesk(agent, e.target.value)}
                >
                  <option value="">Mesa…</option>
                  {projects.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </select>
                  </>
                )}
                <Button size="sm" variant="outline" onClick={() => edit(agent)}>
                  Editar
                </Button>
                <Button size="sm" variant="outline" onClick={() => duplicate(agent)}>
                  Duplicar
                </Button>
                <Button size="sm" variant="outline" onClick={() => check(agent)} disabled={checks[agent.id] === 'running'}>
                  {checks[agent.id] === 'running' ? 'comprobando…' : 'Comprobar'}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => remove(agent)}>
                  Borrar
                </Button>
              </div>
              {(() => {
                const result = checks[agent.id];
                if (!result || result === 'running') return null;
                if (typeof result === 'string') return <span className={styles.warn}>No se pudo comprobar: {result}</span>;
                return (
                  <div className={styles.check}>
                    <b className={result.ok ? styles.checkOk : styles.warn}>{result.ok ? 'Todas las barreras aguantan' : 'Alguna barrera falla'}</b>
                    <span className={styles.checkNote}>Sin gastar cuota: Hangar simula la API y mira lo que el CLI hace de verdad.</span>
                    <ul>
                      {result.items.map((item) => (
                        <li key={item.name} title={item.detail}>
                          <span className={item.ok ? styles.checkOk : styles.warn}>{item.ok ? '✓' : '✗'}</span> {CHECK_LABEL[item.name] ?? item.name}
                          {!item.ok && <code> {item.detail}</code>}
                        </li>
                      ))}
                    </ul>
                  </div>
                );
              })()}
              {agent.kind !== 'chief' && <AgentMachinesField agentId={agent.id} />}
              {agent.kind !== 'chief' && <AgentCards agentId={agent.id} />}
              <AgentConversation agentId={agent.id} />
              <AgentNotes agentId={agent.id} />
            </div>
          ))}
        </section>

        <section className={styles.consoleBox}>
          <span className={styles.label}>COMANDO DE CONSOLA</span>
          <span className={styles.hint}>
            <code>hangar agents</code> los lista; <code>hangar agent &lt;nombre&gt; [dir]</code> lo abre en Hangar, y con <code>--here</code> en tu terminal. Añade{' '}
            <code>--edit</code> o <code>--worktree</code> para que edite.
          </span>
          {console_ && (
            <div className={styles.consoleRow}>
              <span className={styles.hint}>
                {console_.installed ? (
                  <>
                    Instalado en <code>{console_.linkPath}</code>.
                    {!console_.onPath && <span className={styles.warn}> Esa carpeta no está en tu PATH: añádela a tu perfil de shell.</span>}
                  </>
                ) : (
                  <>Crea un enlace en <code>{console_.linkPath}</code> a este Hangar.</>
                )}
              </span>
              <Button size="sm" variant="outline" onClick={toggleConsole}>
                {console_.installed ? 'Quitar' : 'Instalar comando'}
              </Button>
            </div>
          )}
        </section>
      </div>

      <Dialog open={opening !== null} onOpenChange={(o) => !o && setOpening(null)}>
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Abrir agente</DialogTitle>
            <DialogDescription>Elige dónde y cómo trabaja. Se abre como un terminal más en la rejilla.</DialogDescription>
          </DialogHeader>
          {opening && (
            <AgentOpenPanel
              projects={projects}
              initialAgentId={opening}
              onOpened={(info) => {
                setOpening(null);
                navigate('terminals', { focusTerminalId: info.id });
              }}
            />
          )}
        </DialogContent>
      </Dialog>

      <Dialog open={editing !== null} onOpenChange={(o) => !o && setEditing(null)}>
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{editing?.id ? 'Editar agente' : 'Nuevo agente'}</DialogTitle>
            <DialogDescription>La cuenta es fija: si se queda sin cuota, espera; no salta a otra.</DialogDescription>
          </DialogHeader>
          {editing && (
            <div className={styles.form}>
              <label className={styles.field}>
                <span className={styles.label}>NOMBRE</span>
                <input
                  className={styles.input}
                  value={editing.name}
                  placeholder="Dev TMS"
                  onChange={(e) => {
                    const name = e.target.value;
                    setEditing((prev) => (prev ? { ...prev, name, slug: slugTouched ? prev.slug : slugify(name) } : prev));
                  }}
                />
              </label>
              <label className={styles.field}>
                <span className={styles.label}>EN LA CONSOLA</span>
                <input
                  className={styles.input}
                  value={editing.slug}
                  placeholder="dev-tms"
                  onChange={(e) => {
                    setSlugTouched(true);
                    set('slug', e.target.value);
                  }}
                />
              </label>
              <div className={styles.field}>
                <span className={styles.label}>COLOR</span>
                <div className={styles.colors}>
                  {AGENT_COLORS.map((c) => (
                    <button key={c} className={c === editing.color ? styles.colorOn : styles.color} style={{ background: c }} onClick={() => set('color', c)} aria-label={c} />
                  ))}
                </div>
              </div>
              <label className={styles.field} title="El jefe te propone cómo repartir el trabajo entre los demás agentes y tú lo apruebas. Hay uno como mucho; no tiene tarjetas ni edita.">
                <span className={styles.label}>TIPO</span>
                <select className={styles.input} value={editing.kind ?? 'worker'} onChange={(e) => set('kind', e.target.value as AgentInput['kind'])}>
                  <option value="worker">agente</option>
                  <option value="chief" disabled={agents.some((a) => a.kind === 'chief' && a.id !== editing.id)}>
                    jefe{agents.some((a) => a.kind === 'chief' && a.id !== editing.id) ? ' (ya tienes uno)' : ''}
                  </option>
                </select>
              </label>
              {editing.kind === 'chief' && (
                <div className={styles.field}>
                  <span className={styles.label}>VE</span>
                  <div className={styles.skills}>
                    <button className={editing.sees === null ? styles.skillOn : styles.skill} onClick={() => set('sees', null)}>
                      todos
                    </button>
                    {agents
                      .filter((a) => a.kind !== 'chief' && a.id !== editing.id)
                      .map((a) => {
                        const on = editing.sees?.includes(a.id) ?? false;
                        return (
                          <button
                            key={a.id}
                            className={on ? styles.skillOn : styles.skill}
                            onClick={() => {
                              const now = editing.sees ?? [];
                              const next = on ? now.filter((id) => id !== a.id) : [...now, a.id];
                              set('sees', next.length ? next : null);
                            }}
                          >
                            {a.name}
                          </button>
                        );
                      })}
                  </div>
                </div>
              )}
              <label className={styles.field}>
                <span className={styles.label}>CUENTA</span>
                <select className={styles.input} value={editing.accountId ?? ''} onChange={(e) => set('accountId', e.target.value || null)}>
                  <option value="">elige una cuenta…</option>
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name} · {providerMeta(a.provider).name}
                    </option>
                  ))}
                </select>
              </label>
              <div className={styles.row2}>
                <label className={styles.field}>
                  <span className={styles.label}>MODELO</span>
                  {otherModel || (models.length === 0 && editing.model) ? (
                    <input
                      className={styles.input}
                      value={editing.model ?? ''}
                      placeholder="id del modelo, p. ej. claude-opus-5-6"
                      autoFocus={otherModel}
                      onChange={(e) => set('model', e.target.value || null)}
                      onBlur={() => setOtherModel(false)}
                    />
                  ) : (
                    <select
                      className={styles.input}
                      value={editing.model ?? ''}
                      onChange={(e) => (e.target.value === '__other' ? setOtherModel(true) : set('model', e.target.value || null))}
                    >
                      <option value="">el de la cuenta</option>
                      {editing.model && !models.some((m) => m.id === editing.model) && <option value={editing.model}>{modelLabel(editing.model)}</option>}
                      {models.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.label}
                        </option>
                      ))}
                      <option value="__other">otro…</option>
                    </select>
                  )}
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>ESFUERZO</span>
                  <select className={styles.input} value={editing.effort ?? ''} onChange={(e) => set('effort', e.target.value || null)}>
                    {EFFORTS.map((e) => (
                      <option key={e} value={e}>
                        {e || 'el de la cuenta'}
                      </option>
                    ))}
                  </select>
                </label>
                {editing.kind !== 'chief' && (
                <>
                <label className={styles.field}>
                  <span className={styles.label}>EN PARALELO</span>
                  <input className={styles.input} type="number" min={1} max={10} value={editing.maxParallel} onChange={(e) => set('maxParallel', Number(e.target.value) || 1)} />
                </label>
                <label className={styles.field} title="Cada cuánto lee, sin modelo y sin gastar cuota, las MRs de sus tarjetas en revisión. Solo despierta a la sesión si hay comentarios sin contestar.">
                  <span className={styles.label}>LATIDO</span>
                  <select className={styles.input} value={editing.heartbeatMinutes ?? 10} onChange={(e) => set('heartbeatMinutes', Number(e.target.value))}>
                    <option value={0}>apagado</option>
                    <option value={5}>cada 5 min</option>
                    <option value={10}>cada 10 min</option>
                    <option value={30}>cada 30 min</option>
                  </select>
                </label>
                </>
                )}
              </div>
              <label className={styles.field}>
                <span className={styles.label}>ROL</span>
                <textarea
                  className={styles.textarea}
                  rows={5}
                  value={editing.rolePrompt}
                  placeholder="Implementas tareas del tablero. Antes de tocar código propones un plan y esperas el sí…"
                  onChange={(e) => set('rolePrompt', e.target.value)}
                />
                {editing.kind !== 'chief' && !editing.rolePrompt.trim() && agents.some((a) => a.kind === 'chief' && a.id !== editing.id) && (
                  <span className={styles.warn}>Tu jefe decide a quién va cada tarea por el rol: descríbelo en una línea (p. ej. «Implementa tareas de TMS a partir del TDD»).</span>
                )}
              </label>
              <AgentProjectsField
                value={editing.projects ?? null}
                onChange={(next) => set('projects', next)}
                projects={projects}
                chief={editing.kind === 'chief'}
                onProjectsChanged={() => invoke<Project[]>('list_projects').then(setProjects).catch(() => {})}
              />
              <AgentDocsField value={editing.docs ?? null} onChange={(next) => set('docs', next)} />
              <AgentToolsField value={editing.tools ?? {}} onChange={(next) => set('tools', next)} chief={editing.kind === 'chief'} />
              <AgentAcceptsField
                key={editing.id ?? 'new'}
                value={editing.accepts ?? { tags: [], about: '', events: [] }}
                onChange={(next) => set('accepts', next)}
                chief={editing.kind === 'chief'}
              />
              <div className={styles.field}>
                <span className={styles.label}>SKILLS (además de las del proyecto)</span>
                <div className={styles.skills}>
                  {skills.length === 0 && <span className={styles.hint}>No hay skills en la biblioteca de Hangar.</span>}
                  {skills.map((s) => {
                    const on = editing.skills.includes(s.name);
                    return (
                      <button
                        key={s.name}
                        className={on ? styles.skillOn : styles.skill}
                        title={s.description}
                        onClick={() => set('skills', on ? editing.skills.filter((n) => n !== s.name) : [...editing.skills, s.name])}
                      >
                        {s.name}
                      </button>
                    );
                  })}
                </div>
              </div>
              <label className={styles.field}>
                <span className={styles.label}>DIRECTORIOS HABITUALES (uno por línea; solo un atajo)</span>
                <textarea
                  className={styles.textarea}
                  rows={2}
                  value={editing.dirs.join('\n')}
                  onChange={(e) => set('dirs', e.target.value.split('\n').map((d) => d.trim()).filter(Boolean))}
                />
              </label>
              <label className={styles.field}>
                <span className={styles.label}>RED: DOMINIOS EXTRA (separados por espacio o línea)</span>
                <textarea
                  key={editing.id ?? 'new'}
                  className={styles.textarea}
                  rows={2}
                  placeholder="docs.example.org  *.cdn.example.net"
                  defaultValue={(editing.domains ?? []).join('\n')}
                  onBlur={(e) => set('domains', e.target.value.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean))}
                />
                <span className={styles.hint}>
                  Sus comandos corren en el sandbox de Claude Code: solo llegan a los registros de paquetes (npm, PyPI, crates…) y a estos dominios. Nunca a la forja: Hangar sube y abre la MR por él.
                </span>
              </label>
              <label className={styles.checkRow}>
                <input type="checkbox" checked={editing.remoteControl ?? false} onChange={(e) => set('remoteControl', e.target.checked)} />
                <span>
                  <b>Remote Control</b> — sus sesiones se ven y se contestan desde la app de Claude («{editing.name || 'Agente'} · CU-102»). Las expone a tu cuenta de Claude en el móvil.
                </span>
              </label>
              <div className={styles.formActions}>
                <Button size="sm" variant="outline" onClick={() => setEditing(null)}>
                  Cancelar
                </Button>
                <Button size="sm" disabled={saving || !editing.name.trim() || !editing.slug.trim()} onClick={save}>
                  {saving ? 'guardando…' : 'Guardar'}
                </Button>
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}

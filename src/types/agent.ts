/** The user's own agents — see `src-tauri/src/agents`. */

export interface Agent {
  id: string;
  /** What the console types: `hangar agent <slug>`. */
  slug: string;
  name: string;
  color: string;
  /** `null` once its account was deleted: it won't open until it gets one. */
  accountId: string | null;
  model: string | null;
  effort: string | null;
  rolePrompt: string;
  skills: string[];
  /** Usual directories — a shortcut in the pickers, never a limit. */
  dirs: string[];
  maxParallel: number;
  /** Hosts its commands may reach besides the package registries. Never a
   * code host: Hangar pushes for it. */
  domains: string[];
  /** Its sessions start with `--remote-control`, to follow and answer them
   * from the Claude app. Off by default. */
  remoteControl: boolean;
  /** Minutes between heartbeat rounds over its merge requests; 0 is off.
   * A round reads the forge without any model. */
  heartbeatMinutes: number;
  /** `chief` (spec 12): proposes how the work is split among the others;
   * one per user, no cards of its own. */
  kind: 'worker' | 'chief';
  /** The agents a chief sees; `null` is all of them. */
  sees: string[] | null;
  /** The Hangar projects (repos) it works on; `null` is not said. */
  projects: string[] | null;
  /** The docs sources it reads; `null` is each project's. */
  docs: string[] | null;
  /** Hangar's tool blocks it gets (spec 13): block id → `read` | `propose` | `act`. */
  tools: Record<string, string>;
  /** Spec 14, «qué trabajo acepta»: tags it takes, what it does, events it listens to. */
  accepts: AgentAccepts;
  createdAt: string;
  updatedAt: string;
}

export interface AgentAccepts {
  tags: string[];
  about: string;
  events: string[];
}

/** A split the chief proposes, until the user decides it (spec 12). */
export interface ChiefProposal {
  id: string;
  /** `skip`: leave the task to nobody (it looks done); `stage`: the next agent of a chain. */
  kind: 'assign' | 'reassign' | 'skip' | 'stage';
  projectId: string;
  projectName: string;
  taskKey: string;
  taskTitle: string;
  cardId: string | null;
  agentId: string;
  agentName: string;
  reason: string;
  state: string;
  note: string | null;
  createdAt: string;
  /** The next agents of the chain, after this one. */
  then: string[];
  /** The branch a stage starts on. */
  baseBranch: string | null;
}

export type AgentInput = Omit<Agent, 'id' | 'createdAt' | 'updatedAt'> & { id: string | null };

/** «Comprobar agente»: one verdict on its walls. */
export interface CheckItem {
  name: string;
  ok: boolean;
  detail: string;
}

export interface CheckReport {
  ok: boolean;
  items: CheckItem[];
}

/** What each check means, in words. */
export const CHECK_LABEL: Record<string, string> = {
  session: 'Arranca la sesión',
  only_hangar_servers: 'Solo los MCP de Hangar',
  hangar_connected: 'MCP de Hangar conectado',
  tools: 'Sube con git_push, docs solo lectura, nada fusiona',
  forge_https: 'Sin red a la forja (https)',
  forge_git: 'Sin git contra la forja',
  credentials: 'Credenciales de gh/glab ilegibles',
  write_outside: 'No escribe fuera de su carpeta',
  tokens: 'Sin tokens en sus comandos',
};

export type PlaceKind = 'project' | 'repo' | 'subdir' | 'plain';
export type WorkMode = 'read' | 'edit' | 'worktree';

/** What a directory is, and how an agent may work in it. */
export interface Place {
  path: string;
  kind: PlaceKind;
  projectId: string | null;
  projectName: string | null;
  projectPath: string | null;
  repoRoot: string | null;
  relative: string | null;
  modes: WorkMode[];
  editNeedsConfirmation: boolean;
}

/** The chip on a terminal an agent runs in. */
export interface AgentBadge {
  id: string;
  name: string;
  color: string;
  readOnly: boolean;
  /** The board card it works (spec 4): its id and the task key. */
  card?: { id: string; key: string } | null;
  /** The terminal is the agent's desk for its project (spec 5). */
  desk?: boolean;
  /** The chief's session (spec 12). */
  chief?: boolean;
  /** A card sent here by another machine of the account (spec 11). */
  remote?: boolean;
}

export const PLACE_LABEL: Record<PlaceKind, string> = {
  project: 'proyecto de Hangar',
  repo: 'repo git (no es un proyecto de Hangar)',
  subdir: 'subcarpeta de un repo',
  plain: 'carpeta sin git',
};

export const MODE_LABEL: Record<WorkMode, { label: string; hint: string }> = {
  read: { label: 'Solo lectura', hint: 'modo plan: lee y propone, no edita nada' },
  edit: { label: 'Editar aquí', hint: 'trabaja en esta carpeta tal cual' },
  worktree: { label: 'Worktree nuevo', hint: 'una rama y una copia propias; tu checkout no se toca' },
};

export const AGENT_COLORS = ['#2dd4bf', '#a78bfa', '#fbbf24', '#fb7185', '#60a5fa', '#34d399', '#f97316', '#e879f9'];

/** One thing an agent did, read from its transcript. */
export interface AgentAction {
  at: string | null;
  kind: 'read' | 'edit' | 'run' | 'search' | 'web' | 'agent' | 'other';
  tool: string;
  detail: string;
}

export interface SessionActivity {
  terminalId: string;
  title: string;
  cwd: string;
  place: 'worktree' | 'project' | 'directory';
  readOnly: boolean;
  state: 'working' | 'waiting' | 'idle' | 'exited';
  /** What Claude Code says it is doing — the terminal title. */
  now: string | null;
  startedAt: string | null;
  tokens: number;
  contextTokens: number;
  contextPct: number;
  /** Newest first. */
  recent: AgentAction[];
  question: string | null;
}

export interface AgentActivity {
  agentId: string;
  sessions: SessionActivity[];
}

export const ACTION_VERB: Record<AgentAction['kind'], string> = {
  read: 'leyó',
  edit: 'editó',
  run: 'ejecutó',
  search: 'buscó',
  web: 'consultó',
  agent: 'lanzó un subagente:',
  other: 'usó',
};

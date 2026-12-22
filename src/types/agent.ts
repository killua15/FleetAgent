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
  createdAt: string;
  updatedAt: string;
}

export type AgentInput = Omit<Agent, 'id' | 'createdAt' | 'updatedAt'> & { id: string | null };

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

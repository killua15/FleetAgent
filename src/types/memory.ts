/** An agent's memory (spec 3). Matches `agents::memory` and `agents::recall`. */

export type MemoryRole = 'team_rules' | 'vocabulary' | 'feature_context' | 'tasks' | 'open_decisions';
export type RoleKind = 'doc' | 'collection' | 'pattern' | 'path' | 'ref';

export interface RoleEntry {
  id?: string | null;
  role: MemoryRole;
  /** The docs source, or null for the repo. */
  sourceId: string | null;
  kind: RoleKind;
  value: string;
  label: string;
}

export interface SourceChoice {
  id: string;
  label: string;
  kind: string;
}

export interface MemorySettings {
  roles: RoleEntry[];
  sources: SourceChoice[];
  budget: number;
}

export interface RoleProposal {
  entries: RoleEntry[];
  notes: string[];
}

export interface MemoryPreview {
  text: string;
  chars: number;
  budget: number;
  overBudget: string[];
  loaded: string[];
}

export interface AgentNote {
  id: string;
  agentId: string;
  projectId: string | null;
  projectName: string | null;
  text: string;
  updatedAt: string;
}

export const ROLE_META: Record<MemoryRole, { label: string; how: string }> = {
  team_rules: { label: 'Reglas del equipo', how: 'siempre, entero' },
  vocabulary: { label: 'Vocabulario', how: 'siempre, entero' },
  feature_context: { label: 'Contexto de la feature', how: 'como índice: lo lee cuando lo necesita' },
  tasks: { label: 'Tareas y dependencias', how: 'como índice' },
  open_decisions: { label: 'Decisiones abiertas', how: 'como índice: si una toca su trabajo, pregunta' },
};

export const ROLE_ORDER = Object.keys(ROLE_META) as MemoryRole[];

export const KIND_LABEL: Record<RoleKind, string> = {
  doc: 'documento',
  collection: 'colección',
  pattern: 'patrón',
  path: 'ruta',
  ref: 'referencia',
};

/** The kinds that make sense for a source (`null`: the repo). */
export function kindsFor(source: SourceChoice | null): RoleKind[] {
  if (!source) return ['path', 'ref'];
  if (source.kind === 'outline') return ['doc', 'collection', 'pattern', 'ref'];
  return ['doc', 'ref'];
}

export const KIND_PLACEHOLDER: Record<RoleKind, string> = {
  doc: 'enlace o id del documento',
  collection: 'nombre de la colección',
  pattern: 'Features/FT-*/CONTEXT',
  path: 'CONTRIBUTING.md o docs/designs/**',
  ref: 'dónde está, en palabras',
};

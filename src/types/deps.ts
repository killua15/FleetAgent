/** Dependencies between tasks (spec 6). Matches `agents::deps`. */

export type DepAction = 'wait' | 'stack' | 'base' | 'stop' | 'ask';
export type EdgeState = 'proposed' | 'approved' | 'rejected';
export type EdgeMode = 'auto' | 'merge';
export type EdgeOrigin = 'tracker' | 'subtasks' | 'agent' | 'user';

export interface TaskRef {
  sourceId: string;
  externalId: string;
}

export interface DepEdge {
  sourceId: string;
  taskId: string;
  dependsOn: string;
  origin: EdgeOrigin;
  state: EdgeState;
  mode: EdgeMode;
  reason: string | null;
  taskKey: string;
  dependsOnKey: string;
}

export interface GraphNode {
  sourceId: string;
  externalId: string;
  key: string;
  title: string;
  status: string | null;
  readable: boolean;
  depth: number;
  card: { id: string; agentId: string; state: string; waiting: string | null; stackedOnKey: string | null } | null;
}

export interface GraphView {
  nodes: GraphNode[];
  edges: DepEdge[];
  cycles: string[][];
  proposed: number;
}

export interface EdgeDecision {
  sourceId: string;
  taskId: string;
  dependsOn: string;
  state: 'approved' | 'rejected';
  mode: EdgeMode;
}

export interface StatusRule {
  status: string;
  kind: string | null;
  action: DepAction;
  default: DepAction;
}

export interface SourceRules {
  sourceId: string;
  label: string;
  kind: string;
  statuses: StatusRule[];
  note: string | null;
}

export const DEP_ACTIONS: { value: DepAction; label: string }[] = [
  { value: 'wait', label: 'espera' },
  { value: 'stack', label: 'puede arrancar apilada' },
  { value: 'base', label: 'arranca desde la base' },
  { value: 'stop', label: 'espera y para a las que dependen' },
  { value: 'ask', label: 'te pregunto' },
];

export const ORIGIN_LABEL: Record<EdgeOrigin, string> = {
  tracker: 'gestor de tareas',
  subtasks: 'orden de subtareas',
  agent: 'propuesta por un agente',
  user: 'tuya',
};

export const edgeKey = (e: { sourceId: string; taskId: string; dependsOn: string }) => `${e.sourceId}\u0001${e.taskId}\u0001${e.dependsOn}`;

/** What to send for the dialog's choices: every arrow shown, approved or
 * rejected, plus the ones added by hand. */
export function decisionsFor(
  edges: DepEdge[],
  choice: Record<string, { on: boolean; merge: boolean }>,
  added: EdgeDecision[],
): EdgeDecision[] {
  const out: EdgeDecision[] = edges.map((e) => {
    const c = choice[edgeKey(e)] ?? { on: e.state !== 'rejected', merge: e.mode === 'merge' };
    return { sourceId: e.sourceId, taskId: e.taskId, dependsOn: e.dependsOn, state: c.on ? 'approved' : 'rejected', mode: c.merge ? 'merge' : 'auto' };
  });
  for (const a of added) {
    if (a.taskId === a.dependsOn) continue;
    if (!out.some((d) => edgeKey(d) === edgeKey(a))) out.push(a);
  }
  return out;
}

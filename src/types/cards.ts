/** Board cards an agent works (spec 4). Matches `agents::cards` and `agents::board`. */
import type { BoardTask } from './task';

export type CardState = 'queued' | 'planning' | 'working' | 'paused' | 'review' | 'done';

export interface FeatureLink {
  sourceId: string | null;
  pattern: string;
  path: string;
  title: string;
}

export interface AgentCard {
  id: string;
  agentId: string;
  projectId: string;
  sourceId: string;
  sourceKind: string;
  externalId: string;
  key: string;
  title: string;
  url: string;
  notes: string | null;
  branch: string;
  createBranch: boolean;
  baseBranch: string | null;
  feature: FeatureLink | null;
  sessionId: string | null;
  terminalId: string | null;
  conversationId: string | null;
  state: CardState;
  lastStatus: string | null;
  queuedAt: string;
  queuePosition: number | null;
  /** What the agent said when its last turn ended. */
  lastMessage: string | null;
  lastMessageAt: string | null;
  /** It asked the user something and waits for the answer. */
  asking: boolean;
  /** The card it started stacked on (spec 6), and its key. */
  stackedOn: string | null;
  stackedOnKey: string | null;
  /** Why it doesn't start: a dependency (spec 6). */
  waiting: string | null;
  /** Paused by Hangar for a dependency; it comes back by itself. */
  depPaused: boolean;
  /** Its open merge request, threads waiting for the agent's answer, and
   * whether it was woken to work on them (spec 7). */
  mrNumber: number | null;
  pendingThreads: number;
  fixing: boolean;
  /** Spec 8: how its last update over the part below (or the base) went —
   * `updating`, `current`, `behind` (its open session was told),
   * `conflict` or `failed` — and a line saying over what. */
  stackBaseSha: string | null;
  syncState: 'updating' | 'current' | 'behind' | 'conflict' | 'failed' | null;
  syncNote: string | null;
  /** Spec 11: the machine of the account it works on (null: this one), when
   * that machine last spoke for it, and whether it was paused for going quiet. */
  machineId: string | null;
  remoteSeenAt: string | null;
  remotePaused: boolean;
}

/** Spec 11: where an agent works by default, and its account on each machine. */
export interface AgentMachines {
  defaultMachineId: string | null;
  accounts: { machineId: string; accountId: string }[];
}

export interface NewCard {
  task: BoardTask;
  branch: string;
  create: boolean;
  baseBranch: string | null;
  notes: string | null;
  feature: FeatureLink | null;
}

export interface RoleMap {
  todo: string | null;
  inProgress: string | null;
  paused: string | null;
  inReview: string | null;
}

export interface SourceRoles {
  sourceId: string;
  label: string;
  kind: string;
  statuses: string[];
  map: RoleMap;
  note: string | null;
}

export const CARD_STATE_LABEL: Record<CardState, string> = {
  queued: 'en cola',
  planning: 'planificando',
  working: 'en marcha',
  paused: 'en pausa',
  review: 'en revisión',
  done: 'terminada',
};

export const STATUS_ROLES: { key: keyof RoleMap; label: string; hint: string }[] = [
  { key: 'todo', label: 'Por hacer', hint: 'de donde coge la tarea' },
  { key: 'inProgress', label: 'En marcha', hint: 'mientras la trabaja' },
  { key: 'paused', label: 'Pausa', hint: 'atascado o esperando tu respuesta' },
  { key: 'inReview', label: 'En revisión', hint: 'con la MR abierta (lo mueve Hangar)' },
];

/** A thread of a card's merge request, as the heartbeat follows it. */
export interface MrThread {
  threadId: string;
  kind: 'diff' | 'general' | 'review';
  path: string | null;
  line: number | null;
  resolvable: boolean;
  resolved: boolean;
  lastOtherId: string | null;
  lastOtherAt: string | null;
  lastOtherAuthor: string | null;
  lastOtherBody: string | null;
  state: 'pending' | 'answered' | 'resolved';
  notifiedNote: string | null;
}

export interface RoundView {
  woke: boolean;
  pending: number;
  merged: boolean;
  closed: boolean;
  ready: boolean;
  none: boolean;
}

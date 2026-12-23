/** Spec 14: how far the agents go by themselves. */
export interface NotifyWhere {
  mac: boolean;
  /** `always`, `away` (only when the Mac is idle `awayMinutes`) or `never`. */
  chat: 'always' | 'away' | 'never';
  awayMinutes: number;
  /** A permission nobody answers: `deny`, or `keep` waiting. Never approved by itself. */
  unanswered: 'deny' | 'keep';
}

export interface Autonomy {
  paused: boolean;
  hourlyLimit: number;
  channel: boolean;
  notify: NotifyWhere;
  strict: boolean;
  rounds: string[];
}

export interface Party {
  kind: 'agent' | 'user' | 'hangar';
  id: string;
  label: string;
}

export interface LoggedMessage {
  id: string;
  from: Party;
  to: Party;
  text: string;
  via: string;
  state: string;
  createdAt: string;
}

export interface PendingPermission {
  key: string;
  terminalId: string;
  agentId: string;
  agentName: string;
  toolName: string;
  description: string;
  preview: string;
  createdAt: string;
}

export interface Inbox {
  permissions: PendingPermission[];
  questions: number;
  proposals: number;
  assignments: number;
  paused: boolean;
}

export interface AgentRoute {
  id: string;
  projectId: string | null;
  matchKind: 'tag' | 'list' | 'text';
  matchValue: string;
  agentId: string;
  mode: 'auto' | 'propose';
  origin: 'user' | 'learned';
  createdAt: string;
}

export interface AgentEvent {
  id: string;
  kind: string;
  projectId: string | null;
  subject: string;
  summary: string;
  createdAt: string;
  handledAt: string | null;
  outcome: string | null;
}

export interface EventKind {
  id: string;
  label: string;
}

export interface Triage {
  assigned: string[];
  proposed: string[];
  unrouted: string[];
  errors: string[];
}

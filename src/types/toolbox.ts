/** One block of Hangar's features an agent's profile can turn on (spec 13). */
export interface ToolBlock {
  id: string;
  label: string;
  about: string;
  /** What «leer y proponer» adds; `null` when the block only reads. */
  proposes: string | null;
  read: string[];
  propose: string[];
  /** The chief's level when its profile says nothing (it is also this PC's Hangar). */
  chiefDefault: ToolLevel | null;
}

export type ToolLevel = 'read' | 'propose' | 'act';

/** Stored only where the chief would otherwise get the block by default. */
export const TOOL_OFF = 'off';

/** Something an agent proposed and the user decides. */
export interface AgentAction {
  id: string;
  agentId: string;
  agentName: string;
  block: string;
  tool: string;
  projectName: string | null;
  target: string;
  summary: string;
  /** The text the user may edit before approving. */
  text: string | null;
  state: 'proposed' | 'rejected' | 'done' | 'failed';
  note: string | null;
  createdAt: string;
}

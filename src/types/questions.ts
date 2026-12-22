/** Questions agents ask with `AskUserQuestion` (spec 5). Matches `agents::questions`. */

export interface QuestionOption {
  label: string;
  description?: string;
}

export interface QuestionItem {
  question: string;
  header?: string;
  options?: QuestionOption[];
  multiSelect?: boolean;
}

export type QuestionState = 'pending' | 'answered' | 'expired' | 'cancelled';

export interface AgentQuestion {
  id: string;
  terminalId: string;
  cardId: string | null;
  cardKey: string | null;
  agentId: string;
  agentName: string;
  questions: QuestionItem[];
  answers: Record<string, string> | null;
  state: QuestionState;
  answeredBy: 'hangar' | 'terminal' | null;
  askedAt: string;
  answeredAt: string | null;
}

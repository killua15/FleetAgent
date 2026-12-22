import { describe, expect, it } from 'vitest';
import { proposalLine, summarize } from './chiefSummary';
import type { Agent, ChiefProposal } from '../types/agent';
import type { AgentCard } from '../types/cards';

const agent = (id: string, kind: Agent['kind'] = 'worker', sees: string[] | null = null) => ({ id, name: id, kind, sees, color: '#fff' }) as Agent;
const card = (agentId: string, state: AgentCard['state'], asking = false) => ({ agentId, state, asking }) as AgentCard;

describe('summarize', () => {
  it('counts the cards of the agents the chief sees, by state', () => {
    const chief = agent('boss', 'chief', ['dev']);
    const rows = summarize([chief, agent('dev'), agent('docs')], chief, [card('dev', 'working'), card('dev', 'queued'), card('dev', 'working', true), card('docs', 'review')]);
    expect(rows.map((r) => r.agent.id)).toEqual(['dev']);
    expect(rows[0].counts).toEqual([
      { label: 'trabajando', n: 2 },
      { label: 'en cola', n: 1 },
    ]);
    expect(rows[0].asking).toBe(1);
  });
  it('sees every worker when it names none', () => {
    const chief = agent('boss', 'chief');
    expect(summarize([chief, agent('dev'), agent('docs')], chief, []).map((r) => r.agent.id)).toEqual(['dev', 'docs']);
  });
});

describe('proposalLine', () => {
  const base: ChiefProposal = {
    id: 'p', kind: 'assign', projectId: 'p1', projectName: 'TMS', taskKey: 'CU-12', taskTitle: 'Login', cardId: null,
    agentId: 'a', agentName: 'PRD→TDD TMS', reason: 'no TDD yet', state: 'proposed', note: null, createdAt: '', then: [], baseBranch: null,
  };
  it('reads an assignment with its chain', () => {
    expect(proposalLine({ ...base, then: ['Dev TMS'] })).toEqual({ lead: 'TMS · CU-12 «Login» →', who: 'PRD→TDD TMS', after: 'luego: Dev TMS' });
  });
  it('reads a skip, a stage and a move', () => {
    expect(proposalLine({ ...base, kind: 'skip' }).lead).toBe('no asignar TMS · CU-12 «Login»');
    expect(proposalLine({ ...base, kind: 'skip' }).who).toBe('');
    expect(proposalLine({ ...base, kind: 'stage', agentName: 'Dev TMS', baseBranch: 'feat/CU-12' })).toEqual({ lead: 'siguiente etapa: TMS · CU-12 «Login» →', who: 'Dev TMS', after: 'sobre feat/CU-12' });
    expect(proposalLine({ ...base, kind: 'reassign' }).lead).toBe('mover TMS · CU-12 «Login» →');
  });
});

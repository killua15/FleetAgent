import { describe, expect, it } from 'vitest';
import { summarize } from './chiefSummary';
import type { Agent } from '../types/agent';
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

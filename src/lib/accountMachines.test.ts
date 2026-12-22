import { describe, expect, it, vi } from 'vitest';
vi.mock('../bridge/machines', () => ({ syncMachines: vi.fn() }));
import { machineChip } from './accountMachines';
import type { AgentCard } from '../types/cards';

const machines = [{ id: 'm2', name: 'Mac mini', fingerprint: 'ab', lastSeenAt: null }] as never[];
const card = (over: Partial<AgentCard>): AgentCard => ({ machineId: 'm2', remoteSeenAt: null, remotePaused: false, terminalId: null, state: 'queued', ...over }) as AgentCard;
const now = Date.parse('2026-12-22T10:00:00Z');
const ago = (min: number) => new Date(now - min * 60_000).toISOString();

describe('machineChip', () => {
  it('says nothing for a card here', () => {
    expect(machineChip(card({ machineId: null }), machines, now)).toBeNull();
  });
  it('names the machine it works on', () => {
    expect(machineChip(card({}), machines, now)).toEqual({ text: 'en Mac mini', quiet: false });
    expect(machineChip(card({ state: 'working', terminalId: 't', remoteSeenAt: ago(1) }), machines, now)?.quiet).toBe(false);
  });
  it('says the machine went quiet past two minutes, or when paused for it', () => {
    expect(machineChip(card({ state: 'working', terminalId: 't', remoteSeenAt: ago(3) }), machines, now)).toEqual({ text: 'Mac mini sin conexión', quiet: true });
    expect(machineChip(card({ state: 'paused', remotePaused: true }), machines, now)?.quiet).toBe(true);
    expect(machineChip(card({ state: 'queued', remoteSeenAt: ago(60) }), machines, now)?.quiet).toBe(false);
  });
});

import { describe, expect, it } from 'vitest';
import { cardChip, waitingText } from './deps';
import { decisionsFor, type DepEdge } from '../types/deps';

describe('waitingText', () => {
  it('says each reason in Spanish', () => {
    expect(waitingText('dependencies to approve in Hangar')).toBe('grafo por aprobar');
    expect(waitingText('waits for CU-102 (em andamento)')).toBe('espera a CU-102 (em andamento)');
    expect(waitingText('waits for CU-9 (verificar) to be done')).toBe('espera a que CU-9 (verificar) esté hecha');
    expect(waitingText('waits for CU-1 to be merged')).toBe('espera al merge de CU-1');
    expect(waitingText('cycle: CU-2 → CU-3 → CU-2')).toBe('ciclo: CU-2 → CU-3 → CU-2');
    expect(waitingText('stack limit: 4 unmerged parts below')).toBe('tope de apilado (4 sin fusionar)');
    expect(waitingText("CU-1 and CU-2 aren't merged yet: it can't start from two branches")).toBe('CU-1 y CU-2 sin fusionar: no puede salir de dos ramas');
    expect(waitingText("CU-7 can't be read")).toBe('CU-7 no se puede leer');
    expect(waitingText('CU-1 is pausa')).toBe('CU-1 está en pausa');
    expect(waitingText('asks you: CU-1 is cancelada: what should happen to this one?')).toBe('te pregunto: CU-1 está en cancelada');
  });
});

describe('cardChip', () => {
  const base = { asking: false, waiting: null, state: 'queued' as const, stackedOnKey: null, depPaused: false };
  it('puts a question first, then the wait, then the stack', () => {
    expect(cardChip({ ...base, asking: true, waiting: 'x' })).toBe('te pregunta');
    expect(cardChip({ ...base, waiting: 'waits for CU-1 (backlog)' })).toBe('espera a CU-1 (backlog)');
    expect(cardChip({ ...base, state: 'paused', depPaused: true, waiting: 'CU-1 is pausa' })).toBe('CU-1 está en pausa');
    expect(cardChip({ ...base, state: 'working', stackedOnKey: 'CU-1' })).toMatch(/apilada sobre CU-1$/);
    expect(cardChip({ ...base, state: 'review', fixing: true, pendingThreads: 3 })).toBe('corrigiendo · 3 hilos');
    expect(cardChip({ ...base, state: 'review', pendingThreads: 1 })).toBe('en revisión · 1 hilo sin contestar');
    expect(cardChip({ ...base, state: 'review', pendingThreads: 0, fixing: true })).toMatch(/revisi/);
  });
  it('says how a stacked part keeps up with the part below', () => {
    expect(cardChip({ ...base, state: 'review', syncState: 'conflict', syncNote: 'conflict updating over dev: a.rs', fixing: true, pendingThreads: 2 })).toBe('conflicto al actualizar');
    expect(cardChip({ ...base, state: 'review', syncState: 'updating', syncNote: 'updating over feat/CU-1' })).toBe('actualizando sobre feat/CU-1');
    expect(cardChip({ ...base, state: 'working', syncState: 'behind', syncNote: 'behind dev: its session was told' })).toBe('por integrar dev');
    expect(cardChip({ ...base, state: 'review', syncState: 'failed', syncNote: 'x' })).toBe('no se pudo actualizar');
    expect(cardChip({ ...base, state: 'review', syncState: 'current', syncNote: 'up to date with dev' })).toMatch(/al día con dev$/);
    expect(cardChip({ ...base, state: 'done', syncState: 'conflict', syncNote: 'x' })).not.toMatch(/conflicto/);
  });
});

describe('decisionsFor', () => {
  const edge = (taskId: string, dependsOn: string, state: DepEdge['state']): DepEdge => ({
    sourceId: 's',
    taskId,
    dependsOn,
    origin: 'tracker',
    state,
    mode: 'auto',
    reason: null,
    taskKey: taskId,
    dependsOnKey: dependsOn,
  });
  it('approves what stays checked, rejects the rest and adds yours once', () => {
    const edges = [edge('2', '1', 'proposed'), edge('3', '2', 'proposed')];
    const out = decisionsFor(edges, { 's\u00013\u00012': { on: false, merge: false }, 's\u00012\u00011': { on: true, merge: true } }, [
      { sourceId: 's', taskId: '4', dependsOn: '4', state: 'approved', mode: 'auto' },
      { sourceId: 's', taskId: '4', dependsOn: '3', state: 'approved', mode: 'auto' },
      { sourceId: 's', taskId: '2', dependsOn: '1', state: 'approved', mode: 'auto' },
    ]);
    expect(out).toEqual([
      { sourceId: 's', taskId: '2', dependsOn: '1', state: 'approved', mode: 'merge' },
      { sourceId: 's', taskId: '3', dependsOn: '2', state: 'rejected', mode: 'auto' },
      { sourceId: 's', taskId: '4', dependsOn: '3', state: 'approved', mode: 'auto' },
    ]);
  });
});

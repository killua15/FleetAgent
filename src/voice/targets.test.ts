import { describe, expect, it } from 'vitest';
import { describeTargets, resolveTargets, sanitizeForPty } from './targets';

const open = [
  { id: 'a', name: 'api' },
  { id: 'b', name: 'web' },
  { id: 'c', name: 'docs' },
];

describe('resolveTargets', () => {
  it('goes to the focused terminal when none is marked', () => {
    expect(resolveTargets(open, new Set(), 'b')).toEqual([{ id: 'b', name: 'web' }]);
  });

  it('goes to every marked terminal, and only those, ignoring focus', () => {
    expect(resolveTargets(open, new Set(['c', 'a']), 'b')).toEqual([open[0], open[2]]);
  });

  it('ignores marks on terminals that were closed', () => {
    expect(resolveTargets(open, new Set(['gone']), 'a')).toEqual([open[0]]);
  });

  it('goes nowhere with no focus and no marks', () => {
    expect(resolveTargets(open, new Set(), null)).toEqual([]);
    expect(resolveTargets(open, new Set(), 'gone')).toEqual([]);
  });
});

describe('sanitizeForPty', () => {
  it('never lets a carriage return, newline or escape through', () => {
    expect(sanitizeForPty('haz push\r\nahora\x1b[2J')).toBe('haz push ahora [2J');
  });

  it('keeps accents and punctuation', () => {
    expect(sanitizeForPty('  revisa la configuración, ¿vale?  ')).toBe('revisa la configuración, ¿vale?');
  });
});

describe('describeTargets', () => {
  it('reads naturally for one, two, three and more', () => {
    expect(describeTargets([open[0]])).toBe('api');
    expect(describeTargets(open.slice(0, 2))).toBe('api y web');
    expect(describeTargets(open)).toBe('api, web y docs');
    expect(describeTargets([...open, { id: 'd', name: 'cli' }])).toBe('api, web y 2 más');
  });
});

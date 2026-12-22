import { describe, expect, it } from 'vitest';
import { formatElapsed, formatTokens, slugify } from './agentFormat';

describe('agentFormat', () => {
  it('formats tokens compactly', () => {
    expect(formatTokens(950)).toBe('950');
    expect(formatTokens(1234)).toBe('1,2 k');
    expect(formatTokens(210_000)).toBe('210 k');
    expect(formatTokens(1_200_000)).toBe('1,2 M');
  });

  it('formats elapsed time', () => {
    const now = Date.parse('2026-12-22T12:00:00Z');
    expect(formatElapsed('2026-12-22T11:55:00Z', now)).toBe('5 min');
    expect(formatElapsed('2026-12-22T09:50:00Z', now)).toBe('2 h 10 min');
    expect(formatElapsed(null, now)).toBeNull();
  });

  it('turns names into console words', () => {
    expect(slugify('Dev TMS')).toBe('dev-tms');
    expect(slugify('  Revisión  de código! ')).toBe('revision-de-codigo');
  });
});

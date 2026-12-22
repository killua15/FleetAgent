import { describe, expect, it } from 'vitest';
import { modelLabel } from './modelLabel';

describe('modelLabel', () => {
  it('reads pinned ids like the product names', () => {
    expect(modelLabel('claude-opus-5-6')).toBe('Opus 5.6');
    expect(modelLabel('claude-sonnet-5')).toBe('Sonnet 5');
    expect(modelLabel('claude-haiku-4-5-20251001')).toBe('Haiku 4.5');
  });
  it('says an alias is the latest, and leaves the rest alone', () => {
    expect(modelLabel('opus')).toBe('Opus · la última');
    expect(modelLabel('gpt-5-codex')).toBe('gpt-5-codex');
    expect(modelLabel('claude-foo-1')).toBe('claude-foo-1');
    expect(modelLabel(null)).toBe('');
  });
});

import { describe, expect, it } from 'vitest';
import { conditionText, issueText, verdictSummary, warningText } from './policy';
import { publishesBuild, type Verdict } from '../types/policy';

const FIXED = ['main', 'master', 'dev', 'develop', 'staging', 'production', 'release/*', 'hotfix/*'];

describe('publishesBuild', () => {
  it('covers the fixed branches, the default one and everything', () => {
    expect(publishesBuild('dev', FIXED, null)).toBe(true);
    expect(publishesBuild('release/1.2', FIXED, null)).toBe(true);
    expect(publishesBuild('*', FIXED, null)).toBe(true);
    expect(publishesBuild('prod', FIXED, 'prod')).toBe(true);
    expect(publishesBuild('feat/*/base', FIXED, 'prod')).toBe(false);
  });
});

describe('texts', () => {
  it('words issues and warnings in Spanish', () => {
    expect(issueText({ code: 'build_needs', subject: 'dev' })).toContain('publica una build');
    expect(warningText({ code: 'forge_more_approvals', subject: 'dev', detail: '2/1' })).toBe('La forja exige 2 aprobaciones en «dev»; tu política, 1. Manda la más estricta.');
    expect(warningText({ code: 'method_not_allowed', subject: 'merge', detail: 'ff, squash' })).toBe('El repo no admite «merge commit» (admite: fast-forward, squash).');
  });

  it('words each condition and the summary', () => {
    expect(conditionText({ kind: 'approvals', ok: false, detail: '', missing: ['1 of ana, pm', 'forge: 1 more'] })).toBe('falta aprobación: 1 de: ana, pm; la forja pide 1 más');
    expect(conditionText({ kind: 'pipeline', ok: false, detail: 'running', missing: [] })).toBe('pipeline en curso');
    expect(conditionText({ kind: 'comments', ok: false, detail: '2', missing: [] })).toBe('2 hilos sin resolver');
    expect(conditionText({ kind: 'conflicts', ok: null, detail: '', missing: [] })).toContain('no se pueden saber');
    expect(conditionText({ kind: 'rule', ok: false, detail: 'dev', missing: [] })).toBe('este proyecto no fusiona a dev: lo hace una persona');
    const v: Verdict = { number: 7, url: '', target: 'dev', rule: null, ready: false, conditions: [{ kind: 'open', ok: true, detail: 'opened', missing: [] }, { kind: 'rule', ok: false, detail: 'dev', missing: [] }] };
    expect(verdictSummary(v)).toBe('!7: no se fusiona a dev');
    expect(verdictSummary({ ...v, rule: 'dev', conditions: [{ kind: 'pipeline', ok: false, detail: 'failed', missing: [] }, { kind: 'draft', ok: null, detail: '', missing: [] }] })).toBe('!7: faltan 2 condiciones');
    expect(verdictSummary({ ...v, ready: true })).toBe('!7 cumple la política');
  });
});

import { describe, expect, it } from 'vitest';
import type { WorktreeGitStatus } from '../types/gitPanel';
import { deletionRisks, formatBytes, isDeletable, isSafeToDelete, totalBytes, visibleWorktrees, worktreeKey } from './worktreeCleanup';

const wt = (over: Partial<WorktreeGitStatus>): WorktreeGitStatus => ({
  sessionId: 's1',
  sessionName: 'task',
  accountId: null,
  branch: 'feat/x',
  kind: 'linked',
  path: '/repo/.hangar/worktrees/task',
  ahead: 0,
  behind: 0,
  dirty: false,
  linkedPr: null,
  missing: false,
  external: false,
  ...over,
});

describe('formatBytes', () => {
  it('picks the unit and keeps one decimal only for small values', () => {
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1536)).toBe('1.5 KB');
    expect(formatBytes(340 * 1024 * 1024)).toBe('340 MB');
    expect(formatBytes(1.25 * 1024 ** 3)).toBe('1.3 GB');
  });
});

describe('safe to delete', () => {
  it('is a clean worktree with nothing ahead', () => {
    expect(isSafeToDelete(wt({}))).toBe(true);
  });

  it('never includes uncommitted changes or unpushed commits', () => {
    expect(isSafeToDelete(wt({ dirty: true }))).toBe(false);
    expect(isSafeToDelete(wt({ ahead: 2 }))).toBe(false);
    expect(deletionRisks(wt({ ahead: 2 }), 'dev')).toEqual(['2 commits are not on origin/dev']);
  });

  it("includes a session whose folder is gone, but not an orphan's leftover registration", () => {
    expect(isSafeToDelete(wt({ missing: true }))).toBe(true);
    expect(isDeletable(wt({ missing: true, sessionId: null }))).toBe(false);
  });
});

describe('filter and totals', () => {
  const ours = wt({ path: '/a' });
  const theirs = wt({ path: '/b', sessionId: null, external: true });

  it("shows only Hangar's when asked", () => {
    expect(visibleWorktrees([ours, theirs], true)).toEqual([ours]);
    expect(visibleWorktrees([ours, theirs], false)).toEqual([ours, theirs]);
  });

  it('adds up the sizes it knows', () => {
    expect(totalBytes([ours, theirs], { '/a': 100, '/b': 50 })).toBe(150);
    expect(totalBytes([ours, theirs], { '/a': 100 })).toBe(100);
  });

  it('keys an orphan by its path', () => {
    expect(worktreeKey(ours)).toBe('s1');
    expect(worktreeKey(theirs)).toBe('/b');
  });
});

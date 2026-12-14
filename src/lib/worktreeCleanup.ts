import type { WorktreeGitStatus } from '../types/gitPanel';

/** "1.2 GB", "340 MB", "12 KB" — binary units, one decimal only where it
 * still says something (under 10 of the unit). */
export function formatBytes(bytes: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${bytes} B`;
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

/** Hangar made it: it lives under `<project>/.hangar/worktrees`. */
export function isHangarWorktree(wt: WorktreeGitStatus): boolean {
  return !wt.external;
}

/** The worktrees the list shows under the current filter. */
export function visibleWorktrees(worktrees: WorktreeGitStatus[], hangarOnly: boolean): WorktreeGitStatus[] {
  return hangarOnly ? worktrees.filter(isHangarWorktree) : worktrees;
}

/** A stable id for a worktree card: its session, or its path for an orphan. */
export function worktreeKey(wt: WorktreeGitStatus): string {
  return wt.sessionId ?? wt.path;
}

/** Can the panel delete it at all? An orphan whose folder is gone has nothing
 * to delete — that one is Prune's job. */
export function isDeletable(wt: WorktreeGitStatus): boolean {
  return !(wt.missing && wt.sessionId === null);
}

/** What deleting it would lose: uncommitted changes, or commits that exist
 * nowhere but this branch. Empty when nothing would be lost. */
export function deletionRisks(wt: WorktreeGitStatus, defaultBranch: string | null): string[] {
  if (wt.missing) return [];
  const risks: string[] = [];
  if (wt.dirty) risks.push('it has uncommitted changes');
  if (wt.ahead > 0) {
    risks.push(`${wt.ahead} commit${wt.ahead === 1 ? ' is' : 's are'} not on ${defaultBranch ? `origin/${defaultBranch}` : 'the upstream'}`);
  }
  return risks;
}

/** Safe to delete without a second thought: nothing would be lost. */
export function isSafeToDelete(wt: WorktreeGitStatus): boolean {
  return isDeletable(wt) && deletionRisks(wt, null).length === 0;
}

/** Sum of the known sizes; a worktree not measured yet adds nothing. */
export function totalBytes(worktrees: WorktreeGitStatus[], sizes: Record<string, number>): number {
  return worktrees.reduce((sum, wt) => sum + (sizes[wt.path] ?? 0), 0);
}

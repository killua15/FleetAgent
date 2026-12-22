/** A project's integration policy (spec 2). Nothing in it merges: it is
 * saved, validated and used to tell what a merge request still needs. */
export type MergeMode = 'never' | 'conditions';

export interface Conditions {
  approvals: boolean;
  comments: boolean;
  pipeline: boolean;
  noConflicts: boolean;
  notDraft: boolean;
  labels: string[];
}

export interface TargetRule {
  pattern: string;
  merge: MergeMode;
  conditions: Conditions;
}

export type Need = 'all' | { atLeast: number };

export interface Policy {
  version: number;
  protected: string[];
  targets: TargetRule[];
  approvers: { users: string[]; need: Need };
  method: 'merge' | 'squash' | 'ff';
  deleteBranch: boolean;
  threads: 'agent_resolves' | 'author_resolves';
  tags: 'never';
  /** Forge users whose comments wake nobody (spec 7). */
  ignoredAuthors: string[];
  /** How stacked parts are brought up to date (spec 8). */
  stackUpdate: 'merge' | 'rebase';
  /** «Hangar puede fusionar en este proyecto» (spec 9): off by default. */
  mergingEnabled: boolean;
}

export interface PolicyView {
  policy: Policy;
  fixed: string[];
  defaultBranch: string | null;
  forgeProtected: string[] | null;
  /** The project stacks parts: only then is `stackUpdate` shown. */
  stacks: boolean;
}

export interface Issue {
  code: string;
  subject: string;
}

export interface Warning {
  code: string;
  subject: string;
  detail: string;
}

export interface ForgeComparison {
  issues: Issue[];
  warnings: Warning[];
  members: string[] | null;
}

export interface Condition {
  kind: 'open' | 'rule' | 'approvals' | 'comments' | 'pipeline' | 'conflicts' | 'draft' | 'label';
  ok: boolean | null;
  detail: string;
  missing: string[];
}

export interface Verdict {
  number: number;
  url: string;
  target: string;
  rule: string | null;
  conditions: Condition[];
  ready: boolean;
}

/** What the card's «¿Se podría fusionar?» reads (spec 9 adds `hangar`). */
export interface CardVerdict extends Verdict {
  /** Whether Hangar would merge it now; null with the switch off. */
  hangar: { merges: boolean; reason: string | null } | null;
  mergedByHangar: boolean;
}

export const NO_CONDITIONS: Conditions = { approvals: false, comments: false, pipeline: false, noConflicts: false, notDraft: false, labels: [] };

/** Whether a target pattern covers a branch that publishes a build: Hangar's
 * fixed list or the default branch (mirrors `policy::publishes_build`). */
export function publishesBuild(pattern: string, fixed: string[], defaultBranch: string | null): boolean {
  const matches = (p: string, b: string) => {
    const i = p.indexOf('*');
    if (i < 0) return p === b;
    const pre = p.slice(0, i);
    const suf = p.slice(i + 1);
    return b.length >= pre.length + suf.length && b.startsWith(pre) && b.endsWith(suf);
  };
  const sample = (p: string) => p.replace('*', 'x');
  const all = defaultBranch ? [...fixed, defaultBranch] : fixed;
  return all.some((f) => f === pattern || matches(pattern, sample(f)) || matches(f, sample(pattern)));
}

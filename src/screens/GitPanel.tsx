import { useEffect, useState, type ReactNode } from 'react';
import { invoke } from '../lib/invoke';
import { openUrl, revealItemInDir } from '@tauri-apps/plugin-opener';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { Spinner } from '../components/Spinner';
import { toastError, toastSuccess } from '../components/ErrorOverlay';
import { useNavigation } from '../nav/NavigationProvider';
import { GitIdentityForm } from '../components/GitIdentityForm';
import { ConfirmDeleteDialog } from '../components/ConfirmDeleteDialog';
import { ForgePicker } from '../components/ForgePicker';
import { useForgeHost } from '../hooks/useForgeHost';
import { collectForgeHosts, matchesForgeHost, resolveForgeHost } from '../lib/forgeHosts';
import type { ProjectGitOverview, WorktreeGitStatus, WorktreePruneResult } from '../types/gitPanel';
import type { Session } from '../types/session';
import { FORGE_CHANGE_SHORT, FORGE_LABEL, FORGE_SIGIL, type PrComment, type ProjectPrInbox } from '../types/pullRequest';
import {
  deletionRisks,
  formatBytes,
  isDeletable,
  isSafeToDelete,
  totalBytes,
  visibleWorktrees,
  worktreeKey,
} from '../lib/worktreeCleanup';
import styles from './GitPanel.module.css';

/** Where the "Hangar's only / All" choice is remembered between visits. */
const HANGAR_ONLY_KEY = 'gitPanel.hangarWorktreesOnly';

/** One in-flight git action, keyed by path+verb — lets each worktree's own
 * buttons show a spinner independently instead of freezing the whole panel
 * while any single action is running. */
type BusyKey = `${string}:${'fetch' | 'pull' | 'push'}`;

export function GitPanel() {
  const { navigate, back, canGoBack } = useNavigation();
  const [overview, setOverview] = useState<ProjectGitOverview[]>([]);
  const [prInbox, setPrInbox] = useState<ProjectPrInbox[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [busyKey, setBusyKey] = useState<BusyKey | null>(null);
  const [openCommentsForPr, setOpenCommentsForPr] = useState<string | null>(null);
  const [forgeHost, setForgeHost] = useForgeHost();

  const load = async () => {
    try {
      const [result, inbox] = await Promise.all([
        invoke<ProjectGitOverview[]>('get_git_overview'),
        invoke<ProjectPrInbox[]>('list_pr_review_inbox').catch(() => []),
      ]);
      setOverview(result);
      setPrInbox(inbox);
      setSelectedProjectId((prev) => (prev && result.some((p) => p.projectId === prev) ? prev : (result[0]?.projectId ?? null)));
    } catch (e) {
      toastError(String(e));
    } finally {
      setLoading(false);
    }
  };

  // Flat lookup from a PR's id to its still-pending review comments —
  // `list_pr_review_inbox` already groups by project/PR, this just
  // re-indexes it by PR id so `WorktreeCard` can look itself up regardless
  // of which project it belongs to.
  const commentsForPr = (prId: string): PrComment[] => {
    for (const project of prInbox) {
      const entry = project.entries.find((e) => e.pullRequest.id === prId);
      if (entry) return entry.comments;
    }
    return [];
  };

  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const VERB_LABEL: Record<'fetch' | 'pull' | 'push', string> = { fetch: 'Fetched', pull: 'Pulled', push: 'Pushed' };

  const runAction = async (path: string, verb: 'fetch' | 'pull' | 'push', command: string) => {
    const key: BusyKey = `${path}:${verb}`;
    setBusyKey(key);
    try {
      await invoke(command, { path });
      await load();
      toastSuccess(VERB_LABEL[verb]);
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusyKey((prev) => (prev === key ? null : prev));
    }
  };

  // A session's worktree opens its own terminal, started as its account. An
  // orphan has no session to open, so it gets one first — nothing on disk
  // moves, the session just starts pointing at the folder already there.
  const openWorktree = async (projectId: string, wt: WorktreeGitStatus) => {
    try {
      let sessionId = wt.sessionId;
      let accountId = wt.accountId;
      if (!sessionId) {
        const session = await invoke<Session>('adopt_worktree', { projectId, path: wt.path, accountId: null });
        sessionId = session.id;
        accountId = session.accountId;
      }
      navigate('terminals', { openFor: { kind: 'session', id: sessionId }, accountId: accountId ?? undefined });
    } catch (e) {
      toastError(String(e));
    }
  };

  // A session's worktree goes with its session (folder, branch, DB row); an
  // orphan has only the folder and, if asked, its branch.
  const removeOne = async (projectId: string, wt: WorktreeGitStatus, deleteBranch: boolean) => {
    if (wt.sessionId) {
      await invoke('delete_session', { sessionId: wt.sessionId });
    } else {
      await invoke('remove_worktree', { projectId, path: wt.path, deleteBranch });
    }
  };

  // Throws rather than toasting: `ConfirmDeleteDialog` shows the error in the
  // dialog the user is still looking at.
  const deleteWorktree = async (projectId: string, wt: WorktreeGitStatus, deleteBranch: boolean) => {
    await removeOne(projectId, wt, deleteBranch);
    await load();
    toastSuccess(`Deleted ${wt.sessionName}`);
  };

  // One after another, not in parallel: they share the repo's git lock and
  // the database. A failure doesn't stop the rest — it's reported at the end,
  // in the dialog, once everything that could go has gone.
  const deleteSelected = async (projectId: string, worktrees: WorktreeGitStatus[]) => {
    const failures: string[] = [];
    for (const wt of worktrees) {
      try {
        await removeOne(projectId, wt, true);
      } catch (e) {
        failures.push(`${wt.sessionName}: ${String(e)}`);
      }
    }
    setSelection(new Set());
    await load();
    const deleted = worktrees.length - failures.length;
    if (failures.length > 0) {
      throw new Error(`Deleted ${deleted}, ${failures.length} failed — ${failures.join('; ')}`);
    }
    toastSuccess(`Deleted ${deleted} worktree${deleted === 1 ? '' : 's'}`);
  };

  const [hangarOnly, setHangarOnlyState] = useState(() => localStorage.getItem(HANGAR_ONLY_KEY) !== '0');
  const setHangarOnly = (value: boolean) => {
    localStorage.setItem(HANGAR_ONLY_KEY, value ? '1' : '0');
    setHangarOnlyState(value);
    setSelection(new Set());
  };
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const toggleSelected = (key: string) =>
    setSelection((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });

  // Sizes by path, measured after the list paints — walking a node_modules
  // can take seconds, and the rest of the panel shouldn't wait for it.
  const [sizes, setSizes] = useState<Record<string, number>>({});
  const [measuring, setMeasuring] = useState(false);

  const [pruning, setPruning] = useState(false);
  const pruneWorktrees = async (projectId: string) => {
    setPruning(true);
    try {
      const result = await invoke<WorktreePruneResult>('prune_worktrees', { projectId });
      await load();
      const cleaned = result.prunedRegistrations + result.clearedSessions;
      toastSuccess(cleaned === 0 ? 'Nothing to prune' : `Pruned ${cleaned} worktree${cleaned === 1 ? '' : 's'} whose folder was gone`);
    } catch (e) {
      toastError(String(e));
    } finally {
      setPruning(false);
    }
  };

  const hostOptions = collectForgeHosts(overview);
  const activeHost = resolveForgeHost(forgeHost, hostOptions);
  const visibleProjects = overview.filter((p) => matchesForgeHost(p, activeHost));

  // Switching provider must never leave the detail pane on a project the list
  // no longer shows — same "keep it if it survived, else take the first"
  // reconciliation `load` does, run again whenever the filter or the data
  // moves under it.
  useEffect(() => {
    setSelectedProjectId((prev) => (prev && visibleProjects.some((p) => p.projectId === prev) ? prev : (visibleProjects[0]?.projectId ?? null)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeHost, overview]);

  const selected = visibleProjects.find((p) => p.projectId === selectedProjectId);
  const shownWorktrees = selected ? visibleWorktrees(selected.worktrees, hangarOnly) : [];
  const hiddenCount = selected ? selected.worktrees.length - shownWorktrees.length : 0;
  const selectedWorktrees = shownWorktrees.filter((wt) => selection.has(worktreeKey(wt)));
  const safeWorktrees = shownWorktrees.filter(isSafeToDelete);

  // Another project, another set of cards: a selection never carries over.
  useEffect(() => {
    setSelection(new Set());
  }, [selectedProjectId]);

  useEffect(() => {
    const paths = (selected?.worktrees ?? []).filter((wt) => !wt.missing).map((wt) => wt.path);
    if (paths.length === 0) {
      setMeasuring(false);
      return;
    }
    let cancelled = false;
    setMeasuring(true);
    invoke<{ path: string; bytes: number }[]>('worktree_disk_usage', { paths })
      .then((result) => {
        if (cancelled) return;
        setSizes((prev) => {
          const next = { ...prev };
          for (const { path, bytes } of result) next[path] = bytes;
          return next;
        });
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setMeasuring(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selected]);

  return (
    <div className={styles.screen}>
      <div className={styles.header}>
        {canGoBack && (
          <Button variant="outline" className={styles.backBtn} onClick={back}>
            ← back
          </Button>
        )}
        <span className={styles.title}>Git</span>
        <span className={styles.subtitle}>Every project's repo, plus the worktrees currently in use.</span>
        <span className={styles.spacer} />
        <Button variant="outline" size="sm" disabled={loading} onClick={load}>
          {loading ? <Spinner label="refreshing…" /> : '↻ refresh'}
        </Button>
      </div>

      <div className={styles.body}>
        <div className={styles.projectList}>
          <span className={styles.sectionLabel}>PROJECTS</span>
          <ForgePicker options={hostOptions} selected={activeHost} onSelect={setForgeHost} total={overview.length} />
          {loading && overview.length === 0 && (
            <div className={styles.dimText}>
              <Spinner label="checking repos…" />
            </div>
          )}
          {visibleProjects.map((p) => {
            const isSel = p.projectId === selectedProjectId;
            const worktreeCount = p.worktrees.length;
            return (
              <button
                key={p.projectId}
                className={isSel ? styles.projectRowActive : styles.projectRow}
                onClick={() => setSelectedProjectId(p.projectId)}
              >
                <span className={styles.projectName}>{p.projectName}</span>
                <span className={styles.spacer} />
                {p.currentBranch && <span className={styles.branchBadge}>⑃ {p.currentBranch}</span>}
                {p.dirty && <span className={styles.dirtyDot} title="Uncommitted changes" />}
                {worktreeCount > 0 && <span className={styles.countBadge}>{worktreeCount}</span>}
              </button>
            );
          })}
          {!loading && overview.length === 0 && <span className={styles.dimText}>No projects yet.</span>}
        </div>

        <div className={styles.detail}>
          {selected ? (
            <>
              <RepoCard
                title={selected.projectName}
                subtitle={selected.repoOwner && selected.repoName ? `${selected.repoOwner}/${selected.repoName}` : selected.projectPath}
                branch={selected.currentBranch}
                ahead={selected.ahead}
                behind={selected.behind}
                dirty={selected.dirty}
                path={selected.projectPath}
                busy={busyKey}
                onFetch={() => runAction(selected.projectPath, 'fetch', 'git_fetch')}
                onPull={() => runAction(selected.projectPath, 'pull', 'git_pull')}
                onPush={() => runAction(selected.projectPath, 'push', 'git_push')}
                onHistory={() => navigate('git-history', { path: selected.projectPath, label: selected.projectName })}
                onChanges={() => navigate('changes', { path: selected.projectPath, label: selected.projectName })}
              />

              {/* Right under the repo it applies to: which identity commits
                  here, and which credential pushes. */}
              <GitIdentityForm projectId={selected.projectId} projectName={selected.projectName} />

              <div className={styles.sectionHeader}>
                <span className={styles.sectionLabel}>
                  WORKTREES · {shownWorktrees.length}
                  {shownWorktrees.length > 0 && (measuring ? ' · measuring…' : ` · ${formatBytes(totalBytes(shownWorktrees, sizes))}`)}
                </span>
                <span className={styles.spacer} />
                <Button
                  size="sm"
                  variant="outline"
                  aria-pressed={hangarOnly}
                  onClick={() => setHangarOnly(true)}
                  title="Only worktrees Hangar created, under .hangar/worktrees"
                >
                  Hangar's
                </Button>
                <Button size="sm" variant="outline" aria-pressed={!hangarOnly} onClick={() => setHangarOnly(false)} title="Every worktree git knows about">
                  All{hiddenCount > 0 && hangarOnly ? ` (+${hiddenCount})` : ''}
                </Button>
                {safeWorktrees.length > 0 && (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => setSelection(new Set(safeWorktrees.map(worktreeKey)))}
                    title="Select every worktree with no uncommitted changes and no commits missing from origin"
                  >
                    ☑ Select safe ({safeWorktrees.length})
                  </Button>
                )}
                {selectedWorktrees.length > 0 && (
                  <BulkDeleteButton
                    worktrees={selectedWorktrees}
                    defaultBranch={selected.defaultBranch}
                    bytes={totalBytes(selectedWorktrees, sizes)}
                    onClear={() => setSelection(new Set())}
                    onDelete={() => deleteSelected(selected.projectId, selectedWorktrees)}
                  />
                )}
                {selected.worktrees.some((wt) => wt.missing) && (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={pruning}
                    onClick={() => pruneWorktrees(selected.projectId)}
                    title="Forget worktrees whose folder is gone: git's registrations, and the path on sessions that pointed at them"
                  >
                    {pruning ? <Spinner label="pruning…" /> : '⌫ Prune'}
                  </Button>
                )}
              </div>
              {shownWorktrees.length === 0 && (
                <span className={styles.dimText}>
                  {hiddenCount > 0 ? `No worktrees made by Hangar — ${hiddenCount} other${hiddenCount === 1 ? '' : 's'} under All.` : 'No worktrees for this project.'}
                </span>
              )}
              {shownWorktrees.map((wt) => (
                <WorktreeCard
                  key={worktreeKey(wt)}
                  worktree={wt}
                  size={sizes[wt.path]}
                  selected={selection.has(worktreeKey(wt))}
                  onToggleSelected={isDeletable(wt) ? () => toggleSelected(worktreeKey(wt)) : undefined}
                  defaultBranch={selected.defaultBranch}
                  busy={busyKey}
                  pendingComments={wt.linkedPr ? commentsForPr(wt.linkedPr.id) : []}
                  onFetch={() => runAction(wt.path, 'fetch', 'git_fetch')}
                  onPull={() => runAction(wt.path, 'pull', 'git_pull')}
                  onPush={() => runAction(wt.path, 'push', 'git_push')}
                  onHistory={() => navigate('git-history', { path: wt.path, label: wt.sessionName })}
                  onChanges={() => navigate('changes', { path: wt.path, label: wt.sessionName })}
                  onOpenSession={wt.sessionId ? () => navigate('agent-panel', { sessionId: wt.sessionId }) : undefined}
                  onOpenTerminal={() => openWorktree(selected.projectId, wt)}
                  onDelete={(deleteBranch) => deleteWorktree(selected.projectId, wt, deleteBranch)}
                  onOpenPr={wt.linkedPr ? () => openUrl(wt.linkedPr!.url) : undefined}
                  onOpenComments={wt.linkedPr ? () => setOpenCommentsForPr(wt.linkedPr!.id) : undefined}
                />
              ))}
            </>
          ) : loading ? (
            <div className={styles.dimText}>
              <Spinner label="loading…" />
            </div>
          ) : (
            <span className={styles.dimText}>Select a project to see its repo status.</span>
          )}
        </div>
      </div>

      <PrCommentsDialog
        comments={openCommentsForPr ? commentsForPr(openCommentsForPr) : []}
        open={openCommentsForPr !== null}
        onOpenChange={(open) => !open && setOpenCommentsForPr(null)}
        onResolved={() => {
          setOpenCommentsForPr(null);
          load();
        }}
      />
    </div>
  );
}

function AheadBehind({ ahead, behind }: { ahead: number; behind: number }) {
  if (ahead === 0 && behind === 0) return null;
  return (
    <span className={styles.aheadBehind}>
      {ahead > 0 && <span className={styles.ahead}>↑{ahead}</span>}
      {behind > 0 && <span className={styles.behind}>↓{behind}</span>}
    </span>
  );
}

function GitActions({
  path,
  busy,
  onFetch,
  onPull,
  onPush,
  onHistory,
  onChanges,
  extra,
}: {
  path: string;
  busy: BusyKey | null;
  onFetch: () => void;
  onPull: () => void;
  onPush: () => void;
  onHistory: () => void;
  onChanges: () => void;
  /** Trailing buttons only some cards have — a worktree's open/delete. */
  extra?: ReactNode;
}) {
  const isBusy = (verb: 'fetch' | 'pull' | 'push') => busy === `${path}:${verb}`;
  const anyBusy = busy?.startsWith(`${path}:`) ?? false;
  return (
    <div className={styles.actions}>
      <Button size="sm" variant="outline" disabled={anyBusy} onClick={onFetch}>
        {isBusy('fetch') ? <Spinner label="fetching…" /> : 'Fetch'}
      </Button>
      <Button size="sm" variant="outline" disabled={anyBusy} onClick={onPull}>
        {isBusy('pull') ? <Spinner label="pulling…" /> : 'Pull'}
      </Button>
      <Button size="sm" variant="outline" disabled={anyBusy} onClick={onPush}>
        {isBusy('push') ? <Spinner label="pushing…" /> : 'Push'}
      </Button>
      {/* Next to History on purpose: History is what already happened, Changes
          is what's happening — the same question at two distances. */}
      <Button size="sm" variant="outline" onClick={onChanges}>
        Changes
      </Button>
      <Button size="sm" variant="outline" onClick={onHistory}>
        History
      </Button>
      <Button size="sm" variant="outline" onClick={() => revealItemInDir(path)}>
        Open in Finder
      </Button>
      <Button size="sm" variant="outline" onClick={() => invoke('open_path_in_terminal', { path })}>
        Open in Terminal
      </Button>
      {extra}
    </div>
  );
}

function RepoCard({
  title,
  subtitle,
  branch,
  ahead,
  behind,
  dirty,
  path,
  busy,
  onFetch,
  onPull,
  onPush,
  onHistory,
  onChanges,
}: {
  title: string;
  subtitle: string;
  branch: string | null;
  ahead: number;
  behind: number;
  dirty: boolean;
  path: string;
  busy: BusyKey | null;
  onFetch: () => void;
  onPull: () => void;
  onPush: () => void;
  onHistory: () => void;
  onChanges: () => void;
}) {
  return (
    <div className={styles.repoCard}>
      <div className={styles.repoCardHeader}>
        <span className={styles.repoTitle}>{title}</span>
        <span className={styles.repoSubtitle}>{subtitle}</span>
        <span className={styles.spacer} />
        {branch && <span className={styles.branchBadge}>⑃ {branch}</span>}
        <AheadBehind ahead={ahead} behind={behind} />
        {dirty && <span className={styles.dirtyDot} title="Uncommitted changes" />}
      </div>
      <GitActions path={path} busy={busy} onFetch={onFetch} onPull={onPull} onPush={onPush} onHistory={onHistory} onChanges={onChanges} />
    </div>
  );
}

function WorktreeCard({
  worktree,
  size,
  selected,
  onToggleSelected,
  defaultBranch,
  busy,
  pendingComments,
  onFetch,
  onPull,
  onPush,
  onHistory,
  onChanges,
  onOpenSession,
  onOpenTerminal,
  onDelete,
  onOpenPr,
  onOpenComments,
}: {
  worktree: WorktreeGitStatus;
  /** Bytes on disk; undefined until measured (and for a missing folder). */
  size: number | undefined;
  selected: boolean;
  /** Absent when there's nothing the panel could delete. */
  onToggleSelected?: () => void;
  defaultBranch: string | null;
  busy: BusyKey | null;
  pendingComments: PrComment[];
  onFetch: () => void;
  onPull: () => void;
  onPush: () => void;
  onHistory: () => void;
  onChanges: () => void;
  /** Absent for an orphan: there's no session to open yet. */
  onOpenSession?: () => void;
  onOpenTerminal: () => void;
  onDelete: (deleteBranch: boolean) => Promise<void>;
  onOpenPr?: () => void;
  onOpenComments?: () => void;
}) {
  const isOrphan = worktree.sessionId === null;
  const deleteButton = (
    <WorktreeDeleteButton worktree={worktree} defaultBranch={defaultBranch} isOrphan={isOrphan} onDelete={onDelete} />
  );
  return (
    <div className={worktree.missing ? styles.repoCardMissing : styles.repoCard}>
      <div className={styles.repoCardHeader}>
        {onToggleSelected && (
          <input
            type="checkbox"
            className={styles.selectBox}
            checked={selected}
            onChange={onToggleSelected}
            aria-label={`Select ${worktree.sessionName} for deletion`}
          />
        )}
        {onOpenSession ? (
          <button className={styles.sessionLink} onClick={onOpenSession} title="Open this session in Hangar">
            {worktree.sessionName}
          </button>
        ) : (
          <span className={styles.sessionName} title={worktree.path}>
            {worktree.sessionName}
          </span>
        )}
        {isOrphan && (
          <span
            className={styles.orphanBadge}
            title={
              worktree.external
                ? 'Git has this worktree, but it lives outside .hangar/worktrees — most likely another tool made it'
                : 'Git has this worktree, but no Hangar session owns it — often left behind by a failed attempt'
            }
          >
            {worktree.external ? 'external' : 'orphan'}
          </span>
        )}
        {worktree.missing && <span className={styles.orphanBadge}>folder is gone</span>}
        {onOpenPr && (
          <button
            className={styles.prLink}
            onClick={onOpenPr}
            title={`Open the linked ${FORGE_CHANGE_SHORT[worktree.linkedPr!.forge]} on ${FORGE_LABEL[worktree.linkedPr!.forge]}`}
          >
            {FORGE_CHANGE_SHORT[worktree.linkedPr!.forge]} {FORGE_SIGIL[worktree.linkedPr!.forge]}
            {worktree.linkedPr!.number} ↗
          </button>
        )}
        {onOpenComments && pendingComments.length > 0 && (
          <button
            className={styles.countBadge}
            style={{ border: 'none', cursor: 'pointer' }}
            onClick={onOpenComments}
            title="Review comments on this PR"
          >
            {pendingComments.length}
          </button>
        )}
        <span className={styles.spacer} />
        {size !== undefined && !worktree.missing && (
          <span className={styles.sizeBadge} title="Space this worktree takes on disk">
            {formatBytes(size)}
          </span>
        )}
        {worktree.branch && <span className={styles.branchBadge}>⑃ {worktree.branch}</span>}
        {!worktree.missing && <AheadBehind ahead={worktree.ahead} behind={worktree.behind} />}
        {worktree.dirty && <span className={styles.dirtyDot} title="Uncommitted changes" />}
      </div>
      {worktree.missing ? (
        // Nothing to run git in. Only the session row is left to deal with —
        // an orphan's leftover registration is what Prune is for.
        <div className={styles.actions}>
          <span className={styles.dimText}>{worktree.path}</span>
          <span className={styles.spacer} />
          {!isOrphan && deleteButton}
        </div>
      ) : (
        <GitActions
          path={worktree.path}
          busy={busy}
          onFetch={onFetch}
          onPull={onPull}
          onPush={onPush}
          onHistory={onHistory}
          onChanges={onChanges}
          extra={
            <>
              <Button
                size="sm"
                variant="outline"
                onClick={onOpenTerminal}
                title={isOrphan ? 'Give this worktree a session, then open its terminal' : "Open this worktree's terminal in Hangar"}
              >
                {isOrphan ? '⌗ Adopt & open' : '⌗ Open'}
              </Button>
              {deleteButton}
            </>
          }
        />
      )}
    </div>
  );
}

/** Delete, with what would be lost said up front — uncommitted changes and
 * commits that exist nowhere else are the two things `--force` takes silently. */
function WorktreeDeleteButton({
  worktree,
  defaultBranch,
  isOrphan,
  onDelete,
}: {
  worktree: WorktreeGitStatus;
  defaultBranch: string | null;
  isOrphan: boolean;
  onDelete: (deleteBranch: boolean) => Promise<void>;
}) {
  const [deleteBranch, setDeleteBranch] = useState(false);
  const risks = deletionRisks(worktree, defaultBranch);
  const what = isOrphan
    ? `Removes the folder ${worktree.path}.`
    : worktree.missing
      ? 'Deletes the session and its conversation. Its folder is already gone.'
      : `Deletes the session, its folder and ${worktree.branch ? `branch ${worktree.branch}` : 'its copy'}.`;
  const description = risks.length > 0 ? `${what} Careful: ${risks.join(', and ')}.` : what;
  return (
    <ConfirmDeleteDialog
      trigger={
        <Button size="sm" variant="outline">
          ✕ Delete
        </Button>
      }
      title={`Delete ${worktree.sessionName}?`}
      description={description}
      onConfirm={() => onDelete(deleteBranch)}
    >
      {isOrphan && worktree.branch && (
        <label className={styles.checkRow}>
          <input type="checkbox" checked={deleteBranch} onChange={(e) => setDeleteBranch(e.target.checked)} />
          Also delete branch <code>{worktree.branch}</code>
        </label>
      )}
    </ConfirmDeleteDialog>
  );
}

/** Deletes every selected worktree with one confirmation — folders, branches
 * and sessions — naming the ones that would lose work, so a "select all" never
 * takes uncommitted changes or unpushed commits without saying so. */
function BulkDeleteButton({
  worktrees,
  defaultBranch,
  bytes,
  onClear,
  onDelete,
}: {
  worktrees: WorktreeGitStatus[];
  defaultBranch: string | null;
  bytes: number;
  onClear: () => void;
  onDelete: () => Promise<void>;
}) {
  const atRisk = worktrees
    .map((wt) => ({ wt, risks: deletionRisks(wt, defaultBranch) }))
    .filter(({ risks }) => risks.length > 0);
  const n = worktrees.length;
  const size = bytes > 0 ? ` · ${formatBytes(bytes)}` : '';
  return (
    <>
      <Button size="sm" variant="ghost" onClick={onClear}>
        Clear
      </Button>
      <ConfirmDeleteDialog
        trigger={
          <Button size="sm" variant="destructive">
            ✕ Delete {n}
            {size}
          </Button>
        }
        title={`Delete ${n} worktree${n === 1 ? '' : 's'}?`}
        description={`Removes each folder, its branch and its Hangar session${bytes > 0 ? `, freeing about ${formatBytes(bytes)}` : ''}. This can't be undone.`}
        confirmLabel={`Delete ${n}`}
        onConfirm={onDelete}
      >
        <ul className={styles.bulkList}>
          {worktrees.map((wt) => (
            <li key={worktreeKey(wt)}>
              <code>{wt.sessionName}</code>
              {wt.branch && <span className={styles.dimText}> ⑃ {wt.branch}</span>}
            </li>
          ))}
        </ul>
        {atRisk.length > 0 && (
          <p className={styles.bulkWarning}>
            Careful:{' '}
            {atRisk.map(({ wt, risks }) => `${wt.sessionName} — ${risks.join(', and ')}`).join('; ')}.
          </p>
        )}
      </ConfirmDeleteDialog>
    </>
  );
}

/** Compact "review comments" modal for a single worktree's linked PR — the
 * `PRModal.dc.html` mockup's second half. `PrReviews.tsx` (the full
 * cross-project inbox) and `AgentPanel.tsx`'s inline banner both cover the
 * same actions already; this is just a quick way to reach them without
 * leaving the git panel for a worktree you're already looking at. */
function PrCommentsDialog({
  comments,
  open,
  onOpenChange,
  onResolved,
}: {
  comments: PrComment[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onResolved: () => void;
}) {
  const [resolving, setResolving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleResolveAll = async () => {
    if (comments.length === 0 || resolving) return;
    setResolving(true);
    setError(null);
    try {
      await invoke('send_pr_comments_to_session', { commentIds: comments.map((c) => c.id) });
      onResolved();
    } catch (e) {
      setError(String(e));
    } finally {
      setResolving(false);
    }
  };

  const handleDismissAll = async () => {
    if (comments.length === 0 || resolving) return;
    setResolving(true);
    setError(null);
    try {
      await invoke('dismiss_pr_comments', { commentIds: comments.map((c) => c.id) });
      onResolved();
    } catch (e) {
      setError(String(e));
    } finally {
      setResolving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Review comments</DialogTitle>
          <DialogDescription>{comments.length} pending — sends each comment to the session as a task.</DialogDescription>
        </DialogHeader>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10, maxHeight: 380, overflow: 'auto' }}>
          {comments.map((c) => (
            <div key={c.id} style={{ padding: '10px 12px', borderRadius: 9, background: 'var(--bg2)', border: '1px solid var(--line)' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 5, font: '600 11px var(--font-ui)' }}>
                <span>{c.author}</span>
                {c.path && (
                  <span style={{ font: '400 9.5px var(--font-mono)', color: 'var(--dim)' }}>
                    {c.path}
                    {c.line != null ? `:${c.line}` : ''}
                  </span>
                )}
              </div>
              <p style={{ font: '400 11.5px var(--font-ui)', color: 'var(--mut)', lineHeight: 1.55, margin: 0 }}>{c.body}</p>
            </div>
          ))}
        </div>
        {error && <span style={{ color: 'var(--red)', font: '500 11px var(--font-mono)' }}>{error}</span>}
        <DialogFooter>
          <Button variant="outline" disabled={resolving} onClick={handleDismissAll}>
            Dismiss all
          </Button>
          <Button disabled={resolving} onClick={handleResolveAll}>
            {resolving ? 'Sending…' : '⚡ Resolve all with agent'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

import { useEffect, useRef, useState } from 'react';
import { invoke } from '../lib/invoke';
import { listen } from '@tauri-apps/api/event';
import { openUrl } from '@tauri-apps/plugin-opener';
import { Button } from '../components/ui/button';
import { Spinner } from '../components/Spinner';
import { toastError } from '../components/ErrorOverlay';
import { useNavigation } from '../nav/NavigationProvider';
import { AccountPickerButton } from '../components/AccountPickerButton';
import { ForgePicker } from '../components/ForgePicker';
import { useForgeHost } from '../hooks/useForgeHost';
import { ALL_HOSTS, toForgeHostOptions } from '../lib/forgeHosts';
import type { ForgeHost, PrHostCheck } from '../types/forgeStatus';
import { FORGE_LABEL, FORGE_SIGIL, PR_SECTIONS, type PrComment, type PrInboxEntry, type PrSection, type PrWorkspace, type ProjectPrInbox } from '../types/pullRequest';
import type { TerminalInfo } from '../types/terminal';
import styles from './PrReviews.module.css';
import { everyWhileVisible } from '../lib/visibleInterval';

/** How often the «where is it worked on» chips look again while the screen
 * is open: a local read, no network. */
const WORKSPACES_EVERY_MS = 5000;

/**
 * How old what's on screen is.
 *
 * This replaced a countdown to the next background pass. A countdown answered
 * the wrong question: the list is painted from the local database now, so what
 * matters is when this instance was last reached — and, when it wasn't, that
 * being said out loud instead of shown as an empty list.
 */
function freshnessText(check: PrHostCheck | undefined, checking: boolean): string {
  if (checking) return 'comprobando…';
  if (!check) return 'sin comprobar aún';
  if (check.error) return 'falló la última comprobación';
  const seconds = Math.max(0, Math.round((Date.now() - new Date(check.checkedAt).getTime()) / 1000));
  if (seconds < 60) return 'comprobado ahora';
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `comprobado hace ${minutes} min`;
  return `comprobado hace ${Math.round(minutes / 60)} h`;
}

export function PrReviews() {
  const { navigate, back, canGoBack } = useNavigation();
  const [inbox, setInbox] = useState<ProjectPrInbox[]>([]);
  const [hosts, setHosts] = useState<ForgeHost[] | null>(null);
  const [checks, setChecks] = useState<PrHostCheck[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [checkingNow, setCheckingNow] = useState(false);
  const [busyCommentId, setBusyCommentId] = useState<string | null>(null);
  const [reviewingPrId, setReviewingPrId] = useState<string | null>(null);
  const [openingCommentsPrId, setOpeningCommentsPrId] = useState<string | null>(null);
  const [folded, setFolded] = useState<Record<PrSection, boolean>>({ returned: false, review: false, waiting: false, other: true });
  const [workspaces, setWorkspaces] = useState<Record<string, PrWorkspace>>({});
  const [forgeHost, setForgeHost] = useForgeHost();

  // The stored choice is shared with the git panel, which does offer "All".
  // Here that reads as "nothing chosen yet": this screen fetches per instance,
  // so every provider at once is precisely what it must not do on its own.
  const activeHost = forgeHost === ALL_HOSTS ? null : forgeHost;

  // What the screen is showing *right now*, readable from inside a promise
  // that started before the last switch. A `gh` check can take seconds, and
  // without this the answer for the provider you just left would land on top
  // of the one you just picked.
  const showing = useRef(activeHost);
  showing.current = activeHost;

  /** From the local database — no network, so this is what paints first. */
  const load = async (host: string) => {
    setLoading(true);
    try {
      const result = await invoke<ProjectPrInbox[]>('list_pr_review_inbox', { host });
      const stamps = await invoke<PrHostCheck[]>('list_pr_host_checks');
      if (showing.current !== host) return;
      setInbox(result);
      setSelectedProjectId((prev) => (prev && result.some((p) => p.projectId === prev) ? prev : (result[0]?.projectId ?? null)));
      setChecks(stamps);
    } finally {
      if (showing.current === host) setLoading(false);
    }
  };

  /** Where each PR is worked on: its worktree and a terminal open there. */
  const loadWorkspaces = async (host: string) => {
    try {
      const list = await invoke<PrWorkspace[]>('list_pr_workspaces', { host });
      if (showing.current !== host) return;
      setWorkspaces(Object.fromEntries(list.map((w) => [w.prId, w])));
    } catch {
      // The chips are a hint; the list still works without them.
    }
  };

  /** Re-read the provider on screen after an action changed something. A no-op
   * without one, which can't happen from the buttons that call it — they only
   * exist once a provider is showing. */
  const reload = () => (activeHost ? Promise.all([load(activeHost), loadWorkspaces(activeHost)]).then(() => undefined) : Promise.resolve());

  // The database only holds what some pass has already fetched — a PR opened
  // on the forge five minutes ago needs a real `gh`/`glab` round trip to show
  // up. So this runs *after* the local read has painted, never in front of it,
  // and only ever for the instance on screen.
  const refreshFromForge = async (host: string) => {
    setCheckingNow(true);
    try {
      await invoke('check_open_prs_now', { host });
    } catch (e) {
      if (showing.current === host) toastError(String(e));
    } finally {
      if (showing.current === host) setCheckingNow(false);
      // Either way: a failed check still leaves whatever was already tracked,
      // and the stamp below is what explains the gap.
      await load(host);
    }
  };

  useEffect(() => {
    invoke<ForgeHost[]>('list_forge_hosts')
      .then(setHosts)
      .catch(() => setHosts([]));
  }, []);

  // Everything below hangs off the chosen instance: no choice, no work. This
  // is the whole point of the screen — opening the tab costs nothing until
  // someone says which provider they mean.
  useEffect(() => {
    if (!activeHost) {
      setInbox([]);
      setSelectedProjectId(null);
      return;
    }
    load(activeHost).then(() => refreshFromForge(activeHost));
    loadWorkspaces(activeHost);
    const unlisten = listen('pr-comments-found', () => load(activeHost));
    // Terminals open and close everywhere in the app; a local read every few
    // seconds keeps the chips honest without wiring every place that does it.
    const unlistenOpened = listen('terminal-opened', () => loadWorkspaces(activeHost));
    const stopPolling = everyWhileVisible(() => loadWorkspaces(activeHost), WORKSPACES_EVERY_MS);
    return () => {
      unlisten.then((f) => f());
      unlistenOpened.then((f) => f());
      stopPolling();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeHost]);

  const handleCheckNow = async () => {
    if (checkingNow || !activeHost) return;
    await refreshFromForge(activeHost);
  };

  const handleSend = async (comment: PrComment, accountId: string) => {
    setBusyCommentId(comment.id);
    try {
      // Opens a real interactive terminal on the PR's own branch (a worktree
      // the backend resolves or creates) under the chosen account, running
      // `claude` already working on the comments. 80x24 is the shell's initial
      // size; the pane's first fit() corrects it.
      const info = await invoke<TerminalInfo>('send_pr_comments_to_terminal', { commentIds: [comment.id], accountId, cols: 80, rows: 24 });
      await reload();
      // Restores the panel if it was minimized, and scrolls it into view —
      // without this the comment lands in a terminal the user never sees.
      navigate('terminals', { focusTerminalId: info.id });
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusyCommentId(null);
    }
  };

  /** «Open the comments in the worktree»: the PR's worktree (cut or reused),
   * its comments written there for Claude, and Claude opened on them. */
  const handleOpenComments = async (entry: PrInboxEntry, accountId: string) => {
    setOpeningCommentsPrId(entry.pullRequest.id);
    try {
      const info = await invoke<TerminalInfo>('open_pr_comments_in_worktree', { prId: entry.pullRequest.id, accountId, cols: 80, rows: 24 });
      await reload();
      navigate('terminals', { focusTerminalId: info.id });
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpeningCommentsPrId(null);
    }
  };

  /** «🌿 Worktree ready»: Claude in it, nothing typed. */
  const handleOpenWorktree = async (entry: PrInboxEntry, accountId: string) => {
    try {
      const info = await invoke<TerminalInfo>('open_pr_worktree_terminal', { prId: entry.pullRequest.id, accountId, cols: 80, rows: 24 });
      await reload();
      navigate('terminals', { focusTerminalId: info.id });
    } catch (e) {
      toastError(String(e));
    }
  };

  /** Reviewing a PR — the point of listing other people's at all. Same
   * worktree-on-the-PR's-branch machinery the comments path uses, with Claude
   * Code opening on the diff instead of on feedback to address. */
  const handleReview = async (entry: PrInboxEntry, accountId: string) => {
    setReviewingPrId(entry.pullRequest.id);
    try {
      const info = await invoke<TerminalInfo>('open_pr_review_terminal', { prId: entry.pullRequest.id, accountId, cols: 80, rows: 24 });
      navigate('terminals', { focusTerminalId: info.id });
    } catch (e) {
      toastError(String(e));
    } finally {
      setReviewingPrId(null);
    }
  };

  const handleDismiss = async (comment: PrComment) => {
    setBusyCommentId(comment.id);
    try {
      await invoke('dismiss_pr_comments', { commentIds: [comment.id] });
      await reload();
    } catch (e) {
      toastError(String(e));
    } finally {
      setBusyCommentId(null);
    }
  };

  const hostOptions = toForgeHostOptions(hosts ?? []);
  // No client-side filtering left: `list_pr_review_inbox` was asked for this
  // instance and answered with only its projects.
  const visibleInbox = inbox;
  const activeCheck = checks.find((c) => c.host === activeHost);

  const selected = visibleInbox.find((p) => p.projectId === selectedProjectId);
  // What waits on you: people's comments on your PRs and answers to you on
  // theirs. Bots and CI don't count.
  const totalPending = (p: ProjectPrInbox) => p.entries.reduce((sum, e) => sum + e.comments.filter((c) => !c.bot).length, 0);
  const entriesFor = (section: PrSection) => selected?.entries.filter((e) => e.section === section) ?? [];

  return (
    <div className={styles.screen}>
      <div className={styles.header}>
        {canGoBack && (
          <Button variant="outline" className={styles.backBtn} onClick={back}>
            ← back
          </Button>
        )}
        <span className={styles.title}>PR reviews</span>
        <span className={styles.subtitle}>Los PRs abiertos de cada proyecto, ordenados por lo que espera por ti.</span>
        <span className={styles.spacer} />
        {activeHost && <span className={styles.countdown}>{freshnessText(activeCheck, checkingNow)}</span>}
        {activeHost && (
          <Button variant="outline" size="sm" disabled={checkingNow} onClick={handleCheckNow}>
            {checkingNow ? <Spinner label="comprobando…" /> : '↻ comprobar ahora'}
          </Button>
        )}
      </div>


      <div className={styles.body}>
        <div className={styles.projectList}>
          <span className={styles.sectionLabel}>PROVIDER</span>
          <ForgePicker options={hostOptions} selected={forgeHost} onSelect={setForgeHost} allowAll={false} countTitle="projects on this instance" />
          {/* Nothing is fetched until a provider is picked — that choice is the
              screen's first step, not a filter over something already loaded. */}
          {!activeHost && hosts !== null && (
            <span className={styles.dimText}>
              {hostOptions.length === 0 ? 'No forge instance yet — add a project with a git remote.' : 'Pick a provider to see its open PRs.'}
            </span>
          )}
          {activeHost && loading && inbox.length === 0 && (
            <div className={styles.dimText}>
              <Spinner label={`reading ${activeHost}…`} />
            </div>
          )}
          {visibleInbox.map((p) => {
            const isSel = p.projectId === selectedProjectId;
            const pending = totalPending(p);
            const hasError = p.entries.some((e) => e.pullRequest.lastCheckError);
            return (
              <button
                key={p.projectId}
                className={isSel ? styles.projectRowActive : styles.projectRow}
                onClick={() => setSelectedProjectId(p.projectId)}
              >
                <span className={styles.projectName}>{p.projectName}</span>
                <span className={styles.spacer} />
                <span className={styles.prCountDim}>{p.entries.length} abiertos</span>
                {hasError && <span title="A PR check is failing in this project">⚠</span>}
                {pending > 0 && <span className={styles.countBadge}>{pending}</span>}
              </button>
            );
          })}
          {/* "Nothing here" and "never managed to ask" are different answers,
              and the stamp is what tells them apart. */}
          {activeHost && !loading && inbox.length === 0 && (
            <span className={styles.dimText}>
              {checkingNow
                ? `Nothing recorded for ${activeHost} yet — checking…`
                : activeCheck?.error
                  ? `Couldn't reach ${activeHost}: ${activeCheck.error}`
                  : activeCheck
                    ? `No open PRs on ${activeHost}.`
                    : `${activeHost} hasn't been checked yet.`}
            </span>
          )}
        </div>

        <div className={styles.detail}>
          {selected ? (
            <>
              {PR_SECTIONS.map(({ id, label, hint }) => {
                const entries = entriesFor(id);
                if (entries.length === 0 && id === 'other') return null;
                const isFolded = folded[id];
                return (
                  <div key={id} className={styles.section}>
                    <button className={styles.sectionHead} onClick={() => setFolded((f) => ({ ...f, [id]: !f[id] }))} title={hint}>
                      <span className={styles.sectionCaret}>{isFolded ? '▸' : '▾'}</span>
                      <span className={styles.sectionName}>{label}</span>
                      <span className={styles.tabCount}>{entries.length}</span>
                      <span className={styles.sectionHint}>{hint}</span>
                    </button>
                    {!isFolded &&
                      (entries.length === 0 ? (
                        <span className={styles.dimText}>{emptySectionText(id)}</span>
                      ) : (
                        entries.map((entry) => (
                          <PrEntryCard
                            key={entry.pullRequest.id}
                            entry={entry}
                            workspace={workspaces[entry.pullRequest.id]}
                            busyCommentId={busyCommentId}
                            reviewing={reviewingPrId === entry.pullRequest.id}
                            openingComments={openingCommentsPrId === entry.pullRequest.id}
                            onOpenPr={() => openUrl(entry.pullRequest.url)}
                            onFocusTerminal={(id) => navigate('terminals', { focusTerminalId: id })}
                            onOpenWorktree={handleOpenWorktree}
                            onSend={handleSend}
                            onOpenComments={handleOpenComments}
                            onReview={handleReview}
                            onDismiss={handleDismiss}
                          />
                        ))
                      ))}
                  </div>
                );
              })}
            </>
          ) : !activeHost ? (
            <span className={styles.dimText}>Pick a provider on the left. Nothing is fetched until you do.</span>
          ) : loading ? (
            <div className={styles.dimText}>
              <Spinner label="loading…" />
            </div>
          ) : (
            <span className={styles.dimText}>Select a project to see its open PRs.</span>
          )}
        </div>
      </div>
    </div>
  );
}

/** What an empty section should say — each one is empty for a different
 * reason, and "nothing here" would hide which. */
function emptySectionText(section: PrSection): string {
  switch (section) {
    case 'returned':
      return 'Nadie te ha devuelto nada en este proyecto.';
    case 'review':
      return 'Nadie te ha pedido revisar nada aquí, ni te ha respondido.';
    case 'waiting':
      return 'No tienes PRs esperando a otros.';
    case 'other':
      return 'No hay otros PRs abiertos.';
  }
}

/** A thread as the card shows it: GitHub's own id, else (GitLab) the file
 * and line, else the conversation. */
function threadKey(c: PrComment): string {
  if (c.threadId) return c.threadId;
  if (c.path) return `${c.path}:${c.line ?? 0}`;
  return 'conversation';
}

function groupThreads(comments: PrComment[]): { key: string; comments: PrComment[] }[] {
  const groups: { key: string; comments: PrComment[] }[] = [];
  for (const c of comments) {
    const key = threadKey(c);
    const found = groups.find((g) => g.key === key);
    if (found) found.comments.push(c);
    else groups.push({ key, comments: [c] });
  }
  // Open threads first, the conversation last.
  return groups.sort((a, b) => {
    const rank = (g: { key: string; comments: PrComment[] }) => (g.key === 'conversation' ? 2 : g.comments.some((c) => c.resolved) ? 1 : 0);
    return rank(a) - rank(b);
  });
}

function PrEntryCard({
  entry,
  workspace,
  busyCommentId,
  reviewing,
  openingComments,
  onOpenPr,
  onFocusTerminal,
  onOpenWorktree,
  onSend,
  onOpenComments,
  onReview,
  onDismiss,
}: {
  entry: PrInboxEntry;
  workspace: PrWorkspace | undefined;
  busyCommentId: string | null;
  reviewing: boolean;
  openingComments: boolean;
  onOpenPr: () => void;
  onFocusTerminal: (terminalId: string) => void;
  onOpenWorktree: (entry: PrInboxEntry, accountId: string) => void;
  onSend: (comment: PrComment, accountId: string) => void;
  onOpenComments: (entry: PrInboxEntry, accountId: string) => void;
  onReview: (entry: PrInboxEntry, accountId: string) => void;
  onDismiss: (comment: PrComment) => void;
}) {
  const isMine = entry.pullRequest.relation === 'mine';
  const people = entry.comments.filter((c) => !c.bot);
  const bots = entry.comments.filter((c) => c.bot);
  const replies = people.filter((c) => c.replyToMe).length;
  const resolved = isMine && people.length === 0 && !entry.pullRequest.lastCheckError;
  // What's for you opens; someone else's PR with nothing for you starts
  // folded — its header is the whole story until you decide to look.
  const [collapsed, setCollapsed] = useState(people.length === 0 && !isMine);
  const [showBots, setShowBots] = useState(false);

  return (
    <div className={styles.prCard}>
      <div className={styles.prCardHeader}>
        <button className={styles.collapseToggle} onClick={() => setCollapsed((v) => !v)} title={collapsed ? 'Abrir' : 'Plegar'}>
          {collapsed ? '▸' : '▾'}
        </button>
        {/* `!42` on GitLab, `#42` on GitHub — the forge's own notation, since
            `#` names an issue on GitLab, not a merge request. */}
        <button className={styles.prLink} onClick={onOpenPr} title={`Abrir en ${FORGE_LABEL[entry.pullRequest.forge]}`}>
          {entry.pullRequest.repoOwner}/{entry.pullRequest.repoName} {FORGE_SIGIL[entry.pullRequest.forge]}
          {entry.pullRequest.number} ↗
        </button>
        {entry.pullRequest.title && <span className={styles.prTitle}>{entry.pullRequest.title}</span>}
        {entry.sessionName && <span className={styles.sessionLink}>{entry.sessionName}</span>}
        {!isMine && entry.pullRequest.authorLogin && <span className={styles.prAuthor}>@{entry.pullRequest.authorLogin}</span>}
        {entry.pullRequest.headBranch && (
          <span className={styles.commentLocation} title="La rama del PR">
            ⑃ {entry.pullRequest.headBranch}
          </span>
        )}
        <WorkspaceChip entry={entry} workspace={workspace} onFocusTerminal={onFocusTerminal} onOpenWorktree={onOpenWorktree} />
        <span className={styles.spacer} />
        {replies > 0 && <span className={styles.replyBadge}>te respondieron</span>}
        {people.length > 0 ? (
          <span className={styles.countBadge} title="Comentarios de compañeros pendientes">
            {people.length}
          </span>
        ) : (
          resolved && (
            <span className={styles.resolvedCheck} title="Nada pendiente">
              ✓
            </span>
          )
        )}
        <AccountPickerButton
          label={openingComments ? 'Abriendo…' : 'Comentarios en el worktree'}
          busy={openingComments}
          title="Abre el worktree del PR con sus comentarios (compañeros primero) en .hangar/pr-N-comments.md y Claude leyéndolos. No publica nada."
          onPick={(accountId) => onOpenComments(entry, accountId)}
        />
        {!isMine && (
          <AccountPickerButton
            label={reviewing ? 'Abriendo…' : 'Revisar'}
            busy={reviewing}
            title="Abre una terminal en la rama del PR con Claude leyendo el diff y lo que ya dijeron tus compañeros"
            onPick={(accountId) => onReview(entry, accountId)}
          />
        )}
      </div>
      {!collapsed && (
        <>
          {entry.pullRequest.lastCheckError && (
            <div className={styles.checkError} title={entry.pullRequest.lastCheckError}>
              ⚠ falló la última comprobación: {entry.pullRequest.lastCheckError}
            </div>
          )}
          {!entry.pullRequest.lastCheckError && people.length === 0 && (
            <div className={styles.noComments}>
              {isMine
                ? 'Sin comentarios nuevos de compañeros.'
                : `Abierto por ${entry.pullRequest.authorLogin ?? 'otra persona'}${entry.pullRequest.baseBranch ? ` hacia ${entry.pullRequest.baseBranch}` : ''}. Aquí solo te avisamos si te responden.`}
            </div>
          )}
          <div className={styles.commentList}>
            {groupThreads(people).map((thread) => (
              <ThreadBlock key={thread.key} comments={thread.comments} busyCommentId={busyCommentId} onSend={onSend} onDismiss={onDismiss} />
            ))}
            {bots.length > 0 && (
              <>
                <button className={styles.botToggle} onClick={() => setShowBots((v) => !v)}>
                  {showBots ? '▾' : '▸'} 🤖 {bots.length} de bots o CI
                </button>
                {showBots && groupThreads(bots).map((thread) => <ThreadBlock key={`bot-${thread.key}`} comments={thread.comments} busyCommentId={busyCommentId} onSend={onSend} onDismiss={onDismiss} />)}
              </>
            )}
          </div>
        </>
      )}
    </div>
  );
}

/** Where a PR is worked on: a terminal open there (go to it), its worktree
 * (open Claude in it), or nothing yet. */
function WorkspaceChip({
  entry,
  workspace,
  onFocusTerminal,
  onOpenWorktree,
}: {
  entry: PrInboxEntry;
  workspace: PrWorkspace | undefined;
  onFocusTerminal: (terminalId: string) => void;
  onOpenWorktree: (entry: PrInboxEntry, accountId: string) => void;
}) {
  if (workspace?.terminalId) {
    const id = workspace.terminalId;
    return (
      <button className={styles.chipLive} onClick={() => onFocusTerminal(id)} title={workspace.worktreePath ?? 'Ir a la terminal'}>
        ⌨ Abierta en terminal
      </button>
    );
  }
  if (workspace?.sessionId) {
    return (
      <AccountPickerButton
        label="🌿 Worktree listo"
        title={`${workspace.worktreePath ?? 'En la carpeta del proyecto'} — abre Claude aquí, sin escribir nada`}
        onPick={(accountId) => onOpenWorktree(entry, accountId)}
      />
    );
  }
  return (
    <span className={styles.chipNone} title="Aún no hay worktree para este PR">
      Sin worktree
    </span>
  );
}

function ThreadBlock({
  comments,
  busyCommentId,
  onSend,
  onDismiss,
}: {
  comments: PrComment[];
  busyCommentId: string | null;
  onSend: (comment: PrComment, accountId: string) => void;
  onDismiss: (comment: PrComment) => void;
}) {
  const first = comments[0];
  const resolved = comments.some((c) => c.resolved);
  const where = first.path ? `${first.path}${first.line != null ? `:${first.line}` : ''}` : 'Conversación';
  return (
    <div className={resolved ? styles.threadResolved : styles.thread}>
      <div className={styles.threadHead}>
        <span className={first.path ? styles.commentLocation : styles.threadGeneral}>{where}</span>
        {resolved && <span className={styles.threadState}>resuelto</span>}
      </div>
      {comments.map((c) => (
        <div key={c.id} className={styles.commentRow}>
          <div className={styles.commentMeta}>
            <span className={styles.commentAuthor}>{c.author}</span>
            {c.replyToMe && <span className={styles.replyBadge}>te respondió</span>}
            <span className={styles.commentDate}>{new Date(c.createdAt).toLocaleString()}</span>
          </div>
          <p className={styles.commentBody}>{c.body}</p>
          <div className={styles.commentActions}>
            <AccountPickerButton
              label={busyCommentId === c.id ? 'Abriendo…' : 'Mandar a la terminal'}
              busy={busyCommentId === c.id}
              title="Abre una terminal en la rama del PR y le pasa este comentario a Claude"
              onPick={(accountId) => onSend(c, accountId)}
            />
            <Button size="sm" variant="outline" disabled={busyCommentId === c.id} onClick={() => onDismiss(c)}>
              Descartar
            </Button>
          </div>
        </div>
      ))}
    </div>
  );
}

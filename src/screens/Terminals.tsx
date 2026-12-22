import { useEffect, useMemo, useRef, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import type { AgentCard } from '../types/cards';
import { AppTopBar } from '../components/AppTopBar';
import { AccountSwitcher } from '../components/AccountSwitcher';
import { TerminalPane } from '../components/TerminalPane';
import { AgentOpenPanel } from '../components/AgentOpenPanel';
import { ReviewSidebar } from '../components/ReviewSidebar';
import { TasksSidebar } from '../components/TasksSidebar';
import { toastError } from '../components/ErrorOverlay';
import { Button } from '../components/ui/button';
import { IconTooltip } from '../components/ui/tooltip';
import { SegmentedControl } from '../components/ui/segmented-control';
import { BaseBranchPicker, useBaseBranch } from '../components/BaseBranchPicker';
import { useNavigation } from '../nav/NavigationProvider';
import { autoGridColumns, shouldWarnAboutPanels } from '../lib/gridLayout';
import { endpointHost, isInsecureRemoteEndpoint, formatHoursLeft, providerMeta, type Account, type AccountAuth, type AccountNeedsLogin, type FanOutProjection } from '../types/account';
import type { Project, Session } from '../types/session';
import { TERMINAL_STATE_META, type AutoContinueStatus, type FanOutBranch, type InitCommand, type SuggestedAccount, type TerminalActivity, type TerminalInfo, type TerminalTarget } from '../types/terminal';
import { formatResumeAt } from '../lib/autoContinue';
import { publishFocused, publishTerminals, toggleDictation, toggleMarked, useVoiceState } from '../voice/voiceStore';
import { setNotificationsOpen } from '../lib/notifications';
import type { AgentQuestion } from '../types/questions';
import styles from './Terminals.module.css';


/** Lo que avisaba antes de que el umbral fuese configurable, y lo que sigue
 * valiendo mientras los ajustes no han llegado — así el aviso no parpadea en el
 * primer render. `0` en los ajustes significa nunca. */
const DEFAULT_WARN_THRESHOLD = 4;

type SidePanel = 'changes' | 'tasks' | null;

/** The "no account" row. A plain shell is still worth one click — it's what
 * the terminals were before they knew about accounts — but it sits below the
 * real ones because picking an account is the point of this list. */
const PLAIN_SHELL = '__plain__';

export function Terminals() {
  const { current, navigate } = useNavigation();
  const openFor = current.params?.openFor as TerminalTarget | undefined;
  const openForAccountId = current.params?.accountId as string | undefined;
  const focusTerminalId = current.params?.focusTerminalId as string | undefined;

  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  const [projects, setProjects] = useState<Project[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [auth, setAuth] = useState<Record<string, AccountAuth>>({});
  const [authLoading, setAuthLoading] = useState(false);
  // The picker is two steps: pick the account, then pick where it runs. `null`
  // means we're on step one. The account leads because that's the decision
  // that actually varies — which AI you're talking to — while the directory
  // is usually whichever project you were already thinking about.
  const [pickedAccountId, setPickedAccountId] = useState<string | null>(null);
  // Persisted, like the sidebar right below it. It used to be plain component
  // state, so navigating to Git and back unmounted the screen and every panel
  // you had minimised came back — which reads as the app forgetting what you
  // asked for, twenty times a day.
  /** Qué paneles están plegados, derivado de la propia lista de terminales.
   *
   * Antes era un `Record` aparte guardado en `localStorage` con clave de id de
   * terminal, y no podía funcionar: `restore_terminals` reabre cada terminal con
   * un id nuevo, así que al arrancar ninguna clave coincidía — y el efecto que
   * podaba las entradas «muertas» acababa de borrar lo que quedara. El estado
   * vive ahora en la fila de `open_terminals`, que es la que sobrevive, y aquí
   * solo se lee. Un mapa paralelo a la verdad es exactamente lo que causó esto. */
  /** El umbral del aviso, elegido por el usuario. `0` = nunca. */
  const [warnThreshold, setWarnThreshold] = useState<number>(DEFAULT_WARN_THRESHOLD);
  useEffect(() => {
    invoke<{ panelWarnThreshold: number }>('get_app_settings')
      .then((s) => setWarnThreshold(s.panelWarnThreshold))
      .catch(() => {});
  }, []);

  const collapsed = useMemo(
    () => Object.fromEntries(terminals.map((t) => [t.id, t.minimized])),
    [terminals],
  );

  /** Pliega o despliega, en la pantalla y en la base de datos a la vez. */
  const setMinimized = (id: string, minimized: boolean) => {
    setTerminals((prev) => prev.map((t) => (t.id === id ? { ...t, minimized } : t)));
    invoke('set_terminal_minimized', { id, minimized }).catch((e) => toastError(String(e)));
  };
  const [gridColumns, setGridColumns] = useState<number | 'auto'>('auto');
  const [pickerOpen, setPickerOpen] = useState(false);
  // New terminal opens as an account (the classic two steps) or as one of your
  // agents, whose account is fixed.
  const [pickerKind, setPickerKind] = useState<'account' | 'agent'>('account');
  const [multiOpen, setMultiOpen] = useState(false);
  const [fanOpen, setFanOpen] = useState(false);
  const [opening, setOpening] = useState(false);
  // The project a "⑃ new worktree…" is being named for — `null` when that
  // sub-step isn't open. Two steps rather than one because the name matters:
  // it becomes a real branch.
  const [worktreeFor, setWorktreeFor] = useState<Project | null>(null);
  // Which panel is mid-account-switch. Per terminal rather than the global
  // `opening`: the swap takes a few seconds (a transcript copy and a new CLI
  // coming up) and the feedback belongs on the panel it's happening to.
  const [switchingId, setSwitchingId] = useState<string | null>(null);
  const [needsLogin, setNeedsLogin] = useState<AccountNeedsLogin[]>([]);
  const [relogginId, setRelogginId] = useState<string | null>(null);
  // Live agent state per terminal, keyed by id. Seeded once and then driven by
  // events — polling six PTYs for "are you done" would be the wrong shape.
  const [activity, setActivity] = useState<Record<string, TerminalActivity>>({});
  // Agents waiting for your answer (spec 5): a chip on their panel that opens
  // the notification where you answer.
  const [asking, setAsking] = useState<Record<string, AgentQuestion>>({});
  useEffect(() => {
    const load = () =>
      invoke<AgentQuestion[]>('list_agent_questions', { pendingOnly: true })
        .then((list) => setAsking(Object.fromEntries(list.map((q) => [q.terminalId, q]))))
        .catch(() => setAsking({}));
    load();
    const off = listen('agent-questions-changed', load);
    return () => {
      off.then((f) => f());
    };
  }, []);
  // Cards fixing review comments (spec 7) or behind / in conflict with the
  // part below (spec 8): a coarse chip on their panel.
  const [fixing, setFixing] = useState<Record<string, string>>({});
  useEffect(() => {
    const chipOf = (c: AgentCard): string | null => {
      if (c.syncState === 'conflict') return 'conflicto al actualizar';
      if (c.fixing && c.pendingThreads > 0) return `corrigiendo · ${c.pendingThreads === 1 ? '1 hilo' : `${c.pendingThreads} hilos`}`;
      if (c.syncState === 'behind') return 'por integrar la parte de abajo';
      return null;
    };
    const load = () =>
      invoke<AgentCard[]>('list_agent_cards', {})
        .then((list) => setFixing(Object.fromEntries(list.flatMap((c) => (c.terminalId && chipOf(c) ? [[c.terminalId, chipOf(c) as string]] : [])))))
        .catch(() => setFixing({}));
    load();
    const off = listen('agent-cards-changed', load);
    return () => {
      off.then((f) => f());
    };
  }, []);
  const [autoContinue, setAutoContinue] = useState<Record<string, AutoContinueStatus>>({});
  // The panel the sidebar last sent you to, highlighted briefly so a click on a
  // row of twelve lands somewhere visible instead of scrolling silently.
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const voice = useVoiceState();
  // Which right-hand panel is open — the review of the focused terminal's
  // changes, or your task boards; they share the space. A per-viewer
  // convenience: storage may be unavailable, and closed is the safe default.
  const [sidePanel, setSidePanel] = useState<SidePanel>(() => {
    try {
      const saved = localStorage.getItem('hangar.terminals.sidePanel');
      if (saved === 'changes' || saved === 'tasks') return saved;
      // What this was before Tasks shared the space.
      return localStorage.getItem('hangar.terminals.reviewOpen') === '1' ? 'changes' : null;
    } catch {
      return null;
    }
  });
  const showSidePanel = (panel: SidePanel) => {
    setSidePanel(panel);
    try {
      localStorage.setItem('hangar.terminals.sidePanel', panel ?? '');
    } catch {
      // Not remembered; still shown.
    }
  };
  const toggleSidePanel = (panel: 'changes' | 'tasks') => showSidePanel(sidePanel === panel ? null : panel);
  // A task notification lands here asking for the Tasks panel.
  const showTasks = Boolean(current.params?.showTasks);
  useEffect(() => {
    if (showTasks) showSidePanel('tasks');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showTasks, current]);
  // Qué terminal está mirando el teléfono. Un agente dirigido desde otro sitio
  // no puede parecer igual que uno que nadie está tocando.
  const [phone, setPhone] = useState<{ terminalId: string | null; device: string | null }>({ terminalId: null, device: null });
  // Which of the account's other machines are showing each terminal, by name.
  const [remoteViewers, setRemoteViewers] = useState<Record<string, string[]>>({});
  // Remembered across launches: whether the sidebar is worth its 260px is a
  // standing preference, not a per-session mood.
  const [sidebarOpen, setSidebarOpen] = useState(() => window.localStorage.getItem('hangar.sidebar') !== 'closed');
  // Navigating here with an `openFor` param must open exactly one terminal,
  // not one per render — and not another one if the user navigates back to
  // this screen later with the same param still in the history entry.
  const handledOpenForRef = useRef(false);

  // `restore_terminals` reopens whatever was open when Hangar last closed on the
  // first mount of this run (and resumes each conversation), and just returns
  // the live list on later mounts — so navigating away and back never
  // re-restores. 80x24 is the shell's initial size; each pane's first fit()
  // corrects it.
  const loadTerminals = () => invoke<TerminalInfo[]>('restore_terminals', { cols: 80, rows: 24 }).then(setTerminals);

  const loadProjects = () => invoke<Project[]>('list_projects').then(setProjects);

  const loadAccounts = () => invoke<Account[]>('list_accounts').then(setAccounts);

  useEffect(() => {
    Promise.all([loadTerminals(), loadProjects(), loadAccounts()]).catch((e) => toastError(String(e)));
  }, []);

  // Qué terminal está mirando el teléfono, si hay uno emparejado.
  useEffect(() => {
    invoke<{ terminalId: string | null; device: string | null }>('bridge_selection')
      .then(setPhone)
      .catch(() => {});
    const unlisten = listen<{ terminalId: string | null; device: string | null }>('bridge-selection', (event) => setPhone(event.payload));
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  useEffect(() => {
    invoke<Record<string, string[]>>('list_remote_viewers')
      .then(setRemoteViewers)
      .catch(() => {});
    const unlisten = listen<Record<string, string[]>>('remote-viewers', (event) => setRemoteViewers(event.payload));
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Agent state: one snapshot for the first render, then the event stream.
  useEffect(() => {
    invoke<TerminalActivity[]>('list_terminal_states')
      .then((list) => setActivity(Object.fromEntries(list.map((a) => [a.id, a]))))
      .catch(() => {});
    const unlisten = listen<TerminalActivity>('terminal-state', (event) => {
      setActivity((prev) => ({ ...prev, [event.payload.id]: event.payload }));
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Auto-continue: a snapshot, then the event stream — plus the backend swapping
  // a terminal for its relaunch when a change made mid-turn is applied.
  useEffect(() => {
    invoke<AutoContinueStatus[]>('list_auto_continue')
      .then((list) => setAutoContinue(Object.fromEntries(list.map((a) => [a.id, a]))))
      .catch(() => {});
    const unlistenStatus = listen<AutoContinueStatus>('terminal-auto-continue', (event) => {
      setAutoContinue((prev) => ({ ...prev, [event.payload.id]: event.payload }));
    });
    // A terminal opened from somewhere else — `hangar agent` in a console.
    const unlistenOpened = listen<TerminalInfo>('terminal-opened', (event) => {
      const info = event.payload;
      setTerminals((prev) => (prev.some((t) => t.id === info.id) ? prev : [...prev, info]));
    });
    const unlistenReplaced = listen<{ oldId: string; info: TerminalInfo }>('terminal-replaced', (event) => {
      const { oldId, info } = event.payload;
      setTerminals((prev) => prev.map((t) => (t.id === oldId ? info : t)));
    });
    return () => {
      unlistenStatus.then((f) => f());
      unlistenOpened.then((f) => f());
      unlistenReplaced.then((f) => f());
    };
  }, []);

  // The usage poller flips an account to `exhausted` when it runs out of quota;
  // reloading accounts re-evaluates every panel's out-of-quota banner.
  useEffect(() => {
    const unlisten = listen('terminal-accounts-updated', () => {
      loadAccounts().catch(() => {});
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Same idea for expired logins, on its own event: the background check writes
  // the table, this re-reads it, and each panel decides whether to say so.
  useEffect(() => {
    const load = () => {
      invoke<AccountNeedsLogin[]>('list_accounts_needing_login')
        .then(setNeedsLogin)
        .catch(() => {});
    };
    load();
    const unlisten = listen('account-logins-checked', load);
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  /** Opens the macOS folder dialog and turns the chosen directory into a
   * project (creating it, or reusing an existing row for that path). Returns
   * the project, or null if the user cancelled. Adds it to the recents list so
   * it shows up immediately in both pickers. */
  const exploreForProject = async (): Promise<Project | null> => {
    const picked = await open({ directory: true, multiple: false, title: 'Choose a project folder' });
    if (typeof picked !== 'string') return null;
    const project = await invoke<Project>('ensure_project_for_path', { path: picked });
    // Replacing, not skipping, a known row: choosing a folder that was taken
    // off the list brings it back, and the backend has just un-hidden it.
    setProjects((prev) => (prev.some((p) => p.id === project.id) ? prev.map((p) => (p.id === project.id ? project : p)) : [...prev, project]));
    return project;
  };

  /** Takes a folder off the pickers' recents. Only hides the row — its
   * sessions, history and worktrees stay; `delete_project` is not this. */
  const hideProject = async (id: string) => {
    const setHidden = (hidden: boolean) => setProjects((prev) => prev.map((p) => (p.id === id ? { ...p, hidden } : p)));
    setHidden(true);
    try {
      await invoke('set_project_hidden', { id, hidden: true });
    } catch (e) {
      setHidden(false);
      toastError(String(e));
    }
  };

  /** Loads each account's login state once, lazily — every account picker
   * needs it (ready vs. will-log-in, and the exact command shown), but it
   * costs a real `claude auth status` per account, so it waits for the first
   * picker to open rather than running on mount. */
  const ensureAuthLoaded = () => {
    if (authLoading || Object.keys(auth).length > 0) return;
    setAuthLoading(true);
    invoke<AccountAuth[]>('list_account_auth')
      .then((list) => setAuth(Object.fromEntries(list.map((a) => [a.accountId, a]))))
      .catch((e) => toastError(String(e)))
      .finally(() => setAuthLoading(false));
  };

  const openTerminal = async (target: TerminalTarget, accountId?: string, initCommand?: InitCommand) => {
    setOpening(true);
    try {
      // 80x24 is the classic default the shell starts against; the pane's
      // first `fit()` replaces it with the real size a moment later.
      const info = await invoke<TerminalInfo>('open_terminal', {
        target,
        accountId: accountId ?? null,
        init: initCommand ?? null,
        // Hangar mints the session id itself for a normal open.
        sessionUuid: null,
        cols: 80,
        rows: 24,
      });
      setTerminals((prev) => [...prev, info]);
      setPickerOpen(false);
      setPickedAccountId(null);
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpening(false);
    }
  };

  // Opening from a session card: inherit that session's account so the shell
  // is authenticated as the agent working there, and start its CLI.
  useEffect(() => {
    if (!openFor || handledOpenForRef.current) return;
    handledOpenForRef.current = true;
    openTerminal(openFor, openForAccountId, openForAccountId ? 'start' : undefined);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openFor]);

  const openPicker = () => {
    setMultiOpen(false);
    setFanOpen(false);
    setPickerOpen((wasOpen) => !wasOpen);
    setPickedAccountId(null);
    setWorktreeFor(null);
    if (!pickerOpen) ensureAuthLoaded();
  };

  const openMultiPicker = () => {
    setPickerOpen(false);
    setFanOpen(false);
    setMultiOpen((wasOpen) => !wasOpen);
    if (!multiOpen) ensureAuthLoaded();
  };

  const openFanPicker = () => {
    setPickerOpen(false);
    setMultiOpen(false);
    setFanOpen((wasOpen) => !wasOpen);
    if (!fanOpen) ensureAuthLoaded();
  };

  /** Creates a real git worktree for `project` (its own branch, `.env` copied,
   * setup command run) and opens the terminal inside it. The worktree outlives
   * the terminal on purpose — closing a panel must never take uncommitted work
   * with it; removing it lives in the Git panel. */
  const openWorktreeTerminal = async (project: Project, name: string, setupCommand: string, baseBranch: string) => {
    if (pickedAccountId === null || pickedAccountId === PLAIN_SHELL) return;
    setOpening(true);
    try {
      const session = await invoke<Session>('create_worktree_for_project', {
        projectId: project.id,
        name,
        accountId: pickedAccountId,
        setupCommand: setupCommand.trim() || null,
        baseBranch: baseBranch || null,
      });
      await openTerminal({ kind: 'session', id: session.id }, pickedAccountId, initFor(pickedAccountId));
      setWorktreeFor(null);
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpening(false);
    }
  };

  const runFanOut = async (projectId: string, branches: FanOutBranch[], prompt: string, baseBranch: string) => {
    setOpening(true);
    try {
      const infos = await invoke<TerminalInfo[]>('fan_out_prompt', { projectId, branches, prompt, baseBranch, cols: 80, rows: 24 });
      setTerminals((prev) => [...prev, ...infos]);
      setFanOpen(false);
    } catch (e) {
      toastError(String(e));
    } finally {
      setOpening(false);
    }
  };

  /** The init command an account needs: its CLI when authenticated, its login
   * when not — the latter being the only way in Hangar to recover an account
   * whose token expired. `undefined` for the plain-shell pseudo-account. */
  const initFor = (accountId: string): InitCommand | undefined => {
    if (accountId === PLAIN_SHELL) return undefined;
    return auth[accountId]?.loggedIn ? 'start' : 'login';
  };

  /** One click on a target finishes the job: open the shell in that directory
   * under the chosen account, running the right command. */
  const openForTarget = (target: TerminalTarget) => {
    if (pickedAccountId === null) return;
    openTerminal(target, pickedAccountId === PLAIN_SHELL ? undefined : pickedAccountId, initFor(pickedAccountId));
  };

  const exploreAndOpen = async () => {
    try {
      const project = await exploreForProject();
      if (project) openForTarget({ kind: 'project', id: project.id });
    } catch (e) {
      toastError(String(e));
    }
  };

  /** Sidebar → panel. Un-hides it if it was hidden, then scrolls it into view:
   * a row that does nothing because its panel is collapsed is a dead control. */
  const focusTerminal = (id: string) => {
    setMinimized(id, false);
    setFocusedId(id);
    // After the panel has had a frame to mount if it was hidden.
    requestAnimationFrame(() => {
      document.getElementById(`terminal-card-${id}`)?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    });
  };

  useEffect(() => {
    window.localStorage.setItem('hangar.sidebar', sidebarOpen ? 'open' : 'closed');
  }, [sidebarOpen]);

  // Dictation types into the focused terminal, or the ones marked with 🎙;
  // the controller lives above the screens, so it learns both from here.
  useEffect(() => {
    publishTerminals(terminals.map((t) => ({ id: t.id, name: t.displayName ?? t.title })));
  }, [terminals]);
  useEffect(() => {
    publishFocused(focusedId);
  }, [focusedId]);


  // ⌘B toggles it, the convention every editor with a sidebar uses. Ignored
  // while typing in a field so it can't fire from the filter box or a rename.
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== 'b') return;
      const el = document.activeElement;
      if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) return;
      e.preventDefault();
      setSidebarOpen((wasOpen) => !wasOpen);
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, []);

  // ⌘J landed here asking for a specific panel. Waits for the terminal list so
  // the scroll target exists — jumping before the grid renders does nothing.
  useEffect(() => {
    if (!focusTerminalId || !terminals.some((t) => t.id === focusTerminalId)) return;
    focusTerminal(focusTerminalId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusTerminalId, terminals.length]);

  const renameTerminal = async (id: string, name: string) => {
    try {
      await invoke('rename_terminal', { id, name });
      setTerminals((prev) => prev.map((t) => (t.id === id ? { ...t, displayName: name.trim() || null } : t)));
    } catch (e) {
      toastError(String(e));
    }
  };

  const closeTerminal = async (id: string) => {
    try {
      await invoke('close_terminal', { id });
      setTerminals((prev) => prev.filter((t) => t.id !== id));
    } catch (e) {
      toastError(String(e));
    }
  };

  const reopenWithAccount = async (terminal: TerminalInfo, accountId: string) => {
    setSwitchingId(terminal.id);
    try {
      const info = await invoke<TerminalInfo>('reopen_terminal_with_account', { id: terminal.id, accountId, cols: 80, rows: 24 });
      // The backend closed the old one and opened the new; swap it in place so
      // the panel keeps its spot in the grid.
      setTerminals((prev) => prev.map((t) => (t.id === terminal.id ? info : t)));
    } catch (e) {
      toastError(String(e));
    } finally {
      setSwitchingId(null);
    }
  };

  // Claude Code reads the setting only at startup, so the backend may hand back
  // a relaunched terminal — swapped in place, like an account switch.
  const toggleAutoContinue = async (terminal: TerminalInfo) => {
    try {
      const info = await invoke<TerminalInfo>('set_terminal_auto_continue', { id: terminal.id, enabled: !terminal.autoContinue });
      setTerminals((prev) => prev.map((t) => (t.id === terminal.id ? info : t)));
    } catch (e) {
      toastError(String(e));
    }
  };

  const exhaustedAccountIds = new Set(accounts.filter((a) => a.status === 'exhausted').map((a) => a.id));
  const needsLoginAccountIds = new Set(needsLogin.map((a) => a.accountId));

  /** Opens the provider's own login in a terminal, against this account's
   * config dir. Same command the banner at the top of the app runs. */
  const reloginAccount = async (accountId: string) => {
    setRelogginId(accountId);
    try {
      const info = await invoke<TerminalInfo>('open_login_terminal', { accountId, cols: 80, rows: 24 });
      setTerminals((prev) => [...prev, info]);
    } catch (e) {
      toastError(String(e));
    } finally {
      setRelogginId(null);
    }
  };

  // Hidden terminals no longer need their own list: the sidebar shows every
  // terminal and marks which ones have a panel on screen.
  const panels = terminals.filter((t) => !collapsed[t.id]);
  // The voice bubble numbers the panels the way they are laid out here.
  const gridIds = panels.map((t) => t.id).join(' ');
  useEffect(() => {
    invoke('voice_publish_grid', { ids: gridIds ? gridIds.split(' ') : [] }).catch(() => {});
  }, [gridIds]);
  const effectiveGridColumns = gridColumns === 'auto' ? autoGridColumns(panels.length) : gridColumns;

  // What the pickers offer. The sidebar still gets every project: a terminal
  // open in a hidden one must keep its group.
  const pickerProjects = projects.filter((p) => !p.hidden);

  const pickedAccount = accounts.find((a) => a.id === pickedAccountId);
  const pickedAuth = pickedAccountId ? auth[pickedAccountId] : undefined;

  return (
    <div className={styles.screen}>
      <AppTopBar
        leading={
          terminals.length > 0 ? (
            <IconTooltip label={sidebarOpen ? 'Hide the fleet sidebar  ⌘B' : 'Show the fleet sidebar  ⌘B'}>
              <Button
                variant="outline"
                className={styles.sidebarToggle}
                aria-pressed={sidebarOpen}
                onClick={() => setSidebarOpen((wasOpen) => !wasOpen)}
              >
                {/* The icon is the state, not the action: a filled left column
                    means the sidebar is there. An icon showing what would
                    happen instead flips meaning every click, which is the
                    thing that makes these toggles unreadable. */}
                <span className={sidebarOpen ? styles.sidebarGlyphOn : styles.sidebarGlyphOff} />
              </Button>
            </IconTooltip>
          ) : undefined
        }
        primaryAction={
          <div style={{ display: 'flex', gap: 8 }}>
            {terminals.length > 0 && (
              <Button
                size="sm"
                variant={sidePanel === 'changes' ? 'secondary' : 'outline'}
                aria-pressed={sidePanel === 'changes'}
                onClick={() => toggleSidePanel('changes')}
                title="Review the focused terminal's changes: its files, and each file's diff"
              >
                ⇄ Changes
              </Button>
            )}
            <Button
              size="sm"
              variant={sidePanel === 'tasks' ? 'secondary' : 'outline'}
              aria-pressed={sidePanel === 'tasks'}
              onClick={() => toggleSidePanel('tasks')}
              title="Your boards: what's assigned to you, by status, and which tasks already have a terminal"
            >
              ☑ Tasks
            </Button>
            {voice.enabled && (
              <Button
                size="sm"
                variant={voice.phase === 'recording' ? 'secondary' : 'outline'}
                aria-pressed={voice.phase === 'recording'}
                onClick={toggleDictation}
                title="Dictar a la terminal enfocada, o a las marcadas con 🎙 (⌥Space)"
              >
                {voice.phase === 'recording' ? '● Terminar' : '🎙 Dictar'}
              </Button>
            )}
            <Button size="sm" variant="outline" onClick={openFanPicker} disabled={opening}>
              ⑃ Fan out
            </Button>
            <Button size="sm" variant="outline" onClick={openMultiPicker} disabled={opening}>
              + Multi terminal
            </Button>
            <Button size="sm" onClick={openPicker} disabled={opening}>
              {opening ? '…' : '+ New terminal'}
            </Button>
          </div>
        }
      />

      {pickerOpen && pickerKind === 'agent' && (
        <div className={styles.picker}>
          <SegmentedControl
            size="sm"
            value={pickerKind}
            onChange={setPickerKind}
            aria-label="Abrir como"
            options={[
              { value: 'account', label: 'Cuenta' },
              { value: 'agent', label: 'Agente' },
            ]}
          />
          <AgentOpenPanel
            projects={projects}
            onManage={() => navigate('agents')}
            onOpened={(info) => {
              setTerminals((prev) => [...prev, info]);
              setPickerOpen(false);
            }}
          />
        </div>
      )}

      {pickerOpen && pickerKind === 'account' && pickedAccountId === null && (
        <div className={styles.picker}>
          <SegmentedControl
            size="sm"
            value={pickerKind}
            onChange={setPickerKind}
            aria-label="Abrir como"
            options={[
              { value: 'account', label: 'Cuenta' },
              { value: 'agent', label: 'Agente' },
            ]}
          />
          <span className={styles.pickerLabel}>
            WHICH ACCOUNT{authLoading && <span className={styles.pickerChecking}> · checking logins…</span>}
          </span>
          <div className={styles.pickerGroup}>
            {accounts.map((a) => {
              const meta = providerMeta(a.provider);
              const status = auth[a.id];
              const unsupported = status && !status.supported;
              return (
                <button
                  key={a.id}
                  className={styles.accountRow}
                  disabled={unsupported}
                  title={unsupported ? `Hangar can't run a ${meta.name} CLI as a specific account yet` : undefined}
                  onClick={() => setPickedAccountId(a.id)}
                >
                  <span className={styles.provBadge} style={{ background: meta.tintVar, color: meta.colorVar }}>
                    {meta.letter}
                  </span>
                  <span className={styles.accountMain}>
                    <span className={styles.accountTop}>
                      <span className={styles.pickerName}>{a.name}</span>
                      <span className={styles.pickerPath}>{meta.name}</span>
                      <span className={styles.spacer} />
                      {/* Until the check lands there's nothing honest to claim,
                          so the row says nothing rather than guessing "ready". */}
                      {!status && <span className={styles.statusChecking}>…</span>}
                      {status && status.supported && status.loggedIn && <span className={styles.statusReady}>✓ ready</span>}
                      {status && status.supported && !status.loggedIn && <span className={styles.statusNeedsLogin}>✗ will log in</span>}
                      {unsupported && <span className={styles.statusChecking}>not supported yet</span>}
                    </span>
                    {/* The literal line that gets typed into the shell. Built
                        by the same backend function that runs it, so this is a
                        promise the app can actually keep. */}
                    {status?.command && <code className={styles.accountCommand}>{status.command}</code>}
                  </span>
                </button>
              );
            })}
            {accounts.length === 0 && <span className={styles.pickerEmpty}>no provider accounts yet — add one below to run its CLI</span>}
            <button className={styles.accountRow} onClick={() => setPickedAccountId(PLAIN_SHELL)}>
              <span className={styles.provBadge} style={{ background: 'var(--panel2)', color: 'var(--dim)' }}>
                $
              </span>
              <span className={styles.pickerName}>Plain shell</span>
              <span className={styles.pickerPath}>no account, nothing started</span>
            </button>
            <button className={styles.exploreRow} onClick={() => navigate('add-account')}>
              <span>＋ Add a provider account…</span>
            </button>
          </div>
        </div>
      )}

      {pickerOpen && pickerKind === 'account' && pickedAccountId !== null && (
        <div className={styles.picker}>
          <div className={styles.envRow}>
            <button className={styles.backLink} onClick={() => setPickedAccountId(null)}>
              ‹ accounts
            </button>
            <span className={styles.pickerLabel}>
              {pickedAccount ? `${pickedAccount.name} — WHERE SHOULD IT RUN?` : 'WHERE SHOULD IT RUN?'}
            </span>
            {pickedAuth?.command && <code className={styles.accountCommand}>{pickedAuth.command}</code>}
            <span className={styles.spacer} />
            {pickedAuth && !pickedAuth.loggedIn && (
              <span className={styles.envWarn}>this account isn't logged in — the terminal will run its login instead</span>
            )}
            {pickedAccount?.billing === 'key' && (
              // Not a detail to leave implicit: the key is readable by `env`
              // and by anything the user runs in this shell.
              <span className={styles.envWarn}>⚠ this account's API key will be visible in the shell's environment</span>
            )}
          </div>
          {worktreeFor ? (
            <NewWorktreeForm
              project={worktreeFor}
              busy={opening}
              onCancel={() => setWorktreeFor(null)}
              onCreate={(name, setupCommand, baseBranch) => openWorktreeTerminal(worktreeFor, name, setupCommand, baseBranch)}
            />
          ) : (
            <div className={styles.pickerGroup}>
              <span className={styles.pickerGroupTitle}>RECENT PROJECTS</span>
              {pickerProjects.length === 0 && <span className={styles.pickerEmpty}>no recent projects — explore a folder below</span>}
              {pickerProjects.map((p) => (
                <div key={p.id} className={styles.projectRowWrap}>
                  <button className={styles.pickerRow} onClick={() => openForTarget({ kind: 'project', id: p.id })}>
                    <span className={styles.pickerName}>{p.name}</span>
                    <span className={styles.pickerPath}>{p.path}</span>
                  </button>
                  {/* A worktree needs an account to run under, so it isn't
                      offered for the plain shell. */}
                  {pickedAccountId !== PLAIN_SHELL && (
                    <button
                      className={styles.worktreeLink}
                      title="Open this terminal in its own git worktree — a separate branch and working directory, so it can't collide with your main checkout"
                      onClick={() => setWorktreeFor(p)}
                    >
                      ⑃ new worktree…
                    </button>
                  )}
                  <button
                    className={styles.removeProjectLink}
                    aria-label={`Remove ${p.name} from this list`}
                    title="Remove from this list — sessions and worktrees are kept"
                    onClick={() => hideProject(p.id)}
                  >
                    ✕
                  </button>
                </div>
              ))}
              <button className={styles.exploreRow} onClick={exploreAndOpen}>
                <span>📁 Explore another folder…</span>
              </button>
            </div>
          )}
        </div>
      )}

      {fanOpen && <FanOutPicker projects={pickerProjects} accounts={accounts} auth={auth} busy={opening} onClose={() => setFanOpen(false)} onLaunch={runFanOut} />}

      {multiOpen && (
        <MultiTerminalPicker
          projects={pickerProjects}
          accounts={accounts}
          auth={auth}
          authLoading={authLoading}
          onExplore={exploreForProject}
          onClose={() => setMultiOpen(false)}
          onOpenAll={async (rows) => {
            for (const row of rows) {
              // Serial, not parallel: several accounts sharing a config dir
              // must not race, and even distinct ones spawning at once would
              // stampede the machine. A failure in one is surfaced but doesn't
              // abort the rest.
              try {
                await openTerminal({ kind: 'project', id: row.projectId }, row.accountId === PLAIN_SHELL ? undefined : row.accountId, initFor(row.accountId));
              } catch (e) {
                toastError(String(e));
              }
            }
            setMultiOpen(false);
          }}
        />
      )}

      <div className={styles.body}>
        {terminals.length > 0 && sidebarOpen && (
          <FleetSidebar
            terminals={terminals}
            projects={projects}
            activity={activity}
            collapsed={collapsed}
            focusedId={focusedId}
            onFocus={focusTerminal}
            onToggleVisible={(id) => setMinimized(id, !collapsed[id])}
            onRename={renameTerminal}
            onClose={closeTerminal}
          />
        )}

        <div className={styles.gridArea}>
          {shouldWarnAboutPanels(panels.length, warnThreshold) && (
            <div className={styles.warnBanner}>
              <span className={styles.warnDot} />
              <span>{panels.length} panels on screen — hide some from the sidebar; they keep running either way</span>
              <span className={styles.spacer} />
              <div className={styles.colControl}>
                columns
                <SegmentedControl
                  size="sm"
                  aria-label="Grid columns"
                  value={String(gridColumns)}
                  onChange={(v) => setGridColumns(v === 'auto' ? 'auto' : Number(v))}
                  options={[
                    { value: 'auto', label: 'auto' },
                    ...[1, 2, 3, 4].map((n) => ({ value: String(n), label: String(n) })),
                  ]}
                />
              </div>
            </div>
          )}

          {panels.length === 0 ? (
            <div className={styles.empty}>
              <span>no terminals open</span>
              <span>use “+ New terminal” above to open a Claude Code shell in a project under one of your accounts</span>
            </div>
          ) : (
            <div className={styles.grid} style={{ gridTemplateColumns: `repeat(${effectiveGridColumns}, minmax(0, 1fr))` }}>
              {panels.map((t) => (
                <div
                  key={t.id}
                  id={`terminal-card-${t.id}`}
                  className={`${focusedId === t.id ? styles.cardFocused : styles.card}${voice.enabled && voice.marked.has(t.id) ? ` ${styles.cardVoiceTarget}` : ''}`}
                >
                  <div className={styles.cardHeader}>
                    {voice.numbers.has(t.id) && <span className={styles.voiceNumber}>{voice.numbers.get(t.id)}</span>}
                    <span className={styles.kindBadge} style={{ background: t.kind === 'session' ? 'var(--tealD)' : 'var(--accD)', color: t.kind === 'session' ? 'var(--teal)' : 'var(--acc)' }}>
                      {t.kind === 'session' ? '⑃' : '▣'}
                    </span>
                    <StateDot activity={activity[t.id]} />
                    <span className={styles.cardTitle}>{t.displayName ?? t.title}</span>
                    {/* What the agent says it's doing beats what the project is
                        called — it's the only label that changes as work moves. */}
                    {activity[t.id]?.title && <span className={styles.agentTitle}>{activity[t.id].title}</span>}
                    {/* An account-scoped panel's chip is the account switcher:
                        the project's rotation pool, one click, conversation
                        carried over. A plain shell has no account to switch. */}
                    {/* An agent's chip: its name and color, and its account —
                        fixed, so no switcher. */}
                    {t.agent && (
                      <span
                        className={styles.agentChip}
                        style={{ borderColor: t.agent.color }}
                        title={`Agente ${t.agent.name} · cuenta ${t.accountName ?? '—'}${t.agent.readOnly ? ' · solo lectura (modo plan)' : ''}`}
                      >
                        <span className={styles.agentChipDot} style={{ background: t.agent.color }} />
                        {t.agent.name}
                        {t.agent.card && <span className={styles.agentChipMode}>{t.agent.card.key}</span>}
                        {t.agent.desk && <span className={styles.agentChipMode}>mesa</span>}
                        <span className={styles.agentChipAccount}>· {t.accountName}</span>
                        {t.agent.readOnly && <span className={styles.agentChipMode}>plan</span>}
                      </span>
                    )}
                    {asking[t.id] && (
                      <button
                        className={styles.askingChip}
                        title={`Te pregunta: ${asking[t.id].questions.map((q) => q.question).join(' · ')} — contéstale en Avisos`}
                        onClick={(e) => {
                          e.stopPropagation();
                          setNotificationsOpen(true);
                        }}
                      >
                        ? te pregunta
                      </button>
                    )}
                    {!asking[t.id] && fixing[t.id] && (
                      <span className={styles.askingChip} style={{ cursor: 'default' }} title="Atiende su MR o integra la parte de abajo. La tarea sigue donde estaba.">
                        {fixing[t.id]}
                      </span>
                    )}
                    {!t.agent && t.accountName && t.accountId && (
                      <AccountSwitcher
                        terminal={t}
                        auth={auth}
                        onEnsureAuth={ensureAuthLoaded}
                        switching={switchingId === t.id}
                        onSwitch={(accountId) => reopenWithAccount(t, accountId)}
                        onManagePool={() => navigate('rotation-settings')}
                      />
                    )}
                    {/* A terminal on a custom endpoint says where its code is
                        going, on the card, for as long as it runs there. */}
                    {(() => {
                      const baseUrl = accounts.find((a) => a.id === t.accountId)?.baseUrl;
                      if (!baseUrl) return null;
                      const insecure = isInsecureRemoteEndpoint(baseUrl);
                      return (
                        <span
                          className={styles.endpointBadge}
                          title={`This terminal sends its prompts and code to ${baseUrl}, not to Anthropic${insecure ? ' — over an unencrypted connection' : ''}`}
                        >
                          {insecure ? '⚠ http · ' : '⇄ '}
                          {endpointHost(baseUrl)}
                        </span>
                      );
                    })()}
                    {/* Only a claude session has a usage limit to wait out. */}
                    {t.accountId && t.sessionUuid && (
                      <AutoContinueToggle terminal={t} status={autoContinue[t.id]} onToggle={() => toggleAutoContinue(t)} />
                    )}
                    {t.accountName && !t.accountId && (
                      <span className={styles.accountBadge} title={`Running with ${t.accountName}'s credentials`}>
                        {t.accountName}
                      </span>
                    )}
                    <span className={styles.cardPath} title={t.cwd}>
                      {t.cwd}
                    </span>
                    {/* Quién más está en esta terminal. Sin esta marca, alguien
                        delante del Mac escribe en una que el teléfono está
                        usando y ninguno de los dos entiende qué pasó. */}
                    {phone.terminalId === t.id && (
                      <span className={styles.phoneBadge} title={`${phone.device ?? 'Un teléfono'} está mirando esta terminal`}>
                        {phone.device ?? 'teléfono'}
                      </span>
                    )}
                    {(remoteViewers[t.id] ?? []).map((name) => (
                      <span key={name} className={styles.phoneBadge} title={`${name} está viendo y puede escribir en esta terminal`}>
                        {name}
                      </span>
                    ))}
                    <span className={styles.spacer} />
                    {voice.enabled && (
                      <Button
                        variant={voice.marked.has(t.id) ? 'secondary' : 'ghost'}
                        size="icon-sm"
                        aria-pressed={voice.marked.has(t.id)}
                        title={
                          voice.marked.has(t.id)
                            ? 'Destino del dictado — clic para quitarla'
                            : 'Marcar como destino del dictado: lo que dictes irá a todas las marcadas'
                        }
                        onClick={() => toggleMarked(t.id)}
                      >
                        🎙
                      </Button>
                    )}
                    <Button
                      variant="outline"
                      size="icon-sm"
                      title="Collapse to rail — the shell keeps running"
                      onClick={() => setMinimized(t.id, true)}
                    >
                      ▁
                    </Button>
                    <Button variant="ghost" size="icon" title="Close terminal — kills the shell" style={{ color: 'var(--dim)' }} onClick={() => closeTerminal(t.id)}>
                      ×
                    </Button>
                  </div>
                  {t.agent && t.accountId && exhaustedAccountIds.has(t.accountId) && (
                    <div className={styles.quotaBanner}>
                      <span className={styles.quotaDot} />
                      <span className={styles.quotaText}>
                        {t.accountName ?? 'Su cuenta'} está sin cuota. {t.agent.name} tiene la cuenta fija: espera al reinicio y no salta a otra.
                      </span>
                    </div>
                  )}
                  {!t.agent && t.accountId && exhaustedAccountIds.has(t.accountId) && (
                    <OutOfQuotaBanner terminal={t} busy={switchingId === t.id} onReopen={(accountId) => reopenWithAccount(t, accountId)} />
                  )}
                  {/* Out of quota and signed out look identical from here — the
                      agent won't run — so the panel has to say which, since the
                      fix is different: wait, or sign in again. */}
                  {t.accountId && needsLoginAccountIds.has(t.accountId) && (
                    <NeedsLoginBanner terminal={t} busy={relogginId === t.accountId} onRelogin={() => reloginAccount(t.accountId!)} />
                  )}
                  {/* Keyed by id so React never recycles one pane's xterm
                      instance for a different terminal. */}
                  <TerminalPane terminalId={t.id} className={styles.term} onFocus={() => setFocusedId(t.id)} />
                </div>
              ))}
            </div>
          )}
        </div>
        {/* One shared review panel that follows the focused terminal — not a
            list inside every card, which was tried and was too cramped. */}
        {sidePanel === 'changes' && terminals.length > 0 && (
          <ReviewSidebar terminal={terminals.find((t) => t.id === focusedId) ?? panels[0] ?? terminals[0] ?? null} />
        )}
        {sidePanel === 'tasks' && (
          <TasksSidebar
            terminals={terminals}
            projects={projects}
            accounts={accounts}
            focused={terminals.find((t) => t.id === focusedId) ?? null}
            onFocusTerminal={focusTerminal}
            onOpened={(opened) => {
              setTerminals((prev) => [...prev, ...opened.filter((o) => !prev.some((t) => t.id === o.id))]);
              if (opened[0]) requestAnimationFrame(() => focusTerminal(opened[0].id));
            }}
          />
        )}
      </div>
    </div>
  );
}

/** The panel's auto-continue switch, and what it's waiting for when armed.
 *
 * On means Claude Code waits out the usage limit and carries on by itself;
 * Hangar steps in only where Claude Code says it won't (a reset more than a day
 * out, or a relaunch mid-wait) — that's when a time shows here. */
function AutoContinueToggle({ terminal, status, onToggle }: { terminal: TerminalInfo; status?: AutoContinueStatus; onToggle: () => void }) {
  const on = terminal.autoContinue;
  const label = !on
    ? '⏰'
    : status?.pendingRelaunch
      ? '⏰ …'
      : status?.resumeAt
        ? `⏰ ${formatResumeAt(status.resumeAt)}`
        : '⏰ on';
  const title = !on
    ? 'Auto-continue is off: if the usage limit stops this task, it waits for you. Click to continue it on its own once the limit resets.'
    : status?.pendingRelaunch
      ? 'Applies when the current turn ends — Claude Code reads this setting only when it starts, so the CLI is relaunched on the same conversation.'
      : status?.resumeAt
        ? `Continues ${formatResumeAt(status.resumeAt)}${status.estimated ? ' (no reset time was reported — this is a retry)' : ''}. Typing in the terminal cancels it. Click to turn auto-continue off.`
        : 'Auto-continue is on: if the usage limit stops this task, it continues on its own 2–3 minutes after the reset. Click to turn it off.';
  return (
    <Button variant={on ? 'secondary' : 'ghost'} size="sm" title={title} onClick={onToggle} style={on ? undefined : { color: 'var(--dim)' }}>
      {label}
    </Button>
  );
}

/** Shown on a panel whose account has run out of quota. Asks the backend which
 * allowed account to offer, and reopens the terminal there on click. For a
 * claude→claude switch the conversation is carried over (Hangar copies the
 * transcript into the new account and resumes it), so it keeps going rather
 * than starting fresh.
 *
 * When no account of the same provider is left, the offer is the project's
 * fallback endpoint instead — and then the banner names the host before the
 * click, because that switch changes who receives the project's code. */
function OutOfQuotaBanner({ terminal, busy, onReopen }: { terminal: TerminalInfo; busy: boolean; onReopen: (accountId: string) => void }) {
  const [suggestion, setSuggestion] = useState<SuggestedAccount | null>(null);
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    invoke<SuggestedAccount | null>('suggest_terminal_account', {
      kind: terminal.kind,
      sourceId: terminal.sourceId,
      exhaustedAccountId: terminal.accountId,
    })
      .then(setSuggestion)
      .catch(() => setSuggestion(null))
      .finally(() => setLoaded(true));
  }, [terminal.kind, terminal.sourceId, terminal.accountId]);

  // Only a terminal Hangar started with a session id can carry its conversation.
  const canKeepConversation = terminal.sessionUuid != null;

  return (
    <div className={styles.quotaBanner}>
      <span className={styles.quotaDot} />
      <span className={styles.quotaText}>
        {terminal.accountName ?? 'This account'} is out of quota.
        {suggestion?.fallbackHost
          ? ` No other account is left — the fallback sends this project's code to ${suggestion.fallbackHost}.`
          : ''}
        {suggestion
          ? canKeepConversation
            ? ' Reopening keeps the conversation.'
            : ' Reopening starts a fresh conversation.'
          : loaded
            ? ' No other allowed account to switch to.'
            : ''}
      </span>
      <span className={styles.spacer} />
      {suggestion && (
        <Button size="sm" disabled={busy} onClick={() => onReopen(suggestion.accountId)}>
          {busy ? '…' : suggestion.fallbackHost ? `Reopen in fallback ${suggestion.accountName}` : `Reopen in ${suggestion.accountName}`}
        </Button>
      )}
    </div>
  );
}

/** Shown on a panel whose account the provider has signed out.
 *
 * Deliberately not the out-of-quota banner with different words: they look the
 * same from the outside — the agent won't run — but the remedies are opposites.
 * Out of quota, another account helps and waiting works; signed out, no other
 * account is involved and waiting never fixes it. Offering "reopen elsewhere"
 * here would send someone to spend a second account for no reason. */
function NeedsLoginBanner({ terminal, busy, onRelogin }: { terminal: TerminalInfo; busy: boolean; onRelogin: () => void }) {
  return (
    <div className={styles.quotaBanner}>
      <span className={styles.quotaDot} />
      <span className={styles.quotaText}>
        {terminal.accountName ?? 'This account'} is signed out — the provider ended its session. Signing in again brings it back; nothing else will.
      </span>
      <span className={styles.spacer} />
      <Button size="sm" disabled={busy} onClick={onRelogin}>
        {busy ? '…' : 'Sign in again'}
      </Button>
    </div>
  );
}

/** The index of everything running, grouped by project.
 *
 * Replaces a rail that only listed *minimized* terminals — which meant the
 * moment you had more panels than fit, the app's answer was a banner telling you
 * to hide some. A sidebar makes many terminals navigable instead of a problem,
 * which is the shape every comparable tool converged on.
 *
 * **Sorted by who needs you**, not by when it was opened: `waiting` first, then
 * working, then the rest. That ordering is the entire reason B1 (agent state)
 * had to come first — without a state there's nothing to sort by, and a list of
 * twelve identical rows is no better than twelve panels.
 */
function FleetSidebar({
  terminals,
  projects,
  activity,
  collapsed,
  focusedId,
  onFocus,
  onToggleVisible,
  onRename,
  onClose,
}: {
  terminals: TerminalInfo[];
  projects: Project[];
  activity: Record<string, TerminalActivity>;
  collapsed: Record<string, boolean>;
  focusedId: string | null;
  onFocus: (id: string) => void;
  onToggleVisible: (id: string) => void;
  onRename: (id: string, name: string) => void;
  onClose: (id: string) => void;
}) {
  const [filter, setFilter] = useState('');
  const [renaming, setRenaming] = useState<string | null>(null);
  const [draft, setDraft] = useState('');

  const q = filter.trim().toLowerCase();
  const label = (t: TerminalInfo) => t.displayName ?? t.title;
  const matches = (t: TerminalInfo) =>
    !q || label(t).toLowerCase().includes(q) || t.cwd.toLowerCase().includes(q) || (t.accountName ?? '').toLowerCase().includes(q) || (activity[t.id]?.title ?? '').toLowerCase().includes(q);

  // Attention first. A terminal that stopped and is waiting is the only kind
  // that costs you something by going unnoticed.
  const rank = (t: TerminalInfo) => {
    switch (activity[t.id]?.state) {
      case 'waiting':
        return 0;
      case 'working':
        return 1;
      case 'exited':
        return 3;
      default:
        return 2;
    }
  };

  const visible = terminals.filter(matches);
  const groups = projects
    .map((p) => ({ project: p, rows: visible.filter((t) => t.cwd === p.path || t.cwd.startsWith(`${p.path}/`)).sort((a, b) => rank(a) - rank(b)) }))
    .filter((g) => g.rows.length > 0);
  // A terminal whose cwd doesn't sit under any known project — an explored
  // folder — still has to appear somewhere.
  const grouped = new Set(groups.flatMap((g) => g.rows.map((r) => r.id)));
  const loose = visible.filter((t) => !grouped.has(t.id)).sort((a, b) => rank(a) - rank(b));

  const waiting = terminals.filter((t) => activity[t.id]?.state === 'waiting').length;

  const renderRow = (t: TerminalInfo) => {
    const state = activity[t.id]?.state ?? 'idle';
    const hidden = Boolean(collapsed[t.id]);
    return (
      <div key={t.id} className={focusedId === t.id ? styles.sideRowActive : styles.sideRow}>
        <button className={styles.sideRowMain} onClick={() => onFocus(t.id)} title={`${t.cwd}\n${TERMINAL_STATE_META[state].label}`}>
          <StateDot activity={activity[t.id]} />
          {renaming === t.id ? (
            <input
              autoFocus
              className={styles.renameInput}
              value={draft}
              onClick={(e) => e.stopPropagation()}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={() => {
                onRename(t.id, draft);
                setRenaming(null);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  onRename(t.id, draft);
                  setRenaming(null);
                }
                if (e.key === 'Escape') setRenaming(null);
              }}
            />
          ) : (
            <span
              /* Unread is bold, not badged: a badge shouts a number you then
                 have to interpret; weight tells you where to look. */
              className={state === 'waiting' ? styles.sideNameAttention : styles.sideName}
              onDoubleClick={(e) => {
                e.stopPropagation();
                setDraft(t.displayName ?? '');
                setRenaming(t.id);
              }}
            >
              {label(t)}
            </span>
          )}
          {activity[t.id]?.title && <span className={styles.sideAgentTitle}>{activity[t.id].title}</span>}
        </button>
        <button className={styles.sideIconBtn} title={hidden ? 'Show this panel' : 'Hide the panel — the shell keeps running'} onClick={() => onToggleVisible(t.id)}>
          {hidden ? '○' : '●'}
        </button>
        <button className={styles.sideIconBtn} title="Close terminal — kills the shell" onClick={() => onClose(t.id)}>
          ×
        </button>
      </div>
    );
  };

  return (
    <div className={styles.sidebar}>
      <div className={styles.sideHeader}>
        <span className={styles.railLabel}>FLEET</span>
        {waiting > 0 && <span className={styles.sideWaiting}>{waiting} waiting</span>}
      </div>
      <input className={styles.sideFilter} placeholder="filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />
      {groups.map((g) => (
        <div key={g.project.id} className={styles.sideGroup}>
          <span className={styles.sideGroupTitle}>{g.project.name}</span>
          {g.rows.map(renderRow)}
        </div>
      ))}
      {loose.length > 0 && (
        <div className={styles.sideGroup}>
          <span className={styles.sideGroupTitle}>OTHER FOLDERS</span>
          {loose.map(renderRow)}
        </div>
      )}
      {visible.length === 0 && <span className={styles.pickerEmpty}>nothing matches “{filter}”</span>}
    </div>
  );
}

/** The one thing you need at a glance with six panels open: which agent is
 * working, and which has stopped and is waiting for you. */
function StateDot({ activity }: { activity?: TerminalActivity }) {
  const state = activity?.state ?? 'idle';
  const meta = TERMINAL_STATE_META[state];
  return (
    <span
      className={state === 'working' ? styles.stateDotPulse : styles.stateDot}
      style={{ background: meta.color }}
      title={activity?.title ? `${meta.label} — ${activity.title}` : meta.label}
    />
  );
}

/** Names the branch for a terminal that gets its own worktree. Two fields, both
 * consequential: the name becomes a real git branch (`hangar/<slug>`), and the
 * setup command is what makes the worktree usable — a fresh checkout has no
 * `node_modules`. */
function NewWorktreeForm({
  project,
  busy,
  onCancel,
  onCreate,
}: {
  project: Project;
  busy: boolean;
  onCancel: () => void;
  onCreate: (name: string, setupCommand: string, baseBranch: string) => void;
}) {
  const [name, setName] = useState('');
  const [setupCommand, setSetupCommand] = useState('');
  const [baseBranch, setBaseBranch] = useBaseBranch(project.path);
  const slug = name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');

  return (
    <div className={styles.pickerGroup}>
      <span className={styles.pickerGroupTitle}>NEW WORKTREE IN {project.name.toUpperCase()}</span>
      <div className={styles.worktreeForm}>
        <input
          autoFocus
          className={styles.worktreeInput}
          placeholder="what are you working on — e.g. fix billing rounding"
          value={name}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && slug && !busy && baseBranch.selected && onCreate(name, setupCommand, baseBranch.selected)}
        />
        <input
          className={styles.worktreeInput}
          placeholder="setup command, optional — e.g. npm install"
          value={setupCommand}
          onChange={(e) => setSetupCommand(e.target.value)}
        />
        <BaseBranchPicker projectPath={project.path} state={baseBranch} onChange={setBaseBranch} />
        <span className={styles.worktreeHint}>
          {slug ? (
            <>
              branch <code>hangar/{slug}</code> off <code>{baseBranch.selected || '…'}</code> · own directory in{' '}
              <code>.hangar/worktrees/{slug}</code> · your main checkout is untouched
            </>
          ) : (
            'a real git worktree: its own branch and directory, with your .env files copied in'
          )}
        </span>
        <div className={styles.worktreeActions}>
          <Button size="sm" variant="outline" onClick={onCancel}>
            cancel
          </Button>
          <Button size="sm" disabled={!slug || busy || !baseBranch.selected} onClick={() => onCreate(name, setupCommand, baseBranch.selected)}>
            {busy ? 'creating…' : 'Create & open'}
          </Button>
        </div>
      </div>
    </div>
  );
}

interface FanRow {
  id: string;
  name: string;
  accountId: string;
}

const newFanRow = (n: number): FanRow => ({ id: crypto.randomUUID(), name: `attempt-${n}`, accountId: '' });

/** The branch a row will actually create. Mirrors `slugify` on the Rust side —
 * shown rather than left implicit, because "attempt-1" doesn't look like
 * something that creates a branch, and that's the whole confusion. */
const branchFor = (name: string) => name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');

/** The fan-out: one prompt, N worktrees, **N accounts**.
 *
 * The account column is the whole point. Fanning a prompt to five agents on one
 * account spends that account's quota five times as fast — the reason people get
 * caught out by this gesture elsewhere. One account per branch means one quota
 * per branch, which is only possible because each account here has its own
 * config dir.
 */
function FanOutPicker({
  projects,
  accounts,
  auth,
  busy,
  onClose,
  onLaunch,
}: {
  projects: Project[];
  accounts: Account[];
  auth: Record<string, AccountAuth>;
  busy: boolean;
  onClose: () => void;
  onLaunch: (projectId: string, branches: FanOutBranch[], prompt: string, baseBranch: string) => void;
}) {
  const [projectId, setProjectId] = useState('');
  const [prompt, setPrompt] = useState('');
  const [rows, setRows] = useState<FanRow[]>([newFanRow(1), newFanRow(2)]);
  const [projection, setProjection] = useState<FanOutProjection[]>([]);
  // Every branch of a fan-out is a worktree, so the same two questions apply
  // before anything can launch: is this a repo, and off which branch?
  const [baseBranch, setBaseBranch] = useBaseBranch(projects.find((p) => p.id === projectId)?.path);

  const update = (id: string, patch: Partial<FanRow>) => setRows((prev) => prev.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  const ready = rows.filter((r) => r.name.trim() && r.accountId);
  const reusedAccount = new Set(ready.map((r) => r.accountId)).size < ready.length;
  // Two rows with the same name mean the same branch, and `git worktree add -b`
  // refuses the second. Caught here rather than after launch, when four of five
  // worktrees already exist.
  const duplicates = new Set(
    rows
      .map((r) => branchFor(r.name))
      .filter((b, i, all) => b && all.indexOf(b) !== i),
  );

  // Pre-flight. A fan-out is the most expensive thing this app can do, and
  // until now it launched blind — you found out what it cost when an account
  // stopped mid-task. The forecast is per account, so the answer is per branch.
  const chosenAccounts = ready.map((r) => r.accountId).join(',');
  useEffect(() => {
    if (!chosenAccounts) {
      setProjection([]);
      return;
    }
    invoke<FanOutProjection[]>('project_fan_out', { accountIds: chosenAccounts.split(',') })
      .then(setProjection)
      .catch(() => setProjection([]));
  }, [chosenAccounts]);

  const tightest = projection.filter((p) => p.hoursLeft != null).sort((a, b) => (a.hoursLeft ?? 0) - (b.hoursLeft ?? 0))[0];
  const benched = projection.filter((p) => p.exhausted);

  return (
    <div className={styles.picker}>
      <span className={styles.pickerLabel}>FAN ONE PROMPT ACROSS SEVERAL ACCOUNTS</span>
      <div className={styles.fanTop}>
        <select className={styles.multiSelect} value={projectId} onChange={(e) => setProjectId(e.target.value)}>
          <option value="">project…</option>
          {projects.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
        <BaseBranchPicker projectPath={projects.find((p) => p.id === projectId)?.path} state={baseBranch} onChange={setBaseBranch} />
        <textarea
          className={styles.fanPrompt}
          rows={2}
          placeholder="the prompt every branch gets — e.g. fix the billing rounding and add tests"
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
        />
      </div>
      <div className={styles.multiRows}>
        {rows.map((row) => {
          const status = row.accountId ? auth[row.accountId] : undefined;
          return (
            <div key={row.id} className={styles.multiRow}>
              <span className={styles.fanBranchIcon}>⑃</span>
              <input
                className={duplicates.has(branchFor(row.name)) ? styles.fanBranchInputBad : styles.fanBranchInput}
                placeholder="name for this attempt"
                value={row.name}
                onChange={(e) => update(row.id, { name: e.target.value })}
              />
              {/* What the name turns into, and where it comes from. Two
                  attempts can't share a branch — git refuses the same branch in
                  two worktrees — so this is a new branch every time, and saying
                  so beats letting the second one fail after the click. */}
              {branchFor(row.name) && (
                <span className={styles.fanBranchPreview}>
                  creates <code>hangar/{branchFor(row.name)}</code>
                  {baseBranch.selected && <> off <code>{baseBranch.selected}</code></>}
                </span>
              )}
              <span className={styles.multiArrow}>→</span>
              <select className={styles.multiSelect} value={row.accountId} onChange={(e) => update(row.id, { accountId: e.target.value })}>
                <option value="">account…</option>
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} · {providerMeta(a.provider).name}
                  </option>
                ))}
              </select>
              {status && !status.loggedIn && (
                <span className={styles.statusNeedsLogin} title="will run its login">
                  ✗
                </span>
              )}
              <button
                className={styles.multiRemove}
                title="remove branch"
                disabled={rows.length === 1}
                onClick={() => setRows((prev) => (prev.length > 1 ? prev.filter((r) => r.id !== row.id) : prev))}
              >
                ×
              </button>
            </div>
          );
        })}
      </div>
      {duplicates.size > 0 && (
        <span className={styles.envWarn}>
          ⚠ two attempts would create the same branch — each needs its own name, since a branch can only be checked out in one
          worktree
        </span>
      )}
      {reusedAccount && (
        <span className={styles.envWarn}>
          ⚠ two branches share an account — they'll spend the same quota in parallel, which is exactly what fanning out across accounts avoids
        </span>
      )}
      {benched.length > 0 && (
        <span className={styles.envWarn}>
          ⚠ {benched.map((p) => p.accountName).join(', ')} {benched.length === 1 ? 'is' : 'are'} out of quota — those branches won't start
        </span>
      )}
      {tightest && (
        <span className={styles.fanForecast}>
          ⏱ tightest account: <strong>{tightest.accountName}</strong> has ~{formatHoursLeft(tightest.hoursLeft)} left
          {tightest.limitingWindow === 'weekly' && ' on its weekly window — that one does not come back after lunch'}
        </span>
      )}
      <div className={styles.multiActions}>
        <button className={styles.addRowLink} onClick={() => setRows((prev) => [...prev, newFanRow(prev.length + 1)])}>
          + add branch
        </button>
        <span className={styles.spacer} />
        <span className={styles.fanNote}>each branch gets its own worktree; comparing and merging happens in the Git panel</span>
        <Button size="sm" variant="outline" onClick={onClose}>
          cancel
        </Button>
        <Button
          size="sm"
          disabled={!projectId || !prompt.trim() || ready.length === 0 || busy || !baseBranch.selected || duplicates.size > 0}
          onClick={() => onLaunch(projectId, ready.map(({ name, accountId }) => ({ name, accountId })), prompt, baseBranch.selected)}
        >
          {busy ? 'launching…' : `Fan out ${ready.length || ''}`}
        </Button>
      </div>
    </div>
  );
}

interface MultiRow {
  id: string;
  projectId: string;
  accountId: string;
}

const newMultiRow = (): MultiRow => ({ id: crypto.randomUUID(), projectId: '', accountId: '' });

/** "Multi terminal": a list of (project, account) rows opened all at once —
 * the terminal-first replacement for the old multi-session flow. Deliberately
 * spare next to it: no prompt, model, or mode, because a real interactive
 * Claude Code session in the shell owns all of that itself. */
function MultiTerminalPicker({
  projects,
  accounts,
  auth,
  authLoading,
  onExplore,
  onOpenAll,
  onClose,
}: {
  projects: Project[];
  accounts: Account[];
  auth: Record<string, AccountAuth>;
  authLoading: boolean;
  onExplore: () => Promise<Project | null>;
  onOpenAll: (rows: MultiRow[]) => Promise<void>;
  onClose: () => void;
}) {
  const [rows, setRows] = useState<MultiRow[]>([newMultiRow()]);
  const [busy, setBusy] = useState(false);

  const update = (id: string, patch: Partial<MultiRow>) => setRows((prev) => prev.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  const removeRow = (id: string) => setRows((prev) => (prev.length > 1 ? prev.filter((r) => r.id !== id) : prev));

  const explore = async (rowId: string) => {
    try {
      const project = await onExplore();
      if (project) update(rowId, { projectId: project.id });
    } catch {
      // surfaced by the parent's toast path
    }
  };

  const ready = rows.filter((r) => r.projectId && r.accountId);

  const openAll = async () => {
    if (ready.length === 0 || busy) return;
    setBusy(true);
    try {
      await onOpenAll(ready);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={styles.picker}>
      <span className={styles.pickerLabel}>
        OPEN SEVERAL AT ONCE{authLoading && <span className={styles.pickerChecking}> · checking logins…</span>}
      </span>
      <div className={styles.multiRows}>
        {rows.map((row) => {
          const status = row.accountId && row.accountId !== PLAIN_SHELL ? auth[row.accountId] : undefined;
          return (
            <div key={row.id} className={styles.multiRow}>
              <select className={styles.multiSelect} value={row.projectId} onChange={(e) => (e.target.value === '__explore__' ? explore(row.id) : update(row.id, { projectId: e.target.value }))}>
                <option value="">project…</option>
                {projects.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
                <option value="__explore__">📁 explore a folder…</option>
              </select>
              <span className={styles.multiArrow}>→</span>
              <select className={styles.multiSelect} value={row.accountId} onChange={(e) => update(row.id, { accountId: e.target.value })}>
                <option value="">account…</option>
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} · {providerMeta(a.provider).name}
                  </option>
                ))}
                <option value={PLAIN_SHELL}>Plain shell</option>
              </select>
              {status && !status.loggedIn && <span className={styles.statusNeedsLogin} title="will run its login">✗</span>}
              <button className={styles.multiRemove} title="remove row" disabled={rows.length === 1} onClick={() => removeRow(row.id)}>
                ×
              </button>
            </div>
          );
        })}
      </div>
      <div className={styles.multiActions}>
        <button className={styles.addRowLink} onClick={() => setRows((prev) => [...prev, newMultiRow()])}>
          + add row
        </button>
        <span className={styles.spacer} />
        <Button size="sm" variant="outline" onClick={onClose}>
          cancel
        </Button>
        <Button size="sm" disabled={ready.length === 0 || busy} onClick={openAll}>
          {busy ? 'opening…' : `Open ${ready.length || ''}`}
        </Button>
      </div>
    </div>
  );
}

import { useEffect, useMemo, useRef, useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { AppTopBar } from '../components/AppTopBar';
import { Button } from '../components/ui/button';
import { Spinner } from '../components/Spinner';
import { TerminalPane } from '../components/TerminalPane';
import { remoteTransport } from '../components/terminalTransport';
import { registerThisMachine, syncMachines, type MachineIdentity, type MachineRow } from '../bridge/machines';
import { closeRemoteMachine, remoteMachine, RemoteError, type RemoteMachine, type ScreenShareStatus } from '../bridge/remote';
import { invoke } from '../lib/invoke';
import { TERMINAL_STATE_META, type TerminalActivity, type TerminalInfo } from '../types/terminal';
import { useNavigation } from '../nav/NavigationProvider';
import styles from './Machines.module.css';

type Link =
  | { state: 'connecting' }
  | { state: 'online' }
  | { state: 'disabled' }
  | { state: 'unreachable'; message: string; timedOut?: boolean };

/**
 * The account's other machines, and their terminals, from this one.
 *
 * Nothing to pair: every machine signed in to the same account publishes a
 * public key in `public.machines`, and two machines derive their shared key
 * from each other's (`bridge/peers.rs`). The other machine has to have
 * "Permitir que mis otras máquinas controlen esta" turned on, in front of it.
 * Free on every plan: these are the user's own machines (TRD §12.14).
 */
export function Machines() {
  const { navigate, current } = useNavigation();
  // From an agent's card that runs on another machine (spec 11).
  const wantedPeer = current.params?.peerId as string | undefined;
  const wantedTerminal = current.params?.terminalId as string | undefined;
  const [self, setSelf] = useState<MachineIdentity | null>(null);
  const [machines, setMachines] = useState<MachineRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(wantedPeer ?? null);
  const opened = useRef(new Set<string>());

  const load = async () => {
    setError(null);
    try {
      // Publishing this machine's key first: without it the other machine
      // cannot derive a key with this one and never answers.
      setSelf(await registerThisMachine());
      setMachines(await syncMachines());
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    }
  };

  useEffect(() => {
    if (wantedPeer) opened.current.add(wantedPeer);
    void load();
    const connections = opened.current;
    return () => {
      for (const id of connections) void closeRemoteMachine(id);
    };
  }, []);

  const choose = (id: string) => {
    opened.current.add(id);
    setSelected(id);
  };

  const machine = machines?.find((m) => m.id === selected) ?? null;

  return (
    <div className={styles.screen}>
      <AppTopBar />
      <div className={styles.body}>
        <aside className={styles.list}>
          <div className={styles.listHeader}>
            <span className={styles.sectionLabel}>MACHINES</span>
            <Button size="sm" variant="ghost" onClick={() => void load()}>
              refresh
            </Button>
          </div>

          {error && <span className={styles.error}>{error}</span>}
          {!error && machines === null && <Spinner label="loading…" />}
          {machines?.length === 0 && (
            <span className={styles.hint}>
              No hay otras máquinas en esta cuenta. Abre Hangar con la misma cuenta en otra máquina y activa allí el acceso remoto en Ajustes.
            </span>
          )}
          {machines?.map((m) => (
            <button key={m.id} className={m.id === selected ? styles.machineActive : styles.machine} onClick={() => choose(m.id)} disabled={!m.fingerprint}>
              <span className={styles.machineName}>{m.name}</span>
              <span className={styles.machineMeta}>
                {m.fingerprint ? m.fingerprint : 'Hangar demasiado viejo: actualízalo para usarlo desde aquí'}
              </span>
              {m.lastSeenAt && <span className={styles.machineMeta}>visto {new Date(m.lastSeenAt).toLocaleString()}</span>}
            </button>
          ))}

          {self && (
            <span className={styles.hint}>
              Esta máquina: <strong>{self.machineName}</strong> · <code>{self.fingerprint}</code>
            </span>
          )}
          {/* Without it this machine doesn't listen at all, and the others only
              see a timeout — so say it here, where the switch is one click away. */}
          {self && !self.remoteAccess && (
            <div className={styles.selfWarning}>
              <span>Esta máquina no acepta control remoto: las otras no podrán abrirla.</span>
              <Button size="sm" variant="outline" onClick={() => navigate('general-settings', { pane: 'phone' })}>
                Activarlo en Ajustes
              </Button>
            </div>
          )}
        </aside>

        <main className={styles.detail}>
          {machine ? (
            <MachineDetail key={machine.id} machine={machine} initialTerminal={machine.id === wantedPeer ? wantedTerminal : undefined} />
          ) : (
            <span className={styles.hint}>Elige una máquina.</span>
          )}
        </main>
      </div>
    </div>
  );
}

function MachineDetail({ machine, initialTerminal }: { machine: MachineRow; initialTerminal?: string }) {
  const remote = useMemo(() => remoteMachine(machine.id), [machine.id]);
  const [link, setLink] = useState<Link>({ state: 'connecting' });
  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  const [activity, setActivity] = useState<Record<string, TerminalActivity>>({});
  const [open, setOpen] = useState<string | null>(initialTerminal ?? null);
  /** Bumped by "retry" to run the connection again. */
  const [attempt, setAttempt] = useState(0);

  const refresh = async (target: RemoteMachine) => {
    const [list, states] = await Promise.all([
      target.call<TerminalInfo[]>('list_terminals'),
      target.call<TerminalActivity[]>('list_terminal_states'),
    ]);
    setTerminals(list);
    setActivity(Object.fromEntries(states.map((a) => [a.id, a])));
  };

  useEffect(() => {
    let cancelled = false;
    setLink({ state: 'connecting' });
    remote
      .connect()
      .then(async (hello) => {
        if (cancelled) return;
        if (hello.remoteAccess === false) {
          setLink({ state: 'disabled' });
          return;
        }
        setLink({ state: 'online' });
        await refresh(remote);
      })
      .catch((e) => {
        if (cancelled) return;
        if (e instanceof RemoteError && e.code === 'TIMEOUT') {
          setLink({ state: 'unreachable', message: '', timedOut: true });
          return;
        }
        const message = e instanceof RemoteError ? `${e.code}: ${e.message}` : String(e instanceof Error ? e.message : e);
        setLink({ state: 'unreachable', message });
      });

    const offs = [
      remote.on<TerminalActivity>('terminal-state', (state) => setActivity((prev) => ({ ...prev, [state.id]: state }))),
      // The set of terminals changes with these; re-read the list.
      remote.on('terminal-accounts-updated', () => void refresh(remote).catch(() => {})),
    ];
    return () => {
      cancelled = true;
      for (const off of offs) off();
    };
  }, [remote, attempt]);

  const transport = useMemo(() => remoteTransport(remote), [remote]);

  return (
    <div className={styles.detailInner}>
      <div className={styles.detailHeader}>
        <span className={styles.detailName}>{machine.name}</span>
        <span className={styles.machineMeta}>{machine.fingerprint}</span>
        <span className={styles.linkState} data-state={link.state}>
          {link.state === 'connecting' && 'conectando…'}
          {link.state === 'online' && 'en línea'}
          {link.state === 'disabled' && 'acceso remoto desactivado allí'}
          {link.state === 'unreachable' && 'sin respuesta'}
        </span>
        {link.state === 'online' && (
          <Button size="sm" variant="ghost" onClick={() => void refresh(remote).catch(() => {})}>
            refresh
          </Button>
        )}
        {(link.state === 'unreachable' || link.state === 'disabled') && (
          <Button size="sm" variant="ghost" onClick={() => setAttempt((n) => n + 1)}>
            retry
          </Button>
        )}
      </div>

      {link.state === 'disabled' && (
        <span className={styles.hint}>
          La máquina responde, pero no acepta control remoto. Actívalo en ella: Ajustes → Teléfono → «Permitir que mis otras máquinas controlen esta».
        </span>
      )}
      {link.state === 'unreachable' && (
        <span className={styles.hint}>
          {link.timedOut ? (
            <>
              No contesta. Lo más habitual: en esa máquina no está activado «Permitir que mis otras máquinas controlen esta» (Ajustes → Teléfono); sin eso
              no escucha. Si lo está, comprueba que esté despierta y con Hangar abierto, y pulsa retry.
            </>
          ) : (
            <>{link.message}. Comprueba que esté despierta, con Hangar abierto, la misma cuenta y el acceso remoto activado.</>
          )}
        </span>
      )}

      {link.state === 'online' && (
        <>
          <ScreenStrip
            remote={remote}
            onInstallTerminal={(id) => {
              setOpen(id);
              void refresh(remote).catch(() => {});
            }}
          />
          <div className={styles.terminals}>
            {terminals.length === 0 && <span className={styles.hint}>No hay terminales abiertas allí.</span>}
            {terminals.map((t) => {
              const state = activity[t.id];
              const meta = state ? TERMINAL_STATE_META[state.state] : null;
              return (
                <button key={t.id} className={t.id === open ? styles.terminalActive : styles.terminal} onClick={() => setOpen(t.id === open ? null : t.id)}>
                  {meta && <span className={styles.dot} style={{ background: meta.color }} title={meta.label} />}
                  <span className={styles.terminalTitle}>{state?.title || t.title}</span>
                  {t.agent?.remote && <span className={styles.machineMeta}>agente de otra máquina{t.agent.card ? ` · ${t.agent.card.key}` : ''}</span>}
                  {t.accountName && <span className={styles.machineMeta}>{t.accountName}</span>}
                </button>
              );
            })}
          </div>
          {open && (
            <div className={styles.pane}>
              <TerminalPane key={open} terminalId={open} transport={transport} />
            </div>
          )}
        </>
      )}
    </div>
  );
}

type Screen =
  | { state: 'checking' }
  | { state: 'outdated' }
  | { state: 'failed'; message: string }
  | { state: 'known'; status: ScreenShareStatus };

/**
 * The other machine's screen, through its own TailRemote install
 * (`screen_share.rs`). Hangar only asks it for its share address, starts or
 * installs it there, and opens that address in this machine's browser: the
 * picture itself goes peer to peer, never through Hangar.
 */
function ScreenStrip({ remote, onInstallTerminal }: { remote: RemoteMachine; onInstallTerminal: (terminalId: string) => void }) {
  const [screen, setScreen] = useState<Screen>({ state: 'checking' });
  const [busy, setBusy] = useState<'start' | 'install' | null>(null);
  const [hasTailscale, setHasTailscale] = useState(true);

  const check = async () => {
    // An older Hangar there does not offer the commands at all.
    if (remote.hello && !remote.hello.commands.includes('screen_share_status')) {
      setScreen({ state: 'outdated' });
      return;
    }
    setScreen({ state: 'checking' });
    try {
      setScreen({ state: 'known', status: await remote.call<ScreenShareStatus>('screen_share_status') });
    } catch (e) {
      if (e instanceof RemoteError && (e.code === 'E_NOT_ALLOWED' || e.code === 'E_UNKNOWN_COMMAND')) {
        setScreen({ state: 'outdated' });
        return;
      }
      setScreen({ state: 'failed', message: e instanceof Error ? e.message : String(e) });
    }
  };

  useEffect(() => {
    void check();
    void invoke<boolean>('tailscale_installed')
      .then(setHasTailscale)
      .catch(() => {});
  }, [remote]);

  const start = async () => {
    setBusy('start');
    try {
      setScreen({ state: 'known', status: await remote.call<ScreenShareStatus>('screen_share_start') });
    } catch (e) {
      setScreen({ state: 'failed', message: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(null);
    }
  };

  const install = async () => {
    setBusy('install');
    try {
      const terminal = await remote.call<{ id: string }>('screen_share_install', { cols: 120, rows: 32 });
      onInstallTerminal(terminal.id);
    } catch (e) {
      setScreen({ state: 'failed', message: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(null);
    }
  };

  const status = screen.state === 'known' ? screen.status : null;
  const url = status ? (status.url ?? status.directUrls[0] ?? null) : null;

  return (
    <div className={styles.screenStrip}>
      <span className={styles.sectionLabel}>PANTALLA</span>
      {screen.state === 'checking' && <Spinner label="mirando…" />}
      {screen.state === 'outdated' && <span className={styles.hint}>Actualiza Hangar en esa máquina para ver su pantalla desde aquí.</span>}
      {screen.state === 'failed' && <span className={styles.error}>{screen.message}</span>}

      {status && !status.installed && (
        <>
          <span className={styles.hint}>
            No tiene TailRemote, el visor de pantalla que usa Hangar. Se instala con una terminal de Claude allí; los permisos de Grabación de pantalla y
            Accesibilidad hay que darlos una vez delante de esa máquina.
          </span>
          <Button size="sm" variant="outline" disabled={busy !== null} onClick={() => void install()}>
            {busy === 'install' ? 'abriendo…' : 'Instalar TailRemote allí'}
          </Button>
        </>
      )}

      {status?.installed && !status.running && (
        <>
          <span className={styles.hint}>TailRemote está instalado pero parado.</span>
          <Button size="sm" variant="outline" disabled={busy !== null} onClick={() => void start()}>
            {busy === 'start' ? 'arrancando…' : 'Arrancar'}
          </Button>
        </>
      )}

      {status?.running && url && (
        <>
          <Button size="sm" onClick={() => void openUrl(url)}>
            🖥 Ver pantalla
          </Button>
          {status.sessions > 0 && <span className={styles.machineMeta}>{status.sessions === 1 ? '1 sesión abierta' : `${status.sessions} sesiones abiertas`}</span>}
          {url.includes('.ts.net') && !hasTailscale && (
            <span className={styles.hint}>Para abrirla, esta máquina también necesita Tailscale con tu misma cuenta.</span>
          )}
        </>
      )}

      {status?.running && !status.ready && status.actions.length > 0 && (
        <span className={styles.hint}>TailRemote dice: {status.actions.join(' · ')}</span>
      )}
      {status?.running && !url && status.actions.length === 0 && (
        <span className={styles.hint}>TailRemote está arrancado pero aún no tiene dirección. Prueba de nuevo en unos segundos.</span>
      )}

      {screen.state !== 'checking' && (
        <Button size="sm" variant="ghost" disabled={busy !== null} onClick={() => void check()}>
          refresh
        </Button>
      )}
    </div>
  );
}

/** Voice dictation, app-wide: the ⌥Space shortcut, the record → transcribe →
 * preview → type flow, and the panel in the middle of the window that shows
 * where it is.
 *
 * Mounted once, above the screens. Text reaches terminals through
 * `localTransport.write` — the same path as the keyboard — with the Enter as a
 * separate write so a TUI never reads text and submit as one pasted block. */

import { useCallback, useEffect, useRef, useState, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { XIcon } from 'lucide-react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { localTransport } from '../components/terminalTransport';
import { Button } from '../components/ui/button';
import type { Dictation, VoiceSettings } from '../types/voice';
import { describeTargets, resolveTargets, sanitizeForPty } from './targets';
import { currentTargets, getVoiceState, publishEnabled, publishNumbers, registerDictationToggle, setPhase, useVoiceState, type DictationPhase } from './voiceStore';
import { VoiceWave } from './VoiceWave';
import { pushLevel, silence } from './waveform';
import styles from './VoiceHud.module.css';

/** Same cap as `voice::capture::MAX_SECONDS`. */
const MAX_SECONDS = 120;
/** Gap between the text and its Enter. */
const SUBMIT_DELAY_MS = 80;

/** Phases where the HUD owns Esc and Enter. In the transient ones ('done',
 * 'empty') Esc must reach the terminal: it's how you interrupt an agent. */
const OWNS_KEYS: DictationPhase[] = ['starting', 'recording', 'transcribing', 'preview', 'noTarget', 'error'];

export function isDictationShortcut(e: Pick<KeyboardEvent, 'code' | 'altKey' | 'metaKey' | 'ctrlKey' | 'shiftKey'>): boolean {
  return e.code === 'Space' && e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey;
}

const TITLES: Record<Exclude<DictationPhase, 'idle'>, string> = {
  starting: 'Abriendo el micrófono',
  recording: 'Escuchando',
  transcribing: 'Transcribiendo',
  preview: 'Listo para enviar',
  noTarget: 'Elige un destino',
  done: 'Hecho',
  empty: 'Sin voz',
  error: 'No se pudo dictar',
};

/** A click on the panel's buttons must not take the focus from the terminal
 * being dictated to. Only buttons: the text stays selectable. */
function keepFocus(e: MouseEvent) {
  if ((e.target as HTMLElement).closest('button')) e.preventDefault();
}

export function VoiceController() {
  const { phase, open, marked, focusedId } = useVoiceState();
  // A ref, not state: it changes 20 times a second and only the canvas reads it.
  const levels = useRef<number[]>(silence());
  const [startedAt, setStartedAt] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  const [text, setText] = useState('');
  const [message, setMessage] = useState('');
  const [countdownMs, setCountdownMs] = useState(0);
  const [delivered, setDelivered] = useState<{ names: string; submitted: boolean } | null>(null);

  const settingsRef = useRef<VoiceSettings | null>(null);
  const textRef = useRef('');
  const timers = useRef<number[]>([]);
  // Bumped on every start and cancel, so a transcription that comes back after
  // the user moved on is dropped instead of typed.
  const generation = useRef(0);

  const clearTimers = () => {
    timers.current.forEach((t) => window.clearTimeout(t));
    timers.current = [];
  };
  const later = (fn: () => void, ms: number) => {
    timers.current.push(window.setTimeout(fn, ms));
  };

  const fail = useCallback((e: unknown) => {
    clearTimers();
    setMessage(String(e));
    setPhase('error');
    // While the error shows, the HUD owns Esc — and Esc is how you interrupt an
    // agent. Left up forever, the first Esc after it would be swallowed.
    later(() => setPhase('idle'), 10_000);
  }, []);

  const deliver = useCallback((submit: boolean) => {
    clearTimers();
    const targets = currentTargets();
    if (targets.length === 0) {
      setPhase('noTarget');
      return;
    }
    const line = textRef.current;
    for (const t of targets) localTransport.write(t.id, line);
    // Not in `timers`: starting a new dictation within these 80 ms must not
    // swallow the Enter of the previous one.
    if (submit) window.setTimeout(() => targets.forEach((t) => localTransport.write(t.id, '\r')), SUBMIT_DELAY_MS);
    setDelivered({ names: describeTargets(targets), submitted: submit });
    setPhase('done');
    later(() => setPhase('idle'), 1600);
  }, []);

  const stop = useCallback(async () => {
    clearTimers();
    const gen = generation.current;
    setPhase('transcribing');
    try {
      const dictation = await invoke<Dictation>('voice_stop');
      if (gen !== generation.current) return;
      const line = sanitizeForPty(dictation.text);
      if (!line) {
        setPhase('empty');
        later(() => setPhase('idle'), 1800);
        return;
      }
      textRef.current = line;
      setText(line);
      if (currentTargets().length === 0) {
        setPhase('noTarget');
        return;
      }
      const settings = settingsRef.current;
      const mode = settings?.sendMode ?? 'countdown';
      if (mode === 'countdown') {
        const ms = settings?.countdownMs ?? 1500;
        setCountdownMs(ms);
        setPhase('preview');
        later(() => deliver(true), ms);
      } else {
        deliver(mode === 'instant');
      }
    } catch (e) {
      if (gen === generation.current) fail(e);
    }
  }, [deliver, fail]);

  const start = useCallback(async () => {
    clearTimers();
    const gen = ++generation.current;
    setDelivered(null);
    setPhase('starting');
    try {
      // Read fresh each time: a change in Settings → Voice applies to the next
      // dictation without a restart.
      const settings = await invoke<VoiceSettings>('get_voice_settings');
      settingsRef.current = settings;
      publishEnabled(settings.enabled);
      if (!settings.enabled) throw new Error('El dictado está desactivado — actívalo en Ajustes → Voz.');
      await invoke('voice_start');
      if (gen !== generation.current) {
        invoke('voice_cancel').catch(() => {});
        return;
      }
      levels.current = silence();
      setStartedAt(Date.now());
      setNow(Date.now());
      setPhase('recording');
      later(() => {
        if (getVoiceState().phase === 'recording') stop();
      }, MAX_SECONDS * 1000);
    } catch (e) {
      if (gen === generation.current) fail(e instanceof Error ? e.message : e);
    }
  }, [fail, stop]);

  const cancel = useCallback(() => {
    clearTimers();
    generation.current += 1;
    const p = getVoiceState().phase;
    if (p === 'starting' || p === 'recording') invoke('voice_cancel').catch(() => {});
    setPhase('idle');
  }, []);

  const toggle = useCallback(() => {
    const p = getVoiceState().phase;
    if (p === 'recording') stop();
    else if (p === 'idle' || p === 'done' || p === 'empty' || p === 'error' || p === 'noTarget') start();
    // starting / transcribing / preview: already on its way.
  }, [start, stop]);

  useEffect(() => {
    registerDictationToggle(toggle);
    return () => registerDictationToggle(null);
  }, [toggle]);

  useEffect(() => {
    invoke<VoiceSettings>('get_voice_settings')
      .then((s) => {
        settingsRef.current = s;
        publishEnabled(s.enabled);
      })
      .catch(() => {});
    const off = listen<number>('voice-level', (e) => {
      levels.current = pushLevel(levels.current, e.payload);
    });
    const offNumbers = listen<{ id: string; number: number }[]>('voice-bubble-numbers', (e) => publishNumbers(e.payload));
    return () => {
      off.then((f) => f());
      offNumbers.then((f) => f());
      clearTimers();
    };
  }, []);

  // Capture phase on window: runs before xterm's own textarea handlers, so the
  // shortcut works with a terminal focused and never types a non-breaking space.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isDictationShortcut(e)) {
        if (!getVoiceState().enabled) return;
        e.preventDefault();
        e.stopPropagation();
        if (!e.repeat) toggle();
        return;
      }
      const p = getVoiceState().phase;
      if (!OWNS_KEYS.includes(p)) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        cancel();
      } else if (e.key === 'Enter' && (p === 'preview' || p === 'noTarget')) {
        e.preventDefault();
        e.stopPropagation();
        deliver(true);
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [toggle, cancel, deliver]);

  useEffect(() => {
    if (phase !== 'recording') return;
    const id = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(id);
  }, [phase]);

  if (phase === 'idle') return null;

  const targets = resolveTargets(open, marked, focusedId);
  const targetLine = targets.length > 0 ? `→ ${describeTargets(targets)}` : 'sin terminal destino';
  const elapsed = Math.max(0, Math.floor((now - startedAt) / 1000));
  const clock = `${Math.floor(elapsed / 60)}:${String(elapsed % 60).padStart(2, '0')}`;

  // In a portal because `.hangar-body > *` stretches every direct child to the
  // full height of the window, and this is mounted as one.
  return createPortal(
    <div className={styles.stage}>
      <section className={styles.panel} data-phase={phase} aria-label="Dictado" onMouseDown={keepFocus}>
        <header className={styles.head}>
          <span className={styles.dot} aria-hidden />
          <span className={styles.title} role="status">
            {TITLES[phase]}
          </span>
          <span className={styles.spacer} />
          {phase === 'recording' && <span className={styles.clock}>{clock}</span>}
          <Button variant="ghost" size="icon-xs" aria-label="Cerrar" title="Cerrar (Esc)" onClick={cancel}>
            <XIcon />
          </Button>
        </header>

        <div className={styles.waveBox}>
          <VoiceWave phase={phase} levels={levels} />
        </div>

        {(phase === 'starting' || phase === 'recording' || phase === 'transcribing') && (
          <div className={styles.foot}>
            <span className={targets.length ? styles.targets : styles.noTargets}>{targetLine}</span>
            <span className={styles.keys}>
              {phase === 'recording' && (
                <>
                  <kbd>⌥Space</kbd> termina
                </>
              )}
              <kbd>Esc</kbd> cierra
            </span>
          </div>
        )}

        {phase === 'preview' && (
          <>
            <div className={styles.text}>{text}</div>
            <div className={styles.countdown}>
              <span key={text + countdownMs} className={styles.countdownFill} style={{ animationDuration: `${countdownMs}ms` }} />
            </div>
            <span className={targets.length ? styles.targets : styles.noTargets}>{targetLine}</span>
            <div className={styles.actions}>
              <Button size="sm" variant="outline" onClick={cancel}>
                Cancelar <kbd>Esc</kbd>
              </Button>
              <Button size="sm" onClick={() => deliver(true)}>
                Enviar <kbd>↵</kbd>
              </Button>
            </div>
          </>
        )}

        {phase === 'noTarget' && (
          <>
            <div className={styles.text}>{text}</div>
            <span className={targets.length ? styles.targets : styles.noTargets}>
              {targets.length ? targetLine : 'Haz clic en una terminal o márcala con 🎙'}
            </span>
            <div className={styles.actions}>
              <Button size="sm" variant="outline" onClick={() => navigator.clipboard?.writeText(text).catch(() => {})}>
                Copiar
              </Button>
              <Button size="sm" variant="outline" onClick={cancel}>
                Descartar <kbd>Esc</kbd>
              </Button>
              <Button size="sm" disabled={targets.length === 0} onClick={() => deliver(true)}>
                Enviar <kbd>↵</kbd>
              </Button>
            </div>
          </>
        )}

        {phase === 'done' && delivered && (
          <span className={styles.note}>
            {delivered.submitted ? 'Enviado a' : 'Escrito en'} {delivered.names}
          </span>
        )}

        {phase === 'empty' && <span className={styles.note}>No se oyó nada que escribir.</span>}

        {phase === 'error' && (
          <>
            <div className={styles.text} role="alert">
              {message}
            </div>
            <div className={styles.actions}>
              <Button size="sm" variant="outline" onClick={cancel}>
                Cerrar <kbd>Esc</kbd>
              </Button>
            </div>
          </>
        )}
      </section>
    </div>,
    document.body,
  );
}

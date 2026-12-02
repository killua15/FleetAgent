/** The bubble under the menu-bar icon. It only draws: what happens next is
 * decided by `voice::conversation`, because this page belongs to a window that
 * never has the focus. */

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { XIcon } from 'lucide-react';
import { invoke } from '../../lib/invoke';
import { resolveStoredTheme } from '../../theme/ThemeProvider';
import { Button } from '../../components/ui/button';
import { VoiceWave } from '../VoiceWave';
import { pushLevel, silence } from '../waveform';
import { listHint, STATE_LABEL, TITLES, voiceHint, wavePhase, type BubbleView } from './view';
import styles from './Bubble.module.css';

const applyTheme = () => document.documentElement.setAttribute('data-theme', resolveStoredTheme());

export function Bubble() {
  const [view, setView] = useState<BubbleView>({ phase: 'closed' });
  const levels = useRef<number[]>(silence());
  const root = useRef<HTMLDivElement>(null);

  useEffect(() => {
    applyTheme();
    let alive = true;
    let heard = false;
    const show = (next: BubbleView) => {
      if (!alive) return;
      // The theme is picked in the other window; this one finds out on opening.
      applyTheme();
      if (next.phase !== 'dictating' && next.phase !== 'listing') levels.current = silence();
      setView(next);
    };
    const offView = listen<BubbleView>('voice-bubble', (e) => {
      heard = true;
      show(e.payload);
    });
    const offLevel = listen<number>('voice-bubble-level', (e) => {
      levels.current = pushLevel(levels.current, e.payload);
    });
    // The first opening is announced while this page is still loading.
    offView
      .then(() => invoke<BubbleView>('voice_bubble_view'))
      .then((now) => {
        if (!heard) show(now);
      })
      .catch(() => {});
    return () => {
      alive = false;
      offView.then((f) => f());
      offLevel.then((f) => f());
    };
  }, []);

  // The window is exactly as tall as this: a taller one would swallow clicks
  // meant for the app behind it.
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    let last = 0;
    const report = () => {
      const height = Math.ceil(el.getBoundingClientRect().height);
      if (height === last || height === 0) return;
      last = height;
      invoke('voice_bubble_resize', { height, phase: el.dataset.phase ?? null }).catch(() => {});
    };
    const ro = new ResizeObserver(report);
    ro.observe(el);
    report();
    return () => ro.disconnect();
  }, []);

  // Which state is on screen, for the self-test to time it.
  useLayoutEffect(() => {
    const el = root.current;
    if (el) el.dataset.phase = view.phase;
    invoke('voice_bubble_resize', { height: Math.ceil(el?.getBoundingClientRect().height ?? 0), phase: view.phase }).catch(() => {});
  }, [view]);

  const cancel = () => invoke('voice_bubble_cancel').catch(() => {});
  const pick = (number: number) => invoke('voice_bubble_pick', { number }).catch(() => {});

  return (
    <div ref={root} className={styles.root}>
      {view.phase !== 'closed' && (
        <section className={styles.bubble} data-phase={view.phase} aria-label="Hangar por voz">
          <header className={styles.head}>
            <span className={styles.dot} aria-hidden />
            <span className={styles.title} role="status">
              {TITLES[view.phase]}
            </span>
            <span className={styles.spacer} />
            <Button variant="ghost" size="icon-xs" aria-label="Cerrar" title="Cerrar (Esc)" onClick={cancel}>
              <XIcon />
            </Button>
          </header>

          <div className={styles.waveBox}>
            <VoiceWave phase={wavePhase(view.phase, view.phase === 'listing' && view.voice)} levels={levels} />
          </div>

          {view.phase === 'listing' && (
            <>
              <div className={styles.rows}>
                {view.rows.map((r) => (
                  <button key={r.id} className={styles.row} onClick={() => pick(r.number)}>
                    <span className={styles.number}>{r.number}</span>
                    <span className={styles.name}>{r.name}</span>
                    <span className={styles.state} data-state={r.state}>
                      {STATE_LABEL[r.state]}
                    </span>
                  </button>
                ))}
              </div>
              <Countdown ms={view.ms} />
              {view.voice && <span className={styles.target}>{voiceHint(view.rows.length)}</span>}
              <div className={styles.foot}>
                <button className={styles.link} onClick={() => pick(0)}>
                  {listHint(view.rows.length)}
                </button>
                <span>
                  <kbd>Esc</kbd> cierra
                </span>
              </div>
            </>
          )}

          {view.phase === 'dictating' && (
            <>
              <span className={styles.target}>
                → {view.number !== null && <b>{view.number} </b>}
                {view.targets}
              </span>
              <div className={styles.foot}>
                <span>Calla y lo transcribo</span>
                <span>
                  <kbd>Esc</kbd> cancela
                </span>
              </div>
            </>
          )}

          {view.phase === 'transcribing' && <span className={styles.target}>→ {view.targets}</span>}

          {view.phase === 'preview' && (
            <>
              <div className={styles.text}>{view.text}</div>
              <Countdown ms={view.ms} />
              <span className={styles.target}>→ {view.targets}</span>
              <div className={styles.actions}>
                <Button size="sm" variant="outline" onClick={cancel}>
                  Cancelar <kbd>Esc</kbd>
                </Button>
                <Button size="sm" onClick={() => invoke('voice_bubble_confirm').catch(() => {})}>
                  Enviar <kbd>↵</kbd>
                </Button>
              </div>
            </>
          )}

          {(view.phase === 'done' || view.phase === 'failed' || view.phase === 'notice') && <div className={styles.text}>{view.message}</div>}
        </section>
      )}
    </div>
  );
}

function Countdown({ ms }: { ms: number }) {
  return (
    <div className={styles.countdown} aria-hidden>
      <span className={styles.countdownFill} style={{ animationDuration: `${ms}ms` }} />
    </div>
  );
}

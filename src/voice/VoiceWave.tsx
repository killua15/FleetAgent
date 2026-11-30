/** The wave in the middle of the dictation panel, and the halo behind it.
 *
 * Painted on a canvas from its own animation loop: the level arrives 20 times a
 * second and must not re-render React each time, so it comes in through a ref. */

import { useEffect, useRef, type RefObject } from 'react';
import { prefersReducedMotion } from '../lib/motion';
import type { DictationPhase } from './voiceStore';
import { amplitudeAt, LINE_COUNT, silence, smooth, waveOffset } from './waveform';
import styles from './VoiceHud.module.css';

/** Front to back. The final phases use a single colour that says how it went. */
function lineColors(phase: DictationPhase): string[] {
  const css = getComputedStyle(document.documentElement);
  const tokens =
    phase === 'error'
      ? ['--red', '--red', '--red']
      : phase === 'done'
        ? ['--grn', '--grn', '--grn']
        : phase === 'empty'
          ? ['--dim', '--dim', '--dim']
          : ['--acc', '--teal', '--gemini'];
  return tokens.map((t) => css.getPropertyValue(t).trim());
}

/** The height each phase wants at `x`; only recording listens to the voice. */
function targetAt(phase: DictationPhase, history: readonly number[], x: number, seconds: number): number {
  switch (phase) {
    case 'recording':
      // Never quite zero: a dead flat line would read as a dead microphone.
      return Math.max(0.03, amplitudeAt(history, x));
    case 'starting':
      return 0.1 + 0.06 * Math.sin(seconds * 3);
    case 'transcribing': {
      const pulse = Math.sin(seconds * 2.4) * 0.85;
      return 0.05 + 0.5 * Math.exp(-(((x - pulse) / 0.22) ** 2));
    }
    case 'error':
      return 0;
    default:
      return 0.09;
  }
}

const STEPS = 110;

export function VoiceWave({ phase, levels }: { phase: DictationPhase; levels: RefObject<number[]> }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const haloRef = useRef<HTMLDivElement>(null);
  // Survives a phase change, so the wave eases into the next one.
  const shown = useRef<number[]>([]);
  const loudness = useRef(0);

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext('2d');
    if (!canvas || !ctx) return;

    const still = prefersReducedMotion();
    let colors = lineColors(phase);
    const themes = new MutationObserver(() => {
      colors = lineColors(phase);
    });
    themes.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

    if (shown.current.length !== STEPS + 1) shown.current = new Array<number>(STEPS + 1).fill(0);
    let last = performance.now();
    let raf = 0;

    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      const dt = now - last;
      last = now;
      // Reduced motion: the height still answers to the voice, nothing travels.
      const seconds = still ? 0 : now / 1000;
      const history = levels.current ?? silence();

      const dpr = window.devicePixelRatio || 1;
      const w = canvas.clientWidth;
      const h = canvas.clientHeight;
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
        canvas.width = Math.round(w * dpr);
        canvas.height = Math.round(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      ctx.lineJoin = 'round';

      for (let i = 0; i <= STEPS; i++) {
        shown.current[i] = smooth(shown.current[i], targetAt(phase, history, (i / STEPS) * 2 - 1, seconds), dt);
      }

      // Room for the glow stroke at full height.
      const reach = h / 2 - 6;
      for (let line = LINE_COUNT - 1; line >= 0; line--) {
        const path = new Path2D();
        for (let i = 0; i <= STEPS; i++) {
          const x = (i / STEPS) * 2 - 1;
          const y = h / 2 + waveOffset(line, x, seconds, shown.current[i]) * reach;
          if (i === 0) path.moveTo(0, y);
          else path.lineTo((i / STEPS) * w, y);
        }
        ctx.strokeStyle = colors[line];
        // The glow: the same line, wide and faint. Far cheaper than shadowBlur.
        ctx.globalAlpha = 0.1;
        ctx.lineWidth = 9;
        ctx.stroke(path);
        ctx.globalAlpha = 0.18;
        ctx.lineWidth = 4;
        ctx.stroke(path);
        ctx.globalAlpha = line === 0 ? 1 : 0.65;
        ctx.lineWidth = line === 0 ? 2 : 1.25;
        ctx.stroke(path);
      }
      ctx.globalAlpha = 1;

      loudness.current = smooth(loudness.current, phase === 'recording' ? history[0] : 0, dt);
      if (haloRef.current) haloRef.current.style.opacity = String(0.25 + 0.75 * loudness.current);
    };

    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      themes.disconnect();
    };
  }, [phase, levels]);

  return (
    <>
      <div ref={haloRef} className={styles.halo} aria-hidden />
      <canvas ref={canvasRef} className={styles.wave} aria-hidden />
    </>
  );
}

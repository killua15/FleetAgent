/** The maths behind the dictation wave. No DOM, so it can be tested. */

/** Levels kept: one second at the backend's ~50 ms per `voice-level`. */
export const HISTORY = 20;

/** A quiet room still measures a few thousandths of RMS; below this the line
 * should lie flat rather than tremble. */
const FLOOR = 0.1;
/** Loudness rises almost at once and falls away slowly, the way a VU meter does. */
const ATTACK_MS = 45;
const RELEASE_MS = 200;

/** Microphone RMS to a 0–1 height. Speech sits around 0.02–0.2. */
export function levelToAmplitude(level: number): number {
  if (!Number.isFinite(level) || level <= 0) return 0;
  const loudness = Math.sqrt(level) * 2.2;
  return Math.min(1, Math.max(0, (loudness - FLOOR) / (1 - FLOOR)));
}

export function silence(): number[] {
  return new Array<number>(HISTORY).fill(0);
}

/** Newest first, always `HISTORY` long. */
export function pushLevel(history: readonly number[], level: number): number[] {
  return [levelToAmplitude(level), ...history.slice(0, HISTORY - 1)];
}

/** `current` moved towards `target` by `dtMs` worth of easing. */
export function smooth(current: number, target: number, dtMs: number): number {
  const tau = target > current ? ATTACK_MS : RELEASE_MS;
  return current + (target - current) * (1 - Math.exp(-Math.max(0, dtMs) / tau));
}

/** The height at `x` (-1 left edge, 0 centre, 1 right edge): what is being said
 * now in the middle, what was said a second ago at the edges. */
export function amplitudeAt(history: readonly number[], x: number): number {
  const at = Math.min(1, Math.abs(x)) * (history.length - 1);
  const i = Math.floor(at);
  const next = history[i + 1] ?? history[i];
  // Eased between readings, not straight: both halves meet at x = 0, and a slope
  // there draws a sharp point in the middle of the wave.
  const f = at - i;
  return history[i] + (next - history[i]) * f * f * (3 - 2 * f);
}

/** One entry per line drawn, front to back. */
const LINES = [
  { freq: 9, speed: 5.2, phase: 0, gain: 1 },
  { freq: 13, speed: -4.1, phase: 1.7, gain: 0.72 },
  { freq: 6, speed: 3.1, phase: 3.9, gain: 0.5 },
] as const;

export const LINE_COUNT = LINES.length;

/** Vertical offset in -1…1 of one line at `x`, `seconds` into the animation.
 * Pinned to zero at both edges, so the wave never looks cut off by the panel. */
export function waveOffset(line: number, x: number, seconds: number, amplitude: number): number {
  const { freq, speed, phase, gain } = LINES[line];
  const d = Math.min(1, Math.abs(x));
  const envelope = (1 - d * d) ** 2;
  return Math.sin(x * freq + seconds * speed + phase) * envelope * gain * amplitude;
}

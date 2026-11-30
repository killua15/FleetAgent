import { describe, expect, it } from 'vitest';
import { amplitudeAt, HISTORY, levelToAmplitude, LINE_COUNT, pushLevel, silence, smooth, waveOffset } from './waveform';

describe('levelToAmplitude', () => {
  it('lies flat in silence and in a quiet room', () => {
    expect(levelToAmplitude(0)).toBe(0);
    expect(levelToAmplitude(0.001)).toBe(0);
  });

  it('is clearly visible for normal speech and louder for louder speech', () => {
    expect(levelToAmplitude(0.05)).toBeGreaterThan(0.35);
    expect(levelToAmplitude(0.1)).toBeGreaterThan(levelToAmplitude(0.05));
  });

  it('never leaves 0–1, whatever the microphone reports', () => {
    for (const level of [-1, 1, 50, Infinity, NaN]) {
      const a = levelToAmplitude(level);
      expect(a).toBeGreaterThanOrEqual(0);
      expect(a).toBeLessThanOrEqual(1);
    }
  });
});

describe('pushLevel', () => {
  it('keeps a fixed window with the newest first', () => {
    let h = silence();
    for (let i = 0; i < HISTORY * 2; i++) h = pushLevel(h, 0.02);
    h = pushLevel(h, 0.2);
    expect(h).toHaveLength(HISTORY);
    expect(h[0]).toBe(levelToAmplitude(0.2));
    expect(h[1]).toBe(levelToAmplitude(0.02));
  });
});

describe('amplitudeAt', () => {
  const h = Array.from({ length: HISTORY }, (_, i) => 1 - i / (HISTORY - 1));

  it('shows now in the centre and the past at both edges', () => {
    expect(amplitudeAt(h, 0)).toBe(1);
    expect(amplitudeAt(h, 1)).toBeCloseTo(0);
    expect(amplitudeAt(h, -1)).toBeCloseTo(0);
  });

  it('interpolates between readings, the same on either side', () => {
    expect(amplitudeAt(h, 0.5)).toBeCloseTo(0.5);
    expect(amplitudeAt(h, -0.5)).toBeCloseTo(0.5);
  });

  it('is flat at the centre, so the two halves meet without a point', () => {
    const steep = pushLevel(silence(), 0.2);
    expect(steep[0] - amplitudeAt(steep, 0.001)).toBeLessThan(0.005);
  });
});

describe('smooth', () => {
  it('approaches the target without overshooting, even after a long frame', () => {
    expect(smooth(0, 1, 16)).toBeGreaterThan(0);
    expect(smooth(0, 1, 60_000)).toBeLessThanOrEqual(1);
    expect(smooth(1, 0, 60_000)).toBeGreaterThanOrEqual(0);
  });

  it('rises faster than it falls', () => {
    expect(smooth(0, 1, 16)).toBeGreaterThan(1 - smooth(1, 0, 16));
  });

  it('ignores a clock that went backwards', () => {
    expect(smooth(0.4, 1, -50)).toBe(0.4);
  });
});

describe('waveOffset', () => {
  it('is pinned at the edges, flat with no amplitude and never leaves the canvas', () => {
    for (let line = 0; line < LINE_COUNT; line++) {
      for (let t = 0; t < 5; t += 0.37) {
        expect(waveOffset(line, -1, t, 1)).toBeCloseTo(0);
        expect(waveOffset(line, 1, t, 1)).toBeCloseTo(0);
        expect(waveOffset(line, 0.2, t, 0)).toBeCloseTo(0);
        for (let x = -1; x <= 1; x += 0.05) expect(Math.abs(waveOffset(line, x, t, 1))).toBeLessThanOrEqual(1);
      }
    }
  });
});

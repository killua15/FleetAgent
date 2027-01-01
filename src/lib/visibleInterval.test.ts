import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { everyWhileVisible } from './visibleInterval';

/** Just enough of `document` for page visibility, in the node environment. */
function fakeDocument() {
  const listeners = new Set<() => void>();
  const doc = {
    hidden: false,
    addEventListener: (_: string, fn: () => void) => listeners.add(fn),
    removeEventListener: (_: string, fn: () => void) => listeners.delete(fn),
    setHidden(hidden: boolean) {
      doc.hidden = hidden;
      for (const fn of listeners) fn();
    },
    listeners,
  };
  return doc;
}

describe('everyWhileVisible', () => {
  let doc: ReturnType<typeof fakeDocument>;

  beforeEach(() => {
    vi.useFakeTimers();
    doc = fakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', { setInterval, clearInterval });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('polls while the window is visible', () => {
    const fn = vi.fn();
    everyWhileVisible(fn, 1000);
    vi.advanceTimersByTime(3000);
    expect(fn).toHaveBeenCalledTimes(3);
  });

  it('sits out while hidden and catches up once on return', () => {
    const fn = vi.fn();
    everyWhileVisible(fn, 1000);
    doc.setHidden(true);
    vi.advanceTimersByTime(60_000);
    expect(fn).not.toHaveBeenCalled();
    doc.setHidden(false);
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it('does not call on return when no tick was missed', () => {
    const fn = vi.fn();
    everyWhileVisible(fn, 1000);
    doc.setHidden(true);
    doc.setHidden(false);
    expect(fn).not.toHaveBeenCalled();
  });

  it('stops for good when disposed', () => {
    const fn = vi.fn();
    const stop = everyWhileVisible(fn, 1000);
    stop();
    vi.advanceTimersByTime(5000);
    doc.setHidden(true);
    doc.setHidden(false);
    expect(fn).not.toHaveBeenCalled();
    expect(doc.listeners.size).toBe(0);
  });
});

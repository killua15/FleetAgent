/**
 * `setInterval` that sits out while the window can't be seen.
 *
 * WebKit marks the page hidden when Hangar's window is minimised, closed to the
 * tray or fully covered. A poll that refreshes a list nobody is looking at is
 * an IPC call and a SQLite query for nothing, every few seconds, all day. Ticks
 * missed while hidden collapse into one call the moment the window shows again,
 * so what the user sees on return is current, not one interval stale.
 *
 * Not for polls that must keep going unseen: a login waiting on the browser,
 * the bridge's machine list, the update check.
 */
export function everyWhileVisible(fn: () => void, ms: number): () => void {
  let missed = false;
  const timer = window.setInterval(() => {
    if (document.hidden) {
      missed = true;
      return;
    }
    fn();
  }, ms);
  const onVisibility = () => {
    if (!document.hidden && missed) {
      missed = false;
      fn();
    }
  };
  document.addEventListener('visibilitychange', onVisibility);
  return () => {
    window.clearInterval(timer);
    document.removeEventListener('visibilitychange', onVisibility);
  };
}

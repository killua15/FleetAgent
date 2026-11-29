/** Which terminals dictated text goes to, and what is safe to type into them.
 * Pure, so the rules are testable without a PTY. */

export interface VoiceTerminal {
  id: string;
  name: string;
}

/** Marked terminals win; with none marked, the focused one; otherwise nobody.
 * Only terminals that are still open count — a mark on one that was closed
 * since must not swallow the text. Open order, so the HUD lists them the way
 * the grid shows them. */
export function resolveTargets(open: VoiceTerminal[], marked: ReadonlySet<string>, focusedId: string | null): VoiceTerminal[] {
  const markedOpen = open.filter((t) => marked.has(t.id));
  if (markedOpen.length > 0) return markedOpen;
  const focused = open.find((t) => t.id === focusedId);
  return focused ? [focused] : [];
}

/** One line of printable text. The backend already collapses whitespace; this
 * is the last guard before raw bytes reach a PTY, where a stray `\r` submits
 * and an `\x1b` starts an escape sequence. */
export function sanitizeForPty(text: string): string {
  // eslint-disable-next-line no-control-regex
  return text.replace(/[\u0000-\u001f\u007f]+/g, ' ').replace(/\s+/g, ' ').trim();
}

/** `api`, `api y web`, `api, web y 2 más`. */
export function describeTargets(targets: VoiceTerminal[]): string {
  const names = targets.map((t) => t.name);
  if (names.length <= 1) return names[0] ?? '';
  if (names.length === 2) return `${names[0]} y ${names[1]}`;
  if (names.length === 3) return `${names[0]}, ${names[1]} y ${names[2]}`;
  return `${names[0]}, ${names[1]} y ${names.length - 2} más`;
}

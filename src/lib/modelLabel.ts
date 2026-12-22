/**
 * What a person reads for a model id — the mirror of `label_for` in
 * `src-tauri/src/providers/claude.rs`: `claude-opus-5-6` → «Opus 5.6», an
 * alias → «Opus · la última». Anything else comes back as it is.
 */
const FAMILIES = ['opus', 'sonnet', 'haiku', 'fable'];

const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

export function modelLabel(id: string | null | undefined): string {
  if (!id) return '';
  if (FAMILIES.includes(id)) return `${cap(id)} · la última`;
  const m = /^claude-([a-z]+)-(.+)$/.exec(id);
  if (!m || !FAMILIES.includes(m[1])) return id;
  // A trailing date (-20251001) is not part of the version.
  const parts = m[2].split('-').filter((p) => p.length < 8);
  if (parts.length === 0 || !parts.every((p) => /^\d+$/.test(p))) return id;
  return `${cap(m[1])} ${parts.join('.')}`;
}

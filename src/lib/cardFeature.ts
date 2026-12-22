import type { FeatureLink } from '../types/cards';

/** `FT-0003 Routes` → `FT-0003`: the code at the start of a feature's title. */
export function featureCode(title: string): string | null {
  const m = /^([A-Z]{2,6}-\d+)/.exec(title.trim());
  return m ? m[1] : null;
}

/**
 * Which feature a task belongs to, from what its title and description say:
 * a feature's code ("FT-0003") first, then its whole title. Null when nothing
 * is named, or when more than one feature is: the user picks.
 */
export function proposeFeature(task: { title: string; description?: string }, options: FeatureLink[]): FeatureLink | null {
  const text = `${task.title}\n${task.description ?? ''}`.toLowerCase();
  const byCode = options.filter((o) => {
    const code = featureCode(o.title);
    return code !== null && new RegExp(`\\b${code.toLowerCase()}\\b`).test(text);
  });
  if (byCode.length === 1) return byCode[0];
  if (byCode.length > 1) return null;
  const byTitle = options.filter((o) => o.title.trim().length > 3 && text.includes(o.title.trim().toLowerCase()));
  return byTitle.length === 1 ? byTitle[0] : null;
}

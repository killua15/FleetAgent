/** Formatting shared by the agents panel. Pure, so it is tested. */

/** 1234 → "1,2 k", 1_200_000 → "1,2 M". */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  const [value, unit] = n < 1_000_000 ? [n / 1000, 'k'] : [n / 1_000_000, 'M'];
  const text = value >= 100 ? Math.round(value).toString() : value.toFixed(1).replace(/\.0$/, '');
  return `${text.replace('.', ',')} ${unit}`;
}

/** Minutes since `iso`, as "5 min" / "2 h 10 min". */
export function formatElapsed(iso: string | null, now: number = Date.now()): string | null {
  if (!iso) return null;
  const start = Date.parse(iso);
  if (Number.isNaN(start)) return null;
  const minutes = Math.max(0, Math.round((now - start) / 60000));
  if (minutes < 60) return `${minutes} min`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return m === 0 ? `${h} h` : `${h} h ${m} min`;
}

/** "HH:MM" of `hoursFromNow`, for "a este ritmo se acaba a las…". */
export function clockIn(hoursFromNow: number, now: Date = new Date()): string {
  const at = new Date(now.getTime() + hoursFromNow * 3_600_000);
  return at.toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit' });
}

/** "HH:MM" of an ISO time, or null. */
export function clockOf(iso: string | null): string | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isNaN(t) ? null : new Date(t).toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit' });
}

/** A console name from a display name: "Dev TMS" → "dev-tms". */
export function slugify(name: string): string {
  return name
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 40);
}

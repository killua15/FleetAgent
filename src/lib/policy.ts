import type { Condition, Issue, Verdict, Warning } from '../types/policy';

/** Why the policy can't be saved, in Spanish. */
export function issueText(i: Issue): string {
  switch (i.code) {
    case 'bad_pattern':
      return `«${i.subject}» no es un patrón de rama válido (un solo *, sin espacios).`;
    case 'duplicate_target':
      return `«${i.subject}» tiene dos reglas.`;
    case 'no_conditions':
      return `«${i.subject}» es «con condiciones» pero no marca ninguna.`;
    case 'build_needs':
      return `«${i.subject}» publica una build: «aprobadores» y «pipeline en verde» son obligatorias.`;
    case 'no_approvers':
      return 'Una regla pide aprobadores, pero la lista está vacía.';
    case 'bad_count':
      return `«Al menos ${i.subject}» no cuadra con el número de aprobadores.`;
    case 'empty_label':
      return `«${i.subject}» pide una etiqueta vacía.`;
    default:
      return `${i.code}: ${i.subject}`;
  }
}

/** Where the forge and the policy disagree, in Spanish. */
export function warningText(w: Warning): string {
  switch (w.code) {
    case 'forge_more_approvals': {
      const [forge, ours] = w.detail.split('/');
      return `La forja exige ${forge} aprobaciones en «${w.subject}»; tu política, ${ours}. Manda la más estricta.`;
    }
    case 'forge_requires_pipeline':
      return `La forja exige el pipeline en verde en «${w.subject}»: el comprobador también lo pedirá.`;
    case 'forge_requires_threads':
      return `La forja exige todos los hilos resueltos para fusionar en «${w.subject}»: el comprobador también lo pedirá.`;
    case 'not_member':
      return `@${w.subject} no es miembro del proyecto en la forja.`;
    case 'method_not_allowed':
      return `El repo no admite «${methodLabel(w.subject)}» (admite: ${w.detail.split(', ').map(methodLabel).join(', ')}).`;
    case 'not_protected_on_forge':
      return `«${w.subject}» no está protegida en la forja (Hangar sí la protege para los agentes).`;
    case 'unreadable':
      return `No se puede leer: ${w.detail}`;
    default:
      return `${w.code}: ${w.subject} ${w.detail}`;
  }
}

export function methodLabel(m: string): string {
  return m === 'squash' ? 'squash' : m === 'ff' ? 'fast-forward' : 'merge commit';
}

const PIPELINE: Record<string, string> = { success: 'en verde', running: 'en curso', failed: 'fallido', skipped: 'saltado', none: 'no se ha ejecutado' };

/** One condition of «¿Se podría fusionar?», in Spanish. */
export function conditionText(c: Condition): string {
  const missing = c.missing.map((m) => m.replace(/^forge: (\d+) more$/, 'la forja pide $1 más').replace(/^(\d+) of (.*)$/, '$1 de: $2'));
  switch (c.kind) {
    case 'open':
      return c.ok ? 'abierta' : `ya no está abierta (${c.detail === 'merged' ? 'fusionada' : 'cerrada'})`;
    case 'rule':
      return c.ok ? `la política permite fusionar a ${c.detail} con condiciones` : `este proyecto no fusiona a ${c.detail}: lo hace una persona`;
    case 'approvals':
      return c.ok ? `aprobada (${c.detail})` : `falta aprobación: ${missing.join('; ')}`;
    case 'comments':
      if (c.ok === null) return 'los hilos no se pueden leer';
      return c.ok ? 'todos los hilos resueltos' : `${c.detail} ${c.detail === '1' ? 'hilo sin resolver' : 'hilos sin resolver'}`;
    case 'pipeline':
      return `pipeline ${PIPELINE[c.detail] ?? c.detail}`;
    case 'conflicts':
      return c.ok === null ? 'los conflictos no se pueden saber todavía' : c.ok ? 'sin conflictos' : 'tiene conflictos con el destino';
    case 'draft':
      return c.ok ? 'no es borrador' : 'es borrador';
    case 'label':
      return c.ok ? `etiqueta «${c.detail}»` : `falta la etiqueta «${c.detail}»`;
  }
}

/** A one-line summary for a chip or a title. */
export function verdictSummary(v: Verdict): string {
  if (v.ready) return `!${v.number} cumple la política`;
  const rule = v.conditions.find((c) => c.kind === 'rule');
  if (rule && rule.ok === false) return `!${v.number}: no se fusiona a ${v.target}`;
  const bad = v.conditions.filter((c) => c.ok !== true).length;
  return `!${v.number}: ${bad === 1 ? 'falta 1 condición' : `faltan ${bad} condiciones`}`;
}

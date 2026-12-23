import { useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import type { AgentAccepts } from '../types/agent';
import type { EventKind } from '../types/autonomy';
import styles from '../screens/Agents.module.css';

/**
 * QUÉ TRABAJO ACEPTA (spec 14): the tags of the tasks it takes, what it does
 * in a sentence (for the chief), and the events that wake it.
 */
export function AgentAcceptsField({ value, onChange, chief }: { value: AgentAccepts; onChange: (next: AgentAccepts) => void; chief: boolean }) {
  const [kinds, setKinds] = useState<EventKind[]>([]);
  const [tagsText, setTagsText] = useState(value.tags.map((t) => `#${t}`).join(' '));
  useEffect(() => {
    invoke<EventKind[]>('agent_event_kinds').then(setKinds).catch(() => setKinds([]));
  }, []);

  const toggle = (id: string) => {
    const events = value.events.includes(id) ? value.events.filter((e) => e !== id) : [...value.events, id];
    onChange({ ...value, events });
  };

  return (
    <div className={styles.field}>
      <span className={styles.label}>QUÉ TRABAJO ACEPTA</span>
      <span className={styles.hint}>
        Las etiquetas del tracker (ClickUp) de las tareas que toma. Si un solo agente del proyecto acepta una etiqueta, sus tareas le llegan solas; si no, decide el
        jefe. Los eventos lo despiertan sin que nadie se lo pida.
      </span>
      {!chief && (
        <input
          className={styles.input}
          placeholder="#prd #tdd   ·   #dev #bug"
          value={tagsText}
          onChange={(e) => {
            setTagsText(e.target.value);
            const tags = e.target.value
              .split(/[\s,]+/)
              .map((t) => t.replace(/^#/, '').trim().toLowerCase())
              .filter(Boolean);
            onChange({ ...value, tags: Array.from(new Set(tags)) });
          }}
        />
      )}
      <input
        className={styles.input}
        placeholder={chief ? 'Qué hace el jefe (opcional)' : 'En una frase, qué hace: «Convierte PRDs en TDDs técnicos»'}
        value={value.about}
        onChange={(e) => onChange({ ...value, about: e.target.value })}
      />
      <div className={styles.skills}>
        {kinds.map((k) => (
          <button key={k.id} type="button" className={value.events.includes(k.id) ? styles.skillOn : styles.skill} title={k.label} onClick={() => toggle(k.id)}>
            {k.label}
          </button>
        ))}
      </div>
    </div>
  );
}

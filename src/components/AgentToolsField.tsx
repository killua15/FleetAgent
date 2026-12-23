import { useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import type { ToolBlock, ToolLevel } from '../types/toolbox';
import styles from '../screens/Agents.module.css';

/**
 * HERRAMIENTAS: which blocks of Hangar's features the agent gets. The list
 * comes from the backend's catalog, so the profile offers exactly what the
 * agent would receive.
 */
export function AgentToolsField({ value, onChange }: { value: Record<string, string>; onChange: (next: Record<string, string>) => void }) {
  const [blocks, setBlocks] = useState<ToolBlock[]>([]);
  useEffect(() => {
    invoke<ToolBlock[]>('list_tool_blocks').then(setBlocks).catch(() => setBlocks([]));
  }, []);

  const setLevel = (id: string, level: ToolLevel | null) => {
    const next = { ...value };
    if (level) next[id] = level;
    else delete next[id];
    onChange(next);
  };

  return (
    <div className={styles.field}>
      <span className={styles.label}>HERRAMIENTAS DE HANGAR</span>
      <span className={styles.hint}>
        Lo que Hangar ya sabe hacer, sobre los proyectos de su ficha. «Proponer» espera tu aprobación en «PENDIENTE DE APROBAR»; «actuar» lo hace solo, lo registra y te avisa.
      </span>
      <span className={styles.hint}>El agente lo ve al momento, también en sus terminales ya abiertas.</span>
      {blocks.map((b) => {
        const level = (value[b.id] as ToolLevel | undefined) ?? null;
        return (
          <div key={b.id} style={{ display: 'flex', flexDirection: 'column', gap: 4, borderLeft: '2px solid var(--line)', paddingLeft: 8 }}>
            <div className={styles.skills}>
              <b className={styles.hint} style={{ color: 'var(--txt)', minWidth: 130 }}>
                {b.label}
              </b>
              <button className={level === null ? styles.skillOn : styles.skill} onClick={() => setLevel(b.id, null)}>
                apagado
              </button>
              <button className={level === 'read' ? styles.skillOn : styles.skill} onClick={() => setLevel(b.id, 'read')}>
                leer
              </button>
              {b.proposes && (
                <button className={level === 'propose' ? styles.skillOn : styles.skill} onClick={() => setLevel(b.id, 'propose')}>
                  leer y proponer
                </button>
              )}
              {b.proposes && (
                <button className={level === 'act' ? styles.skillOn : styles.skill} onClick={() => setLevel(b.id, 'act')} title="Lo hace sin esperar tu aprobación; queda registrado y te avisa">
                  leer y actuar
                </button>
              )}
            </div>
            <span className={styles.hint}>
              {b.about}
              {b.proposes && <> Proponer: {b.proposes}</>}
            </span>
          </div>
        );
      })}
    </div>
  );
}

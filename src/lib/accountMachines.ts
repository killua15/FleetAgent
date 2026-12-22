import { useEffect, useState } from 'react';
import { syncMachines, type MachineRow } from '../bridge/machines';
import type { AgentCard } from '../types/cards';

/**
 * The account's other machines an agent can work on (spec 11). Empty when
 * not signed in or with no other machine: then nothing about machines shows.
 */
export function useAccountMachines(): MachineRow[] {
  const [machines, setMachines] = useState<MachineRow[]>([]);
  useEffect(() => {
    let alive = true;
    syncMachines()
      .then((rows) => alive && setMachines(rows.filter((m) => m.fingerprint)))
      .catch(() => alive && setMachines([]));
    return () => {
      alive = false;
    };
  }, []);
  return machines;
}

/** Past this its chip says the machine went quiet; at 10 min it's paused. */
export const QUIET_CHIP_MS = 2 * 60 * 1000;

/** «en <máquina>», «<máquina> sin conexión», or nothing for a card here. */
export function machineChip(card: AgentCard, machines: MachineRow[], now = Date.now()): { text: string; quiet: boolean } | null {
  if (!card.machineId) return null;
  const name = machines.find((m) => m.id === card.machineId)?.name ?? 'otra máquina';
  if (card.remotePaused) return { text: `${name} sin conexión`, quiet: true };
  const running = card.terminalId !== null && ['planning', 'working', 'review'].includes(card.state);
  const seen = card.remoteSeenAt ? Date.parse(card.remoteSeenAt) : NaN;
  if (running && (Number.isNaN(seen) || now - seen > QUIET_CHIP_MS)) return { text: `${name} sin conexión`, quiet: true };
  return { text: `en ${name}`, quiet: false };
}

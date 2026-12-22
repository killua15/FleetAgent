import { useCallback, useEffect, useState } from "react";
import { invoke } from "../lib/invoke";
import { toastError } from "./ErrorOverlay";
import { useAccountMachines } from "../lib/accountMachines";
import { remoteMachine } from "../bridge/remote";
import { providerMeta, type Account } from "../types/account";
import type { AgentMachines } from "../types/cards";
import styles from "./AgentNotes.module.css";

/** Each machine's accounts, read from it over the bridge; `null` while
 * asking, a string when it didn't answer. */
type Remote = Account[] | string | null;

/**
 * Where an agent works (spec 11): this machine or another of the account,
 * and the account it uses on each — chosen once, remembered. Only shows when
 * the account has another machine.
 */
export function AgentMachinesField({ agentId }: { agentId: string }) {
  const machines = useAccountMachines();
  const [saved, setSaved] = useState<AgentMachines | null>(null);
  const [remote, setRemote] = useState<Record<string, Remote>>({});
  const [open, setOpen] = useState(false);

  useEffect(() => {
    invoke<AgentMachines>("agent_machines", { agentId })
      .then(setSaved)
      .catch(() => setSaved(null));
  }, [agentId]);

  const ask = useCallback((id: string) => {
    setRemote((prev) => ({ ...prev, [id]: null }));
    const machine = remoteMachine(id);
    machine
      .connect()
      .then(() => machine.call<Account[]>("list_accounts"))
      .then((accounts) => setRemote((prev) => ({ ...prev, [id]: accounts })))
      .catch(() => setRemote((prev) => ({ ...prev, [id]: "no contesta: ábrela y activa allí el acceso remoto" })));
  }, []);

  useEffect(() => {
    if (open) for (const m of machines) if (!(m.id in remote)) ask(m.id);
  }, [open, machines, remote, ask]);

  if (machines.length === 0 || !saved) return null;

  const save = (next: AgentMachines) =>
    invoke<AgentMachines>("save_agent_machines", { agentId, machines: next })
      .then(setSaved)
      .catch((e) => toastError(String(e)));
  const accountOn = (machineId: string) => saved.accounts.find((a) => a.machineId === machineId)?.accountId ?? "";
  const where = machines.find((m) => m.id === saved.defaultMachineId)?.name ?? "esta máquina";

  return (
    <div className={styles.notes}>
      <button className={styles.head} onClick={() => setOpen(!open)}>
        {open ? "▾" : "▸"} TRABAJA EN · {where}
      </button>
      {open && (
        <ul className={styles.list}>
          <li className={styles.item}>
            <span className={styles.scope}>por defecto</span>
            <select
              className={styles.text}
              value={saved.defaultMachineId ?? ""}
              onChange={(e) => save({ ...saved, defaultMachineId: e.target.value || null })}
              title="Dónde se abren sus tarjetas nuevas; cada tarjeta puede cambiarlo mientras espera"
            >
              <option value="">esta máquina</option>
              {machines.map((m) => (
                <option key={m.id} value={m.id} disabled={!accountOn(m.id)}>
                  {m.name}
                  {accountOn(m.id) ? "" : " (elige antes su cuenta)"}
                </option>
              ))}
            </select>
          </li>
          {machines.map((m) => {
            const accounts = remote[m.id];
            return (
              <li key={m.id} className={styles.item}>
                <span className={styles.scope}>cuenta en {m.name}</span>
                {typeof accounts === "string" ? (
                  <span className={styles.text} style={{ color: "var(--amber)" }}>
                    {accounts}{" "}
                    <button className={styles.remove} onClick={() => ask(m.id)}>
                      reintentar
                    </button>
                  </span>
                ) : (
                  <select
                    className={styles.text}
                    value={accountOn(m.id)}
                    disabled={accounts === null || accounts === undefined}
                    onChange={(e) => {
                      const others = saved.accounts.filter((a) => a.machineId !== m.id);
                      const accounts = e.target.value ? [...others, { machineId: m.id, accountId: e.target.value }] : others;
                      const defaultMachineId = !e.target.value && saved.defaultMachineId === m.id ? null : saved.defaultMachineId;
                      void save({ defaultMachineId, accounts });
                    }}
                  >
                    <option value="">{accounts ? "elige una cuenta…" : "preguntando…"}</option>
                    {(accounts ?? []).map((a) => (
                      <option key={a.id} value={a.id}>
                        {a.name} · {providerMeta(a.provider).name}
                      </option>
                    ))}
                  </select>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

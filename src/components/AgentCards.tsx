import { cardChip, waitingText } from "../lib/deps";
import { CardReview } from "./CardReview";
import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "../lib/invoke";
import { toastError } from "./ErrorOverlay";
import { useNavigation } from "../nav/NavigationProvider";
import type { AgentCard } from "../types/cards";
import type { TerminalInfo } from "../types/terminal";
import { machineChip, useAccountMachines } from "../lib/accountMachines";
import styles from "./AgentNotes.module.css";

/** An agent's board cards (spec 4): state, queue place, open, pause or
 * resume (the same actions the phone gets, spec 10), or forget. */
export function AgentCards({ agentId }: { agentId: string }) {
  const { navigate } = useNavigation();
  const [cards, setCards] = useState<AgentCard[]>([]);
  const [open, setOpen] = useState(true);
  const machines = useAccountMachines();

  const load = useCallback(() => {
    invoke<AgentCard[]>("list_agent_cards", { projectId: null, agentId })
      .then(setCards)
      .catch(() => setCards([]));
  }, [agentId]);

  useEffect(() => {
    load();
    const off = listen("agent-cards-changed", load);
    return () => {
      off.then((f) => f());
    };
  }, [load]);

  if (cards.length === 0) return null;
  const live = cards.filter((c) => c.state !== "done");

  return (
    <div className={styles.notes}>
      <button className={styles.head} onClick={() => setOpen(!open)}>
        {open ? "▾" : "▸"} TARJETAS · {live.length}
      </button>
      {open && (
        <ul className={styles.list}>
          {cards.map((c) => (
            <li key={c.id} className={styles.item}>
              <span
                className={styles.scope}
                style={c.asking ? { color: "var(--amber)" } : undefined}
                title={c.waiting ? waitingText(c.waiting) : undefined}
              >
                {cardChip(c)}
                {c.queuePosition ? ` ${c.queuePosition}.º` : ""}
                {(() => {
                  const chip = machineChip(c, machines);
                  return chip ? (
                    <span style={chip.quiet ? { color: "var(--amber)" } : { opacity: 0.7 }}> · {chip.text}</span>
                  ) : null;
                })()}
              </span>
              <span
                className={styles.text}
                role="button"
                tabIndex={0}
                style={{ cursor: "pointer" }}
                title={`${c.branch}${c.lastStatus ? ` · ${c.lastStatus}` : ""}${c.lastMessage ? `\n\nÚltimo mensaje: ${c.lastMessage.slice(0, 400)}` : ""}\n\nabrir su terminal`}
                onClick={() => {
                  // On another machine (spec 11): its terminal is there.
                  if (c.machineId) {
                    navigate("machines", {
                      peerId: c.machineId,
                      terminalId: c.terminalId?.startsWith("starting:") ? undefined : (c.terminalId ?? undefined),
                    });
                    return;
                  }
                  invoke<TerminalInfo>("open_agent_card", {
                    cardId: c.id,
                    cols: 80,
                    rows: 24,
                  })
                    .then((info) =>
                      navigate("terminals", { focusTerminalId: info.id }),
                    )
                    .catch((e) => toastError(String(e)));
                }}
              >
                {c.key} · {c.title}
              </span>
              <span style={{ display: "flex" }}>
                {machines.length > 0 && c.terminalId === null && c.state !== "done" && (
                  <select
                    className={styles.remove}
                    title="Trabajar en…: la máquina donde se abrirá (la cuenta de cada máquina se elige en la ficha)"
                    value={c.machineId ?? ""}
                    onChange={(e) =>
                      invoke("set_agent_card_machine", { cardId: c.id, machineId: e.target.value || null }).catch((err) =>
                        toastError(String(err)),
                      )
                    }
                  >
                    <option value="">esta máquina</option>
                    {machines.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.name}
                      </option>
                    ))}
                  </select>
                )}
                {c.state === "paused" ? (
                  <button
                    className={styles.remove}
                    title="Reanudar: vuelve la primera a la cola y se abre en su conversación cuando haya hueco"
                    onClick={() =>
                      invoke("resume_agent_card", { cardId: c.id }).catch((e) =>
                        toastError(String(e)),
                      )
                    }
                  >
                    ▶
                  </button>
                ) : (
                  c.state !== "done" && (
                    <button
                      className={styles.remove}
                      title="Pausar: cierra su terminal y guarda la conversación; la tarea pasa a pausa si estaba en marcha"
                      onClick={() =>
                        invoke("pause_agent_card", { cardId: c.id }).catch(
                          (e) => toastError(String(e)),
                        )
                      }
                    >
                      ⏸
                    </button>
                  )
                )}
                <button
                  className={styles.remove}
                  title="Olvidar la tarjeta (no cambia nada en el gestor, la rama ni el worktree)"
                  onClick={() =>
                    invoke("remove_agent_card", { cardId: c.id }).catch((e) =>
                      toastError(String(e)),
                    )
                  }
                >
                  ×
                </button>
              </span>
              {(c.state === "review" || c.mrNumber !== null) &&
                c.state !== "done" && (
                  <div style={{ gridColumn: "1 / -1" }}>
                    <CardReview card={c} />
                  </div>
                )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

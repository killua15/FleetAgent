import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "../lib/invoke";
import { toastError, toastSuccess } from "./ErrorOverlay";
import { Button } from "./ui/button";
import { useNavigation } from "../nav/NavigationProvider";
import type { Agent, ChiefProposal } from "../types/agent";
import type { AgentCard } from "../types/cards";
import { proposalLine, summarize } from "../lib/chiefSummary";
import type { TerminalInfo } from "../types/terminal";
import styles from "./AgentNotes.module.css";

/**
 * The chief (spec 12): talk to it, see the work per agent, and decide the
 * split it proposes. Nothing it proposes moves until approved here.
 */
export function ChiefPanel({ chief, agents }: { chief: Agent; agents: Agent[] }) {
  const { navigate } = useNavigation();
  const [cards, setCards] = useState<AgentCard[]>([]);
  const [proposals, setProposals] = useState<ChiefProposal[]>([]);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    invoke<AgentCard[]>("list_agent_cards", { projectId: null, agentId: null })
      .then(setCards)
      .catch(() => setCards([]));
    invoke<ChiefProposal[]>("chief_proposals")
      .then((p) => {
        setProposals(p);
        setChosen(new Set(p.map((x) => x.id)));
      })
      .catch(() => setProposals([]));
  }, []);

  useEffect(() => {
    load();
    const offs = [listen("chief-proposals-changed", load), listen("agent-cards-changed", load)];
    return () => {
      for (const off of offs) off.then((f) => f());
    };
  }, [load]);

  const rows = useMemo(() => summarize(agents, chief, cards), [agents, chief, cards]);

  const decide = (approveChosen: boolean) => {
    const approve = approveChosen ? proposals.filter((p) => chosen.has(p.id)).map((p) => p.id) : [];
    const reject = proposals.filter((p) => !approve.includes(p.id)).map((p) => p.id);
    setBusy(true);
    invoke<{ approved: string[]; rejected: string[]; stale: string[] }>("decide_chief_proposals", { approve, reject })
      .then((d) => {
        if (d.stale.length) toastError(`No se pudo hacer: ${d.stale.join(" · ")}`);
      })
      .catch((e) => toastError(String(e)))
      .finally(() => {
        setBusy(false);
        load();
      });
  };

  return (
    <div className={styles.notes}>
      <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
        <Button
          size="sm"
          disabled={!chief.accountId}
          onClick={() =>
            invoke<TerminalInfo>("open_chief", { cols: 100, rows: 30 })
              .then((info) => navigate("terminals", { focusTerminalId: info.id }))
              .catch((e) => toastError(String(e)))
          }
        >
          Hablar con {chief.name}
        </Button>
        <span className={styles.scope}>Te propone el reparto; nada se mueve hasta que lo apruebas aquí.</span>
      </div>
      <ul className={styles.list}>
        {rows.map(({ agent, counts, asking }) => (
          <li key={agent.id} className={styles.item}>
            <span className={styles.scope} style={{ color: agent.color }}>
              {agent.name}
            </span>
            <span className={styles.text}>
              {counts.length ? counts.map((c) => `${c.n} ${c.label}`).join(" · ") : "sin tarjetas"}
              {asking > 0 && <span style={{ color: "var(--amber)" }}> · {asking} pregunta(s) para ti</span>}
            </span>
          </li>
        ))}
      </ul>
      {proposals.length > 0 && (
        <>
          <span className={styles.head}>PROPUESTA · {proposals.length}</span>
          <ul className={styles.list}>
            {proposals.map((p) => (
              <li key={p.id} className={styles.item}>
                <input
                  type="checkbox"
                  checked={chosen.has(p.id)}
                  onChange={(e) =>
                    setChosen((prev) => {
                      const next = new Set(prev);
                      if (e.target.checked) next.add(p.id);
                      else next.delete(p.id);
                      return next;
                    })
                  }
                />
                <span className={styles.text} title={p.reason}>
                  {(() => {
                    const line = proposalLine(p);
                    return (
                      <>
                        {line.lead} {line.who && <b>{line.who}</b>}
                        {line.after && <span style={{ color: "var(--amber)" }}> · {line.after}</span>}
                      </>
                    );
                  })()}
                  {p.reason ? <span className={styles.scope}> — {p.kind === "skip" ? `parece hecha o no es para un agente: ${p.reason}` : p.reason}</span> : null}
                </span>
                {p.kind === "assign" && (
                  <button
                    className={styles.remove}
                    title="📌 Siempre así: crea una regla para que las tareas con esta etiqueta (o lista) vayan solas a este agente"
                    onClick={() =>
                      invoke<{ matchKind: string; matchValue: string }>("learn_agent_route", { proposalId: p.id })
                        .then((r) => toastSuccess(`Regla creada: ${r.matchKind === "tag" ? "#" + r.matchValue : r.matchValue} → ${p.agentName}`))
                        .catch((e) => toastError(String(e)))
                    }
                  >
                    📌
                  </button>
                )}
              </li>
            ))}
          </ul>
          <div style={{ display: "flex", gap: 8 }}>
            <Button size="sm" disabled={busy || chosen.size === 0} onClick={() => decide(true)}>
              Aprobar las marcadas (el resto se rechaza; «no asignar» aprobado = entendido)
            </Button>
            <Button size="sm" variant="outline" disabled={busy} onClick={() => decide(false)}>
              Rechazar todo
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

import type { Agent, ChiefProposal } from "../types/agent";
import type { AgentCard, CardState } from "../types/cards";

const SHOWN: { state: CardState; label: string }[] = [
  { state: "planning", label: "planificando" },
  { state: "working", label: "trabajando" },
  { state: "review", label: "en revisión" },
  { state: "paused", label: "en pausa" },
  { state: "queued", label: "en cola" },
];

/** How many cards each agent has in each state, for the agents `sees`. */
export function summarize(agents: Agent[], chief: Agent, cards: AgentCard[]) {
  return agents
    .filter((a) => a.kind !== "chief" && (chief.sees === null || chief.sees.includes(a.id)))
    .map((a) => {
      const mine = cards.filter((c) => c.agentId === a.id);
      const counts = SHOWN.map(({ state, label }) => ({ label, n: mine.filter((c) => c.state === state).length })).filter((x) => x.n > 0);
      return { agent: a, counts, asking: mine.filter((c) => c.asking).length };
    });
}


/** How a proposal reads: what happens to the task, and to whom. */
export function proposalLine(p: ChiefProposal): { lead: string; who: string; after: string } {
  const task = `${p.projectName} · ${p.taskKey} «${p.taskTitle}»`;
  switch (p.kind) {
    case "skip":
      return { lead: `no asignar ${task}`, who: "", after: "" };
    case "reassign":
      return { lead: `mover ${task} →`, who: p.agentName, after: "" };
    case "stage":
      return { lead: `siguiente etapa: ${task} →`, who: p.agentName, after: p.baseBranch ? `sobre ${p.baseBranch}` : "" };
    default:
      return { lead: `${task} →`, who: p.agentName, after: p.then.length ? `luego: ${p.then.join(" → ")}` : "" };
  }
}

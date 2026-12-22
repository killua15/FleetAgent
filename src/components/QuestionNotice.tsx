import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "../lib/invoke";
import { toastError } from "./ErrorOverlay";
import type { AppNotification } from "../types/notification";
import type { AgentQuestion } from "../types/questions";
import styles from "./NotificationsPanel.module.css";

/**
 * A question an agent asked with `AskUserQuestion` (spec 5), answered right
 * in the notification: a button per option, or your own words. The answer
 * goes back to the agent's waiting hook — nobody types into its terminal.
 * Once the hook stopped waiting (30 min), the question is in the terminal.
 */
export function QuestionNotice({
  n,
  ago,
  onRead,
  onOpenTerminal,
}: {
  n: AppNotification;
  ago: string;
  onRead: () => void;
  onOpenTerminal: (terminalId: string) => void;
}) {
  const [q, setQ] = useState<AgentQuestion | null>(null);
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [sending, setSending] = useState(false);
  const id = n.target?.id;

  const load = useCallback(() => {
    if (!id) return;
    invoke<AgentQuestion>("get_agent_question", { id })
      .then(setQ)
      .catch(() => setQ(null));
  }, [id]);

  useEffect(() => {
    load();
    const off = listen("agent-questions-changed", load);
    return () => {
      off.then((f) => f());
    };
  }, [load]);

  const answerOf = (question: string) =>
    typed[question]?.trim()
      ? typed[question].trim()
      : (picked[question] ?? []).join(", ");
  const complete =
    q?.questions.every((item) => answerOf(item.question).length > 0) ?? false;

  const toggle = (question: string, label: string, multi: boolean) =>
    setPicked((p) => {
      const now = p[question] ?? [];
      const next = multi
        ? now.includes(label)
          ? now.filter((l) => l !== label)
          : [...now, label]
        : [label];
      return { ...p, [question]: next };
    });

  const send = () => {
    if (!q || !complete) return;
    setSending(true);
    const answers = Object.fromEntries(
      q.questions.map((item) => [item.question, answerOf(item.question)]),
    );
    invoke("answer_agent_question", { id: q.id, answers })
      .then(() => {
        onRead();
        load();
      })
      .catch((e) => {
        toastError(String(e));
        load();
      })
      .finally(() => setSending(false));
  };

  return (
    <div
      className={n.readAt ? styles.item : styles.itemUnread}
      style={{ cursor: "default" }}
    >
      <span className={styles.itemIcon}>?</span>
      <span className={styles.itemText}>
        <span className={styles.itemTitle}>{n.title}</span>
        {!q && <span className={styles.itemBodyPre}>{n.body}</span>}
        {q?.questions.map((item) => (
          <span key={item.question} className={styles.question}>
            <span className={styles.itemBodyPre}>{item.question}</span>
            {q.state === "pending" && (
              <>
                {(item.options ?? []).length > 0 && (
                  <span className={styles.questionOptions}>
                    {(item.options ?? []).map((o) => (
                      <button
                        key={o.label}
                        className={
                          (picked[item.question] ?? []).includes(o.label)
                            ? styles.optionOn
                            : styles.option
                        }
                        title={o.description}
                        onClick={() =>
                          toggle(
                            item.question,
                            o.label,
                            Boolean(item.multiSelect),
                          )
                        }
                      >
                        {o.label}
                      </button>
                    ))}
                  </span>
                )}
                <input
                  className={styles.questionInput}
                  placeholder={
                    (item.options ?? []).length > 0
                      ? "u otra respuesta…"
                      : "tu respuesta…"
                  }
                  value={typed[item.question] ?? ""}
                  onChange={(e) =>
                    setTyped((t) => ({ ...t, [item.question]: e.target.value }))
                  }
                  onKeyDown={(e) => e.key === "Enter" && complete && send()}
                />
              </>
            )}
            {q.state === "answered" && q.answers?.[item.question] && (
              <span className={styles.itemBody}>
                → {String(q.answers[item.question])}
                {q.answeredBy === "terminal" ? " (en el terminal)" : ""}
              </span>
            )}
          </span>
        ))}
        <span className={styles.itemActions}>
          {q?.state === "pending" && (
            <button
              className={styles.answer}
              disabled={!complete || sending}
              onClick={send}
            >
              {sending ? "enviando…" : "Responder"}
            </button>
          )}
          {q?.state === "answered" && (
            <span className={styles.itemBody}>Contestada</span>
          )}
          {q?.state === "expired" && (
            <span
              role="button"
              tabIndex={0}
              className={styles.itemAction}
              onClick={() => onOpenTerminal(q.terminalId)}
              onKeyDown={(e) =>
                e.key === "Enter" && onOpenTerminal(q.terminalId)
              }
            >
              Ya no espera aquí: abrir terminal
            </span>
          )}
          {q?.state === "cancelled" && (
            <span className={styles.itemBody}>El terminal se cerró</span>
          )}
        </span>
      </span>
      <span className={styles.itemAgo}>{ago}</span>
    </div>
  );
}

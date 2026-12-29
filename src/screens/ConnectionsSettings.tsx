import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { SettingsTabs } from '../components/SettingsTabs';
import { toastError, toastSuccess } from '../components/ErrorOverlay';
import { ConfirmDeleteDialog } from '../components/ConfirmDeleteDialog';
import { Button } from '../components/ui/button';
import { CHAT_META, DEFAULT_EVENTS, EVENT_LABEL, OPTIONAL, REPLY_NEEDS, YOURS, agentsCanRead, canReply, type ChatConnection, type ChatEvent, type ChatKind, type ChatMode, type FoundChat } from '../types/chat';
import shared from './TaskSettings.module.css';
import styles from './DocsSettings.module.css';

interface Form {
  id: string | null;
  kind: ChatKind;
  label: string;
  mode: ChatMode;
  secret: string;
  channelId: string;
  events: ChatEvent[];
  /** Kept as they were: the fields later stages add. */
  extra: Record<string, unknown>;
}

/**
 * Settings › Conexiones: Slack, Teams, Discord, Telegram and Google Chat.
 * What lands in Hangar's notifications also goes to each connection that
 * wants it, with this machine's name — even with the OS notifications off.
 * The secret goes to the keychain and never comes back to this form.
 */
export function ConnectionsSettings() {
  const [connections, setConnections] = useState<ChatConnection[]>([]);
  const [form, setForm] = useState<Form | null>(null);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState<string | null>(null);
  const [found, setFound] = useState<FoundChat[] | null>(null);

  const load = () =>
    invoke<ChatConnection[]>('list_chat_connections')
      .then(setConnections)
      .catch((e) => toastError(String(e)));

  useEffect(() => {
    void load();
    // A user linked from the chat.
    const off = listen('chat-connections-changed', () => void load());
    return () => {
      void off.then((f) => f());
    };
  }, []);

  const link = async (c: ChatConnection) => {
    try {
      await invoke('link_chat_connection', { id: c.id });
      toastSuccess(`Mensaje enviado a ${c.label}: responde «hangar» allí en los próximos 10 minutos.`);
    } catch (e) {
      toastError(String(e));
    }
  };
  const unlink = (c: ChatConnection) =>
    invoke('unlink_chat_connection', { id: c.id })
      .then(load)
      .catch((e) => toastError(String(e)));

  const startAdd = (kind: ChatKind) => {
    setFound(null);
    setForm({ id: null, kind, label: '', mode: CHAT_META[kind].modes[0], secret: '', channelId: '', events: [...DEFAULT_EVENTS], extra: {} });
  };
  const startEdit = (c: ChatConnection) => {
    setFound(null);
    const { mode, channelId, events, ...extra } = c.config;
    setForm({ id: c.id, kind: c.kind, label: c.label, mode, secret: '', channelId: channelId ?? '', events, extra });
  };

  const save = async () => {
    if (!form) return;
    setSaving(true);
    try {
      await invoke('save_chat_connection', {
        id: form.id,
        kind: form.kind,
        label: form.label,
        secret: form.secret || null,
        config: { ...form.extra, mode: form.mode, channelId: form.mode === 'bot' ? form.channelId.trim() || null : null, events: form.events },
        enabled: null,
      });
      setForm(null);
      await load();
    } catch (e) {
      toastError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const test = async (c: ChatConnection) => {
    setTesting(c.id);
    try {
      await invoke('test_chat_connection', { id: c.id });
    } catch (e) {
      toastError(String(e));
    } finally {
      setTesting(null);
    }
  };

  const toggle = (c: ChatConnection) =>
    invoke('set_chat_connection_enabled', { id: c.id, enabled: !c.enabled })
      .then(load)
      .catch((e) => toastError(String(e)));

  const remove = async (c: ChatConnection) => {
    await invoke('delete_chat_connection', { id: c.id });
    await load();
  };

  const detect = async () => {
    if (!form) return;
    try {
      const chats = await invoke<FoundChat[]>('discover_telegram_chat', { id: form.id, token: form.secret || null });
      setFound(chats);
      if (chats.length === 1) setForm({ ...form, channelId: chats[0].chatId, label: form.label || chats[0].title });
    } catch (e) {
      toastError(String(e));
    }
  };

  const meta = form ? CHAT_META[form.kind] : null;
  const toggleEvent = (event: ChatEvent) => setForm((f) => f && { ...f, events: f.events.includes(event) ? f.events.filter((e) => e !== event) : [...f.events, event] });

  return (
    <div className={shared.screen}>
      <SettingsTabs active="connections-settings" title="Conexiones" subtitle="los avisos de Hangar en tu chat" />

      <div className={shared.body}>
        <section className={shared.section}>
          <span className={shared.sectionTitle}>Chats</span>
          {connections.length === 0 && (
            <span className={shared.empty}>
              Ninguna todavía. Conecta un canal y los avisos de Hangar (aprobaciones, agentes que te esperan, Factory…) llegarán allí con el nombre de
              esta máquina, aunque tengas apagados los avisos del sistema.
            </span>
          )}
          {connections.map((c) => (
            <div key={c.id} className={shared.sourceRow}>
              <input type="checkbox" checked={c.enabled} onChange={() => void toggle(c)} title={c.enabled ? 'activada' : 'apagada'} />
              <span className={shared.sourceName}>{c.label}</span>
              <span className={shared.sourceKind}>
                {CHAT_META[c.kind]?.name ?? c.kind} · {c.config.mode === 'bot' ? 'bot' : 'webhook'}
              </span>
              {c.hasCredential ? <span className={shared.tokenTag}>secreto guardado</span> : <span className={shared.tokenMissing}>no se lee el secreto — vuelve a pegarlo</span>}
              <span className={styles.scope}>{c.config.events.map((e) => EVENT_LABEL[e] ?? e).join(', ') || 'ningún evento'}</span>
              {c.config.agents === true && <span className={shared.tokenTag}>agentes</span>}
              {c.canReply && c.config.replies === true && (
                <>
                  <span className={c.config.linkedUser ? shared.tokenTag : shared.tokenMissing}>
                    {c.config.linkedUser ? `responde ${String(c.config.linkedName ?? c.config.linkedUser)}` : 'nadie vinculado: no responde'}
                  </span>
                  {c.replyTrouble && <span className={shared.tokenMissing}>{c.replyTrouble}</span>}
                  {c.config.linkedUser ? (
                    <button className={shared.removeLink} onClick={() => void unlink(c)}>
                      desvincular
                    </button>
                  ) : (
                    <button className={shared.removeLink} onClick={() => void link(c)}>
                      vincular
                    </button>
                  )}
                </>
              )}
              <span className={shared.spacer} />
              <button className={shared.removeLink} disabled={testing === c.id} onClick={() => void test(c)}>
                {testing === c.id ? 'enviando…' : 'enviar prueba'}
              </button>
              <button className={shared.removeLink} onClick={() => startEdit(c)}>
                editar
              </button>
              <ConfirmDeleteDialog
                trigger={<button className={shared.removeLink}>borrar</button>}
                title={`¿Borrar «${c.label}»?`}
                description="Hangar deja de avisar en ese chat y borra su secreto del llavero. El webhook o el bot siguen existiendo en el servicio."
                confirmLabel="Borrar"
                cancelLabel="Cancelar"
                onConfirm={() => remove(c)}
              />
            </div>
          ))}

          {form === null || !meta ? (
            <div className={styles.providers}>
              {(Object.keys(CHAT_META) as ChatKind[]).map((kind) => (
                <div key={kind} className={styles.card}>
                  <div className={styles.cardHead}>
                    <span className={styles.cardName}>{CHAT_META[kind].name}</span>
                    <span className={shared.spacer} />
                    <Button size="sm" variant="outline" onClick={() => startAdd(kind)}>
                      + Conectar
                    </Button>
                  </div>
                  <span className={styles.cardSummary}>{CHAT_META[kind].summary}</span>
                  {CHAT_META[kind].limits && <span className={styles.limits}>{CHAT_META[kind].limits}</span>}
                </div>
              ))}
            </div>
          ) : (
            <div className={shared.form}>
              <span className={shared.formTitle}>{meta.name}</span>
              {meta.modes.length > 1 && (
                <div className={shared.formRow}>
                  {meta.modes.map((m) => (
                    <label key={m} className={styles.check}>
                      <input type="radio" checked={form.mode === m} onChange={() => setForm({ ...form, mode: m })} />
                      {m === 'webhook' ? 'webhook (lo más sencillo)' : 'bot'}
                    </label>
                  ))}
                </div>
              )}
              <ol className={styles.steps}>
                {(meta.steps[form.mode] ?? []).map((step) => (
                  <li key={step}>{step}</li>
                ))}
              </ol>
              <div className={shared.formRow}>
                <input className={shared.input} placeholder="nombre — p. ej. #equipo" value={form.label} onChange={(e) => setForm({ ...form, label: e.target.value })} />
                <input
                  className={shared.input}
                  type="password"
                  placeholder={form.id ? 'en blanco: se queda el guardado' : meta.secretPlaceholder[form.mode]}
                  value={form.secret}
                  onChange={(e) => setForm({ ...form, secret: e.target.value })}
                />
                {form.mode === 'bot' && (
                  <input className={shared.input} placeholder={meta.channelLabel} value={form.channelId} onChange={(e) => setForm({ ...form, channelId: e.target.value })} />
                )}
                {form.kind === 'telegram' && (
                  <Button size="sm" variant="outline" onClick={() => void detect()} disabled={!form.secret && !form.id}>
                    Detectar chat
                  </Button>
                )}
              </div>
              {found && found.length > 1 && (
                <div className={styles.projects}>
                  {found.map((chat) => (
                    <label key={chat.chatId} className={styles.check}>
                      <input type="radio" checked={form.channelId === chat.chatId} onChange={() => setForm({ ...form, channelId: chat.chatId, label: form.label || chat.title })} />
                      {chat.title} <code>{chat.chatId}</code>
                    </label>
                  ))}
                </div>
              )}
              <span className={shared.hint}>Lo tuyo — lo que provocaste tú:</span>
              <div className={styles.projects}>
                {YOURS.map((event) => (
                  <label key={event} className={styles.check}>
                    <input type="checkbox" checked={form.events.includes(event)} onChange={() => toggleEvent(event)} />
                    {EVENT_LABEL[event]}
                  </label>
                ))}
              </div>
              <span className={shared.hint}>Opcional — si no, se queda en la campana de Hangar:</span>
              <div className={styles.projects}>
                {OPTIONAL.map((event) => (
                  <label key={event} className={styles.check}>
                    <input type="checkbox" checked={form.events.includes(event)} onChange={() => toggleEvent(event)} />
                    {EVENT_LABEL[event]}
                  </label>
                ))}
              </div>
              {canReply(form.kind, form.mode) && (
                <>
                  <label className={styles.check}>
                    <input
                      type="checkbox"
                      checked={form.extra.replies === true}
                      onChange={(e) => setForm({ ...form, extra: { ...form.extra, replies: e.target.checked } })}
                    />
                    Permitir responder desde este chat: aprobar o denegar herramientas y contestar a un agente que espera
                  </label>
                  {form.extra.replies === true && (
                    <span className={shared.hint}>
                      Al guardar, pulsa «vincular»: Hangar escribe en el chat y solo quien responda «hangar» podrá decidir desde allí; los demás se
                      ignoran. {REPLY_NEEDS[form.kind]}
                    </span>
                  )}
                  {form.kind === 'telegram' && form.extra.replies === true && (
                    <>
                      <label className={styles.check}>
                        <input type="checkbox" checked={form.extra.topics === true} onChange={(e) => setForm({ ...form, extra: { ...form.extra, topics: e.target.checked } })} />
                        Un tema por agente y otro para este PC: cada agente escribe en el suyo, y en «🖥 este PC» hablas con su jefe y controlas Hangar
                      </label>
                      {form.extra.topics === true && (
                        <span className={shared.hint}>
                          Necesita un supergrupo con «Temas» activado y el bot como administrador con permiso «Gestionar temas»; el ID del chat empieza por
                          -100. Hangar crea los temas al vincular. Lo que escribas en «🖥 este PC» lo recibe el jefe de este PC; con varios PCs, usa un
                          bot por PC en el mismo grupo: cada Hangar atiende solo sus temas, y General no lo lee ninguno.
                        </span>
                      )}
                    </>
                  )}
                </>
              )}
              <label className={styles.check}>
                <input type="checkbox" checked={form.extra.agents === true} onChange={(e) => setForm({ ...form, extra: { ...form.extra, agents: e.target.checked } })} />
                Los agentes pueden usar este chat: publicar en él{agentsCanRead(form.kind, form.mode) ? ' y leer sus últimos mensajes' : ''}
              </label>
              {form.extra.agents === true && (
                <span className={shared.hint}>
                  Las terminales que abras a partir de ahora tendrán el MCP «hangar-chat» con list_chats, send_chat_message
                  {agentsCanRead(form.kind, form.mode) ? ' y read_chat_messages' : ''}. El agente nunca ve el token: Hangar lo lee del llavero al
                  enviar. Claude Code te pide permiso antes de cada publicación, salvo que lo autorices.
                </span>
              )}
              <span className={shared.hint}>
                El webhook o el token van al llavero de macOS, nunca a la base de datos. Cada aviso lleva el nombre de esta máquina; el mismo aviso no
                se repite antes de 2 minutos. La conexión es de esta máquina: en otra, se configura allí.
              </span>
              <div className={shared.formActions}>
                <Button size="sm" variant="outline" onClick={() => setForm(null)}>
                  cancelar
                </Button>
                <Button size="sm" disabled={saving || (!form.id && !form.secret.trim())} onClick={() => void save()}>
                  {saving ? 'guardando…' : form.id ? 'Guardar' : 'Conectar'}
                </Button>
              </div>
            </div>
          )}
        </section>
      </div>
    </div>
  );
}

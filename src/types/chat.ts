/** Chat connections — see `src-tauri/src/chat`. */

export type ChatKind = 'slack' | 'teams' | 'discord' | 'telegram' | 'google_chat';
export type ChatMode = 'webhook' | 'bot';
export type ChatEvent = 'approval' | 'agent' | 'auto' | 'pr' | 'task' | 'factory' | 'account';

export interface ChatConfig {
  mode: ChatMode;
  channelId?: string | null;
  events: ChatEvent[];
  [extra: string]: unknown;
}

export interface ChatConnection {
  id: string;
  kind: ChatKind;
  label: string;
  config: ChatConfig;
  enabled: boolean;
  /** The secret is in the keychain; it never comes back here. */
  hasCredential: boolean;
  createdAt: string;
  /** It can answer from the chat (Telegram, Slack and Discord bots). */
  canReply: boolean;
  /** Why it can't receive answers right now. */
  replyTrouble?: string | null;
}

/** Answering from the chat is possible for this kind and mode. */
export const canReply = (kind: ChatKind, mode: ChatMode) => kind === 'telegram' || ((kind === 'slack' || kind === 'discord') && mode === 'bot');

/** Agents can read this chat's history through the chat MCP. */
export const agentsCanRead = (kind: ChatKind, mode: ChatMode) => (kind === 'slack' || kind === 'discord') && mode === 'bot';

/** What each service needs, on top of sending, to receive answers. */
export const REPLY_NEEDS: Partial<Record<ChatKind, string>> = {
  slack: 'Añade a tu app los scopes reactions:read, reactions:write y channels:history (groups:history si el canal es privado) y reinstálala.',
  discord: 'En discord.com/developers → Bot, activa «Message Content Intent», y dale al bot permiso de leer el historial y añadir reacciones.',
  telegram: 'Solo una máquina puede leer cada bot: si lo usas desde otra, crea otro bot para esta.',
};

export interface FoundChat {
  chatId: string;
  title: string;
}

/** What reaches the chat, by who caused it (`chat::dispatch::category`). */
export const EVENT_LABEL: Record<ChatEvent, string> = {
  approval: 'permisos que te piden (y propuestas de un agente con el que hablas)',
  agent: 'respuestas a lo que escribiste, aquí o en Hangar',
  auto: 'agentes trabajando solos (rondas, propuestas del jefe, «X hizo…»)',
  pr: 'PRs y MRs',
  task: 'tareas del tracker',
  factory: 'Factory',
  account: 'cuentas (límites y gasto)',
};

/** Yours: on by default. The rest stays in Hangar's bell unless turned on. */
export const YOURS: ChatEvent[] = ['approval', 'agent'];
export const OPTIONAL: ChatEvent[] = ['auto', 'pr', 'task', 'factory', 'account'];

export const DEFAULT_EVENTS: ChatEvent[] = [...YOURS];

export interface ChatMeta {
  name: string;
  summary: string;
  modes: ChatMode[];
  /** How to get the webhook or token, per mode. */
  steps: Partial<Record<ChatMode, string[]>>;
  secretPlaceholder: Partial<Record<ChatMode, string>>;
  /** What the channel field asks for, in bot mode. */
  channelLabel?: string;
  /** Why it only announces, when it does. */
  limits?: string;
}

export const CHAT_META: Record<ChatKind, ChatMeta> = {
  slack: {
    name: 'Slack',
    summary: 'Los avisos en un canal, con un webhook o con un bot.',
    modes: ['webhook', 'bot'],
    steps: {
      webhook: ['api.slack.com/apps → Create New App → From scratch.', 'Incoming Webhooks → actívalo → Add New Webhook to Workspace → elige el canal.', 'Copia la URL (https://hooks.slack.com/…) y pégala aquí.'],
      bot: ['En tu app: OAuth & Permissions → Bot Token Scopes → chat:write.', 'Install to Workspace y copia el Bot User OAuth Token (xoxb-…).', 'Invita al bot al canal (/invite @tu-app) y pega aquí el id del canal (C0123…).'],
    },
    secretPlaceholder: { webhook: 'https://hooks.slack.com/services/…', bot: 'xoxb-…' },
    channelLabel: 'id del canal (C0123…)',
  },
  teams: {
    name: 'Microsoft Teams',
    summary: 'Los avisos en un canal, con un flujo de Workflows.',
    modes: ['webhook'],
    steps: {
      webhook: ['En el canal: ⋯ → Workflows.', '«Publicar en un canal cuando se reciba una solicitud de webhook» (Post to a channel when a webhook request is received).', 'Termina el asistente y copia la URL HTTP que te da; pégala aquí.'],
    },
    secretPlaceholder: { webhook: 'https://…logic.azure.com/workflows/…' },
    limits: 'Solo avisos: responder desde Teams necesita un bot en Azure con una dirección pública.',
  },
  discord: {
    name: 'Discord',
    summary: 'Los avisos en un canal, con un webhook o con un bot.',
    modes: ['webhook', 'bot'],
    steps: {
      webhook: ['En el canal: Editar canal → Integraciones → Webhooks → Nuevo webhook.', 'Copiar URL del webhook y pégala aquí.'],
      bot: ['discord.com/developers → New Application → Bot → Reset Token y cópialo.', 'Invítalo a tu servidor con permiso de enviar mensajes.', 'Con el modo desarrollador activado: clic derecho en el canal → Copiar ID; pégalo aquí.'],
    },
    secretPlaceholder: { webhook: 'https://discord.com/api/webhooks/…', bot: 'token del bot' },
    channelLabel: 'id del canal (un número)',
  },
  telegram: {
    name: 'Telegram',
    summary: 'Los avisos en un chat o grupo, con un bot tuyo.',
    modes: ['bot'],
    steps: {
      bot: ['Habla con @BotFather → /newbot y copia el token (123456:ABC…).', 'Abre tu bot (o añádelo a un grupo) y escríbele cualquier cosa.', 'Pega aquí el token y pulsa «Detectar chat».'],
    },
    secretPlaceholder: { bot: '123456:ABC…' },
    channelLabel: 'id del chat',
  },
  google_chat: {
    name: 'Google Chat',
    summary: 'Los avisos en un espacio, con un webhook.',
    modes: ['webhook'],
    steps: {
      webhook: ['En el espacio: nombre del espacio → Apps e integraciones → Webhooks → Añadir webhook.', 'Copia la URL (https://chat.googleapis.com/v1/spaces/…) y pégala aquí.'],
    },
    secretPlaceholder: { webhook: 'https://chat.googleapis.com/v1/spaces/…' },
    limits: 'Solo avisos: responder desde Google Chat necesita una app de Chat en Google Cloud con una dirección pública.',
  },
};

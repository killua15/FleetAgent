import { invoke } from '../lib/invoke';
import { supabase } from '../lib/supabase';
import type { RealtimeChannel } from '@supabase/supabase-js';
import { syncMachines } from './machines';
import { subscribeWithRetry } from './channel';

/** El sobre. Nada más viaja en claro — ver `MOBILE_BRIDGE_TRD.md` §4. */
export interface Envelope {
  v: number;
  id: string;
  kind: 'hello' | 'invoke' | 'result' | 'error' | 'event';
  nonce: string;
  payload: string;
  /** Only between the account's own machines — see `bridge/peers.rs`. */
  from?: string;
  to?: string;
}

/** Lo que Rust dice que hay que hacer con un mensaje entrante. */
type Decision =
  | { action: 'invoke'; id: string; name: string; args: unknown; peer?: string }
  | { action: 'reply'; envelope: Envelope }
  | { action: 'ignore' }
  | { action: 'refreshPeers' };

/** At most one re-read of the account's machines this often, however many
 * unknown senders knock: an unknown sender must not make this machine hammer
 * Supabase. */
const PEER_REFRESH_COOLDOWN_MS = 10_000;

/** Los eventos de Hangar que el móvil recibe.
 *
 * `oauth-callback` no está y no puede estar: es local del escritorio y lleva un
 * código de autorización. */
const FORWARDED_EVENTS = [
  'terminal-state',
  'terminal-accounts-updated',
  'session-status',
  'session-ended',
  'session-output',
  'terminal-tail',
  'permission-request',
  'pr-comments-found',
  'queue-updated',
  // Agents (spec 10). The three `*-changed` carry nothing: the phone asks for
  // `agent_board_remote` again. `agent-question` carries the question the
  // moment it is asked, so it can be answered without the 30-minute wait.
  'agent-cards-changed',
  'agent-questions-changed',
  'agent-deps-changed',
  'agent-question',
  // Raw PTY bytes. Rust addresses each one to the machine that attached that
  // terminal and never to the phone (`bridge_event`), so listing it here does
  // not widen what the phone gets.
  'remote-terminal-output',
] as const;

/**
 * El puente, desde el lado del webview.
 *
 * **Esto es una tubería tonta y tiene que seguir siéndolo.** No sabe qué
 * transporta: recibe un sobre, se lo da a Rust, y hace lo que Rust le diga. El
 * cifrado, la lista blanca y el permiso están en Rust, del otro lado de un
 * `invoke`, porque el webview es la parte del sistema que un día ejecutará algo
 * que no escribimos nosotros.
 *
 * Vive aquí y no en Rust por una razón práctica: **no hay SDK de Supabase para
 * Rust y sí para JavaScript**, y ya está instalado. Escribir un cliente de
 * canales Phoenix en Rust serían días para reimplementar lo que el proyecto ya
 * tiene. El precio es que el puente solo vive mientras Hangar esté abierto —
 * aceptable, porque los agentes tampoco corren con la app cerrada.
 */
export class Bridge {
  private channel: RealtimeChannel | null = null;
  private lastPeerRefresh = 0;
  /** Outgoing events, one after another. The listeners below are async, and
   * without this two terminal-output slices sealed concurrently could be
   * published in the wrong order and garble the remote screen. */
  private outbox: Promise<void> = Promise.resolve();
  private unlisteners: Array<() => void> = [];

  async start(machineId: string): Promise<void> {
    if (this.channel) return;

    // `private: true` es lo que hace que Supabase consulte las políticas de
    // `realtime.messages` antes de dejar entrar. Sin esto el canal es público y
    // RLS se salta entero: cualquiera que averiguase el `machine_id` podría
    // suscribirse. El cifrado protege el contenido; esto protege el acceso.
    // Espera a estar suscrito de verdad, reintentando un join fallido: un
    // broadcast que llega antes **se pierde y no se reintenta** (es justo el
    // hueco del emparejamiento), y un Realtime que se despierta rechaza los
    // primeros joins. Cada intento fallido se retira del cliente, para que el
    // siguiente no choque contra su propio tema.
    this.channel = await subscribeWithRetry(
      () => {
        const channel = supabase.channel(`hangar:${machineId}`, { config: { private: true, broadcast: { self: false } } });
        channel.on('broadcast', { event: 'msg' }, ({ payload }) => {
          void this.handle(payload as Envelope);
        });
        return channel;
      },
      { label: 'el canal del puente no se pudo abrir' },
    );
    await this.forwardEvents();
  }

  async stop(): Promise<void> {
    for (const off of this.unlisteners) off();
    this.unlisteners = [];
    if (this.channel) {
      await supabase.removeChannel(this.channel);
      this.channel = null;
    }
  }

  /** Un mensaje entrante, de principio a fin. */
  private async handle(envelope: Envelope, retried = false): Promise<void> {
    let decision: Decision;
    try {
      decision = await invoke<Decision>('bridge_receive', { envelope });
    } catch {
      // Rust rechazó el sobre antes de descifrarlo. No hay a quién contestar de
      // forma segura, así que se descarta en silencio: responder a un mensaje
      // que no se pudo autenticar es contestarle a cualquiera.
      return;
    }

    if (decision.action === 'refreshPeers') {
      // A machine this one has no key for: maybe it only just published it.
      // Re-read once (rate-limited) and try again; still unknown means ignored.
      if (retried || Date.now() - this.lastPeerRefresh < PEER_REFRESH_COOLDOWN_MS) return;
      this.lastPeerRefresh = Date.now();
      try {
        await syncMachines();
      } catch {
        return;
      }
      await this.handle(envelope, true);
      return;
    }
    if (decision.action === 'ignore') return;
    if (decision.action === 'reply') {
      await this.publish(decision.envelope);
      return;
    }

    // El `invoke` de Tauri acepta el nombre como cadena, así que aquí no hay
    // tabla de despacho: **por esto un comando nuevo de Hangar llega al móvil
    // añadiendo una línea a `allowlist.json`**, sin tocar este fichero.
    try {
      const data = await invoke<unknown>(decision.name, (decision.args ?? {}) as Record<string, unknown>);
      await this.publish(await invoke<Envelope>('bridge_reply', { id: decision.id, ok: true, data, peer: decision.peer ?? null }));
    } catch (e) {
      // El error del comando es lo único útil que hay: viaja tal cual.
      await this.publish(await invoke<Envelope>('bridge_reply', { id: decision.id, ok: false, data: String(e), peer: decision.peer ?? null }));
    }
  }

  /** Los eventos que ya mueven la interfaz del escritorio, reenviados. */
  private async forwardEvents(): Promise<void> {
    const { listen } = await import('@tauri-apps/api/event');

    for (const name of FORWARDED_EVENTS) {
      const unlisten = await listen(name, (event) => {
        // One envelope per recipient (the phone, each connected machine), each
        // sealed with its own key — and in the order the events happened.
        this.outbox = this.outbox
          .then(async () => {
            const envelopes = await invoke<Envelope[]>('bridge_event', { name, data: event.payload });
            for (const envelope of envelopes) await this.publish(envelope);
          })
          .catch(() => {});
      });
      this.unlisteners.push(unlisten);
    }
  }

  private async publish(envelope: Envelope): Promise<void> {
    await this.channel?.send({ type: 'broadcast', event: 'msg', payload: envelope });
  }
}

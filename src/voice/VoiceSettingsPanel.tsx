/** Settings → Voz: whether dictation can run on this Mac, and how it behaves. */

import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '../lib/invoke';
import { toastError } from '../components/ErrorOverlay';
import { Button } from '../components/ui/button';
import { Checkbox } from '../components/ui/checkbox';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import type { BubbleStatus, VoiceSendMode, WakeStatus, VoiceSettings, VoiceStatus } from '../types/voice';
import { shortcutFromEvent, shortcutLabel } from './bubble/view';
import { publishEnabled } from './voiceStore';
import styles from '../screens/GeneralSettings.module.css';

const LANGUAGES = [
  { id: 'es', label: 'Español' },
  { id: 'en', label: 'English' },
  { id: 'pt', label: 'Português' },
  { id: 'auto', label: 'Detectar (menos fiable en frases cortas)' },
];

const SEND_MODES: { id: VoiceSendMode; label: string; blurb: string }[] = [
  { id: 'countdown', label: 'Escribe y envía con margen', blurb: 'Enseña el texto un momento; Esc lo cancela, Enter lo envía ya.' },
  { id: 'instant', label: 'Escribe y envía', blurb: 'Sin margen: Enter en cuanto llega la transcripción.' },
  { id: 'insertOnly', label: 'Solo escribe', blurb: 'Deja el texto en el prompt; el Enter lo pulsas tú.' },
];

export function VoiceSettingsPanel() {
  const [settings, setSettings] = useState<VoiceSettings | null>(null);
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [bubble, setBubble] = useState<BubbleStatus | null>(null);
  const [wake, setWake] = useState<WakeStatus | null>(null);
  const [checking, setChecking] = useState(false);

  const refreshStatus = () => {
    setChecking(true);
    invoke<VoiceStatus>('voice_status')
      .then(setStatus)
      .catch((e) => toastError(String(e)))
      .finally(() => setChecking(false));
  };

  useEffect(() => {
    invoke<VoiceSettings>('get_voice_settings')
      .then(setSettings)
      .catch((e) => toastError(String(e)));
    refreshStatus();
    const refreshBubble = () => {
      invoke<BubbleStatus>('voice_bubble_status')
        .then(setBubble)
        .catch(() => {});
    };
    refreshBubble();
    // The shortcut is registered in the background, after the setting is saved.
    const off = listen('voice-bubble-shortcut', refreshBubble);
    invoke<WakeStatus>('voice_wake_status')
      .then(setWake)
      .catch(() => {});
    const offWake = listen<WakeStatus>('voice-wake-status', (e) => setWake(e.payload));
    return () => {
      off.then((f) => f());
      offWake.then((f) => f());
    };
  }, []);

  const save = async (patch: Partial<VoiceSettings>) => {
    if (!settings) return;
    const next = { ...settings, ...patch };
    // Optimistic, so a select doesn't jump back while the backend confirms.
    setSettings(next);
    try {
      const saved = await invoke<VoiceSettings>('set_voice_settings', { settings: next });
      setSettings(saved);
      publishEnabled(saved.enabled);
      if ('modelPath' in patch || 'vadModelPath' in patch) refreshStatus();
    } catch (e) {
      toastError(String(e));
    }
  };

  if (!settings) return null;

  return (
    <>
      <section className={styles.section}>
        <span className={styles.sectionLabel}>DICTADO POR VOZ</span>
        <span className={styles.hint}>
          Pulsa <strong>⌥Space</strong> (o 🎙 Dictar en Terminales), habla, y vuelve a pulsar. Whisper transcribe en este Mac — el
          audio no sale de él — y el texto se escribe en la terminal enfocada, o en todas las que marques con 🎙.
        </span>
        <div className={styles.notifList}>
          <label className={styles.notifRow}>
            <Checkbox checked={settings.enabled} onCheckedChange={(v) => save({ enabled: v === true })} />
            <span className={styles.notifInfo}>
              <span className={styles.notifLabel}>Activar dictado</span>
              <span className={styles.notifDescription}>Apagado, ⌥Space vuelve a escribir lo que escribía y los botones 🎙 desaparecen.</span>
            </span>
          </label>
        </div>
      </section>

      {bubble?.supported && (
        <section className={styles.section}>
          <span className={styles.sectionLabel}>BURBUJA EN LA BARRA DE MENÚS</span>
          <span className={styles.hint}>
            Pulsa <strong>{shortcutLabel(settings.bubbleShortcut)}</strong> desde cualquier app, también a pantalla completa: salen las
            terminales del layout central numeradas. Elige con 1–9, 0 para todas o un clic, y habla. Al callarte se transcribe y tienes 3
            segundos para cancelar. El micrófono solo se abre al elegir (o al pulsar el atajo, si
            solo hay una terminal).
          </span>
          <div className={styles.notifList}>
            <label className={styles.notifRow}>
              <Checkbox checked={settings.bubbleEnabled} onCheckedChange={(v) => save({ bubbleEnabled: v === true })} />
              <span className={styles.notifInfo}>
                <span className={styles.notifLabel}>Activar el atajo global</span>
                <span className={styles.notifDescription}>Mientras la burbuja está abierta, Esc y los números que enseña van a ella.</span>
              </span>
            </label>
            <ShortcutField value={settings.bubbleShortcut} onSave={(bubbleShortcut) => save({ bubbleShortcut })} />
            <label className={styles.notifRow}>
              <Checkbox checked={settings.speakReplies} onCheckedChange={(v) => save({ speakReplies: v === true })} />
              <span className={styles.notifInfo}>
                <span className={styles.notifLabel}>Hangar habla</span>
                <span className={styles.notifDescription}>«Aquí estoy», «Enviado», «Cancelado»… con la voz de Dora. Se calla en cuanto se abre el micrófono.</span>
              </span>
            </label>
            <label className={styles.notifRow}>
              <Checkbox checked={settings.announceFinished} onCheckedChange={(v) => save({ announceFinished: v === true })} />
              <span className={styles.notifInfo}>
                <span className={styles.notifLabel}>Avisar cuando termine</span>
                <span className={styles.notifDescription}>
                  Cuando una terminal a la que enviaste algo acaba su turno, la burbuja lo dice 4 segundos («La tres ha terminado»), sin
                  quitarte ninguna tecla. Una vez por envío.
                </span>
              </span>
            </label>
            {settings.enabled && settings.bubbleEnabled && (
              <StatusLine
                ok={bubble.registered}
                label="Atajo"
                detail={bubble.registered ? `${shortcutLabel(settings.bubbleShortcut)} está activo` : (bubble.error ?? 'todavía no está activo')}
              />
            )}
          </div>
        </section>
      )}

      {bubble?.supported && (
        <section className={styles.section}>
          <span className={styles.sectionLabel}>LLAMAR A HANGAR CON LA VOZ · BETA</span>
          <span className={styles.hint}>
            Di <strong>«Hangar, ¿estás ahí?»</strong> y se abre la burbuja, como con {shortcutLabel(settings.bubbleShortcut)}. Mientras esté
            activado, el micrófono queda abierto y macOS muestra el punto naranja. Se reconoce en este Mac, sin guardar nada de lo que oye.
            Con tu voz acertó 7 de 7 cerca y 6 de 7 a dos metros, pero con un vídeo o música fuerte de fondo puede no oírte: ahí usa el
            atajo. Se pausa solo con la pantalla bloqueada, con un micrófono Bluetooth o si otra app usa el micrófono.
          </span>
          <div className={styles.notifList}>
            <label className={styles.notifRow}>
              <Checkbox checked={settings.wakeEnabled} onCheckedChange={(v) => save({ wakeEnabled: v === true })} />
              <span className={styles.notifInfo}>
                <span className={styles.notifLabel}>Escuchar «Hangar, ¿estás ahí?»</span>
                <span className={styles.notifDescription}>La primera vez descarga el reconocedor en español (39 MB).</span>
              </span>
            </label>
            {settings.wakeEnabled && wake && <WakeLine wake={wake} onInstall={() => invoke('voice_wake_install').catch((e) => toastError(String(e)))} />}
            <label className={styles.notifRow}>
              <Checkbox checked={settings.chooseByVoice} onCheckedChange={(v) => save({ chooseByVoice: v === true })} />
              <span className={styles.notifInfo}>
                <span className={styles.notifLabel}>Elegir terminal hablando</span>
                <span className={styles.notifDescription}>
                  Con la lista abierta, di «la 3», «todas» o «cancela»; Dora repite lo que entendió antes de abrir el dictado. Usa el mismo
                  reconocedor, así que necesita la descarga de arriba. Solo admite números de la lista, y si duda no elige.
                </span>
              </span>
            </label>
          </div>
        </section>
      )}

      <section className={styles.section}>
        <span className={styles.sectionLabel}>ESTADO</span>
        <div className={styles.notifList}>
          <StatusLine ok={!!status?.binary} label="whisper-server" detail={status?.binary ?? 'no encontrado — brew install whisper-cpp'} />
          <StatusLine ok={!!status?.modelFound} label="Modelo" detail={status?.modelFound ? settings.modelPath : `no está en ${settings.modelPath}`} />
          <StatusLine
            ok={!!status?.vadFound}
            warnOnly
            label="Detector de voz (VAD)"
            detail={status?.vadFound ? settings.vadModelPath : 'sin él, Whisper a veces inventa frases sobre el silencio'}
          />
          <span className={styles.updateHint}>
            {status?.engineRunning ? 'El servidor de Whisper está cargado.' : 'El servidor arranca con el primer dictado y se apaga tras 10 minutos sin uso.'}{' '}
            La primera vez, macOS pedirá permiso para usar el micrófono.
          </span>
          <div>
            <Button size="sm" variant="outline" onClick={refreshStatus} disabled={checking}>
              {checking ? 'Comprobando…' : 'Volver a comprobar'}
            </Button>
          </div>
        </div>
      </section>

      <section className={styles.section}>
        <span className={styles.sectionLabel}>AL TERMINAR DE HABLAR</span>
        <div className={styles.notifList}>
          <div className={styles.modeRow}>
            {SEND_MODES.map((option) => (
              <button key={option.id} className={settings.sendMode === option.id ? styles.modeActive : styles.mode} onClick={() => save({ sendMode: option.id })}>
                <span className={styles.modeLabel}>{option.label}</span>
                <span className={styles.modeBlurb}>{option.blurb}</span>
              </button>
            ))}
          </div>
          {settings.sendMode === 'countdown' && (
            <label className={styles.notifRow}>
              <span className={styles.notifLabel}>Margen antes de enviar</span>
              <span style={{ flex: 1 }} />
              <select value={settings.countdownMs} onChange={(e) => save({ countdownMs: Number(e.target.value) })}>
                {[1000, 1500, 2000, 3000, 5000].map((ms) => (
                  <option key={ms} value={ms}>
                    {ms / 1000} s
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>
      </section>

      <section className={styles.section}>
        <span className={styles.sectionLabel}>RECONOCIMIENTO</span>
        <div className={styles.notifList}>
          <label className={styles.notifRow}>
            <span className={styles.notifLabel}>Idioma</span>
            <span style={{ flex: 1 }} />
            <select value={settings.language} onChange={(e) => save({ language: e.target.value })}>
              {LANGUAGES.map((l) => (
                <option key={l.id} value={l.id}>
                  {l.label}
                </option>
              ))}
            </select>
          </label>
          <PathField label="Modelo de Whisper" value={settings.modelPath} onSave={(modelPath) => save({ modelPath })} />
          <PathField label="Modelo VAD (vacío = sin VAD)" value={settings.vadModelPath} onSave={(vadModelPath) => save({ vadModelPath })} />
          <VocabularyField value={settings.vocabulary} onSave={(vocabulary) => save({ vocabulary })} />
        </div>
      </section>
    </>
  );
}

function StatusLine({ ok, warnOnly, label, detail }: { ok: boolean; warnOnly?: boolean; label: string; detail: string }) {
  const color = ok ? 'var(--grn)' : warnOnly ? 'var(--amber)' : 'var(--red)';
  return (
    <div className={styles.notifRow} style={{ cursor: 'default', alignItems: 'center' }}>
      <span style={{ color, fontWeight: 700 }}>{ok ? '✓' : warnOnly ? '!' : '✗'}</span>
      <span className={styles.notifInfo}>
        <span className={styles.notifLabel}>{label}</span>
        <span className={styles.notifDescription}>{detail}</span>
      </span>
    </div>
  );
}

function WakeLine({ wake, onInstall }: { wake: WakeStatus; onInstall: () => void }) {
  switch (wake.state) {
    case 'listening':
      return <StatusLine ok label="Escuchando" detail="Di «Hangar, ¿estás ahí?» desde cualquier app" />;
    case 'needsModel':
      return (
        <div className={styles.notifRow} style={{ cursor: 'default', alignItems: 'center' }}>
          <span className={styles.notifInfo}>
            <span className={styles.notifLabel}>Falta el reconocedor en español</span>
            <span className={styles.notifDescription}>39 MB desde alphacephei.com, comprobados antes de usarse.</span>
          </span>
          <span style={{ flex: 1 }} />
          <Button size="sm" onClick={onInstall}>
            Descargar
          </Button>
        </div>
      );
    case 'installing':
      return <StatusLine ok warnOnly label="Descargando" detail={wake.total ? `${Math.round((wake.done / wake.total) * 100)} %` : `${Math.round(wake.done / 1e6)} MB`} />;
    case 'paused':
      return <StatusLine ok={false} warnOnly label="En pausa" detail={wake.reason} />;
    case 'failed':
      return <StatusLine ok={false} label="No puede escuchar" detail={wake.message} />;
    default:
      return null;
  }
}

/** Click, press the combination, done. Esc leaves it as it was. */
function ShortcutField({ value, onSave }: { value: string; onSave: (v: string) => void }) {
  const [listening, setListening] = useState(false);
  useEffect(() => {
    if (!listening) return;
    // Capture phase: the combination must not also trigger what it does today.
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.code === 'Escape') return setListening(false);
      const next = shortcutFromEvent(e);
      if (!next) return;
      setListening(false);
      if (next !== value) onSave(next);
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [listening, value, onSave]);
  return (
    <div className={styles.notifRow} style={{ cursor: 'default', alignItems: 'center' }}>
      <span className={styles.notifLabel}>Atajo</span>
      <span style={{ flex: 1 }} />
      <Button size="sm" variant="outline" aria-pressed={listening} onClick={() => setListening((l) => !l)}>
        {listening ? 'Pulsa la combinación… (Esc cancela)' : shortcutLabel(value)}
      </Button>
    </div>
  );
}

/** Saved on blur or Enter, not per keystroke: a half-typed path is not a
 * setting. */
function PathField({ label, value, onSave }: { label: string; value: string; onSave: (v: string) => void }) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  const commit = () => {
    if (draft.trim() !== value) onSave(draft.trim());
  };
  return (
    <label className={styles.notifRow} style={{ flexDirection: 'column', cursor: 'default' }}>
      <span className={styles.notifLabel}>{label}</span>
      <Input
        value={draft}
        spellCheck={false}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === 'Enter') commit();
        }}
      />
    </label>
  );
}

function VocabularyField({ value, onSave }: { value: string; onSave: (v: string) => void }) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  return (
    <label className={styles.notifRow} style={{ flexDirection: 'column', cursor: 'default' }}>
      <span className={styles.notifLabel}>Vocabulario</span>
      <span className={styles.notifDescription}>
        Nombres y jerga que Whisper debe escribir así: proyectos, comandos, librerías. Separados por comas.
      </span>
      <Textarea
        value={draft}
        rows={3}
        spellCheck={false}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => {
          if (draft.trim() !== value) onSave(draft.trim());
        }}
      />
    </label>
  );
}

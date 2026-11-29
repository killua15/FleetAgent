/** Settings → Voz: whether dictation can run on this Mac, and how it behaves. */

import { useEffect, useState } from 'react';
import { invoke } from '../lib/invoke';
import { toastError } from '../components/ErrorOverlay';
import { Button } from '../components/ui/button';
import { Checkbox } from '../components/ui/checkbox';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import type { VoiceSendMode, VoiceSettings, VoiceStatus } from '../types/voice';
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

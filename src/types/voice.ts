/** Mirrors `voice::settings::VoiceSettings` (Rust). */
export type VoiceSendMode = 'countdown' | 'instant' | 'insertOnly';

export interface VoiceSettings {
  enabled: boolean;
  /** Whisper language code (`es`, `en`, `pt`…) or `auto`. */
  language: string;
  modelPath: string;
  /** Empty turns VAD off. */
  vadModelPath: string;
  sendMode: VoiceSendMode;
  countdownMs: number;
  /** Passed to whisper as its initial prompt. */
  vocabulary: string;
  /** The menu-bar bubble and its global shortcut (macOS). */
  bubbleEnabled: boolean;
  /** In the plugin's spelling: `Control+Alt+KeyH`. */
  bubbleShortcut: string;
  /** Dora says what the bubble did. */
  speakReplies: boolean;
  /** The bubble says when a terminal it sent to has finished. */
  announceFinished: boolean;
  /** Listen for «Hangar, ¿estás ahí?» (macOS, beta). */
  wakeEnabled: boolean;
  /** In the bubble's list, choose by saying «la tres». */
  chooseByVoice: boolean;
}

/** Mirrors `voice::listener::WakeStatus`. */
export type WakeStatus =
  | { state: 'off' | 'needsModel' | 'listening' | 'unsupported' }
  | { state: 'installing'; done: number; total: number }
  | { state: 'paused'; reason: string }
  | { state: 'failed'; message: string };

/** Mirrors `voice::BubbleStatus`. */
export interface BubbleStatus {
  supported: boolean;
  registered: boolean;
  error: string | null;
}

/** Mirrors `voice::Dictation`. */
export interface Dictation {
  text: string;
  seconds: number;
  transcribeMs: number;
}

/** Mirrors `voice::VoiceStatus`. */
export interface VoiceStatus {
  recording: boolean;
  engineRunning: boolean;
  binary: string | null;
  modelFound: boolean;
  vadFound: boolean;
}

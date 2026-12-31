// Terminal rendering benchmark, run inside a real WKWebView by webkit-bench.swift
// so the numbers come from the same engine Hangar's window uses on macOS.
//
// It feeds synthetic agent-like output (colours, long lines, spinner redraws)
// to N xterm.js panes, one chunk per pane per frame — the same cadence as
// Rust's 16 ms `tick_terminal_output` flush — and records how long the whole
// stream takes and how smooth the frames were.
import { Terminal } from '@xterm/xterm';
import { WebglAddon } from '@xterm/addon-webgl';
import '@xterm/xterm/css/xterm.css';

type Case = { panes: number; renderer: 'dom' | 'webgl'; transparent: boolean };
type Result = Case & { ms: number; fps: number; p95: number; longFrames: number; webglLost: number };

const params = new URLSearchParams(location.search);
const STREAM_BYTES = Number(params.get('bytes') ?? 3_000_000);
/** Bytes per pane per frame: 16 KB is a chatty agent, 128 KB a build log or a big `cat`. */
const CHUNK = Number(params.get('chunk') ?? 131_072);
const PANES = (params.get('panes') ?? '1,6,12').split(',').map(Number);

function workload(): Uint8Array {
  const words = ['Reading', 'src/screens/Terminals.tsx', 'function', 'const', 'await', 'invoke', 'terminal', 'render', '✓', 'tests', 'passed', 'error[E0308]:', '→'];
  const colours = [31, 32, 33, 34, 35, 36, 90, 97];
  let out = '';
  let i = 0;
  while (out.length < STREAM_BYTES) {
    const c = colours[i % colours.length];
    let line = '';
    for (let w = 0; w < 6 + (i % 14); w += 1) line += words[(i * 7 + w) % words.length] + ' ';
    out += `\x1b[${c}m${line}\x1b[0m\r\n`;
    // A spinner redraw every few lines, as Claude Code does while it works.
    if (i % 5 === 0) out += `\x1b[2K\r\x1b[36m⠋ Thinking… ${i}\x1b[0m`;
    if (i % 5 === 1) out += '\x1b[2K\r';
    i += 1;
  }
  return new TextEncoder().encode(out);
}

const DATA = workload();

function frame(): Promise<number> {
  return new Promise((resolve) => requestAnimationFrame(resolve));
}

async function run(c: Case): Promise<Result> {
  const root = document.getElementById('root')!;
  root.innerHTML = '';
  root.style.gridTemplateColumns = `repeat(${Math.min(c.panes, 3)}, 1fr)`;
  const terms: Terminal[] = [];
  let webglLost = 0;
  for (let p = 0; p < c.panes; p += 1) {
    const host = document.createElement('div');
    host.className = 'pane';
    root.appendChild(host);
    const term = new Terminal({
      fontFamily: 'Menlo, monospace',
      fontSize: 12,
      cols: 120,
      rows: 30,
      scrollback: 5000,
      allowTransparency: c.transparent,
      theme: { background: c.transparent ? 'rgba(23,24,34,0.6)' : '#171822', foreground: '#e8e8f2' },
    });
    term.open(host);
    if (c.renderer === 'webgl') {
      const gl = new WebglAddon();
      gl.onContextLoss(() => {
        webglLost += 1;
        gl.dispose();
      });
      term.loadAddon(gl);
    }
    terms.push(term);
  }
  await frame();
  await frame();

  const start = performance.now();
  let last = start;
  const intervals: number[] = [];
  let offset = 0;
  while (offset < DATA.length) {
    const slice = DATA.subarray(offset, offset + CHUNK);
    offset += CHUNK;
    for (const t of terms) t.write(slice);
    const now = await frame();
    intervals.push(now - last);
    last = now;
  }
  // Wait for every pane to have parsed everything it was given.
  await Promise.all(terms.map((t) => new Promise<void>((r) => t.write('', r))));
  await frame();
  const ms = performance.now() - start;
  for (const t of terms) t.dispose();
  const avg = intervals.reduce((a, b) => a + b, 0) / intervals.length;
  const sorted = [...intervals].sort((a, b) => a - b);
  const p95 = sorted[Math.floor(sorted.length * 0.95)] ?? 0;
  return { ...c, ms: Math.round(ms), fps: Math.round(1000 / avg), p95: Math.round(p95), longFrames: intervals.filter((x) => x > 50).length, webglLost };
}

/** Base64 decode as TerminalPane does it today, against the built-in decoder. */
function decodeBench(): { loopMs: number; nativeMs: number | null } {
  let binary = '';
  for (let i = 0; i < DATA.length; i += 1) binary += String.fromCharCode(DATA[i]);
  const b64 = btoa(binary);
  const t0 = performance.now();
  for (let r = 0; r < 5; r += 1) {
    const s = atob(b64);
    const bytes = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i += 1) bytes[i] = s.charCodeAt(i);
  }
  const loopMs = (performance.now() - t0) / 5;
  const from = (Uint8Array as unknown as { fromBase64?: (s: string) => Uint8Array }).fromBase64;
  if (!from) return { loopMs: Math.round(loopMs * 10) / 10, nativeMs: null };
  const t1 = performance.now();
  for (let r = 0; r < 5; r += 1) from(b64);
  const nativeMs = (performance.now() - t1) / 5;
  return { loopMs: Math.round(loopMs * 10) / 10, nativeMs: Math.round(nativeMs * 10) / 10 };
}

async function main() {
  const cases: Case[] = [];
  for (const panes of PANES) {
    cases.push({ panes, renderer: 'dom', transparent: true });
    cases.push({ panes, renderer: 'dom', transparent: false });
    cases.push({ panes, renderer: 'webgl', transparent: true });
    cases.push({ panes, renderer: 'webgl', transparent: false });
  }
  const results: Result[] = [];
  // Twice each, keeping the second: the first run of a renderer pays for its
  // shader compile and font atlas, which a long-lived pane pays only once.
  for (const c of cases) {
    await run(c);
    results.push(await run(c));
  }
  (window as unknown as { __bench: unknown }).__bench = { streamBytes: DATA.length, results, decode: decodeBench() };
}

void main().catch((e) => ((window as unknown as { __bench: unknown }).__bench = { error: String(e) }));

# Terminal rendering benchmark

Measures xterm.js in a real **WKWebView**, the engine Hangar's window uses on
macOS, so the numbers are the app's and not a desktop browser's.

```sh
cd scripts/perf
../../node_modules/.bin/esbuild terminal-bench.ts --bundle --outdir=dist --loader:.css=css
swift webkit-bench.swift                                  # 3 MB, 128 KB/frame, 1/6/12 panes
swift webkit-bench.swift "bytes=8000000&chunk=65536&panes=6,12,20"
```

Each case feeds agent-like output (colours, long lines, spinner redraws) to N
panes, one chunk per pane per frame, the cadence of Rust's 16 ms output flush.
Each case runs twice and the second run is kept, so shader and atlas setup are
left out.

## Results (M-series Mac, macOS 27.2, 2026-12-31)

8 MB per pane, 64 KB per frame:

| Panes | DOM renderer (before) | WebGL renderer (after) |
|---|---|---|
| 6  | 60 fps · 2.1 s | 60 fps · 2.1 s |
| 12 | 40 fps · 3.2 s | 58 fps · 2.2 s |
| 20 | 25 fps · 5.2 s | 56 fps · 2.3 s |
| 33 (2 MB) | 15 fps · 2.1 s · 26 frames > 50 ms | 33 fps · 1.0 s · 5 frames > 50 ms |

- `allowTransparency` (glass) made no measurable difference in either renderer.
- WebKit kept all 33 WebGL contexts; none were lost.
- Base64 decode of 8 MB: 18.2 ms with the `atob` loop against 1.6 ms with
  `Uint8Array.fromBase64`.

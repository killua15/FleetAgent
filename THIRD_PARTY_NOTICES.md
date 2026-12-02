# Third-party notices

## Voice clips (`src-tauri/resources/voice/`)

The voice bubble's spoken replies were generated with **Kokoro-82M** by hexgrad, using its Spanish voice `ef_dora`
(<https://huggingface.co/hexgrad/Kokoro-82M>), and are bundled as audio. Kokoro's weights are licensed under the
Apache License 2.0. Kokoro's model card credits these CC BY datasets among its training data:

- Koniwa (`tnc`) — CC BY 3.0 — <https://github.com/koniwa/koniwa>
- SIWIS — CC BY 4.0 — <https://datashare.ed.ac.uk/handle/10283/2353>

To regenerate them, see `scripts/render-voice-clips.py`.

## Wake phrase (`src-tauri/libs/libvosk.dylib`, `src-tauri/resources/voice/wake-filler.json`)

- **Vosk** (`libvosk.dylib`, from the `vosk` 0.3.44 Python wheel, arm64 slice) by Alpha Cephei Inc —
  Apache License 2.0 — <https://github.com/alphacep/vosk-api>.
- **vosk-model-small-es-0.42**, downloaded on request (not bundled), by Alpha Cephei Inc — Apache License 2.0 —
  <https://alphacephei.com/vosk/models>.
- `wake-filler.json` is a list of common Spanish words, counted from public-domain sources: *Don Quijote* (Project
  Gutenberg #2000) and a public-domain LibriVox recording of *Aventuras de Tom Sawyer*.

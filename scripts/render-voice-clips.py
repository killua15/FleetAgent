#!/usr/bin/env python3
"""Renders what the voice bubble says, with Kokoro's Spanish voice ef_dora.

The clips are committed; nobody needs this to build Hangar. To change a phrase,
run it with a Python that has `kokoro`, `numpy` and `soundfile`, and with
espeak-ng installed (`brew install espeak-ng`):

    HF_HUB_OFFLINE=1 HF_HUB_CACHE=<hub> <python> scripts/render-voice-clips.py [name ...]

Whole sentences on purpose: Kokoro is weak on very short ones, and pieces glued
together sound like it. Fails rather than write a clip that is empty, clipped or
mostly silence. Whether they can be *understood* is checked separately, by
transcribing them.
"""
import os
import subprocess
import sys
import tempfile

import numpy as np
import soundfile as sf

RATE = 24000
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src-tauri", "resources", "voice")
NUMBERS = (
    "uno dos tres cuatro cinco seis siete ocho nueve diez once doce trece catorce quince "
    "dieciséis diecisiete dieciocho diecinueve veinte"
).split()
CLIPS = {
    "here": "Aquí estoy.",
    "sent": "Enviado.",
    "cancelled": "Cancelado.",
    "unheard": "No te he oído.",
    "finished": "Ha terminado.",
    **{f"finished-{i}": f"La {word} ha terminado." for i, word in enumerate(NUMBERS, 1)},
    # What Dora heard when a terminal is chosen by voice, said back before
    # the dictation opens.
    **{f"pick-{i}": f"La {word}." for i, word in enumerate(NUMBERS, 1)},
    "pick-all": "Todas.",
}


def pipeline():
    # misaki's bundled espeak-ng does not find its own data on macOS.
    import misaki.espeak  # noqa: F401
    from phonemizer.backend.espeak.wrapper import EspeakWrapper

    for prefix in ("/opt/homebrew", "/usr/local"):
        lib, data = f"{prefix}/lib/libespeak-ng.dylib", f"{prefix}/share/espeak-ng-data"
        if os.path.exists(lib) and os.path.isdir(data):
            EspeakWrapper.set_library(lib)
            EspeakWrapper.set_data_path(data)
            break
    else:
        sys.exit("espeak-ng is missing: brew install espeak-ng")
    from kokoro import KPipeline

    return KPipeline(lang_code="e", repo_id="hexgrad/Kokoro-82M")


def tidy(audio):
    """Trimmed to the speech plus a breath, and at one loudness."""
    loud = np.flatnonzero(np.abs(audio) > 0.01)
    if loud.size == 0:
        raise ValueError("no sound")
    audio = audio[max(0, loud[0] - int(0.04 * RATE)) : loud[-1] + int(0.12 * RATE)]
    audio = audio * (0.7 / np.abs(audio).max())
    fade = int(0.01 * RATE)
    audio[:fade] *= np.linspace(0, 1, fade)
    audio[-fade:] *= np.linspace(1, 0, fade)
    return audio


def check(audio):
    seconds = len(audio) / RATE
    if not 0.35 <= seconds <= 3.5:
        raise ValueError(f"{seconds:.2f} s long")
    frames = audio[: len(audio) // 240 * 240].reshape(-1, 240)
    silent = float((np.sqrt((frames**2).mean(axis=1)) < 0.005).mean())
    if silent > 0.5:
        raise ValueError(f"{silent:.0%} silence")
    if np.abs(audio).max() > 0.99:
        raise ValueError("clipped")


def main():
    names = sys.argv[1:] or list(CLIPS)
    os.makedirs(OUT, exist_ok=True)
    say = pipeline()
    for name in names:
        audio = np.concatenate([np.asarray(r.audio) for r in say(CLIPS[name], voice="ef_dora", speed=1.0)])
        try:
            audio = tidy(audio)
            check(audio)
        except ValueError as e:
            sys.exit(f"{name} ({CLIPS[name]}): {e}")
        with tempfile.NamedTemporaryFile(suffix=".wav") as wav:
            sf.write(wav.name, audio, RATE)
            subprocess.run(["afconvert", "-f", "m4af", "-d", "aac", "-b", "48000", wav.name, os.path.join(OUT, f"{name}.m4a")], check=True)
        print(f"{name:12} {len(audio) / RATE:.2f} s  {CLIPS[name]}")


if __name__ == "__main__":
    main()

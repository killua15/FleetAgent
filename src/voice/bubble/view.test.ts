import { describe, expect, it } from 'vitest';
import { listHint, shortcutFromEvent, shortcutLabel, voiceHint, wavePhase } from './view';

describe('shortcutLabel', () => {
  it('reads the way macOS writes it, modifiers in its order', () => {
    expect(shortcutLabel('Control+Alt+KeyH')).toBe('⌃⌥H');
    expect(shortcutLabel('Super+Shift+Digit3')).toBe('⇧⌘3');
    expect(shortcutLabel('Alt+Space')).toBe('⌥Espacio');
    expect(shortcutLabel('F6')).toBe('F6');
  });
});

describe('shortcutFromEvent', () => {
  const key = (code: string, mods: Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>> = {}) => ({
    code,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    metaKey: false,
    ...mods,
  });

  it('waits for a real key', () => {
    expect(shortcutFromEvent(key('ControlLeft', { ctrlKey: true }))).toBeNull();
    expect(shortcutFromEvent(key('AltRight', { altKey: true }))).toBeNull();
  });

  it('uses the physical key, so ⌥ turning H into ˙ does not matter', () => {
    expect(shortcutFromEvent(key('KeyH', { ctrlKey: true, altKey: true }))).toBe('Control+Alt+KeyH');
    expect(shortcutFromEvent(key('Space', { metaKey: true, shiftKey: true }))).toBe('Shift+Super+Space');
  });
});

describe('voiceHint', () => {
  it('suggests a number that is in the list', () => {
    expect(voiceHint(12)).toBe('Di «la 3», «todas» o «cancela»');
    expect(voiceHint(2)).toBe('Di «la 2», «todas» o «cancela»');
  });

  it('moves the wave with the voice only while the list listens', () => {
    expect(wavePhase('listing', true)).toBe('recording');
    expect(wavePhase('listing', false)).toBe('starting');
  });
});

describe('listHint', () => {
  it('never promises a key that does not exist', () => {
    expect(listHint(3)).toBe('1–3 o clic · 0 todas');
    expect(listHint(14)).toBe('1–9 o clic · 0 todas');
  });
});

import { describe, expect, it } from 'vitest';
import { CHAT_META, DEFAULT_EVENTS, EVENT_LABEL } from './chat';

describe('CHAT_META', () => {
  it('explains every mode each service offers', () => {
    for (const [kind, meta] of Object.entries(CHAT_META)) {
      for (const mode of meta.modes) {
        expect(meta.steps[mode]?.length, `${kind} ${mode} steps`).toBeGreaterThan(0);
        expect(meta.secretPlaceholder[mode], `${kind} ${mode} placeholder`).toBeTruthy();
        if (mode === 'bot') expect(meta.channelLabel, `${kind} channel`).toBeTruthy();
      }
    }
  });
  it('says why the webhook-only services only announce', () => {
    expect(CHAT_META.teams.limits).toBeTruthy();
    expect(CHAT_META.google_chat.limits).toBeTruthy();
  });
  it('defaults to events it can name', () => {
    for (const e of DEFAULT_EVENTS) expect(EVENT_LABEL[e]).toBeTruthy();
  });
});

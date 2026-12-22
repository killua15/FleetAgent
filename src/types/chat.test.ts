import { describe, expect, it } from 'vitest';
import { CHAT_META, DEFAULT_EVENTS, EVENT_LABEL, agentsCanRead, canReply } from './chat';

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

describe('canReply', () => {
  it('is Telegram, and Slack and Discord as bots — never a webhook', () => {
    expect(canReply('telegram', 'bot')).toBe(true);
    expect(canReply('slack', 'bot')).toBe(true);
    expect(canReply('discord', 'bot')).toBe(true);
    expect(canReply('slack', 'webhook')).toBe(false);
    expect(canReply('teams', 'webhook')).toBe(false);
    expect(canReply('google_chat', 'webhook')).toBe(false);
  });
});

describe('agentsCanRead', () => {
  it('is only Slack and Discord bots', () => {
    expect(agentsCanRead('slack', 'bot')).toBe(true);
    expect(agentsCanRead('discord', 'bot')).toBe(true);
    expect(agentsCanRead('telegram', 'bot')).toBe(false);
    expect(agentsCanRead('slack', 'webhook')).toBe(false);
  });
});

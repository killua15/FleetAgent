import { describe, expect, it } from 'vitest';
import { featureCode, proposeFeature } from './cardFeature';
import type { FeatureLink } from '../types/cards';

const f = (title: string): FeatureLink => ({ sourceId: 's1', pattern: 'Features/FT-*', path: `Features/${title}`, title });
const options = [f('FT-0001 Routes'), f('FT-0003 Scenario editor'), f('Onboarding')];

describe('proposeFeature', () => {
  it('reads the code at the start of a feature title', () => {
    expect(featureCode('FT-0003 Scenario editor')).toBe('FT-0003');
    expect(featureCode('Onboarding')).toBeNull();
  });

  it('matches a feature code named in the task', () => {
    expect(proposeFeature({ title: '[FT-0003] T7 save scenario' }, options)?.title).toBe('FT-0003 Scenario editor');
    expect(proposeFeature({ title: 'Save', description: 'part of ft-0001' }, options)?.title).toBe('FT-0001 Routes');
  });

  it("doesn't confuse FT-0001 with FT-00012", () => {
    expect(proposeFeature({ title: 'FT-00012 thing' }, options)).toBeNull();
  });

  it('falls back to the whole title, and gives up when two match', () => {
    expect(proposeFeature({ title: 'Onboarding: first screen' }, options)?.title).toBe('Onboarding');
    expect(proposeFeature({ title: 'FT-0001 and FT-0003' }, options)).toBeNull();
    expect(proposeFeature({ title: 'Nothing here' }, options)).toBeNull();
  });
});

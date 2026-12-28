import { describe, expect, it } from 'vitest';
import { normalizeComplexityModelMapping } from '../settings-service';

describe('normalizeComplexityModelMapping', () => {
  it('returns empty mapping for invalid input', () => {
    expect(normalizeComplexityModelMapping(null)).toEqual({});
    expect(normalizeComplexityModelMapping('x')).toEqual({});
    expect(normalizeComplexityModelMapping([])).toEqual({});
  });

  it('keeps valid level overrides and nulls invalid ones', () => {
    expect(
      normalizeComplexityModelMapping({
        low: { model: 'gpt-4o-mini', provider: 'openai' },
        normal: { model: '', provider: 'openai' },
        high: null,
      }),
    ).toEqual({
      low: { model: 'gpt-4o-mini', provider: 'openai' },
      normal: null,
      high: null,
    });
  });

  it('folds an all-null mapping back to {} (#3836)', () => {
    // "No override" has one representation: {}. A save round-trip used to
    // persist {low:null,normal:null,high:null}, which then compared unequal
    // to the untouched draft and re-dirtied the form after every save.
    expect(
      normalizeComplexityModelMapping({ low: null, normal: null, high: null }),
    ).toEqual({});
    expect(normalizeComplexityModelMapping({})).toEqual({});
    expect(normalizeComplexityModelMapping({ low: null })).toEqual({});
  });
});

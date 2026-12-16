import { test } from 'vite-plus/test';
import assert from 'node:assert/strict';
import { matchingPreset, type FieldState } from '../src/presets';

const PRESETS = {
  conservative: {
    idle_compact_tokens: 80000,
    idle_compact_ceiling: 150000,
    idle_compact_cache_ratio: 0.9,
    idle_compact_wait: 600,
  },
  balanced: {
    idle_compact_tokens: 60000,
    idle_compact_ceiling: 120000,
    idle_compact_cache_ratio: 0.85,
    idle_compact_wait: 300,
  },
  aggressive: {
    idle_compact_tokens: 40000,
    idle_compact_ceiling: 80000,
    idle_compact_cache_ratio: 0.75,
    idle_compact_wait: 120,
  },
};

function fields(values: Record<string, string>, invalid: string[] = []): Record<string, FieldState> {
  return Object.fromEntries(Object.entries(values).map(([key, raw]) => [key, { raw, invalid: invalid.includes(key) }]));
}

function asText(preset: Record<string, number>): Record<string, string> {
  return Object.fromEntries(Object.entries(preset).map(([key, value]) => [key, String(value)]));
}

const balancedText = asText(PRESETS.balanced);

for (const name of Object.keys(PRESETS) as (keyof typeof PRESETS)[]) {
  test(`fields holding the ${name} values select ${name}`, () => {
    assert.equal(matchingPreset(fields(asText(PRESETS[name])), PRESETS), name);
  });
}

test('the cache ratio typed as 0.850 still matches 0.85', () => {
  assert.equal(matchingPreset(fields({ ...balancedText, idle_compact_cache_ratio: '0.850' }), PRESETS), 'balanced');
});

test('one field changed by hand selects no preset', () => {
  assert.equal(matchingPreset(fields({ ...balancedText, idle_compact_wait: '301' }), PRESETS), null);
});

test('an empty field selects no preset', () => {
  assert.equal(matchingPreset(fields({ ...balancedText, idle_compact_wait: '' }), PRESETS), null);
});

test('text with trailing junk is not read as its leading number', () => {
  assert.equal(matchingPreset(fields({ ...balancedText, idle_compact_cache_ratio: '0.85abc' }), PRESETS), null);
});

test('a field marked invalid selects no preset even when its number matches', () => {
  assert.equal(matchingPreset(fields(balancedText, ['idle_compact_wait']), PRESETS), null);
});

test('a preset that leaves a field out never matches', () => {
  const partial = { partial: { idle_compact_tokens: 60000 } };
  assert.equal(matchingPreset(fields(balancedText), partial), null);
});

test('no fields selects no preset', () => {
  assert.equal(matchingPreset({}, PRESETS), null);
});

import { expect, test } from 'vite-plus/test';
import { isRecallEmpty, NO_RECALL_TEXT, recallCardView } from '../src/recallCard';

const format = (n: number): string => String(n);

function recallWith(changes: Partial<RecallStats>): RecallStats {
  return {
    index_runs: 0,
    chunks_indexed: 0,
    injections: 0,
    misses: 0,
    errors: 0,
    hit_rate: null,
    chars_injected: 0,
    est_tokens_injected: 0,
    sessions_with_recall: 0,
    ...changes,
  };
}

test('a missing recall block counts as empty', () => {
  expect(isRecallEmpty(undefined)).toBe(true);
  expect(isRecallEmpty(null)).toBe(true);
});

test('all zeros shows the no recall text', () => {
  const view = recallCardView(recallWith({}), format);
  expect(view.empty).toBe(true);
  expect(view.value).toBe(NO_RECALL_TEXT);
  expect(view.tokens).toBe('');
});

test('injections show with hit rate, tokens and index runs', () => {
  const view = recallCardView(
    recallWith({ injections: 5, misses: 2, hit_rate: 71.4, est_tokens_injected: 1282, index_runs: 3 }),
    format,
  );
  expect(view).toEqual({
    value: '5',
    hitRate: 'Hit rate: 71.4%',
    tokens: '1282 tokens added',
    indexRuns: '3 index runs',
    errors: '',
    empty: false,
  });
});

test('a null hit rate shows a dash', () => {
  const view = recallCardView(recallWith({ index_runs: 1 }), format);
  expect(view.hitRate).toBe('Hit rate: —');
  expect(view.indexRuns).toBe('1 index run');
});

test('only misses still shows the card', () => {
  const view = recallCardView(recallWith({ misses: 4, hit_rate: 0 }), format);
  expect(view.empty).toBe(false);
  expect(view.hitRate).toBe('Hit rate: 0%');
});

test('errors show as a short count line', () => {
  expect(recallCardView(recallWith({ index_runs: 1, errors: 1 }), format).errors).toBe('1 error');
  expect(recallCardView(recallWith({ index_runs: 1, errors: 3 }), format).errors).toBe('3 errors');
});

test('only errors still shows the card', () => {
  const view = recallCardView(recallWith({ errors: 2 }), format);
  expect(view.empty).toBe(false);
  expect(view.errors).toBe('2 errors');
});

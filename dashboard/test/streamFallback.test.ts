import { expect, test } from 'vite-plus/test';
import { pollingDelayMs, STREAM_GRACE_MS } from '../src/streamFallback';

test('a stream that just started failing gets the whole grace period', () => {
  expect(pollingDelayMs(1000, 1000, false)).toBe(STREAM_GRACE_MS);
});

test('the grace period counts down from the first error', () => {
  expect(pollingDelayMs(1000, 3000, false)).toBe(STREAM_GRACE_MS - 2000);
});

test('polling starts once the grace period has passed', () => {
  expect(pollingDelayMs(1000, 1000 + STREAM_GRACE_MS, false)).toBe(0);
  expect(pollingDelayMs(1000, 60000, false)).toBe(0);
});

test('a closed stream goes to polling at once', () => {
  expect(pollingDelayMs(1000, 1000, true)).toBe(0);
});

test('the grace period can be set', () => {
  expect(pollingDelayMs(0, 100, false, 1000)).toBe(900);
});

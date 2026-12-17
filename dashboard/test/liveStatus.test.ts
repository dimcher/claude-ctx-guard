import { expect, test } from 'vite-plus/test';
import { liveStatusText, openSessionCount } from '../src/liveStatus';

function timeline(statuses: Record<string, string>, pointsPerSession: Record<string, number>): TimelineData {
  const trajectories = Object.fromEntries(
    Object.entries(pointsPerSession).map(([sid, n]) => [sid, Array.from({ length: n }, () => ({ ts: 0, tokens: 1 }))]),
  );
  return {
    token_timeline: [],
    compact_events: [],
    session_status: statuses,
    session_trajectories: trajectories,
    minute_activity: {},
    hourly_activity: {},
  };
}

test('counts only sessions that have token points', () => {
  const data = timeline({ a: 'idle', b: 'working', c: 'idle' }, { a: 2, b: 1, c: 0 });
  expect(openSessionCount(data)).toBe(2);
});

test('a session with no status is not counted', () => {
  expect(openSessionCount(timeline({}, { a: 3 }))).toBe(0);
});

test('status text shows the count and the time', () => {
  expect(liveStatusText(timeline({ a: 'idle', b: 'idle' }, { a: 1, b: 1 }), '14:06')).toBe('Live · 2 sessions · 14:06');
  expect(liveStatusText(timeline({ a: 'idle' }, { a: 1 }), '14:06')).toBe('Live · 1 session · 14:06');
});

test('no data yet shows only the time', () => {
  expect(liveStatusText(null, '14:06')).toBe('Live · 14:06');
});

test('a closed session is listed but not counted as open', () => {
  const data = timeline({ a: 'idle', b: 'closed', c: 'active' }, { a: 1, b: 4, c: 1 });
  expect(openSessionCount(data)).toBe(2);
});

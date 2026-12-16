import { test } from 'vite-plus/test';
import assert from 'node:assert/strict';
import { liveStatusText, openSessionCount } from '../src/liveStatus';

function timeline(statuses: Record<string, string>, pointsPerSession: Record<string, number>): TimelineData {
  const trajectories = Object.fromEntries(
    Object.entries(pointsPerSession).map(([sid, n]) => [sid, Array.from({ length: n }, () => ({ ts: 0, tokens: 1 }))]),
  );
  return {
    token_timeline: [],
    compact_events: [],
    session_status: statuses,
    session_trajectories: trajectories as unknown as TimelineData['session_trajectories'],
    minute_activity: {},
    hourly_activity: {},
  };
}

test('counts only sessions that have token points', () => {
  const data = timeline({ a: 'idle', b: 'working', c: 'idle' }, { a: 2, b: 1, c: 0 });
  assert.equal(openSessionCount(data), 2);
});

test('a session with no status is not counted', () => {
  assert.equal(openSessionCount(timeline({}, { a: 3 })), 0);
});

test('status text shows the count and the time', () => {
  assert.equal(
    liveStatusText(timeline({ a: 'idle', b: 'idle' }, { a: 1, b: 1 }), '14:06'),
    'Live · 2 sessions · 14:06',
  );
  assert.equal(liveStatusText(timeline({ a: 'idle' }, { a: 1 }), '14:06'), 'Live · 1 session · 14:06');
});

test('no data yet shows only the time', () => {
  assert.equal(liveStatusText(null, '14:06'), 'Live · 14:06');
});

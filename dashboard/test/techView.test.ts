import { expect, test } from 'vite-plus/test';
import {
  classifyResult,
  configRows,
  formatAgo,
  formatBytes,
  formatUptime,
  groupResults,
  hasLastRun,
  hookRows,
  isServerInfo,
  mostCommonSkipText,
  payloadText,
  shrinkForDisplay,
  truncate,
  uptimeSeconds,
} from '../src/techView';

const NOW_MS = 1_000_000 * 1000;

test('uptime reads as days, hours or minutes', () => {
  expect(formatUptime(30)).toBe('under 1 min');
  expect(formatUptime(5 * 60)).toBe('5 min');
  expect(formatUptime(3 * 3600 + 12 * 60)).toBe('3 h 12 min');
  expect(formatUptime(2 * 86400 + 5 * 3600)).toBe('2 d 5 h');
});

test('file sizes use B, KB or MB and a missing file says so', () => {
  expect(formatBytes(null)).toBe('not found');
  expect(formatBytes(512)).toBe('512 B');
  expect(formatBytes(2048)).toBe('2.0 KB');
  expect(formatBytes(3 * 1024 * 1024)).toBe('3.0 MB');
});

test('ago text covers seconds, minutes, hours and days', () => {
  const ago = (seconds: number): string => formatAgo(1_000_000 - seconds, NOW_MS);
  expect(ago(10)).toBe('just now');
  expect(ago(120)).toBe('2 min ago');
  expect(ago(3 * 3600)).toBe('3 h ago');
  expect(ago(3 * 86400)).toBe('3 d ago');
  expect(formatAgo(null, NOW_MS)).toBe('');
});

test('known results land in their group and unknown names in other', () => {
  expect(classifyResult('skipped-cache')).toBe('skipped');
  expect(classifyResult('screen-not-safe')).toBe('blocked');
  expect(classifyResult('unknown')).toBe('none');
  expect(classifyResult('brand-new')).toBe('other');
});

test('grouping keeps the group order, drops empty groups and sorts by count', () => {
  const groups = groupResults({ 'skipped-cache': 5, queued: 2, skipped: 9, error: 1 });
  expect(groups.map((g) => g.group.id)).toEqual(['decided', 'skipped', 'error']);
  expect(groups[1].items.map((i) => i.name)).toEqual(['skipped', 'skipped-cache']);
  expect(groups[1].total).toBe(14);
});

test('most common skip names the top skip and its share of skips only', () => {
  const text = mostCommonSkipText({ 'skipped-cache': 42, 'skipped-low-gain': 58, queued: 500 });
  expect(text).toBe('Most common skip: skipped-low-gain, 58% of skips');
  expect(mostCommonSkipText({ queued: 3 })).toBe('');
});

test('truncate cuts long text and keeps short text', () => {
  expect(truncate('abc', 5)).toBe('abc');
  expect(truncate('abcdefgh', 5)).toBe('abcd…');
});

test('hook rows are sorted by runs and carry error rate, shortened error and no-result label', () => {
  const hooks: Record<string, HookInfo> = {
    a: { total: 10, errors: 1, results: { unknown: 9, error: 1 }, last_error: 'x'.repeat(200) },
    b: { total: 50, errors: 0, results: { recorded: 50 } },
  };
  const rows = hookRows(hooks, NOW_MS);
  expect(rows.map((r) => r.name)).toEqual(['b', 'a']);
  expect(rows[1].errorRate).toBe(10);
  expect(rows[1].lastError.length).toBe(80);
  expect(rows[1].lastErrorFull.length).toBe(200);
  expect(rows[1].segments[0].label).toBe('no result logged');
  expect(hasLastRun(rows)).toBe(false);
});

test('last run shows only when the server sends last_ts', () => {
  const rows = hookRows({ a: { total: 1, errors: 0, last_ts: 1_000_000 - 600 } }, NOW_MS);
  expect(rows[0].lastRunAgo).toBe('10 min ago');
  expect(hasLastRun(rows)).toBe(true);
});

test('config rows flag values that differ from the default', () => {
  const rows = configRows({
    same: { value: 5, default: 5, min: 1, max: 9, source: 'default' },
    moved: { value: 6, default: 5, min: 1, max: 9, source: 'config.json' },
    nodefault: { value: 1, source: 'env' },
  });
  expect(rows.map((r) => r.changed)).toEqual([false, true, false]);
  expect(rows[0].range).toBe('1 to 9');
  expect(rows[2].range).toBe('');
});

test('config rows treat null default and range as missing', () => {
  const rows = configRows({ empty: { value: 3, default: null, min: null, max: null, source: 'env' } });
  expect(rows[0]).toMatchObject({ defaultValue: '', range: '', changed: false });
});

test('uptime keeps counting from the start time between fetches', () => {
  const info = { started_at: 999_000, uptime_s: 5 };
  expect(uptimeSeconds(info, NOW_MS)).toBe(1000);
  expect(uptimeSeconds({ started_at: 2_000_000, uptime_s: 5 }, NOW_MS)).toBe(0);
  expect(uptimeSeconds({ started_at: Number.NaN, uptime_s: 5 }, NOW_MS)).toBe(5);
});

test('display copy cuts long strings and long lists', () => {
  const shrunk = shrinkForDisplay({ text: 'y'.repeat(500), list: [1, 2, 3, 4, 5] }) as {
    text: string;
    list: unknown[];
  };
  expect(shrunk.text.length).toBe(120);
  expect(shrunk.list).toEqual([1, 2, 3, '… 2 more']);
  expect(payloadText(null)).toBe('Nothing loaded yet.');
});

test('server info check accepts the documented shape and rejects other bodies', () => {
  expect(isServerInfo({ server: 'python', version: '1', files: [] })).toBe(true);
  expect(isServerInfo({ error: 'not found' })).toBe(false);
  expect(isServerInfo(null)).toBe(false);
});

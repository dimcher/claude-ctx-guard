export type ResultGroupId = 'decided' | 'skipped' | 'blocked' | 'waiting' | 'error' | 'none' | 'other';

export interface ResultGroup {
  id: ResultGroupId;
  label: string;
  hint: string;
}

export interface GroupedResults {
  group: ResultGroup;
  total: number;
  items: Array<{ name: string; count: number }>;
}

export interface HookRow {
  name: string;
  runs: number;
  errors: number;
  errorRate: number;
  lastError: string;
  lastErrorFull: string;
  lastRunAgo: string;
  segments: Array<{ label: string; count: number; group: ResultGroupId }>;
}

export interface ConfigRow {
  key: string;
  value: string;
  defaultValue: string;
  source: string;
  range: string;
  changed: boolean;
}

export interface ServerFile {
  name: string;
  path: string;
  bytes: number | null;
  mtime: number | null;
}

export interface ServerInfo {
  server: string;
  version: string;
  started_at: number;
  uptime_s: number;
  port: number;
  pid: number;
  files: ServerFile[];
}

export const NO_RESULT_LABEL = 'no result logged';
export const GROUPS: Record<ResultGroupId, ResultGroup> = {
  decided: { id: 'decided', label: 'Decided to compact', hint: 'The hook chose to compact this session.' },
  skipped: { id: 'skipped', label: 'Skipped', hint: 'The hook looked and chose not to compact.' },
  blocked: { id: 'blocked', label: 'Blocked', hint: 'It wanted to compact but something stopped it.' },
  waiting: { id: 'waiting', label: 'Waiting', hint: 'It held off for now and will look again.' },
  error: { id: 'error', label: 'Error', hint: 'The hook failed.' },
  none: { id: 'none', label: 'No result logged', hint: 'The hook ran but wrote no result name.' },
  other: { id: 'other', label: 'Other', hint: 'Results this page does not know yet.' },
};
export const GROUP_ORDER: ResultGroupId[] = ['decided', 'skipped', 'blocked', 'waiting', 'error', 'none', 'other'];

const GROUP_BY_RESULT: Record<string, ResultGroupId> = {
  'needs-compact': 'decided',
  queued: 'decided',
  sent: 'decided',
  'compact-confirmed': 'decided',
  'panel-compact': 'decided',
  'ceiling-floor-applied': 'decided',
  skipped: 'skipped',
  'skipped-cache': 'skipped',
  'skipped-low-gain': 'skipped',
  'already-handled': 'skipped',
  'screen-not-safe': 'blocked',
  'no-tty': 'blocked',
  'no-transcript': 'blocked',
  'compact-missed': 'blocked',
  'compact-unconfirmed': 'blocked',
  paused: 'blocked',
  'paused-after-misses': 'blocked',
  'cache-wait-candidate': 'waiting',
  'activity-during-wait': 'waiting',
  error: 'error',
  unknown: 'none',
};

/** Which group a result name belongs to; names we do not know go to "other". */
export function classifyResult(name: string): ResultGroupId {
  return GROUP_BY_RESULT[name] ?? 'other';
}

export function resultLabel(name: string): string {
  return name === 'unknown' ? NO_RESULT_LABEL : name;
}

function sortedByCount(results: Record<string, number>): Array<{ name: string; count: number }> {
  return Object.entries(results)
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) => b.count - a.count);
}

function sum(items: Array<{ count: number }>): number {
  return items.reduce((total, item) => total + item.count, 0);
}

/** Result counts split into the groups of GROUP_ORDER; empty groups are left out. */
export function groupResults(results: Record<string, number>): GroupedResults[] {
  const items = sortedByCount(results);
  return GROUP_ORDER.map((id) => {
    const inGroup = items.filter((item) => classifyResult(item.name) === id);
    return { group: GROUPS[id], total: sum(inGroup), items: inGroup };
  }).filter((entry) => entry.items.length > 0);
}

function percent(part: number, whole: number): number {
  return whole > 0 ? Math.round((part / whole) * 100) : 0;
}

/** One plain sentence about the most common skip, or an empty string when nothing was skipped. */
export function mostCommonSkipText(results: Record<string, number>): string {
  const skips = sortedByCount(results).filter((item) => classifyResult(item.name) === 'skipped');
  if (skips.length === 0) return '';
  const total = sum(skips);
  return 'Most common skip: ' + skips[0].name + ', ' + String(percent(skips[0].count, total)) + '% of skips';
}

export function truncate(text: string, max: number): string {
  return text.length <= max ? text : text.slice(0, max - 1) + '…';
}

export function formatUptime(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 1) return 'under 1 min';
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const rest = minutes % 60;
  if (days > 0) return String(days) + ' d ' + String(hours) + ' h';
  if (hours > 0) return String(hours) + ' h ' + String(rest) + ' min';
  return String(rest) + ' min';
}

export function formatBytes(bytes: number | null): string {
  if (bytes === null) return 'not found';
  if (bytes >= 1024 * 1024) return (bytes / (1024 * 1024)).toFixed(1) + ' MB';
  if (bytes >= 1024) return (bytes / 1024).toFixed(1) + ' KB';
  return String(bytes) + ' B';
}

/** "2 min ago" for an epoch time in seconds; `nowMs` is passed in so tests do not depend on the clock. */
export function formatAgo(epochSeconds: number | null | undefined, nowMs: number): string {
  if (!epochSeconds) return '';
  const seconds = Math.max(0, Math.floor(nowMs / 1000 - epochSeconds));
  if (seconds < 60) return 'just now';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return String(minutes) + ' min ago';
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return String(hours) + ' h ago';
  return String(Math.floor(hours / 24)) + ' d ago';
}

function hookSegments(results: Record<string, number>): HookRow['segments'] {
  return sortedByCount(results).map((item) => ({
    label: resultLabel(item.name),
    count: item.count,
    group: classifyResult(item.name),
  }));
}

function hookRow(name: string, info: HookInfo, nowMs: number): HookRow {
  const lastError = info.last_error ?? '';
  return {
    name,
    runs: info.total,
    errors: info.errors,
    errorRate: info.total > 0 ? (info.errors / info.total) * 100 : 0,
    lastError: truncate(lastError, 80),
    lastErrorFull: lastError,
    lastRunAgo: formatAgo(info.last_ts, nowMs),
    segments: hookSegments(info.results ?? {}),
  };
}

/** One row per hook, busiest first. */
export function hookRows(hooks: Record<string, HookInfo>, nowMs: number): HookRow[] {
  return Object.entries(hooks)
    .map(([name, info]) => hookRow(name, info, nowMs))
    .sort((a, b) => b.runs - a.runs);
}

export function hasLastRun(rows: HookRow[]): boolean {
  return rows.some((row) => row.lastRunAgo !== '');
}

function rangeText(entry: SettingsConfigInfo): string {
  if (entry.min == null || entry.max == null) return '';
  return String(entry.min) + ' to ' + String(entry.max);
}

function configRow(key: string, entry: SettingsConfigInfo): ConfigRow {
  const hasDefault = entry.default != null;
  return {
    key,
    value: String(entry.value),
    defaultValue: hasDefault ? String(entry.default) : '',
    source: entry.source,
    range: rangeText(entry),
    changed: hasDefault && entry.value !== entry.default,
  };
}

export function configRows(config: Record<string, SettingsConfigInfo>): ConfigRow[] {
  return Object.entries(config).map(([key, entry]) => configRow(key, entry));
}

const MAX_STRING = 120;
const MAX_ITEMS = 3;

/** A copy of a payload for display: long strings are cut and long lists show their first items. */
export function shrinkForDisplay(value: unknown): unknown {
  if (typeof value === 'string') return truncate(value, MAX_STRING);
  if (Array.isArray(value)) return shrinkList(value);
  if (value !== null && typeof value === 'object') return shrinkObject(value as Record<string, unknown>);
  return value;
}

function shrinkList(list: unknown[]): unknown[] {
  const shown = list.slice(0, MAX_ITEMS).map(shrinkForDisplay);
  return list.length > MAX_ITEMS ? [...shown, '… ' + String(list.length - MAX_ITEMS) + ' more'] : shown;
}

function shrinkObject(object: Record<string, unknown>): Record<string, unknown> {
  const keys = Object.keys(object);
  const shown = keys.slice(0, 12);
  const copy: Record<string, unknown> = {};
  for (const key of shown) copy[key] = shrinkForDisplay(object[key]);
  if (keys.length > shown.length) copy['…'] = String(keys.length - shown.length) + ' more keys';
  return copy;
}

export function payloadText(payload: unknown): string {
  return payload === null || payload === undefined
    ? 'Nothing loaded yet.'
    : JSON.stringify(shrinkForDisplay(payload), null, 2);
}

export function isServerInfo(value: unknown): value is ServerInfo {
  if (value === null || typeof value !== 'object') return false;
  const info = value as Partial<ServerInfo>;
  return typeof info.server === 'string' && typeof info.version === 'string' && Array.isArray(info.files);
}

/** Seconds since the server started, counted from the page clock so it keeps moving between fetches. */
export function uptimeSeconds(info: { started_at: number; uptime_s: number }, nowMs: number): number {
  if (!Number.isFinite(info.started_at)) return info.uptime_s;
  return Math.max(0, nowMs / 1000 - info.started_at);
}

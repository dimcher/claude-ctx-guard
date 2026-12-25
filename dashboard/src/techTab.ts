import {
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
  resultLabel,
  uptimeSeconds,
  type ConfigRow,
  type GroupedResults,
  type HookRow,
  type ResultGroupId,
  type ServerInfo,
} from './techView';

interface HookGroup {
  event: string;
  note: string;
  hooks: string[];
}

interface DataFile {
  name: string;
  writtenBy: string;
}

interface ApiEntry {
  path: string;
  text: string;
  payload: () => unknown;
}

interface TechState {
  info: ServerInfo | null;
  config: Record<string, SettingsConfigInfo> | null;
}

/** The Claude Code event that runs each hook. Checked against scripts/hooks.list by tests/test_tech_tab_components.py. */
export const HOOK_GROUPS: readonly HookGroup[] = [
  { event: 'PreToolUse', note: 'Before Bash and Read', hooks: ['context-guard'] },
  { event: 'PostToolUse', note: 'After Bash and MCP tools', hooks: ['bash-budget', 'output-budget'] },
  { event: 'SessionStart', note: 'After a compact', hooks: ['context-guard'] },
  { event: 'UserPromptSubmit', note: 'Every prompt', hooks: ['ctxwarn', 'ctx-status', 'recall'] },
  { event: 'Notification', note: 'Session goes idle', hooks: ['idle-compact'] },
  { event: 'Stop', note: 'Turn ends', hooks: ['session-snapshot'] },
  { event: 'statusLine', note: 'Status bar', hooks: ['ctx-statusline'] },
  {
    event: 'By hand or from another hook',
    note: 'Reports and helpers',
    hooks: ['calibrate-thresholds', 'health-dashboard', 'context-base', 'context-guard-filter'],
  },
];

const DATA_FILES: readonly DataFile[] = [
  { name: 'log.jsonl', writtenBy: 'every hook' },
  { name: 'session-outcomes.jsonl', writtenBy: 'session-snapshot and idle-compact' },
  { name: 'recall.db', writtenBy: 'recall' },
];

const DOCS_BASE = 'https://github.com/dimcher/context-guard/blob/master/docs/';
const DOC_LINKS: ReadonlyArray<[string, string]> = [
  ['How it works', 'how-it-works'],
  ['Observability', 'observability'],
  ['Dashboard', 'dashboard'],
  ['Configuration', 'configuration'],
];

const state: TechState = { info: null, config: null };

/** API rows the user opened, so a live re-render keeps them open. */
const openApiPaths = new Set<string>();

let loading: Promise<void> | null = null;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className = '',
  text = '',
  title = '',
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  if (title) node.title = title;
  return node;
}

function section(title: string, note = ''): HTMLElement {
  const box = el('div', 'tech-section');
  box.append(el('h2', '', title));
  if (note) box.append(el('p', 'tech-note', note));
  return box;
}

function tableWrap(headers: string[], rows: HTMLElement[]): HTMLElement {
  const wrap = el('div', 'table-wrapper');
  const table = el('table', 'hook-table');
  const head = el('tr');
  head.append(...headers.map((text) => el('th', '', text)));
  const thead = el('thead');
  thead.append(head);
  table.append(thead);
  const body = el('tbody');
  body.append(...rows);
  table.append(body);
  wrap.append(table);
  return wrap;
}

function cell(text: string, className = '', title = ''): HTMLElement {
  return el('td', className, text, title);
}

function systemFact(label: string, value: string): HTMLElement {
  const fact = el('div', 'tech-fact');
  fact.append(el('span', 'tech-fact-label', label), el('span', 'tech-fact-value', value));
  return fact;
}

function fileLine(file: ServerInfo['files'][number], nowMs: number): HTMLElement {
  const ago = formatAgo(file.mtime, nowMs);
  const line = el('div', 'tech-file', '', file.path);
  line.append(el('span', 'tech-file-name', file.name));
  line.append(el('span', 'tech-file-size', formatBytes(file.bytes)));
  line.append(el('span', 'tech-file-time', ago ? 'updated ' + ago : ''));
  return line;
}

function renderSystem(info: ServerInfo | null, nowMs: number): HTMLElement | null {
  if (!info) return null;
  const box = section('System');
  const facts = el('div', 'tech-facts');
  facts.append(
    systemFact('Server', info.server === 'rust' ? 'Rust' : 'Python'),
    systemFact('Version', info.version),
    systemFact('Running for', formatUptime(uptimeSeconds(info, nowMs))),
    systemFact('Port', String(info.port)),
  );
  box.append(facts);
  const files = el('div', 'tech-files');
  files.append(...info.files.map((file) => fileLine(file, nowMs)));
  box.append(files);
  return box;
}

function configTableRow(row: ConfigRow): HTMLElement {
  const tr = el('tr', row.changed ? 'tech-changed' : '');
  tr.append(cell(row.key, 'hook-name'), cell(row.value));
  tr.append(cell(row.defaultValue), cell(row.source), cell(row.range));
  if (row.changed) tr.title = 'Different from the default';
  return tr;
}

function renderConfig(config: TechState['config']): HTMLElement | null {
  if (!config) return null;
  const box = section('Settings in use', 'Rows in colour are different from the default.');
  const rows = configRows(config).map(configTableRow);
  box.append(tableWrap(['Setting', 'Value', 'Default', 'Source', 'Allowed range'], rows));
  return box;
}

function resultsBar(row: HookRow): HTMLElement {
  const summary = row.segments.map((s) => s.label + ': ' + String(s.count)).join(', ');
  const bar = el('div', 'tech-stack', '', summary);
  bar.setAttribute('role', 'img');
  bar.setAttribute('aria-label', summary);
  row.segments.forEach((segment) => {
    const part = el('span', 'tech-seg tech-g-' + segment.group, '', segment.label + ': ' + String(segment.count));
    part.style.flexGrow = String(segment.count);
    bar.append(part);
  });
  return bar;
}

function hookTableRow(row: HookRow, showLastRun: boolean): HTMLElement {
  const tr = el('tr');
  const lastError = row.lastError ? cell(row.lastError, 'tech-error', row.lastErrorFull) : cell('none');
  tr.append(cell(row.name, 'hook-name'), cell(String(row.runs)), cell(String(row.errors)));
  tr.append(cell(row.errorRate.toFixed(1) + '%'), lastError);
  if (showLastRun) tr.append(cell(row.lastRunAgo));
  const barCell = el('td', 'tech-bar-cell');
  barCell.append(resultsBar(row));
  tr.append(barCell);
  return tr;
}

function renderHooks(stats: StatsData | null, nowMs: number): HTMLElement {
  const box = section(
    'Hooks, for the selected range',
    'Bars show what each hook logged. Hover a part to see its count.',
  );
  if (!stats || Object.keys(stats.hooks).length === 0) {
    box.append(el('p', 'tech-empty', 'No hook data in this range.'));
    return box;
  }
  const rows = hookRows(stats.hooks, nowMs);
  const showLastRun = hasLastRun(rows);
  const headers = ['Hook', 'Runs', 'Errors', 'Error rate', 'Last error'];
  if (showLastRun) headers.push('Last run');
  headers.push('Results');
  box.append(
    tableWrap(
      headers,
      rows.map((row) => hookTableRow(row, showLastRun)),
    ),
  );
  return box;
}

function eventRow(name: string, count: number, max: number, group: ResultGroupId): HTMLElement {
  const row = el('div', 'tech-event', '', resultLabel(name) + ': ' + String(count));
  const track = el('div', 'tech-track');
  const fill = el('div', 'tech-fill tech-g-' + group);
  fill.style.width = String(max > 0 ? Math.max(2, (count / max) * 100) : 0) + '%';
  track.append(fill);
  row.append(el('span', 'tech-event-name', resultLabel(name)), track, el('span', 'tech-event-count', String(count)));
  return row;
}

function eventGroup(entry: GroupedResults, max: number): HTMLElement {
  const box = el('div', 'tech-event-group', '', entry.group.hint);
  const head = el('div', 'tech-event-head');
  head.append(el('span', 'tech-g-dot tech-g-' + entry.group.id), el('strong', '', entry.group.label));
  head.append(el('span', 'tech-event-total', String(entry.total) + ' events'));
  box.append(head);
  box.append(...entry.items.map((item) => eventRow(item.name, item.count, max, entry.group.id)));
  return box;
}

function renderIdleEvents(stats: StatsData | null): HTMLElement {
  const box = section('Idle-compact events, for the selected range');
  const results = stats?.hooks['idle-compact']?.results ?? {};
  const groups = groupResults(results);
  if (groups.length === 0) {
    box.append(el('p', 'tech-empty', 'No idle-compact events in this range.'));
    return box;
  }
  const max = Math.max(...groups.flatMap((g) => g.items.map((i) => i.count)));
  const skipLine = mostCommonSkipText(results);
  if (skipLine) box.append(el('p', 'tech-highlight', skipLine));
  box.append(...groups.map((entry) => eventGroup(entry, max)));
  box.append(el('p', 'tech-note', 'These are events in the log, not runs. One run can write several events.'));
  return box;
}

function chip(name: string): HTMLElement {
  return el('span', 'tech-chip', name);
}

function groupBox(group: HookGroup): HTMLElement {
  const box = el('div', 'tech-comp-box');
  box.append(el('strong', '', group.event), el('span', 'tech-comp-note', group.note));
  const chips = el('div', 'tech-chips');
  chips.append(...group.hooks.map((hook) => chip(hook)));
  box.append(chips);
  return box;
}

function fileBox(file: DataFile): HTMLElement {
  const box = el('div', 'tech-comp-box tech-comp-file');
  box.append(el('strong', '', file.name), el('span', 'tech-comp-note', 'written by ' + file.writtenBy));
  return box;
}

function layer(label: string, boxes: HTMLElement[]): HTMLElement {
  const row = el('div', 'tech-layer');
  row.append(el('div', 'tech-layer-label', label));
  const items = el('div', 'tech-layer-items');
  items.append(...boxes);
  row.append(items);
  return row;
}

function serverBox(info: ServerInfo | null): HTMLElement {
  const kind = info ? (info.server === 'rust' ? 'Rust' : 'Python') : 'Python or Rust';
  const box = el('div', 'tech-comp-box tech-comp-server');
  box.append(
    el('strong', '', 'Dashboard server'),
    el('span', 'tech-comp-note', kind + ', reads the files, serves this page'),
  );
  return box;
}

function trayBox(): HTMLElement {
  const box = el('div', 'tech-comp-box tech-comp-server');
  box.append(el('strong', '', 'Tray app'), el('span', 'tech-comp-note', 'menu bar icon, opens this dashboard'));
  return box;
}

function renderComponents(info: ServerInfo | null): HTMLElement {
  const box = section('How the parts fit', 'Claude Code runs the hooks. The hooks write files. The server reads them.');
  const diagram = el('div', 'tech-diagram');
  diagram.append(
    layer('Claude Code event runs', HOOK_GROUPS.map(groupBox)),
    layer('Files in ~/.claude/context-guard', DATA_FILES.map(fileBox)),
    layer('Viewers', [serverBox(info), trayBox()]),
  );
  box.append(diagram);
  return box;
}

function apiEntries(): ApiEntry[] {
  return [
    {
      path: '/api/stats',
      text: 'Counts per hook, tokens, compaction and idle-compact totals.',
      payload: () => window.__lastStats,
    },
    {
      path: '/api/timeline',
      text: 'Tokens over time, compactions and activity per hour.',
      payload: () => window.__lastTimeline,
    },
    {
      path: '/api/live',
      text: 'Live stream. Sends the stats and timeline again every few seconds.',
      payload: () => window.__lastStats,
    },
    {
      path: '/api/config',
      text: 'Every setting with its value, default and allowed range.',
      payload: () => state.config && { config: state.config },
    },
    { path: '/api/info', text: 'Server kind, version, uptime and data files.', payload: () => state.info },
  ];
}

function rememberOpen(path: string, open: boolean): void {
  if (open) openApiPaths.add(path);
  else openApiPaths.delete(path);
}

function apiItem(entry: ApiEntry): HTMLElement {
  const details = el('details', 'tech-api');
  details.open = openApiPaths.has(entry.path);
  details.addEventListener('toggle', () => {
    rememberOpen(entry.path, details.open);
  });
  const summary = el('summary');
  summary.append(el('code', '', entry.path), el('span', 'tech-api-text', entry.text));
  details.append(summary, el('pre', 'tech-payload', payloadText(entry.payload())));
  return details;
}

function renderApi(): HTMLElement {
  const box = section('API', 'Open a row to see the last answer this page received.');
  box.append(...apiEntries().map((entry) => apiItem(entry)));
  return box;
}

function renderMore(): HTMLElement {
  const box = section('More');
  const list = el('ul', 'tech-links');
  DOC_LINKS.forEach(([label, page]) => {
    const link = el('a', '', label);
    link.href = DOCS_BASE + page + '.md';
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    const item = el('li');
    item.append(link);
    list.append(item);
  });
  box.append(list);
  return box;
}

/** Draws every section of the tab from the latest stats and what the tab fetched. */
export function renderTechTab(stats: StatsData | null): void {
  const root = document.getElementById('tech-root');
  if (!root) return;
  const nowMs = Date.now();
  const parts = [
    renderSystem(state.info, nowMs),
    renderConfig(state.config),
    renderHooks(stats, nowMs),
    renderIdleEvents(stats),
    renderComponents(state.info),
    renderApi(),
    renderMore(),
  ];
  root.replaceChildren(...parts.filter((part): part is HTMLElement => part !== null));
}

async function fetchJson(path: string): Promise<unknown> {
  const response = await fetch(path, { signal: AbortSignal.timeout(10000) });
  if (!response.ok) throw new Error('HTTP ' + String(response.status));
  return response.json();
}

async function loadInfo(): Promise<void> {
  try {
    const body = await fetchJson('/api/info');
    state.info = isServerInfo(body) ? body : null;
  } catch {
    state.info = null;
  }
}

async function loadConfig(): Promise<void> {
  try {
    const body = (await fetchJson('/api/config')) as SettingsData;
    state.config = body.config;
  } catch {
    state.config = null;
  }
}

/** Called when the tab opens: shows what is known now, then fetches info and config and draws again. */
export async function openTechTab(stats: StatsData | null): Promise<void> {
  safeRender(stats);
  loading ??= Promise.all([loadInfo(), loadConfig()]).then(() => undefined);
  await loading;
  loading = null;
  if (isTechTabActive()) safeRender(window.__lastStats);
}

function safeRender(stats: StatsData | null): void {
  try {
    renderTechTab(stats);
  } catch (error) {
    console.error('Technical Details tab failed to draw', error);
  }
}

export function isTechTabActive(): boolean {
  return document.getElementById('panel-tech')?.classList.contains('active') ?? false;
}

import { renderTokenChart, resetTokenChart } from './tokenChart';
import { changedSettings, matchingPreset, type FieldState } from './presets';
import { liveStatusText } from './liveStatus';
import { pollingDelayMs } from './streamFallback';
import { requireElement } from './dom';
import { recallCardView } from './recallCard';
import { isTechTabActive, openTechTab, renderTechTab } from './techTab';

/* ── State ──────────────────────────────────────────────────── */
let savingsChart: ChartInstance | null = null;
let idleChart: ChartInstance | null = null;
let activityChart: ChartInstance | null = null;
let eventSource: EventSource | null = null;
let streamFailingSince: number | null = null;
let graceTimer: ReturnType<typeof setTimeout> | null = null;
let activityResolution: string = 'hours'; // 'minutes' or 'hours'
let currentDateFilterDays: number = 1; // 0 = All, otherwise days back from now

/* ── Date Filter ─────────────────────────────────────────────── */
function setDateFilter(days: number): void {
  currentDateFilterDays = days;
  document.querySelectorAll('.date-filter-btn').forEach((btn) => {
    btn.classList.toggle('active', Number((btn as HTMLElement).dataset.days) === days);
  });
  reloadForDateFilter();
}

function dateFilterQuery(): string {
  return currentDateFilterDays > 0 ? '?days=' + currentDateFilterDays : '';
}

function reloadForDateFilter(): void {
  connectSSE();
  if (pollTimer) void loadData();
}

function renderData(stats: StatsData, timeline: TimelineData): void {
  updateStats(stats, timeline);
  updateHookTable(stats.hooks);
  updateCompactionTable(stats.compaction.events ?? []);
  if (isTechTabActive()) renderTechTab(stats);
  updateCharts(timeline, stats);
}

/* ── Theme ──────────────────────────────────────────────────── */
function getPreferredTheme(): string {
  const stored = localStorage.getItem('ctx-guard-theme');
  if (stored) return stored;
  return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

function applyTheme(theme: string): void {
  document.documentElement.setAttribute('data-theme', theme);
  requireElement('theme-icon').textContent = theme === 'dark' ? '☀️' : '🌙';
  localStorage.setItem('ctx-guard-theme', theme);
  resetTokenChart();
  if (window.__lastTimeline && window.__lastStats) updateCharts(window.__lastTimeline, window.__lastStats);
}

function toggleTheme(): void {
  const current = document.documentElement.getAttribute('data-theme') || 'dark';
  applyTheme(current === 'dark' ? 'light' : 'dark');
}

// Initialize theme
applyTheme(getPreferredTheme());

/* ── Formatting helpers ─────────────────────────────────────── */
const HTML_ESCAPES: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
};

function escapeHtml(value: unknown): string {
  return String(value).replace(/[&<>"']/g, (ch: string) => HTML_ESCAPES[ch]);
}

function formatNumber(n: number | null | undefined): string {
  if (n == null || isNaN(n)) return '—';
  if (n >= 1000000) return (n / 1000000).toFixed(1) + 'M';
  if (n >= 1000) return (n / 1000).toFixed(1) + 'k';
  return Math.round(n).toLocaleString();
}

function formatTime(ts: number | null | undefined): string {
  if (!ts) return '';
  const d = new Date(ts * 1000);
  return (
    d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' }) +
    ' ' +
    d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
  );
}

function getChartColors(): ChartColors {
  const style = getComputedStyle(document.documentElement);
  return {
    text: style.getPropertyValue('--text-secondary').trim(),
    grid: style.getPropertyValue('--border').trim(),
    accent: style.getPropertyValue('--accent').trim(),
    green: style.getPropertyValue('--green').trim(),
    red: style.getPropertyValue('--red').trim(),
    orange: style.getPropertyValue('--orange').trim(),
    purple: style.getPropertyValue('--purple').trim(),
  };
}

/* ── Resolution toggle ──────────────────────────────────────── */
function setResolution(res: string): void {
  activityResolution = res;
  requireElement('res-minutes').setAttribute('aria-pressed', String(res === 'minutes'));
  requireElement('res-hours').setAttribute('aria-pressed', String(res === 'hours'));
  requireElement('res-minutes').style.background = res === 'minutes' ? 'var(--accent-subtle)' : '';
  requireElement('res-minutes').style.borderColor = res === 'minutes' ? 'var(--accent)' : '';
  requireElement('res-hours').style.background = res === 'hours' ? 'var(--accent-subtle)' : '';
  requireElement('res-hours').style.borderColor = res === 'hours' ? 'var(--accent)' : '';
  // Re-render activity chart with new resolution
  if (window.__lastTimeline && window.__lastStats) {
    updateCharts(window.__lastTimeline, window.__lastStats);
  }
}

/* ── Live SSE connection ────────────────────────────────────── */
function clearGraceTimer(): void {
  if (graceTimer) clearTimeout(graceTimer);
  graceTimer = null;
}

function closeStream(): void {
  clearGraceTimer();
  streamFailingSince = null;
  if (eventSource) eventSource.close();
  eventSource = null;
}

function checkFailingStream(source: EventSource): void {
  if (source !== eventSource || streamFailingSince === null) return;
  const delay = pollingDelayMs(streamFailingSince, Date.now(), source.readyState === EventSource.CLOSED);
  if (delay === 0) {
    fallbackToPolling();
  } else if (!graceTimer) {
    graceTimer = setTimeout(() => {
      graceTimer = null;
      checkFailingStream(source);
    }, delay);
  }
}

function connectSSE(): void {
  closeStream();
  const statusDot = requireElement('status-dot');
  const statusText = requireElement('status-text');
  const errorBanner = requireElement('error-banner');

  statusDot.className = 'status-dot';
  statusText.textContent = 'Connecting…';

  const source = new EventSource('/api/live' + dateFilterQuery());
  eventSource = source;

  source.onopen = (): void => {
    clearGraceTimer();
    streamFailingSince = null;
    stopPolling();
    statusDot.className = 'status-dot live';
    statusText.textContent = liveStatusText(window.__lastTimeline, new Date().toLocaleTimeString());
    errorBanner.classList.remove('visible');
  };

  source.onmessage = (event: MessageEvent<string>): void => {
    try {
      const data = JSON.parse(event.data) as { stats: StatsData; timeline: TimelineData };
      window.__lastStats = data.stats;
      window.__lastTimeline = data.timeline;
      renderData(data.stats, data.timeline);
      statusText.textContent = liveStatusText(data.timeline, new Date().toLocaleTimeString());
    } catch (e) {
      console.error('SSE parse error:', e);
    }
  };

  source.onerror = (): void => {
    if (!pollTimer) {
      statusDot.className = 'status-dot error';
      statusText.textContent = 'Reconnecting…';
    }
    if (streamFailingSince === null) streamFailingSince = Date.now();
    checkFailingStream(source);
  };
}

/* ── Fallback polling when SSE unavailable ──────────────────── */
let pollTimer: ReturnType<typeof setInterval> | null = null;
async function loadData(): Promise<void> {
  const statusDot = requireElement('status-dot');
  const statusText = requireElement('status-text');
  const errorBanner = requireElement('error-banner');

  statusDot.className = 'status-dot';
  statusText.textContent = 'Loading…';
  errorBanner.classList.remove('visible');

  try {
    const [statsRes, timelineRes] = await Promise.all([
      fetch('/api/stats' + dateFilterQuery(), { signal: AbortSignal.timeout(10000) }),
      fetch('/api/timeline' + dateFilterQuery(), { signal: AbortSignal.timeout(10000) }),
    ]);

    if (!statsRes.ok || !timelineRes.ok) throw new Error(`HTTP ${statsRes.status}/${timelineRes.status}`);

    const stats = (await statsRes.json()) as StatsData;
    const timeline = (await timelineRes.json()) as TimelineData;

    window.__lastStats = stats;
    window.__lastTimeline = timeline;

    renderData(stats, timeline);

    statusDot.className = 'status-dot live';
    statusText.textContent = liveStatusText(timeline, new Date().toLocaleTimeString());
    errorBanner.classList.remove('visible');
  } catch (e: unknown) {
    statusDot.className = 'status-dot error';
    statusText.textContent = 'Error';
    requireElement('error-message').textContent =
      'Failed to load data: ' + (e instanceof Error ? e.message : String(e));
    errorBanner.classList.add('visible');
  }
}

function stopPolling(): void {
  if (pollTimer) clearInterval(pollTimer);
  pollTimer = null;
}

function pollOnce(): void {
  if (eventSource && eventSource.readyState === EventSource.CLOSED) connectSSE();
  void loadData();
}

function fallbackToPolling(): void {
  if (pollTimer) return;
  requireElement('status-text').textContent = 'Disconnected — using polling';
  void loadData();
  pollTimer = setInterval(pollOnce, 30000);
}

/* ── Stats cards ────────────────────────────────────────────── */
function updateRecallCard(set: (id: string, val: string | number) => void, recall: RecallStats | undefined): void {
  const view = recallCardView(recall, formatNumber);
  set('stat-recall', view.value);
  set('stat-recall-hit-rate', view.hitRate);
  set('stat-recall-tokens', view.tokens);
  set('stat-recall-index', view.indexRuns);
  set('stat-recall-errors', view.errors);
  requireElement('recall-card').classList.toggle('stat-card-empty', view.empty);
}

function updateStats(s: StatsData, timeline: TimelineData): void {
  const set = (id: string, val: string | number): void => {
    const el = requireElement(id);
    el.textContent = String(val);
    el.classList.remove('skeleton', 'skeleton-value', 'skeleton-detail');
  };
  set('stat-log-entries', formatNumber(s.log_entries));
  set('stat-outcomes', formatNumber(s.session_outcomes));
  set('stat-avg-tokens', formatNumber(s.tokens.avg));
  set('stat-max-tokens', 'Max: ' + formatNumber(s.tokens.max));
  set('stat-compactions', s.compaction.total_compacted);
  set('stat-savings', 'Avg: ' + formatNumber(s.compaction.avg_savings));

  const rate = s.idle_compact.confirmation_rate;
  set('stat-idle-rate', rate + '%');
  set('stat-idle-detail', s.idle_compact.confirmed + '/' + s.idle_compact.sent + ' confirmed');
  set('stat-total-savings', formatNumber(s.compaction.total_savings));
  set('stat-avg-savings', 'Max: ' + formatNumber(s.compaction.max_savings));
  updateRecallCard(set, s.recall);

  // Update date range indicator from timeline data
  const rangeEl = requireElement('date-range-indicator');
  const rangeText = requireElement('date-range-text');
  const headerRange = document.getElementById('header-date-range');
  const headerSavings = document.getElementById('header-total-savings');
  if (timeline.token_timeline.length > 0) {
    const timestamps = timeline.token_timeline
      .map((p: TimelinePoint) => p.ts)
      .filter((t: number) => typeof t === 'number');
    if (timestamps.length > 0) {
      const minTs = Math.min(...timestamps);
      const maxTs = Math.max(...timestamps);
      const fmtOpts: Intl.DateTimeFormatOptions = {
        month: 'short',
        day: 'numeric',
        hour: 'numeric',
        minute: '2-digit',
      };
      const fromStr = new Date(minTs * 1000).toLocaleString(undefined, fmtOpts);
      const toStr = new Date(maxTs * 1000).toLocaleString(undefined, fmtOpts);
      const rangeStr = fromStr + ' — ' + toStr;
      rangeText.textContent = 'Data range: ' + rangeStr;
      rangeEl.style.display = 'block';
      if (headerRange) headerRange.textContent = rangeStr;
    } else {
      rangeEl.style.display = 'none';
      if (headerRange) headerRange.textContent = '';
    }
  } else {
    rangeEl.style.display = 'none';
    if (headerRange) headerRange.textContent = '';
  }
  if (headerSavings) headerSavings.textContent = 'Total Savings: ' + formatNumber(s.compaction.total_savings);
}

/* ── Compaction events table: implicit compactions from token drops ── */
function updateCompactionTable(compactEvents: CompactEvent[]): void {
  const ceBody = requireElement('compaction-events-body');
  const ceEmpty = requireElement('compaction-events-empty');
  const ceTable = requireElement('compaction-events-table');
  if (compactEvents.length > 0) {
    ceTable.style.display = '';
    ceEmpty.style.display = 'none';
    ceBody.innerHTML = compactEvents
      .slice()
      .reverse()
      .map((e: CompactEvent) => {
        const time = new Date(e.ts * 1000).toLocaleTimeString();
        const savedK = (e.saved / 1000).toFixed(1) + 'k';
        const beforeK = (e.before / 1000).toFixed(1) + 'k';
        const afterK = (e.after / 1000).toFixed(1) + 'k';
        return `<tr>
        <td>${escapeHtml(time)}</td>
        <td>${escapeHtml(e.session_id || '-')}</td>
        <td>${escapeHtml(beforeK)}</td>
        <td>${escapeHtml(afterK)}</td>
        <td style="color:var(--green,#4ade80);font-weight:600;">-${escapeHtml(savedK)}</td>
      </tr>`;
      })
      .join('');
  } else {
    ceTable.style.display = 'none';
    ceEmpty.style.display = '';
  }
}

/** Chart.js comes from a CDN, so offline the page has to work without it. */
function chartsAvailable(): boolean {
  return typeof Chart !== 'undefined';
}

/* ── Charts ─────────────────────────────────────────────────── */
function updateCharts(timeline: TimelineData, stats: StatsData): void {
  if (!chartsAvailable()) return;
  const c = getChartColors();
  const commonScales = {
    x: { ticks: { color: c.text, maxTicksLimit: 10, font: { size: 11 } }, grid: { color: c.grid, drawBorder: false } },
    y: {
      ticks: {
        color: c.text,
        callback: (v: number | string) => formatNumber(typeof v === 'string' ? parseFloat(v) : v),
        font: { size: 11 },
      },
      grid: { color: c.grid, drawBorder: false },
    },
  };
  const legendOpts = {
    labels: { color: c.text, font: { size: 11 }, usePointStyle: true, pointStyleWidth: 8, padding: 16 },
  };

  const hasTokens = timeline.token_timeline.length > 0;
  requireElement('token-chart-wrap').style.display = hasTokens ? '' : 'none';
  requireElement('token-empty').style.display = hasTokens ? 'none' : '';
  if (hasTokens) renderTokenChart(document.getElementById('tokenChart') as HTMLCanvasElement, timeline, stats, c);

  // Savings chart
  const hasSavings = timeline.compact_events.length > 0;
  requireElement('savingsChart').style.display = hasSavings ? '' : 'none';
  requireElement('savings-empty').style.display = hasSavings ? 'none' : '';
  if (hasSavings) {
    if (savingsChart) savingsChart.destroy();
    savingsChart = new Chart(document.getElementById('savingsChart') as HTMLCanvasElement, {
      type: 'bar',
      data: {
        labels: timeline.compact_events.map((e: CompactEvent) => formatTime(e.ts)),
        datasets: [
          {
            label: 'Tokens Saved',
            data: timeline.compact_events.map((e: CompactEvent) => e.saved),
            backgroundColor: c.green + '99',
            borderColor: c.green,
            borderWidth: 1,
            borderRadius: 4,
          },
        ],
      },
      options: {
        responsive: true,
        maintainAspectRatio: false,
        plugins: { legend: legendOpts },
        scales: commonScales,
      },
    });
  }

  // Idle-compact outcomes — detailed skip reason breakdown
  if (idleChart) idleChart.destroy();
  const skipReasons = stats.idle_compact.skip_reasons || {};
  const sentUnconfirmed = Math.max(0, stats.idle_compact.sent - stats.idle_compact.confirmed);
  const reasonLabels = Object.keys(skipReasons);
  let idleLabels: string[], idleData: number[], idleColors: string[];
  if (reasonLabels.length > 0) {
    idleLabels = ['Confirmed', ...reasonLabels, 'Sent (unconfirmed)'];
    idleData = [stats.idle_compact.confirmed, ...reasonLabels.map((r: string) => skipReasons[r]), sentUnconfirmed];
    const reasonPalette = [c.orange, c.purple, '#79c0ff', '#56d364', '#e3b341', '#f778ba', '#a5d6ff'];
    idleColors = [c.green, ...reasonPalette.slice(0, reasonLabels.length), c.red];
  } else {
    idleLabels = ['Confirmed', 'Skipped', 'Sent (unconfirmed)'];
    idleData = [stats.idle_compact.confirmed, stats.idle_compact.skipped, sentUnconfirmed];
    idleColors = [c.green, c.orange, c.red];
  }
  idleChart = new Chart(document.getElementById('idleChart') as HTMLCanvasElement, {
    type: 'doughnut',
    data: {
      labels: idleLabels,
      datasets: [
        {
          data: idleData,
          backgroundColor: idleColors,
          borderWidth: 0,
          hoverOffset: 6,
        },
      ],
    },
    options: {
      responsive: true,
      maintainAspectRatio: false,
      cutout: '65%',
      plugins: { legend: { ...legendOpts, position: 'bottom' } },
    },
  });

  // Hook activity stacked bar — uses selected resolution (minutes or hours)
  if (activityChart) activityChart.destroy();
  const activityData = activityResolution === 'minutes' ? timeline.minute_activity : timeline.hourly_activity;
  const timeKeys = Object.keys(activityData).sort();
  const hookNames = [...new Set(timeKeys.flatMap((k: string) => Object.keys(activityData[k])))];
  const palette = [c.accent, c.green, c.orange, c.red, c.purple, '#79c0ff', '#56d364', '#e3b341'];
  // For minute view, show only last 60 entries to keep chart readable
  const displayKeys = activityResolution === 'minutes' ? timeKeys.slice(-60) : timeKeys;
  activityChart = new Chart(document.getElementById('activityChart') as HTMLCanvasElement, {
    type: 'bar',
    data: {
      labels: displayKeys,
      datasets: hookNames.map((hook: string, i: number) => ({
        label: hook,
        data: displayKeys.map((k: string) => activityData[k][hook] || 0),
        backgroundColor: palette[i % palette.length] + '88',
        borderColor: palette[i % palette.length],
        borderWidth: 1,
        borderRadius: 2,
      })),
    },
    options: {
      responsive: true,
      maintainAspectRatio: false,
      interaction: { mode: 'index', intersect: false },
      plugins: { legend: { ...legendOpts, maxHeight: 60 } },
      scales: {
        x: {
          ...commonScales.x,
          stacked: true,
          ticks: { ...commonScales.x.ticks, maxTicksLimit: activityResolution === 'minutes' ? 15 : 12 },
        },
        y: { ...commonScales.y, stacked: true },
      },
    },
  });
}

/* ── Hook table ─────────────────────────────────────────────── */
function updateHookTable(hooks: Record<string, HookInfo>): void {
  const tbody = requireElement('hook-table-body');
  const sorted = Object.entries(hooks).sort((a: [string, HookInfo], b: [string, HookInfo]) => b[1].total - a[1].total);
  if (sorted.length === 0) {
    tbody.innerHTML = '<tr><td colspan="5" class="empty-state">No hook data available</td></tr>';
    return;
  }
  tbody.innerHTML = sorted
    .map(([name, info]: [string, HookInfo]) => {
      const errorRate = info.total > 0 ? (info.errors / info.total) * 100 : 0;
      let badgeClass = 'badge-green',
        statusText = 'Healthy';
      if (errorRate > 10) {
        badgeClass = 'badge-red';
        statusText = 'Degraded';
      } else if (errorRate > 2) {
        badgeClass = 'badge-orange';
        statusText = 'Warning';
      }
      const errorTooltip = info.last_error
        ? ` title="${escapeHtml(info.last_error)}" style="cursor:help;border-bottom:1px dotted var(--text-tertiary);"`
        : '';
      const errorCell =
        info.errors > 0 && info.last_error
          ? `<td${errorTooltip}>${escapeHtml(info.errors)}</td>`
          : `<td>${escapeHtml(info.errors)}</td>`;
      return `<tr>
      <td class="hook-name">${escapeHtml(name)}</td>
      <td>${escapeHtml(formatNumber(info.total))}</td>
      ${errorCell}
      <td>${errorRate.toFixed(1)}%</td>
      <td><span class="badge ${badgeClass}">${statusText}</span></td>
    </tr>`;
    })
    .join('');
}

/* ── Tab switching ──────────────────────────────────────────── */
function switchTab(tabName: string): void {
  document.querySelectorAll('.tab-btn').forEach((btn: Element) => {
    const isActive = btn.id === 'tab-' + tabName;
    btn.classList.toggle('active', isActive);
    btn.setAttribute('aria-selected', String(isActive));
  });
  document.querySelectorAll('.tab-panel').forEach((panel: Element) => {
    panel.classList.toggle('active', panel.id === 'panel-' + tabName);
  });
  // Load settings data on first visit — coupled to tab visibility so it fires
  // reliably regardless of whether earlier JS initialization succeeded.
  if (tabName === 'settings' && !_settingsData) void loadSettings();
  if (tabName === 'about' && !_aboutLoaded) void loadAbout();
  if (tabName === 'tech') void openTechTab(window.__lastStats);
}

/* ── Settings tab logic ─────────────────────────────────────── */
let _settingsData: SettingsData | null = null;

const SETTING_LABELS: Record<string, string> = {
  idle_compact_tokens: 'Compaction Threshold',
  idle_compact_ceiling: 'Context Ceiling',
  idle_compact_cache_ratio: 'Cache Skip Ratio',
  idle_compact_wait: 'Idle Wait (seconds)',
};

const SETTING_DESCS: Record<string, string> = {
  idle_compact_tokens: 'Token count at which idle-compact triggers compaction evaluation.',
  idle_compact_ceiling: 'Hard upper limit for context tokens before forced compaction.',
  idle_compact_cache_ratio: 'Skip compaction when cache ratio exceeds this value (0.0–1.0).',
  idle_compact_wait: 'Seconds of user inactivity before idle-compact fires.',
};

async function loadSettings(): Promise<void> {
  try {
    const resp = await fetch('/api/config');
    if (!resp.ok) throw new Error('Failed to load config');
    _settingsData = (await resp.json()) as SettingsData;
    renderSettings(_settingsData);
  } catch (e: unknown) {
    requireElement('settings-grid').innerHTML =
      '<div class="setting-card"><p style="color:var(--red)">Failed to load configuration: ' +
      escapeHtml(e instanceof Error ? e.message : String(e)) +
      '</p></div>';
  }
}

function settingCardHtml(key: string, info: SettingsConfigInfo): string {
  const label = SETTING_LABELS[key] || key;
  const desc = SETTING_DESCS[key] || '';
  const step = key === 'idle_compact_cache_ratio' ? '0.01' : '1';
  const sourceClass =
    info.source === 'env'
      ? 'env'
      : info.source === 'config.json'
        ? 'config'
        : info.source === 'calibrated'
          ? 'calibrated'
          : 'default';
  const inputId = escapeHtml('setting-' + key);
  return (
    '<div class="setting-card">' +
    '<label for="' +
    inputId +
    '">' +
    escapeHtml(label) +
    '</label>' +
    '<div class="setting-desc">' +
    escapeHtml(desc) +
    '</div>' +
    '<input type="number" id="' +
    inputId +
    '" ' +
    'value="' +
    escapeHtml(info.value) +
    '" ' +
    'step="' +
    step +
    '" ' +
    (info.min != null ? 'min="' + escapeHtml(info.min) + '" ' : '') +
    (info.max != null ? 'max="' + escapeHtml(info.max) + '" ' : '') +
    'data-min="' +
    escapeHtml(info.min || 0) +
    '" data-max="' +
    escapeHtml(info.max || 999999) +
    '" />' +
    '<div class="setting-meta">' +
    '<span>Default: ' +
    escapeHtml(info.default != null ? info.default : '—') +
    '</span>' +
    '<span class="setting-source ' +
    sourceClass +
    '">' +
    escapeHtml(info.source) +
    '</span>' +
    '</div>' +
    '</div>'
  );
}

function renderSettings(data: SettingsData): void {
  const grid = requireElement('settings-grid');
  const config = data.config;
  let html = '';
  for (const [key, info] of Object.entries(config)) {
    html += settingCardHtml(key, info);
  }
  grid.innerHTML = html;
  requireElement('config-path-note').textContent =
    'Config file: ' + (data.config_path || '~/.claude/context-guard/config.json');
  showFeedback('', '');
  highlightMatchingPreset();
}

function settingFieldStates(): Record<string, FieldState> {
  const fields: Record<string, FieldState> = {};
  document.querySelectorAll<HTMLInputElement>('#settings-grid input[id^="setting-"]').forEach((input) => {
    fields[input.id.slice('setting-'.length)] = { raw: input.value, invalid: input.classList.contains('invalid') };
  });
  return fields;
}

function markPresetButtons(activeName: string | null): void {
  document.querySelectorAll<HTMLElement>('.preset-btn').forEach((btn) => {
    const isActive = btn.dataset.arg === activeName;
    btn.classList.toggle('active', isActive);
    btn.setAttribute('aria-pressed', String(isActive));
  });
}

function highlightMatchingPreset(): void {
  const presets = _settingsData?.presets || {};
  markPresetButtons(matchingPreset(settingFieldStates(), presets));
}

function validateSetting(input: HTMLInputElement, min: number, max: number): void {
  const val = parseFloat(input.value);
  if (isNaN(val) || val < min || val > max) {
    input.classList.add('invalid');
  } else {
    input.classList.remove('invalid');
  }
}

function presetNamed(name: string): Record<string, number> | undefined {
  const presets = _settingsData?.presets;
  return presets && name in presets ? presets[name] : undefined;
}

function applyPreset(name: string): void {
  const preset = presetNamed(name);
  if (!preset) return;
  for (const [key, value] of Object.entries(preset)) {
    const input = document.getElementById('setting-' + key) as HTMLInputElement | null;
    if (input) {
      input.value = String(value);
      input.classList.remove('invalid');
    }
  }
  highlightMatchingPreset();
  showFeedback('Preset "' + name + '" applied. Click Save to persist.', 'warning');
}

function shownSettings(): Record<string, unknown> {
  return Object.fromEntries(Object.entries(_settingsData?.config ?? {}).map(([key, info]) => [key, info.value]));
}

async function saveSettings(): Promise<void> {
  const btn = document.getElementById('save-settings-btn') as HTMLButtonElement;
  btn.disabled = true;
  btn.textContent = 'Saving…';

  const fields = settingFieldStates();
  if (Object.values(fields).some((field) => field.invalid)) {
    showFeedback('Fix invalid values (highlighted in red) before saving.', 'error');
    btn.disabled = false;
    btn.textContent = '💾 Save Changes';
    return;
  }

  const updates = changedSettings(fields, shownSettings());
  if (Object.keys(updates).length === 0) {
    showFeedback('Nothing to save: no value was changed.', 'warning');
    btn.disabled = false;
    btn.textContent = '💾 Save Changes';
    return;
  }

  try {
    const resp = await fetch('/api/config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(updates),
    });
    const contentType = resp.headers.get('content-type') || '';
    let result: (SettingsData & { error?: string; message?: string }) | null = null;
    if (contentType.includes('application/json')) {
      result = (await resp.json()) as SettingsData & { error?: string; message?: string };
    }
    if (!resp.ok) {
      const errorMsg = result?.error || result?.message || 'Server returned HTTP ' + resp.status;
      showFeedback(errorMsg, 'error');
    } else if (!result) {
      showFeedback('Save failed: server returned non-JSON response', 'error');
    } else {
      await loadSettings();
      const warnings = result.warnings || [];
      if (warnings.length > 0) {
        showFeedback('Saved with warnings: ' + warnings.join('; '), 'warning');
      } else {
        showFeedback('Configuration saved successfully.', 'success');
      }
    }
  } catch (e: unknown) {
    showFeedback('Save failed: ' + (e instanceof Error ? e.message : String(e)), 'error');
  } finally {
    btn.disabled = false;
    btn.textContent = '💾 Save Changes';
  }
}

function showFeedback(msg: string, type: string): void {
  const el = requireElement('settings-feedback');
  el.className = 'settings-feedback ' + type;
  el.textContent = msg;
  el.style.display = msg ? 'block' : 'none';
}

/* ── About tab logic ───────────────────────────────────────── */
let _aboutLoaded = false;

function formatEpoch(epoch: number | null | undefined): string {
  if (epoch == null || isNaN(epoch)) return '—';
  return new Date(epoch * 1000).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
  });
}

function formatDuration(seconds: number): string {
  if (!isFinite(seconds) || seconds < 0) return '—';
  const totalMinutes = Math.floor(seconds / 60);
  const days = Math.floor(totalMinutes / 1440);
  const hours = Math.floor((totalMinutes % 1440) / 60);
  const minutes = totalMinutes % 60;
  const parts: string[] = [];
  if (days > 0) parts.push(days + 'd');
  if (hours > 0) parts.push(hours + 'h');
  parts.push(minutes + 'm');
  return parts.join(' ');
}

function setAboutValue(id: string, text: string): void {
  const el = document.getElementById(id);
  if (el) el.textContent = text;
}

async function loadAbout(): Promise<void> {
  try {
    const resp = await fetch('/api/about', { signal: AbortSignal.timeout(10000) });
    if (!resp.ok) throw new Error('HTTP ' + resp.status);
    const about = (await resp.json()) as AboutData;
    _aboutLoaded = true;
    renderAbout(about);
  } catch (e: unknown) {
    // The Rust dashboard build may not serve /api/about yet; keep the tab useful.
    const note = document.getElementById('about-note');
    if (note) {
      note.style.display = 'block';
      note.textContent =
        'Install details unavailable (' +
        escapeHtml(e instanceof Error ? e.message : String(e)) +
        '): this dashboard server build does not expose /api/about. The links below still work.';
    }
    setAboutValue('about-version', '—');
    setAboutValue('about-installed', '—');
    setAboutValue('about-updated', '—');
    setAboutValue('about-server', '—');
  }
}

function renderAbout(about: AboutData): void {
  setAboutValue('about-version', about.version || 'unknown');

  const releaseEl = document.getElementById('about-release');
  if (releaseEl) {
    if (about.release_url) {
      const a = document.createElement('a');
      a.href = about.release_url;
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      a.style.color = 'var(--accent)';
      a.textContent = about.version ? 'View ' + about.version + ' on GitHub' : 'View on GitHub';
      releaseEl.replaceChildren(a);
    } else {
      releaseEl.textContent = '—';
    }
  }

  setAboutValue('about-installed', formatEpoch(about.installed_at));
  setAboutValue('about-updated', formatEpoch(about.last_updated));
  const server = about.server || ({} as AboutServerInfo);
  setAboutValue(
    'about-server',
    'up ' + formatDuration(server.uptime_seconds) + ' (since ' + formatEpoch(server.started_at) + ')',
  );
  setAboutValue('about-state-dir', about.state_dir || '~/.claude/context-guard');

  const footerVersion = document.getElementById('footer-version');
  if (footerVersion && about.version) footerVersion.textContent = ' ' + about.version;
}

/* ── Delegated event handlers ──────────────────────────────── */
const CLICK_ACTIONS: Record<string, (el: HTMLElement) => void> = {
  dateFilter: (el) => {
    setDateFilter(Number(el.dataset.days));
  },
  theme: () => {
    toggleTheme();
  },
  refresh: () => {
    void loadData();
  },
  tab: (el) => {
    switchTab(el.dataset.arg || '');
  },
  resolution: (el) => {
    setResolution(el.dataset.arg || '');
  },
  save: () => {
    void saveSettings();
  },
  preset: (el) => {
    applyPreset(el.dataset.arg || '');
  },
};

function handleClick(evt: MouseEvent): void {
  const target = evt.target as Element | null;
  const el = target ? target.closest<HTMLElement>('[data-action]') : null;
  const action = el ? CLICK_ACTIONS[el.dataset.action || ''] : undefined;
  if (el && action) action(el);
}

function handleSettingInput(evt: Event): void {
  const input = evt.target as HTMLInputElement;
  if (input.dataset.min === undefined) return;
  validateSetting(input, Number(input.dataset.min), Number(input.dataset.max));
  highlightMatchingPreset();
}

document.addEventListener('click', handleClick);
requireElement('settings-grid').addEventListener('input', handleSettingInput);

/* ── Init ───────────────────────────────────────────────────── */
// Try SSE first for instant live updates; fall back to polling if unavailable
connectSSE();

document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    closeStream();
    stopPolling();
  } else {
    connectSSE();
  }
});

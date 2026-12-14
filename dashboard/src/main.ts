/* ── State ──────────────────────────────────────────────────── */
let tokenChart: ChartInstance | null = null;
let savingsChart: ChartInstance | null = null;
let idleChart: ChartInstance | null = null;
let activityChart: ChartInstance | null = null;
let eventSource: EventSource | null = null;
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
  if (pollTimer) {
    void loadData();
  } else {
    connectSSE();
  }
}

function renderData(stats: StatsData, timeline: TimelineData): void {
  updateStats(stats, timeline);
  updateCharts(timeline, stats);
  if (stats.hooks) updateHookTable(stats.hooks);
}

/* ── Theme ──────────────────────────────────────────────────── */
function getPreferredTheme(): string {
  const stored = localStorage.getItem('ctx-guard-theme');
  if (stored) return stored;
  return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

function applyTheme(theme: string): void {
  document.documentElement.setAttribute('data-theme', theme);
  document.getElementById('theme-icon')!.textContent = theme === 'dark' ? '☀️' : '🌙';
  localStorage.setItem('ctx-guard-theme', theme);
  // Update chart colors when theme changes
  if (tokenChart) updateCharts(window.__lastTimeline!, window.__lastStats!);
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
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' }) + ' ' +
    d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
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
  document.getElementById('res-minutes')!.setAttribute('aria-pressed', String(res === 'minutes'));
  document.getElementById('res-hours')!.setAttribute('aria-pressed', String(res === 'hours'));
  document.getElementById('res-minutes')!.style.background = res === 'minutes' ? 'var(--accent-subtle)' : '';
  document.getElementById('res-minutes')!.style.borderColor = res === 'minutes' ? 'var(--accent)' : '';
  document.getElementById('res-hours')!.style.background = res === 'hours' ? 'var(--accent-subtle)' : '';
  document.getElementById('res-hours')!.style.borderColor = res === 'hours' ? 'var(--accent)' : '';
  // Re-render activity chart with new resolution
  if (window.__lastTimeline && window.__lastStats) {
    updateCharts(window.__lastTimeline, window.__lastStats);
  }
}

/* ── Live SSE connection ────────────────────────────────────── */
function connectSSE(): void {
  if (eventSource) eventSource.close();
  const statusDot = document.getElementById('status-dot')!;
  const statusText = document.getElementById('status-text')!;
  const errorBanner = document.getElementById('error-banner')!;

  statusDot.className = 'status-dot';
  statusText.textContent = 'Connecting…';

  eventSource = new EventSource('/api/live' + dateFilterQuery());

  eventSource.onopen = (): void => {
    stopPolling();
    statusDot.className = 'status-dot live';
    statusText.textContent = 'Live · ' + new Date().toLocaleTimeString();
    errorBanner.classList.remove('visible');
  };

  eventSource.onmessage = (event: MessageEvent): void => {
    try {
      const data = JSON.parse(event.data) as { stats: StatsData; timeline: TimelineData };
      window.__lastStats = data.stats;
      window.__lastTimeline = data.timeline;
      renderData(data.stats, data.timeline);
      statusText.textContent = 'Live · ' + new Date().toLocaleTimeString();
    } catch (e) {
      console.error('SSE parse error:', e);
    }
  };

  eventSource.onerror = (): void => {
    statusDot.className = 'status-dot error';
    statusText.textContent = 'Reconnecting…';
    // EventSource auto-reconnects; if it stays broken, fall back to polling
    if (eventSource!.readyState === EventSource.CLOSED) {
      statusText.textContent = 'Disconnected — using polling';
      fallbackToPolling();
    }
  };
}

/* ── Fallback polling when SSE unavailable ──────────────────── */
let pollTimer: ReturnType<typeof setInterval> | null = null;
async function loadData(): Promise<void> {
  const statusDot = document.getElementById('status-dot')!;
  const statusText = document.getElementById('status-text')!;
  const errorBanner = document.getElementById('error-banner')!;

  statusDot.className = 'status-dot';
  statusText.textContent = 'Loading…';
  errorBanner.classList.remove('visible');

  try {
    const [statsRes, timelineRes] = await Promise.all([
      fetch('/api/stats' + dateFilterQuery(), { signal: AbortSignal.timeout(10000) }),
      fetch('/api/timeline' + dateFilterQuery(), { signal: AbortSignal.timeout(10000) }),
    ]);

    if (!statsRes.ok || !timelineRes.ok) throw new Error(`HTTP ${statsRes.status}/${timelineRes.status}`);

    const stats = await statsRes.json() as StatsData;
    const timeline = await timelineRes.json() as TimelineData;

    window.__lastStats = stats;
    window.__lastTimeline = timeline;

    renderData(stats, timeline);

    statusDot.className = 'status-dot live';
    statusText.textContent = 'Live · ' + new Date().toLocaleTimeString();
    errorBanner.classList.remove('visible');
  } catch (e: unknown) {
    statusDot.className = 'status-dot error';
    statusText.textContent = 'Error';
    document.getElementById('error-message')!.textContent = 'Failed to load data: ' + (e instanceof Error ? e.message : String(e));
    errorBanner.classList.add('visible');
  }
}

function stopPolling(): void {
  if (pollTimer) clearInterval(pollTimer);
  pollTimer = null;
}

function fallbackToPolling(): void {
  stopPolling();
  void loadData();
  pollTimer = setInterval(loadData, 30000);
}

/* ── Stats cards ────────────────────────────────────────────── */
function updateStats(s: StatsData, timeline: TimelineData): void {
  const set = (id: string, val: string | number): void => {
    const el = document.getElementById(id)!;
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

  // Update date range indicator from timeline data
  const rangeEl = document.getElementById('date-range-indicator')!;
  const rangeText = document.getElementById('date-range-text')!;
  const headerRange = document.getElementById('header-date-range');
  const headerSavings = document.getElementById('header-total-savings');
  if (timeline && timeline.token_timeline && timeline.token_timeline.length > 0) {
    const timestamps = timeline.token_timeline.map((p: TimelinePoint) => p.ts).filter((t: number) => typeof t === 'number');
    if (timestamps.length > 0) {
      const minTs = Math.min(...timestamps);
      const maxTs = Math.max(...timestamps);
      const fmtOpts: Intl.DateTimeFormatOptions = { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' };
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

/* ── Charts ─────────────────────────────────────────────────── */
function nearestIndex(sortedTs: number[], ts: number): number {
  let best = 0;
  sortedTs.forEach((value: number, i: number) => {
    if (Math.abs(value - ts) < Math.abs(sortedTs[best] - ts)) best = i;
  });
  return best;
}

function markerText(m: CompactionMarker): string {
  return formatNumber(m.before) + ' \u2192 ' + (m.after == null ? '?' : formatNumber(m.after));
}

/** Markers only for the session lines on the chart, so each circle sits on its own line. */
function visibleMarkers(timeline: TimelineData, sessionIds: string[]): CompactionMarker[] {
  const all = timeline.compaction_markers || [];
  if (sessionIds.length === 0) return all;
  return all.filter((m: CompactionMarker) => sessionIds.includes(m.session_id));
}

function compactionDataset(markers: CompactionMarker[], sortedTs: number[], c: ChartColors): Record<string, unknown> {
  const data: Array<number | null> = new Array(sortedTs.length).fill(null);
  const byIndex: Array<CompactionMarker | null> = new Array(sortedTs.length).fill(null);
  markers.forEach((m: CompactionMarker) => {
    const i = nearestIndex(sortedTs, m.ts);
    data[i] = m.before;
    byIndex[i] = m;
  });
  return {
    label: 'Compaction',
    data,
    markers: byIndex,
    showLine: false,
    pointStyle: 'circle',
    pointRadius: 7,
    pointHoverRadius: 9,
    pointBorderWidth: 2,
    pointBackgroundColor: 'transparent',
    pointBorderColor: c.red,
    borderColor: c.red,
    backgroundColor: 'transparent',
  };
}

function tooltipLabel(item: TooltipItem): string {
  const marker = item.dataset.markers?.[item.dataIndex];
  if (marker) return 'Compaction: ' + markerText(marker);
  return item.dataset.label + ': ' + item.formattedValue;
}

function drawMarkerLabels(chart: ChartInstance, markers: CompactionMarker[], sortedTs: number[]): void {
  const ctx = chart.ctx;
  const style = getComputedStyle(document.documentElement);
  ctx.save();
  ctx.fillStyle = style.getPropertyValue('--red').trim();
  ctx.font = 'bold 11px ' + style.getPropertyValue('--font-mono').trim();
  ctx.textAlign = 'center';
  markers.forEach((m: CompactionMarker) => {
    const x = chart.scales.x.getPixelForValue(nearestIndex(sortedTs, m.ts));
    const y = chart.scales.y.getPixelForValue(m.before);
    ctx.fillText(markerText(m), x, y - 12);
  });
  ctx.restore();
}

function updateCharts(timeline: TimelineData, stats: StatsData): void {
  const c = getChartColors();
  const commonScales = {
    x: { ticks: { color: c.text, maxTicksLimit: 10, font: { size: 11 } }, grid: { color: c.grid, drawBorder: false } },
    y: { ticks: { color: c.text, callback: (v: number | string) => formatNumber(typeof v === 'string' ? parseFloat(v) : v), font: { size: 11 } }, grid: { color: c.grid, drawBorder: false } },
  };
  const legendOpts = { labels: { color: c.text, font: { size: 11 }, usePointStyle: true, pointStyleWidth: 8, padding: 16 } };

  // Token timeline — per-session trajectories
  const hasTokens = timeline.token_timeline.length > 0;
  document.getElementById("tokenChart")!.style.display = hasTokens ? "" : "none";
  document.getElementById("token-empty")!.style.display = hasTokens ? "none" : "";
  if (hasTokens) {
    if (tokenChart) tokenChart.destroy();
    // Build timestamp set from session trajectories (actual data), not token_timeline
    // which may contain stale entries from before active sessions began
    const allTsSet = new Set<number>();
    const trajectories = timeline.session_trajectories || {};
    const hasTrajectories = Object.keys(trajectories).length > 0;
    if (hasTrajectories) {
      Object.values(trajectories).forEach((points: TrajectoryPoints[]) => {
        points.forEach((p: TrajectoryPoints) => allTsSet.add(p.ts));
      });
    } else {
      // Fallback: use token_timeline if no per-session data available
      timeline.token_timeline.forEach((p: TimelinePoint) => allTsSet.add(p.ts));
    }
    const allTsSorted = [...allTsSet].sort((a: number, b: number) => a - b);
    const labels = allTsSorted.map((ts: number) => formatTime(ts));
    const tsToIndex: Record<number, number> = {};
    allTsSorted.forEach((ts: number, i: number) => { tsToIndex[ts] = i; });
    const sessionColors = [
      "#f97583", "#56d364", "#e3b341", "#d2a8ff", "#ffab70",
      "#f778ba", "#79c0ff", "#ffa198", "#8957e5", "#7ee787",
      "#ffd700", "#3fb950", "#db61a2", "#a5d6ff", "#f0883e"
    ];
    const sessionLabels = timeline.session_labels || {};
    const sessionStatus = timeline.session_status || {};
    const sessionIds = Object.keys(trajectories)
      .filter((sid: string) => sessionStatus[sid] === "active")
      .sort();
    const datasets: Array<Record<string, unknown>> = sessionIds.map((sid: string, idx: number) => {
      const points = trajectories[sid];
      const dataArr: Array<number | null> = new Array(allTsSorted.length).fill(null);
      points.forEach((p: TrajectoryPoints) => {
        const idx2 = tsToIndex[p.ts];
        if (idx2 !== undefined) dataArr[idx2] = p.tokens;
      });
      const color = sessionColors[idx % sessionColors.length];
      return {
        label: sessionLabels[sid] || sid,
        data: dataArr,
        borderColor: color,
        backgroundColor: color + "18",
        fill: false,
        tension: 0.3,
        pointRadius: 2,
        pointHoverRadius: 5,
        borderWidth: 2,
        spanGaps: true,
      };
    });
    // Filter aggregated data to active session time range only
    let activeMinTs = Infinity;
    let activeMaxTs = -Infinity;
    sessionIds.forEach((sid: string) => {
      trajectories[sid].forEach((p: TrajectoryPoints) => {
        if (p.ts < activeMinTs) activeMinTs = p.ts;
        if (p.ts > activeMaxTs) activeMaxTs = p.ts;
      });
    });
    const hasActiveSessions = activeMinTs !== Infinity;
    if (datasets.length === 0) {
      const aggData: Array<number | null> = timeline.token_timeline.map((p: TimelinePoint) => {
        if (!hasActiveSessions || (p.ts >= activeMinTs && p.ts <= activeMaxTs)) {
          return p.tokens;
        }
        return null;
      });
      datasets.push({
        label: "Context Tokens",
        data: aggData,
        borderColor: c.accent,
        backgroundColor: c.accent + "18",
        fill: true, tension: 0.3, pointRadius: 2, pointHoverRadius: 5, borderWidth: 2, spanGaps: false,
      });
    }
    const markers = visibleMarkers(timeline, sessionIds);
    if (markers.length > 0) datasets.push(compactionDataset(markers, allTsSorted, c));
    tokenChart = new Chart(document.getElementById("tokenChart") as HTMLCanvasElement, {
      type: "line",
      data: {
        labels,
        datasets,
      },
      options: {
        responsive: true, maintainAspectRatio: false,
        interaction: { mode: 'index', intersect: false },
        plugins: {
          legend: legendOpts,
          tooltip: {
            backgroundColor: 'rgba(0,0,0,0.8)', titleFont: { size: 12 }, bodyFont: { size: 11 }, padding: 10, cornerRadius: 6,
            callbacks: { label: tooltipLabel },
          },
        },
        scales: {
          ...commonScales,
          y: {
            ...commonScales.y,
            suggestedMin: (() => {
              const allTokens = timeline.token_timeline.filter((p: TimelinePoint) => !p.compacted).map((p: TimelinePoint) => p.tokens);
              if (!allTokens.length) return 0;
              const dataMin = Math.min(...allTokens);
              const threshold = stats.thresholds?.threshold;
              // Include threshold in scale if it's near the data range
              const anchorMin = threshold && threshold < dataMin * 2
                ? Math.min(dataMin - 5000, threshold - 5000)
                : dataMin - 5000;
              return Math.max(0, anchorMin);
            })(),
            suggestedMax: (() => {
              const allTokens = timeline.token_timeline.filter((p: TimelinePoint) => !p.compacted).map((p: TimelinePoint) => p.tokens);
              if (!allTokens.length) return 100000;
              const dataMax = Math.max(...allTokens);
              const ceiling = stats.thresholds?.ceiling;
              // Always include ceiling if it exists — it's the critical safety line
              return ceiling
                ? Math.max(dataMax + 5000, ceiling + 5000)
                : dataMax + 10000;
            })(),
          },
        },
      },
      plugins: [{
        id: 'thresholdLines',
        afterDraw(chart: ChartInstance): void {
          const thresholds = window.__lastStats?.thresholds;
          if (!thresholds) return;
          const ctx = chart.ctx;
          const yScale = chart.scales.y;
          const xScale = chart.scales.x;
          ctx.save();
          if (thresholds.threshold) {
            const y = yScale.getPixelForValue(thresholds.threshold);
            ctx.beginPath();
            ctx.setLineDash([6, 4]);
            ctx.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue('--orange').trim();
            ctx.lineWidth = 1.5;
            ctx.moveTo(xScale.left, y);
            ctx.lineTo(xScale.right, y);
            ctx.stroke();
            ctx.fillStyle = ctx.strokeStyle;
            ctx.font = '11px ' + getComputedStyle(document.documentElement).getPropertyValue('--font-mono').trim();
            ctx.fillText('Threshold ' + formatNumber(thresholds.threshold), xScale.left + 4, y - 4);
          }
          if (thresholds.ceiling) {
            const y = yScale.getPixelForValue(thresholds.ceiling);
            ctx.beginPath();
            ctx.setLineDash([6, 4]);
            ctx.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue('--red').trim();
            ctx.lineWidth = 1.5;
            ctx.moveTo(xScale.left, y);
            ctx.lineTo(xScale.right, y);
            ctx.stroke();
            ctx.fillStyle = ctx.strokeStyle;
            ctx.font = '11px ' + getComputedStyle(document.documentElement).getPropertyValue('--font-mono').trim();
            ctx.fillText('Ceiling ' + formatNumber(thresholds.ceiling), xScale.left + 4, y - 4);
          }
          ctx.restore();
          drawMarkerLabels(chart, markers, allTsSorted);
        },
      }],
    });
  }

  // Savings chart
  const hasSavings = timeline.compact_events.length > 0;
  document.getElementById('savingsChart')!.style.display = hasSavings ? '' : 'none';
  document.getElementById('savings-empty')!.style.display = hasSavings ? 'none' : '';
  if (hasSavings) {
    if (savingsChart) savingsChart.destroy();
    savingsChart = new Chart(document.getElementById('savingsChart') as HTMLCanvasElement, {
      type: 'bar',
      data: {
        labels: timeline.compact_events.map((e: CompactEvent) => formatTime(e.ts)),
        datasets: [{
          label: 'Tokens Saved',
          data: timeline.compact_events.map((e: CompactEvent) => e.saved),
          backgroundColor: c.green + '99',
          borderColor: c.green,
          borderWidth: 1, borderRadius: 4,
        }],
      },
      options: {
        responsive: true, maintainAspectRatio: false,
        plugins: { legend: legendOpts },
        scales: commonScales,
      },
    });
  }

  // Compaction events table (implicit compactions from token drops)
  const compactEvents = (stats.compaction && stats.compaction.events) || [];
  const ceBody = document.getElementById('compaction-events-body')!;
  const ceEmpty = document.getElementById('compaction-events-empty')!;
  const ceTable = document.getElementById('compaction-events-table')!;
  if (compactEvents.length > 0) {
    ceTable.style.display = '';
    ceEmpty.style.display = 'none';
    ceBody.innerHTML = compactEvents.slice().reverse().map((e: CompactEvent) => {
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
    }).join('');
  } else {
    ceTable.style.display = 'none';
    ceEmpty.style.display = '';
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
      datasets: [{
        data: idleData,
        backgroundColor: idleColors,
        borderWidth: 0, hoverOffset: 6,
      }],
    },
    options: {
      responsive: true, maintainAspectRatio: false,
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
        borderWidth: 1, borderRadius: 2,
      })),
    },
    options: {
      responsive: true, maintainAspectRatio: false,
      interaction: { mode: 'index', intersect: false },
      plugins: { legend: { ...legendOpts, maxHeight: 60 } },
      scales: {
        x: { ...commonScales.x, stacked: true, ticks: { ...commonScales.x.ticks, maxTicksLimit: activityResolution === 'minutes' ? 15 : 12 } },
        y: { ...commonScales.y, stacked: true },
      },
    },
  });
}

/* ── Hook table ─────────────────────────────────────────────── */
function updateHookTable(hooks: Record<string, HookInfo>): void {
  const tbody = document.getElementById('hook-table-body')!;
  const sorted = Object.entries(hooks).sort((a: [string, HookInfo], b: [string, HookInfo]) => b[1].total - a[1].total);
  if (sorted.length === 0) {
    tbody.innerHTML = '<tr><td colspan="5" class="empty-state">No hook data available</td></tr>';
    return;
  }
  tbody.innerHTML = sorted.map(([name, info]: [string, HookInfo]) => {
    const errorRate = info.total > 0 ? (info.errors / info.total * 100) : 0;
    let badgeClass = 'badge-green', statusText = 'Healthy';
    if (errorRate > 10) { badgeClass = 'badge-red'; statusText = 'Degraded'; }
    else if (errorRate > 2) { badgeClass = 'badge-orange'; statusText = 'Warning'; }
    const errorTooltip = info.last_error
      ? ` title="${escapeHtml(info.last_error)}" style="cursor:help;border-bottom:1px dotted var(--text-tertiary);"`
      : '';
    const errorCell = info.errors > 0 && info.last_error
      ? `<td${errorTooltip}>${escapeHtml(info.errors)}</td>`
      : `<td>${escapeHtml(info.errors)}</td>`;
    return `<tr>
      <td class="hook-name">${escapeHtml(name)}</td>
      <td>${escapeHtml(formatNumber(info.total))}</td>
      ${errorCell}
      <td>${errorRate.toFixed(1)}%</td>
      <td><span class="badge ${badgeClass}">${statusText}</span></td>
    </tr>`;
  }).join('');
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
  if (tabName === 'settings' && !_settingsData) loadSettings();
}

/* ── Settings tab logic ─────────────────────────────────────── */
let _settingsData: SettingsData | null = null;

const SETTING_LABELS: Record<string, string> = {
  'idle_compact_tokens': 'Compaction Threshold',
  'idle_compact_ceiling': 'Context Ceiling',
  'idle_compact_cache_ratio': 'Cache Skip Ratio',
  'idle_compact_wait': 'Idle Wait (seconds)',
};

const SETTING_DESCS: Record<string, string> = {
  'idle_compact_tokens': 'Token count at which idle-compact triggers compaction evaluation.',
  'idle_compact_ceiling': 'Hard upper limit for context tokens before forced compaction.',
  'idle_compact_cache_ratio': 'Skip compaction when cache ratio exceeds this value (0.0–1.0).',
  'idle_compact_wait': 'Seconds of user inactivity before idle-compact fires.',
};

async function loadSettings(): Promise<void> {
  try {
    const resp = await fetch('/api/config');
    if (!resp.ok) throw new Error('Failed to load config');
    _settingsData = await resp.json() as SettingsData;
    renderSettings(_settingsData);
  } catch (e: unknown) {
    document.getElementById('settings-grid')!.innerHTML =
      '<div class="setting-card"><p style="color:var(--red)">Failed to load configuration: ' + escapeHtml(e instanceof Error ? e.message : String(e)) + '</p></div>';
  }
}

function settingCardHtml(key: string, info: SettingsConfigInfo): string {
  const label = SETTING_LABELS[key] || key;
  const desc = SETTING_DESCS[key] || '';
  const step = key === 'idle_compact_cache_ratio' ? '0.01' : '1';
  const sourceClass = info.source === 'env' ? 'env' : info.source === 'config.json' ? 'config' : info.source === 'calibrated' ? 'calibrated' : 'default';
  const inputId = escapeHtml('setting-' + key);
  return '<div class="setting-card">' +
    '<label for="' + inputId + '">' + escapeHtml(label) + '</label>' +
    '<div class="setting-desc">' + escapeHtml(desc) + '</div>' +
    '<input type="number" id="' + inputId + '" ' +
      'value="' + escapeHtml(info.value) + '" ' +
      'step="' + step + '" ' +
      (info.min != null ? 'min="' + escapeHtml(info.min) + '" ' : '') +
      (info.max != null ? 'max="' + escapeHtml(info.max) + '" ' : '') +
      'data-min="' + escapeHtml(info.min || 0) + '" data-max="' + escapeHtml(info.max || 999999) + '" />' +
    '<div class="setting-meta">' +
      '<span>Default: ' + escapeHtml(info.default != null ? info.default : '—') + '</span>' +
      '<span class="setting-source ' + sourceClass + '">' + escapeHtml(info.source) + '</span>' +
    '</div>' +
  '</div>';
}

function renderSettings(data: SettingsData): void {
  const grid = document.getElementById('settings-grid')!;
  const config = data.config || {};
  let html = '';
  for (const [key, info] of Object.entries(config)) {
    html += settingCardHtml(key, info);
  }
  grid.innerHTML = html;
  document.getElementById('config-path-note')!.textContent = 'Config file: ' + (data.config_path || '~/.claude/context-guard/config.json');
  showFeedback('', '');
}

function validateSetting(input: HTMLInputElement, min: number, max: number): void {
  const val = parseFloat(input.value);
  if (isNaN(val) || val < min || val > max) {
    input.classList.add('invalid');
  } else {
    input.classList.remove('invalid');
  }
}

function applyPreset(name: string, button: HTMLElement): void {
  if (!_settingsData || !_settingsData.presets || !_settingsData.presets[name]) return;
  const preset = _settingsData.presets[name];
  for (const [key, value] of Object.entries(preset)) {
    const input = document.getElementById('setting-' + key) as HTMLInputElement | null;
    if (input) {
      input.value = String(value);
      input.classList.remove('invalid');
    }
  }
  // Highlight active preset button
  document.querySelectorAll('.preset-btn').forEach((btn: Element) => btn.classList.remove('active'));
  button.classList.add('active');
  showFeedback('Preset "' + name + '" applied. Click Save to persist.', 'warning');
}

async function saveSettings(): Promise<void> {
  const btn = document.getElementById('save-settings-btn') as HTMLButtonElement;
  btn.disabled = true;
  btn.textContent = 'Saving…';

  const updates: Record<string, number> = {};
  let hasInvalid = false;
  for (const key of Object.keys(SETTING_LABELS)) {
    const input = document.getElementById('setting-' + key) as HTMLInputElement | null;
    if (!input) continue;
    if (input.classList.contains('invalid')) {
      hasInvalid = true;
      continue;
    }
    updates[key] = parseFloat(input.value);
  }

  if (hasInvalid) {
    showFeedback('Fix invalid values (highlighted in red) before saving.', 'error');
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
      result = await resp.json() as SettingsData & { error?: string; message?: string };
    }
    if (!resp.ok) {
      const errorMsg = result?.error || result?.message || ('Server returned HTTP ' + resp.status);
      showFeedback(errorMsg, 'error');
    } else if (!result) {
      showFeedback('Save failed: server returned non-JSON response', 'error');
    } else {
      _settingsData = result;
      renderSettings(result);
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
  const el = document.getElementById('settings-feedback')!;
  el.className = 'settings-feedback ' + type;
  el.textContent = msg;
  el.style.display = msg ? 'block' : 'none';
}

/* ── Delegated event handlers ──────────────────────────────── */
const CLICK_ACTIONS: Record<string, (el: HTMLElement) => void> = {
  dateFilter: (el) => { setDateFilter(Number(el.dataset.days)); },
  theme: () => { toggleTheme(); },
  refresh: () => { void loadData(); },
  tab: (el) => { switchTab(el.dataset.arg || ''); },
  resolution: (el) => { setResolution(el.dataset.arg || ''); },
  save: () => { void saveSettings(); },
  preset: (el) => { applyPreset(el.dataset.arg || '', el); },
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
}

document.addEventListener('click', handleClick);
document.getElementById('settings-grid')!.addEventListener('input', handleSettingInput);

/* ── Init ───────────────────────────────────────────────────── */
// Try SSE first for instant live updates; fall back to polling if unavailable
connectSSE();

document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    if (eventSource) eventSource.close();
    stopPolling();
  } else {
    connectSSE();
  }
});

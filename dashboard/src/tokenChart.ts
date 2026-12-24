const SERIES_DARK = ['#338ced', '#e76624', '#00a888', '#d28e05', '#e24d8b'];
const SERIES_LIGHT = ['#257de0', '#f47230', '#00b894', '#f2a600', '#ee7fac'];
const MIN_GAP_MS = 10 * 60 * 1000;
const GAP_FACTOR = 3;
const LABEL_LINE_PX = 14;
const END_LABEL_ROOM_PX = 170;
const DROP_DOTS = [0, 5];
const DROP_RING_PX = 8;
const NICE_STEPS_MIN = [5, 10, 15, 30, 60, 120, 180, 360, 720, 1440, 2880, 10080];

interface SeriesPoint {
  x: number;
  y: number | null;
  marker?: CompactionMarker;
  role?: 'reading' | 'before' | 'after';
}

interface SessionSeries {
  id: string;
  name: string;
  color: string;
  points: SeriesPoint[];
  markers: CompactionMarker[];
}

let chart: ChartInstance | null = null;
let chartKey = '';
let drawn: { series: SessionSeries[]; stats: StatsData } | null = null;
const slotBySession = new Map<string, number>();
const hiddenBySession = new Map<string, boolean>();

function isDarkTheme(): boolean {
  return document.documentElement.getAttribute('data-theme') !== 'light';
}

function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function shortTokens(n: number | null | undefined): string {
  if (n == null) return '?';
  return n >= 1000 ? Math.round(n / 1000).toString() + 'k' : Math.round(n).toString();
}

/** Color follows the session for the life of the page; past five, sessions are gray. */
function sessionColor(id: string): string {
  if ((slotBySession.get(id) ?? -1) < 0) {
    const used = new Set(slotBySession.values());
    const free = SERIES_DARK.findIndex((_c: string, i: number) => !used.has(i));
    slotBySession.set(id, free);
  }
  const slot = slotBySession.get(id) ?? -1;
  const palette = isDarkTheme() ? SERIES_DARK : SERIES_LIGHT;
  return slot >= 0 ? palette[slot] : cssVar('--text-secondary');
}

function releaseSlots(liveIds: string[]): void {
  [...slotBySession.keys()]
    .filter((id: string) => !liveIds.includes(id))
    .forEach((id: string) => slotBySession.delete(id));
}

function sessionName(timeline: TimelineData, id: string): string {
  const folder = timeline.session_labels?.[id] ?? id;
  return id.slice(0, 4) + ' · ' + folder;
}

function whoText(by: CompactionMarker['by']): string {
  if (by === 'auto') return 'Claude auto';
  if (by === 'ctx-guard') return 'ctx-guard';
  if (by === 'manual') return 'you (/compact)';
  return 'detected drop';
}

function markerSummary(m: CompactionMarker): string {
  return shortTokens(m.before) + ' → ' + shortTokens(m.after);
}

function markerDetail(m: CompactionMarker): string {
  const took = m.seconds ? ', took ' + String(m.seconds) + ' s' : '';
  const waited = m.by === 'auto' && m.seconds ? ' (you waited)' : '';
  return 'Compaction by ' + whoText(m.by) + ': ' + markerSummary(m) + took + waited;
}

function readingPoints(points: TrajectoryPoints[]): SeriesPoint[] {
  return points.map((p: TrajectoryPoints) => ({ x: p.ts * 1000, y: p.tokens, role: 'reading' as const }));
}

/**
 * A compaction is two exact points: the size it started at and the size it left.
 * The null between them keeps Chart.js from drawing the drop; the overlay draws it dotted.
 */
function compactionPoints(m: CompactionMarker): SeriesPoint[] {
  const top: SeriesPoint = { x: m.ts * 1000, y: m.before, marker: m, role: 'before' };
  if (m.after == null) return [top];
  return [top, { x: m.ts * 1000 + 0.5, y: null }, { x: m.ts * 1000 + 1, y: m.after, marker: m, role: 'after' }];
}

function withoutRepeats(points: SeriesPoint[]): SeriesPoint[] {
  return points.filter((p: SeriesPoint, i: number) => {
    const prev = points[i - 1];
    return i === 0 || p.role !== 'reading' || prev.x !== p.x || prev.y !== p.y;
  });
}

function medianGap(points: SeriesPoint[]): number {
  const gaps = points
    .slice(1)
    .map((p: SeriesPoint, i: number) => p.x - points[i].x)
    .sort((a: number, b: number) => a - b);
  return gaps.length ? gaps[Math.floor(gaps.length / 2)] : 0;
}

/** Break the line where readings are far apart, so a long silence is not drawn as a trend. */
function withGapBreaks(points: SeriesPoint[]): SeriesPoint[] {
  const limit = Math.max(MIN_GAP_MS, GAP_FACTOR * medianGap(points));
  return points.flatMap((p: SeriesPoint, i: number) => {
    const prev = points[i - 1];
    const brokenOff = i > 0 && p.x - prev.x > limit;
    return brokenOff ? [{ x: (prev.x + p.x) / 2, y: null }, p] : [p];
  });
}

function seriesPoints(readings: TrajectoryPoints[], markers: CompactionMarker[]): SeriesPoint[] {
  const merged = [...readingPoints(readings), ...markers.flatMap(compactionPoints)];
  merged.sort((a: SeriesPoint, b: SeriesPoint) => a.x - b.x);
  return withGapBreaks(withoutRepeats(merged));
}

function shownSessionIds(timeline: TimelineData): string[] {
  const status = timeline.session_status ?? {};
  return Object.keys(timeline.session_trajectories ?? {})
    .filter((id: string) => status[id] === 'active' || status[id] === 'idle')
    .sort();
}

function buildSeries(timeline: TimelineData): SessionSeries[] {
  const ids = shownSessionIds(timeline);
  releaseSlots(ids);
  const markers = timeline.compaction_markers ?? [];
  return ids.map((id: string) => {
    const own = markers.filter((m: CompactionMarker) => m.session_id === id);
    return {
      id,
      name: sessionName(timeline, id),
      color: sessionColor(id),
      points: seriesPoints(timeline.session_trajectories?.[id] ?? [], own),
      markers: own,
    };
  });
}

function fallbackSeries(timeline: TimelineData): SessionSeries[] {
  const points = timeline.token_timeline.map((p: TimelinePoint) => ({
    x: p.ts * 1000,
    y: p.tokens,
    role: 'reading' as const,
  }));
  return [
    { id: 'all', name: 'Context tokens', color: sessionColor('all'), points: withGapBreaks(points), markers: [] },
  ];
}

function pointRadius(p: SeriesPoint): number {
  if (p.role === 'before') return 6;
  if (p.role === 'after') return 0;
  return 2.5;
}

function pointStyle(p: SeriesPoint): string {
  return p.marker?.by === 'manual' && p.role === 'before' ? 'rectRot' : 'circle';
}

/** ctx-guard and the user fill the marker; Claude auto is a ring, because it is the unplanned one. */
function pointFill(p: SeriesPoint, color: string, surface: string): string {
  return p.role === 'before' && p.marker?.by === 'auto' ? surface : color;
}

function pointBorder(p: SeriesPoint, color: string, surface: string): string {
  return p.role === 'before' && p.marker?.by !== 'auto' ? surface : color;
}

function datasetFor(s: SessionSeries, surface: string): ChartDataset {
  return {
    label: s.name,
    sessionId: s.id,
    data: s.points,
    parsing: false,
    borderColor: s.color,
    backgroundColor: s.color,
    borderWidth: 2,
    tension: 0,
    spanGaps: false,
    hidden: hiddenBySession.get(s.id) ?? false,
    pointRadius: s.points.map(pointRadius),
    pointHoverRadius: s.points.map((p: SeriesPoint) => pointRadius(p) + 2),
    pointHitRadius: 10,
    pointStyle: s.points.map(pointStyle),
    pointBackgroundColor: s.points.map((p: SeriesPoint) => pointFill(p, s.color, surface)),
    pointBorderColor: s.points.map((p: SeriesPoint) => pointBorder(p, s.color, surface)),
    pointBorderWidth: s.points.map((p: SeriesPoint) => (p.role === 'before' ? 2.5 : 1)),
  };
}

function niceStepMs(rangeMs: number, maxTicks: number): number {
  const minutes = NICE_STEPS_MIN.find((m: number) => rangeMs / (m * 60000) <= maxTicks) ?? 10080;
  return minutes * 60000;
}

function niceTicks(min: number, max: number): number[] {
  const step = niceStepMs(max - min, 8);
  const offset = new Date(min).getTimezoneOffset() * 60000;
  const first = Math.ceil((min - offset) / step) * step + offset;
  const ticks: number[] = [];
  for (let t = first; t <= max; t += step) ticks.push(t);
  return ticks;
}

function tickLabel(value: number, index: number, ticks: Array<{ value: number }>): string {
  const d = new Date(value);
  const time = d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  const prev = index > 0 ? new Date(ticks[index - 1].value) : null;
  const newDay = !prev || prev.toDateString() !== d.toDateString();
  return newDay ? d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' }) + ' ' + time : time;
}

function dataExtent(series: SessionSeries[]): { minX: number; maxX: number; maxY: number } {
  const points = series.flatMap((s: SessionSeries) => s.points).filter((p: SeriesPoint) => p.y != null);
  const xs = points.map((p: SeriesPoint) => p.x);
  const ys = points.map((p: SeriesPoint) => p.y ?? 0);
  const now = Date.now();
  return {
    minX: xs.length ? xs.reduce((a, b) => Math.min(a, b)) : now - 3600000,
    maxX: xs.reduce((a, b) => Math.max(a, b), now),
    maxY: ys.reduce((a, b) => Math.max(a, b), 0),
  };
}

function yMax(dataMax: number, stats: StatsData): number {
  const ceiling = stats.thresholds?.ceiling ?? 0;
  return Math.ceil((Math.max(dataMax, ceiling) * 1.08) / 10000) * 10000;
}

function tooltipTitle(items: TooltipItem[]): string {
  const raw = items[0]?.raw as SeriesPoint | undefined;
  return raw
    ? new Date(raw.x).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })
    : '';
}

function tooltipLabel(item: TooltipItem): string {
  const raw = item.raw as SeriesPoint;
  if (raw.marker) return item.dataset.label + ' — ' + markerDetail(raw.marker);
  return item.dataset.label + ': ' + shortTokens(raw.y);
}

function visibleSeries(c: ChartInstance, series: SessionSeries[]): SessionSeries[] {
  return series.filter((_s: SessionSeries, i: number) => c.isDatasetVisible(i));
}

function drawReferenceLine(c: ChartInstance, value: number | undefined, name: string): void {
  if (!value) return;
  const { ctx, chartArea } = c;
  const y = c.scales.y.getPixelForValue(value);
  if (y < chartArea.top || y > chartArea.bottom) return;
  ctx.save();
  ctx.strokeStyle = cssVar('--text-secondary');
  ctx.globalAlpha = 0.6;
  ctx.lineWidth = 1;
  ctx.setLineDash([4, 4]);
  ctx.beginPath();
  ctx.moveTo(chartArea.left, y);
  ctx.lineTo(chartArea.right, y);
  ctx.stroke();
  ctx.globalAlpha = 1;
  ctx.fillStyle = cssVar('--text-secondary');
  ctx.font = '11px ' + cssVar('--font-mono');
  ctx.textAlign = 'right';
  ctx.fillText(name + ' ' + shortTokens(value), chartArea.right - 4, y - 4);
  ctx.restore();
}

function drawDrop(c: ChartInstance, m: CompactionMarker): void {
  if (m.after == null) return;
  const { ctx } = c;
  const x = c.scales.x.getPixelForValue(m.ts * 1000);
  ctx.beginPath();
  ctx.moveTo(x, c.scales.y.getPixelForValue(m.before) + DROP_RING_PX);
  ctx.lineTo(x, c.scales.y.getPixelForValue(m.after));
  ctx.stroke();
}

/** Each compaction drop is drawn as a line of round dots, so it reads apart from the token trend. */
function drawCompactionDrops(c: ChartInstance, series: SessionSeries[]): void {
  const { ctx, chartArea } = c;
  ctx.save();
  ctx.beginPath();
  ctx.rect(chartArea.left, chartArea.top, chartArea.right - chartArea.left, chartArea.bottom - chartArea.top);
  ctx.clip();
  ctx.lineWidth = 2.5;
  ctx.lineCap = 'round';
  ctx.setLineDash(DROP_DOTS);
  visibleSeries(c, series).forEach((s: SessionSeries) => {
    ctx.strokeStyle = s.color;
    s.markers.forEach((m: CompactionMarker) => {
      drawDrop(c, m);
    });
  });
  ctx.restore();
}

function latestMarker(s: SessionSeries): CompactionMarker | undefined {
  return s.markers.length ? s.markers[s.markers.length - 1] : undefined;
}

/** Only the latest compaction of each line carries a printed label; the rest are on hover. */
function drawLatestCompactionLabels(c: ChartInstance, series: SessionSeries[]): void {
  const { ctx, chartArea } = c;
  const taken: Array<{ x: number; y: number }> = [];
  ctx.save();
  ctx.fillStyle = cssVar('--text-primary');
  ctx.font = '600 11px ' + cssVar('--font-mono');
  ctx.textAlign = 'center';
  visibleSeries(c, series).forEach((s: SessionSeries) => {
    const m = latestMarker(s);
    if (!m) return;
    const x = c.scales.x.getPixelForValue(m.ts * 1000);
    const y = Math.max(chartArea.top + 10, c.scales.y.getPixelForValue(m.before) - 12);
    const clash = taken.some(
      (t: { x: number; y: number }) => Math.abs(t.x - x) < 70 && Math.abs(t.y - y) < LABEL_LINE_PX,
    );
    if (clash || x < chartArea.left || x > chartArea.right) return;
    ctx.fillText(markerSummary(m), x, y);
    taken.push({ x, y });
  });
  ctx.restore();
}

function lastReading(s: SessionSeries): SeriesPoint | undefined {
  return [...s.points].reverse().find((p: SeriesPoint) => p.y != null);
}

function spreadLabels(ys: number[], top: number, bottom: number): number[] {
  const order = ys.map((y: number, i: number) => ({ y, i })).sort((a, b) => a.y - b.y);
  order.forEach((o, k) => {
    if (k > 0) o.y = Math.max(o.y, order[k - 1].y + LABEL_LINE_PX);
  });
  const overflow = order.length ? Math.max(0, order[order.length - 1].y - bottom) : 0;
  const placed = Array.from({ length: ys.length }, () => 0);
  order.forEach((o) => {
    placed[o.i] = Math.max(top, o.y - overflow);
  });
  return placed;
}

/** Each line is named at its end, so the reader does not match colors against a legend. */
function drawEndLabels(c: ChartInstance, series: SessionSeries[]): void {
  const { ctx, chartArea } = c;
  const shown = visibleSeries(c, series)
    .map((s: SessionSeries) => ({ s, last: lastReading(s) }))
    .filter((e): e is { s: SessionSeries; last: SeriesPoint } => e.last !== undefined);
  const ys = spreadLabels(
    shown.map((e) => c.scales.y.getPixelForValue(e.last.y ?? 0)),
    chartArea.top + 6,
    chartArea.bottom,
  );
  ctx.save();
  ctx.font = '11px ' + cssVar('--font-mono');
  ctx.textBaseline = 'middle';
  shown.forEach((e, i: number) => {
    const x = chartArea.right + 8;
    ctx.fillStyle = e.s.color;
    ctx.fillRect(x, ys[i] - 1, 10, 2);
    ctx.fillStyle = cssVar('--text-primary');
    const tokens = shortTokens(e.last.y) + '  ';
    ctx.fillText(tokens, x + 14, ys[i]);
    const nameX = x + 14 + ctx.measureText(tokens).width;
    ctx.fillStyle = cssVar('--text-secondary');
    ctx.fillText(fitText(ctx, e.s.name, c.width - nameX - 4), nameX, ys[i]);
  });
  ctx.restore();
}

function fitText(ctx: CanvasRenderingContext2D, text: string, room: number): string {
  if (ctx.measureText(text).width <= room) return text;
  let cut = text.length;
  while (cut > 1 && ctx.measureText(text.slice(0, cut) + '…').width > room) cut--;
  return text.slice(0, cut) + '…';
}

/** Reads the module's current data, so an in-place update redraws the overlay too. */
const overlayPlugin = {
  id: 'tokenOverlay',
  afterDatasetsDraw(c: ChartInstance): void {
    if (!drawn) return;
    drawReferenceLine(c, drawn.stats.thresholds?.threshold, 'Threshold');
    drawReferenceLine(c, drawn.stats.thresholds?.ceiling, 'Ceiling');
    drawCompactionDrops(c, drawn.series);
    drawLatestCompactionLabels(c, drawn.series);
    drawEndLabels(c, drawn.series);
  },
};

function rememberHidden(): void {
  chart?.data.datasets.forEach((d: ChartDataset, i: number) => {
    hiddenBySession.set(d.sessionId, !(chart?.isDatasetVisible(i) ?? true));
  });
}

function chartOptions(series: SessionSeries[], stats: StatsData, c: ChartColors): Record<string, unknown> {
  const extent = dataExtent(series);
  return {
    responsive: true,
    maintainAspectRatio: false,
    animation: false,
    layout: { padding: { right: END_LABEL_ROOM_PX } },
    interaction: { mode: 'nearest', axis: 'xy', intersect: false },
    plugins: {
      legend: { labels: { color: c.text, font: { size: 11 }, usePointStyle: true, pointStyle: 'line', padding: 16 } },
      tooltip: {
        backgroundColor: 'rgba(0,0,0,0.85)',
        padding: 10,
        cornerRadius: 6,
        titleFont: { size: 12 },
        bodyFont: { size: 11 },
        callbacks: { title: tooltipTitle, label: tooltipLabel },
      },
    },
    scales: {
      x: {
        type: 'linear',
        min: extent.minX,
        max: extent.maxX,
        afterBuildTicks: (axis: { min: number; max: number; ticks: Array<{ value: number }> }): void => {
          axis.ticks = niceTicks(axis.min, axis.max).map((value: number) => ({ value }));
        },
        ticks: { color: c.text, font: { size: 11 }, maxRotation: 0, callback: tickLabel },
        grid: { color: c.grid },
      },
      y: {
        min: 0,
        max: yMax(extent.maxY, stats),
        ticks: { color: c.text, font: { size: 11 }, callback: (v: number | string) => shortTokens(Number(v)) },
        grid: { color: c.grid },
      },
    },
  };
}

function seriesFor(timeline: TimelineData): SessionSeries[] {
  const series = buildSeries(timeline);
  return series.length ? series : fallbackSeries(timeline);
}

function keyFor(series: SessionSeries[]): string {
  return (isDarkTheme() ? 'dark|' : 'light|') + series.map((s: SessionSeries) => s.id).join(',');
}

function surfaceColor(): string {
  return cssVar('--surface') || '#161b22';
}

function createChart(canvas: HTMLCanvasElement, series: SessionSeries[], stats: StatsData, c: ChartColors): void {
  chart = new Chart(canvas, {
    type: 'line',
    data: { datasets: series.map((s: SessionSeries) => datasetFor(s, surfaceColor())) },
    options: chartOptions(series, stats, c),
    plugins: [overlayPlugin],
  });
}

/** Swap in new points and scale limits without rebuilding, so hover and hidden lines survive. */
function updateInPlace(live: ChartInstance, series: SessionSeries[], stats: StatsData): void {
  series.forEach((s: SessionSeries, i: number) => {
    Object.assign(live.data.datasets[i], datasetFor(s, surfaceColor()), { hidden: !live.isDatasetVisible(i) });
  });
  const extent = dataExtent(series);
  Object.assign(live.options.scales.x, { min: extent.minX, max: extent.maxX });
  Object.assign(live.options.scales.y, { max: yMax(extent.maxY, stats) });
  live.update('none');
}

/** Draws the per-session token chart; updates in place while the same sessions are shown. */
export function renderTokenChart(
  canvas: HTMLCanvasElement,
  timeline: TimelineData,
  stats: StatsData,
  c: ChartColors,
): void {
  const series = seriesFor(timeline);
  const key = keyFor(series);
  drawn = { series, stats };
  if (chart && key === chartKey) {
    updateInPlace(chart, series, stats);
    return;
  }
  resetTokenChart();
  chartKey = key;
  createChart(canvas, series, stats, c);
}

export function resetTokenChart(): void {
  rememberHidden();
  chart?.destroy();
  chart = null;
  chartKey = '';
}

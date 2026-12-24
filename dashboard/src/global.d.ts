interface TimelinePoint {
  ts: number;
  tokens: number;
  compacted?: boolean;
}

interface CompactEvent {
  ts: number;
  saved: number;
  before: number;
  after: number;
  session_id?: string;
}

interface CompactionMarker {
  session_id: string;
  ts: number;
  before: number;
  after: number | null;
  by: 'auto' | 'ctx-guard' | 'manual' | null;
  seconds?: number;
}

interface TooltipItem {
  raw: unknown;
  dataset: { label: string };
}

interface ChartDataset {
  label: string;
  sessionId: string;
  hidden: boolean;
  [option: string]: unknown;
}

interface TrajectoryPoints {
  ts: number;
  tokens: number;
}

interface TimelineData {
  token_timeline: TimelinePoint[];
  compact_events: CompactEvent[];
  session_trajectories?: Record<string, TrajectoryPoints[]>;
  compaction_markers?: CompactionMarker[];
  session_ids?: Record<string, string>;
  session_labels?: Record<string, string>;
  session_status?: Record<string, string>;
  session_thresholds?: Record<string, Thresholds>;
  minute_activity: Record<string, Record<string, number>>;
  hourly_activity: Record<string, Record<string, number>>;
}

interface Thresholds {
  threshold?: number;
  ceiling?: number;
}

interface IdleCompact {
  confirmation_rate: number;
  confirmed: number;
  sent: number;
  skipped: number;
  skip_reasons?: Record<string, number>;
}

interface CompactionStats {
  total_compacted: number;
  avg_savings: number;
  total_savings: number;
  max_savings: number;
  events?: CompactEvent[];
}

interface TokenStats {
  avg: number;
  max: number;
}

interface HookInfo {
  total: number;
  errors: number;
  results?: Record<string, number>;
  last_error?: string;
  last_ts?: number;
}

interface RecallStats {
  index_runs: number;
  chunks_indexed: number;
  injections: number;
  misses: number;
  errors: number;
  hit_rate: number | null;
  chars_injected: number;
  est_tokens_injected: number;
  sessions_with_recall: number;
}

interface StatsData {
  log_entries: number;
  session_outcomes: number;
  tokens: TokenStats;
  compaction: CompactionStats;
  idle_compact: IdleCompact;
  thresholds?: Thresholds;
  recall?: RecallStats;
  hooks: Record<string, HookInfo>;
}

interface SettingsConfigInfo {
  value: number;
  default?: number | null;
  min?: number | null;
  max?: number | null;
  source: string;
}

interface SettingsData {
  config: Record<string, SettingsConfigInfo>;
  config_path?: string;
  presets?: Record<string, Record<string, number>>;
  warnings?: string[];
  message?: string;
}

interface AboutServerInfo {
  started_at: number;
  uptime_seconds: number;
}

interface AboutData {
  version: string | null;
  repository: string;
  changelog_url?: string;
  release_url?: string;
  installed_at: number | null;
  last_updated: number | null;
  state_dir: string;
  server: AboutServerInfo;
  generated_at: number;
}

interface ChartColors {
  text: string;
  grid: string;
  accent: string;
  green: string;
  red: string;
  orange: string;
  purple: string;
}

interface Window {
  __lastTimeline: TimelineData | null;
  __lastStats: StatsData | null;
}

// Chart.js is loaded via CDN UMD bundle at runtime
declare const Chart: {
  new (
    ctx: HTMLCanvasElement | string | CanvasRenderingContext2D | null,
    config: Record<string, unknown>,
  ): ChartInstance;
};

interface ChartInstance {
  destroy(): void;
  update(mode?: string): void;
  isDatasetVisible(index: number): boolean;
  width: number;
  ctx: CanvasRenderingContext2D;
  chartArea: { left: number; right: number; top: number; bottom: number };
  data: { datasets: ChartDataset[] };
  options: { scales: { x: Record<string, unknown>; y: Record<string, unknown> } };
  scales: {
    x: { left: number; right: number; getPixelForValue(value: number): number };
    y: { getPixelForValue(value: number): number };
  };
}

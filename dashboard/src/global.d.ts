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
}

interface TooltipItem {
  dataIndex: number;
  formattedValue: string;
  dataset: { label?: string; markers?: Array<CompactionMarker | null> };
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
  last_error?: string;
}

interface StatsData {
  log_entries: number;
  session_outcomes: number;
  tokens: TokenStats;
  compaction: CompactionStats;
  idle_compact: IdleCompact;
  thresholds?: Thresholds;
  hooks: Record<string, HookInfo>;
}

interface SettingsConfigInfo {
  value: number;
  default?: number;
  min?: number;
  max?: number;
  source: string;
}

interface SettingsData {
  config: Record<string, SettingsConfigInfo>;
  config_path?: string;
  presets?: Record<string, Record<string, number>>;
  warnings?: string[];
  message?: string;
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
  new (ctx: HTMLCanvasElement | string | CanvasRenderingContext2D | null, config: Record<string, unknown>): ChartInstance;
};

interface ChartInstance {
  destroy(): void;
  ctx: CanvasRenderingContext2D;
  scales: {
    x: { left: number; right: number; getPixelForValue(value: number): number };
    y: { getPixelForValue(value: number): number };
  };
}
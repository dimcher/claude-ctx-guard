/** Open sessions the live data still tracks: the same rule the tray uses for its count. */
export function openSessionCount(timeline: TimelineData): number {
  const trajectories = timeline.session_trajectories || {};
  const status = timeline.session_status || {};
  return Object.keys(status).filter(
    (sid) => status[sid] !== 'closed' && sid in trajectories && trajectories[sid].length > 0,
  ).length;
}

export function liveStatusText(timeline: TimelineData | null | undefined, time: string): string {
  if (!timeline) return 'Live · ' + time;
  const count = openSessionCount(timeline);
  return 'Live · ' + count + (count === 1 ? ' session' : ' sessions') + ' · ' + time;
}

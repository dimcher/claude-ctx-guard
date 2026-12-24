export const STREAM_GRACE_MS = 5000;

/** Milliseconds until a failing live stream should give way to polling; 0 means start now. */
export function pollingDelayMs(
  failingSince: number,
  now: number,
  streamClosed: boolean,
  graceMs: number = STREAM_GRACE_MS,
): number {
  if (streamClosed) return 0;
  return Math.max(0, failingSince + graceMs - now);
}

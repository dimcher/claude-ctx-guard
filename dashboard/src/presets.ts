export type PresetValues = Record<string, number>;

/** What a settings field holds right now: its raw text, and whether it failed range validation. */
export interface FieldState {
  raw: string;
  invalid: boolean;
}

const TOLERANCE = 1e-9;

function fieldNumber(field: FieldState | undefined): number | null {
  if (!field || field.invalid || field.raw.trim() === '') return null;
  const value = Number(field.raw);
  return Number.isFinite(value) ? value : null;
}

function coversEveryField(preset: PresetValues, fieldKeys: string[]): boolean {
  return fieldKeys.every((key) => key in preset);
}

function presetMatches(preset: PresetValues, fields: Record<string, FieldState>): boolean {
  return Object.entries(preset).every(([key, expected]) => {
    const value = fieldNumber(fields[key]);
    return value !== null && Math.abs(value - expected) < TOLERANCE;
  });
}

/**
 * The numbers the user changed, against what the page was showing. A value left alone is not sent, because saving it
 * would pin it in config.json and switch off its calibrated or environment source.
 */
export function changedSettings(
  fields: Record<string, FieldState>,
  shown: Record<string, unknown>,
): Record<string, number> {
  const changed: Record<string, number> = {};
  for (const [key, field] of Object.entries(fields)) {
    const value = fieldNumber(field);
    const isShown = Math.abs(Number(value) - Number(shown[key])) < TOLERANCE;
    if (value !== null && !isShown) changed[key] = value;
  }
  return changed;
}

/**
 * Name of the first preset whose every value equals what the fields hold, or null.
 * A preset that leaves any field out never matches, so a partial preset cannot light up.
 */
export function matchingPreset(
  fields: Record<string, FieldState>,
  presets: Record<string, PresetValues>,
): string | null {
  const fieldKeys = Object.keys(fields);
  if (fieldKeys.length === 0) return null;
  for (const [name, preset] of Object.entries(presets)) {
    if (coversEveryField(preset, fieldKeys) && presetMatches(preset, fields)) return name;
  }
  return null;
}

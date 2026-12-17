export const NO_RECALL_TEXT = 'No recall yet';

export interface RecallCardView {
  value: string;
  hitRate: string;
  tokens: string;
  indexRuns: string;
  errors: string;
  empty: boolean;
}

/** True when the recall block holds nothing worth showing. */
export function isRecallEmpty(recall: RecallStats | null | undefined): boolean {
  if (!recall) return true;
  return recall.injections === 0 && recall.misses === 0 && recall.index_runs === 0 && recall.errors === 0;
}

function hitRateText(rate: number | null): string {
  return rate === null ? 'Hit rate: —' : 'Hit rate: ' + String(rate) + '%';
}

function errorsText(errors: number): string {
  if (errors <= 0) return '';
  return String(errors) + (errors === 1 ? ' error' : ' errors');
}

/** The text for each line of the Recall card; `format` shortens big numbers. */
export function recallCardView(recall: RecallStats | null | undefined, format: (n: number) => string): RecallCardView {
  if (!recall || isRecallEmpty(recall)) {
    return { value: NO_RECALL_TEXT, hitRate: '', tokens: '', indexRuns: '', errors: '', empty: true };
  }
  return {
    value: format(recall.injections),
    hitRate: hitRateText(recall.hit_rate),
    tokens: format(recall.est_tokens_injected) + ' tokens added',
    indexRuns: format(recall.index_runs) + (recall.index_runs === 1 ? ' index run' : ' index runs'),
    errors: errorsText(recall.errors),
    empty: false,
  };
}

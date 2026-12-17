import { expect, test } from 'vite-plus/test';
import { requireElement } from '../src/dom';

function pageWith(ids: string[]): Pick<Document, 'getElementById'> {
  return {
    getElementById: (id: string) => (ids.includes(id) ? ({ id } as unknown as HTMLElement) : null),
  };
}

test('returns the element when the page has it', () => {
  expect(requireElement('status-dot', pageWith(['status-dot'])).id).toBe('status-dot');
});

test('names the missing id in the error', () => {
  expect(() => requireElement('status-dot', pageWith([]))).toThrow(/Missing element #status-dot/);
});

/** Returns the element with this id, or throws a clear error when the page does not have it. */
export function requireElement(id: string, root: Pick<Document, 'getElementById'> = document): HTMLElement {
  const el = root.getElementById(id);
  if (!el) throw new Error('Missing element #' + id);
  return el;
}

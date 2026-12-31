// The filter controls edit the search text, so typed and clicked filters are the same thing.

const FILTER_KEYS = ['type', 'date', 'before', 'after', 'until', 'in', 'is', 'has', 'size', 'pages', 'near'];

// Split as the search itself splits: a quote starts a phrase wherever it is, closed or not.
export const tokens = (query: string) => query.match(/(?:in:|-)?"[^"]*"?|[^\s"]+/gi) ?? [];

// A quote still open is closed when the box is rewritten, so that a chosen filter does not end up inside it.
const closed = (token: string) => (/^(in:|-)?"[^"]*$/i.test(token) ? `${token}"` : token);

const text = (list: string[]) => (list.length ? `${list.map(closed).join(' ')} ` : '');

export const isFilter = (token: string) =>
  FILTER_KEYS.some((key) => token.toLowerCase().startsWith(`${key}:`) && token.length > key.length + 1);

export const filters = (query: string) => tokens(query).filter(isFilter);

export const hasToken = (query: string, token: string) => tokens(query).some((t) => t.toLowerCase() === token);

/** Sets `key:value`, replacing earlier ones for the same key; null just clears it. */
export function setFilter(query: string, keys: string[], additions: string[]) {
  const kept = tokens(query).filter((t) => !keys.some((key) => t.toLowerCase().startsWith(`${key}:`)));
  return text([...kept, ...additions]);
}

export function toggle(query: string, token: string) {
  const list: string[] = [...tokens(query)];
  const at = list.findIndex((t) => t.toLowerCase() === token);
  if (at >= 0) list.splice(at, 1);
  else list.push(token);
  return text(list);
}

export const remove = (query: string, token: string) => text(tokens(query).filter((t) => t !== token));

/** The value of a filter, such as "week" for `date:week`. */
export const valueOf = (query: string, key: string) =>
  tokens(query).find((t) => t.toLowerCase().startsWith(`${key}:`))?.slice(key.length + 1) ?? '';

/** The day before `2026-03-01`, or nothing for what is not a whole day: where `before:` last includes. */
export function dayBefore(day: string) {
  const at = new Date(`${day}T00:00:00Z`);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(day) || Number.isNaN(at.getTime()) || at.toISOString().slice(0, 10) !== day) return '';
  at.setUTCDate(at.getUTCDate() - 1);
  return at.toISOString().slice(0, 10);
}

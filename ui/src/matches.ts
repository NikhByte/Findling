/** A stretch of a line to mark: start, end, and which typed word it is. */
export type Span = [number, number, number];

/** Where the words are in lines of text. A phrase is also found across a line end and several spaces. */
export function matches(lines: string[], words: string[]): Span[][] {
  const found: Span[][] = lines.map(() => []);
  if (words.length === 0) return found;
  // One group for each word, so that the group that matched says which it was.
  const pattern = words.map((w) => `(${w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/ /g, '\\s+')})`).join('|');
  const starts: number[] = [];
  lines.reduce((at, line) => (starts.push(at), at + line.length + 1), 0);
  let line = 0;
  for (const match of lines.join('\n').matchAll(new RegExp(pattern, 'gi'))) {
    const term = match.slice(1).findIndex((group) => group !== undefined);
    const end = match.index + match[0].length;
    while (line + 1 < lines.length && starts[line + 1] <= match.index) line++;
    for (let at = line; at < lines.length && starts[at] < end; at++) {
      const from = Math.max(0, match.index - starts[at]);
      const part = lines[at].slice(from, end - starts[at]);
      // The spaces where a phrase was broken are not marked.
      const start = from + part.length - part.trimStart().length;
      if (part.trim()) found[at].push([start, start + part.trim().length, term]);
    }
  }
  return found;
}

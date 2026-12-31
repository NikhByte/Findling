import { matches, type Span } from './matches';

/** Each word keeps its own colour here and on the pictures: see `data-t` in the stylesheet. */
export function Highlight({ text, words, spans }: { text: string; words: string[]; spans?: Span[] }) {
  if (words.length === 0) return <>{text}</>;
  const parts = [];
  let end = 0;
  // A caller with several lines works the stretches out for all of them, as a phrase may run over two.
  for (const [from, to, term] of spans ?? matches([text], words)[0]) {
    parts.push(text.slice(end, from), <mark key={from} data-t={term % 5}>{text.slice(from, to)}</mark>);
    end = to;
  }
  parts.push(text.slice(end));
  return <>{parts}</>;
}

/** Each word keeps its own colour here and on the pictures: see `data-t` in the stylesheet. */
export function Highlight({ text, words }: { text: string; words: string[] }) {
  if (words.length === 0) return <>{text}</>;
  const escaped = words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // With one capture group, the odd-numbered parts are the matches.
  const parts = text.split(new RegExp(`(${escaped.join('|')})`, 'gi'));
  return (
    <>
      {parts.map((part, i) =>
        i % 2 ? (
          <mark key={i} data-t={Math.max(0, words.findIndex((w) => w.toLowerCase() === part.toLowerCase())) % 5}>{part}</mark>
        ) : (
          part
        ),
      )}
    </>
  );
}

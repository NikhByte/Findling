import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

const KEY = 'findling.recent';

export function loadRecent(): string[] {
  try {
    const found = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(found) ? found.filter((x) => typeof x === 'string').slice(0, 8) : [];
  } catch {
    return [];
  }
}

/** Remembers a search, newest first, without repeats. */
export function remember(query: string) {
  const text = query.trim();
  if (text.length < 3) return;
  localStorage.setItem(KEY, JSON.stringify([text, ...loadRecent().filter((r) => r !== text)].slice(0, 8)));
}

/** The word being typed, which is what suggestions complete. */
export const lastWord = (query: string) => (/(?:^|\s)([^\s"-][^\s]*)$/.exec(query)?.[1] ?? '').toLowerCase();

export const complete = (query: string, word: string) => query.replace(/([^\s]*)$/, word) + ' ';

/** Words from the user's own files that complete what is being typed. */
export function useSuggestions(query: string): string[] {
  const [words, setWords] = useState<string[]>([]);
  const prefix = lastWord(query);
  useEffect(() => {
    let stale = false;
    if (prefix.length < 2 || query.endsWith(' ')) {
      setWords([]);
      return;
    }
    invoke<string[]>('suggest', { prefix })
      .then((found) => !stale && setWords(found))
      .catch(() => !stale && setWords([]));
    return () => {
      stale = true;
    };
  }, [prefix, query]);
  return words;
}

interface Props {
  query: string;
  words: string[];
  onPick: (query: string) => void;
}

/** Drops below the search box: recent searches when it is empty, completions while typing. */
export function Suggestions({ query, words, onPick }: Props) {
  const recent = loadRecent();
  const empty = !query.trim();
  if (empty ? recent.length === 0 : words.length === 0) return null;
  // Mouse down, so the box does not lose focus before the click lands.
  const item = 'block w-full text-left px-3 py-1.5 cursor-pointer hover:bg-(--soft)';
  return (
    <div className="absolute left-0 right-0 top-full mt-1 z-20 rounded-lg border border-(--line) bg-(--panel) shadow-lg py-1 text-sm" role="listbox" aria-label="Suggestions">
      {empty ? (
        <>
          <div className="px-3 py-1 text-[11px] uppercase tracking-wide text-(--dim)">Recent searches</div>
          {recent.map((r) => (
            <button key={r} role="option" aria-selected={false} className={item} onMouseDown={(e) => { e.preventDefault(); onPick(r); }}>{r}</button>
          ))}
          <div className="px-3 pt-1.5 pb-1 text-[11px] text-(--dim) border-t border-(--line) mt-1">
            "exact phrase" · a OR b · -excluded · type:pdf · date:week · Tab completes a word
          </div>
        </>
      ) : (
        words.map((w) => (
          <button key={w} role="option" aria-selected={false} className={item} onMouseDown={(e) => { e.preventDefault(); onPick(complete(query, w)); }}>{w}</button>
        ))
      )}
    </div>
  );
}

import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState, type KeyboardEvent, type ReactNode } from 'react';

interface Hit {
  path: string;
  lines: { number: number; text: string }[];
}

function highlight(text: string, query: string): ReactNode[] {
  const words = query.split(/\s+/).filter(Boolean);
  if (words.length === 0) return [text];
  const escaped = words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // With one capture group, the odd-numbered parts are the matches.
  return text
    .split(new RegExp(`(${escaped.join('|')})`, 'gi'))
    .map((part, i) => (i % 2 ? <mark key={i}>{part}</mark> : part));
}

export default function App() {
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<Hit[]>([]);
  const [selected, setSelected] = useState(0);
  const [error, setError] = useState('');

  useEffect(() => {
    let stale = false;
    invoke<Hit[]>('search', { query })
      .then((found) => {
        if (stale) return;
        setHits(found);
        setSelected(0);
        setError('');
      })
      .catch((e) => {
        if (!stale) setError(String(e));
      });
    return () => {
      stale = true;
    };
  }, [query]);

  const open = (hit?: Hit) => {
    if (hit) invoke('open_file', { path: hit.path }).catch((e) => setError(String(e)));
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const step = e.key === 'ArrowDown' ? 1 : -1;
      setSelected((i) => Math.max(0, Math.min(hits.length - 1, i + step)));
    } else if (e.key === 'Enter') {
      open(hits[selected]);
    } else if (e.key === 'Escape') {
      if (query) setQuery('');
      else invoke('close_window').catch((err) => setError(String(err)));
    }
  };

  const current = hits[selected];

  return (
    <div className="h-screen flex flex-col bg-white text-neutral-900 dark:bg-neutral-900 dark:text-neutral-100" onKeyDown={onKeyDown}>
      <input
        autoFocus
        aria-label="Search"
        placeholder="Search your files"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        className="w-full px-5 py-4 text-lg bg-transparent outline-none border-b border-neutral-200 dark:border-neutral-700"
      />
      {error && <p role="alert" className="px-5 py-2 text-sm text-red-600">{error}</p>}
      <div className="flex-1 flex min-h-0">
        <ul className="w-2/5 overflow-auto border-r border-neutral-200 dark:border-neutral-700">
          {hits.map((hit, i) => (
            <li key={hit.path}>
              <button
                type="button"
                ref={i === selected ? (el) => el?.scrollIntoView({ block: 'nearest' }) : undefined}
                onClick={() => setSelected(i)}
                onDoubleClick={() => open(hit)}
                className={`w-full text-left px-5 py-2 ${i === selected ? 'bg-orange-600/10' : ''}`}
              >
                <div className="truncate text-sm font-medium">{hit.path.split('/').pop()}</div>
                <div className="truncate text-xs text-neutral-500">{hit.path}</div>
              </button>
            </li>
          ))}
        </ul>
        <div className="flex-1 overflow-auto p-5 font-mono text-xs leading-6">
          {current?.lines.map((line) => (
            <div key={line.number} className="flex gap-3">
              <span className="w-10 shrink-0 text-right text-neutral-400">{line.number}</span>
              <span className="whitespace-pre-wrap break-all">{highlight(line.text, query)}</span>
            </div>
          ))}
          {query && !error && hits.length === 0 && <p className="text-neutral-500">No matches.</p>}
        </div>
      </div>
    </div>
  );
}

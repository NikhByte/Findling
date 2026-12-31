import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useEffect, useRef, useState } from 'react';
import { fileName, folderName, shortFolder, type Card, type Overview } from './api';
import { Highlight } from './Highlight';

const BADGE = { text: 'TXT', pdf: 'PDF', image: 'IMG' };

/** The small centred window from the quick-open shortcut: type, arrows, Enter. */
export default function Quick() {
  const [query, setQuery] = useState('');
  // The results and the words they were found for, which lag behind the box for a moment.
  const [found, setFound] = useState<{ key: string; cards: Card[] }>({ key: '', cards: [] });
  const [at, setAt] = useState(0);
  const [shown, setShown] = useState(0);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    invoke<Overview>('overview')
      .then((o) => (document.documentElement.dataset.theme = o.settings.theme ?? 'system'))
      .catch(() => {});
  }, [shown]);

  const key = `${shown} ${query}`;
  const cards = found.cards;
  const fresh = found.key === key;
  // Runs the search for what is typed now, without waiting out the pause.
  const search = useRef<() => Promise<Card[]>>(() => Promise.resolve([]));
  useEffect(() => {
    let stale = false;
    let asked: Promise<Card[]> | null = null;
    const start = () =>
      (asked ??= invoke<Card[]>('search', { query, kind: null, folder: null, sort: 'best', group: true, mode: 'all', partial: false, limit: 8 })
        .catch(() => [] as Card[])
        .then((cards) => {
          if (!stale) {
            setFound({ key, cards });
            setAt(0);
          }
          return cards;
        }));
    search.current = start;
    // A short pause, so a word being typed is not searched letter by letter.
    const timer = window.setTimeout(start, query ? 80 : 0);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [key, query]);

  // Each time the window is brought back it starts clean. It hides itself when it loses focus.
  useEffect(() => {
    const again = listen('quick-shown', () => {
      setQuery('');
      setFound({ key: '', cards: [] });
      setShown((n) => n + 1);
      input.current?.focus();
    });
    return () => {
      again.then((off) => off()).catch(() => {});
    };
  }, []);

  const open = (card: Card | undefined, folder: boolean) => {
    if (card) invoke('open_item', { id: card.id, folder }).finally(() => invoke('hide_window'));
  };
  const pick = (folder: boolean) => {
    if (fresh) return open(cards[at], folder);
    // Enter came before the results did: open the best match for what is typed, not the old one.
    const start = search.current;
    start().then((now) => {
      if (search.current === start) open(now[0], folder);
    });
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setAt((i) => Math.min(cards.length - 1, i + 1));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setAt((i) => Math.max(0, i - 1));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (e.altKey) invoke('open_main', { text: query });
      else pick(e.ctrlKey);
    } else if (e.key === 'Escape') {
      invoke('hide_window').catch(() => {});
    }
  };

  return (
    <div className="h-screen flex flex-col overflow-hidden border border-(--line) bg-(--panel)" onKeyDown={onKeyDown}>
      <div className="flex items-center gap-2 px-4 py-3 border-b border-(--line)">
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2.5" strokeLinecap="round" aria-hidden="true">
          <circle cx="10" cy="10" r="6.5" />
          <path d="M15 15l5.5 5.5" />
        </svg>
        <input
          ref={input}
          autoFocus
          aria-label="Quick search"
          placeholder="Search your documents and screenshots"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          className="flex-1 min-w-0 bg-transparent text-base outline-none! px-1"
        />
      </div>
      <ul className="flex-1 overflow-auto" role="listbox" aria-label="Results">
        {cards.map((item, i) => (
          <li key={item.id} role="option" aria-selected={i === at}>
            <button
              data-selected={i === at}
              className={`w-full flex items-center gap-3 text-left px-4 py-2 border-l-3 cursor-pointer ${i === at ? 'border-(--accent) bg-(--soft)' : 'border-transparent hover:bg-(--soft)'}`}
              onMouseMove={() => setAt(i)}
              onClick={() => { setAt(i); open(item, false); }}
            >
              <div className="w-10 h-10 shrink-0 rounded-md overflow-hidden bg-(--soft) border border-(--line) flex items-center justify-center text-[10px] font-semibold text-(--dim)">
                {item.thumb ? <img src={item.thumb} alt="" className="w-full h-full object-contain" /> : BADGE[item.kind]}
              </div>
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm font-medium"><Highlight text={fileName(item.path)} words={item.terms} /></div>
                <div className="truncate text-xs text-(--dim)"><Highlight text={item.snippet} words={item.terms} /></div>
                <div className="truncate text-[11px] text-(--dim)">{shortFolder(item.path)}</div>
              </div>
            </button>
          </li>
        ))}
        {fresh && cards.length === 0 && <li className="px-4 py-6 text-sm text-(--dim)">{query ? 'No matches.' : 'Nothing indexed yet.'}</li>}
      </ul>
      <div className="px-4 py-1.5 border-t border-(--line) text-[11px] text-(--dim) flex gap-3">
        <span>Enter opens</span>
        <span>Ctrl+Enter shows the folder</span>
        <span>Alt+Enter opens Findling</span>
        <span className="ml-auto">Esc closes</span>
      </div>
    </div>
  );
}

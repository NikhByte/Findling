import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { useCallback, useEffect, useRef, useState } from 'react';
import { fileName, folderName, shortDate, type Card, type Library, type Preview } from './api';
import { Highlight } from './Highlight';
import { PreviewPane } from './PreviewPane';

const BADGE = { text: 'TXT', pdf: 'PDF', image: 'IMG' };

export default function App() {
  const [query, setQuery] = useState('');
  const [cards, setCards] = useState<Card[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [page, setPage] = useState<number | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [library, setLibrary] = useState<Library | null>(null);
  const [showFolders, setShowFolders] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState('');
  const input = useRef<HTMLInputElement>(null);

  const report = useCallback((e: unknown) => setError(String(e)), []);

  const refreshLibrary = useCallback(() => {
    invoke<Library>('library').then(setLibrary).catch(report);
  }, [report]);

  useEffect(() => {
    refreshLibrary();
    const timer = window.setInterval(refreshLibrary, 1000);
    return () => window.clearInterval(timer);
  }, [refreshLibrary]);

  // Search again as the index grows.
  const files = library?.files ?? 0;
  useEffect(() => {
    let stale = false;
    invoke<Card[]>('search', { query })
      .then((found) => {
        if (stale) return;
        setCards(found);
        setSelected((id) => (found.some((c) => c.id === id) ? id : (found[0]?.id ?? null)));
      })
      .catch(report);
    return () => {
      stale = true;
    };
  }, [query, files, report]);

  useEffect(() => {
    setPage(null);
    setCopied(false);
  }, [selected, query]);

  const modified = cards.find((c) => c.id === selected)?.modified;
  useEffect(() => {
    if (selected === null) {
      setPreview(null);
      return;
    }
    let stale = false;
    invoke<Preview>('preview', { id: selected, query, page })
      .then((p) => {
        if (!stale) setPreview(p);
      })
      .catch((e) => {
        if (stale) return;
        setPreview(null);
        report(e);
      });
    return () => {
      stale = true;
    };
  }, [selected, query, page, modified, report]);

  const add = useCallback(
    (paths: string[]) => invoke('add_paths', { paths }).then(refreshLibrary).catch(report),
    [refreshLibrary, report],
  );
  const pick = (folders: boolean) => invoke('pick', { folders }).then(refreshLibrary).catch(report);
  const open = (id: number, folder: boolean) => invoke('open_item', { id, folder }).catch(report);
  const copy = () => {
    if (preview?.text) navigator.clipboard.writeText(preview.text).then(() => setCopied(true)).catch(report);
  };

  useEffect(() => {
    const stop = getCurrentWebview().onDragDropEvent(({ payload }) => {
      setDragging(payload.type === 'enter' || payload.type === 'over');
      if (payload.type === 'drop') add(payload.paths);
    });
    return () => {
      stop.then((unlisten) => unlisten()).catch(() => {});
    };
  }, [add]);

  const onKeyDown = (e: KeyboardEvent) => {
    // Typing anywhere goes to the search box, even after a clicked button has disappeared.
    if (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.metaKey && !e.altKey) input.current?.focus();
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const at = cards.findIndex((c) => c.id === selected);
      const next = cards[Math.max(0, Math.min(cards.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))];
      if (next) setSelected(next.id);
    } else if (e.key === 'Enter' && e.target === input.current && selected !== null) {
      open(selected, e.ctrlKey);
    } else if (e.key === 'Escape') {
      if (showFolders) setShowFolders(false);
      else if (query) setQuery('');
      else invoke('close_window').catch(report);
    } else if (e.key === 'c' && e.ctrlKey && !window.getSelection()?.toString() && !input.current?.value.slice(input.current.selectionStart ?? 0, input.current.selectionEnd ?? 0)) {
      copy();
    }
  };

  // Listens on the window so keys work whatever has focus.
  useEffect(() => {
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  });

  const status = library?.status;
  const empty = library !== null && library.roots.length === 0;

  return (
    <div className="h-screen flex flex-col overflow-hidden">
      <header className="flex items-center gap-2 px-4 py-3 border-b border-(--line) bg-(--panel)">
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2.5" strokeLinecap="round" aria-hidden="true">
          <circle cx="10" cy="10" r="6.5" />
          <path d="M15 15l5.5 5.5" />
        </svg>
        <input
          ref={input}
          autoFocus
          aria-label="Search"
          placeholder="Search your documents and screenshots"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          className="flex-1 min-w-0 bg-transparent text-base outline-none! px-1"
        />
        <button className="button primary" onClick={() => pick(true)}>Add folder</button>
        <button className="button" onClick={() => pick(false)}>Add files</button>
        <button className="button" aria-expanded={showFolders} onClick={() => setShowFolders((v) => !v)}>Folders</button>
      </header>

      {showFolders && library && (
        <div className="border-b border-(--line) bg-(--soft) px-4 py-3 text-xs space-y-1.5">
          {library.roots.length === 0 && <div className="text-(--dim)">Nothing added yet.</div>}
          {library.roots.map((root) => (
            <div key={root} className="flex items-center gap-3">
              <span className="truncate flex-1">{root}</span>
              <button
                className="button"
                onClick={() => invoke('remove_root', { path: root }).then(() => { refreshLibrary(); setCards([]); setQuery(''); setSelected(null); }).catch(report)}
              >
                Stop indexing
              </button>
            </div>
          ))}
          <div className="text-(--dim)">Removing a folder only forgets it here. Your files are never changed or deleted.</div>
        </div>
      )}

      {(error || status?.problem) && (
        <div role="alert" className="flex gap-3 px-4 py-2 text-xs text-red-600 border-b border-(--line)">
          <span className="flex-1">{error || status?.problem}</span>
          {error && <button className="cursor-pointer" onClick={() => setError('')}>Dismiss</button>}
        </div>
      )}

      {empty ? (
        <main className="flex-1 flex flex-col items-center justify-center gap-4 text-center px-8">
          <h1 className="text-2xl font-semibold">Find anything you have read or captured</h1>
          <p className="text-sm text-(--dim) max-w-md">
            Add folders or files, or drop them on this window. Text, PDFs and screenshots are read on this computer and nothing is sent anywhere.
          </p>
          <div className="flex flex-wrap justify-center gap-2">
            {library.suggestions.map((path) => (
              <button key={path} className="button" onClick={() => add([path])}>Add {path.replace(/^\/home\/[^/]+/, '~')}</button>
            ))}
            <button className="button primary" onClick={() => pick(true)}>Choose a folder…</button>
          </div>
        </main>
      ) : (
        <main className="flex-1 flex min-h-0">
          <ul className="w-[340px] shrink-0 overflow-auto border-r border-(--line)">
            {cards.map((card) => (
              <li key={card.id}>
                <button
                  ref={card.id === selected ? (el) => el?.scrollIntoView({ block: 'nearest' }) : undefined}
                  onClick={() => { setSelected(card.id); input.current?.focus(); }}
                  onDoubleClick={() => open(card.id, false)}
                  className={`w-full flex gap-3 text-left px-3 py-2.5 border-l-3 cursor-pointer ${card.id === selected ? 'border-(--accent) bg-(--soft)' : 'border-transparent hover:bg-(--soft)'}`}
                >
                  <div className="w-12 h-12 shrink-0 rounded-md overflow-hidden bg-(--soft) border border-(--line) flex items-center justify-center text-[10px] font-semibold text-(--dim)">
                    {card.thumb ? <img src={card.thumb} alt="" className="w-full h-full object-cover" /> : BADGE[card.kind]}
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium"><Highlight text={fileName(card.path)} query={query} /></div>
                    <div className="truncate text-xs text-(--dim)"><Highlight text={card.snippet} query={query} /></div>
                    <div className="truncate text-[11px] text-(--dim) opacity-80">{shortDate(card.modified)} · {folderName(card.path)}</div>
                  </div>
                </button>
              </li>
            ))}
            {cards.length === 0 && (
              <li className="px-4 py-6 text-sm text-(--dim)">{query ? 'No matches.' : 'Reading your files…'}</li>
            )}
          </ul>
          {preview && preview.id === selected ? (
            <PreviewPane key={preview.id} preview={preview} query={query} onPage={setPage} onOpen={(folder) => open(preview.id, folder)} onCopy={copy} copied={copied} />
          ) : (
            <section className="flex-1" />
          )}
        </main>
      )}

      <footer className="flex items-center gap-3 px-4 py-1.5 border-t border-(--line) text-[11px] text-(--dim)">
        {status?.indexing && status.total > 0 ? (
          <>
            <div className="w-28 h-1 rounded bg-(--line) overflow-hidden">
              <div className="h-full bg-(--accent)" style={{ width: `${(status.done / status.total) * 100}%` }} />
            </div>
            <span className="truncate">Reading {status.done + 1} of {status.total}: {status.current}</span>
          </>
        ) : (
          <span>
            {files} {files === 1 ? 'file' : 'files'} indexed
            {!!library?.failed && ` · ${library.failed} could not be read`}
          </span>
        )}
        <span className="ml-auto whitespace-nowrap">↑↓ move · Enter open · Ctrl+C copy text · Esc clear or close</span>
      </footer>

      {dragging && (
        <div className="fixed inset-3 rounded-2xl border-2 border-dashed border-(--accent) bg-(--bg)/90 flex items-center justify-center text-lg font-medium pointer-events-none">
          Drop to add
        </div>
      )}
    </div>
  );
}

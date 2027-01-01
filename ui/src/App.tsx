import { getVersion } from '@tauri-apps/api/app';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { useCallback, useEffect, useRef, useState } from 'react';
import { dragFile, dragFiles, duration, pausedText, slowNote, fileName, folderName, shortFolder, shortDate, tilde, type Card, type Overview, type Preview, type WordCount } from './api';
import { COPIED_MS } from './CopyButton';
import { FilterBar } from './FilterBar';
import { Grid, Tick } from './Grid';
import { Dupes } from './Dupes';
import { MatchCrop } from './MatchCrop';
import { isFilter, tokens } from './queryTokens';
import { useStored } from './stored';
import { Highlight } from './Highlight';
import { Home } from './Home';
import { Suggestions, remember, useSuggestions, complete, offers } from './Suggest';
import { Menu, MenuItem } from './Menu';
import { PreviewPane } from './PreviewPane';
import { Settings } from './Settings';
import { Sidebar, type Scope } from './Sidebar';

const BADGE = { text: 'TXT', pdf: 'PDF', image: 'IMG' };
const PAGE = 120;
/** How long typing has to pause before the words are searched for. */
const SETTLE_MS = 80;
/** An arrow key coming again this soon is being held down, and then the preview waits this long. */
const HELD_MS = 100;
const PREVIEW_WAIT_MS = 60;

/** What the cards on screen were searched with. */
interface Asked { query: string | null; scope: Scope; sort: string; mode: string; partial: boolean; minScore: number; lookalikes: string }

/** A choice that goes back to `initial` when `key` changes, before anything is asked with the old choice. */
function useResetOn<T>(key: string, initial: T): [T, (value: T) => void] {
  const [state, setState] = useState({ key, value: initial });
  if (state.key !== key) setState({ key, value: initial });
  return [state.key === key ? state.value : initial, (value) => setState({ key, value })];
}

/** What each result size changes: picture, text, spacing and the cut-out of the match. */
const SIZES: Record<string, { thumb: string; name: string; snippet: string; pad: string; crop: string }> = {
  compact: { thumb: 'w-9 h-9', name: 'text-sm', snippet: 'text-xs truncate', pad: 'py-1.5', crop: '' },
  comfortable: { thumb: 'w-14 h-14', name: 'text-sm', snippet: 'text-xs line-clamp-2', pad: 'py-2.5', crop: 'max-h-28' },
  large: { thumb: 'w-24 h-24', name: 'text-base', snippet: 'text-sm leading-6 line-clamp-4', pad: 'py-4', crop: 'max-h-72' },
};

/** Loads more results as soon as the end of the list comes near. */
function More({ onSeen }: { onSeen: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  // The newest one: this stays on screen while the words change, and an older one would load more for the old words.
  const seen = useRef(onSeen);
  useEffect(() => { seen.current = onSeen; });
  useEffect(() => {
    if (!box.current) return;
    const watcher = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      watcher.disconnect();
      seen.current();
    }, { rootMargin: '1500px' });
    watcher.observe(box.current);
    return () => watcher.disconnect();
    // Once for each search and limit; a new one gets a new watcher.
  }, []);
  return <div ref={box} className="p-3 text-center text-xs text-(--dim)">Loading more…</div>;
}

export default function App() {
  // `query` is what the box shows. `settled` is what is searched for: it follows typing after a short pause.
  const [{ query, settled }, setText] = useState({ query: '', settled: '' });
  // Waiting to be done with the results for words that are not on screen yet.
  const later = useRef<{ query: string; act: (found: Card[], at: Asked) => void } | null>(null);
  // Words picked, not typed (a chip, a suggestion, another window), are searched for at once.
  const setQuery = useCallback((next: string | ((now: string) => string)) => {
    later.current = null;
    setText((now) => {
      const text = typeof next === 'function' ? next(now.query) : next;
      return { query: text, settled: text };
    });
  }, []);
  // Typed by hand. Clearing the box does not wait.
  const type = (text: string) => {
    later.current = null;
    setText((now) => ({ query: text, settled: text.trim() ? now.settled : text }));
  };
  useEffect(() => {
    if (query === settled) return;
    const timer = window.setTimeout(() => setText((now) => ({ query: now.query, settled: now.query })), SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [query, settled]);
  const [scope, setScope] = useState<Scope>({ kind: null, folder: null });
  const [sort, setSort] = useState('best');
  const [cards, setCards] = useState<Card[]>([]);
  const [shown, setShown] = useState<Asked>({ query: null, scope: { kind: null, folder: null }, sort: 'best', mode: 'all', partial: false, minScore: 0, lookalikes: 'on' });
  const [selected, setSelected] = useState<number | null>(null);
  const [page, setPage] = useState<number | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [overview, setOverview] = useState<Overview | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [viewing, setViewing] = useState(false);
  const [dupes, setDupes] = useState(false);
  const [trashing, setTrashing] = useState<number | null>(null);
  const [dragging, setDragging] = useState(false);
  const [copied, setCopied] = useState(false);
  const [notice, setNotice] = useState('');
  const [undo, setUndo] = useState<string[] | null>(null);
  const [error, setError] = useState('');
  const [picked, setPicked] = useState<number[]>([]);
  const [version, setVersion] = useState('');
  const input = useRef<HTMLInputElement>(null);
  const [density, setDensity] = useStored<string>('density', 'comfortable');
  const [listWidth, setListWidth] = useStored<number>('listWidth', 380);
  const [tile, setTile] = useStored<number>('tile', 220);
  const [mode, setMode] = useStored<string>('mode', 'all');
  // The relevance choice belongs to the search it was made for: a new search starts at Any, and a
  // restart does too, so a forgotten Strong can never hide matches.
  const [relevance, setRelevance] = useState({ query: '', min: 0 });
  const minScore = relevance.query === settled ? relevance.min : 0;
  const setMinScore = (min: number) => setRelevance({ query: settled, min });
  const [hidden, setHidden] = useState(0);
  const [partial, setPartial] = useResetOn(JSON.stringify([settled, scope, mode]), false);
  const [limit, setLimit] = useResetOn(JSON.stringify([settled, scope, sort, mode, partial]), PAGE);
  // Pictures that look like the typed words, listed below the real matches.
  const [lookalikes, setLookalikes] = useStored<string>('lookalikes', 'on');
  const [loading, setLoading] = useState(true);
  const [took, setTook] = useState<number | null>(null);
  const [tipSeen, setTipSeen] = useStored<number>('tipSeen', 0);
  const [counted, setCounted] = useState<{ query: string; scope: Scope | null; words: WordCount[] }>({ query: '', scope: null, words: [] });
  const counts = counted.words;
  // Several results picked with Ctrl or Shift for copying, opening or trashing together.
  const [checked, setChecked] = useState<number[]>([]);
  // The path of every file that was listed or picked. A number only ever stands for one path, and trashing
  // sends both, also for a file that has since left the list.
  const seen = useRef(new Map<number, string>());
  // Goes up to ask for the results again after something could not be done to one of them.
  const [again, setAgain] = useState(0);
  const picking = useRef(0);
  const [bulkTrash, setBulkTrash] = useState(false);
  // A large preview over the results, from the Space key.
  const [lookingNow, setLookingNow] = useState(false);
  // The dropdown under the search box opens when it is clicked or typed in, not when the window starts.
  const [dropdown, setDropdown] = useState(false);
  // True after the arrow keys have stepped through results from the search box, so Left and Right keep stepping
  // until you type or click in the box again.
  const stepping = useRef(false);
  // What the search box held right after the last paste into it.
  const pasted = useRef<string | null>(null);
  const suggestions = useSuggestions(query, settled);
  // True when the last move through the results came from a held arrow key.
  const held = useRef(false);
  const stepped = useRef(0);
  const offered = dropdown && !showSettings ? offers(query, suggestions) : [];
  // The suggestion the arrow keys are on.
  const [offer, setOffer] = useState(-1);
  useEffect(() => setOffer(-1), [query, dropdown, suggestions]);
  const takeOffer = (next: string) => { setQuery(next); setDropdown(false); input.current?.focus(); };

  const report = useCallback((e: unknown) => setError(String(e)), []);
  const reload = useCallback(() => {
    invoke<Overview>('overview').then(setOverview).catch(report);
  }, [report]);
  const run = useCallback(
    (command: string, args?: Record<string, unknown>) => invoke(command, args).then(reload).catch(report),
    [reload, report],
  );

  useEffect(() => {
    reload();
    getVersion().then(setVersion).catch(() => {});
    // Nobody is looking while the window is hidden, so it catches up once it is shown again.
    const look = () => { if (!document.hidden) reload(); };
    const timer = window.setInterval(look, 1500);
    document.addEventListener('visibilitychange', look);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', look);
    };
  }, [reload]);

  // Words handed over by the desktop's search or by quick-open.
  useEffect(() => {
    const take = () =>
      invoke<string | null>('take_query')
        .then((text) => {
          if (!text) return;
          setQuery(text);
          setScope({ kind: null, folder: null });
          setShowSettings(false);
          setDupes(false);
          setTrashing(null);
          setBulkTrash(false);
          setLookingNow(false);
          setDropdown(false);
          stepping.current = false;
          input.current?.focus();
        })
        .catch(report);
    const heard = listen('search-for', take);
    // Also asked once the listener is in place, for words that came before the page was ready.
    heard.then(take).catch(report);
    return () => {
      heard.then((off) => off()).catch(() => {});
    };
  }, [report]);

  const theme = overview?.settings.theme ?? 'system';
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);
  const view = overview?.settings.view ?? 'list';
  const grid = view === 'grid';
  const group = overview?.settings.group !== 'false';

  // Search again as the index or the sidebar choice changes.
  const files = overview?.counts.all ?? 0;
  // Also when files were replaced and there are as many as before.
  const revision = overview?.files_revision ?? 0;
  useEffect(() => {
    let stale = false;
    const started = performance.now();
    setLoading(true);
    const asked: Asked = { query: settled, scope, sort, mode, partial, minScore, lookalikes };
    invoke<Card[]>('search', { query: settled, kind: scope.kind, folder: scope.folder, sort, group, mode, partial, limit, lookalikes: lookalikes !== 'off' })
      .then((all) => {
        if (stale) return;
        setTook(Math.round(performance.now() - started));
        setLoading(false);
        const found = minScore ? all.filter((c) => c.score === null || c.score >= minScore) : all;
        found.forEach((c) => seen.current.set(c.id, c.path));
        setHidden(all.length - found.length);
        setCards(found);
        setShown(asked);
        setSelected((id) => (found.some((c) => c.id === id) ? id : (found[0]?.id ?? null)));
        const next = later.current;
        if (next?.query === settled) {
          later.current = null;
          next.act(found, asked);
        }
      })
      .catch((e) => {
        if (stale) return;
        setLoading(false);
        report(e);
      });
    return () => {
      stale = true;
    };
  }, [settled, scope, sort, group, mode, partial, minScore, limit, files, revision, again, lookalikes, report]);

  // When no file has every word, show the files that have some of them instead of an empty list.
  useEffect(() => {
    // Only once both the cards and the counts are for what is being asked now.
    const current = shown.query === settled && shown.scope === scope && shown.mode === mode && counted.query === settled && counted.scope === scope;
    if (current && !loading && mode === 'all' && !partial && !shown.partial && cards.length === 0 && counted.words.some((c) => c.files > 0)) setPartial(true);
  });
  useEffect(() => {
    let stale = false;
    invoke<WordCount[]>('word_counts', { query: settled, kind: scope.kind, folder: scope.folder })
      .then((words) => !stale && setCounted({ query: settled, scope, words }))
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [settled, scope, files, revision]);
  const dropWord = (word: string) =>
    setQuery(query.replace(/-?"[^"]*"?|\S+/g, (token) => (token.replace(/"/g, '').replace(/\s+/g, ' ').toLowerCase() === word ? '' : token)).replace(/\s+/g, ' ').trimStart());
  const scored = cards.some((c) => c.score !== null);
  useEffect(() => setViewing(false), [settled, scope, view]);
  useEffect(() => { picking.current++; setChecked([]); setBulkTrash(false); }, [settled, scope, view]);
  useEffect(() => setPage(null), [selected, settled]);
  useEffect(() => {
    setPicked([]);
    setCopied(false);
  }, [selected, settled, page]);

  // Only when the selection moves, so that refreshes do not pull a scrolled list back.
  useEffect(() => {
    document.querySelector('[data-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [selected, view, viewing]);

  const card = cards.find((c) => c.id === selected);
  const modified = card?.modified;
  // A string, so an unchanged list does not reload the preview.
  const terms = JSON.stringify(card?.terms ?? []);
  const previewing = !grid || viewing || lookingNow;
  useEffect(() => {
    if (selected === null || !previewing) {
      setPreview(null);
      return;
    }
    let stale = false;
    const load = () => {
      invoke<Preview>('preview', { id: selected, terms: JSON.parse(terms), page })
        .then((p) => {
          if (!stale) setPreview(p);
        })
        .catch((e) => {
          if (stale) return;
          setPreview(null);
          report(e);
        });
    };
    // Files run past by a held arrow key are not opened.
    const timer = held.current ? window.setTimeout(load, PREVIEW_WAIT_MS) : undefined;
    held.current = false;
    if (timer === undefined) load();
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [selected, terms, page, modified, previewing, report]);

  const copiedTimer = useRef(0);
  const noticeTimer = useRef(0);
  const say = (text: string) => {
    setNotice(text);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(''), 2500);
  };
  const add = useCallback((paths: string[]) => run('add_paths', { paths }), [run]);
  const pick = (folders: boolean) => run('pick', { folders });
  const open = (id: number, folder: boolean) => invoke('open_item', { id, folder }).catch(report);
  const copy = (withSource = false) => {
    let text = picked.length ? picked.map((i) => preview?.boxes[i]?.text ?? '').join('\n') : preview?.text;
    if (text && withSource && preview) {
      const where = preview.page_count > 1 ? `, page ${preview.page}` : '';
      text = text.trimEnd() + `\n\n(${fileName(preview.path)}${where})`;
    }
    if (text) navigator.clipboard.writeText(text).then(() => {
      setCopied(true);
      window.clearTimeout(copiedTimer.current);
      copiedTimer.current = window.setTimeout(() => setCopied(false), COPIED_MS);
    }).catch(report);
  };
  const copyPath = () => {
    const path = card?.path;
    if (path) navigator.clipboard.writeText(path).then(() => say('Path copied')).catch(report);
  };
  const copyFolder = () => {
    const path = card?.path;
    if (path) navigator.clipboard.writeText(path.slice(0, path.lastIndexOf('/')) || '/').then(() => say('Folder path copied')).catch(report);
  };
  const copyImage = () =>
    preview &&
    invoke('copy_image', { id: preview.id, page: preview.page })
      .then(() => say('Image copied'))
      .catch(report);
  const trashFile = (id: number, path: string) => invoke('trash_item', { id, path });
  // The list no longer matched the files, so it is read afresh.
  const refresh = () => {
    setAgain((n) => n + 1);
    reload();
  };
  const trash = (id: number) => {
    const path = seen.current.get(id) ?? '';
    setTrashing(null);
    setViewing(false);
    setLookingNow(false);
    trashFile(id, path)
      .then(() => {
        setCards((current) => current.filter((c) => c.id !== id));
        setSelected(null);
        offerUndo([path]);
        reload();
      })
      .catch((e) => {
        report(e);
        refresh();
      });
  };
  const offerUndo = (paths: string[]) => {
    setUndo(paths);
    window.setTimeout(() => setUndo((now) => (now === paths ? null : now)), 10000);
  };
  // Press a tick circle and move over other results to pick, or unpick, all of them.
  const sweep = useRef<{ on: boolean; at: number } | null>(null);
  // Set once a drag has picked something, so letting go does not also count as a click.
  const swept = useRef(false);
  useEffect(() => {
    const end = () => {
      sweep.current = null;
      setTimeout(() => { swept.current = false; });
    };
    window.addEventListener('mouseup', end);
    window.addEventListener('blur', end);
    return () => { window.removeEventListener('mouseup', end); window.removeEventListener('blur', end); };
  }, []);
  const mark = (ids: number[], on: boolean) => {
    picking.current++;
    setBulkTrash(false);
    setChecked((now) => {
      if (on) return [...new Set([...now, ...ids])];
      const off = new Set(ids);
      return now.filter((x) => !off.has(x));
    });
  };
  // A press on a picture: nothing changes until the pointer reaches another result.
  const press = (e: React.MouseEvent, id: number) => {
    if (e.button !== 0 || e.ctrlKey || e.shiftKey) return;
    // Stops the press from starting a drag of the file; the name still drags it.
    e.preventDefault();
    swept.current = false;
    sweep.current = { on: !checked.includes(id), at: cards.findIndex((c) => c.id === id) };
  };
  const tick = (_: React.MouseEvent, id: number) => {
    sweep.current = { on: !checked.includes(id), at: cards.findIndex((c) => c.id === id) };
    mark([id], sweep.current.on);
    input.current?.focus();
  };
  const sweepOver = (_: React.MouseEvent, id: number) => {
    const at = cards.findIndex((c) => c.id === id);
    if (!sweep.current || at === sweep.current.at) return;
    swept.current = true;
    const [a, b] = [sweep.current.at, at].sort((x, y) => x - y);
    // The stretch since the last one, so a quick move skips nothing.
    mark(cards.slice(a, b + 1).map((c) => c.id), sweep.current.on);
    sweep.current.at = at;
  };
  const picks = new Set(checked);
  // Does something with the results for the words in the box: at once when they are on screen, and as soon
  // as they arrive otherwise. Never with the results of earlier words.
  const withResults = (act: (found: Card[], at: Asked) => void) => {
    if (shown.query === query) return act(cards, shown);
    setQuery(query);
    later.current = { query, act };
  };
  // Every file that matches, not only the ones loaded so far.
  const selectAll = () => withResults((list, at) => {
    const asked = ++picking.current;
    setChecked(list.map((c) => c.id));
    invoke<{ id: number; path: string; score: number | null }[]>('select_all', { query: at.query, kind: at.scope.kind, folder: at.scope.folder, sort: at.sort, mode: at.mode, partial: at.partial, lookalikes: at.lookalikes !== 'off' })
      .then((all) => {
        if (asked !== picking.current) return;
        const found = at.minScore ? all.filter((c) => c.score === null || c.score >= at.minScore) : all;
        found.forEach((c) => seen.current.set(c.id, c.path));
        setChecked(found.map((c) => c.id));
      })
      .catch(report);
  });
  // A click or leaving the window means whatever was waiting for results is no longer wanted.
  useEffect(() => {
    const drop = () => { later.current = null; };
    window.addEventListener('mousedown', drop, true);
    window.addEventListener('blur', drop);
    return () => { window.removeEventListener('mousedown', drop, true); window.removeEventListener('blur', drop); };
  }, []);
  const clearChecked = () => {
    picking.current++;
    setChecked([]);
    setBulkTrash(false);
  };
  const checkedPaths = () => checked.flatMap((id) => seen.current.get(id) ?? []);
  // Trashes the checked files one by one, and keeps going if one cannot be moved.
  const trashChecked = async () => {
    const ids = checked;
    setBulkTrash(false);
    const done: string[] = [];
    const gone = new Set<number>();
    for (const id of ids) {
      const path = seen.current.get(id) ?? '';
      try {
        await trashFile(id, path);
        gone.add(id);
        done.push(path);
      } catch (e) {
        report(e);
      }
    }
    setCards((current) => current.filter((c) => !gone.has(c.id)));
    setChecked([]);
    setSelected(null);
    if (done.length) offerUndo(done);
    if (gone.size < ids.length) refresh();
    else reload();
  };
  // Opening thousands of windows would freeze the desktop.
  const openChecked = () => (checked.length > 20 ? say('Open works for up to 20 files at a time.') : checked.forEach((id) => open(id, false)));
  // The files themselves, so Ctrl+V in a file manager pastes them.
  const copyFilesChecked = () =>
    invoke<number>('copy_files', { ids: checked })
      .then((n) => say(n === 1 ? '1 file copied. Paste it in a folder.' : `${n} files copied. Paste them in a folder.`))
      .catch(report);
  const copyNames = () => {
    const names = checkedPaths().map(fileName).join('\n');
    navigator.clipboard.writeText(names).then(() => say(`${checked.length} names copied`)).catch(report);
  };
  const copyChecked = () => {
    navigator.clipboard.writeText(checkedPaths().join('\n')).then(() => say(`${checked.length} paths copied`)).catch(report);
  };
  // Ctrl toggles one result, Shift picks the stretch from the current one.
  const click = (e: React.MouseEvent, id: number) => {
    if (swept.current) return;
    if (e.ctrlKey || e.metaKey) {
      setChecked((now) => (now.includes(id) ? now.filter((x) => x !== id) : [...new Set([...(now.length ? now : selected !== null ? [selected] : []), id])]));
      setSelected(id);
    } else if (e.shiftKey && selected !== null) {
      const [a, b] = [cards.findIndex((c) => c.id === selected), cards.findIndex((c) => c.id === id)].sort((x, y) => x - y);
      setChecked(cards.slice(a, b + 1).map((c) => c.id));
    } else {
      setChecked([]);
      setSelected(id);
    }
    input.current?.focus();
  };
  // Grouped near-identical files count too, or grouping would end the list early.
  const reached = cards.reduce((n, c) => n + 1 + c.similar, 0) + hidden >= limit;
  // The bar shown above the results while several are picked; it is the same in the list and in the grid.
  const selectionBar = checked.length > 0 && (
    <div className="flex flex-wrap items-center gap-2 px-3 py-2 bg-(--accent) text-(--on-accent) text-xs">
      <span className="font-medium">{checked.length} selected{checked.length < cards.length && ` of ${cards.length}`}</span>
      {bulkTrash ? (
        <>
          <span>Move {checked.length} files to the trash?</span>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={trashChecked}>Move</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={() => setBulkTrash(false)}>Cancel</button>
        </>
      ) : (
        <>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" title="Copy the files; paste them in a folder" onClick={copyFilesChecked}>Copy files</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={copyChecked}>Copy paths</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={copyNames}>Copy names</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={selectAll}>Select all</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={openChecked}>Open</button>
          <button className="rounded bg-white/20 px-2 py-0.5 cursor-pointer" onClick={() => setBulkTrash(true)}>Trash</button>
          <button className="ml-auto rounded px-2 py-0.5 cursor-pointer underline" onClick={clearChecked}>Clear</button>
        </>
      )}
    </div>
  );
  // Dragging one of several picked files takes them all; any other tile drags only itself.
  const dragCard = (e: React.DragEvent, card: Card) =>
    checked.length > 1 && checked.includes(card.id) ? dragFiles(e, checkedPaths()) : dragFile(e, card.path);
  const removeRoot = (path: string) => {
    setScope({ kind: scope.kind, folder: null });
    run('remove_root', { path });
  };
  const exclude = (path: string) => {
    setScope({ kind: scope.kind, folder: null });
    run('set_excluded', { path, exclude: true }).then(() => say('Folder left out. Settings can include it again.'));
  };
  const setting = (key: string, value: string) => run('set_setting', { key, value });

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
      if (dupes) return;
    if (e.key !== 'Enter') later.current = null;
    if (trashing !== null) {
      // While asking, only Enter and Escape do anything.
      e.preventDefault();
      if (e.key === 'Enter') trash(trashing);
      else if (e.key === 'Escape') setTrashing(null);
      return;
    }
    if (e.ctrlKey && e.key === ',') {
      setShowSettings((v) => !v);
      return;
    }
    // Space on an empty search box, or Ctrl+Space, is a quick look at the selected file.
    if (e.key === ' ' && (e.ctrlKey || (!query && document.activeElement === input.current)) && selected !== null && !showSettings) {
      e.preventDefault();
      setLookingNow((v) => !v);
      return;
    }
    if (showSettings) {
      if (e.key === 'Escape') setShowSettings(false);
      return;
    }
    // Typing anywhere goes to the search box, even after a clicked button has disappeared.
    if (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.metaKey && !e.altKey) input.current?.focus();
    const searchSelection = input.current?.value.slice(input.current.selectionStart ?? 0, input.current.selectionEnd ?? 0);
    // Left and Right step through the results, except where they edit text: in the search box they step
    // only at the very start or end of the typed text, and Alt+Left / Alt+Right always step.
    const field = document.activeElement as HTMLElement | null;
    const typing = !!field && (field.tagName === 'INPUT' || field.tagName === 'TEXTAREA' || field.tagName === 'SELECT' || field.isContentEditable);
    const box = input.current;
    const atStart = !!box && box.selectionStart === 0 && box.selectionEnd === 0;
    const atEnd = !!box && box.selectionStart === box.value.length && box.selectionEnd === box.value.length;
    const sideways = e.key === 'ArrowLeft' || e.key === 'ArrowRight';
    const mayStep =
      !sideways ||
      (grid && !viewing && !typing) ||
      e.altKey ||
      !typing ||
      (field === box && (stepping.current || (e.key === 'ArrowLeft' && atStart) || (e.key === 'ArrowRight' && atEnd)));
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp' || sideways) && mayStep && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      // The suggestions drop over the list; moving through results closes them so the list can be seen.
      setDropdown(false);
      stepping.current = field === box;
      const at = cards.findIndex((c) => c.id === selected);
      // In the grid, up and down move by a row.
      const tiles = grid && !viewing ? document.querySelector('[data-tiles]') : null;
      const columns = tiles ? getComputedStyle(tiles).gridTemplateColumns.split(' ').length : 1;
      const step = { ArrowUp: -columns, ArrowDown: columns, ArrowLeft: -1, ArrowRight: 1 }[e.key as 'ArrowUp'];
      const next = cards[Math.max(0, Math.min(cards.length - 1, at + step))];
      const now = performance.now();
      held.current = e.repeat || now - stepped.current < HELD_MS;
      stepped.current = now;
      if (next) setSelected(next.id);
    } else if (e.key === 'Enter' && e.target === input.current && (shown.query !== query || selected !== null)) {
      // Pressed before the results for these words are here: they are asked for now, and the first one is
      // opened when it arrives, never the one that was first for the earlier words.
      const waiting = shown.query !== query;
      const folder = e.ctrlKey;
      withResults((list) => {
        const id = waiting ? list[0]?.id : selected;
        if (id === undefined || id === null) return;
        if (waiting) setSelected(id);
        if (grid && (waiting || !viewing) && !folder) setViewing(true);
        else open(id, folder);
      });
    } else if (e.key === 'Delete' && e.ctrlKey && selected !== null) {
      e.preventDefault();
      setTrashing(selected);
    } else if (e.key === 'g' && e.ctrlKey) {
      e.preventDefault();
      setting('view', grid ? 'list' : 'grid');
    } else if (e.key === 'a' && e.ctrlKey && cards.length > 0 && (field === box || !typing)) {
      // Every matching file, with or without a search typed. Triple-click still selects the typed words.
      e.preventDefault();
      selectAll();
    } else if (e.key === 'Escape') {
      if (lookingNow) setLookingNow(false);
      else if (checked.length) clearChecked();
      else if (picked.length) setPicked([]);
      else if (viewing) setViewing(false);
      else if (query) setQuery('');
      else if (scope.kind || scope.folder) setScope({ kind: null, folder: null });
      else invoke('close_window').catch(report);
    } else if (e.key.toLowerCase() === 'v' && e.ctrlKey && !e.shiftKey && !e.altKey) {
      // Files copied in a file manager are added to the index. Anything else (text) pastes as usual, so the
      // paste is left alone and only undone if the clipboard turned out to hold files.
      const before = query;
      pasted.current = null;
      invoke<{ added: number; known: number }>('paste_files')
        .then(({ added, known }) => {
          if (added + known === 0) return;
          // Only what the paste itself put there; anything typed since is kept.
          setQuery((now) => (now === pasted.current ? before : now));
          say(added > 0
            ? `Added ${added} ${added === 1 ? 'item' : 'items'} to the index${known ? `, ${known} already there` : ''}. Reading starts in a moment.`
            : known === 1 ? 'That one is already in the index.' : `Those ${known} are already in the index.`);
        })
        .catch(report);
    } else if (e.key.toLowerCase() === 'c' && e.ctrlKey && !window.getSelection()?.toString() && !searchSelection) {
      // Otherwise the browser's own copy of nothing replaces ours.
      e.preventDefault();
      if (checked.length > 0) copyFilesChecked();
      else copy(e.shiftKey);
    }
  };

  // Listens on the window so keys work whatever has focus.
  useEffect(() => {
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  });

  const status = overview?.status;
  const saved = overview?.saved ?? [];
  const isSaved = saved.includes(query.trim());

  const previewPane =
    preview && preview.id === selected ? (
      <PreviewPane
        key={preview.id}
        preview={preview}
        words={card?.terms ?? []}
        picked={picked}
        onPick={(lines) => { setPicked(lines); setCopied(false); }}
        onPage={setPage}
        onOpen={(folder) => open(preview.id, folder)}
        onCopy={() => copy(false)}
        onCopySource={() => copy(true)}
        copied={copied}
        onCopyPath={copyPath}
        onCopyFolder={copyFolder}
        onCopyImage={copyImage}
        onTrash={() => setTrashing(preview.id)}
        onBack={grid ? () => setViewing(false) : undefined}
        result={{
          at: cards.findIndex((c) => c.id === selected),
          of: cards.length,
          step: (by) => {
            const next = cards[cards.findIndex((c) => c.id === selected) + by];
            if (next) setSelected(next.id);
          },
        }}
      />
    ) : (
      <section className="flex-1" />
    );

  const more = reached && <More key={`${settled} ${limit}`} onSeen={() => setLimit(limit * 2)} />;
  const hasFilters = tokens(query).some(isFilter);
  // Results of earlier words stay on screen, faded if the new ones take longer than a moment.
  const older = shown.query !== null && shown.query !== query ? ' opacity-60 transition-opacity delay-200' : '';
  const link = 'underline cursor-pointer text-(--accent)';
  const nothing = loading ? (
    <div className="p-3 space-y-3" aria-busy="true">
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex gap-3 animate-pulse">
          <div className="w-12 h-12 rounded-md bg-(--soft)" />
          <div className="flex-1 space-y-2 pt-1">
            <div className="h-3 w-1/2 rounded bg-(--soft)" />
            <div className="h-3 w-5/6 rounded bg-(--soft)" />
          </div>
        </div>
      ))}
    </div>
  ) : query || hasFilters || scope.kind || scope.folder ? (
    <div className="px-4 py-6 text-sm text-(--dim) space-y-2">
      <p className="text-(--ink) font-medium">No matches.</p>
      <ul className="text-xs list-disc pl-4 space-y-1.5">
        {hasFilters && (
          <li><button className={link} onClick={() => setQuery(tokens(query).filter((t) => !isFilter(t)).join(' '))}>Remove the filters</button></li>
        )}
        {(scope.kind || scope.folder) && (
          <li><button className={link} onClick={() => setScope({ kind: null, folder: null })}>Search all files</button></li>
        )}
        {counts.length > 1 && mode === 'all' && (
          <li>
            <button className={link} onClick={() => setPartial(true)}>Show files with only some of the words</button>
            {' '}or <button className={link} onClick={() => setMode('any')}>match any word</button>
          </li>
        )}
        {minScore > 0 && <li><button className={link} onClick={() => setMinScore(0)}>Show weaker matches too</button></li>}
        <li>Fewer or shorter words match more. Similar spellings are tried when there are few exact matches.</li>
      </ul>
    </div>
  ) : (
    <p className="px-4 py-6 text-sm text-(--dim)">
      {overview?.roots.length ? (status?.indexing ? 'Reading your files…' : 'No files here.') : 'Add a folder to begin: use the buttons on the left, or drop one on this window.'}
    </p>
  );

  return (
    // Clipped, not hidden: a hidden overflow can still be scrolled by bringing a result into view, and in a small
    // window that pushed the search box out of reach.
    <div className="h-screen flex flex-col overflow-clip">
      <header className="flex items-center gap-2 px-4 py-3 border-b border-(--line) bg-(--panel)">
        <div className="search relative flex-1 min-w-0 flex items-center gap-2">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2.5" strokeLinecap="round" aria-hidden="true">
          <circle cx="10" cy="10" r="6.5" />
          <path d="M15 15l5.5 5.5" />
        </svg>
        <div className="flex-1 min-w-0">
          <input
            ref={input}
            autoFocus
            aria-label="Search"
            role="combobox"
            aria-expanded={offered.length > 0}
            aria-controls="offers"
            aria-activedescendant={offer >= 0 ? `offer-${offer}` : undefined}
            placeholder={scope.folder ? `Search in ${fileName(scope.folder)}` : 'Search your documents and screenshots'}
            value={query}
            onChange={(e) => { stepping.current = false; if ((e.nativeEvent as InputEvent).inputType === 'insertFromPaste') pasted.current = e.target.value; type(e.target.value); setShowSettings(false); setDropdown(true); }}
            onClick={() => { stepping.current = false; setDropdown(true); }}
            onBlur={() => setDropdown(false)}
            onKeyDown={(e) => {
              const plain = !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey;
              if (offered.length && plain && ((e.key === 'ArrowDown' && offer < offered.length - 1) || (e.key === 'ArrowUp' && offer >= 0))) {
                // Past the last one, Down goes on to the results as usual.
                e.preventDefault();
                e.stopPropagation();
                setOffer(offer + (e.key === 'ArrowDown' ? 1 : -1));
              } else if (e.key === 'Enter' && plain && offered[offer] !== undefined) {
                e.preventDefault();
                e.stopPropagation();
                takeOffer(offered[offer]);
              } else if (e.key === 'Escape' && offered.length) {
                // One step back: the list closes, and what was typed stays.
                e.stopPropagation();
                setDropdown(false);
              } else if (e.key === 'Tab' && suggestions.length && !e.shiftKey) {
                e.preventDefault();
                setQuery(complete(query, suggestions[0]));
              } else if (e.key === 'Enter') {
                remember(query);
                setDropdown(false);
              } else if (e.key === 'Escape') {
                setDropdown(false);
              }
            }}
            className="w-full bg-transparent text-base outline-none! px-1"
          />
          {dropdown && !showSettings && (
            <Suggestions query={query} words={suggestions} items={offered} at={offer} onPick={takeOffer} />
          )}
        </div>
        </div>
        {query.trim() && (
          <button className="button" aria-pressed={isSaved} onClick={() => run('set_saved', { query: query.trim(), keep: !isSaved })}>
            {isSaved ? '★ Saved' : '☆ Save'}
          </button>
        )}
        <select aria-label="Sort by" className="button" value={sort} onChange={(e) => setSort(e.target.value)}>
          <option value="best">{query ? 'Best match' : 'Recent'}</option>
          <option value="newest">Newest</option>
          <option value="oldest">Oldest</option>
          <option value="name">Name</option>
        </select>
        <div className="flex">
          <button className={`button rounded-r-none! ${grid ? '' : 'on'}`} aria-pressed={!grid} onClick={() => setting('view', 'list')}>List</button>
          <button className={`button rounded-l-none! ${grid ? 'on' : ''}`} aria-pressed={grid} onClick={() => setting('view', 'grid')}>Grid</button>
        </div>
        <Menu label="View" stay>
          <MenuItem on={group} onClick={() => setting('group', String(!group))}>Fold near-identical pictures into one</MenuItem>
          <MenuItem on={lookalikes !== 'off'} onClick={() => setLookalikes(lookalikes === 'off' ? 'on' : 'off')}>Include pictures that look like the words</MenuItem>
          <div className="border-t border-(--line) mt-1 pt-1 flex flex-col">
            {grid ? (
              <label className="flex items-center gap-2 px-3 py-1.5 text-xs">
                Picture size
                <input type="range" min={140} max={360} step={10} value={tile} onChange={(e) => setTile(Number(e.target.value))} className="flex-1 accent-(--accent)" />
              </label>
            ) : (
              [['compact', 'Small results'], ['comfortable', 'Medium results'], ['large', 'Large results']].map(([id, label]) => (
                <MenuItem key={id} on={density === id} onClick={() => setDensity(id)}>{label}</MenuItem>
              ))
            )}
          </div>
        </Menu>
        <button className={`button ${showSettings ? 'on' : ''}`} aria-pressed={showSettings} onClick={() => setShowSettings((v) => !v)}>⚙ Settings</button>
      </header>

      {(error || status?.problem) && (
        <div role="alert" className="flex gap-3 px-4 py-2 text-xs text-red-600 border-b border-(--line)">
          <span className="flex-1">{error || status?.problem}</span>
          {error && <button className="cursor-pointer" onClick={() => setError('')}>Dismiss</button>}
        </div>
      )}

      <div className="flex-1 flex min-h-0">
        {overview && !showSettings && (
          <Sidebar
            onDupes={() => setDupes(true)}
            overview={overview}
            scope={scope}
            onScope={setScope}
            onAdd={pick}
            onAddPath={(path) => add([path])}
            onExclude={exclude}
            onRemoveRoot={removeRoot}
            onOpenFolder={(path) => invoke('open_path', { path }).catch(report)}
          />
        )}

        {showSettings && overview ? (
          <Settings
            overview={overview}
            version={version}
            onClose={() => setShowSettings(false)}
            onSetting={setting}
            onAutostart={(on) => run('set_autostart', { on })}
            onAdd={pick}
            onRemoveRoot={removeRoot}
            onRestore={(path) => run('set_excluded', { path, exclude: false })}
            onIncludeProject={(path, include) => run('include_project', { path, include })}
            onRescan={(reread, clear) => run('rescan', { reread, clear }).then(() => say('Reading started'))}
            onOpenData={() => invoke('open_path', { path: overview.data_dir }).catch(report)}
          />
        ) : (
          <div className="flex-1 min-w-0 flex flex-col">
            <div className="flex flex-wrap items-center gap-1.5 px-3 py-2 border-b border-(--line) text-xs">
              {saved.map((text) => (
                <span key={text} className="flex items-center rounded-full bg-(--soft) border border-(--line)">
                  <button className="pl-3 pr-1 py-0.5 cursor-pointer" onClick={() => setQuery(text)}>★ {text}</button>
                  <button className="pr-2 pl-1 py-0.5 cursor-pointer text-(--dim)" aria-label={`Remove saved search ${text}`} onClick={() => run('set_saved', { query: text, keep: false })}>×</button>
                </span>
              ))}
              <FilterBar query={query} onChange={(next, stay) => { setQuery(next); if (!stay) input.current?.focus(); }} />
              {scope.folder && (
                <button className="on rounded-full px-2.5 py-0.5 cursor-pointer" onClick={() => setScope({ ...scope, folder: null })}>
                  {tilde(scope.folder)} ×
                </button>
              )}
              <span className="ml-auto flex items-center gap-2 text-(--dim)">
                {(scored || minScore > 0) && (
                  <span className="flex items-center gap-1">
                    Relevance
                    <span className="flex rounded-md overflow-hidden border border-(--line)">
                      {[[0, 'Any'], [40, 'Good'], [70, 'Strong']].map(([value, label]) => (
                        <button key={value} title={value ? `${value}% or more of the best result` : 'Show everything'} aria-pressed={minScore === value} onClick={() => setMinScore(Number(value))} className={`px-2 py-0.5 cursor-pointer ${minScore === value ? 'on' : ''}`}>{label}</button>
                      ))}
                    </span>
                    {hidden > 0 && (
                      <button className="underline cursor-pointer text-(--accent)" onClick={() => setMinScore(0)}>
                        {hidden} weaker {hidden === 1 ? 'match' : 'matches'} hidden · show
                      </button>
                    )}
                  </span>
                )}
              </span>
              {cards.length > 1 && checked.length === 0 && (
                <button className="underline cursor-pointer" title="Select every matching file (Ctrl+A)" onClick={selectAll}>Select all</button>
              )}
              <span className="text-(--dim) whitespace-nowrap">{cards.length}{reached ? '+' : ''} shown{took !== null && ` · ${took} ms`}</span>
            </div>

            {counts.length > 0 && (
              <div className="flex flex-wrap items-center gap-2 px-3 py-2 border-b border-(--line) text-xs">
                {counts.map((c, i) => (
                  <span key={c.word} className="flex items-center rounded-full border pl-2.5 pr-1 py-0.5 gap-1.5" style={{ borderColor: `var(--m${i % 5})` }}>
                    <span className="font-medium">{c.word.includes(' ') ? `"${c.word}"` : c.word}</span>
                    <span className={`tabular-nums ${c.files === 0 ? "text-red-600 font-semibold" : "text-(--dim)"}`} title={c.files === 0 ? "No file contains this word" : undefined}>{c.files}</span>
                    <button className="cursor-pointer text-(--dim) hover:text-(--accent) px-1" aria-label={`Remove ${c.word}`} onClick={() => dropWord(c.word)}>×</button>
                  </span>
                ))}
                {counts.length > 1 && (
                  <>
                    <span className="flex rounded-md overflow-hidden border border-(--line)" title="How the words combine">
                      {[['all', 'All words'], ['any', 'Any word'], ['phrase', 'Exact phrase']].map(([id, label]) => (
                        <button key={id} aria-pressed={mode === id} onClick={() => setMode(id)} className={`px-2 py-0.5 cursor-pointer ${mode === id ? 'on' : ''}`}>{label}</button>
                      ))}
                    </span>
                    <span className="text-(--dim)">
                      {mode === 'all' ? `${cards.length}${reached ? '+' : ''} files have all the words` : mode === 'any' ? 'files with any of the words' : 'files with the words in this order'}
                    </span>
                    {mode === 'all' && (
                      <button className={`underline cursor-pointer ${partial ? 'text-(--accent)' : 'text-(--dim)'}`} onClick={() => setPartial(!partial)}>
                        {partial ? 'Hide files with only some' : 'Also show files with only some of the words'}
                      </button>
                    )}
                  </>
                )}
              </div>
            )}

            {!query && !hasFilters && !scope.kind && !scope.folder && files > 0 && <Home files={files} onQuery={(q) => { setQuery(q); input.current?.focus(); }} />}

            {!query && tipSeen < 1 && cards.length > 0 && (
              <div className="flex items-center gap-3 px-3 py-1.5 border-b border-(--line) bg-(--soft) text-xs">
                <span className="flex-1">
                  Tip: several words must all match. Use "quotes" for a phrase, -word to leave one out, and the Filters above to narrow by date, type or size. Ctrl+G switches to a grid.
                </span>
                <button className="cursor-pointer text-(--dim) hover:text-(--accent)" onClick={() => setTipSeen(1)}>Got it</button>
              </div>
            )}

            <main className="flex-1 flex min-h-0">
              {grid && !viewing ? (
                <div className={`flex-1 overflow-auto flex flex-col${older}`}>
                  {selectionBar && <div className="sticky top-0 z-20">{selectionBar}</div>}
                  {cards.length === 0 ? nothing : <Grid onPress={press} onTick={tick} onSweep={sweepOver} size={tile} cards={cards} selected={selected} checked={checked} onPick={click} onDragCard={dragCard} onView={(id) => { setSelected(id); setViewing(true); }} />}
                  {more}
                </div>
              ) : (
                <>
                  {!grid && (
                    <>
                    <ul className={`shrink-0 overflow-auto flex flex-col ${checked.length ? 'selecting' : ''}${older}`} style={{ width: listWidth }}>
                      {selectionBar && <li className="sticky top-0 z-20">{selectionBar}</li>}
                      {cards.map((item, at) => (
                        <li key={item.id} className="row relative border-b border-(--line)/60" onMouseEnter={(e) => sweepOver(e, item.id)}>
                          {sort !== 'best' && item.via === 'looks like it' && cards[at - 1]?.via !== 'looks like it' && (
                            <div className="px-3 py-1.5 text-[11px] font-semibold uppercase tracking-wide text-(--dim) bg-(--soft)">
                              Pictures that look like your words
                            </div>
                          )}
                          <button
                            data-selected={item.id === selected}
                            aria-pressed={picks.has(item.id)}
                            draggable
                            onDragStart={(e) => dragCard(e, item)}
                            onClick={(e) => click(e, item.id)}
                            onDoubleClick={() => open(item.id, false)}
                            className={`w-full flex flex-col gap-2 text-left px-3 ${SIZES[density]?.pad ?? SIZES.comfortable.pad} border-l-3 cursor-pointer ${picks.has(item.id) ? 'border-(--accent) bg-(--accent)/15' : item.id === selected ? 'border-(--accent) bg-(--soft)' : 'border-transparent hover:bg-(--soft)'}`}
                          >
                            <div className="flex gap-3 w-full">
                              <div onMouseDown={(e) => press(e, item.id)} className={`${SIZES[density]?.thumb ?? SIZES.comfortable.thumb} shrink-0 rounded-md overflow-hidden bg-(--soft) border border-(--line) flex items-center justify-center text-[10px] font-semibold text-(--dim)`}>
                                {item.thumb ? <img src={item.thumb} alt="" className="w-full h-full object-contain" /> : BADGE[item.kind]}
                              </div>
                              <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-2">
                                  <span className={`truncate flex-1 font-medium ${SIZES[density]?.name ?? 'text-sm'}`}><Highlight text={fileName(item.path)} words={item.terms} /></span>
                                  {item.score !== null && item.score >= 70 && <span className={`shrink-0 rounded-full px-1.5 text-[11px] font-semibold ${item.score >= 90 ? 'bg-(--accent) text-(--on-accent)' : 'border border-(--accent) text-(--accent)'}`}>{item.score >= 90 ? 'Best pick' : 'Strong'}</span>}
                                  {item.score !== null && <span title="Match, compared with the best result" className="shrink-0 rounded-full border border-(--line) bg-(--soft) px-1.5 text-[11px] tabular-nums">{item.score}%</span>}
                                </div>
                                <div className={`text-(--dim) ${SIZES[density]?.snippet ?? SIZES.comfortable.snippet}`}><Highlight text={item.snippet} words={item.terms} /></div>
                                {item.counts.length > 0 && (
                                  <div className="truncate text-[11px] text-(--dim)">
                                    {item.counts.map(([word, n]) => `${word} ×${n}`).join(' · ')}
                                    {item.matched < item.total && ` · ${item.matched} of ${item.total} words`}
                                  </div>
                                )}
                                {item.similar > 0 && <div className="truncate text-[11px] text-(--accent)">+{item.similar} near-identical</div>}
                                {item.via && <div className="truncate text-[11px] text-(--accent)">{item.via === 'looks like it' ? 'Looks like your words' : `${item.sense ? 'by meaning' : 'similar word'}: ${item.via}`}</div>}
                                <div title={folderName(item.path)} className="truncate text-[11px] text-(--dim)">{shortDate(item.modified)} · {shortFolder(item.path)}</div>
                              </div>
                            </div>
                            {density !== 'compact' && item.kind !== 'text' && (
                              <MatchCrop card={item} className={SIZES[density]?.crop ?? SIZES.comfortable.crop} />
                            )}
                          </button>
                          <Tick on={picks.has(item.id)} className="top-1.5 left-1.5" onTick={(e) => tick(e, item.id)} />
                        </li>
                      ))}
                      {cards.length === 0 && <li>{nothing}</li>}
                      {more && <li className="flex justify-center">{more}</li>}
                    </ul>
                    <div
                      role="separator"
                      aria-label="Resize the list"
                      className="w-1.5 -mx-0.5 shrink-0 cursor-col-resize border-r border-(--line) hover:bg-(--accent)/40 z-10"
                      onPointerDown={(e) => {
                        e.preventDefault();
                        const start = { x: e.clientX, width: listWidth };
                        const move = (ev: PointerEvent) => setListWidth(Math.round(Math.min(720, Math.max(240, start.width + ev.clientX - start.x))));
                        const stop = () => {
                          window.removeEventListener('pointermove', move);
                          window.removeEventListener('pointerup', stop);
                        };
                        window.addEventListener('pointermove', move);
                        window.addEventListener('pointerup', stop);
                      }}
                    />
                    </>
                  )}
                  {previewPane}
                </>
              )}
            </main>
          </div>
        )}
      </div>

      <footer className="flex items-center gap-3 px-4 py-1.5 border-t border-(--line) text-[11px] text-(--dim)">
        {status?.paused ? (
          <span className="text-(--accent) truncate">{pausedText(status)}</span>
        ) : status?.state === 'looking' && status.secs >= 3 ? (
          <span>Looking through your folders for new and changed files… {status.secs} s</span>
        ) : status?.state === 'pictures' && status.pictures_waiting > 0 ? (
          <span>Learning what {status.pictures_waiting} {status.pictures_waiting === 1 ? 'picture shows' : 'pictures show'}…</span>
        ) : status?.indexing && status.total > 0 ? (
          <>
            <div className="w-28 h-1 rounded bg-(--line) overflow-hidden">
              <div className="h-full bg-(--accent)" style={{ width: `${(status.done / status.total) * 100}%` }} />
            </div>
            <span className="truncate">Reading {status.done + 1} of {status.total}: {status.current}{status.eta !== null && ` · ${duration(status.eta)} left`}</span>
            {status.secs >= 10 && (
              <span className="text-(--accent) whitespace-nowrap" title="A file that takes longer than this is skipped, so one bad file cannot block the rest.">
                this file: {status.secs} s (skipped after {status.limit_secs} s)
              </span>
            )}
            {status.slow_skipped > 0 && <span className="whitespace-nowrap">{status.slow_skipped} too slow to read in full</span>}
          </>
        ) : (
          <span>
            {files} {files === 1 ? 'file' : 'files'} indexed
            {!!overview?.counts.failed && ` · ${overview.counts.failed} could not be read`}
            {slowNote(overview?.counts.slow ?? 0)}
          </span>
        )}
        {overview && overview.roots.length > 0 && !status?.paused && (
          <button
            className="cursor-pointer hover:text-(--accent)"
            title="Look for new, changed and removed files in your folders right now"
            disabled={status?.indexing}
            onClick={() => run('rescan', { reread: false, clear: false }).then(() => say('Looking for new files…'))}
          >
            ⟳ Scan now
          </button>
        )}
        {overview && (!status?.paused || status.user_paused) && (
          <button className="cursor-pointer hover:text-(--accent)" onClick={() => setting('paused', String(!status?.paused))}>
            {status?.paused ? '▶ Resume' : '❚❚ Pause'}
          </button>
        )}
        {status?.temp != null && (
          <span className="tabular-nums whitespace-nowrap" title={`Reading pauses above ${status.max_temp} °C, or when the processor is more than ${status.max_load}% in use`}>
            CPU {Math.round(status.temp)} °C (pauses above {status.max_temp} °C){status.load != null && ` · use ${Math.round(status.load)}% (pauses above ${status.max_load}%)`}
          </span>
        )}
        {notice && <span className="text-(--ink)">{notice}</span>}
        {undo && (
          <span className="text-(--ink)">
            {undo.length === 1 ? 'Moved to the trash.' : `Moved ${undo.length} files to the trash.`}{' '}
            <button
              className="underline cursor-pointer text-(--accent)"
              onClick={() => invoke<string[]>('undo_trash', { paths: undo }).then((left) => {
                setUndo(null);
                const back = undo.length - left.length;
                if (back > 0) say(back === 1 ? 'Put back. It will show in the results in a moment.' : `Put ${back} files back. They will show in the results in a moment.`);
                if (left.length > 0) report(`Could not put back ${left.length === 1 ? tilde(left[0]!) : `${left.length} files`}. Look in your Trash folder.`);
                reload();
              }).catch(report)}
            >
              Undo
            </button>
          </span>
        )}
        <span className="ml-auto whitespace-nowrap">Ctrl+G grid · Ctrl+, settings{version && ` · ${version}`}</span>
      </footer>

      {lookingNow && selected !== null && (
        <div className="fixed inset-0 z-30 bg-black/50 flex items-center justify-center p-6" role="dialog" aria-label="Quick look" onClick={() => setLookingNow(false)}>
          <div className="w-full h-full max-w-5xl rounded-xl overflow-hidden border border-(--line) bg-(--panel) flex flex-col" onClick={(e) => e.stopPropagation()}>
            <div className="flex-1 min-h-0 flex">{previewPane}</div>
            <div className="px-4 py-1.5 border-t border-(--line) text-[11px] text-(--dim)">Space or Esc closes</div>
          </div>
        </div>
      )}

      {trashing !== null && (
        <div className="fixed inset-0 bg-black/40 flex items-center justify-center" role="dialog" aria-label="Move to trash">
          <div className="bg-(--panel) border border-(--line) rounded-xl p-5 max-w-sm text-sm space-y-3">
            <p className="font-semibold">Move this file to the trash?</p>
            <p className="text-xs text-(--dim) break-all">{tilde(seen.current.get(trashing) ?? '')}</p>
            <div className="flex justify-end gap-2">
              <button className="button" onClick={() => setTrashing(null)}>Cancel</button>
              <button className="button primary" onClick={() => trash(trashing)}>Move to trash</button>
            </div>
          </div>
        </div>
      )}

      {dragging && (
        <div className="fixed inset-3 rounded-2xl border-2 border-dashed border-(--accent) bg-(--bg)/90 flex items-center justify-center text-lg font-medium pointer-events-none">
          Drop to add
        </div>
      )}
      {dupes && (
        <Dupes
          onClose={() => { setDupes(false); reload(); }}
          trash={async (files) => {
            const gone: number[] = [];
            const paths: string[] = [];
            for (const file of files) {
              try {
                await trashFile(file.id, file.path);
                gone.push(file.id);
                paths.push(file.path);
              } catch (e) {
                report(e);
              }
            }
            if (paths.length) offerUndo(paths);
            if (gone.length < files.length) refresh();
            return gone;
          }}
        />
      )}
    </div>
  );
}

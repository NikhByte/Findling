import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import { bytes, fileName, shortDate } from './api';

type Copy = { id: number; path: string; size: number; modified: number };
type Group = { exact: boolean; same_folder: boolean; files: Copy[] };

const STEP = 30;
const PICTURE = /\.(png|jpe?g|webp|gif|bmp|heic|tiff?)$/i;
const parent = (path: string) => path.slice(0, path.lastIndexOf('/'));
// Without the part every path on a phone starts with.
const short = (folder: string) => folder.replace(/^\/storage\/emulated\/\d+\/?/, '').split('/').slice(-3).join('/') || 'Main storage';
const folderOf = (path: string) => short(parent(path));

function Picture({ file }: { file: Copy }) {
  const box = useRef<HTMLDivElement>(null);
  const [source, setSource] = useState('');
  useEffect(() => {
    const watcher = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      watcher.disconnect();
      invoke<string>('thumbnail', { id: file.id }).then(setSource).catch(() => {});
    }, { rootMargin: '400px' });
    watcher.observe(box.current!);
    return () => watcher.disconnect();
  }, [file.id]);
  return (
    <div ref={box} className="aspect-square w-full overflow-hidden bg-(--soft) flex items-center justify-center text-[11px] text-(--dim)">
      {source ? <img src={source} alt="" className="w-full h-full object-contain" /> : fileName(file.path).split('.').pop()}
    </div>
  );
}

interface Props {
  onClose: () => void;
  /** Moves the files to the trash and answers with the ids that went. */
  trash: (files: Copy[]) => Promise<number[]>;
}

/** Every file that is there more than once, to pick the spare ones and move them to the trash. */
export function Dupes({ onClose, trash }: Props) {
  const [groups, setGroups] = useState<Group[] | null>(null);
  const [problem, setProblem] = useState('');
  const [picked, setPicked] = useState<ReadonlySet<number>>(new Set());
  const [shown, setShown] = useState(STEP);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  // Sets of photos only, unless everything is asked for.
  const [photos, setPhotos] = useState(true);
  // The one file whose Delete was pressed and waits for a second press.
  const [deleting, setDeleting] = useState<number | null>(null);

  useEffect(() => {
    invoke<Group[]>('duplicates').then(setGroups).catch((e) => setProblem(String(e)));
  }, []);

  const toggle = (id: number) => {
    setAsking(false);
    setPicked((now) => {
      const next = new Set(now);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  };
  // Only exact copies are picked for you, and the oldest of each stays.
  const pickSpare = () => {
    setAsking(false);
    setPicked(new Set(listed.filter((g) => g.exact).flatMap((g) => g.files.slice(1).map((f) => f.id))));
  };
  const listed = (groups ?? []).filter((g) => !photos || g.files.every((f) => PICTURE.test(f.path)));
  // One file of the set stays and the rest are selected. Files come oldest first, so without a folder the oldest stays.
  const keepOne = (g: Group, folder?: string) => {
    const kept = g.files.find((f) => parent(f.path) === folder) ?? g.files[0]!;
    setAsking(false);
    setPicked((now) => {
      const next = new Set(now);
      g.files.forEach((f) => next.add(f.id));
      next.delete(kept.id);
      return next;
    });
  };
  const unpick = (g: Group) => {
    setAsking(false);
    setPicked((now) => {
      const next = new Set(now);
      g.files.forEach((f) => next.delete(f.id));
      return next;
    });
  };
  // By id, as a file can be in a set of exact copies and in one of look-alikes too.
  const chosen = [...new Map((groups ?? []).flatMap((g) => g.files).filter((f) => picked.has(f.id)).map((f) => [f.id, f])).values()];
  const emptied = (groups ?? []).filter((g) => g.files.every((f) => picked.has(f.id))).length;
  const remove = async (files: Copy[]) => {
    setBusy(true);
    setAsking(false);
    setDeleting(null);
    try {
      const gone = new Set(await trash(files));
      setGroups((now) => (now ?? []).map((g) => ({ ...g, files: g.files.filter((f) => !gone.has(f.id)) })).filter((g) => g.files.length > 1));
      setPicked((now) => new Set([...now].filter((id) => !gone.has(id))));
      if (gone.size < files.length) {
        setProblem(`${files.length - gone.size} ${files.length - gone.size === 1 ? 'file' : 'files'} could not be moved to the trash. The list has been read again.`);
        // Something changed since it was made, so it is made afresh with nothing selected.
        setPicked(new Set());
        setGroups(await invoke<Group[]>('duplicates'));
      }
    } catch (e) {
      setProblem(String(e));
    }
    setBusy(false);
  };

  // Escape takes one step back: first out of a question, then out of the window.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || busy) return;
      e.preventDefault();
      if (asking || deleting !== null) {
        setAsking(false);
        setDeleting(null);
      } else onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const exact = listed.filter((g) => g.exact);
  const spare = exact.reduce((n, g) => n + g.files.length - 1, 0);

  return (
    <div role="dialog" aria-label="Similar photos and duplicates" className="fixed inset-0 z-30 flex flex-col bg-(--bg) text-(--ink)" style={{ paddingTop: 'var(--top, 0px)', paddingBottom: 'var(--bottom, 0px)' }}>
      <div className="flex flex-wrap items-center gap-2 p-3 border-b border-(--line)">
        <h1 className="m-0 mr-auto w-full sm:w-auto text-base font-semibold">Similar photos and duplicates</h1>
        {[true, false].map((only) => (
          <button key={String(only)} className={`button ${photos === only ? 'on' : ''}`} aria-pressed={photos === only} onClick={() => { setPhotos(only); setShown(STEP); setPicked(new Set()); setAsking(false); setDeleting(null); }}>{only ? 'Photos' : 'All files'}</button>
        ))}
        {spare > 0 && <button className="button" disabled={busy} onClick={pickSpare}>Select {spare.toLocaleString()} spare exact copies</button>}
        {picked.size > 0 && <button className="button" disabled={busy} onClick={() => { setPicked(new Set()); setAsking(false); }}>Unselect all</button>}
        {picked.size > 0 && !asking && <button className="button" disabled={busy} onClick={() => setAsking(true)}>Move {picked.size.toLocaleString()} to trash, {bytes(chosen.reduce((sum, f) => sum + f.size, 0))}</button>}
        {asking && <button className="button primary" onClick={() => remove(chosen)}>Yes, trash {picked.size.toLocaleString()} {picked.size === 1 ? 'file' : 'files'}</button>}
        {asking && <button className="button" onClick={() => setAsking(false)}>Cancel</button>}
        <button className="button" onClick={onClose}>Close</button>
      </div>
      {asking && emptied > 0 && <p className="m-0 px-3 py-2 text-sm text-red-600">In {emptied.toLocaleString()} {emptied === 1 ? 'group' : 'groups'} every copy is selected, so none of it would be left.</p>}
      {problem && <p className="m-0 px-3 py-2 text-sm text-red-600">{problem}</p>}
      <div className="flex-1 overflow-auto p-3 space-y-5">
        {groups === null && !problem && <p className="text-(--dim)">Comparing your files…</p>}
        {groups && listed.length === 0 && <p className="text-(--dim)">{photos ? 'No similar photos found.' : 'No duplicates found.'}</p>}
        {listed.length > 0 && (
          <p className="m-0 text-sm text-(--dim)">
            {exact.length.toLocaleString()} {exact.length === 1 ? 'set' : 'sets'} of exact copies and {(listed.length - exact.length).toLocaleString()} {listed.length - exact.length === 1 ? 'set' : 'sets'} of look-alike pictures. Tap a file to select it. Check look-alikes before you delete any.
          </p>
        )}
        {listed.slice(0, shown).map((g) => {
          const folders = [...new Set(g.files.map((f) => parent(f.path)))];
          // The one file left unselected in a set where all the others are selected.
          const left = g.files.filter((f) => !picked.has(f.id));
          const kept = left.length === 1 ? left[0]! : null;
          return (
          <section key={`${g.exact}-${g.files[0]!.id}`} style={{ contentVisibility: 'auto', containIntrinsicSize: 'auto 200px' }}>
            <h2 className="m-0 mb-1 py-1 text-sm font-semibold sticky -top-3 z-10 bg-(--bg)">
              {g.files.length} {g.exact ? 'exact copies' : 'look alike'} · {g.same_folder ? 'same folder' : 'different folders'} · {bytes(g.files[0]!.size)} each{g.exact ? '' : ' (about)'}
            </h2>
            <div className="flex flex-wrap items-center gap-2 mb-2 text-sm">
              <button className="button" disabled={busy} onClick={() => (kept ? unpick(g) : keepOne(g))}>{kept ? 'Undo selection' : 'Keep oldest, select rest'}</button>
              {folders.length > 1 && (
                <select aria-label="Keep the copy in this folder, select the rest" className="button max-w-full" disabled={busy} value={kept ? parent(kept.path) : ''} onChange={(e) => e.target.value && keepOne(g, e.target.value)}>
                  <option value="">Keep the one in folder…</option>
                  {folders.map((folder) => <option key={folder} value={folder}>{short(folder)}</option>)}
                </select>
              )}
            </div>
            <ul className="m-0 p-0 list-none grid gap-2" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(110px, 1fr))' }}>
              {g.files.map((f) => (
                <li key={f.id}>
                  <button aria-pressed={picked.has(f.id)} title={f.path} onClick={() => toggle(f.id)} className={`w-full text-left rounded-lg overflow-hidden border-2 cursor-pointer ${picked.has(f.id) ? 'border-(--accent) bg-(--accent)/20' : 'border-(--line)'}`}>
                    <Picture file={f} />
                    <span className="block px-1.5 py-1 text-[11px] leading-4">
                      {kept?.id === f.id && <span className="block font-semibold text-(--accent)">Keeping this one</span>}
                      <span className="block truncate font-medium">{picked.has(f.id) ? '✓ ' : ''}{fileName(f.path)}</span>
                      <span className="block truncate text-(--dim)">{folderOf(f.path)}</span>
                      <span className="block truncate text-(--dim)">{shortDate(f.modified)}</span>
                      {!g.exact && <span className="block">Look alike, check first</span>}
                    </span>
                  </button>
                  <button className={`button w-full mt-1 ${deleting === f.id ? 'primary' : ''}`} disabled={busy} onClick={() => (deleting === f.id ? remove([f]) : setDeleting(f.id))}>
                    {deleting === f.id ? 'Yes, delete' : 'Delete'}
                  </button>
                </li>
              ))}
            </ul>
          </section>
          );
        })}
        {listed.length > shown && <button className="button" onClick={() => setShown((n) => n + STEP)}>Show more ({(listed.length - shown).toLocaleString()} left)</button>}
      </div>
    </div>
  );
}

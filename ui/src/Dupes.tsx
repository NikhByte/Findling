import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import { bytes, fileName } from './api';

type Copy = { id: number; path: string; size: number; modified: number };
type Group = { exact: boolean; same_folder: boolean; files: Copy[] };

const STEP = 30;
const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/')).split('/').slice(-3).join('/');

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
    setPicked(new Set((groups ?? []).filter((g) => g.exact).flatMap((g) => g.files.slice(1).map((f) => f.id))));
  };
  const all = (groups ?? []).flatMap((g) => g.files);
  const chosen = all.filter((f) => picked.has(f.id));
  const emptied = (groups ?? []).filter((g) => g.files.every((f) => picked.has(f.id))).length;
  const remove = async () => {
    setBusy(true);
    setAsking(false);
    try {
      const gone = new Set(await trash(chosen));
      setGroups((now) => (now ?? []).map((g) => ({ ...g, files: g.files.filter((f) => !gone.has(f.id)) })).filter((g) => g.files.length > 1));
      setPicked(new Set());
      if (gone.size < chosen.length) setProblem(`${chosen.length - gone.size} files could not be moved to the trash.`);
    } catch (e) {
      setProblem(String(e));
    }
    setBusy(false);
  };

  const exact = (groups ?? []).filter((g) => g.exact);
  const spare = exact.reduce((n, g) => n + g.files.length - 1, 0);

  return (
    <div role="dialog" aria-label="Duplicates" className="fixed inset-0 z-30 flex flex-col bg-(--bg) text-(--ink)" style={{ paddingTop: 'var(--top, 0px)', paddingBottom: 'var(--bottom, 0px)' }}>
      <div className="flex flex-wrap items-center gap-2 p-3 border-b border-(--line)">
        <h1 className="m-0 mr-auto text-base font-semibold">Duplicates</h1>
        {spare > 0 && <button className="button" disabled={busy} onClick={pickSpare}>Select {spare.toLocaleString()} spare exact copies</button>}
        {picked.size > 0 && <button className="button" disabled={busy} onClick={() => setPicked(new Set())}>Unselect all</button>}
        {picked.size > 0 && !asking && <button className="button on" disabled={busy} onClick={() => setAsking(true)}>Move {picked.size.toLocaleString()} to trash</button>}
        {asking && <button className="button on" onClick={remove}>Yes, trash {picked.size.toLocaleString()} files</button>}
        <button className="button" onClick={onClose}>Close</button>
      </div>
      {asking && emptied > 0 && <p className="m-0 px-3 py-2 text-sm text-red-600">In {emptied.toLocaleString()} {emptied === 1 ? 'group' : 'groups'} every copy is selected, so none of it would be left.</p>}
      {problem && <p className="m-0 px-3 py-2 text-sm text-red-600">{problem}</p>}
      <div className="flex-1 overflow-auto p-3 space-y-5">
        {groups === null && !problem && <p className="text-(--dim)">Comparing your files…</p>}
        {groups?.length === 0 && <p className="text-(--dim)">No duplicates found.</p>}
        {groups && groups.length > 0 && (
          <p className="m-0 text-sm text-(--dim)">
            {exact.length.toLocaleString()} sets of exact copies and {(groups.length - exact.length).toLocaleString()} sets of look-alike pictures. Tap a file to select it. Check look-alikes before you delete any.
          </p>
        )}
        {groups?.slice(0, shown).map((g) => (
          <section key={`${g.exact}-${g.files[0]!.id}`} style={{ contentVisibility: 'auto', containIntrinsicSize: 'auto 200px' }}>
            <h2 className="m-0 mb-2 text-sm font-semibold">
              {g.files.length} {g.exact ? 'exact copies' : 'look alike'} · {g.same_folder ? 'same folder' : 'different folders'} · {bytes(g.files[0]!.size)} each{g.exact ? '' : ' (about)'}
            </h2>
            <ul className="m-0 p-0 list-none grid gap-2" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(110px, 1fr))' }}>
              {g.files.map((f) => (
                <li key={f.id}>
                  <button aria-pressed={picked.has(f.id)} title={f.path} onClick={() => toggle(f.id)} className={`w-full text-left rounded-lg overflow-hidden border-2 cursor-pointer ${picked.has(f.id) ? 'border-(--accent) bg-(--accent)/20' : 'border-(--line)'}`}>
                    <Picture file={f} />
                    <span className="block px-1.5 py-1 text-[11px] leading-4">
                      <span className="block truncate font-medium">{picked.has(f.id) ? '✓ ' : ''}{fileName(f.path)}</span>
                      <span className="block truncate text-(--dim)">{folderOf(f.path)}</span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        ))}
        {groups && groups.length > shown && <button className="button" onClick={() => setShown((n) => n + STEP)}>Show more ({(groups.length - shown).toLocaleString()} left)</button>}
      </div>
    </div>
  );
}

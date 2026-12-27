import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

interface Collection { label: string; query: string; album: boolean; count: number }

// Kept between visits, so coming back to the home band draws them at once.
let kept: Collection[] = [];
let askedAt = 0;

const month = (key: string) => {
  const [year, m] = key.split('-').map(Number);
  return new Date(year, m - 1, 1).toLocaleDateString(undefined, { month: 'short', year: 'numeric' });
};

/** The band shown before anything is typed: categories, the user's own folders, and a timeline by month. */
export function Home({ files, onQuery }: { files: number; onQuery: (query: string) => void }) {
  const [months, setMonths] = useState<[string, number][]>([]);
  const [collections, setCollections] = useState<Collection[]>(kept);

  useEffect(() => {
    let stale = false;
    invoke<[string, number][]>('timeline')
      .then((found) => !stale && setMonths(found))
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [files]);

  // Counting these looks at many texts, so while files are being read it is done only now and then.
  useEffect(() => {
    const timer = window.setTimeout(() => {
      askedAt = Date.now();
      invoke<Collection[]>('collections').then((found) => { kept = found; setCollections(found); }).catch(() => {});
    }, askedAt ? Math.max(0, askedAt + 15_000 - Date.now()) : 0);
    return () => window.clearTimeout(timer);
  }, [files]);

  const chip = 'rounded-full border border-(--line) bg-(--panel) px-2.5 py-0.5 cursor-pointer hover:border-(--accent) whitespace-nowrap';
  return (
    <div className="px-3 py-2 border-b border-(--line) text-xs space-y-2" aria-label="Home">
      {[['Categories', false], ['Folders', true]].map(([title, album]) => {
        const shown = collections.filter((c) => c.album === album);
        return shown.length > 0 && (
          <div key={String(title)} className="flex items-start gap-1.5">
            <span className="text-(--dim) w-16 shrink-0 py-0.5">{title}</span>
            <div className="flex flex-wrap gap-1.5">
              {shown.map((c) => (
                <button key={c.query} className={chip} onClick={() => onQuery(c.query)}>
                  {c.label} <span className="text-(--dim) tabular-nums">{c.count.toLocaleString()}</span>
                </button>
              ))}
            </div>
          </div>
        );
      })}
      {months.length > 0 && (
        <div className="flex items-center gap-1.5">
          <span className="text-(--dim) w-16 shrink-0">Timeline</span>
          <div className="flex gap-1.5 overflow-x-auto pb-0.5">
            {months.map(([key, n]) => (
              <button key={key} className={chip} onClick={() => onQuery(`date:${key}`)} title={`${n} files changed in ${month(key)}`}>
                {month(key)} <span className="text-(--dim) tabular-nums">{n}</span>
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

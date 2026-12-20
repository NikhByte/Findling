import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

const COLLECTIONS: [string, string][] = [
  ['Receipts', 'receipt OR invoice OR payment OR order'],
  ['Tickets', 'ticket OR boarding OR booking OR reservation'],
  ['Chats', 'chat OR message OR whatsapp OR telegram'],
  ['Documents', 'type:pdf'],
  ['Screenshots', 'type:image'],
];

const month = (key: string) => {
  const [year, m] = key.split('-').map(Number);
  return new Date(year, m - 1, 1).toLocaleDateString(undefined, { month: 'short', year: 'numeric' });
};

/** The band shown before anything is typed: smart collections, and a timeline by month. */
export function Home({ files, onQuery }: { files: number; onQuery: (query: string) => void }) {
  const [months, setMonths] = useState<[string, number][]>([]);

  useEffect(() => {
    let stale = false;
    invoke<[string, number][]>('timeline')
      .then((found) => !stale && setMonths(found))
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [files]);

  const chip = 'rounded-full border border-(--line) bg-(--panel) px-2.5 py-0.5 cursor-pointer hover:border-(--accent) whitespace-nowrap';
  return (
    <div className="px-3 py-2 border-b border-(--line) text-xs space-y-2" aria-label="Home">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="text-(--dim) w-16">Collections</span>
        {COLLECTIONS.map(([name, query]) => (
          <button key={name} className={chip} onClick={() => onQuery(query)}>{name}</button>
        ))}
      </div>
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

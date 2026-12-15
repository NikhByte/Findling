import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';

/** Small pictures already fetched, kept while the window is open. */
const cache = new Map<string, string>();

function Thumb({ id, page, current, found, onPage }: { id: number; page: number; current: boolean; found: boolean; onPage: (page: number) => void }) {
  const key = `${id}:${page}`;
  const [src, setSrc] = useState<string | null>(cache.get(key) ?? null);
  const box = useRef<HTMLButtonElement>(null);

  // Only pages that scroll into view are drawn, so a long PDF does not start a hundred renders.
  useEffect(() => {
    if (src || !box.current) return;
    let stale = false;
    const watcher = new IntersectionObserver((entries) => {
      if (!entries[0].isIntersecting) return;
      watcher.disconnect();
      invoke<string>('page_thumb', { id, page })
        .then((url) => {
          cache.set(key, url);
          if (!stale) setSrc(url);
        })
        .catch(() => {});
    });
    watcher.observe(box.current);
    return () => {
      stale = true;
      watcher.disconnect();
    };
  }, [id, page, key, src]);

  useEffect(() => {
    if (current) box.current?.scrollIntoView({ block: 'nearest' });
  }, [current]);

  return (
    <button
      ref={box}
      aria-label={`Page ${page}`}
      aria-current={current}
      onClick={() => onPage(page)}
      className={`relative block w-full rounded border-2 bg-(--soft) cursor-pointer overflow-hidden ${current ? 'border-(--accent)' : found ? 'border-(--accent)/50' : 'border-transparent hover:border-(--line)'}`}
      style={{ aspectRatio: '0.72' }}
    >
      {src && <img src={src} alt="" className="w-full h-full object-contain" draggable={false} />}
      <span className="absolute bottom-0 inset-x-0 text-[10px] text-center bg-black/55 text-white tabular-nums">
        {page}{found && ' ●'}
      </span>
    </button>
  );
}

/** A column of page pictures down the side of a PDF preview. */
export function PageStrip({ id, count, page, found, onPage }: { id: number; count: number; page: number; found: number[]; onPage: (page: number) => void }) {
  return (
    <nav aria-label="Pages" className="w-24 shrink-0 overflow-auto border-r border-(--line) p-2 space-y-2">
      {Array.from({ length: count }, (_, i) => i + 1).map((n) => (
        <Thumb key={n} id={id} page={n} current={n === page} found={found.includes(n)} onPage={onPage} />
      ))}
    </nav>
  );
}

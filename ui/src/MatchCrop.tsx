import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { fades, type Card, type Crop } from './api';

const cache = new Map<string, Crop | null>();

// Cutting a picture out of a large file takes a moment, so only a few run at once.
let running = 0;
const waiting: (() => void)[] = [];
const turn = () =>
  new Promise<void>((go) => {
    const start = () => {
      running += 1;
      go();
    };
    if (running < 3) start();
    else waiting.push(start);
  });
const done = () => {
  running -= 1;
  waiting.shift()?.();
};

/** The area of an image or PDF page around the first match, loaded when it scrolls into view. */
export function MatchCrop({ card, className = '' }: { card: Card; className?: string }) {
  const key = `${card.id}:${card.modified}:${card.terms.join('|')}`;
  const [crop, setCrop] = useState<Crop | null | undefined>(cache.get(key));
  const box = useRef<HTMLDivElement>(null);
  const wanted = card.kind !== 'text' && card.terms.length > 0;

  useEffect(() => {
    setCrop(cache.get(key));
    if (!wanted || cache.has(key) || !box.current) return;
    let cancelled = false;
    const watcher = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      watcher.disconnect();
      turn().then(() => {
        // The result left the list while this waited its turn.
        if (cancelled) return done();
        invoke<Crop>('crop', { id: card.id, terms: card.terms })
          .then((found) => {
            if (cache.size > 400) cache.clear();
            cache.set(key, found);
            if (!cancelled) setCrop(found);
          })
          .catch(() => cache.set(key, null))
          .finally(done);
      });
    });
    watcher.observe(box.current);
    return () => {
      cancelled = true;
      watcher.disconnect();
    };
  }, [key, wanted, card.id, card.terms]);

  const cropFades = fades(crop ? crop.marks : []);
  if (!wanted || crop === null) return null;
  return (
    <div ref={box} className={`relative overflow-hidden rounded-md border border-(--line) bg-(--soft) ${className}`}>
      {crop ? (
        <div className="relative">
          <img src={crop.image} alt="" draggable={false} className="block w-full" />
          {crop.marks.map((m, i) => (
            <div key={i} className="hit-box" data-t={m.term % 5} style={{ left: `${m.x * 100}%`, top: `${m.y * 100}%`, width: `${m.w * 100}%`, height: `${m.h * 100}%`, '--fade': cropFades[i] } as CSSProperties} />
          ))}
        </div>
      ) : (
        <div className="h-16 animate-pulse" />
      )}
    </div>
  );
}

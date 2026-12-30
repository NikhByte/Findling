import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { fileName, shortDate, type Card } from './api';
import { Highlight } from './Highlight';
import { MatchCrop } from './MatchCrop';

const cache = new Map<string, string>();

/** Loads the large picture only when the tile scrolls into view. */
function Picture({ card }: { card: Card }) {
  const key = `${card.id}:${card.modified}`;
  const [source, setSource] = useState(cache.get(key));
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setSource(cache.get(key));
    if (card.kind === 'text' || cache.has(key) || !box.current) return;
    const watcher = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      watcher.disconnect();
      invoke<string>('thumbnail', { id: card.id })
        .then((url) => {
          if (cache.size > 600) cache.clear();
          cache.set(key, url);
          setSource(url);
        })
        .catch(() => {});
    });
    watcher.observe(box.current);
    return () => watcher.disconnect();
  }, [key, card.id, card.kind]);

  const shown = source ?? card.thumb;
  return (
    <div ref={box} className="aspect-[4/3] w-full overflow-hidden bg-(--soft) flex items-center justify-center">
      {shown ? (
        <img src={shown} alt="" className="w-full h-full object-contain" />
      ) : (
        <p className="p-2 text-[10px] leading-4 text-(--dim) line-clamp-6 self-start w-full">
          <Highlight text={card.snippet} words={card.terms} />
        </p>
      )}
    </div>
  );
}

/** The circle that picks a result. It shows on hover, and on every result while some are picked. */
export function Tick({ on, className, onTick }: { on: boolean; className: string; onTick: (e: React.MouseEvent) => void }) {
  return (
    <span
      title="Select. Or drag across the pictures to select or unselect several"
      data-on={on}
      className={`tick ${className}`}
      // Stops the press from starting a drag of the file.
      onMouseDown={(e) => { e.preventDefault(); e.stopPropagation(); if (e.button === 0) onTick(e); }}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      ✓
    </span>
  );
}

interface Props {
  cards: Card[];
  selected: number | null;
  /** Results picked together with Ctrl or Shift. */
  checked: number[];
  /** A click on a tile; the event says whether Ctrl or Shift was held. */
  onPick: (e: React.MouseEvent, id: number) => void;
  /** Dragging a tile drags every picked file when it is one of them. */
  onDragCard: (e: React.DragEvent, card: Card) => void;
  onView: (id: number) => void;
  /** Pressing a tile's tick circle, and then moving over other tiles with the button held. */
  onTick: (e: React.MouseEvent, id: number) => void;
  onSweep: (e: React.MouseEvent, id: number) => void;
  /** Pressing on a picture, which may turn into a sweep. */
  onPress: (e: React.MouseEvent, id: number) => void;
  /** Smallest tile width in pixels. */
  size: number;
}

export function Grid({ cards, selected, checked, onPick, onDragCard, onView, onTick, onSweep, onPress, size }: Props) {
  const picked = new Set(checked);
  return (
    <div data-tiles className={`grid gap-3 p-3 ${checked.length ? 'selecting' : ''}`} style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${size}px, 1fr))` }}>
      {cards.map((card) => (
        <button
          key={card.id}
          data-selected={card.id === selected}
          aria-pressed={picked.has(card.id)}
          onMouseEnter={(e) => onSweep(e, card.id)}
          draggable
          onDragStart={(e) => onDragCard(e, card)}
          onClick={(e) => onPick(e, card.id)}
          onDoubleClick={() => onView(card.id)}
          className={`card relative text-left rounded-lg overflow-hidden border-2 cursor-pointer ${picked.has(card.id) ? 'border-(--accent) bg-(--accent)/15' : card.id === selected ? 'border-(--accent) bg-(--panel)' : 'border-(--line) bg-(--panel)'}`}
        >
          <Tick on={picked.has(card.id)} className="top-1.5 right-1.5" onTick={(e) => onTick(e, card.id)} />
          <div onMouseDown={(e) => onPress(e, card.id)}><Picture card={card} /></div>
          <MatchCrop card={card} className="mx-1.5 mt-1.5 max-h-16" />
          <div className="px-2 py-1.5">
            <div className="truncate text-xs font-medium"><Highlight text={fileName(card.path)} words={card.terms} /></div>
            <div className="truncate text-[11px] text-(--dim)">{[card.score !== null && `${card.score}%`, card.similar > 0 ? `+${card.similar} near-identical` : card.via === 'looks like it' ? 'Looks like your words' : card.via ? `${card.sense ? 'by meaning' : 'similar word'}: ${card.via}` : shortDate(card.modified)].filter(Boolean).join(' · ')}</div>
          </div>
        </button>
      ))}
    </div>
  );
}

import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { bytes, fileName, folderName, fades, shortDate, type Preview } from './api';
import { Details } from './Details';
import { Highlight } from './Highlight';
import { matches as matchesIn } from './matches';
import { Menu, MenuItem } from './Menu';
import { PageStrip } from './PageStrip';
import { useStored } from './stored';

interface Props {
  preview: Preview;
  words: string[];
  /** Indexes into preview.boxes of the picked lines. */
  picked: number[];
  onPick: (picked: number[]) => void;
  onPage: (page: number) => void;
  onOpen: (folder: boolean) => void;
  onCopy: () => void;
  onCopySource: () => void;
  copied: boolean;
  onCopyPath: () => void;
  onCopyFolder: () => void;
  onCopyImage: () => void;
  onTrash: () => void;
  onBack?: () => void;
  /** Which result this is among the shown ones, and a way to step to the previous or next. */
  result?: { at: number; of: number; step: (by: number) => void };
}

export function PreviewPane({ preview, words, picked, onPick, onPage, onOpen, onCopy, onCopySource, copied, onCopyPath, onCopyFolder, onCopyImage, onTrash, onBack, result }: Props) {
  // 'width' and 'height' fit the picture to the window; a number is a percentage of its real size.
  // Only Width or Height is remembered. A zoom level applies to the picture it was set on, so the
  // next picture always opens fitted and never inherits a tiny or huge size.
  const [fitPref, setFitPref] = useStored<string>('fit', 'width');
  const [percent, setPercent] = useState(100);
  const [zoomed, setZoomed] = useState(false);
  const fit = zoomed ? 'percent' : fitPref === 'height' ? 'height' : 'width';
  const setFit = (next: string) => {
    if (next === 'percent') setZoomed(true);
    else {
      setZoomed(false);
      setFitPref(next);
    }
  };
  const [matchAt, setMatchAt] = useState(0);
  // The hand tool drags the picture around; a middle-button drag always does.
  const [tool, setTool] = useStored<string>('tool', 'select');
  const [strip, setStrip] = useStored<string>('strip', 'on');
  const panning = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const picture = useRef<HTMLImageElement>(null);
  const marks = useRef<(HTMLDivElement | null)[]>([]);
  const fullWidth = fit === 'percent';
  const first = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);

  const point = (e: PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height };
  };
  const release = () => {
    if (!drag) return;
    // A click is a drag with no size, so it picks the one line under the pointer.
    const [left, right] = [drag.x0, drag.x1].sort((a, b) => a - b);
    const [top, bottom] = [drag.y0, drag.y1].sort((a, b) => a - b);
    onPick(
      preview.boxes.flatMap((b, i) =>
        b.x <= right && b.x + b.w >= left && b.y <= bottom && b.y + b.h >= top ? [i] : [],
      ),
    );
    setDrag(null);
  };

  // In a text the matches are the marked words themselves, in the order they are read.
  const [marked, setMarked] = useState<HTMLElement[]>([]);
  const wordList = words.join('\n');
  const spans = useMemo(() => (preview.kind === 'text' ? matchesIn(preview.lines.map((l) => l.text), words) : []), [preview, wordList]);
  useLayoutEffect(() => {
    setMarked(preview.kind === 'text' ? [...(scroller.current?.querySelectorAll('mark') ?? [])] : []);
  }, [preview, wordList]);
  useEffect(() => {
    const mark = marked[matchAt];
    mark?.classList.add('current');
    return () => mark?.classList.remove('current');
  }, [marked, matchAt]);
  const matches = preview.kind === 'text' ? marked.length : preview.marks.length;
  // Only a part of a very long text is shown, so there may be more matches in the rest.
  const partly = preview.kind === 'text' && preview.lines.length >= 3000;

  const showMatch = () => {
    const mark = marks.current[matchAt] ?? marked[matchAt] ?? first.current;
    if (mark) mark.scrollIntoView({ block: 'center', inline: 'center' });
    else scroller.current?.scrollTo(0, 0);
  };
  useEffect(() => setMatchAt(0), [preview, wordList]);
  useEffect(() => {
    setZoomed(false);
    setPercent(100);
  }, [preview.path]);
  useEffect(showMatch, [preview, fit, percent, matchAt, marked]);

  // A large picture arrives fitted to the screen. Looking closer than that fetches the file itself.
  const [sharp, setSharp] = useState<{ of: string; src: string } | null>(null);
  const source = sharp && sharp.of === preview.image ? sharp.src : preview.image;
  const sharpen = () => {
    const shown = picture.current;
    const fitted = preview.image;
    if (!shown?.complete || !fitted || !preview.full_width || source !== fitted) return;
    if (shown.clientWidth * window.devicePixelRatio <= shown.naturalWidth * 1.02) return;
    invoke<string>('full_picture', { id: preview.id })
      .then((src) => setSharp({ of: fitted, src }))
      .catch(() => {});
  };
  // A new picture is checked when it has loaded.
  useEffect(sharpen, [fit, percent]);
  // Zoom is counted from the real size, whichever copy is on screen.
  const realWidth = () => preview.full_width ?? picture.current?.naturalWidth ?? 0;

  const zoom = (factor: number) => {
    const shown = picture.current;
    const now = shown && realWidth() ? (shown.clientWidth / realWidth()) * 100 : percent;
    setPercent(Math.round(Math.min(400, Math.max(10, now * factor))));
    setFit('percent');
  };
  const step = (by: number) => {
    if (matches > 0) setMatchAt((now) => (now + by + matches) % matches);
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'F3') {
        e.preventDefault();
        step(e.shiftKey ? -1 : 1);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const markFades = fades(preview.marks);
  const firstLine = preview.lines.find((_, i) => spans[i]?.length)?.number;

  return (
    <section className="flex-1 min-w-0 flex flex-col">
      <header className="flex flex-wrap items-center gap-2 px-4 py-2.5 border-b border-(--line)">
        <div className="basis-full min-w-0">
          <div className="truncate text-sm font-semibold">{fileName(preview.path)}</div>
          <div className="truncate text-xs text-(--dim)">
            {folderName(preview.path)} · {bytes(preview.size)} · {shortDate(preview.modified)}
          </div>
        </div>
        {preview.page_count > 1 && (
          <div className="flex items-center gap-1.5 text-xs text-(--dim)">
            <button className="button" aria-label="Previous page" disabled={preview.page <= 1} onClick={() => onPage(preview.page - 1)}>‹</button>
            <span className="whitespace-nowrap">
              {preview.page} / {preview.page_count}
              {preview.match_pages.length > 0 && ' · found on '}
              {preview.match_pages.slice(0, 4).map((page) => (
                <button key={page} className="underline cursor-pointer text-(--accent) px-1.5 py-1.5" aria-label={`Go to page ${page}`} onClick={() => onPage(page)}>{page}</button>
              ))}
              {preview.match_pages.length > 4 && '…'}
            </span>
            <button className="button" aria-label="Next page" disabled={preview.page >= preview.page_count} onClick={() => onPage(preview.page + 1)}>›</button>
          </div>
        )}
        {preview.kind === 'pdf' && preview.page_count > 1 && (
          <button className={`button ${strip === 'on' ? 'on' : ''}`} aria-pressed={strip === 'on'} onClick={() => setStrip(strip === 'on' ? 'off' : 'on')}>Pages</button>
        )}
        {onBack && <button className="button" onClick={onBack}>‹ Grid</button>}
        {result && result.of > 1 && (
          <div className="flex items-center gap-1.5 text-xs text-(--dim)" title="Left and Right arrow keys do the same">
            <button className="button" aria-label="Previous result" disabled={result.at <= 0} onClick={() => result.step(-1)}>‹</button>
            <span className="whitespace-nowrap">result {result.at + 1} / {result.of}</span>
            <button className="button" aria-label="Next result" disabled={result.at >= result.of - 1} onClick={() => result.step(1)}>›</button>
          </div>
        )}
        {matches > 0 && (
          <div className="flex items-center gap-1.5 text-xs text-(--dim)" title="Jump between the places in this file where your words are found. F3 and Shift+F3 do the same.">
            <button className="button" aria-label="Previous match in this file" disabled={matches < 2} onClick={() => step(-1)}>↑</button>
            <span className="whitespace-nowrap">match {matchAt + 1} / {matches}{partly && '+'}</span>
            <button className="button" aria-label="Next match in this file" disabled={matches < 2} onClick={() => step(1)}>↓</button>
          </div>
        )}
        {preview.image && (
          <div className="flex items-center gap-1">
            <button className={`button ${fit === 'width' ? 'on' : ''}`} aria-pressed={fit === 'width'} onClick={() => setFit('width')}>Width</button>
            <button className={`button ${fit === 'height' ? 'on' : ''}`} aria-pressed={fit === 'height'} onClick={() => setFit('height')}>Height</button>
            <button className="button" aria-label="Zoom out" onClick={() => zoom(0.8)}>−</button>
            <button className={`button ${fit === 'percent' ? 'on' : ''}`} aria-pressed={fit === 'percent'} onClick={() => { setPercent(100); setFit('percent'); }}>
              {fit === 'percent' ? `${percent}%` : '100%'}
            </button>
            <button className="button" aria-label="Zoom in" onClick={() => zoom(1.25)}>+</button>
            <button className={`button ${tool === 'pan' ? 'on' : ''}`} aria-pressed={tool === 'pan'} title="Hand tool: drag the picture. The middle mouse button does this too." onClick={() => setTool(tool === 'pan' ? 'select' : 'pan')}>✋ Pan</button>
          </div>
        )}
        <Menu label={copied ? 'Copied' : 'Copy'}>
          <MenuItem onClick={onCopy} disabled={!preview.text}>
            {picked.length ? `Copy ${picked.length} ${picked.length === 1 ? 'line' : 'lines'}` : 'Copy text'}
          </MenuItem>
          <MenuItem onClick={onCopySource} disabled={!preview.text}>Copy text with source (Ctrl+Shift+C)</MenuItem>
          {preview.image && <MenuItem onClick={onCopyImage}>Copy image</MenuItem>}
          <MenuItem onClick={onCopyPath}>Copy path</MenuItem>
          <MenuItem onClick={onCopyFolder}>Copy folder path</MenuItem>
        </Menu>
        <button className="button" onClick={() => onOpen(true)}>Folder</button>
        <button className="button" onClick={onTrash}>Trash</button>
        <button className="button primary" onClick={() => onOpen(false)}>Open</button>
      </header>

      <Details id={preview.id} />

      <div className="flex-1 min-h-0 flex">
      {preview.kind === 'pdf' && preview.page_count > 1 && strip === 'on' && (
        <PageStrip id={preview.id} count={preview.page_count} page={preview.page} found={preview.match_pages} onPage={onPage} />
      )}
      <div ref={scroller} className="flex-1 min-w-0 overflow-auto p-4">
        {preview.image ? (
          <div
            className={`relative mx-auto w-fit shadow-lg touch-none ${tool === 'pan' ? 'cursor-grab' : 'cursor-crosshair'}`}
            title={tool === 'pan' ? 'Drag to move the picture' : 'Click a line, or drag over several, to copy just that text'}
            onPointerDown={(e) => {
              const box = scroller.current;
              if (box && (tool === 'pan' || e.button === 1)) {
                e.preventDefault();
                e.currentTarget.setPointerCapture(e.pointerId);
                panning.current = { x: e.clientX, y: e.clientY, left: box.scrollLeft, top: box.scrollTop };
                return;
              }
              if (e.button !== 0) return;
              e.preventDefault();
              e.currentTarget.setPointerCapture(e.pointerId);
              const { x, y } = point(e);
              setDrag({ x0: x, y0: y, x1: x, y1: y });
            }}
            onPointerMove={(e) => {
              const start = panning.current;
              if (start && scroller.current) {
                scroller.current.scrollLeft = start.left - (e.clientX - start.x);
                scroller.current.scrollTop = start.top - (e.clientY - start.y);
                return;
              }
              if (!drag) return;
              const { x, y } = point(e);
              setDrag({ ...drag, x1: x, y1: y });
            }}
            onPointerUp={() => { if (panning.current) panning.current = null; else release(); }}
            onPointerCancel={() => { panning.current = null; setDrag(null); }}
          >
            <img
              src={source ?? undefined}
              alt={fileName(preview.path)}
              ref={picture}
              onLoad={() => {
                // Swapping in the sharper copy must not move what is being looked at.
                if (source === preview.image) {
                  showMatch();
                  sharpen();
                }
              }}
              draggable={false}
              className="block"
              style={
                fit === 'percent' && realWidth()
                  ? { maxWidth: 'none', width: `${(realWidth() * percent) / 100}px` }
                  : fit === 'height'
                    ? { maxWidth: '100%', maxHeight: 'calc(100vh - 260px)' }
                    : { maxWidth: '100%', width: preview.full_width ?? undefined }
              }
            />
            {preview.marks.map((m, i) => (
              <div
                key={i}
                ref={(el) => { marks.current[i] = el; if (i === 0) first.current = el; }}
                data-t={m.term % 5}
                className={`hit-box ${i === matchAt ? 'current' : ''}`}
                style={{ left: `${m.x * 100}%`, top: `${m.y * 100}%`, width: `${m.w * 100}%`, height: `${m.h * 100}%`, '--fade': markFades[i] } as CSSProperties}
              />
            ))}
            {picked.map((i) => {
              const b = preview.boxes[i];
              return (
                b && (
                  <div
                    key={`picked-${i}`}
                    className="absolute bg-sky-500/30 pointer-events-none rounded-sm"
                    style={{ left: `${b.x * 100}%`, top: `${b.y * 100}%`, width: `${b.w * 100}%`, height: `${b.h * 100}%` }}
                  />
                )
              );
            })}
            {drag && (
              <div
                className="absolute border border-sky-500 bg-sky-500/10 pointer-events-none"
                style={{
                  left: `${Math.min(drag.x0, drag.x1) * 100}%`,
                  top: `${Math.min(drag.y0, drag.y1) * 100}%`,
                  width: `${Math.abs(drag.x1 - drag.x0) * 100}%`,
                  height: `${Math.abs(drag.y1 - drag.y0) * 100}%`,
                }}
              />
            )}
          </div>
        ) : preview.kind !== 'text' ? (
          <p className="text-center text-sm text-(--dim) mt-16">
            {preview.too_large ? 'This file is too large to show here. Open shows it in its own program.' : 'This file cannot be shown. It may be damaged or password protected.'}
          </p>
        ) : (
          <div className="selectable font-mono text-xs leading-6">
            {preview.lines.map((line, i) => (
              <div key={line.number} ref={line.number === firstLine ? first : undefined} className="flex gap-3">
                <span className="w-10 shrink-0 select-none text-right text-(--dim)">{line.number}</span>
                <span className="whitespace-pre-wrap break-words min-w-0">
                  <Highlight text={line.text} words={words} spans={spans[i]} />
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
      </div>
    </section>
  );
}

import { useEffect, useRef, useState } from 'react';
import { fileName, folderName, type Preview } from './api';
import { Highlight } from './Highlight';

interface Props {
  preview: Preview;
  query: string;
  onPage: (page: number) => void;
  onOpen: (folder: boolean) => void;
  onCopy: () => void;
  copied: boolean;
}

export function PreviewPane({ preview, query, onPage, onOpen, onCopy, copied }: Props) {
  const [fullWidth, setFullWidth] = useState(false);
  const first = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);

  const showFirstMatch = () => {
    if (first.current) first.current.scrollIntoView({ block: 'center' });
    else scroller.current?.scrollTo(0, 0);
  };
  useEffect(showFirstMatch, [preview, query, fullWidth]);

  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const firstLine = preview.lines.find((l) => words.some((w) => l.text.toLowerCase().includes(w)))?.number;

  return (
    <section className="flex-1 min-w-0 flex flex-col">
      <header className="flex items-center gap-3 px-4 py-2.5 border-b border-(--line)">
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-semibold">{fileName(preview.path)}</div>
          <div className="truncate text-xs text-(--dim)">{folderName(preview.path)}</div>
        </div>
        {preview.page_count > 1 && (
          <div className="flex items-center gap-1.5 text-xs text-(--dim)">
            <button className="button" aria-label="Previous page" disabled={preview.page <= 1} onClick={() => onPage(preview.page - 1)}>‹</button>
            <span className="whitespace-nowrap">
              {preview.page} / {preview.page_count}
              {preview.match_pages.length > 0 && ` · found on ${preview.match_pages.slice(0, 4).join(', ')}${preview.match_pages.length > 4 ? '…' : ''}`}
            </span>
            <button className="button" aria-label="Next page" disabled={preview.page >= preview.page_count} onClick={() => onPage(preview.page + 1)}>›</button>
          </div>
        )}
        <button className="button" onClick={onCopy} disabled={!preview.text}>{copied ? 'Copied' : 'Copy text'}</button>
        <button className="button" onClick={() => onOpen(true)}>Folder</button>
        <button className="button primary" onClick={() => onOpen(false)}>Open</button>
      </header>

      <div ref={scroller} className="flex-1 overflow-auto p-4">
        {preview.image ? (
          <div
            className={`relative mx-auto w-fit shadow-lg ${fullWidth ? 'cursor-zoom-out' : 'cursor-zoom-in'}`}
            onClick={() => setFullWidth((v) => !v)}
          >
            <img
              src={preview.image}
              alt={fileName(preview.path)}
              onLoad={showFirstMatch}
              className="block"
              style={fullWidth ? { maxWidth: 'none' } : { maxWidth: '100%', maxHeight: 'calc(100vh - 190px)' }}
            />
            {preview.marks.map((m, i) => (
              <div
                key={i}
                ref={i === 0 ? first : undefined}
                className="hit-box"
                style={{ left: `${m.x * 100}%`, top: `${m.y * 100}%`, width: `${m.w * 100}%`, height: `${m.h * 100}%` }}
              />
            ))}
          </div>
        ) : preview.kind !== 'text' ? (
          <p className="text-center text-sm text-(--dim) mt-16">
            This file cannot be shown. It may be damaged or password protected.
          </p>
        ) : (
          <div className="selectable font-mono text-xs leading-6">
            {preview.lines.map((line) => (
              <div key={line.number} ref={line.number === firstLine ? first : undefined} className="flex gap-3">
                <span className="w-10 shrink-0 select-none text-right text-(--dim)">{line.number}</span>
                <span className="whitespace-pre-wrap break-words min-w-0">
                  <Highlight text={line.text} query={query} />
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}

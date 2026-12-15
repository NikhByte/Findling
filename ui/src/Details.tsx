import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';

interface Found {
  kind: 'link' | 'email' | 'amount' | 'date' | 'reference';
  value: string;
}

const TITLES: Record<Found['kind'], [string, string]> = {
  link: ['link', 'links'],
  email: ['email', 'emails'],
  amount: ['amount', 'amounts'],
  date: ['date', 'dates'],
  reference: ['order or reference number', 'order and reference numbers'],
};

/** What can be copied out of a file: links, emails, amounts, dates and reference numbers. */
export function Details({ id }: { id: number }) {
  const [found, setFound] = useState<Found[]>([]);
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    setFound([]);
    invoke<Found[]>('info', { id })
      .then((items) => current && setFound(items))
      .catch(() => current && setFound([]));
    return () => {
      current = false;
    };
  }, [id]);

  if (!found.length) return null;
  const kinds = (Object.keys(TITLES) as Found['kind'][]).filter((k) => found.some((f) => f.kind === k));
  const summary = kinds
    .map((k) => {
      const n = found.filter((f) => f.kind === k).length;
      return `${n} ${TITLES[k][n === 1 ? 0 : 1]}`;
    })
    .join(' · ');

  const copy = (value: string) =>
    navigator.clipboard.writeText(value).then(() => {
      setCopied(value);
      setTimeout(() => setCopied((c) => (c === value ? null : c)), 1500);
    });

  return (
    <div className="border-b border-(--line) text-xs">
      <button className="flex w-full items-center gap-2 px-4 py-2 text-left text-(--dim) hover:text-(--ink)" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span>{open ? '▾' : '▸'}</span>
        <span>Found in this file: {summary}</span>
      </button>
      {open && (
        <div className="max-h-48 space-y-2 overflow-auto px-4 pb-3">
          {kinds.map((kind) => (
            <div key={kind}>
              <div className="mb-1 text-(--dim)">{TITLES[kind][1].charAt(0).toUpperCase() + TITLES[kind][1].slice(1)}</div>
              {found
                .filter((f) => f.kind === kind)
                .map((f) => (
                  <div key={f.value} className="flex items-center gap-2 py-0.5">
                    <span className="selectable min-w-0 flex-1 truncate font-mono" title={f.value}>{f.value}</span>
                    <button className="button" onClick={() => copy(f.value)}>{copied === f.value ? 'Copied' : 'Copy'}</button>
                  </div>
                ))}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

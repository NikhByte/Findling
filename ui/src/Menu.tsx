import { useEffect, useRef, useState, type ReactNode } from 'react';

/** A button that opens a short list of actions, and closes after one is chosen. */
export function Menu({ label, children, stay = false, active = false, left = false }: { left?: boolean; label: ReactNode; children: ReactNode | ((close: () => void) => ReactNode); stay?: boolean; active?: boolean }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: Event) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener('pointerdown', away);
    window.addEventListener('keydown', escape, true);
    return () => {
      window.removeEventListener('pointerdown', away);
      window.removeEventListener('keydown', escape, true);
    };
  }, [open]);
  return (
    <div ref={box} className="relative">
      <button className={`button ${active ? 'primary' : ''}`} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>{label} ▾</button>
      {open && (
        <div role="menu" className={`absolute ${left ? 'left-0' : 'right-0'} top-full mt-1 z-20 min-w-44 rounded-lg border border-(--line) bg-(--panel) p-1 shadow-xl flex flex-col`} onClick={stay ? undefined : () => setOpen(false)}>
          {typeof children === 'function' ? children(() => setOpen(false)) : children}
        </div>
      )}
    </div>
  );
}

export const MenuItem = ({ onClick, disabled, on, children }: { onClick: () => void; disabled?: boolean; on?: boolean; children: ReactNode }) => (
  <button role="menuitem" disabled={disabled} onClick={onClick} className="text-left text-xs px-3 py-1.5 rounded-md hover:bg-(--soft) disabled:opacity-40 cursor-pointer whitespace-nowrap">
    <span className="inline-block w-4">{on ? '✓' : ''}</span>{children}
  </button>
);

import { useState } from 'react';
import { tilde, type Overview } from './api';

export interface Scope {
  kind: string | null;
  folder: string | null;
}

interface Props {
  overview: Overview;
  scope: Scope;
  onDupes: () => void;
  onScope: (scope: Scope) => void;
  onAdd: (folders: boolean) => void;
  onAddPath: (path: string) => void;
  onExclude: (path: string) => void;
  onRemoveRoot: (path: string) => void;
  onOpenFolder: (path: string) => void;
}

const Row = ({ active, onClick, label, count, title }: { active: boolean; onClick: () => void; label: string; count?: number; title?: string }) => (
  <button title={title} onClick={onClick} className={`side-row ${active ? 'side-row-active' : ''}`}>
    <span className="truncate flex-1">{label}</span>
    {count !== undefined && <span className="text-(--dim) tabular-nums">{count}</span>}
  </button>
);

export function Sidebar({ overview, scope, onScope, onDupes, onAdd, onAddPath, onExclude, onRemoveRoot, onOpenFolder }: Props) {
  const [open, setOpen] = useState<Set<string>>(new Set());
  const { counts, folders, roots } = overview;
  const toggle = (path: string) =>
    setOpen((current) => {
      const next = new Set(current);
      if (!next.delete(path)) next.add(path);
      return next;
    });

  // A folder shows when every folder above it, up to the added one, is open.
  let hiddenBelow = Infinity;
  const visible = folders.filter((f) => {
    if (f.depth > hiddenBelow) return false;
    hiddenBelow = open.has(f.path) ? Infinity : f.depth;
    return true;
  });
  const singleFiles = roots.filter((r) => !folders.some((f) => r === f.path || r.startsWith(`${f.path}/`)));

  return (
    <nav className="w-60 shrink-0 overflow-auto border-r border-(--line) bg-(--panel) p-2 text-xs space-y-4">
      <div>
        <h2 className="side-title">Library</h2>
        {([['All files', null, counts.all], ['Screenshots and images', 'image', counts.image], ['PDFs', 'pdf', counts.pdf], ['Text and notes', 'text', counts.text]] as const).map(
          ([label, kind, count]) => (
            <Row key={label} label={label} count={count} active={scope.kind === kind && (kind !== null || !scope.folder)} onClick={() => onScope({ kind, folder: kind ? scope.folder : null })} />
          ),
        )}
        <button className="side-row w-full text-left cursor-pointer" onClick={onDupes}>Similar photos…</button>
      </div>

      <div>
        <h2 className="side-title">Folders being indexed</h2>
        {roots.length === 0 && <p className="px-2 py-1 text-(--dim)">None yet.</p>}
        {visible.map((f) => (
          <div key={f.path} className="group flex items-center" style={{ paddingLeft: f.depth * 12 }}>
            <button
              aria-label={open.has(f.path) ? `Collapse ${f.name}` : `Expand ${f.name}`}
              className={`w-4 shrink-0 cursor-pointer text-(--dim) ${f.has_children ? '' : 'invisible'}`}
              onClick={() => toggle(f.path)}
            >
              {open.has(f.path) ? '▾' : '▸'}
            </button>
            <Row label={f.name} title={f.path} count={f.count} active={scope.folder === f.path} onClick={() => onScope({ ...scope, folder: scope.folder === f.path ? null : f.path })} />
            <button className="side-action" title="Open in file manager" onClick={() => onOpenFolder(f.path)}>↗</button>
            <button
              className="side-action"
              title={roots.includes(f.path) ? 'Stop indexing this folder' : 'Leave this folder out'}
              onClick={() => (roots.includes(f.path) ? onRemoveRoot(f.path) : onExclude(f.path))}
            >
              ×
            </button>
          </div>
        ))}
        {singleFiles.map((path) => (
          <div key={path} className="group flex items-center pl-4">
            <span className="side-row flex-1 truncate" title={path}>{path.split('/').pop()}</span>
            <button className="side-action" title="Stop indexing this file" onClick={() => onRemoveRoot(path)}>×</button>
          </div>
        ))}
        <div className="flex gap-1.5 px-1 pt-2">
          <button className="button flex-1" onClick={() => onAdd(true)}>+ Folder</button>
          <button className="button flex-1" onClick={() => onAdd(false)}>+ Files</button>
        </div>
      </div>

      {overview.suggestions.length > 0 && (
        <div>
          <h2 className="side-title">Not added yet</h2>
          {overview.suggestions.map((path) => (
            <Row key={path} label={`+ ${tilde(path)}`} title={`Add ${path}`} active={false} onClick={() => onAddPath(path)} />
          ))}
        </div>
      )}
    </nav>
  );
}

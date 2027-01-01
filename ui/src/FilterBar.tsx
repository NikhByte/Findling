import { useState } from 'react';
import { Menu, MenuItem } from './Menu';
import { dayBefore, filters, hasToken, isFilter, remove, setFilter, toggle, tokens, valueOf } from './queryTokens';

interface Props {
  query: string;
  /** `stay` leaves the keyboard where it is: an open calendar closes when it loses it. */
  onChange: (query: string, stay?: boolean) => void;
}

const year = new Date().getFullYear();

/** Filters as controls. Each one writes a word such as `date:week` into the search box. */
export function FilterBar({ query, onChange }: Props) {
  const [folder, setFolder] = useState('');
  const date = valueOf(query, 'date');
  const after = valueOf(query, 'after');
  const before = valueOf(query, 'before');
  const until = valueOf(query, 'until');
  const kind = valueOf(query, 'type');
  const category = valueOf(query, 'is');
  const size = valueOf(query, 'size');
  const pages = valueOf(query, 'pages');
  const dates = ['date', 'after', 'before', 'until'];
  const has = ['link', 'email', 'secret', 'qr'].filter((h) => hasToken(query, `has:${h}`));

  const choose = (keys: string[], value: string | null) => onChange(setFilter(query, keys, value ? [value] : []));

  return (
    <>
      <Menu left label="Date" active={!!(date || after || before || until)} stay>
        {(close) => (
          <>
            <MenuItem onClick={() => { choose(dates, null); close(); }} on={!date && !after && !before && !until}>Any time</MenuItem>
            {[['today', 'Today'], ['week', 'Past week'], ['month', 'This month'], [String(year), `This year (${year})`]].map(([value, label]) => (
              <MenuItem key={value} on={date === value} onClick={() => { choose(dates, `date:${value}`); close(); }}>{label}</MenuItem>
            ))}
            <div className="px-3 py-2 text-xs flex flex-col gap-1.5 border-t border-(--line) mt-1">
              <label className="flex items-center justify-between gap-3">From
                <input type="date" value={after} onChange={(e) => onChange(setFilter(query, ['date', 'after'], e.target.value ? [`after:${e.target.value}`] : []), true)} className="button" />
              </label>
              <label className="flex items-center justify-between gap-3">To
                <input type="date" value={until || dayBefore(before)} onChange={(e) => onChange(setFilter(query, ['date', 'before', 'until'], e.target.value ? [`until:${e.target.value}`] : []), true)} className="button" />
              </label>
            </div>
          </>
        )}
      </Menu>
      <Menu left label="Category" active={!!category}>
        {[['', 'All files'], ['screenshot', 'Screenshots'], ['camera', 'Camera'], ['whatsapp', 'WhatsApp'], ['receipt', 'Bills and receipts'], ['ticket', 'Tickets'], ['document', 'Documents'], ['download', 'Downloads']].map(([value, label]) => (
          <MenuItem key={value} on={category === value} onClick={() => choose(['is'], value ? `is:${value}` : null)}>{label}</MenuItem>
        ))}
      </Menu>
      <Menu left label="Type" active={!!kind}>
        {[['', 'Everything'], ['image', 'Images'], ['pdf', 'PDFs'], ['text', 'Text']].map(([value, label]) => (
          <MenuItem key={value} on={kind === value} onClick={() => choose(['type'], value ? `type:${value}` : null)}>{label}</MenuItem>
        ))}
      </Menu>
      <Menu left label="Size" active={!!size}>
        {[['', 'Any size'], ['>1mb', 'Over 1 MB'], ['>5mb', 'Over 5 MB'], ['<100kb', 'Under 100 KB']].map(([value, label]) => (
          <MenuItem key={value} on={size === value} onClick={() => choose(['size'], value ? `size:${value}` : null)}>{label}</MenuItem>
        ))}
      </Menu>
      <Menu left label="Pages" active={!!pages}>
        {[['', 'Any length'], ['>1', '2 pages or more'], ['>9', '10 pages or more'], ['>49', '50 pages or more']].map(([value, label]) => (
          <MenuItem key={value} on={pages === value} onClick={() => choose(['pages'], value ? `pages:${value}` : null)}>{label}</MenuItem>
        ))}
      </Menu>
      <Menu left label="Contains" active={has.length > 0} stay>
        {[['link', 'A link'], ['email', 'An email address'], ['secret', 'A password or key'], ['qr', 'A QR code']].map(([value, label]) => (
          <MenuItem key={value} on={has.includes(value)} onClick={() => onChange(toggle(query, `has:${value}`))}>{label}</MenuItem>
        ))}
      </Menu>
      <Menu left label="Folder" active={!!valueOf(query, 'in')} stay>
        {(close) => (
          <form
            className="px-2 py-1.5 flex gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              if (folder.trim()) onChange(setFilter(query, [], [/\s/.test(folder.trim()) ? `in:"${folder.trim().replace(/"/g, '')}"` : `in:${folder.trim().replace(/"/g, '')}`]));
              setFolder('');
              close();
            }}
          >
            <input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="Part of a folder name" className="button text-xs w-44" autoFocus />
            <button className="button primary" type="submit">Add</button>
          </form>
        )}
      </Menu>
      {filters(query).map((token) => (
        <span key={token} className="on flex items-center rounded-full pl-2.5 pr-1 py-0.5 gap-1">
          {token}
          <button className="cursor-pointer px-1 opacity-80 hover:opacity-100" aria-label={`Remove ${token}`} onClick={() => onChange(remove(query, token))}>×</button>
        </span>
      ))}
      {filters(query).length > 1 && (
        <button className="underline cursor-pointer text-(--dim) hover:text-(--accent)" onClick={() => onChange(tokens(query).filter((t) => !isFilter(t)).join(' '))}>Remove the filters</button>
      )}
    </>
  );
}

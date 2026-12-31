import { invoke } from '@tauri-apps/api/core';
import { useState, type ReactNode } from 'react';
import { CopyButton } from './CopyButton';
import { bytes, fileName, slowNote, tilde, type Overview } from './api';

interface Props {
  overview: Overview;
  version: string;
  onClose: () => void;
  onSetting: (key: string, value: string) => void;
  onAutostart: (on: boolean) => void;
  onAdd: (folders: boolean) => void;
  onRemoveRoot: (path: string) => void;
  onRestore: (path: string) => void;
  onIncludeProject: (path: string, include: boolean) => void;
  onRescan: (reread: boolean, clear: boolean) => void;
  onOpenData: () => void;
}

const Section = ({ title, children }: { title: string; children: ReactNode }) => (
  <section className="border border-(--line) rounded-xl bg-(--panel) p-4 space-y-3">
    <h2 className="font-semibold text-sm">{title}</h2>
    {children}
  </section>
);

const Toggle = ({ label, hint, on, onChange }: { label: string; hint: string; on: boolean; onChange: (on: boolean) => void }) => (
  <label className="flex items-start gap-3 cursor-pointer">
    <input type="checkbox" className="mt-0.5 accent-(--accent)" checked={on} onChange={(e) => onChange(e.target.checked)} />
    <span>
      <span className="block">{label}</span>
      <span className="block text-(--dim)">{hint}</span>
    </span>
  </label>
);

/** Project folders, each with the button that changes whether it is read. */
const Projects = ({ title, paths, button, label, onClick }: { title: string; paths: string[]; button: string; label: (name: string) => string; onClick: (path: string) => void }) =>
  paths.length === 0 ? null : (
    <>
      <h3 className="font-semibold pt-1">{title}</h3>
      <ul className="max-h-40 overflow-auto space-y-2 p-0.5">
        {paths.map((path) => (
          <li key={path} className="flex items-center gap-3">
            <span className="flex-1 truncate selectable" title={path}>{tilde(path)}</span>
            <button className="button" aria-label={label(fileName(path))} onClick={() => onClick(path)}>{button}</button>
          </li>
        ))}
      </ul>
    </>
  );

const KEYS = [
  ['Type', 'Search'],
  ['Tab', 'Complete the word being typed'],
  ['↑ ↓', 'Move between results, or through the suggestions while they are open'],
  ['Alt+← Alt+→', 'Previous or next result, also while typing'],
  ['Space', 'Quick look at the selected file, when the search box is empty'],
  ['Ctrl+Space', 'Quick look at any time'],
  ['F3, Shift+F3', 'Next or previous match in the file'],
  ['Enter', 'Open the file'],
  ['Ctrl+Enter', 'Open its folder'],
  ['Ctrl+C', 'Copy the text, or the picked lines'],
  ['Ctrl+Shift+C', 'Copy them followed by the file name and page'],
  ['Ctrl+A', 'Select every file that matches'],
  ['Ctrl+V', 'Add files or folders copied in a file manager'],
  ['Ctrl+Delete', 'Move the file to the trash'],
  ['Ctrl+G', 'Switch between list and grid'],
  ['Ctrl+,', 'Settings'],
  ['Esc', 'Step back, clear, then close'],
];

export function Settings({ overview, version, onClose, onSetting, onAutostart, onAdd, onRemoveRoot, onRestore, onIncludeProject, onRescan, onOpenData }: Props) {
  const [confirmClear, setConfirmClear] = useState(false);
  const [unreadable, setUnreadable] = useState<{ failed: string[]; slow: string[] } | null>(null);
  const [shrink, setShrink] = useState<{ state: 'idle' | 'working' | 'done' | 'failed'; text?: string }>({ state: 'idle' });
  const shrinkIndex = () => {
    setShrink({ state: 'working' });
    invoke<{ before: number; after: number }>('shrink_index')
      .then((r) => setShrink({ state: 'done', text: `Done: ${bytes(r.before)} is now ${bytes(r.after)}.` }))
      .catch((e) => setShrink({ state: 'failed', text: String(e) }));
  };
  const { settings, roots, excluded } = overview;
  const theme = settings.theme ?? 'system';
  const { status } = overview;
  const looks = status.pictures_ready && settings.pictures !== 'off';
  const tooLarge = overview.too_large ?? 0;

  return (
    <div className="flex-1 overflow-auto p-6 text-xs">
      <div className="max-w-2xl mx-auto space-y-4">
        <div className="flex items-center justify-between">
          <h1 className="text-lg font-semibold">Settings</h1>
          <button className="button" onClick={onClose}>Done</button>
        </div>

        <Section title="Folders being indexed">
          {roots.length === 0 && <p className="text-(--dim)">Nothing added yet.</p>}
          {roots.map((root) => (
            <div key={root} className="flex items-center gap-3">
              <span className="flex-1 truncate selectable">{tilde(root)}</span>
              <button className="button" onClick={() => onRemoveRoot(root)}>Stop indexing</button>
            </div>
          ))}
          <div className="flex gap-2">
            <button className="button primary" onClick={() => onAdd(true)}>Add folder</button>
            <button className="button" onClick={() => onAdd(false)}>Add files</button>
          </div>
          {excluded.length > 0 && (
            <>
              <h3 className="font-semibold pt-1">Left out</h3>
              {excluded.map((path) => (
                <div key={path} className="flex items-center gap-3">
                  <span className="flex-1 truncate">{tilde(path)}</span>
                  <button className="button" onClick={() => onRestore(path)}>Include again</button>
                </div>
              ))}
            </>
          )}
          <p className="text-(--dim)">Hidden folders, and build folders such as node_modules, are always skipped.</p>
        </Section>

        <Section title="What to index">
          <Toggle
            label="Include code and data files"
            hint="Source code (.py, .rs, .js, .java and similar), data files such as .json, .html and .xml, and folders that are software projects. Off keeps results to documents, notes, PDFs and pictures."
            on={settings.include_code === 'true'}
            onChange={(on) => onSetting('include_code', String(on))}
          />
          {settings.include_code !== 'true' && (overview.skipped_code > 0 || overview.skipped_projects > 0) && (
            <p className="text-(--dim)">
              Left out at the last look: {overview.skipped_code} code and data {overview.skipped_code === 1 ? 'file' : 'files'}
              {overview.skipped_projects > 0 && `, ${overview.skipped_projects} project ${overview.skipped_projects === 1 ? 'folder' : 'folders'}`}. Your files are untouched.
            </p>
          )}
          {settings.include_code !== 'true' && (
            <>
              <Projects title="Project folders left out" paths={overview.skipped_project_paths ?? []} button="Include" label={(name) => `Include ${name}`} onClick={(path) => onIncludeProject(path, true)} />
              <Projects title="Project folders included" paths={overview.included_projects ?? []} button="Leave out again" label={(name) => `Leave out ${name} again`} onClick={(path) => onIncludeProject(path, false)} />
            </>
          )}
        </Section>

        <Section title="Text in pictures">
          <div className="flex gap-2">
            {[['screenshots', 'Screenshots only'], ['all', 'All pictures']].map(([id, label]) => (
              <button key={id} className={`button ${(settings.photos ?? 'screenshots') === id ? 'on' : ''}`} aria-pressed={(settings.photos ?? 'screenshots') === id} onClick={() => onSetting('photos', id)}>{label}</button>
            ))}
          </div>
          <p>Photos are always found by name{looks && ' and by what they show'}. This choice is only about reading the words in them.</p>
          <p className="text-(--dim)">
            Reading the words in a picture takes a few seconds each, so a phone folder with tens of thousands of photos takes hours.
            Screenshots only reads pictures named like a screenshot, and PNG, WebP, BMP and TIFF files. Camera photos (JPEG) wait until you choose All pictures.
          </p>
          {settings.photos !== 'all' && overview.skipped_photos > 0 && (
            <p className="text-(--dim)">{overview.skipped_photos.toLocaleString()} {overview.skipped_photos === 1 ? 'photo' : 'photos'}: words not read.</p>
          )}
        </Section>

        {/* Search by meaning is parked for a later version (see MEANING_ENABLED in the indexer). */}

        <Section title="Search pictures by what they show">
          <Toggle
            label="Find photos and screenshots by describing them"
            hint="Typing red car or a whiteboard with diagrams can find pictures that contain no text. A small model runs on this computer; nothing is sent anywhere."
            on={settings.pictures !== 'off'}
            onChange={(on) => onSetting('pictures', on ? 'on' : 'off')}
          />
          {!status.pictures_ready ? (
            <p className="text-(--dim)">The picture model is not installed, so pictures are found by their name and text only. See the README for how to add it.</p>
          ) : settings.pictures === 'off' ? null : status.paused ? (
            <p className="text-(--dim)">Reading is paused, so some pictures may still be waiting to be looked at.</p>
          ) : status.pictures_waiting > 0 ? (
            <p className="text-(--dim)">Looking at your pictures: {status.pictures_waiting.toLocaleString()} to go. Search works meanwhile.</p>
          ) : status.indexing ? (
            <p className="text-(--dim)">New pictures are looked at after the other files have been read.</p>
          ) : (
            <p className="text-(--dim)">Ready: all pictures have been looked at.</p>
          )}
        </Section>

        <Section title="Reading speed">
          <div className="flex gap-2">
            {[['gentle', 'Gentle'], ['normal', 'Normal'], ['fast', 'Fast']].map(([id, label]) => (
              <button key={id} className={`button ${(settings.speed ?? 'normal') === id ? 'on' : ''}`} aria-pressed={(settings.speed ?? 'normal') === id} onClick={() => onSetting('speed', id)}>{label}</button>
            ))}
          </div>
          <p className="text-(--dim)">Gentle uses about half your processor while reading, so the laptop stays quiet. Fast uses all it can. New files are noticed within moments either way.</p>
        </Section>

        <Section title="Appearance">
          <div className="flex gap-2">
            {['system', 'light', 'dark'].map((t) => (
              <button key={t} className={`button capitalize ${theme === t ? 'on' : ''}`} aria-pressed={theme === t} onClick={() => onSetting('theme', t)}>{t}</button>
            ))}
          </div>
        </Section>

        <Section title="Reading and background">
          <Toggle label="Pause reading" hint="Nothing new is read. What is already indexed stays searchable." on={settings.paused === 'true'} onChange={(on) => onSetting('paused', String(on))} />
          <Toggle label="Pause reading on battery" hint="Waits for the charger, then carries on by itself. Good for long first reads on a laptop." on={settings.pause_on_battery === 'true'} onChange={(on) => onSetting('pause_on_battery', String(on))} />
          <Toggle label="Keep running when the window is closed" hint="Findling stays in the tray and keeps reading new files." on={settings.close_to_tray === 'true'} onChange={(on) => onSetting('close_to_tray', String(on))} />
          <Toggle label="Start when I sign in" hint="Starts hidden in the tray." on={overview.autostart} onChange={onAutostart} />
        </Section>

        <Section title="Keyboard shortcut to open Findling">
          <p>In GNOME Settings, open Keyboard, then Custom Shortcuts, add one and paste this command:</p>
          <div className="flex gap-2 items-center">
            <code className="selectable bg-(--soft) rounded px-2 py-1 break-all">{overview.program}</code>
            <CopyButton text={overview.program} />
          </div>
        </Section>

        <Section title="Keys">
          <div className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            {KEYS.map(([key, what]) => (
              <div key={key} className="contents">
                <kbd className="font-mono bg-(--soft) rounded px-1.5 justify-self-start">{key}</kbd>
                <span>{what}</span>
              </div>
            ))}
          </div>
          <p className="text-(--dim)">Filters: is:screenshot · is:receipt · type:image · type:pdf · type:text · in:folder · date:today · date:week · before:2026-03 · until:2026-03 · after:aug · has:link · has:email · has:secret · has:qr · {'size:>5mb'} · {'pages:>10'}</p>
          <p className="text-(--dim)">Several words: all must match. "exact phrase" · a OR b · -excluded · near:3 (within 3 words of each other)</p>
        </Section>

        <Section title="Index">
          <p>
            {overview.counts.all} files · {bytes(overview.index_bytes)} in <span className="selectable">{tilde(overview.data_dir)}</span>
            {overview.counts.failed > 0 && ` · ${overview.counts.failed} could not be read`}
            {slowNote(overview.counts.slow)}
          </p>
          {tooLarge > 0 && (
            <p>{tooLarge === 1 ? '1 file is too large to read and is' : `${tooLarge.toLocaleString()} files are too large to read and are`} found by name only.</p>
          )}
          <div className="flex flex-wrap gap-2">
            <button className="button" onClick={() => onRescan(false, false)}>Look for changes now</button>
            <button className="button" onClick={() => onRescan(true, false)}>Read everything again</button>
            <button className="button" onClick={onOpenData}>Open data folder</button>
            <button
              className="button"
              disabled={shrink.state === 'working'}
              title="Joins the search index into one piece and gives unused space back to the disk. Reading waits meanwhile."
              onClick={shrinkIndex}
            >
              {shrink.state === 'working' ? 'Shrinking…' : 'Shrink the index'}
            </button>
            <button
              className="button"
              onClick={() => {
                if (confirmClear) onRescan(false, true);
                setConfirmClear(!confirmClear);
              }}
              onBlur={() => setConfirmClear(false)}
            >
              {confirmClear ? 'Click again to rebuild' : 'Rebuild index'}
            </button>
          </div>
          {shrink.state === 'working' && <p className="text-(--accent)">Making the index smaller. This can take several minutes. Searching may be a little slower meanwhile; reading waits and then carries on by itself.</p>}
          {shrink.text && <p className={shrink.state === 'failed' ? 'text-(--accent)' : ''}>{shrink.text}</p>}
          <p className="text-(--dim)">
            None of these change your files. Shrink the index is safe to run any time: it checks the index first and needs free disk space about the size of the index.
            {overview.index_free_bytes > 50 * 1024 * 1024 && ` About ${bytes(overview.index_free_bytes)} inside the file is unused.`} Findling {version}.
          </p>
        </Section>

        <Section title="Diagnostics">
          <p>
            Memory in use right now: {overview.status.memory_mb.toLocaleString()} MB.
            {overview.status.memory_resets > 0 && ` Reading was restarted ${overview.status.memory_resets} ${overview.status.memory_resets === 1 ? 'time' : 'times'} to give memory back.`}
          </p>
          <p className="text-(--dim)">If something is wrong, this copies a short report to paste into a bug report: versions, counts and settings. It has no file names and no file contents, and nothing is sent anywhere.</p>
          <div className="flex flex-wrap gap-2">
            <CopyButton label="Copy diagnostics" text={() => invoke<string>('diagnostics')} />
            {overview.counts.failed + overview.counts.slow > 0 && (
              <button className="button" onClick={() => (unreadable ? setUnreadable(null) : invoke<{ failed: string[]; slow: string[] }>('unreadable').then(setUnreadable).catch(() => {}))}>
                {unreadable ? 'Hide files that were not read' : `Show files that were not read (${overview.counts.failed + overview.counts.slow})`}
              </button>
            )}
          </div>
          {unreadable && [
            { title: 'Could not be read', hint: 'These may be damaged, empty or locked with a password. They are tried again each time Findling starts.', paths: unreadable.failed },
            { title: 'Too slow to read in full', hint: '“Read everything again” above gives these one more try.', paths: unreadable.slow },
          ].filter((list) => list.paths.length > 0).map((list) => (
            <div key={list.title} className="space-y-1">
              <h3 className="font-semibold">{list.title}</h3>
              <p className="text-(--dim)">{list.hint}</p>
              <ul className="selectable max-h-40 overflow-auto font-mono text-xs space-y-0.5">
                {list.paths.map((p) => <li key={p} className="truncate" title={p}>{tilde(p)}</li>)}
              </ul>
            </div>
          ))}
        </Section>

        <Section title="Privacy and what is installed">
          <p>Everything stays on this computer. Findling has no network code: it does not look anything up, send anything, or check for updates. Your files are only ever read, never changed.</p>
          <p className="text-(--dim)">
            Text in pictures and scans: {overview.status.problem?.startsWith('Words in pictures are not read') ? 'model not installed, so pictures are found by name only' : 'ready'}.
          </p>
        </Section>
      </div>
    </div>
  );
}

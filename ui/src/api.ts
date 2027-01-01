import type { DragEvent } from 'react';

export interface Card {
  id: number;
  path: string;
  kind: 'text' | 'pdf' | 'image';
  modified: number;
  snippet: string;
  terms: string[];
  via: string | null;
  /** The word in `via` was found by its meaning. */
  sense: boolean;
  similar: number;
  score: number | null;
  counts: [string, number][];
  matched: number;
  total: number;
  thumb: string | null;
}

export interface Preview {
  id: number;
  path: string;
  kind: Card['kind'];
  page: number;
  page_count: number;
  match_pages: number[];
  image: string | null;
  /** Found by its name only, so there is no picture of it. */
  too_large: boolean;
  /** The picture's real width, when `image` is a smaller copy of it. */
  full_width: number | null;
  marks: { term: number; x: number; y: number; w: number; h: number }[];
  boxes: { text: string; x: number; y: number; w: number; h: number }[];
  lines: { number: number; text: string }[];
  text: string;
  size: number;
  modified: number;
}

export interface Crop {
  image: string;
  marks: { term: number; x: number; y: number; w: number; h: number }[];
}

export interface WordCount {
  word: string;
  files: number;
}

export interface Folder {
  path: string;
  name: string;
  depth: number;
  count: number;
  has_children: boolean;
}

export type Status = { indexing: boolean; done: number; total: number; current: string; problem: string | null; paused: boolean; on_battery: boolean; hot: boolean; temp: number | null; load: number | null; max_temp: number; max_load: number; user_paused: boolean; state: string; secs: number; finishing: boolean; limit_secs: number; slow_skipped: number; eta: number | null; meaning_ready: boolean; meaning_done: number; meaning_waiting: number; pictures_ready: boolean; pictures_waiting: number; shrinking: boolean; memory_mb: number; memory_resets: number };

export interface Overview {
  roots: string[];
  folders: Folder[];
  excluded: string[];
  counts: { all: number; image: number; pdf: number; text: number; failed: number; slow: number };
  /** Changes when files are added, changed or removed. */
  files_revision: number;
  suggestions: string[];
  saved: string[];
  settings: { theme?: string; view?: string; paused?: string; close_to_tray?: string; group?: string; include_code?: string; speed?: string; meaning?: string; pause_on_battery?: string; pictures?: string; photos?: string };
  status: Status;
  autostart: boolean;
  index_bytes: number;
  index_free_bytes: number;
  data_dir: string;
  program: string;
  skipped_code: number;
  skipped_projects: number;
  skipped_photos: number;
  /** Software project folders that were left out, at most 50, and those included by hand. */
  skipped_project_paths?: string[];
  included_projects?: string[];
  /** Files too large to read, which are found by name only. */
  too_large?: number;
}

export const fileName = (path: string) => path.split('/').pop() ?? path;

export const tilde = (path: string) => path.replace(/^\/home\/[^/]+/, '~');

export const folderName = (path: string) => tilde(path.split('/').slice(0, -1).join('/'));

/** The last two folders of a path, so a long path still says where the file is. */
export const shortFolder = (path: string) => {
  const parts = folderName(path).split('/').filter(Boolean);
  return parts.length > 2 ? `…/${parts.slice(-2).join('/')}` : folderName(path);
};

export const shortDate = (seconds: number) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });

export const duration = (seconds: number) =>
  seconds < 90 ? 'under a minute' : seconds < 5400 ? `about ${Math.round(seconds / 60)} min` : `about ${Math.round(seconds / 3600)} h`;

/** Why reading is not moving, in plain words. Empty when it is not paused. */
export const pausedText = (s: Status) =>
  s.shrinking
    ? 'Making the index smaller. This can take several minutes; reading carries on by itself afterwards.'
    : s.finishing
    ? `Pausing once it has finished ${s.current} (${s.secs} s so far)`
    : s.user_paused
      ? 'Reading is paused by you. Press Resume to carry on.'
      : s.hot
        ? 'Reading is paused while the processor is hot or busy. It carries on by itself.'
      : s.on_battery
        ? 'Reading is paused while on battery. Plug in, or turn off "Pause reading on battery" in Settings.'
        : 'Reading is paused';

export const slowNote = (n: number) => (n > 0 ? ` · ${n} too slow to read in full` : '');

export const bytes = (n: number) =>
  n < 1024 * 1024 ? `${Math.max(1, Math.round(n / 1024))} KB` : `${(n / 1024 / 1024).toFixed(1)} MB`;

/** Drags several files at once: one uri per line, and the paths as plain text. */
export const dragFiles = (e: DragEvent, paths: string[]) => {
  const uri = (path: string) => 'file://' + path.split('/').map(encodeURIComponent).join('/');
  e.dataTransfer.setData('text/uri-list', paths.map(uri).join('\r\n'));
  e.dataTransfer.setData('text/plain', paths.join('\n'));
  e.dataTransfer.effectAllowed = 'copy';
  // A small label so it is clear that several files are being carried.
  if (paths.length > 1) {
    const badge = document.createElement('div');
    badge.textContent = `${paths.length} files`;
    badge.style.cssText = 'position:absolute;top:-1000px;padding:4px 10px;border-radius:999px;background:#e8590c;color:#fff;font:600 12px sans-serif';
    document.body.appendChild(badge);
    e.dataTransfer.setDragImage(badge, 10, 10);
    window.setTimeout(() => badge.remove(), 0);
  }
};

/** Lets a result be dragged out of the window into a file manager or another app. */
export const dragFile = (e: DragEvent, path: string) => {
  const uri = 'file://' + path.split('/').map(encodeURIComponent).join('/');
  e.dataTransfer.setData('text/uri-list', uri);
  e.dataTransfer.setData('text/plain', path);
  e.dataTransfer.effectAllowed = 'copy';
};

/** How strongly to draw a match box: 1 for a word with a few matches, fading as it repeats in the file. */
export const fadeFor = (count: number) => (count <= 5 ? 1 : count <= 15 ? 0.6 : count <= 40 ? 0.35 : 0.2);

/** The fade of every mark, from how many marks its word has in the same picture. */
export const fades = (marks: { term: number }[]) => {
  const total = new Map<number, number>();
  marks.forEach((m) => total.set(m.term, (total.get(m.term) ?? 0) + 1));
  return marks.map((m) => fadeFor(total.get(m.term) ?? 1));
};

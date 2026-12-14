export interface Card {
  id: number;
  path: string;
  kind: 'text' | 'pdf' | 'image';
  modified: number;
  snippet: string;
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
  marks: { x: number; y: number; w: number; h: number }[];
  lines: { number: number; text: string }[];
  text: string;
}

export interface Library {
  roots: string[];
  files: number;
  failed: number;
  suggestions: string[];
  status: { indexing: boolean; done: number; total: number; current: string; problem: string | null };
}

export const fileName = (path: string) => path.split('/').pop() ?? path;

export const folderName = (path: string) => path.split('/').slice(0, -1).join('/').replace(/^\/home\/[^/]+/, '~');

export const shortDate = (seconds: number) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });

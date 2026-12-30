import { useEffect, useRef, useState } from 'react';

/** How long a button says that it copied. */
export const COPIED_MS = 1500;

/** Copies a text, or one that has to be asked for first, and says for a moment whether that worked. */
export function CopyButton({ text, label = 'Copy' }: { text: string | (() => Promise<string>); label?: string }) {
  const [said, setSaid] = useState('');
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const say = (word: string) => {
    setSaid(word);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setSaid(''), COPIED_MS);
  };
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(typeof text === 'string' ? text : await text());
      say('Copied');
    } catch {
      say('Could not copy');
    }
  };
  return <button className="button" aria-live="polite" onClick={copy}>{said || label}</button>;
}

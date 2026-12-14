import { useState } from 'react';

/** A value kept between launches, for choices that only concern the window. */
export function useStored<T extends string | number>(key: string, fallback: T): [T, (value: T) => void] {
  const [value, setValue] = useState<T>(() => {
    const saved = localStorage.getItem(`findling.${key}`);
    if (saved === null) return fallback;
    return (typeof fallback === 'number' ? Number(saved) || fallback : saved) as T;
  });
  return [
    value,
    (next) => {
      localStorage.setItem(`findling.${key}`, String(next));
      setValue(next);
    },
  ];
}

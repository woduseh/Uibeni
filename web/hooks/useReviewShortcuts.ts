import { useEffect, useRef } from 'react';

export function useReviewShortcuts(
  enabled: boolean,
  handle: (key: string, event: KeyboardEvent) => void,
) {
  const onKey = useRef(handle);
  onKey.current = handle;
  useEffect(() => {
    if (!enabled) return;
    function onKeyDown(event: KeyboardEvent) {
      if (
        event.defaultPrevented ||
        event.isComposing ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey
      ) {
        return;
      }
      const target = event.target instanceof HTMLElement ? event.target : null;
      const key = event.key.toLowerCase();
      if (key !== 'escape') {
        if (target?.isContentEditable || target?.closest('input, textarea, select')) return;
        if (
          (key === 'enter' || event.code === 'Space') &&
          target?.closest('button, a, [role="button"], [role="tab"]')
        )
          return;
      }
      if (event.repeat && !key.startsWith('arrow')) return;
      onKey.current(key, event);
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [enabled]);
}

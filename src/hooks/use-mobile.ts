import * as React from 'react';

const MOBILE_BREAKPOINT = 768;
/**
 * Portrait windows at or above this width fit a side-by-side push layout,
 * so they are treated as landscape for panel presentation (#3584).
 */
export const PORTRAIT_PUSH_FIT_WIDTH_PX = 1024;
const getServerSnapshot = () => false;
const mediaQueryStoreCache = new Map<
  string,
  {
    subscribe: (callback: () => void) => () => void;
    getSnapshot: () => boolean;
  }
>();

function getMediaQueryStore(query: string) {
  const cachedStore = mediaQueryStoreCache.get(query);
  if (cachedStore) {
    return cachedStore;
  }

  const store = {
    subscribe: (callback: () => void) => {
      const mql = window.matchMedia(query);
      if (mql.addEventListener) {
        mql.addEventListener('change', callback);
        return () => mql.removeEventListener('change', callback);
      }

      // Fallback for older browsers (e.g. Safari 13)
      mql.addListener(callback);
      return () => mql.removeListener(callback);
    },
    getSnapshot: () => window.matchMedia(query).matches,
  };

  mediaQueryStoreCache.set(query, store);
  return store;
}

export function useIsMobile(breakpoint = MOBILE_BREAKPOINT) {
  const query = React.useMemo(
    () => `(max-width: ${breakpoint - 1}px)`,
    [breakpoint],
  );
  const mediaQueryStore = React.useMemo(
    () => getMediaQueryStore(query),
    [query],
  );

  const isMobile = React.useSyncExternalStore(
    mediaQueryStore.subscribe,
    mediaQueryStore.getSnapshot,
    getServerSnapshot,
  );
  return !!isMobile;
}

export function useIsPortrait() {
  const mediaQueryStore = React.useMemo(
    () =>
      // #3584: a bare `(orientation: portrait)` also matched wide windows
      // where push would fit; gate on width so portrait >= 1024px behaves
      // as landscape.
      getMediaQueryStore(
        `(orientation: portrait) and (max-width: ${PORTRAIT_PUSH_FIT_WIDTH_PX - 1}px)`,
      ),
    [],
  );

  const isPortrait = React.useSyncExternalStore(
    mediaQueryStore.subscribe,
    mediaQueryStore.getSnapshot,
    getServerSnapshot,
  );
  return !!isPortrait;
}

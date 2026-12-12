import { useCallback, useSyncExternalStore } from "react";

import type { Keyed } from "../state/keyed";

/**
 * The value a key has, for a component that shows that one value: the component is drawn again
 * when that value is set or taken away, and for nothing else that is held
 * (docs/architecture.md, section 8.3, rule 1).
 */
export function useKeyed<K, V>(keyed: Keyed<K, V>, key: K): V | undefined {
  const subscribe = useCallback(
    (listener: () => void) => keyed.subscribe(key, listener),
    [keyed, key],
  );
  const read = useCallback(() => keyed.get(key), [keyed, key]);
  return useSyncExternalStore(subscribe, read, read);
}

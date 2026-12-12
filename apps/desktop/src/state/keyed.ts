/**
 * Values held by a key, with listeners for each key: whoever shows one value hears of that value
 * and of no other. The rows of the list are held this way, by the number of their download, so
 * that one changed download paints one row (docs/architecture.md, section 8.3, rule 1).
 *
 * Setting a value and telling its listeners takes the same time whatever else is held.
 */
export class Keyed<K, V> {
  private readonly values = new Map<K, V>();
  private readonly listeners = new Map<K, Set<() => void>>();

  get(key: K): V | undefined {
    return this.values.get(key);
  }

  has(key: K): boolean {
    return this.values.has(key);
  }

  get size(): number {
    return this.values.size;
  }

  /** The keys, the one that was set longest ago first. */
  keys(): IterableIterator<K> {
    return this.values.keys();
  }

  /** The key whose value was set longest ago. */
  oldestKey(): K | undefined {
    const first = this.values.keys().next();
    return first.done === true ? undefined : first.value;
  }

  /** Sets the value of a key and tells whoever listens for that key. */
  set(key: K, value: V): void {
    // Taken out first, so that the key stands behind every key that was set before it.
    this.values.delete(key);
    this.values.set(key, value);
    this.tell(key);
  }

  /** Takes a key away and tells whoever listens for it. Says whether it was there. */
  delete(key: K): boolean {
    const wasThere = this.values.delete(key);
    if (wasThere) {
      this.tell(key);
    }
    return wasThere;
  }

  /**
   * Puts `entries` in the place of everything that is held. A key whose value is the same as
   * before, by `same`, keeps the value it had, and its listeners are not told; the listeners of
   * every other key that was held or is held now are.
   */
  replace(entries: Iterable<readonly [K, V]>, same: (before: V, after: V) => boolean): void {
    const before = new Map(this.values);
    const changed: K[] = [];
    this.values.clear();
    for (const [key, value] of entries) {
      const held = before.get(key);
      if (held !== undefined && same(held, value)) {
        this.values.set(key, held);
      } else {
        this.values.set(key, value);
        changed.push(key);
      }
      before.delete(key);
    }
    for (const key of before.keys()) {
      changed.push(key);
    }
    for (const key of changed) {
      this.tell(key);
    }
  }

  /** Takes everything away and tells whoever listens for a key that was held. */
  clear(): void {
    const held = [...this.values.keys()];
    this.values.clear();
    for (const key of held) {
      this.tell(key);
    }
  }

  /**
   * Calls `listener` whenever the value of `key` is set or taken away. Returns a function that
   * ends that.
   */
  subscribe(key: K, listener: () => void): () => void {
    let listeners = this.listeners.get(key);
    if (listeners === undefined) {
      listeners = new Set();
      this.listeners.set(key, listeners);
    }
    const ofThisKey = listeners;
    ofThisKey.add(listener);
    return () => {
      ofThisKey.delete(listener);
      // A key nobody listens for keeps no set of its own: the keys come and go by the thousand.
      if (ofThisKey.size === 0 && this.listeners.get(key) === ofThisKey) {
        this.listeners.delete(key);
      }
    };
  }

  /** How many keys somebody listens for. */
  listenedKeys(): number {
    return this.listeners.size;
  }

  private tell(key: K): void {
    const listeners = this.listeners.get(key);
    if (listeners === undefined) {
      return;
    }
    for (const listener of [...listeners]) {
      listener();
    }
  }
}

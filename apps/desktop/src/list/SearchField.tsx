import { useEffect, useState } from "react";
import { useStore } from "zustand";

import type { ListStore } from "../state/listStore";
import { strings } from "../strings";

/**
 * How long the typing has to pause before the engine is asked: a third of a second. A text is
 * looked for in every download on record, which takes the engine up to a tenth of a second
 * with a hundred thousand of them (docs/phase-5b-plan.md, section 4.2).
 */
export const SEARCH_PAUSE_MS = 333;

/**
 * The most characters a search holds. The engine takes a text of a kibibyte; this many
 * characters are at most three quarters of one, whatever they are.
 */
export const SEARCH_MOST_CHARACTERS = 256;

export interface SearchFieldProps {
  list: ListStore;
}

/**
 * The field in which a text is looked for among the downloads, in their names and their
 * addresses. The engine looks; the page holds what is typed and asks when the typing has
 * paused, or at once when Enter is pressed. A timer runs only while something was typed that
 * has not been asked for yet.
 */
export function SearchField({ list }: SearchFieldProps) {
  const asked = useStore(list.window, (state) => state.query.text);
  const [typed, setTyped] = useState(asked);

  useEffect(() => {
    if (typed === asked) {
      return undefined;
    }
    const timer = setTimeout(() => {
      list.setQuery({ text: typed });
    }, SEARCH_PAUSE_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [list, typed, asked]);

  return (
    <input
      type="search"
      aria-label={strings.list.searchLabel}
      placeholder={strings.list.search}
      maxLength={SEARCH_MOST_CHARACTERS}
      value={typed}
      className="w-64 rounded border border-line bg-surface px-2 py-1"
      onChange={(event) => {
        setTyped(event.target.value);
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          list.setQuery({ text: typed });
        }
      }}
    />
  );
}

import { useStore } from "zustand";

import type { Announcer, Said } from "../state/announcer";
import { formatCount } from "../state/format";
import { strings } from "../strings";

export interface AnnouncementsProps {
  announcer: Announcer;
}

/** What one saying reads as. */
export function textOf(said: Said): string {
  switch (said.kind) {
    case "text":
      return said.text;
    case "state":
      return strings.said.state(said.name, strings.list.states[said.state]);
    case "states": {
      const parts = said.byState.map(([state, count]) =>
        strings.said.statePart(formatCount(count), strings.list.states[state]),
      );
      return strings.said.states(
        strings.counted.downloads(said.count, formatCount(said.count)),
        parts.join(", "),
      );
    }
  }
}

/**
 * What the page says to a screen reader beside what it shows: what a command did, and the
 * state a download somebody follows has come to (docs/architecture.md, section 8.4). It is a
 * log that is read out as it grows, and is not drawn: everything in it can be seen in the list.
 */
export function Announcements({ announcer }: AnnouncementsProps) {
  const messages = useStore(announcer.said, (state) => state.messages);
  return (
    <div role="log" aria-label={strings.said.label} className="sr-only">
      {messages.map((said) => (
        <p key={said.serial}>{textOf(said)}</p>
      ))}
    </div>
  );
}

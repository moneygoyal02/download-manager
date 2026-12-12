import type { Notice } from "../list/offers";
import { strings } from "../strings";

export interface NoticeBarProps {
  /** What there is to show. `null`: nothing, and the bar is not there. */
  notice: Notice | null;
  onDismiss(): void;
}

/**
 * What a command left undone, with the reasons, above the list: said at once to whoever
 * listens, and shown until it is dismissed or the next command is given.
 */
export function NoticeBar({ notice, onDismiss }: NoticeBarProps) {
  if (notice === null) {
    return null;
  }
  return (
    <div role="alert" className="flex items-start gap-3 border-b border-line px-3 py-2">
      <div className="min-w-0 flex-1">
        <p className="text-danger">{notice.heading}</p>
        {notice.lines.length > 0 && (
          <ul className="mt-1 list-disc pl-5">
            {notice.lines.map((line) => (
              <li key={line} className="[overflow-wrap:anywhere]">
                {line}
              </li>
            ))}
          </ul>
        )}
      </div>
      <button
        type="button"
        className="shrink-0 rounded border border-line px-2 py-0.5"
        onClick={onDismiss}
      >
        {strings.commands.dismiss}
      </button>
    </div>
  );
}

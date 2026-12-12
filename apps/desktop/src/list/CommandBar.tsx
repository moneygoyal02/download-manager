import { Fragment, useId, useState, type KeyboardEvent } from "react";

import { formatCount } from "../state/format";
import { strings } from "../strings";
import type { Place } from "./DownloadsTable";
import { BAR_ACTIONS, type Action, type Offer } from "./offers";

/** The name the last button of the toolbar has in the document: the keys go back to it. */
export const MORE_BUTTON_ID = "commands-more";

export interface CommandBarProps {
  /** Every command with whether it is offered, and why not where it is not. */
  offers: { readonly [A in Action]: Offer };
  onRun(action: Action): void;
  /**
   * The last button was pressed: the commands without a button of their own are asked for,
   * below it, or are to go where they are shown.
   */
  onMore(at: Place): void;
  /** Those commands are shown at this moment. */
  moreIsOpen: boolean;
  /** How many downloads are selected one by one. */
  selected: number;
  /** Everything that is listed is selected as a whole. */
  everything: boolean;
  /** How many downloads are listed, as the engine last said. */
  matching: number | null;
  onSelectAll(): void;
  onClear(): void;
}

const BUTTON =
  "shrink-0 whitespace-nowrap rounded border border-line px-2 py-0.5 aria-disabled:cursor-default aria-disabled:text-content-muted aria-disabled:opacity-60";

/**
 * The line above the list: the commands for what is selected, and what is selected
 * (docs/phase-5b-plan.md, section 4.4).
 *
 * The commands are a toolbar: one stop for the Tab key, and the arrows, Home and End move
 * among its buttons. A command that is not offered stays a button that can be reached, and
 * says why it is not offered to whoever rests on it or asks it. The commands that are used
 * less have no button of their own: the last button shows them as a menu. The line is there
 * whatever is selected, so that selecting a row moves no row.
 */
export function CommandBar({
  offers,
  onRun,
  onMore,
  moreIsOpen,
  selected,
  everything,
  matching,
  onSelectAll,
  onClear,
}: CommandBarProps) {
  /** The button of the toolbar the Tab key leads to: the one that had the focus last. */
  const [reached, setReached] = useState(0);
  const reasons = useId();

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const buttons = [...event.currentTarget.querySelectorAll("button")];
    const from = buttons.indexOf(event.target as HTMLButtonElement);
    if (from < 0) {
      return;
    }
    let to: number;
    switch (event.key) {
      case "ArrowRight":
        to = (from + 1) % buttons.length;
        break;
      case "ArrowLeft":
        to = (from - 1 + buttons.length) % buttons.length;
        break;
      case "Home":
        to = 0;
        break;
      case "End":
        to = buttons.length - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    buttons[to]?.focus();
  };

  const count = matching === null ? null : formatCount(matching);
  const says = everything
    ? count === null
      ? strings.selection.everythingNotCounted
      : strings.selection.everything(count)
    : selected > 0
      ? strings.selection.some(formatCount(selected))
      : null;

  return (
    <div className="flex min-h-9 flex-wrap items-center gap-x-3 gap-y-1 border-b border-line px-3 py-1">
      <div
        role="toolbar"
        aria-label={strings.commands.toolbar}
        className="flex items-center gap-1"
        onKeyDown={onKeyDown}
      >
        {BAR_ACTIONS.map((action, index) => {
          const offer = offers[action];
          const reason = `${reasons}-${action}`;
          return (
            <Fragment key={action}>
              <button
                type="button"
                className={BUTTON}
                tabIndex={index === reached ? 0 : -1}
                aria-disabled={offer.offered ? undefined : true}
                aria-describedby={offer.why === null ? undefined : reason}
                title={offer.why ?? undefined}
                onFocus={() => {
                  setReached(index);
                }}
                onClick={() => {
                  onRun(action);
                }}
              >
                {strings.commands.labels[action]}
              </button>
              {offer.why !== null && (
                <span id={reason} hidden>
                  {offer.why}
                </span>
              )}
            </Fragment>
          );
        })}
        <button
          type="button"
          id={MORE_BUTTON_ID}
          className={BUTTON}
          tabIndex={reached === BAR_ACTIONS.length ? 0 : -1}
          aria-haspopup="menu"
          aria-expanded={moreIsOpen}
          onFocus={() => {
            setReached(BAR_ACTIONS.length);
          }}
          onClick={(event) => {
            const box = event.currentTarget.getBoundingClientRect();
            onMore({ x: box.left, y: box.bottom });
          }}
        >
          {strings.commands.more}
        </button>
      </div>
      <div className="ml-auto flex items-center gap-2 text-xs text-content-muted">
        {says !== null && <span className="whitespace-nowrap">{says}</span>}
        {!everything && matching !== null && matching > 0 && count !== null && (
          <button type="button" className={BUTTON} onClick={onSelectAll}>
            {strings.selection.selectAll(count)}
          </button>
        )}
        {(everything || selected > 0) && (
          <button type="button" className={BUTTON} onClick={onClear}>
            {strings.selection.clear}
          </button>
        )}
      </div>
    </div>
  );
}

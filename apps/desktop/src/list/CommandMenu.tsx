import { Fragment, useEffect, useId, useRef, type CSSProperties, type KeyboardEvent } from "react";

import { strings } from "../strings";
import type { Place } from "./DownloadsTable";
import { type Action, type Offer } from "./offers";

export interface CommandMenuProps {
  /** Where the menu is shown, in the pixels of the window. `null`: it is not shown. */
  at: Place | null;
  /** What the menu is called. */
  label: string;
  /** The commands it offers, in their order. `null`: a line between two groups. */
  rows: readonly (Action | null)[];
  offers: { readonly [A in Action]: Offer };
  onRun(action: Action): void;
  /** The menu is to go: a command was chosen, or the user left it. */
  onClose(): void;
}

/**
 * Commands as a menu: at the row that was pointed at, for what is selected, and below the last
 * button of the toolbar, for the commands that have no button of their own
 * (docs/phase-5b-plan.md, section 4.4). It offers by the same rules as the toolbar.
 *
 * It is a list of buttons with the keys of a menu: the arrows, Home and End move among them,
 * Escape and the Tab key leave it, and a click beside it leaves it too. A command that is not
 * offered can be reached, and says why.
 */
export function CommandMenu(props: CommandMenuProps) {
  const { at } = props;
  if (at === null) {
    return null;
  }
  return <OpenMenu {...props} at={at} />;
}

function OpenMenu({ at, label, rows, offers, onRun, onClose }: CommandMenuProps & { at: Place }) {
  const menu = useRef<HTMLDivElement>(null);
  const reasons = useId();

  // The keys go to the menu when it opens: to its first command.
  useEffect(() => {
    menu.current?.querySelector("button")?.focus();
  }, [at]);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const buttons = [...event.currentTarget.querySelectorAll("button")];
    const from = buttons.indexOf(event.target as HTMLButtonElement);
    let to: number;
    switch (event.key) {
      case "Escape":
      case "Tab":
        event.preventDefault();
        onClose();
        return;
      case "ArrowDown":
        to = (from + 1) % buttons.length;
        break;
      case "ArrowUp":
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

  return (
    <>
      {/* What lies beside the menu: a click there leaves it, and reaches nothing else. */}
      <div
        aria-hidden="true"
        className="fixed inset-0 z-20"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        ref={menu}
        role="menu"
        // The keys are on one of its commands; the menu itself is reached by none.
        tabIndex={-1}
        aria-label={label}
        className="command-menu fixed z-30 flex w-44 flex-col rounded border border-line bg-surface py-1"
        // Where it was asked for. The style sheet keeps it inside the window (`.command-menu`).
        style={
          { "--menu-x": `${String(at.x)}px`, "--menu-y": `${String(at.y)}px` } as CSSProperties
        }
        onKeyDown={onKeyDown}
      >
        {rows.map((action, index) => {
          if (action === null) {
            return (
              <div
                key={`line-${String(index)}`}
                role="separator"
                className="my-1 border-t border-line"
              />
            );
          }
          const offer = offers[action];
          const reason = `${reasons}-${action}`;
          return (
            <Fragment key={action}>
              <button
                type="button"
                role="menuitem"
                tabIndex={-1}
                className="px-3 py-1 text-left hover:bg-surface-muted focus-visible:bg-surface-muted aria-disabled:cursor-default aria-disabled:text-content-muted aria-disabled:opacity-60"
                aria-disabled={offer.offered ? undefined : true}
                aria-describedby={offer.why === null ? undefined : reason}
                title={offer.why ?? undefined}
                onClick={() => {
                  onRun(action);
                  if (offer.offered) {
                    onClose();
                  }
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
      </div>
    </>
  );
}

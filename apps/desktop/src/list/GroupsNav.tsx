import type { DownloadCounts } from "@dlm/protocol";

import { formatCount } from "../state/format";
import { countOf, GROUPS, type GroupId } from "../state/groups";
import { strings } from "../strings";

export interface GroupsNavProps {
  /** The counts as the engine last gave them. `null` until it has counted. */
  counts: DownloadCounts | null;
  /** The group the list shows, or `null` while another view is shown. */
  shown: GroupId | null;
  onChoose(group: GroupId): void;
}

const BUTTON =
  "flex w-full items-baseline rounded px-2 py-1 text-left aria-[current=page]:bg-surface-muted aria-[current=page]:font-semibold";

/**
 * The groups beside the list: sets of states, each with how many downloads it holds
 * (docs/phase-5b-plan.md, section 4.2). The counts are the engine's, from one request; the
 * page adds up the states of a group and counts no rows. Until the engine has counted, a group
 * has its name and no number.
 */
export function GroupsNav({ counts, shown, onChoose }: GroupsNavProps) {
  return (
    <>
      {GROUPS.map((group) => (
        <li key={group}>
          <button
            type="button"
            aria-current={group === shown ? "page" : undefined}
            className={BUTTON}
            onClick={() => {
              onChoose(group);
            }}
          >
            <span className="min-w-0 flex-1 truncate">{strings.groups[group]}</span>
            {counts !== null && (
              <>
                {/* A space of its own, so that the name of the button reads "Paused 12" to
                    whoever hears it, however the two parts are laid out. */}{" "}
                <span className="shrink-0 pl-2 tabular-nums text-content-muted">
                  {formatCount(countOf(group, counts))}
                </span>
              </>
            )}
          </button>
        </li>
      ))}
    </>
  );
}

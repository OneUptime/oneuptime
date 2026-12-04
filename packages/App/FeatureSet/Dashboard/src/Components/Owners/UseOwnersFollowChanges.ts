import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "Common/Types/ObjectID";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import ProjectUtil from "Common/UI/Utils/Project";
import useLiveRefresh, {
  LiveRefreshChange,
} from "Common/UI/Utils/UseLiveRefresh";

/*
 * ONE RECORD'S OWNERS, AS SOMEONE ELSE ADDS OR TAKES ONE OFF (#12715).
 *
 * The owner tables of incidents and alerts announce every owner added and
 * taken off (#12591). A part that shows one record's owners - its Owners
 * page (OwnersCard) and its overview's header (useEventOwners) - hears them
 * for the project on show and reads the record's owners again:
 *
 *   - an owner added names only its new row, which may be any record's, so
 *     the record's owners are read to see;
 *   - an owner taken off is read for only when it is one on show, or while
 *     a read is on its way, whose answer may still hold it;
 *   - at once for the first change, then at most once every
 *     LIVE_ROWS_MIN_INTERVAL_IN_MS however many follow, and never while the
 *     tab is hidden (useLiveRefresh).
 *
 * An owner table that announces nothing - a monitor's, a runbook's - is not
 * heard at all: the part reads its owners when it loads and after the
 * reader's own changes, as before.
 */

export interface UseOwnersFollowChangesOptions {
  ownerUserModelType: { new (): BaseModel };
  ownerTeamModelType: { new (): BaseModel };
  // False hears nothing: no project, or no record on show.
  isEnabled: boolean;
  // The ids of the owner rows on show, as an event names them (lower case).
  getOwnerRowIdsOnShow: () => ReadonlySet<string>;
  // Whether a read of the owners is on its way.
  isReadInFlight: () => boolean;
  // Reads the owners again, keeping what is on show while it does.
  refresh: () => Promise<void>;
}

// An owner row's id as a change names it.
export function toOwnerRowKey(rowId: ObjectID | string): string {
  return rowId.toString().toLowerCase();
}

// Whether a change to an owner table may move the owners on show.
export function isOwnerChangeRelevant(data: {
  change: LiveRefreshChange;
  ownerRowIdsOnShow: ReadonlySet<string>;
  isReadInFlight: boolean;
}): boolean {
  if (data.change.eventType === ModelEventType.Create) {
    return true;
  }

  return (
    data.isReadInFlight ||
    data.ownerRowIdsOnShow.has(data.change.modelId.toLowerCase())
  );
}

const useOwnersFollowChanges: (
  options: UseOwnersFollowChangesOptions,
) => void = (options: UseOwnersFollowChangesOptions): void => {
  useLiveRefresh({
    modelTypes: [options.ownerUserModelType, options.ownerTeamModelType],
    isEnabled: options.isEnabled,
    getTenantId: (): ObjectID | null => {
      return ProjectUtil.getCurrentProjectId();
    },
    isRelevant: (change: LiveRefreshChange): boolean => {
      return isOwnerChangeRelevant({
        change,
        ownerRowIdsOnShow: options.getOwnerRowIdsOnShow(),
        isReadInFlight: options.isReadInFlight(),
      });
    },
    refresh: options.refresh,
  });
};

export default useOwnersFollowChanges;

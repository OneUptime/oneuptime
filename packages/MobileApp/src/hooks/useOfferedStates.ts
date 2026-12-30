import { useMemo } from "react";
import type { UseQueryResult } from "@tanstack/react-query";
import type { RecordLabel } from "../api/recordPeople";
import type { FilterableList } from "../filters/recordFilters";
import {
  getOfferedStates,
  type OfferedRuleState,
} from "../utils/offeredStates";
import { useRecordLabels } from "./useRecordOwnersAndLabels";

/*
 * The states a record's Change State offers (utils/offeredStates): the
 * project's that come after the one it is in, less the ones that are for
 * other labels than the record's. The labels are the ones its page shows,
 * read once for both.
 */
export function useOfferedStates<T extends OfferedRuleState>(data: {
  list: FilterableList;
  projectId: string;
  recordId: string;
  states: Array<T> | undefined;
  currentStateId: string | undefined;
}): Array<T> {
  const { list, projectId, recordId, states, currentStateId } = data;
  const labels: UseQueryResult<Array<RecordLabel>, Error> = useRecordLabels(
    list,
    projectId,
    recordId,
  );

  return useMemo((): Array<T> => {
    return getOfferedStates<T>({
      states: states ?? [],
      labelIds: labels.data?.map((label: RecordLabel): string => {
        return label.id;
      }),
      currentStateId,
    });
  }, [states, labels.data, currentStateId]);
}

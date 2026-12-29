import type { AxiosResponse } from "axios";
import apiClient from "./client";
import { isRefusedSelect } from "./refusedSelect";

/*
 * THE STATES OF A PROJECT'S INCIDENTS OR ALERTS, read here for all four kinds
 * of record that walk down them: an episode's states are the incident or the
 * alert states, so there is no list of its own to ask for.
 */
export type EventStateList = "incident-state" | "alert-state";

/*
 * All of them: the list is in the order records walk down it, so what a
 * shorter read leaves out is its end, the resolved state. It stopped at
 * twenty, and a project with more states than that could resolve nothing
 * from its phones - easily reached now that a state can be for some labels
 * alone, and each kind of alert has steps of its own (utils/offeredStates).
 */
const EVENT_STATES_LIMIT: number = 1000;

const STATE_BASE_SELECT: Record<string, unknown> = {
  _id: true,
  name: true,
  color: true,
  isResolvedState: true,
  isAcknowledgedState: true,
  isCreatedState: true,
  order: true,
};

// And what says which of them a record is offered (utils/offeredStates).
const STATE_SELECT: Record<string, unknown> = {
  ...STATE_BASE_SELECT,
  isArchived: true,
  onlyForLabels: { _id: true },
};

export async function fetchEventStates<T>(
  projectId: string,
  list: EventStateList,
): Promise<T[]> {
  const read: (select: Record<string, unknown>) => Promise<T[]> = async (
    select: Record<string, unknown>,
  ): Promise<T[]> => {
    const response: AxiosResponse = await apiClient.post(
      `/api/${list}/get-list?skip=0&limit=${EVENT_STATES_LIMIT}`,
      {
        query: {},
        select,
        sort: { order: "ASC" },
      },
      {
        headers: { tenantid: projectId },
      },
    );
    return response.data.data;
  };

  try {
    return await read(STATE_SELECT);
  } catch (err: unknown) {
    // A server older than the columns: every state is offered, as it was.
    if (!isRefusedSelect(err)) {
      throw err;
    }
    return read(STATE_BASE_SELECT);
  }
}

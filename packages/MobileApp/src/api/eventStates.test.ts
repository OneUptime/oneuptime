import type { AxiosError } from "axios";
import apiClient from "./client";
import { fetchAlertEpisodeStates } from "./alertEpisodes";
import { fetchAlertStates } from "./alerts";
import { fetchEventStates } from "./eventStates";
import { fetchIncidentEpisodeStates } from "./incidentEpisodes";
import { fetchIncidentStates } from "./incidents";
import { makeAlertState, makeListResponse } from "../__tests__/testSupport";
import type { AlertState } from "./types";
import { beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("./client", () => {
  return {
    __esModule: true,
    default: {
      post: jest.fn(),
    },
  };
});

const post: jest.Mock = apiClient.post as unknown as jest.Mock;

interface SentBody {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
}

function bodies(): Array<SentBody> {
  return post.mock.calls.map((call: Array<unknown>): SentBody => {
    return call[1] as SentBody;
  });
}

function refusal(status: number): AxiosError {
  return { isAxiosError: true, response: { status } } as unknown as AxiosError;
}

const ROWS: Array<AlertState> = [
  makeAlertState({ _id: "state-created" }),
  makeAlertState({
    _id: "state-csr",
    name: "CSR sent",
    isCreatedState: false,
    onlyForLabels: [{ _id: "label-tls" }],
  }),
];

beforeEach(() => {
  post.mockReset();
  post.mockResolvedValue({ data: makeListResponse<AlertState>(ROWS) } as never);
});

/*
 * One read for the states incidents, alerts and their episodes walk down.
 * What it asks for is what a phone can offer: without a state's labels, the
 * steps of a certificate's renewal are a choice on a full disk.
 */
describe("the states of a project's incidents or alerts", () => {
  test.each([
    ["alerts", fetchAlertStates, "alert-state"],
    ["alert episodes", fetchAlertEpisodeStates, "alert-state"],
    ["incidents", fetchIncidentStates, "incident-state"],
    ["incident episodes", fetchIncidentEpisodeStates, "incident-state"],
  ])(
    "for %s are read with what says who is offered them",
    async (
      _kind: string,
      read: (projectId: string) => Promise<Array<unknown>>,
      list: string,
    ) => {
      expect(await read("project-1")).toEqual(ROWS);

      expect(post).toHaveBeenCalledTimes(1);
      expect(post.mock.calls[0]![0]).toBe(
        `/api/${list}/get-list?skip=0&limit=1000`,
      );
      expect(post.mock.calls[0]![2]).toEqual({
        headers: { tenantid: "project-1" },
      });
      expect(bodies()[0]).toEqual({
        query: {},
        select: {
          _id: true,
          name: true,
          color: true,
          isResolvedState: true,
          isAcknowledgedState: true,
          isCreatedState: true,
          order: true,
          isArchived: true,
          onlyForLabels: { _id: true },
        },
        sort: { order: "ASC" },
      });
    },
  );

  test("are read again without it from a server older than the columns", async () => {
    post.mockRejectedValueOnce(refusal(400) as never);

    expect(await fetchEventStates("project-1", "alert-state")).toEqual(ROWS);

    expect(post).toHaveBeenCalledTimes(2);
    expect(bodies()[1]!.select).toEqual({
      _id: true,
      name: true,
      color: true,
      isResolvedState: true,
      isAcknowledgedState: true,
      isCreatedState: true,
      order: true,
    });
  });

  test("are not read again when the server is down or says no to the reader", async () => {
    for (const status of [401, 403, 500, 502]) {
      post.mockReset();
      post.mockRejectedValueOnce(refusal(status) as never);

      await expect(
        fetchEventStates("project-1", "incident-state"),
      ).rejects.toEqual(refusal(status));
      expect(post).toHaveBeenCalledTimes(1);
    }
  });
});

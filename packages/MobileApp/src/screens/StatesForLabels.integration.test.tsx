import React from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import type { QueryClient } from "@tanstack/react-query";
import apiClient from "../api/client";
import IncidentDetailScreen from "./IncidentDetailScreen";
import AlertDetailScreen from "./AlertDetailScreen";
import IncidentEpisodeDetailScreen from "./IncidentEpisodeDetailScreen";
import AlertEpisodeDetailScreen from "./AlertEpisodeDetailScreen";
import {
  createQueryWrapper,
  createTestQueryClient,
  makeAlert,
  makeAlertEpisode,
  makeIncident,
  makeIncidentEpisode,
  makeIncidentState,
} from "../__tests__/testSupport";
import type {
  AlertEpisodeItem,
  AlertItem,
  IncidentEpisodeItem,
  IncidentItem,
  IncidentState,
} from "../api/types";

/*
 * CHANGE STATE OFFERS A RECORD THE STATES IT MAY GO TO, AND NO OTHER.
 *
 * It lists the state the record is in and the ones after it: the server
 * refuses every move back up the list, so a resolved record is not offered
 * Reopen, and one in its last state has no Change State (#22076). And a state
 * for some labels alone is not in the sheet of a record without them
 * (#13775): the steps of a certificate's renewal are for the label
 * "certificate", so on a phone too an acknowledged full disk goes on to
 * Resolved, and a certificate to CSR Sent to Customer first.
 *
 * The rule has its own suite (utils/offeredStates.test.ts); here the screens,
 * the reads and the cache are real and only HTTP is replaced, so what is
 * asked of the server and what the sheet lists are held together, on all four
 * records.
 */
jest.mock("../api/client", () => {
  return { __esModule: true, default: { post: jest.fn() } };
});
jest.mock("../hooks/useScreenPadding", () => {
  return {
    useScreenPadding: () => {
      return 40;
    },
  };
});
jest.mock("expo-haptics", () => {
  return {
    NotificationFeedbackType: { Success: "success", Error: "error" },
    ImpactFeedbackStyle: { Light: "light", Medium: "medium" },
    notificationAsync: jest.fn(),
    impactAsync: jest.fn(),
    selectionAsync: jest.fn(),
  };
});

const PROJECT_ID: string = "project-certificates";
const RECORD_ID: string = "record-1";
const TITLE: string = "shop.example.com expires in 14 days";
const CERTIFICATE_LABEL: string = "label-certificate";
const DISK_LABEL: string = "label-disk";

const CREATED: IncidentState = makeIncidentState({
  _id: "created",
  name: "Created",
  order: 1,
});
const ACKNOWLEDGED: IncidentState = makeIncidentState({
  _id: "acknowledged",
  name: "Acknowledged",
  isCreatedState: false,
  isAcknowledgedState: true,
  order: 2,
});
const CSR_SENT: IncidentState = makeIncidentState({
  _id: "csr-sent",
  name: "CSR Sent to Customer",
  isCreatedState: false,
  order: 3,
  onlyForLabels: [{ _id: CERTIFICATE_LABEL }],
});
const ON_HOLD: IncidentState = makeIncidentState({
  _id: "on-hold",
  name: "On Hold",
  isCreatedState: false,
  order: 4,
  isArchived: true,
});
const RESOLVED: IncidentState = makeIncidentState({
  _id: "resolved",
  name: "Resolved",
  isCreatedState: false,
  isResolvedState: true,
  order: 5,
});
const CLOSED: IncidentState = makeIncidentState({
  _id: "closed",
  name: "Closed",
  isCreatedState: false,
  order: 6,
});
const STATES: Array<IncidentState> = [
  CREATED,
  ACKNOWLEDGED,
  CSR_SENT,
  ON_HOLD,
  RESOLVED,
];

interface DetailProps {
  route: { params: Record<string, string> };
  navigation: Record<string, unknown>;
}

interface RecordCase {
  noun: string;
  // What its endpoints start with, and the list its states are of.
  kind: string;
  states: "incident-state" | "alert-state";
  stateField: "currentIncidentState" | "currentAlertState";
  stateIdField: "incidentStateId" | "alertStateId";
  idParam: string;
  component: React.ComponentType<DetailProps>;
  record: IncidentItem | AlertItem | IncidentEpisodeItem | AlertEpisodeItem;
}

const CASES: Array<RecordCase> = [
  {
    noun: "incident",
    kind: "incident",
    states: "incident-state",
    stateField: "currentIncidentState",
    stateIdField: "incidentStateId",
    idParam: "incidentId",
    component:
      IncidentDetailScreen as unknown as React.ComponentType<DetailProps>,
    record: makeIncident(),
  },
  {
    noun: "alert",
    kind: "alert",
    states: "alert-state",
    stateField: "currentAlertState",
    stateIdField: "alertStateId",
    idParam: "alertId",
    component: AlertDetailScreen as unknown as React.ComponentType<DetailProps>,
    record: makeAlert(),
  },
  {
    noun: "incident episode",
    kind: "incident-episode",
    states: "incident-state",
    stateField: "currentIncidentState",
    stateIdField: "incidentStateId",
    idParam: "episodeId",
    component:
      IncidentEpisodeDetailScreen as unknown as React.ComponentType<DetailProps>,
    record: makeIncidentEpisode(),
  },
  {
    noun: "alert episode",
    kind: "alert-episode",
    states: "alert-state",
    stateField: "currentAlertState",
    stateIdField: "alertStateId",
    idParam: "episodeId",
    component:
      AlertEpisodeDetailScreen as unknown as React.ComponentType<DetailProps>,
    record: makeAlertEpisode(),
  },
];

interface RequestBody {
  select?: Record<string, unknown>;
  data?: Record<string, string>;
}

const postMock: jest.Mock = apiClient.post as unknown as jest.Mock;
let client: QueryClient;

interface Served {
  state: IncidentState;
  // Null: they cannot be read.
  labels: Array<string> | null;
  // The project's states. STATES when it does not say.
  states?: Array<IncidentState>;
}

// The server of one record. It moves the record into the state it is sent.
function serve(record: RecordCase, data: Served): void {
  const states: Array<IncidentState> = data.states ?? STATES;

  postMock.mockImplementation(async (url: string, body: RequestBody) => {
    const endpoint: string = url.split("/")[2]!;

    if (endpoint === `${record.kind}-state-timeline` && body.data) {
      data.state = states.find((state: IncidentState): boolean => {
        return state._id === body.data![record.stateIdField];
      })!;
    }

    const isLabelRead: boolean =
      endpoint === record.kind &&
      Boolean(body.select?.["labels"]) &&
      !body.select?.["title"];

    if (isLabelRead && data.labels === null) {
      throw new Error("Connection lost");
    }

    let rows: Array<unknown> = [];

    if (isLabelRead) {
      rows = [
        {
          _id: RECORD_ID,
          labels: data.labels!.map((id: string) => {
            return { _id: id, name: id };
          }),
        },
      ];
    } else if (endpoint === record.kind) {
      rows = [
        {
          ...record.record,
          _id: RECORD_ID,
          title: TITLE,
          [record.stateField]: data.state,
        },
      ];
    } else if (endpoint === record.states) {
      rows = states;
    }

    return { data: { data: rows, count: rows.length } };
  });
}

// Opens the record, and waits for its states and labels.
async function openRecord(record: RecordCase): Promise<void> {
  const Component: React.ComponentType<DetailProps> = record.component;

  await render(
    <Component
      route={{ params: { projectId: PROJECT_ID, [record.idParam]: RECORD_ID } }}
      navigation={{}}
    />,
    { wrapper: createQueryWrapper(client) },
  );
  await screen.findByText(TITLE);
  await waitFor(() => {
    expect(client.isFetching()).toBe(0);
  });
}

function changeStateButton(
  record: RecordCase,
): ReturnType<typeof screen.queryByTestId> {
  return screen.queryByTestId(`${record.kind}-change-state-button`);
}

// Opens the record and its Change State sheet.
async function openStateSheet(record: RecordCase): Promise<void> {
  await openRecord(record);
  await fireEvent.press(changeStateButton(record)!);
  await screen.findByTestId("state-picker-sheet");
}

// What the sheet lists, from its top: the state the record is in, marked so.
function listed(): Array<string> {
  return screen
    .getAllByTestId(/^state-option-/)
    .map((row: ReturnType<typeof screen.getByTestId>): string => {
      return String(row.props["accessibilityLabel"]);
    });
}

async function pick(state: IncidentState): Promise<void> {
  await fireEvent.press(screen.getByTestId(`state-option-${state._id}`));
  await fireEvent.press(screen.getByTestId("state-picker-confirm"));
}

// The states the record was moved into, as the server was asked.
function statesSent(record: RecordCase): Array<string | undefined> {
  return (postMock.mock.calls as Array<[string, RequestBody]>)
    .filter(([url, body]: [string, RequestBody]): boolean => {
      return (
        url.split("/")[2] === `${record.kind}-state-timeline` &&
        Boolean(body.data)
      );
    })
    .map(([, body]: [string, RequestBody]): string | undefined => {
      return body.data![record.stateIdField];
    });
}

beforeEach(() => {
  client = createTestQueryClient();
  postMock.mockReset();
});

afterEach(() => {
  client.clear();
});

describe.each(CASES)(
  "Change State on an $noun goes on down the list",
  (record: RecordCase) => {
    test("it lists the state it is in and the ones after it, and none before", async () => {
      serve(record, {
        state: ACKNOWLEDGED,
        labels: [],
        states: [CREATED, ACKNOWLEDGED, RESOLVED, CLOSED],
      });

      await openStateSheet(record);

      expect(listed()).toEqual(["Acknowledged, Current", "Resolved", "Closed"]);
    });

    test("a resolved one may be closed, and is not offered to be reopened", async () => {
      serve(record, {
        state: RESOLVED,
        labels: [],
        states: [CREATED, ACKNOWLEDGED, RESOLVED, CLOSED],
      });

      await openStateSheet(record);

      expect(listed()).toEqual(["Resolved, Current", "Closed"]);
      expect(screen.queryByText(/reopen/i)).toBeNull();
      expect(screen.queryByLabelText(/reopen/i)).toBeNull();

      await pick(CLOSED);

      await waitFor(() => {
        expect(statesSent(record)).toEqual(["closed"]);
      });
    });

    test("one in the last state is not offered it, and keeps its other actions", async () => {
      serve(record, { state: RESOLVED, labels: [] });

      await openRecord(record);

      expect(changeStateButton(record)).toBeNull();
      expect(screen.queryByLabelText(/reopen/i)).toBeNull();
      expect(
        screen.getByTestId(`${record.kind}-change-severity-button`),
      ).toBeTruthy();
    });

    test("moved into the last state, it is not offered it any more", async () => {
      serve(record, { state: ACKNOWLEDGED, labels: [] });

      await openStateSheet(record);
      await pick(RESOLVED);

      await waitFor(() => {
        expect(changeStateButton(record)).toBeNull();
      });
      expect(statesSent(record)).toEqual(["resolved"]);
      expect(screen.queryByTestId("state-picker-sheet")).toBeNull();
    });

    test("the sheet closes when a teammate resolves it meanwhile", async () => {
      const served: Served = { state: ACKNOWLEDGED, labels: [] };
      serve(record, served);

      await openStateSheet(record);

      served.state = RESOLVED;
      await act(async () => {
        await client.invalidateQueries();
      });

      await waitFor(() => {
        expect(screen.queryByTestId("state-picker-sheet")).toBeNull();
      });
      expect(changeStateButton(record)).toBeNull();
      expect(statesSent(record)).toEqual([]);
    });
  },
);

describe.each(CASES)(
  "Change State on an $noun, where a state is for certificates alone",
  (record: RecordCase) => {
    test("a full disk is not offered it, nor an archived state", async () => {
      serve(record, { state: ACKNOWLEDGED, labels: [DISK_LABEL] });

      await openStateSheet(record);

      expect(listed()).toEqual(["Acknowledged, Current", "Resolved"]);
    });

    test("a certificate is", async () => {
      serve(record, {
        state: ACKNOWLEDGED,
        labels: [DISK_LABEL, CERTIFICATE_LABEL],
      });

      await openStateSheet(record);

      expect(listed()).toEqual([
        "Acknowledged, Current",
        "CSR Sent to Customer",
        "Resolved",
      ]);
    });

    test("one that stands in it without the label keeps it, and moves on", async () => {
      serve(record, { state: CSR_SENT, labels: [] });

      await openStateSheet(record);

      expect(listed()).toEqual(["CSR Sent to Customer, Current", "Resolved"]);

      await pick(RESOLVED);

      await waitFor(() => {
        expect(statesSent(record)).toEqual(["resolved"]);
      });
    });

    test("labels that could not be read keep nothing from it", async () => {
      serve(record, { state: ACKNOWLEDGED, labels: null });

      await openStateSheet(record);

      expect(listed()).toEqual([
        "Acknowledged, Current",
        "CSR Sent to Customer",
        "Resolved",
      ]);
    });
  },
);

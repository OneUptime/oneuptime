import React from "react";
import {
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
 * A STATE FOR SOME LABELS ALONE IS NOT IN THE CHANGE STATE SHEET OF A RECORD
 * WITHOUT THEM (issue #13775).
 *
 * The steps of a certificate's renewal are for the label "certificate": on a
 * phone too, a full disk's alert is moved into Created, Acknowledged or
 * Resolved, and a certificate's into any of them. The rule has its own suite
 * (utils/offeredStates.test.ts); here the screens, the reads and the cache
 * are real and only HTTP is replaced, so what is asked of the server and what
 * the sheet lists are held together, on all four records.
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

// The server of one record, in `state`, with these labels: null, they cannot be read.
function serve(
  record: RecordCase,
  data: { state: IncidentState; labels: Array<string> | null },
): void {
  postMock.mockImplementation(async (url: string, body: RequestBody) => {
    const endpoint: string = url.split("/")[2]!;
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
      rows = STATES;
    }

    return { data: { data: rows, count: rows.length } };
  });
}

// Opens the record and its Change State sheet, once its labels are in.
async function openStateSheet(record: RecordCase): Promise<void> {
  const Component: React.ComponentType<DetailProps> = record.component;

  await render(
    <Component
      route={{ params: { projectId: PROJECT_ID, [record.idParam]: RECORD_ID } }}
      navigation={{}}
    />,
    { wrapper: createQueryWrapper(client) },
  );
  await screen.findByText(TITLE);

  const button: ReturnType<typeof screen.getByTestId> =
    await screen.findByTestId(`${record.kind}-change-state-button`);

  await waitFor(() => {
    expect(client.isFetching()).toBe(0);
  });
  await fireEvent.press(button);
  await screen.findByTestId("state-picker-sheet");
}

function offeredIds(): Array<string> {
  return STATES.map((state: IncidentState): string => {
    return state._id;
  }).filter((id: string): boolean => {
    return screen.queryByTestId(`state-option-${id}`) !== null;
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
  "Change State on an $noun, where a state is for certificates alone",
  (record: RecordCase) => {
    test("a full disk is not offered it, nor an archived state", async () => {
      serve(record, { state: ACKNOWLEDGED, labels: [DISK_LABEL] });

      await openStateSheet(record);

      expect(offeredIds()).toEqual(["created", "acknowledged", "resolved"]);
    });

    test("a certificate is", async () => {
      serve(record, {
        state: ACKNOWLEDGED,
        labels: [DISK_LABEL, CERTIFICATE_LABEL],
      });

      await openStateSheet(record);

      expect(offeredIds()).toEqual([
        "created",
        "acknowledged",
        "csr-sent",
        "resolved",
      ]);
    });

    test("one that stands in it without the label keeps it, and moves on", async () => {
      serve(record, { state: CSR_SENT, labels: [] });

      await openStateSheet(record);

      expect(offeredIds()).toEqual([
        "created",
        "acknowledged",
        "csr-sent",
        "resolved",
      ]);

      await fireEvent.press(screen.getByTestId("state-option-resolved"));
      await fireEvent.press(screen.getByTestId("state-picker-confirm"));

      await waitFor(() => {
        const moves: Array<Record<string, string> | undefined> = (
          postMock.mock.calls as Array<[string, RequestBody]>
        )
          .filter(([url]: [string, RequestBody]): boolean => {
            return url.split("/")[2] === `${record.kind}-state-timeline`;
          })
          .map(([, body]: [string, RequestBody]) => {
            return body.data;
          })
          .filter(Boolean);

        expect(moves).toHaveLength(1);
        expect(moves[0]![record.stateIdField]).toBe("resolved");
      });
    });

    test("labels that could not be read keep nothing from it", async () => {
      serve(record, { state: ACKNOWLEDGED, labels: null });

      await openStateSheet(record);

      expect(offeredIds()).toEqual([
        "created",
        "acknowledged",
        "csr-sent",
        "resolved",
      ]);
    });
  },
);

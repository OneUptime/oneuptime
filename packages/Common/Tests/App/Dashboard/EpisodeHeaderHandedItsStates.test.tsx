import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { Location } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { allowStateChanges } from "./StateChangePermission";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the mock consts above are still unassigned when the factory
 * runs. Dereferencing them lazily, at call time, is what makes this work.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div", {
        "data-testid": "state-change-modal",
      });
    },
  };
});

import ChangeAlertEpisodeState from "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/ChangeState";
import ChangeIncidentEpisodeState from "../../../../App/FeatureSet/Dashboard/src/Components/IncidentEpisode/ChangeState";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertNoteTemplate from "../../../Models/DatabaseModels/AlertNoteTemplate";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import Toast from "../../../UI/Utils/Toast";

/*
 * #12706: AN EPISODE'S HEADER IS HANDED ITS STATES AND TIMELINE BY ITS PAGE,
 * AS AN INCIDENT'S AND AN ALERT'S ARE (#12443).
 *
 * An episode's page read the project's states and the episode's state
 * timeline, and its header read the episode, the states and the timeline
 * again (loadHeader) - as it mounted, on each refreshToken, and after each of
 * its own state actions, on top of the page's refresh. Now the page hands it
 * both. Handed them, the header:
 *
 *   - reads the episode alone as it mounts - its title, number, severity,
 *     privacy and dates - and neither list;
 *   - reads the episode alone when the page bumps its refreshToken: the page
 *     hands the timeline down again;
 *   - after a one-click Acknowledge, reads the episode alone, and holds its
 *     buttons until the page's read again (onActionComplete) has landed.
 *
 * On its own, without them, it still reads all three (EpisodeChangeState).
 */

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const EPISODE_ID: string = "11111111-1111-4111-8111-111111111111";
const CREATED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const RESOLVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa4";

const TITLE: string = "Checkout outage";
const START: Date = new Date("2026-09-14T18:00:00.000Z");

interface StateSpec {
  id: string;
  name: string;
  order: number;
  flag: "isCreatedState" | "isAcknowledgedState" | "isResolvedState";
}

const STATE_SPECS: Array<StateSpec> = [
  { id: CREATED, name: "Created", order: 1, flag: "isCreatedState" },
  {
    id: ACKNOWLEDGED,
    name: "Acknowledged",
    order: 2,
    flag: "isAcknowledgedState",
  },
  { id: RESOLVED, name: "Resolved", order: 3, flag: "isResolvedState" },
];

interface HandedDown {
  refreshToken: number;
  // The states the timeline went through, in order; absent: nothing handed down.
  path?: Array<string> | undefined;
  onActionComplete: () => void | Promise<void>;
}

interface HeaderKind {
  noun: string;
  episodeModel: typeof IncidentEpisode | typeof AlertEpisode;
  stateModel: typeof IncidentState | typeof AlertState;
  timelineModel:
    | typeof IncidentEpisodeStateTimeline
    | typeof AlertEpisodeStateTimeline;
  templateModel: typeof IncidentNoteTemplate | typeof AlertNoteTemplate;
  stateIdField: "incidentStateId" | "alertStateId";
  element: (handedDown: HandedDown) => ReactElement;
}

function statesOf(
  stateModel: typeof IncidentState | typeof AlertState,
): Array<IncidentState | AlertState> {
  return STATE_SPECS.map((spec: StateSpec): IncidentState | AlertState => {
    const state: IncidentState | AlertState = new stateModel();
    state.id = new ObjectID(spec.id);
    state.name = spec.name;
    state.color = new Color("#6366f1");
    state.order = spec.order;
    state[spec.flag] = true;
    return state;
  });
}

function timelineOf(
  kind: HeaderKind,
  path: Array<string>,
): Array<IncidentEpisodeStateTimeline | AlertEpisodeStateTimeline> {
  return path.map(
    (
      stateId: string,
      index: number,
    ): IncidentEpisodeStateTimeline | AlertEpisodeStateTimeline => {
      const row: IncidentEpisodeStateTimeline | AlertEpisodeStateTimeline =
        new kind.timelineModel();
      (row as unknown as Record<string, unknown>)[kind.stateIdField] =
        new ObjectID(stateId);
      row.startsAt = new Date(START.getTime() + index * 10 * 60 * 1000);
      return row;
    },
  );
}

const INCIDENT_KIND: HeaderKind = {
  noun: "incident",
  episodeModel: IncidentEpisode,
  stateModel: IncidentState,
  timelineModel: IncidentEpisodeStateTimeline,
  templateModel: IncidentNoteTemplate,
  stateIdField: "incidentStateId",
  element: (handedDown: HandedDown): ReactElement => {
    return (
      <ChangeIncidentEpisodeState
        episodeId={new ObjectID(EPISODE_ID)}
        refreshToken={handedDown.refreshToken}
        states={
          handedDown.path
            ? (statesOf(IncidentState) as Array<IncidentState>)
            : undefined
        }
        stateTimeline={
          handedDown.path
            ? (timelineOf(
                INCIDENT_KIND,
                handedDown.path,
              ) as Array<IncidentEpisodeStateTimeline>)
            : undefined
        }
        onActionComplete={handedDown.onActionComplete}
      />
    );
  },
};

const ALERT_KIND: HeaderKind = {
  noun: "alert",
  episodeModel: AlertEpisode,
  stateModel: AlertState,
  timelineModel: AlertEpisodeStateTimeline,
  templateModel: AlertNoteTemplate,
  stateIdField: "alertStateId",
  element: (handedDown: HandedDown): ReactElement => {
    return (
      <ChangeAlertEpisodeState
        episodeId={new ObjectID(EPISODE_ID)}
        refreshToken={handedDown.refreshToken}
        states={
          handedDown.path
            ? (statesOf(AlertState) as Array<AlertState>)
            : undefined
        }
        stateTimeline={
          handedDown.path
            ? (timelineOf(
                ALERT_KIND,
                handedDown.path,
              ) as Array<AlertEpisodeStateTimeline>)
            : undefined
        }
        onActionComplete={handedDown.onActionComplete}
      />
    );
  },
};

const KINDS: Array<HeaderKind> = [INCIDENT_KIND, ALERT_KIND];

function listOf(data: Array<unknown>): {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data, count: data.length, skip: 0, limit: data.length };
}

// What the header asked the server for, by model.
function listReadsOf(model: unknown): number {
  return getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return (call[0] as { modelType: unknown }).modelType === model;
  }).length;
}

function acknowledgeButton(): HTMLElement | null {
  return document.getElementById("episode-acknowledge-btn");
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

// The episode as the server answers its read, and every list read.
function serve(kind: HeaderKind): void {
  getItemMock.mockImplementation(() => {
    const episode: IncidentEpisode | AlertEpisode = new kind.episodeModel();
    episode.id = new ObjectID(EPISODE_ID);
    episode.title = TITLE;
    episode.episodeNumber = 7;
    episode.episodeNumberWithPrefix = "EP-7";
    episode.createdAt = START;
    return Promise.resolve(episode);
  });

  getListMock.mockImplementation((...args: Array<unknown>) => {
    const modelType: unknown = (args[0] as { modelType: unknown }).modelType;

    if (modelType === kind.stateModel) {
      return Promise.resolve(listOf(statesOf(kind.stateModel)));
    }

    if (modelType === kind.timelineModel) {
      return Promise.resolve(listOf(timelineOf(kind, [CREATED])));
    }

    // Its note templates, and anything else: none.
    return Promise.resolve(listOf([]));
  });
}

beforeEach((): void => {
  getItemMock.mockReset();
  getListMock.mockReset();
  createMock.mockReset();
  createMock.mockResolvedValue({ data: {} } as never);
  // These drive the buttons, not who may press them.
  allowStateChanges();

  const path: string = `/dashboard/${PROJECT_ID}/incidents/episodes/${EPISODE_ID}`;

  window.history.pushState({}, "", path);
  Navigation.setLocation({
    pathname: path,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
});

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "the $noun episode header, handed its states and timeline",
  (kind: HeaderKind) => {
    test("reads the episode alone, neither list, and draws the state the page read", async () => {
      serve(kind);

      render(
        kind.element({
          refreshToken: 0,
          path: [CREATED],
          onActionComplete: () => {},
        }),
      );

      expect(
        await screen.findByRole("heading", { level: 2, name: TITLE }),
      ).toBeInTheDocument();
      await settle();

      // Created, as the page read it: Acknowledge is offered.
      expect(acknowledgeButton()).not.toBeNull();
      expect(getItemMock).toHaveBeenCalledTimes(1);
      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
    });

    test("a bumped refreshToken reads the episode alone: the page hands the new timeline down", async () => {
      serve(kind);

      const view: ReturnType<typeof render> = render(
        kind.element({
          refreshToken: 0,
          path: [CREATED],
          onActionComplete: () => {},
        }),
      );
      await screen.findByRole("heading", { level: 2, name: TITLE });
      await settle();

      // Somebody acknowledged it meanwhile; the page bumps the token first.
      view.rerender(
        kind.element({
          refreshToken: 1,
          path: [CREATED],
          onActionComplete: () => {},
        }),
      );
      await settle();

      expect(getItemMock).toHaveBeenCalledTimes(2);
      expect(acknowledgeButton()).not.toBeNull();

      // Then hands down what it read.
      view.rerender(
        kind.element({
          refreshToken: 1,
          path: [CREATED, ACKNOWLEDGED],
          onActionComplete: () => {},
        }),
      );

      expect(acknowledgeButton()).toBeNull();
      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
    });

    test("Acknowledge reads neither list, and holds the buttons until the page has read the timeline again", async () => {
      serve(kind);

      const toast: ReturnType<typeof jest.spyOn> = jest
        .spyOn(Toast, "success")
        .mockImplementation((): string => {
          return "";
        });

      let finishPageRead: () => void = (): void => {};
      const onActionComplete: MockFunction = getJestMockFunction();
      onActionComplete.mockImplementation((): Promise<void> => {
        return new Promise<void>((resolve: () => void) => {
          finishPageRead = resolve;
        });
      });

      render(
        kind.element({
          refreshToken: 0,
          path: [CREATED],
          onActionComplete: onActionComplete as unknown as () => Promise<void>,
        }),
      );
      await screen.findByRole("heading", { level: 2, name: TITLE });
      await settle();

      fireEvent.click(acknowledgeButton()!);

      await waitFor(() => {
        expect(onActionComplete).toHaveBeenCalledTimes(1);
      });
      expect(createMock).toHaveBeenCalledTimes(1);

      // The page is still reading: the header holds its buttons, says nothing yet.
      expect(acknowledgeButton()).toBeDisabled();
      expect(toast).not.toHaveBeenCalled();

      await act(async () => {
        finishPageRead();
      });

      await waitFor(() => {
        expect(acknowledgeButton()).not.toBeDisabled();
      });
      expect(toast).toHaveBeenCalledTimes(1);
      expect(toast.mock.calls[0]![0]).toBe("Episode acknowledged");

      // The episode once as it mounted, once after the change; neither list.
      expect(getItemMock).toHaveBeenCalledTimes(2);
      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
    });
  },
);

describe.each(KINDS)(
  "the $noun episode header, on its own",
  (kind: HeaderKind) => {
    test("reads the episode, the states and the timeline itself, as before", async () => {
      serve(kind);

      render(
        kind.element({
          refreshToken: 0,
          onActionComplete: () => {},
        }),
      );

      expect(
        await screen.findByRole("heading", { level: 2, name: TITLE }),
      ).toBeInTheDocument();
      await settle();

      expect(acknowledgeButton()).not.toBeNull();
      expect(getItemMock).toHaveBeenCalledTimes(1);
      expect(listReadsOf(kind.stateModel)).toBe(1);
      expect(listReadsOf(kind.timelineModel)).toBe(1);
    });
  },
);

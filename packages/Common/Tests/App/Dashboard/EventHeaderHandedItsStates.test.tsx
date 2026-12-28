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
import getJestMockFunction, { MockFunction } from "../../MockType";
import { allowStateChanges } from "./StateChangePermission";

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

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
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

import ChangeAlertState from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/ChangeState";
import ChangeIncidentState from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/ChangeState";
import AlertNoteTemplate from "../../../Models/DatabaseModels/AlertNoteTemplate";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Project from "../../../Models/DatabaseModels/Project";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import Toast from "../../../UI/Utils/Toast";

/*
 * #12443: AN EVENT'S HEADER IS HANDED ITS STATES AND TIMELINE BY ITS PAGE.
 *
 * An incident's or an alert's page read the project's states and the
 * record's state timeline, and its header, mounted once the page had them,
 * read both again - every open two of each, and every state action the
 * header's own timeline read on top of the page's refresh. Now the page
 * hands both down. Handed them, the header:
 *
 *   - is drawn at once, with no read of either (only its note templates);
 *   - reads nothing when the page bumps its refreshToken: the page hands the
 *     timeline down again;
 *   - after a one-click Acknowledge, reads nothing itself, and holds its
 *     buttons until the page's read again (onActionComplete) has landed.
 *
 * On its own, without them, it still reads both (EventHeaderReadsStateAgain).
 */

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const RECORD_ID: string = "11111111-1111-4111-8111-111111111111";
const CREATED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const RESOLVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa4";

const TITLE: string = "Checkout latency above 2s";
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
  path: Array<string>;
  onActionComplete: () => void | Promise<void>;
}

interface HeaderKind {
  noun: string;
  stateModel: typeof IncidentState | typeof AlertState;
  timelineModel: typeof IncidentStateTimeline | typeof AlertStateTimeline;
  templateModel: typeof IncidentNoteTemplate | typeof AlertNoteTemplate;
  acknowledgeId: string;
  acknowledgedToast: string;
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
  timelineModel: typeof IncidentStateTimeline | typeof AlertStateTimeline,
  path: Array<string>,
): Array<IncidentStateTimeline | AlertStateTimeline> {
  return path.map(
    (
      stateId: string,
      index: number,
    ): IncidentStateTimeline | AlertStateTimeline => {
      const row: IncidentStateTimeline | AlertStateTimeline =
        new timelineModel();
      const field: string =
        timelineModel === IncidentStateTimeline
          ? "incidentStateId"
          : "alertStateId";
      (row as unknown as Record<string, unknown>)[field] = new ObjectID(
        stateId,
      );
      row.startsAt = new Date(START.getTime() + index * 10 * 60 * 1000);
      return row;
    },
  );
}

const KINDS: Array<HeaderKind> = [
  {
    noun: "incident",
    stateModel: IncidentState,
    timelineModel: IncidentStateTimeline,
    templateModel: IncidentNoteTemplate,
    acknowledgeId: "incident-acknowledge-btn",
    acknowledgedToast: "Incident acknowledged",
    element: (handedDown: HandedDown): ReactElement => {
      return (
        <ChangeIncidentState
          incidentId={new ObjectID(RECORD_ID)}
          eventNumber="INC-42"
          title={TITLE}
          eventStartsAt={START}
          refreshToken={handedDown.refreshToken}
          states={statesOf(IncidentState) as Array<IncidentState>}
          stateTimeline={
            timelineOf(
              IncidentStateTimeline,
              handedDown.path,
            ) as Array<IncidentStateTimeline>
          }
          onActionComplete={handedDown.onActionComplete}
        />
      );
    },
  },
  {
    noun: "alert",
    stateModel: AlertState,
    timelineModel: AlertStateTimeline,
    templateModel: AlertNoteTemplate,
    acknowledgeId: "alert-acknowledge-btn",
    acknowledgedToast: "Alert acknowledged",
    element: (handedDown: HandedDown): ReactElement => {
      return (
        <ChangeAlertState
          alertId={new ObjectID(RECORD_ID)}
          eventNumber="ALR-12"
          title={TITLE}
          eventStartsAt={START}
          refreshToken={handedDown.refreshToken}
          states={statesOf(AlertState) as Array<AlertState>}
          stateTimeline={
            timelineOf(
              AlertStateTimeline,
              handedDown.path,
            ) as Array<AlertStateTimeline>
          }
          onActionComplete={handedDown.onActionComplete}
        />
      );
    },
  },
];

// What the header asked the server for, by model.
function listReadsOf(model: unknown): number {
  return getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
    return (call[0] as { modelType: unknown }).modelType === model;
  }).length;
}

function acknowledgeButton(kind: HeaderKind): HTMLElement | null {
  return document.getElementById(kind.acknowledgeId);
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

beforeEach(() => {
  PermissionGate.clearPermissionPropsCache();

  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);

  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  allowStateChanges();

  // Only the note templates are the header's to read when it is handed down.
  getListMock.mockImplementation(() => {
    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
  });
  createMock.mockResolvedValue({ data: {} } as never);
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createMock.mockReset();
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "the $noun header, handed its states and timeline",
  (kind: HeaderKind) => {
    test("is drawn at once, and reads neither", async () => {
      render(
        kind.element({
          refreshToken: 0,
          path: [CREATED],
          onActionComplete: () => {},
        }),
      );

      // No placeholder while anything is read: the header and its actions now.
      expect(
        screen.getByRole("heading", { level: 2, name: TITLE }),
      ).toBeInTheDocument();
      expect(acknowledgeButton(kind)).not.toBeNull();

      await settle();

      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
      // Its note templates are still its own to read, for the dialog.
      expect(listReadsOf(kind.templateModel)).toBe(1);
    });

    test("a bumped refreshToken reads nothing: the page hands the new timeline down", async () => {
      const view: ReturnType<typeof render> = render(
        kind.element({
          refreshToken: 0,
          path: [CREATED],
          onActionComplete: () => {},
        }),
      );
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
      expect(acknowledgeButton(kind)).not.toBeNull();

      // Then hands down what it read.
      view.rerender(
        kind.element({
          refreshToken: 1,
          path: [CREATED, ACKNOWLEDGED],
          onActionComplete: () => {},
        }),
      );

      expect(acknowledgeButton(kind)).toBeNull();
      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
    });

    test("Acknowledge reads nothing itself, and holds the buttons until the page has read the timeline again", async () => {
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
      await settle();

      fireEvent.click(acknowledgeButton(kind)!);

      await waitFor(() => {
        expect(onActionComplete).toHaveBeenCalledTimes(1);
      });
      expect(createMock).toHaveBeenCalledTimes(1);

      // The page is still reading: the header holds its buttons, says nothing yet.
      expect(acknowledgeButton(kind)).toBeDisabled();
      expect(toast).not.toHaveBeenCalled();

      await act(async () => {
        finishPageRead();
      });

      await waitFor(() => {
        expect(acknowledgeButton(kind)).not.toBeDisabled();
      });
      expect(toast).toHaveBeenCalledTimes(1);
      expect(toast.mock.calls[0]![0]).toBe(kind.acknowledgedToast);

      // It read neither list itself, before or after.
      expect(listReadsOf(kind.stateModel)).toBe(0);
      expect(listReadsOf(kind.timelineModel)).toBe(0);
    });
  },
);

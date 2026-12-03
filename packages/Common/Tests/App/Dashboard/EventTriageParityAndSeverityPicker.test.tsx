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
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Route from "../../../Types/API/Route";
import { Orange, Red, Yellow } from "../../../Types/BrandColors";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "../../../UI/Components/ActionButton/ActionButtonSchema";
import { StateListType } from "../../../Utils/StateOrder";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();
const toastErrorMock: MockFunction = getJestMockFunction();
const toastInfoMock: MockFunction = getJestMockFunction();

let currentPermissions: Array<Permission> = [Permission.ProjectOwner];
let isMasterAdmin: boolean = true;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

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

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<unknown>) => {
        return navigateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>) => {
        return toastSuccessMock(...args);
      },
      error: (...args: Array<unknown>) => {
        return toastErrorMock(...args);
      },
      info: (...args: Array<unknown>) => {
        return toastInfoMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): ObjectID => {
        return new ObjectID("00000000-0000-4000-8000-000000000001");
      },
      getCurrentProject: () => {
        return {
          id: new ObjectID("00000000-0000-4000-8000-000000000001"),
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdmin;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return currentPermissions.map((permission: Permission) => {
          return { permission };
        });
      },
      getProjectPermissions: () => {
        return {
          permissions: currentPermissions.map((permission: Permission) => {
            return { permission };
          }),
        };
      },
    },
  };
});

import EventStatusPanel from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { EventSeverityOption } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventSeverityPicker";
import useEventStateActions, {
  EventStateActionsResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventStateActions";
import { EventStateKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";

const CREATED_STATE_ID: string = "10000000-0000-4000-8000-000000000001";
const ACK_STATE_ID: string = "10000000-0000-4000-8000-000000000002";
const RESOLVED_STATE_ID: string = "10000000-0000-4000-8000-000000000003";

function buildStates(): Array<IncidentState> {
  const created: IncidentState = new IncidentState();
  created._id = CREATED_STATE_ID;
  created.id = new ObjectID(CREATED_STATE_ID);
  created.name = "Investigating";
  created.order = 1;
  created.isCreatedState = true;

  const ack: IncidentState = new IncidentState();
  ack._id = ACK_STATE_ID;
  ack.id = new ObjectID(ACK_STATE_ID);
  ack.name = "Acknowledged";
  ack.order = 2;
  ack.isAcknowledgedState = true;

  const resolved: IncidentState = new IncidentState();
  resolved._id = RESOLVED_STATE_ID;
  resolved.id = new ObjectID(RESOLVED_STATE_ID);
  resolved.name = "Resolved";
  resolved.order = 3;
  resolved.isResolvedState = true;

  return [created, ack, resolved];
}

describe("Inline Hero Severity Picker (#11992)", () => {
  afterEach(() => {
    cleanup();
  });

  test("lazy-loads severities in order on open, updates on selection, and stays static when not editable", async () => {
    const loadSeverities: MockFunction = getJestMockFunction();
    const onSelect: MockFunction = getJestMockFunction();
    const severities: Array<EventSeverityOption> = [
      { id: "sev-2", name: "Major", color: Orange, order: 2 },
      { id: "sev-1", name: "Critical", color: Red, order: 1 },
      { id: "sev-3", name: "Minor", color: Yellow, order: 3 },
    ];
    loadSeverities.mockResolvedValue(severities as never);
    onSelect.mockResolvedValue(undefined as never);

    const view: RenderResult = render(
      <EventStatusPanel
        identifier="INC-12"
        title="Payments slow"
        stateList={StateListType.IncidentState}
        states={[{ id: "s1", name: "Investigating", color: Red, order: 1 }]}
        currentStateId="s1"
        severity={{ name: "Major", color: Orange }}
        severityPicker={{
          currentSeverityId: "sev-2",
          severityList: StateListType.IncidentSeverity,
          loadSeverities: loadSeverities as unknown as () => Promise<
            Array<EventSeverityOption>
          >,
          onSelect: onSelect as unknown as (
            option: EventSeverityOption,
          ) => Promise<void>,
        }}
        actions={[]}
        onActionClick={() => {}}
      />,
    );

    // Lazy load: zero calls before clicking trigger.
    expect(loadSeverities).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("event-severity-picker-trigger"));

    const popover: HTMLElement = await screen.findByTestId(
      "event-severity-picker-popover",
    );
    expect(loadSeverities).toHaveBeenCalledTimes(1);

    await waitFor(() => {
      expect(within(popover).getAllByRole("option")).toHaveLength(3);
    });

    const options: Array<HTMLElement> = within(popover).getAllByRole("option");
    // Sorted by project order ascending (1, 2, 3).
    expect(
      options.map((el: HTMLElement) => {
        return el.textContent?.trim();
      }),
    ).toEqual(["Critical", "Major", "Minor"]);
    expect(options[1]).toHaveAttribute("aria-selected", "true");

    await act(async () => {
      fireEvent.click(options[0]!);
    });

    await waitFor(() => {
      expect(onSelect).toHaveBeenCalledWith(
        expect.objectContaining({ id: "sev-1", name: "Critical" }),
      );
    });

    // Without severityPicker (no update permission), pill is plain and not a trigger.
    view.rerender(
      <EventStatusPanel
        identifier="INC-12"
        title="Payments slow"
        stateList={StateListType.IncidentState}
        states={[{ id: "s1", name: "Investigating", color: Red, order: 1 }]}
        currentStateId="s1"
        severity={{ name: "Critical", color: Red }}
        actions={[]}
        onActionClick={() => {}}
      />,
    );

    expect(screen.queryByTestId("event-severity-picker-trigger")).toBeNull();
  });
});

describe("Active Queue 1-click Row Acknowledge (#11992)", () => {
  beforeEach(() => {
    currentPermissions = [Permission.ProjectOwner];
    isMasterAdmin = true;
    getItemMock.mockReset();
    getListMock.mockReset();
    createMock.mockReset();
    navigateMock.mockReset();
    toastSuccessMock.mockReset();
    toastErrorMock.mockReset();
    toastInfoMock.mockReset();
    getListMock.mockResolvedValue({ data: [], count: 0 } as never);
    createMock.mockResolvedValue({ data: {} } as never);
  });

  afterEach(() => {
    cleanup();
  });

  test("promotes Acknowledge to Primary action on active queues, transitions immediately, and shows toast with Add note CTA", async () => {
    const states: Array<IncidentState> = buildStates();
    const incident: Incident = new Incident();
    incident._id = "20000000-0000-4000-8000-000000000010";
    incident.id = new ObjectID("20000000-0000-4000-8000-000000000010");
    incident.currentIncidentState = states[0]!;
    incident.isPrivate = false;

    getItemMock.mockResolvedValue(incident as never);

    let captured: EventStateActionsResult<Incident> | null = null;
    const refreshMock: MockFunction = getJestMockFunction();

    const Harness: React.FunctionComponent = (): ReactElement => {
      captured = useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: states,
        isInstantRowAcknowledge: true,
        getAddNoteRoute: (item: Incident): Route | null => {
          return new Route(
            `/dashboard/proj/incidents/${item.id?.toString()}/internal-notes?compose=1`,
          );
        },
      });

      return <>{captured.modals}</>;
    };

    render(<Harness />);

    const ackAction: ActionButtonSchema<Incident> | undefined =
      captured!.rowActions.find((action: ActionButtonSchema<Incident>) => {
        return action.title === "Acknowledge";
      });
    expect(ackAction).toBeDefined();
    expect(ackAction?.placement).toBe(ActionButtonPlacement.Primary);

    const onComplete: MockFunction = getJestMockFunction();

    await act(async () => {
      ackAction!.onClick(incident, onComplete, () => {}, {
        refresh: refreshMock,
      });
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });

    const createPayload: {
      modelType: unknown;
      model: IncidentStateTimeline;
    } = createMock.mock.calls[0]![0] as {
      modelType: unknown;
      model: IncidentStateTimeline;
    };
    expect(createPayload.modelType).toBe(IncidentStateTimeline);
    expect(createPayload.model.incidentStateId?.toString()).toBe(ACK_STATE_ID);
    expect(refreshMock).toHaveBeenCalledTimes(1);
    expect(onComplete).toHaveBeenCalledTimes(1);
    // No confirmation modal opened.
    expect(screen.queryByRole("dialog")).toBeNull();

    expect(toastSuccessMock).toHaveBeenCalledWith(
      "Incident acknowledged",
      expect.objectContaining({
        action: expect.objectContaining({
          title: "Add note",
        }),
      }),
    );

    const toastOptions: { action: { onClick: () => void } } = toastSuccessMock
      .mock.calls[0]![1] as {
      action: { onClick: () => void };
    };
    toastOptions.action.onClick();
    expect(navigateMock).toHaveBeenCalledWith(
      expect.objectContaining({
        route:
          "/dashboard/proj/incidents/20000000-0000-4000-8000-000000000010/internal-notes?compose=1",
      }),
    );
  });

  test("keeps locked Acknowledge in MoreMenu when viewer lacks permission", () => {
    isMasterAdmin = false;
    currentPermissions = [Permission.Viewer];
    const states: Array<IncidentState> = buildStates();

    let captured: EventStateActionsResult<Incident> | null = null;
    const Harness: React.FunctionComponent = (): ReactElement => {
      captured = useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: states,
        isInstantRowAcknowledge: true,
      });

      return <>{captured.modals}</>;
    };

    render(<Harness />);

    const ackAction: ActionButtonSchema<Incident> | undefined =
      captured!.rowActions.find((action: ActionButtonSchema<Incident>) => {
        return action.title === "Acknowledge";
      });
    expect(ackAction?.disabled).toBe(true);
    expect(ackAction?.placement).toBe(ActionButtonPlacement.MoreMenu);
  });
});

describe("Severity pill isMinimal styling parity across tables (#11992)", () => {
  const DASHBOARD_COMPONENTS: string = path.resolve(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src/Components",
  );

  test.each([
    "Incident/IncidentsTable.tsx",
    "Alert/AlertsTable.tsx",
    "IncidentEpisode/IncidentEpisodesTable.tsx",
    "AlertEpisode/AlertEpisodesTable.tsx",
  ])("%s uses isMinimal={true} for severity pills", (relativeFile: string) => {
    const source: string = fs.readFileSync(
      path.join(DASHBOARD_COMPONENTS, relativeFile),
      "utf8",
    );
    expect(source).not.toContain("isMinimal={false}");
    expect(source).toContain("isMinimal={true}");
  });
});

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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { allowStateChanges } from "./StateChangePermission";
import Toast from "../../../UI/Utils/Toast";
import ProjectUtil from "../../../UI/Utils/Project";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import UserUtil from "../../../UI/Utils/User";
import ObjectID from "../../../Types/ObjectID";
import Color from "../../../Types/Color";
import Permission from "../../../Types/Permission";
import MonitorType from "../../../Types/Monitor/MonitorType";
import Project from "../../../Models/DatabaseModels/Project";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import AlertNoteTemplate from "../../../Models/DatabaseModels/AlertNoteTemplate";
import ChangeIncidentState from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/ChangeState";
import ChangeAlertState from "../../../../App/FeatureSet/Dashboard/src/Components/Alert/ChangeState";
import useHeroPostUpdate, {
  HeroPostUpdateControls,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/useHeroPostUpdate";
import {
  getIncidentPrivateNoteKind,
  getIncidentPublicNoteKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/IncidentNoteKinds";
import { getAlertPrivateNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteKinds/AlertNoteKinds";
import { EventPanelAction } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import IncidentAffectedResources from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/AffectedResources";
import AlertAffectedResources from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/AffectedResources";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const modelFormModalMock: MockFunction = getJestMockFunction();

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
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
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
    default: (props: { title: string }): ReactElement => {
      modelFormModalMock(props);
      return React.createElement(
        "div",
        { "data-testid": "state-change-modal" },
        props.title,
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteComposerDialog",
  () => {
    return {
      __esModule: true,
      default: (props: {
        kind: { visibility: string; recordType: string };
        title?: string;
        headerElement?: ReactElement;
        onClose: () => void;
      }): ReactElement => {
        return (
          <div data-testid="hero-note-composer-dialog">
            <div data-testid="hero-note-composer-title">
              {props.title ||
                `${props.kind.visibility}-${props.kind.recordType}`}
            </div>
            <div data-testid="hero-note-composer-visibility">
              {props.kind.visibility}
            </div>
            {props.headerElement}
            <button type="button" onClick={props.onClose}>
              Close
            </button>
          </div>
        );
      },
    };
  },
);

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const RECORD_ID: string = "11111111-1111-4111-8111-111111111111";
const CREATED_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const RESOLVED_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
const START: Date = new Date("2026-09-14T03:00:00.000Z");

interface StateSpec {
  id: string;
  name: string;
  order: number;
  flag: string;
}

function buildIncidentStates(): Array<IncidentState> {
  return [
    { id: CREATED_ID, name: "Created", order: 1, flag: "isCreatedState" },
    {
      id: ACKNOWLEDGED_ID,
      name: "Acknowledged",
      order: 2,
      flag: "isAcknowledgedState",
    },
    { id: RESOLVED_ID, name: "Resolved", order: 3, flag: "isResolvedState" },
  ].map((spec: StateSpec): IncidentState => {
    const state: IncidentState = new IncidentState();
    state.id = new ObjectID(spec.id);
    state.name = spec.name;
    state.color = new Color("#ef4444");
    state.order = spec.order;
    (state as unknown as Record<string, unknown>)[spec.flag] = true;
    return state;
  });
}

function buildAlertStates(): Array<AlertState> {
  return [
    { id: CREATED_ID, name: "Created", order: 1, flag: "isCreatedState" },
    {
      id: ACKNOWLEDGED_ID,
      name: "Acknowledged",
      order: 2,
      flag: "isAcknowledgedState",
    },
    { id: RESOLVED_ID, name: "Resolved", order: 3, flag: "isResolvedState" },
  ].map((spec: StateSpec): AlertState => {
    const state: AlertState = new AlertState();
    state.id = new ObjectID(spec.id);
    state.name = spec.name;
    state.color = new Color("#f59e0b");
    state.order = spec.order;
    (state as unknown as Record<string, unknown>)[spec.flag] = true;
    return state;
  });
}

interface HeroHarnessProps {
  recordType: "incident" | "alert";
  isPrivate?: boolean | undefined;
  actionLabel?: string | undefined;
}

const HeroPostUpdateHarness: React.FunctionComponent<HeroHarnessProps> = (
  props: HeroHarnessProps,
): ReactElement => {
  const recordId: ObjectID = new ObjectID(RECORD_ID);
  const result: HeroPostUpdateControls = useHeroPostUpdate(
    props.recordType === "incident"
      ? {
          actionId: "incident-post-update-btn",
          actionLabel: props.actionLabel || "Post Update",
          dialogTitle: "Post Update",
          publicNoteKind: getIncidentPublicNoteKind({
            incidentId: recordId,
            isNotifyingByDefault: true,
            isPrivate: props.isPrivate,
          }),
          privateNoteKind: getIncidentPrivateNoteKind({
            incidentId: recordId,
          }),
          onPosted: () => {},
        }
      : {
          actionId: "alert-post-update-btn",
          actionLabel: props.actionLabel || "Add Note",
          privateNoteKind: getAlertPrivateNoteKind({
            alertId: recordId,
          }),
          onPosted: () => {},
        },
  );

  return (
    <div>
      {result.actions.map((action: EventPanelAction): ReactElement => {
        return (
          <button
            key={action.id}
            id={action.id}
            type="button"
            onClick={action.onClick}
          >
            {action.label}
          </button>
        );
      })}
      {result.dialog}
    </div>
  );
};

beforeEach(() => {
  PermissionGate.clearPermissionPropsCache();

  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);

  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  allowStateChanges();
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  createMock.mockReset();
  modelFormModalMock.mockReset();
  jest.restoreAllMocks();
});

describe("1-click Acknowledge on Incidents and Alerts (#11674)", () => {
  test("acknowledges an incident immediately in 1 click, shows toast with Add note action, and keeps modal for Resolve", async () => {
    const onActionComplete: MockFunction = getJestMockFunction();
    const onPostUpdate: MockFunction = getJestMockFunction();
    const toastSuccessSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Toast, "success")
      .mockImplementation((): string => {
        return "";
      });

    createMock.mockResolvedValue({ data: {} } as never);
    getListMock.mockImplementation((...args: Array<unknown>) => {
      const request: { modelType: unknown } = args[0] as { modelType: unknown };
      if (request.modelType === IncidentState) {
        return Promise.resolve({
          data: buildIncidentStates(),
          count: 3,
          skip: 0,
          limit: 99,
        });
      }
      if (request.modelType === IncidentStateTimeline) {
        const t: IncidentStateTimeline = new IncidentStateTimeline();
        t.incidentStateId = new ObjectID(CREATED_ID);
        t.startsAt = START;
        return Promise.resolve({ data: [t], count: 1, skip: 0, limit: 99 });
      }
      if (request.modelType === IncidentNoteTemplate) {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
      }
      return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
    });

    render(
      <ChangeIncidentState
        incidentId={new ObjectID(RECORD_ID)}
        eventNumber="INC-3AM"
        title="Checkout outage at 3am"
        eventStartsAt={START}
        notifyStatusPageSubscribersByDefault={false}
        onActionComplete={onActionComplete}
        onPostUpdate={onPostUpdate}
      />,
    );

    await screen.findByRole("heading", {
      level: 2,
      name: "Checkout outage at 3am",
    });

    fireEvent.click(document.getElementById("incident-acknowledge-btn")!);

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
      expect(onActionComplete).toHaveBeenCalledTimes(1);
    });

    // Zero modal opened for Acknowledge!
    expect(screen.queryByTestId("state-change-modal")).toBeNull();

    const created: { model: IncidentStateTimeline } = createMock.mock
      .calls[0]![0] as { model: IncidentStateTimeline };
    expect(created.model.incidentId?.toString()).toBe(RECORD_ID);
    expect(created.model.incidentStateId?.toString()).toBe(ACKNOWLEDGED_ID);
    expect(created.model.shouldStatusPageSubscribersBeNotified).toBe(false);

    expect(toastSuccessSpy).toHaveBeenCalledTimes(1);
    expect(toastSuccessSpy.mock.calls[0]![0]).toBe("Incident acknowledged");
    const toastOptions: {
      action?: { title: string; onClick: () => void };
    } = toastSuccessSpy.mock.calls[0]![1] as {
      action?: { title: string; onClick: () => void };
    };
    expect(toastOptions?.action?.title).toBe("Add note");
    toastOptions?.action?.onClick();
    expect(onPostUpdate).toHaveBeenCalledTimes(1);

    // Resolve STILL opens the blocking modal for resolution notes!
    fireEvent.click(document.getElementById("incident-resolve-btn")!);
    expect(screen.getByTestId("state-change-modal")).toHaveTextContent(
      "Resolve Incident",
    );
  });

  test("acknowledges an alert immediately in 1 click and shows error toast if the API fails", async () => {
    const onActionComplete: MockFunction = getJestMockFunction();
    const toastErrorSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Toast, "error")
      .mockImplementation((): string => {
        return "";
      });

    createMock.mockRejectedValue(new Error("Network offline") as never);
    getListMock.mockImplementation((...args: Array<unknown>) => {
      const request: { modelType: unknown } = args[0] as { modelType: unknown };
      if (request.modelType === AlertState) {
        return Promise.resolve({
          data: buildAlertStates(),
          count: 3,
          skip: 0,
          limit: 99,
        });
      }
      if (request.modelType === AlertStateTimeline) {
        const t: AlertStateTimeline = new AlertStateTimeline();
        t.alertStateId = new ObjectID(CREATED_ID);
        t.startsAt = START;
        return Promise.resolve({ data: [t], count: 1, skip: 0, limit: 99 });
      }
      if (request.modelType === AlertNoteTemplate) {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
      }
      return Promise.resolve({ data: [], count: 0, skip: 0, limit: 99 });
    });

    render(
      <ChangeAlertState
        alertId={new ObjectID(RECORD_ID)}
        eventNumber="ALT-3AM"
        title="High CPU alert"
        eventStartsAt={START}
        onActionComplete={onActionComplete}
      />,
    );

    await screen.findByRole("heading", { level: 2, name: "High CPU alert" });
    fireEvent.click(document.getElementById("alert-acknowledge-btn")!);

    await waitFor(() => {
      expect(toastErrorSpy).toHaveBeenCalledTimes(1);
    });
    expect(onActionComplete).not.toHaveBeenCalled();
    expect(screen.queryByTestId("state-change-modal")).toBeNull();
  });
});

describe("Hero Post Update / Add Note action (#11674)", () => {
  beforeEach(() => {
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([
        Permission.ProjectOwner,
        Permission.User,
        Permission.Public,
      ]);
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  });

  test("public incident offers Post Update with Public Status Update / Private Note switcher", () => {
    render(<HeroPostUpdateHarness recordType="incident" isPrivate={false} />);

    const btn: HTMLElement = document.getElementById(
      "incident-post-update-btn",
    )!;
    expect(btn).toBeInTheDocument();
    expect(btn).toHaveTextContent("Post Update");

    fireEvent.click(btn);

    expect(screen.getByTestId("hero-note-composer-dialog")).toBeInTheDocument();
    expect(
      screen.getByTestId("hero-post-update-visibility-switcher"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("hero-note-composer-visibility"),
    ).toHaveTextContent("public");

    fireEvent.click(screen.getByTestId("hero-post-update-private-toggle"));
    expect(
      screen.getByTestId("hero-note-composer-visibility"),
    ).toHaveTextContent("private");

    fireEvent.click(screen.getByTestId("hero-post-update-public-toggle"));
    expect(
      screen.getByTestId("hero-note-composer-visibility"),
    ).toHaveTextContent("public");
  });

  test("private incident hides public switcher and opens private composer directly", () => {
    render(<HeroPostUpdateHarness recordType="incident" isPrivate={true} />);

    fireEvent.click(document.getElementById("incident-post-update-btn")!);

    expect(
      screen.queryByTestId("hero-post-update-visibility-switcher"),
    ).toBeNull();
    expect(
      screen.getByTestId("hero-note-composer-visibility"),
    ).toHaveTextContent("private");
  });

  test("alert offers Add Note and opens private composer directly", () => {
    render(<HeroPostUpdateHarness recordType="alert" actionLabel="Add Note" />);

    const btn: HTMLElement = document.getElementById("alert-post-update-btn")!;
    expect(btn).toHaveTextContent("Add Note");

    fireEvent.click(btn);
    expect(
      screen.queryByTestId("hero-post-update-visibility-switcher"),
    ).toBeNull();
    expect(
      screen.getByTestId("hero-note-composer-visibility"),
    ).toHaveTextContent("private");
  });
});

describe("Unified Affected Resources embedded series view (#11674)", () => {
  test("renders incident series labels inline with collapsible debug commands and no outer card", async () => {
    getItemMock.mockImplementation((...args: Array<unknown>) => {
      const request: { modelType: unknown } = args[0] as { modelType: unknown };
      if (request.modelType === Incident) {
        const incident: Incident = new Incident();
        incident.monitors = [{ monitorType: MonitorType.Kubernetes } as never];
        return Promise.resolve(incident);
      }
      return Promise.resolve(null);
    });

    render(
      <IncidentAffectedResources
        incidentId={new ObjectID(RECORD_ID)}
        seriesLabels={{
          "k8s.pod.name": "checkout-7f9b",
          "k8s.namespace.name": "production",
        }}
        hideCard={true}
      />,
    );

    expect(
      screen.getByTestId("embedded-series-affected-resource"),
    ).toBeInTheDocument();
    expect(screen.getByText("Triggered series resource")).toBeInTheDocument();
    expect(screen.getByText("checkout-7f9b")).toBeInTheDocument();

    const toggle: HTMLElement = await screen.findByTestId(
      "embedded-debug-commands-toggle",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
  });

  test("renders alert series labels inline with no outer card", async () => {
    getItemMock.mockImplementation((...args: Array<unknown>) => {
      const request: { modelType: unknown } = args[0] as { modelType: unknown };
      if (request.modelType === Alert) {
        const alert: Alert = new Alert();
        alert.monitor = { monitorType: MonitorType.Kubernetes } as never;
        return Promise.resolve(alert);
      }
      return Promise.resolve(null);
    });

    render(
      <AlertAffectedResources
        alertId={new ObjectID(RECORD_ID)}
        seriesLabels={{
          "k8s.pod.name": "payments-1a2b",
          "k8s.namespace.name": "production",
        }}
        hideCard={true}
      />,
    );

    expect(
      screen.getByTestId("embedded-series-affected-resource"),
    ).toBeInTheDocument();
    expect(screen.getByText("payments-1a2b")).toBeInTheDocument();
  });
});

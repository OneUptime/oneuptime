import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React, { ReactElement } from "react";

/*
 * MOVE AN INCIDENT, AN ALERT, AN EPISODE OR A MAINTENANCE EVENT FROM ITS
 * LIST (EventView/useEventStateActions).
 *
 * "I dont see the button to assign to me, change priority, change status
 * here" - the maintainer. Each row's ⋯ menu now offers the moves the
 * record's page offers - Acknowledge and Resolve, or Mark as Ongoing and
 * Mark as Ended, and Change State - only when the row can make that move,
 * asking first in the record page's words. The move is a new row of the
 * record's state timeline, written once the record's state is read fresh:
 * a record that moved meanwhile is left alone, saying why. A private
 * incident takes a private note and tells no subscriber. The list reads its
 * rows again, and the side menu's counts follow.
 *
 * The real hook and dialog are rendered, with the API layer replaced.
 */

let permissionsForTest: Array<unknown> = [];

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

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

interface Created {
  modelName: string;
  row: Record<string, unknown>;
  miscDataProps: Record<string, unknown> | undefined;
}

const created: Array<Created> = [];
// When set, a create waits for it: a write still in flight.
let createGate: Promise<void> | null = null;
// What the server holds for each record now: its state and privacy.
let freshForTest: Record<string, Record<string, unknown>> = {};
// What each of those reads asked for.
const freshSelects: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      getItem: async (request: {
        id: { toString: () => string };
        select: Record<string, unknown>;
      }): Promise<unknown> => {
        freshSelects.push(request.select);
        return freshForTest[request.id.toString()] || null;
      },
      create: async (request: {
        model: { tableName?: string | null } & Record<string, unknown>;
        miscDataProps?: Record<string, unknown>;
      }): Promise<unknown> => {
        if (createGate) {
          await createGate;
        }

        const row: Record<string, unknown> = {};

        for (const key of [
          "incidentId",
          "incidentStateId",
          "scheduledMaintenanceId",
          "scheduledMaintenanceStateId",
          "projectId",
          "shouldStatusPageSubscribersBeNotified",
        ]) {
          if (request.model[key] !== undefined) {
            row[key] = String(request.model[key]);
          }
        }

        created.push({
          modelName: request.model.tableName || "",
          row: row,
          miscDataProps: request.miscDataProps,
        });

        return {};
      },
    },
  };
});

import useEventStateActions, {
  CHANGE_STATE_ICON,
  EventStateActionsResult,
  getEventStateActionLock,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventStateActions";
import { ActionMenuGroup } from "../../../UI/Components/ActionButton/ActionMenuGroup";
import {
  ALREADY_ACKNOWLEDGED,
  EVENT_STATE_KINDS,
  EventStateKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";
import RowActions from "../../../UI/Components/ActionButton/RowActions";
import ActionButtonSchema from "../../../UI/Components/ActionButton/ActionButtonSchema";
import { withRowActionContext } from "../../../UI/Components/ActionButton/RowActionContext";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import { REFRESH_SIDEBAR_COUNT_EVENT } from "../../../UI/Components/SideMenu/CountModelSideMenuItem";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Label from "../../../Models/DatabaseModels/Label";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import IconProp from "../../../Types/Icon/IconProp";
import Permission from "../../../Types/Permission";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222221";
const EVENT_ID: string = "22222222-2222-4222-8222-222222222222";

const IDENTIFIED: string = "a0000000-0000-4000-8000-000000000001";
const ACKNOWLEDGED: string = "a0000000-0000-4000-8000-000000000002";
const RESOLVED: string = "a0000000-0000-4000-8000-000000000004";
const POSTMORTEM: string = "a0000000-0000-4000-8000-000000000005";

const SCHEDULED: string = "b0000000-0000-4000-8000-000000000001";
const ONGOING: string = "b0000000-0000-4000-8000-000000000002";
const ENDED: string = "b0000000-0000-4000-8000-000000000003";

const incidentState: (
  id: string,
  name: string,
  order: number,
  flags?: Partial<IncidentState>,
) => IncidentState = (
  id: string,
  name: string,
  order: number,
  flags?: Partial<IncidentState>,
): IncidentState => {
  const state: IncidentState = new IncidentState();
  state._id = id;
  state.name = name;
  state.order = order;
  Object.assign(state, flags || {});

  return state;
};

// A project's incident states, as the incidents list reads them.
const INCIDENT_STATES: Array<IncidentState> = [
  incidentState(IDENTIFIED, "Identified", 1, { isCreatedState: true }),
  incidentState(ACKNOWLEDGED, "Acknowledged", 2, {
    isAcknowledgedState: true,
  }),
  incidentState(RESOLVED, "Resolved", 3, { isResolvedState: true }),
  incidentState(POSTMORTEM, "Postmortem", 4),
];

const maintenanceState: (
  id: string,
  name: string,
  order: number,
  flags: Partial<ScheduledMaintenanceState>,
) => ScheduledMaintenanceState = (
  id: string,
  name: string,
  order: number,
  flags: Partial<ScheduledMaintenanceState>,
): ScheduledMaintenanceState => {
  const state: ScheduledMaintenanceState = new ScheduledMaintenanceState();
  state._id = id;
  state.name = name;
  state.order = order;
  Object.assign(state, flags);

  return state;
};

const MAINTENANCE_STATES: Array<ScheduledMaintenanceState> = [
  maintenanceState(SCHEDULED, "Scheduled", 1, { isScheduledState: true }),
  maintenanceState(ONGOING, "Ongoing", 2, { isOngoingState: true }),
  maintenanceState(ENDED, "Ended", 3, { isEndedState: true }),
];

const stateLink: (
  id: string,
  name: string,
  order: number,
) => Record<string, unknown> = (
  id: string,
  name: string,
  order: number,
): Record<string, unknown> => {
  return { _id: id, name: name, order: order };
};

const incident: (data: {
  stateId: string;
  isPrivate?: boolean;
}) => Incident = (data: { stateId: string; isPrivate?: boolean }): Incident => {
  const state: IncidentState = INCIDENT_STATES.find(
    (candidate: IncidentState): boolean => {
      return candidate._id === data.stateId;
    },
  )!;
  const row: Incident = new Incident();
  row._id = INCIDENT_ID;
  row.title = "Checkout API down";
  // The state as the list reads it: its id, name and place.
  row.currentIncidentState = stateLink(
    data.stateId,
    state.name!,
    state.order!,
  ) as unknown as IncidentState;

  if (data.isPrivate !== undefined) {
    row.isPrivate = data.isPrivate;
  }

  return row;
};

let refreshCount: number = 0;

function RowHarness<T extends BaseModel>(props: {
  kind: EventStateKind;
  states: Array<BaseModel>;
  item: T;
  // Rows drawn where no list hands its refresh over (no RowActionContext).
  isOutsideAList?: boolean | undefined;
}): ReactElement {
  const { rowActions, modals }: EventStateActionsResult<T> =
    useEventStateActions<T>({ kind: props.kind, states: props.states });

  const view: ActionButtonSchema<T> = {
    title: "View",
    icon: IconProp.ChevronRight,
    buttonStyleType: ButtonStyleType.OUTLINE,
    onClick: (): void => {},
  };

  return (
    <>
      <RowActions<T>
        item={props.item}
        actionButtons={
          props.isOutsideAList
            ? [view, ...rowActions]
            : withRowActionContext<T>([view, ...rowActions], {
                refresh: () => {
                  refreshCount++;
                },
              })
        }
      />
      {modals}
    </>
  );
}

const renderIncident: (
  item: Incident,
  options?: { isOutsideAList?: boolean | undefined },
) => void = (
  item: Incident,
  options?: { isOutsideAList?: boolean | undefined },
): void => {
  render(
    <RowHarness<Incident>
      kind={EventStateKind.Incident}
      states={INCIDENT_STATES}
      item={item}
      isOutsideAList={options?.isOutsideAList}
    />,
  );
};

const menuItemNames: () => Array<string> = (): Array<string> => {
  fireEvent.click(screen.getByTestId("row-actions-more-button"));

  const names: Array<string> = within(screen.getByRole("menu"))
    .getAllByRole("menuitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    });

  // Closed again, as a person would leave it.
  fireEvent.click(screen.getByTestId("row-actions-more-button"));

  return names;
};

const clickMenuItem: (name: string) => Promise<HTMLElement> = async (
  name: string,
): Promise<HTMLElement> => {
  fireEvent.click(screen.getByTestId("row-actions-more-button"));
  fireEvent.click(
    within(screen.getByRole("menu")).getByRole("menuitem", { name: name }),
  );

  return await screen.findByTestId("modal");
};

let sidebarRefreshes: number = 0;
const onSidebarRefresh: () => void = (): void => {
  sidebarRefreshes++;
};

beforeEach(() => {
  permissionsForTest = [Permission.ProjectOwner];
  PermissionGate.clearPermissionPropsCache();
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/incidents`);
  created.length = 0;
  createGate = null;
  freshForTest = {};
  freshSelects.length = 0;
  refreshCount = 0;
  sidebarRefreshes = 0;
  window.addEventListener(REFRESH_SIDEBAR_COUNT_EVENT, onSidebarRefresh);
});

afterEach(() => {
  window.removeEventListener(REFRESH_SIDEBAR_COUNT_EVENT, onSidebarRefresh);
  cleanup();
});

jest.setTimeout(30000);

describe("which moves an incident's row offers", () => {
  test("a new incident: Acknowledge, Resolve and Change State", () => {
    renderIncident(incident({ stateId: IDENTIFIED }));

    expect(menuItemNames()).toEqual(["Acknowledge", "Resolve", "Change State"]);
  });

  test("an acknowledged one: Resolve and Change State", () => {
    renderIncident(incident({ stateId: ACKNOWLEDGED }));

    expect(menuItemNames()).toEqual(["Resolve", "Change State"]);
  });

  test("a resolved one: Change State, to the states after it", () => {
    renderIncident(incident({ stateId: RESOLVED }));

    expect(menuItemNames()).toEqual(["Change State"]);
  });

  test("the last state offers nothing to move to", () => {
    renderIncident(incident({ stateId: POSTMORTEM }));

    expect(screen.queryByTestId("row-actions-more-button")).toBeNull();
  });
});

describe("Acknowledge from an incident's row", () => {
  test("asks in the incident page's words, naming the incident, with the notify box", async () => {
    renderIncident(incident({ stateId: IDENTIFIED }));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    expect(within(modal).getByTestId("modal-title")).toHaveTextContent(
      "Acknowledge Incident",
    );
    expect(modal).toHaveTextContent(
      "This records an acknowledgement on the incident timeline and stops any on-call escalation for this incident.",
    );
    // One row is named on a line of its own, not as a list of one.
    expect(
      within(modal).getByTestId("state-change-item-name"),
    ).toHaveTextContent(/^Checkout API down$/);
    expect(within(modal).queryByTestId("delete-confirmation-items")).toBeNull();
    expect(modal).toHaveTextContent("Notify Status Page Subscribers");
    expect(
      within(modal).getByRole("button", { name: "Add a public note" }),
    ).toBeInTheDocument();
    // The state is the move's own: nothing to pick.
    expect(within(modal).queryByText("Select State")).toBeNull();
    expect(
      within(modal).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent("Acknowledge");
  });

  test("moves the incident on its timeline and has the list read again - the list asks the side menu's counts, once", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(IDENTIFIED, "Identified", 1),
      isPrivate: false,
    };

    renderIncident(incident({ stateId: IDENTIFIED }));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
    expect(created).toEqual([
      {
        modelName: "IncidentStateTimeline",
        row: {
          incidentId: INCIDENT_ID,
          incidentStateId: ACKNOWLEDGED,
          projectId: PROJECT_ID,
          shouldStatusPageSubscribersBeNotified: "true",
        },
        miscDataProps: expect.anything() as unknown as Record<string, unknown>,
      },
    ]);
    expect(refreshCount).toBe(1);
    /*
     * A list's refresh asks the side menu's counts itself (ModelTable,
     * BaseModelTableSideMenuCounts.test.tsx): asked here too, they would
     * count twice for one move.
     */
    expect(sidebarRefreshes).toBe(0);
  });

  test("a row moved where no list hands its refresh over asks the side menu's counts itself", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(IDENTIFIED, "Identified", 1),
      isPrivate: false,
    };

    renderIncident(incident({ stateId: IDENTIFIED }), { isOutsideAList: true });

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
    expect(created).toHaveLength(1);
    expect(refreshCount).toBe(0);
    expect(sidebarRefreshes).toBe(1);
  });

  test("a move that was refused asks nothing: nothing changed", async () => {
    // Already acknowledged, as read just before the move.
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(ACKNOWLEDGED, "Acknowledged", 2),
      isPrivate: false,
    };

    renderIncident(incident({ stateId: IDENTIFIED }), { isOutsideAList: true });

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        ALREADY_ACKNOWLEDGED,
      );
    });
    expect(created).toEqual([]);
    expect(refreshCount).toBe(0);
    expect(sidebarRefreshes).toBe(0);
  });

  test("while the move is written its button is busy, the dialog stays as filled in, and a second press moves nothing more", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(IDENTIFIED, "Identified", 1),
      isPrivate: false,
    };

    let release: () => void = (): void => {};
    let isWriting: boolean = true;
    createGate = new Promise<void>((resolve: () => void) => {
      release = (): void => {
        isWriting = false;
        resolve();
      };
    });

    renderIncident(incident({ stateId: IDENTIFIED }));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");
    const submitButton: () => HTMLElement = (): HTMLElement => {
      return within(modal).getByTestId("modal-footer-submit-button");
    };

    await act(async () => {
      fireEvent.click(submitButton());
    });

    await waitFor(() => {
      expect(submitButton()).toBeDisabled();
    });
    // The form as it was filled in, not a loader in its place.
    expect(within(modal).getByTestId("state-change-item-name")).toBeVisible();
    expect(modal).toHaveTextContent("Notify Status Page Subscribers");
    expect(isWriting).toBe(true);

    // Pressed again while it runs: nothing more is written.
    await act(async () => {
      fireEvent.click(submitButton());
    });

    await act(async () => {
      release();
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
    expect(created).toHaveLength(1);
    expect(refreshCount).toBe(1);
  });

  test("an incident acknowledged meanwhile is left alone, and the dialog says why", async () => {
    // The list still shows it new; the server has it resolved.
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(RESOLVED, "Resolved", 3),
      isPrivate: false,
    };

    renderIncident(incident({ stateId: IDENTIFIED }));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        ALREADY_ACKNOWLEDGED,
      );
    });
    expect(created).toEqual([]);
    expect(refreshCount).toBe(0);
  });

  test("a private incident takes a private note and tells no subscriber", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(IDENTIFIED, "Identified", 1),
      isPrivate: true,
    };

    renderIncident(incident({ stateId: IDENTIFIED, isPrivate: true }));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    expect(modal).not.toHaveTextContent("Notify Status Page Subscribers");
    expect(
      within(modal).getByRole("button", { name: "Add a private note" }),
    ).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(created).toHaveLength(1);
    });
    expect(created[0]!.row["shouldStatusPageSubscribersBeNotified"]).toBe(
      "false",
    );
  });
});

describe("Change State from an incident's row", () => {
  test("names the incident and offers the states it may move to", async () => {
    renderIncident(incident({ stateId: ACKNOWLEDGED }));

    const modal: HTMLElement = await clickMenuItem("Change State");

    expect(within(modal).getByTestId("modal-title")).toHaveTextContent(
      "Change Incident State",
    );
    expect(modal).toHaveTextContent(
      "Pick the next state for Checkout API down.",
    );
    /*
     * Named once: its sentence names the row, so no line of its own
     * names it again under the sentence.
     */
    expect(within(modal).queryByTestId("state-change-item-name")).toBeNull();
    expect(within(modal).queryByTestId("delete-confirmation-items")).toBeNull();
    expect(modal.textContent?.split("Checkout API down").length).toBe(2);

    fireEvent.keyDown(await within(modal).findByRole("combobox"), {
      key: "ArrowDown",
      code: "ArrowDown",
    });

    expect(
      (await screen.findAllByRole("option")).map(
        (option: HTMLElement): string => {
          return (option.textContent || "").trim();
        },
      ),
    ).toEqual(["Resolved", "Postmortem"]);
  });
});

/*
 * #13775: the steps of a certificate's renewal are only for the label
 * "certificate" - offered on its incidents, and on no other.
 */
describe("Change State where a state is only for some labels", () => {
  const CSR_SENT: string = "a0000000-0000-4000-8000-000000000003";
  const CERTIFICATE_LABEL: string = "d0000000-0000-4000-8000-000000000001";
  const DISK_LABEL: string = "d0000000-0000-4000-8000-000000000002";

  const label: (id: string) => Label = (id: string): Label => {
    const item: Label = new Label();
    item._id = id;
    return item;
  };

  const STATES: Array<IncidentState> = [
    incidentState(IDENTIFIED, "Identified", 1, { isCreatedState: true }),
    incidentState(ACKNOWLEDGED, "Acknowledged", 2, {
      isAcknowledgedState: true,
    }),
    incidentState(CSR_SENT, "CSR Sent", 3, {
      onlyForLabels: [label(CERTIFICATE_LABEL)],
    }),
    incidentState(RESOLVED, "Resolved", 4, { isResolvedState: true }),
  ];

  const renderWithLabels: (data: {
    labels: Array<string> | undefined;
    states?: Array<IncidentState> | undefined;
  }) => void = (data: {
    labels: Array<string> | undefined;
    states?: Array<IncidentState> | undefined;
  }): void => {
    const row: Incident = incident({ stateId: ACKNOWLEDGED });

    if (data.labels) {
      row.labels = data.labels.map(label);
    }

    render(
      <RowHarness<Incident>
        kind={EventStateKind.Incident}
        states={data.states || STATES}
        item={row}
      />,
    );
  };

  const openChoices: () => Promise<{
    modal: HTMLElement;
    names: Array<string>;
  }> = async (): Promise<{ modal: HTMLElement; names: Array<string> }> => {
    const modal: HTMLElement = await clickMenuItem("Change State");

    fireEvent.keyDown(await within(modal).findByRole("combobox"), {
      key: "ArrowDown",
      code: "ArrowDown",
    });

    const names: Array<string> = (await screen.findAllByRole("option")).map(
      (option: HTMLElement): string => {
        return (option.textContent || "").trim();
      },
    );

    return { modal: modal, names: names };
  };

  const pickAndMove: (name: string) => Promise<HTMLElement> = async (
    name: string,
  ): Promise<HTMLElement> => {
    const { modal } = await openChoices();

    await act(async () => {
      fireEvent.click(screen.getByRole("option", { name: name }));
    });
    await act(async () => {
      fireEvent.click(within(modal).getByTestId("modal-footer-submit-button"));
    });

    return modal;
  };

  test("a row with one of its labels is offered the state", async () => {
    renderWithLabels({ labels: [DISK_LABEL, CERTIFICATE_LABEL] });

    expect((await openChoices()).names).toEqual(["CSR Sent", "Resolved"]);
  });

  test.each([
    { which: "another label", labels: [DISK_LABEL] },
    { which: "no label", labels: [] },
  ])(
    "a row with $which is not",
    async (row: { labels: Array<string> }) => {
      renderWithLabels({ labels: row.labels });

      expect((await openChoices()).names).toEqual(["Resolved"]);
    },
  );

  test("a row whose labels the list did not read is offered every state", async () => {
    renderWithLabels({ labels: undefined });

    expect((await openChoices()).names).toEqual(["CSR Sent", "Resolved"]);
  });

  test("a row with nothing left to move into has no Change State", () => {
    renderWithLabels({
      labels: [DISK_LABEL],
      states: STATES.filter((state: IncidentState): boolean => {
        return state._id !== RESOLVED;
      }),
    });

    expect(screen.queryByTestId("row-actions-more-button")).toBeNull();
  });

  test("the move reads the record's labels with its state, and goes through", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(ACKNOWLEDGED, "Acknowledged", 2),
      isPrivate: false,
      labels: [{ _id: CERTIFICATE_LABEL }],
    };
    renderWithLabels({ labels: [CERTIFICATE_LABEL] });

    await pickAndMove("CSR Sent");

    await waitFor(() => {
      expect(created).toHaveLength(1);
    });
    expect(created[0]!.row["incidentStateId"]).toBe(CSR_SENT);
    expect(freshSelects).toHaveLength(1);
    expect(freshSelects[0]!["labels"]).toEqual({ _id: true });
  });

  test("a record that lost the label since the list was read stays where it is, saying why", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(ACKNOWLEDGED, "Acknowledged", 2),
      isPrivate: false,
      labels: [],
    };
    renderWithLabels({ labels: [CERTIFICATE_LABEL] });

    const modal: HTMLElement = await pickAndMove("CSR Sent");

    await waitFor(() => {
      expect(modal).toHaveTextContent(
        "CSR Sent is only for certain labels, and this one has none of them.",
      );
    });
    expect(created).toEqual([]);
    expect(refreshCount).toBe(0);
  });

  test("Resolve asks no labels: it is for every record", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(ACKNOWLEDGED, "Acknowledged", 2),
      isPrivate: false,
      labels: [],
    };
    renderWithLabels({ labels: [] });

    await pickAndMove("Resolved");

    await waitFor(() => {
      expect(created).toHaveLength(1);
    });
    expect(created[0]!.row["incidentStateId"]).toBe(RESOLVED);
  });

  test("a project whose states are all for every record reads no labels for a move", async () => {
    freshForTest[INCIDENT_ID] = {
      currentIncidentState: stateLink(ACKNOWLEDGED, "Acknowledged", 2),
      isPrivate: false,
    };
    renderWithLabels({ labels: [], states: INCIDENT_STATES });

    await pickAndMove("Resolved");

    await waitFor(() => {
      expect(created).toHaveLength(1);
    });
    expect(freshSelects).toHaveLength(1);
    expect(freshSelects[0]).not.toHaveProperty("labels");
  });
});

describe("how the moves sit in their menus", () => {
  test("every move, in the row and in bulk, sits in the run of a record's own state and values", () => {
    const { result } = renderHook(() => {
      return useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: INCIDENT_STATES,
      });
    });

    const actions: Array<{ title: string; menuGroup?: string | undefined }> = [
      ...result.current.rowActions,
      ...result.current.bulkActions,
    ];

    expect(actions.length).toBe(6);
    for (const action of actions) {
      expect({ title: action.title, group: action.menuGroup }).toEqual({
        title: action.title,
        group: ActionMenuGroup.Change,
      });
    }
  });

  test("Change State wears the flag of the lists' own State filter, in the row and in bulk", () => {
    const { result } = renderHook(() => {
      return useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: INCIDENT_STATES,
      });
    });

    expect(CHANGE_STATE_ICON).toBe(IconProp.Flag);
    expect(
      [...result.current.rowActions, ...result.current.bulkActions]
        .filter((action: { title: string }): boolean => {
          return action.title === "Change State";
        })
        .map((action: { icon: IconProp }): IconProp => {
          return action.icon;
        }),
    ).toEqual([IconProp.Flag, IconProp.Flag]);
  });
});

describe("a scheduled maintenance event's row", () => {
  const event: (stateId: string) => ScheduledMaintenance = (
    stateId: string,
  ): ScheduledMaintenance => {
    const state: ScheduledMaintenanceState = MAINTENANCE_STATES.find(
      (candidate: ScheduledMaintenanceState): boolean => {
        return candidate._id === stateId;
      },
    )!;
    const row: ScheduledMaintenance = new ScheduledMaintenance();
    row._id = EVENT_ID;
    row.title = "Database upgrade";
    row.currentScheduledMaintenanceState = stateLink(
      stateId,
      state.name!,
      state.order!,
    ) as unknown as ScheduledMaintenanceState;

    return row;
  };

  test("offers the event page's buttons, named after the project's states", () => {
    render(
      <RowHarness<ScheduledMaintenance>
        kind={EventStateKind.ScheduledMaintenance}
        states={MAINTENANCE_STATES}
        item={event(SCHEDULED)}
      />,
    );

    expect(menuItemNames()).toEqual([
      "Mark as Ongoing",
      "Mark as Ended",
      "Change State",
    ]);
  });

  test("an ongoing event is offered Mark as Ended alone of the two", () => {
    render(
      <RowHarness<ScheduledMaintenance>
        kind={EventStateKind.ScheduledMaintenance}
        states={MAINTENANCE_STATES}
        item={event(ONGOING)}
      />,
    );

    expect(menuItemNames()).toEqual(["Mark as Ended", "Change State"]);
  });
});

describe("permissions", () => {
  test("someone who may not move incidents finds the moves locked, saying which permission it takes", () => {
    permissionsForTest = [Permission.Viewer];

    renderIncident(incident({ stateId: IDENTIFIED }));

    fireEvent.click(screen.getByTestId("row-actions-more-button"));

    const acknowledge: HTMLElement = within(screen.getByRole("menu")).getByRole(
      "menuitem",
      { name: "Acknowledge" },
    );

    expect(acknowledge).toHaveAttribute("aria-disabled", "true");
    expect(
      document.getElementById(acknowledge.getAttribute("aria-describedby")!)
        ?.textContent,
    ).toContain("permission");

    fireEvent.click(acknowledge);

    expect(screen.queryByTestId("modal")).toBeNull();
  });

  /*
   * A move writes a row of the kind's state timeline, so that is the
   * permission checked - but a locked Acknowledge used to say "You do not
   * have permission to create this Incident State Timeline.", the table's
   * words, not what was pressed (#5251). A row says what its record page's
   * header says; a selection says it about the records selected.
   */
  const LOCK_SENTENCES: Array<{
    kind: EventStateKind;
    row: string;
    bulk: string;
    timeline: string;
  }> = [
    {
      kind: EventStateKind.Incident,
      row: "You do not have permission to change this incident's state.",
      bulk: "You do not have permission to change the state of these incidents.",
      timeline: "Incident State Timeline",
    },
    {
      kind: EventStateKind.Alert,
      row: "You do not have permission to change this alert's state.",
      bulk: "You do not have permission to change the state of these alerts.",
      timeline: "Alert State Timeline",
    },
    {
      kind: EventStateKind.IncidentEpisode,
      row: "You do not have permission to change this episode's state.",
      bulk: "You do not have permission to change the state of these episodes.",
      timeline: "Incident Episode State Timeline",
    },
    {
      kind: EventStateKind.AlertEpisode,
      row: "You do not have permission to change this episode's state.",
      bulk: "You do not have permission to change the state of these episodes.",
      timeline: "Alert Episode State Timeline",
    },
    {
      kind: EventStateKind.ScheduledMaintenance,
      row: "You do not have permission to change this event's state.",
      bulk: "You do not have permission to change the state of these events.",
      timeline: "Scheduled Maintenance State Timeline",
    },
  ];

  test.each(LOCK_SENTENCES)(
    "$kind: a locked move says why for the row, and for a selection, in the words of what was pressed",
    (sentences: {
      kind: EventStateKind;
      row: string;
      bulk: string;
      timeline: string;
    }) => {
      permissionsForTest = [Permission.Viewer];

      const states: Array<BaseModel> =
        sentences.kind === EventStateKind.ScheduledMaintenance
          ? MAINTENANCE_STATES
          : INCIDENT_STATES;

      const { result } = renderHook(() => {
        return useEventStateActions<BaseModel>({
          kind: sentences.kind,
          states: states,
        });
      });

      const rowActions: Array<{
        title: string;
        disabled?: boolean | undefined;
        tooltip?: string | undefined;
      }> = result.current.rowActions;
      const bulkActions: Array<{
        title: string;
        disabled?: boolean | undefined;
        tooltip?: string | undefined;
      }> = result.current.bulkActions;

      // The named moves and Change State, in each place.
      expect(rowActions.length).toBe(3);
      expect(bulkActions.length).toBe(3);

      for (const action of rowActions) {
        expect([action.title, action.disabled]).toEqual([action.title, true]);
        expect(action.tooltip?.startsWith(sentences.row)).toBe(true);
      }

      for (const action of bulkActions) {
        expect([action.title, action.disabled]).toEqual([action.title, true]);
        expect(action.tooltip?.startsWith(sentences.bulk)).toBe(true);
      }

      for (const action of [...rowActions, ...bulkActions]) {
        /*
         * Never the table's own words ("create this Incident State
         * Timeline"), still the permission that would allow it: the
         * timeline's own create permission, not the roles that hold it.
         */
        expect(action.tooltip).not.toContain(`this ${sentences.timeline}`);
        expect(action.tooltip).not.toContain("permission to create");
        expect(
          action.tooltip?.endsWith(
            ` You need this permission: Create ${sentences.timeline}.`,
          ),
        ).toBe(true);
        expect(action.tooltip).not.toContain("Project Admin");
      }
    },
  );

  test("an incident row's locked Acknowledge reads its sentence where the menu explains it", () => {
    permissionsForTest = [Permission.Viewer];

    renderIncident(incident({ stateId: IDENTIFIED }));

    fireEvent.click(screen.getByTestId("row-actions-more-button"));

    const acknowledge: HTMLElement = within(screen.getByRole("menu")).getByRole(
      "menuitem",
      { name: "Acknowledge" },
    );
    const reason: string =
      document.getElementById(acknowledge.getAttribute("aria-describedby")!)
        ?.textContent || "";

    expect(reason).toContain(
      "You do not have permission to change this incident's state.",
    );
    expect(reason).not.toContain("this Incident State Timeline");
  });

  test("someone who may move the kind finds nothing locked, in the row or in bulk", () => {
    permissionsForTest = [Permission.ProjectOwner];

    const { result } = renderHook(() => {
      return useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: INCIDENT_STATES,
      });
    });

    for (const action of [
      ...result.current.rowActions,
      ...result.current.bulkActions,
    ] as Array<{ title: string; disabled?: boolean; tooltip?: string }>) {
      expect([action.title, Boolean(action.disabled)]).toEqual([
        action.title,
        false,
      ]);
      expect(action.tooltip).toBeUndefined();
    }
  });

  test("before the permissions are read nothing is locked: there is nothing honest to say yet", () => {
    permissionsForTest = [];

    const { result } = renderHook(() => {
      return useEventStateActions<Incident>({
        kind: EventStateKind.Incident,
        states: INCIDENT_STATES,
      });
    });

    for (const action of [
      ...result.current.rowActions,
      ...result.current.bulkActions,
    ] as Array<{ disabled?: boolean; tooltip?: string }>) {
      expect(action.disabled).toBeUndefined();
      expect(action.tooltip).toBeUndefined();
    }
  });
});

describe("the lock of a move (getEventStateActionLock)", () => {
  test("locked only when refused with a reason to show", () => {
    expect(getEventStateActionLock({ isAllowed: true })).toEqual({});
    expect(getEventStateActionLock({ isAllowed: false })).toEqual({});
    expect(
      getEventStateActionLock({ isAllowed: false, disabledReason: "Why." }),
    ).toEqual({ disabled: true, tooltip: "Why." });
  });

  // One record's state, and a selection's.
  const ROW_LOCK_SENTENCE: RegExp =
    /^You do not have permission to change this [a-z]+'s state\.$/;
  const BULK_LOCK_SENTENCE: RegExp =
    /^You do not have permission to change the state of these [a-z]+s\.$/;

  test("every kind has its own words for a row and for a selection", () => {
    for (const kind of Object.values(EventStateKind)) {
      const words: { rowLockSentence: string; bulkLockSentence: string } =
        EVENT_STATE_KINDS[kind].words;

      expect(words.rowLockSentence).toMatch(ROW_LOCK_SENTENCE);
      expect(words.bulkLockSentence).toMatch(BULK_LOCK_SENTENCE);
    }
  });
});

/*
 * A row carries its incident's number (IncidentsTable reads it for its
 * Number column), and a dialog about one incident names it by its number
 * first: two incidents in the list can share a title, and the dialog is
 * where someone has to be sure which one it moves
 * (Utils/Project/RecordNumber).
 */
describe("the dialogs of a numbered row name it by its number first", () => {
  const numbered: (stateId: string) => Incident = (
    stateId: string,
  ): Incident => {
    const row: Incident = incident({ stateId });
    row.incidentNumber = 18;
    row.incidentNumberWithPrefix = "INC-18";
    return row;
  };

  test("Change State: Pick the next state for INC-18 Checkout API down.", async () => {
    renderIncident(numbered(ACKNOWLEDGED));

    const modal: HTMLElement = await clickMenuItem("Change State");

    expect(modal).toHaveTextContent(
      "Pick the next state for INC-18 Checkout API down.",
    );
  });

  test("Acknowledge: the row's own line reads INC-18 Checkout API down", async () => {
    renderIncident(numbered(IDENTIFIED));

    const modal: HTMLElement = await clickMenuItem("Acknowledge");

    expect(
      within(modal).getByTestId("state-change-item-name"),
    ).toHaveTextContent(/^INC-18 Checkout API down$/);
  });

  test("a row numbered before numbers kept their prefix: #18", async () => {
    const row: Incident = incident({ stateId: ACKNOWLEDGED });
    row.incidentNumber = 18;
    renderIncident(row);

    const modal: HTMLElement = await clickMenuItem("Change State");

    expect(modal).toHaveTextContent(
      "Pick the next state for #18 Checkout API down.",
    );
  });
});

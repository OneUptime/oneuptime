import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE EXECUTE ON-CALL POLICY DIALOG, PICKING SEVERAL POLICIES (#13651).
 *
 * The real dialog, with its real form, picker and switch; only the network
 * (ModelAPI), the wording of an error (API) and the toast are stubbed. Each
 * run the dialog starts is the request ModelAPI.create sends.
 *
 *   - What it asks: its title, the record's description, one picker for
 *     one policy or several (live ones only, with + Create New On-Call
 *     Policy), and the switch to page them as observers.
 *   - Its button says how many it starts.
 *   - All started: one run per policy, the feed reads again, the dialog
 *     closes, and a toast says how many started.
 *   - Some refused: the feed reads again, the dialog stays open with only
 *     the refused ones picked, and says which and why, and that the others
 *     started. Execute again starts only those.
 */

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

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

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
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (err: unknown): string => {
        return (err as { message?: string })?.message || "Server Error";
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
      error: jest.fn(),
      info: jest.fn(),
      warning: jest.fn(),
    },
  };
});

// A project owner: allowed to create a policy from the picker.
jest.mock("../../../UI/Utils/Permission", () => {
  const owner: Array<string> = [
    "Public",
    "User",
    "CurrentUser",
    "ProjectOwner",
  ];

  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return owner;
      },
      getProjectPermissions: (): {
        permissions: Array<Record<string, unknown>>;
      } => {
        return {
          permissions: owner.map((permission: string) => {
            return { permission, labelIds: [], _type: "UserPermission" };
          }),
        };
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: owner };
      },
    },
  };
});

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

import ExecuteOnCallPoliciesModal, {
  EXECUTE_ON_CALL_POLICIES_BUTTON,
  ON_CALL_POLICIES_NOT_STARTED,
  ON_CALL_POLICIES_STARTED,
  OTHER_ON_CALL_POLICIES_STARTED,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPoliciesModal";
import { EXECUTE_ON_CALL_POLICY_WORDS } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPolicyWords";
import {
  PAGE_AS_OBSERVERS_DESCRIPTION,
  PAGE_AS_OBSERVERS_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutePolicy/PageAsObserversField";
import { EventStanding } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventDuration";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageRecordType } from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import { loadEntityDropdown } from "../../../UI/Components/EntityDropdown/LazyEntityDropdown";

const RECORD_ID: ObjectID = new ObjectID(
  "13651000-0000-4000-8000-000000000001",
);

const CHECKOUT: { id: string; name: string } = {
  id: "13651000-0000-4000-8000-0000000000a1",
  name: "Checkout primary on-call",
};
const PAYMENTS: { id: string; name: string } = {
  id: "13651000-0000-4000-8000-0000000000a2",
  name: "Payments on-call",
};
const DATABASE: { id: string; name: string } = {
  id: "13651000-0000-4000-8000-0000000000a3",
  name: "Database on-call",
};

const REFUSAL: string =
  "You do not have permission to create this On-Call Policy Execution Log. You need to have one of the following labels: Database.";

function policyRows(): Array<OnCallDutyPolicy> {
  return [CHECKOUT, PAYMENTS, DATABASE].map(
    (policy: { id: string; name: string }): OnCallDutyPolicy => {
      const row: OnCallDutyPolicy = new OnCallDutyPolicy();
      row._id = policy.id;
      row.name = policy.name;
      return row;
    },
  );
}

// The runs the dialog sent, in order.
function sentRuns(): Array<OnCallDutyPolicyExecutionLog> {
  return createMock.mock.calls.map(
    (call: Array<unknown>): OnCallDutyPolicyExecutionLog => {
      const request: {
        model: OnCallDutyPolicyExecutionLog;
        modelType: unknown;
      } = call[0] as never;

      expect(request.modelType).toBe(OnCallDutyPolicyExecutionLog);

      return request.model;
    },
  );
}

function sentPolicyIds(): Array<string> {
  return sentRuns().map((run: OnCallDutyPolicyExecutionLog): string => {
    return run.onCallDutyPolicyId!.toString();
  });
}

// Refuses the policies named, each time it is asked to start them.
const refusedPolicyIds: Set<string> = new Set<string>();

interface RenderedDialog {
  onClose: MockFunction;
  onExecuted: MockFunction;
}

async function renderDialog(data?: {
  recordType?: OnCallPageRecordType;
  standing?: EventStanding | undefined;
}): Promise<RenderedDialog> {
  const onClose: MockFunction = getJestMockFunction();
  const onExecuted: MockFunction = getJestMockFunction();

  await act(async (): Promise<void> => {
    render(
      <ExecuteOnCallPoliciesModal
        recordType={data?.recordType || OnCallPageRecordType.Incident}
        recordId={RECORD_ID}
        standing={data?.standing}
        onClose={onClose}
        onExecuted={onExecuted}
      />,
    );
  });

  await screen.findByRole("combobox", { name: /^On-Call Policies/ });

  return { onClose, onExecuted };
}

function policiesInput(): HTMLElement {
  return screen.getByRole("combobox", { name: /^On-Call Policies/ });
}

function executeButton(): HTMLElement {
  return screen.getByTestId("modal-footer-submit-button");
}

function pickedPolicies(): Array<string> {
  return screen
    .queryAllByTestId("entity-dropdown-chip-label")
    .map((chip: HTMLElement): string => {
      return chip.textContent || "";
    });
}

// Clicked as React sees a click: inside act, so every update is drawn.
async function click(element: HTMLElement): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(element);
  });
}

async function pick(names: Array<string>): Promise<void> {
  for (const name of names) {
    await click(policiesInput());
    await click(
      await screen.findByRole("option", {
        name: (accessibleName: string): boolean => {
          return accessibleName.includes(name);
        },
      }),
    );
  }
}

async function execute(): Promise<void> {
  await click(executeButton());
}

beforeAll(async () => {
  await loadEntityDropdown();
});

beforeEach(() => {
  refusedPolicyIds.clear();
  getListMock.mockReset();
  createMock.mockReset();
  toastSuccessMock.mockReset();

  getListMock.mockImplementation(
    async (data: {
      limit?: number;
    }): Promise<{
      data: Array<OnCallDutyPolicy>;
      count: number;
      skip: number;
      limit: number;
    }> => {
      const rows: Array<OnCallDutyPolicy> = policyRows();

      return {
        data: rows,
        count: rows.length,
        skip: 0,
        limit: data.limit || 50,
      };
    },
  );

  createMock.mockImplementation(
    async (request: {
      model: OnCallDutyPolicyExecutionLog;
    }): Promise<{ data: OnCallDutyPolicyExecutionLog }> => {
      if (refusedPolicyIds.has(request.model.onCallDutyPolicyId!.toString())) {
        throw new Error(REFUSAL);
      }

      return { data: request.model };
    },
  );
});

afterEach(() => {
  cleanup();
});

describe("what the dialog asks", () => {
  test("its title, the record's description, one picker for one policy or several, and the observers switch", async () => {
    await renderDialog({ standing: EventStanding.Acknowledged });

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(within(dialog).getByTestId("modal-title")).toHaveTextContent(
      "Execute On-Call Policy",
    );
    expect(dialog).toHaveTextContent(
      EXECUTE_ON_CALL_POLICY_WORDS[OnCallPageRecordType.Incident].acknowledged,
    );
    expect(dialog).toHaveTextContent("Pick one or more.");
    expect(policiesInput()).toHaveAttribute(
      "placeholder",
      "Select On-Call Policies",
    );

    const observers: HTMLElement = screen.getByRole("switch", {
      name: new RegExp(PAGE_AS_OBSERVERS_TITLE),
    });

    expect(observers).toHaveAttribute("aria-checked", "false");
    expect(dialog).toHaveTextContent(PAGE_AS_OBSERVERS_DESCRIPTION);

    // Nothing picked yet: the one action, in its words for one policy.
    expect(executeButton()).toHaveTextContent(/^Execute Policy$/);
  });

  test("the description is the record's own: an alert episode nobody acknowledged", async () => {
    await renderDialog({
      recordType: OnCallPageRecordType.AlertEpisode,
      standing: EventStanding.Open,
    });

    expect(screen.getByTestId("modal")).toHaveTextContent(
      EXECUTE_ON_CALL_POLICY_WORDS[OnCallPageRecordType.AlertEpisode].open,
    );
  });

  test("the picker offers live policies only, and a new policy can be created from it", async () => {
    await renderDialog();
    await click(policiesInput());

    expect(
      await screen.findByRole("option", {
        name: (name: string): boolean => {
          return name.includes(DATABASE.name);
        },
      }),
    ).toBeInTheDocument();

    expect(getListMock).toHaveBeenCalled();

    for (const call of getListMock.mock.calls) {
      const request: { modelType: unknown; query: Record<string, unknown> } =
        call[0] as never;

      expect(request.modelType).toBe(OnCallDutyPolicy);
      // Archived policies page no one (OnCallDutyPolicyArchive).
      expect(request.query).toEqual(
        expect.objectContaining({ isArchived: false }),
      );
    }

    expect(
      await screen.findByTestId("entity-dropdown-quick-create-button"),
    ).toHaveTextContent("Create New On-Call Policy");
  });

  test("its button says how many policies it starts", async () => {
    expect(EXECUTE_ON_CALL_POLICIES_BUTTON).toEqual({
      one: "Execute {{count}} Policy",
      other: "Execute {{count}} Policies",
    });

    await renderDialog();

    await pick([CHECKOUT.name]);
    expect(executeButton()).toHaveTextContent(/^Execute Policy$/);

    await pick([PAYMENTS.name]);
    expect(executeButton()).toHaveTextContent(/^Execute 2 Policies$/);

    await pick([DATABASE.name]);
    expect(executeButton()).toHaveTextContent(/^Execute 3 Policies$/);
    expect(pickedPolicies()).toEqual([
      CHECKOUT.name,
      PAYMENTS.name,
      DATABASE.name,
    ]);
  });

  test("nothing picked: Execute starts nothing", async () => {
    const dialog: RenderedDialog = await renderDialog();

    await execute();

    await waitFor(() => {
      expect(policiesInput()).toHaveAttribute("aria-invalid", "true");
    });
    expect(createMock).not.toHaveBeenCalled();
    expect(dialog.onExecuted).not.toHaveBeenCalled();
    expect(dialog.onClose).not.toHaveBeenCalled();
  });
});

describe("executing the picked policies", () => {
  test("three picked, all started: one run each, in the order picked, then the feed reads again and the dialog closes", async () => {
    const dialog: RenderedDialog = await renderDialog();

    await pick([CHECKOUT.name, PAYMENTS.name, DATABASE.name]);
    await execute();

    await waitFor(() => {
      expect(dialog.onClose).toHaveBeenCalledTimes(1);
    });

    expect(sentPolicyIds()).toEqual([CHECKOUT.id, PAYMENTS.id, DATABASE.id]);

    for (const run of sentRuns()) {
      expect(run.triggeredByIncidentId?.toString()).toBe(RECORD_ID.toString());
      expect(run.userNotificationEventType).toBe(
        UserNotificationEventType.IncidentCreated,
      );
      expect(run.isObserverPage).toBe(false);
    }

    expect(dialog.onExecuted).toHaveBeenCalledTimes(1);
    expect(toastSuccessMock).toHaveBeenCalledTimes(1);
    expect(toastSuccessMock).toHaveBeenCalledWith(
      "3 on-call policies started",
      { dataTestId: "on-call-policies-started-toast" },
    );
    expect(ON_CALL_POLICIES_STARTED).toEqual({
      one: "On-call policy started",
      other: "{{count}} on-call policies started",
    });
  });

  test("paged as observers: every policy's run pages as observers", async () => {
    const dialog: RenderedDialog = await renderDialog({
      recordType: OnCallPageRecordType.Alert,
    });

    await pick([CHECKOUT.name, DATABASE.name]);
    await click(
      screen.getByRole("switch", { name: new RegExp(PAGE_AS_OBSERVERS_TITLE) }),
    );
    await execute();

    await waitFor(() => {
      expect(dialog.onClose).toHaveBeenCalledTimes(1);
    });

    expect(sentPolicyIds()).toEqual([CHECKOUT.id, DATABASE.id]);

    for (const run of sentRuns()) {
      expect(run.isObserverPage).toBe(true);
      expect(run.triggeredByAlertId?.toString()).toBe(RECORD_ID.toString());
      expect(run.userNotificationEventType).toBe(
        UserNotificationEventType.AlertCreated,
      );
    }
  });

  test("one policy picked and started: closes, saying so", async () => {
    const dialog: RenderedDialog = await renderDialog();

    await pick([PAYMENTS.name]);
    await execute();

    await waitFor(() => {
      expect(dialog.onClose).toHaveBeenCalledTimes(1);
    });

    expect(sentPolicyIds()).toEqual([PAYMENTS.id]);
    expect(toastSuccessMock).toHaveBeenCalledWith("On-call policy started", {
      dataTestId: "on-call-policies-started-toast",
    });
  });

  test("one of three refused: stays open with only it picked, names it with the server's words, says the others started, and Execute starts only it", async () => {
    const dialog: RenderedDialog = await renderDialog();

    refusedPolicyIds.add(DATABASE.id);

    await pick([CHECKOUT.name, DATABASE.name, PAYMENTS.name]);
    await execute();

    const error: HTMLElement = await screen.findByTestId(
      "execute-on-call-policies-error",
    );

    // Every policy was tried: the refusal did not stop the one after it.
    expect(sentPolicyIds()).toEqual([CHECKOUT.id, DATABASE.id, PAYMENTS.id]);

    expect(error).toHaveTextContent("1 policy was not started");
    expect(ON_CALL_POLICIES_NOT_STARTED).toEqual({
      one: "{{count}} policy was not started",
      other: "{{count}} policies were not started",
    });

    const failures: Array<HTMLElement> = within(error).getAllByTestId(
      "execute-on-call-policies-failure",
    );

    expect(failures).toHaveLength(1);
    expect(failures[0]).toHaveTextContent(DATABASE.name);
    expect(failures[0]).toHaveTextContent(REFUSAL);
    expect(
      within(error).getByTestId("execute-on-call-policies-started"),
    ).toHaveTextContent("The other 2 policies were started.");
    expect(OTHER_ON_CALL_POLICIES_STARTED).toEqual({
      one: "The other policy was started.",
      other: "The other {{count}} policies were started.",
    });

    // The feed reads again, to show the two runs that started.
    expect(dialog.onExecuted).toHaveBeenCalledTimes(1);
    expect(dialog.onClose).not.toHaveBeenCalled();
    expect(toastSuccessMock).not.toHaveBeenCalled();

    // Only the refused policy stays picked, and the button says so.
    await waitFor(() => {
      expect(pickedPolicies()).toEqual([DATABASE.name]);
    });
    expect(executeButton()).toHaveTextContent(/^Execute Policy$/);
    // One message, in the list: not a second time at the top of the dialog.
    expect(screen.queryByTestId("modal-error")).not.toBeInTheDocument();

    // The label is added, and Execute starts only the database policy.
    refusedPolicyIds.clear();
    await execute();

    await waitFor(() => {
      expect(dialog.onClose).toHaveBeenCalledTimes(1);
    });

    expect(sentPolicyIds()).toEqual([
      CHECKOUT.id,
      DATABASE.id,
      PAYMENTS.id,
      DATABASE.id,
    ]);
    expect(dialog.onExecuted).toHaveBeenCalledTimes(2);
    expect(toastSuccessMock).toHaveBeenCalledWith("On-call policy started", {
      dataTestId: "on-call-policies-started-toast",
    });
  });

  test("every policy refused: all stay picked, each named, and nothing said to have started", async () => {
    const dialog: RenderedDialog = await renderDialog();

    refusedPolicyIds.add(CHECKOUT.id);
    refusedPolicyIds.add(PAYMENTS.id);
    refusedPolicyIds.add(DATABASE.id);

    await pick([CHECKOUT.name, PAYMENTS.name, DATABASE.name]);
    await execute();

    const error: HTMLElement = await screen.findByTestId(
      "execute-on-call-policies-error",
    );

    expect(error).toHaveTextContent("3 policies were not started");
    expect(
      within(error)
        .getAllByTestId("execute-on-call-policies-failure")
        .map((failure: HTMLElement): string => {
          return failure.textContent || "";
        }),
    ).toEqual([
      `${CHECKOUT.name}${REFUSAL}`,
      `${PAYMENTS.name}${REFUSAL}`,
      `${DATABASE.name}${REFUSAL}`,
    ]);
    expect(
      within(error).queryByTestId("execute-on-call-policies-started"),
    ).not.toBeInTheDocument();

    expect(pickedPolicies()).toEqual([
      CHECKOUT.name,
      PAYMENTS.name,
      DATABASE.name,
    ]);
    expect(executeButton()).toHaveTextContent(/^Execute 3 Policies$/);
    expect(dialog.onExecuted).toHaveBeenCalledTimes(1);
    expect(dialog.onClose).not.toHaveBeenCalled();
  });

  test("one policy picked and refused: the server's answer, as the dialog always said it, and it stays picked", async () => {
    const dialog: RenderedDialog = await renderDialog();

    refusedPolicyIds.add(PAYMENTS.id);

    await pick([PAYMENTS.name]);
    await execute();

    expect(await screen.findByTestId("modal-error")).toHaveTextContent(REFUSAL);
    expect(
      screen.queryByTestId("execute-on-call-policies-error"),
    ).not.toBeInTheDocument();
    expect(pickedPolicies()).toEqual([PAYMENTS.name]);
    expect(executeButton()).toHaveTextContent(/^Execute Policy$/);
    expect(dialog.onExecuted).toHaveBeenCalledTimes(1);
    expect(dialog.onClose).not.toHaveBeenCalled();
  });

  test("while it runs, its button is busy, so it is pressed once", async () => {
    const answers: Array<() => void> = [];

    createMock.mockImplementation(
      (request: { model: OnCallDutyPolicyExecutionLog }): Promise<unknown> => {
        return new Promise<unknown>((resolve: (value: unknown) => void) => {
          answers.push(() => {
            resolve({ data: request.model });
          });
        });
      },
    );

    const dialog: RenderedDialog = await renderDialog();

    await pick([CHECKOUT.name, PAYMENTS.name]);
    await execute();

    await waitFor(() => {
      expect(answers).toHaveLength(1);
    });
    expect(executeButton()).toBeDisabled();

    // The second waits for the first one's answer.
    await act(async (): Promise<void> => {
      answers[0]!();
    });
    await waitFor(() => {
      expect(answers).toHaveLength(2);
    });

    await act(async (): Promise<void> => {
      answers[1]!();
    });
    await waitFor(() => {
      expect(dialog.onClose).toHaveBeenCalledTimes(1);
    });
    expect(sentPolicyIds()).toEqual([CHECKOUT.id, PAYMENTS.id]);
  });
});

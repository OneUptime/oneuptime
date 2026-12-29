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
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import React, { ReactElement } from "react";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { FormType } from "../../../UI/Components/Forms/ModelForm";
import ModelFormModal from "../../../UI/Components/ModelFormModal/ModelFormModal";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import getJestMockFunction, { MockFunction } from "../../MockType";
import API from "../../../UI/Utils/API/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import URL from "../../../Types/API/URL";

/*
 * A workspace notification rule's create form, walked in a browser-like DOM.
 *
 * Its Rules step asked when the rule fires and where it posts on one page:
 * the Any/All switch and the conditions, then the existing-channel, chat and
 * new-channel switches, each opening its own options - a dozen fields at
 * once. It now asks the two on separate steps, Conditions then Destination,
 * and each step checks its own half. Both halves still edit the one
 * notificationRule the rule is saved with.
 *
 * A rule for incidents or alerts has one more step, Video Call: whether the
 * rule starts a call for the event, and where. It edits the same
 * notificationRule, and it is the last step, so the rule is created from it.
 *
 * The production table builds the form; only the table around it is
 * replaced, by the create modal the real table opens (the same
 * ModelFormModal, ModelForm and BasicForm). Transport, permissions and the
 * project are stubbed.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const createOrUpdateMock: MockFunction = getJestMockFunction();

// What the rules page hands its table, as the table last got it.
const tableProps: {
  last: ModelTableProps<WorkspaceNotificationRule> | undefined;
} = { last: undefined };

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (
      props: ModelTableProps<WorkspaceNotificationRule>,
    ): ReactElement => {
      tableProps.last = props;

      // What the real table opens from its Create button.
      return (
        <ModelFormModal<WorkspaceNotificationRule>
          title="Create Notification Rule"
          name="Settings > Create Notification Rule"
          modelType={props.modelType}
          modalWidth={props.createEditModalWidth}
          initialValues={props.createInitialValues}
          submitButtonText="Create Notification Rule"
          onClose={() => {}}
          onSuccess={() => {}}
          onBeforeCreate={props.onBeforeCreate}
          formProps={{
            id: "create-WorkspaceNotificationRule-from",
            name: "create-WorkspaceNotificationRule-from",
            modelType: props.modelType,
            fields: props.formFields || [],
            steps: props.formSteps || [],
            formType: FormType.Create,
          }}
        />
      );
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<null> => {
        return null;
      },
      getList: async (): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User, Permission.Public];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [
            Permission.ProjectOwner,
            Permission.User,
            Permission.Public,
          ],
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
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): ObjectID => {
        return PROJECT_ID;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

import WorkspaceNotificationRuleTable from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/WorkspaceNotificationRulesTable";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import Label from "../../../Models/DatabaseModels/Label";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";

const NAME_PLACEHOLDER: string = "Notify DevOps Team";
const SUBMIT_LABEL: string = "Create Notification Rule";

/*
 * The project's number prefixes, as GET
 * /workspace-notification-rule/number-prefixes answers them: the rule
 * form's channel name preview is built from them. Any other request the
 * table makes is refused, as the old tests never answered one.
 */
let numberPrefixesAnswer: JSONObject | "refuse" = {
  Incident: "INC-",
  Alert: "ALT-",
  "Incident Episode": "IE-",
  "Alert Episode": "AE-",
  "Scheduled Maintenance": "SM-",
};

// What GET /mattermost/connected-teams answers; unanswered when undefined.
let mattermostTeamsAnswer: JSONObject | undefined = undefined;

const apiGets: Array<string> = [];

beforeEach(() => {
  apiGets.length = 0;

  jest.spyOn(API, "get").mockImplementation((async (options: {
    url: URL;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
    const route: string = new globalThis.URL(options.url.toString()).pathname;
    apiGets.push(route);

    if (
      route.endsWith("/workspace-notification-rule/number-prefixes") &&
      numberPrefixesAnswer !== "refuse"
    ) {
      return new HTTPResponse<JSONObject>(
        200,
        { numberPrefixes: numberPrefixesAnswer },
        {},
      );
    }

    // A Microsoft Teams rule's form lists the teams and chats it can use.
    if (route.endsWith("/microsoft-teams/teams")) {
      return new HTTPResponse<JSONObject>(
        200,
        { teams: [{ id: "team-ops", name: "Ops" }] },
        {},
      );
    }

    if (route.endsWith("/microsoft-teams/chats")) {
      return new HTTPResponse<JSONObject>(200, { chats: [] }, {});
    }

    if (
      route.endsWith("/mattermost/connected-teams") &&
      mattermostTeamsAnswer
    ) {
      return new HTTPResponse<JSONObject>(200, mattermostTeamsAnswer, {});
    }

    return new HTTPErrorResponse(500, { message: "Not answered" }, {});
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * The Channel Name Prefix field, found by its label: its placeholder is an
 * example ("e.g. prod-"), not a value. Most rules need no prefix, so it is
 * folded under More fields; this opens the fold first. The channel's fold is
 * the first of its step: a monitor rule's Destination ends with another, for
 * how much of a description its messages show (#14506).
 */
async function prefixField(): Promise<HTMLElement> {
  const folds: Array<HTMLElement> = await within(dialog()).findAllByRole(
    "button",
    { name: "More fields" },
  );
  const channelFold: HTMLElement = folds[0]!;

  if (channelFold.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(channelFold);
  }

  return within(dialog()).findByRole("textbox", {
    name: /^Channel Name Prefix/,
  });
}

// What the box under the Destination step says the rule does, a line each.
function summary(): Array<string> {
  return within(within(dialog()).getByTestId("notification-rule-summary"))
    .queryAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
}

function box(name: RegExp): HTMLElement {
  return within(dialog()).getByRole("checkbox", { name });
}

const ON_CALL_BOX: RegExp = /^On-call responders, as they are paged/;
const ROLES_BOX: RegExp =
  /^Incident Commander and other incident roles, as they are assigned/;
const OWNERS_BOX: RegExp = /^Owners, as they are added/;

function dialog(): HTMLElement {
  return screen.getByRole("dialog", { name: "Create Notification Rule" });
}

function progress(): HTMLElement {
  return within(dialog()).getByRole("navigation", { name: "Progress" });
}

function activeStep(): string {
  return progress().querySelector('[aria-current="step"]')?.textContent || "";
}

function stepTitles(): Array<string> {
  return Array.from(progress().querySelectorAll("li")).map(
    (item: Element): string => {
      return item.textContent || "";
    },
  );
}

function switchNamed(name: RegExp): HTMLElement {
  return within(dialog()).getByRole("switch", { name });
}

async function waitForStep(title: string): Promise<void> {
  await waitFor(() => {
    expect(activeStep()).toBe(title);
  });
}

async function next(user: UserEvent): Promise<void> {
  await user.click(
    await within(dialog()).findByRole("button", { name: "Next" }),
  );
}

async function submit(user: UserEvent): Promise<void> {
  await user.click(
    await within(dialog()).findByRole("button", { name: SUBMIT_LABEL }),
  );
}

async function renderForm(
  eventType: NotificationRuleEventType,
  workspaceType: WorkspaceType = WorkspaceType.Slack,
): Promise<UserEvent> {
  await act(async (): Promise<void> => {
    render(
      <WorkspaceNotificationRuleTable
        workspaceType={workspaceType}
        eventType={eventType}
      />,
    );
  });

  await screen.findByPlaceholderText(NAME_PLACEHOLDER, {}, { timeout: 10000 });

  return userEvent.setup({ delay: null });
}

/*
 * Each half of the rule is a BasicForm of its own, and BasicForm hands a
 * change up only once its initial values have settled - in an effect that
 * runs after its fields are drawn. A click that lands between the two is
 * kept by the half and never reaches the rule. A person cannot click that
 * fast; a test on a loaded CI runner can, so it lets the effects run first.
 */
async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 50);
    });
  });
}

/*
 * Each half is a form of its own inside the step, and fills in its fields a
 * tick after the step opens, so arriving waits for its first control.
 */
async function toConditions(user: UserEvent): Promise<void> {
  fireEvent.change(screen.getByPlaceholderText(NAME_PLACEHOLDER), {
    target: { value: "Page the database team" },
  });
  await next(user);
  await waitForStep("Conditions");
  await within(dialog()).findByTestId("notification-rule-applies-to-all");
  await settle();
}

async function toDestination(user: UserEvent): Promise<void> {
  await toConditions(user);
  await next(user);
  await waitForStep("Destination");
  await within(dialog()).findByRole("switch", {
    name: /^Post to existing channels/,
  });
  await settle();
}

/*
 * On from the Destination step, which checks the destination on the way,
 * to the Updates step: which updates the rule posts (#7581).
 */
async function toUpdates(user: UserEvent): Promise<void> {
  await next(user);
  await waitForStep("Updates");
  await within(dialog()).findByRole("radiogroup", {
    name: "Which updates to post",
  });
  await settle();
}

// On through the Updates step, as it is, to the Video Call step.
async function toVideoCall(user: UserEvent): Promise<void> {
  await toUpdates(user);
  await next(user);
  await waitForStep("Video Call");
  await within(dialog()).findByRole("switch", {
    name: /^Start a video call for the/,
  });
  await settle();
}

type CreateCall = {
  model: WorkspaceNotificationRule;
  miscDataProps?: JSONObject | undefined;
};

function createCall(): CreateCall {
  return createOrUpdateMock.mock.calls[0]?.[0] as CreateCall;
}

describe("Create a Slack notification rule for incidents", () => {
  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  test("walks Basic, Conditions, Destination, Updates, then Video Call", async () => {
    await renderForm(NotificationRuleEventType.Incident);

    expect(stepTitles()).toEqual([
      "Basic",
      "Conditions",
      "Destination",
      "Updates",
      "Video Call",
    ]);
    expect(activeStep()).toBe("Basic");
  });

  test("asks only when the rule fires on the Conditions step", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);

    /*
     * Which incidents the rule is for. When conditions are checked waits
     * for the conditions: over "All incidents" it was a paragraph about
     * conditions the rule did not have, the first thing the step said.
     */
    expect(within(dialog()).getByText("Which incidents")).toBeVisible();
    expect(
      within(dialog()).queryByText(/^Conditions are checked when/),
    ).not.toBeInTheDocument();
    /*
     * Then all of them, or only those that match conditions: a new rule is
     * for every incident and says so, with no condition to fill in.
     */
    expect(
      within(dialog()).getByRole("radiogroup", { name: "Which incidents" }),
    ).toBeVisible();
    expect(
      within(dialog()).getByRole("radio", { name: "All incidents" }),
    ).toBeChecked();
    expect(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    ).not.toBeChecked();
    expect(
      within(dialog()).queryByRole("button", { name: "Add Condition" }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByTestId("notification-rule-no-conditions-yet"),
    ).not.toBeInTheDocument();
    // No conditions yet: nothing to combine, so no All / Any.
    expect(within(dialog()).queryAllByRole("radio")).toHaveLength(2);
    expect(
      within(dialog()).queryByRole("radio", { name: "Any" }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("switch", {
        name: /^Post to existing channels/,
      }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("switch", {
        name: /^Create a channel for each incident/,
      }),
    ).not.toBeInTheDocument();
  });

  test("says when conditions are checked over the conditions, once there are some", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);
    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    );

    const sentence: string =
      "Conditions are checked when an incident is created and again each time it changes, so a rule for acknowledged incidents acts when an incident is acknowledged.";
    expect(within(dialog()).getByText(sentence)).toBeVisible();
    // Read with the answer that opened them.
    expect(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    ).toHaveAccessibleDescription(sentence);
    // Above the conditions it is about.
    const conditions: HTMLElement = within(dialog()).getByTestId(
      "notification-rule-applies-to-conditions",
    );
    expect(within(conditions).getByText(sentence)).toBe(
      conditions.firstElementChild,
    );

    await user.click(
      within(dialog()).getByRole("radio", { name: "All incidents" }),
    );
    expect(within(dialog()).queryByText(sentence)).not.toBeInTheDocument();
  });

  // No conditions is a rule for every incident, not a missing answer.
  test("can leave the Conditions step without any condition", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);
    await next(user);

    await waitForStep("Destination");
    expect(within(dialog()).queryAllByRole("alert")).toHaveLength(0);
  });

  test("does not leave the Conditions step with a condition left half-written", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);
    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    );
    await next(user);

    expect(
      await within(dialog()).findByText(/^Value is required for /),
    ).toBeVisible();
    expect(activeStep()).toBe("Conditions");
  });

  test("asks only where the rule posts on the Destination step", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);

    expect(within(dialog()).getByText("Then, in Slack")).toBeVisible();
    expect(switchNamed(/^Post to existing channels/)).toBeVisible();
    expect(switchNamed(/^Create a channel for each incident/)).toBeVisible();
    expect(
      within(dialog()).queryByRole("button", { name: "Add Condition" }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("radio", { name: "Any" }),
    ).not.toBeInTheDocument();

    // Not the last step: the rule is created from the Video Call step.
    expect(
      await within(dialog()).findByRole("button", { name: "Next" }),
    ).toBeVisible();
    expect(
      within(dialog()).queryByRole("button", { name: SUBMIT_LABEL }),
    ).not.toBeInTheDocument();
  });

  // Not on arrival - only once the person tries to create the rule.
  test("asks for a destination before creating the rule, without nagging on arrival", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);

    expect(within(dialog()).queryAllByRole("alert")).toHaveLength(0);

    await next(user);

    expect(
      await within(dialog()).findByText(
        "Please select a destination: create a Slack channel or post to an existing Slack channel",
      ),
    ).toBeVisible();
    expect(activeStep()).toBe("Destination");
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  test("asks for the channel name of an existing channel", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Post to existing channels/));
    await next(user);

    expect(
      await within(dialog()).findByText(
        "Existing Slack channel name is required",
      ),
    ).toBeVisible();
    expect(activeStep()).toBe("Destination");
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  test("creates the rule with both halves in one notificationRule, and nothing else sent", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Post to existing channels/));
    fireEvent.change(
      await within(dialog()).findByPlaceholderText("#incidents, #ops"),
      { target: { value: "#incidents" } },
    );
    await settle();
    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const call: CreateCall = createCall();
    const rule: JSONObject = call.model
      .notificationRule as unknown as JSONObject;

    expect(call.model.name).toBe("Page the database team");
    expect(call.model.eventType).toBe(NotificationRuleEventType.Incident);
    expect(call.model.workspaceType).toBe(WorkspaceType.Slack);
    expect(rule["shouldPostToExistingChannel"]).toBe(true);
    expect(rule["existingChannelNames"]).toBe("#incidents");
    /*
     * What the Conditions step held: no conditions - and All, which a new
     * rule starts on, kept although the step never asked.
     */
    expect(rule["filterCondition"]).toBe(FilterCondition.All);
    expect(rule["filters"]).toEqual([]);
    // A call is only started by a rule that asks for one.
    expect(rule["shouldStartVideoCall"]).toBeUndefined();
    // The Destination and Video Call steps' own keys are form-only: never sent.
    expect(call.miscDataProps).toEqual({});
    expect(Object.keys(rule)).not.toContain("alsoInviteToNewChannel");
  });

  /*
   * A channel the rule creates gets everybody the incident has, each as
   * they join it: a new rule starts with every box ticked, and is saved so.
   */
  test("a new rule's channel gets everyone the incident has, ticked from the start", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);

    // Asked only once the rule creates a channel.
    expect(
      within(dialog()).queryByRole("heading", {
        name: "Who joins the channel",
      }),
    ).not.toBeInTheDocument();

    await user.click(switchNamed(/^Create a channel for each incident/));
    await settle();

    expect(
      await within(dialog()).findByRole("heading", {
        name: "Who joins the channel",
      }),
    ).toBeVisible();
    expect(box(ON_CALL_BOX)).toBeChecked();
    expect(box(ROLES_BOX)).toBeChecked();
    expect(box(OWNERS_BOX)).toBeChecked();

    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["shouldCreateNewChannel"]).toBe(true);
    expect(rule["shouldAutomaticallyInviteOnCallUsersToNewChannel"]).toBe(true);
    expect(rule["shouldInviteIncidentRolesToNewChannel"]).toBe(true);
    expect(rule["shouldInviteOwnersToNewChannel"]).toBe(true);
  });

  test("the box under the step says what the rule does, as the choices are made", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);

    expect(
      within(dialog()).getByTestId("notification-rule-summary"),
    ).toHaveTextContent(
      "Pick where this rule posts: existing channels, a channel of its own for each one, or both.",
    );

    await user.click(switchNamed(/^Create a channel for each incident/));
    await settle();

    expect(summary()).toEqual([
      "Creates a channel like #inc-42 for each incident.",
      "Invites on-call responders as they are paged, the Incident Commander and other incident roles as they are assigned and owners as they are added.",
      "Keeps the channel topic up to date.",
    ]);

    await user.click(box(OWNERS_BOX));
    await settle();
    await user.click(
      switchNamed(/^Archive the channel when the incident is resolved/),
    );
    await settle();
    await user.click(switchNamed(/^Post to existing channels/));
    await settle();
    fireEvent.change(
      await within(dialog()).findByPlaceholderText("#incidents, #ops"),
      { target: { value: "#ops" } },
    );
    await settle();

    expect(summary()).toEqual([
      "Creates a channel like #inc-42 for each incident.",
      "Invites on-call responders as they are paged and the Incident Commander and other incident roles as they are assigned.",
      "Keeps the channel topic up to date.",
      "Archives the channel when the incident is resolved.",
      "Posts updates in #ops.",
    ]);

    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    // What the sentences said is what was saved.
    expect(rule["shouldInviteOwnersToNewChannel"]).toBe(false);
    expect(rule["shouldInviteIncidentRolesToNewChannel"]).toBe(true);
    expect(rule["archiveChannelAutomatically"]).toBe(true);
    expect(rule["keepChannelTopicUpToDate"]).toBe(true);
    expect(rule["existingChannelNames"]).toBe("#ops");
  });

  /*
   * All or Any is asked only once there are two conditions to combine, under
   * them; a rule with fewer is created with All, which it never asked.
   */
  test("asks All or Any only once there are two conditions, and creates the rule with the one picked", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);

    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    );
    await settle();
    fireEvent.change(within(dialog()).getAllByRole("textbox")[0]!, {
      target: { value: "database" },
    });
    await settle();

    // One condition: nothing to combine, so no All / Any.
    expect(
      within(dialog()).queryByRole("radio", { name: "Any" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(dialog()).getByRole("button", { name: "Add Condition" }),
    );
    await settle();
    fireEvent.change(within(dialog()).getAllByRole("textbox")[1]!, {
      target: { value: "postgres" },
    });
    await settle();

    const all: HTMLElement = await within(dialog()).findByRole("radio", {
      name: "All",
    });
    expect(all).toBeChecked();

    await user.click(within(dialog()).getByRole("radio", { name: "Any" }));
    await settle();

    await next(user);
    await waitForStep("Destination");
    await settle();
    await user.click(switchNamed(/^Create a channel for each incident/));
    fireEvent.change(await prefixField(), {
      target: { value: "oneuptime-incident-" },
    });
    await settle();
    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["filterCondition"]).toBe(FilterCondition.Any);
    expect(
      (rule["filters"] as Array<JSONObject>).map(
        (filter: JSONObject): unknown => {
          return filter["value"];
        },
      ),
    ).toEqual(["database", "postgres"]);
  });

  test("creates a rule with one condition with All, which it never asked", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);

    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only incidents that match conditions",
      }),
    );
    await settle();
    fireEvent.change(within(dialog()).getAllByRole("textbox")[0]!, {
      target: { value: "database" },
    });
    await settle();

    // One condition: nothing to combine, so no All / Any.
    expect(
      within(dialog()).queryByRole("radio", { name: "Any" }),
    ).not.toBeInTheDocument();

    await next(user);
    await waitForStep("Destination");
    await settle();
    await user.click(switchNamed(/^Create a channel for each incident/));
    fireEvent.change(await prefixField(), {
      target: { value: "oneuptime-incident-" },
    });
    await settle();
    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["filterCondition"]).toBe(FilterCondition.All);
    expect(rule["filters"]).toEqual([
      expect.objectContaining({ value: "database" }),
    ]);
  });

  test("asks on the Video Call step whether the rule starts a call, off to begin with", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Create a channel for each incident/));
    fireEvent.change(await prefixField(), {
      target: { value: "oneuptime-incident-" },
    });
    await settle();
    await toVideoCall(user);

    expect(switchNamed(/^Start a video call for the incident/)).toHaveAttribute(
      "aria-checked",
      "false",
    );
    // Nothing to pick until the call is on.
    expect(within(dialog()).queryAllByRole("radio")).toHaveLength(0);
    // The last step: its button creates the rule.
    expect(
      within(dialog()).getByRole("button", { name: SUBMIT_LABEL }),
    ).toBeVisible();
  });

  /*
   * Each step opens with its question as a heading, at the level of the
   * Destination step's own "Who joins the channel" section. The questions
   * were field labels, smaller than that section's heading, so the step's
   * one title read as a caption under it.
   */
  test("each step opens with its question as a heading, as its sections are headed", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toConditions(user);

    const which: HTMLElement = within(dialog()).getByRole("heading", {
      name: "Which incidents",
    });

    expect(which.tagName).toBe("H3");
    // Nothing on the step is left out: no "(Optional)" beside its question.
    expect(which).toHaveTextContent(/^Which incidents$/);

    await next(user);
    await waitForStep("Destination");
    await within(dialog()).findByRole("switch", {
      name: /^Post to existing channels/,
    });
    await settle();

    const then: HTMLElement = within(dialog()).getByRole("heading", {
      name: "Then, in Slack",
    });

    expect(then.tagName).toBe("H3");
    expect(
      within(dialog()).getByText(
        "Where updates are posted, and who joins the channel the rule creates.",
      ),
    ).toBeVisible();

    await user.click(switchNamed(/^Create a channel for each incident/));

    const whoJoins: HTMLElement = await within(dialog()).findByRole("heading", {
      name: "Who joins the channel",
    });

    // The step's heading and its section's, one level, in reading order.
    expect(whoJoins.tagName).toBe(then.tagName);
    expect(whoJoins.className).toBe(then.className);
    expect(
      then.compareDocumentPosition(whoJoins) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    fireEvent.change(await prefixField(), {
      target: { value: "oneuptime-incident-" },
    });
    await settle();
    await toVideoCall(user);

    const videoCall: HTMLElement = within(dialog()).getByRole("heading", {
      name: "Video call",
    });

    expect(videoCall.className).toBe(then.className);
    expect(
      within(dialog()).getByText(
        "Start a dedicated call for the incident when this rule fires.",
      ),
    ).toBeVisible();
  });

  test("creates a rule that starts the huddle of the channel it creates", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Create a channel for each incident/));
    fireEvent.change(await prefixField(), {
      target: { value: "oneuptime-incident-" },
    });
    await settle();
    await toVideoCall(user);

    await user.click(switchNamed(/^Start a video call for the incident/));
    await settle();

    // With no connections yet, the channel's huddle is the one place, and is picked.
    const huddle: HTMLElement = await within(dialog()).findByRole("radio", {
      name: /Slack huddle/,
    });

    expect(huddle).toHaveAttribute("aria-checked", "true");
    expect(
      within(dialog()).getByRole("link", { name: /Connect a provider/ }),
    ).toBeVisible();

    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const call: CreateCall = createCall();
    const rule: JSONObject = call.model
      .notificationRule as unknown as JSONObject;

    expect(rule["shouldStartVideoCall"]).toBe(true);
    expect(rule["videoCallSource"]).toBe("SlackHuddle");
    // The rest of the rule is what the other steps chose.
    expect(rule["shouldCreateNewChannel"]).toBe(true);
    expect(rule["newChannelTemplateName"]).toBe("oneuptime-incident-");
    expect(call.miscDataProps).toEqual({});
  });

  test("keeps what the Destination step chose when going back to Conditions and on again", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Create a channel for each incident/));
    await waitFor(() => {
      expect(
        switchNamed(/^Create a channel for each incident/),
      ).toHaveAttribute("aria-checked", "true");
    });
    await settle();
    await user.click(box(OWNERS_BOX));
    fireEvent.change(await prefixField(), { target: { value: "prod-" } });
    await settle();

    await user.click(within(progress()).getByText("Conditions"));
    await waitForStep("Conditions");
    await next(user);
    await waitForStep("Destination");

    expect(
      await within(dialog()).findByRole("switch", {
        name: /^Create a channel for each incident/,
      }),
    ).toHaveAttribute("aria-checked", "true");
    // And its own options with it.
    expect(box(OWNERS_BOX)).not.toBeChecked();
    expect(box(ON_CALL_BOX)).toBeChecked();
    expect(await prefixField()).toHaveValue("prod-");
    expect(summary()[0]).toBe(
      "Creates a channel like #prod-inc-42 for each incident.",
    );
  });
});

/*
 * The rules list around the form: what a rule of each kind is called, and
 * what the list says when there is none.
 */
/*
 * #7581: A RULE CHOOSES WHICH UPDATES IT POSTS.
 *
 * The customer's #executive-alerts should hear that an incident was
 * declared and resolved, not every note, owner and page. The Updates step,
 * after Destination, asks which updates the rule posts there: Every update
 * (where a new rule starts, as every rule before it posted), Key updates
 * only (one click), or Choose updates, a box per update.
 */
describe("Choose which updates a rule posts (#7581)", () => {
  const INCIDENT_KEY_UPDATES: Array<string> = [
    "ResolvedAndReopened",
    "SeverityChanges",
    "PublicNotes",
    "Postmortem",
  ];

  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  // To the Updates step, posting to #leadership.
  async function toUpdatesPostingTo(user: UserEvent): Promise<void> {
    await toDestination(user);
    await user.click(switchNamed(/^Post to existing channels/));
    fireEvent.change(
      await within(dialog()).findByPlaceholderText("#incidents, #ops"),
      { target: { value: "#leadership" } },
    );
    await settle();
    await toUpdates(user);
  }

  function answer(name: string): HTMLElement {
    return within(dialog()).getByRole("radio", { name: name });
  }

  function updateBoxes(): Array<HTMLElement> {
    return within(
      within(dialog()).getByRole("group", { name: "Choose updates" }),
    ).getAllByRole("checkbox");
  }

  function boxNames(): Array<string> {
    return updateBoxes().map((box: HTMLElement): string => {
      return (
        dialog().querySelector(`label[for="${box.id}"]`)?.textContent || ""
      );
    });
  }

  async function createdRule(): Promise<JSONObject> {
    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    return createCall().model.notificationRule as unknown as JSONObject;
  }

  test("asks after Destination which updates to post, on Every update to begin with", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);

    const heading: HTMLElement = within(dialog()).getByRole("heading", {
      name: "Which updates to post",
    });

    expect(heading.tagName).toBe("H3");
    expect(
      within(dialog()).getByText(
        "The rule always posts when an incident is declared. Pick the updates it posts after that.",
      ),
    ).toBeVisible();
    expect(
      within(
        within(dialog()).getByRole("radiogroup", {
          name: "Which updates to post",
        }),
      )
        .getAllByRole("radio")
        .map((radio: HTMLElement): string => {
          return (
            dialog().querySelector(`label[for="${radio.id}"]`)?.textContent ||
            ""
          );
        }),
    ).toEqual(["Every update", "Key updates only", "Choose updates"]);
    expect(answer("Every update")).toBeChecked();
    expect(answer("Every update")).toHaveAccessibleDescription(
      "State changes, notes, owners, paging, edits and everything else.",
    );
    expect(answer("Key updates only")).toHaveAccessibleDescription(
      "Resolved and reopened, severity changes, public notes and the postmortem.",
    );
    // No boxes until Choose updates is picked.
    expect(
      within(dialog()).queryByRole("group", { name: "Choose updates" }),
    ).not.toBeInTheDocument();
    // Not the last step: an incident rule can still start a video call.
    expect(
      within(dialog()).queryByRole("button", { name: SUBMIT_LABEL }),
    ).not.toBeInTheDocument();
  });

  test("a rule left on Every update is saved without a list, as every rule before it", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    const rule: JSONObject = await createdRule();

    expect(Object.keys(rule)).not.toContain("updatesToPost");
    expect(rule["existingChannelNames"]).toBe("#leadership");
    // The step's own key is form-only: never sent.
    expect(createCall().miscDataProps).toEqual({});
  });

  test("REGRESSION: Key updates only is one click, and the rule is saved with the incident's key updates", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Key updates only"));
    await settle();

    expect(answer("Key updates only")).toBeChecked();
    expect(answer("Every update")).not.toBeChecked();

    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    const rule: JSONObject = await createdRule();

    expect(rule["updatesToPost"]).toEqual(INCIDENT_KEY_UPDATES);
    // The other steps' choices are kept alongside it.
    expect(rule["shouldPostToExistingChannel"]).toBe(true);
    expect(rule["existingChannelNames"]).toBe("#leadership");
    expect(rule["filterCondition"]).toBe(FilterCondition.All);
  });

  test("Choose updates shows a box per update, ticked as the rule posts so far, and saves what is left ticked", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Choose updates"));
    await settle();

    expect(boxNames()).toEqual([
      "Resolved and reopened",
      "Other state changes",
      "Severity changes",
      "Public notes",
      "Private notes",
      "Owners and roles",
      "Paging",
      "Postmortem",
      "AI analysis and fixes",
      "Other edits",
      // Boxes of their own, out of Other edits and Everything else (#7937, #7938).
      "Custom field changes",
      "Reminders",
      "Everything else",
    ]);
    // From Every update: every box ticked, so nothing changed yet.
    for (const updateBox of updateBoxes()) {
      expect(updateBox).toBeChecked();
    }

    await user.click(box(/^Private notes/));
    await user.click(box(/^Paging/));
    await user.click(box(/^Owners and roles/));
    await settle();

    expect(box(/^Private notes/)).not.toBeChecked();
    // Still Choose updates, though the boxes changed.
    expect(answer("Choose updates")).toBeChecked();

    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    expect((await createdRule())["updatesToPost"]).toEqual([
      "ResolvedAndReopened",
      "StateChanges",
      "SeverityChanges",
      "PublicNotes",
      "Postmortem",
      "AI",
      "Edits",
      "CustomFields",
      "Reminders",
      "Other",
    ]);
  });

  test("from Key updates only, Choose updates starts with the key updates ticked", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Key updates only"));
    await settle();
    await user.click(answer("Choose updates"));
    await settle();

    expect(
      updateBoxes()
        .filter((updateBox: HTMLElement): boolean => {
          return (updateBox as HTMLInputElement).checked;
        })
        .map((updateBox: HTMLElement): string => {
          return (
            dialog().querySelector(`label[for="${updateBox.id}"]`)
              ?.textContent || ""
          );
        }),
    ).toEqual([
      "Resolved and reopened",
      "Severity changes",
      "Public notes",
      "Postmortem",
    ]);

    // Ticking one more makes it the rule's own choice.
    await user.click(box(/^Paging/));
    await settle();
    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    expect((await createdRule())["updatesToPost"]).toEqual([
      "ResolvedAndReopened",
      "SeverityChanges",
      "PublicNotes",
      "Paging",
      "Postmortem",
    ]);
  });

  test("with every box cleared, it says what the rule still posts, and saves an empty list", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Key updates only"));
    await settle();
    await user.click(answer("Choose updates"));
    await settle();

    expect(
      within(dialog()).queryByTestId(
        "notification-rule-updates-nothing-chosen",
      ),
    ).not.toBeInTheDocument();

    for (const name of [
      /^Resolved and reopened/,
      /^Severity changes/,
      /^Public notes/,
      /^Postmortem/,
    ]) {
      await user.click(box(name));
    }
    await settle();

    expect(
      within(dialog()).getByTestId("notification-rule-updates-nothing-chosen"),
    ).toHaveTextContent(
      "With none ticked, the rule posts only when an incident is declared or a video call starts.",
    );

    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    expect((await createdRule())["updatesToPost"]).toEqual([]);
  });

  test("back to Every update after a choice saves no list again", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Key updates only"));
    await settle();
    await user.click(answer("Every update"));
    await settle();
    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    expect(Object.keys(await createdRule())).not.toContain("updatesToPost");
  });

  test.each([
    [
      NotificationRuleEventType.Alert,
      ["Basic", "Conditions", "Destination", "Updates", "Video Call"],
    ],
    [
      NotificationRuleEventType.IncidentEpisode,
      ["Basic", "Conditions", "Destination", "Updates"],
    ],
    [
      NotificationRuleEventType.AlertEpisode,
      ["Basic", "Conditions", "Destination", "Updates"],
    ],
    [
      NotificationRuleEventType.ScheduledMaintenance,
      ["Basic", "Conditions", "Destination", "Updates"],
    ],
    [NotificationRuleEventType.Monitor, ["Basic", "Conditions", "Destination"]],
    // An on-call policy rule chooses its updates too (#7549).
    [
      NotificationRuleEventType.OnCallDutyPolicy,
      ["Basic", "Conditions", "Destination", "Updates"],
    ],
  ])(
    "a %s rule walks %j",
    async (eventType: NotificationRuleEventType, steps: Array<string>) => {
      await renderForm(eventType);

      expect(stepTitles()).toEqual(steps);
    },
  );

  test.each([
    [
      NotificationRuleEventType.Alert,
      "The rule always posts when an alert is created. Pick the updates it posts after that.",
      ["ResolvedAndReopened", "SeverityChanges"],
    ],
    [
      NotificationRuleEventType.IncidentEpisode,
      "The rule always posts when an incident episode is created. Pick the updates it posts after that.",
      ["ResolvedAndReopened", "PublicNotes"],
    ],
    [
      NotificationRuleEventType.AlertEpisode,
      "The rule always posts when an alert episode is created. Pick the updates it posts after that.",
      ["ResolvedAndReopened"],
    ],
    [
      NotificationRuleEventType.ScheduledMaintenance,
      "The rule always posts when a maintenance event is created. Pick the updates it posts after that.",
      ["StateChanges", "PublicNotes"],
    ],
  ])(
    "a %s rule's step speaks of its records, and Key updates only saves its own key updates",
    async (
      eventType: NotificationRuleEventType,
      description: string,
      keyUpdates: Array<string>,
    ) => {
      const user: UserEvent = await renderForm(eventType);

      await toUpdatesPostingTo(user);

      expect(within(dialog()).getByText(description)).toBeVisible();

      await user.click(answer("Key updates only"));
      await settle();

      if (eventType === NotificationRuleEventType.Alert) {
        await next(user);
        await waitForStep("Video Call");
        await settle();
      }

      // An episode or maintenance rule is created from its Updates step.
      await submit(user);

      expect((await createdRule())["updatesToPost"]).toEqual(keyUpdates);
    },
  );

  /*
   * An on-call policy rule's updates are who is on call (#7549). A new one
   * starts on its key updates - who is on call now, and when nobody is -
   * where every other new rule starts on every update: the customer's
   * channel heard every handoff, override and change to the policy.
   */
  test("REGRESSION: a new on-call policy rule opens on Key updates only, and is saved with who is on call now and nobody on call", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.OnCallDutyPolicy,
    );

    await toUpdatesPostingTo(user);

    expect(
      within(dialog()).getByText(
        "The rule always posts when an on-call policy is created. Pick the updates it posts after that.",
      ),
    ).toBeVisible();
    expect(answer("Key updates only")).toBeChecked();
    expect(answer("Every update")).not.toBeChecked();
    expect(answer("Key updates only")).toHaveAccessibleDescription(
      "Who is on call now, and when nobody is.",
    );
    expect(answer("Every update")).toHaveAccessibleDescription(
      "Who is on call now and next, nobody on call, overrides, and changes to the policy and its owners.",
    );

    // The last step: an on-call policy rule starts no video call.
    await submit(user);

    const rule: JSONObject = await createdRule();

    expect(rule["updatesToPost"]).toEqual(["OnCallNow", "NobodyOnCall"]);
    expect(rule["existingChannelNames"]).toBe("#leadership");
  });

  test("an on-call policy rule's boxes are who is on call now and next, nobody on call, user overrides, changes to the policy and owners", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.OnCallDutyPolicy,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Choose updates"));
    await settle();

    expect(boxNames()).toEqual([
      "Who is on call now",
      "Who is on call next",
      "Nobody on call",
      "User overrides",
      "Changes to the policy",
      "Owners",
    ]);
    // Ticked as the new rule posts: its key updates.
    expect(
      updateBoxes().map((box: HTMLElement): boolean => {
        return (box as HTMLInputElement).checked;
      }),
    ).toEqual([true, false, true, false, false, false]);

    await user.click(
      within(dialog()).getByRole("checkbox", { name: "Who is on call next" }),
    );
    await settle();
    await submit(user);

    expect((await createdRule())["updatesToPost"]).toEqual([
      "OnCallNow",
      "OnCallNext",
      "NobodyOnCall",
    ]);
  });

  /*
   * Left out, the server starts a new on-call rule on the key updates, as
   * the form does (#7971): Every update is saved as null, which asks for
   * every update and which the server keeps.
   */
  test("an on-call policy rule put on Every update is saved with null, so the server keeps every update", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.OnCallDutyPolicy,
    );

    await toUpdatesPostingTo(user);
    await user.click(answer("Every update"));
    await settle();
    await submit(user);

    const created: JSONObject = await createdRule();

    expect(Object.keys(created)).toContain("updatesToPost");
    expect(created["updatesToPost"]).toBeNull();
  });

  test("every other new rule still opens on Every update", async () => {
    for (const eventType of [
      NotificationRuleEventType.Alert,
      NotificationRuleEventType.ScheduledMaintenance,
    ]) {
      const user: UserEvent = await renderForm(eventType);

      await toUpdatesPostingTo(user);

      expect(answer("Every update")).toBeChecked();

      cleanup();
    }
  });
});

describe("the rules list", () => {
  afterEach(() => {
    cleanup();
  });

  test.each([
    [
      NotificationRuleEventType.Incident,
      "Incident Notification Rule",
      "Incident Notification Rules",
    ],
    [
      NotificationRuleEventType.OnCallDutyPolicy,
      "On-Call Policy Notification Rule",
      "On-Call Policy Notification Rules",
    ],
  ])(
    "calls an %s rule by its whole, translatable name",
    async (
      eventType: NotificationRuleEventType,
      singular: string,
      plural: string,
    ) => {
      await renderForm(eventType);

      expect(tableProps.last?.singularName).toBe(singular);
      expect(tableProps.last?.pluralName).toBe(plural);
    },
  );

  /*
   * No rules yet is the list's own empty state - "No incident notification
   * rules yet.", what a rule does, the Create button - not "No notification
   * rules found.", which read as a search that missed.
   */
  test("leaves no rules yet to the list's own empty state", async () => {
    await renderForm(NotificationRuleEventType.Incident);

    expect(tableProps.last?.noItemsMessage).toBeUndefined();
    expect(tableProps.last?.cardProps?.description).toBe(
      "Each rule picks the incidents it is for, then posts their updates to channels you have, or creates a channel for each incident with the people working on it.",
    );
  });

  test("draws each rule as a card of named rows", async () => {
    await renderForm(NotificationRuleEventType.Incident);

    expect(
      (tableProps.last?.columns || []).map(
        (column: { title: string }): string => {
          return column.title;
        },
      ),
    ).toEqual([
      "Rule Name",
      "Rule Description",
      // On the card of a rule whose channel refuses its posts (#12939).
      "Status",
      "Which incidents",
      "Then",
      // On the card of a rule that leaves some updates out.
      "Updates",
      "Video Call",
      // On the card of a rule teams own (RuleOwningTeams' showInListIf).
      "Owning Teams",
    ]);
  });
});

describe("Create a Slack notification rule for monitors", () => {
  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  // A monitor has no call of its own: no Video Call step.
  test("walks the same three steps, without a Video Call step", async () => {
    await renderForm(NotificationRuleEventType.Monitor);

    expect(stepTitles()).toEqual(["Basic", "Conditions", "Destination"]);
  });

  // Nobody is paged for a monitor, and it has no roles: its owners join.
  test("a monitor's channel gets the monitor's owners", async () => {
    const user: UserEvent = await renderForm(NotificationRuleEventType.Monitor);

    await toConditions(user);

    expect(within(dialog()).getByText("Which monitors")).toBeVisible();
    expect(
      within(dialog()).getByRole("radio", { name: "All monitors" }),
    ).toBeChecked();
    // When conditions are checked is said over them, once there are some.
    expect(
      within(dialog()).queryByText(
        "Conditions are checked when a monitor is created and again each time it changes.",
      ),
    ).not.toBeInTheDocument();
    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only monitors that match conditions",
      }),
    );
    expect(
      within(dialog()).getByText(
        "Conditions are checked when a monitor is created and again each time it changes.",
      ),
    ).toBeVisible();
    await user.click(
      within(dialog()).getByRole("radio", { name: "All monitors" }),
    );

    await next(user);
    await waitForStep("Destination");
    await settle();
    await user.click(
      await within(dialog()).findByRole("switch", {
        name: /^Create a channel for each monitor/,
      }),
    );
    await settle();

    expect(box(OWNERS_BOX)).toBeChecked();
    expect(
      within(dialog()).queryByRole("checkbox", { name: ON_CALL_BOX }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("checkbox", { name: ROLES_BOX }),
    ).not.toBeInTheDocument();
    expect(summary()).toEqual([
      "Creates a channel like #website for each monitor.",
      "Invites owners as they are added.",
    ]);

    // The last step: its button creates the rule.
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["shouldInviteOwnersToNewChannel"]).toBe(true);
    expect(rule["shouldAutomaticallyInviteOnCallUsersToNewChannel"]).toBe(
      undefined,
    );
    expect(rule["shouldInviteIncidentRolesToNewChannel"]).toBe(undefined);
  });
});

/*
 * HOW MUCH OF A DESCRIPTION THE RULE'S MESSAGES SHOW (#14506).
 *
 * An incident's description can fill a channel that people glance at. Most
 * rules show all of it, so the choice is folded at the end of the step that
 * says what the rule posts, and it is saved beside that step's other answers.
 */
describe("Choose how much of a description a rule's messages show (#14506)", () => {
  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  // The choice is in the last fold of its step.
  async function pickFirstLines(user: UserEvent): Promise<void> {
    const folds: Array<HTMLElement> = within(dialog()).getAllByRole("button", {
      name: "More fields",
    });

    await user.click(folds[folds.length - 1]!);
    await user.click(
      within(dialog()).getByRole("radio", { name: "First lines" }),
    );
    await settle();
  }

  async function savedRule(): Promise<JSONObject> {
    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    return createCall().model.notificationRule as unknown as JSONObject;
  }

  test("an incident rule is asked on the Updates step, and keeps the updates picked there", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toDestination(user);
    await user.click(switchNamed(/^Post to existing channels/));
    fireEvent.change(
      await within(dialog()).findByPlaceholderText("#incidents, #ops"),
      { target: { value: "#leadership" } },
    );
    await settle();
    await toUpdates(user);
    await user.click(
      within(dialog()).getByRole("radio", { name: "Key updates only" }),
    );
    await settle();
    await pickFirstLines(user);

    expect(
      within(dialog()).getByRole("radio", { name: "Key updates only" }),
    ).toBeChecked();

    await next(user);
    await waitForStep("Video Call");
    await settle();
    await submit(user);

    const rule: JSONObject = await savedRule();

    expect(rule["descriptionToPost"]).toBe("FirstLines");
    expect(rule["updatesToPost"]).toEqual([
      "ResolvedAndReopened",
      "SeverityChanges",
      "PublicNotes",
      "Postmortem",
    ]);
    expect(rule["existingChannelNames"]).toBe("#leadership");
  });

  test("a monitor rule has no Updates step: it is asked on Destination, which says what the choice does", async () => {
    const user: UserEvent = await renderForm(NotificationRuleEventType.Monitor);

    await toDestination(user);
    await user.click(switchNamed(/^Create a channel for each monitor/));
    await settle();
    await pickFirstLines(user);

    expect(summary()).toEqual([
      "Creates a channel like #website for each monitor.",
      "Invites owners as they are added.",
      "Shows only the first lines of descriptions, with a link to the rest.",
    ]);

    await submit(user);

    const rule: JSONObject = await savedRule();

    expect(rule["descriptionToPost"]).toBe("FirstLines");
    expect(rule["shouldCreateNewChannel"]).toBe(true);
  });
});

/*
 * THE NAME OF THE CHANNEL A RULE CREATES.
 *
 * The customer's question: a prefix of foo- names incident INC-123's channel
 * foo-inc-123 - can it be inc-123? The prefix is optional now: without one,
 * the channel is named after its record. The field says what it is for, and
 * the preview under it shows the name an example record's channel gets as
 * the prefix is typed - with the project's own number prefixes, which the
 * table reads from GET /workspace-notification-rule/number-prefixes.
 */
describe("Name the channel a rule creates", () => {
  const PREFIXES: JSONObject = {
    Incident: "INC-",
    Alert: "ALT-",
    "Incident Episode": "IE-",
    "Alert Episode": "AE-",
    "Scheduled Maintenance": "SM-",
  };

  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
    numberPrefixesAnswer = PREFIXES;
  });

  afterEach(() => {
    cleanup();
    numberPrefixesAnswer = PREFIXES;
  });

  async function toNewChannel(user: UserEvent): Promise<void> {
    fireEvent.change(screen.getByPlaceholderText(NAME_PLACEHOLDER), {
      target: { value: "Open a channel" },
    });
    await next(user);
    await waitForStep("Conditions");
    await within(dialog()).findByTestId("notification-rule-applies-to-all");
    await settle();
    await next(user);
    await waitForStep("Destination");
    await settle();
    await user.click(
      await within(dialog()).findByRole("switch", {
        name: /^Create a channel for each /,
      }),
    );
    await prefixField();
    await settle();
  }

  async function typePrefix(prefix: string): Promise<void> {
    fireEvent.change(await prefixField(), { target: { value: prefix } });
    await settle();
  }

  function preview(): string {
    return (
      within(dialog()).getByTestId("channel-name-preview").textContent || ""
    );
  }

  function previewNotes(): string {
    return (
      within(dialog()).getByTestId("channel-name-preview-notes").textContent ||
      ""
    );
  }

  // What happens to a taken name: a line of its own under the notes.
  function previewTakenNote(): string {
    return (
      within(dialog()).getByTestId("channel-name-preview-taken").textContent ||
      ""
    );
  }

  test("the prefix is optional, and the preview shows the channel named after the incident", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);

    expect(await prefixField()).toHaveValue("");
    expect(await prefixField()).toHaveAccessibleName(
      "Channel Name Prefix (Optional)",
    );
    expect(
      within(dialog()).getByText(
        "Each new channel is named after its incident. Anything you write here goes in front of that name.",
      ),
    ).toBeVisible();

    expect(preview()).toBe("#inc-42");
    expect(previewNotes()).toBe("For incident INC-42.");
    expect(previewTakenNote()).toBe(
      "If Slack already has a channel with this name, OneUptime adds -2 to the end.",
    );
  });

  test("the field shows the usual shape of a prefix, and a screen reader hears the channel name with it", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);

    // An example, not a value: the field is empty and the name has no prefix.
    expect(await prefixField()).toHaveAttribute("placeholder", "e.g. prod-");
    expect(await prefixField()).toHaveValue("");

    /*
     * The field's help describes it first, then the preview, which follows
     * what is typed.
     */
    expect(await prefixField()).toHaveAccessibleDescription(
      "Each new channel is named after its incident. Anything you write here goes in front of that name. Preview: #inc-42 For incident INC-42. If Slack already has a channel with this name, OneUptime adds -2 to the end.",
    );

    await typePrefix("prod-");

    expect(await prefixField()).toHaveAccessibleDescription(
      /that name\. Preview: #prod-inc-42 /,
    );
  });

  test("a scheduled maintenance rule says its prefix replaces the event's number prefix, as the preview shows", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.ScheduledMaintenance,
    );

    await toNewChannel(user);

    expect(
      within(dialog()).getByText(
        "Each new channel is named after its maintenance event. Anything you write here replaces the event's number prefix.",
      ),
    ).toBeVisible();
    expect(preview()).toBe("#sm-42");

    await typePrefix("maint-");

    // maint- takes the place of SM-: maint-42, as such rules always named it.
    expect(preview()).toBe("#maint-42");
    expect(previewNotes()).toBe("For maintenance event SM-42.");
  });

  test("creates the rule without a prefix: no channel name is required any more", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);
    await toVideoCall(user);

    expect(within(dialog()).queryByText(/channel name is required/)).toBe(null);

    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["shouldCreateNewChannel"]).toBe(true);
    expect(rule["newChannelTemplateName"] || "").toBe("");
  });

  test("the customer's foo- shows foo-inc-42, and is saved as typed", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);
    await typePrefix("foo-");

    expect(preview()).toBe("#foo-inc-42");

    await toVideoCall(user);
    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    expect(
      (createCall().model.notificationRule as unknown as JSONObject)[
        "newChannelTemplateName"
      ],
    ).toBe("foo-");
  });

  test("the preview follows the prefix as it is typed, and cleared again", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);

    await typePrefix("prod-");
    expect(preview()).toBe("#prod-inc-42");

    await typePrefix("");
    expect(preview()).toBe("#inc-42");

    await typePrefix("   ");
    expect(preview()).toBe("#inc-42");
  });

  test("says what Slack does to capitals, spaces and symbols", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);
    await typePrefix("Prod Team #1-");

    expect(preview()).toBe("#prodteam1-inc-42");
    expect(previewNotes()).toContain(
      "Slack channel names use only lowercase letters, numbers, - and _.",
    );

    await typePrefix("prod-");
    expect(previewNotes()).not.toContain("lowercase letters");
  });

  test("says when a long prefix is shortened to Slack's 80 characters", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);
    await typePrefix("a".repeat(100));

    expect(preview()).toBe(`#${"a".repeat(74)}inc-42`);
    expect(previewNotes()).toContain(
      "Shortened to Slack's limit of 80 characters.",
    );
  });

  test("a project that writes its incidents #42: the channel is incident-42", async () => {
    numberPrefixesAnswer = {
      Incident: null,
      Alert: null,
      "Incident Episode": null,
      "Alert Episode": null,
      "Scheduled Maintenance": null,
    };

    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);

    expect(preview()).toBe("#incident-42");
    expect(previewNotes()).toContain("For incident #42.");
  });

  test("reads the project's number prefixes once, from the rule route", async () => {
    await renderForm(NotificationRuleEventType.Incident);

    expect(
      apiGets.filter((route: string): boolean => {
        return route.endsWith("/workspace-notification-rule/number-prefixes");
      }),
    ).toHaveLength(1);
  });

  test("without the project's number prefixes, the field works and nothing is guessed", async () => {
    numberPrefixesAnswer = "refuse";

    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
    );

    await toNewChannel(user);
    await typePrefix("ops-");

    expect(within(dialog()).queryByTestId("channel-name-preview")).toBe(null);
    expect(await prefixField()).toHaveValue("ops-");
  });

  test.each([
    [NotificationRuleEventType.Alert, "#alt-42", "For alert ALT-42."],
    [
      NotificationRuleEventType.IncidentEpisode,
      "#ie-42",
      "For incident episode IE-42.",
    ],
    [
      NotificationRuleEventType.AlertEpisode,
      "#ae-42",
      "For alert episode AE-42.",
    ],
    [
      NotificationRuleEventType.ScheduledMaintenance,
      "#sm-42",
      "For maintenance event SM-42.",
    ],
    [NotificationRuleEventType.Monitor, "#website", "For the monitor Website."],
  ])(
    "a %s rule previews %s",
    async (
      eventType: NotificationRuleEventType,
      name: string,
      note: string,
    ) => {
      const user: UserEvent = await renderForm(eventType);

      await toNewChannel(user);

      expect(preview()).toBe(name);
      expect(previewNotes()).toContain(note);
    },
  );

  test("Microsoft Teams: no # before the name, and its own words", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.Incident,
      WorkspaceType.MicrosoftTeams,
    );

    await toNewChannel(user);

    expect(preview()).toBe("inc-42");
    expect(previewNotes()).toBe("For incident INC-42.");
    expect(previewTakenNote()).toBe(
      "If the team already has a channel with this name, OneUptime adds -2 to the end.",
    );

    await typePrefix("Prod Team #1-");

    // Teams keeps capitals and spaces, and leaves the # out.
    expect(preview()).toBe("Prod Team 1-inc-42");
    expect(previewNotes()).toContain(
      "OneUptime uses only letters, numbers, spaces, - and _ in Microsoft Teams channel names.",
    );

    await typePrefix("x".repeat(60));
    expect(preview()).toBe(`${"x".repeat(44)}inc-42`);
    expect(previewNotes()).toContain(
      "Shortened to the Microsoft Teams limit of 50 characters.",
    );
  });
});

/*
 * A SECURITY CASE RULE (Security Events > Workspace > Slack or Microsoft
 * Teams): the case's own conditions, then the channels - and, in Microsoft
 * Teams, the chats - it posts in. A case gets no channel of its own
 * (SecurityCaseNotificationRule), so the Destination step offers no channel
 * to create, nobody to invite and no name to preview, and a new rule starts
 * posting to the channels it is to name.
 */
/*
 * #6775: a Mattermost project's rules page asks which teams its bot is in,
 * and which it was taken out of (GET /mattermost/connected-teams), and
 * hands them to each rule's card: a rule naming a team the bot left says so.
 */
describe("a Mattermost project's rules", () => {
  const ENGINEERING_ID: string = "e".repeat(26);
  const SUPPORT_ID: string = "s".repeat(26);

  afterEach(() => {
    mattermostTeamsAnswer = undefined;
    cleanup();
  });

  test("a rule naming a team the bot was taken out of says so on its card, by the team's name", async () => {
    mattermostTeamsAnswer = {
      teams: [
        {
          id: ENGINEERING_ID,
          name: "engineering",
          displayName: "Engineering",
          isDefault: true,
        },
      ],
      defaultTeamId: ENGINEERING_ID,
      isBotInDefaultTeam: true,
      botUsername: "oneuptime",
      removedTeams: [
        { id: SUPPORT_ID, name: "support", displayName: "Support" },
      ],
      areTeamsListed: true,
    };

    await renderForm(
      NotificationRuleEventType.Incident,
      WorkspaceType.Mattermost,
    );

    expect(
      apiGets.filter((route: string): boolean => {
        return route.endsWith("/mattermost/connected-teams");
      }),
    ).toHaveLength(1);

    const then: { getElement?: unknown } | undefined = (
      tableProps.last?.columns || []
    ).find((column: { title: string }): boolean => {
      return column.title === "Then";
    }) as { getElement?: unknown } | undefined;

    const rule: WorkspaceNotificationRule = new WorkspaceNotificationRule();
    rule.notificationRule = {
      _type: "IncidentNotificationRule",
      filterCondition: FilterCondition.All,
      filters: [],
      shouldCreateNewChannel: true,
      teamToCreateChannelIn: SUPPORT_ID,
      shouldPostToExistingChannel: false,
      existingChannelNames: "",
      inviteTeamsToNewChannel: [],
      inviteUsersToNewChannel: [],
      shouldInviteOwnersToNewChannel: false,
      archiveChannelAutomatically: false,
      shouldAutomaticallyInviteOnCallUsersToNewChannel: false,
    } as never;

    const card: { container: HTMLElement } = render(
      <div>
        {(
          then!.getElement as (item: WorkspaceNotificationRule) => ReactElement
        )(rule)}
      </div>,
    );

    expect(
      within(card.container).getByTestId(
        "notification-rule-mattermost-team-not-joined",
      ).textContent,
    ).toBe(
      "OneUptime's bot is no longer a member of the Support team. Add the bot back to the team in Mattermost, or pick another team on the rule.",
    );
  });
});

describe("Create a notification rule for security cases", () => {
  const SECURITY_CASE_FIELDS: Array<string> = [
    "Security Case Priority",
    "Security Case Title",
    "Security Case Description",
    "Security Case Status",
    "Security Case Source",
    "Security Case Labels",
  ];

  beforeEach(() => {
    createOrUpdateMock.mockReset().mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  /*
   * Nothing the rule creates or starts: no Video Call step. Which notices it
   * posts is a step of its own (#7936).
   */
  test("walks Basic, Conditions, Destination, then Updates, the last step", async () => {
    await renderForm(NotificationRuleEventType.SecurityCase);

    expect(stepTitles()).toEqual([
      "Basic",
      "Conditions",
      "Destination",
      "Updates",
    ]);
  });

  test("asks which security cases, with the six fields of a case to match", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.SecurityCase,
    );

    await toConditions(user);

    expect(within(dialog()).getByText("Which security cases")).toBeVisible();
    expect(
      within(dialog()).getByRole("radio", { name: "All security cases" }),
    ).toBeChecked();

    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only security cases that match conditions",
      }),
    );

    expect(
      within(dialog()).getByText(
        "Conditions are checked each time there is something to post about a security case: when it opens or rises to a higher priority, is assigned, has a playbook step waiting for approval, or is about to miss a response target.",
      ),
    ).toBeVisible();

    // The field of the condition it opened with: the case's fields only.
    await settle();
    await user.click((await within(dialog()).findAllByRole("combobox"))[0]!);

    expect(
      Array.from(document.querySelectorAll("[id*='-option-']")).map(
        (option: Element): string => {
          return (option.textContent || "").trim();
        },
      ),
    ).toEqual(SECURITY_CASE_FIELDS);
  });

  // The table loads the project's labels for every kind of rule, a case's too.
  test("Security Case Labels offers the project's own labels", async () => {
    const ransomware: Label = new Label();
    ransomware._id = "a7a7a7a7-a7a7-4a7a-8a7a-a7a7a7a7a7a7";
    ransomware.name = "Ransomware";

    jest.spyOn(ModelAPI, "getList").mockImplementation((async (data: {
      modelType: unknown;
    }): Promise<{
      data: Array<unknown>;
      count: number;
      skip: number;
      limit: number;
    }> => {
      return data.modelType === Label
        ? { data: [ransomware], count: 1, skip: 0, limit: 1 }
        : { data: [], count: 0, skip: 0, limit: 0 };
    }) as never);

    const user: UserEvent = await renderForm(
      NotificationRuleEventType.SecurityCase,
    );

    await toConditions(user);
    await user.click(
      within(dialog()).getByRole("radio", {
        name: "Only security cases that match conditions",
      }),
    );
    await settle();

    const pick: (index: number, option: string) => Promise<void> = async (
      index: number,
      option: string,
    ): Promise<void> => {
      await user.click(
        (await within(dialog()).findAllByRole("combobox"))[index]!,
      );
      await user.click(await screen.findByText(option));
      await settle();
    };

    await pick(0, "Security Case Labels");
    // A field starts on its first way of comparing, said as a sentence says it.
    expect(
      within(dialog()).getByTestId("notification-rule-condition-0"),
    ).toHaveTextContent("has any of");
    await user.click((await within(dialog()).findAllByRole("combobox"))[2]!);

    expect(await screen.findByText("Ransomware")).toBeVisible();
  });

  test("Slack: posts to the channels it names, and offers no channel of its own", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.SecurityCase,
    );

    await toDestination(user);

    expect(
      within(dialog()).getByText("The channels the rule posts in."),
    ).toBeVisible();
    // On from the start: the one destination every such rule needs.
    expect(switchNamed(/^Post to existing channels/)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      within(dialog()).getByPlaceholderText("#incidents, #ops"),
    ).toBeVisible();
    expect(
      within(dialog()).queryByRole("switch", {
        name: /^Create a channel for each/,
      }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("switch", { name: /^Archive the channel/ }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByText("Who joins the channel"),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("checkbox", { name: OWNERS_BOX }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("button", { name: "More fields" }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByTestId("channel-name-preview"),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("switch", { name: /^Post to chats/ }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).getByTestId("notification-rule-summary"),
    ).toHaveTextContent("Name the channels this rule posts in.");

    // The channels are asked for, not assumed.
    await next(user);

    expect(
      await within(dialog()).findByText(
        "Existing Slack channel name is required",
      ),
    ).toBeVisible();
    expect(createOrUpdateMock).not.toHaveBeenCalled();

    fireEvent.change(
      within(dialog()).getByPlaceholderText("#incidents, #ops"),
      { target: { value: "#security, #soc" } },
    );
    await settle();

    expect(summary()).toEqual(["Posts updates in #security and #soc."]);

    // Then which notices it posts (#7936): every one, as rules always did.
    await toUpdates(user);

    expect(
      within(dialog()).getByRole("radio", { name: "Every update" }),
    ).toBeChecked();

    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const call: CreateCall = createCall();
    const rule: JSONObject = call.model
      .notificationRule as unknown as JSONObject;

    expect(call.model.eventType).toBe(NotificationRuleEventType.SecurityCase);
    expect(call.model.workspaceType).toBe(WorkspaceType.Slack);
    expect(rule["shouldPostToExistingChannel"]).toBe(true);
    expect(rule["existingChannelNames"]).toBe("#security, #soc");
    expect(rule["shouldCreateNewChannel"]).toBeUndefined();
    expect(rule["shouldInviteOwnersToNewChannel"]).toBeUndefined();
    expect(rule["filters"]).toEqual([]);
    expect(rule["filterCondition"]).toBe(FilterCondition.All);
  });

  test("Microsoft Teams: posts to channels or chats, and asks for one of them", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.SecurityCase,
      WorkspaceType.MicrosoftTeams,
    );

    await toDestination(user);

    expect(
      within(dialog()).getByText("The channels and chats the rule posts in."),
    ).toBeVisible();
    expect(switchNamed(/^Post to existing channels/)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(switchNamed(/^Post to chats/)).toBeVisible();
    expect(
      within(dialog()).queryByRole("switch", {
        name: /^Create a channel for each/,
      }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog()).queryByTestId("who-joins-teams-note"),
    ).not.toBeInTheDocument();

    // Neither channels nor chats: the rule would post nowhere.
    await user.click(switchNamed(/^Post to existing channels/));
    await settle();

    expect(
      within(dialog()).getByTestId("notification-rule-summary"),
    ).toHaveTextContent(
      "Pick where this rule posts: existing channels, chats, or both.",
    );

    await next(user);

    expect(
      await within(dialog()).findByText(
        "Please select a destination: post to an existing Microsoft Teams channel or to an existing Microsoft Teams chat",
      ),
    ).toBeVisible();
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  /*
   * A channel meant for approvals got every assignment too (#7936): the
   * Updates step picks the notices, and Key updates only leaves the
   * assignments out.
   */
  test("its Updates step picks the notices it posts, and saves them", async () => {
    const user: UserEvent = await renderForm(
      NotificationRuleEventType.SecurityCase,
    );

    await toDestination(user);
    fireEvent.change(
      within(dialog()).getByPlaceholderText("#incidents, #ops"),
      { target: { value: "#security-approvals" } },
    );
    await settle();
    await toUpdates(user);

    await user.click(
      within(dialog()).getByRole("radio", { name: "Choose updates" }),
    );
    await settle();

    const boxes: Array<HTMLElement> = within(
      within(dialog()).getByRole("group", { name: "Choose updates" }),
    ).getAllByRole("checkbox");

    expect(
      boxes.map((updateBox: HTMLElement): string => {
        return (
          document.querySelector(`label[for="${updateBox.id}"]`)?.textContent ||
          ""
        );
      }),
    ).toEqual([
      "New and raised cases",
      "Assignments",
      "Approvals needed",
      "Response targets",
      // OneUptime AI handing a case it worked to people (#10352).
      "Handed to people by OneUptime AI",
    ]);

    // Only the approvals.
    for (const name of [
      "New and raised cases",
      "Assignments",
      "Response targets",
      "Handed to people by OneUptime AI",
    ]) {
      await user.click(
        within(dialog()).getByRole("checkbox", {
          name: new RegExp(`^${name}`),
        }),
      );
    }
    await settle();

    await submit(user);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const rule: JSONObject = createCall().model
      .notificationRule as unknown as JSONObject;

    expect(rule["updatesToPost"]).toEqual(["ApprovalRequested"]);
    expect(rule["existingChannelNames"]).toBe("#security-approvals");
  });
});

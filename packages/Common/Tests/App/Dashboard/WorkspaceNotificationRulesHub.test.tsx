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
import type { SpyInstance } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  WORKSPACE_RULE_PRODUCTS,
  WorkspaceRuleProductDefinition,
  filterWorkspaceNotificationRules,
  getContextualProductRuleRoute,
  getProductForEventType,
  getRuleTargetSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/WorkspaceNotificationRulesHubHelper";
import WorkspaceNotificationRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/WorkspaceNotificationRules";
import { WORKSPACE_BROKEN_STATUS_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/WorkspaceBrokenStatus";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/WorkspaceNotificationRulesTable",
  () => {
    const MockTable: React.FunctionComponent<{
      workspaceType: WorkspaceType;
      eventType: NotificationRuleEventType;
    }> = (props: {
      workspaceType: WorkspaceType;
      eventType: NotificationRuleEventType;
    }): React.ReactElement => {
      return (
        <div data-testid="mock-workspace-rules-table">
          {`${props.workspaceType}:${props.eventType}`}
        </div>
      );
    };
    return {
      __esModule: true,
      default: MockTable,
    };
  },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "14000000-0000-4000-8000-000000000001",
);

function makeRule(data: {
  id: string;
  name: string;
  workspaceType: WorkspaceType;
  eventType: NotificationRuleEventType;
  existingChannelNames?: string;
  shouldCreateNewChannel?: boolean;
  existingChatIds?: Array<string>;
}): WorkspaceNotificationRule {
  const rule: WorkspaceNotificationRule = new WorkspaceNotificationRule();
  rule.id = new ObjectID(data.id);
  rule.name = data.name;
  rule.workspaceType = data.workspaceType;
  rule.eventType = data.eventType;
  rule.notificationRule = {
    filters: [],
    filterCondition: "All",
    shouldPostToExistingChannel: Boolean(data.existingChannelNames),
    existingChannelNames: data.existingChannelNames || "",
    shouldCreateNewChannel: Boolean(data.shouldCreateNewChannel),
    shouldPostToExistingChat: Boolean(data.existingChatIds?.length),
    existingChatIds: data.existingChatIds || [],
  } as unknown as NonNullable<WorkspaceNotificationRule["notificationRule"]>;
  return rule;
}

describe("WorkspaceNotificationRulesHub helper", () => {
  test("covers all 7 products across Slack, Microsoft Teams, and Mattermost", () => {
    expect(
      WORKSPACE_RULE_PRODUCTS.map((p: WorkspaceRuleProductDefinition) => {
        return p.productKey;
      }),
    ).toEqual([
      "incidents",
      "alerts",
      "monitors",
      "on-call",
      "maintenance",
      "security-events",
      "slos",
    ]);

    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    for (const product of WORKSPACE_RULE_PRODUCTS) {
      for (const workspaceType of [
        WorkspaceType.Slack,
        WorkspaceType.MicrosoftTeams,
        WorkspaceType.Mattermost,
      ]) {
        const route: Route | null = getContextualProductRuleRoute({
          eventType: product.defaultEventType,
          workspaceType,
        });
        expect(route).not.toBeNull();
        expect(route!.toString()).toContain(PROJECT_ID.toString());
      }
    }

    expect(
      getProductForEventType(NotificationRuleEventType.ServiceLevelObjective)
        ?.productKey,
    ).toBe("slos");
  });

  test("summarizes channel targets and filters by channel name, workspace, and product", () => {
    const slackIncident: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000010",
      name: "Critical Incidents",
      workspaceType: WorkspaceType.Slack,
      eventType: NotificationRuleEventType.Incident,
      existingChannelNames: "ops-alerts, sev1-warroom",
      shouldCreateNewChannel: true,
    });

    const teamsSlo: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000011",
      name: "Checkout SLO Burn",
      workspaceType: WorkspaceType.MicrosoftTeams,
      eventType: NotificationRuleEventType.ServiceLevelObjective,
      existingChatIds: ["chat-1", "chat-2"],
    });

    expect(getRuleTargetSummary(slackIncident)).toEqual({
      existingChannels: ["ops-alerts", "sev1-warroom"],
      createsNewChannel: true,
      postsToChatsCount: 0,
    });

    expect(getRuleTargetSummary(teamsSlo)).toEqual({
      existingChannels: [],
      createsNewChannel: false,
      postsToChatsCount: 2,
    });

    // Search strips leading '#' so searching '#ops-alerts' finds the Slack rule.
    expect(
      filterWorkspaceNotificationRules([slackIncident, teamsSlo], {
        search: "#ops-alerts",
        workspaceType: null,
        productKey: null,
      }).map((r: WorkspaceNotificationRule) => {
        return r.name;
      }),
    ).toEqual(["Critical Incidents"]);

    expect(
      filterWorkspaceNotificationRules([slackIncident, teamsSlo], {
        search: "",
        workspaceType: WorkspaceType.MicrosoftTeams,
        productKey: "slos",
      }).map((r: WorkspaceNotificationRule) => {
        return r.name;
      }),
    ).toEqual(["Checkout SLO Burn"]);
  });
});

describe("WorkspaceNotificationRules unified hub page", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("lists rules across products, filters by channel name, and switches to inline editing", async () => {
    const slackRule: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000020",
      name: "Post Sev-1 to Ops",
      workspaceType: WorkspaceType.Slack,
      eventType: NotificationRuleEventType.Incident,
      existingChannelNames: "ops-alerts",
    });

    const mattermostRule: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000021",
      name: "Monitor Down Alert",
      workspaceType: WorkspaceType.Mattermost,
      eventType: NotificationRuleEventType.Monitor,
      existingChannelNames: "infra-monitors",
    });

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [slackRule, mattermostRule],
      count: 2,
      skip: 0,
      limit: 500,
    } as never);

    render(
      <MemoryRouter>
        <WorkspaceNotificationRulesPage
          pageRoute={{} as never}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("Post Sev-1 to Ops")).toBeInTheDocument();
      expect(screen.getByText("Monitor Down Alert")).toBeInTheDocument();
    });

    const searchInput: HTMLElement = screen.getByPlaceholderText(
      "Search by name or channel (e.g. ops-alerts)",
    );
    fireEvent.change(searchInput, { target: { value: "#ops-alerts" } });

    expect(screen.getByText("Post Sev-1 to Ops")).toBeInTheDocument();
    expect(screen.queryByText("Monitor Down Alert")).not.toBeInTheDocument();

    // Clicking Edit opens the inline WorkspaceNotificationRulesTable for that workspace + event type.
    const editButton: HTMLElement = screen.getByRole("button", {
      name: "Edit",
    });
    fireEvent.click(editButton);

    await waitFor(() => {
      expect(
        screen.getByTestId("mock-workspace-rules-table"),
      ).toHaveTextContent(
        `${WorkspaceType.Slack}:${NotificationRuleEventType.Incident}`,
      );
    });

    // Clicking Back to All Rules returns to the cross-product list.
    fireEvent.click(screen.getByRole("button", { name: "Back to All Rules" }));
    await waitFor(() => {
      expect(screen.getByText("Post Sev-1 to Ops")).toBeInTheDocument();
    });
  });

  /*
   * A rule whose channel refuses its posts (#12939): its row says so -
   * Not working, since when, the channel and what Slack said - and a rule
   * that posts says nothing of the kind. Read with the rules, in the one
   * request.
   */
  test("a rule whose channel refuses its posts says so on its row", async () => {
    const since: Date = new Date("2026-12-04T09:12:00.000Z");
    const archivedRule: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000030",
      name: "Post to the old channel",
      workspaceType: WorkspaceType.Slack,
      eventType: NotificationRuleEventType.Incident,
      existingChannelNames: "incidents-2025",
    });
    archivedRule.brokenSince = since;
    archivedRule.brokenReason = "#incidents-2025: is_archived";

    const workingRule: WorkspaceNotificationRule = makeRule({
      id: "14000000-0000-4000-8000-000000000031",
      name: "Post to ops",
      workspaceType: WorkspaceType.Slack,
      eventType: NotificationRuleEventType.Incident,
      existingChannelNames: "ops",
    });

    const getList: SpyInstance = jest
      .spyOn(ModelAPI, "getList")
      .mockResolvedValue({
        data: [archivedRule, workingRule],
        count: 2,
        skip: 0,
        limit: 500,
      } as never) as unknown as SpyInstance;

    render(
      <MemoryRouter>
        <WorkspaceNotificationRulesPage
          pageRoute={{} as never}
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("Post to the old channel")).toBeInTheDocument();
    });

    expect(
      (getList.mock.calls[0]![0] as { select: Record<string, unknown> }).select,
    ).toMatchObject({ brokenSince: true, brokenReason: true });

    const statuses: Array<HTMLElement> = screen.getAllByTestId(
      WORKSPACE_BROKEN_STATUS_TEST_ID,
    );

    expect(statuses).toHaveLength(1);
    expect(statuses[0]!).toHaveAttribute("data-scope", "rule_channel");
    expect(
      screen.getByTestId(`${WORKSPACE_BROKEN_STATUS_TEST_ID}-since`)
        .textContent,
    ).toBe(
      `Not working since ${OneUptimeDate.getDateAsLocalShortDateTimeString(since)}: Slack said #incidents-2025: is_archived`,
    );
  });
});

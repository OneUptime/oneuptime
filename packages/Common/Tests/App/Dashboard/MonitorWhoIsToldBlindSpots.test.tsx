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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import MonitorWhoIsToldCard from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorWhoIsToldCard";
import WhoIsToldApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/WhoIsToldApi";
import MonitorGroupWhoIsToldCard from "../../../../App/FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupWhoIsToldCard";
import OnCallTestPageApi from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi";
import {
  WhoIsToldBreakKind,
  WhoIsToldChannels,
  WhoIsToldFix,
  WhoIsToldMonitorGroupResult,
  WhoIsToldOwnersSource,
  WhoIsToldResult,
  WhoIsToldWorkflowTrigger,
  WhoIsToldWorkspaceEventKind,
} from "../../../Types/Monitor/WhoIsTold";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallTestPageRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { getJestSpyOn } from "../../Spy";

const MONITOR_ID: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000011",
);
const GROUP_ID: ObjectID = new ObjectID("aaaa0000-0000-4000-8000-000000000022");

const ALL_CHANNELS_ON: WhoIsToldChannels = {
  isBillingEnabled: false,
  isSmsOn: true,
  isCallOn: true,
  isWhatsAppOn: true,
  isTelegramOn: true,
  hasOwnTwilioForSms: false,
  hasOwnTwilioForCalls: false,
  serverCanSendEmail: true,
  serverCanSendSms: true,
  serverCanCall: true,
};

const FULL_CHAIN_RESULT: WhoIsToldResult = {
  monitorId: MONITOR_ID.toString(),
  monitorName: "Checkout API",
  checkedAt: "2026-11-29T12:00:00.000Z",
  criteria: [
    {
      id: "crit-1",
      name: "Down",
      statusName: "Offline",
      statusColor: "#ef4444",
      statusWorkspaceRules: [
        {
          id: "ws-status-1",
          name: "Ops status room",
          workspaceType: WorkspaceType.Slack,
          channelNames: ["#ops-status"],
          createsNewChannel: false,
          eventKind: WhoIsToldWorkspaceEventKind.MonitorStatus,
        },
      ],
      events: [
        {
          kind: OnCallTestPageRecordKind.Incident,
          title: "Checkout API is down",
          severityName: "Critical",
          owners: {
            source: WhoIsToldOwnersSource.Named,
            userNames: ["Alice"],
            teamNames: [],
          },
          ownerRules: [],
          rules: [],
          policies: [
            {
              id: "policy-1",
              name: "Primary On-Call",
              isHidden: false,
              isNamedByCriteria: true,
              ruleIds: [],
              levelCount: 2,
              people: [
                {
                  userId: "user-1",
                  name: "Alice",
                  channels: [OnCallPageChannel.Email],
                  isFallback: false,
                  isReachable: true,
                },
              ],
              notPaged: [],
              laterLevels: [
                {
                  order: 2,
                  escalateAfterInMinutes: 15,
                  people: [],
                  notPaged: [],
                },
              ],
              repeatPolicy: {
                isEnabled: true,
                repeatTimes: 0,
                isBroken: true,
              },
            },
          ],
          statusPages: [],
          workspaceRules: [
            {
              id: "ws-inc-1",
              name: "Incident Teams",
              workspaceType: WorkspaceType.MicrosoftTeams,
              channelNames: ["War Room"],
              createsNewChannel: false,
              eventKind: WhoIsToldWorkspaceEventKind.Incident,
            },
          ],
          groupingRule: {
            id: "grp-1",
            name: "Checkout Grouping",
            kind: OnCallTestPageRecordKind.Incident,
            episodePolicies: [{ id: "policy-2", name: "Episode Escalation" }],
          },
        },
      ],
    },
  ],
  channels: ALL_CHANNELS_ON,
  breaks: [
    {
      kind: WhoIsToldBreakKind.PolicyLaterLevelReachesNobody,
      message:
        "On-call policy Primary On-Call reaches nobody right now in escalation level 2: nobody is on call there.",
      fix: WhoIsToldFix.OnCallPolicy,
      policyId: "policy-1",
      policyName: "Primary On-Call",
      levelOrder: 2,
    },
    {
      kind: WhoIsToldBreakKind.PolicyBrokenRepeatLoop,
      message:
        "On-call policy Primary On-Call has repeat turned on with 0 repeats, so it stops after one pass.",
      fix: WhoIsToldFix.OnCallPolicy,
      policyId: "policy-1",
      policyName: "Primary On-Call",
    },
  ],
  workflows: [
    {
      id: "wf-1",
      name: "Sync PagerDuty",
      trigger: WhoIsToldWorkflowTrigger.IncidentCreated,
    },
  ],
  dependencies: [
    {
      monitorId: "parent-1",
      monitorName: "Core DB",
      currentStatusName: "Offline",
      isCurrentlySuppressing: true,
    },
  ],
  maintenanceWindows: [
    {
      id: "maint-1",
      title: "Planned DB upgrade",
      isOngoing: true,
      suppressesAlerts: true,
    },
  ],
};

const GROUP_RESULT: WhoIsToldMonitorGroupResult = {
  monitorGroupId: GROUP_ID.toString(),
  monitorGroupName: "Checkout Services",
  checkedAt: "2026-11-29T12:00:00.000Z",
  monitorCount: 2,
  readableMonitorCount: 2,
  monitorsWithBreaksCount: 1,
  monitors: [
    {
      monitorId: MONITOR_ID.toString(),
      monitorName: "Checkout API",
      breakCount: 1,
      breaks: FULL_CHAIN_RESULT.breaks.slice(0, 1),
      policyNames: ["Primary On-Call"],
      hasHiddenPolicy: false,
      reachablePeopleCount: 1,
      workspaceRuleCount: 2,
      workflowCount: 1,
      isSuppressedByDependency: true,
      hasOngoingMaintenance: false,
    },
    {
      monitorId: "aaaa0000-0000-4000-8000-000000000099",
      monitorName: "Checkout UI",
      breakCount: 0,
      breaks: [],
      policyNames: ["Primary On-Call"],
      hasHiddenPolicy: false,
      reachablePeopleCount: 2,
      workspaceRuleCount: 0,
      workflowCount: 0,
      isSuppressedByDependency: false,
      hasOngoingMaintenance: false,
    },
  ],
};

beforeEach(() => {
  jest.clearAllMocks();
  getJestSpyOn(OnCallTestPageApi, "lastFireDrill").mockResolvedValue(null);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("MonitorWhoIsToldCard renders all 5 blind spot closures", () => {
  test("shows active suppression callout, Level 2+ breaks, repeat loop warning, chat channels, grouping rule, workflows, dependencies, and maintenance", async () => {
    getJestSpyOn(WhoIsToldApi, "getForMonitor").mockResolvedValue(
      FULL_CHAIN_RESULT,
    );

    render(
      <MemoryRouter>
        <MonitorWhoIsToldCard monitorId={MONITOR_ID} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("who-is-told-active-suppression"),
      ).toBeInTheDocument();
    });

    // Active suppression callout names both upstream dependency and ongoing maintenance
    const suppressionCallout: HTMLElement = screen.getByTestId(
      "who-is-told-active-suppression",
    );
    expect(suppressionCallout).toHaveTextContent("Core DB");
    expect(suppressionCallout).toHaveTextContent("Planned DB upgrade");

    // Break warnings for Level 2+ and broken repeat loop
    expect(screen.getByText(/escalation level 2/i)).toBeInTheDocument();
    expect(
      screen.getByText(/repeat turned on with 0 repeats/i),
    ).toBeInTheDocument();

    // Expand the chain to verify Level 2+, repeat policy, chat channels, grouping rule, workflows, dependencies, and maintenance
    fireEvent.click(screen.getByTestId("who-is-told-chain-toggle"));

    const chain: HTMLElement = screen.getByTestId("who-is-told-chain");
    expect(chain).toHaveTextContent("Level 2 (after 15 minutes)");
    expect(chain).toHaveTextContent("Nobody is on call");
    expect(chain).toHaveTextContent(
      "Repeat is turned on with 0 repeats, so paging stops after one pass.",
    );
    expect(chain).toHaveTextContent("#ops-status");
    expect(chain).toHaveTextContent("War Room");
    expect(chain).toHaveTextContent("Checkout Grouping");
    expect(chain).toHaveTextContent("Episode Escalation");
    expect(chain).toHaveTextContent("Sync PagerDuty");
    expect(chain).toHaveTextContent("Core DB");
    expect(chain).toHaveTextContent("Planned DB upgrade");
  });
});

describe("MonitorGroupWhoIsToldCard", () => {
  test("shows group summary, suppression notice, and expandable per-monitor breakdown", async () => {
    getJestSpyOn(WhoIsToldApi, "getForMonitorGroup").mockResolvedValue(
      GROUP_RESULT,
    );

    render(
      <MemoryRouter>
        <MonitorGroupWhoIsToldCard monitorGroupId={GROUP_ID} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("monitor-group-who-is-told-card"),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByText(
        "1 of 2 monitors in this group has a gap in who is told.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "1 monitor is currently suppressed by a parent dependency or ongoing maintenance.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("On-call policies reached: Primary On-Call."),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("monitor-group-who-is-told-toggle"));

    const breakdown: HTMLElement = screen.getByTestId(
      "monitor-group-who-is-told-monitors",
    );
    expect(breakdown).toHaveTextContent("Checkout API");
    expect(breakdown).toHaveTextContent("Checkout UI");
  });
});

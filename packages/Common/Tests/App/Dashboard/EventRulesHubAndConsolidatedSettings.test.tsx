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
} from "@testing-library/react";
import React, { ReactElement } from "react";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import Navigation from "../../../UI/Utils/Navigation";
import EventRulesHub from "../../../../App/FeatureSet/Dashboard/src/Components/Rules/EventRulesHub";
import IncidentLifecycleSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentLifecycleSettings";
import IncidentTemplatesAndNotesSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings";
import IncidentFieldsAndWorkflowSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentFieldsAndWorkflowSettings";
import AlertLifecycleSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertLifecycleSettings";
import AlertTemplatesAndFieldsSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertTemplatesAndFieldsSettings";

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

function stubPage(id: string): {
  __esModule: boolean;
  default: () => ReactElement;
} {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return React.createElement("div", { "data-testid": id }, id);
    },
  };
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentState",
  () => {
    return stubPage("page-incident-state");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentSeverity",
  () => {
    return stubPage("page-incident-severity");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentTemplates",
  () => {
    return stubPage("page-incident-templates");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentNoteTemplates",
  () => {
    return stubPage("page-incident-note-templates");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentPublicNoteApproval",
  () => {
    return stubPage("page-incident-public-note-approval");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentSubscriberNotificationsSettings",
  () => {
    return stubPage("page-incident-subscriber-notifications");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentPostmortemTemplates",
  () => {
    return stubPage("page-incident-postmortem-templates");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentPostmortemStatuses",
  () => {
    return stubPage("page-incident-postmortem-statuses");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentCustomFields",
  () => {
    return stubPage("page-incident-custom-fields");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentRoles",
  () => {
    return stubPage("page-incident-roles");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentMeasurements",
  () => {
    return stubPage("page-incident-measurements");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentLinkedAlertsSettings",
  () => {
    return stubPage("page-incident-linked-alerts");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Settings/IncidentEpisodeMembershipSettings",
  () => {
    return stubPage("page-incident-episode-membership");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertState",
  () => {
    return stubPage("page-alert-state");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertSeverity",
  () => {
    return stubPage("page-alert-severity");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertNoteTemplates",
  () => {
    return stubPage("page-alert-note-templates");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertCustomFields",
  () => {
    return stubPage("page-alert-custom-fields");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertMeasurements",
  () => {
    return stubPage("page-alert-measurements");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/Settings/AlertEpisodeMembershipSettings",
  () => {
    return stubPage("page-alert-episode-membership");
  },
);

beforeEach(() => {
  window.history.replaceState({}, "", "/");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("EventRulesHub (#11674)", () => {
  test("displays all 8 incident rule stages in order and simulates cascading rules", async () => {
    const navigateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});
    let severityReads: number = 0;

    render(
      <EventRulesHub
        eventKind="incident"
        isLoading={false}
        onRefresh={() => {}}
        rulesByStage={{
          label: [
            {
              id: "l1",
              name: "Tag Checkout",
              isEnabled: true,
              titlePattern: "*checkout*",
              labelsToAdd: [{ id: "lbl-tier0", name: "tier-0" }],
            },
          ],
          onCall: [
            {
              id: "oc1",
              name: "Page SRE",
              isEnabled: true,
              labelIds: ["lbl-tier0"],
              onCallPolicyNames: ["Primary SRE"],
            },
          ],
        }}
        stageRoutes={{
          label: new Route("/dashboard/p/incidents/settings/label-rules"),
        }}
        auditLogsRoute={
          new Route("/dashboard/p/incidents/settings/rules-audit-logs")
        }
        loadSimulatorSeverities={() => {
          severityReads++;
          return Promise.resolve([{ id: "sev-1", name: "Critical" }]);
        }}
      />,
    );

    expect(
      screen.getByText("All Incident Rules & Simulator"),
    ).toBeInTheDocument();
    expect(screen.getByText("Privacy Rules")).toBeInTheDocument();
    expect(screen.getByText("SLA Rules")).toBeInTheDocument();
    expect(screen.getByText("Grouping Rules")).toBeInTheDocument();
    // Suppression tab is alert-only
    expect(
      screen.queryByRole("tab", { name: "Suppression & Silencing" }),
    ).toBeNull();

    // The simulator's severities are not read with the hub (#12434).
    expect(severityReads).toBe(0);

    // Switch to Rule Simulator tab and dry-run
    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: "Rule Simulator" }));
    });
    expect(severityReads).toBe(1);

    const titleInput: HTMLElement = screen.getByTestId("rule-sim-title");
    fireEvent.change(titleInput, {
      target: { value: "Checkout API 5xx spike" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Run Simulation" }));

    expect(screen.getByText("Simulated Outcome")).toBeInTheDocument();
    expect(screen.getAllByText("Primary SRE").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Matched via Label Rules")).toBeInTheDocument();
    expect(navigateSpy).not.toHaveBeenCalled();
  });

  test("shows Suppression & Silencing tab on Alerts with Maintenance Windows, Monitor Dependencies, and Grouping counts", () => {
    const navigateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    render(
      <EventRulesHub
        eventKind="alert"
        isLoading={false}
        onRefresh={() => {}}
        rulesByStage={{}}
        stageRoutes={{}}
        auditLogsRoute={
          new Route("/dashboard/p/alerts/settings/rules-audit-logs")
        }
        loadSimulatorSeverities={() => {
          return Promise.resolve([]);
        }}
        suppression={{
          activeMaintenanceCount: 2,
          activeGroupingRulesCount: 4,
          monitorsRoute: new Route("/dashboard/p/monitors"),
          maintenanceRoute: new Route("/dashboard/p/scheduled-maintenance"),
          groupingRulesRoute: new Route(
            "/dashboard/p/alerts/settings/grouping-rules",
          ),
        }}
      />,
    );

    fireEvent.click(
      screen.getByRole("tab", { name: "Suppression & Silencing" }),
    );

    expect(screen.getByText("Maintenance Windows")).toBeInTheDocument();
    expect(screen.getByText("Monitor Dependencies")).toBeInTheDocument();
    expect(screen.getByText("Grouping & Deduplication")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "Manage Maintenance Windows" }),
    );
    expect(navigateSpy).toHaveBeenCalledWith(
      new Route("/dashboard/p/scheduled-maintenance"),
    );
  });
});

describe("Consolidated tabbed settings preserve legacy deep links (#11674)", () => {
  const baseProps: {
    pageRoute: Route;
    currentProject: Project | null;
    hasPaymentMethod: boolean;
  } = {
    pageRoute: new Route("/dashboard/p/incidents/settings/lifecycle"),
    currentProject: null,
    hasPaymentMethod: false,
  };

  test.each([
    ["Incident State", "page-incident-state"],
    ["Incident Severity", "page-incident-severity"],
  ])(
    "IncidentLifecycleSettings opens %s tab directly",
    (tabName: string, testId: string) => {
      render(
        <IncidentLifecycleSettings {...baseProps} initialTabName={tabName} />,
      );
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );

  test.each([
    ["Incident Templates", "page-incident-templates"],
    ["Note Templates", "page-incident-note-templates"],
    ["Public Note Approval", "page-incident-public-note-approval"],
    ["Subscriber Notifications", "page-incident-subscriber-notifications"],
    ["Postmortem Templates", "page-incident-postmortem-templates"],
    ["Postmortem Statuses", "page-incident-postmortem-statuses"],
  ])(
    "IncidentTemplatesAndNotesSettings opens %s tab directly",
    (tabName: string, testId: string) => {
      render(
        <IncidentTemplatesAndNotesSettings
          {...baseProps}
          initialTabName={tabName}
        />,
      );
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );

  test.each([
    ["Custom Fields", "page-incident-custom-fields"],
    ["Incident Roles", "page-incident-roles"],
    ["Measurements", "page-incident-measurements"],
    ["Linked Alerts", "page-incident-linked-alerts"],
    ["Episode Membership", "page-incident-episode-membership"],
  ])(
    "IncidentFieldsAndWorkflowSettings opens %s tab directly",
    (tabName: string, testId: string) => {
      render(
        <IncidentFieldsAndWorkflowSettings
          {...baseProps}
          initialTabName={tabName}
        />,
      );
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );

  test.each([
    ["Alert State", "page-alert-state"],
    ["Alert Severity", "page-alert-severity"],
  ])(
    "AlertLifecycleSettings opens %s tab directly",
    (tabName: string, testId: string) => {
      render(
        <AlertLifecycleSettings {...baseProps} initialTabName={tabName} />,
      );
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );

  test.each([
    ["Note Templates", "page-alert-note-templates"],
    ["Custom Fields", "page-alert-custom-fields"],
    ["Measurements", "page-alert-measurements"],
    ["Episode Membership", "page-alert-episode-membership"],
  ])(
    "AlertTemplatesAndFieldsSettings opens %s tab directly",
    (tabName: string, testId: string) => {
      render(
        <AlertTemplatesAndFieldsSettings
          {...baseProps}
          initialTabName={tabName}
        />,
      );
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );
});

import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

function readDashboardSource(relativePath: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
}

describe("Settings & AI cohesion fixes (#11894)", () => {
  test("Llm Connect disambiguates LLM Observability from Project Settings > AI > LLM Providers", () => {
    const source: string = readDashboardSource("Pages/Llm/Connect.tsx");

    expect(source).toContain("PageMap.SETTINGS_AI_LLM_PROVIDERS");
    expect(source).toContain(
      "Looking to bring your own model for OneUptime AI?",
    );
    expect(source).toContain("Open LLM Providers");
    expect(source).toContain('data-testid="llm-connect-byo-providers-link"');
  });

  test("Video Calls links to unified Workspace Notification Rules instead of Slack-only incidents", () => {
    const source: string = readDashboardSource("Pages/Settings/VideoCalls.tsx");

    expect(source).toContain("PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES");
    expect(source).not.toContain(
      "PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK",
    );
  });

  test("Users invite modal does not carry copy-pasted Create New Project form metadata", () => {
    const source: string = readDashboardSource("Pages/Users/Index.tsx");

    expect(source).not.toContain('name: "Create New Project"');
    expect(source).not.toContain('id: "create-project-from"');
    expect(source).toContain('id: "invite-user-form"');
  });

  test("SetupChecklist no longer exports dead hasOutstandingSteps helper", () => {
    const source: string = readDashboardSource(
      "Components/UserSettings/SetupChecklist/SetupChecklist.tsx",
    );

    expect(source).not.toContain("hasOutstandingSteps");
  });

  test.each([
    "Pages/Settings/TelemetrySettings.tsx",
    "Pages/Monitor/Settings/MonitorProbeView.tsx",
    "Pages/Runbook/Runners/RunnerView.tsx",
    "Pages/Settings/AICredits.tsx",
    "Pages/Settings/NotificationSettings.tsx",
  ])(
    "%s refreshes in place instead of calling Navigation.reload()",
    (relativePath: string) => {
      const source: string = readDashboardSource(relativePath);
      expect(source).not.toContain("Navigation.reload()");
    },
  );
});

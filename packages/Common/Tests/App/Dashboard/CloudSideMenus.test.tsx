import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup } from "@testing-library/react";
import * as React from "react";
import ObjectID from "../../../Types/ObjectID";
import CloudSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/SideMenu";
import CloudResourceViewSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/View/SideMenu";
import CloudAccountSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/Accounts/View/SideMenu";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  goTo,
  hrefsInMenu,
  linksIn,
  renderMenu,
  sectionTitlesInOrder,
  setViewportWidth,
} from "./SideMenuHarness";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo([
  "/alert-state/get-list",
  "/alert/count",
  "/cloud-account/*/get-item",
  "/cloud-resource/*/get-item",
  // The changes to the clouds waiting for an owner, counted beside Savings (#12553).
  "/cloud-savings-action/count",
  "/incident-state/get-list",
  "/incident/count",
  "/scheduled-maintenance-state/get-list",
  "/scheduled-maintenance/count",
]);

/*
 * The Cloud menus: the product's (its Overview, the accounts, every
 * resource in them, then Connect; what they cost, the ways to spend less
 * and the budgets under Spend), a cloud resource's - the monitors OneUptime
 * recommends for it after its Overview; its incidents, alerts, the
 * maintenance events that hold it and its changes, under Activity - and a
 * cloud account's, whose Recommendations follow its map. The environments
 * that managed platforms run are App Platforms' (AppPlatformsSideMenus.test.tsx).
 */

const RESOURCE_ID: string = "0193c0de-3333-4aaa-8bbb-000000000003";
const ACCOUNT_ID: string = "0193c0de-4444-4aaa-8bbb-000000000004";
const CLOUD: string = `/dashboard/${PROJECT_ID}/cloud`;
const RESOURCE_PATH: string = `${CLOUD}/${RESOURCE_ID}`;
const ACCOUNT_PATH: string = `${CLOUD}/accounts/${ACCOUNT_ID}`;

beforeEach(() => {
  setViewportWidth(DESKTOP_WIDTH);
});

afterEach(() => {
  cleanup();
});

describe("the Cloud product menu", () => {
  test("the Overview first, the accounts, every resource in them, then Connect; what they cost under Spend - no environments", async () => {
    goTo(`${CLOUD}/accounts`);
    await renderMenu(<CloudSideMenu />);

    expect(sectionTitlesInOrder()).toEqual([
      "Cloud",
      "Spend",
      "Settings",
      "Advanced",
      "Developer",
    ]);
    expect(linksIn("Cloud")).toEqual([
      { title: "Overview", href: CLOUD },
      { title: "Accounts", href: `${CLOUD}/accounts` },
      { title: "All Resources", href: `${CLOUD}/resources` },
      { title: "Connect", href: `${CLOUD}/connect` },
    ]);
    /*
     * Who spent it - the cost groups - right under what it cost; the
     * commitments that paid for some of it beside the ways to spend less.
     */
    expect(linksIn("Spend")).toEqual([
      { title: "Costs", href: `${CLOUD}/costs` },
      { title: "Cost Groups", href: `${CLOUD}/cost-groups` },
      { title: "Savings", href: `${CLOUD}/savings` },
      { title: "Commitments", href: `${CLOUD}/commitments` },
      // Non-production resources stopped outside working hours (#11010).
      { title: "Schedules", href: `${CLOUD}/schedules` },
      { title: "Budgets", href: `${CLOUD}/budgets` },
      // What the spend is on course to cost, beside what it may (#11008).
      { title: "Forecast", href: `${CLOUD}/forecast` },
      // The required tags and how much of the spend carries them (#11012).
      { title: "Tags", href: `${CLOUD}/tags` },
      // The costs sent on a schedule, by email, Slack or Microsoft Teams (#11009).
      { title: "Reports", href: `${CLOUD}/reports` },
    ]);
    // The rules, then the cost basis the pages open on and when commitments alert.
    expect(linksIn("Settings")).toEqual([
      { title: "Owner Rules", href: `${CLOUD}/settings/owner-rules` },
      { title: "Label Rules", href: `${CLOUD}/settings/label-rules` },
      { title: "Cost Settings", href: `${CLOUD}/settings/costs` },
      // What OneUptime AI may do with a saving on its own (#11010).
      {
        title: "Savings AI Rules",
        href: `${CLOUD}/settings/savings-ai-rules`,
      },
    ]);
    expect(linksIn("Advanced")).toEqual([
      { title: "Archived", href: `${CLOUD}/archived` },
    ]);
    // The Developer pages of the resources list, under it.
    expect(linksIn("Developer")).toEqual([
      { title: "Terraform", href: `${CLOUD}/resources/developer/terraform` },
      { title: "Crossplane", href: `${CLOUD}/resources/developer/crossplane` },
      { title: "API", href: `${CLOUD}/resources/developer/api` },
      { title: "CLI", href: `${CLOUD}/resources/developer/cli` },
      {
        title: "AI Assistants",
        href: `${CLOUD}/resources/developer/ai-assistants`,
      },
    ]);
    for (const href of hrefsInMenu()) {
      expect(href).not.toContain("app-platforms");
    }
  });
});

describe("a cloud resource's menu", () => {
  test("a resource a connection lists: its recommended monitors after its Overview; its incidents, alerts, maintenance and changes under Activity", async () => {
    goTo(RESOURCE_PATH);
    await renderMenu(
      <CloudResourceViewSideMenu
        modelId={new ObjectID(RESOURCE_ID)}
        hasRecommendations={true}
      />,
    );

    expect(sectionTitlesInOrder()).toEqual([
      "Basic",
      "Observability",
      "Activity",
      "Developer",
      "Advanced",
    ]);
    // The provider's metrics; no Logs for a kind no log group names.
    expect(linksIn("Observability")).toEqual([
      { title: "Metrics", href: `${RESOURCE_PATH}/metrics` },
      { title: "Feed", href: `${RESOURCE_PATH}/feed` },
    ]);
    /*
     * The maintenance events that hold it, beside its incidents and alerts:
     * while one is in progress its monitors open nothing.
     */
    expect(linksIn("Activity")).toEqual([
      { title: "Incidents", href: `${RESOURCE_PATH}/incidents` },
      { title: "Alerts", href: `${RESOURCE_PATH}/alerts` },
      {
        title: "Scheduled Maintenance",
        href: `${RESOURCE_PATH}/scheduled-maintenance`,
      },
      { title: "Changes", href: `${RESOURCE_PATH}/changes` },
    ]);
    // Its recommended monitors right after its Overview, as a host's.
    expect(linksIn("Basic")).toEqual([
      { title: "Overview", href: RESOURCE_PATH },
      {
        title: "Recommendations",
        href: `${RESOURCE_PATH}/recommendations`,
      },
      { title: "Documentation", href: `${RESOURCE_PATH}/documentation` },
    ]);
    expect(linksIn("Developer")).toEqual([
      { title: "Terraform", href: `${RESOURCE_PATH}/developer/terraform` },
      { title: "Crossplane", href: `${RESOURCE_PATH}/developer/crossplane` },
      { title: "API", href: `${RESOURCE_PATH}/developer/api` },
      { title: "CLI", href: `${RESOURCE_PATH}/developer/cli` },
      {
        title: "AI Assistants",
        href: `${RESOURCE_PATH}/developer/ai-assistants`,
      },
    ]);
    expect(linksIn("Advanced")).toEqual([
      { title: "Owners", href: `${RESOURCE_PATH}/owners` },
      // Its Settings, once a section of its own (#9134).
      { title: "Settings", href: `${RESOURCE_PATH}/settings` },
      { title: "Audit Logs", href: `${RESOURCE_PATH}/audit-logs` },
      { title: "Delete Resource", href: `${RESOURCE_PATH}/delete` },
    ]);
    // Every link stays in Cloud, on this resource.
    for (const href of hrefsInMenu()) {
      expect(href.startsWith(RESOURCE_PATH)).toBe(true);
    }
  });

  test("a resource a log group names - a function, a database - has its streamed Logs after Metrics", async () => {
    goTo(RESOURCE_PATH);
    await renderMenu(
      <CloudResourceViewSideMenu
        modelId={new ObjectID(RESOURCE_ID)}
        hasStreamedLogs={true}
      />,
    );

    expect(linksIn("Observability")).toEqual([
      { title: "Metrics", href: `${RESOURCE_PATH}/metrics` },
      { title: "Logs", href: `${RESOURCE_PATH}/logs` },
      { title: "Feed", href: `${RESOURCE_PATH}/feed` },
    ]);
  });

  /*
   * A VPC, a bucket, a role: no recommended monitor is for its type, so
   * its menu has no Recommendations - an entry that could only ever say
   * there are none. Its Metrics stay, where one of its own is made.
   */
  test("a resource of a type no recommended monitor is for has no Recommendations", async () => {
    goTo(RESOURCE_PATH);
    await renderMenu(
      <CloudResourceViewSideMenu modelId={new ObjectID(RESOURCE_ID)} />,
    );

    expect(linksIn("Basic")).toEqual([
      { title: "Overview", href: RESOURCE_PATH },
      { title: "Documentation", href: `${RESOURCE_PATH}/documentation` },
    ]);
    expect(linksIn("Observability")).toEqual([
      { title: "Metrics", href: `${RESOURCE_PATH}/metrics` },
      { title: "Feed", href: `${RESOURCE_PATH}/feed` },
    ]);
  });
});

describe("a cloud account's menu", () => {
  test("its overview, resources, map, recommended monitors and costs; its AI agent; its changes and its feed; its settings, Developer pages, audit logs and delete", async () => {
    goTo(ACCOUNT_PATH);
    await renderMenu(
      <CloudAccountSideMenu modelId={new ObjectID(ACCOUNT_ID)} />,
    );

    expect(sectionTitlesInOrder()).toEqual([
      "Basic",
      "AI",
      "Activity",
      "Developer",
      "Advanced",
    ]);
    expect(linksIn("Basic")).toEqual([
      { title: "Overview", href: ACCOUNT_PATH },
      { title: "Resources", href: `${ACCOUNT_PATH}/resources` },
      { title: "Topology", href: `${ACCOUNT_PATH}/topology` },
      // The monitors recommended for every resource it holds.
      {
        title: "Recommendations",
        href: `${ACCOUNT_PATH}/recommendations`,
      },
      { title: "Costs", href: `${ACCOUNT_PATH}/costs` },
      // Its required tags, the project's and its own (#11012).
      { title: "Tags", href: `${ACCOUNT_PATH}/tags` },
    ]);
    // What AI did first, its agent last, as every resource's AI section.
    expect(linksIn("AI")).toEqual([
      { title: "Activity", href: `${ACCOUNT_PATH}/ai/logs` },
      { title: "AI agent", href: `${ACCOUNT_PATH}/ai/agent` },
    ]);
    /*
     * What changed in the cloud (Changes), then what happened to the
     * account in OneUptime: its Cloud AI agent, and who changed what AI may
     * do there (Feed).
     */
    expect(linksIn("Activity")).toEqual([
      { title: "Changes", href: `${ACCOUNT_PATH}/changes` },
      { title: "Feed", href: `${ACCOUNT_PATH}/feed` },
    ]);
    expect(linksIn("Developer")).toEqual([
      { title: "Terraform", href: `${ACCOUNT_PATH}/developer/terraform` },
      { title: "Crossplane", href: `${ACCOUNT_PATH}/developer/crossplane` },
      { title: "API", href: `${ACCOUNT_PATH}/developer/api` },
      { title: "CLI", href: `${ACCOUNT_PATH}/developer/cli` },
      {
        title: "AI Assistants",
        href: `${ACCOUNT_PATH}/developer/ai-assistants`,
      },
    ]);
    expect(linksIn("Advanced")).toEqual([
      // Its Settings, once a section of its own (#9134).
      { title: "Settings", href: `${ACCOUNT_PATH}/settings` },
      { title: "Audit Logs", href: `${ACCOUNT_PATH}/audit-logs` },
      { title: "Delete Account", href: `${ACCOUNT_PATH}/delete` },
    ]);

    for (const href of hrefsInMenu()) {
      expect(href).not.toContain(":projectId");
      expect(href).not.toContain(":modelId");
      expect(href).not.toContain(":id");
    }
  });
});

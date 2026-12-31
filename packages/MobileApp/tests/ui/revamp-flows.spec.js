const fs = require("fs");
const path = require("path");
const { test, expect } = require("@playwright/test");
const { installFixtures, INBOX_TAB_NAME } = require("./fixtures");

async function capture(page, name, testInfo) {
  const destination = process.env.UPDATE_SCREENSHOTS
    ? path.join(__dirname, "../../docs/screenshots", `${testInfo.project.name}-${name}.png`)
    : testInfo.outputPath(`${name}.png`);
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  await page.screenshot({ path: destination, animations: "disabled" });
  await testInfo.attach(name, { path: destination, contentType: "image/png" });
  const overflow = await page.evaluate(() => {
    return document.documentElement.scrollWidth - document.documentElement.clientWidth;
  });
  expect(overflow, `${name} overflowed horizontally by ${overflow}px`).toBeLessThanOrEqual(1);
}

async function tab(page, name) {
  if (name === "Inbox" || name === "Incidents" || name === "Alerts") {
    await page.getByRole("tab", { name: INBOX_TAB_NAME }).click();
    if (name === "Incidents" || name === "Alerts") {
      await page.getByRole("tablist", { name: "Inbox categories" }).getByRole("tab", { name, exact: true }).click();
    }
    return;
  }
  await page.getByRole("tab", { name, exact: true }).click();
}

test("Home command center opens Declare Incident with templates", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await expect(page.getByText("Overview", { exact: true })).toBeVisible();
  await expect(page.getByText("Checkout API latency above threshold").first()).toBeVisible();
  await capture(page, "home-command-center", testInfo);

  await page.getByTestId("home-declare-incident").click();
  await expect(page.getByTestId("create-incident-scroll")).toBeVisible();
  await expect(page.getByTestId("create-incident-templates-card")).toBeVisible();
  await expect(page.getByText("Start from a template", { exact: true })).toBeVisible();
  await capture(page, "create-incident", testInfo);
});

test("Incident Commander detail shows roles, war-room call, commander actions, and page-on-call sheet", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Incidents");
  await page.getByTestId("response-list").getByText("Checkout API latency above threshold", { exact: true }).click();

  await expect(page.getByText("INC-1042").first()).toBeVisible();
  await expect(page.getByTestId("incident-war-room-card")).toBeVisible();
  await expect(page.getByTestId("incident-commander-actions")).toBeVisible();
  await expect(page.getByText("Incident Commander").first()).toBeVisible();
  await expect(page.getByText("Checkout Latency War Room").first()).toBeVisible();
  await capture(page, "incident-commander-detail", testInfo);

  await page.getByTestId("incident-page-oncall-button").click();
  await expect(page.getByText("Page On-Call Policy", { exact: true })).toBeVisible();
  await expect(page.getByText("Primary response").first()).toBeVisible();
  await capture(page, "incident-page-oncall-sheet", testInfo);
});

test("Change State offers the states after the one a record is in, and nothing in the last one", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Incidents");
  await page.getByTestId("response-list").getByText("Background jobs processing slowly", { exact: true }).click();
  await page.getByRole("button", { name: "Change incident state", exact: true }).click();

  // An acknowledged incident goes on to Resolved. It never goes back to Investigating.
  const choices = page.getByRole("radio");
  await expect(choices).toHaveCount(2);
  await expect(page.getByRole("radio", { name: "Acknowledged, Current" })).toBeChecked();
  await expect(page.getByRole("radio", { name: "Resolved" })).toBeVisible();
  await capture(page, "change-state-sheet", testInfo);

  // A resolved one is in its last state: it has its other actions, and no way back.
  await page.goto("/");
  await tab(page, "Incidents");
  await page.getByTestId("response-list").getByText("Dashboard availability recovered", { exact: true }).click();
  await expect(page.getByRole("button", { name: "Change incident severity", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: /change incident state|reopen/i })).toHaveCount(0);
  await capture(page, "resolved-incident-actions", testInfo);
});

test("A resolved incident shows its postmortem: where it stands, what it says and what is still owed", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Incidents");
  await page.getByTestId("response-list").getByText("Dashboard availability recovered", { exact: true }).click();

  const section = page.getByTestId("postmortem-section");
  await expect(section).toBeVisible();
  await expect(section.getByText("Draft", { exact: true })).toBeVisible();
  await expect(section.getByTestId("postmortem-progress")).toHaveText("1 of 3 done · 1 overdue");
  await expect(section.getByTestId("postmortem-action-item-pm-item-1")).toContainText("High priority · Priya Shah · Overdue, due");
  // The reader's own item says so.
  await expect(section.getByTestId("postmortem-action-item-pm-item-2")).toContainText("You · Due");
  await expect(section.getByTestId("postmortem-action-item-pm-item-3")).toContainText("Jordan Lee · Done");
  // Each item's ticket is a link of its own, tall enough for a finger; a long address stays on one line inside the card.
  await expect(section.getByRole("link", { name: "acme.atlassian.net/browse/OPS-1234" })).toBeVisible();
  const card = await section.boundingBox();
  for (const id of ["pm-item-1", "pm-item-2"]) {
    const link = await section.getByTestId(`postmortem-action-item-link-${id}`).boundingBox();
    expect(link.height).toBeGreaterThanOrEqual(44);
    expect(link.height).toBeLessThan(60);
    expect(link.x + link.width).toBeLessThanOrEqual(card.x + card.width + 1);
  }
  await section.evaluate((element) => {
    element.scrollIntoView({ block: "start" });
  });
  await capture(page, "incident-postmortem", testInfo);

  // The write-up opens with its summary; the rest is a press away.
  await expect(section.getByText(/Health checks will cover the cache/)).toHaveCount(0);
  await section.getByRole("button", { name: "Read the full postmortem" }).click();
  await expect(section.getByText(/Health checks will cover the cache/)).toBeVisible();
});

test("The Inbox offers Acknowledge All when several incidents are waiting for a responder", async ({ page }, testInfo) => {
  await installFixtures(page, { incidentStorm: true });
  await page.goto("/");
  await tab(page, "Incidents");

  const active = page.getByTestId("response-section-active");
  await expect(active.getByRole("button", { name: "Acknowledge all 3 unacknowledged incidents" })).toBeVisible();
  await expect(page.getByTestId("response-list").getByText("Payment confirmations delayed", { exact: true })).toBeVisible();
  await capture(page, "inbox-acknowledge-all", testInfo);
});

test("Episode detail screens list member incidents and alerts with drill-in", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Incidents");
  await page.getByRole("button", { name: "Episodes", exact: true }).click();
  await page.getByText("Checkout service degradation", { exact: true }).click();

  await expect(page.getByText("Checkout API latency above threshold").first()).toBeVisible();
  await capture(page, "incident-episode-members", testInfo);

  await tab(page, "Alerts");
  await page.getByRole("button", { name: "Episodes", exact: true }).click();
  await page.getByText("Database resource pressure", { exact: true }).click();
  await expect(page.getByText("Database CPU usage above 80%").first()).toBeVisible();
  await capture(page, "alert-episode-members", testInfo);
});

test("Monitor detail shows rolling uptime windows, interactive daily bars, and regional probes", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Monitors");
  await page.getByRole("button", { name: /^Monitor Checkout API\. Status/ }).click();

  await expect(page.getByTestId("monitor-uptime-card")).toBeVisible();
  await expect(page.getByTestId("monitor-uptime-window-24h")).toBeVisible();
  await expect(page.getByTestId("monitor-uptime-window-7d")).toBeVisible();
  await expect(page.getByTestId("monitor-uptime-window-30d")).toBeVisible();
  await expect(page.getByText("US East (Virginia)").first()).toBeVisible();
  await expect(page.getByText("AP South (Singapore)").first()).toBeVisible();
  await page.getByTestId("monitor-uptime-bar-0").click();
  await expect(page.getByTestId("monitor-uptime-day-detail")).toBeVisible();
  await capture(page, "monitor-uptime-probes", testInfo);
});

test("Scheduled maintenance list and detail flow from Home", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await expect(page.getByTestId("home-row-scheduled-maintenance")).toBeVisible();
  await page.getByTestId("home-row-scheduled-maintenance").click();

  await expect(page.getByTestId("scheduled-maintenance-list")).toBeVisible();
  await expect(page.getByText("Primary PostgreSQL 17 Upgrade").first()).toBeVisible();
  await expect(page.getByText("Edge TLS Certificate Rotation").first()).toBeVisible();
  await capture(page, "scheduled-maintenance-list", testInfo);

  await page.getByTestId("maintenance-card-sm-1").click();
  await expect(page.getByTestId("scheduled-maintenance-detail-scroll")).toBeVisible();
  await expect(page.getByTestId("maintenance-quick-bar")).toBeVisible();
  await capture(page, "scheduled-maintenance-detail", testInfo);

  // Under way, it goes on to Completed, and then there is no state left to change it to.
  await page.getByRole("button", { name: "Change State", exact: true }).click();
  await expect(page.getByRole("radio")).toHaveCount(2);
  await page.getByRole("radio", { name: "Completed" }).click();
  await page.getByRole("button", { name: "Update State", exact: true }).click();
  await expect(page.getByText("Maintenance completed", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Change State", exact: true })).toHaveCount(0);
});

test("On-Call roster details, rotation skip override, and future presets", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "On-Call");

  await expect(page.getByTestId("shift-window-selector")).toBeVisible();
  await page.getByRole("tab", { name: "Next 30d", exact: true }).click();

  await page.getByTestId("quick-action-roster").click();
  await expect(page.getByTestId("roster-card-schedule-1")).toBeVisible();
  await page.getByTestId("roster-details-toggle-schedule-1").click();
  await expect(page.getByTestId("roster-details-schedule-1")).toBeVisible();
  await capture(page, "oncall-roster-expanded", testInfo);

  await page.getByTestId("roster-cover-schedule-2").click();
  await expect(page.getByText("Arrange coverage", { exact: true }).first()).toBeVisible();
  await page.getByRole("tab", { name: "Cover for me", exact: true }).click();
  await page.getByRole("tab", { name: "The rotation", exact: true }).click();
  await expect(page.getByTestId("create-override-rotation-covers")).toBeVisible();
  await page.getByRole("tab", { name: "Schedule for later", exact: true }).click();
  await expect(page.getByTestId("future-override-presets")).toBeVisible();
  await capture(page, "oncall-override-presets", testInfo);
});

test("Settings shows real account identity, timezone, and notification channels sheet", async ({ page }, testInfo) => {
  await installFixtures(page);
  await page.goto("/");
  await tab(page, "Settings");

  await expect(page.getByText("Alex Morgan", { exact: true })).toBeVisible();
  await expect(page.getByText("alex@example.test", { exact: true })).toBeVisible();
  await expect(page.getByText("Timezone: America/Los_Angeles", { exact: true })).toBeVisible();
  await expect(page.getByTestId("settings-row-notification-channels")).toBeVisible();

  await page.getByTestId("settings-row-notification-channels").click();
  await expect(page.getByText("Alex's iPhone 16 Pro").first()).toBeVisible();
  await expect(page.getByText("When Incident Created (Critical)").first()).toBeVisible();
  await capture(page, "settings-notification-channels", testInfo);
});

import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Cron Job monitor's step form and its card on the monitor's page.
 *
 * The form asks first for the one thing OneUptime cannot work out - when the
 * job runs - and folds the rest (timezone, grace period, max duration) under
 * More fields, each with the default the server uses
 * (MonitorStepCronJobMonitorUtil.getDefault), so the form and a monitor made
 * through the API or Terraform agree on what "unset" means. Its labels are
 * in Title Case like the other monitor forms', and each is in the English
 * locale the translations are keyed by.
 *
 * The card shows the three URLs a job pings: start, success and fail.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

function readDashboard(file: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, file), "utf8");
}

const FORM: string = readDashboard(
  "Components/Form/Monitor/CronJobMonitor/CronJobMonitorStepForm.tsx",
);
const CARD: string = readDashboard(
  "Components/Monitor/CronJobMonitor/CronJobMonitorCard.tsx",
);
const EN_LOCALE: Record<string, string> = JSON.parse(
  readDashboard("Locales/en.json"),
);

const FOLDED_LABELS: Array<string> = [
  "Timezone",
  "Grace Period (minutes)",
  "Max Duration (minutes)",
];

describe("Cron Job monitor step form", () => {
  // The JSX tag, not Array<FoldedSectionItem>.
  const foldStart: number = FORM.search(/<FoldedSection\s/);
  const foldEnd: number = FORM.indexOf("</FoldedSection>");

  test("asks for the schedule first, outside the fold", () => {
    const scheduleAt: number = FORM.indexOf('title="Schedule"');

    expect(foldStart).toBeGreaterThan(-1);
    expect(scheduleAt).toBeGreaterThan(-1);
    expect(scheduleAt).toBeLessThan(foldStart);
    expect(FORM).toContain("title={MORE_FIELDS_SECTION_TITLE}");
  });

  test.each(FOLDED_LABELS)("folds %p under More fields", (label: string) => {
    const labelAt: number = FORM.indexOf(`title="${label}"`);

    expect(labelAt).toBeGreaterThan(foldStart);
    expect(labelAt).toBeLessThan(foldEnd);
    // The fold's summary names it too, so a set value shows while folded.
    expect(FORM).toContain(`foldedSectionItem("${label}"`);
  });

  test("uses the server's default grace period, not one of its own", () => {
    expect(FORM).toContain("CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES");
    expect(FORM).not.toMatch(/GRACE_PERIOD_IN_MINUTES: number = \d/);
  });

  test.each(["Schedule", ...FOLDED_LABELS])(
    "the %p label is in Title Case and in the English locale",
    (label: string) => {
      expect(label).toMatch(/^[A-Z][a-z]*( [A-Z][a-z]*)*( \(minutes\))?$/);
      if (label !== "Schedule" && label !== "Timezone") {
        expect(EN_LOCALE[label]).toBe(label);
      }
    },
  );
});

describe("Cron Job monitor card", () => {
  test.each(["start", "success", "fail"])(
    "shows the /%s URL",
    (event: string) => {
      expect(CARD).toContain(`url={\`\${base}/${event}\`}`);
      expect(CARD).toContain(`testId="cron-job-${event}-url"`);
    },
  );

  test("its title and description are in the English locale", () => {
    expect(EN_LOCALE["Cron Job URLs"]).toBe("Cron Job URLs");
    expect(
      EN_LOCALE[
        "Ping these URLs from your job, with GET or POST. A body sent with a ping is kept as the run's log."
      ],
    ).toBeDefined();
  });
});

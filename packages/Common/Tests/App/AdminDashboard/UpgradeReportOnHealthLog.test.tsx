import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import UpgradeReportBlock from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/UpgradeReportBlock";
import { InstallationHealthLevel } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  UpgradeReport,
  UpgradeReportDirection,
  UpgradeReportStartedBy,
} from "../../../Types/InstallationHealth/UpgradeReport";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * AN UPGRADE'S REPORT, ON ONEUPTIME HEALTH'S HEALTH LOG (#12894).
 *
 * The Upgrade entry the Workers write once a new release has run for 15
 * minutes shows the release it came from and the one it went to, how long
 * it took, how many schema migrations it applied, and the findings that
 * came and went with it.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function draw(element: ReactElement): Promise<void> {
  render(<I18nextProvider i18n={await english()}>{element}</I18nextProvider>);

  await act(async () => {
    await Promise.resolve();
  });
}

const reportOf: (overrides?: Partial<UpgradeReport>) => UpgradeReport = (
  overrides: Partial<UpgradeReport> = {},
): UpgradeReport => {
  return {
    versionChangeId: "version-change-1",
    fromVersion: "18.3.0",
    toVersion: "18.4.0",
    direction: UpgradeReportDirection.Up,
    startedAt: "2026-12-04T11:51:00.000Z",
    startedBy: UpgradeReportStartedBy.Backup,
    finishedAt: "2026-12-04T12:00:00.000Z",
    durationMs: 9 * 60 * 1000,
    migrations: ["AddThing1809273000000"],
    migrationCount: 1,
    judgedAt: "2026-12-04T12:20:00.000Z",
    findingsBefore: [],
    findingsAfter: [],
    findingsAppeared: [],
    findingsCleared: [],
    findingsBeforeCount: 0,
    findingsAfterCount: 0,
    findingsAppearedCount: 0,
    findingsClearedCount: 0,
    ...overrides,
  };
};

function text(): string {
  return withoutIsolateMarks(
    screen.getByTestId("upgrade-report").textContent || "",
  );
}

afterEach(() => {
  cleanup();
});

describe("an upgrade's report on the Health log", () => {
  test("shows the releases, how long it took and the migrations it applied", async () => {
    await draw(<UpgradeReportBlock metadata={reportOf()} />);

    expect(text()).toContain("From18.3.0");
    expect(text()).toContain("To18.4.0");
    expect(text()).toContain("Took");
    expect(text()).toContain("9");
    expect(text()).toContain("Schema migrations applied1");
    expect(text()).toContain(
      "Nothing needed attention in OneUptime Health before the upgrade or after it.",
    );
  });

  test("lists what came and what went with it", async () => {
    const probe: {
      key: string;
      level: InstallationHealthLevel;
      title: string;
    } = {
      key: "global-probe-behind",
      level: InstallationHealthLevel.Fix,
      title: "A global probe is behind",
    };
    const disk: {
      key: string;
      level: InstallationHealthLevel;
      title: string;
    } = {
      key: "postgres-disk",
      level: InstallationHealthLevel.Warn,
      title: "PostgreSQL's disk is filling up",
    };

    await draw(
      <UpgradeReportBlock
        metadata={reportOf({
          findingsBefore: [disk],
          findingsAfter: [probe],
          findingsAppeared: [probe],
          findingsCleared: [disk],
          findingsBeforeCount: 1,
          findingsAfterCount: 1,
          findingsAppearedCount: 3,
          findingsClearedCount: 1,
        })}
      />,
    );

    expect(text()).toContain("New since the upgrade");
    expect(text()).toContain("A global probe is behind");
    // The report keeps the first findings; the count says the rest.
    expect(text()).toContain("2 more");
    expect(text()).toContain("Cleared since the upgrade");
    expect(text()).toContain("PostgreSQL's disk is filling up");
  });

  test("says going back as going back, and a time it cannot know as not known", async () => {
    await draw(
      <UpgradeReportBlock
        metadata={reportOf({
          fromVersion: "18.4.0",
          toVersion: "18.3.0",
          direction: UpgradeReportDirection.Down,
          startedAt: null,
          startedBy: null,
          durationMs: null,
          migrations: [],
          migrationCount: 0,
        })}
      />,
    );

    expect(text()).toContain("Went back to18.3.0");
    expect(text()).toContain("TookNot known");
  });

  test("draws nothing for metadata that is no report", async () => {
    await draw(<UpgradeReportBlock metadata={{ something: "else" }} />);

    expect(screen.queryByTestId("upgrade-report")).toBeNull();
  });
});

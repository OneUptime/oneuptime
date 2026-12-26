import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import {
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_COMPONENTS,
  InstallationHealthComponent,
} from "../../../Types/InstallationHealth/InstallationHealthComponents";
import Route from "../../../Types/API/Route";
import HealthTiles, {
  ComponentProps as HealthTilesProps,
  HEALTH_TILES,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/HealthTiles/HealthTiles";
import {
  InstallationHealthFindingsContext,
  InstallationHealthFindingsState,
} from "../../../../App/FeatureSet/AdminDashboard/src/Utils/InstallationHealthFindings";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";

/*
 * EACH PART OF ONEUPTIME, AND HOW IT IS DOING (#13561).
 *
 * Under what needs attention on the Health landing page, every edition
 * draws a tile for each part an admin looks after: named as the side menu
 * names its page, linking it, coloured by the findings about it.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

async function instanceFor(locale: string): Promise<i18n> {
  const read: (name: string) => Record<string, unknown> = (
    name: string,
  ): Record<string, unknown> => {
    return JSON.parse(
      fs.readFileSync(path.join(LOCALES_DIR, `${name}.json`), "utf8"),
    ) as Record<string, unknown>;
  };
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: read("en") },
      [locale]: { translation: read(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function draw(data: {
  state: InstallationHealthFindingsState | null;
  props?: HealthTilesProps;
  locale?: string;
}): Promise<void> {
  const instance: i18n = await instanceFor(data.locale || "en");
  const tiles: ReactElement = <HealthTiles {...(data.props || {})} />;

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        {data.state ? (
          <InstallationHealthFindingsContext.Provider value={data.state}>
            {tiles}
          </InstallationHealthFindingsContext.Provider>
        ) : (
          tiles
        )}
      </MemoryRouter>
    </I18nextProvider>,
  );

  await act(async () => {
    await Promise.resolve();
  });
}

function findingOf(
  id: string,
  level: InstallationHealthLevel,
): InstallationHealthFinding {
  return {
    id: id,
    level: level,
    title: id,
    words: id,
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: id,
    fixSentence: null,
  };
}

function tileOf(component: InstallationHealthComponent): HTMLElement {
  return screen.getByTestId(`health-tile-${component}`);
}

function statusOf(component: InstallationHealthComponent): HTMLElement {
  return within(tileOf(component)).getByTestId("health-tile-status");
}

function hrefOf(component: InstallationHealthComponent): string {
  return (RouteMap[HEALTH_TILES[component].page] as Route).toString();
}

afterEach(() => {
  cleanup();
});

describe("the parts' tiles", () => {
  test("eight tiles under Components, each a link to its page named as the side menu names it, with no control inside", async () => {
    await draw({ state: { kind: "answer", findings: [] } });

    const region: HTMLElement = screen.getByRole("region", {
      name: "Components",
    });
    const links: Array<HTMLElement> = within(region).getAllByRole("link");

    expect(
      links.map((link: HTMLElement): string | null => {
        return link.getAttribute("href");
      }),
    ).toEqual(INSTALLATION_HEALTH_COMPONENTS.map(hrefOf));
    expect(
      links.map((link: HTMLElement): string => {
        return link.textContent || "";
      }),
    ).toEqual([
      "ProcessesHealthy",
      "PostgreSQLHealthy",
      "ClickHouseHealthy",
      "ValkeyHealthy",
      "Background QueuesHealthy",
      "Global ProbesHealthy",
      "Network & domainsHealthy",
      "DeliveryHealthy",
    ]);
    expect(hrefOf(InstallationHealthComponent.Network)).toBe(
      "/admin/health/network",
    );

    for (const link of links) {
      expect(
        link.querySelectorAll("a, button, input, select, textarea"),
      ).toHaveLength(0);
    }
  });

  test("a server that runs without Valkey has no tile for it", async () => {
    await draw({
      state: { kind: "answer", findings: [], isWithoutValkey: true },
    });

    expect(
      screen.queryByTestId(`health-tile-${InstallationHealthComponent.Valkey}`),
    ).toBeNull();
    expect(screen.getAllByRole("link")).toHaveLength(7);
    expect(statusOf(InstallationHealthComponent.Postgres)).toHaveTextContent(
      "Healthy",
    );
  });

  test("a part's worst finding colours its tile, with how many, in the verdict's words", async () => {
    await draw({
      state: {
        kind: "answer",
        findings: [
          findingOf("valkey-evictions", InstallationHealthLevel.Fix),
          findingOf("valkey-memory", InstallationHealthLevel.Warn),
          findingOf("global-probe-behind", InstallationHealthLevel.Warn),
          findingOf("probe-clock-skew-5f1c", InstallationHealthLevel.Warn),
          findingOf("master-admin-without-2fa", InstallationHealthLevel.Warn),
          findingOf("update-available", InstallationHealthLevel.Info),
        ],
      },
    });

    expect(statusOf(InstallationHealthComponent.Valkey)).toHaveTextContent(
      "1 needs fixing",
    );
    expect(statusOf(InstallationHealthComponent.Valkey)).toHaveAttribute(
      "data-status",
      "needs-fixing",
    );
    expect(statusOf(InstallationHealthComponent.Valkey)).toHaveClass(
      "text-red-700",
    );
    expect(
      statusOf(InstallationHealthComponent.GlobalProbes),
    ).toHaveTextContent("2 to watch");
    expect(statusOf(InstallationHealthComponent.GlobalProbes)).toHaveClass(
      "text-amber-700",
    );

    // Two-factor authentication and an update are about no part.
    for (const component of [
      InstallationHealthComponent.Processes,
      InstallationHealthComponent.Postgres,
      InstallationHealthComponent.Delivery,
    ]) {
      expect(statusOf(component)).toHaveTextContent("Healthy");
      expect(statusOf(component)).toHaveClass("text-emerald-700");
    }
  });

  test("a part whose check could not run, with nothing found about it, is Not checked, in grey", async () => {
    await draw({
      state: {
        kind: "answer",
        findings: [
          findingOf("unchecked-clickhouse-disk", InstallationHealthLevel.Warn),
        ],
        unchecked: [InstallationHealthCheck.QueueWorkers],
      },
    });

    for (const component of [
      InstallationHealthComponent.Clickhouse,
      InstallationHealthComponent.BackgroundQueues,
    ]) {
      expect(statusOf(component)).toHaveTextContent("Not checked");
      expect(statusOf(component)).toHaveClass("text-gray-500");
    }

    expect(statusOf(InstallationHealthComponent.Postgres)).toHaveTextContent(
      "Healthy",
    );
  });

  test("while what needs attention is read, each tile waits for its status; when it could not be read, none is known", async () => {
    await draw({ state: { kind: "loading" } });

    expect(screen.getAllByTestId("health-tile-status-loading")).toHaveLength(8);
    expect(screen.queryByText("Healthy")).toBeNull();

    cleanup();
    await draw({ state: { kind: "failed" } });

    for (const component of INSTALLATION_HEALTH_COMPONENTS) {
      expect(statusOf(component)).toHaveTextContent("Not known");
    }
  });

  test("the Enterprise Edition's figures go under the status, Unreachable outranks what is found, and a figure on its way waits", async () => {
    await draw({
      state: {
        kind: "answer",
        findings: [findingOf("postgres", InstallationHealthLevel.Fix)],
      },
      props: {
        figures: {
          [InstallationHealthComponent.Valkey]: "Memory 900 MB / 1 GB",
          [InstallationHealthComponent.BackgroundQueues]: null,
        },
        unreachable: [InstallationHealthComponent.Postgres],
      },
    });

    expect(statusOf(InstallationHealthComponent.Postgres)).toHaveTextContent(
      "Unreachable",
    );
    expect(statusOf(InstallationHealthComponent.Postgres)).toHaveAttribute(
      "data-status",
      "unreachable",
    );
    expect(
      within(tileOf(InstallationHealthComponent.Valkey)).getByTestId(
        "health-tile-figure",
      ),
    ).toHaveTextContent("Memory 900 MB / 1 GB");
    expect(
      within(tileOf(InstallationHealthComponent.BackgroundQueues)).getByTestId(
        "health-tile-figure-loading",
      ),
    ).toBeInTheDocument();
    expect(
      within(tileOf(InstallationHealthComponent.Postgres)).queryByTestId(
        "health-tile-figure",
      ),
    ).toBeNull();
  });

  test("a part whose page draws only the Enterprise Edition's offer is a tile, not a link", async () => {
    await draw({
      state: { kind: "answer", findings: [] },
      props: { unlinked: [InstallationHealthComponent.Valkey] },
    });

    const valkey: HTMLElement = tileOf(InstallationHealthComponent.Valkey);

    expect(valkey.tagName).toBe("DIV");
    expect(valkey).toHaveTextContent("ValkeyHealthy");
    expect(
      document.querySelector(
        `a[href="${hrefOf(InstallationHealthComponent.Valkey)}"]`,
      ),
    ).toBeNull();
    expect(screen.getAllByRole("link")).toHaveLength(7);
  });

  test("in the reader's language", async () => {
    await draw({
      state: {
        kind: "answer",
        findings: [
          findingOf("valkey-evictions", InstallationHealthLevel.Fix),
          findingOf("valkey-memory", InstallationHealthLevel.Fix),
        ],
        unchecked: [InstallationHealthCheck.Queues],
      },
      locale: "de",
    });

    expect(
      screen.getByRole("region", { name: "Komponenten" }),
    ).toBeInTheDocument();
    expect(tileOf(InstallationHealthComponent.Valkey)).toHaveTextContent(
      "2 zu beheben",
    );
    expect(
      tileOf(InstallationHealthComponent.BackgroundQueues),
    ).toHaveTextContent("Nicht geprüft");
    expect(tileOf(InstallationHealthComponent.Postgres)).toHaveTextContent(
      "Fehlerfrei",
    );
  });
});

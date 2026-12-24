import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ADMIN DASHBOARD > SETTINGS > CONFIGURATION: STARTING VALUES (#20666).
 *
 * A setting that a page of the Admin Dashboard holds is only a starting
 * value. The page says until when: until that page is saved
 * (SERVER_PRODUCTS), or while the server is new (DISABLE_SIGNUP), and links
 * there for a change. Any other setting is changed with a restart.
 */

const mockFetch: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Configuration/ConfigurationApi",
  () => {
    return {
      __esModule: true,
      fetchConfiguration: (): unknown => {
        return mockFetch();
      },
    };
  },
);

import ConfigurationSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Configuration/ConfigurationSettings";
import {
  ConfigurationAnswer,
  ConfigurationRow,
} from "../../../Types/Configuration/ConfigurationAnswer";

const ENGLISH: Record<string, unknown> = JSON.parse(
  fs.readFileSync(
    path.join(
      __dirname,
      "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
    ),
    "utf8",
  ),
) as Record<string, unknown>;

const UNTIL_SAVED: string =
  "The value a new server starts with. Once its page is saved, the page holds the value it runs with.";
const READ_ONCE: string =
  "Read once, while the server is new. From then on, its page holds the value it runs with.";

const row: (extra: Partial<ConfigurationRow>) => ConfigurationRow = (
  extra: Partial<ConfigurationRow>,
): ConfigurationRow => {
  return {
    name: "LOG_LEVEL",
    group: "features",
    description: null,
    takes: "text",
    isSecret: false,
    value: "DEBUG",
    secretState: null,
    defaultValue: null,
    source: "environment",
    readFrom: null,
    warning: null,
    restart: "process",
    guide: null,
    page: null,
    isReadOnce: false,
    change: "LOG_LEVEL=DEBUG in config.env, then npm start",
    roles: [],
    ...extra,
  };
};

const renderPage: (rows: Array<ConfigurationRow>) => Promise<void> = async (
  rows: Array<ConfigurationRow>,
): Promise<void> => {
  const answer: ConfigurationAnswer = {
    installKind: "docker-compose",
    groups: [{ id: "features", title: "Features" }],
    settings: rows,
    copyAsConfigEnv: "",
    copyAsValuesYaml: "",
    hasRoles: true,
  };
  const instance: i18n = createInstance();

  mockFetch.mockResolvedValue(answer);
  await instance.init({
    lng: "en",
    resources: { en: { translation: ENGLISH } },
    interpolation: { escapeValue: false },
  });
  render(
    <I18nextProvider i18n={instance}>
      <ConfigurationSettings />
    </I18nextProvider>,
  );
  await screen.findByText(rows[0]!.name);
};

const rowOf: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return screen.getByText(name).closest("tr") as HTMLElement;
};

afterEach(() => {
  cleanup();
});

describe("Settings > Configuration: a starting value", () => {
  test("says until when it applies, and links to the page that holds the setting", async () => {
    await renderPage([
      row({
        name: "DISABLE_SIGNUP",
        value: "true",
        restart: "live",
        page: "/admin/settings/authentication",
        isReadOnce: true,
      }),
      row({
        name: "SERVER_PRODUCTS",
        value: "monitors",
        restart: "live",
        page: "/admin/settings/products",
      }),
      row({}),
    ]);

    const signUp: HTMLElement = rowOf("DISABLE_SIGNUP");
    const products: HTMLElement = rowOf("SERVER_PRODUCTS");
    const logLevel: HTMLElement = rowOf("LOG_LEVEL");

    expect(signUp).toHaveTextContent(READ_ONCE);
    expect(signUp).not.toHaveTextContent(UNTIL_SAVED);
    expect(signUp).not.toHaveTextContent("Needs npm start");
    expect(within(signUp).getByRole("link")).toHaveAttribute(
      "href",
      "/admin/settings/authentication",
    );

    expect(products).toHaveTextContent(UNTIL_SAVED);
    expect(products).not.toHaveTextContent(READ_ONCE);
    expect(within(products).getByRole("link")).toHaveAttribute(
      "href",
      "/admin/settings/products",
    );

    expect(logLevel).toHaveTextContent("Needs npm start");
    expect(logLevel).not.toHaveTextContent(READ_ONCE);
    expect(logLevel).not.toHaveTextContent(UNTIL_SAVED);
  });
});

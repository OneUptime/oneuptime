import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import NetworkTopology from "../../../Types/Monitor/SnmpMonitor/NetworkTopology";
import NetworkDeviceGraph from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkDeviceGraph";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * THE NETWORK MAP'S KEY, IN THE READER'S LANGUAGE (#21832).
 *
 * The key under the map says what each colour and line stands for. In German
 * it read "Status: Up" beside "Status: Ausgefallen", an English word for one
 * of two states, and on a Persian map the share a busy link is past stood in
 * Latin digits, "80", in a Persian sentence.
 */

const LANGUAGES: ReadonlyArray<string> = ["en", "de", "fa"];

const LATIN_LETTER_OR_DIGIT: RegExp = /[A-Za-z0-9]/;

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      LANGUAGES.map((language: string) => {
        return [language, { translation: readDashboardLocale(language) }];
      }),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterEach(async () => {
  cleanup();
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

async function drawKeyIn(language: string): Promise<Array<string>> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });

  render(
    <NetworkDeviceGraph
      topology={
        {
          nodes: [
            {
              id: "core-switch",
              name: "core-switch",
              isManaged: true,
              kind: "device",
              status: "up",
            },
          ],
          edges: [],
        } as unknown as NetworkTopology
      }
    />,
  );

  return within(screen.getByTestId("network-topology-legend"))
    .getAllByRole("listitem")
    .map((entry: HTMLElement): string => {
      return withoutIsolateMarks(entry.textContent || "").replace(
        /[\u00a0\u202f]/g,
        " ",
      );
    });
}

describe("the network map's key", () => {
  test("in English", async () => {
    const key: Array<string> = await drawKeyIn("en");

    expect(key.slice(0, 3)).toEqual([
      "Status: Up",
      "Status: Down",
      "Status: Unknown",
    ]);
    expect(key).toContain("Link: Busy (over 80%)");
  });

  test("in German, a device's three states in German", async () => {
    const key: Array<string> = await drawKeyIn("de");

    expect(key.slice(0, 3)).toEqual([
      "Status: Aktiv",
      "Status: Ausgefallen",
      "Status: Unbekannt",
    ]);
    expect(key).toContain("Link: Ausgelastet (über 80 %)");
  });

  test("in Persian, a busy link's share in Persian digits", async () => {
    const key: Array<string> = await drawKeyIn("fa");
    const busy: string | undefined = key.find((entry: string): boolean => {
      return entry.includes("پرترافیک");
    });

    expect(busy).toContain("۸۰٪");
    expect(busy).not.toMatch(LATIN_LETTER_OR_DIGIT);
  });
});

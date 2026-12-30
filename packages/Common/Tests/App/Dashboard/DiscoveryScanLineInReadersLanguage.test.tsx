import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import { act, cleanup, render, RenderResult } from "@testing-library/react";
import i18next from "i18next";
import React from "react";
import { initReactI18next } from "react-i18next";
import DiscoveryScanStatusMessage from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DiscoveryScanStatusMessage";
import { followLanguageForDates } from "../../../UI/Utils/DateDisplayLanguage";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * THE LINE UNDER A DISCOVERY SCAN, DRAWN IN THE READER'S LANGUAGE (#22199).
 *
 * The probe writes it in English, and the scan's page drew it so in every
 * language. What the page says for each sentence is held by
 * Tests/Utils/NetworkDiscovery/DiscoveryScanMessage.test.ts.
 */

const LINE: string =
  "Swept 15,360 hosts: 4,000 answered ICMP ping, 1,200 answered SNMP. Reverse DNS hit its 20m limit; 2 of 12 hosts not looked up.";

function draw(message: string): RenderResult {
  return render(
    <DiscoveryScanStatusMessage message={message} scanLabel="Office" />,
  );
}

function said(result: RenderResult): string {
  return withoutIsolateMarks(
    result.container.querySelector("p[id]")?.textContent || "",
  ).replace(/\s/g, " ");
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      ["de", "fa"].map((language: string) => {
        return [language, { translation: readDashboardLocale(language) }];
      }),
    ),
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
  followLanguageForDates(i18next);
});

afterEach(async () => {
  cleanup();
  await i18next.changeLanguage("en");
});

afterAll(async () => {
  await i18next.changeLanguage("en");
});

describe("the line under a discovery scan is in the reader's language (#22199)", () => {
  test("in English it is the line the probe wrote", () => {
    expect(said(draw(LINE))).toBe(LINE);
  });

  test("in German, with German numbers", async () => {
    await i18next.changeLanguage("de");

    expect(said(draw(LINE))).toBe(
      "Durchsuchte Hosts: 15.360. Antworten auf ICMP-Ping: 4.000. Antworten auf SNMP: 1.200. Reverse-DNS hat das Zeitlimit erreicht (20 Min.). Nicht nachgeschlagene Hosts: 2 von 12.",
    );
  });

  test("in Persian, with Persian digits", async () => {
    await i18next.changeLanguage("fa");

    expect(said(draw(LINE))).toBe(
      "میزبان‌های بررسی‌شده: ۱۵٬۳۶۰. پاسخ به پینگ ICMP: ۴٬۰۰۰. پاسخ به SNMP: ۱٬۲۰۰. DNS معکوس به سقف زمانی رسید (۲۰ دقیقه). میزبان‌هایی که نامشان جستجو نشد: ۲ از ۱۲.",
    );
  });

  test("a sentence the page does not know is drawn as it was written", async () => {
    await i18next.changeLanguage("de");

    expect(said(draw(`A newer probe says this. ${LINE}`))).toMatch(
      /^A newer probe says this\. Durchsuchte Hosts: 15\.360\. /,
    );
  });

  test("a change of language words the line on the page again", async () => {
    const result: RenderResult = draw(
      "Swept 254 hosts: 12 answered ICMP ping, 3 answered SNMP.",
    );

    await act(async () => {
      await i18next.changeLanguage("de");
    });

    expect(said(result)).toBe(
      "Durchsuchte Hosts: 254. Antworten auf ICMP-Ping: 12. Antworten auf SNMP: 3.",
    );
  });
});

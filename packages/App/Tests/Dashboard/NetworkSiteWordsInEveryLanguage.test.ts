import { TRANSLATED_LOCALES } from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  scanSourceRoots,
  SourceRoot,
} from "../../FeatureSet/Dashboard/scripts/i18n/ExtractStrings";
import {
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "Common/Tests/Helpers/DashboardLocales";
import { describe, expect, test } from "@jest/globals";
import path from "path";

/*
 * THE NETWORK MAP AND A SITE'S PAGES READ IN THE READER'S LANGUAGE (#22105).
 *
 * 200 of the 623 texts these pages draw were still in English in Italian,
 * Portuguese, Dutch, Danish, Norwegian, Swedish, Russian, Korean, both kinds
 * of Chinese and Hindi, 100 of them in French, 46 in German and 44 in
 * Spanish. An Italian map answered a search in English, and a site's
 * settings were half and half.
 *
 * Every text is found as `npm run i18n:extract` finds it, and is worded as
 * `npm run i18n:check` counts it: a value of its own, or English the language
 * keeps on purpose. A text added to these pages later is translated with it,
 * or fails here.
 */

const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";

// The records these pages list, create and delete: their names and columns.
const SITE_RECORDS: Array<string> = [
  "NetworkSite",
  "NetworkSiteAssignmentRule",
  "NetworkSiteLink",
  "NetworkSiteOwnerTeam",
  "NetworkSiteOwnerUser",
  "NetworkSiteStatusTimeline",
  "NetworkSiteType",
];

const SITE_ROOTS: Array<SourceRoot> = [
  { directory: `${DASHBOARD}/Components/NetworkSite`, kind: "ui" },
  { directory: `${DASHBOARD}/Pages/NetworkSite`, kind: "ui" },
  // What each (i) on a site's pages says.
  {
    directory: `${DASHBOARD}/Components/MetricDescriptions/NetworkSiteMetricDescriptions.ts`,
    kind: "ui",
  },
  {
    directory: `${DASHBOARD}/Components/Dashboard/Components/DashboardNetworkMapComponent.tsx`,
    kind: "ui",
  },
  // The device topology a site of the lowest level opens on the map.
  {
    directory: `${DASHBOARD}/Components/Topology/NetworkTopologyExplorer.tsx`,
    kind: "ui",
  },
  {
    directory: `${DASHBOARD}/Components/Topology/NetworkTopologyLiveView.tsx`,
    kind: "ui",
  },
  ...SITE_RECORDS.map((record: string): SourceRoot => {
    return {
      directory: `packages/Common/Models/DatabaseModels/${record}.ts`,
      kind: "models",
    };
  }),
];

interface SiteText {
  key: string;
  file: string;
}

// Every key these pages read: each text, and a plural's "one" form.
function readSiteTexts(): Array<SiteText> {
  const files: Map<string, string> = new Map<string, string>();

  for (const found of scanSourceRoots(SITE_ROOTS).strings) {
    if (found.nestedPath) {
      continue;
    }

    const keys: Array<string> = [found.text];

    if (found.pluralOne !== undefined) {
      keys.push(`${found.text}_one`);
    }

    for (const key of keys) {
      if (!files.has(key)) {
        files.set(key, path.basename(found.file));
      }
    }
  }

  return Array.from(files.entries()).map(
    ([key, file]: [string, string]): SiteText => {
      return { key, file };
    },
  );
}

const SITE_TEXTS: Array<SiteText> = readSiteTexts();

describe("the words of the Network Map and of a site's pages", () => {
  test("are found, each of them in en.json", () => {
    const keys: Set<string> = new Set<string>(
      SITE_TEXTS.map((text: SiteText): string => {
        return text.key;
      }),
    );

    expect(keys.size).toBeGreaterThan(600);

    for (const key of [
      "Nothing matching “{{searchText}}” at this level is down, and no unit beneath it is either. Switch back to All to see the map.",
      "Daily Uptime — Last {{count}} Days",
      "Daily Uptime — Last {{count}} Days_one",
      "Edit Health Rollup",
      "Network Site Links",
      "We couldn't load your network",
    ]) {
      expect(keys).toContain(key);
    }

    const english: Record<string, string> = readDashboardLocale("en");

    expect(
      SITE_TEXTS.filter((text: SiteText): boolean => {
        return english[text.key] === undefined;
      }),
    ).toEqual([]);
  });

  test.each(TRANSLATED_LOCALES)("%s words every one", (language: string) => {
    expect(
      SITE_TEXTS.filter((text: SiteText): boolean => {
        return !isWordedInDashboardLocale(text.key, language);
      }).map((text: SiteText): string => {
        return `${text.key} (${text.file})`;
      }),
    ).toEqual([]);
  });
});

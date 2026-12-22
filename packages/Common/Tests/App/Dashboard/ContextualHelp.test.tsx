import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as fs from "fs";
import * as path from "path";
import * as React from "react";
import { DOCS_URL } from "../../../UI/Config";
import Navigation from "../../../UI/Utils/Navigation";
import DocsNav, {
  NavGroup,
  NavLink,
} from "../../../../App/FeatureSet/Docs/Utils/Nav";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type LocaleData = Record<string, unknown>;

const readLocale: (code: string) => LocaleData = (code: string): LocaleData => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${code}.json`), "utf8"),
  ) as LocaleData;
};

const LOCALES: Record<string, LocaleData> = {
  en: readLocale("en"),
  de: readLocale("de"),
};

let language: string = "en";

function lookupNested(data: LocaleData, key: string): string | undefined {
  let cursor: unknown = data;
  for (const part of key.split(".")) {
    if (!cursor || typeof cursor !== "object") {
      return undefined;
    }
    cursor = (cursor as Record<string, unknown>)[part];
  }
  return typeof cursor === "string" ? cursor : undefined;
}

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          const locale: LocaleData = LOCALES[language]!;
          if (
            options &&
            typeof options === "object" &&
            (options as { keySeparator?: unknown }).keySeparator === false
          ) {
            const flat: unknown = locale[key];
            const template: string =
              typeof flat === "string"
                ? flat
                : (options as { defaultValue?: string }).defaultValue ?? key;

            return template.replace(
              /\{\{(\w+)\}\}/g,
              (match: string, name: string): string => {
                const value: unknown = (options as Record<string, unknown>)[
                  name
                ];
                return value !== undefined ? String(value) : match;
              },
            );
          }

          return (
            lookupNested(locale, key) ??
            (typeof locale[key] === "string"
              ? (locale[key] as string)
              : undefined) ??
            (typeof options === "string" ? options : key)
          );
        },
        i18n: { resolvedLanguage: language, language: language },
      };
    },
  };
});

import Help, {
  HELP_LEARN_GROUP_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Header/Help";
import {
  CONTEXTUAL_HELP_DOCS_BY_ROUTE,
  ContextualHelpDoc,
  getContextualHelpDoc,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Header/ContextualHelp";

const PROJECT_ID: string = "65f00000000000000000aaaa";
const DOCS: string = DOCS_URL.toString();

const setLocationPath: (pathname: string) => void = (
  pathname: string,
): void => {
  window.history.replaceState(null, "", pathname);
  Navigation.setLocation({
    pathname,
    search: "",
    hash: "",
    state: null,
    key: "contextual-help-test",
  });
};

beforeEach(() => {
  language = "en";
  setLocationPath("/");
});

afterEach(() => {
  cleanup();
  (Navigation as unknown as { location: unknown }).location = undefined;
  window.history.replaceState(null, "", "/");
});

describe("getContextualHelpDoc", () => {
  test.each([
    [
      `/dashboard/${PROJECT_ID}/monitors`,
      { productTitle: "Monitors", docsPage: "monitor/create-monitor" },
    ],
    [
      `/dashboard/${PROJECT_ID}/incidents/inc-123/postmortem`,
      { productTitle: "Incidents", docsPage: "incidents/index" },
    ],
    [
      `/dashboard/${PROJECT_ID}/alerts?state=active`,
      { productTitle: "Alerts", docsPage: "alerts/index" },
    ],
    [
      `/dashboard/${PROJECT_ID}/on-call-duty/schedules`,
      { productTitle: "On-Call", docsPage: "on-call/index" },
    ],
    [
      `/dashboard/${PROJECT_ID}/kubernetes/clusters/prod`,
      { productTitle: "Kubernetes", docsPage: "telemetry/kubernetes-agent" },
    ],
    [
      `/dashboard/${PROJECT_ID}/logs`,
      { productTitle: "Logs", docsPage: "telemetry/logs-explorer" },
    ],
    [
      `/dashboard/${PROJECT_ID}/traces/abc`,
      { productTitle: "Traces", docsPage: "telemetry/traces-explorer" },
    ],
    [
      `/dashboard/${PROJECT_ID}/runbooks`,
      { productTitle: "Runbooks", docsPage: "runbooks/index" },
    ],
    [
      `/dashboard/${PROJECT_ID}/workflows`,
      { productTitle: "Workflows", docsPage: "workflows/index" },
    ],
    [
      `/dashboard/${PROJECT_ID}/slos`,
      { productTitle: "SLOs", docsPage: "slo/introduction" },
    ],
  ])(
    "resolves %s to its contextual docs page",
    (pathname: string, expected: ContextualHelpDoc) => {
      expect(getContextualHelpDoc(pathname)).toEqual(expected);
    },
  );

  test.each([
    "/",
    `/dashboard/${PROJECT_ID}/home`,
    `/dashboard/${PROJECT_ID}/home/`,
    `/dashboard/${PROJECT_ID}/settings`,
    `/dashboard/${PROJECT_ID}/unknown-section`,
    "/accounts/login",
  ])("returns null for non-product route %s", (pathname: string) => {
    expect(getContextualHelpDoc(pathname)).toBeNull();
  });

  test("every mapped contextual docsPage exists in DocsNav", () => {
    const validDocsPaths: Set<string> = new Set(
      DocsNav.flatMap((group: NavGroup): Array<string> => {
        return group.links.map((link: NavLink): string => {
          return link.url.replace(/^\/docs\//, "");
        });
      }),
    );

    for (const [route, doc] of Object.entries(CONTEXTUAL_HELP_DOCS_BY_ROUTE)) {
      expect([route, doc.docsPage, validDocsPaths.has(doc.docsPage)]).toEqual([
        route,
        doc.docsPage,
        true,
      ]);
    }
  });
});

describe("route-aware Help menu", () => {
  test("surfaces Docs: Monitors first when on a Monitors route", () => {
    setLocationPath(`/dashboard/${PROJECT_ID}/monitors/mon-1`);

    render(<Help />);
    fireEvent.click(screen.getByRole("button", { name: "Help" }));

    const learn: HTMLElement = screen.getByTestId(HELP_LEARN_GROUP_TEST_ID);
    const items: Array<HTMLElement> = within(learn).getAllByRole("menuitem");

    expect(items[0]).toHaveTextContent("Docs: Monitors");
    expect(items[0]).toHaveAttribute(
      "href",
      `${DOCS}/en/monitor/create-monitor`,
    );
    expect(items[0]).toHaveAttribute("target", "_blank");
    expect(items[1]).toHaveTextContent("Quickstart");

    fireEvent.click(items[0]!);
    expect(screen.queryByTestId(HELP_LEARN_GROUP_TEST_ID)).toBeNull();
  });

  test("localizes the contextual docs entry and URL in German", () => {
    language = "de";
    setLocationPath(`/dashboard/${PROJECT_ID}/incidents/inc-1`);

    render(<Help />);
    fireEvent.click(screen.getByRole("button", { name: "Hilfe" }));

    const learn: HTMLElement = screen.getByTestId(HELP_LEARN_GROUP_TEST_ID);
    const firstItem: HTMLElement = within(learn).getAllByRole("menuitem")[0]!;
    const expectedTitle: string = (
      LOCALES["de"]!["Docs: {{page}}"] as string
    ).replace("{{page}}", LOCALES["de"]!["Incidents"] as string);

    expect(firstItem).toHaveTextContent(expectedTitle);
    expect(firstItem).toHaveAttribute("href", `${DOCS}/de/incidents/index`);
  });

  test("omits contextual docs on Home so Quickstart stays first", () => {
    setLocationPath(`/dashboard/${PROJECT_ID}/home`);

    render(<Help />);
    fireEvent.click(screen.getByRole("button", { name: "Help" }));

    const learn: HTMLElement = screen.getByTestId(HELP_LEARN_GROUP_TEST_ID);
    const titles: Array<string> = within(learn)
      .getAllByRole("menuitem")
      .map((item: HTMLElement): string => {
        return item.textContent || "";
      });

    expect(titles[0]).toBe("Quickstart");
    expect(
      titles.some((title: string) => {
        return title.startsWith("Docs:");
      }),
    ).toBe(false);
  });
});

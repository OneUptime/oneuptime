import ModelServiceHandler, {
  CountByGroupExample,
  getCountByGroupExample,
} from "../../../FeatureSet/APIReference/Service/Model";
import { makeT } from "../../../FeatureSet/APIReference/Utils/I18n";
import {
  MODEL_PAGE_DATA,
  PAGE_FIXTURES,
  PageFixture,
  countOccurrences,
  fixtureCodeExamples,
  renderPage,
} from "./ReferenceFixtures";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import {
  COUNT_BY_GROUP_ROUTE,
  readCountByGroupResult,
} from "Common/Types/Database/CountByGroup";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "Common/Types/Docs/DocsLanguage";
import { JSONObject } from "Common/Types/JSON";
import { getCountByGroupColumns } from "Common/Utils/DeveloperDocs/CountByGroupFacts";
import { CodeExamples } from "../../../FeatureSet/APIReference/Utils/CodeExampleGenerator";
import { describe, expect, it, jest } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A GROUPED COUNT ON A RESOURCE'S API REFERENCE PAGE (#12670).
 *
 * POST <path>/count-by-group (#12436) is drawn after the count, for every
 * resource the OpenAPI spec documents one of, from the same facts
 * (DeveloperDocs/CountByGroupFacts): the fields it may group by, a request
 * that groups by one, and the answer the API writes. A resource whose
 * service refuses it - alerts - draws none; incidents, whose service
 * narrows a grouped count as its count (#12442), draw it.
 */

jest.mock("../../../FeatureSet/APIReference/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(
    __dirname,
    "../../../FeatureSet/APIReference",
  );
  return {
    ViewsPath: nodePath.join(root, "views"),
    StaticPath: nodePath.join(root, "Static"),
    CodeExamplesPath: nodePath.join(root, "CodeExamples"),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    Host: "",
    HttpProtocol: "https://",
  };
});

const LOCALES_ROOT: string = path.resolve(
  __dirname,
  "../../../FeatureSet/APIReference/Locales",
);

const KEYS: Array<string> = [
  "countByGroupHeading",
  "countByGroupIntro",
  "groupByDescription",
  "countByGroupRequestTitle",
];

const MONITOR_GROUPED_COUNT: CountByGroupExample = {
  columns: ["currentMonitorStatusId", "disableActiveMonitoring"],
  groupBy: ["currentMonitorStatusId"],
  response: {
    groups: [
      { values: { currentMonitorStatusId: "status-a" }, count: 12 },
      { values: { currentMonitorStatusId: "status-b" }, count: 3 },
    ],
    hasMore: false,
  },
};

function withGroupedCount(): PageFixture {
  return {
    ...PAGE_FIXTURES["model"]!,
    pageData: {
      ...MODEL_PAGE_DATA,
      countByGroup: MONITOR_GROUPED_COUNT,
      codeExamples: {
        ...(MODEL_PAGE_DATA["codeExamples"] as Record<string, CodeExamples>),
        countByGroup: fixtureCodeExamples({
          query: {},
          groupBy: ["currentMonitorStatusId"],
        }),
      },
    },
  };
}

// The page data the page's service hands its view, for one page.
async function pageDataOf(page: string): Promise<Record<string, unknown>> {
  let locals: Record<string, unknown> = {};

  const req: ExpressRequest = {
    params: { lang: "en", page: page },
    originalUrl: `/reference/en/${page}`,
    headers: {},
  } as unknown as ExpressRequest;

  const res: unknown = {
    status: (): unknown => {
      return res;
    },
    render: (_view: string, renderLocals: Record<string, unknown>): void => {
      locals = renderLocals;
    },
  };

  await ModelServiceHandler.executeResponse(req, res as ExpressResponse);

  return (locals["pageData"] || {}) as Record<string, unknown>;
}

describe("a resource's page", () => {
  it("draws its grouped count after its count, with the route, the fields it groups by and an answer", async () => {
    const html: string = await renderPage(withGroupedCount());

    expect(countOccurrences(html, 'id="count-by-group"')).toBe(1);
    expect(html).toContain(">Count by group</h2>");
    expect(html).toContain(`/api/monitor${COUNT_BY_GROUP_ROUTE}`);
    expect(html).toContain('<code class="inline-code">groupBy</code>');
    expect(html).toContain(
      "These can be grouped by: currentMonitorStatusId, disableActiveMonitoring.",
    );
    expect(html).toContain("Count by Group Request");
    expect(html).toContain("&#34;hasMore&#34;: false");
    expect(html).toContain('href="#count-by-group"');

    // After the count, before the create.
    expect(html.indexOf('id="count-by-group"')).toBeGreaterThan(
      html.indexOf('id="count"'),
    );
    expect(html.indexOf('id="count-by-group"')).toBeLessThan(
      html.indexOf('id="create"'),
    );
  });

  it("draws none for a resource without one", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).not.toContain('id="count-by-group"');
    expect(html).not.toContain('href="#count-by-group"');
  });

  it("draws it in the reader's language", async () => {
    const html: string = await renderPage(withGroupedCount(), { lang: "de" });

    expect(html).toContain(">Anzahl nach Gruppe</h2>");
    expect(html).toContain(
      "Gruppieren lässt sich nach: currentMonitorStatusId, disableActiveMonitoring.",
    );
  });
});

describe("its words", () => {
  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "are written in %s, and name the answer's hasMore and the fields as the API writes them",
    (language: string) => {
      const locale: { pages: { model: Record<string, string> } } = JSON.parse(
        fs.readFileSync(path.join(LOCALES_ROOT, `${language}.json`), "utf8"),
      );
      const t: (key: string, values?: Record<string, string>) => string =
        makeT(language);

      for (const key of KEYS) {
        expect({
          language,
          key,
          written: typeof locale.pages.model[key],
        }).toEqual({ language, key, written: "string" });
        expect(t(`pages.model.${key}`)).not.toBe(`pages.model.${key}`);
      }

      expect([
        language,
        t("pages.model.countByGroupIntro", { title: "Monitors" }),
      ]).toEqual([language, expect.stringContaining("hasMore")]);
      expect([
        language,
        t("pages.model.countByGroupIntro", { title: "Monitors" }),
      ]).toEqual([language, expect.stringContaining("Monitors")]);
      expect([
        language,
        t("pages.model.groupByDescription", { fields: "monitorType" }),
      ]).toEqual([language, expect.stringContaining("monitorType")]);
    },
  );
});

describe("the page's service", () => {
  it("hands a resource's page the fields the spec documents, a request and the answer the API writes", async () => {
    const monitor: Record<string, unknown> = await pageDataOf(
      new Monitor().getAPIDocumentationPath(),
    );
    const groupedCount: CountByGroupExample = monitor[
      "countByGroup"
    ] as CountByGroupExample;
    const examples: Record<string, CodeExamples> = monitor[
      "codeExamples"
    ] as Record<string, CodeExamples>;

    expect(groupedCount.columns).toEqual(getCountByGroupColumns(new Monitor()));
    // A status before anything else.
    expect(groupedCount.groupBy).toEqual(["currentMonitorStatusId"]);
    expect(examples["countByGroup"]!.curl).toContain(
      `${String(monitor["apiPath"])}${COUNT_BY_GROUP_ROUTE}`,
    );
    expect(examples["countByGroup"]!.curl).toContain('"groupBy"');

    // An answer the dashboard's reader takes, the larger group first.
    expect(readCountByGroupResult(groupedCount.response)).toEqual({
      groups: [
        { values: { currentMonitorStatusId: expect.any(String) }, count: 12 },
        { values: { currentMonitorStatusId: expect.any(String) }, count: 3 },
      ],
      hasMore: false,
    });

    // Its service refuses a grouped count: the page draws none.
    const alert: Record<string, unknown> = await pageDataOf(
      new Alert().getAPIDocumentationPath(),
    );

    expect(alert["countByGroup"]).toBeNull();
    expect(
      (alert["codeExamples"] as Record<string, unknown>)["countByGroup"],
    ).toBeUndefined();

    // Its service narrows a grouped count as its count: the page draws it.
    const incident: Record<string, unknown> = await pageDataOf(
      new Incident().getAPIDocumentationPath(),
    );

    expect((incident["countByGroup"] as CountByGroupExample).columns).toEqual(
      getCountByGroupColumns(new Incident()),
    );
  }, 120000);

  it("makes the same example on every view", () => {
    const first: CountByGroupExample | null = getCountByGroupExample(
      new Monitor(),
      "monitor",
    );
    const second: CountByGroupExample | null = getCountByGroupExample(
      new Monitor(),
      "monitor",
    );

    expect(first).toEqual(second);
    expect(getCountByGroupExample(new Alert(), "alert")).toBeNull();
    expect(
      (
        (first!.response["groups"] as Array<JSONObject>)[0]![
          "values"
        ] as JSONObject
      )["currentMonitorStatusId"],
    ).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
    );
  });
});

import CodeExampleGenerator from "../../../FeatureSet/APIReference/Utils/CodeExampleGenerator";
import {
  formatExampleValueForColumn,
  generateExampleObjects,
} from "../../../FeatureSet/APIReference/Service/Model";
import { PAGE_FIXTURES, renderPage } from "./ReferenceFixtures";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { TableColumnMetadata } from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import Dictionary from "Common/Types/Dictionary";
import { ObjectType } from "Common/Types/JSON";
import Permission from "Common/Types/Permission";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

const REFERENCE_ROOT: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "FeatureSet",
  "APIReference",
);
const LOCALES_ROOT: string = path.join(REFERENCE_ROOT, "Locales");
const CODE_EXAMPLES_ROOT: string = path.join(REFERENCE_ROOT, "CodeExamples");

describe("API Reference quality regressions (#11689)", () => {
  it("contains zero blaming error copy across all 17 locale files", () => {
    const blamingPhrases: Array<RegExp> = [
      /mostly they will be yours/i,
      /99% of all reported errors/i,
      /a <em>you<\/em> problem/i,
      /user errors/i,
    ];

    for (const file of fs.readdirSync(LOCALES_ROOT)) {
      if (!file.endsWith(".json")) {
        continue;
      }

      const content: string = fs.readFileSync(
        path.join(LOCALES_ROOT, file),
        "utf8",
      );

      for (const pattern of blamingPhrases) {
        expect([file, pattern.test(content)]).toEqual([file, false]);
      }
    }
  });

  it("documents accurate status codes, refusalCode, 10,000 limit, and POST-only alternatives", async () => {
    const errorsHtml: string = await renderPage(PAGE_FIXTURES["errors"]!);

    for (const code of ["400", "402", "404", "413", "422", "429", "5xx"]) {
      expect(errorsHtml).toContain(`>${code}<`);
    }
    expect(errorsHtml).toContain("refusalCode");

    const enLocale: Record<
      string,
      Record<string, Record<string, string>>
    > = JSON.parse(
      fs.readFileSync(path.join(LOCALES_ROOT, "en.json"), "utf8"),
    ) as Record<string, Record<string, Record<string, string>>>;

    expect(enLocale["pages"]!["pagination"]!["limitDescription"]).toContain(
      "10,000",
    );
    expect(enLocale["pages"]!["model"]!["limitDescription"]).toContain(
      "10,000",
    );
    expect(
      enLocale["pages"]!["model"]!["alternativeMethodsBodyUpdate"],
    ).not.toContain("GET");
    expect(
      enLocale["pages"]!["model"]!["alternativeMethodsBodyDelete"],
    ).not.toContain("GET");
  });

  it("populates Pagination/Request.md and uses valid JSON and hex UUIDs in static examples", () => {
    const paginationRequest: string = fs.readFileSync(
      path.join(CODE_EXAMPLES_ROOT, "Pagination", "Request.md"),
      "utf8",
    );
    expect(paginationRequest.trim().length).toBeGreaterThan(20);
    expect(paginationRequest).toContain("ApiKey");
    expect(paginationRequest).toContain('"DESC"');

    const paginationResponse: string = fs.readFileSync(
      path.join(CODE_EXAMPLES_ROOT, "Pagination", "Response.md"),
      "utf8",
    );
    expect(() => {
      return JSON.parse(paginationResponse);
    }).not.toThrow();
    expect(paginationResponse).not.toMatch(/[g-z][0-9a-f]{7}-/i);

    const listResponse: string = fs.readFileSync(
      path.join(CODE_EXAMPLES_ROOT, "Model", "ListResponse.md"),
      "utf8",
    );
    expect(() => {
      return JSON.parse(listResponse);
    }).not.toThrow();
    expect(listResponse).not.toMatch(/p39d997a|l34e743e/i);

    for (const file of fs.readdirSync(
      path.join(CODE_EXAMPLES_ROOT, "DataTypes"),
    )) {
      if (!file.endsWith(".md")) {
        continue;
      }

      const content: string = fs.readFileSync(
        path.join(CODE_EXAMPLES_ROOT, "DataTypes", file),
        "utf8",
      );
      expect(() => {
        return JSON.parse(content);
      }).not.toThrow();
      expect(content).not.toContain("\\_type");
    }
  });

  it("renders pagination with singular /api/monitor/get-list and skip/limit anchor", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["pagination"]!);

    expect(html).toContain("/api/monitor/get-list?skip=0&amp;limit=3");
    expect(html).not.toContain("/api/monitors/get-list");
    expect(html).toContain('id="example-using-skip-limit"');
    expect(html).not.toContain('id="example-using-cursors"');
  });

  it("renders authentication with a valid POST curl example and configured host URL", async () => {
    const html: string = await renderPage({
      page: "authentication",
      slug: "authentication",
      pageData: { hostUrl: "https://status.acme.example" },
    });

    expect(html).toContain("-X POST");
    expect(html).toContain("https://status.acme.example/api/monitor/get-list");
    expect(html).toContain("Content-Type: application/json");
    expect(html).toContain("select");
  });

  it("renders model pages with resource-specific anchors rather than contact debris", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).toContain('id="the-monitor-model"');
    expect(html).toContain('id="list-all-monitor"');
    expect(html).not.toContain("the-contact-model");
    expect(html).not.toContain("list-all-contacts");
  });

  it("renders openapi page recommending scoped ?group= URLs", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["openapi"]!);

    expect(html).toContain("api/openapi/spec?group=core");
    expect(html).toContain("api/openapi/spec?group=incidents");
    expect(html).toContain("api/openapi/spec?group=monitors");
    expect(html).toContain("api/openapi/spec?group=telemetry");
  });

  it("emits DESC sort, _type envelopes, and every requiredOnCreate field in Model examples", () => {
    const columns: Dictionary<TableColumnMetadata> = {};
    const requiredKeys: Array<string> = [
      "reqA",
      "reqB",
      "reqC",
      "reqD",
      "reqE",
      "reqF",
    ];

    // Add 6 optional fields with examples first alphabetically so a naive cap would drop required fields.
    for (const key of ["aaaOpt1", "aaaOpt2", "aaaOpt3", "aaaOpt4", "aaaOpt5"]) {
      columns[key] = {
        title: key,
        description: key,
        type: TableColumnType.ShortText,
        example: "optional",
        required: false,
      };
      (columns[key] as unknown as Record<string, unknown>)["permissions"] = {
        create: [Permission.ProjectOwner],
        read: [Permission.ProjectOwner],
        update: [Permission.ProjectOwner],
      };
    }

    for (const key of requiredKeys) {
      columns[key] = {
        title: key,
        description: key,
        type:
          key === "reqA"
            ? TableColumnType.Date
            : key === "reqB"
              ? TableColumnType.Color
              : TableColumnType.ShortText,
        required: true,
      };
      (columns[key] as unknown as Record<string, unknown>)["permissions"] = {
        create: [Permission.ProjectOwner],
        read: [Permission.ProjectOwner],
        update: [Permission.ProjectOwner],
      };
    }

    const examples: ReturnType<typeof generateExampleObjects> =
      generateExampleObjects(
        columns,
        "550e8400-e29b-41d4-a716-446655440000",
        new Set<string>(requiredKeys),
      );

    expect(examples.simpleSortExample["createdAt"]).toBe(SortOrder.Descending);

    for (const key of requiredKeys) {
      expect(examples.simpleCreateExample).toHaveProperty(key);
    }

    expect(examples.simpleCreateExample["reqA"]).toEqual({
      _type: ObjectType.DateTime,
      value: "2024-01-15T10:30:00.000Z",
    });
    expect(examples.simpleCreateExample["reqB"]).toEqual({
      _type: ObjectType.Color,
      value: "#3498db",
    });
    expect(
      formatExampleValueForColumn(TableColumnType.Email, "ops@example.com"),
    ).toEqual({
      _type: ObjectType.Email,
      value: "ops@example.com",
    });
  });

  it("supports custom baseUrl in CodeExampleGenerator for self-hosted instances", () => {
    const snippets: ReturnType<typeof CodeExampleGenerator.generate> =
      CodeExampleGenerator.generate({
        method: "POST",
        endpoint: "/api/monitor/get-list",
        baseUrl: "https://oneuptime.internal.corp/",
      });

    expect(snippets.curl).toContain(
      "https://oneuptime.internal.corp/api/monitor/get-list",
    );
    expect(snippets.python).toContain(
      "https://oneuptime.internal.corp/api/monitor/get-list",
    );
    expect(snippets.ruby).toContain("uri.scheme == 'https'");
  });
});

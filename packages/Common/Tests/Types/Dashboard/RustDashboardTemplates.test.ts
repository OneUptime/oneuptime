import fs from "fs";
import path from "path";
import {
  DashboardTemplate,
  DashboardTemplates,
  DashboardTemplateType,
  getTemplateConfig,
} from "../../../Types/Dashboard/DashboardTemplates";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { JSONArray, JSONObject } from "../../../Types/JSON";

/*
 * The Rust server gives a dashboard that is made from a template its
 * widgets, out of a copy of the templates: it cannot run
 * DashboardTemplates.ts. This keeps the copy the same.
 * UPDATE_RUST_DASHBOARD_TEMPLATES=1 npx jest RustDashboardTemplates writes it.
 */

const RUST_TEMPLATES_FILE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-model-hooks/src/dashboard_templates.json",
);

const ID: RegExp =
  /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

/*
 * A template as it is stored, with {{id 1}}, {{id 2}} and so on where it
 * has made ids for its widgets and variables: new ones each time.
 */
const storedTemplate: (type: DashboardTemplateType) => JSONObject | null = (
  type: DashboardTemplateType,
): JSONObject | null => {
  const config: DashboardViewConfig | null = getTemplateConfig(type);

  if (!config) {
    return null;
  }

  const ids: Array<string> = [];

  return JSON.parse(
    JSON.stringify(config).replace(ID, (id: string): string => {
      if (!ids.includes(id)) {
        ids.push(id);
      }
      return `{{id ${ids.indexOf(id) + 1}}}`;
    }),
  ) as JSONObject;
};

// One line for each widget and each variable, so that a change reads as one.
const expectedFile: () => string = (): string => {
  const lines: (list: JSONArray) => string = (list: JSONArray): string => {
    return list
      .map((entry: unknown): string => {
        return `\n      ${JSON.stringify(entry)}`;
      })
      .join(",");
  };

  const templates: Array<string> = [];

  for (const template of DashboardTemplates as Array<DashboardTemplate>) {
    const stored: JSONObject | null = storedTemplate(template.type);

    if (!stored) {
      continue;
    }

    const { components, variables, ...rest } = stored;

    templates.push(
      `  ${JSON.stringify(template.type)}: {\n${[
        ...Object.keys(rest).map((key: string): string => {
          return `    ${JSON.stringify(key)}: ${JSON.stringify(rest[key])}`;
        }),
        `    "variables": [${lines((variables || []) as JSONArray)}\n    ]`,
        `    "components": [${lines((components || []) as JSONArray)}\n    ]`,
      ].join(",\n")}\n  }`,
    );
  }

  return `{\n${templates.join(",\n")}\n}\n`;
};

describe("the Rust server's copy of the dashboard templates", () => {
  test("rust/crates/ou-model-hooks/src/dashboard_templates.json is the templates", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_DASHBOARD_TEMPLATES"] === "1") {
      fs.writeFileSync(RUST_TEMPLATES_FILE, expected);
    }

    const actual: string = fs.existsSync(RUST_TEMPLATES_FILE)
      ? fs.readFileSync(RUST_TEMPLATES_FILE, "utf8")
      : "";

    // Written again with UPDATE_RUST_DASHBOARD_TEMPLATES=1 npx jest RustDashboardTemplates.
    expect(actual).toBe(expected);
  });

  test("it has every template there is, but the blank one", () => {
    const copied: JSONObject = JSON.parse(expectedFile());

    expect(Object.keys(copied).sort()).toEqual(
      Object.values(DashboardTemplateType)
        .filter((type: DashboardTemplateType): boolean => {
          return type !== DashboardTemplateType.Blank;
        })
        .sort(),
    );

    for (const template of Object.values(copied) as Array<JSONObject>) {
      expect((template["components"] as JSONArray).length).toBeGreaterThan(0);
    }
  });
});

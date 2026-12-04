/*
 * The services first, as a server loads them: Services/Index reaches every
 * table from inside the services' import cycle (see
 * TablesWholeAfterTheServicesLoad). This import stays first.
 */
import Services from "../../../Server/Services/Index";
import DatabaseService from "../../../Server/Services/DatabaseService";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Models from "../../../Models/DatabaseModels/Index";
import {
  COUNT_BY_GROUP_REFUSED_TABLES,
  getCountByGroupColumns,
} from "../../../Utils/DeveloperDocs/CountByGroupFacts";
import { beforeAll, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE SPEC AND THE API REFERENCE SAY OF A GROUPED COUNT IS WHAT THE
 * SERVICES DO (#12670).
 *
 * POST <path>/count-by-group is refused by a service that reads its records
 * through hooks of its own (DatabaseService.canCountByGroup), and groups
 * only on the columns its service allows (assertGroupableColumn). The spec
 * and the API reference load no service, so they read both from
 * DeveloperDocs/CountByGroupFacts. This loads every service, those
 * Services/Index leaves out too, and holds that file to them: the tables it
 * names as refusing are those whose services refuse, and every field it
 * documents for a resource is one the resource's service groups on.
 */

const SERVICES_FOLDER: string = path.resolve(
  __dirname,
  "../../../Server/Services",
);

// Every database service, by its model's table.
const servicesByTable: Map<string, Array<DatabaseService<any>>> = new Map();

beforeAll(() => {
  expect(Services.length).toBeGreaterThan(400);

  for (const file of fs.readdirSync(SERVICES_FOLDER).sort()) {
    if (!file.endsWith(".ts")) {
      continue;
    }

    const service: unknown = (
      jest.requireActual(path.join(SERVICES_FOLDER, file)) as {
        default?: unknown;
      }
    ).default;

    if (!(service instanceof DatabaseService)) {
      continue;
    }

    const table: string = service.getModel().tableName || "";
    servicesByTable.set(table, [
      ...(servicesByTable.get(table) || []),
      service,
    ]);
  }
}, 300000);

describe("the resources a grouped count refuses, as the spec and the API reference name them", () => {
  test("are those whose services read their records through hooks of their own a grouped count cannot follow, and no other", () => {
    const refusing: Array<string> = Array.from(servicesByTable.entries())
      .filter(([, services]: [string, Array<DatabaseService<any>>]) => {
        return services.some((service: DatabaseService<any>): boolean => {
          return !service.canCountByGroup();
        });
      })
      .map(([table]: [string, Array<DatabaseService<any>>]): string => {
        return table;
      })
      .sort();

    expect(refusing).toEqual([...COUNT_BY_GROUP_REFUSED_TABLES].sort());
    // Alerts among them, kept from some readers by their service's own reads.
    expect(refusing).toContain("Alert");
    /*
     * Not incidents or exception groups: their services narrow a grouped
     * count as their count (narrowGroupedCountQuery, #12442).
     */
    expect(refusing).not.toContain("Incident");
    expect(refusing).not.toContain("TelemetryException");
  });

  test("each has a service, so none is named for nothing", () => {
    for (const table of COUNT_BY_GROUP_REFUSED_TABLES) {
      expect([table, servicesByTable.has(table)]).toEqual([table, true]);
    }
  });
});

describe("the fields a resource's grouped count groups by, as the spec and the API reference list them", () => {
  test("are each one its service groups on", () => {
    const problems: Array<string> = [];
    let resources: number = 0;

    for (const modelType of Models) {
      const model: DatabaseBaseModel = new modelType();
      const columns: Array<string> = getCountByGroupColumns(model);

      if (columns.length === 0) {
        continue;
      }

      resources++;

      for (const service of servicesByTable.get(model.tableName || "") || []) {
        if (!service.canCountByGroup()) {
          problems.push(`${model.tableName}: its service refuses`);
        }

        for (const column of columns) {
          try {
            (
              service as unknown as {
                assertGroupableColumn: (column: string) => void;
              }
            ).assertGroupableColumn(column);
          } catch (error) {
            problems.push(
              `${model.tableName}.${column}: ${(error as Error).message}`,
            );
          }
        }
      }
    }

    expect(problems).toEqual([]);
    expect(resources).toBeGreaterThan(400);
  });
});

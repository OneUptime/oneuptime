import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { ReadableSpan } from "@opentelemetry/sdk-trace-base";
import fs from "fs";
import path from "path";

/*
 * A TRACED LIST CARRIES A FEW SPANS OF THE ORM, NOT ONE FOR EACH CHECK (#12197).
 *
 * A list the API serves (BaseAPI's get-list) is a findBy and a countBy. Each
 * ran some twenty permission checks that were each a span of their own -
 * TablePermission.getTablePermission alone twenty to thirty times,
 * PublicPermission.checkIfUserIsLoggedIn seven, the column, query, select,
 * tenant and record checks - almost all of it microseconds of work in
 * memory. With OneUptime's own traces exported, a traced list of labels
 * carried 73 spans of them, of monitors 84, of incidents 88: each an
 * allocation, a context switch and an export.
 *
 * Here the real DatabaseService and the real permission layer read a table
 * held in memory (useInMemoryTable), as a project member, inside a kept
 * trace. The list's spans are its read and its count, and the permission
 * check of each, under its read; the member reads what they read before;
 * a refusal is recorded on the check's span. And no permission check below
 * ModelPermission's entry points is decorated again.
 */

jest.mock("../../../Server/Utils/Logger");

// Spans are made only where telemetry is on, as on a server exporting them.
jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  return {
    ...actual,
    DisableTelemetry: false,
  };
});

import IncidentService from "../../../Server/Services/IncidentService";
import LabelService from "../../../Server/Services/LabelService";
import MonitorService from "../../../Server/Services/MonitorService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import Telemetry from "../../../Server/Utils/Telemetry";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  clearExportedSpans,
  getExportedSpans,
  inRequestSpan,
  startExportingSpans,
  stopExportingSpans,
} from "../../Helpers/ExportedSpans";
import { customDomainCaller } from "../API/CustomDomainCallers";
import {
  InMemoryTable,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";

const PROJECT_ID: ObjectID = new ObjectID(
  "12197000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12197000-0000-4000-8000-000000000002",
);

// inRequestSpan's own span: the request the list is read for.
const REQUEST_SPAN: string = "request";

const CHECK_SPAN: string = "ModelPermission.checkReadQueryPermission";

function member(
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  return {
    ...customDomainCaller({ permissions: permissions, projectId: PROJECT_ID }),
    ...ON_HIGHEST_PLAN,
  };
}

// The spans the list made, by name: not the request's own.
function spansOfTheList(): Array<string> {
  return getExportedSpans()
    .filter((span: ReadableSpan) => {
      return span.name !== REQUEST_SPAN;
    })
    .map((span: ReadableSpan) => {
      return span.name;
    })
    .sort();
}

interface ListCase {
  title: string;
  service: DatabaseService<BaseModel>;
  rows: Array<Record<string, unknown>>;
  select: Record<string, boolean>;
  read: string;
  // The spans of the service's own methods the list goes through, beside the ORM's.
  servicesOwn: Array<string>;
}

function rowsOf(
  prefix: string,
  column: string,
  values: [string, string, string],
  extra: Record<string, unknown> = {},
): Array<Record<string, unknown>> {
  return [
    {
      _id: `12197000-0000-4000-8000-0000000000${prefix}1`,
      projectId: PROJECT_ID.toString(),
      [column]: values[0],
      ...extra,
    },
    {
      _id: `12197000-0000-4000-8000-0000000000${prefix}2`,
      projectId: PROJECT_ID.toString(),
      [column]: values[1],
      ...extra,
    },
    {
      _id: `12197000-0000-4000-8000-0000000000${prefix}3`,
      projectId: OTHER_PROJECT_ID.toString(),
      [column]: values[2],
      ...extra,
    },
  ];
}

const CASES: Array<ListCase> = [
  {
    title: "the labels list",
    service: LabelService as unknown as DatabaseService<BaseModel>,
    rows: rowsOf("a", "name", ["Production", "Staging", "Another project's"]),
    select: { _id: true, name: true },
    read: "name",
    servicesOwn: [],
  },
  {
    title: "the monitors list",
    service: MonitorService as unknown as DatabaseService<BaseModel>,
    rows: rowsOf("b", "name", ["API", "Website", "Another project's"]),
    select: { _id: true, name: true },
    read: "name",
    servicesOwn: [],
  },
  {
    title: "the incidents list",
    service: IncidentService as unknown as DatabaseService<BaseModel>,
    rows: rowsOf(
      "c",
      "title",
      ["API is down", "Website is slow", "Another project's"],
      { isPrivate: false },
    ),
    select: { _id: true, title: true },
    read: "title",
    // IncidentService's own count and read hook, each a span as before.
    servicesOwn: ["Service.countBy", "Service.onBeforeFind"],
  },
];

// A list as the API reads it: its page and its count, at once.
async function list(
  service: DatabaseService<BaseModel>,
  select: Record<string, boolean>,
  props: DatabaseCommonInteractionProps,
): Promise<{ page: Array<BaseModel>; count: number }> {
  const [page, count]: [Array<BaseModel>, PositiveNumber] = await Promise.all([
    service.findBy({
      query: {},
      select: select as never,
      limit: 10,
      skip: 0,
      props: props,
    }),
    service.countBy({
      query: {},
      props: props,
    }),
  ]);

  return { page: page, count: count.toNumber() };
}

beforeAll(() => {
  startExportingSpans();
});

afterAll(() => {
  stopExportingSpans();
});

beforeEach(() => {
  clearExportedSpans();
  jest.spyOn(Telemetry, "isSpanExportEnabled").mockReturnValue(true);
  stubProjectDirectory({});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a list the API serves, traced", () => {
  for (const listCase of CASES) {
    test(`${listCase.title}: its read and its count, and the permission check of each - and the member reads their project's rows`, async () => {
      const table: InMemoryTable = useInMemoryTable(
        listCase.service,
        listCase.rows,
      );

      const result: { page: Array<BaseModel>; count: number } =
        await inRequestSpan(() => {
          return list(
            listCase.service,
            listCase.select,
            member([Permission.ProjectMember]),
          );
        });

      // What the member reads: their project's rows, as before.
      expect(
        result.page
          .map((row: BaseModel) => {
            return row.getColumnValue(listCase.read);
          })
          .sort(),
      ).toEqual(
        listCase.rows
          .filter((row: Record<string, unknown>) => {
            return row["projectId"] === PROJECT_ID.toString();
          })
          .map((row: Record<string, unknown>) => {
            return row[listCase.read];
          })
          .sort(),
      );
      expect(result.count).toBe(2);
      expect(table.repository.find).toHaveBeenCalledTimes(1);
      expect(table.repository.count).toHaveBeenCalledTimes(1);

      // The ORM's spans: four - the acceptance's most - and the service's own.
      expect(spansOfTheList()).toEqual(
        [
          "DatabaseService.countBy",
          "DatabaseService.findBy",
          CHECK_SPAN,
          CHECK_SPAN,
          ...listCase.servicesOwn,
        ].sort(),
      );

      // Each permission check is a child of a read: the trace says which read it held.
      const finished: Array<ReadableSpan> = getExportedSpans();
      const readIds: Array<string> = finished
        .filter((span: ReadableSpan) => {
          return (
            span.name.endsWith(".findBy") || span.name.endsWith(".countBy")
          );
        })
        .map((span: ReadableSpan) => {
          return span.spanContext().spanId;
        });
      const checks: Array<ReadableSpan> = finished.filter(
        (span: ReadableSpan) => {
          return span.name === CHECK_SPAN;
        },
      );

      expect(checks).toHaveLength(2);

      for (const check of checks) {
        expect(readIds).toContain(check.parentSpanContext?.spanId);
      }
    });
  }

  test("a read the member may not make is refused as before, and the refusal is recorded on the check's span", async () => {
    const table: InMemoryTable = useInMemoryTable(
      LabelService as unknown as DatabaseService<BaseModel>,
      CASES[0]!.rows,
    );

    let refusal: unknown = null;

    try {
      await inRequestSpan(() => {
        return list(
          LabelService as unknown as DatabaseService<BaseModel>,
          CASES[0]!.select,
          // Reads incidents, not labels.
          member([Permission.ReadProjectIncident]),
        );
      });
    } catch (error) {
      refusal = error;
    }

    expect(refusal).toBeInstanceOf(NotAuthorizedException);
    expect(table.repository.find).not.toHaveBeenCalled();
    expect(table.repository.count).not.toHaveBeenCalled();

    const checks: Array<ReadableSpan> = getExportedSpans().filter(
      (span: ReadableSpan) => {
        return span.name === CHECK_SPAN;
      },
    );

    expect(checks.length).toBeGreaterThan(0);

    for (const check of checks) {
      expect(
        check.events
          .filter((event: { name: string }) => {
            return event.name === "exception";
          })
          .map(
            (event: { attributes?: Record<string, unknown> | undefined }) => {
              return event.attributes?.["exception.message"];
            },
          ),
      ).toEqual([(refusal as Error).message]);
    }

    // Nothing below the check made a span to record it on.
    expect(
      spansOfTheList().filter((name: string) => {
        return name !== CHECK_SPAN && !name.startsWith("DatabaseService.");
      }),
    ).toEqual([]);
  });
});

describe("the permission layer's checks", () => {
  const PERMISSIONS_DIRECTORY: string = path.join(
    __dirname,
    "../../../Server/Types/Database/Permissions",
  );

  const ASYNC_METHOD: RegExp = /\basync\b/;

  test("are spans only at ModelPermission's asynchronous entry points (Index.ts)", () => {
    const decorated: Array<string> = [];

    for (const file of fs.readdirSync(PERMISSIONS_DIRECTORY).sort()) {
      if (!file.endsWith(".ts")) {
        continue;
      }

      const lines: Array<string> = fs
        .readFileSync(path.join(PERMISSIONS_DIRECTORY, file), "utf8")
        .split("\n");

      lines.forEach((line: string, index: number) => {
        if (!line.trim().startsWith("@CaptureSpan(")) {
          return;
        }

        const declaration: string =
          lines.slice(index + 1).find((next: string) => {
            const trimmed: string = next.trim();
            return (
              trimmed !== "" &&
              !trimmed.startsWith("//") &&
              !trimmed.startsWith("/*") &&
              !trimmed.startsWith("*")
            );
          }) || "";

        if (file === "Index.ts" && ASYNC_METHOD.test(declaration)) {
          return;
        }

        decorated.push(`${file}:${index + 1} ${declaration.trim()}`);
      });
    }

    /*
     * A check below ModelPermission's entry points runs in memory, many
     * times for every query: a span each filled every traced request with
     * dozens of them (#12197). What it refuses is recorded on the entry
     * point's span.
     */
    expect(decorated).toEqual([]);
  });
});

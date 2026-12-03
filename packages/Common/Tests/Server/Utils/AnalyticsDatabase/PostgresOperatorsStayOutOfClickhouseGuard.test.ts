import { listServerSourceFiles } from "../../../Helpers/ClickhouseAliasScan";
import {
  PostgresOperatorInRead,
  findPostgresOperatorsInClickhouseReads,
  listClickhouseServiceModules,
} from "../../../Helpers/PostgresOperatorScan";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * GUARD: A CLICKHOUSE READ IS NEVER HANDED ONE OF POSTGRES'S QUERY
 * OPERATORS (#12542).
 *
 * A security case's Impact read its records' changes from ClickHouse with
 * Postgres's QueryHelper.any, and every read failed - "TypeError: Cannot
 * convert a Symbol value to a string", logged - so every case said its
 * changes could not be read. A data alert's likely causes, and the context
 * its investigation is given, read the deploys of the services writing its
 * table the same way, and quietly had none. TypeScript let all three
 * through: Postgres's QueryHelper types what it returns as any, and both
 * kinds of service share one Query type.
 *
 * ClickHouse's compiler refuses a Postgres operator now, naming its column
 * (StatementGenerator's isPostgresQueryOperator), when the read is made.
 * So that none ships, this reads every server source file's syntax tree
 * (Helpers/PostgresOperatorScan) and fails on a ClickHouse service's
 * method handed one. ClickHouse's own are Includes, InBetween and the rest
 * of Types/BaseDatabase, or Server/Types/AnalyticsDatabase/QueryHelper.
 */

const SCANNED_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Server",
  "packages/Common/Utils",
  "packages/Common/Types",
  "packages/App/FeatureSet",
  "ee/Server",
];

const FRONTEND_FOLDERS: ReadonlySet<string> = new Set<string>([
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "Accounts",
  "PublicDashboard",
  "Docs",
  "Home",
  "Tests",
]);

const CLICKHOUSE_SERVICES: Set<string> = listClickhouseServiceModules();

function describeFound(found: PostgresOperatorInRead): string {
  return `${found.file}:${found.line} ${found.operator} -> ${found.read}${
    found.heldBy ? ` (held by ${found.heldBy})` : ""
  }`;
}

function scan(file: string, source: string): Array<string> {
  return findPostgresOperatorsInClickhouseReads(
    file,
    source,
    CLICKHOUSE_SERVICES,
  ).map(describeFound);
}

describe("the ClickHouse services", () => {
  test("are the services that extend AnalyticsDatabaseService, and no other", () => {
    for (const service of [
      "ChangeEventService",
      "LogService",
      "SpanService",
      "MetricService",
      "ExceptionInstanceService",
      "SecurityEventService",
      "MonitorLogService",
    ]) {
      expect(CLICKHOUSE_SERVICES).toContain(service);
    }

    for (const service of [
      "ServiceService",
      "ProjectService",
      "AlertService",
      "DataAssetUsageService",
    ]) {
      expect(CLICKHOUSE_SERVICES).not.toContain(service);
    }
  });
});

describe("the detector", () => {
  const IMPACT: string =
    "packages/Common/Server/Utils/SecurityCase/Context/SecurityCaseImpact.ts";
  const EXPLANATION: string =
    "packages/Common/Server/Utils/DataObservability/DataAlertExplanation.ts";
  // Where an example's imports resolve as they would in the server code.
  const EXAMPLE: string =
    "packages/Common/Server/Utils/DataObservability/Example.ts";

  test("finds the reads #12542 names, as they were written", () => {
    // SecurityCaseImpact's readChanges: the operator under a cast.
    const impact: string = `
      import ChangeEventService from "../../../Services/ChangeEventService";
      import QueryHelper from "../../../Types/Database/QueryHelper";

      const reads = await Promise.all([
        ChangeEventService.findBy({
          query: {
            projectId: data.projectId,
            time,
            primaryEntityId: QueryHelper.any(
              Array.from(keyOfId.keys()).map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
          } as never,
          select: select as never,
          limit: IMPACT_MAX_CHANGES_READ,
          skip: 0,
          props: data.props,
        }),
      ]);
    `;
    // DataAlertExplanation's readWriters: no cast at all; and DataAlertContext's, read beside it.
    const explanation: string = `
      import ChangeEventService from "../../Services/ChangeEventService";
      import QueryHelper from "../../Types/Database/QueryHelper";

      const changes: Array<ChangeEvent> =
        serviceIds.length > 0
          ? await orNothing(
              ChangeEventService.findBy({
                query: {
                  projectId,
                  time: new InBetween(windowStart, windowEnd),
                  primaryEntityId: QueryHelper.any(serviceIds),
                },
                select: { title: true, primaryEntityId: true, time: true },
                props: { isRoot: true },
              }),
              [] as Array<ChangeEvent>,
            )
          : [];
    `;

    expect(scan(IMPACT, impact)).toEqual([
      `${IMPACT}:10 QueryHelper.any -> ChangeEventService.findBy`,
    ]);
    expect(scan(EXPLANATION, explanation)).toEqual([
      `${EXPLANATION}:12 QueryHelper.any -> ChangeEventService.findBy`,
    ]);
  });

  test("finds one held by a variable the read names: declared with it, given it, or read from it", () => {
    const source: string = `
      import LogService from "../../Services/LogService";
      import SpanService from "../../Services/SpanService";
      import MetricService from "../../Services/MetricService";
      import PgHelper from "../../Types/Database/QueryHelper";

      async function read(): Promise<void> {
        const query = { projectId, serviceId: PgHelper.any(serviceIds) };
        await LogService.findBy({ query, limit: 10, skip: 0, props });

        const spans: Query<Span> = { projectId };
        if (since) {
          spans.startTime = PgHelper.greaterThan(since);
        }
        await SpanService.countBy({ query: spans, props });

        const data = { query: { name: PgHelper.notNull() } };
        await MetricService.findBy({ query: { ...data.query, projectId }, props });
      }
    `;

    expect(scan(EXAMPLE, source)).toEqual([
      `${EXAMPLE}:8 PgHelper.any -> LogService.findBy (held by query)`,
      `${EXAMPLE}:13 PgHelper.greaterThan -> SpanService.countBy (held by spans)`,
      `${EXAMPLE}:17 PgHelper.notNull -> MetricService.findBy (held by data)`,
    ]);
  });

  test("finds typeorm's operators, an App feature's reads, and a ClickHouse service's reads of its own", () => {
    const feature: string = `
      import { In as TypeormIn, Not } from "typeorm";
      import ChangeEventService from "Common/Server/Services/ChangeEventService";

      await ChangeEventService.deleteBy({
        query: { projectId, eventType: TypeormIn(types), title: Not("") },
        props,
      });
    `;
    const service: string = `
      import AnalyticsDatabaseService from "./AnalyticsDatabaseService";
      import QueryHelper from "../Types/Database/QueryHelper";

      export class ChangeEventService extends AnalyticsDatabaseService<ChangeEvent> {
        public async lastOf(id: ObjectID): Promise<ChangeEvent | null> {
          return this.findOneBy({ query: { primaryEntityId: QueryHelper.equalTo(id.toString()) }, props });
        }
      }
    `;

    expect(
      scan("packages/App/FeatureSet/Changes/Utils/Example.ts", feature),
    ).toEqual([
      "packages/App/FeatureSet/Changes/Utils/Example.ts:6 typeorm.In -> ChangeEventService.deleteBy",
      "packages/App/FeatureSet/Changes/Utils/Example.ts:6 typeorm.Not -> ChangeEventService.deleteBy",
    ]);
    expect(
      scan("packages/Common/Server/Services/ChangeEventService.ts", service),
    ).toEqual([
      "packages/Common/Server/Services/ChangeEventService.ts:7 QueryHelper.equalTo -> this.findOneBy",
    ]);
  });

  test("leaves alone ClickHouse's operators, and Postgres's in Postgres's reads beside a ClickHouse read", () => {
    const source: string = `
      import ChangeEventService from "../../Services/ChangeEventService";
      import ServiceService from "../../Services/ServiceService";
      import QueryHelper from "../../Types/Database/QueryHelper";
      import AnalyticsQueryHelper from "../../Types/AnalyticsDatabase/QueryHelper";
      import Includes from "../../../Types/BaseDatabase/Includes";

      async function read(): Promise<void> {
        // A Postgres read's rows, handed to a ClickHouse read.
        const services = await ServiceService.findBy({
          query: { _id: QueryHelper.any(ids) },
          props,
        });
        await ChangeEventService.findBy({
          query: {
            primaryEntityId: new Includes(services.map((s) => s.id!)),
            eventType: AnalyticsQueryHelper.any(types),
          },
          props,
        });

        // A query of the same name in another block.
        if (owned) {
          const query = { _id: QueryHelper.any(ids) };
          await ServiceService.findBy({ query, props });
        } else {
          const query = { primaryEntityId: new Includes(ids) };
          await ChangeEventService.findBy({ query, props });
        }
      }
    `;
    const postgresService: string = `
      import DatabaseService from "./DatabaseService";
      import QueryHelper from "../Types/Database/QueryHelper";

      export class ServiceService extends DatabaseService<Service> {
        public async named(names: Array<string>): Promise<Array<Service>> {
          return this.findBy({ query: { name: QueryHelper.any(names) }, props });
        }
      }
    `;

    expect(scan(EXAMPLE, source)).toEqual([]);
    expect(
      scan(
        "packages/Common/Server/Services/ServiceService.ts",
        postgresService,
      ),
    ).toEqual([]);

    // The same reads, each given a Postgres operator in place of ClickHouse's, are found.
    expect(
      scan(
        EXAMPLE,
        source
          .replace("AnalyticsQueryHelper.any(types)", "QueryHelper.any(types)")
          .replace(
            "{ primaryEntityId: new Includes(ids) }",
            "{ primaryEntityId: QueryHelper.any(ids) }",
          ),
      ),
    ).toEqual([
      `${EXAMPLE}:17 QueryHelper.any -> ChangeEventService.findBy`,
      `${EXAMPLE}:27 QueryHelper.any -> ChangeEventService.findBy (held by query)`,
    ]);
  });
});

describe("the server code", () => {
  const files: Array<string> = listServerSourceFiles(
    SCANNED_ROOTS,
    FRONTEND_FOLDERS,
  );

  test("hands no ClickHouse read a Postgres operator", () => {
    expect(files.length).toBeGreaterThan(1000);
    expect(files).toContain(
      "packages/Common/Server/Utils/SecurityCase/Context/SecurityCaseImpact.ts",
    );

    expect(
      files.flatMap((file: string): Array<string> => {
        return scan(
          file,
          fs.readFileSync(path.join(REPOSITORY_DIRECTORY, file), "utf8"),
        );
      }),
    ).toEqual([]);
  });
});

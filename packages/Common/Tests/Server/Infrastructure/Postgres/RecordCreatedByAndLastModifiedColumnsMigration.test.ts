import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { getMetadataArgsStorage, QueryRunner } from "typeorm";
import { TableMetadataArgs } from "typeorm/metadata-args/TableMetadataArgs";
import AllModelTypes from "../../../../Models/DatabaseModels/Index";
import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddGuidedSetupRun1809187025300 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809187025300-AddGuidedSetupRun";
import {
  AddRecordCreatedByAndLastModifiedColumns1809187400000,
  getAddRecordActorColumnsStatement,
  getDropRecordActorColumnsStatement,
  RECORD_ACTOR_COLUMN_DEFINITIONS,
  RECORD_ACTOR_TABLES,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809187400000-AddRecordCreatedByAndLastModifiedColumns";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import {
  LAST_MODIFIED_BY_USER_COLUMN,
  RECORD_ACTOR_COLUMNS,
} from "../../../../Types/Database/RecordActor";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * WHAT CREATED EACH RECORD AND WHO LAST MODIFIED IT, ON EVERY TABLE (#10290).
 *
 * Six nullable columns on every model's table, as the generator wrote them
 * (the drift check reads the schema they leave, against the models), each
 * table altered on its own outside a transaction so no table is held while
 * another waits, and safe to run again after a stop part way: these pin
 * that shape, and its place in the migrations.
 */

type Recorded = {
  runner: QueryRunner;
  statements: Array<string>;
  lookups: Array<{ statement: string; parameters: Array<unknown> }>;
};

/*
 * A query runner that records each statement, and answers the lookup of the
 * tables that have every column already with `altered`.
 */
function recordQueries(altered: Array<string> = []): Recorded {
  const statements: Array<string> = [];
  const lookups: Array<{ statement: string; parameters: Array<unknown> }> = [];

  return {
    statements,
    lookups,
    runner: {
      query: async (
        statement: string,
        parameters?: Array<unknown>,
      ): Promise<unknown> => {
        if (statement.includes('"information_schema"."columns"')) {
          lookups.push({ statement, parameters: parameters || [] });
          return altered.map((table: string): { table_name: string } => {
            return { table_name: table };
          });
        }

        statements.push(statement);
        return [];
      },
    } as unknown as QueryRunner,
  };
}

/*
 * Every model's table, by the name TypeORM gives it - the entity's own name,
 * which a few models spell otherwise in their table metadata ("Reseller
 * Plan" is the ResellerPlan table).
 */
const MODEL_TYPES: Set<unknown> = new Set<unknown>(AllModelTypes);

const MODEL_TABLES: Array<string> = getMetadataArgsStorage()
  .tables.filter((table: TableMetadataArgs): boolean => {
    return MODEL_TYPES.has(table.target);
  })
  .map((table: TableMetadataArgs): string => {
    return table.name || (table.target as { name: string }).name || "";
  })
  .filter((table: string): boolean => {
    return table.length > 0;
  });

/*
 * The tables made after this migration, each by a migration of its own
 * that makes it with the six columns (its CREATE TABLE, as the generator
 * writes it for the base model): this one alters only the tables there
 * were, and one it named that did not exist yet would fail it.
 */
const MADE_WITH_THE_COLUMNS: ReadonlyArray<{
  table: string;
  migration: string;
}> = [
  // The cloud WAFs that enforce a project's blocklist (#10344).
  {
    table: "SecurityBlockCloudWaf",
    migration: "1809187430000-AddSecurityBlockCloudWaf.ts",
  },
  // A firewall's blocklist feeds and the log of their fetches (#10345).
  {
    table: "SecurityBlocklistFeed",
    migration: "1809187440000-AddSecurityBlocklistFeeds.ts",
  },
  {
    table: "SecurityBlocklistFeedFetch",
    migration: "1809187440000-AddSecurityBlocklistFeeds.ts",
  },
  // What OneUptime AI did on a case it works, one action each (#10352).
  {
    table: "SecurityCaseAiAction",
    migration: "1809187452000-AddSecurityCaseAiResponse.ts",
  },
  // The issues one mistake made, as one group (#10370).
  {
    table: "DataSecurityIssueGroup",
    migration: "1809187470370-AddDataSecurityIssueGroups.ts",
  },
  // Automatic response's policies, and what each did (#10350).
  {
    table: "SecurityAutomaticResponsePolicy",
    migration: "1809187500000-AddSecurityAutomaticResponse.ts",
  },
  {
    table: "SecurityAutomaticResponseAction",
    migration: "1809187500000-AddSecurityAutomaticResponse.ts",
  },
  {
    table: "SecurityCasePullRequest",
    migration: "1809187560604-AddSecurityCasePullRequest.ts",
  },
  {
    table: "DataSecurityIssuePullRequest",
    migration: "1809187660831-AddDataSecurityIssuePullRequest.ts",
  },
  // A request to erase one person from Security Events' user vault (#10908).
  {
    table: "SecurityUserErasureRequest",
    migration: "1809187650908-AddSecurityUserErasureRequest.ts",
  },
  // Cloud cost views, the groups they make and their line items (#11006).
  ...["CloudCostView", "CloudCostGroup", "CloudCostLineItem"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809187711006-AddCloudCostViewsGroupsAndLineItems.ts",
      };
    },
  ),
  // Required cloud tags, their findings, daily coverage and settings (#11012).
  ...[
    "CloudRequiredTag",
    "CloudTagFinding",
    "CloudTagCoverageDay",
    "CloudTagSetting",
  ].map((table: string): { table: string; migration: string } => {
    return { table, migration: "1809187711012-AddCloudRequiredTags.ts" };
  }),
  // XCP-ng pools, their resources, feed and label and owner rules (#10995).
  ...[
    "XcpNgPool",
    "XcpNgResource",
    "XcpNgPoolFeed",
    "XcpNgPoolLabelRule",
    "XcpNgPoolOwnerRule",
    "XcpNgPoolOwnerTeam",
    "XcpNgPoolOwnerUser",
  ].map((table: string): { table: string; migration: string } => {
    return { table, migration: "1809187720000-AddXcpNgPoolTables.ts" };
  }),
  // Acting on cloud savings, and off-hours schedules (#11010).
  ...["CloudSavingsAction", "CloudOffHoursSchedule"].map(
    (table: string): { table: string; migration: string } => {
      return { table, migration: "1809187721010-AddCloudSavingsActions.ts" };
    },
  ),
  // A project's cloud commitments and cost settings (#11007, #11011).
  ...["CloudCommitment", "CloudCostSetting"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809187721011-AddCloudCostBasesAndCommitments.ts",
      };
    },
  ),
  // XCP-ng connections and their tests, read by a probe (#10996, #10999).
  ...["XcpNgConnection", "XcpNgConnectionTest"].map(
    (table: string): { table: string; migration: string } => {
      return { table, migration: "1809187730000-AddXcpNgConnections.ts" };
    },
  ),
  // Scheduled cloud cost reports (#11009).
  {
    table: "CloudCostReport",
    migration: "1809187761009-AddCloudCostReports.ts",
  },
  // Storage array connections (a PowerMax's Unisphere) and their tests, read by a probe (#11004).
  ...["StorageArrayConnection", "StorageArrayConnectionTest"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809187781104-AddStorageArrayConnections.ts",
      };
    },
  ),
  // An external MCP server's tools a Project Admin marked read-only (#11081).
  {
    table: "ExternalMcpToolReadOnlyMark",
    migration: "1809187791081-AddExternalMcpToolReadOnlyMarks.ts",
  },
  // Each project's share of a global probe's refused SNMPv3 traps (#11173).
  {
    table: "GlobalProbeSnmpTrapReport",
    migration:
      "1809187791201-AddGlobalProbeSnmpTrapReportsAndDeviceEngineIds.ts",
  },
  // A change of many monitors' template, and how far it got (#11260, #11266).
  {
    table: "MonitorTemplateChange",
    migration:
      "1809187801260-AddMonitorTemplateChangesAndCreatedFromTemplate.ts",
  },
  // A project's VMware health rules (#11157).
  {
    table: "VMwareHealthSetting",
    migration: "1809187811157-AddVMwareHealthSettingsAndSwapRates.ts",
  },
  // Which records show each private inline image (#11478).
  {
    table: "ShownImage",
    migration: "1809187821478-AddShownImages.ts",
  },
  // Form submission followers and conversation messages (#11533).
  ...["FormSubmissionFollower", "FormSubmissionMessage"].map(
    (table: string): { table: string; migration: string } => {
      return { table, migration: "1809188000000-AddFormFollowUps.ts" };
    },
  ),
  // A vCenter's, a cluster's, an ESXi host's or a VM's own health rules (#11469).
  {
    table: "VMwareHealthRuleOverride",
    migration:
      "1809188031469-AddVMwareHealthRuleOverridesAndEvaluationPeriods.ts",
  },
  // Service catalog custom field definitions (#11677).
  {
    table: "ServiceCustomField",
    migration: "1809188140000-AddServiceCatalogMetadataAndCustomFields.ts",
  },
  // Telemetry OneUptime accepted and could not store (2026-11-27).
  {
    table: "InstanceIngestLossPeriod",
    migration: "1809188160000-AddInstanceIngestLossPeriod.ts",
  },
  // Collaborative postmortems — comments, live document and version history (#12110).
  ...[
    "IncidentPostmortemComment",
    "IncidentPostmortemDocument",
    "IncidentPostmortemVersion",
  ].map((table: string): { table: string; migration: string } => {
    return {
      table,
      migration: "1809188420000-AddCollaborativePostmortems.ts",
    };
  }),
  // The edits of a postmortem's live document, kept as they are made (#12174).
  {
    table: "IncidentPostmortemDocumentEdit",
    migration: "1809188570000-AddIncidentPostmortemDocumentEditLog.ts",
  },
  // A source map's JSON, kept once for its service and compressed (#12293).
  {
    table: "TelemetrySourceMapContent",
    migration: "1809188900000-AddTelemetrySourceMapContent.ts",
  },
  // When each blocklist destination was last read back (#12499).
  {
    table: "SecurityBlockDestinationConfirmation",
    migration: "1809188930000-AddSecurityBlockDestinationConfirmation.ts",
  },
  // A project's holiday calendars and the holidays in them (#12639).
  ...["HolidayCalendar", "Holiday"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809189480000-AddHolidayCalendars.ts",
      };
    },
  ),
  // How close the server was to each of its limits, an hour at a time (#12799).
  {
    table: "InstanceCapacitySample",
    migration: "1809203010000-AddInstanceCapacitySamples.ts",
  },
  // OneUptime Health's record of what needed attention, and when (#12786).
  ...["InstanceHealthFindingPeriod", "InstanceHealthCheckRun"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809210000000-AddInstanceHealthFindingHistory.ts",
      };
    },
  ),
  // And of what changed on the server beside it (#12800).
  {
    table: "InstanceChangeEvent",
    migration: "1809210010000-AddInstanceChangeEvent.ts",
  },
  // The browser push keys an installation makes for itself (#12843).
  {
    table: "InstanceVapidKey",
    migration: "1809244000000-AddInstanceVapidKey.ts",
  },
  // Which ENCRYPTION_SECRET the database was encrypted with (#12874).
  {
    table: "InstanceEncryptionKeyCheck",
    migration: "1809260000000-AddInstanceEncryptionKeyCheck.ts",
  },
  // The credentials still to hash again since ENCRYPTION_SECRET was rotated (#12875).
  {
    table: "EncryptionSecretPendingRehash",
    migration: "1809260010000-AddEncryptionSecretRotation.ts",
  },
  // The runs of the migrations, read during an upgrade (#12883).
  {
    table: "MigrationRun",
    migration: "1809270000000-AddMigrationRun.ts",
  },
  // What each ClickHouse schema sync could not do (#12891).
  {
    table: "ClickhouseSchemaSync",
    migration: "1809270010000-AddClickhouseSchemaSync.ts",
  },
  // The rules that add monitor groups to a status page (#13167).
  {
    table: "StatusPageMonitorGroupRule",
    migration: "1809345000000-AddStatusPageMonitorGroupRule.ts",
  },
  // Agentless host credential profiles and connection tests (#13569).
  {
    table: "HostCredentialProfile",
    migration: "1809350000000-AddAgentlessHostCollection.ts",
  },
  {
    table: "HostConnectionTest",
    migration: "1809350000000-AddAgentlessHostCollection.ts",
  },
  /*
   * The links to an Enterprise license's page, and what its customer was
   * sent and did (#13779).
   */
  ...["EnterpriseLicenseAccessLink", "EnterpriseLicenseActivity"].map(
    (table: string): { table: string; migration: string } => {
      return {
        table,
        migration: "1809353779000-AddEnterpriseLicenseCustomerAccess.ts",
      };
    },
  ),
];

const MIGRATIONS_FOLDER: string = path.resolve(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

// The column as the generator writes a base model column of this type.
const POSTGRES_TYPE_OF: Partial<Record<TableColumnType, string>> = {
  [TableColumnType.ShortText]: `character varying(${ColumnLength.ShortText})`,
  [TableColumnType.ObjectID]: "uuid",
  [TableColumnType.Date]: "TIMESTAMP WITH TIME ZONE",
};

describe("which tables and columns", () => {
  test("every model's table, each once - but those made after it, with the columns", () => {
    const madeAfter: Array<string> = MADE_WITH_THE_COLUMNS.map(
      (made: { table: string }): string => {
        return made.table;
      },
    );

    expect(RECORD_ACTOR_TABLES.length).toBe(
      MODEL_TABLES.length - madeAfter.length,
    );
    expect(new Set(RECORD_ACTOR_TABLES).size).toBe(RECORD_ACTOR_TABLES.length);
    expect([...RECORD_ACTOR_TABLES, ...madeAfter].sort()).toEqual(
      [...MODEL_TABLES].sort(),
    );
  });

  test("a table made after it is made with the six columns, by a migration registered after it", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    for (const made of MADE_WITH_THE_COLUMNS) {
      const source: string = fs.readFileSync(
        path.join(MIGRATIONS_FOLDER, made.migration),
        "utf8",
      );
      const createTable: string =
        source.split("\n").find((line: string): boolean => {
          return line.includes(`CREATE TABLE "${made.table}"`);
        }) || "";

      for (const column of RECORD_ACTOR_COLUMN_DEFINITIONS) {
        expect({
          table: made.table,
          column: column.name,
          made: createTable.includes(`"${column.name}" ${column.definition}`),
        }).toEqual({ table: made.table, column: column.name, made: true });
      }

      const className: string = `${made.migration
        .replace(/^\d+-/, "")
        .replace(/\.ts$/, "")}${made.migration.split("-")[0]}`;

      expect(names.indexOf(className)).toBeGreaterThan(
        names.indexOf("AddRecordCreatedByAndLastModifiedColumns1809187400000"),
      );
    }
  });

  test("the base model's six columns, as each is declared", () => {
    const model: DatabaseBaseModel = new DatabaseBaseModel();

    // The relation shares its id column, which the migration adds.
    const stored: Array<string> = RECORD_ACTOR_COLUMNS.filter(
      (column: string): boolean => {
        return column !== LAST_MODIFIED_BY_USER_COLUMN;
      },
    );

    expect(
      RECORD_ACTOR_COLUMN_DEFINITIONS.map(
        (definition: { name: string }): string => {
          return definition.name;
        },
      ),
    ).toEqual(stored);

    for (const definition of RECORD_ACTOR_COLUMN_DEFINITIONS) {
      const type: TableColumnType = model.getTableColumnMetadata(
        definition.name,
      ).type;

      expect({
        column: definition.name,
        definition: definition.definition,
      }).toEqual({
        column: definition.name,
        definition: POSTGRES_TYPE_OF[type],
      });
    }
  });

  test("nullable, with no default, index or key: a change of each table's catalog entry", () => {
    for (const table of RECORD_ACTOR_TABLES) {
      expect(getAddRecordActorColumnsStatement(table)).not.toMatch(
        /NOT NULL|DEFAULT|INDEX|CONSTRAINT|FOREIGN KEY|REFERENCES|UPDATE |DELETE /,
      );
    }
  });
});

describe("up", () => {
  test("runs outside a transaction, so each table is held for its own statement alone", () => {
    expect(
      new AddRecordCreatedByAndLastModifiedColumns1809187400000().transaction,
    ).toBe(false);
  });

  test("alters each table once, with all six columns in one statement", async () => {
    const { runner, statements } = recordQueries();

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().up(
      runner,
    );

    expect(statements).toHaveLength(RECORD_ACTOR_TABLES.length);
    expect(statements).toContain(
      'ALTER TABLE "Monitor" ADD COLUMN IF NOT EXISTS "createdByActorType" character varying(100), ADD COLUMN IF NOT EXISTS "createdByActorId" uuid, ADD COLUMN IF NOT EXISTS "lastModifiedAt" TIMESTAMP WITH TIME ZONE, ADD COLUMN IF NOT EXISTS "lastModifiedByActorType" character varying(100), ADD COLUMN IF NOT EXISTS "lastModifiedByActorId" uuid, ADD COLUMN IF NOT EXISTS "lastModifiedByUserId" uuid',
    );

    for (const statement of statements) {
      expect(statement.match(/ALTER TABLE/g)).toHaveLength(1);
      expect(statement.match(/ADD COLUMN IF NOT EXISTS/g)).toHaveLength(6);
    }
  });

  test("asks which tables have every column already, by the six names", async () => {
    const { runner, lookups } = recordQueries();

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().up(
      runner,
    );

    expect(lookups).toHaveLength(1);
    expect(lookups[0]!.parameters).toEqual([
      RECORD_ACTOR_COLUMN_DEFINITIONS.map(
        (definition: { name: string }): string => {
          return definition.name;
        },
      ),
      6,
    ]);
  });

  test("run again after a stop part way, passes the tables it altered without asking for their locks", async () => {
    const altered: Array<string> = RECORD_ACTOR_TABLES.slice(0, 200);
    const { runner, statements } = recordQueries(altered);

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().up(
      runner,
    );

    expect(statements).toHaveLength(RECORD_ACTOR_TABLES.length - 200);

    for (const table of altered) {
      expect(statements).not.toContain(
        getAddRecordActorColumnsStatement(table),
      );
    }
  });

  test("run by a runner that answers nothing, as a migration test records statements, alters every table", async () => {
    const statements: Array<string> = [];

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().up({
      query: async (statement: string): Promise<void> => {
        if (!statement.includes('"information_schema"."columns"')) {
          statements.push(statement);
        }
      },
    } as unknown as QueryRunner);

    expect(statements).toHaveLength(RECORD_ACTOR_TABLES.length);
  });

  test("run again once every table is altered, alters nothing", async () => {
    const { runner, statements } = recordQueries([...RECORD_ACTOR_TABLES]);

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().up(
      runner,
    );

    expect(statements).toEqual([]);
  });
});

describe("down", () => {
  test("drops the six columns of each table, in the order the generator drops them", async () => {
    const { runner, statements } = recordQueries();

    await new AddRecordCreatedByAndLastModifiedColumns1809187400000().down(
      runner,
    );

    expect(statements).toHaveLength(RECORD_ACTOR_TABLES.length);
    expect(statements).toContain(getDropRecordActorColumnsStatement("Monitor"));
    expect(getDropRecordActorColumnsStatement("Monitor")).toBe(
      'ALTER TABLE "Monitor" DROP COLUMN IF EXISTS "lastModifiedByUserId", DROP COLUMN IF EXISTS "lastModifiedByActorId", DROP COLUMN IF EXISTS "lastModifiedByActorType", DROP COLUMN IF EXISTS "lastModifiedAt", DROP COLUMN IF EXISTS "createdByActorId", DROP COLUMN IF EXISTS "createdByActorType"',
    );
  });
});

describe("its place among the migrations", () => {
  test("is registered exactly once, after the last migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((migration: unknown): boolean => {
        return (
          migration === AddRecordCreatedByAndLastModifiedColumns1809187400000
        );
      }),
    ).toHaveLength(1);
    expect(
      registered.indexOf(AddRecordCreatedByAndLastModifiedColumns1809187400000),
    ).toBeGreaterThan(registered.indexOf(AddGuidedSetupRun1809187025300));
  });

  test("is named for what it does, with its number", () => {
    expect(
      new AddRecordCreatedByAndLastModifiedColumns1809187400000().name,
    ).toBe("AddRecordCreatedByAndLastModifiedColumns1809187400000");
  });
});

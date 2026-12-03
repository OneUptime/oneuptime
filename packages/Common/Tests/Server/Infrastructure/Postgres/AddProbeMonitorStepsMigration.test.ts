import Monitor from "../../../../Models/DatabaseModels/Monitor";
import { DropMonitorProbeMonitorProjectIndex1809188600000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188600000-DropMonitorProbeMonitorProjectIndex";
import {
  AddProbeMonitorSteps1809188610000,
  CLEAR_FUNCTION,
  CREATE_CLEAR_FUNCTION,
  CREATE_INSERT_TRIGGER,
  CREATE_UPDATE_TRIGGER,
  INSERT_TRIGGER,
  UPDATE_TRIGGER,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188610000-AddProbeMonitorSteps";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { getColumnAccessControlForAllColumns } from "../../../../Types/Database/AccessControl/ColumnAccessControl";
import ServerOwned from "../../../../Types/Database/ServerOwned";
import { getTableColumn } from "../../../../Types/Database/TableColumn";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE STEPS A PROBE IS HANDED, KEPT BESIDE THE MONITOR'S OWN (#12302).
 *
 * Migration AddProbeMonitorSteps adds "probeMonitorSteps" and
 * "probeMonitorStepsVersion" to "Monitor" (generated from the model) and,
 * by hand, the triggers that empty them whenever a write changes the
 * monitor's steps or type, so no write path can leave them made from older
 * steps. Pure SQL-contract assertions against a fake QueryRunner;
 * ProbeMonitorStepsPostgres.test.ts runs the migration, its triggers and
 * the claim that reads and keeps them on Postgres.
 */

const ADD_STEPS: string = `ALTER TABLE "Monitor" ADD "probeMonitorSteps" jsonb`;
const ADD_VERSION: string = `ALTER TABLE "Monitor" ADD "probeMonitorStepsVersion" integer`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function oneLine(sql: string): string {
  return sql.replace(/\s+/g, " ").trim();
}

describe("AddProbeMonitorSteps1809188610000", () => {
  test("adds the two columns as the model declares them, then the function and the triggers that empty them", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProbeMonitorSteps1809188610000().up(runner);
      }),
    ).toEqual([
      ADD_STEPS,
      ADD_VERSION,
      CREATE_CLEAR_FUNCTION,
      CREATE_INSERT_TRIGGER,
      CREATE_UPDATE_TRIGGER,
    ]);
  });

  test("the columns are nullable with no default: adding them rewrites no monitor", () => {
    for (const statement of [ADD_STEPS, ADD_VERSION]) {
      expect(statement).not.toContain("NOT NULL");
      expect(statement).not.toContain("DEFAULT");
    }
  });

  test("the function empties both columns of the row being written, and lets the write go on", () => {
    const body: string = oneLine(CREATE_CLEAR_FUNCTION);

    expect(body).toContain(
      `CREATE FUNCTION "${CLEAR_FUNCTION}"() RETURNS trigger LANGUAGE plpgsql`,
    );
    expect(body).toContain(`NEW."probeMonitorSteps" := NULL;`);
    expect(body).toContain(`NEW."probeMonitorStepsVersion" := NULL;`);
    expect(body).toContain("RETURN NEW;");
    // It writes no other column, and no other table.
    expect(body.match(/NEW\."\w+" :=/g)).toHaveLength(2);
    expect(body).not.toMatch(/\b(INSERT|UPDATE|DELETE)\b/);
  });

  test("an insert with them set has them emptied, before it is written; one that leaves them out fires nothing", () => {
    const trigger: string = oneLine(CREATE_INSERT_TRIGGER);

    expect(trigger).toBe(
      `CREATE TRIGGER "${INSERT_TRIGGER}" BEFORE INSERT ON "Monitor" FOR EACH ROW WHEN (NEW."probeMonitorSteps" IS NOT NULL OR NEW."probeMonitorStepsVersion" IS NOT NULL) EXECUTE FUNCTION "${CLEAR_FUNCTION}"()`,
    );
  });

  test("an update that changes the steps or the type while they are set has them emptied; one that writes neither column fires nothing", () => {
    const trigger: string = oneLine(CREATE_UPDATE_TRIGGER);

    expect(trigger).toContain(
      `CREATE TRIGGER "${UPDATE_TRIGGER}" BEFORE UPDATE OF "monitorSteps", "monitorType" ON "Monitor" FOR EACH ROW`,
    );
    expect(trigger).toContain(
      `(NEW."probeMonitorSteps" IS NOT NULL OR NEW."probeMonitorStepsVersion" IS NOT NULL)`,
    );
    // The same steps written again change nothing, and keep them.
    expect(trigger).toContain(
      `OLD."monitorSteps" IS DISTINCT FROM NEW."monitorSteps" OR OLD."monitorType" IS DISTINCT FROM NEW."monitorType"`,
    );
    expect(trigger).toContain(`EXECUTE FUNCTION "${CLEAR_FUNCTION}"()`);
    // Not on the columns the claim keeps them in: its own write fires nothing.
    expect(trigger).not.toMatch(/UPDATE OF [^O]*"probeMonitorSteps/);
  });

  test("down() takes it all away again, triggers first", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProbeMonitorSteps1809188610000().down(runner);
      }),
    ).toEqual([
      `DROP TRIGGER "${UPDATE_TRIGGER}" ON "Monitor"`,
      `DROP TRIGGER "${INSERT_TRIGGER}" ON "Monitor"`,
      `DROP FUNCTION "${CLEAR_FUNCTION}"()`,
      `ALTER TABLE "Monitor" DROP COLUMN "probeMonitorStepsVersion"`,
      `ALTER TABLE "Monitor" DROP COLUMN "probeMonitorSteps"`,
    ]);
  });

  test("its names are Postgres identifiers: under 64 bytes, numbered for the migration", () => {
    for (const name of [CLEAR_FUNCTION, INSERT_TRIGGER, UPDATE_TRIGGER]) {
      expect(Buffer.byteLength(name)).toBeLessThan(64);
      expect(name.endsWith("1809188610000")).toBe(true);
    }
  });

  test("is registered once, after the migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddProbeMonitorSteps1809188610000;
      }),
    ).toHaveLength(1);
    expect(registered.indexOf(AddProbeMonitorSteps1809188610000)).toBe(
      registered.indexOf(DropMonitorProbeMonitorProjectIndex1809188600000) + 1,
    );
    expect(new AddProbeMonitorSteps1809188610000().name).toBe(
      "AddProbeMonitorSteps1809188610000",
    );
  });
});

describe("the model declares the columns the migration adds, and hides them", () => {
  function columnOf(propertyName: string): ColumnMetadataArgs {
    const columns: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === Monitor && column.propertyName === propertyName
        );
      });

    expect(columns).toHaveLength(1);

    return columns[0]!;
  }

  test("probeMonitorSteps is nullable jsonb, written as it is given - not through the steps' transformer", () => {
    const column: ColumnMetadataArgs = columnOf("probeMonitorSteps");

    expect(column.options.type).toBe("jsonb");
    expect(column.options.nullable).toBe(true);
    expect(column.options.default).toBeUndefined();
    expect(column.options.transformer).toBeUndefined();
  });

  test("probeMonitorStepsVersion is a nullable integer", () => {
    const column: ColumnMetadataArgs = columnOf("probeMonitorStepsVersion");

    expect(column.options.type).toBe("integer");
    expect(column.options.nullable).toBe(true);
    expect(column.options.default).toBeUndefined();
  });

  test("no role creates, reads or updates them, no relation reads them, no API document names them, and only OneUptime writes them", () => {
    const monitor: Monitor = new Monitor();
    const access: Record<
      string,
      {
        create?: Array<unknown>;
        read?: Array<unknown>;
        update?: Array<unknown>;
      }
    > = getColumnAccessControlForAllColumns(monitor) as Record<
      string,
      {
        create?: Array<unknown>;
        read?: Array<unknown>;
        update?: Array<unknown>;
      }
    >;

    for (const name of ["probeMonitorSteps", "probeMonitorStepsVersion"]) {
      expect({
        name,
        create: access[name]?.create,
        read: access[name]?.read,
        update: access[name]?.update,
      }).toEqual({ name, create: [], read: [], update: [] });

      const column: ReturnType<typeof getTableColumn> = getTableColumn(
        monitor,
        name,
      );

      expect(column?.canReadOnRelationQuery).toBe(false);
      expect(column?.hideColumnInDocumentation).toBe(true);
      expect(column?.serverOwned).toBe(ServerOwned.Always);
      expect(column?.required).toBe(false);
    }
  });
});

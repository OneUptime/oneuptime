import { ClickhouseAppInstance } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator, {
  CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS,
  getCreateInsertSettings,
} from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import "../../TestingUtils/Init";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Route from "../../../../Types/API/Route";
import AnalyticsTableEngine from "../../../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn from "../../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A CREATE IS ACKNOWLEDGED ONCE ITS ROWS ARE STORED (#11819).
 *
 * Every create of an analytics row - an audit log entry, an incident's or an
 * alert's metric, a row the REST API creates - is one INSERT built by
 * toCreateStatement. It hard-coded wait_for_async_insert=0, so ClickHouse
 * acknowledged a create once its rows were in the async-insert buffer, and a
 * flush ClickHouse then refused (TOO_MANY_PARTS, MEMORY_LIMIT_EXCEEDED), or
 * a restart before it, lost rows whose create had succeeded.
 *
 * The INSERT now waits for the write by default, in a buffer window of its
 * own (CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS), and sends what it always sent
 * when the service's policy (TELEMETRY_WAIT_FOR_ASYNC_INSERT) says not to.
 */

const WAITING_SETTINGS: string =
  "async_insert=1, wait_for_async_insert=1, async_insert_busy_timeout_ms=200";
const FIRE_AND_FORGET_SETTINGS: string =
  "async_insert=1, wait_for_async_insert=0";

class AckModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: "CreateAckTable",
      singularName: "Create Ack Row",
      pluralName: "Create Ack Rows",
      // The base model adds _id and createdAt.
      tableColumns: [
        new AnalyticsTableColumn({
          key: "name",
          title: "Name",
          description: "Name",
          required: true,
          type: TableColumnType.Text,
        }),
      ],
      crudApiPath: new Route("create-ack"),
      primaryKeys: ["_id"],
      sortKeys: ["_id"],
      partitionKey: "_id",
      tableEngine: AnalyticsTableEngine.MergeTree,
    });
  }
}

function row(name: string): AckModel {
  const item: AckModel = new AckModel();
  item.setColumnValue("name", name);
  return item;
}

// A statement on one line, its whitespace runs collapsed.
function collapse(statement: string): string {
  return statement.replace(/\s+/g, " ").trim();
}

// The SETTINGS clause of an INSERT: what sits between SETTINGS and VALUES.
function settingsOf(statement: string): string {
  const match: RegExpMatchArray | null = collapse(statement).match(
    / SETTINGS (.*?) VALUES /,
  );

  if (!match || match[1] === undefined) {
    throw new Error(`No SETTINGS clause in: ${statement}`);
  }

  return match[1];
}

describe("getCreateInsertSettings", () => {
  test("a create waits for its rows to be stored, in a buffer window of its own", () => {
    expect(getCreateInsertSettings({ waitsForAsyncInsert: true })).toBe(
      WAITING_SETTINGS,
    );
  });

  test("turned off, a create sends the fire-and-forget settings it always sent", () => {
    expect(getCreateInsertSettings({ waitsForAsyncInsert: false })).toBe(
      FIRE_AND_FORGET_SETTINGS,
    );
  });

  test("either way the insert is async: ClickHouse gathers creates into one part, not a part each", () => {
    for (const waitsForAsyncInsert of [true, false]) {
      const settings: Array<string> = getCreateInsertSettings({
        waitsForAsyncInsert,
      }).split(", ");

      expect(settings).toContain("async_insert=1");
      expect(settings).not.toContain("async_insert=0");
    }
  });

  test("the buffer window is set only when the create waits for it", () => {
    expect(getCreateInsertSettings({ waitsForAsyncInsert: true })).toContain(
      `async_insert_busy_timeout_ms=${CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS}`,
    );
    expect(
      getCreateInsertSettings({ waitsForAsyncInsert: false }),
    ).not.toContain("async_insert_busy_timeout_ms");
  });

  test("a create's window is ClickHouse's own default, not the second the server profile gives telemetry", () => {
    expect(CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS).toBe(200);
    expect(CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS).toBeLessThan(1000);
  });

  test("never a deduplication token: through a Distributed table an async flush is deduplicated under its first entry's token", () => {
    for (const waitsForAsyncInsert of [true, false]) {
      const settings: string = getCreateInsertSettings({
        waitsForAsyncInsert,
      });

      expect(settings).not.toContain("insert_deduplication_token");
      expect(settings).not.toContain("async_insert_deduplicate");
    }
  });

  test("every setting is a name and a whole number, as an INSERT's SETTINGS clause takes them", () => {
    for (const waitsForAsyncInsert of [true, false]) {
      for (const setting of getCreateInsertSettings({
        waitsForAsyncInsert,
      }).split(", ")) {
        expect(setting).toMatch(/^[a-z_]+=\d+$/);
      }
    }
  });

  test("each setting is named once", () => {
    for (const waitsForAsyncInsert of [true, false]) {
      const names: Array<string> = getCreateInsertSettings({
        waitsForAsyncInsert,
      })
        .split(", ")
        .map((setting: string): string => {
          return setting.split("=")[0]!;
        });

      expect(new Set(names).size).toBe(names.length);
    }
  });
});

describe("StatementGenerator.toCreateStatement acknowledgement", () => {
  let generator: StatementGenerator<AckModel>;

  beforeEach(() => {
    generator = new StatementGenerator<AckModel>({
      modelType: AckModel,
      database: ClickhouseAppInstance,
    });
  });

  test("left to itself, a create waits for its rows to be stored", () => {
    const statement: string = generator.toCreateStatement({
      item: [row("alpha")],
    });

    expect(settingsOf(statement)).toBe(WAITING_SETTINGS);
  });

  test("the service's policy decides: waiting", () => {
    const statement: string = generator.toCreateStatement({
      item: [row("alpha")],
      waitsForAsyncInsert: true,
    });

    expect(settingsOf(statement)).toBe(WAITING_SETTINGS);
  });

  test("the service's policy decides: fire and forget, the statement as it always was", () => {
    const statement: string = generator.toCreateStatement({
      item: [row("alpha")],
      waitsForAsyncInsert: false,
    });

    expect(settingsOf(statement)).toBe(FIRE_AND_FORGET_SETTINGS);
    expect(statement).not.toContain("wait_for_async_insert=1");
    expect(statement).not.toContain("async_insert_busy_timeout_ms");
  });

  test("a policy passed as undefined waits, as one left out does", () => {
    const statement: string = generator.toCreateStatement({
      item: [row("alpha")],
      waitsForAsyncInsert: undefined,
    });

    expect(settingsOf(statement)).toBe(WAITING_SETTINGS);
  });

  test("the settings sit between the column list and VALUES, where ClickHouse reads an INSERT's settings", () => {
    const statement: string = collapse(
      generator.toCreateStatement({ item: [row("alpha")] }),
    );

    expect(statement).toMatch(
      new RegExp(
        `^INSERT INTO \\S+\\.CreateAckTable \\( name, _id, createdAt \\) SETTINGS ${WAITING_SETTINGS} VALUES \\('alpha', .+\\)$`,
      ),
    );
  });

  test("one INSERT and one SETTINGS clause however many rows the create carries", () => {
    const statement: string = generator.toCreateStatement({
      item: [row("alpha"), row("beta"), row("gamma")],
    });

    expect(collapse(statement).match(/ SETTINGS /g)).toHaveLength(1);
    expect(collapse(statement).match(/^INSERT INTO /g)).toHaveLength(1);
    expect(settingsOf(statement)).toBe(WAITING_SETTINGS);

    for (const name of ["alpha", "beta", "gamma"]) {
      expect(statement).toContain(`'${name}'`);
    }
  });

  test("only the settings differ between the two modes: the rows are written the same", () => {
    const items: Array<AckModel> = [row("alpha"), row("beta")];

    const waiting: string = generator.toCreateStatement({
      item: items,
      waitsForAsyncInsert: true,
    });
    const fireAndForget: string = generator.toCreateStatement({
      item: items,
      waitsForAsyncInsert: false,
    });

    expect(waiting.replace(WAITING_SETTINGS, "<settings>")).toBe(
      fireAndForget.replace(FIRE_AND_FORGET_SETTINGS, "<settings>"),
    );
  });

  test("a value that is not of its column's type is still refused before anything is sent, whichever the mode", () => {
    for (const waitsForAsyncInsert of [true, false]) {
      const item: AckModel = row("alpha");
      item.setColumnValue("name", { not: "text" } as unknown as string);

      expect(() => {
        return generator.toCreateStatement({
          item: [item],
          waitsForAsyncInsert,
        });
      }).toThrow();
    }
  });
});

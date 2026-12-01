import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import { assertStatusPageWriteValues } from "../../../Server/Services/StatusPageService";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import ColumnLength from "../../../Types/Database/ColumnLength";
import BadDataException from "../../../Types/Exception/BadDataException";
import StatusPageVisualTheme, {
  STATUS_PAGE_VISUAL_THEMES,
  STATUS_PAGE_VISUAL_THEME_COLUMN,
  STATUS_PAGE_VISUAL_THEME_FALLBACK,
  STATUS_PAGE_VISUAL_THEME_PROBLEM,
} from "../../../Types/StatusPage/StatusPageVisualTheme";
import { describe, expect, jest, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import fs from "fs";
import path from "path";

jest.mock("../../../Server/Utils/Logger");

const MIGRATIONS_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "Server",
  "Infrastructure",
  "Postgres",
  "SchemaMigrations",
);

const MIGRATION_FILE: string = "1809188190000-AddStatusPageVisualTheme.ts";

const metadata: () => TableColumnMetadata = (): TableColumnMetadata => {
  return new StatusPage().getTableColumnMetadata(
    STATUS_PAGE_VISUAL_THEME_COLUMN,
  );
};

const typeOrmColumn: () => ColumnMetadataArgs | undefined = ():
  | ColumnMetadataArgs
  | undefined => {
  return getMetadataArgsStorage().columns.find(
    (column: ColumnMetadataArgs): boolean => {
      return (
        column.target === StatusPage &&
        column.propertyName === STATUS_PAGE_VISUAL_THEME_COLUMN
      );
    },
  );
};

describe("StatusPage.visualTheme column and migration", () => {
  test("is short text, titled Page Style, free on every plan, with Modern default", () => {
    const colMeta: TableColumnMetadata = metadata();
    expect(colMeta.type).toBe(TableColumnType.ShortText);
    expect(colMeta.title).toBe("Page Style");
    expect(colMeta.required).toBe(false);
    expect(colMeta.defaultValue).toBe(STATUS_PAGE_VISUAL_THEME_FALLBACK);

    for (const style of STATUS_PAGE_VISUAL_THEMES) {
      expect(colMeta.description).toContain(style);
    }

    expect(typeOrmColumn()?.options.default).toBe(StatusPageVisualTheme.Modern);
    expect(typeOrmColumn()?.options.nullable).toBe(true);
    expect(typeOrmColumn()?.options.length).toBe(ColumnLength.ShortText);

    expect(
      new StatusPage().getColumnBillingAccessControl(
        STATUS_PAGE_VISUAL_THEME_COLUMN,
      ),
    ).toBeUndefined();
  });

  test("shares access control permissions with defaultBarColor", () => {
    const page: StatusPage = new StatusPage();
    expect(
      page.getColumnAccessControlFor(STATUS_PAGE_VISUAL_THEME_COLUMN),
    ).toEqual(page.getColumnAccessControlFor("defaultBarColor"));
  });

  test("migration adds visualTheme with Modern default, supports revert, and is registered", () => {
    const migrationSource: string = fs.readFileSync(
      path.join(MIGRATIONS_DIR, MIGRATION_FILE),
      "utf8",
    );
    expect(migrationSource).toContain(
      `ALTER TABLE "StatusPage" ADD "visualTheme" character varying(100) DEFAULT 'Modern'`,
    );
    expect(migrationSource).toContain(
      `ALTER TABLE "StatusPage" DROP COLUMN "visualTheme"`,
    );

    const indexSource: string = fs.readFileSync(
      path.join(MIGRATIONS_DIR, "Index.ts"),
      "utf8",
    );
    expect(indexSource).toContain("AddStatusPageVisualTheme1809188190000");
  });
});

describe("StatusPage.visualTheme write validation", () => {
  test.each(STATUS_PAGE_VISUAL_THEMES)(
    "accepts valid visual theme %s",
    (style: StatusPageVisualTheme) => {
      const data: Partial<StatusPage> = { visualTheme: style };
      expect(() => {
        assertStatusPageWriteValues(data);
      }).not.toThrow();
      expect(data.visualTheme).toBe(style);
    },
  );

  test("accepts undefined and null visualTheme values", () => {
    expect(() => {
      assertStatusPageWriteValues({});
      assertStatusPageWriteValues({ visualTheme: undefined });
      assertStatusPageWriteValues({
        visualTheme: null as unknown as StatusPageVisualTheme,
      });
    }).not.toThrow();
  });

  test.each(["modern", "Classic", "", 123, {}])(
    "rejects invalid visualTheme %p with BadDataException",
    (bad: unknown) => {
      expect(() => {
        assertStatusPageWriteValues({
          visualTheme: bad as StatusPageVisualTheme,
        });
      }).toThrow(BadDataException);

      try {
        assertStatusPageWriteValues({
          visualTheme: bad as StatusPageVisualTheme,
        });
      } catch (err) {
        expect((err as Error).message).toBe(STATUS_PAGE_VISUAL_THEME_PROBLEM);
      }
    },
  );
});

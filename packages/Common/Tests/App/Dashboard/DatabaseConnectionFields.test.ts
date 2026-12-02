import { describe, expect, test } from "@jest/globals";
import { DataObservabilityCollector } from "../../../Types/DataObservability/DataObservabilityApiTypes";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../Types/JSON";
import Field from "../../../UI/Components/Forms/Types/Field";
import Fields from "../../../UI/Components/Forms/Types/Fields";
import { Translator } from "../../../UI/Utils/TranslateTemplate";
import {
  COLLECTOR_FIELD,
  getDatabaseConnectionFields,
  isDatabaseAgentDatabaseNameOptional,
  readDatabaseConnection,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DatabaseConnectionFields";

const identityTranslator: Translator = {
  translateText: (text: string): string => {
    return text;
  },
  translateTemplate: (
    template: string,
    values: Record<string, string>,
  ): string => {
    return Object.entries(values).reduce(
      (result: string, [key, value]: [string, string]): string => {
        return result.replace(`{{${key}}}`, value);
      },
      template,
    );
  },
};

function findDatabaseNameField(fields: Fields<JSONObject>): Field<JSONObject> {
  const field: Field<JSONObject> | undefined = fields.find(
    (candidate: Field<JSONObject>): boolean => {
      return Boolean(candidate.field?.["databaseName"]);
    },
  );

  expect(field).toBeDefined();
  return field!;
}

describe("DatabaseConnectionFields", () => {
  test("Database Name is optional for MySQL/MariaDB and required for PostgreSQL", () => {
    expect(isDatabaseAgentDatabaseNameOptional(DataStoreKind.MySql)).toBe(true);
    expect(isDatabaseAgentDatabaseNameOptional(DataStoreKind.PostgreSql)).toBe(
      false,
    );
    expect(isDatabaseAgentDatabaseNameOptional(null)).toBe(false);
    expect(isDatabaseAgentDatabaseNameOptional(undefined)).toBe(false);

    const mysqlField: Field<JSONObject> = findDatabaseNameField(
      getDatabaseConnectionFields({
        probeOptions: [],
        agentOptions: [],
        hasSavedConnection: false,
        kind: DataStoreKind.MySql,
        translator: identityTranslator,
      }),
    );

    expect(mysqlField.description).toContain("Leave empty to watch every");
    expect(
      typeof mysqlField.required === "function"
        ? mysqlField.required({
            [COLLECTOR_FIELD]: DataObservabilityCollector.DatabaseAgent,
          })
        : mysqlField.required,
    ).toBe(false);

    const postgresField: Field<JSONObject> = findDatabaseNameField(
      getDatabaseConnectionFields({
        probeOptions: [],
        agentOptions: [],
        hasSavedConnection: false,
        kind: DataStoreKind.PostgreSql,
        translator: identityTranslator,
      }),
    );

    expect(postgresField.description).not.toContain("Leave empty");
    expect(
      typeof postgresField.required === "function"
        ? postgresField.required({
            [COLLECTOR_FIELD]: DataObservabilityCollector.DatabaseAgent,
          })
        : postgresField.required,
    ).toBe(true);
    expect(
      typeof postgresField.required === "function"
        ? postgresField.required({
            [COLLECTOR_FIELD]: DataObservabilityCollector.OneUptime,
          })
        : postgresField.required,
    ).toBe(false);
  });

  test("readDatabaseConnection normalizes empty or whitespace databaseName to null for Database Agent", () => {
    expect(
      readDatabaseConnection({
        [COLLECTOR_FIELD]: DataObservabilityCollector.DatabaseAgent,
        databaseServerId: "server-1",
        databaseName: "",
      }),
    ).toEqual({
      collector: DataObservabilityCollector.DatabaseAgent,
      databaseServerId: "server-1",
      databaseName: null,
    });

    expect(
      readDatabaseConnection({
        [COLLECTOR_FIELD]: DataObservabilityCollector.DatabaseAgent,
        databaseServerId: "server-1",
        databaseName: "   ",
      }),
    ).toEqual({
      collector: DataObservabilityCollector.DatabaseAgent,
      databaseServerId: "server-1",
      databaseName: null,
    });

    expect(
      readDatabaseConnection({
        [COLLECTOR_FIELD]: DataObservabilityCollector.DatabaseAgent,
        databaseServerId: "server-1",
        databaseName: "  orders  ",
      }),
    ).toEqual({
      collector: DataObservabilityCollector.DatabaseAgent,
      databaseServerId: "server-1",
      databaseName: "orders",
    });
  });
});

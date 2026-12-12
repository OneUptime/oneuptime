import { describe, expect, test } from "@jest/globals";
import * as Sdk from "../src/index";

const PROJECT_ID: string = "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1";

describe("@oneuptime/sdk", () => {
  test("exports every model's descriptor, each once", () => {
    const database: ReadonlyArray<Sdk.AnyDatabaseModelDescriptor> =
      Sdk.DATABASE_MODEL_DESCRIPTORS;
    const analytics: ReadonlyArray<Sdk.AnyAnalyticsModelDescriptor> =
      Sdk.ANALYTICS_MODEL_DESCRIPTORS;

    expect(database).toHaveLength(707);
    // The ClickHouse models of Common's registry: the Security Events vaults are left out.
    expect(analytics).toHaveLength(30);
    expect(
      new Set(
        database.map((descriptor: Sdk.AnyDatabaseModelDescriptor) => {
          return descriptor.tableName;
        }),
      ).size,
    ).toBe(707);
    expect(
      database.every((descriptor: Sdk.AnyDatabaseModelDescriptor) => {
        return descriptor.kind === "Database";
      }),
    ).toBe(true);
    expect(
      analytics.every((descriptor: Sdk.AnyAnalyticsModelDescriptor) => {
        return descriptor.kind === "AnalyticsDatabase";
      }),
    ).toBe(true);
    expect(database).toContain(Sdk.IncidentDescriptor);
    expect(analytics).toContain(Sdk.LogDescriptor);
  });

  test("every relation leads to a model it exports, and every API is under its own path", () => {
    const registry: Sdk.ModelRegistry = Sdk.createModelRegistry(
      Sdk.DATABASE_MODEL_DESCRIPTORS,
    );
    const targets: Array<string> = Sdk.DATABASE_MODEL_DESCRIPTORS.flatMap(
      (descriptor: Sdk.AnyDatabaseModelDescriptor) => {
        return Object.values(descriptor.relations).map(
          (relation: Sdk.RelationDescriptor) => {
            return relation.target;
          },
        );
      },
    );

    expect(targets.length).toBeGreaterThan(3000);
    expect(
      targets.filter((target: string) => {
        return !registry.has(target);
      }),
    ).toEqual([]);

    const paths: Array<string> = [
      ...Sdk.DATABASE_MODEL_DESCRIPTORS,
      ...Sdk.ANALYTICS_MODEL_DESCRIPTORS,
    ].flatMap((descriptor: Sdk.AnyModelDescriptor) => {
      return descriptor.crudApiPath === null ? [] : [descriptor.crudApiPath];
    });

    expect(
      paths.filter((apiPath: string) => {
        return !apiPath.startsWith("/");
      }),
    ).toEqual([]);
    expect(new Set(paths).size).toBe(paths.length);
  });

  test("a client given every model reads a related record field by field", async () => {
    const client: Sdk.OneUptimeClient = new Sdk.OneUptimeClient({
      url: "https://oneuptime.example.com",
      projectId: PROJECT_ID,
      models: Sdk.DATABASE_MODEL_DESCRIPTORS,
      fetch: async (): Promise<Sdk.FetchResponse> => {
        return {
          status: 200,
          statusText: "OK",
          text: async (): Promise<string> => {
            return JSON.stringify({
              _id: "c0ffee00-0000-4000-8000-000000000001",
              currentIncidentState: {
                createdAt: {
                  _type: "DateTime",
                  value: "2026-05-04T03:02:01.000Z",
                },
                order: "2",
              },
              labels: [{ projectId: { _type: "ObjectID", value: PROJECT_ID } }],
            });
          },
        };
      },
    });

    await expect(
      client
        .model(Sdk.IncidentDescriptor)
        .getItem("c0ffee00-0000-4000-8000-000000000001"),
    ).resolves.toEqual({
      _id: "c0ffee00-0000-4000-8000-000000000001",
      currentIncidentState: {
        createdAt: new Date("2026-05-04T03:02:01.000Z"),
        order: 2,
      },
      labels: [{ projectId: PROJECT_ID }],
    });
  });
});

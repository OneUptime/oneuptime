import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import * as Sdk from "../src/index";

const PROJECT_ID: string = "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1";

const GENERATED_DIRECTORY: string = path.resolve(
  __dirname,
  "..",
  "src",
  "generated",
);

// The index's opening comment, which names the models the SDK leaves out.
const OPENING_COMMENT: RegExp = /\/\*([\s\S]*?)\*\//;

// "Postgres (77):" in that comment: how many of a kind are left out.
const LEFT_OUT_COUNT: RegExp = /^ \* (?:Postgres|ClickHouse) \((\d+)\):/gm;

// A model's class name in that comment's lists, followed by a comma or the full stop.
const LISTED_NAME: RegExp = /\b([A-Z][A-Za-z0-9]*)[,.]/g;

const modelFileCount: (folder: string) => number = (folder: string): number => {
  return fs.readdirSync(path.join(GENERATED_DIRECTORY, folder)).length;
};

// The class names of the models the SDK leaves out, as the generated index lists them.
const leftOutModels: () => Array<string> = (): Array<string> => {
  const index: string = fs.readFileSync(
    path.join(GENERATED_DIRECTORY, "Index.ts"),
    "utf8",
  );
  const comment: string = OPENING_COMMENT.exec(index)?.[1] || "";
  const lists: string = comment.slice(comment.indexOf(" * Postgres"));

  return Array.from(lists.matchAll(LISTED_NAME), (match: RegExpMatchArray) => {
    return match[1] || "";
  });
};

describe("@oneuptime/sdk", () => {
  test("exports every model's descriptor, each once", () => {
    const database: ReadonlyArray<Sdk.AnyDatabaseModelDescriptor> =
      Sdk.DATABASE_MODEL_DESCRIPTORS;
    const analytics: ReadonlyArray<Sdk.AnyAnalyticsModelDescriptor> =
      Sdk.ANALYTICS_MODEL_DESCRIPTORS;

    // One for each file the generator wrote.
    expect(database.length).toBeGreaterThan(600);
    expect(database).toHaveLength(modelFileCount("DatabaseModels"));
    expect(analytics.length).toBeGreaterThan(20);
    expect(analytics).toHaveLength(modelFileCount("AnalyticsModels"));
    expect(
      new Set(
        database.map((descriptor: Sdk.AnyDatabaseModelDescriptor) => {
          return descriptor.tableName;
        }),
      ).size,
    ).toBe(database.length);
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

  test("leaves out the models no permission may use, and its index names them", () => {
    const leftOut: Array<string> = leftOutModels();
    const index: string = fs.readFileSync(
      path.join(GENERATED_DIRECTORY, "Index.ts"),
      "utf8",
    );
    const counted: number = Array.from(
      index.matchAll(LEFT_OUT_COUNT),
      (match: RegExpMatchArray): number => {
        return Number(match[1]);
      },
    ).reduce((sum: number, count: number): number => {
      return sum + count;
    }, 0);

    expect(leftOut).toHaveLength(counted);
    // The license server's records, the server's own settings, a Security Events vault.
    expect(leftOut).toEqual(
      expect.arrayContaining([
        "EnterpriseLicense",
        "GlobalConfig",
        "SecurityUserVault",
      ]),
    );
    expect(
      leftOut.filter((name: string): boolean => {
        return Object.keys(Sdk).includes(`${name}Descriptor`);
      }),
    ).toEqual([]);
  });

  test("gives each column the lists the server enforces, not only the ones its model declares", () => {
    // The id follows the table's lists, though no model declares any for it.
    expect(Sdk.IncidentDescriptor.columns._id.access).toEqual({
      create: Sdk.IncidentDescriptor.access.create,
      read: Sdk.IncidentDescriptor.access.read,
      update: Sdk.IncidentDescriptor.access.update,
    });
    // The version is read with the record; what created it, by whoever reads who did.
    expect(Sdk.IncidentDescriptor.columns.version.access).toEqual({
      read: Sdk.IncidentDescriptor.access.read,
    });
    expect(Sdk.IncidentDescriptor.columns.createdByActorType.access).toEqual({
      read: Sdk.IncidentDescriptor.columns.createdByUserId.access?.read,
    });
    // Project API Key reads when a project was created, and its version, in the SSO marker's place.
    expect(Sdk.ProjectDescriptor.access.read).toContain("UnAuthorizedSsoUser");
    for (const column of ["createdAt", "version"] as const) {
      const read: Sdk.PermissionList | undefined =
        Sdk.ProjectDescriptor.columns[column].access?.read;
      expect(read).toContain("ProjectApiKey");
      expect(read).not.toContain("UnAuthorizedSsoUser");
    }
    // A probe's being global is read through a relation to it, whoever its own lists name.
    expect(Sdk.ProbeDescriptor.columns.isGlobalProbe.readOnRelation).toBe(
      "every-reader-of-the-relation",
    );
    expect(Sdk.ProbeDescriptor.columns.isGlobalProbe.access).toBeUndefined();
    // Its report of the traps it refused is read through one only by those who may read it on the probe.
    expect(Sdk.ProbeDescriptor.columns.snmpTrapReceiver.readOnRelation).toBe(
      "column-readers",
    );
    expect(
      Sdk.ProbeDescriptor.columns.snmpTrapReceiver.access?.read,
    ).not.toContain("Public");
    expect(
      Sdk.ProbeDescriptor.columns.snmpTrapReceiver.access?.read?.length,
    ).toBeGreaterThan(0);
    // Every column held to its own readers through a relation has some.
    const heldToNobody: Array<string> = Sdk.DATABASE_MODEL_DESCRIPTORS.flatMap(
      (descriptor: Sdk.AnyDatabaseModelDescriptor): Array<string> => {
        return Object.entries(descriptor.columns)
          .filter(
            ([, column]: [string, Sdk.DatabaseColumnDescriptor]): boolean => {
              return (
                column.readOnRelation === "column-readers" &&
                (column.access?.read || []).length === 0
              );
            },
          )
          .map(([name]: [string, Sdk.DatabaseColumnDescriptor]): string => {
            return `${descriptor.className}.${name}`;
          });
      },
    );
    expect(heldToNobody).toEqual([]);
  });

  test("describes no column the API never takes or hands out", () => {
    // No permission may set, read or change it, no create answers it, no relation read returns it.
    const unused: Array<string> = Sdk.DATABASE_MODEL_DESCRIPTORS.flatMap(
      (descriptor: Sdk.AnyDatabaseModelDescriptor): Array<string> => {
        return Object.entries(descriptor.columns)
          .filter(
            ([, column]: [string, Sdk.DatabaseColumnDescriptor]): boolean => {
              const lists: Array<Sdk.PermissionList | undefined> = [
                column.access?.create,
                column.access?.read,
                column.access?.update,
              ];

              return (
                !column.shownOnce &&
                column.readOnRelation !== "every-reader-of-the-relation" &&
                lists.every((list: Sdk.PermissionList | undefined): boolean => {
                  return !list || list.length === 0;
                })
              );
            },
          )
          .map(([name]: [string, Sdk.DatabaseColumnDescriptor]): string => {
            return `${descriptor.className}.${name}`;
          });
      },
    );

    expect(unused).toEqual([]);
    // A person's reset and sign-in tokens are OneUptime's alone.
    expect(Object.keys(Sdk.UserDescriptor.columns)).not.toContain(
      "resetPasswordToken",
    );
    expect(Object.keys(Sdk.UserDescriptor.columns)).not.toContain(
      "magicLinkToken",
    );
  });

  test("says who may use each ClickHouse model, as it says it of each Postgres model", () => {
    // The SDK describes only the models some permission may use.
    const closed: Array<string> = Sdk.ANALYTICS_MODEL_DESCRIPTORS.filter(
      (descriptor: Sdk.AnyAnalyticsModelDescriptor): boolean => {
        return Object.values(descriptor.access).every(
          (list: Sdk.PermissionList): boolean => {
            return list.length === 0;
          },
        );
      },
    ).map((descriptor: Sdk.AnyAnalyticsModelDescriptor): string => {
      return descriptor.className;
    });

    expect(closed).toEqual([]);
    expect(Sdk.LogDescriptor.access.read).toContain("ReadTelemetryServiceLog");
  });

  test("every relation leads to a model it exports or one it leaves out, and every API is under its own path", () => {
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

    const leftOut: Array<string> = leftOutModels();

    expect(targets.length).toBeGreaterThan(3000);
    // A relation to a model left out is typed JSONObject; the API answers what the relation reads of it.
    expect(
      targets.filter((target: string) => {
        return !registry.has(target) && !leftOut.includes(target);
      }),
    ).toEqual([]);
    expect(
      targets.filter((target: string) => {
        return !registry.has(target);
      }).length,
    ).toBeGreaterThan(0);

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

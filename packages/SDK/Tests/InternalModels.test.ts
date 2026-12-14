import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import * as Sdk from "../src/index";
import * as InternalSdk from "../src/internal";

const INTERNAL_MODELS_DIRECTORY: string = path.resolve(
  __dirname,
  "..",
  "src",
  "generated",
  "InternalModels",
);

const EXPECTED_INTERNAL_MODELS: ReadonlyArray<string> = [
  "BackupRun",
  "BackupSetting",
  "CustomNotificationChannel",
  "EmailVerificationToken",
  "EnterpriseLicense",
  "EnterpriseLicenseActivity",
  "EnterpriseLicenseInstance",
  "GlobalConfig",
];

describe("@oneuptime/sdk/internal", () => {
  test("exports exactly the 8 UI-used internal/admin models and never leaks them into the public root", () => {
    const descriptors: ReadonlyArray<Sdk.AnyDatabaseModelDescriptor> =
      InternalSdk.INTERNAL_DATABASE_MODEL_DESCRIPTORS;

    expect(
      descriptors.map((descriptor: Sdk.AnyDatabaseModelDescriptor): string => {
        return descriptor.className;
      }),
    ).toEqual(EXPECTED_INTERNAL_MODELS);

    // Every internal model has empty table ACLs and stays absent from the public root export.
    for (const descriptor of descriptors) {
      expect(descriptor.kind).toBe("Database");
      expect(descriptor.access).toEqual({
        create: [],
        read: [],
        update: [],
        delete: [],
      });
      expect(Object.keys(Sdk)).not.toContain(
        `${descriptor.className}Descriptor`,
      );
    }

    expect(descriptors).toContain(InternalSdk.GlobalConfigDescriptor);
    expect(descriptors).toContain(InternalSdk.EnterpriseLicenseDescriptor);
    expect(descriptors).toContain(
      InternalSdk.EnterpriseLicenseActivityDescriptor,
    );
    expect(descriptors).toContain(
      InternalSdk.EnterpriseLicenseInstanceDescriptor,
    );
    expect(descriptors).toContain(InternalSdk.BackupRunDescriptor);
    expect(descriptors).toContain(InternalSdk.BackupSettingDescriptor);
    expect(descriptors).toContain(
      InternalSdk.CustomNotificationChannelDescriptor,
    );
    expect(descriptors).toContain(InternalSdk.EmailVerificationTokenDescriptor);
  });

  test("excludes Security Events vaults and all other secret/token internal tables", () => {
    const files: Array<string> = fs
      .readdirSync(INTERNAL_MODELS_DIRECTORY)
      .sort();

    expect(files).toEqual([
      "BackupRun.ts",
      "BackupSetting.ts",
      "CustomNotificationChannel.ts",
      "EmailVerificationToken.ts",
      "EnterpriseLicense.ts",
      "EnterpriseLicenseActivity.ts",
      "EnterpriseLicenseInstance.ts",
      "GlobalConfig.ts",
      "Index.ts",
    ]);

    for (const file of files) {
      const source: string = fs.readFileSync(
        path.join(INTERNAL_MODELS_DIRECTORY, file),
        "utf8",
      );

      for (const forbidden of [
        "SecurityUserVault",
        "SecurityAddressVault",
        "SecurityUserVaultV1",
        "SecurityAddressVaultV1",
        "AcmeChallenge",
      ]) {
        expect(source).not.toContain(forbidden);
      }
    }
  });

  test("a client given internal descriptors decodes admin records and their relations", async () => {
    const client: Sdk.OneUptimeClient = new Sdk.OneUptimeClient({
      url: "https://oneuptime.example.com",
      models: [
        ...Sdk.DATABASE_MODEL_DESCRIPTORS,
        ...InternalSdk.INTERNAL_DATABASE_MODEL_DESCRIPTORS,
      ],
      fetch: async (): Promise<Sdk.FetchResponse> => {
        return {
          status: 200,
          statusText: "OK",
          text: async (): Promise<string> => {
            return JSON.stringify({
              _id: "a0000000-0000-4000-8000-000000000001",
              activityType: "renewal",
              licenseExpiresAt: {
                _type: "DateTime",
                value: "2027-01-01T00:00:00.000Z",
              },
              enterpriseLicense: {
                _id: "b0000000-0000-4000-8000-000000000002",
                customerName: "Acme Corp",
              },
              lastModifiedByUser: {
                _id: "c0000000-0000-4000-8000-000000000003",
                email: "admin@example.com",
              },
            });
          },
        };
      },
    });

    const record: InternalSdk.EnterpriseLicenseActivity | null = await client
      .model(InternalSdk.EnterpriseLicenseActivityDescriptor)
      .getItem("a0000000-0000-4000-8000-000000000001");

    expect(record).toEqual({
      _id: "a0000000-0000-4000-8000-000000000001",
      activityType: "renewal",
      licenseExpiresAt: new Date("2027-01-01T00:00:00.000Z"),
      enterpriseLicense: {
        _id: "b0000000-0000-4000-8000-000000000002",
        customerName: "Acme Corp",
      },
      lastModifiedByUser: {
        _id: "c0000000-0000-4000-8000-000000000003",
        email: "admin@example.com",
      },
    });
  });

  test("package.json exports exposes both root and ./internal entry points", () => {
    const pkg: {
      exports?: Record<string, { types?: string; default?: string }>;
    } = JSON.parse(
      fs.readFileSync(path.resolve(__dirname, "..", "package.json"), "utf8"),
    ) as {
      exports?: Record<string, { types?: string; default?: string }>;
    };

    expect(pkg.exports).toEqual({
      ".": {
        types: "./build/dist/index.d.ts",
        default: "./build/dist/index.js",
      },
      "./internal": {
        types: "./build/dist/internal.d.ts",
        default: "./build/dist/internal.js",
      },
    });
  });
});

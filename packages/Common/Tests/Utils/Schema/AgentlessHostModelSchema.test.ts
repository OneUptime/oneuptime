import Host from "../../../Models/DatabaseModels/Host";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import {
  TableColumnMetadata,
  getTableColumn,
} from "../../../Types/Database/TableColumn";
import { ModelSchema } from "../../../Utils/Schema/ModelSchema";
import { describe, expect, test } from "@jest/globals";
import { ZodObject, ZodRawShape } from "zod";

describe("OpenAPI & Terraform schema for Agentless Host Monitoring (#13576)", () => {
  test("HostCredentialProfile marks every secret column write-only and sensitive for OpenAPI/Terraform", () => {
    const secretColumns: Array<string> = [
      "password",
      "sshPrivateKey",
      "sshPassphrase",
      "snmpCommunity",
      "snmpV3AuthKey",
      "snmpV3PrivKey",
    ];

    const instance: HostCredentialProfile = new HostCredentialProfile();
    const createSchema: ZodObject<ZodRawShape> =
      ModelSchema.getCreateModelSchema({
        modelType: HostCredentialProfile,
      }) as unknown as ZodObject<ZodRawShape>;
    const readSchema: ZodObject<ZodRawShape> = ModelSchema.getReadModelSchema({
      modelType: HostCredentialProfile,
    }) as unknown as ZodObject<ZodRawShape>;

    const createKeys: Array<string> = Object.keys(createSchema.shape);
    const readKeys: Array<string> = Object.keys(readSchema.shape);

    for (const colName of secretColumns) {
      const col: TableColumnMetadata = getTableColumn(instance, colName);
      expect(ModelSchema.isSecretColumn(col)).toBe(true);
      expect(createKeys).toContain(colName);
      // Write-only: never present in read schema so API/Terraform never reads secrets back.
      expect(readKeys).not.toContain(colName);
    }

    // Non-secret metadata + saved-secret indicators are readable.
    expect(readKeys).toEqual(
      expect.arrayContaining([
        "name",
        "protocol",
        "authMethod",
        "username",
        "isPasswordSet",
        "isSshPrivateKeySet",
        "isSnmpCommunitySet",
      ]),
    );
  });

  test("Host exposes agentless probe-collection configuration in create/update schemas while keeping status server-only", () => {
    const createSchema: ZodObject<ZodRawShape> =
      ModelSchema.getCreateModelSchema({
        modelType: Host,
      }) as unknown as ZodObject<ZodRawShape>;
    const updateSchema: ZodObject<ZodRawShape> =
      ModelSchema.getUpdateModelSchema({
        modelType: Host,
      }) as unknown as ZodObject<ZodRawShape>;
    const readSchema: ZodObject<ZodRawShape> = ModelSchema.getReadModelSchema({
      modelType: Host,
    }) as unknown as ZodObject<ZodRawShape>;

    const createKeys: Array<string> = Object.keys(createSchema.shape);
    const updateKeys: Array<string> = Object.keys(updateSchema.shape);
    const readKeys: Array<string> = Object.keys(readSchema.shape);

    const configurableFields: Array<string> = [
      "collectionMethod",
      "collectionProtocol",
      "collectionAddress",
      "collectionPort",
      "collectionUseTls",
      "collectionProbeId",
      "hostCredentialProfileId",
      "trustedIdentityFingerprint",
      "collectionIntervalInMinutes",
      "collectionOptions",
    ];

    for (const field of configurableFields) {
      expect(createKeys).toContain(field);
      expect(updateKeys).toContain(field);
      expect(readKeys).toContain(field);
    }

    // Server-owned telemetry/scheduling fields are readable but never writable by API/Terraform.
    const serverOnlyFields: Array<string> = [
      "collectionStatus",
      "collectionErrorCode",
      "collectionErrorMessage",
      "collectionSummary",
      "lastCollectionAt",
      "nextCollectionAt",
    ];

    for (const field of serverOnlyFields) {
      expect(readKeys).toContain(field);
      expect(createKeys).not.toContain(field);
      expect(updateKeys).not.toContain(field);
    }
  });
});

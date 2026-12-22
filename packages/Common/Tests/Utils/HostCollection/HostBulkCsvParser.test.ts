import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostBulkCsvParser, {
  BulkHostParseResult,
  MAX_BULK_IMPORT_HOSTS,
} from "../../../Utils/HostCollection/HostBulkCsvParser";
import { describe, expect, test } from "@jest/globals";

describe("HostBulkCsvParser (#13576)", () => {
  test("parses plain newline-separated host addresses with inline ports and comments", () => {
    const result: BulkHostParseResult = HostBulkCsvParser.parse({
      protocol: HostCollectionProtocol.SSH,
      input: `
# Web tier
10.0.1.10
10.0.1.11:2222
web-prod-03.internal
10.0.1.10
`,
    });

    expect(result.errors).toEqual([]);
    expect(result.duplicateCount).toBe(1);
    expect(result.rows).toHaveLength(3);
    expect(result.rows[0]).toMatchObject({
      address: "10.0.1.10",
      name: "10.0.1.10",
      port: 22,
    });
    expect(result.rows[1]).toMatchObject({
      address: "10.0.1.11",
      port: 2222,
    });
    expect(result.rows[2]).toMatchObject({
      address: "web-prod-03.internal",
      hostIdentifier: "web-prod-03.internal",
      port: 22,
    });
  });

  test("parses CSV with header, custom names, ports, and SHA-256 fingerprints", () => {
    const sampleHexFp: string =
      "01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF";
    const result: BulkHostParseResult = HostBulkCsvParser.parse({
      protocol: HostCollectionProtocol.WinRM,
      useTls: true,
      input: `address,name,port,trusted_fingerprint
10.0.2.10,"Windows App 01",5986,${sampleHexFp}
10.0.2.11,Windows App 02,,`,
    });

    expect(result.errors).toEqual([]);
    expect(result.rows).toHaveLength(2);
    expect(result.rows[0]).toMatchObject({
      address: "10.0.2.10",
      name: "Windows App 01",
      hostIdentifier: "windows app 01",
      port: 5986,
      trustedIdentityFingerprint: sampleHexFp,
    });
    expect(result.rows[1]).toMatchObject({
      address: "10.0.2.11",
      name: "Windows App 02",
      port: 5986,
    });
  });

  test("reports invalid addresses, ports, and fingerprints per line without crashing", () => {
    const result: BulkHostParseResult = HostBulkCsvParser.parse({
      protocol: HostCollectionProtocol.SSH,
      input: `address,name,port,trusted_fingerprint
10.0.1.10,good-host,22,
ftp://bad-scheme.example,bad-addr,22,
10.0.1.12,bad-port,99999,
10.0.1.13,bad-fp,22,not-a-fingerprint`,
    });

    expect(result.rows).toHaveLength(1);
    expect(result.errors).toHaveLength(3);
    expect(result.errors[0]!.line).toBe(3);
    expect(result.errors[1]!.line).toBe(4);
    expect(result.errors[2]!.line).toBe(5);
  });

  test("caps a single import batch cleanly at MAX_BULK_IMPORT_HOSTS", () => {
    const manyLines: Array<string> = [];

    for (let i: number = 1; i <= MAX_BULK_IMPORT_HOSTS + 15; i++) {
      manyLines.push(`host-${i}.internal`);
    }

    const result: BulkHostParseResult = HostBulkCsvParser.parse({
      protocol: HostCollectionProtocol.SNMP,
      input: manyLines.join("\n"),
    });

    expect(result.rows).toHaveLength(MAX_BULK_IMPORT_HOSTS);
    expect(result.truncatedCount).toBe(15);
  });
});

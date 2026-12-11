import HostCollectionAddress, {
  HostAddressParseOutcome,
} from "./HostCollectionAddress";
import HostIdentityFingerprint from "./HostIdentityFingerprint";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../Types/HostCollection/HostCollectionProtocol";

/*
 * Pure parser and validator for bulk agentless host onboarding (CSV or
 * newline-separated host list, #13576).
 *
 * Accepts:
 *   - Plain lines: one IP address or DNS hostname per line (`10.0.1.10`,
 *     `web-01.internal`, `10.0.1.10:2222`, `[2001:db8::1]:2222`).
 *   - CSV lines (with or without a header row):
 *       address,name,port,trusted_fingerprint
 *
 * Comments (`# ...`) and blank lines are ignored; duplicate addresses are
 * skipped cleanly so operators can paste inventory exports directly.
 */

export const MAX_BULK_IMPORT_HOSTS: number = 250;

export interface ParsedBulkHostRow {
  line: number;
  address: string;
  name: string;
  hostIdentifier: string;
  port: number;
  trustedIdentityFingerprint?: string | undefined;
}

export interface BulkHostParseError {
  line: number;
  raw: string;
  reason: string;
}

export interface BulkHostParseResult {
  rows: Array<ParsedBulkHostRow>;
  errors: Array<BulkHostParseError>;
  duplicateCount: number;
  truncatedCount: number;
}

const HEADER_NAMES: ReadonlySet<string> = new Set<string>([
  "address",
  "host",
  "hostname",
  "ip",
  "ip_address",
  "target",
]);

function splitCsvLine(line: string): Array<string> {
  const fields: Array<string> = [];
  let current: string = "";
  let inQuotes: boolean = false;

  for (let i: number = 0; i < line.length; i++) {
    const ch: string = line[i]!;

    if (ch === '"') {
      if (inQuotes && line[i + 1] === '"') {
        current += '"';
        i += 1;
      } else {
        inQuotes = !inQuotes;
      }
      continue;
    }

    if (ch === "," && !inQuotes) {
      fields.push(current.trim());
      current = "";
      continue;
    }

    current += ch;
  }

  fields.push(current.trim());
  return fields;
}

export default class HostBulkCsvParser {
  public static parse(params: {
    input: string;
    protocol: HostCollectionProtocol;
    defaultPort?: number | undefined;
    useTls?: boolean | undefined;
  }): BulkHostParseResult {
    const defaultPort: number =
      params.defaultPort ??
      HostCollectionProtocolUtil.getDefaultPort({
        protocol: params.protocol,
        useTls: params.useTls,
      });

    const rows: Array<ParsedBulkHostRow> = [];
    const errors: Array<BulkHostParseError> = [];
    let duplicateCount: number = 0;
    let truncatedCount: number = 0;
    const seenAddresses: Set<string> = new Set();

    const lines: Array<string> = (params.input || "").split(/\r?\n/);

    let addrCol: number = 0;
    let nameCol: number = 1;
    let portCol: number = 2;
    let fpCol: number = 3;
    let checkedHeader: boolean = false;

    for (let idx: number = 0; idx < lines.length; idx++) {
      const lineNum: number = idx + 1;
      const rawLine: string = lines[idx]!.trim();

      if (!rawLine || rawLine.startsWith("#")) {
        continue;
      }

      const cols: Array<string> = splitCsvLine(rawLine);

      if (!checkedHeader) {
        checkedHeader = true;
        const lowerCols: Array<string> = cols.map((c: string): string => {
          return c.toLowerCase().replace(/\s+/g, "_");
        });

        if (HEADER_NAMES.has(lowerCols[0] || "")) {
          addrCol = 0;
          const foundName: number = lowerCols.findIndex(
            (c: string): boolean => {
              return c === "name" || c === "display_name" || c === "label";
            },
          );
          const foundPort: number = lowerCols.findIndex(
            (c: string): boolean => {
              return c === "port";
            },
          );
          const foundFp: number = lowerCols.findIndex((c: string): boolean => {
            return (
              c === "trusted_fingerprint" ||
              c === "fingerprint" ||
              c === "host_key" ||
              c === "certificate_fingerprint"
            );
          });

          nameCol = foundName >= 0 ? foundName : -1;
          portCol = foundPort >= 0 ? foundPort : -1;
          fpCol = foundFp >= 0 ? foundFp : -1;
          continue;
        }
      }

      const rawAddrField: string = (cols[addrCol] || "").trim();

      if (!rawAddrField) {
        errors.push({
          line: lineNum,
          raw: rawLine,
          reason: "Missing host address.",
        });
        continue;
      }

      let explicitPort: number | undefined = undefined;

      if (portCol >= 0 && cols[portCol]) {
        const parsedPort: number = Number(cols[portCol]);

        if (
          !Number.isInteger(parsedPort) ||
          parsedPort < 1 ||
          parsedPort > 65535
        ) {
          errors.push({
            line: lineNum,
            raw: rawLine,
            reason: `Invalid port "${cols[portCol]}" (must be 1-65535).`,
          });
          continue;
        }

        explicitPort = parsedPort;
      }

      const addressCheck: HostAddressParseOutcome = HostCollectionAddress.parse(
        {
          rawAddress: rawAddrField,
          protocol: params.protocol,
          port:
            explicitPort ??
            (rawAddrField.includes(":") ? undefined : defaultPort),
          useTls: params.useTls,
        },
      );

      if (!addressCheck.result || addressCheck.error) {
        errors.push({
          line: lineNum,
          raw: rawLine,
          reason: addressCheck.error || "Invalid host address.",
        });
        continue;
      }

      const normalizedAddress: string = addressCheck.result.address;
      const resolvedPort: number = addressCheck.result.port;
      const dedupeKey: string = normalizedAddress.toLowerCase();

      if (seenAddresses.has(dedupeKey)) {
        duplicateCount += 1;
        continue;
      }

      let normalizedFingerprint: string | undefined = undefined;

      if (fpCol >= 0 && cols[fpCol]) {
        const fp: string | null = HostIdentityFingerprint.normalize(
          cols[fpCol],
        );

        if (!fp) {
          errors.push({
            line: lineNum,
            raw: rawLine,
            reason:
              "Invalid SHA-256 fingerprint (expected SHA256:... or 32 colon-separated hex pairs).",
          });
          continue;
        }

        normalizedFingerprint = fp;
      }

      if (rows.length >= MAX_BULK_IMPORT_HOSTS) {
        truncatedCount += 1;
        continue;
      }

      seenAddresses.add(dedupeKey);

      const displayName: string = (
        nameCol >= 0 && cols[nameCol] ? cols[nameCol]! : normalizedAddress
      ).trim();
      const row: ParsedBulkHostRow = {
        line: lineNum,
        address: normalizedAddress,
        name: displayName,
        hostIdentifier: displayName.toLowerCase(),
        port: resolvedPort,
      };

      if (normalizedFingerprint) {
        row.trustedIdentityFingerprint = normalizedFingerprint;
      }

      rows.push(row);
    }

    return {
      rows,
      errors,
      duplicateCount,
      truncatedCount,
    };
  }
}

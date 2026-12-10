import HostOtlpMetricBuilder, {
  HostCpuUtilizationSnapshot,
  HostDiskSnapshot,
  HostFilesystemSnapshot,
  HostMemorySnapshot,
  HostMetricsSnapshot,
  HostNetworkInterfaceSnapshot,
  HostOtlpBuildResult,
  HostProcessSnapshot,
  HostSwapSnapshot,
  HostWindowsServiceSnapshot,
} from "./HostOtlpMetricBuilder";
import {
  HostHttpClient,
  HostHttpResponse,
  MappedHostTlsError,
  createHostHttpClient,
  mapTlsOrNetworkError,
} from "./HostTlsHelper";
import {
  NtlmType2Challenge,
  createNtlmType1Header,
  createNtlmType3Header,
  parseNtlmType2Header,
} from "./NtlmAuth";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionCredentials,
  HostCollectionJob,
  HostCollectionOptions,
  HostCollectionReport,
  HostCollectionSummary,
  HostConnectionTestJob,
  HostConnectionTestReport,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
import crypto from "crypto";

/*
 * Read-only Windows WinRM / WMI (WS-Man) agentless host collector (#13572).
 *
 * Security & operational invariants:
 *   1. Strictly read-only WS-Man WQL Enumerate/Pull queries against root\cimv2
 *      — never opens a remote shell, never invokes cmd.exe or powershell.exe.
 *   2. HTTPS (5986) by default with strict TLS certificate validation / SHA-256
 *      pinning via HostTlsHelper BEFORE any credentials are sent.
 *   3. Single authentication attempt (Basic over HTTPS or NTLMv2 handshake on
 *      a keep-alive socket). HTTP 401 returns AuthenticationFailed immediately
 *      with zero retries so Active Directory accounts are never locked out.
 *   4. Emits standard OpenTelemetry host metrics (`system.*`, `process.*`,
 *      `windows.service.status`) identical to otelcol-contrib on Windows.
 */

const WSMAN_PATH: string = "/wsman";
const WSMAN_CONTENT_TYPE: string = "application/soap+xml;charset=UTF-8";
const DEFAULT_MAX_PROCESSES: number = 25;
const HARD_MAX_PROCESSES: number = 100;
const MAX_PULL_PAGES: number = 8;

const XML_ENTITY_NUMERIC_HEX: RegExp = /&#x([0-9a-fA-F]{1,6});/g;
const XML_ENTITY_NUMERIC_DEC: RegExp = /&#([0-9]{1,7});/g;
const WMI_DATETIME_PATTERN: RegExp =
  /^(\d{4})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})\.(\d{6})([+-])(\d{3})$/;
const ISO_DATETIME_PATTERN: RegExp = /^\d{4}-\d{2}-\d{2}T/;

export type WmiRow = Record<string, string>;

export class WinRmFailure extends Error {
  public readonly errorCode: HostCollectionErrorCode;
  public readonly presentedIdentity?: HostPresentedIdentity | undefined;

  public constructor(data: {
    errorCode: HostCollectionErrorCode;
    message: string;
    presentedIdentity?: HostPresentedIdentity | undefined;
  }) {
    super(data.message);
    this.name = "WinRmFailure";
    this.errorCode = data.errorCode;
    this.presentedIdentity = data.presentedIdentity;
  }
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

export function decodeXmlEntities(value: string): string {
  return value
    .replace(XML_ENTITY_NUMERIC_HEX, (_m: string, hex: string): string => {
      return String.fromCodePoint(parseInt(hex, 16));
    })
    .replace(XML_ENTITY_NUMERIC_DEC, (_m: string, dec: string): string => {
      return String.fromCodePoint(parseInt(dec, 10));
    })
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, "&");
}

function buildWsManEnumerateEnvelope(params: {
  endpointUrl: string;
  wql: string;
  maxElements?: number | undefined;
}): string {
  const messageId: string = `uuid:${crypto.randomUUID()}`;
  const maxElements: number = params.maxElements ?? 512;

  return (
    `<?xml version="1.0" encoding="UTF-8"?>` +
    `<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" ` +
    `xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" ` +
    `xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" ` +
    `xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration">` +
    `<s:Header>` +
    `<a:To>${escapeXml(params.endpointUrl)}</a:To>` +
    `<w:ResourceURI s:mustUnderstand="true">http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/*</w:ResourceURI>` +
    `<a:ReplyTo><a:Address s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo>` +
    `<a:Action s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/09/enumeration/Enumerate</a:Action>` +
    `<w:MaxEnvelopeSize s:mustUnderstand="true">512000</w:MaxEnvelopeSize>` +
    `<a:MessageID>${messageId}</a:MessageID>` +
    `<w:OperationTimeout>PT20S</w:OperationTimeout>` +
    `</s:Header>` +
    `<s:Body>` +
    `<n:Enumerate>` +
    `<w:OptimizeEnumeration/>` +
    `<w:MaxElements>${maxElements}</w:MaxElements>` +
    `<w:Filter Dialect="http://schemas.microsoft.com/wbem/wsman/1/WQL">${escapeXml(params.wql)}</w:Filter>` +
    `</n:Enumerate>` +
    `</s:Body>` +
    `</s:Envelope>`
  );
}

function buildWsManPullEnvelope(params: {
  endpointUrl: string;
  enumerationContext: string;
  maxElements?: number | undefined;
}): string {
  const messageId: string = `uuid:${crypto.randomUUID()}`;
  const maxElements: number = params.maxElements ?? 512;

  return (
    `<?xml version="1.0" encoding="UTF-8"?>` +
    `<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" ` +
    `xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" ` +
    `xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" ` +
    `xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration">` +
    `<s:Header>` +
    `<a:To>${escapeXml(params.endpointUrl)}</a:To>` +
    `<w:ResourceURI s:mustUnderstand="true">http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/*</w:ResourceURI>` +
    `<a:ReplyTo><a:Address s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo>` +
    `<a:Action s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/09/enumeration/Pull</a:Action>` +
    `<w:MaxEnvelopeSize s:mustUnderstand="true">512000</w:MaxEnvelopeSize>` +
    `<a:MessageID>${messageId}</a:MessageID>` +
    `<w:OperationTimeout>PT20S</w:OperationTimeout>` +
    `</s:Header>` +
    `<s:Body>` +
    `<n:Pull>` +
    `<n:EnumerationContext>${escapeXml(params.enumerationContext)}</n:EnumerationContext>` +
    `<n:MaxElements>${maxElements}</n:MaxElements>` +
    `</n:Pull>` +
    `</s:Body>` +
    `</s:Envelope>`
  );
}

/*
 * Lightweight linear XML scanner for WS-Man Enumerate/Pull responses.
 * Extracts WMI item elements and their immediate child property values
 * without unbounded backtracking regexes.
 */
function stripXmlNamespace(tagName: string): string {
  const colonIdx: number = tagName.indexOf(":");
  return colonIdx >= 0 ? tagName.slice(colonIdx + 1) : tagName;
}

function findTagBlocks(xml: string, localTagName: string): Array<string> {
  const results: Array<string> = [];
  let cursor: number = 0;

  while (cursor < xml.length) {
    const lt: number = xml.indexOf("<", cursor);

    if (lt < 0) {
      break;
    }

    const gt: number = xml.indexOf(">", lt + 1);

    if (gt < 0) {
      break;
    }

    const tagHeader: string = xml.slice(lt + 1, gt).trim();

    if (
      tagHeader.startsWith("/") ||
      tagHeader.startsWith("?") ||
      tagHeader.startsWith("!")
    ) {
      cursor = gt + 1;
      continue;
    }

    const selfClosing: boolean = tagHeader.endsWith("/");
    const spaceIdx: number = tagHeader.search(/\s/);
    const rawName: string = (
      spaceIdx >= 0 ? tagHeader.slice(0, spaceIdx) : tagHeader
    ).replace(/\/$/, "");
    const localName: string = stripXmlNamespace(rawName);

    if (localName !== localTagName) {
      cursor = gt + 1;
      continue;
    }

    if (selfClosing) {
      results.push("");
      cursor = gt + 1;
      continue;
    }

    // Scan forward to matching closing tag of same rawName.
    const closeToken: string = `</${rawName}>`;
    const closeIdx: number = xml.indexOf(closeToken, gt + 1);

    if (closeIdx < 0) {
      cursor = gt + 1;
      continue;
    }

    results.push(xml.slice(gt + 1, closeIdx));
    cursor = closeIdx + closeToken.length;
  }

  return results;
}

function parseDirectChildProperties(innerXml: string): WmiRow {
  const row: WmiRow = {};
  let cursor: number = 0;

  while (cursor < innerXml.length) {
    const lt: number = innerXml.indexOf("<", cursor);

    if (lt < 0) {
      break;
    }

    const gt: number = innerXml.indexOf(">", lt + 1);

    if (gt < 0) {
      break;
    }

    const tagHeader: string = innerXml.slice(lt + 1, gt).trim();

    if (
      tagHeader.startsWith("/") ||
      tagHeader.startsWith("?") ||
      tagHeader.startsWith("!")
    ) {
      cursor = gt + 1;
      continue;
    }

    const selfClosing: boolean = tagHeader.endsWith("/");
    const spaceIdx: number = tagHeader.search(/\s/);
    const rawName: string = (
      spaceIdx >= 0 ? tagHeader.slice(0, spaceIdx) : tagHeader
    ).replace(/\/$/, "");
    const localName: string = stripXmlNamespace(rawName);

    if (selfClosing) {
      cursor = gt + 1;
      continue;
    }

    const closeToken: string = `</${rawName}>`;
    const closeIdx: number = innerXml.indexOf(closeToken, gt + 1);

    if (closeIdx < 0) {
      cursor = gt + 1;
      continue;
    }

    const body: string = innerXml.slice(gt + 1, closeIdx);

    // WMI CIM_DateTime fields wrap the ISO value inside <cim:Datetime>...</cim:Datetime>.
    if (body.includes("<")) {
      const dtBlocks: Array<string> = findTagBlocks(body, "Datetime");

      if (dtBlocks.length > 0 && dtBlocks[0]!.trim()) {
        row[localName] = decodeXmlEntities(dtBlocks[0]!.trim());
      }
    } else {
      row[localName] = decodeXmlEntities(body.trim());
    }

    cursor = closeIdx + closeToken.length;
  }

  return row;
}

export interface ParsedWsManPage {
  rows: Array<WmiRow>;
  enumerationContext?: string | undefined;
  endOfSequence: boolean;
  faultReason?: string | undefined;
}

export function parseWsManXmlResponse(xml: string): ParsedWsManPage {
  const faults: Array<string> = findTagBlocks(xml, "Fault");

  if (faults.length > 0) {
    const faultXml: string = faults[0]!;
    const texts: Array<string> = findTagBlocks(faultXml, "Text");
    const reason: string =
      texts.length > 0
        ? decodeXmlEntities(texts[0]!.trim())
        : "WinRM SOAP Fault returned by host.";

    return {
      rows: [],
      endOfSequence: true,
      faultReason: reason,
    };
  }

  const itemsContainers: Array<string> = findTagBlocks(xml, "Items");
  const rows: Array<WmiRow> = [];

  for (const container of itemsContainers) {
    let cursor: number = 0;

    while (cursor < container.length) {
      const lt: number = container.indexOf("<", cursor);

      if (lt < 0) {
        break;
      }

      const gt: number = container.indexOf(">", lt + 1);

      if (gt < 0) {
        break;
      }

      const tagHeader: string = container.slice(lt + 1, gt).trim();

      if (
        tagHeader.startsWith("/") ||
        tagHeader.startsWith("?") ||
        tagHeader.startsWith("!")
      ) {
        cursor = gt + 1;
        continue;
      }

      const selfClosing: boolean = tagHeader.endsWith("/");
      const spaceIdx: number = tagHeader.search(/\s/);
      const rawName: string = (
        spaceIdx >= 0 ? tagHeader.slice(0, spaceIdx) : tagHeader
      ).replace(/\/$/, "");

      if (selfClosing) {
        cursor = gt + 1;
        continue;
      }

      const closeToken: string = `</${rawName}>`;
      const closeIdx: number = container.indexOf(closeToken, gt + 1);

      if (closeIdx < 0) {
        break;
      }

      const itemBody: string = container.slice(gt + 1, closeIdx);
      const parsedRow: WmiRow = parseDirectChildProperties(itemBody);

      if (Object.keys(parsedRow).length > 0) {
        rows.push(parsedRow);
      }

      cursor = closeIdx + closeToken.length;
    }
  }

  const endBlocks: Array<string> = findTagBlocks(xml, "EndOfSequence");
  const endOfSequence: boolean = endBlocks.length > 0;
  const ctxBlocks: Array<string> = findTagBlocks(xml, "EnumerationContext");
  const ctxValue: string | undefined =
    !endOfSequence && ctxBlocks.length > 0 && ctxBlocks[0]!.trim().length > 0
      ? decodeXmlEntities(ctxBlocks[0]!.trim())
      : undefined;

  return {
    rows,
    enumerationContext: ctxValue,
    endOfSequence,
  };
}

export function parseWmiDatetimeToMs(value: string | undefined): number | null {
  if (!value) {
    return null;
  }

  const trimmed: string = value.trim();

  if (ISO_DATETIME_PATTERN.test(trimmed)) {
    const parsed: number = Date.parse(trimmed);
    return Number.isNaN(parsed) ? null : parsed;
  }

  const match: RegExpMatchArray | null = trimmed.match(WMI_DATETIME_PATTERN);

  if (!match) {
    return null;
  }

  const year: number = Number(match[1]);
  const month: number = Number(match[2]) - 1;
  const day: number = Number(match[3]);
  const hour: number = Number(match[4]);
  const minute: number = Number(match[5]);
  const second: number = Number(match[6]);
  const sign: number = match[8] === "-" ? -1 : 1;
  const tzOffsetMinutes: number = sign * Number(match[9]);

  const utcMs: number =
    Date.UTC(year, month, day, hour, minute, second) -
    tzOffsetMinutes * 60 * 1000;

  return Number.isFinite(utcMs) ? utcMs : null;
}

export function mapWindowsServiceStateCode(state: string | undefined): number {
  switch ((state || "").trim().toLowerCase()) {
    case "stopped":
      return 1;
    case "start pending":
      return 2;
    case "stop pending":
      return 3;
    case "running":
      return 4;
    case "continue pending":
      return 5;
    case "pause pending":
      return 6;
    case "paused":
      return 7;
    default:
      return 1;
  }
}

export function mapWindowsServiceStartMode(
  mode: string | undefined,
): string | undefined {
  switch ((mode || "").trim().toLowerCase()) {
    case "auto":
    case "automatic":
      return "auto_start";
    case "manual":
      return "demand_start";
    case "disabled":
      return "disabled";
    case "boot":
      return "boot_start";
    case "system":
      return "system_start";
    default:
      return undefined;
  }
}

function readNum(row: WmiRow | undefined, key: string): number | undefined {
  if (!row || row[key] === undefined || row[key] === "") {
    return undefined;
  }

  const parsed: number = Number(row[key]);
  return Number.isFinite(parsed) ? parsed : undefined;
}

export interface WinRmCollectedWmiData {
  osRows: Array<WmiRow>;
  computerRows: Array<WmiRow>;
  cpuRows: Array<WmiRow>;
  logicalDiskRows: Array<WmiRow>;
  networkRows: Array<WmiRow>;
  diskIoRows: Array<WmiRow>;
  serviceRows: Array<WmiRow>;
  processRows: Array<WmiRow>;
}

export function buildWinRmHostSnapshot(params: {
  data: WinRmCollectedWmiData;
  hostIdentifier: string;
  collectedAtMs: number;
  options?: HostCollectionOptions | undefined;
}): {
  snapshot: HostMetricsSnapshot;
  summary: HostCollectionSummary;
} {
  const osRow: WmiRow | undefined = params.data.osRows[0];
  const compRow: WmiRow | undefined = params.data.computerRows[0];
  const cpuRow: WmiRow | undefined = params.data.cpuRows[0];

  const hostname: string | undefined =
    osRow?.["CSName"] || compRow?.["Name"] || undefined;
  const osDescription: string | undefined = osRow?.["Caption"] || undefined;
  const osVersion: string | undefined = osRow?.["Version"] || undefined;
  const rawArch: string | undefined = osRow?.["OSArchitecture"] || undefined;
  const arch: string | undefined = rawArch
    ? rawArch.toLowerCase().includes("64")
      ? "amd64"
      : rawArch.toLowerCase().includes("arm")
        ? "arm64"
        : rawArch
    : undefined;

  const cpuCores: number | undefined = readNum(
    compRow,
    "NumberOfLogicalProcessors",
  );

  // CPU utilization from Win32_PerfFormattedData_PerfOS_Processor (_Total)
  let cpuUtilization: HostCpuUtilizationSnapshot | undefined = undefined;

  if (cpuRow) {
    const userPct: number | undefined = readNum(cpuRow, "PercentUserTime");
    const privPct: number | undefined = readNum(
      cpuRow,
      "PercentPrivilegedTime",
    );
    const idlePct: number | undefined = readNum(cpuRow, "PercentIdleTime");
    const interruptPct: number | undefined = readNum(
      cpuRow,
      "PercentInterruptTime",
    );
    const procPct: number | undefined = readNum(cpuRow, "PercentProcessorTime");

    if (
      userPct !== undefined ||
      privPct !== undefined ||
      procPct !== undefined
    ) {
      const user: number = Math.min(
        1,
        Math.max(0, (userPct ?? procPct ?? 0) / 100),
      );
      const system: number = Math.min(1, Math.max(0, (privPct ?? 0) / 100));
      const idle: number =
        idlePct !== undefined
          ? Math.min(1, Math.max(0, idlePct / 100))
          : Math.max(0, 1 - user - system);

      cpuUtilization = {
        user,
        system,
        idle,
      };

      if (interruptPct !== undefined) {
        cpuUtilization.interrupt = Math.min(1, Math.max(0, interruptPct / 100));
      }
    }
  }

  // Memory (Win32_OperatingSystem reports KB)
  let memory: HostMemorySnapshot | undefined = undefined;
  const totalMemKb: number | undefined = readNum(
    osRow,
    "TotalVisibleMemorySize",
  );
  const freeMemKb: number | undefined = readNum(osRow, "FreePhysicalMemory");

  if (totalMemKb && totalMemKb > 0) {
    const totalBytes: number = totalMemKb * 1024;
    const freeBytes: number = Math.min(totalBytes, (freeMemKb ?? 0) * 1024);
    const usedBytes: number = Math.max(0, totalBytes - freeBytes);

    memory = {
      totalBytes,
      usedBytes,
      freeBytes,
    };
  }

  // Pagefile / swap derived from Virtual - Visible physical memory
  let swap: HostSwapSnapshot | undefined = undefined;
  const totalVirtKb: number | undefined = readNum(
    osRow,
    "TotalVirtualMemorySize",
  );
  const freeVirtKb: number | undefined = readNum(osRow, "FreeVirtualMemory");

  if (totalVirtKb && totalMemKb && totalVirtKb > totalMemKb) {
    const swapTotalBytes: number = (totalVirtKb - totalMemKb) * 1024;
    const swapFreeBytes: number = Math.min(
      swapTotalBytes,
      Math.max(0, ((freeVirtKb ?? 0) - (freeMemKb ?? 0)) * 1024),
    );
    const swapUsedBytes: number = Math.max(0, swapTotalBytes - swapFreeBytes);

    swap = {
      usedBytes: swapUsedBytes,
      freeBytes: swapFreeBytes,
      device: "pagefile",
    };
  }

  // Uptime
  let uptimeSeconds: number | undefined = undefined;
  const bootMs: number | null = parseWmiDatetimeToMs(osRow?.["LastBootUpTime"]);
  const localMs: number | null = parseWmiDatetimeToMs(osRow?.["LocalDateTime"]);

  if (bootMs !== null) {
    const refMs: number = localMs ?? params.collectedAtMs;

    if (refMs >= bootMs) {
      uptimeSeconds = Math.floor((refMs - bootMs) / 1000);
    }
  }

  // Logical fixed disks -> filesystems
  const includeSet: ReadonlySet<string> | null =
    params.options?.includeMountpoints &&
    params.options.includeMountpoints.length > 0
      ? new Set(params.options.includeMountpoints)
      : null;
  const excludeSet: ReadonlySet<string> = new Set(
    params.options?.excludeMountpoints || [],
  );

  const filesystems: Array<HostFilesystemSnapshot> = [];

  for (const row of params.data.logicalDiskRows) {
    const driveId: string = (row["DeviceID"] || "").trim();
    const totalBytes: number | undefined = readNum(row, "Size");
    const freeBytes: number | undefined = readNum(row, "FreeSpace");

    if (!driveId || !totalBytes || totalBytes <= 0 || freeBytes === undefined) {
      continue;
    }

    if (excludeSet.has(driveId)) {
      continue;
    }

    if (includeSet && !includeSet.has(driveId)) {
      continue;
    }

    const usedBytes: number = Math.max(0, totalBytes - freeBytes);
    const fsEntry: HostFilesystemSnapshot = {
      mountpoint: driveId,
      device: driveId,
      totalBytes,
      usedBytes,
      freeBytes,
    };

    if (row["FileSystem"]) {
      fsEntry.fsType = row["FileSystem"];
    }

    filesystems.push(fsEntry);
  }

  // Network interfaces (raw cumulative bytes)
  const networkInterfaces: Array<HostNetworkInterfaceSnapshot> = [];

  for (const row of params.data.networkRows) {
    const name: string = (row["Name"] || "").trim();
    const rx: number | undefined = readNum(row, "BytesReceivedPersec");
    const tx: number | undefined = readNum(row, "BytesSentPersec");

    if (!name || rx === undefined || tx === undefined) {
      continue;
    }

    networkInterfaces.push({
      device: name,
      receiveBytes: rx,
      transmitBytes: tx,
      startTimeMs: params.collectedAtMs,
    });
  }

  // Disk I/O (raw cumulative bytes)
  const disks: Array<HostDiskSnapshot> = [];

  for (const row of params.data.diskIoRows) {
    const name: string = (row["Name"] || "").trim();

    if (!name || name === "_Total") {
      continue;
    }

    const readBytes: number | undefined = readNum(row, "DiskReadBytesPersec");
    const writeBytes: number | undefined = readNum(row, "DiskWriteBytesPersec");

    if (readBytes === undefined || writeBytes === undefined) {
      continue;
    }

    disks.push({
      device: name,
      readBytes,
      writeBytes,
      startTimeMs: params.collectedAtMs,
    });
  }

  // Process count
  const numProcesses: number | undefined = readNum(osRow, "NumberOfProcesses");
  const processCountsByStatus: Record<string, number> | undefined =
    numProcesses !== undefined && numProcesses > 0
      ? { running: Math.round(numProcesses) }
      : undefined;

  // Windows services
  const windowsServices: Array<HostWindowsServiceSnapshot> = [];

  for (const row of params.data.serviceRows) {
    const name: string = (row["Name"] || "").trim();

    if (!name) {
      continue;
    }

    const svc: HostWindowsServiceSnapshot = {
      name,
      statusCode: mapWindowsServiceStateCode(row["State"]),
    };
    const startMode: string | undefined = mapWindowsServiceStartMode(
      row["StartMode"],
    );

    if (startMode) {
      svc.startupMode = startMode;
    }

    windowsServices.push(svc);
  }

  // Optional top processes
  const effectiveCores: number = Math.max(1, cpuCores || 1);
  const maxProcs: number = Math.min(
    HARD_MAX_PROCESSES,
    Math.max(
      1,
      Math.floor(params.options?.maxProcesses ?? DEFAULT_MAX_PROCESSES),
    ),
  );
  const processes: Array<HostProcessSnapshot> = params.data.processRows
    .filter((row: WmiRow): boolean => {
      const name: string = (row["Name"] || "").trim();
      return Boolean(name) && name !== "_Total" && name !== "Idle";
    })
    .map((row: WmiRow): HostProcessSnapshot => {
      const pcpu: number = readNum(row, "PercentProcessorTime") ?? 0;
      const rss: number | undefined = readNum(row, "WorkingSetPrivate");

      const proc: HostProcessSnapshot = {
        pid: (row["IDProcess"] || "0").trim(),
        executableName: (row["Name"] || "").trim(),
        cpuUtilization: Math.min(1, Math.max(0, pcpu / (100 * effectiveCores))),
      };

      if (rss !== undefined && rss >= 0) {
        proc.memoryRssBytes = Math.round(rss);
      }

      return proc;
    })
    .sort((a: HostProcessSnapshot, b: HostProcessSnapshot): number => {
      return (b.cpuUtilization ?? 0) - (a.cpuUtilization ?? 0);
    })
    .slice(0, maxProcs);

  const snapshot: HostMetricsSnapshot = {
    hostIdentifier: params.hostIdentifier,
    collectedAtMs: params.collectedAtMs,
    protocol: HostCollectionProtocol.WinRM,
    osType: "windows",
    osDescription,
    osVersion,
    arch,
    cpuCores,
    cpuUtilization,
    memory,
    swap,
    uptimeSeconds,
    filesystems: filesystems.length > 0 ? filesystems : undefined,
    networkInterfaces:
      networkInterfaces.length > 0 ? networkInterfaces : undefined,
    disks: disks.length > 0 ? disks : undefined,
    processCountsByStatus,
    processes: processes.length > 0 ? processes : undefined,
    windowsServices: windowsServices.length > 0 ? windowsServices : undefined,
  };

  const summary: HostCollectionSummary = {
    osType: "windows",
    filesystemCount: filesystems.length,
    serviceCount: windowsServices.length,
  };

  if (hostname) {
    summary.hostname = hostname;
  }

  if (osDescription) {
    summary.osDescription = osDescription;
  }

  if (osVersion) {
    summary.osVersion = osVersion;
  }

  if (arch) {
    summary.arch = arch;
  }

  if (cpuCores !== undefined) {
    summary.cpuCores = cpuCores;
  }

  if (cpuUtilization) {
    summary.cpuPercent =
      Math.round((cpuUtilization.user + cpuUtilization.system) * 1000) / 10;
  }

  if (memory && memory.totalBytes > 0) {
    summary.totalMemoryBytes = memory.totalBytes;
    summary.memoryPercent =
      Math.round((memory.usedBytes / memory.totalBytes) * 1000) / 10;
  }

  return { snapshot, summary };
}

class WinRmSession {
  private readonly client: HostHttpClient;
  private readonly endpointUrl: string;
  private readonly credentials: HostCollectionCredentials;
  private ntlmAuthenticated: boolean = false;

  public constructor(params: {
    client: HostHttpClient;
    address: string;
    port: number;
    useTls: boolean;
    credentials: HostCollectionCredentials;
  }) {
    this.client = params.client;
    this.endpointUrl = `${params.useTls ? "https" : "http"}://${params.address}:${params.port}${WSMAN_PATH}`;
    this.credentials = params.credentials;
  }

  private getBasicAuthHeader(): string {
    const raw: string = `${this.credentials.username || ""}:${this.credentials.password || ""}`;
    return `Basic ${Buffer.from(raw, "utf8").toString("base64")}`;
  }

  private async postSoap(soapBody: string): Promise<string> {
    if (this.credentials.authMethod === HostCredentialAuthMethod.WinRmBasic) {
      const response: HostHttpResponse = await this.client.request({
        method: "POST",
        path: WSMAN_PATH,
        headers: {
          "Content-Type": WSMAN_CONTENT_TYPE,
          Authorization: this.getBasicAuthHeader(),
        },
        body: soapBody,
      });

      return this.validateSoapHttpResponse(response);
    }

    if (this.credentials.authMethod !== HostCredentialAuthMethod.WinRmNtlm) {
      throw new WinRmFailure({
        errorCode: HostCollectionErrorCode.AuthenticationFailed,
        message: `Unsupported WinRM auth method: ${this.credentials.authMethod}.`,
      });
    }

    // If this keep-alive connection already completed NTLM auth, send SOAP directly.
    if (this.ntlmAuthenticated) {
      const direct: HostHttpResponse = await this.client.request({
        method: "POST",
        path: WSMAN_PATH,
        headers: {
          "Content-Type": WSMAN_CONTENT_TYPE,
        },
        body: soapBody,
      });

      if (direct.statusCode !== 401) {
        return this.validateSoapHttpResponse(direct);
      }

      this.ntlmAuthenticated = false;
    }

    // Step 1: NTLM Type 1 Negotiate (no credentials sent).
    const type1Res: HostHttpResponse = await this.client.request({
      method: "POST",
      path: WSMAN_PATH,
      headers: {
        "Content-Type": WSMAN_CONTENT_TYPE,
        Authorization: createNtlmType1Header({
          domain: this.credentials.winRmDomain,
        }),
      },
      body: "",
    });

    if (type1Res.statusCode !== 401) {
      return this.validateSoapHttpResponse(type1Res);
    }

    const challenge: NtlmType2Challenge | null = parseNtlmType2Header(
      type1Res.headers["www-authenticate"],
    );

    if (!challenge) {
      throw new WinRmFailure({
        errorCode: HostCollectionErrorCode.AuthenticationFailed,
        message:
          'Windows WinRM server did not advertise an NTLM challenge. Verify NTLM auth is enabled on the WinRM service (`winrm set winrm/config/service/auth @{Negotiate="true"}`).',
      });
    }

    // Step 2: Single NTLM Type 3 Authenticate on the same keep-alive socket.
    const type3Header: string = createNtlmType3Header({
      username: this.credentials.username || "",
      password: this.credentials.password || "",
      domain: this.credentials.winRmDomain,
      challenge,
    });

    const type3Res: HostHttpResponse = await this.client.request({
      method: "POST",
      path: WSMAN_PATH,
      headers: {
        "Content-Type": WSMAN_CONTENT_TYPE,
        Authorization: type3Header,
      },
      body: soapBody,
    });

    const validatedBody: string = this.validateSoapHttpResponse(type3Res);
    this.ntlmAuthenticated = true;
    return validatedBody;
  }

  private validateSoapHttpResponse(res: HostHttpResponse): string {
    if (res.statusCode === 401) {
      throw new WinRmFailure({
        errorCode: HostCollectionErrorCode.AuthenticationFailed,
        message:
          "WinRM authentication was rejected by the Windows host (HTTP 401). Polling has been paused to prevent Active Directory account lockout. Check the username, domain, or password and click Try again.",
      });
    }

    if (res.statusCode === 403) {
      throw new WinRmFailure({
        errorCode: HostCollectionErrorCode.PermissionDenied,
        message:
          "WinRM denied access (HTTP 403). Add the account to WinRMRemoteWMIUsers__ and Performance Monitor Users and grant Read access on WMI root\\cimv2.",
      });
    }

    if (res.statusCode >= 400 && res.statusCode < 600) {
      const parsed: ParsedWsManPage = parseWsManXmlResponse(res.body);
      const reason: string =
        parsed.faultReason || `WinRM returned HTTP ${res.statusCode}.`;
      const lower: string = reason.toLowerCase();

      if (
        lower.includes("access is denied") ||
        lower.includes("accessdenied") ||
        lower.includes("0x80070005")
      ) {
        throw new WinRmFailure({
          errorCode: HostCollectionErrorCode.PermissionDenied,
          message: `WinRM WMI access denied: ${reason}`,
        });
      }

      throw new WinRmFailure({
        errorCode: HostCollectionErrorCode.ProtocolError,
        message: reason,
      });
    }

    return res.body;
  }

  public async queryWql(wql: string): Promise<Array<WmiRow>> {
    const allRows: Array<WmiRow> = [];
    const firstXml: string = await this.postSoap(
      buildWsManEnumerateEnvelope({
        endpointUrl: this.endpointUrl,
        wql,
      }),
    );

    let page: ParsedWsManPage = parseWsManXmlResponse(firstXml);

    if (page.faultReason) {
      const lower: string = page.faultReason.toLowerCase();
      throw new WinRmFailure({
        errorCode:
          lower.includes("access is denied") || lower.includes("0x80070005")
            ? HostCollectionErrorCode.PermissionDenied
            : HostCollectionErrorCode.ProtocolError,
        message: page.faultReason,
      });
    }

    allRows.push(...page.rows);

    let pageCount: number = 1;

    while (
      !page.endOfSequence &&
      page.enumerationContext &&
      pageCount < MAX_PULL_PAGES
    ) {
      const pullXml: string = await this.postSoap(
        buildWsManPullEnvelope({
          endpointUrl: this.endpointUrl,
          enumerationContext: page.enumerationContext,
        }),
      );
      page = parseWsManXmlResponse(pullXml);

      if (page.faultReason) {
        break;
      }

      allRows.push(...page.rows);
      pageCount += 1;
    }

    return allRows;
  }
}

async function queryOptionalWql(
  session: WinRmSession,
  wql: string,
): Promise<Array<WmiRow>> {
  try {
    return await session.queryWql(wql);
  } catch (err) {
    if (
      err instanceof WinRmFailure &&
      (err.errorCode === HostCollectionErrorCode.AuthenticationFailed ||
        err.errorCode === HostCollectionErrorCode.PermissionDenied)
    ) {
      throw err;
    }

    return [];
  }
}

export default class WinRmHostCollector {
  public static async collect(
    job: HostCollectionJob,
  ): Promise<HostCollectionReport> {
    const startedAtMs: number = Date.now();
    let client: HostHttpClient | undefined = undefined;

    try {
      if (!job.credentials.username || !job.credentials.password) {
        throw new WinRmFailure({
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          message: "WinRM requires both a username and password.",
        });
      }

      client = await createHostHttpClient({
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      });

      const session: WinRmSession = new WinRmSession({
        client,
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        credentials: job.credentials,
      });

      const osRows: Array<WmiRow> = await session.queryWql(
        "SELECT Caption, Version, TotalVisibleMemorySize, FreePhysicalMemory, TotalVirtualMemorySize, FreeVirtualMemory, LastBootUpTime, LocalDateTime, NumberOfProcesses, OSArchitecture, CSName FROM Win32_OperatingSystem",
      );
      const computerRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT Name, Domain, NumberOfLogicalProcessors, TotalPhysicalMemory FROM Win32_ComputerSystem",
      );
      const cpuRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT Name, PercentProcessorTime, PercentUserTime, PercentPrivilegedTime, PercentIdleTime, PercentInterruptTime FROM Win32_PerfFormattedData_PerfOS_Processor WHERE Name='_Total'",
      );
      const logicalDiskRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT DeviceID, VolumeName, FileSystem, Size, FreeSpace, DriveType FROM Win32_LogicalDisk WHERE DriveType=3",
      );
      const networkRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT Name, BytesReceivedPersec, BytesSentPersec FROM Win32_PerfRawData_Tcpip_NetworkInterface",
      );
      const diskIoRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT Name, DiskReadBytesPersec, DiskWriteBytesPersec FROM Win32_PerfRawData_PerfDisk_LogicalDisk",
      );
      const serviceRows: Array<WmiRow> =
        job.options?.collectServices !== false
          ? await queryOptionalWql(
              session,
              "SELECT Name, State, StartMode FROM Win32_Service",
            )
          : [];
      const processRows: Array<WmiRow> = job.options?.collectProcesses
        ? await queryOptionalWql(
            session,
            "SELECT IDProcess, Name, PercentProcessorTime, WorkingSetPrivate FROM Win32_PerfFormattedData_PerfProc_Process",
          )
        : [];

      const finishedAtMs: number = Date.now();
      const { snapshot, summary } = buildWinRmHostSnapshot({
        data: {
          osRows,
          computerRows,
          cpuRows,
          logicalDiskRows,
          networkRows,
          diskIoRows,
          serviceRows,
          processRows,
        },
        hostIdentifier: job.hostIdentifier,
        collectedAtMs: finishedAtMs,
        options: job.options,
      });

      const built: HostOtlpBuildResult = HostOtlpMetricBuilder.build(snapshot);
      summary.resourceCount = built.resourceCount;
      summary.datapointCount = built.datapointCount;

      return {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: true,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        resourceMetrics: built.resourceMetrics,
        summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const failure: MappedHostTlsError =
        err instanceof WinRmFailure
          ? {
              errorCode: err.errorCode,
              errorMessage: err.message,
              presentedIdentity: err.presentedIdentity,
            }
          : mapTlsOrNetworkError(err);

      const report: HostCollectionReport = {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: failure.errorCode,
        errorMessage: failure.errorMessage,
      };

      if (failure.presentedIdentity) {
        report.presentedIdentity = failure.presentedIdentity;
      }

      return report;
    } finally {
      client?.destroy();
    }
  }

  public static async test(
    job: HostConnectionTestJob,
  ): Promise<HostConnectionTestReport> {
    const startedAtMs: number = Date.now();
    let client: HostHttpClient | undefined = undefined;

    try {
      if (!job.credentials.username || !job.credentials.password) {
        throw new WinRmFailure({
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          message: "WinRM requires both a username and password.",
        });
      }

      client = await createHostHttpClient({
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      });

      const session: WinRmSession = new WinRmSession({
        client,
        address: job.address,
        port: job.port,
        useTls: job.useTls,
        credentials: job.credentials,
      });

      const osRows: Array<WmiRow> = await session.queryWql(
        "SELECT Caption, Version, TotalVisibleMemorySize, FreePhysicalMemory, OSArchitecture, CSName FROM Win32_OperatingSystem",
      );
      const computerRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT Name, NumberOfLogicalProcessors FROM Win32_ComputerSystem",
      );
      const logicalDiskRows: Array<WmiRow> = await queryOptionalWql(
        session,
        "SELECT DeviceID, FileSystem, Size, FreeSpace FROM Win32_LogicalDisk WHERE DriveType=3",
      );

      const finishedAtMs: number = Date.now();
      const { summary } = buildWinRmHostSnapshot({
        data: {
          osRows,
          computerRows,
          cpuRows: [],
          logicalDiskRows,
          networkRows: [],
          diskIoRows: [],
          serviceRows: [],
          processRows: [],
        },
        hostIdentifier: job.address,
        collectedAtMs: finishedAtMs,
      });

      return {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: true,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const failure: MappedHostTlsError =
        err instanceof WinRmFailure
          ? {
              errorCode: err.errorCode,
              errorMessage: err.message,
              presentedIdentity: err.presentedIdentity,
            }
          : mapTlsOrNetworkError(err);

      const report: HostConnectionTestReport = {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: false,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: failure.errorCode,
        errorMessage: failure.errorMessage,
      };

      if (failure.presentedIdentity) {
        report.presentedIdentity = failure.presentedIdentity;
      }

      return report;
    } finally {
      client?.destroy();
    }
  }
}

/*
 * Pure matching utilities for cross-linking a single logical database across
 * OneUptime's four database perspectives (#11677):
 *   - Engine Performance (DatabaseServer)
 *   - Data Quality / Freshness (DataStore in Data Observability)
 *   - Data Security / PII (DataStore in Data Security)
 *   - Cloud Infrastructure (CloudResource, e.g. RDS / Cloud SQL / Azure SQL)
 *
 * Explicit foreign keys always win; host, endpoint, cloud short-host, and
 * normalized name matching (guarded by engine compatibility) connect records
 * discovered independently across telemetry, cloud connections, and probes.
 *
 * React-free and server/browser-safe.
 */

export interface DatabaseServerMatchCandidate {
  id: string;
  name: string;
  dbSystem?: string | null | undefined;
  serverAddress?: string | null | undefined;
  endpoints?: Array<string> | undefined;
}

export interface DataStoreMatchCandidate {
  id: string;
  name: string;
  kind?: string | null | undefined;
  family?: string | null | undefined;
  databaseServerId?: string | null | undefined;
  tableHealthDatabaseServerId?: string | null | undefined;
  cloudResourceId?: string | null | undefined;
  providerResourceId?: string | null | undefined;
  isTableHealthEnabled?: boolean | undefined;
}

export interface CloudDatabaseMatchCandidate {
  id: string;
  name: string;
  cloudResourceType?: string | null | undefined;
  providerResourceId?: string | null | undefined;
  resourceIdentifier?: string | null | undefined;
  cloudEndpoints?: Array<string> | undefined;
}

const KNOWN_CLOUD_DB_DOMAIN_SUFFIXES: ReadonlyArray<RegExp> = [
  /\.rds\.amazonaws\.com$/i,
  /\.redshift\.amazonaws\.com$/i,
  /\.docdb\.amazonaws\.com$/i,
  /\.cache\.amazonaws\.com$/i,
  /\.postgres\.database\.azure\.com$/i,
  /\.mysql\.database\.azure\.com$/i,
  /\.mariadb\.database\.azure\.com$/i,
  /\.database\.windows\.net$/i,
  /\.documents\.azure\.com$/i,
  /\.redis\.cache\.windows\.net$/i,
  /\.sql\.goog$/i,
  /\.cloudsql\.internal$/i,
];

/**
 * Strips protocol schemes, credentials, paths, query strings, and port
 * numbers from a host or endpoint string, returning a lowercased hostname.
 */
export function normalizeDatabaseHost(raw: string | null | undefined): string {
  let value: string = String(raw || "")
    .trim()
    .toLowerCase();

  if (!value) {
    return "";
  }

  // Strip URI scheme (e.g. postgresql://, mysql://, https://)
  value = value.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "");

  // Strip user:password@
  const atIndex: number = value.lastIndexOf("@");
  if (atIndex !== -1) {
    value = value.slice(atIndex + 1);
  }

  // Strip path, query, or fragment
  const slashIndex: number = value.search(/[/?#]/);
  if (slashIndex !== -1) {
    value = value.slice(0, slashIndex);
  }

  // Handle IPv6 bracketed host [::1]:5432
  if (value.startsWith("[")) {
    const closeIdx: number = value.indexOf("]");
    if (closeIdx !== -1) {
      return value.slice(1, closeIdx);
    }
  }

  // Strip trailing :port
  const colonIndex: number = value.lastIndexOf(":");
  const digitsOnlyRegex: RegExp = /^\d+$/;
  if (colonIndex !== -1 && digitsOnlyRegex.test(value.slice(colonIndex + 1))) {
    value = value.slice(0, colonIndex);
  }

  return value.replace(/\.+$/, "").trim();
}

/**
 * Extracts the leading instance name from a managed cloud database FQDN
 * (e.g. `orders-prod.c9akciq32.us-east-1.rds.amazonaws.com` -> `orders-prod`).
 * Returns "" if the host does not look like a known managed DB FQDN.
 */
export function extractCloudDatabaseShortName(
  rawHost: string | null | undefined,
): string {
  const host: string = normalizeDatabaseHost(rawHost);
  if (!host) {
    return "";
  }

  for (const suffix of KNOWN_CLOUD_DB_DOMAIN_SUFFIXES) {
    if (suffix.test(host)) {
      const firstLabel: string = host.split(".")[0] || "";
      return firstLabel.trim();
    }
  }

  return "";
}

/**
 * Normalizes a human-readable database name or identifier for loose equality
 * comparison (lowercased, trimmed).
 */
export function normalizeDatabaseName(raw: string | null | undefined): string {
  return String(raw || "")
    .trim()
    .toLowerCase();
}

/**
 * Maps OTel `db.system`, `DataStoreKind`, and `CloudResourceType` values to a
 * canonical engine family string, or `null` when generic/unknown (e.g. RDS or
 * Cloud SQL can run multiple SQL engines).
 */
export function normalizeDatabaseEngine(
  raw: string | null | undefined,
): string | null {
  const value: string = String(raw || "")
    .trim()
    .toLowerCase();

  if (!value) {
    return null;
  }

  if (value.includes("postgres") || value === "pg" || value === "pgsql") {
    return "postgresql";
  }
  if (value.includes("mariadb")) {
    return "mariadb";
  }
  if (value.includes("mysql")) {
    return "mysql";
  }
  if (value.includes("mongo") || value.includes("documentdb")) {
    return "mongodb";
  }
  if (
    value.includes("redis") ||
    value.includes("valkey") ||
    value.includes("elasticache")
  ) {
    return "redis";
  }
  if (
    value.includes("mssql") ||
    value.includes("sqlserver") ||
    value.includes("sql server") ||
    value.includes("azure sql")
  ) {
    return "mssql";
  }
  if (value.includes("oracle")) {
    return "oracle";
  }
  if (value.includes("clickhouse")) {
    return "clickhouse";
  }
  if (value.includes("snowflake")) {
    return "snowflake";
  }
  if (value.includes("redshift")) {
    return "redshift";
  }
  if (value.includes("bigquery")) {
    return "bigquery";
  }
  if (value.includes("dynamo")) {
    return "dynamodb";
  }
  if (value.includes("cosmos")) {
    return "cosmosdb";
  }
  if (value.includes("spanner")) {
    return "spanner";
  }
  if (value.includes("bigtable")) {
    return "bigtable";
  }
  if (value.includes("cassandra")) {
    return "cassandra";
  }
  if (value.includes("cockroach")) {
    return "cockroachdb";
  }
  if (value.includes("elastic") || value.includes("opensearch")) {
    return "elasticsearch";
  }
  if (value.includes("sqlite")) {
    return "sqlite";
  }

  return null;
}

/**
 * Returns true if two database engine strings are compatible (either one is
 * unknown/generic — such as AWS RDS or Google Cloud SQL — or both normalize
 * to the same engine family, treating MySQL and MariaDB as compatible).
 */
export function areDatabaseEnginesCompatible(
  engineA: string | null | undefined,
  engineB: string | null | undefined,
): boolean {
  const normA: string | null = normalizeDatabaseEngine(engineA);
  const normB: string | null = normalizeDatabaseEngine(engineB);

  if (!normA || !normB) {
    return true;
  }

  if (normA === normB) {
    return true;
  }

  return (
    (normA === "mysql" && normB === "mariadb") ||
    (normA === "mariadb" && normB === "mysql")
  );
}

function collectNormalizedHosts(
  values: Array<string | null | undefined>,
): Set<string> {
  const result: Set<string> = new Set<string>();
  for (const raw of values) {
    const host: string = normalizeDatabaseHost(raw);
    if (host) {
      result.add(host);
    }
  }
  return result;
}

function collectShortNames(
  values: Array<string | null | undefined>,
): Set<string> {
  const result: Set<string> = new Set<string>();
  for (const raw of values) {
    const shortName: string = extractCloudDatabaseShortName(raw);
    if (shortName) {
      result.add(shortName);
    }
  }
  return result;
}

function setsOverlap(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  for (const item of a) {
    if (b.has(item)) {
      return true;
    }
  }
  return false;
}

function extractTailSegment(
  providerResourceId: string | null | undefined,
): string {
  const trimmed: string = String(providerResourceId || "").trim();
  if (!trimmed) {
    return "";
  }
  // ARN (...:db:my-db, ...:cluster:my-db) or Azure/GCP path (.../servers/my-db)
  const parts: Array<string> = trimmed.split(/[:/]/).filter(Boolean);
  return normalizeDatabaseName(parts[parts.length - 1] || "");
}

/**
 * Picks the strongest matching DatabaseServer for a DataStore or CloudResource.
 */
export function findMatchingDatabaseServer(
  target: {
    databaseServerId?: string | null | undefined;
    tableHealthDatabaseServerId?: string | null | undefined;
    name?: string | null | undefined;
    engine?: string | null | undefined;
    hosts?: Array<string | null | undefined> | undefined;
    providerResourceId?: string | null | undefined;
  },
  candidates: ReadonlyArray<DatabaseServerMatchCandidate>,
): DatabaseServerMatchCandidate | null {
  const targetHosts: Set<string> = collectNormalizedHosts([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetShortNames: Set<string> = collectShortNames([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetName: string = normalizeDatabaseName(target.name);
  const targetTail: string = extractTailSegment(target.providerResourceId);

  let best: DatabaseServerMatchCandidate | null = null;
  let bestScore: number = 0;

  for (const candidate of candidates) {
    if (
      (target.databaseServerId && candidate.id === target.databaseServerId) ||
      (target.tableHealthDatabaseServerId &&
        candidate.id === target.tableHealthDatabaseServerId)
    ) {
      return candidate;
    }

    if (!areDatabaseEnginesCompatible(target.engine, candidate.dbSystem)) {
      continue;
    }

    const candidateHosts: Set<string> = collectNormalizedHosts([
      candidate.serverAddress,
      ...(candidate.endpoints || []),
      candidate.name,
    ]);
    const candidateShortNames: Set<string> = collectShortNames([
      candidate.serverAddress,
      ...(candidate.endpoints || []),
    ]);
    const candidateName: string = normalizeDatabaseName(candidate.name);

    let score: number = 0;

    if (setsOverlap(targetHosts, candidateHosts)) {
      score = Math.max(score, 200);
    }

    if (
      (targetName && candidateShortNames.has(targetName)) ||
      (candidateName && targetShortNames.has(candidateName)) ||
      (targetTail &&
        (candidateName === targetTail ||
          candidateShortNames.has(targetTail))) ||
      setsOverlap(targetShortNames, candidateShortNames)
    ) {
      score = Math.max(score, 150);
    }

    if (targetName && candidateName && targetName === candidateName) {
      score = Math.max(score, 100);
    }

    if (score > bestScore) {
      bestScore = score;
      best = candidate;
    }
  }

  return best;
}

/**
 * Picks the strongest matching DataStore for a DatabaseServer or CloudResource.
 */
export function findMatchingDataStore(
  target: {
    databaseServerId?: string | null | undefined;
    cloudResourceId?: string | null | undefined;
    providerResourceId?: string | null | undefined;
    name?: string | null | undefined;
    engine?: string | null | undefined;
    hosts?: Array<string | null | undefined> | undefined;
  },
  candidates: ReadonlyArray<DataStoreMatchCandidate>,
): DataStoreMatchCandidate | null {
  const targetHosts: Set<string> = collectNormalizedHosts([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetShortNames: Set<string> = collectShortNames([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetName: string = normalizeDatabaseName(target.name);
  const targetProviderId: string = normalizeDatabaseName(
    target.providerResourceId,
  );

  let best: DataStoreMatchCandidate | null = null;
  let bestScore: number = 0;

  for (const candidate of candidates) {
    let score: number = 0;

    if (
      target.databaseServerId &&
      (candidate.databaseServerId === target.databaseServerId ||
        candidate.tableHealthDatabaseServerId === target.databaseServerId)
    ) {
      score = 1000;
    } else if (
      target.cloudResourceId &&
      candidate.cloudResourceId === target.cloudResourceId
    ) {
      score = 950;
    } else if (
      targetProviderId &&
      normalizeDatabaseName(candidate.providerResourceId) === targetProviderId
    ) {
      score = 500;
    } else {
      if (!areDatabaseEnginesCompatible(target.engine, candidate.kind)) {
        continue;
      }

      const candidateHost: string = normalizeDatabaseHost(candidate.name);
      const candidateName: string = normalizeDatabaseName(candidate.name);
      const candidateTail: string = extractTailSegment(
        candidate.providerResourceId,
      );

      if (candidateHost && targetHosts.has(candidateHost)) {
        score = Math.max(score, 200);
      }

      if (
        (candidateName && targetShortNames.has(candidateName)) ||
        (candidateTail &&
          (candidateTail === targetName || targetShortNames.has(candidateTail)))
      ) {
        score = Math.max(score, 150);
      }

      if (targetName && candidateName && targetName === candidateName) {
        score = Math.max(score, 100);
      }
    }

    // Break ties in favor of stores with table health enabled.
    if (score > 0 && candidate.isTableHealthEnabled) {
      score += 5;
    }

    if (score > bestScore) {
      bestScore = score;
      best = candidate;
    }
  }

  return best;
}

/**
 * Picks the strongest matching CloudResource (RDS / Cloud SQL / Azure SQL)
 * for a DatabaseServer or DataStore.
 */
export function findMatchingCloudDatabaseResource(
  target: {
    cloudResourceId?: string | null | undefined;
    providerResourceId?: string | null | undefined;
    name?: string | null | undefined;
    engine?: string | null | undefined;
    hosts?: Array<string | null | undefined> | undefined;
  },
  candidates: ReadonlyArray<CloudDatabaseMatchCandidate>,
): CloudDatabaseMatchCandidate | null {
  const targetHosts: Set<string> = collectNormalizedHosts([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetShortNames: Set<string> = collectShortNames([
    ...(target.hosts || []),
    target.name,
  ]);
  const targetName: string = normalizeDatabaseName(target.name);
  const targetProviderId: string = normalizeDatabaseName(
    target.providerResourceId,
  );

  let best: CloudDatabaseMatchCandidate | null = null;
  let bestScore: number = 0;

  for (const candidate of candidates) {
    if (target.cloudResourceId && candidate.id === target.cloudResourceId) {
      return candidate;
    }

    if (
      targetProviderId &&
      normalizeDatabaseName(candidate.providerResourceId) === targetProviderId
    ) {
      return candidate;
    }

    if (
      !areDatabaseEnginesCompatible(target.engine, candidate.cloudResourceType)
    ) {
      continue;
    }

    const candidateHosts: Set<string> = collectNormalizedHosts([
      ...(candidate.cloudEndpoints || []),
      candidate.name,
      candidate.resourceIdentifier,
    ]);
    const candidateShortNames: Set<string> = collectShortNames(
      candidate.cloudEndpoints || [],
    );
    const candidateName: string = normalizeDatabaseName(candidate.name);
    const candidateTail: string = extractTailSegment(
      candidate.providerResourceId,
    );

    let score: number = 0;

    if (setsOverlap(targetHosts, candidateHosts)) {
      score = Math.max(score, 200);
    }

    if (
      (candidateName && targetShortNames.has(candidateName)) ||
      (targetName && candidateShortNames.has(targetName)) ||
      (candidateTail &&
        (candidateTail === targetName ||
          targetShortNames.has(candidateTail))) ||
      setsOverlap(targetShortNames, candidateShortNames)
    ) {
      score = Math.max(score, 150);
    }

    if (targetName && candidateName && targetName === candidateName) {
      score = Math.max(score, 100);
    }

    if (score > bestScore) {
      bestScore = score;
      best = candidate;
    }
  }

  return best;
}

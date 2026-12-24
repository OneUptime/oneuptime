import { DataStoreKind } from "./DataStoreKind";

/*
 * WHAT IDENTIFIES A STORE WITHIN A PROJECT.
 *
 * Discovery finds the same store over and over - from inventory, from
 * metrics, from traces - so every source builds its key the same way, and
 * DataStore's unique (projectId, storeKey) index keeps one row per store.
 * Cloud stores are keyed by their provider's own id (an ARN, an Azure
 * resource id, a Google Cloud resource name), lower-cased where the cloud
 * treats ids without case; telemetry stores by service and signal;
 * monitored databases by their Database product row; the stores OneUptime
 * declares by their kind.
 */

export function cloudDataStoreKey(data: {
  provider: string;
  kind: DataStoreKind;
  providerResourceId: string;
}): string {
  const id: string =
    data.provider === "azure"
      ? data.providerResourceId.toLowerCase()
      : data.providerResourceId;

  return `cloud:${data.provider}:${data.kind}:${id}`.slice(0, 500);
}

/*
 * What a store is called in its own cloud, read from its provider's id: what
 * a command there has to name, whatever people call the store in OneUptime.
 * A snapshot's whole id, which may hold a colon; the server of an Azure SQL
 * database, which is what its commands name; else the id's last part. Null
 * for a store without an id.
 */
export function getDataStoreNameInCloud(data: {
  kind: string | undefined;
  providerResourceId: string | undefined;
}): string | null {
  const id: string = (data.providerResourceId || "").trim();
  const lastPart: string = id.split(/[/:]/).pop() || "";

  if (data.kind === DataStoreKind.AwsRdsSnapshot) {
    return id.replace(/^.*?:(cluster-)?snapshot:/, "") || null;
  }

  if (data.kind === DataStoreKind.AzureSqlDatabase) {
    const parts: Array<string> = id.split("/");
    const servers: number = parts.findIndex((part: string): boolean => {
      return part.toLowerCase() === "servers";
    });

    return (servers >= 0 && parts[servers + 1]) || lastPart || null;
  }

  return lastPart || null;
}

export function telemetryDataStoreKey(data: {
  serviceId: string;
  kind: DataStoreKind;
}): string {
  return `telemetry:${data.serviceId}:${data.kind}`;
}

/*
 * The service - or, for session replays, the RUM application - a telemetry
 * store's key names: its records are sent under that id. Null for any
 * other key.
 */
export function readTelemetryDataStoreKeyOwnerId(
  storeKey: string | null | undefined,
): string | null {
  const parts: Array<string> = (storeKey || "").split(":");

  return parts.length === 3 && parts[0] === "telemetry" && parts[1]
    ? parts[1]
    : null;
}

export function databaseServerDataStoreKey(databaseServerId: string): string {
  return `database:${databaseServerId}`;
}

/*
 * A store OneUptime declares (#10398): one of each kind in a project, so
 * the kind alone is its key - "oneuptime:security-events".
 */
export function declaredDataStoreKey(kind: DataStoreKind): string {
  return `oneuptime:${kind.toLowerCase().split(" ").join("-")}`;
}

/*
 * A database seen only in traces: its engine, address and database name,
 * lower-cased, as the service map names it.
 */
export function tracedDatabaseDataStoreKey(data: {
  system: string;
  address: string;
  namespace?: string | undefined;
}): string {
  return `traced:${data.system}:${data.address}:${data.namespace || ""}`
    .toLowerCase()
    .slice(0, 500);
}

/*
 * The entity a store is in Security Operations - on cases, in entity risk
 * and criticality: its key behind a "data-store:" prefix, so that a store
 * is never taken for a URL or a host name.
 */
export const DATA_STORE_ENTITY_PREFIX: string = "data-store:";

export function dataStoreEntityValue(storeKey: string): string {
  return `${DATA_STORE_ENTITY_PREFIX}${storeKey}`;
}

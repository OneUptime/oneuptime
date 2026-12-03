import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { LOCAL_TABLE_SUFFIX } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";

/*
 * Security events as a sharded install keeps them (#12528): the model's
 * table in each shard's database as `<table>Local`, and a Distributed table
 * of the model's own name over them - the table every read names, as
 * ClusterConfig sets up an install.
 *
 * The cluster is one Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml
 * defines: two shards, each a database of its own on the one test server,
 * reached as a sharded install reaches its shards. Each suite has a cluster,
 * and so shard databases, of its own, so suites running at the same time
 * never drop each other's. The App Test workflow installs the file and sets
 * TEST_CLICKHOUSE_TWO_SHARD_CLUSTER, which says it is installed.
 *
 * Not a test file itself (jest only collects *.test.ts).
 */

export interface SecurityEventShards {
  // Each shard's database, in shard order.
  shardDatabases: Array<string>;
  // The database whose Distributed table the reads name: the first shard's.
  readDatabase: string;
}

async function readJson<T>(
  client: ClickhouseClient,
  query: string,
  queryParams: Record<string, unknown> = {},
): Promise<Array<T>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query,
    query_params: queryParams,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<T>;
}

/*
 * The cluster's shard databases. The server reads a config file a moment
 * after it lands, so this waits for the cluster, up to a minute.
 */
export async function readShardDatabases(
  client: ClickhouseClient,
  cluster: string,
): Promise<Array<string>> {
  for (let attempt: number = 0; attempt < 120; attempt++) {
    const shards: Array<{ name: string }> = await readJson<{ name: string }>(
      client,
      "SELECT default_database AS name FROM system.clusters WHERE cluster = {cluster:String} ORDER BY shard_num",
      { cluster },
    );

    if (shards.length > 0) {
      return shards.map((shard: { name: string }): string => {
        return shard.name;
      });
    }

    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 500);
    });
  }

  return [];
}

/*
 * Copies the events of `fromTable` into the cluster's shards, each event to
 * the shard `shardOf` (a ClickHouse expression of the row, 0 or 1) names,
 * and puts the Distributed table over them in the first shard's database.
 * The shard databases are dropped and made again: they are the suite's own.
 */
export async function shardSecurityEvents(data: {
  client: ClickhouseClient;
  clickhouse: ClickhouseDatabase;
  cluster: string;
  fromTable: string;
  shardOf: string;
}): Promise<SecurityEventShards> {
  const shardDatabases: Array<string> = await readShardDatabases(
    data.client,
    data.cluster,
  );

  if (
    shardDatabases.length !== 2 ||
    new Set(shardDatabases).size !== 2 ||
    shardDatabases.includes("")
  ) {
    throw new Error(
      `The ClickHouse cluster ${data.cluster} is not two shards with a database each: ${JSON.stringify(shardDatabases)}. Is Fixtures/ClickhouseTwoShardCluster.xml installed?`,
    );
  }

  const model: SecurityEvent = new SecurityEvent();
  const table: string = model.tableName;
  const localTable: string = `${table}${LOCAL_TABLE_SUFFIX}`;
  const columns: Statement = new StatementGenerator<SecurityEvent>({
    modelType: SecurityEvent,
    database: data.clickhouse,
  }).toColumnsCreateStatement(model.tableColumns);

  for (const [shard, shardDatabase] of shardDatabases.entries()) {
    await data.client.command({
      query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
    });
    await data.client.command({ query: `CREATE DATABASE ${shardDatabase}` });
    await data.client.command({
      query: `CREATE TABLE ${shardDatabase}.${localTable} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });
    await data.client.command({
      query: `INSERT INTO ${shardDatabase}.${localTable} SELECT * FROM ${data.fromTable} WHERE (${data.shardOf}) = ${shard}`,
    });
  }

  /*
   * An empty database name: each shard reads its own default_database, the
   * fixture's shard database. The key only routes writes, and none go
   * through it here.
   */
  await data.client.command({
    query: `CREATE TABLE ${shardDatabases[0]!}.${table} AS ${shardDatabases[0]!}.${localTable} ENGINE = Distributed('${data.cluster}', '', '${localTable}', rand())`,
  });

  return { shardDatabases, readDatabase: shardDatabases[0]! };
}

// How many of a project's events each shard holds, in shard order.
export async function countShardEvents(data: {
  client: ClickhouseClient;
  shards: SecurityEventShards;
  projectId: string;
}): Promise<Array<number>> {
  const counts: Array<number> = [];

  for (const shardDatabase of data.shards.shardDatabases) {
    const [row] = await readJson<{ events: string | number }>(
      data.client,
      `SELECT count() AS events FROM ${shardDatabase}.${new SecurityEvent().tableName}${LOCAL_TABLE_SUFFIX} WHERE projectId = {projectId:String}`,
      { projectId: data.projectId },
    );

    counts.push(Number(row?.events || 0));
  }

  return counts;
}

export async function dropSecurityEventShards(data: {
  client: ClickhouseClient;
  shards: SecurityEventShards | null;
}): Promise<void> {
  for (const shardDatabase of data.shards?.shardDatabases || []) {
    await data.client.command({
      query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
    });
  }
}

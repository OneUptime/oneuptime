/*
 * WHAT A PROCESS THAT LEAVES THE MIGRATIONS TO SOMEONE ELSE WAITS FOR (#13078).
 *
 * A process that does not apply the schema migrations itself
 * (RUN_DATABASE_MIGRATIONS_ON_BOOT=false: in the Helm chart, every pod but
 * the migrate Job's) holds its start until they are applied
 * (SchemaMigrationWait), and then until the migrate Job has synced
 * ClickHouse's schema (ClickhouseSchemaSyncWait). Both waits run inside the
 * PostgreSQL connect, which DatastoreWait tracks, and PostgreSQL answers
 * meanwhile. So /status/ready said "Waiting for PostgreSQL at
 * postgres:5432: connecting." while the pod waited for the migrate Job.
 *
 * Each wait records here what it waits for while it does, and BootStatus
 * answers /status/ready with it, ahead of the datastore wait:
 * {"phase":"waitingForMigrations","pending":[...],"since":...}.
 */

export enum MigrationWaitPhase {
  // The schema migrations this code needs (SchemaMigrationWait).
  SchemaMigrations = "waitingForMigrations",
  // The migrate Job's sync of ClickHouse's schema (ClickhouseSchemaSyncWait).
  ClickhouseSchema = "waitingForClickhouseSchema",
}

export interface MigrationWait {
  phase: MigrationWaitPhase;
  /*
   * The schema migrations still pending at the last read that worked, in
   * the order they run; null when no read has worked yet.
   */
  pending?: Array<string> | null | undefined;
  // Why the last read of the pending migrations failed, when it did.
  readError?: string | undefined;
  // The release whose ClickHouse schema is waited for.
  appVersion?: string | undefined;
  // When the wait began.
  since: Date;
}

export default class MigrationWaitStatus {
  private static waits: Map<MigrationWaitPhase, MigrationWait> = new Map();

  // A wait has begun, or what it waits for has changed.
  public static set(wait: MigrationWait): void {
    this.waits.set(wait.phase, wait);
  }

  // The wait is over: forgets it, unless a later wait of its phase has begun.
  public static clear(wait: MigrationWait): void {
    if (this.waits.get(wait.phase) === wait) {
      this.waits.delete(wait.phase);
    }
  }

  // What the process waits for now, if anything: the schema migrations first.
  public static get(): MigrationWait | null {
    return (
      this.waits.get(MigrationWaitPhase.SchemaMigrations) ||
      this.waits.get(MigrationWaitPhase.ClickhouseSchema) ||
      null
    );
  }

  // For tests.
  public static reset(): void {
    this.waits.clear();
  }
}

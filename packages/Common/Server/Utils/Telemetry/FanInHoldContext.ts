import { AsyncLocalStorage } from "async_hooks";

/*
 * WHERE THE FAN-IN WRITER MAY HOLD ROWS CLICKHOUSE REFUSES (2026-11-27).
 *
 * The fan-in writer (TelemetryFanInWriter) holds an insert ClickHouse keeps
 * refusing - for being overloaded, or out of reach - instead of failing it
 * after its few quick retries (HOLD, DON'T DROP there). Holding keeps the
 * submitter waiting until ClickHouse takes the rows, up to an hour.
 *
 * That is what a telemetry queue job wants: its batch was answered 2xx at
 * the edge, and a job that fails three times is dropped for good. It is not
 * what every caller wants: a change recorder or a vault writer that awaits
 * its rows inside a request or a cron run would stall for as long. So rows
 * are held only when they are submitted from inside runWhereRowsMayBeHeld -
 * the telemetry job handlers wrap each job in it (ProcessTelemetry) - and
 * every other caller keeps the quick retries it had.
 */
const mayHoldStorage: AsyncLocalStorage<boolean> =
  new AsyncLocalStorage<boolean>();

export function runWhereRowsMayBeHeld<T>(fn: () => Promise<T>): Promise<T> {
  return mayHoldStorage.run(true, fn);
}

// Whether rows submitted from the current async context may be held.
export function mayRowsBeHeld(): boolean {
  return mayHoldStorage.getStore() === true;
}

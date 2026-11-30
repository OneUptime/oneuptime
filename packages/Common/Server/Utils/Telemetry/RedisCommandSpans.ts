import { Span } from "@opentelemetry/api";
import { Redis as RedisClient } from "ioredis";
import {
  DatabaseServer,
  DatabaseSystemName,
  endDatabaseClientSpan,
  isMeasuringDatabaseCalls,
  isTracingDatabaseCalls,
  recordDatabaseCallMetrics,
  startDatabaseClientSpan,
} from "./DatabaseClientSpan";

/*
 * A CLIENT span for every command OneUptime's own Valkey connection sends
 * (Redis.connect instruments it): GET, SET, EVALSHA, ... named by the
 * command, under the request or job that sent it. See DatabaseClientSpan for
 * the rules every such span follows.
 *
 * Only the instance handed in is instrumented, never ioredis itself: BullMQ's
 * connections poll for jobs every few seconds and keep their locks alive on
 * timers, and the realtime channel's subscriber blocks on its subscription;
 * none of that is work a trace is about.
 *
 * The span is ended from the command's own resolve / reject, as ioredis
 * settles it, so the promise a caller holds is the one ioredis made: an error
 * nobody handles is still reported as unhandled. A command ioredis sends
 * twice - queued while the connection was down, then sent once it is up -
 * is one span, covering the wait.
 *
 * Commands of a pipeline or MULTI are one span for the whole batch
 * ("PIPELINE", "MULTI", with db.operation.batch.size): they travel as one
 * write and are answered together. Arguments are never recorded - keys hold
 * project ids, and values hold cached payloads, session data and whole
 * telemetry bodies.
 */

const INSTRUMENTED: unique symbol = Symbol("oneuptime.redisCommandSpans");
const TRACED_COMMAND: unique symbol = Symbol("oneuptime.redisCommandSpan");

interface RedisCommand {
  name: string;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  [TRACED_COMMAND]?: boolean | undefined;
}

interface CommandStream {
  isPipeline?: boolean | undefined;
}

interface Executable {
  length?: number | undefined;
  exec: (...args: Array<unknown>) => unknown;
}

interface InstrumentableRedisClient {
  options?:
    | {
        host?: string | undefined;
        port?: number | undefined;
        db?: number | undefined;
        name?: string | undefined;
        sentinels?: Array<{ host?: string; port?: number }> | undefined;
      }
    | undefined;
  connector?:
    | {
        options?:
          | {
              host?: string | undefined;
              port?: number | undefined;
            }
          | undefined;
      }
    | undefined;
  sendCommand: (
    command: RedisCommand,
    stream?: CommandStream,
    ...rest: Array<unknown>
  ) => unknown;
  pipeline: (...args: Array<unknown>) => unknown;
  multi: (...args: Array<unknown>) => unknown;
  [INSTRUMENTED]?: boolean | undefined;
}

/*
 * Resolve the current Valkey endpoint dynamically so Sentinel failovers and
 * post-connect master discovery are reflected instead of a stale pre-connect
 * localhost:6379 default.
 */
function serverOf(client: InstrumentableRedisClient): DatabaseServer {
  const connectorHost: string | undefined = client.connector?.options?.host;
  const connectorPort: number | undefined = client.connector?.options?.port;
  const optionHost: string | undefined = client.options?.host;
  const optionPort: number | undefined = client.options?.port;
  const isSentinel: boolean = Boolean(
    client.options?.sentinels && client.options.sentinels.length > 0,
  );

  const address: string | undefined =
    connectorHost ||
    (isSentinel && (!optionHost || optionHost === "localhost")
      ? client.options?.name || optionHost
      : optionHost) ||
    undefined;
  const port: number | undefined = connectorPort || optionPort || undefined;

  return {
    address,
    port,
    namespace: String(client.options?.db ?? 0),
  };
}

function firstPipelineError(value: unknown): unknown {
  if (!Array.isArray(value)) {
    return undefined;
  }

  for (const entry of value) {
    if (Array.isArray(entry) && entry[0]) {
      return entry[0];
    }
  }

  return undefined;
}

function isExecutable(value: unknown): value is Executable {
  return (
    Boolean(value) &&
    typeof value === "object" &&
    typeof (value as Executable).exec === "function"
  );
}

export default class RedisCommandSpans {
  public static isInstrumented(client: RedisClient): boolean {
    return Boolean(
      (client as unknown as InstrumentableRedisClient)[INSTRUMENTED],
    );
  }

  // Idempotent: a client is instrumented once, however often it is handed in.
  public static instrument(client: RedisClient): void {
    const redis: InstrumentableRedisClient =
      client as unknown as InstrumentableRedisClient;

    if (redis[INSTRUMENTED]) {
      return;
    }

    redis[INSTRUMENTED] = true;

    const sendCommand: InstrumentableRedisClient["sendCommand"] =
      redis.sendCommand;

    redis.sendCommand = function (
      this: InstrumentableRedisClient,
      command: RedisCommand,
      stream?: CommandStream,
      ...rest: Array<unknown>
    ): unknown {
      const shouldTrace: boolean = isTracingDatabaseCalls();
      const shouldMeasure: boolean = isMeasuringDatabaseCalls();

      if (
        !command ||
        command[TRACED_COMMAND] ||
        stream?.isPipeline ||
        (!shouldTrace && !shouldMeasure)
      ) {
        return sendCommand.call(this, command, stream, ...rest);
      }

      command[TRACED_COMMAND] = true;

      const operation: string | null =
        typeof command.name === "string" ? command.name.toUpperCase() : null;
      const startNs: bigint = shouldMeasure
        ? process.hrtime.bigint()
        : BigInt(0);
      const span: Span | null = shouldTrace
        ? startDatabaseClientSpan({
            system: DatabaseSystemName.Redis,
            server: serverOf(this),
            operation,
          })
        : null;

      let finished: boolean = false;
      const finish: (error?: unknown) => void = (error?: unknown): void => {
        if (finished) {
          return;
        }
        finished = true;

        if (span) {
          endDatabaseClientSpan(span, DatabaseSystemName.Redis, error);
        }

        if (shouldMeasure) {
          const durationMs: number =
            Number(process.hrtime.bigint() - startNs) / 1e6;
          recordDatabaseCallMetrics({
            system: DatabaseSystemName.Redis,
            operation,
            durationMs,
            error,
          });
        }
      };

      const resolve: RedisCommand["resolve"] = command.resolve;
      const reject: RedisCommand["reject"] = command.reject;

      command.resolve = (value: unknown): void => {
        finish();
        resolve(value);
      };

      command.reject = (error: Error): void => {
        finish(error);
        reject(error);
      };

      try {
        return sendCommand.call(this, command, stream, ...rest);
      } catch (error) {
        // ioredis settles a command it cannot send; this is only a safeguard.
        finish(error);
        throw error;
      }
    };

    const pipeline: InstrumentableRedisClient["pipeline"] = redis.pipeline;

    redis.pipeline = function (
      this: InstrumentableRedisClient,
      ...args: Array<unknown>
    ): unknown {
      const created: unknown = pipeline.apply(this, args);
      RedisCommandSpans.traceExec(created, "PIPELINE", () => {
        return serverOf(this);
      });
      return created;
    };

    const multi: InstrumentableRedisClient["multi"] = redis.multi;

    redis.multi = function (
      this: InstrumentableRedisClient,
      ...args: Array<unknown>
    ): unknown {
      const created: unknown = multi.apply(this, args);
      /*
       * multi({ pipeline: false }) sends MULTI at once and answers with a
       * promise: its commands then go one by one, each a span of its own.
       */
      RedisCommandSpans.traceExec(created, "MULTI", () => {
        return serverOf(this);
      });
      return created;
    };
  }

  /*
   * One span from exec() until the batch is answered. exec() takes a
   * callback as well as handing back a promise, so the promise is observed
   * and handed back as it is, never replaced.
   */
  private static traceExec(
    batch: unknown,
    operation: string,
    getServer: () => DatabaseServer,
  ): void {
    if (!isExecutable(batch)) {
      return;
    }

    const exec: Executable["exec"] = batch.exec;

    batch.exec = function (this: Executable, ...args: Array<unknown>): unknown {
      const shouldTrace: boolean = isTracingDatabaseCalls();
      const shouldMeasure: boolean = isMeasuringDatabaseCalls();

      if (!shouldTrace && !shouldMeasure) {
        return exec.apply(this, args);
      }

      const startNs: bigint = shouldMeasure
        ? process.hrtime.bigint()
        : BigInt(0);
      const span: Span | null = shouldTrace
        ? startDatabaseClientSpan({
            system: DatabaseSystemName.Redis,
            server: getServer(),
            operation: operation,
            batchSize:
              typeof this.length === "number" ? this.length : undefined,
          })
        : null;

      let finished: boolean = false;
      const finish: (error?: unknown) => void = (error?: unknown): void => {
        if (finished) {
          return;
        }
        finished = true;

        if (span) {
          endDatabaseClientSpan(span, DatabaseSystemName.Redis, error);
        }

        if (shouldMeasure) {
          const durationMs: number =
            Number(process.hrtime.bigint() - startNs) / 1e6;
          recordDatabaseCallMetrics({
            system: DatabaseSystemName.Redis,
            operation,
            durationMs,
            error,
          });
        }
      };

      let result: unknown;

      try {
        result = exec.apply(this, args);
      } catch (error) {
        finish(error);
        throw error;
      }

      if (result && typeof (result as Promise<unknown>).then === "function") {
        (result as Promise<unknown>).then(
          (value: unknown) => {
            /*
             * ioredis resolves pipeline/multi exec() with Array<[err, res]>
             * even when individual commands returned an error reply; surface
             * the first command error on the span and error metrics.
             */
            finish(firstPipelineError(value));
          },
          (error: unknown) => {
            finish(error);
          },
        );
      } else {
        finish();
      }

      return result;
    };
  }
}

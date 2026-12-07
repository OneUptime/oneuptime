import { Command, Redis as IORedis } from "ioredis";

/*
 * THE COMMANDS A SUITE SENDS TO VALKEY FOR ITS QUEUE, COUNTED AS THEY LEAVE
 * ITS JEST WORKER (#13119).
 *
 * QueueDeduplicatedAddsValkey and SecurityScreensQueueValkey measure what an
 * add costs. They read Valkey's own counts (INFO commandstats) after a
 * CONFIG RESETSTAT, but those count every client of the server: Common's
 * tests run two Jest workers against one Valkey, and a BullMQ suite in the
 * other worker added its HGETALLs to the counts, or the other counting
 * suite's RESETSTAT wiped them, so both failed on pull requests that did not
 * touch them.
 *
 * So a suite counts what its code sends: every ioredis client sends a
 * command through Redis.prototype.sendCommand (a pipeline's commands one by
 * one, as it runs), and a command is counted, by the name it is sent with,
 * when one of its arguments is a key of the queue (bull:<queue>:...). A
 * script call is sent as EVALSHA, and counted so, even on a connection that
 * then writes it as EVAL because it has not loaded the script yet. What
 * another process sends is never seen, and nothing here changes what
 * another test reads.
 *
 * A client that wrapped sendCommand on itself before the count started
 * (RedisCommandSpans: the shared and job-data clients) is not seen. The
 * queue's adds go through BullMQ's clients, which it does not wrap, and each
 * suite asserts the adds it counts, so a count that missed them would fail.
 */

export interface QueueCommandCount<T> {
  // What the work returned.
  result: T;
  // The commands it sent for the queue, by name.
  counts: Record<string, number>;
}

function isQueueKey(argument: unknown, prefix: string): boolean {
  if (typeof argument === "string") {
    return argument.startsWith(prefix);
  }

  if (Buffer.isBuffer(argument)) {
    return argument.subarray(0, prefix.length).toString() === prefix;
  }

  return false;
}

// Runs the work, and counts the commands this process sends for the queue meanwhile.
export async function countQueueCommands<T>(
  queueName: string,
  work: () => Promise<T>,
): Promise<QueueCommandCount<T>> {
  const prefix: string = `bull:${queueName}:`;
  const counts: Record<string, number> = {};
  // One sent while its client was not ready is handed in again as it is.
  const seen: WeakSet<Command> = new WeakSet<Command>();
  const sendCommand: IORedis["sendCommand"] = IORedis.prototype.sendCommand;

  IORedis.prototype.sendCommand = function (
    this: IORedis,
    ...args: Parameters<IORedis["sendCommand"]>
  ): unknown {
    const command: Command = args[0];

    if (
      !seen.has(command) &&
      command.args.some((argument: unknown): boolean => {
        return isQueueKey(argument, prefix);
      })
    ) {
      seen.add(command);
      const name: string = command.name.toLowerCase();
      counts[name] = (counts[name] || 0) + 1;
    }

    return sendCommand.apply(this, args);
  };

  try {
    const result: T = await work();

    return { result, counts: { ...counts } };
  } finally {
    IORedis.prototype.sendCommand = sendCommand;
  }
}

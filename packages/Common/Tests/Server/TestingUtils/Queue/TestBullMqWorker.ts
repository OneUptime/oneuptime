import { Worker } from "bullmq";
import { RedisOptions } from "ioredis";

/*
 * A BullMQ worker of a suite's own that is connected but takes no job
 * (autorun off): what a pod running a queue's worker looks like to CLIENT
 * LIST, which names its connection after the queue. Exported for packages
 * that do not depend on bullmq themselves - App's tests reach it through
 * Common, as they reach ioredis through TestRedisClient.
 */
export type TestBullMqWorker = Worker;

export async function connectIdleTestWorker(
  queueName: string,
  connection: RedisOptions,
): Promise<TestBullMqWorker> {
  const worker: Worker = new Worker(
    queueName,
    async (): Promise<void> => {
      // It never runs: autorun is off and nothing starts it.
    },
    {
      // A worker's blocking connection must wait on its commands for good.
      connection: { ...connection, maxRetriesPerRequest: null },
      autorun: false,
    },
  );

  // Ready once its blocking connection, named after the queue, is open.
  await worker.waitUntilReady();

  return worker;
}

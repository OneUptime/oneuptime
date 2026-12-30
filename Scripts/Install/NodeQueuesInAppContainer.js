// Run by node inside the app container of a release that was written in
// Node.js, just before an update replaces it: says which jobs that release
// has still to do, once it has done them or the time it is given is over.

/*
 * WaitForNodeQueues.js runs it as `docker compose exec -T app node -e <this
 * file> <seconds>`. It prints one line: the mark, then JSON:
 *
 *   { "queues": { "Telemetry": 3 }, "isSeparate": false }
 *   { "error": "connect ECONNREFUSED 172.18.0.2:6379" }
 *
 * queues holds the jobs of each queue that has any, isSeparate whether they
 * lie in a Valkey of their own (VALKEY_QUEUE_HOST) rather than the cache's.
 * It reads the queues with that release's own settings and Valkey client, so
 * Sentinel, TLS and a password work as they do for its jobs, and nothing of
 * them leaves the container.
 *
 * Two kinds of jobs are not counted. A schedule always has its next run
 * waiting, and the new release has schedules of its own. A workflow that
 * sleeps may do so for days, and the new release wakes it (its run is in
 * PostgreSQL).
 */

const path = require("path");

const ANSWER_MARK = "oneuptime-queues-answer:";

const LOOK_EVERY_MS = 2 * 1000;
const VALKEY_ANSWERS_WITHIN_MS = 10 * 1000;

// The most job ids read of one list: of a longer one, the rest is counted.
const MAX_IDS = 10 * 1000;

const answer = (said) => {
  process.stdout.write(`\n${ANSWER_MARK}${JSON.stringify(said)}\n`, () => {
    process.exit(0);
  });
};

const isCounted = (queue, id) => {
  return (
    String(id).indexOf("repeat:") !== 0 &&
    !(queue === "Workflow" && String(id).indexOf("-resume-") !== -1)
  );
};

// The jobs of a queue, looked for in the order a job goes through its lists.
// AuditLogWrite also retains failed jobs until retried because audit entries
// are stored nowhere else (#21809).
const jobsOf = async (client, queue) => {
  const lists = [
    ["delayed", "zrange", "zcard"],
    ["prioritized", "zrange", "zcard"],
    ["wait", "lrange", "llen"],
    ["paused", "lrange", "llen"],
    ["active", "lrange", "llen"],
  ];

  if (queue === "AuditLogWrite") {
    lists.push(["failed", "zrange", "zcard"]);
  }
  let jobs = 0;

  for (const [list, read, count] of lists) {
    const key = `bull:${queue}:${list}`;
    const ids = await client[read](key, 0, MAX_IDS - 1);

    jobs += ids.filter((id) => {
      return isCounted(queue, id);
    }).length;

    if (ids.length === MAX_IDS) {
      jobs += Math.max(0, (await client[count](key)) - MAX_IDS);
    }
  }

  return jobs;
};

const queuesWithJobs = async (client, names) => {
  const queues = {};

  for (const name of names) {
    const jobs = await jobsOf(client, name);

    if (jobs > 0) {
      queues[name] = jobs;
    }
  }

  return queues;
};

const main = async () => {
  const waitUntil = Date.now() + (Number(process.argv[1]) || 0) * 1000;
  const redisPath = require.resolve("Common/Server/Infrastructure/Redis");
  const Redis = require(redisPath).default;
  const { QueueName } = require("Common/Server/Infrastructure/Queue");
  const ValkeyClient = require(
    require.resolve("ioredis", { paths: [path.dirname(redisPath)] }),
  );
  const client = new ValkeyClient(
    Object.assign({}, Redis.getBullMQOptions(), {
      lazyConnect: true,
      maxRetriesPerRequest: 1,
      commandTimeout: VALKEY_ANSWERS_WITHIN_MS,
      connectTimeout: VALKEY_ANSWERS_WITHIN_MS,
      retryStrategy: () => {
        return null;
      },
    }),
  );
  let lastError = null;

  client.on("error", (error) => {
    lastError = error;
  });

  try {
    await client.connect();
  } catch (error) {
    throw lastError || error;
  }

  const names = Object.keys(QueueName).map((key) => {
    return QueueName[key];
  });
  let queues = await queuesWithJobs(client, names);

  while (Object.keys(queues).length > 0 && Date.now() < waitUntil) {
    await new Promise((resolve) => {
      setTimeout(resolve, LOOK_EVERY_MS);
    });
    queues = await queuesWithJobs(client, names);
  }

  answer({ queues: queues, isSeparate: Redis.isQueueValkeySeparate() });
};

main().catch((error) => {
  answer({ error: String((error && error.message) || error) });
});

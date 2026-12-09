import QueueJobConnections from "../../../Server/Infrastructure/Postgres/QueueJobConnections";
import QueueUnavailable, {
  QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
  QueueUnavailableException,
} from "../../../Server/Infrastructure/QueueUnavailable";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import logger, { OPERATOR_NOTICE } from "../../../Server/Utils/Logger";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { EventEmitter } from "events";
import type { SpyInstance } from "jest-mock";

/*
 * A job added outside a queue job, while the queue Valkey is away, is
 * refused within QueueUnavailable.addWaitsAtMostMs with a 503 that says when
 * to send it again, instead of being held until Valkey comes back (#12923).
 * The fail-fast client here is a stand-in that changes state when told to,
 * as ioredis' does: "ready" as it can take commands, "close" as it loses
 * its connection.
 */

class FakeClient extends EventEmitter {
  public status: string;

  public constructor(status: string) {
    super();
    this.status = status;
  }

  public becomeReady(): void {
    this.status = "ready";
    this.emit("ready");
  }

  public goAway(): void {
    this.status = "reconnecting";
    this.emit("close");
  }
}

let errorLog: SpyInstance<typeof logger.error>;
let infoLog: SpyInstance<typeof logger.info>;

function useClient(client: FakeClient | null): void {
  jest
    .spyOn(Redis, "getBullMqFailFastClient")
    .mockReturnValue(client as unknown as ClientType | null);
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

async function refusalOf(): Promise<unknown> {
  try {
    await QueueUnavailable.getReadyClient();
  } catch (error) {
    return error;
  }

  throw new Error("The add was not refused.");
}

beforeEach(() => {
  QueueUnavailable.reset();
  errorLog = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  infoLog = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  QueueUnavailable.reset();
  jest.restoreAllMocks();
});

describe("which adds are refused while the queue Valkey is away", () => {
  test("one made outside a queue job is", () => {
    expect(QueueUnavailable.isRefusedWhileAway({ waitsForValkey: false })).toBe(
      true,
    );
  });

  test("one made inside a queue job waits for Valkey, as before", async () => {
    const isRefused: boolean = await QueueJobConnections.runAsQueueJob(
      "Worker",
      async (): Promise<boolean> => {
        await sleep(1);
        return QueueUnavailable.isRefusedWhileAway({ waitsForValkey: false });
      },
    );

    expect(isRefused).toBe(false);
  });

  test("one whose caller waits for Valkey (a schedule, a run at startup) waits", () => {
    expect(QueueUnavailable.isRefusedWhileAway({ waitsForValkey: true })).toBe(
      false,
    );
  });

  test("work a queue job hands to code that answers as a request is refused, as the request was", () => {
    const isRefused: boolean = QueueJobConnections.runAsQueueJob(
      "Worker",
      (): boolean => {
        return QueueJobConnections.runOutsideQueueJob((): boolean => {
          return QueueUnavailable.isRefusedWhileAway({
            waitsForValkey: false,
          });
        });
      },
    );

    expect(isRefused).toBe(true);
  });
});

describe("the client a refused-while-away add goes through", () => {
  test("is none where Valkey is not connected, and the add goes through the shared client as before", async () => {
    useClient(null);

    await expect(QueueUnavailable.getReadyClient()).resolves.toBeNull();
  });

  test("a ready client is handed over at once", async () => {
    const client: FakeClient = new FakeClient("ready");
    useClient(client);

    await expect(QueueUnavailable.getReadyClient()).resolves.toBe(client);
  });

  test("one still connecting is waited for, and handed over as it is ready", async () => {
    const client: FakeClient = new FakeClient("connecting");
    useClient(client);
    QueueUnavailable.addWaitsAtMostMs = 2_000;

    setTimeout(() => {
      client.becomeReady();
    }, 50);

    const startedAt: number = Date.now();

    await expect(QueueUnavailable.getReadyClient()).resolves.toBe(client);
    expect(Date.now() - startedAt).toBeLessThan(1_000);
  });

  test("one away longer than the wait refuses at once, with a 503 that says when to send it again", async () => {
    const client: FakeClient = new FakeClient("reconnecting");
    useClient(client);
    QueueUnavailable.addWaitsAtMostMs = 100;

    // The first add waits out what is left of the wait.
    const firstStartedAt: number = Date.now();
    const first: unknown = await refusalOf();
    expect(Date.now() - firstStartedAt).toBeGreaterThanOrEqual(90);

    // Every later one is refused without waiting.
    const laterStartedAt: number = Date.now();
    const later: unknown = await refusalOf();
    expect(Date.now() - laterStartedAt).toBeLessThan(50);

    for (const refusal of [first, later]) {
      expect(refusal).toBeInstanceOf(QueueUnavailableException);
      expect(refusal).toBeInstanceOf(ServiceUnavailableException);
      expect((refusal as QueueUnavailableException).code).toBe(503);
      expect((refusal as QueueUnavailableException).retryAfterSeconds).toBe(
        QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
      );
      expect((refusal as QueueUnavailableException).message).toBe(
        "The job queue is not reachable right now, so this was not queued. Try again in 5 seconds.",
      );
    }
  });

  test("says once that it refuses, and once that the queue Valkey is back, with how many it refused", async () => {
    const client: FakeClient = new FakeClient("reconnecting");
    useClient(client);
    QueueUnavailable.addWaitsAtMostMs = 50;

    // ioredis reports why it cannot connect while the first add waits.
    const first: Promise<unknown> = refusalOf();
    client.emit("error", new Error("connect ECONNREFUSED 127.0.0.1:6379"));
    await first;

    for (let i: number = 0; i < 2; i++) {
      await refusalOf();
    }

    expect(errorLog).toHaveBeenCalledTimes(1);
    expect(String(errorLog.mock.calls[0]?.[0])).toContain(
      "Jobs added outside a queue job are refused: the queue Valkey is not reachable (reconnecting: connect ECONNREFUSED 127.0.0.1:6379).",
    );
    expect(String(errorLog.mock.calls[0]?.[0])).toContain(
      "answered 503 with Retry-After: 5",
    );

    client.becomeReady();

    expect(infoLog).toHaveBeenCalledTimes(1);
    expect(infoLog).toHaveBeenCalledWith(
      "The queue Valkey is reachable again: jobs added outside a queue job are queued again. 3 were refused while it was away.",
      OPERATOR_NOTICE,
    );

    // Away again: said again.
    client.goAway();
    await refusalOf();
    expect(errorLog).toHaveBeenCalledTimes(2);
  });

  test("a client that went away again is waited for from that moment, not refused at once", async () => {
    const client: FakeClient = new FakeClient("ready");
    useClient(client);
    QueueUnavailable.addWaitsAtMostMs = 2_000;

    await QueueUnavailable.getReadyClient();

    client.goAway();
    setTimeout(() => {
      client.becomeReady();
    }, 50);

    await expect(QueueUnavailable.getReadyClient()).resolves.toBe(client);
    expect(errorLog).not.toHaveBeenCalled();
  });

  test("adds that wait at once share one listener on the client", async () => {
    const client: FakeClient = new FakeClient("connecting");
    useClient(client);
    QueueUnavailable.addWaitsAtMostMs = 2_000;

    const waiting: Array<Promise<ClientType | null>> = [];

    for (let i: number = 0; i < 50; i++) {
      waiting.push(QueueUnavailable.getReadyClient());
    }

    await sleep(10);

    // QueueUnavailable's own "ready" listener, and the one the waiting adds share.
    expect(client.listenerCount("ready")).toBe(2);

    client.becomeReady();

    for (const result of await Promise.all(waiting)) {
      expect(result).toBe(client);
    }

    expect(client.listenerCount("ready")).toBe(1);
  });
});

describe("an add that failed as its connection to the queue Valkey did", () => {
  const maxRetries: Error = new Error(
    'Reached the max retries per request limit (which is 0). Refer to "maxRetriesPerRequest" option for details.',
  );
  Object.defineProperty(maxRetries, "name", {
    value: "MaxRetriesPerRequestError",
  });

  const aborted: Error = new Error("Command aborted due to connection close");
  aborted.name = "AbortError";

  test.each([
    [
      "sent while the client was not ready",
      new Error(
        "Stream isn't writeable and enableOfflineQueue options is false",
      ),
    ],
    ["flushed as the connection dropped", maxRetries],
    ["a pipeline cut short as the connection dropped", aborted],
    ["sent to a closed client", new Error("Connection is closed.")],
    ["not answered within the command timeout", new Error("Command timed out")],
  ])(
    "is refused as the queue being away: %s",
    (_what: string, error: Error) => {
      const refusal: unknown = QueueUnavailable.toRefusal(error);

      expect(refusal).toBeInstanceOf(QueueUnavailableException);
      expect((refusal as QueueUnavailableException).retryAfterSeconds).toBe(5);
    },
  );

  test("any other error is left as it is", () => {
    const outOfMemory: Error = new Error(
      "OOM command not allowed when used memory > 'maxmemory'.",
    );
    const refused: QueueUnavailableException = new QueueUnavailableException();

    expect(QueueUnavailable.toRefusal(outOfMemory)).toBe(outOfMemory);
    expect(QueueUnavailable.toRefusal(refused)).toBe(refused);
    expect(QueueUnavailable.toRefusal("not an error")).toBe("not an error");
  });
});

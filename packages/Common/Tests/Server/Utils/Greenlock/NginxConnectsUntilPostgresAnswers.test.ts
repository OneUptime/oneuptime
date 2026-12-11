import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import fs from "fs";
import path from "path";
import ts from "typescript";
import GracefulShutdown from "../../../../Server/Utils/GracefulShutdown";
import logger from "../../../../Server/Utils/Logger";
import PostgresConnection, {
  CONNECT_RETRY_DELAYS_SECONDS,
  STARTUP_TRANSIENT_WARN_ROUNDS,
  STARTUP_TRANSIENT_WARN_WINDOW_MS,
} from "../../../../../Nginx/Utils/PostgresConnection";

/*
 * The ingress's certificate sidecar keeps trying to connect to PostgreSQL
 * in the same process, however long PostgreSQL takes to answer (#12140).
 *
 * It used to exit when PostgresAppInstance.connect() gave up, after about
 * 50 seconds, and run.sh started it again after a growing delay. Meanwhile
 * nothing answered the liveness probe, which in Kubernetes asks the
 * sidecar's status server: three failures, 15 seconds apart, restarted the
 * container, nginx and all traffic with it.
 */

const NGINX_INDEX: string = path.resolve(
  __dirname,
  "../../../../../Nginx/Index.ts",
);

type Deferred = {
  promise: Promise<void>;
  resolve: () => void;
};

function deferred(): Deferred {
  let resolve: () => void = (): void => {};
  const promise: Promise<void> = new Promise<void>((done: () => void) => {
    resolve = done;
  });
  return { promise, resolve };
}

// Lets every promise that can settle now settle.
async function settle(): Promise<void> {
  for (let tick: number = 0; tick < 20; tick++) {
    await Promise.resolve();
  }
}

describe("the certificate sidecar's PostgreSQL connection", () => {
  let errorLogs: SpyInstance<typeof logger.error>;
  let warnLogs: SpyInstance<typeof logger.warn>;
  let infoLogs: SpyInstance<typeof logger.info>;

  beforeEach(() => {
    errorLogs = jest.spyOn(logger, "error").mockImplementation(() => {});
    warnLogs = jest.spyOn(logger, "warn").mockImplementation(() => {});
    infoLogs = jest.spyOn(logger, "info").mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const messagesOf: (
    spy:
      | SpyInstance<typeof logger.error>
      | SpyInstance<typeof logger.warn>
      | SpyInstance<typeof logger.info>,
  ) => Array<string> = (
    spy:
      | SpyInstance<typeof logger.error>
      | SpyInstance<typeof logger.warn>
      | SpyInstance<typeof logger.info>,
  ): Array<string> => {
    return spy.mock.calls.map((call: Array<unknown>) => {
      return String(call[0]);
    });
  };

  test("connects once, without waiting, when PostgreSQL answers", async () => {
    const connect: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {},
    );
    const sleep: Mock<(milliseconds: number) => Promise<void>> = jest.fn<
      (milliseconds: number) => Promise<void>
    >(async (): Promise<void> => {});

    await PostgresConnection.connectUntilConnected({ connect, sleep });

    expect(connect).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(errorLogs).not.toHaveBeenCalled();
    expect(infoLogs).not.toHaveBeenCalled();
  });

  test("tries again after each failed round: 5, 10, 20 and 40 seconds later, then every 60", async () => {
    let failuresLeft: number = 7;
    const connect: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {
        if (failuresLeft > 0) {
          failuresLeft--;
          throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
        }
      },
    );
    const sleep: Mock<(milliseconds: number) => Promise<void>> = jest.fn<
      (milliseconds: number) => Promise<void>
    >(async (): Promise<void> => {});

    await PostgresConnection.connectUntilConnected({ connect, sleep });

    expect(connect).toHaveBeenCalledTimes(8);
    expect(
      sleep.mock.calls.map((call: [number]) => {
        return call[0];
      }),
    ).toEqual([5000, 10000, 20000, 40000, 60000, 60000, 60000]);
    expect(CONNECT_RETRY_DELAYS_SECONDS).toEqual([5, 10, 20, 40, 60]);
  });

  test("says when it will try again, and when it connected", async () => {
    let failuresLeft: number = 6;
    const connect: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {
        if (failuresLeft > 0) {
          failuresLeft--;
          throw new Error('password authentication failed for user "postgres"');
        }
      },
    );

    await PostgresConnection.connectUntilConnected({
      connect,
      sleep: async (): Promise<void> => {},
    });

    expect(messagesOf(errorLogs)).toEqual(
      [5, 10, 20, 40, 60, 60].map((seconds: number) => {
        return `The certificate sidecar could not connect to PostgreSQL. It tries again in ${seconds} seconds. nginx keeps serving with the certificates on disk.`;
      }),
    );
    expect(messagesOf(infoLogs)).toEqual([
      "The certificate sidecar connected to PostgreSQL after 6 failed rounds.",
    ]);
  });

  test("names one failed round as one", async () => {
    let failuresLeft: number = 1;

    await PostgresConnection.connectUntilConnected({
      connect: async (): Promise<void> => {
        if (failuresLeft > 0) {
          failuresLeft--;
          throw new Error("timeout exceeded when trying to connect");
        }
      },
      sleep: async (): Promise<void> => {},
    });

    expect(messagesOf(infoLogs)).toEqual([
      "The certificate sidecar connected to PostgreSQL after 1 failed round.",
    ]);
  });

  test("never gives up while PostgreSQL stays down", async () => {
    const ROUNDS: number = 200;
    const connect: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {
        throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
      },
    );
    const waits: Array<number> = [];
    const outageGoesOn: Deferred = deferred();

    let settled: boolean = false;

    PostgresConnection.connectUntilConnected({
      connect,
      sleep: async (milliseconds: number): Promise<void> => {
        waits.push(milliseconds);

        if (waits.length === ROUNDS) {
          // Hold the last wait, so the test can look at a sidecar still trying.
          await outageGoesOn.promise;
        }
      },
    }).then(
      () => {
        settled = true;
      },
      () => {
        settled = true;
      },
    );

    for (let round: number = 0; round < ROUNDS * 2; round++) {
      await settle();
    }

    expect(settled).toBe(false);
    expect(connect).toHaveBeenCalledTimes(ROUNDS);
    expect(waits).toHaveLength(ROUNDS);
    expect(waits.slice(0, 5)).toEqual([5000, 10000, 20000, 40000, 60000]);
    expect(
      waits.slice(5).every((milliseconds: number) => {
        return milliseconds === 60000;
      }),
    ).toBe(true);
  });

  test("does not connect again until the wait is over", async () => {
    let failuresLeft: number = 1;
    const connect: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {
        if (failuresLeft > 0) {
          failuresLeft--;
          throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
        }
      },
    );
    const wait: Deferred = deferred();

    let connected: boolean = false;

    const connecting: Promise<void> = PostgresConnection.connectUntilConnected({
      connect,
      sleep: async (): Promise<void> => {
        await wait.promise;
      },
    }).then(() => {
      connected = true;
    });

    await settle();

    expect(connect).toHaveBeenCalledTimes(1);
    expect(connected).toBe(false);

    wait.resolve();
    await connecting;

    expect(connect).toHaveBeenCalledTimes(2);
    expect(connected).toBe(true);
  });

  test("logs transient PostgreSQL startup waits at warn during the initial grace window, then escalates to error", async () => {
    let now: number = Date.now();
    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });

    let failuresLeft: number = 5;
    await PostgresConnection.connectUntilConnected({
      connect: async (): Promise<void> => {
        if (failuresLeft > 0) {
          failuresLeft--;
          throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
        }
      },
      sleep: async (milliseconds: number): Promise<void> => {
        now += milliseconds;
      },
    });

    expect(STARTUP_TRANSIENT_WARN_ROUNDS).toBe(3);
    expect(STARTUP_TRANSIENT_WARN_WINDOW_MS).toBe(60_000);
    expect(messagesOf(warnLogs)).toEqual(
      [5, 10, 20].map((seconds: number) => {
        return `The certificate sidecar could not connect to PostgreSQL. It tries again in ${seconds} seconds. nginx keeps serving with the certificates on disk.`;
      }),
    );
    expect(messagesOf(errorLogs)).toEqual(
      [40, 60].map((seconds: number) => {
        return `The certificate sidecar could not connect to PostgreSQL. It tries again in ${seconds} seconds. nginx keeps serving with the certificates on disk.`;
      }),
    );
  });

  test("stops waiting cleanly without error logs during graceful shutdown", async () => {
    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(true);

    const sleep: Mock<(milliseconds: number) => Promise<void>> = jest.fn<
      (milliseconds: number) => Promise<void>
    >(async (): Promise<void> => {});

    await PostgresConnection.connectUntilConnected({
      connect: async (): Promise<void> => {
        throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
      },
      sleep,
    });

    expect(sleep).not.toHaveBeenCalled();
    expect(errorLogs).not.toHaveBeenCalled();
    expect(warnLogs).not.toHaveBeenCalled();
    expect(messagesOf(infoLogs)).toEqual([
      "The certificate sidecar stopped waiting for PostgreSQL: shutting down.",
    ]);
  });
});

/*
 * The wiring in Nginx/Index.ts, read from the source: importing it would
 * boot the sidecar. Comments are not part of the syntax tree, so a comment
 * can neither satisfy nor break an assertion.
 */

type Wiring = {
  // Where each call starts, by the text of what it calls.
  callsAt: Map<string, Array<number>>;
  awaited: Set<string>;
  // PostgresAppInstance.connect() calls outside connectUntilConnected.
  directConnects: number;
  // And inside it.
  retriedConnects: number;
};

function wiringOf(text: string): Wiring {
  const source: ts.SourceFile = ts.createSourceFile(
    "Index.ts",
    text,
    ts.ScriptTarget.Latest,
    true,
  );
  const wiring: Wiring = {
    callsAt: new Map<string, Array<number>>(),
    awaited: new Set<string>(),
    directConnects: 0,
    retriedConnects: 0,
  };

  const visit: (node: ts.Node, insideRetry: boolean) => void = (
    node: ts.Node,
    insideRetry: boolean,
  ): void => {
    let childrenInsideRetry: boolean = insideRetry;

    if (ts.isCallExpression(node)) {
      const callee: string = node.expression.getText(source);

      wiring.callsAt.set(callee, [
        ...(wiring.callsAt.get(callee) || []),
        node.getStart(source),
      ]);

      if (ts.isAwaitExpression(node.parent)) {
        wiring.awaited.add(callee);
      }

      if (callee === "PostgresAppInstance.connect") {
        if (insideRetry) {
          wiring.retriedConnects++;
        } else {
          wiring.directConnects++;
        }
      }

      if (callee === "PostgresConnection.connectUntilConnected") {
        childrenInsideRetry = true;
      }
    }

    ts.forEachChild(node, (child: ts.Node) => {
      visit(child, childrenInsideRetry);
    });
  };

  visit(source, false);
  return wiring;
}

const CERTIFICATE_JOB_INITS: Array<string> = [
  "AcmeWriteCertificatesJob.init",
  "WriteCustomCertsToDiskJob.init",
  "WriteServerCertToDiskJob.init",
];

function problemsOf(wiring: Wiring): Array<string> {
  const problems: Array<string> = [];
  const retries: Array<number> =
    wiring.callsAt.get("PostgresConnection.connectUntilConnected") || [];
  const appInits: Array<number> = wiring.callsAt.get("App.init") || [];

  if (wiring.directConnects > 0) {
    problems.push(
      "calls PostgresAppInstance.connect() outside PostgresConnection.connectUntilConnected",
    );
  }

  if (retries.length !== 1 || wiring.retriedConnects !== 1) {
    problems.push(
      "does not connect once through PostgresConnection.connectUntilConnected",
    );
    return problems;
  }

  if (!wiring.awaited.has("PostgresConnection.connectUntilConnected")) {
    problems.push("does not wait for the connection");
  }

  if (
    appInits.length !== 1 ||
    !wiring.awaited.has("App.init") ||
    appInits[0]! > retries[0]!
  ) {
    problems.push(
      "does not start the status server before it connects, so nothing answers liveness meanwhile",
    );
  }

  for (const jobInit of CERTIFICATE_JOB_INITS) {
    const at: Array<number> = wiring.callsAt.get(jobInit) || [];

    if (
      at.length !== 1 ||
      at.some((position: number) => {
        return position < retries[0]!;
      })
    ) {
      problems.push(`does not start ${jobInit} once, after it connects`);
    }
  }

  return problems;
}

describe("Nginx/Index.ts", () => {
  test("keeps trying to connect to PostgreSQL, with the status server already up", () => {
    expect(problemsOf(wiringOf(fs.readFileSync(NGINX_INDEX, "utf8")))).toEqual(
      [],
    );
  });

  test("the check catches the wiring that exited when connect() gave up", () => {
    const exitingWiring: string = `
      const init = async () => {
        await App.init({ statusOptions: {} });
        await PostgresAppInstance.connect();
        AcmeWriteCertificatesJob.init();
        WriteCustomCertsToDiskJob.init();
        WriteServerCertToDiskJob.init();
      };
    `;

    expect(problemsOf(wiringOf(exitingWiring))).toEqual([
      "calls PostgresAppInstance.connect() outside PostgresConnection.connectUntilConnected",
      "does not connect once through PostgresConnection.connectUntilConnected",
    ]);
  });

  test("the check catches a connection made before the status server is up", () => {
    const connectFirst: string = `
      const init = async () => {
        await PostgresConnection.connectUntilConnected({
          connect: async () => { await PostgresAppInstance.connect(); },
        });
        await App.init({ statusOptions: {} });
        AcmeWriteCertificatesJob.init();
        WriteCustomCertsToDiskJob.init();
        WriteServerCertToDiskJob.init();
      };
    `;

    expect(problemsOf(wiringOf(connectFirst))).toEqual([
      "does not start the status server before it connects, so nothing answers liveness meanwhile",
    ]);
  });

  test("the check catches jobs started before the connection", () => {
    const jobsFirst: string = `
      const init = async () => {
        await App.init({ statusOptions: {} });
        AcmeWriteCertificatesJob.init();
        PostgresConnection.connectUntilConnected({
          connect: async () => { await PostgresAppInstance.connect(); },
        });
        WriteCustomCertsToDiskJob.init();
        WriteServerCertToDiskJob.init();
      };
    `;

    expect(problemsOf(wiringOf(jobsFirst))).toEqual([
      "does not wait for the connection",
      "does not start AcmeWriteCertificatesJob.init once, after it connects",
    ]);
  });
});

import Express from "../../../Server/Utils/Express";
import ExpressRouterGate from "../../../Server/Utils/ExpressRouterGate";
import ExpressRouterGroup, {
  RouterGroup,
} from "../../../Server/Utils/ExpressRouterGroup";
import {
  ComparedRuns,
  fastestRunsComparedAsync,
} from "../../Helpers/FastestRun";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import express from "express";
import timers from "timers";
/*
 * Express 4's own Layer: every route and mount a path is tried against
 * (express ships no types for it).
 */
// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const expressLayer: unknown = require("express/lib/router/layer");

/*
 * Express hands requests on with setImmediate, and Common's jest
 * environment (jsdom) does not expose it: lend it Node's own, as
 * ExpressRouterGate.test.ts does, so the apps below route as in production.
 */
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * ROUTERS MOUNTED ONE AFTER ANOTHER AT ONE PATH ARE ONE MOUNT (#12196).
 *
 * ExpressRouterGroup.groupMounts(app) has app.use() put each gated router
 * mounted at the path of the router mounted just before it in that router's
 * mount - a group - which hands a request only to the routers whose routes
 * can match its first path segment, in order. These hold:
 *
 *  - which mounts are grouped: gated routers, one after another, at one
 *    path given as a string (or none: "/"); anything else stays a mount of
 *    its own in its place, and the next router starts a new group;
 *  - a request is handed to the routers that can match it and to those the
 *    gate cannot read, in the order they were mounted, and to no other;
 *  - a router mounted later, and a route added later, are reached;
 *  - a router that changes the URL hands the request to the routers after
 *    it that can match the new URL; an error, a throw and next("router")
 *    go where Express sends them;
 *  - a long run of routers that hand a request straight back does not grow
 *    the call stack;
 *  - a request past 760 routers is tried against as many layers as one
 *    past 10, reaches its handler without waiting for a setImmediate, and
 *    costs a small part of the CPU it cost with the routers mounted one by
 *    one;
 *  - Express.getExpressApp() groups.
 *
 * ExpressRouterGate.test.ts holds a grouped app to Express's own answers
 * for its long list of requests.
 */

type Handler = (
  req: express.Request,
  res: express.Response,
  next: express.NextFunction,
) => void;

interface StackLayer {
  handle: unknown;
  route?: unknown;
}

function stackOf(app: express.Application): Array<StackLayer> {
  return (app as unknown as { _router: { stack: Array<StackLayer> } })._router
    .stack;
}

// The groups an app mounts, in order.
function groupsOf(app: express.Application): Array<RouterGroup> {
  return stackOf(app)
    .map((layer: StackLayer): RouterGroup | null => {
      return ExpressRouterGroup.getGroup(layer.handle);
    })
    .filter((group: RouterGroup | null): group is RouterGroup => {
      return group !== null;
    });
}

function groupedApp(): express.Application {
  return ExpressRouterGroup.groupMounts(express());
}

function gatedRouter(): express.Router {
  return ExpressRouterGate.gate(express.Router());
}

// What answered a request: the handler's label, or how it ended.
interface Ending {
  answeredBy?: string;
  status?: number;
  error?: string;
  url?: string;
  baseUrl?: string;
}

/*
 * Dispatch a request through the app in this process: the handler answers
 * through `done`, as do the app's last resort and its error handler.
 */
function dispatch(
  app: express.Application,
  method: string,
  url: string,
): Promise<Ending> {
  return new Promise((resolve: (ending: Ending) => void) => {
    const req: Record<string, unknown> = {
      method: method,
      url: url,
      headers: {},
      done: resolve,
    };
    const res: Record<string, unknown> = {
      setHeader: (): void => {},
      getHeader: (): undefined => {
        return undefined;
      },
      headersSent: false,
    };

    (
      app as unknown as {
        handle: (
          req: unknown,
          res: unknown,
          callback: (err?: unknown) => void,
        ) => void;
      }
    ).handle(req, res, (err?: unknown) => {
      if (err) {
        resolve({ error: String((err as Error).message || err) });
        return;
      }

      resolve({ status: 404 });
    });
  });
}

function answer(label: string): Handler {
  return (req: express.Request): void => {
    (req as unknown as { done: (ending: Ending) => void }).done({
      answeredBy: label,
      url: req.url,
      baseUrl: req.baseUrl,
    });
  };
}

// A model's API router, as BaseAPI builds it.
function modelRouter(path: string, label: string): express.Router {
  const router: express.Router = gatedRouter();

  router.post(path, answer(`${label} create`));
  router.post(`${path}/get-list`, answer(`${label} get-list`));
  router.get(`${path}/get-list`, answer(`${label} get-list`));
  router.post(`${path}/count`, answer(`${label} count`));
  router.post(`${path}/:id/get-item`, answer(`${label} get-item`));
  router.get(`${path}/:id/get-item`, answer(`${label} get-item`));
  router.put(`${path}/:id`, answer(`${label} update`));
  router.post(`${path}/:id/update-item`, answer(`${label} update`));
  router.delete(`${path}/:id`, answer(`${label} delete`));
  router.post(`${path}/:id/delete-item`, answer(`${label} delete`));

  return router;
}

// Which of `routers` a request was handed to, by their labels, in order.
function recordHandedTo(
  routers: Array<[string, express.Router]>,
): Array<string> {
  const handedTo: Array<string> = [];

  for (const [label, router] of routers) {
    const target: { handle: Handler } = router as unknown as {
      handle: Handler;
    };
    const handle: Handler = target.handle;

    target.handle = function (
      this: unknown,
      req: express.Request,
      res: express.Response,
      next: express.NextFunction,
    ): void {
      handedTo.push(label);
      handle.call(this, req, res, next);
    };
  }

  return handedTo;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which mounts app.use() groups", () => {
  test("gated routers mounted one after another at one path: one mount, in order", () => {
    const app: express.Application = groupedApp();
    const routers: Array<express.Router> = [
      modelRouter("/monitor", "monitor"),
      modelRouter("/incident", "incident"),
      modelRouter("/alert", "alert"),
    ];

    for (const router of routers) {
      app.use("/api", router);
    }

    // Express's own two (query, expressInit), and the group.
    expect(stackOf(app)).toHaveLength(3);
    expect(groupsOf(app)).toHaveLength(1);
    expect(groupsOf(app)[0]!.getRouters()).toEqual(routers);
  });

  test("a router mounted with no path is grouped at /, as Express mounts it", async () => {
    const app: express.Application = groupedApp();

    app.use(modelRouter("/login", "login"));
    app.use("/", modelRouter("/signup", "signup"));

    expect(groupsOf(app)).toHaveLength(1);
    expect(await dispatch(app, "GET", "/signup/get-list")).toEqual({
      answeredBy: "signup get-list",
      url: "/signup/get-list",
      baseUrl: "",
    });
  });

  test.each([
    [
      "a middleware",
      (app: express.Application): void => {
        app.use(
          "/api",
          (
            _req: express.Request,
            _res: express.Response,
            next: express.NextFunction,
          ) => {
            next();
          },
        );
      },
    ],
    [
      "a route of the app's own",
      (app: express.Application): void => {
        app.get("/api/between", answer("between"));
      },
    ],
    [
      "a router at another path",
      (app: express.Application): void => {
        app.use("/identity", modelRouter("/login", "login"));
      },
    ],
    [
      "a router Express made itself",
      (app: express.Application): void => {
        const router: express.Router = express.Router();
        router.get("/plain/x", answer("plain"));
        app.use("/api", router);
      },
    ],
    [
      "a router at a list of paths",
      (app: express.Application): void => {
        app.use(["/api", "/v1"], modelRouter("/listed", "listed"));
      },
    ],
    [
      "two routers in one call",
      (app: express.Application): void => {
        app.use(
          "/api",
          modelRouter("/first", "first"),
          modelRouter("/second", "second"),
        );
      },
    ],
    [
      "an app",
      (app: express.Application): void => {
        const subApp: express.Application = express();
        subApp.get("/sub/x", answer("sub"));
        app.use("/api", subApp);
      },
    ],
  ] as Array<[string, (app: express.Application) => void]>)(
    "%s stays a mount of its own, in its place, and the next router starts a new group",
    async (
      _label: string,
      mountBetween: (app: express.Application) => void,
    ) => {
      const app: express.Application = groupedApp();
      const before: express.Router = modelRouter("/monitor", "monitor");
      const after: express.Router = modelRouter("/incident", "incident");

      app.use("/api", before);
      const layersBefore: number = stackOf(app).length;
      mountBetween(app);
      const between: Array<StackLayer> = stackOf(app).slice(layersBefore);
      app.use("/api", after);

      const stack: Array<StackLayer> = stackOf(app);
      // Where the group holding `router` is mounted, and the group.
      const placeOf: (router: express.Router) => number = (
        router: express.Router,
      ): number => {
        return stack.findIndex((layer: StackLayer) => {
          return Boolean(
            ExpressRouterGroup.getGroup(layer.handle)
              ?.getRouters()
              .includes(router),
          );
        });
      };

      // Each in a group of its own: the one before, what was mounted between, the one after.
      expect(
        ExpressRouterGroup.getGroup(
          stack[placeOf(before)]!.handle,
        )!.getRouters(),
      ).toEqual([before]);
      expect(
        ExpressRouterGroup.getGroup(
          stack[placeOf(after)]!.handle,
        )!.getRouters(),
      ).toEqual([after]);
      expect(between.length).toBeGreaterThan(0);
      expect(placeOf(before)).toBe(layersBefore - 1);
      expect(placeOf(after)).toBe(layersBefore + between.length);
      expect(stack.slice(layersBefore, layersBefore + between.length)).toEqual(
        between,
      );

      expect(
        (await dispatch(app, "POST", "/api/incident/count")).answeredBy,
      ).toBe("incident count");
      expect(
        (await dispatch(app, "POST", "/api/monitor/count")).answeredBy,
      ).toBe("monitor count");
    },
  );

  test("an app that does not group mounts each router, as Express does", () => {
    const app: express.Application = express();

    app.use("/api", modelRouter("/monitor", "monitor"));
    app.use("/api", modelRouter("/incident", "incident"));

    expect(ExpressRouterGroup.isGrouping(app)).toBe(false);
    expect(groupsOf(app)).toHaveLength(0);
    expect(stackOf(app)).toHaveLength(4);
  });

  test("grouping an app twice wraps app.use once", () => {
    const app: express.Application = groupedApp();
    const use: unknown = app.use;

    expect(ExpressRouterGroup.groupMounts(app)).toBe(app);
    expect(app.use).toBe(use);
    expect(ExpressRouterGroup.isGrouping(app)).toBe(true);
  });

  test("Express.getExpressApp() groups", () => {
    Express.setupExpress();

    expect(ExpressRouterGroup.isGrouping(Express.getExpressApp())).toBe(true);
  });
});

describe("whom a request is handed to", () => {
  test("the routers whose routes can match its first segment and those the gate cannot read, in order, and no other", async () => {
    const app: express.Application = groupedApp();
    const monitor: express.Router = modelRouter("/monitor", "monitor");
    const incident: express.Router = modelRouter("/incident", "incident");
    // Reads every request: a middleware of its own.
    const withMiddleware: express.Router = gatedRouter();
    withMiddleware.use(
      (
        _req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ) => {
        next();
      },
    );
    // A second router for /monitor: a feature's own endpoints.
    const monitorFeature: express.Router = gatedRouter();
    monitorFeature.get("/monitor/feature", answer("monitor feature"));
    const alert: express.Router = modelRouter("/alert", "alert");

    const routers: Array<[string, express.Router]> = [
      ["monitor", monitor],
      ["incident", incident],
      ["middleware", withMiddleware],
      ["monitor feature", monitorFeature],
      ["alert", alert],
    ];

    for (const [, router] of routers) {
      app.use("/api", router);
    }

    const handedTo: Array<string> = recordHandedTo(routers);

    expect(
      (await dispatch(app, "GET", "/api/monitor/feature")).answeredBy,
    ).toBe("monitor feature");
    expect(handedTo).toEqual(["monitor", "middleware", "monitor feature"]);

    handedTo.length = 0;
    expect((await dispatch(app, "POST", "/api/alert/count")).answeredBy).toBe(
      "alert count",
    );
    expect(handedTo).toEqual(["middleware", "alert"]);

    handedTo.length = 0;
    expect(await dispatch(app, "GET", "/api/nothing-here")).toEqual({
      status: 404,
    });
    expect(handedTo).toEqual(["middleware"]);

    // A URL Express reads another way: every router, in order.
    handedTo.length = 0;
    expect(await dispatch(app, "GET", "/api/monitor#x")).toEqual({
      status: 404,
    });
    expect(handedTo).toEqual([
      "monitor",
      "incident",
      "middleware",
      "monitor feature",
      "alert",
    ]);

    // Upper case: Express matches without case.
    handedTo.length = 0;
    expect((await dispatch(app, "POST", "/API/MONITOR/count")).answeredBy).toBe(
      "monitor count",
    );
    expect(handedTo).toEqual(["monitor"]);
  });

  test("a router reached sees the request as it did mounted on its own", async () => {
    const app: express.Application = groupedApp();

    for (let index: number = 0; index < 20; index++) {
      app.use("/api", modelRouter(`/model-${index}`, `model ${index}`));
    }

    expect(
      await dispatch(app, "POST", "/api/model-17/abc/get-item?x=1"),
    ).toEqual({
      answeredBy: "model 17 get-item",
      url: "/model-17/abc/get-item?x=1",
      baseUrl: "/api",
    });
  });

  test("a router mounted after the first request joins the group, and is reached", async () => {
    const app: express.Application = groupedApp();

    app.use("/api", modelRouter("/monitor", "monitor"));

    expect((await dispatch(app, "POST", "/api/monitor/count")).answeredBy).toBe(
      "monitor count",
    );
    expect(await dispatch(app, "POST", "/api/late/count")).toEqual({
      status: 404,
    });

    app.use("/api", modelRouter("/late", "late"));

    expect(groupsOf(app)).toHaveLength(1);
    expect((await dispatch(app, "POST", "/api/late/count")).answeredBy).toBe(
      "late count",
    );
  });

  test("a route added after the first request is reached, in a router or a router it mounts at /", async () => {
    const app: express.Application = groupedApp();
    const router: express.Router = modelRouter("/monitor", "monitor");
    const inner: express.Router = gatedRouter();
    inner.get("/inner/early", answer("inner early"));
    router.use("/", inner);
    app.use("/api", router);
    app.use("/api", modelRouter("/incident", "incident"));

    expect((await dispatch(app, "GET", "/api/inner/early")).answeredBy).toBe(
      "inner early",
    );
    expect(await dispatch(app, "GET", "/api/late/x")).toEqual({ status: 404 });
    expect(await dispatch(app, "GET", "/api/deeper/x")).toEqual({
      status: 404,
    });

    router.get("/late/x", answer("late"));
    inner.get("/deeper/x", answer("deeper"));

    expect((await dispatch(app, "GET", "/api/late/x")).answeredBy).toBe("late");
    expect((await dispatch(app, "GET", "/api/deeper/x")).answeredBy).toBe(
      "deeper",
    );
  });

  test("a router that changes the URL hands the request to the routers after it that match the new one", async () => {
    const app: express.Application = groupedApp();
    const rewriter: express.Router = gatedRouter();
    rewriter.get(
      "/old-name/:rest",
      (
        req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ) => {
        req.url = `/new-name/${req.params["rest"]}`;
        next();
      },
    );
    const earlier: express.Router = gatedRouter();
    earlier.get("/new-name/:rest", answer("earlier new name"));
    const later: express.Router = gatedRouter();
    later.get("/new-name/:rest", answer("later new name"));

    app.use("/api", earlier);
    app.use("/api", rewriter);
    app.use("/api", later);

    expect(await dispatch(app, "GET", "/api/old-name/x")).toEqual({
      answeredBy: "later new name",
      url: "/new-name/x",
      baseUrl: "/api",
    });

    // As Express itself routes it, mounted one by one.
    const plain: express.Application = express();
    plain.use("/api", earlier);
    plain.use("/api", rewriter);
    plain.use("/api", later);

    expect(await dispatch(plain, "GET", "/api/old-name/x")).toEqual({
      answeredBy: "later new name",
      url: "/new-name/x",
      baseUrl: "/api",
    });
  });

  test("an error ends the group: the routers after it are not handed the request, the error handler is", async () => {
    const app: express.Application = groupedApp();
    const failing: express.Router = gatedRouter();
    failing.get(
      "/monitor/fail",
      (
        _req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ) => {
        next(new Error("monitor failed"));
      },
    );
    const after: express.Router = gatedRouter();
    after.get("/monitor/fail", answer("after"));

    app.use("/api", failing);
    app.use("/api", after);

    const handedTo: Array<string> = recordHandedTo([
      ["failing", failing],
      ["after", after],
    ]);

    expect(await dispatch(app, "GET", "/api/monitor/fail")).toEqual({
      error: "monitor failed",
    });
    expect(handedTo).toEqual(["failing"]);
  });

  test("a router that throws hands the error on, as Express's Layer does", async () => {
    const app: express.Application = groupedApp();
    const throwing: express.Router = modelRouter("/monitor", "monitor");
    (throwing as unknown as { handle: Handler }).handle = (): void => {
      throw new Error("router threw");
    };

    app.use("/api", throwing);
    app.use("/api", modelRouter("/incident", "incident"));

    expect(await dispatch(app, "POST", "/api/monitor/count")).toEqual({
      error: "router threw",
    });
    expect(
      (await dispatch(app, "POST", "/api/incident/count")).answeredBy,
    ).toBe("incident count");
  });

  test('next("router") hands the request to the routers after it', async () => {
    const app: express.Application = groupedApp();
    const leaving: express.Router = gatedRouter();
    leaving.get(
      "/monitor/leave",
      (
        _req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ) => {
        next("router");
      },
    );
    leaving.get("/monitor/leave", answer("never"));
    const after: express.Router = gatedRouter();
    after.get("/monitor/leave", answer("after"));

    app.use("/api", leaving);
    app.use("/api", after);

    expect((await dispatch(app, "GET", "/api/monitor/leave")).answeredBy).toBe(
      "after",
    );
  });

  test("a long run of routers handing the request straight back does not grow the call stack", async () => {
    const app: express.Application = groupedApp();

    for (let index: number = 0; index < 20000; index++) {
      // Read by no gate (a middleware of its own), and handing every request straight back.
      const router: express.Router = gatedRouter();
      router.use(answer("never"));
      (router as unknown as { handle: Handler }).handle = (
        _req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ): void => {
        next();
      };
      app.use("/api", router);
    }

    app.use("/api", answer("after the run"));

    expect((await dispatch(app, "GET", "/api/x")).answeredBy).toBe(
      "after the run",
    );
  });
});

describe("a request past hundreds of routers", () => {
  // Monitor's API is mounted 550th of the App's 765 at /api (#12196).
  const ROUTERS: number = 760;

  function bigApp(
    app: express.Application,
    routers: number,
    targetAt: number,
  ): express.Application {
    /*
     * As the App's: a middleware first (the old Runbook Agent paths'
     * rewrite), then AcmeChallengeAPI's router, which mounts its
     * /.well-known router at "/".
     */
    app.use(
      "/api",
      (
        _req: express.Request,
        _res: express.Response,
        next: express.NextFunction,
      ) => {
        next();
      },
    );
    const acme: express.Router = modelRouter("/acme-challenge", "acme");
    const wellKnown: express.Router = gatedRouter();
    wellKnown.get("/acme-challenge/.well-known/:token", answer("acme token"));
    acme.use("/", wellKnown);
    app.use("/api", acme);

    for (let index: number = 0; index < routers; index++) {
      app.use(
        "/api",
        index === targetAt
          ? modelRouter("/monitor", "monitor")
          : modelRouter(`/model-${index}`, `model ${index}`),
      );
    }

    return app;
  }

  // What routing a request costs: the layers tried, and the setImmediates waited for.
  async function routingOf(
    app: express.Application,
  ): Promise<{ tried: number; waited: number; ending: Ending }> {
    const layerPrototype: { match: (path: string) => boolean } = (
      expressLayer as unknown as {
        prototype: { match: (path: string) => boolean };
      }
    ).prototype;
    const match: (path: string) => boolean = layerPrototype.match;
    let tried: number = 0;

    // Warm: the group reads its routers on the first request.
    await dispatch(app, "POST", "/api/monitor/get-list");

    layerPrototype.match = function (this: unknown, path: string): boolean {
      tried++;
      return match.call(this, path);
    };

    const realSetImmediate: typeof setImmediate = globalThis.setImmediate;
    let waited: number = 0;

    (globalThis as unknown as { setImmediate: unknown }).setImmediate = (
      ...args: Array<unknown>
    ): unknown => {
      waited++;
      return (realSetImmediate as unknown as (...a: Array<unknown>) => unknown)(
        ...args,
      );
    };

    try {
      const ending: Ending = await dispatch(
        app,
        "POST",
        "/api/monitor/get-list",
      );

      return { tried, waited, ending };
    } finally {
      layerPrototype.match = match;
      (globalThis as unknown as { setImmediate: unknown }).setImmediate =
        realSetImmediate;
    }
  }

  test("is tried against as many layers as a request past ten, and waits for no setImmediate", async () => {
    const pastTen: { tried: number; waited: number; ending: Ending } =
      await routingOf(bigApp(groupedApp(), 11, 10));
    const pastMany: { tried: number; waited: number; ending: Ending } =
      await routingOf(bigApp(groupedApp(), ROUTERS, 550));
    const oneByOne: { tried: number; waited: number; ending: Ending } =
      await routingOf(bigApp(express(), ROUTERS, 550));

    for (const routing of [pastTen, pastMany, oneByOne]) {
      expect(routing.ending.answeredBy).toBe("monitor get-list");
    }

    /*
     * Grouped: Express's own two layers, the middleware, the group, and the
     * routes of Monitor's router - the acme router's too: the gate reads
     * the router it mounts at "/", so it is not handed the request.
     */
    expect(pastMany.tried).toBe(pastTen.tried);
    expect(pastMany.tried).toBeLessThan(20);
    expect(pastMany.waited).toBe(0);

    // Mounted one by one: every mount before Monitor's, and a wait every 100.
    expect(oneByOne.tried).toBeGreaterThan(550);
    expect(oneByOne.waited).toBeGreaterThanOrEqual(5);
  });

  test("costs a small part of the CPU it cost with the routers mounted one by one", async () => {
    const oneByOne: express.Application = bigApp(express(), ROUTERS, 550);
    const grouped: express.Application = bigApp(groupedApp(), ROUTERS, 550);
    // No router before Monitor's: what everything but the routing costs.
    const alone: express.Application = bigApp(groupedApp(), 1, 0);

    const batchOf: (app: express.Application) => () => Promise<number> = (
      app: express.Application,
    ): (() => Promise<number>) => {
      return async (): Promise<number> => {
        let answered: number = 0;

        for (let index: number = 0; index < 300; index++) {
          const ending: Ending = await dispatch(
            app,
            "POST",
            "/api/monitor/get-list",
          );

          if (ending.answeredBy === "monitor get-list") {
            answered++;
          }
        }

        return answered;
      };
    };

    // CPU time, in milliseconds (process.cpuUsage), not the wall clock.
    const cpu: () => number = (): number => {
      const used: NodeJS.CpuUsage = process.cpuUsage();
      return (used.user + used.system) / 1000;
    };

    const againstOneByOne: ComparedRuns<number, number> =
      await fastestRunsComparedAsync({
        first: batchOf(oneByOne),
        second: batchOf(grouped),
        now: cpu,
      });
    const againstAlone: ComparedRuns<number, number> =
      await fastestRunsComparedAsync({
        first: batchOf(alone),
        second: batchOf(grouped),
        now: cpu,
      });

    expect(againstOneByOne.first.result).toBe(300);
    expect(againstOneByOne.second.result).toBe(300);
    expect(againstAlone.first.result).toBe(300);

    const routingOneByOne: number =
      againstOneByOne.first.inMs - againstAlone.first.inMs;
    const routingGrouped: number = Math.max(
      0,
      againstAlone.second.inMs - againstAlone.first.inMs,
    );

    // Measured: about 40 times less routing; a tenth leaves room for a busy runner.
    expect(routingGrouped * 10).toBeLessThan(routingOneByOne);
    expect(againstOneByOne.second.inMs * 3).toBeLessThan(
      againstOneByOne.first.inMs,
    );
  });
});

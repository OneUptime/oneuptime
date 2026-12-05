import ExpressRouterGate, { RouterReading } from "./ExpressRouterGate";
import express from "express";

/*
 * ROUTERS MOUNTED ONE AFTER ANOTHER AT ONE PATH ARE ONE MOUNT (#12196).
 *
 * The App mounts about 760 routers at /api, one after another: a model's
 * API each (BaseAPI) and a feature's endpoints. Express 4 walks an app's
 * mounts in order, so POST /api/monitor/get-list went through each of the
 * ~550 mounts before Monitor's: /api matched, cut off the URL, the router
 * called - which ExpressRouterGate passes straight on, its routes not tried
 * - and /api put back, about 0.2 ms of CPU for each API request. A router
 * that passes a request on does so at once, and Express breaks a chain of
 * those with a setImmediate every 100 mounts: the request waited behind the
 * event loop's other work five times before it reached its handler.
 *
 * groupMounts(app) has app.use() put a gated router (Express.getRouter())
 * mounted at the same path as the router mounted just before it in that
 * router's mount: the mount is a group, and the group hands a request only
 * to the routers whose routes can match its first path segment, as the
 * gate reads them (ExpressRouterGate.read), in the order they were mounted.
 * Express would have handed it to the others too, and each would have
 * passed it straight on. A router the gate cannot read (a middleware of its
 * own, a route with a parameter first) is handed every request, in its
 * place. So:
 *
 *   - which handler answers, and what it sees (params, baseUrl, url,
 *     originalUrl), is as it was: the group is mounted where its first
 *     router was, at the same path, and each router saves and puts back
 *     what it changes of the request, as it did between mounts;
 *   - anything else mounted - a middleware, a route of the app's own, a
 *     router on another path, a router Express made itself - stays a mount
 *     of its own, in its place, and the next router starts a new group;
 *   - a router that ends with an error ends the group: Express hands an
 *     error past every router to the error handlers after them;
 *   - a router that changes the URL and hands the request on hands it to
 *     the routers after it that can match the new first segment;
 *   - each router's routes are read again when their number changes, and
 *     routers mounted later join the group: both are seen by the next
 *     request.
 *
 * The routers a request is handed are read once, from the group's index
 * (a lookup by first segment), not by walking every router before them:
 * routing no longer grows with how many routers come first, and nothing
 * waits for a setImmediate on the way to a router that answers.
 */

const GROUPING: unique symbol = Symbol("oneuptime.expressRouterGroup");

const GROUPED: unique symbol = Symbol("oneuptime.expressRouterGroupMount");

/*
 * How many routers a group hands a request to, each handing it straight
 * back, before it waits for a setImmediate - Express's own limit, which
 * keeps the call stack short.
 */
const MOST_IN_A_ROW: number = 100;

type HandleFunction = (
  req: express.Request,
  res: express.Response,
  out: express.NextFunction,
) => void;

// A router made by express.Router(): called as Express calls a mount.
type MountedRouter = HandleFunction & {
  stack: Array<unknown>;
  handle: HandleFunction;
};

interface RouterLayer {
  handle?: unknown;
}

interface GroupingApp {
  use: (...args: Array<unknown>) => unknown;
  _router?: { stack: Array<RouterLayer> } | undefined;
  [GROUPING]?: boolean;
}

interface GroupIndex {
  // How many routers the group had when this was read.
  routers: number;
  // What was read of each router, in order: the index holds while each does.
  readings: Array<RouterReading>;
  /*
   * By first segment: the routers whose routes can match it and those the
   * gate cannot read, by their place in the group, in order.
   */
  bySegment: Map<string, Array<number>>;
  // The routers the gate cannot read: every request is handed to them.
  unread: Array<number>;
  // Every router: a URL Express reads another way is handed to each.
  every: Array<number>;
}

export class RouterGroup {
  // Mounted where the group's first router was: Express calls it as it called the router.
  public readonly handle: HandleFunction & { [GROUPED]?: RouterGroup };

  private readonly routers: Array<MountedRouter> = [];

  private index: GroupIndex | null = null;

  public constructor(router: MountedRouter) {
    this.routers.push(router);

    // Named, as Express's debug output names a mount by its function.
    const routerGroup: HandleFunction & { [GROUPED]?: RouterGroup } = (
      req: express.Request,
      res: express.Response,
      out: express.NextFunction,
    ): void => {
      this.dispatch(req, res, out);
    };

    routerGroup[GROUPED] = this;
    this.handle = routerGroup;
  }

  public add(router: MountedRouter): void {
    this.routers.push(router);
  }

  // The routers in the group, in order (tests).
  public getRouters(): Array<express.Router> {
    return this.routers.slice() as unknown as Array<express.Router>;
  }

  // The routers a request whose URL starts with `segment` is handed, in order.
  public getRoutersFor(segment: string | null): Array<express.Router> {
    return RouterGroup.candidatesOf(this.getIndex(), segment).map(
      (place: number): express.Router => {
        return this.routers[place] as unknown as express.Router;
      },
    );
  }

  private static candidatesOf(
    index: GroupIndex,
    segment: string | null,
  ): Array<number> {
    if (segment === null) {
      return index.every;
    }

    return index.bySegment.get(segment) || index.unread;
  }

  // The first place in `places` (in order) after `after`, or -1.
  private static firstAfter(places: Array<number>, after: number): number {
    let low: number = 0;
    let high: number = places.length;

    while (low < high) {
      const middle: number = (low + high) >>> 1;

      if (places[middle]! <= after) {
        low = middle + 1;
      } else {
        high = middle;
      }
    }

    return low < places.length ? places[low]! : -1;
  }

  private dispatch(
    req: express.Request,
    res: express.Response,
    out: express.NextFunction,
  ): void {
    const routers: Array<MountedRouter> = this.routers;
    const index: GroupIndex = this.getIndex();
    let last: number = -1;
    let inARow: number = 0;

    const next: (err?: unknown) => void = (err?: unknown): void => {
      // Express hands an error past every router: to what follows the group.
      if (err) {
        out(err);
        return;
      }

      const place: number = RouterGroup.firstAfter(
        RouterGroup.candidatesOf(
          index,
          ExpressRouterGate.getFirstSegmentOfRequest(req),
        ),
        last,
      );

      if (place === -1) {
        out(err);
        return;
      }

      if (++inARow > MOST_IN_A_ROW) {
        setImmediate(next, err);
        return;
      }

      last = place;

      // As Express's Layer calls a mount: what it throws is an error handed on.
      try {
        routers[place]!(req, res, next);
      } catch (error) {
        next(error);
      }

      inARow = 0;
    };

    next();
  }

  // The index, read again when a router joined or a router's routes changed.
  private getIndex(): GroupIndex {
    const index: GroupIndex | null = this.index;

    if (index && index.routers === this.routers.length) {
      let current: boolean = true;

      for (const reading of index.readings) {
        if (!ExpressRouterGate.isCurrent(reading)) {
          current = false;
          break;
        }
      }

      if (current) {
        return index;
      }
    }

    const readIndex: GroupIndex = RouterGroup.readIndex(this.routers);
    this.index = readIndex;

    return readIndex;
  }

  private static readIndex(routers: Array<MountedRouter>): GroupIndex {
    const readings: Array<RouterReading> = [];
    const bySegment: Map<string, Array<number>> = new Map();
    const unread: Array<number> = [];
    const every: Array<number> = [];

    routers.forEach((router: MountedRouter, place: number) => {
      const reading: RouterReading = ExpressRouterGate.read(
        router as unknown as { stack: Array<never> },
      );

      readings.push(reading);
      every.push(place);

      if (reading.firstSegments === null) {
        unread.push(place);
        return;
      }

      for (const segment of reading.firstSegments) {
        const places: Array<number> | undefined = bySegment.get(segment);

        if (places) {
          places.push(place);
        } else {
          bySegment.set(segment, [place]);
        }
      }
    });

    // The routers the gate cannot read come in their places, in each.
    if (unread.length > 0) {
      for (const [segment, places] of bySegment) {
        bySegment.set(
          segment,
          [...places, ...unread].sort((a: number, b: number): number => {
            return a - b;
          }),
        );
      }
    }

    return {
      routers: routers.length,
      readings: readings,
      bySegment: bySegment,
      unread: unread,
      every: every,
    };
  }
}

export default class ExpressRouterGroup {
  /*
   * Has app.use() group the gated routers it mounts one after another at
   * the same path (above). Returns the app.
   */
  public static groupMounts<TApp extends express.Application>(app: TApp): TApp {
    const groupingApp: GroupingApp = app as unknown as GroupingApp;

    if (groupingApp[GROUPING]) {
      return app;
    }

    const use: (...args: Array<unknown>) => unknown = groupingApp.use;

    // The group app.use() mounted last, at which path, and its layer.
    let lastMount: {
      path: string;
      group: RouterGroup;
      layer: RouterLayer | undefined;
    } | null = null;

    groupingApp.use = function (
      this: GroupingApp,
      ...args: Array<unknown>
    ): unknown {
      const mount: { path: string; router: MountedRouter } | null =
        ExpressRouterGroup.getGroupableMount(args);

      if (!mount) {
        return use.apply(this, args);
      }

      const stack: Array<RouterLayer> | undefined = this._router?.stack;

      // Nothing mounted since the group, at the same path: the router joins it.
      if (
        lastMount &&
        lastMount.path === mount.path &&
        stack &&
        stack.length > 0 &&
        stack[stack.length - 1] === lastMount.layer
      ) {
        lastMount.group.add(mount.router);
        return this;
      }

      const group: RouterGroup = new RouterGroup(mount.router);
      const result: unknown = use.call(this, mount.path, group.handle);
      const mountedStack: Array<RouterLayer> | undefined = this._router?.stack;

      lastMount = {
        path: mount.path,
        group: group,
        layer: mountedStack?.[mountedStack.length - 1],
      };

      return result;
    };

    groupingApp[GROUPING] = true;

    return app;
  }

  // Whether app.use() groups the routers it mounts (tests).
  public static isGrouping(app: express.Application): boolean {
    return Boolean((app as unknown as GroupingApp)[GROUPING]);
  }

  // The group a mounted function is, or null (tests).
  public static getGroup(handle: unknown): RouterGroup | null {
    if (typeof handle !== "function") {
      return null;
    }

    return (handle as { [GROUPED]?: RouterGroup })[GROUPED] || null;
  }

  /*
   * The path and router of an app.use() call that mounts one gated router,
   * at a path given as one string or at "/", or null for any other call.
   */
  private static getGroupableMount(
    args: Array<unknown>,
  ): { path: string; router: MountedRouter } | null {
    if (args.length === 1 && ExpressRouterGroup.isGroupable(args[0])) {
      return { path: "/", router: args[0] as MountedRouter };
    }

    if (
      args.length === 2 &&
      typeof args[0] === "string" &&
      ExpressRouterGroup.isGroupable(args[1])
    ) {
      return { path: args[0], router: args[1] as MountedRouter };
    }

    return null;
  }

  // A router made by Express.getRouter(): express.Router(), gated. Not an app.
  private static isGroupable(handle: unknown): boolean {
    return (
      typeof handle === "function" &&
      Array.isArray((handle as { stack?: unknown }).stack) &&
      typeof (handle as { handle?: unknown }).handle === "function" &&
      typeof (handle as { set?: unknown }).set !== "function" &&
      ExpressRouterGate.isGated(handle as unknown as express.Router)
    );
  }
}

import { BrowserContext, Page } from "playwright";
import PlaywrightCapabilityBroker from "../../src/SyntheticRuntime/PlaywrightCapabilityBroker";
import {
  LOCATOR_CHAIN_METHODS,
  MethodArguments,
  MethodTable,
  PLAYWRIGHT_METHODS,
  WITHHELD_OPTIONS,
} from "../../src/SyntheticRuntime/PlaywrightMethodArguments";
import {
  CapabilityDescriptor,
  PlaywrightCapabilityType,
  PlaywrightRpcResponse,
  SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
} from "../../src/SyntheticRuntime/RpcProtocol";
import SyntheticEgressProxy from "../../src/SyntheticRuntime/SyntheticEgressProxy";

/*
 * What the broker passes on to Playwright, for every method in
 * PlaywrightMethodArguments: no method is left to a rule of its own. Each is
 * called on a stand-in that keeps the arguments it gets. What Playwright
 * then does with them is in PlaywrightCapabilityBroker.test.ts, in a real
 * browser.
 */

type HostObject = Record<string, unknown>;
type RegisterLive = (type: PlaywrightCapabilityType) => CapabilityDescriptor;

interface Entry {
  callee: string;
  kind: string;
  isChained: boolean;
  method: string;
  accepted: MethodArguments;
}

interface Outcome {
  error: string | undefined;
  // The arguments of each call the stand-in got.
  received: Array<Array<unknown>>;
}

const EXECUTION_ID: string = "execution-arguments";

const ENTRIES: Array<Entry> = [
  ...entriesOf(PLAYWRIGHT_METHODS, false),
  ...entriesOf(LOCATOR_CHAIN_METHODS, true),
];

function entriesOf(
  tables: Readonly<Record<string, MethodTable>>,
  isChained: boolean,
): Array<Entry> {
  return Object.entries(tables).flatMap(
    ([kind, table]: [string, MethodTable]): Array<Entry> => {
      return Object.entries(table).map(
        ([method, accepted]: [string, MethodArguments]): Entry => {
          return {
            callee: `${kind}.${method}${isChained ? " in a chain" : ""}`,
            kind,
            isChained,
            method,
            accepted,
          };
        },
      );
    },
  );
}

// Calls the method on a stand-in, as the sandbox would on the real object.
async function invoke(
  entry: Entry,
  makeArguments: (live: RegisterLive) => Array<unknown>,
): Promise<Outcome> {
  const received: Array<Array<unknown>> = [];
  const broker: PlaywrightCapabilityBroker = new PlaywrightCapabilityBroker({
    executionId: EXECUTION_ID,
    page: {} as Page,
    browserContext: {
      on: jest.fn(),
      pages: (): Array<Page> => {
        return [];
      },
    } as unknown as BrowserContext,
    controllerPage: {} as Page,
    signal: new AbortController().signal,
    onRuntimeReady: jest.fn(),
    egress: new SyntheticEgressProxy(),
  });
  const register: (
    value: HostObject,
    type: PlaywrightCapabilityType,
  ) => CapabilityDescriptor = (
    broker as unknown as {
      registerCapability: (
        value: HostObject,
        type: PlaywrightCapabilityType,
      ) => CapabilityDescriptor;
    }
  ).registerCapability.bind(broker);

  const standIn: HostObject = {
    [entry.method]: (...args: Array<unknown>): HostObject | undefined => {
      received.push(args);
      return entry.isChained
        ? {
            count: (): number => {
              return 1;
            },
          }
        : undefined;
    },
  };
  // A frame locator is reached through a page only.
  const isFrameLocator: boolean = entry.kind === "frame-locator";
  const callee: CapabilityDescriptor = register(
    isFrameLocator
      ? {
          frameLocator: (): HostObject => {
            return standIn;
          },
        }
      : standIn,
    (isFrameLocator ? "page" : entry.kind) as PlaywrightCapabilityType,
  );
  const args: Array<unknown> = makeArguments(
    (type: PlaywrightCapabilityType): CapabilityDescriptor => {
      return register({ live: type }, type);
    },
  );

  const response: PlaywrightRpcResponse = await broker.dispatch({
    version: SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
    executionId: EXECUTION_ID,
    requestId: "1",
    capabilityId: callee.id,
    method: entry.isChained ? "count" : entry.method,
    args: entry.isChained ? [] : args,
    ...(entry.isChained
      ? {
          locatorChain: [
            ...(isFrameLocator
              ? [{ method: "frameLocator", args: ["iframe"] }]
              : []),
            { method: entry.method, args },
          ],
        }
      : {}),
  });

  return { error: response.error, received };
}

// What the method takes before its options, and the broker's checks let through.
function validArguments(entry: Entry): Array<unknown> {
  const file: HostObject = {
    name: "one.txt",
    mimeType: "text/plain",
    buffer: { __oneuptimeBinary: true, base64: "" },
  };

  switch (entry.method) {
    case "$eval":
    case "$$eval":
      return ["div", { __oneuptimeFunction: true, source: "() => 1" }, 1];
    case "addInitScript":
    case "evaluate":
    case "evaluateAll":
    case "evaluateHandle":
    case "waitForFunction":
      return [{ __oneuptimeFunction: true, source: "() => 1" }, 1];
    case "goto":
      return ["https://example.test/"];
    case "grantPermissions":
      return [["geolocation"]];
    case "setFiles":
      return [file];
    case "setInputFiles":
      return entry.accepted.positional.length === 2 ? ["input", file] : [file];
    case "setViewportSize":
      return [{ width: 800, height: 600 }];
    case "waitForEvent":
      return ["load"];
    default:
      return entry.accepted.positional.map((): string => {
        return "value";
      });
  }
}

// Whether the value of a page function, where the runner's own wrapper carries it.
function argumentAt(
  entry: Entry,
  args: Array<unknown>,
  index: number,
): unknown {
  const value: unknown = args[index];
  return entry.method.startsWith("evaluate") ||
    entry.method === "$eval" ||
    entry.method === "$$eval" ||
    entry.method === "waitForFunction"
    ? (value as { argument?: unknown } | undefined)?.argument
    : value;
}

describe("The arguments PlaywrightCapabilityBroker passes to Playwright", () => {
  test("are those of the method, and the options listed for it", async () => {
    /*
     * Every option of every method, and the names Playwright gives the
     * arguments themselves on their way to the browser.
     */
    const offered: HostObject = {};
    for (const name of [
      ...ENTRIES.flatMap((entry: Entry): ReadonlyArray<string> => {
        return entry.accepted.options;
      }),
      ..."_object arg elements eventInit expression files html isFunction key localDirectory localPaths options payloads permissions selector source streams target text type url value values".split(
        " ",
      ),
    ]) {
      if (!WITHHELD_OPTIONS.has(name)) {
        offered[name] = 1;
      }
    }
    // Two that the broker checks.
    offered["clip"] = { width: 10, height: 10 };
    offered["origin"] = offered["url"] = "https://example.test/";

    const wrong: Array<unknown> = [];
    for (const entry of ENTRIES) {
      const { error, received }: Outcome = await invoke(
        entry,
        (): Array<unknown> => {
          return [
            ...validArguments(entry),
            offered,
            ...(entry.method.startsWith("evaluate") ||
            entry.method === "$eval" ||
            entry.method === "$$eval"
              ? []
              : ["surplus"]),
          ];
        },
      );
      // addInitScript gets its function and the function's value as one script.
      const before: number =
        entry.method === "addInitScript" ? 1 : entry.accepted.positional.length;
      const listed: Array<string> = entry.accepted.options
        .filter((option: string): boolean => {
          return !WITHHELD_OPTIONS.has(option);
        })
        .sort();
      const passed: Array<unknown> = received[0] || [];

      if (
        error !== undefined ||
        received.length !== 1 ||
        passed.length !== before + (listed.length > 0 ? 1 : 0) ||
        Object.keys((passed[before] as HostObject | undefined) || {})
          .sort()
          .join() !== listed.join()
      ) {
        wrong.push({ callee: entry.callee, error, passed, listed });
      }
    }

    expect(wrong).toEqual([]);
    expect(ENTRIES.length).toBeGreaterThan(200);
  });

  test("never include an option that is withheld: the script gets an error", async () => {
    const wrong: Array<unknown> = [];
    for (const entry of ENTRIES) {
      for (const [withheld, refusal] of WITHHELD_OPTIONS) {
        if (entry.accepted.options.includes(withheld)) {
          // Another thing of the same name, as the path of a cookie.
          continue;
        }
        const { error, received }: Outcome = await invoke(
          entry,
          (): Array<unknown> => {
            return [...validArguments(entry), { [withheld]: "any" }];
          },
        );
        if (error !== refusal(entry.method) || received.length > 0) {
          wrong.push({ callee: entry.callee, withheld, error });
        }
      }
    }
    expect(wrong).toEqual([]);
  });

  test("hold a live object only where the method takes that kind", async () => {
    const taken: Record<string, Array<string>> = {
      none: [],
      handles: ["element-handle", "js-handle"],
      elements: ["element-handle"],
      locators: ["locator"],
    };
    const wrong: Array<unknown> = [];

    for (const entry of ENTRIES) {
      for (const type of [
        "browser-context",
        "element-handle",
        "js-handle",
        "locator",
        "page",
      ] as Array<PlaywrightCapabilityType>) {
        for (const [index, kind] of entry.accepted.positional.entries()) {
          const { error, received }: Outcome = await invoke(
            entry,
            (live: RegisterLive): Array<unknown> => {
              const args: Array<unknown> = validArguments(entry);
              args[index] = live(type);
              return args;
            },
          );
          const isRight: boolean = (taken[kind] || []).includes(type)
            ? error === undefined &&
              JSON.stringify(argumentAt(entry, received[0] || [], index)) ===
                JSON.stringify({ live: type })
            : error ===
                `'${entry.method}' was given a Playwright object (${type}) where it does not take one.` &&
              received.length === 0;
          if (!isRight) {
            wrong.push({ callee: entry.callee, index, type, error, received });
          }
        }

        for (const option of entry.accepted.options) {
          const isTaken: boolean =
            type === "locator" && ["has", "hasNot", "mask"].includes(option);
          for (const [nest, isRightPlace] of [
            [
              (live: unknown): unknown => {
                return [live];
              },
              true,
            ],
            [
              (live: unknown): unknown => {
                return { nested: live };
              },
              false,
            ],
          ] as Array<[(live: unknown) => unknown, boolean]>) {
            const { error }: Outcome = await invoke(
              entry,
              (live: RegisterLive): Array<unknown> => {
                return [
                  ...validArguments(entry),
                  { [option]: nest(live(type)) },
                ];
              },
            );
            if ((error === undefined) !== (isTaken && isRightPlace)) {
              wrong.push({ callee: entry.callee, option, type, error });
            }
          }
        }
      }
    }
    expect(wrong).toEqual([]);
  });

  test("are not looked up for a name every object has", async () => {
    for (const entry of ENTRIES) {
      for (const method of ["constructor", "hasOwnProperty", "toString"]) {
        const { error }: Outcome = await invoke(
          { ...entry, method },
          (): Array<unknown> => {
            return [];
          },
        );
        expect(error).toBe(
          entry.isChained
            ? "Invalid Playwright locator chain operation."
            : `Playwright method '${method}' is not available.`,
        );
      }
    }
  });

  test("answers an invalid RPC method with the caller's requestId and names the method", async () => {
    const broker: PlaywrightCapabilityBroker = new PlaywrightCapabilityBroker({
      executionId: EXECUTION_ID,
      page: {} as Page,
      browserContext: {
        on: jest.fn(),
        pages: (): Array<Page> => {
          return [];
        },
      } as unknown as BrowserContext,
      controllerPage: {} as Page,
      signal: new AbortController().signal,
      onRuntimeReady: jest.fn(),
      egress: new SyntheticEgressProxy(),
    });

    const response: PlaywrightRpcResponse = await broker.dispatch({
      version: SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
      executionId: EXECUTION_ID,
      requestId: "req-42",
      capabilityId: "cap-1",
      method: "$notAllowed",
      args: [],
    });

    expect(response.ok).toBe(false);
    expect(response.requestId).toBe("req-42");
    expect(response.error).toContain("$notAllowed");
  });
});

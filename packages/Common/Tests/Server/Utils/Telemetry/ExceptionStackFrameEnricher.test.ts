import TelemetrySourceMap from "../../../../Models/DatabaseModels/TelemetrySourceMap";
import CodeRepositoryService from "../../../../Server/Services/CodeRepositoryService";
import TelemetrySourceMapService from "../../../../Server/Services/TelemetrySourceMapService";
import { RepoResolution } from "../../../../Server/Utils/CodeRepository/StackTraceRepoResolver";
import ExceptionStackFrameEnricher, {
  EnrichExceptionStackTraceInput,
  EnrichedExceptionStackTrace,
  MAX_ENRICHED_FRAMES,
  NEGATIVE_CACHE_TTL_MS,
  ResolveFramesForServiceFunction,
} from "../../../../Server/Utils/Telemetry/ExceptionStackFrameEnricher";
import SourceMapResolver, {
  ParsedBundle,
  SourceMapBundle,
} from "../../../../Server/Utils/Telemetry/SourceMapResolver";
import { SourceMapSegment, decodedMappings } from "@jridgewell/trace-mapping";
import ObjectID from "../../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
  ResolvedStackFrame,
} from "../../../../Types/Telemetry/SourceMap";
import { bundleSourceMap } from "./Fixtures/BundleSourceMap";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

type ResolverMock = Mock<ResolveFramesForServiceFunction>;

const PROJECT_A: ObjectID = new ObjectID(
  "13185000-0000-4000-8000-000000000001",
);
const PROJECT_B: ObjectID = new ObjectID(
  "13185000-0000-4000-8000-000000000002",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "13185000-0000-4000-8000-000000000010",
);
const OTHER_SERVICE_ID: ObjectID = new ObjectID(
  "13185000-0000-4000-8000-000000000011",
);

/*
 * Real v3 source map (same valid VLQ mappings as SourceMapResolver.test.ts):
 *   gen line 1, col 0  -> src/greet.ts line 1 col 16, name "greet"
 *   gen line 1, col 20 -> src/greet.ts line 2 col 8,  name "name"
 *   gen line 1, col 45 -> src/greet.ts line 6 col 16, name "onSelect"
 *   gen line 1, col 60 -> src/greet.ts line 7 col 9,  name "greet"
 */
function makeFixtureMap(options?: {
  sourcePath?: string;
  sourceContent?: string;
}): string {
  return JSON.stringify({
    version: 3,
    file: "main.abc123.js",
    names: ["greet", "name", "onSelect"],
    sources: [options?.sourcePath || "webpack://my-app/./src/greet.ts"],
    sourcesContent: [
      options?.sourceContent ||
        [
          "export function greet(user) {",
          "  const name = user.name;",
          "  return `Hello, ${name}!`;",
          "}",
          "",
          "export function onSelect(item) {",
          "  return greet(item.owner);",
          "}",
        ].join("\n"),
    ],
    mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
  });
}

function resolverForBundles(
  bundlesByRelease: Record<string, Array<SourceMapBundle>>,
): {
  fn: ResolverMock;
} {
  const fn: ResolverMock = jest.fn<ResolveFramesForServiceFunction>(
    async (data: {
      projectId: ObjectID;
      serviceId: ObjectID;
      serviceVersion: string;
      frames: Array<MinifiedStackFrame>;
    }): Promise<ResolveStackTraceResult> => {
      const bundles: Array<SourceMapBundle> =
        bundlesByRelease[data.serviceVersion] || [];
      const resolved: Array<ResolvedStackFrame> =
        SourceMapResolver.resolveFrames(data.frames, bundles);
      return {
        frames: resolved,
        resolvedCount: resolved.filter((f: ResolvedStackFrame): boolean => {
          return f.resolved;
        }).length,
        sourceMapCount: bundles.length,
        sourceMapsSkippedForSize: 0,
      };
    },
  );

  return { fn };
}

beforeEach(() => {
  ExceptionStackFrameEnricher.clearCache();
});

afterEach(() => {
  ExceptionStackFrameEnricher.clearCache();
  jest.restoreAllMocks();
});

describe("ExceptionStackFrameEnricher — resolution & formatting", () => {
  test("resolves minified browser URL frames to original src path, line, column, function, and snippet", async () => {
    const { fn } = resolverForBundles({
      "web-2.1.0": [
        { bundlePath: "assets/main.abc123.js", content: makeFixtureMap() },
      ],
    });

    const rawStack: string = [
      "TypeError: Cannot read properties of undefined (reading 'owner')",
      "    at e.onSelect (https://shop.example.com/assets/main.abc123.js?v=2:1:46)",
      "    at t.handle (https://shop.example.com/assets/vendor.999999.js:1:1200)",
    ].join("\n");

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-2.1.0",
        stackTrace: rawStack,
        resolveFramesForService: fn,
      });

    expect(result.resolvedCount).toBe(1);
    expect(result.sourceMapCount).toBe(1);
    expect(result.resolvedServiceVersion).toBe("web-2.1.0");
    expect(result.fromCache).toBe(false);
    expect(result.timedOut).toBe(false);
    expect(result.frames).toHaveLength(2);

    expect(result.frames[0]).toMatchObject({
      resolved: true,
      originalFileName: "src/greet.ts",
      originalLineNumber: 6,
      originalColumnNumber: 17,
      originalFunctionName: "onSelect",
      inApp: true,
    });
    expect(result.frames[0]!.sourceCodeSnippet).toBeDefined();
    expect(result.frames[0]!.sourceCodeSnippet!.highlightLine).toBe(6);
    expect(result.frames[0]!.sourceCodeSnippet!.lines.join("\n")).toContain(
      "export function onSelect(item)",
    );

    expect(result.frames[1]!.resolved).toBe(false);
    expect(result.enrichedStackTrace).toBe(
      [
        "TypeError: Cannot read properties of undefined (reading 'owner')",
        "    at onSelect (src/greet.ts:6:17)",
        "    at t.handle (https://shop.example.com/assets/vendor.999999.js:1:1200)",
      ].join("\n"),
    );
  });

  test("resolves bundled Node.js dist/main.abc123.js frames and strips query/hash from original source path", async () => {
    const { fn } = resolverForBundles({
      "api-1.0.0": [
        {
          bundlePath: "dist/main.abc123.js",
          content: makeFixtureMap({
            sourcePath: "webpack://api/./src/billing/charge.ts?vue&type=script",
          }),
        },
      ],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "api-1.0.0",
        stackTrace: "Error: boom\n    at r (dist/main.abc123.js:1:46)",
        resolveFramesForService: fn,
      });

    expect(result.resolvedCount).toBe(1);
    expect(result.frames[0]!.originalFileName).toBe("src/billing/charge.ts");
    expect(result.enrichedStackTrace).toContain(
      "at onSelect (src/billing/charge.ts:6:17)",
    );
  });

  test("resolves Firefox/Safari @-syntax minified browser stack traces into normalized V8 frames", async () => {
    const { fn } = resolverForBundles({
      "web-3.0.0": [
        { bundlePath: "assets/main.abc123.js", content: makeFixtureMap() },
      ],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-3.0.0",
        stackTrace: "e@https://shop.example.com/assets/main.abc123.js:1:46",
        resolveFramesForService: fn,
      });

    expect(result.resolvedCount).toBe(1);
    expect(result.enrichedStackTrace).toBe(
      "    at onSelect (src/greet.ts:6:17)",
    );
  });

  test("resolves against real multi-section indexed bundle source map", async () => {
    const rawBundleMap: string = bundleSourceMap();
    const parsed: ParsedBundle = SourceMapResolver.parseBundle({
      bundlePath: "main.4f2a9c.js",
      content: rawBundleMap,
    })!;

    // Deterministically pick the first generated position with a valid mapping.
    const mappings: ReadonlyArray<Array<SourceMapSegment>> = decodedMappings(
      parsed.traceMap,
    );
    let mappedLine: number = 1;
    let mappedCol: number = 1;

    for (let lineIdx: number = 0; lineIdx < mappings.length; lineIdx++) {
      const segments: Array<SourceMapSegment> = mappings[lineIdx]!;
      const seg: SourceMapSegment | undefined = segments.find(
        (s: SourceMapSegment): boolean => {
          return s.length >= 4;
        },
      );
      if (seg) {
        mappedLine = lineIdx + 1;
        mappedCol = seg[0] + 1;
        break;
      }
    }

    const { fn } = resolverForBundles({
      "18.4.0": [{ bundlePath: "main.4f2a9c.js", content: rawBundleMap }],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "18.4.0",
        stackTrace: `Error: fail\n    at r (https://app.example.com/main.4f2a9c.js:${mappedLine}:${mappedCol})`,
        resolveFramesForService: fn,
      });

    expect(result.sourceMapCount).toBe(1);
    expect(result.resolvedCount).toBe(1);
    expect(result.frames[0]!.originalFileName).toContain(
      "SourceMapResolver.ts",
    );
    expect(result.frames[0]!.sourceCodeSnippet?.lines.length).toBeGreaterThan(
      0,
    );
  });

  test("redacts secrets inside sourcesContent snippets before returning or formatting", async () => {
    const fakeKey: string = ["sk", "live", "51AbCdEfGhIjKlMnOpQrStUvWx"].join(
      "_",
    );
    const leakySource: string = [
      "export function greet(user) {",
      '  const admin = "ops@example.com";',
      '  const password = "superSecretPassword123";',
      "  return user.name;",
      "}",
      "export function onSelect(item) {",
      `  const apiKey = "${fakeKey}";`,
      "  return greet(item.owner);",
      "}",
    ].join("\n");

    const { fn } = resolverForBundles({
      "web-1.0.0": [
        {
          bundlePath: "main.abc123.js",
          content: makeFixtureMap({ sourceContent: leakySource }),
        },
      ],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-1.0.0",
        stackTrace: "Error: boom\n    at e (main.abc123.js:1:46)",
        resolveFramesForService: fn,
      });

    const snippetJoined: string =
      result.frames[0]!.sourceCodeSnippet!.lines.join("\n");
    const formatted: string = ExceptionStackFrameEnricher.formatSourceSnippets(
      result.frames,
    );

    expect(snippetJoined).not.toContain("superSecretPassword123");
    expect(snippetJoined).not.toContain("ops@example.com");
    expect(formatted).not.toContain("superSecretPassword123");
    expect(formatted).toContain("src/greet.ts:6 (onSelect)");
    expect(formatted).toContain("> 6 |");
  });

  test("includeSnippets=false omits sourceCodeSnippet to keep lightweight callers small", async () => {
    const { fn } = resolverForBundles({
      "web-1.0.0": [
        { bundlePath: "main.abc123.js", content: makeFixtureMap() },
      ],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-1.0.0",
        stackTrace: "Error: boom\n    at e (main.abc123.js:1:46)",
        includeSnippets: false,
        resolveFramesForService: fn,
      });

    expect(result.resolvedCount).toBe(1);
    expect(result.frames[0]!.originalFileName).toBe("src/greet.ts");
    expect(result.frames[0]!.sourceCodeSnippet).toBeUndefined();
  });
});

describe("ExceptionStackFrameEnricher — release fallback & graceful degradation", () => {
  test("falls back to fallbackServiceVersion (firstSeenInRelease) when primary release has no maps", async () => {
    const { fn } = resolverForBundles({
      "web-1.0.0": [
        { bundlePath: "main.abc123.js", content: makeFixtureMap() },
      ],
    });

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-1.1.0",
        fallbackServiceVersion: "web-1.0.0",
        stackTrace: "Error: boom\n    at e (main.abc123.js:1:46)",
        resolveFramesForService: fn,
      });

    expect(fn).toHaveBeenCalledTimes(2);
    expect(result.resolvedCount).toBe(1);
    expect(result.resolvedServiceVersion).toBe("web-1.0.0");
    expect(result.frames[0]!.originalFileName).toBe("src/greet.ts");
  });

  test("returns raw stack trace unchanged when no source map exists for the release", async () => {
    const { fn } = resolverForBundles({});
    const rawStack: string =
      "TypeError: x\n    at e (https://app.example.com/dist/main.a8f1b2.js:1:48219)";

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-9.9.9",
        stackTrace: rawStack,
        resolveFramesForService: fn,
      });

    expect(result.resolvedCount).toBe(0);
    expect(result.sourceMapCount).toBe(0);
    expect(result.enrichedStackTrace).toBe(rawStack);
    expect(result.frames).toHaveLength(1);
    expect(result.frames[0]!.resolved).toBe(false);
  });

  test("short-circuits with zero DB calls for non-JS/TS stack traces (Python, Go, Java, Ruby) and missing inputs", async () => {
    const { fn } = resolverForBundles({
      "1.0.0": [{ bundlePath: "main.abc123.js", content: makeFixtureMap() }],
    });

    const nonJsStacks: Array<string> = [
      'Traceback (most recent call last):\n  File "/app/billing/charge.py", line 42, in charge\nValueError: bad',
      "goroutine 1 [running]:\nmain.Charge()\n\t/app/pkg/pay/charge.go:88 +0x1b",
      "java.lang.NullPointerException\n\tat com.acme.Billing.charge(Billing.java:20)",
      "worker.rb:10:in `perform': boom\n\tfrom /app/lib/worker.rb:10:in `perform'",
    ];

    for (const stackTrace of nonJsStacks) {
      const result: EnrichedExceptionStackTrace =
        await ExceptionStackFrameEnricher.enrich({
          projectId: PROJECT_A,
          serviceId: SERVICE_ID,
          serviceVersion: "1.0.0",
          stackTrace,
          resolveFramesForService: fn,
        });

      expect(result.resolvedCount).toBe(0);
      expect(result.enrichedStackTrace).toBe(stackTrace);
    }

    // Missing serviceId / release / stackTrace
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: null,
      serviceVersion: "1.0.0",
      stackTrace: "Error\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: "not-a-uuid",
      serviceVersion: "1.0.0",
      stackTrace: "Error\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "",
      stackTrace: "Error\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });

    expect(fn).not.toHaveBeenCalled();
  });

  test("degrades gracefully without throwing when TelemetrySourceMapService fails, and does not poison cache", async () => {
    let shouldFail: boolean = true;
    const flakyResolver: ResolverMock =
      jest.fn<ResolveFramesForServiceFunction>(
        async (
          data: Parameters<ResolveFramesForServiceFunction>[0],
        ): Promise<ResolveStackTraceResult> => {
          if (shouldFail) {
            throw new Error("Postgres connection reset");
          }
          const resolved: Array<ResolvedStackFrame> =
            SourceMapResolver.resolveFrames(data.frames, [
              { bundlePath: "main.abc123.js", content: makeFixtureMap() },
            ]);
          return {
            frames: resolved,
            resolvedCount: resolved.filter((f: ResolvedStackFrame): boolean => {
              return f.resolved;
            }).length,
            sourceMapCount: 1,
            sourceMapsSkippedForSize: 0,
          };
        },
      );

    const rawStack: string = "Error: boom\n    at e (main.abc123.js:1:46)";

    const first: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-1.0.0",
        stackTrace: rawStack,
        resolveFramesForService: flakyResolver,
      });

    expect(first.resolvedCount).toBe(0);
    expect(first.enrichedStackTrace).toBe(rawStack);

    // Once DB recovers, the next call resolves because transient errors aren't cached.
    shouldFail = false;
    const second: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-1.0.0",
        stackTrace: rawStack,
        resolveFramesForService: flakyResolver,
      });

    expect(second.resolvedCount).toBe(1);
    expect(second.frames[0]!.originalFileName).toBe("src/greet.ts");
    expect(flakyResolver).toHaveBeenCalledTimes(2);
  });
});

describe("ExceptionStackFrameEnricher — caching, bounds, tenant isolation & timeouts", () => {
  test("caches resolved results, isolates mutations, and coalesces concurrent identical calls", async () => {
    let releasePromise!: () => void;
    const gate: Promise<void> = new Promise<void>((resolve: () => void) => {
      releasePromise = resolve;
    });

    const slowResolver: ResolverMock = jest.fn<ResolveFramesForServiceFunction>(
      async (
        data: Parameters<ResolveFramesForServiceFunction>[0],
      ): Promise<ResolveStackTraceResult> => {
        await gate;
        const resolved: Array<ResolvedStackFrame> =
          SourceMapResolver.resolveFrames(data.frames, [
            { bundlePath: "main.abc123.js", content: makeFixtureMap() },
          ]);
        return {
          frames: resolved,
          resolvedCount: 1,
          sourceMapCount: 1,
          sourceMapsSkippedForSize: 0,
        };
      },
    );

    const input: EnrichExceptionStackTraceInput = {
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "web-1.0.0",
      stackTrace: "Error: boom\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: slowResolver,
    };

    // Two concurrent identical requests coalesce into a single resolve.
    const p1: Promise<EnrichedExceptionStackTrace> =
      ExceptionStackFrameEnricher.enrich(input);
    const p2: Promise<EnrichedExceptionStackTrace> =
      ExceptionStackFrameEnricher.enrich(input);

    releasePromise();
    const [r1, r2] = await Promise.all([p1, p2]);

    expect(slowResolver).toHaveBeenCalledTimes(1);
    expect(r1.resolvedCount).toBe(1);
    expect(r2.resolvedCount).toBe(1);
    expect(r2.fromCache).toBe(true);

    // Mutate r1 and verify cache entry returned on next hit is intact.
    r1.frames[0]!.originalFileName = "mutated.ts";
    const r3: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich(input);

    expect(slowResolver).toHaveBeenCalledTimes(1);
    expect(r3.fromCache).toBe(true);
    expect(r3.frames[0]!.originalFileName).toBe("src/greet.ts");
  });

  test("strict tenant isolation: Project A cache and negative release cache never leak to Project B", async () => {
    const tenantResolver: ResolverMock =
      jest.fn<ResolveFramesForServiceFunction>(
        async (
          data: Parameters<ResolveFramesForServiceFunction>[0],
        ): Promise<ResolveStackTraceResult> => {
          if (data.projectId.toString() === PROJECT_A.toString()) {
            const resolved: Array<ResolvedStackFrame> =
              SourceMapResolver.resolveFrames(data.frames, [
                {
                  bundlePath: "main.abc123.js",
                  content: makeFixtureMap({
                    sourcePath: "webpack://tenant-a/./src/tenantA.ts",
                  }),
                },
              ]);
            return {
              frames: resolved,
              resolvedCount: 1,
              sourceMapCount: 1,
              sourceMapsSkippedForSize: 0,
            };
          }

          const resolved: Array<ResolvedStackFrame> =
            SourceMapResolver.resolveFrames(data.frames, [
              {
                bundlePath: "main.abc123.js",
                content: makeFixtureMap({
                  sourcePath: "webpack://tenant-b/./src/tenantB.ts",
                }),
              },
            ]);
          return {
            frames: resolved,
            resolvedCount: 1,
            sourceMapCount: 1,
            sourceMapsSkippedForSize: 0,
          };
        },
      );

    const stackTrace: string = "Error: boom\n    at e (main.abc123.js:1:46)";

    const a: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "1.0.0",
        stackTrace,
        resolveFramesForService: tenantResolver,
      });
    const b: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_B,
        serviceId: SERVICE_ID,
        serviceVersion: "1.0.0",
        stackTrace,
        resolveFramesForService: tenantResolver,
      });

    expect(a.frames[0]!.originalFileName).toBe("src/tenantA.ts");
    expect(b.frames[0]!.originalFileName).toBe("src/tenantB.ts");
    expect(b.fromCache).toBe(false);
    expect(tenantResolver).toHaveBeenCalledTimes(2);
  });

  test("negative release cache skips repeated lookups for unmapped releases and expires after NEGATIVE_CACHE_TTL_MS", async () => {
    let now: number = 1_700_000_000_000;
    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });

    let mapsUploaded: boolean = false;
    const resolver: ResolverMock = jest.fn<ResolveFramesForServiceFunction>(
      async (
        data: Parameters<ResolveFramesForServiceFunction>[0],
      ): Promise<ResolveStackTraceResult> => {
        const bundles: Array<SourceMapBundle> = mapsUploaded
          ? [{ bundlePath: "main.abc123.js", content: makeFixtureMap() }]
          : [];
        const resolved: Array<ResolvedStackFrame> =
          SourceMapResolver.resolveFrames(data.frames, bundles);
        return {
          frames: resolved,
          resolvedCount: resolved.filter((f: ResolvedStackFrame): boolean => {
            return f.resolved;
          }).length,
          sourceMapCount: bundles.length,
          sourceMapsSkippedForSize: 0,
        };
      },
    );

    // First exception hits resolver -> 0 maps -> release negatively cached.
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "web-5.0.0",
      stackTrace: "Error: one\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: resolver,
    });
    expect(resolver).toHaveBeenCalledTimes(1);

    // Different stack trace on the same unmapped release skips DB query!
    const skipped: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-5.0.0",
        stackTrace: "Error: two\n    at x (main.abc123.js:1:21)",
        resolveFramesForService: resolver,
      });
    expect(resolver).toHaveBeenCalledTimes(1);
    expect(skipped.resolvedCount).toBe(0);
    expect(skipped.fromCache).toBe(true);

    // Maps arrive in CI; once negative TTL expires, enrichment resolves!
    mapsUploaded = true;
    now += NEGATIVE_CACHE_TTL_MS + 1;

    const recovered: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-5.0.0",
        stackTrace: "Error: three\n    at e (main.abc123.js:1:46)",
        resolveFramesForService: resolver,
      });

    expect(resolver).toHaveBeenCalledTimes(2);
    expect(recovered.resolvedCount).toBe(1);
    expect(recovered.frames[0]!.originalFileName).toBe("src/greet.ts");
  });

  test("enforces bounded cache entry count and byte budget via LRU eviction", async () => {
    ExceptionStackFrameEnricher.configureCacheBoundsForTests({
      maxEntries: 2,
      maxBytes: 100_000,
    });

    const { fn } = resolverForBundles({
      "1.0.0": [{ bundlePath: "main.abc123.js", content: makeFixtureMap() }],
    });

    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "1.0.0",
      stackTrace: "Error: a\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "1.0.0",
      stackTrace: "Error: b\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });
    await ExceptionStackFrameEnricher.enrich({
      projectId: PROJECT_A,
      serviceId: SERVICE_ID,
      serviceVersion: "1.0.0",
      stackTrace: "Error: c\n    at e (main.abc123.js:1:46)",
      resolveFramesForService: fn,
    });

    expect(ExceptionStackFrameEnricher.getCacheStats().entries).toBe(2);

    // Byte budget eviction: keep cache below tiny byte cap.
    ExceptionStackFrameEnricher.configureCacheBoundsForTests({
      maxEntries: 100,
      maxBytes: 256,
    });

    expect(ExceptionStackFrameEnricher.getCacheStats().entries).toBe(0);
    expect(ExceptionStackFrameEnricher.getCacheStats().bytes).toBe(0);
  });

  test("caps parsed frames at MAX_ENRICHED_FRAMES for oversized stack traces", async () => {
    const { fn } = resolverForBundles({
      "1.0.0": [{ bundlePath: "main.abc123.js", content: makeFixtureMap() }],
    });

    const hugeStack: string = [
      "Error: deep recursion",
      ...Array.from({ length: 250 }, (_v: unknown, i: number) => {
        return `    at fn${i} (main.abc123.js:1:46)`;
      }),
    ].join("\n");

    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "1.0.0",
        stackTrace: hugeStack,
        resolveFramesForService: fn,
      });

    expect(result.frames).toHaveLength(MAX_ENRICHED_FRAMES);
    expect(fn.mock.calls[0]![0].frames).toHaveLength(MAX_ENRICHED_FRAMES);
  });

  test("enforces per-call latency timeout cap cleanly without leaking handles", async () => {
    let finishSlow!: () => void;
    const slowResolver: ResolverMock = jest.fn<ResolveFramesForServiceFunction>(
      async (
        data: Parameters<ResolveFramesForServiceFunction>[0],
      ): Promise<ResolveStackTraceResult> => {
        await new Promise<void>((resolve: () => void) => {
          finishSlow = resolve;
        });
        return {
          frames: data.frames.map(
            (f: MinifiedStackFrame): ResolvedStackFrame => {
              return { ...f, resolved: false };
            },
          ),
          resolvedCount: 0,
          sourceMapCount: 1,
          sourceMapsSkippedForSize: 0,
        };
      },
    );

    const rawStack: string = "Error: slow\n    at e (main.abc123.js:1:46)";
    const result: EnrichedExceptionStackTrace =
      await ExceptionStackFrameEnricher.enrich({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "1.0.0",
        stackTrace: rawStack,
        timeoutMs: 25,
        resolveFramesForService: slowResolver,
      });

    finishSlow();

    expect(result.timedOut).toBe(true);
    expect(result.resolvedCount).toBe(0);
    expect(result.enrichedStackTrace).toBe(rawStack);
  });

  test("enrichBatch bounds concurrency and returns results in input order", async () => {
    let active: number = 0;
    let peakActive: number = 0;

    const trackedResolver: ResolverMock =
      jest.fn<ResolveFramesForServiceFunction>(
        async (
          data: Parameters<ResolveFramesForServiceFunction>[0],
        ): Promise<ResolveStackTraceResult> => {
          active++;
          peakActive = Math.max(peakActive, active);
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 10);
          });
          active--;

          const resolved: Array<ResolvedStackFrame> =
            SourceMapResolver.resolveFrames(data.frames, [
              { bundlePath: "main.abc123.js", content: makeFixtureMap() },
            ]);
          return {
            frames: resolved,
            resolvedCount: resolved.filter((f: ResolvedStackFrame): boolean => {
              return f.resolved;
            }).length,
            sourceMapCount: 1,
            sourceMapsSkippedForSize: 0,
          };
        },
      );

    const inputs: Array<EnrichExceptionStackTraceInput> = Array.from(
      { length: 6 },
      (_v: unknown, i: number): EnrichExceptionStackTraceInput => {
        return {
          projectId: PROJECT_A,
          serviceId: SERVICE_ID,
          serviceVersion: "1.0.0",
          stackTrace: `Error: item-${i}\n    at e (main.abc123.js:1:46)`,
          resolveFramesForService: trackedResolver,
        };
      },
    );

    const results: Array<EnrichedExceptionStackTrace> =
      await ExceptionStackFrameEnricher.enrichBatch(inputs, {
        maxConcurrency: 2,
        totalTimeoutMs: 5000,
      });

    expect(results).toHaveLength(6);
    expect(peakActive).toBeLessThanOrEqual(2);
    for (let i: number = 0; i < 6; i++) {
      expect(results[i]!.resolvedCount).toBe(1);
      expect(results[i]!.enrichedStackTrace).toContain(`Error: item-${i}`);
      expect(results[i]!.enrichedStackTrace).toContain("src/greet.ts:6:17");
    }
  });
});

describe("ExceptionStackFrameEnricher.getServicesWithSourceMaps", () => {
  test("returns only services with uploaded source maps, caches per tenant, and fails closed on DB error", async () => {
    const row: TelemetrySourceMap = new TelemetrySourceMap();
    row.serviceId = SERVICE_ID;

    const findBy: SpyInstance<typeof TelemetrySourceMapService.findBy> = jest
      .spyOn(TelemetrySourceMapService, "findBy")
      .mockResolvedValue([row] as never);

    const first: Array<ObjectID> =
      await ExceptionStackFrameEnricher.getServicesWithSourceMaps({
        projectId: PROJECT_A,
        serviceIds: [SERVICE_ID, OTHER_SERVICE_ID, SERVICE_ID],
      });

    expect(
      first.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([SERVICE_ID.toString()]);
    expect(findBy).toHaveBeenCalledTimes(1);

    // Second call for same project hits cache (no extra DB read).
    const cached: Array<ObjectID> =
      await ExceptionStackFrameEnricher.getServicesWithSourceMaps({
        projectId: PROJECT_A,
        serviceIds: [SERVICE_ID, OTHER_SERVICE_ID],
      });

    expect(
      cached.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([SERVICE_ID.toString()]);
    expect(findBy).toHaveBeenCalledTimes(1);

    // Different project does NOT share Project A's cache!
    findBy.mockResolvedValueOnce([] as never);
    const otherTenant: Array<ObjectID> =
      await ExceptionStackFrameEnricher.getServicesWithSourceMaps({
        projectId: PROJECT_B,
        serviceIds: [SERVICE_ID],
      });
    expect(otherTenant).toEqual([]);
    expect(findBy).toHaveBeenCalledTimes(2);

    // DB failure fails closed to [].
    ExceptionStackFrameEnricher.clearCache();
    findBy.mockRejectedValueOnce(new Error("Postgres down"));
    const failed: Array<ObjectID> =
      await ExceptionStackFrameEnricher.getServicesWithSourceMaps({
        projectId: PROJECT_A,
        serviceIds: [SERVICE_ID],
      });
    expect(failed).toEqual([]);
  });
});

describe("CodeRepositoryService.resolveRepositoryForException — source-map integration (#13185)", () => {
  test("resolves a minified bundle stack trace to its connected repository via TelemetrySourceMapService", async () => {
    const repoId: ObjectID = new ObjectID(
      "13185000-0000-4000-8000-0000000000aa",
    );
    const otherRepoId: ObjectID = new ObjectID(
      "13185000-0000-4000-8000-0000000000bb",
    );

    jest
      .spyOn(CodeRepositoryService, "getResolvableRepositories")
      .mockResolvedValue([
        {
          id: repoId.toString(),
          name: "storefront",
          organizationName: "acme",
          repositoryName: "storefront",
          mainBranchName: "main",
          gitHubAppInstallationId: "123",
        },
        {
          id: otherRepoId.toString(),
          name: "infra",
          organizationName: "acme",
          repositoryName: "infra",
          mainBranchName: "main",
          gitHubAppInstallationId: "123",
        },
      ]);

    jest
      .spyOn(
        CodeRepositoryService.constructor as unknown as {
          getRepositoryTreePaths: (repo: {
            id: string;
          }) => Promise<Array<string>>;
        },
        "getRepositoryTreePaths",
      )
      .mockImplementation(async (repo: { id: string }) => {
        if (repo.id === repoId.toString()) {
          return ["packages/web/src/greet.ts", "packages/web/src/index.ts"];
        }
        return ["terraform/main.tf"];
      });

    jest
      .spyOn(TelemetrySourceMapService, "resolveFramesForService")
      .mockImplementation(
        async (
          data: Parameters<ResolveFramesForServiceFunction>[0],
        ): Promise<ResolveStackTraceResult> => {
          const resolved: Array<ResolvedStackFrame> =
            SourceMapResolver.resolveFrames(data.frames, [
              {
                bundlePath: "assets/main.abc123.js",
                content: makeFixtureMap(),
              },
            ]);
          return {
            frames: resolved,
            resolvedCount: resolved.filter((f: ResolvedStackFrame): boolean => {
              return f.resolved;
            }).length,
            sourceMapCount: 1,
            sourceMapsSkippedForSize: 0,
          };
        },
      );

    const resolution: RepoResolution | null =
      await CodeRepositoryService.resolveRepositoryForException({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        serviceVersion: "web-4.2.0",
        serviceName: "marketing-site",
        stackTrace:
          "TypeError: boom\n    at e.onSelect (https://shop.example.com/assets/main.abc123.js:1:46)",
      });

    expect(resolution).not.toBeNull();
    expect(resolution!.codeRepositoryId).toBe(repoId.toString());
    expect(resolution!.method).toBe("stack-trace");
    expect(resolution!.servicePathInRepository).toBe("packages/web");
    expect(resolution!.evidence).toBe(
      "Matched src/greet.ts in acme/storefront",
    );
  });
});

import crypto from "crypto";
import TelemetrySourceMap from "../../../Models/DatabaseModels/TelemetrySourceMap";
import ObjectID from "../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
  ResolvedStackFrame,
  SourceCodeSnippet,
} from "../../../Types/Telemetry/SourceMap";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import TelemetrySourceMapService from "../../Services/TelemetrySourceMapService";
import QueryHelper from "../../Types/Database/QueryHelper";
import ToolResultSerializer from "../AI/Toolbox/Serializer";
import logger from "../Logger";
import SourceMapResolver from "./SourceMapResolver";
import StackTraceParser, {
  ParsedStackTrace,
  StackFrame,
} from "./StackTraceParser";

/*
 * SERVER-SIDE SOURCE MAP ENRICHER FOR AI ANALYSIS, REPO MATCHING, AND PR
 * REVIEWS (#13185).
 *
 * SourceMapResolver and TelemetrySourceMapService already resolve minified
 * JS/TS frames on demand for the Dashboard exception view, keeping parsed
 * TraceMaps in SourceMapCache (128 MB heap cap). Server-side consumers —
 * StackTraceRepoResolver, ProductionReviewFindings, ExceptionTools, CodeTools,
 * and FixException task context builders — previously operated on raw minified
 * bundle paths (`dist/main.a8f1b2.js:1:48219`).
 *
 * This module wraps TelemetrySourceMapService + SourceMapResolver behind:
 *   - fast-path skipping for non-JS/TS traces, empty releases, or invalid ids;
 *   - tenant-scoped (projectId + serviceId) LRU + byte-bounded result caching
 *     with single-flight coalescing;
 *   - a short-TTL negative release cache so unmapped releases do not re-query
 *     Postgres on every exception while still picking up late CI uploads;
 *   - strict frame, input-size, snippet, concurrency, and latency bounds;
 *   - fail-safe non-throwing fallback to unresolved frames on error or timeout.
 */

// Maximum frames parsed and resolved per stack trace for server enrichment.
export const MAX_ENRICHED_FRAMES: number = 100;

// Hard cap on raw stack trace characters parsed/hashed in one enrich call.
export const MAX_STACK_TRACE_INPUT_LENGTH: number = 64 * 1024;

// Default per-call latency cap so AI tools and PR reviews never stall.
export const DEFAULT_ENRICH_TIMEOUT_MS: number = 3000;

// Hard upper bound on caller-specified timeouts.
export const MAX_ENRICH_TIMEOUT_MS: number = 10000;

// Maximum cached enrichment results in memory.
export const MAX_CACHE_ENTRIES: number = 500;

// Approximate memory budget (UTF-16 bytes) for cached enrichment results.
export const MAX_CACHE_BYTES: number = 8 * 1024 * 1024;

// TTL for cached resolved enrichment results (5 minutes).
export const CACHE_TTL_MS: number = 5 * 60 * 1000;

/*
 * Shorter TTL when no source maps exist for a (project, service, release)
 * tuple (60 seconds), tolerating the CI race where maps upload shortly after
 * the first error of a new release arrives.
 */
export const NEGATIVE_CACHE_TTL_MS: number = 60 * 1000;

// Maximum negative release entries retained.
export const MAX_NEGATIVE_RELEASE_ENTRIES: number = 2000;

// Bounded cache for service-level "has any uploaded source maps?" checks.
export const MAX_SERVICE_MAP_CHECK_ENTRIES: number = 1000;
export const SERVICE_MAP_CHECK_TTL_MS: number = 2 * 60 * 1000;

// Default batch bounds for multi-exception callers (PR reviews, top_exceptions).
export const DEFAULT_BATCH_CONCURRENCY: number = 4;
export const DEFAULT_BATCH_TIMEOUT_MS: number = 5000;

// Bounds for formatted source snippets handed to AI models.
const DEFAULT_MAX_SNIPPETS: number = 3;
const DEFAULT_MAX_SNIPPET_LINES: number = 7;
const DEFAULT_MAX_SNIPPET_LINE_LENGTH: number = 240;
const MAX_RELEASE_CANDIDATES: number = 2;
const MAX_HEADER_LINES: number = 5;

const JS_TS_EXTENSIONS: ReadonlySet<string> = new Set<string>([
  "js",
  "mjs",
  "cjs",
  "jsx",
  "ts",
  "tsx",
  "mts",
  "cts",
]);

const DEPENDENCY_MARKERS: ReadonlyArray<string> = [
  "/node_modules/",
  "/site-packages/",
  "/dist-packages/",
  "/vendor/",
  "/gems/",
];

const BROWSER_AT_FRAME_RE: RegExp =
  /^[^@\s]+@(?:https?:\/\/|webpack:|file:|\[native code\]|self-hosted:)/;
const HTTP_URL_SCHEME_RE: RegExp = /^https?:\/\//i;

export type ResolveFramesForServiceFunction = (data: {
  projectId: ObjectID;
  serviceId: ObjectID;
  serviceVersion: string;
  frames: Array<MinifiedStackFrame>;
}) => Promise<ResolveStackTraceResult>;

export interface EnrichExceptionStackTraceInput {
  projectId: ObjectID;
  serviceId?: ObjectID | string | null | undefined;
  /** Primary release (e.g. lastSeenInRelease or latest occurrence release). */
  serviceVersion?: string | null | undefined;
  /** Optional fallback release (e.g. firstSeenInRelease when different). */
  fallbackServiceVersion?: string | null | undefined;
  /** Raw stack trace text; parsed via StackTraceParser when frames are omitted. */
  stackTrace?: string | null | undefined;
  /** Optional pre-parsed frames. */
  frames?: Array<MinifiedStackFrame> | undefined;
  /** Per-call latency cap in milliseconds (clamped to MAX_ENRICH_TIMEOUT_MS). */
  timeoutMs?: number | undefined;
  /** Whether to retain sourceCodeSnippet on resolved frames (default true). */
  includeSnippets?: boolean | undefined;
  /** Whether to consult and populate the bounded LRU cache (default true). */
  useCache?: boolean | undefined;
  /** Optional injected resolver (defaults to TelemetrySourceMapService). */
  resolveFramesForService?: ResolveFramesForServiceFunction | undefined;
}

export interface EnrichedExceptionStackTrace {
  frames: Array<ResolvedStackFrame>;
  resolvedCount: number;
  sourceMapCount: number;
  sourceMapsSkippedForSize: number;
  resolvedServiceVersion?: string | undefined;
  enrichedStackTrace: string;
  fromCache: boolean;
  timedOut: boolean;
}

export interface EnrichedStackTraceCacheStats {
  entries: number;
  bytes: number;
  negativeReleases: number;
  serviceMapChecks: number;
}

interface CachedEnrichmentEntry {
  result: EnrichedExceptionStackTrace;
  bytes: number;
  expiresAt: number;
}

interface CachedServiceMapPresence {
  hasMaps: boolean;
  expiresAt: number;
}

const DEFAULT_RESOLVER: ResolveFramesForServiceFunction = (data: {
  projectId: ObjectID;
  serviceId: ObjectID;
  serviceVersion: string;
  frames: Array<MinifiedStackFrame>;
}): Promise<ResolveStackTraceResult> => {
  return TelemetrySourceMapService.resolveFramesForService(data);
};

// Isolates injected test resolvers from each other and from the default cache.
let nextResolverNamespaceId: number = 1;
const resolverNamespaces: WeakMap<ResolveFramesForServiceFunction, number> =
  new WeakMap<ResolveFramesForServiceFunction, number>();

function getResolverNamespace(
  resolver: ResolveFramesForServiceFunction,
): string {
  if (resolver === DEFAULT_RESOLVER) {
    return "default";
  }

  let id: number | undefined = resolverNamespaces.get(resolver);

  if (id === undefined) {
    id = nextResolverNamespaceId++;
    resolverNamespaces.set(resolver, id);
  }

  return `custom:${id}`;
}

function toObjectIdOrNull(
  value: ObjectID | string | null | undefined,
): ObjectID | null {
  if (!value) {
    return null;
  }

  if (value instanceof ObjectID) {
    const text: string = value.toString().trim();
    return text ? value : null;
  }

  const trimmed: string = value.trim();

  if (!trimmed || !ObjectID.isValidUUID(trimmed)) {
    return null;
  }

  return new ObjectID(trimmed);
}

function collectReleaseCandidates(
  primary?: string | null | undefined,
  fallback?: string | null | undefined,
): Array<string> {
  const releases: Array<string> = [];

  for (const candidate of [primary, fallback]) {
    if (typeof candidate !== "string") {
      continue;
    }

    const trimmed: string = candidate.trim();

    if (trimmed && !releases.includes(trimmed)) {
      releases.push(trimmed);

      if (releases.length >= MAX_RELEASE_CANDIDATES) {
        break;
      }
    }
  }

  return releases;
}

function cloneSnippet(
  snippet: SourceCodeSnippet | undefined,
): SourceCodeSnippet | undefined {
  if (!snippet) {
    return undefined;
  }

  return {
    startLine: snippet.startLine,
    highlightLine: snippet.highlightLine,
    lines: [...snippet.lines],
  };
}

function cloneFrame(
  frame: ResolvedStackFrame,
  includeSnippets: boolean,
): ResolvedStackFrame {
  const cloned: ResolvedStackFrame = {
    functionName: frame.functionName,
    fileName: frame.fileName,
    lineNumber: frame.lineNumber,
    inApp: frame.inApp,
    resolved: frame.resolved,
    ...(frame.columnNumber !== undefined
      ? { columnNumber: frame.columnNumber }
      : {}),
    ...(frame.originalFileName !== undefined
      ? { originalFileName: frame.originalFileName }
      : {}),
    ...(frame.originalLineNumber !== undefined
      ? { originalLineNumber: frame.originalLineNumber }
      : {}),
    ...(frame.originalColumnNumber !== undefined
      ? { originalColumnNumber: frame.originalColumnNumber }
      : {}),
    ...(frame.originalFunctionName !== undefined
      ? { originalFunctionName: frame.originalFunctionName }
      : {}),
  };

  if (includeSnippets && frame.sourceCodeSnippet) {
    cloned.sourceCodeSnippet = cloneSnippet(frame.sourceCodeSnippet);
  }

  return cloned;
}

function cloneResult(
  result: EnrichedExceptionStackTrace,
  overrides?: Partial<Pick<EnrichedExceptionStackTrace, "fromCache">>,
): EnrichedExceptionStackTrace {
  return {
    frames: result.frames.map(
      (frame: ResolvedStackFrame): ResolvedStackFrame => {
        return cloneFrame(frame, true);
      },
    ),
    resolvedCount: result.resolvedCount,
    sourceMapCount: result.sourceMapCount,
    sourceMapsSkippedForSize: result.sourceMapsSkippedForSize,
    ...(result.resolvedServiceVersion !== undefined
      ? { resolvedServiceVersion: result.resolvedServiceVersion }
      : {}),
    enrichedStackTrace: result.enrichedStackTrace,
    fromCache: overrides?.fromCache ?? result.fromCache,
    timedOut: result.timedOut,
  };
}

function sanitizeAndBoundSnippet(
  snippet: SourceCodeSnippet | undefined,
): SourceCodeSnippet | undefined {
  if (!snippet || !Array.isArray(snippet.lines) || snippet.lines.length === 0) {
    return undefined;
  }

  const boundedLines: Array<string> = snippet.lines
    .slice(0, DEFAULT_MAX_SNIPPET_LINES)
    .map((line: string): string => {
      const clipped: string =
        line.length > DEFAULT_MAX_SNIPPET_LINE_LENGTH
          ? `${line.slice(0, DEFAULT_MAX_SNIPPET_LINE_LENGTH)}...`
          : line;

      return ToolResultSerializer.redact(clipped).text;
    });

  return {
    startLine: snippet.startLine,
    highlightLine: snippet.highlightLine,
    lines: boundedLines,
  };
}

function estimateResultBytes(result: EnrichedExceptionStackTrace): number {
  let chars: number = result.enrichedStackTrace.length + 128;

  for (const frame of result.frames) {
    chars +=
      frame.functionName.length +
      frame.fileName.length +
      (frame.originalFileName?.length || 0) +
      (frame.originalFunctionName?.length || 0) +
      64;

    if (frame.sourceCodeSnippet) {
      for (const line of frame.sourceCodeSnippet.lines) {
        chars += line.length + 16;
      }
    }
  }

  // Approximate JS UTF-16 string + object overhead.
  return chars * 2;
}

function toUnresolvedFrames(
  frames: Array<MinifiedStackFrame>,
): Array<ResolvedStackFrame> {
  return frames.map((frame: MinifiedStackFrame): ResolvedStackFrame => {
    return {
      ...frame,
      resolved: false,
    };
  });
}

function formatSingleFrameLine(frame: ResolvedStackFrame): string {
  const isResolved: boolean = Boolean(
    frame.resolved && frame.originalFileName && frame.originalLineNumber,
  );
  const fileName: string = isResolved
    ? frame.originalFileName!
    : frame.fileName;
  const lineNumber: number = isResolved
    ? frame.originalLineNumber!
    : frame.lineNumber;
  const columnNumber: number | undefined = isResolved
    ? frame.originalColumnNumber
    : frame.columnNumber;
  const functionName: string =
    (isResolved ? frame.originalFunctionName : undefined) ||
    frame.functionName ||
    "";

  const location: string =
    fileName && lineNumber > 0
      ? `${fileName}:${lineNumber}${columnNumber !== undefined ? `:${columnNumber}` : ""}`
      : fileName;

  if (functionName && functionName !== "<anonymous>" && location) {
    return `    at ${functionName} (${location})`;
  }

  if (location) {
    return `    at ${location}`;
  }

  if (functionName) {
    return `    at ${functionName}`;
  }

  return "";
}

function extractLeadingHeaderLines(rawStackTrace: string): Array<string> {
  if (!rawStackTrace) {
    return [];
  }

  const lines: Array<string> = rawStackTrace.split(/\r?\n/);
  const headers: Array<string> = [];

  for (const rawLine of lines) {
    if (headers.length >= MAX_HEADER_LINES) {
      break;
    }

    const trimmed: string = rawLine.trim();

    if (!trimmed) {
      continue;
    }

    // Stop once the stack frames start.
    if (
      trimmed.startsWith("at ") ||
      trimmed.startsWith("File ") ||
      trimmed.startsWith("from ") ||
      BROWSER_AT_FRAME_RE.test(trimmed) ||
      StackTraceParser.parse(trimmed).frames.length > 0
    ) {
      break;
    }

    headers.push(rawLine.trimEnd());
  }

  return headers;
}

export default class ExceptionStackFrameEnricher {
  // Least recently used first; strictly tenant-scoped keys.
  private static cache: OldestKeyMap<string, CachedEnrichmentEntry> =
    new OldestKeyMap<string, CachedEnrichmentEntry>();

  private static cacheBytes: number = 0;

  // Single-flight coalescing for identical concurrent enrich calls.
  private static inFlight: Map<string, Promise<EnrichedExceptionStackTrace>> =
    new Map<string, Promise<EnrichedExceptionStackTrace>>();

  /*
   * Short-TTL negative cache of (resolverNamespace, projectId, serviceId,
   * serviceVersion) tuples known to have zero uploaded source maps.
   */
  private static negativeReleases: OldestKeyMap<string, number> =
    new OldestKeyMap<string, number>();

  /*
   * Short-TTL cache of (projectId, serviceId) -> whether any source maps
   * exist at all for the service (used by PR reviews to skip unmapped apps).
   */
  private static serviceMapChecks: OldestKeyMap<
    string,
    CachedServiceMapPresence
  > = new OldestKeyMap<string, CachedServiceMapPresence>();

  private static maxCacheEntries: number = MAX_CACHE_ENTRIES;
  private static maxCacheBytes: number = MAX_CACHE_BYTES;

  public static clearCache(): void {
    this.cache.clear();
    this.cacheBytes = 0;
    this.inFlight.clear();
    this.negativeReleases.clear();
    this.serviceMapChecks.clear();
    this.maxCacheEntries = MAX_CACHE_ENTRIES;
    this.maxCacheBytes = MAX_CACHE_BYTES;
  }

  // Test hook to exercise count and byte eviction with small deterministic caps.
  public static configureCacheBoundsForTests(bounds: {
    maxEntries?: number | undefined;
    maxBytes?: number | undefined;
  }): void {
    this.maxCacheEntries = Math.max(1, bounds.maxEntries ?? MAX_CACHE_ENTRIES);
    this.maxCacheBytes = Math.max(256, bounds.maxBytes ?? MAX_CACHE_BYTES);
    this.evictToBounds();
  }

  public static getCacheStats(): EnrichedStackTraceCacheStats {
    return {
      entries: this.cache.size,
      bytes: this.cacheBytes,
      negativeReleases: this.negativeReleases.size,
      serviceMapChecks: this.serviceMapChecks.size,
    };
  }

  /**
   * Strip query string and hash from a resolved source path (for example
   * Vite/Vue `src/App.vue?vue&type=script` -> `src/App.vue`).
   */
  public static stripSourcePathQueryAndHash(sourcePath: string): string {
    let cleaned: string = (sourcePath || "").trim();
    const queryIndex: number = cleaned.indexOf("?");

    if (queryIndex >= 0) {
      cleaned = cleaned.slice(0, queryIndex);
    }

    const hashIndex: number = cleaned.indexOf("#");

    if (hashIndex >= 0) {
      cleaned = cleaned.slice(0, hashIndex);
    }

    return cleaned;
  }

  /**
   * True when a parsed stack frame could plausibly resolve through a JS/TS
   * source map. Non-JS ecosystems (.py, .go, .java, .rb, .cs, .php, etc.)
   * return false so enrichment short-circuits with zero database reads.
   */
  public static isSourceMapCandidateFrame(frame: MinifiedStackFrame): boolean {
    if (!SourceMapResolver.canResolve(frame)) {
      return false;
    }

    const normalized: string = SourceMapResolver.normalizePath(frame.fileName);

    if (!normalized) {
      return false;
    }

    const lastSlash: number = normalized.lastIndexOf("/");
    const baseName: string =
      lastSlash >= 0 ? normalized.slice(lastSlash + 1) : normalized;
    const lastDot: number = baseName.lastIndexOf(".");

    if (lastDot > 0 && lastDot < baseName.length - 1) {
      const extension: string = baseName.slice(lastDot + 1).toLowerCase();
      return JS_TS_EXTENSIONS.has(extension);
    }

    // Extensionless HTTP(S) bundle URLs (e.g. https://cdn.example.com/bundle).
    return HTTP_URL_SCHEME_RE.test(frame.fileName.trim());
  }

  public static hasSourceMapCandidateFrames(
    frames: Array<MinifiedStackFrame>,
  ): boolean {
    return frames.some((frame: MinifiedStackFrame): boolean => {
      return this.isSourceMapCandidateFrame(frame);
    });
  }

  /**
   * Parse raw stack trace text into bounded MinifiedStackFrames.
   */
  public static parseStackTraceFrames(
    stackTrace: string | null | undefined,
  ): Array<MinifiedStackFrame> {
    if (!stackTrace || !stackTrace.trim()) {
      return [];
    }

    const boundedText: string =
      stackTrace.length > MAX_STACK_TRACE_INPUT_LENGTH
        ? stackTrace.slice(0, MAX_STACK_TRACE_INPUT_LENGTH)
        : stackTrace;

    const parsed: ParsedStackTrace = StackTraceParser.parse(boundedText);

    return parsed.frames
      .slice(0, MAX_ENRICHED_FRAMES)
      .map((frame: StackFrame): MinifiedStackFrame => {
        return {
          functionName: frame.functionName || "",
          fileName: frame.fileName || "",
          lineNumber: frame.lineNumber || 0,
          ...(frame.columnNumber !== undefined
            ? { columnNumber: frame.columnNumber }
            : {}),
          inApp: Boolean(frame.inApp),
        };
      });
  }

  /**
   * Format resolved frames back into a V8-style stack trace string that all
   * downstream parsers (StackTraceParser, StackTraceRepoResolver,
   * ProductionReviewFindings, CodeAgentTelemetryTools, and LLMs) read cleanly.
   * When zero frames resolved, returns rawStackTrace untouched.
   */
  public static formatEnrichedStackTrace(data: {
    rawStackTrace?: string | null | undefined;
    frames: Array<ResolvedStackFrame>;
  }): string {
    const raw: string = data.rawStackTrace || "";
    const resolvedCount: number = data.frames.filter(
      (frame: ResolvedStackFrame): boolean => {
        return frame.resolved;
      },
    ).length;

    if (resolvedCount === 0) {
      if (raw) {
        return raw;
      }

      return data.frames
        .map(formatSingleFrameLine)
        .filter((line: string): boolean => {
          return Boolean(line);
        })
        .join("\n");
    }

    const headerLines: Array<string> = extractLeadingHeaderLines(raw);
    const frameLines: Array<string> = data.frames
      .map(formatSingleFrameLine)
      .filter((line: string): boolean => {
        return Boolean(line);
      });

    return [...headerLines, ...frameLines].join("\n");
  }

  /**
   * Format a concise single-frame location label, e.g.
   * `src/billing/charge.ts:41:20 (chargeCard)`.
   */
  public static formatFrameLocation(frame: ResolvedStackFrame): string {
    const file: string =
      frame.resolved && frame.originalFileName
        ? frame.originalFileName
        : frame.fileName;
    const line: number =
      frame.resolved && frame.originalLineNumber
        ? frame.originalLineNumber
        : frame.lineNumber;
    const column: number | undefined =
      frame.resolved && frame.originalColumnNumber !== undefined
        ? frame.originalColumnNumber
        : frame.columnNumber;
    const fn: string =
      (frame.resolved ? frame.originalFunctionName : undefined) ||
      frame.functionName ||
      "";

    const loc: string =
      file && line > 0
        ? `${file}:${line}${column !== undefined ? `:${column}` : ""}`
        : file || "<unknown>";

    return fn && fn !== "<anonymous>" ? `${loc} (${fn})` : loc;
  }

  /**
   * Format top resolved in-app frames' source snippets for AI prompts and code
   * fix tasks. Every line is bounded and secret-redacted.
   */
  public static formatSourceSnippets(
    frames: Array<ResolvedStackFrame>,
    options?: {
      maxSnippets?: number | undefined;
      maxLinesPerSnippet?: number | undefined;
      maxLineLength?: number | undefined;
    },
  ): string {
    const maxSnippets: number = Math.max(
      1,
      Math.min(options?.maxSnippets ?? DEFAULT_MAX_SNIPPETS, 10),
    );
    const maxLines: number = Math.max(
      1,
      Math.min(options?.maxLinesPerSnippet ?? DEFAULT_MAX_SNIPPET_LINES, 15),
    );
    const maxLineLength: number = Math.max(
      40,
      Math.min(options?.maxLineLength ?? DEFAULT_MAX_SNIPPET_LINE_LENGTH, 512),
    );

    const withSnippets: Array<ResolvedStackFrame> = frames.filter(
      (frame: ResolvedStackFrame): boolean => {
        return Boolean(
          frame.resolved &&
            frame.originalFileName &&
            frame.sourceCodeSnippet &&
            frame.sourceCodeSnippet.lines.length > 0,
        );
      },
    );

    if (withSnippets.length === 0) {
      return "";
    }

    const inAppFirst: Array<ResolvedStackFrame> = [
      ...withSnippets.filter((frame: ResolvedStackFrame): boolean => {
        return frame.inApp;
      }),
      ...withSnippets.filter((frame: ResolvedStackFrame): boolean => {
        return !frame.inApp;
      }),
    ];

    const sections: Array<string> = [];
    const seenLocations: Set<string> = new Set<string>();

    for (const frame of inAppFirst) {
      if (sections.length >= maxSnippets) {
        break;
      }

      const locationKey: string = `${frame.originalFileName}:${frame.originalLineNumber || 0}`;

      if (seenLocations.has(locationKey)) {
        continue;
      }

      seenLocations.add(locationKey);

      const snippet: SourceCodeSnippet = frame.sourceCodeSnippet!;
      const headingFn: string =
        frame.originalFunctionName || frame.functionName || "";
      const heading: string =
        headingFn && headingFn !== "<anonymous>"
          ? `${frame.originalFileName}:${frame.originalLineNumber || snippet.highlightLine} (${headingFn})`
          : `${frame.originalFileName}:${frame.originalLineNumber || snippet.highlightLine}`;

      const renderedLines: Array<string> = snippet.lines
        .slice(0, maxLines)
        .map((rawLine: string, offset: number): string => {
          const lineNo: number = snippet.startLine + offset;
          const marker: string = lineNo === snippet.highlightLine ? ">" : " ";
          const clipped: string =
            rawLine.length > maxLineLength
              ? `${rawLine.slice(0, maxLineLength)}...`
              : rawLine;
          const safeLine: string = ToolResultSerializer.redact(clipped).text;

          return `${marker} ${lineNo} | ${safeLine}`;
        });

      sections.push(`${heading}\n${renderedLines.join("\n")}`);
    }

    return sections.join("\n\n");
  }

  /**
   * Extract clean, deduplicated non-dependency source file paths from resolved
   * frames (preferring originalFileName when resolved).
   */
  public static extractSourcePaths(
    frames: Array<ResolvedStackFrame>,
    maxPaths: number = 10,
  ): Array<string> {
    const paths: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const frame of frames) {
      const raw: string =
        frame.resolved && frame.originalFileName
          ? frame.originalFileName
          : frame.fileName;

      if (!raw) {
        continue;
      }

      const cleaned: string = this.stripSourcePathQueryAndHash(
        SourceMapResolver.cleanSourcePath(raw),
      ).replace(/\\/g, "/");

      const probe: string = cleaned.startsWith("/") ? cleaned : `/${cleaned}`;

      if (
        DEPENDENCY_MARKERS.some((marker: string): boolean => {
          return probe.includes(marker);
        })
      ) {
        continue;
      }

      if (!cleaned || seen.has(cleaned)) {
        continue;
      }

      seen.add(cleaned);
      paths.push(cleaned);

      if (paths.length >= maxPaths) {
        break;
      }
    }

    return paths;
  }

  /**
   * Check which of the given serviceIds have at least one uploaded source map
   * in the project. Content-free, bounded, tenant-scoped, cached, and
   * fail-safe (returns [] on error).
   */
  public static async getServicesWithSourceMaps(data: {
    projectId: ObjectID;
    serviceIds: Array<ObjectID>;
    timeoutMs?: number | undefined;
  }): Promise<Array<ObjectID>> {
    if (data.serviceIds.length === 0) {
      return [];
    }

    const now: number = Date.now();
    const projectKey: string = data.projectId.toString().toLowerCase();
    const uniqueIds: Array<ObjectID> = [];
    const seenIds: Set<string> = new Set<string>();

    for (const id of data.serviceIds) {
      const normalized: string = id.toString().toLowerCase();

      if (!seenIds.has(normalized)) {
        seenIds.add(normalized);
        uniqueIds.push(id);
      }
    }

    const present: Array<ObjectID> = [];
    const uncached: Array<ObjectID> = [];

    for (const serviceId of uniqueIds) {
      const key: string = `${projectKey}|${serviceId.toString().toLowerCase()}`;
      const cached: CachedServiceMapPresence | undefined =
        this.serviceMapChecks.get(key);

      if (cached && cached.expiresAt > now) {
        if (cached.hasMaps) {
          present.push(serviceId);
        }
        continue;
      }

      if (cached) {
        this.serviceMapChecks.delete(key);
      }

      uncached.push(serviceId);
    }

    if (uncached.length === 0) {
      return present;
    }

    const timeoutMs: number = this.clampTimeout(
      data.timeoutMs ?? DEFAULT_ENRICH_TIMEOUT_MS,
    );

    try {
      const rows: Array<TelemetrySourceMap> | null = await this.withTimeout(
        TelemetrySourceMapService.findBy({
          query: {
            projectId: data.projectId,
            serviceId: QueryHelper.any(uncached),
          },
          select: {
            _id: true,
            serviceId: true,
          },
          limit: Math.max(uncached.length * 4, 100),
          skip: 0,
          props: {
            isRoot: true,
          },
        }),
        timeoutMs,
      );

      if (!rows) {
        return present;
      }

      const foundServiceIds: Set<string> = new Set<string>();

      for (const row of rows) {
        if (row.serviceId) {
          foundServiceIds.add(row.serviceId.toString().toLowerCase());
        }
      }

      const expiresAt: number = Date.now() + SERVICE_MAP_CHECK_TTL_MS;

      for (const serviceId of uncached) {
        const normalized: string = serviceId.toString().toLowerCase();
        const hasMaps: boolean = foundServiceIds.has(normalized);
        const key: string = `${projectKey}|${normalized}`;

        this.putServiceMapCheck(key, { hasMaps, expiresAt });

        if (hasMaps) {
          present.push(serviceId);
        }
      }
    } catch (error) {
      logger.debug(
        `Source map enricher: could not check services with source maps for project ${data.projectId.toString()}: ${error}`,
      );
    }

    return present;
  }

  /**
   * Resolve minified JS/TS stack frames for one exception, with bounded
   * caching, single-flight deduplication, latency cap, and non-throwing
   * fallback to unresolved frames.
   */
  public static async enrich(
    input: EnrichExceptionStackTraceInput,
  ): Promise<EnrichedExceptionStackTrace> {
    const includeSnippets: boolean = input.includeSnippets !== false;
    const useCache: boolean = input.useCache !== false;
    const rawStackTrace: string =
      typeof input.stackTrace === "string"
        ? input.stackTrace.slice(0, MAX_STACK_TRACE_INPUT_LENGTH)
        : "";

    const parsedFrames: Array<MinifiedStackFrame> =
      input.frames !== undefined
        ? input.frames.slice(0, MAX_ENRICHED_FRAMES)
        : this.parseStackTraceFrames(rawStackTrace);

    const unresolvedFallback: (
      timedOut: boolean,
      fromCache?: boolean,
    ) => EnrichedExceptionStackTrace = (
      timedOut: boolean,
      fromCache: boolean = false,
    ): EnrichedExceptionStackTrace => {
      const frames: Array<ResolvedStackFrame> =
        toUnresolvedFrames(parsedFrames);
      return {
        frames,
        resolvedCount: 0,
        sourceMapCount: 0,
        sourceMapsSkippedForSize: 0,
        enrichedStackTrace: this.formatEnrichedStackTrace({
          rawStackTrace,
          frames,
        }),
        fromCache,
        timedOut,
      };
    };

    if (parsedFrames.length === 0) {
      return unresolvedFallback(false);
    }

    const serviceId: ObjectID | null = toObjectIdOrNull(input.serviceId);

    if (!serviceId) {
      return unresolvedFallback(false);
    }

    const releases: Array<string> = collectReleaseCandidates(
      input.serviceVersion,
      input.fallbackServiceVersion,
    );

    if (releases.length === 0) {
      return unresolvedFallback(false);
    }

    if (!this.hasSourceMapCandidateFrames(parsedFrames)) {
      return unresolvedFallback(false);
    }

    const resolver: ResolveFramesForServiceFunction =
      input.resolveFramesForService || DEFAULT_RESOLVER;
    const resolverNs: string = getResolverNamespace(resolver);
    const timeoutMs: number = this.clampTimeout(
      input.timeoutMs ?? DEFAULT_ENRICH_TIMEOUT_MS,
    );

    const cacheKey: string = this.buildCacheKey({
      resolverNs,
      projectId: input.projectId,
      serviceId,
      releases,
      includeSnippets,
      frames: parsedFrames,
      rawStackTrace,
    });

    if (useCache) {
      const cached: EnrichedExceptionStackTrace | null =
        this.getFromCache(cacheKey);

      if (cached) {
        return cached;
      }
    }

    // Check if every candidate release is already negatively cached.
    const activeReleases: Array<string> = useCache
      ? releases.filter((release: string): boolean => {
          return !this.isReleaseNegativelyCached(
            this.negativeReleaseKey(
              resolverNs,
              input.projectId,
              serviceId,
              release,
            ),
          );
        })
      : releases;

    if (activeReleases.length === 0) {
      return unresolvedFallback(false, true);
    }

    // Coalesce identical concurrent enrichment requests.
    if (useCache) {
      const pending: Promise<EnrichedExceptionStackTrace> | undefined =
        this.inFlight.get(cacheKey);

      if (pending) {
        const awaited: EnrichedExceptionStackTrace | null =
          await this.withTimeout(pending, timeoutMs);

        if (!awaited) {
          return unresolvedFallback(true);
        }

        return cloneResult(awaited, { fromCache: true });
      }
    }

    const resolvePromise: Promise<{
      result: EnrichedExceptionStackTrace;
      cacheable: boolean;
      hadSourceMaps: boolean;
    }> = this.executeResolve({
      projectId: input.projectId,
      serviceId,
      releases: activeReleases,
      frames: parsedFrames,
      rawStackTrace,
      includeSnippets,
      resolver,
      resolverNs,
      useCache,
    });

    const publicPromise: Promise<EnrichedExceptionStackTrace> = resolvePromise
      .then(
        (outcome: {
          result: EnrichedExceptionStackTrace;
          cacheable: boolean;
          hadSourceMaps: boolean;
        }): EnrichedExceptionStackTrace => {
          if (useCache && outcome.cacheable) {
            this.putInCache(
              cacheKey,
              outcome.result,
              outcome.hadSourceMaps ? CACHE_TTL_MS : NEGATIVE_CACHE_TTL_MS,
            );
          }
          return outcome.result;
        },
      )
      .finally((): void => {
        if (useCache && this.inFlight.get(cacheKey) === publicPromise) {
          this.inFlight.delete(cacheKey);
        }
      });

    // Ensure a timed-out in-flight promise can never trigger unhandledRejection.
    publicPromise.catch((): void => {
      // Handled inside executeResolve.
    });

    if (useCache) {
      this.inFlight.set(cacheKey, publicPromise);
    }

    const resolved: EnrichedExceptionStackTrace | null = await this.withTimeout(
      publicPromise,
      timeoutMs,
    );

    if (!resolved) {
      logger.debug(
        `Source map enricher timed out after ${timeoutMs}ms for project ${input.projectId.toString()} service ${serviceId.toString()}`,
      );
      return unresolvedFallback(true);
    }

    return cloneResult(resolved);
  }

  /**
   * Enrich a batch of exceptions with bounded concurrency and a shared total
   * latency budget so bulk callers (ProductionReviewFindings, TopExceptionsTool)
   * never amplify latency or DB load.
   */
  public static async enrichBatch(
    inputs: Array<EnrichExceptionStackTraceInput>,
    options?: {
      maxConcurrency?: number | undefined;
      totalTimeoutMs?: number | undefined;
    },
  ): Promise<Array<EnrichedExceptionStackTrace>> {
    if (inputs.length === 0) {
      return [];
    }

    const concurrency: number = Math.max(
      1,
      Math.min(options?.maxConcurrency ?? DEFAULT_BATCH_CONCURRENCY, 8),
    );
    const totalTimeoutMs: number = this.clampTimeout(
      options?.totalTimeoutMs ?? DEFAULT_BATCH_TIMEOUT_MS,
    );
    const deadline: number = Date.now() + totalTimeoutMs;

    const results: Array<EnrichedExceptionStackTrace | undefined> = new Array(
      inputs.length,
    );
    let nextIndex: number = 0;

    const worker: () => Promise<void> = async (): Promise<void> => {
      while (nextIndex < inputs.length) {
        const index: number = nextIndex++;
        const item: EnrichExceptionStackTraceInput = inputs[index]!;
        const remainingMs: number = deadline - Date.now();

        if (remainingMs <= 0) {
          const parsedFrames: Array<MinifiedStackFrame> =
            item.frames !== undefined
              ? item.frames.slice(0, MAX_ENRICHED_FRAMES)
              : this.parseStackTraceFrames(item.stackTrace);
          const unresolved: Array<ResolvedStackFrame> =
            toUnresolvedFrames(parsedFrames);

          results[index] = {
            frames: unresolved,
            resolvedCount: 0,
            sourceMapCount: 0,
            sourceMapsSkippedForSize: 0,
            enrichedStackTrace: this.formatEnrichedStackTrace({
              rawStackTrace: item.stackTrace,
              frames: unresolved,
            }),
            fromCache: false,
            timedOut: true,
          };
          continue;
        }

        const itemTimeout: number = Math.min(
          this.clampTimeout(item.timeoutMs ?? DEFAULT_ENRICH_TIMEOUT_MS),
          remainingMs,
        );

        results[index] = await this.enrich({
          ...item,
          timeoutMs: itemTimeout,
        });
      }
    };

    const workerCount: number = Math.min(concurrency, inputs.length);
    const workers: Array<Promise<void>> = [];

    for (let i: number = 0; i < workerCount; i++) {
      workers.push(worker());
    }

    await Promise.all(workers);

    return results.map(
      (
        entry: EnrichedExceptionStackTrace | undefined,
        index: number,
      ): EnrichedExceptionStackTrace => {
        if (entry) {
          return entry;
        }

        const item: EnrichExceptionStackTraceInput = inputs[index]!;
        const frames: Array<ResolvedStackFrame> = toUnresolvedFrames(
          item.frames !== undefined
            ? item.frames.slice(0, MAX_ENRICHED_FRAMES)
            : this.parseStackTraceFrames(item.stackTrace),
        );

        return {
          frames,
          resolvedCount: 0,
          sourceMapCount: 0,
          sourceMapsSkippedForSize: 0,
          enrichedStackTrace: this.formatEnrichedStackTrace({
            rawStackTrace: item.stackTrace,
            frames,
          }),
          fromCache: false,
          timedOut: true,
        };
      },
    );
  }

  private static async executeResolve(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    releases: Array<string>;
    frames: Array<MinifiedStackFrame>;
    rawStackTrace: string;
    includeSnippets: boolean;
    resolver: ResolveFramesForServiceFunction;
    resolverNs: string;
    useCache: boolean;
  }): Promise<{
    result: EnrichedExceptionStackTrace;
    cacheable: boolean;
    hadSourceMaps: boolean;
  }> {
    let bestAttempt: {
      resolved: ResolveStackTraceResult;
      release: string;
    } | null = null;
    let hadError: boolean = false;

    for (const release of data.releases) {
      try {
        const resolved: ResolveStackTraceResult = await data.resolver({
          projectId: data.projectId,
          serviceId: data.serviceId,
          serviceVersion: release,
          frames: data.frames,
        });

        if (resolved.sourceMapCount === 0 && data.useCache) {
          this.markReleaseNegativelyCached(
            this.negativeReleaseKey(
              data.resolverNs,
              data.projectId,
              data.serviceId,
              release,
            ),
          );
        }

        if (
          !bestAttempt ||
          resolved.resolvedCount > bestAttempt.resolved.resolvedCount ||
          (resolved.resolvedCount === bestAttempt.resolved.resolvedCount &&
            resolved.sourceMapCount > bestAttempt.resolved.sourceMapCount)
        ) {
          bestAttempt = { resolved, release };
        }

        // First release that resolves frames wins (e.g. lastSeenInRelease).
        if (resolved.resolvedCount > 0) {
          break;
        }
      } catch (error) {
        hadError = true;
        logger.debug(
          `Source map enricher failed for project ${data.projectId.toString()} service ${data.serviceId.toString()} release ${release}: ${error}`,
        );
      }
    }

    if (!bestAttempt) {
      const unresolved: Array<ResolvedStackFrame> = toUnresolvedFrames(
        data.frames,
      );

      return {
        result: {
          frames: unresolved,
          resolvedCount: 0,
          sourceMapCount: 0,
          sourceMapsSkippedForSize: 0,
          enrichedStackTrace: this.formatEnrichedStackTrace({
            rawStackTrace: data.rawStackTrace,
            frames: unresolved,
          }),
          fromCache: false,
          timedOut: false,
        },
        // Never cache transient errors.
        cacheable: false,
        hadSourceMaps: false,
      };
    }

    const cleanedFrames: Array<ResolvedStackFrame> =
      bestAttempt.resolved.frames.map(
        (frame: ResolvedStackFrame): ResolvedStackFrame => {
          const normalizedOriginal: string | undefined = frame.originalFileName
            ? this.stripSourcePathQueryAndHash(
                SourceMapResolver.cleanSourcePath(frame.originalFileName),
              )
            : undefined;
          const sanitizedSnippet: SourceCodeSnippet | undefined =
            data.includeSnippets
              ? sanitizeAndBoundSnippet(frame.sourceCodeSnippet)
              : undefined;

          return {
            functionName: frame.functionName,
            fileName: frame.fileName,
            lineNumber: frame.lineNumber,
            inApp: frame.inApp,
            resolved: frame.resolved,
            ...(frame.columnNumber !== undefined
              ? { columnNumber: frame.columnNumber }
              : {}),
            ...(normalizedOriginal !== undefined
              ? { originalFileName: normalizedOriginal }
              : {}),
            ...(frame.originalLineNumber !== undefined
              ? { originalLineNumber: frame.originalLineNumber }
              : {}),
            ...(frame.originalColumnNumber !== undefined
              ? { originalColumnNumber: frame.originalColumnNumber }
              : {}),
            ...(frame.originalFunctionName !== undefined
              ? { originalFunctionName: frame.originalFunctionName }
              : {}),
            ...(sanitizedSnippet
              ? { sourceCodeSnippet: sanitizedSnippet }
              : {}),
          };
        },
      );

    const resolvedCount: number = cleanedFrames.filter(
      (frame: ResolvedStackFrame): boolean => {
        return frame.resolved;
      },
    ).length;

    const result: EnrichedExceptionStackTrace = {
      frames: cleanedFrames,
      resolvedCount,
      sourceMapCount: bestAttempt.resolved.sourceMapCount,
      sourceMapsSkippedForSize: bestAttempt.resolved.sourceMapsSkippedForSize,
      ...(resolvedCount > 0
        ? { resolvedServiceVersion: bestAttempt.release }
        : {}),
      enrichedStackTrace: this.formatEnrichedStackTrace({
        rawStackTrace: data.rawStackTrace,
        frames: cleanedFrames,
      }),
      fromCache: false,
      timedOut: false,
    };

    return {
      result,
      // Cache only if no release attempt hit an error, or we resolved frames.
      cacheable: !hadError || resolvedCount > 0,
      hadSourceMaps: bestAttempt.resolved.sourceMapCount > 0,
    };
  }

  private static clampTimeout(timeoutMs: number): number {
    if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
      return DEFAULT_ENRICH_TIMEOUT_MS;
    }

    return Math.min(Math.max(Math.floor(timeoutMs), 10), MAX_ENRICH_TIMEOUT_MS);
  }

  private static async withTimeout<T>(
    promise: Promise<T>,
    timeoutMs: number,
  ): Promise<T | null> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    try {
      const timeoutPromise: Promise<null> = new Promise<null>(
        (resolve: (value: null) => void): void => {
          timer = setTimeout((): void => {
            resolve(null);
          }, timeoutMs);
        },
      );

      return await Promise.race([promise, timeoutPromise]);
    } finally {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
    }
  }

  private static buildCacheKey(data: {
    resolverNs: string;
    projectId: ObjectID;
    serviceId: ObjectID;
    releases: Array<string>;
    includeSnippets: boolean;
    frames: Array<MinifiedStackFrame>;
    rawStackTrace: string;
  }): string {
    const hash: crypto.Hash = crypto.createHash("sha256");

    hash.update(data.resolverNs);
    hash.update("\0");
    hash.update(data.projectId.toString().toLowerCase());
    hash.update("\0");
    hash.update(data.serviceId.toString().toLowerCase());
    hash.update("\0");
    hash.update(data.releases.join("\u001f"));
    hash.update("\0");
    hash.update(data.includeSnippets ? "1" : "0");
    hash.update("\0");

    for (const frame of data.frames) {
      hash.update(
        `${frame.fileName}:${frame.lineNumber}:${frame.columnNumber ?? ""}:${frame.functionName}\n`,
      );
    }

    const headerLines: Array<string> = extractLeadingHeaderLines(
      data.rawStackTrace,
    );

    if (headerLines.length > 0) {
      hash.update("\0");
      hash.update(headerLines.join("\n"));
    }

    return `${data.projectId.toString().toLowerCase()}|${hash.digest("hex")}`;
  }

  private static negativeReleaseKey(
    resolverNs: string,
    projectId: ObjectID,
    serviceId: ObjectID,
    release: string,
  ): string {
    return `${resolverNs}|${projectId.toString().toLowerCase()}|${serviceId.toString().toLowerCase()}|${release}`;
  }

  private static isReleaseNegativelyCached(key: string): boolean {
    const expiresAt: number | undefined = this.negativeReleases.get(key);

    if (expiresAt === undefined) {
      return false;
    }

    if (expiresAt <= Date.now()) {
      this.negativeReleases.delete(key);
      return false;
    }

    return true;
  }

  private static markReleaseNegativelyCached(key: string): void {
    const now: number = Date.now();
    this.negativeReleases.delete(key);
    this.negativeReleases.set(key, now + NEGATIVE_CACHE_TTL_MS);

    while (this.negativeReleases.size > MAX_NEGATIVE_RELEASE_ENTRIES) {
      const oldest: string | undefined = this.negativeReleases.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.negativeReleases.delete(oldest);
    }
  }

  private static putServiceMapCheck(
    key: string,
    value: CachedServiceMapPresence,
  ): void {
    this.serviceMapChecks.delete(key);
    this.serviceMapChecks.set(key, value);

    while (this.serviceMapChecks.size > MAX_SERVICE_MAP_CHECK_ENTRIES) {
      const oldest: string | undefined = this.serviceMapChecks.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.serviceMapChecks.delete(oldest);
    }
  }

  private static getFromCache(key: string): EnrichedExceptionStackTrace | null {
    const entry: CachedEnrichmentEntry | undefined = this.cache.get(key);

    if (!entry) {
      return null;
    }

    if (entry.expiresAt <= Date.now()) {
      this.cacheBytes -= entry.bytes;
      this.cache.delete(key);
      return null;
    }

    // Refresh LRU position.
    this.cache.delete(key);
    this.cache.set(key, entry);

    return cloneResult(entry.result, { fromCache: true });
  }

  private static putInCache(
    key: string,
    result: EnrichedExceptionStackTrace,
    ttlMs: number,
  ): void {
    const bytes: number = estimateResultBytes(result);

    // A single result larger than the entire cache budget is never cached.
    if (bytes > this.maxCacheBytes) {
      return;
    }

    const existing: CachedEnrichmentEntry | undefined = this.cache.get(key);

    if (existing) {
      this.cacheBytes -= existing.bytes;
      this.cache.delete(key);
    }

    const entry: CachedEnrichmentEntry = {
      result: cloneResult(result, { fromCache: false }),
      bytes,
      expiresAt: Date.now() + ttlMs,
    };

    this.cache.set(key, entry);
    this.cacheBytes += bytes;
    this.evictToBounds();
  }

  private static evictToBounds(): void {
    const now: number = Date.now();

    while (
      this.cache.size > this.maxCacheEntries ||
      this.cacheBytes > this.maxCacheBytes
    ) {
      const oldest: string | undefined = this.cache.oldestKey();

      if (oldest === undefined) {
        break;
      }

      const entry: CachedEnrichmentEntry | undefined = this.cache.get(oldest);
      this.cache.delete(oldest);

      if (entry) {
        this.cacheBytes = Math.max(0, this.cacheBytes - entry.bytes);
      }
    }

    // Opportunistically drop expired entries at the head.
    for (;;) {
      const oldest: string | undefined = this.cache.oldestKey();

      if (oldest === undefined) {
        return;
      }

      const entry: CachedEnrichmentEntry | undefined = this.cache.get(oldest);

      if (!entry || entry.expiresAt > now) {
        return;
      }

      this.cache.delete(oldest);
      this.cacheBytes = Math.max(0, this.cacheBytes - entry.bytes);
    }
  }
}

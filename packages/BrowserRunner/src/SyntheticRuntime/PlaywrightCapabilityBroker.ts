import { BrowserContext, Frame, Page, Request } from "playwright";
import axios, { AxiosRequestConfig, AxiosResponse } from "axios";
import crypto from "crypto";
import {
  BinaryDescriptor,
  BigIntDescriptor,
  CapabilityDescriptor,
  LocatorChainStep,
  LocatorDescriptor,
  MAX_RPC_CALLS,
  MAX_RPC_IN_FLIGHT,
  MAX_RPC_REQUEST_BYTES,
  MAX_RPC_RESULT_BYTES,
  MAX_SANDBOX_LOG_BYTES,
  MAX_SANDBOX_LOG_MESSAGES,
  MAX_SANDBOX_METRICS,
  MAX_SCREENSHOT_BYTES,
  MAX_SCREENSHOTS,
  MAX_TOTAL_SCREENSHOT_BYTES,
  MapDescriptor,
  PlaywrightCapabilityType,
  PlaywrightRpcRequest,
  PlaywrightRpcResponse,
  RegExpDescriptor,
  RuntimeStateSnapshot,
  SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
  SandboxMetric,
  ScreenshotDescriptor,
  byteLengthOfJson,
  isBinaryDescriptor,
  isBigIntDescriptor,
  isCapabilityDescriptor,
  isFunctionDescriptor,
  isLocatorDescriptor,
  isMapDescriptor,
  isRecord,
  isRegExpDescriptor,
  isScreenshotDescriptor,
  validateRpcRequest,
} from "./RpcProtocol";
import {
  LOCATOR_CHAIN_METHODS,
  LOCATOR_OPTIONS,
  LiveObjects,
  LocatorChainType,
  MethodArguments,
  MethodTable,
  PLAYWRIGHT_METHODS,
  WITHHELD_OPTIONS,
} from "./PlaywrightMethodArguments";
import TotpCodeIssuer from "../Utils/MonitorSecretTotp";
import { getTimedOutPageScreenshotName } from "../Utils/SyntheticTimedOutPageScreenshot";
import SyntheticEgressProxy, {
  SYNTHETIC_EGRESS_REFUSAL_HEADER,
  SyntheticEgressRequestAgents,
} from "./SyntheticEgressProxy";

type HostObject = Record<string, unknown>;

interface CapabilityRecord {
  readonly id: string;
  readonly type: PlaywrightCapabilityType;
  readonly value: HostObject;
}

// The argument a value is for: its method, and the live objects it may hold.
interface ArgumentPlace {
  readonly method: string;
  readonly liveObjects: LiveObjects;
}

interface AxiosBridgeRequest {
  method: string;
  url: string;
  data?: unknown;
  config?: Record<string, unknown>;
}

interface BrokerOptions {
  executionId: string;
  page: Page;
  browserContext: BrowserContext;
  controllerPage: Page;
  /*
   * Other pages the runtime opened for itself -- bootstrap attempts it gave up
   * on, whose bounded close may not have finished. Like the controller page,
   * they are never shown to the tenant or counted against its page limit.
   */
  internalPages?: ReadonlySet<Page> | undefined;
  signal: AbortSignal;
  onRuntimeReady: () => void;
  /*
   * The check's egress proxy, started: every request of the script's axios
   * (and its http and https facades) goes through it, held to the probe's
   * egress policy, as the browser's requests are (GHSA-9rx7-vwfj-whp7).
   */
  egress: SyntheticEgressProxy;
  /*
   * Where oneuptime.getTotpCode's codes come from (issue #9703): the run's
   * one-time code secrets, held on this side. The sandbox only ever gets a
   * code. Absent, the run has none, and asking for one says so.
   */
  totpCodes?: TotpCodeIssuer | undefined;
}

const MAX_BROWSER_CONTEXT_PAGES: number = 8;
const MAX_VIEWPORT_DIMENSION: number = 4_096;
const MAX_VIEWPORT_PIXELS: number = 16_000_000;
const HTTP_URL_PATTERN: RegExp = /^https?:\/\//i;
const REGEXP_FLAGS_PATTERN: RegExp = /^[dgimsuvy]*$/;
// Proxy-Authorization, Proxy-Connection: the egress proxy's headers, never a script's.
const PROXY_HEADER_PATTERN: RegExp = /^proxy-/i;

/*
 * Page and frame methods that navigate. When the egress proxy is why one
 * failed, the script is told the proxy's reason (navigateThroughEgress).
 */
const NAVIGATION_METHODS: ReadonlySet<string> = new Set([
  "goBack",
  "goForward",
  "goto",
  "reload",
  "waitForNavigation",
]);

/*
 * How a browser reports a request whose proxy tunnel failed: Chromium's
 * net::ERR_TUNNEL_CONNECTION_FAILED, Firefox's NS_ERROR_PROXY_FORBIDDEN,
 * NS_ERROR_PROXY_BAD_GATEWAY and the like.
 */
const TUNNEL_FAILURE_PATTERN: RegExp =
  /ERR_TUNNEL_CONNECTION_FAILED|NS_ERROR_PROXY_/;

// Which capabilities are the live objects that PlaywrightMethodArguments names.
const LIVE_OBJECT_TYPES: Readonly<Record<LiveObjects, ReadonlyArray<string>>> =
  {
    none: [],
    handles: ["element-handle", "js-handle"],
    elements: ["element-handle"],
    locators: ["locator"],
  };

// Methods that hand one value to a function in the page, and refuse a second.
const ONE_VALUE_METHODS: ReadonlySet<string> = new Set([
  "$eval",
  "$$eval",
  "evaluate",
  "evaluateHandle",
]);

// How many options the run's log names as ignored.
const MAX_IGNORED_OPTION_NOTES: number = 20;
const MAX_IGNORED_OPTION_NAME_LENGTH: number = 100;

const RUNTIME_METHODS: ReadonlySet<string> = new Set([
  "assignScreenshot",
  "axiosRequest",
  "captureMetric",
  "cryptoOperation",
  "getTotpCode",
  "log",
  "ready",
]);

const DENIED_METHODS: ReadonlySet<string> = new Set([
  "_browserType",
  "addLocatorHandler",
  "browser",
  "browserType",
  "connect",
  "connectOverCDP",
  "exposeBinding",
  "exposeFunction",
  "launch",
  "launchPersistentContext",
  "launchServer",
  "newCDPSession",
  "pause",
  "route",
  "routeFromHAR",
  "serviceWorkers",
  "tracing",
]);

export default class PlaywrightCapabilityBroker {
  private readonly executionId: string;
  private readonly browserContext: BrowserContext;
  private readonly controllerPage: Page;
  private readonly internalPages: ReadonlySet<Page>;
  private readonly signal: AbortSignal;
  private readonly onRuntimeReady: () => void;
  private readonly egress: SyntheticEgressProxy;
  private readonly capabilities: Map<string, CapabilityRecord> = new Map();
  private readonly capabilityIds: WeakMap<HostObject, string> = new WeakMap();
  private readonly screenshotsById: Map<string, Buffer> = new Map();
  private readonly screenshotAssignments: Map<string, string> = new Map();
  private readonly returnedScreenshotAssignments: Map<string, string> =
    new Map();
  // What the run's log says about ignored options, and what of it is still to be sent.
  private readonly ignoredOptionNotes: Set<string> = new Set();
  private readonly unsentNotes: string[] = [];
  private readonly logMessages: string[] = [];
  private readonly capturedMetrics: SandboxMetric[] = [];
  private readonly runtimeCapability: CapabilityDescriptor;
  private readonly pageCapability: CapabilityDescriptor;
  private readonly contextCapability: CapabilityDescriptor;
  private rpcCallCount: number = 0;
  private rpcInFlight: number = 0;
  private totalLogBytes: number = 0;
  private totalScreenshotBytes: number = 0;
  private hasReportedRuntimeReady: boolean = false;
  private readonly totpCodes: TotpCodeIssuer;

  public constructor(options: BrokerOptions) {
    this.executionId = options.executionId;
    this.browserContext = options.browserContext;
    this.controllerPage = options.controllerPage;
    this.internalPages = options.internalPages ?? new Set<Page>();
    this.signal = options.signal;
    this.onRuntimeReady = options.onRuntimeReady;
    this.egress = options.egress;
    this.totpCodes = options.totpCodes ?? new TotpCodeIssuer({ secrets: {} });

    this.runtimeCapability = this.registerCapability(
      Object.create(null) as HostObject,
      "runtime",
    );
    this.contextCapability = this.registerCapability(
      options.browserContext as unknown as HostObject,
      "browser-context",
    );
    this.pageCapability = this.registerCapability(
      options.page as unknown as HostObject,
      "page",
    );

    this.browserContext.on("page", (page: Page): void => {
      if (this.monitoredPages().length > MAX_BROWSER_CONTEXT_PAGES) {
        void page.close().catch((): void => {
          // The context is torn down at the execution boundary.
        });
      }
    });
  }

  public getBootstrapCapabilities(): {
    runtime: CapabilityDescriptor;
    page: CapabilityDescriptor;
    browserContext: CapabilityDescriptor;
  } {
    return {
      runtime: this.runtimeCapability,
      page: this.describeCapability(this.pageCapability.id),
      browserContext: this.describeCapability(this.contextCapability.id),
    };
  }

  public getLogMessages(): string[] {
    return [...this.logMessages];
  }

  public getCapturedMetrics(): SandboxMetric[] {
    return this.capturedMetrics.map((metric: SandboxMetric) => {
      return {
        ...metric,
        ...(metric.attributes ? { attributes: { ...metric.attributes } } : {}),
      };
    });
  }

  public collectScreenshotsFromReturnValue(value: unknown): void {
    if (!isRecord(value)) {
      return;
    }

    const screenshots: unknown = value["screenshots"];
    if (!isRecord(screenshots)) {
      return;
    }

    for (const [name, screenshot] of Object.entries(screenshots)) {
      if (!isScreenshotDescriptor(screenshot)) {
        continue;
      }
      if (!this.screenshotsById.has(screenshot.id)) {
        continue;
      }
      const sanitizedName: string = this.sanitizeScreenshotName(name);
      if (
        !this.hasScreenshotAssignmentCapacity(
          sanitizedName,
          screenshot.id,
          "returned",
        )
      ) {
        continue;
      }
      this.returnedScreenshotAssignments.set(sanitizedName, screenshot.id);
    }
  }

  public collectScreenshotAssignments(value: unknown): void {
    if (!isRecord(value)) {
      return;
    }

    for (const [name, screenshot] of Object.entries(value)) {
      this.assignScreenshot(name, screenshot);
    }
  }

  public getScreenshots(): Record<string, Buffer> {
    const result: Record<string, Buffer> = {};
    let resultBytes: number = 0;
    const assignments: Map<string, string> = new Map([
      ...this.screenshotAssignments,
      ...this.returnedScreenshotAssignments,
    ]);

    for (const [name, id] of assignments) {
      const screenshot: Buffer | undefined = this.screenshotsById.get(id);
      if (
        screenshot &&
        resultBytes + screenshot.byteLength <= MAX_TOTAL_SCREENSHOT_BYTES
      ) {
        result[name] = this.copyBytes(screenshot);
        resultBytes += screenshot.byteLength;
      }
    }

    return result;
  }

  /*
   * A screenshot of every page the script still has open, taken when it
   * has run out of time, before the run is torn down. The script was
   * stopped where it stood, so these are the only record of where that
   * was: it never took the screenshot it meant to take next, and a script
   * that keeps its screenshots in an object of its own loses every one it
   * took (SyntheticTimedOutPageScreenshot, which names them).
   *
   * Taken side by side, within `timeoutInMs` in all: a page that cannot be
   * drawn in time - its renderer busy or gone - is left out rather than
   * holding up the run's result, and the pages that could be drawn are
   * kept. Each counts against the run's screenshot limits as the script's
   * own do, and the script's come first: a screenshot that does not fit is
   * left out, and a name the script already used keeps the script's
   * screenshot.
   *
   * Only for a run that has run out of time: the screenshots the script
   * took but never assigned to `screenshots` - kept in an object of its
   * own, to return - are let go first, as the return they waited for never
   * comes. They would otherwise hold the limits against these.
   */
  public async captureTimedOutPages(data: {
    timeoutInMs: number;
  }): Promise<void> {
    this.releaseUnassignedScreenshots();

    const deadlineAtInMs: number = Date.now() + data.timeoutInMs;
    const pages: Array<Page> = this.monitoredPages().filter(
      (page: Page): boolean => {
        return !page.isClosed();
      },
    );

    const images: Array<Buffer | null> = await Promise.all(
      pages.map((page: Page): Promise<Buffer | null> => {
        return this.screenshotBefore({ page, deadlineAtInMs });
      }),
    );

    images.forEach((image: Buffer | null, index: number): void => {
      if (image) {
        this.keepScreenshot(getTimedOutPageScreenshotName(index + 1), image);
      }
    });
  }

  public async dispatch(value: unknown): Promise<PlaywrightRpcResponse> {
    let requestId: string = "invalid";
    if (
      isRecord(value) &&
      value["executionId"] === this.executionId &&
      typeof value["requestId"] === "string" &&
      value["requestId"].length >= 1 &&
      value["requestId"].length <= 200
    ) {
      requestId = value["requestId"];
    }
    let invokedCapabilityId: string | undefined;

    try {
      const request: PlaywrightRpcRequest = validateRpcRequest(
        value,
        this.executionId,
      );
      requestId = request.requestId;
      invokedCapabilityId = request.capabilityId;
      this.assertAvailable();

      this.rpcCallCount += 1;
      if (this.rpcCallCount > MAX_RPC_CALLS) {
        throw new Error("Synthetic monitor exceeded the RPC call limit.");
      }

      if (this.rpcInFlight >= MAX_RPC_IN_FLIGHT) {
        throw new Error("Synthetic monitor exceeded the concurrent RPC limit.");
      }
      this.rpcInFlight += 1;

      try {
        const result: unknown = await this.invoke(request);
        const serialized: unknown = this.serializeResult(
          result,
          0,
          request.method === "screenshot",
        );
        if (byteLengthOfJson(serialized) > MAX_RPC_RESULT_BYTES) {
          throw new Error("Sandbox RPC result exceeded the size limit.");
        }

        return {
          version: SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
          requestId,
          ok: true,
          value: serialized,
          state: this.createRuntimeState(request.capabilityId),
          ...this.takeNotes(),
        };
      } finally {
        this.rpcInFlight -= 1;
      }
    } catch (error: unknown) {
      return {
        version: SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
        requestId,
        ok: false,
        error: this.sanitizeError(error),
        state: this.createRuntimeState(invokedCapabilityId),
        ...this.takeNotes(),
      };
    }
  }

  private assertAvailable(): void {
    if (this.signal.aborted) {
      throw new Error("Synthetic monitor execution was cancelled.");
    }
  }

  private async invoke(request: PlaywrightRpcRequest): Promise<unknown> {
    const capability: CapabilityRecord | undefined = this.capabilities.get(
      request.capabilityId,
    );

    if (!capability) {
      throw new Error("Unknown or expired sandbox capability.");
    }

    if (DENIED_METHODS.has(request.method) || request.method.startsWith("_")) {
      throw new Error(
        `Playwright method '${request.method}' is not available.`,
      );
    }

    if (capability.type === "runtime") {
      return this.invokeRuntime(
        request.method,
        request.args.map((arg: unknown) => {
          return this.deserializeArgument(arg, {
            method: request.method,
            liveObjects: "none",
          });
        }),
      );
    }

    let target: HostObject = capability.value;
    let targetType: Exclude<PlaywrightCapabilityType, "runtime"> =
      capability.type;

    if (request.locatorChain && request.locatorChain.length > 0) {
      if (request.locatorChain.length > 50) {
        throw new Error("Playwright locator chain is too long.");
      }
      target = this.resolveLocatorChain(
        capability,
        request.locatorChain,
      ).target;
      targetType = "locator";
    }

    if (
      targetType === "browser-context" &&
      request.method === "newPage" &&
      this.monitoredPages().length >= MAX_BROWSER_CONTEXT_PAGES
    ) {
      throw new Error("Synthetic monitor exceeded the browser page limit.");
    }

    const accepted: MethodArguments | undefined = this.findMethod(
      PLAYWRIGHT_METHODS[targetType],
      request.method,
    );
    if (!accepted) {
      throw new Error(
        `Playwright method '${request.method}' is not available.`,
      );
    }

    // From here on, only these count: the script's own are not passed on.
    const args: unknown[] = this.buildArguments({
      type: targetType,
      method: request.method,
      accepted,
      args: request.args,
    });
    this.assertSafeMethodArguments(targetType, request.method, args);

    if (this.isEvaluationMethod(request.method)) {
      return this.invokeEvaluationMethod(target, request.method, args);
    }
    // Asked of what the script sent: a callback is refused, never left out.
    if (this.containsFunctionDescriptor(request.args)) {
      throw new Error(
        `Playwright method '${request.method}' does not accept function callbacks in synthetic monitors.`,
      );
    }

    const method: unknown = target[request.method];
    if (typeof method !== "function") {
      throw new Error(`Playwright method '${request.method}' is unavailable.`);
    }

    const navigatedFrame: Frame | null = NAVIGATION_METHODS.has(request.method)
      ? this.frameOf(target, targetType)
      : null;

    if (navigatedFrame) {
      return await this.navigateThroughEgress({
        frame: navigatedFrame,
        target,
        method: method as (...args: unknown[]) => unknown,
        args,
      });
    }

    return await Reflect.apply(
      method as (...args: unknown[]) => unknown,
      target,
      args,
    );
  }

  /*
   * A navigation, told in the egress proxy's words when the proxy is why it
   * failed (GHSA-9rx7-vwfj-whp7). The browser reports an https request the
   * proxy refused or could not carry only as a failed tunnel, and lands an
   * http one on the proxy's own 403 or 502 as though the site had answered;
   * the script is told what the axios bridge would tell it instead: "Monitor
   * target host X is not allowed: ..." or "... could not be reached.".
   *
   * Only the navigation's own request counts: the frame's document request
   * or a hop of its redirects, whose tunnel failed, matched to the tunnel
   * the proxy refused to that host and port during this call - or the
   * proxy's own answer, marked, on the response the navigation returns.
   * Any other failure - a timeout, a certificate, a subresource's refusal on
   * the same host - is reported as the browser reported it.
   */
  private async navigateThroughEgress(data: {
    frame: Frame;
    target: HostObject;
    method: (...args: unknown[]) => unknown;
    args: unknown[];
  }): Promise<unknown> {
    const page: Page = data.frame.page();
    const since: number = this.egress.getBrowserFailureSequence();
    // The frame's navigation requests whose proxy tunnel failed, in order.
    const failedTunnels: Array<string> = [];
    const onRequestFailed: (request: Request) => void = (
      request: Request,
    ): void => {
      try {
        if (
          request.isNavigationRequest() &&
          request.frame() === data.frame &&
          TUNNEL_FAILURE_PATTERN.test(request.failure()?.errorText || "")
        ) {
          failedTunnels.push(request.url());
        }
      } catch {
        // A request with no frame (a service worker's) navigates nothing.
      }
    };

    page.on("requestfailed", onRequestFailed);

    try {
      let result: unknown;

      try {
        result = await Reflect.apply(data.method, data.target, data.args);
      } catch (error: unknown) {
        for (const url of [...failedTunnels].reverse()) {
          const target: string | null = SyntheticEgressProxy.targetOfUrl(url);
          const failure: string | undefined = target
            ? this.egress.findBrowserFailure({
                afterSequence: since,
                target,
                kind: "tunnel",
              })
            : undefined;

          if (failure) {
            throw new Error(failure);
          }
        }

        throw error;
      }

      const refusal: string | undefined = this.readEgressRefusal(result, since);

      if (refusal) {
        throw new Error(refusal);
      }

      return result;
    } finally {
      page.off("requestfailed", onRequestFailed);
    }
  }

  // The frame a page or frame method navigates, or null for anything else.
  private frameOf(
    target: HostObject,
    targetType: PlaywrightCapabilityType,
  ): Frame | null {
    try {
      if (targetType === "page") {
        return (target as unknown as Page).mainFrame();
      }
      if (targetType === "frame") {
        const frame: Frame = target as unknown as Frame;
        // Reached for here, so a frame without a page is not navigated as one.
        frame.page();
        return frame;
      }
    } catch {
      // Not a Playwright page or frame: called as it is.
    }
    return null;
  }

  /*
   * The egress proxy's reason, when a navigation's response is the proxy's
   * own answer rather than the site's: it carries the proxy's marker,
   * written for the response's own host and port during this navigation
   * (readRefusalMarker). A page can read a marker and a site can echo it,
   * but not for its own response.
   */
  private readEgressRefusal(
    result: unknown,
    since: number,
  ): string | undefined {
    if (!result || typeof result !== "object") {
      return undefined;
    }

    const headers: unknown = (result as { headers?: unknown }).headers;
    const url: unknown = (result as { url?: unknown }).url;

    if (typeof headers !== "function" || typeof url !== "function") {
      return undefined;
    }

    let marker: unknown;
    let responseUrl: unknown;

    try {
      marker = (Reflect.apply(headers, result, []) as Record<string, unknown>)[
        SYNTHETIC_EGRESS_REFUSAL_HEADER
      ];
      responseUrl = Reflect.apply(url, result, []);
    } catch {
      return undefined;
    }

    return typeof marker === "string" && typeof responseUrl === "string"
      ? this.egress.readRefusalMarker({
          value: marker,
          url: responseUrl,
          afterSequence: since,
        })
      : undefined;
  }

  // A method's own entry: a script may well ask for a method named "constructor".
  private findMethod(
    methods: MethodTable | undefined,
    method: string,
  ): MethodArguments | undefined {
    return methods && Object.prototype.hasOwnProperty.call(methods, method)
      ? methods[method]
      : undefined;
  }

  /*
   * The arguments a call passes to Playwright, built from its method's entry
   * in PlaywrightMethodArguments: no more of them than the method has, and
   * of the options only the ones listed there, whatever else the script
   * sent.
   */
  private buildArguments(data: {
    type: PlaywrightCapabilityType | LocatorChainType;
    method: string;
    accepted: MethodArguments;
    args: unknown[];
  }): unknown[] {
    const { type, method, accepted } = data;
    const count: number = accepted.positional.length;
    const built: unknown[] = data.args
      .slice(0, count)
      .map((arg: unknown, index: number) => {
        return this.deserializeArgument(arg, {
          method,
          liveObjects: accepted.positional[index] || "none",
        });
      });

    const rest: unknown[] = data.args.slice(count);
    const options: unknown = this.isOptionsObject(rest[0])
      ? rest.shift()
      : undefined;

    if (
      ONE_VALUE_METHODS.has(method) &&
      rest.some((arg: unknown) => {
        return arg !== undefined && !isRecord(arg);
      })
    ) {
      // As Playwright says it: the function would never see the second value.
      throw new Error(
        "Too many arguments. If you need to pass more than 1 argument to the function wrap them in an object.",
      );
    }

    if (isRecord(options)) {
      const kept: Record<string, unknown> = this.keepListedOptions({
        callee: `${type}.${method}()`,
        method,
        listed: accepted.options,
        options,
      });
      if (Object.keys(kept).length > 0) {
        built.push(kept);
      }
    }

    return built;
  }

  /*
   * An option that is not listed is refused when Playwright has it and a
   * script may not use it. Any other name Playwright does not know either,
   * and ignores: so does this, as scripts that work have such names, and the
   * run's log says so.
   */
  private keepListedOptions(data: {
    callee: string;
    method: string;
    listed: ReadonlyArray<string>;
    options: Record<string, unknown>;
  }): Record<string, unknown> {
    const kept: Record<string, unknown> = Object.create(null) as Record<
      string,
      unknown
    >;

    for (const [name, value] of Object.entries(data.options)) {
      if (data.listed.includes(name)) {
        kept[name] = this.deserializeArgument(value, {
          method: data.method,
          liveObjects: LOCATOR_OPTIONS.has(name) ? "locators" : "none",
        });
        continue;
      }

      const refusal: ((method: string) => string) | undefined =
        WITHHELD_OPTIONS.get(name);
      if (value === undefined || (refusal && value === false)) {
        // Named, but not asked for.
        continue;
      }
      if (refusal) {
        throw new Error(refusal(data.method));
      }
      this.noteIgnoredOption(data.callee, name);
    }

    return kept;
  }

  // A plain object of the script's own, not a descriptor of the sandbox's.
  private isOptionsObject(value: unknown): value is Record<string, unknown> {
    return (
      isRecord(value) &&
      !Object.keys(value).some((key: string) => {
        return key.startsWith("__oneuptime");
      })
    );
  }

  private noteIgnoredOption(callee: string, name: string): void {
    const note: string = `${callee} has no option '${name.substring(0, MAX_IGNORED_OPTION_NAME_LENGTH)}' in Playwright, so it was ignored.`;
    if (
      this.ignoredOptionNotes.size >= MAX_IGNORED_OPTION_NOTES ||
      this.ignoredOptionNotes.has(note)
    ) {
      return;
    }
    this.ignoredOptionNotes.add(note);
    this.unsentNotes.push(note);
  }

  private takeNotes(): { notes?: string[] } {
    return this.unsentNotes.length > 0
      ? { notes: this.unsentNotes.splice(0) }
      : {};
  }

  private resolveLocatorChain(
    root: CapabilityRecord,
    chain: LocatorChainStep[],
  ): { target: HostObject; type: PlaywrightCapabilityType | LocatorChainType } {
    let target: HostObject = root.value;
    let type: PlaywrightCapabilityType | LocatorChainType = root.type;

    for (const step of chain) {
      const accepted: MethodArguments | undefined =
        isRecord(step) &&
        typeof step.method === "string" &&
        Array.isArray(step.args)
          ? this.findMethod(
              LOCATOR_CHAIN_METHODS[type as LocatorChainType],
              step.method,
            )
          : undefined;
      if (!accepted) {
        throw new Error("Invalid Playwright locator chain operation.");
      }

      const method: unknown = target[step.method];
      if (typeof method !== "function") {
        throw new Error("Playwright locator chain operation is unavailable.");
      }

      const next: unknown = Reflect.apply(
        method as (...methodArgs: unknown[]) => unknown,
        target,
        this.buildArguments({
          type,
          method: step.method,
          accepted,
          args: step.args,
        }),
      );

      if (!next || typeof next !== "object") {
        throw new Error("Playwright locator chain returned an invalid value.");
      }

      target = next as HostObject;
      // A frame locator's first(), last() and nth() are frame locators too.
      type =
        step.method === "frameLocator" ||
        (type === "frame-locator" &&
          ["first", "last", "nth"].includes(step.method))
          ? "frame-locator"
          : "locator";
    }

    return { target, type };
  }

  private assertSafeMethodArguments(
    targetType: PlaywrightCapabilityType,
    method: string,
    args: unknown[],
  ): void {
    if (method === "waitForEvent") {
      const eventName: unknown = args[0];
      const allowedEvents: ReadonlySet<string> = new Set([
        "dialog",
        "domcontentloaded",
        "load",
        "popup",
        "request",
        "requestfailed",
        "requestfinished",
        "response",
      ]);
      if (typeof eventName !== "string" || !allowedEvents.has(eventName)) {
        throw new Error("This Playwright event is not available.");
      }
    }

    if (
      ["addScriptTag", "addStyleTag"].includes(method) &&
      isRecord(args[0]) &&
      args[0]["url"] !== undefined &&
      (typeof args[0]["url"] !== "string" ||
        !HTTP_URL_PATTERN.test(args[0]["url"]))
    ) {
      throw new Error(`Playwright method '${method}' requires an HTTP(S) URL.`);
    }

    if (
      method === "screenshot" &&
      isRecord(args[0]) &&
      args[0]["clip"] !== undefined
    ) {
      this.assertSafeViewport(args[0]["clip"], "screenshot clip");
    }

    if (
      method === "addInitScript" &&
      isRecord(args[0]) &&
      args[0]["path"] !== undefined
    ) {
      throw new Error(
        "Playwright method 'addInitScript' cannot use host paths.",
      );
    }

    if (method === "setInputFiles" || method === "setFiles") {
      const files: unknown =
        method === "setInputFiles" && ["page", "frame"].includes(targetType)
          ? args[1]
          : args[0];
      this.assertFilePayloads(files);
    }

    if (["goto"].includes(method)) {
      const url: unknown = args[0];
      if (typeof url !== "string" || !HTTP_URL_PATTERN.test(url)) {
        throw new Error(
          "Synthetic monitor navigation requires an HTTP(S) URL.",
        );
      }
    }

    if (method === "setViewportSize") {
      if (args.length !== 1) {
        throw new Error("Playwright viewport requires exactly one argument.");
      }
      this.assertSafeViewport(args[0], "viewport");
    }

    if (method === "grantPermissions") {
      if (
        args.length < 1 ||
        args.length > 2 ||
        !Array.isArray(args[0]) ||
        args[0].length > 2 ||
        !args[0].every((permission: unknown) => {
          return permission === "geolocation" || permission === "notifications";
        })
      ) {
        throw new Error(
          "Synthetic monitors can grant only geolocation and notification permissions.",
        );
      }
      if (
        isRecord(args[1]) &&
        args[1]["origin"] !== undefined &&
        (typeof args[1]["origin"] !== "string" ||
          !HTTP_URL_PATTERN.test(args[1]["origin"]))
      ) {
        throw new Error(
          "Synthetic monitor permission origin must use HTTP(S).",
        );
      }
    }
  }

  private assertSafeViewport(value: unknown, label: string): void {
    if (
      !isRecord(value) ||
      !Number.isSafeInteger(value["width"]) ||
      !Number.isSafeInteger(value["height"]) ||
      Number(value["width"]) <= 0 ||
      Number(value["height"]) <= 0 ||
      Number(value["width"]) > MAX_VIEWPORT_DIMENSION ||
      Number(value["height"]) > MAX_VIEWPORT_DIMENSION ||
      Number(value["width"]) * Number(value["height"]) > MAX_VIEWPORT_PIXELS
    ) {
      throw new Error(`Synthetic monitor ${label} is too large.`);
    }
  }

  private assertFilePayloads(files: unknown): void {
    const values: unknown[] = Array.isArray(files) ? files : [files];
    for (const value of values) {
      if (typeof value === "string") {
        throw new Error("Synthetic monitors cannot read host file paths.");
      }
      if (!isRecord(value)) {
        throw new Error("Synthetic monitor file payload is invalid.");
      }
      if (
        typeof value["name"] !== "string" ||
        typeof value["mimeType"] !== "string" ||
        !(
          Buffer.isBuffer(value["buffer"]) ||
          value["buffer"] instanceof Uint8Array
        )
      ) {
        throw new Error("Synthetic monitor file payload is invalid.");
      }
    }
  }

  private isEvaluationMethod(method: string): boolean {
    return [
      "$eval",
      "$$eval",
      "addInitScript",
      "evaluate",
      "evaluateAll",
      "evaluateHandle",
      "waitForFunction",
    ].includes(method);
  }

  private async invokeEvaluationMethod(
    target: HostObject,
    methodName: string,
    args: unknown[],
  ): Promise<unknown> {
    const method: unknown = target[methodName];
    if (typeof method !== "function") {
      throw new Error(`Playwright method '${methodName}' is unavailable.`);
    }

    const functionIndex: number = ["$eval", "$$eval"].includes(methodName)
      ? 1
      : 0;
    const candidate: unknown = args[functionIndex];

    if (!isFunctionDescriptor(candidate)) {
      if (typeof candidate === "string") {
        return await Reflect.apply(
          method as (...methodArgs: unknown[]) => unknown,
          target,
          args,
        );
      }
      throw new Error(
        `Playwright method '${methodName}' requires a function or expression string.`,
      );
    }

    if (candidate.source.length > 200_000) {
      throw new Error("Playwright evaluation function is too large.");
    }

    if (methodName === "addInitScript") {
      const argument: unknown = args[1];
      const content: string = `(${candidate.source})(${JSON.stringify(argument)});`;
      return await Reflect.apply(
        method as (...methodArgs: unknown[]) => unknown,
        target,
        [{ content }],
      );
    }

    const trustedPageFunction: (
      first: unknown,
      payload?: { source: string; argument: unknown },
    ) => unknown = (
      first: unknown,
      payload?: { source: string; argument: unknown },
    ): unknown => {
      const data: { source: string; argument: unknown } =
        payload || (first as { source: string; argument: unknown });
      const evaluated: unknown = (0, eval)(`(${data.source})`);
      if (typeof evaluated !== "function") {
        throw new Error("Evaluation source did not produce a function.");
      }
      if (payload) {
        return (evaluated as (element: unknown, arg: unknown) => unknown)(
          first,
          data.argument,
        );
      }
      return (evaluated as (arg: unknown) => unknown)(data.argument);
    };

    const argument: unknown = args[functionIndex + 1];
    const payload: { source: string; argument: unknown } = {
      source: candidate.source,
      argument,
    };

    const prefix: unknown[] = args.slice(0, functionIndex);
    const suffix: unknown[] = args.slice(functionIndex + 2);
    const playrightArgs: unknown[] = [
      ...prefix,
      trustedPageFunction,
      payload,
      ...suffix,
    ];

    return await Reflect.apply(
      method as (...methodArgs: unknown[]) => unknown,
      target,
      playrightArgs,
    );
  }

  private async invokeRuntime(
    method: string,
    args: unknown[],
  ): Promise<unknown> {
    if (!RUNTIME_METHODS.has(method)) {
      throw new Error(`Runtime method '${method}' is not available.`);
    }

    switch (method) {
      case "ready":
        if (!this.hasReportedRuntimeReady) {
          this.hasReportedRuntimeReady = true;
          this.onRuntimeReady();
        }
        return undefined;
      case "log":
        this.captureLog(args[0]);
        return undefined;
      case "captureMetric":
        this.captureMetric(args[0]);
        return undefined;
      case "assignScreenshot":
        this.assignScreenshot(args[0], args[1]);
        return undefined;
      case "axiosRequest":
        return this.executeAxiosRequest(args[0]);
      case "cryptoOperation":
        return this.executeCryptoOperation(args[0], args.slice(1));
      case "getTotpCode":
        // A fresh code, never one about to expire; the seed stays here.
        return await this.totpCodes.getCode(args[0]);
    }

    throw new Error(`Runtime method '${method}' is not available.`);
  }

  private captureLog(value: unknown): void {
    if (this.logMessages.length >= MAX_SANDBOX_LOG_MESSAGES) {
      return;
    }
    const message: string = typeof value === "string" ? value : String(value);
    const bytes: number = Buffer.byteLength(message, "utf8");
    if (this.totalLogBytes + bytes > MAX_SANDBOX_LOG_BYTES) {
      return;
    }
    this.totalLogBytes += bytes;
    this.logMessages.push(message);
  }

  private captureMetric(value: unknown): void {
    if (
      this.capturedMetrics.length >= MAX_SANDBOX_METRICS ||
      !isRecord(value)
    ) {
      return;
    }
    const name: unknown = value["name"];
    const metricValue: unknown = value["value"];
    if (
      typeof name !== "string" ||
      name.length === 0 ||
      typeof metricValue !== "number" ||
      !Number.isFinite(metricValue)
    ) {
      return;
    }

    const metric: SandboxMetric = {
      name: name.substring(0, 200),
      value: metricValue,
    };
    const attributes: unknown = value["attributes"];
    if (isRecord(attributes)) {
      const safeAttributes: Record<string, string> = {};
      for (const [key, attribute] of Object.entries(attributes).slice(0, 50)) {
        if (
          typeof attribute === "string" ||
          typeof attribute === "number" ||
          typeof attribute === "boolean"
        ) {
          safeAttributes[key.substring(0, 200)] = String(attribute).substring(
            0,
            1_000,
          );
        }
      }
      if (Object.keys(safeAttributes).length > 0) {
        metric.attributes = safeAttributes;
      }
    }
    this.capturedMetrics.push(metric);
  }

  private assignScreenshot(name: unknown, descriptor: unknown): void {
    if (typeof name !== "string" || !isScreenshotDescriptor(descriptor)) {
      return;
    }
    if (!this.screenshotsById.has(descriptor.id)) {
      return;
    }
    const sanitizedName: string = this.sanitizeScreenshotName(name);
    if (
      !this.hasScreenshotAssignmentCapacity(
        sanitizedName,
        descriptor.id,
        "side-channel",
      )
    ) {
      return;
    }
    this.screenshotAssignments.set(sanitizedName, descriptor.id);
  }

  private hasScreenshotAssignmentCapacity(
    name: string,
    id: string,
    target: "returned" | "side-channel",
  ): boolean {
    const sideChannel: Map<string, string> = new Map(
      this.screenshotAssignments,
    );
    const returned: Map<string, string> = new Map(
      this.returnedScreenshotAssignments,
    );
    (target === "returned" ? returned : sideChannel).set(name, id);

    const combined: Map<string, string> = new Map([
      ...sideChannel,
      ...returned,
    ]);
    if (combined.size > MAX_SCREENSHOTS) {
      return false;
    }

    let bytes: number = 0;
    for (const screenshotId of combined.values()) {
      bytes += this.screenshotsById.get(screenshotId)?.byteLength || 0;
      if (bytes > MAX_TOTAL_SCREENSHOT_BYTES) {
        return false;
      }
    }
    return true;
  }

  private sanitizeScreenshotName(name: string): string {
    const normalized: string = name.trim().substring(0, 200);
    return normalized || "screenshot";
  }

  private async executeAxiosRequest(value: unknown): Promise<unknown> {
    if (!isRecord(value)) {
      throw new Error("Axios request is invalid.");
    }

    const method: unknown = value["method"];
    const url: unknown = value["url"];
    if (
      typeof method !== "string" ||
      !["delete", "get", "head", "options", "patch", "post", "put"].includes(
        method.toLowerCase(),
      ) ||
      typeof url !== "string" ||
      url.length > 8_192 ||
      !HTTP_URL_PATTERN.test(url)
    ) {
      throw new Error("Axios request requires an HTTP(S) URL and method.");
    }

    const bridgeRequest: AxiosBridgeRequest = {
      method: method.toLowerCase(),
      url,
    };
    if (value["data"] !== undefined) {
      bridgeRequest.data = value["data"];
    }
    if (isRecord(value["config"])) {
      bridgeRequest.config = value["config"];
    }

    const requestedConfig: Record<string, unknown> = bridgeRequest.config || {};
    const requestedResponseType: unknown = requestedConfig["responseType"];
    const rawMaxRedirects: number = Number(
      requestedConfig["maxRedirects"] ?? 5,
    );
    const maxRedirects: number = Number.isFinite(rawMaxRedirects)
      ? Math.min(Math.max(Math.trunc(rawMaxRedirects), 0), 5)
      : 5;
    const rawTimeout: number = Number(requestedConfig["timeout"] ?? 30_000);
    const timeout: number = Number.isFinite(rawTimeout)
      ? Math.min(Math.max(rawTimeout, 1), 30_000)
      : 30_000;
    const config: AxiosRequestConfig = {
      method: bridgeRequest.method,
      url: bridgeRequest.url,
      signal: this.signal,
      maxBodyLength: 1_000_000,
      maxContentLength: MAX_RPC_RESULT_BYTES,
      maxRedirects,
      responseType:
        requestedResponseType === "arraybuffer"
          ? "arraybuffer"
          : requestedResponseType === "text"
            ? "text"
            : "json",
      timeout,
    };

    if (bridgeRequest.data !== undefined) {
      config.data = bridgeRequest.data;
    }
    if (isRecord(requestedConfig["headers"])) {
      /*
       * A proxy's own headers are the egress proxy's to send: one from the
       * script would only be read as the request's own sign-in there.
       */
      const headers: Record<string, unknown> = Object.create(null) as Record<
        string,
        unknown
      >;
      for (const [name, value] of Object.entries(requestedConfig["headers"])) {
        if (!PROXY_HEADER_PATTERN.test(name)) {
          headers[name] = value;
        }
      }
      config.headers = headers as NonNullable<AxiosRequestConfig["headers"]>;
    }
    if (isRecord(requestedConfig["params"])) {
      config.params = requestedConfig["params"];
    }
    if (
      isRecord(requestedConfig["auth"]) &&
      typeof requestedConfig["auth"]["username"] === "string" &&
      typeof requestedConfig["auth"]["password"] === "string"
    ) {
      config.auth = {
        username: requestedConfig["auth"]["username"],
        password: requestedConfig["auth"]["password"],
      };
    }

    /*
     * Through the check's egress proxy, never directly (GHSA-9rx7-vwfj-whp7):
     * it asks the egress guard about the host of this request and of every
     * redirect axios follows, connects only to an address it approved, and
     * goes through the operator's outbound proxy itself, with the proxy's
     * real user name and password (#10442). axios's own proxy is off, so the
     * environment's proxy settings cannot route around it.
     */
    const agents: SyntheticEgressRequestAgents =
      this.egress.createRequestAgents();
    config.proxy = false;
    config.httpAgent = agents.httpAgent;
    config.httpsAgent = agents.httpsAgent;
    /*
     * Every request axios makes - the first, and each redirect it follows -
     * is counted, so what comes back can be checked against what the egress
     * proxy carried (assertSentThroughEgress).
     */
    let requestsMade: number = 1;
    config.beforeRedirect = (): void => {
      requestsMade += 1;
    };

    try {
      let response: AxiosResponse;

      try {
        response = await axios.request(config);
      } catch (error: unknown) {
        /*
         * A refusal, or a host the egress proxy could not reach, is the
         * script's error - as a refused or unreachable host always was -
         * never the proxy's own answer dressed up as the target's.
         */
        this.throwEgressFailure(agents);

        if (axios.isAxiosError(error) && error.response) {
          this.assertSentThroughEgress(agents, requestsMade);
          return {
            __oneuptimeAxiosError: true,
            data: error.response.data,
            headers: this.copyHeaders(error.response.headers),
            message: error.message,
            status: error.response.status,
            statusText: error.response.statusText,
          };
        }
        throw error;
      }

      this.throwEgressFailure(agents);
      this.assertSentThroughEgress(agents, requestsMade);

      return {
        data: response.data,
        headers: this.copyHeaders(response.headers),
        status: response.status,
        statusText: response.statusText,
      };
    } finally {
      agents.release();
    }
  }

  private throwEgressFailure(agents: SyntheticEgressRequestAgents): void {
    const failure: string | undefined = agents.takeFailure();

    if (failure) {
      throw new Error(failure);
    }
  }

  /*
   * Fails closed: a response is handed to the script only when the egress
   * proxy carried every request axios made for it. Should a Node, axios or
   * agent change ever send a request - or one redirect hop - around the
   * proxy, its answer is withheld here rather than read back from wherever
   * it went.
   */
  private assertSentThroughEgress(
    agents: SyntheticEgressRequestAgents,
    requestsMade: number,
  ): void {
    if (agents.requestsSeen() < requestsMade) {
      throw new Error(
        "The probe did not hand back this request's response: the request did not go through the probe's egress checks.",
      );
    }
  }

  private copyHeaders(value: unknown): Record<string, unknown> {
    const result: Record<string, unknown> = {};
    if (value && typeof value === "object") {
      for (const key of Object.keys(value as Record<string, unknown>)) {
        result[key] = (value as Record<string, unknown>)[key];
      }
    }
    return result;
  }

  private executeCryptoOperation(operation: unknown, args: unknown[]): unknown {
    if (typeof operation !== "string") {
      throw new Error("Crypto operation is invalid.");
    }
    const strings: string[] = args.map((arg: unknown) => {
      const value: string = String(arg ?? "");
      if (Buffer.byteLength(value, "utf8") > 1_000_000) {
        throw new Error("Crypto input exceeded the size limit.");
      }
      return value;
    });

    switch (operation) {
      case "hash": {
        const [algorithm, data, encoding] = strings;
        return crypto
          .createHash(algorithm || "sha256")
          .update(data || "")
          .digest((encoding || "hex") as crypto.BinaryToTextEncoding);
      }
      case "hmac": {
        const [algorithm, key, data, encoding] = strings;
        return crypto
          .createHmac(algorithm || "sha256", key || "")
          .update(data || "")
          .digest((encoding || "hex") as crypto.BinaryToTextEncoding);
      }
      case "randomBytes": {
        const size: number = Math.min(
          Math.max(Number.parseInt(strings[0] || "0", 10), 0),
          1_000_000,
        );
        return {
          __oneuptimeBinary: true,
          base64: crypto.randomBytes(size).toString("base64"),
        } satisfies BinaryDescriptor;
      }
      case "randomInt": {
        const min: number = Number.parseInt(strings[0] || "0", 10);
        const max: number = Number.parseInt(strings[1] || "0", 10);
        return crypto.randomInt(min, max);
      }
      case "randomUUID":
        return crypto.randomUUID();
      default:
        throw new Error("Crypto operation is not available.");
    }
  }

  private deserializeArgument(
    value: unknown,
    place: ArgumentPlace,
    depth: number = 0,
  ): unknown {
    if (depth > 30) {
      throw new Error("Sandbox argument nesting is too deep.");
    }
    if (
      value === null ||
      value === undefined ||
      typeof value === "string" ||
      typeof value === "number" ||
      typeof value === "boolean"
    ) {
      return value;
    }
    if (isFunctionDescriptor(value)) {
      return value;
    }
    if (isRegExpDescriptor(value)) {
      if (
        value.source.length > 10_000 ||
        value.flags.length > 10 ||
        !REGEXP_FLAGS_PATTERN.test(value.flags)
      ) {
        throw new Error("Sandbox regular expression is invalid.");
      }
      try {
        return new RegExp(value.source, value.flags);
      } catch {
        throw new Error("Sandbox regular expression is invalid.");
      }
    }
    if (isBinaryDescriptor(value)) {
      const buffer: Buffer = Buffer.from(value.base64, "base64");
      if (buffer.byteLength > MAX_RPC_REQUEST_BYTES) {
        throw new Error("Sandbox binary argument exceeded the size limit.");
      }
      return buffer;
    }
    if (isBigIntDescriptor(value)) {
      try {
        return BigInt(value.value);
      } catch {
        throw new Error("Sandbox bigint argument is invalid.");
      }
    }
    if (isCapabilityDescriptor(value) || isLocatorDescriptor(value)) {
      return this.resolveLiveObject(value, place);
    }

    const plainData: ArgumentPlace = { ...place, liveObjects: "none" };

    if (isMapDescriptor(value)) {
      return new Map<unknown, unknown>(
        value.entries.map((entry: [unknown, unknown]) => {
          return [
            this.deserializeArgument(entry[0], plainData, depth + 1),
            this.deserializeArgument(entry[1], plainData, depth + 1),
          ];
        }),
      );
    }
    if (Array.isArray(value)) {
      // Only a page function's value holds handles deeper than in a list.
      const items: ArgumentPlace =
        depth === 0 || place.liveObjects === "handles" ? place : plainData;
      return value.map((item: unknown) => {
        return this.deserializeArgument(item, items, depth + 1);
      });
    }
    if (isRecord(value)) {
      const result: Record<string, unknown> = Object.create(null) as Record<
        string,
        unknown
      >;
      const properties: ArgumentPlace =
        place.liveObjects === "handles" ? place : plainData;
      for (const [key, item] of Object.entries(value)) {
        if (["__proto__", "constructor", "prototype"].includes(key)) {
          throw new Error("Sandbox argument contains a forbidden property.");
        }
        result[key] = this.deserializeArgument(item, properties, depth + 1);
      }
      return result;
    }
    throw new Error("Sandbox argument type is not supported.");
  }

  /*
   * The Playwright object a descriptor stands for, where the argument may
   * hold one. Anywhere else the script gets an error: Playwright would read
   * the object's own fields there, and hand what they lead to - the
   * connection to its server among them - to the page.
   */
  private resolveLiveObject(
    descriptor: CapabilityDescriptor | LocatorDescriptor,
    place: ArgumentPlace,
  ): HostObject {
    const root: CapabilityRecord | undefined = this.capabilities.get(
      isCapabilityDescriptor(descriptor)
        ? descriptor.id
        : descriptor.rootCapabilityId,
    );
    if (
      !root ||
      (isCapabilityDescriptor(descriptor) && root.type !== descriptor.type)
    ) {
      throw new Error("Sandbox supplied an invalid capability.");
    }

    const {
      target,
      type,
    }: {
      target: HostObject;
      type: PlaywrightCapabilityType | LocatorChainType;
    } = this.resolveLocatorChain(
      root,
      isCapabilityDescriptor(descriptor) ? [] : descriptor.chain,
    );
    if (!LIVE_OBJECT_TYPES[place.liveObjects].includes(type)) {
      throw new Error(
        `'${place.method}' was given a Playwright object (${type}) where it does not take one.`,
      );
    }
    return target;
  }

  private serializeResult(
    value: unknown,
    depth: number = 0,
    binaryAsScreenshot: boolean = false,
  ): unknown {
    if (depth > 30) {
      throw new Error("Playwright result nesting is too deep.");
    }
    if (
      value === null ||
      value === undefined ||
      typeof value === "string" ||
      typeof value === "number" ||
      typeof value === "boolean"
    ) {
      return value;
    }
    if (typeof value === "bigint") {
      return {
        __oneuptimeBigInt: true,
        value: value.toString(),
      } satisfies BigIntDescriptor;
    }
    if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
      const buffer: Buffer = this.copyBytes(value);
      if (binaryAsScreenshot && depth === 0) {
        return this.registerScreenshot(buffer);
      }
      return {
        __oneuptimeBinary: true,
        base64: buffer.toString("base64"),
      } satisfies BinaryDescriptor;
    }
    if (Array.isArray(value)) {
      return value.map((item: unknown) => {
        return this.serializeResult(item, depth + 1, false);
      });
    }
    if (value instanceof Date) {
      return value.toISOString();
    }
    if (value instanceof RegExp) {
      return {
        __oneuptimeRegExp: true,
        source: value.source,
        flags: value.flags,
      } satisfies RegExpDescriptor;
    }
    if (value instanceof Map) {
      if (value.size > 1_000) {
        throw new Error("Playwright map result exceeded the entry limit.");
      }
      const entries: [unknown, unknown][] = [];
      for (const [key, entryValue] of value.entries()) {
        entries.push([
          this.serializeResult(key, depth + 1, false),
          this.serializeResult(entryValue, depth + 1, false),
        ]);
      }
      return {
        __oneuptimeMap: true,
        entries,
      } satisfies MapDescriptor;
    }
    if (value && typeof value === "object") {
      const capabilityType: PlaywrightCapabilityType | null =
        this.inferCapabilityType(value as HostObject);
      if (
        capabilityType === "page" &&
        this.isInternalPage(value as unknown as Page)
      ) {
        /*
         * A runtime page reached through another path -- page.opener() of a
         * popup that an abandoned bootstrap page opened, say -- is withheld
         * the same way pages() withholds it. null is what opener() returns
         * when there is no opener, so the tenant cannot tell the difference.
         */
        return null;
      }
      if (capabilityType) {
        return this.registerCapability(value as HostObject, capabilityType);
      }

      const result: Record<string, unknown> = {};
      for (const [key, item] of Object.entries(
        value as Record<string, unknown>,
      )) {
        if (["__proto__", "constructor", "prototype"].includes(key)) {
          continue;
        }
        result[key] = this.serializeResult(item, depth + 1, false);
      }
      return result;
    }
    throw new Error(
      "Playwright returned a value that cannot cross the sandbox.",
    );
  }

  private inferCapabilityType(
    value: HostObject,
  ): PlaywrightCapabilityType | null {
    const prototype: HostObject | null = Object.getPrototypeOf(
      value,
    ) as HostObject | null;
    const constructorValue: unknown = prototype
      ? (prototype as Record<string, unknown>)["constructor"]
      : undefined;
    const name: string =
      typeof constructorValue === "function" ? constructorValue.name : "";

    const names: Record<string, PlaywrightCapabilityType> = {
      BrowserContext: "browser-context",
      _BrowserContext: "browser-context",
      Dialog: "dialog",
      _Dialog: "dialog",
      ElementHandle: "element-handle",
      _ElementHandle: "element-handle",
      FileChooser: "file-chooser",
      _FileChooser: "file-chooser",
      Frame: "frame",
      _Frame: "frame",
      JSHandle: "js-handle",
      _JSHandle: "js-handle",
      Keyboard: "keyboard",
      _Keyboard: "keyboard",
      Locator: "locator",
      _Locator: "locator",
      Mouse: "mouse",
      _Mouse: "mouse",
      Page: "page",
      _Page: "page",
      Request: "request",
      _Request: "request",
      Response: "response",
      _Response: "response",
      Touchscreen: "touchscreen",
      _Touchscreen: "touchscreen",
    };

    return names[name] || null;
  }

  private registerScreenshot(buffer: Buffer): ScreenshotDescriptor {
    if (buffer.byteLength > MAX_SCREENSHOT_BYTES) {
      throw new Error("Screenshot exceeded the per-image size limit.");
    }
    if (this.screenshotsById.size >= MAX_SCREENSHOTS) {
      throw new Error("Synthetic monitor exceeded the screenshot count limit.");
    }
    if (
      this.totalScreenshotBytes + buffer.byteLength >
      MAX_TOTAL_SCREENSHOT_BYTES
    ) {
      throw new Error("Synthetic monitor exceeded the screenshot byte limit.");
    }

    const id: string = crypto.randomUUID();
    this.screenshotsById.set(id, this.copyBytes(buffer));
    this.totalScreenshotBytes += buffer.byteLength;
    return {
      __oneuptimeScreenshot: true,
      id,
      byteLength: buffer.byteLength,
    };
  }

  /*
   * The page's screenshot, or null when it cannot be taken before the
   * deadline. Playwright's own timeout bounds the screenshot; the race
   * bounds it too, for a page whose browser never answers at all. A
   * screenshot still pending then is left to the browser's teardown.
   */
  private async screenshotBefore(data: {
    page: Page;
    deadlineAtInMs: number;
  }): Promise<Buffer | null> {
    const remainingInMs: number = data.deadlineAtInMs - Date.now();
    if (remainingInMs <= 0) {
      return null;
    }

    let timer: NodeJS.Timeout | undefined;
    const screenshot: Promise<Buffer> = data.page.screenshot({
      timeout: remainingInMs,
    });
    void screenshot.catch((): void => {
      // Its failure after the deadline, if it comes, is no one's.
    });

    try {
      return await Promise.race([
        screenshot,
        new Promise<null>((resolve: (value: null) => void): void => {
          timer = setTimeout((): void => {
            resolve(null);
          }, remainingInMs);
          timer.unref?.();
        }),
      ]);
    } catch {
      // A page that closed or crashed as it was drawn has nothing to show.
      return null;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  /*
   * Keeps a screenshot the runtime took for itself under `name`, within
   * the run's screenshot limits, as a script's own screenshot is kept. A
   * name the script already used keeps the script's screenshot, and this
   * one is kept under the name with " (2)" after it, as two screenshots
   * whose names would read the same are kept apart elsewhere.
   */
  private keepScreenshot(name: string, image: Buffer): void {
    let descriptor: ScreenshotDescriptor;
    try {
      descriptor = this.registerScreenshot(image);
    } catch {
      // Past the run's screenshot limits, which the script's own filled.
      return;
    }

    const unusedName: string = this.getUnusedScreenshotName(name);
    if (
      !this.hasScreenshotAssignmentCapacity(
        unusedName,
        descriptor.id,
        "side-channel",
      )
    ) {
      this.forgetScreenshot(descriptor.id);
      return;
    }

    this.screenshotAssignments.set(unusedName, descriptor.id);
  }

  private getUnusedScreenshotName(name: string): string {
    const isUsed: (candidate: string) => boolean = (
      candidate: string,
    ): boolean => {
      return (
        this.screenshotAssignments.has(candidate) ||
        this.returnedScreenshotAssignments.has(candidate)
      );
    };

    let candidate: string = name;
    for (let copy: number = 2; isUsed(candidate); copy++) {
      candidate = `${name} (${copy})`;
    }
    return candidate;
  }

  // Lets go of every screenshot no name refers to.
  private releaseUnassignedScreenshots(): void {
    const assigned: Set<string> = new Set<string>([
      ...this.screenshotAssignments.values(),
      ...this.returnedScreenshotAssignments.values(),
    ]);

    for (const id of Array.from(this.screenshotsById.keys())) {
      if (!assigned.has(id)) {
        this.forgetScreenshot(id);
      }
    }
  }

  private forgetScreenshot(id: string): void {
    const screenshot: Buffer | undefined = this.screenshotsById.get(id);
    if (screenshot) {
      this.screenshotsById.delete(id);
      this.totalScreenshotBytes -= screenshot.byteLength;
    }
  }

  private registerCapability(
    value: HostObject,
    type: PlaywrightCapabilityType,
  ): CapabilityDescriptor {
    const existing: string | undefined = this.capabilityIds.get(value);
    if (existing) {
      return this.describeCapability(existing);
    }

    if (this.capabilities.size >= 1_000) {
      throw new Error("Synthetic monitor exceeded the capability limit.");
    }

    const id: string = crypto.randomUUID();
    this.capabilities.set(id, { id, type, value });
    this.capabilityIds.set(value, id);
    return this.describeCapability(id);
  }

  private describeCapability(id: string): CapabilityDescriptor {
    const capability: CapabilityRecord | undefined = this.capabilities.get(id);
    if (!capability) {
      throw new Error("Capability no longer exists.");
    }
    return {
      __oneuptimeCapability: true,
      id,
      type: capability.type,
      snapshot: this.snapshotCapability(capability),
    };
  }

  private snapshotCapability(
    capability: CapabilityRecord,
  ): Record<string, unknown> {
    const value: HostObject = capability.value;
    try {
      switch (capability.type) {
        case "page": {
          const page: Page = value as unknown as Page;
          const keyboard: CapabilityDescriptor = this.registerCapability(
            page.keyboard as unknown as HostObject,
            "keyboard",
          );
          const mouse: CapabilityDescriptor = this.registerCapability(
            page.mouse as unknown as HostObject,
            "mouse",
          );
          const touchscreen: CapabilityDescriptor = this.registerCapability(
            page.touchscreen as unknown as HostObject,
            "touchscreen",
          );
          return {
            context: this.contextCapability,
            isClosed: page.isClosed(),
            keyboard,
            mouse,
            touchscreen,
            url: page.url(),
            viewportSize: page.viewportSize(),
          };
        }
        case "browser-context":
          return {
            pages: this.monitoredPages().map((page: Page) => {
              return this.registerCapability(
                page as unknown as HostObject,
                "page",
              );
            }),
          };
        case "response":
          return this.snapshotResponse(value);
        case "request":
          return this.snapshotRequest(value);
        case "dialog":
          return this.callSnapshotMethods(value, [
            "defaultValue",
            "message",
            "type",
          ]);
        case "file-chooser":
          return {
            isMultiple: this.callSync(value, "isMultiple"),
            page: this.serializeResult(this.callSync(value, "page")),
          };
        case "frame":
          return this.callSnapshotMethods(value, ["name", "url"]);
        default:
          return {};
      }
    } catch {
      return {};
    }
  }

  private snapshotResponse(value: HostObject): Record<string, unknown> {
    const snapshot: Record<string, unknown> = this.callSnapshotMethods(value, [
      "allHeaders",
      "headers",
      "headersArray",
      "ok",
      "status",
      "statusText",
      "url",
    ]);
    const request: unknown = this.callSync(value, "request");
    if (request && typeof request === "object") {
      snapshot["request"] = this.registerCapability(
        request as HostObject,
        "request",
      );
    }
    return snapshot;
  }

  private snapshotRequest(value: HostObject): Record<string, unknown> {
    return this.callSnapshotMethods(value, [
      "allHeaders",
      "failure",
      "frame",
      "headers",
      "headersArray",
      "isNavigationRequest",
      "method",
      "postData",
      "postDataJSON",
      "redirectedFrom",
      "resourceType",
      "url",
    ]);
  }

  private callSnapshotMethods(
    value: HostObject,
    methods: string[],
  ): Record<string, unknown> {
    const snapshot: Record<string, unknown> = {};
    for (const method of methods) {
      try {
        const result: unknown = this.callSync(value, method);
        if (!(result instanceof Promise)) {
          snapshot[method] = this.serializeResult(result);
        }
      } catch {
        // Snapshot fields are optional compatibility data.
      }
    }
    return snapshot;
  }

  private callSync(value: HostObject, methodName: string): unknown {
    const method: unknown = value[methodName];
    if (typeof method !== "function") {
      return undefined;
    }
    return Reflect.apply(method as () => unknown, value, []);
  }

  private createRuntimeState(
    invokedCapabilityId?: string | undefined,
  ): RuntimeStateSnapshot {
    const pages: CapabilityDescriptor[] = this.monitoredPages()
      .slice(0, MAX_BROWSER_CONTEXT_PAGES)
      .map((page: Page) => {
        return this.registerCapability(page as unknown as HostObject, "page");
      });
    const liveCapabilityIds: Set<string> = new Set(
      pages.map((descriptor: CapabilityDescriptor) => {
        return descriptor.id;
      }),
    );
    const invokedCapability: CapabilityRecord | undefined = invokedCapabilityId
      ? this.capabilities.get(invokedCapabilityId)
      : undefined;

    return {
      pages,
      ...(invokedCapability && !liveCapabilityIds.has(invokedCapability.id)
        ? { invokedCapability: this.describeCapability(invokedCapability.id) }
        : {}),
    };
  }

  private monitoredPages(): Page[] {
    return this.browserContext.pages().filter((page: Page) => {
      return !this.isInternalPage(page);
    });
  }

  private isInternalPage(page: Page): boolean {
    return page === this.controllerPage || this.internalPages.has(page);
  }

  private sanitizeError(error: unknown): string {
    const message: string =
      error instanceof Error ? error.message : String(error || "Unknown error");
    return message.replace(/[\r\n\t]+/g, " ").substring(0, 2_000);
  }

  private containsFunctionDescriptor(
    value: unknown,
    depth: number = 0,
  ): boolean {
    if (depth > 30) {
      return true;
    }
    if (isFunctionDescriptor(value)) {
      return true;
    }
    if (Array.isArray(value)) {
      return value.some((item: unknown) => {
        return this.containsFunctionDescriptor(item, depth + 1);
      });
    }
    if (isRecord(value)) {
      return Object.values(value).some((item: unknown) => {
        return this.containsFunctionDescriptor(item, depth + 1);
      });
    }
    return false;
  }

  private copyBytes(value: Uint8Array): Buffer {
    const result: Buffer = Buffer.alloc(value.byteLength);
    result.set(value);
    return result;
  }
}

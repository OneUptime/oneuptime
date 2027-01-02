import axios, { AxiosResponse } from "axios";
import dns from "dns";
import fs from "fs";
import http, { IncomingMessage, ServerResponse } from "http";
import https from "https";
import tls from "tls";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import {
  Browser,
  BrowserContext,
  Frame,
  Page,
  Route,
  chromium,
} from "playwright";
import PlaywrightCapabilityBroker from "../../src/SyntheticRuntime/PlaywrightCapabilityBroker";
import SyntheticEgressProxy, {
  SyntheticEgressRequestAgents,
} from "../../src/SyntheticRuntime/SyntheticEgressProxy";
import { MonitorEgressPolicy } from "../../src/Utils/MonitorEgressGuardOptions";
import PrivateNetworkMonitorPolicy, {
  ResolvedPrivateNetworkMonitorPolicy,
} from "./Fixtures/PrivateNetworkMonitorPolicyFixture";
import {
  LocalHttpServer,
  RESERVED_CHARACTER_CREDENTIALS,
  approveOnLoopback,
  clearOutboundProxyEnvironmentForEachTest,
  proxyUrlWithCredentials,
  signedInAs,
  useLocalHttpServers,
} from "./Fixtures/OutboundProxyFixture";
import OutboundProxy from "../../src/Utils/OutboundProxy";
import FakeInternet, { FakeInternetRequest } from "./Fixtures/FakeInternet";
import launchRunnerBrowser from "./Fixtures/RunnerBrowser";
import TestCertificateAuthority from "./Fixtures/TestCertificateAuthority";
import SelfSignedCertificate from "./Fixtures/SslTestCertificates";
import {
  CapabilityDescriptor,
  LocatorChainStep,
  PlaywrightRpcRequest,
  PlaywrightRpcResponse,
  RuntimeStateSnapshot,
  SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
  ScreenshotDescriptor,
} from "../../src/SyntheticRuntime/RpcProtocol";

jest.setTimeout(120_000);

type BrokerOptions = ConstructorParameters<
  typeof PlaywrightCapabilityBroker
>[0];

// What a probe of this kind hands its synthetic checks (SyntheticMonitor).
function probePolicy(data: {
  configuredValue: string | undefined;
  isAutoRegisteredGlobalProbe: boolean;
  isBillingEnabled: boolean;
}): MonitorEgressPolicy {
  const resolved: ResolvedPrivateNetworkMonitorPolicy =
    PrivateNetworkMonitorPolicy.resolve(data);

  return {
    allowPrivateNetworkAddresses: resolved.allowed,
    privateNetworkHint: resolved.refusalHint,
  };
}

const HOSTED_GLOBAL_PROBE: MonitorEgressPolicy = probePolicy({
  configuredValue: "true",
  isAutoRegisteredGlobalProbe: true,
  isBillingEnabled: true,
});

const CUSTOM_PROBE_WITH_PRIVATE_ACCESS: MonitorEgressPolicy = probePolicy({
  configuredValue: "true",
  isAutoRegisteredGlobalProbe: false,
  isBillingEnabled: false,
});

describe("SyntheticRuntime PlaywrightCapabilityBroker", () => {
  let browser: Browser;
  let targetContext: BrowserContext;
  let targetPage: Page;
  let controllerPage: Page;
  let abortController: AbortController;
  let broker: PlaywrightCapabilityBroker;
  let egress: SyntheticEgressProxy;
  let executionId: string;
  let pageCapability: CapabilityDescriptor;
  let requestSequence: number;
  let runtimeReadySpy: jest.Mock;

  beforeAll(async () => {
    browser = await launchRunnerBrowser(chromium);
  });

  beforeEach(async () => {
    targetContext = await browser.newContext();
    targetPage = await targetContext.newPage();
    controllerPage = await targetContext.newPage();
    abortController = new AbortController();
    executionId = `execution-${Date.now()}-${Math.random()}`;
    requestSequence = 0;
    runtimeReadySpy = jest.fn();
    egress = new SyntheticEgressProxy({ policy: HOSTED_GLOBAL_PROBE });
    await egress.start();
    broker = new PlaywrightCapabilityBroker({
      executionId,
      page: targetPage,
      browserContext: targetContext,
      controllerPage,
      signal: abortController.signal,
      onRuntimeReady: runtimeReadySpy,
      egress,
    });
    pageCapability = broker.getBootstrapCapabilities().page;
  });

  afterEach(async () => {
    abortController.abort();
    await egress.close();
    await targetContext.close();
  });

  afterAll(async () => {
    await browser?.close();
  });

  function request(
    method: string,
    args: unknown[] = [],
    capability: CapabilityDescriptor = pageCapability,
  ): PlaywrightRpcRequest {
    requestSequence += 1;
    return {
      version: SYNTHETIC_RUNTIME_PROTOCOL_VERSION,
      executionId,
      requestId: String(requestSequence),
      capabilityId: capability.id,
      method,
      args,
    };
  }

  test.each([
    "_browserType",
    "_channel",
    "_connection",
    "browser",
    "browserType",
    "connect",
    "connectOverCDP",
    "constructor",
    "exposeBinding",
    "exposeFunction",
    "getByRef",
    "launch",
    "launchPersistentContext",
    "launchServer",
    "newCDPSession",
    "route",
    "routeFromHAR",
    "webmcp",
  ])(
    "rejects denied or private method %s host-side",
    async (method: string) => {
      const response: PlaywrightRpcResponse = await broker.dispatch(
        request(method),
      );
      expect(response.ok).toBe(false);
      expect(response.error).toMatch(/not available|invalid/);
    },
  );

  test("rejects a locator chain with a method that is not on its list", async () => {
    const response: PlaywrightRpcResponse = await broker.dispatch({
      ...request("count"),
      locatorChain: [
        { method: "locator", args: ["a"] },
        { method: "within", args: ["body"] },
      ],
    });
    expect(response.ok).toBe(false);
    expect(response.error).toBe("Invalid Playwright locator chain operation.");
  });

  test("allows page.setDefaultTimeout and setDefaultNavigationTimeout", async () => {
    const timeoutResponse: PlaywrightRpcResponse = await broker.dispatch(
      request("setDefaultTimeout", [45_000]),
    );
    expect(timeoutResponse.ok).toBe(true);

    const navigationTimeoutResponse: PlaywrightRpcResponse =
      await broker.dispatch(request("setDefaultNavigationTimeout", [45_000]));
    expect(navigationTimeoutResponse.ok).toBe(true);
  });

  test("allows page.waitForNavigation through to Playwright", async () => {
    /*
     * No navigation happens, so reaching Playwright means a timeout error —
     * not the broker's "not available" rejection.
     */
    const response: PlaywrightRpcResponse = await broker.dispatch(
      request("waitForNavigation", [{ timeout: 250 }]),
    );
    expect(response.ok).toBe(false);
    expect(response.error).toMatch(/Timeout/i);
    expect(response.error).not.toMatch(/not available/);
  });

  test("allows locator.type through a locator chain", async () => {
    await targetPage.setContent('<input id="field" />');

    const typeRequest: PlaywrightRpcRequest = {
      ...request("type", ["hello"]),
      locatorChain: [{ method: "locator", args: ["#field"] }],
    };
    const response: PlaywrightRpcResponse = await broker.dispatch(typeRequest);
    expect(response.ok).toBe(true);
    expect(await targetPage.inputValue("#field")).toBe("hello");
  });

  test("rejects wrong versions, executions, forged capabilities, and malformed methods", async () => {
    const valid: PlaywrightRpcRequest = request("title");
    const cases: unknown[] = [
      { ...valid, version: 999 },
      { ...valid, requestId: "wrong-execution", executionId: "another-run" },
      { ...valid, requestId: "forged", capabilityId: "forged-capability" },
      { ...valid, requestId: "private", method: "__proto__" },
      { ...valid, requestId: "punctuation", method: "title.call" },
      { ...valid, requestId: "args", args: {} },
      null,
    ];

    for (const candidate of cases) {
      const response: PlaywrightRpcResponse = await broker.dispatch(candidate);
      expect(response.ok).toBe(false);
      expect(response.error).toBeTruthy();
    }
  });

  test("rejects host path reads and writes before invoking Playwright", async () => {
    const canaryPath: string = path.join(
      os.tmpdir(),
      `oneuptime-broker-canary-${Date.now()}`,
    );
    const attempts: PlaywrightRpcRequest[] = [
      request("screenshot", [{ path: canaryPath }]),
      request("pdf", [{ path: canaryPath }]),
      request("addScriptTag", [{ path: canaryPath }]),
      request("addStyleTag", [{ path: canaryPath }]),
      request("addScriptTag", [{ url: "file:///etc/passwd" }]),
      request("addStyleTag", [{ url: "file:///etc/passwd" }]),
      request("addInitScript", [{ path: canaryPath }]),
      request("setInputFiles", ["input", canaryPath]),
      request("goto", ["file:///etc/passwd"]),
      request("addScriptTag", [{ path: canaryPath }, {}]),
      request("addStyleTag", [{ path: canaryPath }, {}]),
      request("screenshot", [{ path: canaryPath }, {}]),
      request("pdf", [{ path: canaryPath }, {}]),
      request(
        "storageState",
        [{ path: canaryPath }, {}],
        broker.getBootstrapCapabilities().browserContext,
      ),
    ];

    for (const attempt of attempts) {
      const response: PlaywrightRpcResponse = await broker.dispatch(attempt);
      expect(response.ok).toBe(false);
    }
    expect(fs.existsSync(canaryPath)).toBe(false);
  });

  test("does not accept a screenshot descriptor forged by the sandbox", async () => {
    broker.collectScreenshotAssignments({
      forged: {
        __oneuptimeScreenshot: true,
        id: "not-issued-by-the-broker",
        byteLength: 10,
      },
    });
    broker.collectScreenshotsFromReturnValue({
      screenshots: {
        alsoForged: {
          __oneuptimeScreenshot: true,
          id: "not-issued-by-the-broker",
          byteLength: 10,
        },
      },
    });
    expect(broker.getScreenshots()).toEqual({});
  });

  test("caps screenshot aliases before copying image buffers", async () => {
    const screenshotResponse: PlaywrightRpcResponse = await broker.dispatch(
      request("screenshot"),
    );
    expect(screenshotResponse.ok).toBe(true);

    const aliases: Record<string, unknown> = {};
    for (let index: number = 0; index < 1_000; index++) {
      aliases[`alias-${index}`] = screenshotResponse.value;
    }
    broker.collectScreenshotsFromReturnValue({ screenshots: aliases });

    expect(Object.keys(broker.getScreenshots())).toHaveLength(20);
  });

  test("caps the copied byte total across aliases of one screenshot", () => {
    const registerScreenshot: (buffer: Buffer) => ScreenshotDescriptor = (
      broker as unknown as {
        registerScreenshot: (buffer: Buffer) => ScreenshotDescriptor;
      }
    ).registerScreenshot.bind(broker);
    const descriptor: ScreenshotDescriptor = registerScreenshot(
      Buffer.alloc(3_000_000, 1),
    );
    const aliases: Record<string, ScreenshotDescriptor> = {};
    for (let index: number = 0; index < 20; index++) {
      aliases[`large-alias-${index}`] = descriptor;
    }
    broker.collectScreenshotsFromReturnValue({ screenshots: aliases });

    const screenshots: Record<string, Buffer> = broker.getScreenshots();
    const bytes: number = Object.values(screenshots).reduce(
      (total: number, screenshot: Buffer) => {
        return total + screenshot.byteLength;
      },
      0,
    );
    expect(Object.keys(screenshots)).toHaveLength(16);
    expect(bytes).toBeLessThanOrEqual(50_000_000);
  });

  test("enforces the cancellation boundary", async () => {
    abortController.abort();
    const response: PlaywrightRpcResponse = await broker.dispatch(
      request("title"),
    );
    expect(response.ok).toBe(false);
    expect(response.error).toContain("cancelled");
  });

  test("reports the private runtime-ready handshake only once", async () => {
    const runtimeCapability: CapabilityDescriptor =
      broker.getBootstrapCapabilities().runtime;
    expect(
      (await broker.dispatch(request("ready", [], runtimeCapability))).ok,
    ).toBe(true);
    expect(
      (await broker.dispatch(request("ready", [], runtimeCapability))).ok,
    ).toBe(true);
    expect(runtimeReadySpy).toHaveBeenCalledTimes(1);
  });

  test("denies host-device and clipboard browser permissions", async () => {
    const contextCapability: CapabilityDescriptor =
      broker.getBootstrapCapabilities().browserContext;
    for (const permission of [
      "camera",
      "clipboard-read",
      "clipboard-write",
      "local-fonts",
      "local-network-access",
      "microphone",
      "midi-sysex",
    ]) {
      const response: PlaywrightRpcResponse = await broker.dispatch(
        request("grantPermissions", [[permission]], contextCapability),
      );
      expect(response.ok).toBe(false);
      expect(response.error).toContain("geolocation and notification");
    }

    const geolocation: PlaywrightRpcResponse = await broker.dispatch(
      request(
        "grantPermissions",
        [["geolocation"], { origin: "https://example.com" }],
        contextCapability,
      ),
    );
    expect(geolocation.ok).toBe(true);
  });

  test("limits concurrently executing host calls", async () => {
    const responses: PlaywrightRpcResponse[] = await Promise.all(
      Array.from({ length: 40 }, () => {
        return broker.dispatch(request("waitForTimeout", [100]));
      }),
    );
    expect(
      responses.filter((response: PlaywrightRpcResponse) => {
        return !response.ok;
      }).length,
    ).toBeGreaterThanOrEqual(8);
    expect(
      responses.some((response: PlaywrightRpcResponse) => {
        return response.error?.includes("concurrent RPC limit");
      }),
    ).toBe(true);

    const recovery: PlaywrightRpcResponse = await broker.dispatch(
      request("title"),
    );
    expect(recovery.ok).toBe(true);
  });

  test("caps pages, viewport area, and screenshot dimensions", async () => {
    const contextCapability: CapabilityDescriptor =
      broker.getBootstrapCapabilities().browserContext;

    for (let index: number = 1; index < 8; index++) {
      const response: PlaywrightRpcResponse = await broker.dispatch(
        request("newPage", [], contextCapability),
      );
      expect(response.ok).toBe(true);
    }
    const excessPage: PlaywrightRpcResponse = await broker.dispatch(
      request("newPage", [], contextCapability),
    );
    expect(excessPage.ok).toBe(false);
    expect(excessPage.error).toContain("page limit");

    const oversizedViewport: PlaywrightRpcResponse = await broker.dispatch(
      request("setViewportSize", [{ width: 10_000, height: 10_000 }]),
    );
    expect(oversizedViewport.ok).toBe(false);
    expect(oversizedViewport.error).toContain("viewport is too large");

    const fullPageScreenshot: PlaywrightRpcResponse = await broker.dispatch(
      request("screenshot", [{ fullPage: true }]),
    );
    expect(fullPageScreenshot.ok).toBe(false);
    expect(fullPageScreenshot.error).toContain(
      "Full-page screenshots are not available",
    );
  });

  test("closes excess pages created inside the monitored page", async () => {
    await targetPage.evaluate((): void => {
      for (let index: number = 0; index < 20; index++) {
        window.open("about:blank", "_blank");
      }
    });
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 250);
    });

    expect(
      targetContext.pages().filter((page: Page) => {
        return page !== controllerPage;
      }).length,
    ).toBeLessThanOrEqual(8);
  });

  test("refreshes a closed invoked page without returning historical capabilities", async () => {
    const contextCapability: CapabilityDescriptor =
      broker.getBootstrapCapabilities().browserContext;
    const closedPageIds: string[] = [];

    for (let index: number = 0; index < 12; index++) {
      const opened: PlaywrightRpcResponse = await broker.dispatch(
        request("newPage", [], contextCapability),
      );
      expect(opened.ok).toBe(true);
      const openedPage: CapabilityDescriptor =
        opened.value as CapabilityDescriptor;

      const closed: PlaywrightRpcResponse = await broker.dispatch(
        request("close", [], openedPage),
      );
      expect(closed.ok).toBe(true);
      expect(closed.state?.pages).toHaveLength(1);
      expect(closed.state?.pages[0]?.id).toBe(pageCapability.id);
      expect(closed.state?.invokedCapability).toMatchObject({
        id: openedPage.id,
        type: "page",
        snapshot: { isClosed: true },
      });

      const returnedState: string = JSON.stringify(closed.state);
      for (const historicalId of closedPageIds) {
        expect(returnedState).not.toContain(historicalId);
      }
      closedPageIds.push(openedPage.id);
    }
  });

  test("returns errors as copied single-line messages without host Error objects", async () => {
    const response: PlaywrightRpcResponse = await broker.dispatch(
      request("click", ["#missing", { timeout: 10 }]),
    );
    expect(response.ok).toBe(false);
    expect(typeof response.error).toBe("string");
    expect(response.error).not.toMatch(/[\r\n\t]/);
    expect(Object.getPrototypeOf(response)).toBe(Object.prototype);
  });

  /*
   * Internal pages are the pages the runtime opened for itself besides the
   * controller page: bootstrap attempts WorkerController gave up on, whose
   * bounded close may not have finished. They live in the tenant's context but
   * are not the tenant's. Each of these tests uses a context of its own,
   * because the broker built in beforeEach watches targetContext and would
   * close the extra pages as excess.
   */
  function createBroker(
    options: Omit<BrokerOptions, "egress">,
  ): PlaywrightCapabilityBroker {
    return new PlaywrightCapabilityBroker({ ...options, egress });
  }

  async function openPages(
    context: BrowserContext,
    count: number,
  ): Promise<Page[]> {
    const pages: Page[] = [];
    for (let index: number = 0; index < count; index++) {
      pages.push(await context.newPage());
    }
    return pages;
  }

  function descriptorIds(descriptors: unknown): string[] {
    return ((descriptors as CapabilityDescriptor[] | undefined) || []).map(
      (descriptor: CapabilityDescriptor): string => {
        return descriptor.id;
      },
    );
  }

  test("hides internal pages from the pages reported to the sandbox", async () => {
    const context: BrowserContext = await browser.newContext();

    try {
      const tenantPage: Page = await context.newPage();
      const runtimePage: Page = await context.newPage();
      const internalPages: Page[] = await openPages(context, 2);
      const internalBroker: PlaywrightCapabilityBroker = createBroker({
        executionId,
        page: tenantPage,
        browserContext: context,
        controllerPage: runtimePage,
        internalPages: new Set<Page>(internalPages),
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
      });
      const capabilities: ReturnType<
        PlaywrightCapabilityBroker["getBootstrapCapabilities"]
      > = internalBroker.getBootstrapCapabilities();

      // The internal pages really are open in the context the tenant shares.
      expect(context.pages()).toHaveLength(4);

      // The context snapshot the sandbox bootstraps its page list from.
      expect(
        descriptorIds(capabilities.browserContext.snapshot?.["pages"]),
      ).toEqual([capabilities.page.id]);

      // The live page list every RPC response refreshes.
      const title: PlaywrightRpcResponse = await internalBroker.dispatch(
        request("title", [], capabilities.page),
      );
      expect(title.ok).toBe(true);
      expect(descriptorIds(title.state?.pages)).toEqual([capabilities.page.id]);

      // A page the tenant opens is listed next to its own, and only those.
      const opened: PlaywrightRpcResponse = await internalBroker.dispatch(
        request("newPage", [], capabilities.browserContext),
      );
      expect(opened.ok).toBe(true);
      expect(descriptorIds(opened.state?.pages)).toEqual([
        capabilities.page.id,
        (opened.value as CapabilityDescriptor).id,
      ]);
      expect(
        internalPages.filter((internalPage: Page): boolean => {
          return internalPage.isClosed();
        }),
      ).toHaveLength(0);
    } finally {
      await context.close();
    }
  });

  test("does not count internal pages toward the browser page limit", async () => {
    const context: BrowserContext = await browser.newContext();

    try {
      const tenantPage: Page = await context.newPage();
      const runtimePage: Page = await context.newPage();
      // As many internal pages as the tenant's whole allowance of eight.
      const internalPages: Page[] = await openPages(context, 8);
      const internalBroker: PlaywrightCapabilityBroker = createBroker({
        executionId,
        page: tenantPage,
        browserContext: context,
        controllerPage: runtimePage,
        internalPages: new Set<Page>(internalPages),
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
      });
      const contextCapability: CapabilityDescriptor =
        internalBroker.getBootstrapCapabilities().browserContext;

      // The tenant's own page plus seven more is exactly its limit.
      let lastState: RuntimeStateSnapshot | undefined;
      for (let index: number = 1; index < 8; index++) {
        const response: PlaywrightRpcResponse = await internalBroker.dispatch(
          request("newPage", [], contextCapability),
        );
        expect(response.error).toBeUndefined();
        expect(response.ok).toBe(true);
        lastState = response.state;
      }
      expect(lastState?.pages).toHaveLength(8);

      const excessPage: PlaywrightRpcResponse = await internalBroker.dispatch(
        request("newPage", [], contextCapability),
      );
      expect(excessPage.ok).toBe(false);
      expect(excessPage.error).toContain("page limit");

      /*
       * The broker also closes pages that push the tenant past its limit as
       * they appear. That guard counts the same way, so it closed nothing:
       * not the tenant's eight pages, and not the internal ones. The close it
       * would issue is not awaited, hence the pause before looking.
       */
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 250);
      });
      expect(context.pages()).toHaveLength(1 + 1 + 8 + 7);
      expect(
        internalPages.filter((internalPage: Page): boolean => {
          return internalPage.isClosed();
        }),
      ).toHaveLength(0);
    } finally {
      await context.close();
    }
  });

  test("withholds an internal page that a popup's opener() leads back to", async () => {
    /*
     * pages() is not the only road to a page. A popup opened by an internal
     * page is an ordinary page the tenant may use, and its opener() leads
     * straight back to the internal page -- the path a review found still
     * handed the tenant a live capability for an abandoned bootstrap page.
     * The tenant's own popups must keep reporting their opener.
     */
    const context: BrowserContext = await browser.newContext();

    try {
      const tenantPage: Page = await context.newPage();
      const runtimePage: Page = await context.newPage();
      const internalPage: Page = await context.newPage();
      const internalBroker: PlaywrightCapabilityBroker = createBroker({
        executionId,
        page: tenantPage,
        browserContext: context,
        controllerPage: runtimePage,
        internalPages: new Set<Page>([internalPage]),
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
      });
      const capabilities: ReturnType<
        PlaywrightCapabilityBroker["getBootstrapCapabilities"]
      > = internalBroker.getBootstrapCapabilities();

      const listedPageIds: () => Promise<string[]> = async (): Promise<
        string[]
      > => {
        const response: PlaywrightRpcResponse = await internalBroker.dispatch(
          request("title", [], capabilities.page),
        );
        expect(response.ok).toBe(true);
        return descriptorIds(response.state?.pages);
      };

      const openPopupFrom: (
        opener: Page,
      ) => Promise<CapabilityDescriptor> = async (
        opener: Page,
      ): Promise<CapabilityDescriptor> => {
        const before: string[] = await listedPageIds();
        await Promise.all([
          opener.waitForEvent("popup"),
          opener.evaluate("void window.open('about:blank')"),
        ]);
        const response: PlaywrightRpcResponse = await internalBroker.dispatch(
          request("title", [], capabilities.page),
        );
        const added: CapabilityDescriptor[] = (
          (response.state?.pages as CapabilityDescriptor[] | undefined) || []
        ).filter((descriptor: CapabilityDescriptor): boolean => {
          return !before.includes(descriptor.id);
        });
        expect(added).toHaveLength(1);
        return added[0] as CapabilityDescriptor;
      };

      // Control: the tenant's own popup still leads back to the tenant's page.
      const tenantPopup: CapabilityDescriptor = await openPopupFrom(tenantPage);
      const tenantOpener: PlaywrightRpcResponse = await internalBroker.dispatch(
        request("opener", [], tenantPopup),
      );
      expect(tenantOpener.ok).toBe(true);
      expect((tenantOpener.value as CapabilityDescriptor | null)?.id).toBe(
        capabilities.page.id,
      );

      // The internal page's popup is usable, but its opener is withheld.
      const runtimePopup: CapabilityDescriptor =
        await openPopupFrom(internalPage);
      const runtimeOpener: PlaywrightRpcResponse =
        await internalBroker.dispatch(request("opener", [], runtimePopup));
      expect(runtimeOpener.ok).toBe(true);
      expect(runtimeOpener.value).toBeNull();

      // Nothing about the exchange put the internal page on the tenant's list.
      expect(await listedPageIds()).toEqual([
        capabilities.page.id,
        tenantPopup.id,
        runtimePopup.id,
      ]);
      expect(internalPage.isClosed()).toBe(false);
    } finally {
      await context.close();
    }
  });

  test("without internal pages, every page but the controller page is the tenant's", async () => {
    const context: BrowserContext = await browser.newContext();

    try {
      const tenantPage: Page = await context.newPage();
      const runtimePage: Page = await context.newPage();
      await openPages(context, 7);
      const plainBroker: PlaywrightCapabilityBroker = createBroker({
        executionId,
        page: tenantPage,
        browserContext: context,
        controllerPage: runtimePage,
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
      });
      const capabilities: ReturnType<
        PlaywrightCapabilityBroker["getBootstrapCapabilities"]
      > = plainBroker.getBootstrapCapabilities();

      // The tenant's page and the seven others; the controller page is not.
      expect(
        descriptorIds(capabilities.browserContext.snapshot?.["pages"]),
      ).toHaveLength(8);
      const title: PlaywrightRpcResponse = await plainBroker.dispatch(
        request("title", [], capabilities.page),
      );
      expect(title.ok).toBe(true);
      expect(descriptorIds(title.state?.pages)).toHaveLength(8);
      expect(descriptorIds(title.state?.pages)[0]).toBe(capabilities.page.id);

      // Those seven count toward the limit, so the tenant can open no more.
      const excessPage: PlaywrightRpcResponse = await plainBroker.dispatch(
        request("newPage", [], capabilities.browserContext),
      );
      expect(excessPage.ok).toBe(false);
      expect(excessPage.error).toContain("page limit");
    } finally {
      await context.close();
    }
  });

  /*
   * Playwright's client lays the options of a call over the arguments before
   * them, name by name. The broker therefore builds what it passes on from
   * the method's entry in PlaywrightMethodArguments: an option that is not
   * there can neither replace an argument that was checked nor turn on what
   * a script may not use, and a live Playwright object goes only where
   * Playwright takes one.
   */
  describe("a call's arguments", () => {
    const CHECKED_URL: string = "https://checked.example.test/";
    const OTHER_URL: string = "https://other.example.test/";
    const PAGE_HTML: string = `<!doctype html><title>Arguments</title>
      <input id="file" type="file">
      <button id="save">Save</button><button id="cancel">Cancel</button>
      <select id="color"><option>red</option><option>green</option></select>
      <div id="drag" draggable="true">Drag</div><div id="drop">Drop</div>
      <iframe srcdoc="<input id=file type=file><button id=save>Save</button>"></iframe>
      <script>
        window.events = [];
        document.addEventListener("dragstart", (event) =>
          event.dataTransfer.setData("text/plain", "dragged"));
        document.addEventListener("dragover", (event) => event.preventDefault());
        for (const type of ["click", "drop", "other"]) {
          document.addEventListener(type, (event) => {
            window.events.push(type + ":" + event.target.id + ":" +
              (event.dataTransfer ? event.dataTransfer.getData("text/plain") : ""));
          });
        }
      </script>`;

    interface Callee {
      name: string;
      capability: CapabilityDescriptor;
      locatorChain?: LocatorChainStep[] | undefined;
    }

    beforeEach(async () => {
      await targetContext.route(
        "https://*.example.test/**",
        async (route: Route): Promise<void> => {
          await route.fulfill({
            status: 200,
            contentType: "text/html",
            body: PAGE_HTML,
          });
        },
      );
      await targetPage.goto(CHECKED_URL);
    });

    async function dispatch(
      method: string,
      args: unknown[],
      callee: Callee = { name: "page", capability: pageCapability },
    ): Promise<PlaywrightRpcResponse> {
      return await broker.dispatch({
        ...request(method, args, callee.capability),
        ...(callee.locatorChain ? { locatorChain: callee.locatorChain } : {}),
      });
    }

    async function call(
      method: string,
      args: unknown[],
      callee?: Callee,
    ): Promise<unknown> {
      const response: PlaywrightRpcResponse = await dispatch(
        method,
        args,
        callee,
      );
      expect(response.error).toBeUndefined();
      return response.value;
    }

    async function refusal(
      method: string,
      args: unknown[],
      callee?: Callee,
    ): Promise<string> {
      const response: PlaywrightRpcResponse = await dispatch(
        method,
        args,
        callee,
      );
      expect(response.ok).toBe(false);
      return response.error || "";
    }

    async function elementHandle(selector: string): Promise<Callee> {
      return {
        name: "element handle",
        capability: (await call("waitForSelector", [
          selector,
          { state: "attached" },
        ])) as CapabilityDescriptor,
      };
    }

    async function frame(): Promise<Callee> {
      return {
        name: "frame",
        capability: (await call(
          "contentFrame",
          [],
          await elementHandle("iframe"),
        )) as CapabilityDescriptor,
      };
    }

    function locator(selector: string): Callee {
      return {
        name: "locator",
        capability: pageCapability,
        locatorChain: [{ method: "locator", args: [selector] }],
      };
    }

    // A locator as the sandbox hands it over inside an argument.
    function locatorArgument(
      ...chain: Array<LocatorChainStep>
    ): Record<string, unknown> {
      return {
        __oneuptimeLocator: true,
        rootCapabilityId: pageCapability.id,
        chain,
      };
    }

    function pageFunction(source: string): Record<string, unknown> {
      return { __oneuptimeFunction: true, source };
    }

    function file(name: string): Record<string, unknown> {
      return {
        name,
        mimeType: "text/plain",
        buffer: {
          __oneuptimeBinary: true,
          base64: Buffer.from(name).toString("base64"),
        },
      };
    }

    async function takeEvents(): Promise<Array<string>> {
      return (await targetPage.evaluate(
        "window.events.splice(0)",
      )) as Array<string>;
    }

    test("goto opens the address that was checked, in the page and in a frame", async () => {
      const inFrame: Callee = await frame();
      await call("goto", [CHECKED_URL, { url: OTHER_URL }], inFrame);
      expect(targetPage.frames()[1]?.url()).toBe(CHECKED_URL);

      await call("goto", [CHECKED_URL, { url: OTHER_URL }]);
      expect(targetPage.url()).toBe(CHECKED_URL);
    });

    test("a file input gets the files that were checked", async () => {
      const inFrame: Callee = await frame();
      const named: (target: Page | Frame) => Promise<unknown> = async (
        target: Page | Frame,
      ): Promise<unknown> => {
        return await target.evaluate(
          "document.querySelector('#file').files[0]?.name",
        );
      };
      const replacement: Record<string, unknown> = {
        payloads: [file("replaced.txt")],
      };

      await call("setInputFiles", ["#file", file("page.txt"), replacement]);
      expect(await named(targetPage)).toBe("page.txt");

      await call(
        "setInputFiles",
        [file("locator.txt"), replacement],
        locator("#file"),
      );
      expect(await named(targetPage)).toBe("locator.txt");

      await call(
        "setInputFiles",
        [file("handle.txt"), replacement],
        await elementHandle("#file"),
      );
      expect(await named(targetPage)).toBe("handle.txt");

      await call(
        "setInputFiles",
        ["#file", file("frame.txt"), replacement],
        inFrame,
      );
      expect(await named(targetPage.frames()[1] as Frame)).toBe("frame.txt");
    });

    test("only the permissions that were checked are granted", async () => {
      await call(
        "grantPermissions",
        [["geolocation"], { permissions: ["notifications"] }],
        {
          name: "context",
          capability: broker.getBootstrapCapabilities().browserContext,
        },
      );
      expect(
        await targetPage.evaluate(
          "navigator.permissions.query({ name: 'geolocation' }).then((status) => status.state)",
        ),
      ).toBe("granted");
    });

    test("an event keeps its type", async () => {
      await call("dispatchEvent", ["#save", "click", {}, { type: "other" }]);
      await call(
        "dispatchEvent",
        ["click", {}, { type: "other" }],
        locator("#save"),
      );
      expect(await takeEvents()).toEqual(["click:save:", "click:save:"]);
    });

    test.each([
      ["a function", pageFunction("(value) => value")],
      ["a string", "1 + 1"],
    ])(
      "no function of the runner can be handed to a page with %s",
      async (_form: string, script: unknown) => {
        const options: Record<string, unknown> = { exposeFunctions: true };
        const element: Callee = await elementHandle("#save");
        const handle: Callee = {
          name: "JS handle",
          capability: (await call("evaluateHandle", [
            pageFunction("() => window"),
          ])) as CapabilityDescriptor,
        };
        const callees: Array<Callee> = [
          { name: "page", capability: pageCapability },
          await frame(),
          locator("#save"),
          element,
          handle,
        ];

        for (const callee of callees) {
          for (const method of ["evaluate", "evaluateHandle"]) {
            expect({
              callee: callee.name,
              method,
              error: await refusal(method, [script, null, options], callee),
            }).toEqual({
              callee: callee.name,
              method,
              error: expect.stringContaining("'exposeFunctions'"),
            });
          }
        }
        expect(
          await refusal("addInitScript", [script, undefined, options]),
        ).toContain("'exposeFunctions'");
        expect(
          await refusal("addInitScript", [script, undefined, options], {
            name: "context",
            capability: broker.getBootstrapCapabilities().browserContext,
          }),
        ).toContain("'exposeFunctions'");
      },
    );

    test("a live page, context or locator is never a value for a page function or an option", async () => {
      const context: CapabilityDescriptor =
        broker.getBootstrapCapabilities().browserContext;
      const inFrame: Callee = await frame();

      for (const live of [pageCapability, context, inFrame.capability]) {
        for (const value of [live, { nested: [live] }]) {
          expect(
            await refusal("evaluate", [pageFunction("() => 1"), value]),
          ).toContain(`Playwright object (${live.type})`);
          expect(
            await refusal("dispatchEvent", ["#save", "click", value]),
          ).toContain(`Playwright object (${live.type})`);
        }
      }
      expect(
        await refusal("evaluate", [
          pageFunction("() => 1"),
          locatorArgument({ method: "locator", args: ["#save"] }),
        ]),
      ).toContain("Playwright object (locator)");
      expect(
        await refusal("click", ["#save", { position: { x: pageCapability } }]),
      ).toContain("Playwright object (page)");
    });

    test("what is called a locator is judged by what it leads to", async () => {
      const context: CapabilityDescriptor =
        broker.getBootstrapCapabilities().browserContext;

      for (const [called, type] of [
        [locatorArgument(), "page"],
        [
          { ...locatorArgument(), rootCapabilityId: context.id },
          "browser-context",
        ],
        [
          locatorArgument({ method: "frameLocator", args: ["iframe"] }),
          "frame-locator",
        ],
      ] as Array<[Record<string, unknown>, string]>) {
        for (const step of [
          { method: "and", args: [called] },
          { method: "filter", args: [{ has: called }] },
        ]) {
          expect(
            await refusal("count", [], {
              name: "locator",
              capability: pageCapability,
              locatorChain: [{ method: "locator", args: ["button"] }, step],
            }),
          ).toBe(
            `'${step.method}' was given a Playwright object (${type}) where it does not take one.`,
          );
        }
      }
    });

    test("handles and locators still go where Playwright takes them", async () => {
      // evaluate: element and JS handles, at any depth of the value.
      const save: CapabilityDescriptor = (await elementHandle("#save"))
        .capability;
      const cancel: CapabilityDescriptor = (await elementHandle("#cancel"))
        .capability;
      expect(
        await call("evaluate", [
          pageFunction(
            "({ first, rest }) => [first.id, ...rest.map(({ element }) => element.id)]",
          ),
          { first: save, rest: [{ element: cancel }] },
        ]),
      ).toEqual(["save", "cancel"]);

      // dispatchEvent: a DataTransfer made in the page, as Playwright's own example.
      const transfer: CapabilityDescriptor = (await call("evaluateHandle", [
        pageFunction(
          "() => { const data = new DataTransfer(); data.setData('text/plain', 'carried'); return data; }",
        ),
      ])) as CapabilityDescriptor;
      await call("dispatchEvent", [
        "#drop",
        "drop",
        { dataTransfer: transfer },
      ]);
      await call(
        "dispatchEvent",
        ["drop", { dataTransfer: transfer }],
        locator("#drop"),
      );
      expect(await takeEvents()).toEqual([
        "drop:drop:carried",
        "drop:drop:carried",
      ]);

      // selectOption: an element handle, or a list of them.
      const green: CapabilityDescriptor = (
        await elementHandle("#color option:nth-child(2)")
      ).capability;
      expect(await call("selectOption", ["#color", green])).toEqual(["green"]);
      expect(await call("selectOption", [[green]], locator("#color"))).toEqual([
        "green",
      ]);

      // locator options, and a locator as an argument.
      const inner: Record<string, unknown> = locatorArgument({
        method: "getByText",
        args: ["Save", { exact: true }],
      });
      for (const step of [
        { method: "locator", args: ["body", { has: inner }] },
        { method: "locator", args: ["#cancel", { hasNot: inner }] },
      ]) {
        expect(
          await call("count", [], {
            name: "locator",
            capability: pageCapability,
            locatorChain: [step],
          }),
        ).toBe(1);
      }
      for (const [method, count] of [
        ["and", 1],
        ["or", 2],
      ] as Array<[string, number]>) {
        expect(
          await call("count", [], {
            name: "locator",
            capability: pageCapability,
            locatorChain: [
              {
                method: "locator",
                args: [method === "and" ? "button" : "#cancel"],
              },
              { method, args: [inner] },
            ],
          }),
        ).toBe(count);
      }
      expect(
        await call("count", [], {
          name: "locator",
          capability: pageCapability,
          locatorChain: [
            { method: "locator", args: ["body"] },
            { method: "locator", args: [inner] },
            { method: "filter", args: [{ hasText: "Save", visible: true }] },
          ],
        }),
      ).toBe(1);

      // dragTo: a locator, here one that all() handed out.
      const [dropTarget] = (await call(
        "all",
        [],
        locator("#drop"),
      )) as Array<CapabilityDescriptor>;
      await call("dragTo", [dropTarget, { steps: 2 }], locator("#drag"));
      expect(await takeEvents()).toEqual(["drop:drop:dragged"]);

      // screenshot: the locators it covers up.
      const masked: PlaywrightRpcResponse = await dispatch("screenshot", [
        { mask: [inner], maskColor: "#00ff00" },
      ]);
      expect(masked.error).toBeUndefined();
    });

    test("an option Playwright acts on without documenting it still works", async () => {
      // Two buttons match: only a script that turns `strict` off may click the first.
      expect(
        await refusal("click", [{ timeout: 2_000 }], locator("button")),
      ).toContain("strict mode violation");
      await call("click", [{ strict: false }], locator("button"));
      expect(await takeEvents()).toEqual(["click:save:"]);
    });

    test("an option Playwright does not have is ignored, and the run's log says so once", async () => {
      const first: PlaywrightRpcResponse = await dispatch("waitForSelector", [
        "#save",
        { visible: true, timeout: 5_000 },
      ]);
      expect(first.error).toBeUndefined();
      expect(first.notes).toEqual([
        "page.waitForSelector() has no option 'visible' in Playwright, so it was ignored.",
      ]);
      expect(
        (await dispatch("waitForSelector", ["#save", { visible: true }])).notes,
      ).toBeUndefined();

      // In a locator's chain too, and when the call it belongs to fails.
      const failed: PlaywrightRpcResponse = await dispatch(
        "click",
        [{ timeout: 1 }],
        {
          name: "locator",
          capability: pageCapability,
          locatorChain: [
            {
              method: "getByRole",
              args: ["button", { name: "Missing", timeout: 5_000 }],
            },
          ],
        },
      );
      expect(failed.ok).toBe(false);
      expect(failed.notes).toEqual([
        "page.getByRole() has no option 'timeout' in Playwright, so it was ignored.",
      ]);
    });

    test("an option that was not asked for is not refused", async () => {
      const response: PlaywrightRpcResponse = await dispatch("screenshot", [
        { fullPage: false, path: undefined, type: "jpeg" },
      ]);
      expect(response.error).toBeUndefined();
      expect(response.notes).toBeUndefined();
    });

    test("a second value for a page function is an error, as in Playwright", async () => {
      for (const args of [
        [1, 2],
        [1, "two"],
        [1, null],
        [1, [2]],
        [1, {}, 3],
      ]) {
        expect(
          await refusal("evaluate", [pageFunction("(one) => one"), ...args]),
        ).toContain("Too many arguments");
      }
      expect(await call("evaluate", [pageFunction("(one) => one"), 1])).toBe(1);
      expect(
        await call("evaluate", [pageFunction("(one) => one"), 1, undefined]),
      ).toBe(1);
    });
  });

  /*
   * GHSA-9rx7-vwfj-whp7: the script's axios bridge sent requests from the
   * probe wherever the script said - the cloud metadata endpoint, loopback,
   * the network the probe runs in - and handed back the response. It now
   * sends them through the check's egress proxy, which holds them to the
   * probe's egress policy hop by hop, as the browser's requests are held.
   */
  describe("the axios bridge's egress", () => {
    let loopbackServer: http.Server;
    let loopbackPort: number;
    let loopbackHits: Array<string>;
    let siteServer: http.Server;
    let sitePort: number;
    let fakeInternet: FakeInternet;
    const ownEgresses: Array<SyntheticEgressProxy> = [];

    async function listen(
      handler: (request: IncomingMessage, response: ServerResponse) => void,
    ): Promise<{ server: http.Server; port: number }> {
      const server: http.Server = http.createServer(handler);
      await new Promise<void>((resolve: () => void): void => {
        server.listen(0, "127.0.0.1", resolve);
      });
      return { server, port: (server.address() as AddressInfo).port };
    }

    async function close(server: http.Server): Promise<void> {
      server.closeAllConnections();
      await new Promise<void>((resolve: () => void): void => {
        server.close((): void => {
          resolve();
        });
      });
    }

    beforeEach(async () => {
      loopbackHits = [];
      const loopback: { server: http.Server; port: number } = await listen(
        (request: IncomingMessage, response: ServerResponse): void => {
          loopbackHits.push(request.url || "");
          response.writeHead(200, { "Content-Type": "application/json" });
          response.end(JSON.stringify({ secret: "loopback-sentinel" }));
        },
      );
      loopbackServer = loopback.server;
      loopbackPort = loopback.port;

      const site: { server: http.Server; port: number } = await listen(
        (request: IncomingMessage, response: ServerResponse): void => {
          if (request.url === "/redirect-to-loopback") {
            response.writeHead(302, {
              Location: `http://127.0.0.1:${loopbackPort}/secret`,
            });
            response.end();
            return;
          }
          if (request.url?.startsWith("/redirect?to=")) {
            response.writeHead(302, {
              Location: decodeURIComponent(
                request.url.slice("/redirect?to=".length),
              ),
            });
            response.end();
            return;
          }
          if (request.url === "/missing") {
            response.writeHead(404, {
              "Content-Type": "application/json",
              "X-Site": "public",
            });
            response.end(JSON.stringify({ error: "not here" }));
            return;
          }
          response.writeHead(200, {
            "Content-Type": "application/json",
            "X-Site": "public",
          });
          response.end(
            JSON.stringify({
              path: request.url,
              host: request.headers.host,
              header: request.headers["x-script"],
            }),
          );
        },
      );
      siteServer = site.server;
      sitePort = site.port;

      fakeInternet = new FakeInternet();
      await fakeInternet.start();
      fakeInternet.route("93.184.215.14", 80, sitePort);
      fakeInternet.route("10.23.45.67", 80, sitePort);
    });

    afterEach(async () => {
      jest.restoreAllMocks();
      while (ownEgresses.length > 0) {
        await ownEgresses.pop()!.close();
      }
      await fakeInternet.stop();
      await close(siteServer);
      await close(loopbackServer);
    });

    // A broker whose check's egress goes out through the fake internet.
    async function brokerBehindFakeInternet(
      policy: MonitorEgressPolicy,
    ): Promise<PlaywrightCapabilityBroker> {
      const checkEgress: SyntheticEgressProxy = new SyntheticEgressProxy({
        policy,
        upstreamProxy: { server: fakeInternet.url() },
      });
      await checkEgress.start();
      ownEgresses.push(checkEgress);

      return new PlaywrightCapabilityBroker({
        executionId,
        page: targetPage,
        browserContext: targetContext,
        controllerPage,
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
        egress: checkEgress,
      });
    }

    async function axiosRequest(
      target: PlaywrightCapabilityBroker,
      call: Record<string, unknown>,
    ): Promise<PlaywrightRpcResponse> {
      return await target.dispatch(
        request(
          "axiosRequest",
          [call],
          target.getBootstrapCapabilities().runtime,
        ),
      );
    }

    test.each([
      {
        label: "a loopback address",
        url: (): string => {
          return `http://127.0.0.1:${loopbackPort}/secret`;
        },
        error:
          "Monitor target host 127.0.0.1 is not allowed: loopback address.",
      },
      {
        label: "localhost",
        url: (): string => {
          return `http://localhost:${loopbackPort}/secret`;
        },
        error: "Monitor target host localhost could not be reached.",
      },
      {
        label: "the cloud metadata endpoint",
        url: (): string => {
          return "http://169.254.169.254/latest/meta-data/iam/security-credentials/";
        },
        error:
          "Monitor target host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
      },
      {
        label: "the cloud metadata endpoint over https",
        url: (): string => {
          return "https://169.254.169.254/latest/api/token";
        },
        error:
          "Monitor target host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
      },
      {
        label: "an IPv4-mapped loopback address",
        url: (): string => {
          return `http://[::ffff:127.0.0.1]:${loopbackPort}/secret`;
        },
        error:
          "Monitor target host ::ffff:7f00:1 is not allowed: loopback address.",
      },
    ])(
      "refuses $label as an error of the script's, never reaching it",
      async ({ url, error }: { url: () => string; error: string }) => {
        const response: PlaywrightRpcResponse = await axiosRequest(broker, {
          method: "put",
          url: url(),
          data: { token: "x" },
          config: { headers: { "X-aws-ec2-metadata-token-ttl-seconds": "60" } },
        });

        expect(response.ok).toBe(false);
        expect(response.error).toBe(error);
        expect(JSON.stringify(response)).not.toContain("loopback-sentinel");
        expect(loopbackHits).toEqual([]);
      },
    );

    test("refuses a redirect from a public site to loopback, with the refusal as the error", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://93.184.215.14/redirect-to-loopback",
      });

      expect(response.ok).toBe(false);
      expect(response.error).toBe(
        "Monitor target host 127.0.0.1 is not allowed: loopback address.",
      );
      expect(loopbackHits).toEqual([]);
    });

    test("refuses a private address on a global probe of a hosted instance, and points at a private probe", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://10.23.45.67/health",
      });

      expect(response.ok).toBe(false);
      expect(response.error).toBe(
        "Monitor target host 10.23.45.67 is not allowed: private network address. Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.",
      );
      expect(fakeInternet.isUntouched).toBe(true);
    });

    test("refuses an internal name on a global probe without saying what it resolves to", async () => {
      jest
        .spyOn(dns.promises, "lookup")
        .mockResolvedValue([{ address: "10.96.0.1", family: 4 }] as never);
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "https://kubernetes.default.svc/api",
      });

      expect(response.ok).toBe(false);
      expect(response.error).toBe(
        "Monitor target host kubernetes.default.svc could not be reached.",
      );
      expect(response.error).not.toContain("10.96");
      expect(fakeInternet.isUntouched).toBe(true);
    });

    test("reaches a private address on a custom probe whose operator allowed it, as before", async () => {
      const privateBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(CUSTOM_PROBE_WITH_PRIVATE_ACCESS);

      const response: PlaywrightRpcResponse = await axiosRequest(
        privateBroker,
        { method: "get", url: "http://10.23.45.67/health" },
      );

      expect(response.ok).toBe(true);
      expect(response.value).toMatchObject({
        status: 200,
        data: { path: "/health", host: "10.23.45.67" },
      });
      expect(
        fakeInternet.requests.map((seen: FakeInternetRequest) => {
          return seen.url;
        }),
      ).toEqual(["http://10.23.45.67:80/health"]);
    });

    test("still refuses loopback and the metadata endpoint on a probe that allows private addresses", async () => {
      const privateBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(CUSTOM_PROBE_WITH_PRIVATE_ACCESS);

      const loopback: PlaywrightRpcResponse = await axiosRequest(
        privateBroker,
        { method: "get", url: `http://127.0.0.1:${loopbackPort}/secret` },
      );
      const metadata: PlaywrightRpcResponse = await axiosRequest(
        privateBroker,
        { method: "get", url: "http://169.254.169.254/" },
      );

      expect(loopback.ok).toBe(false);
      expect(metadata.ok).toBe(false);
      expect(loopbackHits).toEqual([]);
      expect(fakeInternet.isUntouched).toBe(true);
    });

    test("returns a public site's status, headers and body to the script, as before", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://93.184.215.14/status",
        config: { headers: { "X-Script": "sent" } },
      });

      expect(response.ok).toBe(true);
      expect(response.value).toMatchObject({
        status: 200,
        headers: { "x-site": "public" },
        data: { path: "/status", host: "93.184.215.14", header: "sent" },
      });
    });

    test("keeps the script's own Proxy- headers from the egress proxy, the outbound proxy and the site", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://93.184.215.14/status",
        config: {
          headers: {
            "X-Script": "sent",
            "Proxy-Authorization": "Basic c2NyaXB0OnNlY3JldA==",
            "proxy-connection": "keep-alive",
          },
        },
      });

      expect(response.ok).toBe(true);
      expect(response.value).toMatchObject({
        status: 200,
        data: { header: "sent" },
      });
      expect(fakeInternet.requests).toEqual([
        expect.objectContaining({
          url: "http://93.184.215.14:80/status",
          credentials: "",
        }),
      ]);
    });

    test("returns a public site's error status as the axios error the script expects, as before", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://93.184.215.14/missing",
      });

      expect(response.ok).toBe(true);
      expect(response.value).toMatchObject({
        __oneuptimeAxiosError: true,
        status: 404,
        headers: { "x-site": "public" },
        data: { error: "not here" },
      });
    });

    test("reports a public host the outbound proxy cannot reach as unreachable", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      // The fake internet refuses the tunnel: it has no such host.
      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "https://93.184.215.99/",
      });

      expect(response.ok).toBe(false);
      expect(response.error).toBe(
        "Monitor target host 93.184.215.99 could not be reached.",
      );
      expect(fakeInternet.connects).toEqual(["93.184.215.99:443"]);
    });

    test("hands back the outbound proxy's own answer for a plain-http host it cannot reach, as before", async () => {
      const publicBroker: PlaywrightCapabilityBroker =
        await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

      const response: PlaywrightRpcResponse = await axiosRequest(publicBroker, {
        method: "get",
        url: "http://93.184.215.99/",
        config: { responseType: "text" },
      });

      expect(response.ok).toBe(true);
      expect(response.value).toMatchObject({
        __oneuptimeAxiosError: true,
        status: 502,
        data: "no such host on the fake internet",
      });
    });

    test("never takes a proxy from the environment around the egress proxy", async () => {
      const decoy: { server: http.Server; port: number } = await listen(
        (_request: IncomingMessage, response: ServerResponse): void => {
          response.end("decoy proxy");
        },
      );
      const saved: Record<string, string | undefined> = {
        HTTP_PROXY: process.env["HTTP_PROXY"],
        http_proxy: process.env["http_proxy"],
      };
      process.env["HTTP_PROXY"] = `http://127.0.0.1:${decoy.port}`;
      process.env["http_proxy"] = `http://127.0.0.1:${decoy.port}`;
      let decoyHits: number = 0;
      decoy.server.on("request", (): void => {
        decoyHits++;
      });

      try {
        const publicBroker: PlaywrightCapabilityBroker =
          await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);
        const response: PlaywrightRpcResponse = await axiosRequest(
          publicBroker,
          { method: "get", url: `http://127.0.0.1:${loopbackPort}/secret` },
        );

        expect(response.ok).toBe(false);
        expect(decoyHits).toBe(0);
        expect(loopbackHits).toEqual([]);
      } finally {
        for (const [name, value] of Object.entries(saved)) {
          if (value === undefined) {
            delete process.env[name];
          } else {
            process.env[name] = value;
          }
        }
        await close(decoy.server);
      }
    });

    /*
     * Fails closed. The bridge's agents dial only the egress proxy, but should
     * a runtime ever send a request - or one redirect hop of it - around them
     * (Node 24 ignored the http.Agent option the first version relied on, and
     * every request went direct), the answer is withheld rather than handed
     * back from wherever it came.
     */
    describe("when a request goes around the egress proxy", () => {
      const WITHHELD: string =
        "The probe did not hand back this request's response: the request did not go through the probe's egress checks.";

      // The egress proxy's agents, with those `direct` names dialling the target themselves.
      function goAround(direct: { http?: boolean; https?: boolean }): void {
        const createRequestAgents: () => SyntheticEgressRequestAgents =
          SyntheticEgressProxy.prototype.createRequestAgents;
        jest
          .spyOn(SyntheticEgressProxy.prototype, "createRequestAgents")
          .mockImplementation(function (
            this: SyntheticEgressProxy,
          ): SyntheticEgressRequestAgents {
            const agents: SyntheticEgressRequestAgents =
              createRequestAgents.call(this);
            return {
              ...agents,
              httpAgent: direct.http ? new http.Agent() : agents.httpAgent,
              httpsAgent: direct.https
                ? new https.Agent({ rejectUnauthorized: false })
                : agents.httpsAgent,
            };
          });
      }

      test("withholds its answer, though the target answered it", async () => {
        goAround({ http: true, https: true });

        const response: PlaywrightRpcResponse = await axiosRequest(broker, {
          method: "get",
          url: `http://127.0.0.1:${loopbackPort}/secret`,
        });

        expect(response.ok).toBe(false);
        expect(response.error).toBe(WITHHELD);
        expect(JSON.stringify(response)).not.toContain("loopback-sentinel");
        // It did go: the regression this stands guard against.
        expect(loopbackHits).toEqual(["/secret"]);
      });

      test("withholds an error status's answer too", async () => {
        goAround({ http: true, https: true });

        const response: PlaywrightRpcResponse = await axiosRequest(broker, {
          method: "get",
          url: `http://127.0.0.1:${sitePort}/missing`,
        });

        expect(response.ok).toBe(false);
        expect(response.error).toBe(WITHHELD);
        expect(JSON.stringify(response)).not.toContain("not here");
      });

      test("withholds the answer when only a redirect hop went around it", async () => {
        const reached: Array<string> = [];
        const secure: https.Server = https.createServer(
          {
            key: SelfSignedCertificate.key,
            cert: SelfSignedCertificate.cert,
          },
          (request: IncomingMessage, response: ServerResponse): void => {
            reached.push(request.url || "");
            response.writeHead(200, { "Content-Type": "application/json" });
            response.end(JSON.stringify({ secret: "https-loopback-sentinel" }));
          },
        );
        await new Promise<void>((resolve: () => void): void => {
          secure.listen(0, "127.0.0.1", resolve);
        });
        const securePort: number = (secure.address() as AddressInfo).port;
        // The first request goes through the egress proxy; the https hop does not.
        goAround({ https: true });

        try {
          const publicBroker: PlaywrightCapabilityBroker =
            await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);
          const response: PlaywrightRpcResponse = await axiosRequest(
            publicBroker,
            {
              method: "get",
              url: `http://93.184.215.14/redirect?to=${encodeURIComponent(
                `https://127.0.0.1:${securePort}/secret`,
              )}`,
            },
          );

          expect(response.ok).toBe(false);
          expect(response.error).toBe(WITHHELD);
          expect(JSON.stringify(response)).not.toContain(
            "https-loopback-sentinel",
          );
          expect(reached).toEqual(["/secret"]);
        } finally {
          secure.closeAllConnections();
          await new Promise<void>((resolve: () => void): void => {
            secure.close((): void => {
              resolve();
            });
          });
        }
      });

      test("hands back what the egress proxy carried, every hop of it", async () => {
        const publicBroker: PlaywrightCapabilityBroker =
          await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE);

        const response: PlaywrightRpcResponse = await axiosRequest(
          publicBroker,
          {
            method: "get",
            url: `http://93.184.215.14/redirect?to=${encodeURIComponent(
              "http://93.184.215.14/landed",
            )}`,
          },
        );

        expect(response.ok).toBe(true);
        expect(response.value).toMatchObject({
          status: 200,
          data: { path: "/landed" },
        });
      });
    });

    /*
     * Parity with main for public targets. Main sent the bridge's requests
     * with axios, routed by OutboundProxyAgents: through Node's own proxy
     * support behind an outbound proxy, on axios's own agents without one.
     * Each request below goes through both - main's route, and the bridge
     * behind its egress proxy - and the script reads the same, and the site
     * sees the same request. Loopback stands in for a public address where
     * main's route has to reach a site directly.
     */
    describe("parity with main, for public targets", () => {
      type Outcome = { status: number; data: unknown } | "refused";

      let authority: TestCertificateAuthority;
      let distrust: () => void;
      let secure: https.Server;
      let securePort: number;
      // A virtual host's site: its certificate names vhost.example.test alone.
      let vhost: https.Server;
      let vhostPort: number;
      const vhostNamesAsked: Array<string> = [];
      let savedEnvironment: Record<string, string | undefined>;
      const PROXY_VARIABLES: Array<string> = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "http_proxy",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
        "ALL_PROXY",
        "all_proxy",
      ];

      beforeAll(async () => {
        authority = TestCertificateAuthority.create();
        distrust = authority.trustInThisProcess();
        secure = https.createServer(
          authority.issue({ addresses: ["93.184.215.14", "127.0.0.1"] }),
          (_request: IncomingMessage, response: ServerResponse): void => {
            response.end("tls-ok");
          },
        );
        await new Promise<void>((resolve: () => void): void => {
          secure.listen(0, "127.0.0.1", resolve);
        });
        securePort = (secure.address() as AddressInfo).port;
        vhost = https.createServer(
          authority.issue({ names: ["vhost.example.test"] }),
          (_request: IncomingMessage, response: ServerResponse): void => {
            response.end("vhost-ok");
          },
        );
        vhost.on("secureConnection", (socket: tls.TLSSocket): void => {
          const servername: unknown = (
            socket as unknown as { servername?: unknown }
          ).servername;
          vhostNamesAsked.push(
            typeof servername === "string" ? servername : "",
          );
        });
        await new Promise<void>((resolve: () => void): void => {
          vhost.listen(0, "127.0.0.1", resolve);
        });
        vhostPort = (vhost.address() as AddressInfo).port;
      });

      afterAll(async () => {
        for (const server of [secure, vhost]) {
          server.closeAllConnections();
          await new Promise<void>((resolve: () => void): void => {
            server.close((): void => {
              resolve();
            });
          });
        }
        distrust();
        authority.remove();
      });

      beforeEach(() => {
        savedEnvironment = {};
        for (const name of PROXY_VARIABLES) {
          savedEnvironment[name] = process.env[name];
          delete process.env[name];
        }
      });

      afterEach(() => {
        for (const name of PROXY_VARIABLES) {
          if (savedEnvironment[name] === undefined) {
            delete process.env[name];
          } else {
            process.env[name] = savedEnvironment[name];
          }
        }
      });

      // What main's bridge did: axios, routed through Node's proxyEnv agents.
      async function asMainSentIt(
        url: string,
        headers: Record<string, string>,
      ): Promise<Outcome> {
        const parsed: URL = new URL(url);
        const proxy: URL | null = OutboundProxy.getProxyFor(parsed);
        const isHttps: boolean = parsed.protocol === "https:";
        const agent: http.Agent = isHttps
          ? new https.Agent({
              proxyEnv: proxy ? { https_proxy: proxy.href } : {},
            })
          : new http.Agent({
              proxyEnv: proxy ? { http_proxy: proxy.href } : {},
            });

        try {
          /*
           * Do not set `proxy: false` alongside a `proxyEnv` agent: axios 1.22+
           * treats `proxy: false` as "strip proxyEnv and connect directly",
           * while leaving `proxy` unset delegates proxying solely to the
           * agent's `proxyEnv`.
           */
          const response: AxiosResponse<string> = await axios.request<string>({
            method: "get",
            url,
            headers,
            responseType: "text",
            ...(isHttps ? { httpsAgent: agent } : { httpAgent: agent }),
            validateStatus: (): boolean => {
              return true;
            },
          });
          return { status: response.status, data: response.data };
        } catch {
          return "refused";
        } finally {
          agent.destroy();
        }
      }

      async function asTheBridgeSendsIt(
        target: PlaywrightCapabilityBroker,
        url: string,
        headers: Record<string, string>,
      ): Promise<Outcome> {
        const response: PlaywrightRpcResponse = await axiosRequest(target, {
          method: "get",
          url,
          config: { headers, responseType: "text" },
        });

        if (!response.ok) {
          return "refused";
        }

        const value: { status: number; data: unknown } = response.value as {
          status: number;
          data: unknown;
        };
        return { status: value.status, data: value.data };
      }

      const cases: Array<{
        label: string;
        path: string;
        headers: Record<string, string>;
        secure?: true;
        vhost?: true;
      }> = [
        {
          label: "a path that starts with //host",
          path: "//93.184.215.34/whoami",
          headers: {},
        },
        {
          label: "a path that starts with //",
          path: "//v1/health",
          headers: {},
        },
        {
          label: "a Host header naming another host",
          path: "/whoami",
          headers: { Host: "93.184.215.34" },
        },
        { label: "https to an address", path: "/", headers: {}, secure: true },
        {
          label:
            "https to an address, with a Host header naming its certificate's host",
          path: "/",
          headers: { Host: "vhost.example.test" },
          secure: true,
          vhost: true,
        },
      ];

      test.each(cases)(
        "behind an outbound proxy: $label",
        async ({
          path,
          headers,
          secure: isSecure,
          vhost: isVhost,
        }: {
          label: string;
          path: string;
          headers: Record<string, string>;
          secure?: true;
          vhost?: true;
        }) => {
          fakeInternet.route(
            "93.184.215.14",
            443,
            isVhost ? vhostPort : securePort,
          );
          vhostNamesAsked.length = 0;
          const url: string = `${isSecure ? "https" : "http"}://93.184.215.14${path}`;

          process.env["HTTP_PROXY"] = fakeInternet.url();
          process.env["HTTPS_PROXY"] = fakeInternet.url();
          const main: Outcome = await asMainSentIt(url, headers);
          const mainAsked: Array<string> = fakeInternet.requests.map(
            (seen: FakeInternetRequest) => {
              return `${seen.url} Host: ${seen.host}`;
            },
          );
          const mainTunnels: Array<string> = [...fakeInternet.connects];
          delete process.env["HTTP_PROXY"];
          delete process.env["HTTPS_PROXY"];

          fakeInternet.requests.length = 0;
          fakeInternet.connects.length = 0;
          const bridge: Outcome = await asTheBridgeSendsIt(
            await brokerBehindFakeInternet(HOSTED_GLOBAL_PROBE),
            url,
            headers,
          );
          const bridgeAsked: Array<string> = fakeInternet.requests.map(
            (seen: FakeInternetRequest) => {
              return `${seen.url} Host: ${seen.host}`;
            },
          );

          expect(bridge).toEqual(main);
          if (isVhost) {
            // A Host header names the TLS server, through either: SNI and certificate.
            expect(main).toEqual({ status: 200, data: "vhost-ok" });
            expect(vhostNamesAsked).toEqual([
              "vhost.example.test",
              "vhost.example.test",
            ]);
            expect(mainTunnels).toEqual(["93.184.215.14:443"]);
            expect(fakeInternet.connects).toEqual(["93.184.215.14:443"]);
            return;
          }
          if (headers["Host"]) {
            // Node's own proxy support refused it; so does the egress proxy.
            expect(main).toBe("refused");
            expect(mainAsked).toEqual([]);
            expect(bridgeAsked).toEqual([]);
            return;
          }
          if (isSecure) {
            expect(main).toEqual({ status: 200, data: "tls-ok" });
            expect(mainTunnels).toEqual(["93.184.215.14:443"]);
            expect(fakeInternet.connects).toEqual(["93.184.215.14:443"]);
            return;
          }
          expect(main).toEqual({
            status: 200,
            data: JSON.stringify({ path, host: "93.184.215.14" }),
          });
          // The same host, and the path as written, whichever sent it.
          expect(mainAsked).toEqual([
            `http://93.184.215.14${path} Host: 93.184.215.14`,
          ]);
          expect(bridgeAsked).toEqual([
            `http://93.184.215.14:80${path} Host: 93.184.215.14`,
          ]);
        },
      );

      test.each(cases)(
        "directly: $label",
        async ({
          path,
          headers,
          secure: isSecure,
          vhost: isVhost,
        }: {
          label: string;
          path: string;
          headers: Record<string, string>;
          secure?: true;
          vhost?: true;
        }) => {
          const port: number = isVhost
            ? vhostPort
            : isSecure
              ? securePort
              : sitePort;
          vhostNamesAsked.length = 0;
          const url: string = `${isSecure ? "https" : "http"}://127.0.0.1:${port}${path}`;

          const main: Outcome = await asMainSentIt(url, headers);
          // The egress proxy with no outbound proxy, loopback approved as a public address.
          approveOnLoopback({});
          const bridge: Outcome = await asTheBridgeSendsIt(
            broker,
            url,
            headers,
          );

          expect(bridge).toEqual(main);
          if (isVhost) {
            expect(main).toEqual({ status: 200, data: "vhost-ok" });
            expect(vhostNamesAsked).toEqual([
              "vhost.example.test",
              "vhost.example.test",
            ]);
            return;
          }
          if (isSecure) {
            expect(main).toEqual({ status: 200, data: "tls-ok" });
            return;
          }
          // To the URL's address, with the path as written, and the script's Host as a header.
          expect(main).toEqual({
            status: 200,
            data: JSON.stringify({
              path,
              host: headers["Host"] || `127.0.0.1:${port}`,
            }),
          });
        },
      );
    });
  });

  /*
   * Behind the operator's outbound proxy, the axios bridge is signed in with
   * the proxy's real user name and password: axios, left to read the proxy
   * itself, sent them percent-encoded, so a proxy whose password holds an @,
   * a : or a % refused every request with 407 (#10442). The proxy is the
   * check's (config.proxy, as the browser's always was), and it is asked for
   * the address the egress guard approved, never the name.
   */
  describe("the axios bridge, behind an outbound proxy", () => {
    clearOutboundProxyEnvironmentForEachTest();

    const serve: (options?: {
      host?: string | undefined;
      port?: number | undefined;
      name?: string | undefined;
    }) => Promise<LocalHttpServer> = useLocalHttpServers();
    const ownEgresses: Array<SyntheticEgressProxy> = [];

    afterEach(async () => {
      jest.restoreAllMocks();
      while (ownEgresses.length > 0) {
        await ownEgresses.pop()!.close();
      }
    });

    async function brokerBehind(
      proxy: LocalHttpServer,
    ): Promise<PlaywrightCapabilityBroker> {
      jest.spyOn(dns.promises, "lookup").mockImplementation((async (
        hostname: string,
      ) => {
        if (hostname === "service.example.test") {
          return [{ address: "93.184.215.14", family: 4 }];
        }
        // The proxy's own name is the operator's, looked up as usual.
        return [{ address: "127.0.0.1", family: 4 }];
      }) as never);
      const server: string = proxyUrlWithCredentials(
        proxy.port,
        RESERVED_CHARACTER_CREDENTIALS,
      );
      const parsed: URL = new URL(server);
      const checkEgress: SyntheticEgressProxy = new SyntheticEgressProxy({
        policy: HOSTED_GLOBAL_PROBE,
        upstreamProxy: {
          server,
          username: parsed.username,
          password: parsed.password,
        },
      });
      await checkEgress.start();
      ownEgresses.push(checkEgress);

      return new PlaywrightCapabilityBroker({
        executionId,
        page: targetPage,
        browserContext: targetContext,
        controllerPage,
        signal: abortController.signal,
        onRuntimeReady: jest.fn(),
        egress: checkEgress,
      });
    }

    test("over http, the proxy is sent the request for the approved address, signed in with its real user name and password", async () => {
      const proxy: LocalHttpServer = await serve({ name: "proxy" });
      const proxied: PlaywrightCapabilityBroker = await brokerBehind(proxy);

      const response: PlaywrightRpcResponse = await proxied.dispatch(
        request(
          "axiosRequest",
          [{ method: "get", url: "http://service.example.test/health" }],
          proxied.getBootstrapCapabilities().runtime,
        ),
      );

      expect(response.ok).toBe(true);
      expect(
        proxy.requests.map((seen: { url: string; host: string }) => {
          return { url: seen.url, host: seen.host };
        }),
      ).toEqual([
        {
          url: "http://93.184.215.14:80/health",
          host: "service.example.test",
        },
      ]);
      expect(proxy.requestCredentials).toEqual([
        signedInAs(RESERVED_CHARACTER_CREDENTIALS),
      ]);
    });

    test("over https, the CONNECT names the approved address and is signed in with its real user name and password", async () => {
      const proxy: LocalHttpServer = await serve({ name: "proxy" });
      const proxied: PlaywrightCapabilityBroker = await brokerBehind(proxy);

      // The proxy refuses every tunnel here: who signed in is the point.
      await proxied.dispatch(
        request(
          "axiosRequest",
          [{ method: "get", url: "https://service.example.test/health" }],
          proxied.getBootstrapCapabilities().runtime,
        ),
      );

      expect(proxy.connects).toEqual(["93.184.215.14:443"]);
      expect(proxy.connectCredentials).toEqual([
        signedInAs(RESERVED_CHARACTER_CREDENTIALS),
      ]);
    });

    test("never asks the proxy for a refused target", async () => {
      const proxy: LocalHttpServer = await serve({ name: "proxy" });
      const proxied: PlaywrightCapabilityBroker = await brokerBehind(proxy);

      const response: PlaywrightRpcResponse = await proxied.dispatch(
        request(
          "axiosRequest",
          [{ method: "get", url: "http://169.254.169.254/latest/meta-data/" }],
          proxied.getBootstrapCapabilities().runtime,
        ),
      );

      expect(response.ok).toBe(false);
      expect(proxy.isUntouched).toBe(true);
    });

    test("clamps non-finite maxRedirects and timeout to safe defaults", async () => {
      const proxy: LocalHttpServer = await serve({ name: "proxy" });
      const proxied: PlaywrightCapabilityBroker = await brokerBehind(proxy);
      const requestSpy: jest.SpyInstance = jest.spyOn(axios, "request");

      const response: PlaywrightRpcResponse = await proxied.dispatch(
        request(
          "axiosRequest",
          [
            {
              method: "get",
              url: "http://service.example.test/health",
              config: {
                maxRedirects: "not-a-number",
                timeout: Number.POSITIVE_INFINITY,
              },
            },
          ],
          proxied.getBootstrapCapabilities().runtime,
        ),
      );

      expect(response.ok).toBe(true);
      expect(requestSpy).toHaveBeenCalledTimes(1);
      const passedConfig: { maxRedirects?: number; timeout?: number } =
        requestSpy.mock.calls[0]?.[0] as {
          maxRedirects?: number;
          timeout?: number;
        };
      expect(passedConfig.maxRedirects).toBe(5);
      expect(passedConfig.timeout).toBe(30_000);
    });
  });
});

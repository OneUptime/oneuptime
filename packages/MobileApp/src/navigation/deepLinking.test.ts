import * as Linking from "expo-linking";
import { buildInboxDetailNavigation } from "./inboxNavigation";
import {
  clearPendingDeepLink,
  getPendingDeepLinkForTesting,
  handleIncomingDeepLinkUrl,
  parseDeepLink,
  processPendingDeepLink,
  setDeepLinkNavigationRef,
  setDeepLinkProjectGuard,
  setServerPairingHandler,
  subscribeToDeepLinks,
} from "./deepLinking";

describe("parseDeepLink", () => {
  const configuredServer: string = "https://oneuptime.com";

  test("parses universal dashboard incident, alert, monitor, episode, security case, and on-call URLs", () => {
    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/incidents/inc-456?tab=timeline",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "incident",
      projectId: "proj-123",
      entityId: "inc-456",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/alerts/alert-789",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "alert",
      projectId: "proj-123",
      entityId: "alert-789",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/monitors/mon-111",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "monitor",
      projectId: "proj-123",
      entityId: "mon-111",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/incidents/episodes/ep-100",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "incident-episode",
      projectId: "proj-123",
      entityId: "ep-100",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/alerts/episodes/aep-200",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "alert-episode",
      projectId: "proj-123",
      entityId: "aep-200",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/security-events/cases/case-300",
        configuredServer,
      ),
    ).toEqual({
      kind: "entity",
      entityType: "security-case",
      projectId: "proj-123",
      entityId: "case-300",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/on-call-duty/schedules",
        configuredServer,
      ),
    ).toEqual({
      kind: "on-call",
      projectId: "proj-123",
      screen: "WhoIsOnCall",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/on-call-duty/overrides",
        configuredServer,
      ),
    ).toEqual({
      kind: "on-call",
      projectId: "proj-123",
      screen: "OnCallOverrides",
    });

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/on-call-duty/policies",
        configuredServer,
      ),
    ).toEqual({
      kind: "on-call",
      projectId: "proj-123",
      screen: "OnCallList",
    });
  });

  test("rejects universal links from a different origin than the configured server", () => {
    expect(
      parseDeepLink(
        "https://evil.example.com/dashboard/proj-123/incidents/inc-456",
        configuredServer,
      ),
    ).toBeNull();
  });

  test("supports self-hosted server origins and custom scheme links", () => {
    expect(
      parseDeepLink(
        "https://ops.acme.internal/dashboard/proj-1/incidents/inc-9",
        "https://ops.acme.internal/",
      ),
    ).toEqual({
      kind: "entity",
      entityType: "incident",
      projectId: "proj-1",
      entityId: "inc-9",
    });

    expect(
      parseDeepLink("oneuptime://incident/proj-1/inc-9", configuredServer),
    ).toEqual({
      kind: "entity",
      entityType: "incident",
      projectId: "proj-1",
      entityId: "inc-9",
    });

    expect(
      parseDeepLink("oneuptime://alerts/alert-999", configuredServer),
    ).toEqual({
      kind: "entity",
      entityType: "alert",
      projectId: null,
      entityId: "alert-999",
    });

    expect(
      parseDeepLink("oneuptime://on-call-duty/overrides", configuredServer),
    ).toEqual({
      kind: "on-call",
      projectId: null,
      screen: "OnCallOverrides",
    });
  });

  test("parses server pairing URIs and ignores SSO callbacks and reserved paths", () => {
    expect(
      parseDeepLink(
        "oneuptime://connect?server=https%3A%2F%2Fops.acme.io",
        configuredServer,
      ),
    ).toEqual({
      kind: "connect-server",
      serverUrl: "https://ops.acme.io",
    });

    expect(
      parseDeepLink("oneuptime://sso-callback?code=secret&state=123"),
    ).toBeNull();

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/incidents/settings",
        configuredServer,
      ),
    ).toBeNull();

    expect(
      parseDeepLink(
        "https://oneuptime.com/dashboard/proj-123/incidents/create",
        configuredServer,
      ),
    ).toBeNull();
  });
});

describe("deep link routing & deferral", () => {
  beforeEach(() => {
    clearPendingDeepLink();
    setDeepLinkNavigationRef(null);
    setDeepLinkProjectGuard(null, null);
    setServerPairingHandler(null);
  });

  test("defers navigation while signed out / switching projects, then navigates once ready", () => {
    const navigate: jest.Mock = jest.fn();
    let mountedTabs: string[] = ["Login"];
    let guardStatus: "ready" | "switching" | "unavailable" = "switching";

    setDeepLinkNavigationRef({
      isReady: (): boolean => {
        return true;
      },
      getRootState: () => {
        return { routeNames: mountedTabs };
      },
      navigate,
    });
    setDeepLinkProjectGuard(
      (): "ready" | "switching" | "unavailable" => {
        return guardStatus;
      },
      (): string | null => {
        return "proj-123";
      },
    );

    expect(
      handleIncomingDeepLinkUrl(
        "https://oneuptime.com/dashboard/proj-123/incidents/inc-456",
        "https://oneuptime.com",
      ),
    ).toBe(true);

    // Parked while on Login stack
    expect(navigate).not.toHaveBeenCalled();
    expect(getPendingDeepLinkForTesting()).not.toBeNull();

    // Tabs mount, but project is still switching
    mountedTabs = ["Home", "Inbox", "Monitors", "OnCall", "Settings"];
    processPendingDeepLink();
    expect(navigate).not.toHaveBeenCalled();
    expect(getPendingDeepLinkForTesting()).not.toBeNull();

    // Project finishes switching
    guardStatus = "ready";
    processPendingDeepLink();
    expect(navigate).toHaveBeenCalledWith(
      "Inbox",
      buildInboxDetailNavigation({
        name: "IncidentDetail",
        params: {
          incidentId: "inc-456",
          projectId: "proj-123",
        },
      }),
    );
    expect(getPendingDeepLinkForTesting()).toBeNull();
  });

  test("routes monitor deep links to Monitors tab and pairing links to serverPairingHandler", () => {
    const navigate: jest.Mock = jest.fn();
    const onPair: jest.Mock = jest.fn();

    setDeepLinkNavigationRef({
      isReady: (): boolean => {
        return true;
      },
      getRootState: () => {
        return {
          routeNames: ["Home", "Inbox", "Monitors", "OnCall", "Settings"],
        };
      },
      navigate,
    });
    setDeepLinkProjectGuard(
      () => {
        return "ready";
      },
      () => {
        return "proj-1";
      },
    );
    setServerPairingHandler(onPair);

    handleIncomingDeepLinkUrl("oneuptime://monitors/mon-777", null);
    expect(navigate).toHaveBeenCalledWith("Monitors", {
      screen: "MonitorDetail",
      initial: false,
      params: {
        monitorId: "mon-777",
        projectId: "proj-1",
      },
    });

    handleIncomingDeepLinkUrl(
      "oneuptime://connect?server=https%3A%2F%2Fselfhosted.acme.com",
      null,
    );
    expect(onPair).toHaveBeenCalledWith("https://selfhosted.acme.com");
  });

  test("subscribeToDeepLinks reads initial URL and runtime url events", async () => {
    const navigate: jest.Mock = jest.fn();
    setDeepLinkNavigationRef({
      isReady: (): boolean => {
        return true;
      },
      getRootState: () => {
        return {
          routeNames: ["Home", "Inbox", "Monitors", "OnCall", "Settings"],
        };
      },
      navigate,
    });
    setDeepLinkProjectGuard(
      () => {
        return "ready";
      },
      () => {
        return "proj-1";
      },
    );

    const listeners: Array<(event: { url: string }) => void> = [];
    const remove: jest.Mock = jest.fn();
    const addSpy: jest.SpyInstance = jest
      .spyOn(Linking, "addEventListener")
      .mockImplementation(
        (_type: string, handler: (event: { url: string }) => void) => {
          listeners.push(handler);
          return { remove } as unknown as ReturnType<
            typeof Linking.addEventListener
          >;
        },
      );
    const initSpy: jest.SpyInstance = jest
      .spyOn(Linking, "getInitialURL")
      .mockResolvedValue(
        "https://oneuptime.com/dashboard/proj-1/alerts/alert-42",
      );

    const unsubscribe: () => void = subscribeToDeepLinks(async () => {
      return "https://oneuptime.com";
    });

    await new Promise<void>((resolve: () => void): void => {
      setImmediate(resolve);
    });

    expect(navigate).toHaveBeenCalledWith(
      "Inbox",
      buildInboxDetailNavigation({
        name: "AlertDetail",
        params: {
          alertId: "alert-42",
          projectId: "proj-1",
        },
      }),
    );

    listeners[0]?.({ url: "oneuptime://on-call-duty/schedules" });
    await new Promise<void>((resolve: () => void): void => {
      setImmediate(resolve);
    });

    expect(navigate).toHaveBeenCalledWith("OnCall", {
      screen: "WhoIsOnCall",
      initial: false,
    });

    unsubscribe();
    expect(remove).toHaveBeenCalledTimes(1);
    addSpy.mockRestore();
    initSpy.mockRestore();
  });
});

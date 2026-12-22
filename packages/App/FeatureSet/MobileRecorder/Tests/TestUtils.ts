import {
  MOBILE_RECORDER_KIND,
  SESSION_REPLAY_SCHEMA_VERSION,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
  SessionReplayMaskingMode,
  SessionReplayTriggerReason,
} from "../src/Contract";
import { MobileReplayStartOptions, ReplayFetchResponse } from "../src/Config";
import {
  NativeAppMetadata,
  NativeViewTreeAdapter,
  NativeViewTreeNode,
} from "../src/NativeViewTree";
import { ReplayStorage } from "../src/Storage";

export class MemoryStorage implements ReplayStorage {
  public readonly values: Map<string, string> = new Map<string, string>();

  public async getItem(key: string): Promise<string | null> {
    return this.values.get(key) ?? null;
  }

  public async setItem(key: string, value: string): Promise<void> {
    this.values.set(key, value);
  }

  public async removeItem(key: string): Promise<void> {
    this.values.delete(key);
  }
}

export class FakeNativeViewTree implements NativeViewTreeAdapter {
  public captures: number = 0;
  public available: boolean = true;
  public tree: NativeViewTreeNode = {
    nativeId: 1,
    kind: "view",
    x: 0,
    y: 0,
    width: 390,
    height: 844,
    backgroundColor: "#ffffff",
    children: [
      {
        nativeId: 2,
        kind: "text",
        x: 16,
        y: 24,
        width: 120,
        height: 24,
        children: [],
      },
    ],
  };

  public isAvailable(): boolean {
    return this.available;
  }

  public async captureViewTree(): Promise<NativeViewTreeNode> {
    this.captures += 1;
    return this.tree;
  }

  public async getAppMetadata(): Promise<NativeAppMetadata> {
    return {
      appName: "Checkout",
      appVersion: "2.4.1",
      osName: "ios",
      osVersion: "18.0",
    };
  }

  /* Targets inside a masked or opaque view, which the replay never records. */
  public privateTargets: Set<number> = new Set<number>();
  /* Each target's testID and those around it, out to the replay root. */
  public testIds: Map<number, Array<string>> = new Map<number, Array<string>>();
  public testIdLookups: number = 0;

  public async isTouchTargetPrivate(
    targetTag: number,
    _replayRootTag: number,
  ): Promise<boolean> {
    return this.privateTargets.has(targetTag);
  }

  public async touchTargetTestIds(
    targetTag: number,
    _replayRootTag: number,
  ): Promise<Array<string>> {
    this.testIdLookups += 1;
    return this.testIds.get(targetTag) ?? [];
  }
}

/*
 * A native module that answers captureViewTreeIfChanged as Android's does
 * (#12459): null when the window has not drawn since that method last
 * walked the root, else a walk. captureViewTree walks without touching
 * that. captures counts every walk, either method's.
 */
export class RedrawingNativeViewTree extends FakeNativeViewTree {
  public unchangedAnswers: number = 0;
  private drawn: boolean = true;

  /* The window drew. */
  public redraw(): void {
    this.drawn = true;
  }

  /* Something on the screen changed, which the window draws to show. */
  public change(tree: NativeViewTreeNode): void {
    this.tree = tree;
    this.redraw();
  }

  public async captureViewTreeIfChanged(): Promise<NativeViewTreeNode | null> {
    if (!this.drawn) {
      this.unchangedAnswers += 1;
      return null;
    }
    this.drawn = false;
    return await this.captureViewTree();
  }
}

export class FakeAppState {
  public currentState: string = "active";
  private listeners: Set<(state: string) => void> = new Set();

  public addEventListener(
    _type: "change",
    listener: (state: string) => void,
  ): { remove(): void } {
    this.listeners.add(listener);
    return {
      remove: (): void => {
        return void this.listeners.delete(listener);
      },
    };
  }

  public emit(state: string): void {
    this.currentState = state;
    for (const listener of this.listeners) {
      listener(state);
    }
  }
}

/* React Native's Keyboard module, driven by the test. */
export class FakeKeyboard {
  public visible: boolean = false;
  private readonly listeners: Map<string, Set<() => void>> = new Map<
    string,
    Set<() => void>
  >();

  public addListener(
    eventName: "keyboardDidShow" | "keyboardDidHide",
    listener: () => void,
  ): { remove(): void } {
    const forEvent: Set<() => void> =
      this.listeners.get(eventName) ?? new Set<() => void>();
    forEvent.add(listener);
    this.listeners.set(eventName, forEvent);
    return {
      remove: (): void => {
        forEvent.delete(listener);
      },
    };
  }

  public isVisible(): boolean {
    return this.visible;
  }

  public show(): void {
    this.visible = true;
    this.emit("keyboardDidShow");
  }

  public hide(): void {
    this.visible = false;
    this.emit("keyboardDidHide");
  }

  public listenerCount(): number {
    let count: number = 0;
    for (const forEvent of this.listeners.values()) {
      count += forEvent.size;
    }
    return count;
  }

  private emit(eventName: string): void {
    for (const listener of Array.from(this.listeners.get(eventName) ?? [])) {
      listener();
    }
  }
}

export function response(
  status: number,
  body: unknown = {},
  headers: Record<string, string> = {},
): ReplayFetchResponse {
  const normalized: Record<string, string> = Object.fromEntries(
    Object.entries(headers).map(([key, value]: [string, string]) => {
      return [key.toLowerCase(), value];
    }),
  );
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: {
      get(name: string): string | null {
        return normalized[name.toLowerCase()] ?? null;
      },
    },
    async json(): Promise<unknown> {
      return body;
    },
  };
}

export function enabledConfig(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    enabled: true,
    recorderVersion: "13.0.4",
    maskingMode: "MaskSensitiveInputsOnly",
    captureTrigger: "Always",
    consentMode: "NotRequired",
    samplePercentage: 100,
    maskSelectors: [],
    blockSelectors: [],
    urlAllowlist: [],
    recordCanvas: false,
    captureUserIdentity: false,
    ignoreErrorPatterns: [],
    respectDoNotTrack: true,
    configEpoch: 7,
    directive: "continue",
    ...overrides,
  };
}

export function startOptions(
  overrides: Partial<MobileReplayStartOptions> = {},
): MobileReplayStartOptions {
  return {
    host: "https://oneuptime.example",
    token: "token",
    appIdentifier: "rum-app",
    mobileAppIdentifier: "com.example.checkout",
    ...overrides,
  };
}

export function envelope(
  overrides: Partial<SessionReplayChunkEnvelope> = {},
): SessionReplayChunkEnvelope {
  return {
    v: SESSION_REPLAY_WIRE_VERSION,
    appIdentifier: "rum-app",
    sessionId: "a".repeat(32),
    tabId: "b".repeat(32),
    chunkIndex: 0,
    sessionStartUnixMs: 1_000,
    clientSendUnixMs: 2_000,
    chunkStartOffsetMs: 0,
    chunkEndOffsetMs: 1_000,
    eventCount: 1,
    hasFullSnapshot: true,
    isFinal: false,
    recorderKind: MOBILE_RECORDER_KIND,
    schemaVersion: SESSION_REPLAY_SCHEMA_VERSION,
    rrwebVersion: "synthetic-1",
    recorderVersion: "13.0.4",
    maskingMode: SessionReplayMaskingMode.MaskAllText,
    consentState: "NotRequired",
    triggerReason: SessionReplayTriggerReason.Sampled,
    payloadEncoding: "gzip",
    payloadBytes: 0,
    url: "app://com.example.checkout/",
    routes: ["app://com.example.checkout/"],
    signals: {
      errorCount: 0,
      rageClickCount: 0,
      deadClickCount: 0,
      errorClickCount: 0,
      refreshRageCount: 0,
      routeCount: 0,
      clickCount: 0,
      customEventCount: 0,
    },
    fidelityNotices: [],
    droppedEvents: 0,
    flushFailures: 0,
    ...overrides,
  };
}

export async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

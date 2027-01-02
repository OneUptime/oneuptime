import { SessionReplayConfigResponse } from "Common/Types/Rum/SessionReplay";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { RecorderInitOptions, getChunkUrl } from "../src/Config";
import OfflineStore from "../src/OfflineStore";
import { OFFLINE_POLL_MS } from "../src/Transport";
import {
  freshIndexedDb,
  resetBrowserOnline,
  setBrowserOnline,
  settle,
  testEnvelope,
} from "./OfflineTestUtils";
import { definePrerendering, resetDocumentState } from "./TrustedEvents";

/*
 * A visitor who withdraws consent is forgotten at once, and the page they say
 * it on need not be one that records: recording may be off, the budget spent
 * or OneUptime out of reach, and the page may have stopped its recorder. What
 * earlier pages kept in the browser - the visitor's id, footage that waits
 * for a connection - is deleted all the same.
 */

const INIT_OPTIONS: RecorderInitOptions = {
  host: "https://oneuptime.com",
  token: "tok",
  appIdentifier: "app-1",
};

const SCOPE: string = `${getChunkUrl(INIT_OPTIONS)}#${INIT_OPTIONS.appIdentifier}`;

const QUEUE: string = "OneUptimeReplayQueue";
const API: string = "OneUptimeReplay";
const INIT: string = "__ONEUPTIME_SESSION_REPLAY__";
const STARTED: string = "__ONEUPTIME_SESSION_REPLAY_STARTED__";

const WITHDRAWAL: Array<unknown> = ["revokeConsent"];

const recordEveryone: SessionReplayConfigResponse = {
  enabled: true,
  recorderVersion: "latest",
  maskingMode: SessionReplayMaskingMode.MaskSensitiveInputsOnly,
  captureTrigger: SessionReplayCaptureTrigger.Always,
  consentMode: SessionReplayConsentMode.NotRequired,
  samplePercentage: 100,
  maskSelectors: [],
  blockSelectors: [],
  urlAllowlist: [],
  ignoreErrorPatterns: [],
  recordCanvas: false,
  captureUserIdentity: false,
  respectDoNotTrack: true,
  configEpoch: 1,
  directive: "continue",
};

const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
  string,
  unknown
>;

describe("a withdrawn consent on a page where nothing records", (): void => {
  let fetchMock: jest.Mock;

  const answer: (body: Record<string, unknown> | null) => void = (
    body: Record<string, unknown> | null,
  ): void => {
    fetchMock.mockResolvedValue({
      ok: body !== null,
      status: body === null ? 404 : 200,
      headers: {
        get: (): string | null => {
          return null;
        },
      },
      json: async (): Promise<unknown> => {
        return body;
      },
      text: async (): Promise<string> => {
        return "";
      },
    });
  };

  const setPrivacySignal: (value: boolean) => void = (value: boolean): void => {
    Object.defineProperty(window.navigator, "globalPrivacyControl", {
      configurable: true,
      value: value,
    });
  };

  /* As the docs tell a page to call the recorder before it has loaded. */
  const push: (command: Array<unknown>) => void = (
    command: Array<unknown>,
  ): void => {
    globalRecord[QUEUE] = globalRecord[QUEUE] || [];
    (globalRecord[QUEUE] as Array<unknown>).push(command);
  };

  /* What a page that recorded, and lost its connection, leaves behind. */
  const leaveRecording: () => Promise<void> = async (): Promise<void> => {
    for (const key of ["visitor", "session", "user", "reloads"]) {
      window.localStorage.setItem(`oneuptime.replay.${key}`, key);
    }

    window.sessionStorage.setItem("oneuptime.replay.tab", "tab");
    new OfflineStore(SCOPE).put([{ envelope: testEnvelope(), payload: "[]" }]);
    await settle();
  };

  /* Kept by the page itself: here OneUptime's Dashboard, which records too. */
  const OWN_KEY: string = "oneuptime.replay.prefs";

  const isForgotten: () => Promise<boolean> = async (): Promise<boolean> => {
    await settle();

    return (
      [window.localStorage, window.sessionStorage].every(
        (storage: Storage): boolean => {
          return storage.length === 1 && storage.getItem(OWN_KEY) === "own";
        },
      ) && (await new OfflineStore(SCOPE).takeAll()).length === 0
    );
  };

  const script: () => HTMLScriptElement = (): HTMLScriptElement => {
    return document.querySelector("script") as HTMLScriptElement;
  };

  const runLoader: () => Promise<void> = async (): Promise<void> => {
    jest.resetModules();
    await import("../src/Loader");
    await settle();
  };

  const importArtifact: () => Promise<
    typeof import("../src/Index")
  > = async (): Promise<typeof import("../src/Index")> => {
    jest.resetModules();

    return await import("../src/Index");
  };

  beforeEach((): void => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem(OWN_KEY, "own");
    window.sessionStorage.setItem(OWN_KEY, "own");
    document.head.innerHTML = "";
    document.body.innerHTML = "<p>Privacy settings</p>";
    freshIndexedDb();
    setPrivacySignal(false);

    globalRecord[INIT] = INIT_OPTIONS;
    delete globalRecord["CompressionStream"];
    delete globalRecord[QUEUE];
    delete globalRecord[API];
    delete globalRecord[STARTED];

    fetchMock = jest.fn();
    globalRecord["fetch"] = fetchMock;
    answer(recordEveryone as unknown as Record<string, unknown>);
  });

  afterEach((): void => {
    delete globalRecord[INIT];
    delete globalRecord[QUEUE];
    delete globalRecord[API];
    delete globalRecord[STARTED];
    setPrivacySignal(false);
    resetDocumentState();
    resetBrowserOnline();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  /* Every way the loader has of ending without a recorder. */
  const STAND_DOWNS: Array<[string, () => void, (() => void)?]> = [
    [
      "the script tag is not set up",
      (): void => {
        delete globalRecord[INIT];
        jest.spyOn(console, "warn").mockImplementation((): void => {});
      },
    ],
    [
      "the visitor asks not to be tracked",
      (): void => {
        setPrivacySignal(true);
      },
    ],
    [
      "recording is off or its budget is spent",
      (): void => {
        answer({ ...recordEveryone, enabled: false, directive: "stop" });
      },
    ],
    [
      "the server says stop",
      (): void => {
        answer({ ...recordEveryone, directive: "stop" });
      },
    ],
    [
      "OneUptime cannot be reached",
      (): void => {
        fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
      },
    ],
    [
      "the policy names no recorder there is",
      (): void => {
        answer({ ...recordEveryone, recorderVersion: "1.0" });
      },
    ],
    [
      "the recorder is blocked",
      (): void => {},
      (): void => {
        script().onerror!(new Event("error"));
      },
    ],
    [
      "something else answers for the recorder",
      (): void => {},
      (): void => {
        script().onload!(new Event("load"));
      },
    ],
  ];

  describe.each(STAND_DOWNS)(
    "because %s",
    (
      _reason: string,
      arrange: () => void,
      finish: () => void = (): void => {},
    ): void => {
      it.each(["before", "after"])(
        "forgets the visitor who withdrew %s that was known",
        async (when: string): Promise<void> => {
          await leaveRecording();
          arrange();

          if (when === "before") {
            push(["identify", "alice"]);
            push(WITHDRAWAL);
          }

          await runLoader();
          finish();

          if (when === "after") {
            expect(await isForgotten()).toBe(false);
            await leaveRecording();
            push(["identify", "alice"]);
            push(WITHDRAWAL);
          }

          expect(await isForgotten()).toBe(true);

          /* For a recorder that a later call may still start. */
          expect(globalRecord[QUEUE]).toEqual([
            ["identify", "alice"],
            WITHDRAWAL,
          ]);
        },
      );
    },
  );

  it("forgets the id of a visitor who was not sampled", async (): Promise<void> => {
    window.localStorage.setItem("oneuptime.replay.visitor", "visitor");
    answer({ ...recordEveryone, samplePercentage: 0 });

    await runLoader();
    push(WITHDRAWAL);

    expect(await isForgotten()).toBe(true);
  });

  it("keeps what is stored when nothing is withdrawn", async (): Promise<void> => {
    await leaveRecording();
    push(["grantConsent"]);
    setPrivacySignal(true);

    await runLoader();
    push(["stop"]);
    push(["pause"]);
    (globalRecord[QUEUE] as Array<unknown>).push("revokeConsent", null);
    await settle();

    expect(window.localStorage.getItem("oneuptime.replay.visitor")).toBe(
      "visitor",
    );
    expect(await new OfflineStore(SCOPE).takeAll()).toHaveLength(1);
  });

  /* Nobody has seen the page yet, and mostly nobody will. */
  it("waits for a prerendered page to be opened", async (): Promise<void> => {
    await leaveRecording();
    definePrerendering(true);
    setPrivacySignal(true);
    push(WITHDRAWAL);

    await runLoader();
    push(WITHDRAWAL);

    expect(window.localStorage.getItem("oneuptime.replay.visitor")).toBe(
      "visitor",
    );

    definePrerendering(false);
    document.dispatchEvent(new Event("prerenderingchange"));

    expect(await isForgotten()).toBe(true);
  });

  describe("that hosts the recorder itself", (): void => {
    const withdrawals: Array<
      [string, (index: typeof import("../src/Index")) => void]
    > = [
      [
        "calls the recorder",
        (index: typeof import("../src/Index")): void => {
          index.revokeConsent();
        },
      ],
      [
        "queues the call",
        (): void => {
          push(WITHDRAWAL);
        },
      ],
    ];

    it.each(withdrawals)(
      "forgets the visitor when it %s and there is no policy",
      async (
        _how: string,
        withdraw: (index: typeof import("../src/Index")) => void,
      ): Promise<void> => {
        const index: typeof import("../src/Index") = await importArtifact();

        await leaveRecording();
        answer(null);
        await index.start(INIT_OPTIONS);
        withdraw(index);

        expect(await isForgotten()).toBe(true);
      },
    );

    it.each(withdrawals)(
      "forgets the visitor when it %s and the policy says stop",
      async (
        _how: string,
        withdraw: (index: typeof import("../src/Index")) => void,
      ): Promise<void> => {
        const index: typeof import("../src/Index") = await importArtifact();

        await leaveRecording();
        index.bootstrap(INIT_OPTIONS, { ...recordEveryone, directive: "stop" });
        withdraw(index);

        expect(await isForgotten()).toBe(true);
      },
    );

    it.each(withdrawals)(
      "forgets the visitor when it %s and the visitor asks not to be tracked",
      async (
        _how: string,
        withdraw: (index: typeof import("../src/Index")) => void,
      ): Promise<void> => {
        const index: typeof import("../src/Index") = await importArtifact();

        await leaveRecording();
        setPrivacySignal(true);
        index.bootstrap(INIT_OPTIONS, recordEveryone);
        withdraw(index);

        expect(await isForgotten()).toBe(true);
      },
    );

    it.each(withdrawals)(
      "forgets the visitor when it %s after a stop that came before the start",
      async (
        _how: string,
        withdraw: (index: typeof import("../src/Index")) => void,
      ): Promise<void> => {
        const index: typeof import("../src/Index") = await importArtifact();

        push(["stop"]);
        index.bootstrap(INIT_OPTIONS, recordEveryone);
        await leaveRecording();
        withdraw(index);

        expect(await isForgotten()).toBe(true);
      },
    );

    it("still tells the recorder that a later start() brings", async (): Promise<void> => {
      const index: typeof import("../src/Index") = await importArtifact();

      answer(null);
      await index.start(INIT_OPTIONS);
      push(WITHDRAWAL);

      answer(recordEveryone as unknown as Record<string, unknown>);
      await index.start(INIT_OPTIONS);

      expect(index.getDiagnostics().decisions?.uploadBlockedBy).toBe("consent");
      index.stop();
    });
  });

  /*
   * stop() finishes the recording: what waits for the connection is still to
   * be uploaded. Unless the visitor withdraws meanwhile.
   */
  describe("after stop()", (): void => {
    const recordThenStop: () => Promise<
      typeof import("../src/Index")
    > = async (): Promise<typeof import("../src/Index")> => {
      const index: typeof import("../src/Index") = await importArtifact();

      jest.useFakeTimers();
      index.bootstrap(INIT_OPTIONS, recordEveryone);
      await settle();
      fetchMock.mockClear();

      setBrowserOnline(false);
      document.body.append("recorded while offline");
      await settle();
      index.stop();
      await settle();

      expect(fetchMock).not.toHaveBeenCalled();
      expect(OfflineStore.hasPending()).toBe(true);

      return index;
    };

    const comeBackOnline: () => Promise<string> = async (): Promise<string> => {
      setBrowserOnline(true);

      for (let turn: number = 0; turn < 4; turn++) {
        jest.advanceTimersByTime(OFFLINE_POLL_MS);
        await settle();
      }

      return fetchMock.mock.calls
        .map((call: Array<unknown>): string => {
          return new TextDecoder().decode(
            (call[1] as { body: Uint8Array }).body,
          );
        })
        .join("");
    };

    it("forgets the visitor, and uploads nothing that was waiting", async (): Promise<void> => {
      const index: typeof import("../src/Index") = await recordThenStop();

      index.revokeConsent();

      expect(await isForgotten()).toBe(true);
      expect(await comeBackOnline()).toBe("");
    });

    it("does the same when the call is queued", async (): Promise<void> => {
      await recordThenStop();
      push(WITHDRAWAL);

      expect(await isForgotten()).toBe(true);
      expect(await comeBackOnline()).toBe("");
    });

    it("uploads what was waiting when nobody withdrew", async (): Promise<void> => {
      await recordThenStop();

      expect(await comeBackOnline()).toContain("recorded while offline");
    });
  });
});

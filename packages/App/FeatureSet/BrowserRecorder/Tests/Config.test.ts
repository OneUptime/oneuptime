import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import { SESSION_REPLAY_RECORDER_CAPABILITIES } from "Common/Types/Rum/SessionReplay";
import Consent from "../src/Consent";
import Config, {
  LATEST_RECORDER_VERSION,
  LoaderConfig,
  RecorderInitOptions,
  getArtifactUrl,
  getChunkUrl,
  getRecorderCapabilities,
} from "../src/Config";

describe("Config", (): void => {
  const validBody: Record<string, unknown> = {
    enabled: true,
    recorderVersion: LATEST_RECORDER_VERSION,
    maskingMode: SessionReplayMaskingMode.MaskInputsOnly,
    captureTrigger: SessionReplayCaptureTrigger.Always,
    consentMode: SessionReplayConsentMode.NotRequired,
    samplePercentage: 12.5,
    maskSelectors: [".pii", 7],
    blockSelectors: [],
    urlAllowlist: ["coupon"],
    ignoreErrorPatterns: ["ResizeObserver loop"],
    recordCanvas: true,
    captureUserIdentity: true,
    respectDoNotTrack: false,
    configEpoch: 42,
    directive: "throttle",
    recorderIntegrity: "sha384-abc",
  };

  afterEach((): void => {
    document.head.innerHTML = "";
    delete (window as unknown as Record<string, unknown>)[
      "__ONEUPTIME_SESSION_REPLAY__"
    ];
  });

  describe("readInitOptions", (): void => {
    it("reads a global config object", (): void => {
      (window as unknown as Record<string, unknown>)[
        "__ONEUPTIME_SESSION_REPLAY__"
      ] = {
        host: "https://oneuptime.com/",
        token: "tok",
        appIdentifier: "app",
        userRef: "user-1",
      };

      const options: RecorderInitOptions | null = Config.readInitOptions();

      /*
       * respectDoNotTrack is ABSENT, not true: a page that says nothing has
       * said nothing, and Consent.isRecordingPermitted then lets the server
       * policy decide. Coercing it to true here made the tri-state the
       * loader, Consent and the docs all describe unreachable from a page.
       */
      expect(options).toEqual({
        host: "https://oneuptime.com",
        token: "tok",
        appIdentifier: "app",
        userRef: "user-1",
      });
      expect(options?.respectDoNotTrack).toBeUndefined();
    });

    it("reads script tag data attributes", (): void => {
      document.head.innerHTML =
        '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

      const options: RecorderInitOptions | null = Config.readInitOptions();

      expect(options?.host).toBe("https://x.example.com");
      expect(options?.appIdentifier).toBe("a");

      /* No attribute, no page opinion; the DNT signal is still honoured. */
      expect(options?.respectDoNotTrack).toBeUndefined();
      expect(
        Consent.isRecordingPermitted(options?.respectDoNotTrack, true, {
          doNotTrack: "1",
        } as unknown as Navigator),
      ).toBe(false);
    });

    it("carries an explicit honour-DNT attribute as a page decision", (): void => {
      document.head.innerHTML =
        '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-respect-do-not-track="true"></script>';

      expect(Config.readInitOptions()?.respectDoNotTrack).toBe(true);
    });

    it("allows the page to opt out of honouring DNT explicitly", (): void => {
      document.head.innerHTML =
        '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-respect-do-not-track="false"></script>';

      expect(Config.readInitOptions()?.respectDoNotTrack).toBe(false);
    });

    /*
     * No options means do nothing. Guessing an ingest host would mean posting
     * end-user screen content to an endpoint nobody configured.
     */
    it("returns null when a required field is missing", (): void => {
      document.head.innerHTML = '<script data-oneuptime-token="t"></script>';

      expect(Config.readInitOptions()).toBeNull();
    });

    /*
     * The documented install snippet is only token + app-identifier + src. It
     * has to work exactly as written: requiring an undocumented
     * data-oneuptime-host made the recorder silently do nothing for anyone
     * following the docs, which is how this was found - by running the demo
     * page against a real server and getting no recording and no error.
     */
    it("defaults the host to the origin the script was served from", (): void => {
      document.head.innerHTML =
        '<script src="https://replay.example.com/telemetry/session-replay/v1/recorder.js" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

      const options: RecorderInitOptions | null = Config.readInitOptions();

      expect(options).not.toBeNull();
      expect(options?.host).toBe("https://replay.example.com");
    });

    it("lets an explicit host win, for customers proxying the script", (): void => {
      document.head.innerHTML =
        '<script src="https://cdn.example.com/recorder.js" data-oneuptime-host="https://oneuptime.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

      expect(Config.readInitOptions()?.host).toBe(
        "https://oneuptime.example.com",
      );
    });

    it("resolves a relative src against the page origin", (): void => {
      document.head.innerHTML =
        '<script src="/proxy/recorder.js" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

      const options: RecorderInitOptions | null = Config.readInitOptions();

      expect(options?.host).toBe(window.location.origin);
    });

    it("still returns null for an inline tag with no src and no host", (): void => {
      /*
       * Nothing to derive a host from, so recording must not start - the
       * fallback must never invent a destination for screen content.
       */
      document.head.innerHTML =
        '<script data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

      expect(Config.readInitOptions()).toBeNull();
    });

    /*
     * Offline mode writes what it could not upload to IndexedDB unless the
     * page says not to. Only an explicit "false" turns it off: storage is
     * on by default, so the option is absent otherwise.
     */
    describe("offline storage", (): void => {
      it("is left to the default when the page says nothing", (): void => {
        document.head.innerHTML =
          '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

        expect(Config.readInitOptions()?.offlineStorage).toBeUndefined();
      });

      it('is switched off by data-oneuptime-offline-storage="false"', (): void => {
        document.head.innerHTML =
          '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-offline-storage="false"></script>';

        expect(Config.readInitOptions()?.offlineStorage).toBe(false);
      });

      it("is switched off by offlineStorage: false on the init global", (): void => {
        (window as unknown as Record<string, unknown>)[
          "__ONEUPTIME_SESSION_REPLAY__"
        ] = {
          host: "https://oneuptime.com",
          token: "tok",
          appIdentifier: "app",
          offlineStorage: false,
        };

        expect(Config.readInitOptions()?.offlineStorage).toBe(false);
      });

      it("stays on for any other value", (): void => {
        for (const value of ["true", "", "0", "no", "off"]) {
          document.head.innerHTML = `<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-offline-storage="${value}"></script>`;

          expect(Config.readInitOptions()?.offlineStorage).toBeUndefined();
        }
      });
    });

    /*
     * The page's own app version (issue #6625): optional, and kept as the
     * server keeps it - trimmed, 64 characters at most, and dropped whole
     * when it holds a control character - so a version nobody typed never
     * reaches Product Analytics' breakdowns.
     */
    describe("app version", (): void => {
      function setGlobal(appVersion: unknown): void {
        (window as unknown as Record<string, unknown>)[
          "__ONEUPTIME_SESSION_REPLAY__"
        ] = {
          host: "https://oneuptime.com",
          token: "tok",
          appIdentifier: "app",
          appVersion: appVersion,
        };
      }

      it("is absent when the page says nothing, so the options are what they always were", (): void => {
        document.head.innerHTML =
          '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a"></script>';

        const options: RecorderInitOptions | null = Config.readInitOptions();

        expect(options).not.toBeNull();
        expect(Object.keys(options || {})).not.toContain("appVersion");
      });

      it("is read from data-oneuptime-app-version", (): void => {
        document.head.innerHTML =
          '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-app-version="2.3.1"></script>';

        expect(Config.readInitOptions()?.appVersion).toBe("2.3.1");
      });

      it("is read from appVersion on the init global", (): void => {
        setGlobal("2026.11.18-rc1+build.5");

        expect(Config.readInitOptions()?.appVersion).toBe(
          "2026.11.18-rc1+build.5",
        );
      });

      it("is trimmed and cut to 64 characters", (): void => {
        setGlobal(`  ${"9".repeat(80)}  `);

        expect(Config.readInitOptions()?.appVersion).toBe("9".repeat(64));
      });

      it("keeps a version written in any script", (): void => {
        setGlobal("1.0.0-β (версия)");

        expect(Config.readInitOptions()?.appVersion).toBe("1.0.0-β (версия)");
      });

      it("drops a value holding a control character, an empty one, and anything not a string", (): void => {
        for (const value of [
          "2.3.1\n<script>",
          "1.0\u0000",
          "v\u007f2",
          "   ",
          "",
          2.31,
          null,
          { version: "1" },
        ]) {
          setGlobal(value);

          const options: RecorderInitOptions | null = Config.readInitOptions();

          expect(options).not.toBeNull();
          expect(options?.appVersion).toBeUndefined();
        }
      });

      it("never stops the recorder from starting", (): void => {
        document.head.innerHTML =
          '<script data-oneuptime-host="https://x.example.com" data-oneuptime-token="t" data-oneuptime-app-identifier="a" data-oneuptime-app-version="&#9;"></script>';

        const options: RecorderInitOptions | null = Config.readInitOptions();

        expect(options?.appIdentifier).toBe("a");
        expect(options?.appVersion).toBeUndefined();
      });
    });
  });

  describe("validateConfig", (): void => {
    it("accepts a complete body", (): void => {
      const config: LoaderConfig | null = Config.validateConfig(validBody);

      expect(config).toEqual({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        maskingMode: SessionReplayMaskingMode.MaskInputsOnly,
        captureTrigger: SessionReplayCaptureTrigger.Always,
        consentMode: SessionReplayConsentMode.NotRequired,
        samplePercentage: 12.5,

        /* The numeric entry is dropped, not coerced. */
        maskSelectors: [".pii"],
        blockSelectors: [],
        urlAllowlist: ["coupon"],
        ignoreErrorPatterns: ["ResizeObserver loop"],
        recordCanvas: true,
        captureUserIdentity: true,
        respectDoNotTrack: false,
        configEpoch: 42,
        directive: "throttle",
        recorderIntegrity: "sha384-abc",

        /*
         * The unvalidated body rides along for the ARTIFACT to normalise
         * the fields the loader does not spend bytes validating. Same
         * object, not a copy - the loader must not pay for a clone.
         */
        raw: validBody,
      });

      expect(config?.raw).toBe(validBody);
    });

    it("refuses a body that does not say enabled", (): void => {
      expect(
        Config.validateConfig({ recorderVersion: LATEST_RECORDER_VERSION }),
      ).toBeNull();
      expect(
        Config.validateConfig({
          enabled: false,
          recorderVersion: LATEST_RECORDER_VERSION,
        }),
      ).toBeNull();
      expect(
        Config.validateConfig({
          enabled: "true",
          recorderVersion: LATEST_RECORDER_VERSION,
        }),
      ).toBeNull();
    });

    it("refuses a body with no recorder artifact label", (): void => {
      expect(Config.validateConfig({ enabled: true })).toBeNull();
    });

    /*
     * recorderVersion is interpolated straight into an artifact URL path, so
     * "non-empty string" was not enough: a config value of "../../../admin"
     * produced a <script src> pointing somewhere else entirely on the ingest
     * origin. Only exact lowercase `latest` is accepted.
     */
    it("refuses every recorder label except exact lowercase latest", (): void => {
      const rejected: Array<string> = [
        "../../../admin",
        "1.0.0/../../evil",
        "1.0.0?x=1",
        "1.0.0#frag",
        "1.0.0+sha384.digest",
        "1.0.0-sha384-abc=",
        "v1.0.0",
        "1.0",
        "Latest",
        "1.0.0 ",
        "1.0.0/recorder.js",
        "//evil.example.com/x",
        "1.0.0",
        "12.0.0-beta.1",
        `11.7.3-sha384-${"a".repeat(96)}`,
      ];

      for (const version of rejected) {
        expect(
          Config.validateConfig({ enabled: true, recorderVersion: version }),
        ).toBeNull();
        expect(Config.isValidRecorderVersion(version)).toBe(false);
      }
    });

    it("accepts only the exact latest artifact label", (): void => {
      expect(Config.isValidRecorderVersion(LATEST_RECORDER_VERSION)).toBe(true);
      expect(
        Config.validateConfig({
          enabled: true,
          recorderVersion: LATEST_RECORDER_VERSION,
        })?.recorderVersion,
      ).toBe(LATEST_RECORDER_VERSION);
    });

    it("refuses a non-object body", (): void => {
      expect(Config.validateConfig(null)).toBeNull();
      expect(Config.validateConfig("enabled")).toBeNull();
    });

    /*
     * Every unrecognised value resolves to the SAFE option, never the useful
     * one. A garbled config must not be able to turn masking off.
     */
    it("defaults an unknown masking mode to MaskAllText", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        maskingMode: "MaskNothing",
      });

      expect(config?.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
    });

    it("honours MaskSensitiveInputsOnly", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        maskingMode: SessionReplayMaskingMode.MaskSensitiveInputsOnly,
      });

      expect(config?.maskingMode).toBe(
        SessionReplayMaskingMode.MaskSensitiveInputsOnly,
      );
    });

    it("does not fall back to the default mode, only to the strictest one", (): void => {
      /*
       * MaskSensitiveInputsOnly is the product default, which makes it a
       * tempting fallback. It must not be one: this branch exists for a
       * config from a NEWER server than this recorder build, or a tampered
       * response, and neither should be able to relax masking below what
       * this build can actually enforce.
       */
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        maskingMode: "MaskAlmostNothing",
      });

      expect(config?.maskingMode).not.toBe(
        SessionReplayMaskingMode.MaskSensitiveInputsOnly,
      );
      expect(config?.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
    });

    it("defaults an unknown consent mode to RequireExplicit", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        consentMode: "Whatever",
      });

      expect(config?.consentMode).toBe(
        SessionReplayConsentMode.RequireExplicit,
      );
    });

    it("defaults an unknown capture trigger to OnErrorOrFrustration", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        captureTrigger: "OnRageClickOnly",
      });

      expect(config?.captureTrigger).toBe(
        SessionReplayCaptureTrigger.OnErrorOrFrustration,
      );
    });

    /*
     * recorder-core-12. A MISSING field is an older server, not a
     * downgrade, and the recorder used to answer it with the strictest
     * option on every axis at once: OnErrorOrFrustration + 0% +
     * RequireExplicit is a recorder that records into memory, uploads
     * nothing and waits for a grantConsent() nobody calls - while the
     * Dashboard shows Always / 100% / NotRequired. The defaults for an
     * absent field must be the product defaults, i.e. the RumApplication
     * column defaults.
     */
    describe("missing policy fields take the product defaults", (): void => {
      const minimal: Record<string, unknown> = {
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
      };

      it("captureTrigger -> Always", (): void => {
        expect(Config.validateConfig(minimal)?.captureTrigger).toBe(
          SessionReplayCaptureTrigger.Always,
        );
      });

      it("samplePercentage -> 100", (): void => {
        expect(Config.validateConfig(minimal)?.samplePercentage).toBe(100);
      });

      it("consentMode -> NotRequired", (): void => {
        expect(Config.validateConfig(minimal)?.consentMode).toBe(
          SessionReplayConsentMode.NotRequired,
        );
      });

      it("maskingMode -> MaskSensitiveInputsOnly", (): void => {
        expect(Config.validateConfig(minimal)?.maskingMode).toBe(
          SessionReplayMaskingMode.MaskSensitiveInputsOnly,
        );
      });

      it("is never the record-into-memory-upload-nothing combination", (): void => {
        const config: LoaderConfig | null = Config.validateConfig(minimal);

        expect(
          config?.captureTrigger ===
            SessionReplayCaptureTrigger.OnErrorOrFrustration &&
            config?.samplePercentage === 0,
        ).toBe(false);
        expect(config?.consentMode).not.toBe(
          SessionReplayConsentMode.RequireExplicit,
        );
      });

      /*
       * The other half of the rule: a value that IS present but cannot be
       * read is not an older server, it is a body this build must not
       * trust, and it fails closed exactly as before.
       */
      it("still fails closed on a present-but-unreadable sample percentage", (): void => {
        for (const hostile of ["50", null, NaN, true, {}]) {
          expect(
            Config.validateConfig({ ...minimal, samplePercentage: hostile })
              ?.samplePercentage,
          ).toBe(0);
        }
      });

      it("still fails closed on present-but-unknown enum values", (): void => {
        const config: LoaderConfig | null = Config.validateConfig({
          ...minimal,
          maskingMode: "MaskNothing",
          consentMode: "ImpliedByVisit",
          captureTrigger: "Sometimes",
        });

        expect(config?.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
        expect(config?.consentMode).toBe(
          SessionReplayConsentMode.RequireExplicit,
        );
        expect(config?.captureTrigger).toBe(
          SessionReplayCaptureTrigger.OnErrorOrFrustration,
        );
      });

      it("still honours every explicit value over the default", (): void => {
        const config: LoaderConfig | null = Config.validateConfig({
          ...minimal,
          captureTrigger: SessionReplayCaptureTrigger.OnErrorOrFrustration,
          samplePercentage: 0,
          consentMode: SessionReplayConsentMode.RequireExplicit,
          maskingMode: SessionReplayMaskingMode.MaskAllText,
        });

        expect(config?.captureTrigger).toBe(
          SessionReplayCaptureTrigger.OnErrorOrFrustration,
        );
        expect(config?.samplePercentage).toBe(0);
        expect(config?.consentMode).toBe(
          SessionReplayConsentMode.RequireExplicit,
        );
        expect(config?.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
      });
    });

    it("defaults respectDoNotTrack to true when absent", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
      });

      expect(config?.respectDoNotTrack).toBe(true);
    });

    it("defaults an unknown directive to continue", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
        directive: "explode",
      });

      expect(config?.directive).toBe("continue");
    });

    it("omits recorderIntegrity rather than setting it to undefined", (): void => {
      const config: LoaderConfig | null = Config.validateConfig({
        enabled: true,
        recorderVersion: LATEST_RECORDER_VERSION,
      });

      expect(
        Object.prototype.hasOwnProperty.call(
          config as unknown as Record<string, unknown>,
          "recorderIntegrity",
        ),
      ).toBe(false);
    });
  });

  /*
   * Advertised on chunk 0 so the player can say "this recording predates
   * click labels" instead of rendering an empty tab. Informational, but
   * it must be honest: a recording made with vitals switched off must
   * not claim them.
   */
  describe("getRecorderCapabilities", (): void => {
    it("advertises the shared capability list by default", (): void => {
      expect(getRecorderCapabilities()).toEqual([
        ...SESSION_REPLAY_RECORDER_CAPABILITIES,
      ]);
      expect(getRecorderCapabilities({})).toEqual([
        ...SESSION_REPLAY_RECORDER_CAPABILITIES,
      ]);
      expect(getRecorderCapabilities({ captureWebVitals: true })).toContain(
        "web-vitals",
      );
    });

    it("drops web-vitals when the config switched them off", (): void => {
      const advertised: Array<string> = getRecorderCapabilities({
        captureWebVitals: false,
      });

      expect(advertised).not.toContain("web-vitals");
      expect(advertised).toEqual(
        SESSION_REPLAY_RECORDER_CAPABILITIES.filter(
          (capability: string): boolean => {
            return capability !== "web-vitals";
          },
        ),
      );
    });

    it("hands out a copy the caller may mutate", (): void => {
      const advertised: Array<string> = getRecorderCapabilities();

      advertised.push("time-travel");

      expect(getRecorderCapabilities()).not.toContain("time-travel");
      expect(SESSION_REPLAY_RECORDER_CAPABILITIES).not.toContain("time-travel");
    });
  });

  describe("urls and headers", (): void => {
    const options: RecorderInitOptions = {
      host: "https://oneuptime.com",
      token: "secret-token",
      appIdentifier: "app-1",
    };

    it("builds the config, chunk and artifact urls", (): void => {
      /*
       * All three carry the /telemetry prefix. The bare paths resolve on the
       * server (the router is mounted at "/" too) but NOT in a browser against
       * a real deployment: nginx's catch-all sends /session-replay/... to the
       * Home app, which 404s, while the CORS preflight still succeeds. The
       * recorder then stops with no error. Verified against a live server.
       */
      expect(Config.getConfigUrl(options)).toBe(
        "https://oneuptime.com/telemetry/session-replay/v1/config",
      );
      expect(getChunkUrl(options)).toBe(
        "https://oneuptime.com/telemetry/session-replay/v1/chunk",
      );
      expect(getArtifactUrl(options, LATEST_RECORDER_VERSION)).toBe(
        "https://oneuptime.com/telemetry/session-replay/latest/recorder.js",
      );
    });

    it("prefixes every server path with /telemetry", (): void => {
      /*
       * A guard rather than three separate assertions: any new endpoint added
       * here must carry the prefix, or it will 404 in production only.
       */
      for (const url of [
        Config.getConfigUrl(options),
        getChunkUrl(options),
        getArtifactUrl(options, LATEST_RECORDER_VERSION),
      ]) {
        expect(url).toContain("/telemetry/session-replay");
      }
    });

    /*
     * Defence in depth behind validateConfig: nothing may assemble a script
     * URL from a label other than exact lowercase `latest`.
     */
    it("refuses to build an artifact url from a traversing version", (): void => {
      expect(getArtifactUrl(options, "../../../admin")).toBeNull();
      expect(getArtifactUrl(options, "")).toBeNull();
      expect(getArtifactUrl(options, "1.0.0/../../../etc/passwd")).toBeNull();
    });

    /*
     * The app identifier travels as a HEADER because all three ingest-time
     * gates need it while the body is still an undecoded gzip buffer.
     */
    it("sends the token and the app identifier as headers", (): void => {
      expect(Config.getIngestHeaders(options)).toEqual({
        "x-oneuptime-token": "secret-token",
        "x-oneuptime-app-identifier": "app-1",
      });
    });
  });

  describe("fetchConfig", (): void => {
    afterEach((): void => {
      jest.restoreAllMocks();
    });

    const options: RecorderInitOptions = {
      host: "https://oneuptime.com",
      token: "t",
      appIdentifier: "a",
    };

    it("returns the validated config on success", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      const config: LoaderConfig | null = await Config.fetchConfig(options);

      expect(config?.recorderVersion).toBe(LATEST_RECORDER_VERSION);
      expect(fetchMock).toHaveBeenCalledTimes(1);

      /* No page userRef means no user-ref header at all. */
      expect(
        (fetchMock.mock.calls[0]?.[1]?.headers as Record<string, string>)[
          "x-oneuptime-user-ref"
        ],
      ).toBeUndefined();
    });

    /*
     * The targeted-capture handshake: the reference rides the CONFIG fetch
     * as a header, URI-component-encoded because fetch() THROWS on a
     * non-ISO-8859-1 header value - an emoji in a customer's user id must
     * not disable recording wholesale.
     */
    it("sends the userRef percent-encoded on the config fetch only", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      const config: LoaderConfig | null = await Config.fetchConfig({
        ...options,
        userRef: "jane+prod@例え.jp",
      });

      expect(config).not.toBeNull();

      const headers: Record<string, string> = fetchMock.mock.calls[0]?.[1]
        ?.headers as Record<string, string>;

      expect(headers["x-oneuptime-user-ref"]).toBe(
        encodeURIComponent("jane+prod@例え.jp"),
      );

      /* And the chunk-POST header set is untouched by the feature. */
      expect(Config.getIngestHeaders({ ...options, userRef: "jane" })).toEqual({
        "x-oneuptime-token": "t",
        "x-oneuptime-app-identifier": "a",
      });
    });

    /*
     * A LONE surrogate — a page that truncated a string through an emoji
     * — makes encodeURIComponent itself throw. That must skip targeting,
     * not reject fetchConfig: this function's contract is "resolves to
     * null on any failure", and an unhandled URIError here would surface
     * as an unhandled rejection on the customer's page.
     */
    it("a lone-surrogate userRef skips the header instead of throwing", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      const config: LoaderConfig | null = await Config.fetchConfig({
        ...options,
        userRef: "user-\ud800-truncated",
      });

      /* The fetch still happened and recording still configures... */
      expect(config).not.toBeNull();

      /* ...just without the targeting header. */
      expect(
        (fetchMock.mock.calls[0]?.[1]?.headers as Record<string, string>)[
          "x-oneuptime-user-ref"
        ],
      ).toBeUndefined();
    });

    /*
     * The server caps refs at 512 chars, and an unbounded page value can
     * push the request past HTTP header-size limits — killing the config
     * fetch and with it ALL recording. The loader slices before encoding.
     */
    it("truncates an oversized userRef to the server's 512-char cap", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      await Config.fetchConfig({
        ...options,
        userRef: "u".repeat(5000),
      });

      const sent: string = (
        fetchMock.mock.calls[0]?.[1]?.headers as Record<string, string>
      )["x-oneuptime-user-ref"] as string;

      expect(sent).toBe("u".repeat(512));
    });

    it("a non-ASCII userRef cannot make the config fetch throw", async (): Promise<void> => {
      /*
       * Real fetch rejects invalid header values synchronously; emulate
       * that so the encoding regression would be caught here.
       */
      const fetchMock: jest.Mock = jest.fn(
        (_url: string, init?: RequestInit): Promise<unknown> => {
          const headers: Record<string, string> = (init?.headers ||
            {}) as Record<string, string>;

          for (const value of Object.values(headers)) {
            for (let i: number = 0; i < value.length; i++) {
              /* Outside ISO-8859-1: real fetch throws a TypeError. */
              if (value.charCodeAt(i) > 0xff) {
                throw new TypeError("Invalid header value");
              }
            }
          }

          return Promise.resolve({
            ok: true,
            status: 200,
            json: async (): Promise<unknown> => {
              return validBody;
            },
          });
        },
      );

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      const config: LoaderConfig | null = await Config.fetchConfig({
        ...options,
        userRef: "😀-user-42",
      });

      expect(config).not.toBeNull();
    });

    it("fails closed on a non-2xx response", async (): Promise<void> => {
      (globalThis as unknown as Record<string, unknown>)["fetch"] = jest
        .fn()
        .mockResolvedValue({ ok: false, status: 503 });

      expect(await Config.fetchConfig(options)).toBeNull();
    });

    it("fails closed on a network error", async (): Promise<void> => {
      (globalThis as unknown as Record<string, unknown>)["fetch"] = jest
        .fn()
        .mockRejectedValue(new Error("offline"));

      expect(await Config.fetchConfig(options)).toBeNull();
    });

    it("fails closed on an unparseable body", async (): Promise<void> => {
      (globalThis as unknown as Record<string, unknown>)["fetch"] = jest
        .fn()
        .mockResolvedValue({
          ok: true,
          status: 200,
          json: async (): Promise<unknown> => {
            throw new Error("not json");
          },
        });

      expect(await Config.fetchConfig(options)).toBeNull();
    });

    it("never sends credentials", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      await Config.fetchConfig(options);

      const init: Record<string, unknown> = fetchMock.mock
        .calls[0]?.[1] as Record<string, unknown>;

      expect(init["credentials"]).toBe("omit");
    });

    /*
     * The server lets the browser keep an anonymous visitor's policy for a
     * minute (issue #12450). An ordinary fetch takes that copy; a
     * revalidating one - the loader's retry after the artifact a kept policy
     * named would not load - asks the server past it, and so replaces it.
     */
    it("takes the browser's kept policy unless told to revalidate", async (): Promise<void> => {
      const fetchMock: jest.Mock = jest.fn().mockResolvedValue({
        ok: true,
        status: 200,
        json: async (): Promise<unknown> => {
          return validBody;
        },
      });

      (globalThis as unknown as Record<string, unknown>)["fetch"] = fetchMock;

      expect(await Config.fetchConfig(options)).not.toBeNull();
      expect(await Config.fetchConfig(options, false)).not.toBeNull();
      expect(await Config.fetchConfig(options, true)).not.toBeNull();

      const cacheModes: Array<unknown> = fetchMock.mock.calls.map(
        (call: Array<unknown>): unknown => {
          return (call[1] as Record<string, unknown>)["cache"];
        },
      );

      expect(cacheModes).toEqual(["default", "default", "no-cache"]);
    });
  });
});

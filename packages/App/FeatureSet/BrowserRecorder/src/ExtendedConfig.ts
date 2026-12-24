import { LoaderConfig } from "./Config";
import {
  SessionReplayFrustrationSignalsConfig,
  readSessionReplayFrustrationSignalsConfig,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import {
  SessionReplayPageRules,
  readSessionReplayPageRules,
} from "Common/Types/Rum/SessionReplayPageRules";
import { normalizeSessionReplayReadablePropertyKeys } from "Common/Types/Rum/SessionReplayReadableProperties";

/*
 * Normalisation for the config fields the ARTIFACT acts on but the loader
 * stub does not validate.
 *
 * The loader lives under a hard byte budget, so its validateConfig only
 * spends bytes on fields the loader itself gates on; everything else rides
 * through as the unvalidated LoaderConfig.raw passthrough. This module is
 * the other half of that bargain: every read below must survive a hostile
 * or absent value, and every default is the feature-OFF one — no origins,
 * no budgets, not targeted. A cached stub from before the passthrough
 * existed hands us a config with no `raw` at all, and that must mean
 * "these features are off", never a crash.
 *
 * The one exception is captureWebVitals, which defaults ON. Vitals are
 * informational (at most five events per page, never a trigger, never a
 * byte of page content), the product wants them on every recording, and
 * a server too old to send the field is exactly the server whose
 * customers would otherwise never see one. Only a literal false turns it
 * off; the budgets stay 0 = off, independent of it.
 *
 * Bundled into the recorder artifact only. The loader must never import
 * this file — SourceHygiene.test.ts pins the stub's module list.
 */

export interface ExtendedReplayConfig {
  /*
   * Cross-origin APIs that may receive an injected traceparent. Empty =
   * none; the page's own origin is governed by the switch below.
   */
  tracePropagationOrigins: Array<string>;

  /*
   * Requests to the page's own origin carry traceparent + tracestate with
   * the session id while the session uploads. The server sends an
   * explicit boolean (true by default, false in the disabled response);
   * anything but a literal true - an older server, a cached stub with no
   * passthrough - is OFF, like every other field here.
   */
  sameOriginTracePropagation: boolean;

  /* Performance budgets in milliseconds; 0 disables each trigger. */
  lcpBudgetMs: number;
  longTaskBudgetMs: number;
  slowRequestBudgetMs: number;

  /*
   * Emit LCP / FCP / CLS / INP / TTFB as informational web-vital events,
   * regardless of the budgets above. On unless the server says false.
   */
  captureWebVitals: boolean;

  /* This boot matched a "record this user's next session" target. */
  isTargeted: boolean;

  /*
   * What counts as frustration in this application: the built-in rules and
   * the application's own signals. The second exception to "absent means
   * off": a server too old to send it gets the built-in rules, which is
   * what every recorder before it detected, never no detection at all.
   */
  frustrationSignals: SessionReplayFrustrationSignalsConfig;

  /*
   * Which pages a recording may hold (issue #7502). Absent - an older
   * server, a cached stub - every page, which is what every recorder before
   * it recorded. There but unreadable, none: a privacy setting this build
   * cannot read never records more than it would have.
   */
  pageRules: SessionReplayPageRules;

  /*
   * Readable event properties (issue #7501): the property keys whose short
   * token values stay as written. Absent or unreadable: none, so every
   * value is masked as before.
   */
  readableEventPropertyKeys: Array<string>;

  /*
   * Why the server lets no session be recorded while the recorder runs for
   * the product analytics events alone, in the words of the config
   * response's disabledDetail: the project's plan (issue #20436) or a spent
   * budget (issue #20653). Null when sessions may be recorded.
   */
  sessionReplayDisabledDetail: string | null;

  /* When that budget clears. Null when it is no budget. */
  budgetResetsAt: string | null;
}

export function readExtendedConfig(
  config: LoaderConfig | null | undefined,
): ExtendedReplayConfig {
  /*
   * Prefer the raw body; fall back to the config object itself so a test
   * (or a future loader that does validate these) can also feed us.
   */
  const source: Record<string, unknown> =
    config && config.raw && typeof config.raw === "object"
      ? config.raw
      : ((config || {}) as unknown as Record<string, unknown>);

  return {
    tracePropagationOrigins: readStringArray(source["tracePropagationOrigins"]),
    sameOriginTracePropagation: source["sameOriginTracePropagation"] === true,
    lcpBudgetMs: readBudgetMs(source["lcpBudgetMs"]),
    longTaskBudgetMs: readBudgetMs(source["longTaskBudgetMs"]),
    slowRequestBudgetMs: readBudgetMs(source["slowRequestBudgetMs"]),
    captureWebVitals: source["captureWebVitals"] !== false,
    isTargeted: source["isTargeted"] === true,
    frustrationSignals: readSessionReplayFrustrationSignalsConfig(
      source["frustrationSignals"],
    ),
    pageRules: readSessionReplayPageRules(source["pageRules"]),
    readableEventPropertyKeys: normalizeSessionReplayReadablePropertyKeys(
      source["readableEventPropertyKeys"],
    ),
    sessionReplayDisabledDetail: readText(
      source["sessionReplayDisabledDetail"],
    ),
    budgetResetsAt: readText(source["budgetResetsAt"]),
  };
}

function readText(value: unknown): string | null {
  return typeof value === "string" && value ? value : null;
}

/*
 * A budget is a positive finite number of milliseconds or it is off.
 * Negative, NaN, Infinity and non-numbers all normalise to 0 (disabled)
 * rather than to something a comparison could misread as "always fire".
 */
function readBudgetMs(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return 0;
  }

  return value;
}

function readStringArray(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.filter((entry: unknown): entry is string => {
    return typeof entry === "string" && entry.length > 0;
  });
}

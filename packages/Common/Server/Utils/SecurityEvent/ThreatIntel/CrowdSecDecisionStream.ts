import BadDataException from "../../../../Types/Exception/BadDataException";
import { DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES } from "../../../../Types/DataSource/DataSourceLimits";
import { JSONObject } from "../../../../Types/JSON";
import { CROWDSEC_ONEUPTIME_SCENARIO } from "../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import { THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND } from "../../../../Types/SecurityEvent/ThreatIntelFeedType";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../DataSource/HttpFetch";
import { redactLogString } from "../../LogRedaction";
import {
  getCrowdSecUserAgent,
  normalizeLapiUrl,
  parseGoDurationInMs,
} from "../Response/CrowdSecLapiClient";
import ResponseHttp from "../Response/ResponseHttp";

/*
 * CROWDSEC'S DECISION STREAM, AS A BOUNCER READS IT (#11521).
 *
 * GET /v1/decisions/stream, with a bouncer's API key in X-Api-Key, is how
 * every remediation component of CrowdSec keeps up with the decisions its
 * Local API (LAPI) holds. Built against CrowdSec v1.8.2
 * (pkg/apiserver/controllers/v1/decisions.go, pkg/database):
 *
 *   startup=true   every decision in force as "new", and the ones that
 *                  ended and LAPI still keeps as "deleted": a full read;
 *   startup=false  what changed since the bouncer's last pull - LAPI keeps
 *                  where each bouncer is (1.8: the id of the last decision
 *                  it was sent; before: when it last pulled) - and moves it
 *                  on only once the whole answer was written;
 *   dedup=false    every decision, not each value's longest: a value's
 *                  longest decision can be one of OneUptime's own week-long
 *                  bans, which would stand for CrowdSec's own claim and be
 *                  left out with it;
 *   scopes         ip,range, the stream's own default: what OneUptime
 *                  matches;
 *   scenarios_not_containing
 *                  oneuptime/: OneUptime's own decisions (the blocklist's
 *                  bans, CrowdSecDecisions) never come back as intel. A LAPI
 *                  that ignores it is read the same: the source drops them.
 *
 * A bouncer's key only reads decisions: it can neither add nor remove one.
 * LAPI answers a key it does not know with 403 "access forbidden", and an
 * empty list as [] (1.8) or null (earlier). The key is sent in its header,
 * never in the address, and scrubbed from every message that leaves here.
 *
 * The request goes through DataSourceHttpFetch, as every outbound read of
 * an address a person chose: the egress guard checks and pins it, no
 * redirect is followed, and the answer is capped in size and time.
 */

export const CROWDSEC_DECISION_STREAM_PATH: string = "/v1/decisions/stream";

// What a decision's scenario of OneUptime's own starts with: "oneuptime/blocklist".
export const CROWDSEC_ONEUPTIME_SCENARIO_PREFIX: string = `${
  CROWDSEC_ONEUPTIME_SCENARIO.split("/")[0]
}/`;

// The scopes a feed asks for: what OneUptime matches, the stream's own default.
export const CROWDSEC_DECISION_STREAM_SCOPES: string = "ip,range";

export const CROWDSEC_DECISION_STREAM_TIMEOUT_IN_MS: number = 60 * 1000;

/*
 * Hoisted out of the call sites so the literals are not the object of a
 * member expression, which `wrap-regex` and Prettier cannot agree on.
 */
// A decision's id, as LAPI numbers them.
const DECISION_ID_PATTERN: RegExp = /^\d+$/;
// What the transport says of an answer over its size cap.
const RESPONSE_TOO_LARGE_PATTERN: RegExp = /maxContentLength/i;

export const CROWDSEC_BOUNCER_KEY_HINT: string = `Add a bouncer of OneUptime's own on the CrowdSec host with \`${THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND}\`, and paste the key it prints with the feed's Update Credentials. A key another bouncer uses would make each of them miss what the other was sent.`;

// One decision as the stream sends it.
export interface CrowdSecStreamDecision {
  // LAPI's id of the decision, as `cscli decisions list` shows it.
  id: string;
  // Who made it: crowdsec, cscli, CAPI (the community blocklist), lists, console...
  origin: string;
  // Why: "crowdsecurity/ssh-bf", "lists:firehol_level1", a person's reason.
  scenario: string;
  // Ip or Range (the stream's scopes), or another one an older LAPI sends.
  scope: string;
  // ban, captcha, or a type of the owner's own.
  type: string;
  value: string;
  // What it had left when it was sent ("3h59m58s"; negative for one that ended).
  duration: string;
  // The same, in milliseconds; null when LAPI sent none it could read.
  durationInMs: number | null;
  uuid: string;
  // A decision of a scenario in simulation: CrowdSec enforces none.
  simulated: boolean;
}

export interface CrowdSecDecisionStreamPage {
  // The stream's "new": decisions in force.
  added: Array<CrowdSecStreamDecision>;
  // The stream's "deleted": decisions that ended, early or on time.
  deleted: Array<CrowdSecStreamDecision>;
  // Entries of either list that are no decision at all.
  unreadable: number;
}

export type CrowdSecStreamFetch = (
  request: DataSourceHttpRequest,
) => Promise<DataSourceHttpResponse>;

// The decision stream's address, with the parameters a feed's read sends.
export function getCrowdSecDecisionStreamUrl(data: {
  lapiUrl: string;
  startup: boolean;
}): string {
  const query: string = new URLSearchParams({
    startup: data.startup ? "true" : "false",
    dedup: "false",
    scopes: CROWDSEC_DECISION_STREAM_SCOPES,
    scenarios_not_containing: CROWDSEC_ONEUPTIME_SCENARIO_PREFIX,
  }).toString();

  return `${normalizeLapiUrl(data.lapiUrl)}${CROWDSEC_DECISION_STREAM_PATH}?${query}`;
}

// Whether a decision is one OneUptime made: the blocklist's, by its scenario.
export function isOneUptimeDecision(decision: { scenario: string }): boolean {
  return decision.scenario
    .trim()
    .toLowerCase()
    .startsWith(CROWDSEC_ONEUPTIME_SCENARIO_PREFIX);
}

function readText(value: unknown): string {
  return typeof value === "string" || typeof value === "number"
    ? String(value).trim()
    : "";
}

// One entry of the stream, or null for one that is no decision.
export function readCrowdSecStreamDecision(
  entry: unknown,
): CrowdSecStreamDecision | null {
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
    return null;
  }

  const read: JSONObject = entry as JSONObject;
  const id: string = readText(read["id"]);
  const value: string = readText(read["value"]);

  if (!DECISION_ID_PATTERN.test(id) || !value) {
    return null;
  }

  const duration: string = readText(read["duration"]);

  return {
    id,
    origin: readText(read["origin"]),
    scenario: readText(read["scenario"]),
    scope: readText(read["scope"]),
    type: readText(read["type"]),
    value,
    duration,
    durationInMs: parseGoDurationInMs(duration),
    uuid: readText(read["uuid"]),
    simulated: read["simulated"] === true,
  };
}

/*
 * The stream's answer as its two lists. LAPI writes an empty list as []
 * (1.8) or null (earlier); anything else is not the stream - a proxy's or
 * another service's page answering in its place - and is refused.
 */
export function readCrowdSecDecisionStream(
  body: unknown,
): CrowdSecDecisionStreamPage {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    throw new BadDataException(
      "The CrowdSec Local API answered with something other than its decision stream. Check the Local API URL: it is the address a bouncer reads, such as http://127.0.0.1:8080. A proxy in front of it may be answering in its place.",
    );
  }

  const page: CrowdSecDecisionStreamPage = {
    added: [],
    deleted: [],
    unreadable: 0,
  };

  for (const [key, list] of [
    ["new", page.added],
    ["deleted", page.deleted],
  ] as Array<[string, Array<CrowdSecStreamDecision>]>) {
    const entries: unknown = (body as JSONObject)[key];

    if (entries === null || entries === undefined) {
      continue;
    }

    if (!Array.isArray(entries)) {
      throw new BadDataException(
        `The CrowdSec Local API's decision stream sent "${key}" as something other than a list of decisions.`,
      );
    }

    for (const entry of entries) {
      const decision: CrowdSecStreamDecision | null =
        readCrowdSecStreamDecision(entry);

      if (decision) {
        list.push(decision);
      } else {
        page.unreadable++;
      }
    }
  }

  return page;
}

export default class CrowdSecDecisionStream {
  private readonly lapiUrl: string;
  private readonly apiKey: string;
  private readonly fetch: CrowdSecStreamFetch;
  private readonly userAgent: string;

  public constructor(data: {
    lapiUrl: string;
    apiKey: string;
    fetchImplementation?: CrowdSecStreamFetch | undefined;
    // For a test: what to read as.
    userAgent?: string | undefined;
  }) {
    if (!data.apiKey) {
      throw new BadDataException(
        `This CrowdSec feed has no bouncer API key. ${CROWDSEC_BOUNCER_KEY_HINT}`,
      );
    }

    this.lapiUrl = normalizeLapiUrl(data.lapiUrl);
    this.apiKey = data.apiKey;
    this.fetch =
      data.fetchImplementation ||
      ((request: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
        return DataSourceHttpFetch.fetch(request);
      });
    // The bouncer's type and version, as `cscli bouncers list` shows them: OneUptime/<version>.
    this.userAgent = data.userAgent || getCrowdSecUserAgent();
  }

  public async read(data: {
    startup: boolean;
  }): Promise<CrowdSecDecisionStreamPage> {
    let response: DataSourceHttpResponse;

    try {
      response = await this.fetch({
        method: "GET",
        url: getCrowdSecDecisionStreamUrl({
          lapiUrl: this.lapiUrl,
          startup: data.startup,
        }),
        headers: {
          "X-Api-Key": this.apiKey,
          "User-Agent": this.userAgent,
          Accept: "application/json",
        },
        timeoutInMs: CROWDSEC_DECISION_STREAM_TIMEOUT_IN_MS,
        acceptAnyStatus: true,
        egressOptions: {
          targetLabel: "CrowdSec Local API",
        },
      });
    } catch (error) {
      throw this.unreachable(error);
    }

    const status: number = response.statusCode;

    if (status === 401 || status === 403) {
      throw new BadDataException(
        `The CrowdSec Local API refused the bouncer API key (HTTP ${status}: ${this.describe(response)}). ${CROWDSEC_BOUNCER_KEY_HINT}`,
      );
    }

    if (status === 404) {
      throw new BadDataException(
        `The CrowdSec Local API has no decision stream at this address (HTTP 404). Check the Local API URL: it is the address a bouncer reads, such as http://127.0.0.1:8080, without /v1.`,
      );
    }

    if (status < 200 || status >= 300) {
      throw new BadDataException(
        `The CrowdSec Local API's decision stream failed (HTTP ${status}): ${this.describe(response)}.`,
      );
    }

    return readCrowdSecDecisionStream(
      response.bodyJson !== undefined
        ? response.bodyJson
        : this.parse(response.bodyText),
    );
  }

  private parse(text: string): unknown {
    try {
      return JSON.parse(text);
    } catch {
      return undefined;
    }
  }

  // A failed answer's body, safe to show: redacted, the key scrubbed, bounded.
  private describe(response: DataSourceHttpResponse): string {
    return ResponseHttp.describeBody(
      {
        statusCode: response.statusCode,
        bodyText: response.bodyText || "",
        bodyJson:
          response.bodyJson !== undefined
            ? response.bodyJson
            : this.parse(response.bodyText || ""),
      },
      [this.apiKey],
    );
  }

  private unreachable(error: unknown): BadDataException {
    const message: string = ResponseHttp.scrub(
      redactLogString(error instanceof Error ? error.message : String(error)),
      [this.apiKey],
    );

    if (RESPONSE_TOO_LARGE_PATTERN.test(message)) {
      return new BadDataException(
        `The CrowdSec Local API answered with more than ${Math.round(
          DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES / (1024 * 1024),
        )}\u00a0MiB of decisions, more than one read takes.`,
      );
    }

    return new BadDataException(
      `The CrowdSec Local API could not be reached: ${message} It listens on 127.0.0.1 unless told otherwise: set api.server.listen_uri in CrowdSec's config.yaml, and let OneUptime's addresses through your firewall.`,
    );
  }
}

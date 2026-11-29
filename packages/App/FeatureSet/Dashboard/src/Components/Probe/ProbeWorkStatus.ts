import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ProbeWorkRefusalsUtil, {
  ProbeWorkStatus,
} from "Common/Types/Probe/ProbeWorkRefusals";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * WHETHER ONEUPTIME HANDS THE PROBES THEIR WORK, AS A BEHIND PROBE'S PAGE
 * ASKS IT (OneUptime issue #11322).
 *
 * A probe is behind when its monitors wait past their check time, and that
 * has two causes with two fixes: the probe cannot keep up (update it, let
 * it check more at once), or OneUptime is not handing it its work - on 27
 * November 2026 every App replica answered every probe's request for work
 * busy for twelve hours, and every probe's page sent its owner to resize a
 * probe that was fine. The server says which (GET /probe/work-status,
 * ProbeAPI): since when its replicas have answered most probe requests busy,
 * or that they do not. Asked only by a page showing a probe that is behind,
 * once for both its cards, and again at most every REUSE_FOR_MS. Anything
 * but a clear answer is "not known", and the page then says what it always
 * did.
 */

export const PROBE_WORK_STATUS_ROUTE: string = "/probe/work-status";

// One answer serves the page's cards, and a re-render, for this long.
const REUSE_FOR_MS: number = 30 * 1000;

const NOT_KNOWN: ProbeWorkStatus = { isKnown: false, refusedSince: null };

let lastAsked: { at: number; answer: Promise<ProbeWorkStatus> } | null = null;

const ask: () => Promise<ProbeWorkStatus> =
  async (): Promise<ProbeWorkStatus> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromURL(APP_API_URL).addRoute(PROBE_WORK_STATUS_ROUTE),
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        return NOT_KNOWN;
      }

      return ProbeWorkRefusalsUtil.parseWorkStatus(response.data);
    } catch {
      return NOT_KNOWN;
    }
  };

export const fetchProbeWorkStatus: () => Promise<ProbeWorkStatus> =
  (): Promise<ProbeWorkStatus> => {
    const now: number = Date.now();

    if (!lastAsked || now - lastAsked.at >= REUSE_FOR_MS) {
      lastAsked = { at: now, answer: ask() };
    }

    return lastAsked.answer;
  };

// For tests: the next page asks afresh.
export const forgetProbeWorkStatus: () => void = (): void => {
  lastAsked = null;
};

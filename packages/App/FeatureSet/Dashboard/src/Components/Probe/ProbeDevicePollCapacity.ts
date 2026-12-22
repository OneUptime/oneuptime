import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "Common/Types/Probe/ProbeDevicePollCapacity";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * WHAT A PROBE BEHIND ON ITS NETWORK DEVICES NEEDS TO KEEP UP, AS ITS PAGE
 * ASKS IT (OneUptime issue #11880).
 *
 * The page said a behind probe should poll more devices at once, never how
 * many. The server knows: how many devices the probe polls a minute, how
 * many it needs to, and how many each of its copies may poll at once (GET
 * /probe/:id/device-poll-capacity, ProbeAPI). Asked only by a page showing
 * a probe behind on its devices, and again at most every REUSE_FOR_MS; the
 * server says Unknown while OneUptime is not handing out the probes' work.
 * Anything but a clear answer is Unknown, and the page then says what it
 * always did.
 */

export const PROBE_DEVICE_POLL_CAPACITY_ROUTE: string = "/device-poll-capacity";

// One answer serves a re-render for this long.
const REUSE_FOR_MS: number = 30 * 1000;

const lastAsked: Map<
  string,
  { at: number; answer: Promise<ProbeDevicePollCapacity> }
> = new Map();

export const getProbeDevicePollCapacityRoute: (probeId: string) => string = (
  probeId: string,
): string => {
  return `/probe/${probeId}${PROBE_DEVICE_POLL_CAPACITY_ROUTE}`;
};

const ask: (probeId: string) => Promise<ProbeDevicePollCapacity> = async (
  probeId: string,
): Promise<ProbeDevicePollCapacity> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromURL(APP_API_URL).addRoute(
          getProbeDevicePollCapacityRoute(probeId),
        ),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
    }

    return ProbeDevicePollCapacityUtil.fromJSON(response.data);
  } catch {
    return { ...UNKNOWN_DEVICE_POLL_CAPACITY };
  }
};

export const fetchProbeDevicePollCapacity: (
  probeId: string,
) => Promise<ProbeDevicePollCapacity> = (
  probeId: string,
): Promise<ProbeDevicePollCapacity> => {
  const now: number = Date.now();
  const asked:
    | { at: number; answer: Promise<ProbeDevicePollCapacity> }
    | undefined = lastAsked.get(probeId);

  if (asked && now - asked.at < REUSE_FOR_MS) {
    return asked.answer;
  }

  const answer: Promise<ProbeDevicePollCapacity> = ask(probeId);
  lastAsked.set(probeId, { at: now, answer: answer });

  return answer;
};

// For tests: the next page asks afresh.
export const forgetProbeDevicePollCapacity: () => void = (): void => {
  lastAsked.clear();
};

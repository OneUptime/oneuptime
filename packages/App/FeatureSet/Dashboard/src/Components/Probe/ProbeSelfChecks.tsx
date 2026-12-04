import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { Green, Yellow } from "Common/Types/BrandColors";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeSelfChecksUtil, {
  PROBE_SELF_CHECKS_ROUTE,
  ProbeBrowserSelfCheck,
  ProbeIcmpSelfCheck,
  ProbeSelfCheckState,
  ProbeSelfChecks,
} from "Common/Types/Probe/ProbeSelfChecks";
import { translationKey } from "Common/Types/Translator";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHAT A CUSTOM PROBE'S OWN SELF-CHECKS FOUND, ON ITS PAGE (#12955).
 *
 * A probe that cannot send ICMP pings checks every Ping and IP monitor with
 * a TCP connection to port 80, and one whose synthetic browser is not ready
 * fails its synthetic monitors. Each replica reports both self-checks with
 * every check-in, but only master admins saw them, in OneUptime Health -
 * not the probe's owners, whose monitors were wrong and who alone can
 * grant the probe CAP_NET_RAW. The Probe Status card now says, for the
 * probe's own project (GET /probe/:id/self-checks, Types/Probe/
 * ProbeSelfChecks):
 *
 *   - ICMP Ping: Native, or Failing with the probe's own reason, what it
 *     means for its ping monitors, and the fix OneUptime Health gives;
 *   - Synthetic Browser: Ready, or Not Ready with the probe's own reason,
 *     and in both cases the free space it reported in /dev/shm;
 *   - on how many of its replicas, when only some fail;
 *   - Not Reported when no replica reported in the last five minutes.
 */

export const PROBE_SELF_CHECKS_TEST_ID: string = "probe-self-checks";

export const getProbeSelfChecksRoute: (probeId: string) => string = (
  probeId: string,
): string => {
  return `/probe/${probeId}${PROBE_SELF_CHECKS_ROUTE}`;
};

export const PROBE_SELF_CHECKS_COPY: {
  title: string;
  description: string;
  notReported: string;
  icmpTitle: string;
  icmpPassing: string;
  icmpFailing: string;
  icmpFallback: string;
  icmpNoFallback: string;
  icmpFix: string;
  browserTitle: string;
  browserPassing: string;
  browserFailing: string;
  browserFailingWords: string;
  browserFix: string;
  devShmFree: string;
  onSomeReplicas: string;
} = {
  title: translationKey("Self-Checks"),
  description: translationKey(
    "What this probe found when it tested itself: whether it can send ICMP pings, and run the browser synthetic monitors use.",
  ),
  notReported: translationKey(
    "Not reported in the last five minutes. A probe reports its self-checks each time it checks in; one that is out of date does not.",
  ),
  icmpTitle: translationKey("ICMP Ping"),
  icmpPassing: translationKey("Native"),
  icmpFailing: translationKey("Failing"),
  icmpFallback: translationKey(
    "Ping and IP monitors are checked with a TCP connection to port 80 instead, so a host that answers pings but has nothing on port 80 reads Offline.",
  ),
  icmpNoFallback: translationKey(
    "Ping and IP monitors cannot be checked on this probe.",
  ),
  icmpFix: translationKey(
    "Grant CAP_NET_RAW or set net.ipv4.ping_group_range on the probe container, or allow outbound ICMP from its network, so ping monitors use native ICMP.",
  ),
  browserTitle: translationKey("Synthetic Browser"),
  browserPassing: translationKey("Ready"),
  browserFailing: translationKey("Not Ready"),
  browserFailingWords: translationKey(
    "Synthetic monitors may fail or time out on this probe.",
  ),
  browserFix: translationKey(
    "Verify Chromium is installed under PLAYWRIGHT_BROWSERS_PATH and ensure /dev/shm is at least 512 MiB.",
  ),
  devShmFree: translationKey("/dev/shm: {{size}} free."),
  onSomeReplicas: translationKey("On {{failing}} of its {{total}} replicas."),
};

// /dev/shm as the probe measures it: "64 MiB".
export const formatDevShm: (bytes: number) => string = (
  bytes: number,
): string => {
  return `${Math.round(bytes / (1024 * 1024))}\u00A0MiB`;
};

// The probe's self-checks, or none when the server could not say.
export const fetchProbeSelfChecks: (
  probeId: string,
) => Promise<ProbeSelfChecks> = async (
  probeId: string,
): Promise<ProbeSelfChecks> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromURL(APP_API_URL).addRoute(
          getProbeSelfChecksRoute(probeId),
        ),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return { replicas: [] };
    }

    return ProbeSelfChecksUtil.fromJSON(response.data);
  } catch {
    return { replicas: [] };
  }
};

export interface ComponentProps {
  probeId: ObjectID;
}

const ProbeSelfChecksElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [selfChecks, setSelfChecks] = useState<ProbeSelfChecks | null>(null);
  const probeId: string = props.probeId.toString();

  useEffect(() => {
    let isCurrent: boolean = true;

    fetchProbeSelfChecks(probeId)
      .then((answer: ProbeSelfChecks) => {
        if (isCurrent) {
          setSelfChecks(answer);
        }
      })
      .catch(() => {
        if (isCurrent) {
          setSelfChecks({ replicas: [] });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [probeId]);

  if (!selfChecks) {
    return <></>;
  }

  const icmp: ProbeIcmpSelfCheck = ProbeSelfChecksUtil.getIcmp(selfChecks);
  const browser: ProbeBrowserSelfCheck =
    ProbeSelfChecksUtil.getBrowser(selfChecks);

  if (icmp.state === ProbeSelfCheckState.NotReported) {
    return (
      <div data-testid={PROBE_SELF_CHECKS_TEST_ID}>
        <p className="text-sm text-gray-700">
          {translator.translateText(PROBE_SELF_CHECKS_COPY.notReported)}
        </p>
      </div>
    );
  }

  const onSomeReplicas: (check: {
    failingReplicaCount: number;
    replicaCount: number;
  }) => ReactElement = (check: {
    failingReplicaCount: number;
    replicaCount: number;
  }): ReactElement => {
    if (
      check.replicaCount < 2 ||
      check.failingReplicaCount >= check.replicaCount
    ) {
      return <></>;
    }

    return (
      <p className="text-sm text-gray-700">
        {translator.translateTemplate(PROBE_SELF_CHECKS_COPY.onSomeReplicas, {
          failing: check.failingReplicaCount,
          total: check.replicaCount,
        })}
      </p>
    );
  };

  return (
    <div className="space-y-4" data-testid={PROBE_SELF_CHECKS_TEST_ID}>
      <div
        className="space-y-1"
        data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-icmp`}
      >
        <p className="text-sm font-medium text-gray-900">
          {translator.translateText(PROBE_SELF_CHECKS_COPY.icmpTitle)}
        </p>
        {icmp.state === ProbeSelfCheckState.Failing ? (
          <>
            <Statusbubble
              text={PROBE_SELF_CHECKS_COPY.icmpFailing}
              color={Yellow}
              shouldAnimate={false}
            />
            {onSomeReplicas(icmp)}
            {icmp.reason ? (
              // The probe's own words, as it reported them.
              <p
                className="break-words text-sm text-gray-700"
                dir="auto"
                data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-icmp-reason`}
              >
                {icmp.reason}
              </p>
            ) : (
              <></>
            )}
            <p className="text-sm text-gray-700">
              {translator.translateText(
                icmp.fallbackActive
                  ? PROBE_SELF_CHECKS_COPY.icmpFallback
                  : PROBE_SELF_CHECKS_COPY.icmpNoFallback,
              )}
            </p>
            <p className="text-sm text-gray-700">
              {translator.translateText(PROBE_SELF_CHECKS_COPY.icmpFix)}
            </p>
          </>
        ) : (
          <Statusbubble
            text={PROBE_SELF_CHECKS_COPY.icmpPassing}
            color={Green}
            shouldAnimate={false}
          />
        )}
      </div>

      <div
        className="space-y-1"
        data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-browser`}
      >
        <p className="text-sm font-medium text-gray-900">
          {translator.translateText(PROBE_SELF_CHECKS_COPY.browserTitle)}
        </p>
        <Statusbubble
          text={
            browser.state === ProbeSelfCheckState.Failing
              ? PROBE_SELF_CHECKS_COPY.browserFailing
              : PROBE_SELF_CHECKS_COPY.browserPassing
          }
          color={browser.state === ProbeSelfCheckState.Failing ? Yellow : Green}
          shouldAnimate={false}
        />
        {browser.state === ProbeSelfCheckState.Failing ? (
          onSomeReplicas(browser)
        ) : (
          <></>
        )}
        {browser.state === ProbeSelfCheckState.Failing && browser.reason ? (
          <p
            className="break-words text-sm text-gray-700"
            dir="auto"
            data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-browser-reason`}
          >
            {browser.reason}
          </p>
        ) : (
          <></>
        )}
        {browser.devShmFreeBytes !== null ? (
          <p
            className="text-sm text-gray-700"
            data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-dev-shm`}
          >
            {translator.translateTemplate(PROBE_SELF_CHECKS_COPY.devShmFree, {
              size: formatDevShm(browser.devShmFreeBytes),
            })}
          </p>
        ) : (
          <></>
        )}
        {browser.state === ProbeSelfCheckState.Failing ? (
          <>
            <p className="text-sm text-gray-700">
              {translator.translateText(
                PROBE_SELF_CHECKS_COPY.browserFailingWords,
              )}
            </p>
            <p className="text-sm text-gray-700">
              {translator.translateText(PROBE_SELF_CHECKS_COPY.browserFix)}
            </p>
          </>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

export default ProbeSelfChecksElement;

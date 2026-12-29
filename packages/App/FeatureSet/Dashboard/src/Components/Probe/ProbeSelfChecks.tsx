import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { Gray500, Green, Yellow } from "Common/Types/BrandColors";
import OneUptimeDate from "Common/Types/Date";
import {
  ClockSkewAmount,
  ClockSkewUnit,
} from "Common/Types/InstallationHealth/ClockSkew";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeClockSkewUtil from "Common/Types/Probe/ProbeClockSkew";
import ProbeSelfChecksUtil, {
  PROBE_SELF_CHECKS_ROUTE,
  ProbeBrowserSelfCheck,
  ProbeClockSelfCheck,
  ProbeIcmpSelfCheck,
  ProbeInternetAccessSelfCheck,
  ProbeSelfCheckState,
  ProbeSelfChecks,
} from "Common/Types/Probe/ProbeSelfChecks";
import { PROBE_EGRESS_UNKNOWN_ERROR } from "Common/Types/Probe/ProbeEgress";
import { translationKey } from "Common/Types/Translator";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { PluralTemplate, Translator } from "Common/UI/Utils/TranslateTemplate";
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
 *   - Clock: In Sync, or how far behind or ahead of OneUptime's it was
 *     when it checked in, past 30 seconds, what that breaks and the fix
 *     (#12967, Types/Probe/ProbeClockSkew) - left out until OneUptime has
 *     compared it, for five minutes after an upgrade;
 *   - Internet Access: Connected; Lost, with when and why, what it holds
 *     meanwhile and the fix; Not Reached, for a probe that has not reached
 *     the internet since it started and reports every failed check (#12957,
 *     Types/Probe/ProbeEgress); or Check Turned Off, for one told not to
 *     ask (#16655) - left out until it has asked;
 *   - Other Probes, only when it failed most of its checks of monitors
 *     other probes saw up in the last ten minutes (#12957,
 *     Types/Probe/ProbeDisagreement);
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
  clockTitle: string;
  clockPassing: string;
  clockFailingWords: string;
  clockFix: string;
  internetTitle: string;
  internetPassing: string;
  internetFailing: string;
  internetNotReached: string;
  internetNotReachedWords: string;
  internetTurnedOff: string;
  internetTurnedOffWords: string;
  internetLostAt: string;
  internetNotHolding: string;
  internetFix: string;
  otherProbesTitle: string;
  otherProbesFailing: string;
  otherProbesFix: string;
  onSomeReplicas: string;
} = {
  title: translationKey("Self-Checks"),
  description: translationKey(
    "What this probe found when it last tested itself, and what to do about any check that fails.",
  ),
  notReported: translationKey(
    "Not reported in the last five minutes. A probe reports its self-checks each time it checks in; one that is out of date does not.",
  ),
  icmpTitle: translationKey("ICMP Ping"),
  icmpPassing: translationKey("Native"),
  icmpFailing: translationKey("Failing"),
  icmpFallback: translationKey(
    "Ping and IP monitors are checked with a TCP connection to port 80 instead, so a host that answers pings but ignores port 80 cannot be checked.",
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
    "Synthetic checks run in the oneuptime/browser-runner container beside the probe: start it, set PROBE_BROWSER_RUNNER_URL on the probe to its address, and read its log if it does not answer. A probe older than 18.8 runs the browsers itself and needs at least 512 MiB of /dev/shm.",
  ),
  devShmFree: translationKey("/dev/shm: {{size}} free."),
  clockTitle: translationKey("Clock"),
  clockPassing: translationKey("In Sync"),
  clockFailingWords: translationKey(
    "One-time codes this probe makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much.",
  ),
  clockFix: translationKey(
    "Turn on NTP (chrony, systemd-timesyncd) on the probe's host.",
  ),
  internetTitle: translationKey("Internet Access"),
  internetPassing: translationKey("Connected"),
  internetFailing: translationKey("Lost"),
  internetNotReached: translationKey("Not Reached"),
  internetNotReachedWords: translationKey(
    "This probe has not reached the internet since it started, so it reports every failed check as it is, as an air-gapped probe should.",
  ),
  internetTurnedOff: translationKey("Check Turned Off"),
  internetTurnedOffWords: translationKey(
    "This probe asks no site on the internet whether it is online (PROBE_INTERNET_ACCESS_CHECK_ENABLED=false), so it reports every failed check as it is.",
  ),
  internetLostAt: translationKey("Lost at {{time}}: {{error}}"),
  internetNotHolding: translationKey(
    "Its checks of public addresses fail until it is back, and their monitors read as down (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false).",
  ),
  internetFix: translationKey(
    "Restore the probe's way out to the internet: its firewall rules, proxy (HTTP_PROXY, HTTPS_PROXY), DNS resolver and NAT gateway.",
  ),
  otherProbesTitle: translationKey("Other Probes"),
  otherProbesFailing: translationKey("Disagree"),
  otherProbesFix: translationKey(
    "Compare what this probe can reach with what the other probes can: its firewall rules, proxy, DNS resolver and routes to those monitors' addresses.",
  ),
  onSomeReplicas: translationKey("On {{failing}} of its {{total}} replicas."),
};

/*
 * What a probe that lost its internet access holds meanwhile (#12957): the
 * monitors of public addresses whose failed checks it does not report.
 */
export const PROBE_INTERNET_HELD_MONITORS: PluralTemplate = {
  one: "Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: {{count}} monitor so far. Its checks of private addresses are still judged.",
  other:
    "Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: {{count}} monitors so far. Its checks of private addresses are still judged.",
};

/*
 * A probe that failed most of its checks of monitors other probes saw up in
 * the last ten minutes (#12957), as OneUptime Health says it.
 */
export const PROBE_OTHER_PROBES_DISAGREE: PluralTemplate = {
  one: "This probe failed {{percent}}% of its checks of {{count}} monitor in the last 10 minutes while other probes saw the same monitors up.",
  other:
    "This probe failed {{percent}}% of its checks of {{count}} monitors in the last 10 minutes while other probes saw the same monitors up.",
};

/*
 * How far off OneUptime's a probe's clock is, as its Clock self-check's
 * status: "Behind by 2 minutes", in the unit ProbeClockSkewUtil.getAmount
 * picks, as OneUptime Health says it.
 */
export const PROBE_CLOCK_BEHIND_BY: Record<ClockSkewUnit, PluralTemplate> = {
  second: {
    one: "Behind by {{count}} second",
    other: "Behind by {{count}} seconds",
  },
  minute: {
    one: "Behind by {{count}} minute",
    other: "Behind by {{count}} minutes",
  },
  hour: {
    one: "Behind by {{count}} hour",
    other: "Behind by {{count}} hours",
  },
  day: {
    one: "Behind by {{count}} day",
    other: "Behind by {{count}} days",
  },
};

export const PROBE_CLOCK_AHEAD_BY: Record<ClockSkewUnit, PluralTemplate> = {
  second: {
    one: "Ahead by {{count}} second",
    other: "Ahead by {{count}} seconds",
  },
  minute: {
    one: "Ahead by {{count}} minute",
    other: "Ahead by {{count}} minutes",
  },
  hour: {
    one: "Ahead by {{count}} hour",
    other: "Ahead by {{count}} hours",
  },
  day: {
    one: "Ahead by {{count}} day",
    other: "Ahead by {{count}} days",
  },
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
  const clock: ProbeClockSelfCheck = ProbeSelfChecksUtil.getClock(selfChecks);
  const internet: ProbeInternetAccessSelfCheck =
    ProbeSelfChecksUtil.getInternetAccess(selfChecks);
  const isInternetCheckOff: boolean =
    internet.state === ProbeSelfCheckState.TurnedOff;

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

  // How far off it is, as its status: "Behind by 2 minutes".
  const getClockStatus: () => string = (): string => {
    if (!clock.verdict) {
      return "";
    }

    const amount: ClockSkewAmount = ProbeClockSkewUtil.getAmount(
      clock.verdict.skewMs,
    );

    return translator.translatePlural(
      (clock.verdict.isProbeAhead
        ? PROBE_CLOCK_AHEAD_BY
        : PROBE_CLOCK_BEHIND_BY)[amount.unit],
      amount.count,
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

      {clock.state === ProbeSelfCheckState.NotReported ? (
        <></>
      ) : (
        <div
          className="space-y-1"
          data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-clock`}
        >
          <p className="text-sm font-medium text-gray-900">
            {translator.translateText(PROBE_SELF_CHECKS_COPY.clockTitle)}
          </p>
          {clock.state === ProbeSelfCheckState.Failing ? (
            <>
              <Statusbubble
                text={getClockStatus()}
                // Already in the reader's language.
                isUserContent={true}
                color={Yellow}
                shouldAnimate={false}
              />
              {onSomeReplicas(clock)}
              <p className="text-sm text-gray-700">
                {translator.translateText(
                  PROBE_SELF_CHECKS_COPY.clockFailingWords,
                )}
              </p>
              <p className="text-sm text-gray-700">
                {translator.translateText(PROBE_SELF_CHECKS_COPY.clockFix)}
              </p>
            </>
          ) : (
            <Statusbubble
              text={PROBE_SELF_CHECKS_COPY.clockPassing}
              color={Green}
              shouldAnimate={false}
            />
          )}
        </div>
      )}

      {internet.state === ProbeSelfCheckState.NotReported ? (
        <></>
      ) : (
        <div
          className="space-y-1"
          data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-internet`}
        >
          <p className="text-sm font-medium text-gray-900">
            {translator.translateText(PROBE_SELF_CHECKS_COPY.internetTitle)}
          </p>
          {internet.state === ProbeSelfCheckState.Failing && internet.loss ? (
            <>
              <Statusbubble
                text={PROBE_SELF_CHECKS_COPY.internetFailing}
                color={Yellow}
                shouldAnimate={false}
              />
              {onSomeReplicas(internet)}
              <p
                className="break-words text-sm text-gray-700"
                dir="auto"
                data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-internet-lost`}
              >
                {translator.translateTemplate(
                  PROBE_SELF_CHECKS_COPY.internetLostAt,
                  {
                    time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                      internet.loss.lostAt,
                    ),
                    // What the last reference site answered the probe.
                    error: errorInSentence(
                      internet.loss.error || PROBE_EGRESS_UNKNOWN_ERROR,
                    ),
                  },
                )}
              </p>
              <p className="text-sm text-gray-700">
                {internet.loss.holdsResults
                  ? translator.translatePlural(
                      PROBE_INTERNET_HELD_MONITORS,
                      internet.loss.heldMonitorCount,
                    )
                  : translator.translateText(
                      PROBE_SELF_CHECKS_COPY.internetNotHolding,
                    )}
              </p>
              <p className="text-sm text-gray-700">
                {translator.translateText(PROBE_SELF_CHECKS_COPY.internetFix)}
              </p>
            </>
          ) : internet.hasReached ? (
            <Statusbubble
              text={PROBE_SELF_CHECKS_COPY.internetPassing}
              color={Green}
              shouldAnimate={false}
            />
          ) : (
            <>
              <Statusbubble
                text={
                  isInternetCheckOff
                    ? PROBE_SELF_CHECKS_COPY.internetTurnedOff
                    : PROBE_SELF_CHECKS_COPY.internetNotReached
                }
                color={Gray500}
                shouldAnimate={false}
              />
              <p className="break-words text-sm text-gray-700">
                {translator.translateText(
                  isInternetCheckOff
                    ? PROBE_SELF_CHECKS_COPY.internetTurnedOffWords
                    : PROBE_SELF_CHECKS_COPY.internetNotReachedWords,
                )}
              </p>
            </>
          )}
        </div>
      )}

      {selfChecks.disagreement ? (
        <div
          className="space-y-1"
          data-testid={`${PROBE_SELF_CHECKS_TEST_ID}-other-probes`}
        >
          <p className="text-sm font-medium text-gray-900">
            {translator.translateText(PROBE_SELF_CHECKS_COPY.otherProbesTitle)}
          </p>
          <Statusbubble
            text={PROBE_SELF_CHECKS_COPY.otherProbesFailing}
            color={Yellow}
            shouldAnimate={false}
          />
          <p className="text-sm text-gray-700">
            {translator.translatePlural(
              PROBE_OTHER_PROBES_DISAGREE,
              selfChecks.disagreement.monitorCount,
              { percent: selfChecks.disagreement.failedPercent },
            )}
          </p>
          <p className="text-sm text-gray-700">
            {translator.translateText(PROBE_SELF_CHECKS_COPY.otherProbesFix)}
          </p>
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default ProbeSelfChecksElement;

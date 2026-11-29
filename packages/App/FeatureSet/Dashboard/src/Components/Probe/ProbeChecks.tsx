import Route from "Common/Types/API/Route";
import { Green, Yellow } from "Common/Types/BrandColors";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ProbeBehindUtil, {
  ProbeBehindBy,
  ProbeBehindRead,
  ProbeBehindWork,
} from "Common/Types/Probe/ProbeBehind";
import { ProbeWorkStatus } from "Common/Types/Probe/ProbeWorkRefusals";
import { translationKey } from "Common/Types/Translator";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import Link from "Common/UI/Components/Link/Link";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Probe from "Common/Models/DatabaseModels/Probe";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { PROBE_BEHIND_BY } from "./ProbeStatus";
import { fetchProbeWorkStatus } from "./ProbeWorkStatus";

/*
 * WHETHER A PROBE KEEPS UP WITH ITS MONITORS, AND WITH THE NETWORK DEVICES
 * IT POLLS, ON ITS PAGE (OneUptime issues #9488, #9499).
 *
 * A probe that cannot keep up checks what it can and the rest wait: every
 * page went on showing the monitors up, checked as often as set, while each
 * was checked half as often. On Time, or Behind with how far ("Behind by
 * 15 minutes", as the probe lists say it) and since when, why it matters
 * and what to do: update the probe - one that predates #9488 asks for its
 * monitors once a minute, and one that predates #9499 for at most 250
 * devices a minute - or let it do more at once. The answer is OneUptime's,
 * kept on the probe once a minute (Types/Probe/ProbeBehind); the page reads
 * it with checksLateSince, checksLastLateAt and checksLastLateDueAt, and
 * devicePollsLateSince, devicePollsLastLateAt and devicePollsLastLateDueAt.
 * Plain Behind while no due time is kept yet (the probe's first reading
 * after an upgrade).
 *
 * Monitor Checks always shows while the probe is connected. Network Device
 * Polls shows only while it is behind on them: most probes poll no device,
 * and an On Time for none would say nothing.
 *
 * Behind has two causes, and the fix above is only one's (#11322). On 27
 * November 2026 every App replica answered every probe's request for work
 * busy for twelve hours: every probe was behind, and every probe's page
 * sent its owner to resize a probe that was fine. So a behind probe's page
 * asks the server whether OneUptime hands the probes their work
 * (ProbeWorkStatus). While its replicas answer most probe requests busy,
 * and for a few minutes after while probes catch up, the page says that
 * instead, since when, and that nothing on the probe needs to change. A
 * probe that is behind while OneUptime hands out its work - or when the
 * server could not say - is told what it always was.
 */

export const PROBE_BEHIND_GUIDE_PATH: string =
  "/docs/probe/custom-probe#a-probe-is-behind";

export interface ProbeChecksCopy {
  title: string;
  description: string;
  onTime: string;
  behind: string;
  behindWords: string;
  behindFix: string;
  // In place of behindFix while OneUptime is not handing out the work.
  workRefusedFix: string;
  readTheGuide: string;
}

/*
 * What a behind probe's page says while OneUptime's App replicas answer
 * most probe requests for work busy: the probe is fine. {{time}}: since
 * when, on the reader's clock.
 */
export const PROBE_WORK_REFUSED_FIX: string = translationKey(
  "OneUptime is not handing this probe its work: since {{time}}, it has answered most probes' requests for work busy. Nothing on the probe needs to change, and it catches up once OneUptime hands the work out again.",
);

export const PROBE_CHECKS_COPY: ProbeChecksCopy = {
  title: translationKey("Monitor Checks"),
  description: translationKey(
    "Whether this probe checks its monitors as often as they are set.",
  ),
  onTime: translationKey("On Time"),
  behind: translationKey("Behind"),
  behindWords: translationKey(
    "Since {{time}}, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
  ),
  // {{setting}}: the probe's setting, drawn as code.
  behindFix: translationKey(
    "Update the probe, or let it check more monitors at once: raise {{setting}} on the probe and restart it.",
  ),
  workRefusedFix: PROBE_WORK_REFUSED_FIX,
  readTheGuide: translationKey("Read the guide"),
};

export const PROBE_DEVICE_POLLS_COPY: ProbeChecksCopy = {
  title: translationKey("Network Device Polls"),
  description: translationKey(
    "Whether this probe polls its network devices as often as they are set.",
  ),
  onTime: translationKey("On Time"),
  behind: translationKey("Behind"),
  behindWords: translationKey(
    "Since {{time}}, its network devices have waited more than a minute past their poll time, so they are polled less often than set.",
  ),
  // {{setting}}: the probe's setting, drawn as code.
  behindFix: translationKey(
    "Update the probe, or let it poll more devices at once: raise {{setting}} on the probe and restart it.",
  ),
  workRefusedFix: PROBE_WORK_REFUSED_FIX,
  readTheGuide: translationKey("Read the guide"),
};

// The setting that lets a probe check more monitors at once.
export const PROBE_WORKERS_SETTING: string = "PROBE_MONITORING_WORKERS";

// The setting that lets a probe poll more network devices at once.
export const PROBE_DEVICE_POLL_CONCURRENCY_SETTING: string =
  "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY";

// What the page says of each kind of work a probe can fall behind on.
const WORK_COPY: Record<
  ProbeBehindWork,
  { copy: ProbeChecksCopy; setting: string; testId: string }
> = {
  [ProbeBehindWork.MonitorChecks]: {
    copy: PROBE_CHECKS_COPY,
    setting: PROBE_WORKERS_SETTING,
    testId: "probe-checks-behind",
  },
  [ProbeBehindWork.DevicePolls]: {
    copy: PROBE_DEVICE_POLLS_COPY,
    setting: PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
    testId: "probe-device-polls-behind",
  },
};

export interface ComponentProps {
  probe: Probe | JSONObject;
  // Monitor checks unless it says otherwise.
  work?: ProbeBehindWork | undefined;
  /*
   * Whether OneUptime hands the probes their work; asked of the server
   * (fetchProbeWorkStatus) when left out and the probe is behind.
   */
  workStatus?: ProbeWorkStatus | undefined;
}

const ProbeChecksElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const work: ProbeBehindWork = props.work || ProbeBehindWork.MonitorChecks;
  const { copy, setting, testId } = WORK_COPY[work];
  const state: ProbeBehindRead = props.probe as ProbeBehindRead;

  const behindSince: Date | null =
    work === ProbeBehindWork.DevicePolls
      ? ProbeBehindUtil.getDevicePollsBehindSince(state)
      : ProbeBehindUtil.getBehindSince(state);
  const isBehind: boolean = behindSince !== null;

  const [askedStatus, setAskedStatus] = useState<ProbeWorkStatus | null>(
    null,
  );

  useEffect(() => {
    if (!isBehind || props.workStatus) {
      return;
    }

    let isCurrent: boolean = true;

    fetchProbeWorkStatus()
      .then((status: ProbeWorkStatus): void => {
        if (isCurrent) {
          setAskedStatus(status);
        }
      })
      .catch((): void => {
        // Not known: the page says what it always did.
      });

    return () => {
      isCurrent = false;
    };
  }, [isBehind, props.workStatus]);

  const workStatus: ProbeWorkStatus | null = props.workStatus || askedStatus;
  const workRefusedSince: Date | null =
    workStatus?.isKnown && workStatus.refusedSince
      ? OneUptimeDate.fromString(workStatus.refusedSince)
      : null;

  if (!behindSince) {
    return (
      <Statusbubble text={copy.onTime} color={Green} shouldAnimate={false} />
    );
  }

  // How far behind this kind of work runs, once a due time is kept.
  const behindByMs: number | null =
    work === ProbeBehindWork.DevicePolls
      ? ProbeBehindUtil.getDevicePollsBehindByMs(state)
      : ProbeBehindUtil.getBehindByMs(state);
  const behindBy: ProbeBehindBy | null =
    behindByMs === null ? null : ProbeBehindUtil.getBehindByAmount(behindByMs);

  return (
    <div className="space-y-1" data-testid={testId}>
      {behindBy ? (
        <Statusbubble
          text={translator.translatePlural(
            PROBE_BEHIND_BY[behindBy.unit],
            behindBy.count,
          )}
          // Already in the reader's language.
          isUserContent={true}
          color={Yellow}
          shouldAnimate={false}
        />
      ) : (
        <Statusbubble text={copy.behind} color={Yellow} shouldAnimate={false} />
      )}
      <p className="break-words text-sm text-gray-700">
        {translator.translateTemplate(copy.behindWords, {
          time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            behindSince,
          ),
        })}
      </p>
      {workRefusedSince ? (
        <p
          className="break-words text-sm text-gray-600"
          data-testid={`${testId}-work-refused`}
        >
          {translator.translateTemplate(copy.workRefusedFix, {
            time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
              workRefusedSince,
            ),
          })}
        </p>
      ) : (
        <p className="break-words text-sm text-gray-600">
          <TranslatedSentence
            template={copy.behindFix}
            slots={{
              /*
               * On a phone the setting takes a line of its own and breaks
               * after its underscores ("PROBE_NETWORK_DEVICE_POLL_" /
               * "CONCURRENCY"), never at the letter that filled the line.
               */
              setting: (
                <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800 [overflow-wrap:anywhere]">
                  <BreakableName text={setting} />
                </code>
              ),
            }}
          />
        </p>
      )}
      <Link
        to={new Route(PROBE_BEHIND_GUIDE_PATH)}
        openInNewTab={true}
        className="inline-block text-sm text-indigo-600 hover:underline"
      >
        {translator.translateText(copy.readTheGuide)}
      </Link>
    </div>
  );
};

export default ProbeChecksElement;

import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import CronJobRunState, {
  CronJobRunResult,
  CronJobRunStateUtil,
} from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import MonitorStepCronJobMonitor from "Common/Types/Monitor/MonitorStepCronJobMonitor";
import CronJobSchedule from "Common/Utils/Monitor/CronJobSchedule";
import { describeCronSchedule } from "Common/Utils/CronScheduleText";
import { formatDurationCompactInLanguage } from "Common/Utils/Slo/SloDuration";
import { JSONObject } from "Common/Types/JSON";
import Card from "Common/UI/Components/Card/Card";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { getHeartbeatUrl } from "../IncomingRequestMonitor/IncomingMonitorLink";
import IncomingRequestSecretNote from "../../IncomingRequestSecret/IncomingRequestSecretNote";
import useIncomingRequestSecretStatus, {
  IncomingRequestSecretStatus,
} from "../../IncomingRequestSecret/UseIncomingRequestSecretStatus";

export interface ComponentProps {
  secretKey: ObjectID;
  monitorId?: ObjectID | undefined;
  // The monitor's Cron Job step, for its schedule.
  cronJobMonitor?: MonitorStepCronJobMonitor | undefined;
  // Monitor.cronJobRunState, for the last run.
  cronJobRunState?: JSONObject | undefined;
}

/*
 * The addresses a Cron Job pings, as a shell wrapper uses them: start before
 * the job, then success - with the job's exit code - or fail after it.
 */
export const getCronJobExampleCommand: (baseUrl: string) => string = (
  baseUrl: string,
): string => {
  return [
    `curl -fsS "${baseUrl}/start"`,
    `your-job-command`,
    `curl -fsS "${baseUrl}/success?exitCode=$?"`,
  ].join("\n");
};

const UrlRow: FunctionComponent<{
  title: string;
  url: string;
  testId: string;
}> = (props: { title: string; url: string; testId: string }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div>
      <p className="text-xs font-medium text-gray-500">
        {translator.translateText(props.title)}
      </p>
      <div className="mt-1 flex items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2">
        <span
          data-testid={props.testId}
          className="min-w-0 flex-1 break-all font-mono text-sm text-gray-900"
        >
          {props.url}
        </span>
        <CopyTextButton
          textToBeCopied={props.url}
          size="sm"
          variant="soft"
          title="Copy URL"
        />
      </div>
    </div>
  );
};

/*
 * What a Cron Job monitor needs set up and shows once it is: the three URLs
 * the job pings, a wrapper to paste, the schedule in words with the next run
 * expected, and how the last run went.
 */
const CronJobMonitorCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const baseUrl: URL = getHeartbeatUrl(props.secretKey);
  const base: string = baseUrl.toString();
  const secretStatus: IncomingRequestSecretStatus =
    useIncomingRequestSecretStatus(props.monitorId);

  const state: CronJobRunState = CronJobRunStateUtil.fromJSON(
    props.cronJobRunState,
  );

  const scheduleInWords: string | null = props.cronJobMonitor
    ? describeCronSchedule(
        props.cronJobMonitor.schedule,
        translator,
        props.cronJobMonitor.timezone,
      )
    : null;

  const nextRunAt: Date | null = props.cronJobMonitor
    ? CronJobSchedule.getNextExpectedRunAt(
        props.cronJobMonitor,
        OneUptimeDate.getCurrentDate(),
      )
    : null;

  let lastRunPill: ReactElement;

  if (state.isRunning) {
    lastRunPill = <Pill text="Running" tone={PillTone.Info} isMinimal={true} />;
  } else if (state.lastResult === CronJobRunResult.Fail) {
    lastRunPill = (
      <Pill text="Failed" tone={PillTone.Danger} isMinimal={true} />
    );
  } else if (state.lastResult === CronJobRunResult.Success) {
    lastRunPill = (
      <Pill text="Succeeded" tone={PillTone.Success} isMinimal={true} />
    );
  } else {
    lastRunPill = (
      <Pill text="No run yet" tone={PillTone.Neutral} isMinimal={true} />
    );
  }

  const lastHeardAt: Date | null = CronJobRunStateUtil.getLastHeardAt(state);

  return (
    <Card
      title="Cron Job URLs"
      description="Ping these URLs from your job, with GET or POST. A body sent with a ping is kept as the run's log."
    >
      <div data-testid="cron-job-setup" className="space-y-4">
        <UrlRow
          title="Start URL"
          url={`${base}/start`}
          testId="cron-job-start-url"
        />
        <UrlRow
          title="Success URL"
          url={`${base}/success`}
          testId="cron-job-success-url"
        />
        <UrlRow
          title="Fail URL"
          url={`${base}/fail`}
          testId="cron-job-fail-url"
        />

        <div>
          <p className="text-xs font-medium text-gray-500">
            {translator.translateText("Example")}
          </p>
          <div className="mt-1">
            <CodeBlock
              language="bash"
              code={getCronJobExampleCommand(base)}
              showCopyButton={true}
            />
          </div>
        </div>

        <div
          data-testid="cron-job-status"
          className="space-y-1 text-sm text-gray-700"
        >
          {scheduleInWords ? <p>{scheduleInWords}</p> : <></>}
          {nextRunAt ? (
            <p>
              {translator.translateText("Next run expected")}
              {": "}
              {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                nextRunAt,
              )}
            </p>
          ) : (
            <></>
          )}
          <p className="flex flex-wrap items-center gap-2">
            {translator.translateText("Last run")}
            {": "}
            {lastRunPill}
            {state.lastDurationInSeconds !== undefined ? (
              <span>
                {formatDurationCompactInLanguage(
                  state.lastDurationInSeconds,
                  translator.language,
                )}
              </span>
            ) : (
              <></>
            )}
            {state.lastExitCode !== undefined ? (
              <span>{`exit ${state.lastExitCode}`}</span>
            ) : (
              <></>
            )}
            {lastHeardAt ? (
              <span className="text-gray-500">
                {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                  lastHeardAt,
                )}
              </span>
            ) : (
              <></>
            )}
          </p>
        </div>

        <IncomingRequestSecretNote status={secretStatus} />
      </div>
    </Card>
  );
};

export default CronJobMonitorCard;

import Card from "../Card/Card";
import CodeBlock from "../CodeBlock/CodeBlock";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import OtherSystemDetails from "../ErrorMessage/OtherSystemDetails";
import DetailListSkeleton from "../Skeleton/DetailListSkeleton";
import { PluralTemplate, Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import OneUptimeDate from "../../../Types/Date";
import {
  ProbeDisconnection,
  ProbeRecentLogLevel,
  ProbeRecentLogLine,
  ProbeRecentProblems,
  ProbeReplicaRecentProblems,
  ProbeSelfTest,
  ProbeSelfTestOutcome,
  ProbeSelfTestStage,
  ProbeSelfTestStageName,
  ProbeStallPhase,
} from "../../../Types/Probe/ProbeRecentProblems";
import { translationKey } from "../../../Types/Translator";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

/*
 * WHAT WENT WRONG ON A PROBE, AND THE SETTINGS IT STARTED WITH (#12964).
 *
 * Two cards, from what a probe's replicas sent with their check-ins in the
 * last 24 hours (Types/Probe/ProbeRecentProblems):
 *
 *   - Recent Problems: each time the probe could not reach OneUptime, from
 *     when to when, how many requests failed, where they stalled and what
 *     that means, its self-test's stages, and the last error in the
 *     probe's own words, folded under Details; then the warnings and
 *     errors it logged, as its log has them;
 *   - Startup Settings: the block the probe prints at startup, with keys
 *     and passwords hidden, to copy into a report.
 *
 * A custom probe's page draws them of that probe; Health > Global Probes in
 * the Admin Dashboard of each global probe, under its name (isFleet). A
 * replica is named by its host only when there are several.
 */

export const PROBE_RECENT_PROBLEMS_TEST_ID: string = "probe-recent-problems";
export const PROBE_STARTUP_SETTINGS_TEST_ID: string = "probe-startup-settings";

export const PROBE_RECENT_PROBLEMS_COPY: {
  problemsTitle: string;
  problemsDescription: string;
  fleetProblemsDescription: string;
  noProblems: string;
  noProblemsHint: string;
  couldNotReach: string;
  selfTestAt: string;
  selfTestThroughProxy: string;
  linesTitle: string;
  replica: string;
  settingsTitle: string;
  settingsDescription: string;
  fleetSettingsDescription: string;
  noSettings: string;
} = {
  problemsTitle: translationKey("Recent Problems"),
  problemsDescription: translationKey(
    "What went wrong on this probe in the last 24 hours: when it could not reach OneUptime, where its requests stalled, and the warnings and errors it logged.",
  ),
  fleetProblemsDescription: translationKey(
    "What went wrong on each global probe in the last 24 hours: when it could not reach OneUptime, where its requests stalled, and the warnings and errors it logged.",
  ),
  noProblems: translationKey("No problems reported in the last 24 hours."),
  noProblemsHint: translationKey(
    "A probe reports them once it reaches OneUptime again. One started with PROBE_SEND_RECENT_LOGS=false keeps them in its own log.",
  ),
  couldNotReach: translationKey(
    "Could not reach OneUptime from {{from}} to {{to}}.",
  ),
  selfTestAt: translationKey("Self-test at {{time}}:"),
  selfTestThroughProxy: translationKey(
    "Run through the probe's proxy: its TCP stage is the hop to the proxy.",
  ),
  linesTitle: translationKey("Warnings and Errors"),
  replica: translationKey("Replica {{hostname}}"),
  settingsTitle: translationKey("Startup Settings"),
  settingsDescription: translationKey(
    "The settings this probe started with, as it prints them in its log, with keys and passwords hidden. Include them when you report a problem.",
  ),
  fleetSettingsDescription: translationKey(
    "The settings each global probe started with, as it prints them in its log, with keys and passwords hidden. Include them when you report a problem.",
  ),
  noSettings: translationKey(
    "No startup settings sent. A probe sends none when started with PROBE_SEND_RECENT_LOGS=false, or when it runs an older release.",
  ),
};

export const PROBE_FAILED_REQUESTS: PluralTemplate = {
  one: translationKey("{{count}} request failed."),
  other: translationKey("{{count}} requests failed."),
};

// Where its requests stalled, and what that usually means.
export const PROBE_STALL_PHASE_WORDS: Record<ProbeStallPhase, string> = {
  [ProbeStallPhase.SocketAssignment]: translationKey(
    "The probe's requests never got a connection: its connections were all in use, or its proxy never opened a tunnel to OneUptime.",
  ),
  [ProbeStallPhase.TcpConnect]: translationKey(
    "The probe's requests stalled connecting to OneUptime: a firewall dropping packets, or nothing listening on that port.",
  ),
  [ProbeStallPhase.TlsHandshake]: translationKey(
    "The probe's requests stalled in the TLS handshake: usually a TLS-inspecting middlebox, or a server too busy to finish it.",
  ),
  [ProbeStallPhase.RequestSend]: translationKey(
    "The probe's requests stalled while being sent: a proxy or load balancer stopped reading them.",
  ),
  [ProbeStallPhase.WaitingForServerResponse]: translationKey(
    "The probe's requests reached OneUptime, which did not answer in time. The probe's network was fine: look at OneUptime's server, its load balancer and its reverse proxy.",
  ),
  [ProbeStallPhase.ResponseBody]: translationKey(
    "OneUptime started answering the probe's requests and stalled part-way: a slow server, or a proxy that dropped the connection.",
  ),
  [ProbeStallPhase.Unknown]: translationKey(
    "Where the probe's requests stalled is unknown.",
  ),
};

// How each stage of a self-test went, the stage named as the probe's log does.
export const PROBE_SELF_TEST_OUTCOME_WORDS: Record<
  ProbeSelfTestOutcome,
  string
> = {
  [ProbeSelfTestOutcome.Passed]: translationKey("{{stage}} passed"),
  [ProbeSelfTestOutcome.Failed]: translationKey("{{stage}} failed"),
  [ProbeSelfTestOutcome.Skipped]: translationKey("{{stage}} not attempted"),
};

const STAGE_NAMES: Record<ProbeSelfTestStageName, string> = {
  [ProbeSelfTestStageName.Dns]: "DNS",
  [ProbeSelfTestStageName.Tcp]: "TCP",
  [ProbeSelfTestStageName.Tls]: "TLS",
  [ProbeSelfTestStageName.Http]: "HTTP",
};

const OUTCOME_CLASSES: Record<ProbeSelfTestOutcome, string> = {
  [ProbeSelfTestOutcome.Passed]: "bg-green-50 text-green-700 ring-green-600/20",
  [ProbeSelfTestOutcome.Failed]: "bg-red-50 text-red-700 ring-red-600/10",
  [ProbeSelfTestOutcome.Skipped]: "bg-gray-50 text-gray-600 ring-gray-500/10",
};

const LEVEL_CLASSES: Record<ProbeRecentLogLevel, string> = {
  [ProbeRecentLogLevel.Error]: "text-red-400",
  [ProbeRecentLogLevel.Warning]: "text-amber-400",
};

export interface ProbeRecentProblemsOfProbe {
  // The probe's id: one section each.
  key: string;
  // Its name, heading its section where the cards speak of several probes.
  probeName?: string | undefined;
  // What it sent; null while it is read, or when it could not be.
  problems: ProbeRecentProblems | null;
  // Why it could not be read.
  error?: string | undefined;
}

export interface ComponentProps {
  probes: Array<ProbeRecentProblemsOfProbe>;
  isLoading: boolean;
  // Of each global probe, on Health > Global Probes; else of one probe.
  isFleet?: boolean | undefined;
}

const formatTime: (iso: string) => string = (iso: string): string => {
  return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(iso);
};

// The probe's own words for a disconnection: its last error, a failed stage's.
export const getDisconnectionDetails: (
  disconnection: ProbeDisconnection,
) => string = (disconnection: ProbeDisconnection): string => {
  const lines: Array<string> = [];

  if (disconnection.error) {
    lines.push(disconnection.error);
  }

  for (const stage of disconnection.selfTest?.stages || []) {
    if (stage.error) {
      lines.push(`${STAGE_NAMES[stage.stage]}: ${stage.error}`);
    }
  }

  return lines.join("\n");
};

const SelfTestStages: FunctionComponent<{ selfTest: ProbeSelfTest }> = (props: {
  selfTest: ProbeSelfTest;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="mt-2 space-y-1" data-testid="probe-self-test">
      <div className="flex flex-wrap items-center gap-2 text-sm text-gray-600">
        <span>
          {translator.translateTemplate(PROBE_RECENT_PROBLEMS_COPY.selfTestAt, {
            time: formatTime(props.selfTest.testedAt),
          })}
        </span>
        {props.selfTest.stages.map(
          (stage: ProbeSelfTestStage): ReactElement => {
            return (
              <span
                key={stage.stage}
                className={`inline-flex items-center rounded-md px-2 py-1 text-xs font-medium ring-1 ring-inset ${OUTCOME_CLASSES[stage.outcome]}`}
                data-testid={`probe-self-test-${stage.stage}`}
              >
                {translator.translateTemplate(
                  PROBE_SELF_TEST_OUTCOME_WORDS[stage.outcome],
                  { stage: STAGE_NAMES[stage.stage] },
                )}
              </span>
            );
          },
        )}
      </div>
      {props.selfTest.throughProxy && (
        <p className="text-sm text-gray-600">
          {translator.translateText(
            PROBE_RECENT_PROBLEMS_COPY.selfTestThroughProxy,
          )}
        </p>
      )}
    </div>
  );
};

const Disconnection: FunctionComponent<{
  disconnection: ProbeDisconnection;
}> = (props: { disconnection: ProbeDisconnection }): ReactElement => {
  const translator: Translator = useTranslator();
  const disconnection: ProbeDisconnection = props.disconnection;

  return (
    <li className="py-3" data-testid="probe-disconnection">
      <p className="text-sm font-medium text-gray-900">
        {translator.translateTemplate(
          PROBE_RECENT_PROBLEMS_COPY.couldNotReach,
          {
            from: formatTime(disconnection.from),
            to: formatTime(disconnection.to),
          },
        )}
      </p>
      <p className="mt-1 text-sm text-gray-600">
        {translator.translatePlural(
          PROBE_FAILED_REQUESTS,
          disconnection.failedRequestCount,
        )}{" "}
        {translator.translateText(
          PROBE_STALL_PHASE_WORDS[disconnection.stalledAt],
        )}{" "}
        <code
          className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-700"
          data-testid="probe-disconnection-stalled-at"
        >
          {disconnection.stalledAt}
        </code>
      </p>
      {disconnection.selfTest && (
        <SelfTestStages selfTest={disconnection.selfTest} />
      )}
      <OtherSystemDetails
        details={getDisconnectionDetails(disconnection)}
        className="mt-2"
        dataTestId="probe-disconnection-details"
      />
    </li>
  );
};

const LogLines: FunctionComponent<{
  lines: Array<ProbeRecentLogLine>;
}> = (props: { lines: Array<ProbeRecentLogLine> }): ReactElement => {
  return (
    <div
      className="mt-2 max-h-96 overflow-y-auto rounded-md bg-gray-900 p-3 font-mono text-xs leading-relaxed text-gray-100"
      data-testid="probe-recent-log-lines"
      dir="ltr"
    >
      {props.lines.map(
        (line: ProbeRecentLogLine, index: number): ReactElement => {
          return (
            <div key={index} className="whitespace-pre-wrap break-words">
              <span className="text-gray-400">{line.time}</span>{" "}
              <span className={`font-semibold ${LEVEL_CLASSES[line.level]}`}>
                {line.level}
              </span>{" "}
              <span>{line.message}</span>
            </div>
          );
        },
      )}
    </div>
  );
};

// A replica's name over what it sent, when the probe has several.
const ReplicaHeading: FunctionComponent<{
  replica: ProbeReplicaRecentProblems;
  isShown: boolean;
}> = (props: {
  replica: ProbeReplicaRecentProblems;
  isShown: boolean;
}): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.isShown) {
    return <></>;
  }

  return (
    <p className="text-sm font-medium text-gray-700">
      {translator.translateTemplate(PROBE_RECENT_PROBLEMS_COPY.replica, {
        hostname: props.replica.hostname,
      })}
    </p>
  );
};

const ProbeSection: FunctionComponent<{
  probe: ProbeRecentProblemsOfProbe;
  children: ReactElement;
}> = (props: {
  probe: ProbeRecentProblemsOfProbe;
  children: ReactElement;
}): ReactElement => {
  return (
    <section className="py-4 first:pt-0 last:pb-0">
      {props.probe.probeName && (
        <h3 className="mb-2 text-sm font-semibold text-gray-900">
          {props.probe.probeName}
        </h3>
      )}
      {props.probe.error ? (
        <ErrorMessage message={props.probe.error} />
      ) : (
        props.children
      )}
    </section>
  );
};

const ReplicaProblems: FunctionComponent<{
  replica: ProbeReplicaRecentProblems;
  isNamed: boolean;
}> = (props: {
  replica: ProbeReplicaRecentProblems;
  isNamed: boolean;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const disconnections: Array<ProbeDisconnection> = [
    ...props.replica.disconnections,
  ].reverse();

  return (
    <div className="space-y-2">
      <ReplicaHeading replica={props.replica} isShown={props.isNamed} />
      {disconnections.length > 0 && (
        <ul className="divide-y divide-gray-100">
          {disconnections.map(
            (disconnection: ProbeDisconnection): ReactElement => {
              return (
                <Disconnection
                  key={disconnection.from}
                  disconnection={disconnection}
                />
              );
            },
          )}
        </ul>
      )}
      {props.replica.lines.length > 0 && (
        <div>
          <h4 className="text-sm font-medium text-gray-900">
            {translator.translateText(PROBE_RECENT_PROBLEMS_COPY.linesTitle)}
          </h4>
          <LogLines lines={props.replica.lines} />
        </div>
      )}
    </div>
  );
};

const NoProblems: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="space-y-1" data-testid="probe-recent-problems-none">
      <p className="text-sm text-gray-700">
        {translator.translateText(PROBE_RECENT_PROBLEMS_COPY.noProblems)}
      </p>
      <p className="text-sm text-gray-500">
        {translator.translateText(PROBE_RECENT_PROBLEMS_COPY.noProblemsHint)}
      </p>
    </div>
  );
};

export const ProbeRecentProblemsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const card: (body: ReactElement) => ReactElement = (
    body: ReactElement,
  ): ReactElement => {
    return (
      <Card
        title={PROBE_RECENT_PROBLEMS_COPY.problemsTitle}
        description={
          props.isFleet
            ? PROBE_RECENT_PROBLEMS_COPY.fleetProblemsDescription
            : PROBE_RECENT_PROBLEMS_COPY.problemsDescription
        }
      >
        <div data-testid={PROBE_RECENT_PROBLEMS_TEST_ID}>{body}</div>
      </Card>
    );
  };

  if (props.isLoading) {
    return card(<DetailListSkeleton />);
  }

  // The probes with something to say, or that could not be read.
  const shown: Array<ProbeRecentProblemsOfProbe> = props.probes.filter(
    (probe: ProbeRecentProblemsOfProbe): boolean => {
      return Boolean(
        probe.error ||
          probe.problems?.replicas.some(
            (replica: ProbeReplicaRecentProblems): boolean => {
              return (
                replica.lines.length > 0 || replica.disconnections.length > 0
              );
            },
          ),
      );
    },
  );

  if (shown.length === 0) {
    return card(<NoProblems />);
  }

  return card(
    <div className="divide-y divide-gray-100">
      {shown.map((probe: ProbeRecentProblemsOfProbe): ReactElement => {
        const replicas: Array<ProbeReplicaRecentProblems> = (
          probe.problems?.replicas || []
        ).filter((replica: ProbeReplicaRecentProblems): boolean => {
          return replica.lines.length > 0 || replica.disconnections.length > 0;
        });
        const isNamed: boolean = (probe.problems?.replicas.length || 0) > 1;

        return (
          <ProbeSection key={probe.key} probe={probe}>
            <div className="space-y-4">
              {replicas.map(
                (replica: ProbeReplicaRecentProblems): ReactElement => {
                  return (
                    <ReplicaProblems
                      key={replica.instanceId}
                      replica={replica}
                      isNamed={isNamed}
                    />
                  );
                },
              )}
            </div>
          </ProbeSection>
        );
      })}
    </div>,
  );
};

export const ProbeStartupSettingsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const card: (body: ReactElement) => ReactElement = (
    body: ReactElement,
  ): ReactElement => {
    return (
      <Card
        title={PROBE_RECENT_PROBLEMS_COPY.settingsTitle}
        description={
          props.isFleet
            ? PROBE_RECENT_PROBLEMS_COPY.fleetSettingsDescription
            : PROBE_RECENT_PROBLEMS_COPY.settingsDescription
        }
      >
        <div data-testid={PROBE_STARTUP_SETTINGS_TEST_ID}>{body}</div>
      </Card>
    );
  };

  if (props.isLoading) {
    return card(<DetailListSkeleton />);
  }

  const noSettings: ReactElement = (
    <p
      className="text-sm text-gray-600"
      data-testid="probe-startup-settings-none"
    >
      {translator.translateText(PROBE_RECENT_PROBLEMS_COPY.noSettings)}
    </p>
  );

  return card(
    <div className="divide-y divide-gray-100">
      {props.probes.map((probe: ProbeRecentProblemsOfProbe): ReactElement => {
        const replicas: Array<ProbeReplicaRecentProblems> = (
          probe.problems?.replicas || []
        ).filter((replica: ProbeReplicaRecentProblems): boolean => {
          return replica.startupSettings !== null;
        });
        const isNamed: boolean = (probe.problems?.replicas.length || 0) > 1;

        return (
          <ProbeSection key={probe.key} probe={probe}>
            {replicas.length === 0 ? (
              noSettings
            ) : (
              <div className="space-y-4">
                {replicas.map(
                  (replica: ProbeReplicaRecentProblems): ReactElement => {
                    return (
                      <div key={replica.instanceId} className="space-y-2">
                        <ReplicaHeading replica={replica} isShown={isNamed} />
                        <CodeBlock
                          code={replica.startupSettings || ""}
                          language="json"
                          showCopyButton={true}
                        />
                      </div>
                    );
                  },
                )}
              </div>
            )}
          </ProbeSection>
        );
      })}
    </div>,
  );
};

// Both cards, one after the other.
const ProbeRecentProblemsCards: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Fragment>
      <ProbeRecentProblemsCard {...props} />
      <ProbeStartupSettingsCard {...props} />
    </Fragment>
  );
};

export default ProbeRecentProblemsCards;

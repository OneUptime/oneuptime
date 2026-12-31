import {
  SELF_MONITORING_CHANGED_TEST_ID,
  SELF_MONITORING_ENVIRONMENT_TEST_ID,
  SELF_MONITORING_GUIDE,
  SELF_MONITORING_HEARTBEAT_TEST_ID,
  SELF_MONITORING_INGESTION_STOPPED_TEST_ID,
  SELF_MONITORING_KEY_UNUSABLE_TEST_ID,
  SELF_MONITORING_MADE_TEST_ID,
  SELF_MONITORING_ON_CLOUD_TEST_ID,
  SELF_MONITORING_PAGE_TEST_ID,
  SELF_MONITORING_SENDING_WITHIN_MS,
  SELF_MONITORING_SERVICES_TEST_ID,
  SELF_MONITORING_SWITCH_TEST_ID,
  SelfMonitoringCopy,
} from "./SelfMonitoringCopy";
import {
  fetchSelfMonitoring,
  postSelfMonitoringSwitched,
} from "./SelfMonitoringApi";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import SelfHeartbeatHealthUtil from "Common/Types/InstallationHealth/SelfHeartbeatHealth";
import {
  SelfMonitoringOutsideHeartbeat,
  SelfMonitoringRecord,
  SelfMonitoringService,
  SelfMonitoringStatus,
} from "Common/Types/SelfMonitoring/SelfMonitoring";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import { DASHBOARD_URL } from "Common/UI/Config";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import API from "Common/UI/Utils/API/API";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useState,
} from "react";

/*
 * ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME (#12833).
 *
 * One switch, saved when it is flipped: on makes - or finds again - a
 * project with an ingestion key, a dashboard from the OneUptime template
 * and a monitor for each alert to start from, and every OneUptime service
 * and global probe sends its metrics, traces and logs there within a
 * minute, without a restart. Under it, what it made, with links to each,
 * and which of OneUptime's services have sent to the project and when.
 *
 * What stops it working is said only while it applies: an OTLP endpoint
 * the environment names, telemetry ingestion stopped, or a key that can no
 * longer be sent with. Beside it, the heartbeat to someone outside, which
 * it recommends: a OneUptime that stops cannot say so itself.
 */

// A record OneUptime made, in the project: opened in the Dashboard, in a tab of its own.
const dashboardUrl: (route: string) => URL = (route: string): URL => {
  return URL.fromString(DASHBOARD_URL.toString()).addRoute(route);
};

const writeMoment: (value: string) => string = (value: string): string => {
  const date: Date = new Date(value);

  return isNaN(date.getTime()) ? value : writeReaderMoment(date);
};

const isRecent: (value: string | null) => boolean = (
  value: string | null,
): boolean => {
  if (!value) {
    return false;
  }

  const time: number = new Date(value).getTime();

  return !isNaN(time) && Date.now() - time <= SELF_MONITORING_SENDING_WITHIN_MS;
};

// One line of what it made: its name, and the record or "None".
const MadeRow: FunctionComponent<{
  label: string;
  children: ReactNode;
}> = (props: { label: string; children: ReactNode }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="flex flex-wrap items-center justify-between gap-2 py-2">
      <dt className="text-sm text-gray-500">
        {translator.translateText(props.label) || props.label}
      </dt>
      <dd className="flex flex-wrap items-center gap-2 text-sm text-gray-900">
        {props.children}
      </dd>
    </div>
  );
};

const RecordLink: FunctionComponent<{
  record: SelfMonitoringRecord;
  route: string;
  dataTestId: string;
}> = (props: {
  record: SelfMonitoringRecord;
  route: string;
  dataTestId: string;
}): ReactElement => {
  return (
    <Link
      to={dashboardUrl(props.route)}
      openInNewTab={true}
      className="font-medium text-indigo-700 hover:underline"
      dataTestId={props.dataTestId}
    >
      {/* A name a person may have given it, as written. */}
      <bdi>{props.record.name}</bdi>
    </Link>
  );
};

const HeartbeatCard: FunctionComponent<{
  heartbeat: SelfMonitoringOutsideHeartbeat;
}> = (props: { heartbeat: SelfMonitoringOutsideHeartbeat }): ReactElement => {
  const translator: Translator = useTranslator();
  const heartbeat: SelfMonitoringOutsideHeartbeat = props.heartbeat;

  const getPill: GetReactElementFunction = (): ReactElement => {
    if (heartbeat.lastAnswered === null) {
      return (
        <Pill
          text={SelfMonitoringCopy.heartbeatNoneSentYet}
          tone={PillTone.Neutral}
        />
      );
    }

    if (heartbeat.lastAnswered) {
      return (
        <Pill
          text={SelfMonitoringCopy.heartbeatAnswered}
          tone={PillTone.Success}
        />
      );
    }

    // An answer that is not a 2xx is the watcher's own, not a silence.
    if (heartbeat.lastStatusCode !== null) {
      return (
        <Pill
          text={
            translator.translateTemplate(SelfMonitoringCopy.heartbeatRefused, {
              status: String(heartbeat.lastStatusCode),
            }) || ""
          }
          isUserContent={true}
          tone={PillTone.Danger}
        />
      );
    }

    return (
      <Pill
        text={SelfMonitoringCopy.heartbeatNotAnswered}
        tone={PillTone.Danger}
      />
    );
  };

  return (
    <Card
      title={SelfMonitoringCopy.heartbeatTitle}
      description={SelfMonitoringCopy.heartbeatDescription}
      buttons={[
        {
          title: SelfMonitoringCopy.readTheGuide,
          icon: IconProp.Book,
          buttonStyle: ButtonStyleType.NORMAL,
          onClick: () => {
            window.open(SELF_MONITORING_GUIDE, "_blank", "noopener,noreferrer");
          },
        },
      ]}
    >
      <div
        data-testid={SELF_MONITORING_HEARTBEAT_TEST_ID}
        className="space-y-2 text-sm text-gray-700"
      >
        {heartbeat.host ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <span>
                {translator.translateTemplate(
                  SelfMonitoringCopy.heartbeatTo,
                  { host: heartbeat.host },
                  { setsValuesApart: true },
                )}
              </span>
              {getPill()}
            </div>
            {heartbeat.lastSentAt ? (
              <p className="text-gray-500">
                {translator.translateTemplate(
                  SelfMonitoringCopy.heartbeatLastSent,
                  { time: writeMoment(heartbeat.lastSentAt) },
                  { setsValuesApart: true },
                )}
              </p>
            ) : (
              <></>
            )}
            {SelfHeartbeatHealthUtil.isSecretRefused(
              heartbeat.lastStatusCode,
            ) ? (
              <p>
                {translator.translateText(
                  SelfMonitoringCopy.heartbeatNeedsSecret,
                )}
              </p>
            ) : (
              <></>
            )}
          </>
        ) : (
          <p>
            {translator.translateText(SelfMonitoringCopy.heartbeatNotSetUp)}
          </p>
        )}
      </div>
    </Card>
  );
};

const SelfMonitoringSettings: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [status, setStatus] = useState<SelfMonitoringStatus | null>(null);
  const [loadError, setLoadError] = useState<string>("");
  const [savingTo, setSavingTo] = useState<boolean | null>(null);
  const [error, setError] = useState<string>("");

  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    fetchSelfMonitoring()
      .then((loaded: SelfMonitoringStatus) => {
        if (isCurrent) {
          setStatus(loaded);
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setLoadError(API.getFriendlyMessage(err));
        }
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  if (!status) {
    return (
      <div data-testid={SELF_MONITORING_PAGE_TEST_ID}>
        {loadError ? (
          <Card title={SelfMonitoringCopy.cardTitle}>
            <ErrorMessage
              message={loadError}
              whatFailed={say(SelfMonitoringCopy.loadError)}
            />
          </Card>
        ) : (
          <PageSkeleton />
        )}
      </div>
    );
  }

  if (!status.isAvailable) {
    return (
      <div data-testid={SELF_MONITORING_PAGE_TEST_ID}>
        <Card
          title={SelfMonitoringCopy.cardTitle}
          description={SelfMonitoringCopy.cardDescription}
        >
          <p
            className="text-sm text-gray-700"
            data-testid={SELF_MONITORING_ON_CLOUD_TEST_ID}
          >
            {say(SelfMonitoringCopy.onCloud)}
          </p>
        </Card>
      </div>
    );
  }

  const switchTo: (enabled: boolean) => Promise<void> = async (
    enabled: boolean,
  ): Promise<void> => {
    setSavingTo(enabled);
    setError("");

    try {
      setStatus(await postSelfMonitoringSwitched(enabled));
      Toast.success(
        say(
          enabled ? SelfMonitoringCopy.turnedOn : SelfMonitoringCopy.turnedOff,
        ),
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setSavingTo(null);
  };

  const project: SelfMonitoringRecord | null = status.project;
  const hasMadeAnything: boolean =
    Boolean(project) ||
    Boolean(status.dashboard) ||
    status.monitors.length > 0 ||
    Boolean(status.ingestionKey);

  const none: ReactElement = (
    <span className="text-gray-500">{say(SelfMonitoringCopy.none)}</span>
  );

  const renderService: (service: SelfMonitoringService) => ReactElement = (
    service: SelfMonitoringService,
  ): ReactElement => {
    const isSending: boolean = isRecent(service.lastSeenAt);

    return (
      <li
        key={service.name}
        className="flex flex-wrap items-center justify-between gap-2 py-2"
      >
        <span className="text-sm font-medium text-gray-900">
          <bdi>{service.name}</bdi>
        </span>
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-sm text-gray-500">
            {service.lastSeenAt
              ? translator.translateTemplate(
                  SelfMonitoringCopy.lastSeen,
                  { time: writeMoment(service.lastSeenAt) },
                  { setsValuesApart: true },
                )
              : say(SelfMonitoringCopy.neverSeen)}
          </span>
          <Pill
            text={
              isSending ? SelfMonitoringCopy.sending : SelfMonitoringCopy.silent
            }
            tone={
              isSending
                ? PillTone.Success
                : status.enabled
                  ? PillTone.Warning
                  : PillTone.Paused
            }
          />
        </span>
      </li>
    );
  };

  return (
    <div data-testid={SELF_MONITORING_PAGE_TEST_ID}>
      <Card
        title={SelfMonitoringCopy.cardTitle}
        description={SelfMonitoringCopy.cardDescription}
      >
        <div className="space-y-4">
          <Toggle
            title={SelfMonitoringCopy.switchTitle}
            description={
              status.enabled
                ? SelfMonitoringCopy.switchOnDescription
                : SelfMonitoringCopy.switchOffDescription
            }
            value={savingTo === null ? status.enabled : savingTo}
            disabled={savingTo !== null}
            dataTestId={SELF_MONITORING_SWITCH_TEST_ID}
            onChange={(enabled: boolean) => {
              switchTo(enabled).catch(() => {
                // Said under the switch.
              });
            }}
          />

          {savingTo === true ? (
            <p className="text-sm text-gray-500">
              {say(SelfMonitoringCopy.settingUp)}
            </p>
          ) : (
            <></>
          )}

          {error ? <ErrorMessage message={error} /> : <></>}

          {status.changedAt ? (
            <p
              className="text-sm text-gray-500"
              data-testid={SELF_MONITORING_CHANGED_TEST_ID}
            >
              {status.changedBy
                ? translator.translateTemplate(
                    SelfMonitoringCopy.changedBy,
                    {
                      name: status.changedBy,
                      time: writeMoment(status.changedAt),
                    },
                    { setsValuesApart: true },
                  )
                : translator.translateTemplate(
                    SelfMonitoringCopy.changedAt,
                    { time: writeMoment(status.changedAt) },
                    { setsValuesApart: true },
                  )}
            </p>
          ) : (
            <></>
          )}

          {status.enabled && status.isEnvironmentEndpointSet ? (
            <Alert
              type={AlertType.WARNING}
              dataTestId={SELF_MONITORING_ENVIRONMENT_TEST_ID}
              title={say(SelfMonitoringCopy.environmentEndpoint)}
            />
          ) : (
            <></>
          )}

          {status.enabled && status.isTelemetryIngestionDisabled ? (
            <Alert
              type={AlertType.WARNING}
              dataTestId={SELF_MONITORING_INGESTION_STOPPED_TEST_ID}
              title={say(SelfMonitoringCopy.ingestionStopped)}
            />
          ) : (
            <></>
          )}

          {status.enabled && !status.isIngestionKeyUsable ? (
            <Alert
              type={AlertType.DANGER}
              dataTestId={SELF_MONITORING_KEY_UNUSABLE_TEST_ID}
              title={say(SelfMonitoringCopy.keyUnusableNote)}
            />
          ) : (
            <></>
          )}

          {hasMadeAnything ? (
            <div data-testid={SELF_MONITORING_MADE_TEST_ID}>
              <h3 className="text-sm font-semibold text-gray-900">
                {say(SelfMonitoringCopy.madeTitle)}
              </h3>
              <dl className="divide-y divide-gray-100">
                <MadeRow label={SelfMonitoringCopy.project}>
                  {project ? (
                    <RecordLink
                      record={project}
                      route={`/${project.id}/home/`}
                      dataTestId={`${SELF_MONITORING_MADE_TEST_ID}-project`}
                    />
                  ) : (
                    none
                  )}
                </MadeRow>
                <MadeRow label={SelfMonitoringCopy.dashboard}>
                  {project && status.dashboard ? (
                    <RecordLink
                      record={status.dashboard}
                      route={`/${project.id}/dashboards/${status.dashboard.id}`}
                      dataTestId={`${SELF_MONITORING_MADE_TEST_ID}-dashboard`}
                    />
                  ) : (
                    none
                  )}
                </MadeRow>
                <MadeRow label={SelfMonitoringCopy.monitors}>
                  {project && status.monitors.length > 0 ? (
                    <Link
                      to={dashboardUrl(`/${project.id}/monitors`)}
                      openInNewTab={true}
                      className="font-medium text-indigo-700 hover:underline"
                      dataTestId={`${SELF_MONITORING_MADE_TEST_ID}-monitors`}
                    >
                      {translator.translatePlural(
                        SelfMonitoringCopy.monitorCount,
                        status.monitors.length,
                      )}
                    </Link>
                  ) : (
                    none
                  )}
                </MadeRow>
                <MadeRow label={SelfMonitoringCopy.ingestionKey}>
                  {status.ingestionKey ? (
                    <>
                      <bdi>{status.ingestionKey.name}</bdi>
                      <Pill
                        text={
                          status.isIngestionKeyUsable
                            ? SelfMonitoringCopy.keyUsable
                            : SelfMonitoringCopy.keyUnusable
                        }
                        tone={
                          status.isIngestionKeyUsable
                            ? PillTone.Success
                            : PillTone.Danger
                        }
                      />
                    </>
                  ) : (
                    none
                  )}
                </MadeRow>
              </dl>
            </div>
          ) : (
            <></>
          )}

          {project ? (
            <div data-testid={SELF_MONITORING_SERVICES_TEST_ID}>
              <h3 className="text-sm font-semibold text-gray-900">
                {say(SelfMonitoringCopy.servicesTitle)}
              </h3>
              {status.services.length > 0 ? (
                <ul className="divide-y divide-gray-100">
                  {status.services.map(renderService)}
                </ul>
              ) : (
                <p className="py-2 text-sm text-gray-500">
                  {say(SelfMonitoringCopy.noServicesYet)}
                </p>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      </Card>

      <HeartbeatCard heartbeat={status.heartbeat} />
    </div>
  );
};

export default SelfMonitoringSettings;

import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { SelfMonitoringCopy } from "../Settings/SelfMonitoring/SelfMonitoringCopy";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import {
  isWeeklyHealthDigestOn,
  isWeeklyHealthDigestOnByDefault,
} from "Common/Types/InstallationHealth/WeeklyHealthDigest";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ServerAlertReach } from "Common/Types/ServerSending/ServerAlertReach";
import ServerAlertsAnswerUtil, {
  SERVER_ALERT_NOT_SENT_REASONS,
  SERVER_ALERTS_ROUTE,
  SERVER_ALERTS_TEST_ROUTE,
  ServerAlertsAnswer,
  ServerAlertTestResult,
  ServerAlertToldRow,
} from "Common/Types/ServerSending/ServerAlertsAnswer";
import {
  isServerAlertPushOnByDefault,
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
} from "Common/Types/ServerSending/ServerAlerts";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Link from "Common/UI/Components/Link/Link";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL, BILLING_ENABLED } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHERE MASTER ADMINS ARE TOLD WHEN SOMETHING ON THE SERVER STOPS WORKING
 * (#6879, #12788): EACH SUBJECT, NAMED ON THE CARD (#12804).
 *
 * The banner says "Email is failing" to whoever opens the product; this is
 * for when nobody does. What is told, when and by which way is the server's
 * to decide (server_alert_subjects and finding_alerts in Rust). The card
 * chooses the ways - a push to the master admins' own devices, an SMS to
 * the number given here, beside the Admin Notification Email of Settings >
 * Emails - and lists, of each subject, what it last told and where its next
 * message goes. The alert destinations below it get every message too: a
 * project on this server added there pages its on-call.
 *
 * Under the choices, whom they reach now (#12787, GET
 * /global-config/server-alerts): how many devices push reaches, and a
 * warning when nobody would be told that the server's email stopped - a
 * new server's push reaches no device until a master admin signs in to
 * the OneUptime app. Send Test tries every way chosen, and says what each
 * did and what its provider said.
 *
 * Then the one outage none of them can tell of (#13075): that OneUptime
 * itself stopped, or the PostgreSQL it reads all this from. A heartbeat to
 * another OneUptime does, and the card links the page that sets it up. Not
 * on OneUptime Cloud, which its own team watches.
 *
 * The Weekly Health Digest switch (#12801): whether the master admins and
 * the Admin Notification Email are emailed the week of OneUptime Health on
 * Monday mornings, when there is something to say. On until turned off on
 * a self-hosted server, off on OneUptime Cloud until turned on.
 */

export const SERVER_ALERTS_CARD_TEST_ID: string = "server-alerts";
export const SERVER_ALERTS_REACH_TEST_ID: string = "server-alerts-reach";
export const SERVER_ALERTS_NOBODY_TEST_ID: string = "server-alerts-nobody";
export const SERVER_ALERTS_TEST_RESULTS_TEST_ID: string =
  "server-alerts-test-results";
export const SERVER_ALERTS_DIGEST_TEST_ID: string = "server-alerts-digest";
export const SERVER_ALERTS_HEARTBEAT_TEST_ID: string =
  "server-alerts-heartbeat";

export const SERVER_ALERTS_COPY: {
  title: string;
  description: string;
  editButton: string;
  phoneTitle: string;
  phoneDescription: string;
  pushTitle: string;
  pushDescription: string;
  // The week of OneUptime Health, on Monday mornings (#12801).
  digestTitle: string;
  digestDescription: string;
  on: string;
  off: string;
  none: string;
  pushReaches: PluralTemplate;
  pushReachesNoDevice: string;
  reachesNobody: string;
  sendTest: string;
  testTitle: string;
  testSending: string;
  testNothingChosen: string;
  testTook: string;
  testNotTaken: string;
  testNoReason: string;
  channels: Record<ServerAlertChannel, string>;
  // What each subject tells, when it last did and where it goes (#12788).
  toldTitle: string;
  toldNever: string;
  toldStopped: string;
  toldOver: string;
  goesTo: string;
  goesNowhere: string;
  subjects: Record<ServerAlertSubject, string>;
  goesToChannels: Record<ServerAlertChannel, string>;
} = {
  title: translationKey("Outage Notifications"),
  // Every subject has a sentence in the list below (#12804): this names none.
  description: translationKey(
    "Master admins are told when anything listed below stops working on this server, once a day while it lasts, and as soon as it works again: never through the channel that stopped.",
  ),
  editButton: translationKey("Edit Outage Notifications"),
  phoneTitle: translationKey("Text This Number"),
  phoneDescription: translationKey(
    "An SMS goes to this number through this server's own SMS settings. Leave it empty to send none.",
  ),
  pushTitle: translationKey("Push to Master Admins' Devices"),
  pushDescription: translationKey(
    "A push notification goes to every device a master admin signed in to the OneUptime app on.",
  ),
  digestTitle: translationKey("Weekly Health Digest"),
  digestDescription: translationKey(
    "Each Monday morning, master admins and the Admin Notification Email get the week of OneUptime Health by email, when there is something to say.",
  ),
  on: translationKey("On"),
  off: translationKey("Off"),
  none: translationKey("None"),
  /*
   * How many devices push reaches now (#12787). A plural is its two forms
   * as written, so the strings check reads it as one, under the other
   * form's key and its _one.
   */
  pushReaches: {
    one: "Push reaches {{count}} device of master admins.",
    other: "Push reaches {{count}} devices of master admins.",
  },
  pushReachesNoDevice: translationKey(
    "Push reaches no device yet: no master admin has signed in to the OneUptime app.",
  ),
  reachesNobody: translationKey(
    "When this server's email stops working, nobody is told: no master admin has a device push reaches, and no number is texted. Sign in to the OneUptime app as a master admin, or give a number to text.",
  ),
  sendTest: translationKey("Send Test"),
  testTitle: translationKey("Test Outage Notification"),
  testSending: translationKey("Sending a test through each way chosen…"),
  testNothingChosen: translationKey(
    "Nothing is chosen, so no test went out. Give a number to text, or turn push on.",
  ),
  testTook: translationKey("{{channel}}: sent."),
  testNotTaken: translationKey("{{channel}}: not sent. {{reason}}"),
  testNoReason: SERVER_ALERT_NOT_SENT_REASONS.noReason,
  channels: {
    [ServerAlertChannel.Push]: translationKey("Push to master admins' devices"),
    [ServerAlertChannel.SMS]: translationKey("SMS to the number above"),
    [ServerAlertChannel.Email]: translationKey("Admin Notification Email"),
    [ServerAlertChannel.Destinations]: translationKey("Alert Destinations"),
    [ServerAlertChannel.MasterAdmins]: translationKey(
      "Master admins' own email, sent to you alone for the test",
    ),
  },
  toldTitle: translationKey("What master admins are told"),
  toldNever: translationKey("Not told yet."),
  toldStopped: translationKey("Last told {{time}}, that it stopped."),
  toldOver: translationKey("Last told {{time}}, that it was over."),
  goesTo: translationKey("Goes to: {{channels}}."),
  goesNowhere: translationKey("Nothing can carry it now."),
  subjects: {
    [ServerAlertSubject.Email]: translationKey(
      "This server's email stops working, and works again.",
    ),
    [ServerAlertSubject.SMS]: translationKey(
      "This server's SMS stop going out, and go out again.",
    ),
    [ServerAlertSubject.Call]: translationKey(
      "This server's phone calls stop going out, and go out again.",
    ),
    [ServerAlertSubject.Push]: translationKey(
      "This server's push notifications stop going out, and go out again.",
    ),
    [ServerAlertSubject.WhatsApp]: translationKey(
      "This server's WhatsApp messages stop going out, and go out again.",
    ),
    [ServerAlertSubject.Telegram]: translationKey(
      "This server's Telegram messages stop going out, and go out again.",
    ),
    [ServerAlertSubject.CustomChannels]: translationKey(
      "A custom notification channel stops delivering pages, and delivers again.",
    ),
    // The server's own apps, which every project uses (#13056).
    [ServerAlertSubject.SlackApp]: translationKey(
      "This server's Slack app stops working for every project, and works again.",
    ),
    [ServerAlertSubject.MicrosoftTeamsApp]: translationKey(
      "This server's Microsoft Teams app stops working for every project, and works again.",
    ),
    [ServerAlertSubject.GlobalProbes]: translationKey(
      "Every global probe stops reporting, and one reports again.",
    ),
    [ServerAlertSubject.GlobalProbesBehind]: translationKey(
      "A global probe falls behind its monitors, and catches up.",
    ),
    [ServerAlertSubject.GlobalProbesDisconnected]: translationKey(
      "A global probe stops reporting while another still reports, and reports again.",
    ),
    [ServerAlertSubject.GlobalRunners]: translationKey(
      "A global Runner stops heartbeating, and heartbeats again.",
    ),
    [ServerAlertSubject.ProbeWorkRefused]: translationKey(
      "This server's replicas stop handing the probes their work, and hand it out again.",
    ),
    [ServerAlertSubject.BackgroundWork]: translationKey(
      "No server takes the jobs of paging, notifications or the scheduled jobs, or they run late, and when they run again.",
    ),
    [ServerAlertSubject.ValkeyPressure]: translationKey(
      "Valkey runs short of memory, and recovers.",
    ),
    [ServerAlertSubject.PostgresConnections]: translationKey(
      "PostgreSQL nears its connection limit, and recovers.",
    ),
    [ServerAlertSubject.ClickhouseBackpressure]: translationKey(
      "ClickHouse refuses telemetry, and takes it again.",
    ),
    [ServerAlertSubject.ClickhouseDisk]: translationKey(
      "ClickHouse's disk is almost full, and has room again.",
    ),
    // Scheduled backups that stop are told too, with why (#13089).
    [ServerAlertSubject.Backups]: translationKey(
      "A backup fails, none is made for a week, or scheduled backups stop, and backups work again.",
    ),
    [ServerAlertSubject.HealthFindings]: translationKey(
      "OneUptime Health finds anything else to fix: once it is found, once a day while it stays, and once it is fixed.",
    ),
  },
  goesToChannels: {
    [ServerAlertChannel.Push]: translationKey("Push"),
    [ServerAlertChannel.SMS]: translationKey("SMS"),
    [ServerAlertChannel.Email]: translationKey("Admin Notification Email"),
    [ServerAlertChannel.Destinations]: translationKey("Alert Destinations"),
    [ServerAlertChannel.MasterAdmins]: translationKey(
      "Master admins' own email",
    ),
  },
};

// Whether push is on, as the job reads it: nobody chose means the default.
export const isServerAlertPushOn: (value: unknown) => boolean = (
  value: unknown,
): boolean => {
  return typeof value === "boolean"
    ? value
    : isServerAlertPushOnByDefault(BILLING_ENABLED);
};

/*
 * Whom outage notifications reach now, and what each told last (#12788),
 * or null when it could not be read.
 */
export const readServerAlertsAnswer: () => Promise<ServerAlertsAnswer | null> =
  async (): Promise<ServerAlertsAnswer | null> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            SERVER_ALERTS_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
        return null;
      }

      return ServerAlertsAnswerUtil.parseAnswer(response.data);
    } catch {
      return null;
    }
  };

// Whom outage notifications reach now, or null when it could not be read.
export const readServerAlertReach: () => Promise<ServerAlertReach | null> =
  async (): Promise<ServerAlertReach | null> => {
    return (await readServerAlertsAnswer())?.reach || null;
  };

export const SERVER_ALERTS_TOLD_TEST_ID: string = "server-alerts-told";

// When a subject was last told, and where a message about it goes now (#12788).
const ServerAlertToldDetails: FunctionComponent<{
  row: ServerAlertToldRow;
}> = (props: { row: ServerAlertToldRow }): ReactElement => {
  const translator: Translator = useTranslator();
  const row: ServerAlertToldRow = props.row;
  const toldAt: Date | null = row.toldAt ? new Date(row.toldAt) : null;
  const lastTold: string | undefined =
    row.told && toldAt
      ? translator.translateTemplate(
          row.told === ServerAlertCondition.Failing
            ? SERVER_ALERTS_COPY.toldStopped
            : SERVER_ALERTS_COPY.toldOver,
          { time: writeReaderMoment(toldAt) },
        )
      : translator.translateText(SERVER_ALERTS_COPY.toldNever);
  const goesTo: string | undefined =
    row.channels.length > 0
      ? translator.translateTemplate(SERVER_ALERTS_COPY.goesTo, {
          channels: row.channels
            .map((channel: ServerAlertChannel): string => {
              return (
                translator.translateText(
                  SERVER_ALERTS_COPY.goesToChannels[channel],
                ) || ""
              );
            })
            .join(", "),
        })
      : translator.translateText(SERVER_ALERTS_COPY.goesNowhere);

  return (
    <p className="text-sm text-gray-500">
      {lastTold} {goesTo}
    </p>
  );
};

/*
 * Every subject the job tells of (#12788, #12804): what it tells, in a
 * sentence of its own, so the card can never leave one out - and, where
 * the server answered it, when it last told it and where a message about
 * it goes now. A list, read top to bottom, in the job's order.
 */
export const ServerAlertsToldList: FunctionComponent<{
  // What the server answered; null: not read, and the sentences alone show.
  told: Array<ServerAlertToldRow> | null;
}> = (props: { told: Array<ServerAlertToldRow> | null }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="mt-6" data-testid={SERVER_ALERTS_TOLD_TEST_ID}>
      <h3 className="text-sm font-medium text-gray-900">
        {translator.translateText(SERVER_ALERTS_COPY.toldTitle)}
      </h3>
      <ul className="mt-2 divide-y divide-gray-100">
        {Object.values(ServerAlertSubject).map(
          (subject: ServerAlertSubject) => {
            const row: ServerAlertToldRow | undefined = props.told?.find(
              (candidate: ServerAlertToldRow): boolean => {
                return candidate.subject === subject;
              },
            );

            return (
              <li key={subject} className="py-2" data-subject={subject}>
                <p className="text-sm text-gray-900">
                  {translator.translateText(
                    SERVER_ALERTS_COPY.subjects[subject],
                  )}
                </p>
                {row ? <ServerAlertToldDetails row={row} /> : <></>}
              </li>
            );
          },
        )}
      </ul>
    </div>
  );
};

const ServerAlertsCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [reach, setReach] = useState<ServerAlertReach | null>(null);
  const [told, setTold] = useState<Array<ServerAlertToldRow> | null>(null);
  const [isTestShown, setIsTestShown] = useState<boolean>(false);
  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testResults, setTestResults] = useState<Array<ServerAlertTestResult>>(
    [],
  );
  const [testError, setTestError] = useState<string>("");

  const readReach: () => void = (): void => {
    void readServerAlertsAnswer().then((value: ServerAlertsAnswer | null) => {
      setReach(value?.reach || null);
      setTold(value?.told || null);
    });
  };

  useEffect(() => {
    readReach();
  }, []);

  const sendTest: () => Promise<void> = async (): Promise<void> => {
    setIsTestShown(true);
    setIsTesting(true);
    setTestResults([]);
    setTestError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            SERVER_ALERTS_TEST_ROUTE,
          ),
          data: {},
        });

      if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
        setTestError(API.getFriendlyMessage(response));
      } else {
        setTestResults(
          ServerAlertsAnswerUtil.parseTestAnswer(response.data).results,
        );
      }
    } catch (err) {
      setTestError(API.getFriendlyMessage(err));
    }

    setIsTesting(false);
    // A test push went out or did not: where push stands may have changed.
    readReach();
  };

  const getTestReport: () => string | ReactElement = ():
    | string
    | ReactElement => {
    if (testResults.length === 0) {
      return SERVER_ALERTS_COPY.testNothingChosen;
    }

    return (
      <ul
        className="space-y-1 text-sm text-gray-600"
        data-testid={SERVER_ALERTS_TEST_RESULTS_TEST_ID}
      >
        {testResults.map((result: ServerAlertTestResult) => {
          const channel: string =
            translator.translateText(
              SERVER_ALERTS_COPY.channels[result.channel],
            ) || SERVER_ALERTS_COPY.channels[result.channel];
          // The server's own reasons are translated; a provider's are not.
          const said: string = result.said || SERVER_ALERTS_COPY.testNoReason;
          const reason: string = translator.translateText(said) || said;

          return (
            <li key={result.channel} data-channel={result.channel}>
              {result.took
                ? translator.translateTemplate(SERVER_ALERTS_COPY.testTook, {
                    channel: channel,
                  })
                : translator.translateTemplate(
                    SERVER_ALERTS_COPY.testNotTaken,
                    { channel: channel, reason: reason },
                  )}
            </li>
          );
        })}
      </ul>
    );
  };

  return (
    <div data-testid={SERVER_ALERTS_CARD_TEST_ID}>
      <CardModelDetail<GlobalConfig>
        name="Outage Notifications"
        cardProps={{
          title: SERVER_ALERTS_COPY.title,
          description: SERVER_ALERTS_COPY.description,
          buttons: [
            {
              title: SERVER_ALERTS_COPY.sendTest,
              buttonStyle: ButtonStyleType.NORMAL,
              icon: IconProp.Bell,
              onClick: () => {
                void sendTest();
              },
            },
          ],
        }}
        isEditable={true}
        editButtonText={SERVER_ALERTS_COPY.editButton}
        editModalTitle={SERVER_ALERTS_COPY.editButton}
        onSaveSuccess={() => {
          readReach();
        }}
        formFields={[
          {
            field: {
              serverAlertPhoneNumber: true,
            },
            title: SERVER_ALERTS_COPY.phoneTitle,
            description: SERVER_ALERTS_COPY.phoneDescription,
            fieldType: FormFieldSchemaType.Phone,
            required: false,
          },
          {
            field: {
              isServerAlertPushOn: true,
            },
            title: SERVER_ALERTS_COPY.pushTitle,
            description: SERVER_ALERTS_COPY.pushDescription,
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: isServerAlertPushOnByDefault(BILLING_ENABLED),
            startsOnDefaultWhenEmpty: true,
          },
          {
            field: {
              isWeeklyHealthDigestOn: true,
            },
            title: SERVER_ALERTS_COPY.digestTitle,
            description: SERVER_ALERTS_COPY.digestDescription,
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: isWeeklyHealthDigestOnByDefault(BILLING_ENABLED),
            startsOnDefaultWhenEmpty: true,
          },
        ]}
        modelDetailProps={{
          modelType: GlobalConfig,
          id: "model-detail-server-alerts",
          fields: [
            {
              field: {
                serverAlertPhoneNumber: true,
              },
              title: SERVER_ALERTS_COPY.phoneTitle,
              fieldType: FieldType.Phone,
              placeholder: SERVER_ALERTS_COPY.none,
            },
            {
              field: {
                isServerAlertPushOn: true,
              },
              title: SERVER_ALERTS_COPY.pushTitle,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                const isOn: boolean = isServerAlertPushOn(
                  item.isServerAlertPushOn,
                );

                return (
                  <div>
                    <span className="text-sm text-gray-900">
                      {translator.translateText(
                        isOn ? SERVER_ALERTS_COPY.on : SERVER_ALERTS_COPY.off,
                      )}
                    </span>
                    {isOn && reach ? (
                      <p
                        className="mt-1 text-sm text-gray-600"
                        data-testid={SERVER_ALERTS_REACH_TEST_ID}
                      >
                        {reach.push.devices > 0
                          ? translator.translatePlural(
                              SERVER_ALERTS_COPY.pushReaches,
                              reach.push.devices,
                            )
                          : translator.translateText(
                              SERVER_ALERTS_COPY.pushReachesNoDevice,
                            )}
                      </p>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            },
            {
              field: {
                isWeeklyHealthDigestOn: true,
              },
              title: SERVER_ALERTS_COPY.digestTitle,
              fieldType: FieldType.Element,
              getElement: (item: GlobalConfig): ReactElement => {
                return (
                  <span
                    className="text-sm text-gray-900"
                    data-testid={SERVER_ALERTS_DIGEST_TEST_ID}
                  >
                    {translator.translateText(
                      isWeeklyHealthDigestOn(
                        item.isWeeklyHealthDigestOn,
                        BILLING_ENABLED,
                      )
                        ? SERVER_ALERTS_COPY.on
                        : SERVER_ALERTS_COPY.off,
                    )}
                  </span>
                );
              },
            },
          ],
          modelId: ObjectID.getZeroObjectID(),
        }}
      >
        <>
          {reach && !reach.reachesWhenEmailFails ? (
            <div className="mt-4" data-testid={SERVER_ALERTS_NOBODY_TEST_ID}>
              <Alert
                type={AlertType.WARNING}
                title={SERVER_ALERTS_COPY.reachesNobody}
              />
            </div>
          ) : (
            <></>
          )}
          {BILLING_ENABLED ? (
            <></>
          ) : (
            <p
              className="mt-6 text-sm text-gray-600"
              data-testid={SERVER_ALERTS_HEARTBEAT_TEST_ID}
            >
              {translator.translateText(
                SelfMonitoringCopy.heartbeatDescription,
              )}{" "}
              <Link
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.SETTINGS_SELF_MONITORING] as Route,
                )}
                className="text-indigo-600 hover:underline"
              >
                {translator.translateText(SelfMonitoringCopy.openSettings)}
              </Link>
            </p>
          )}
          <ServerAlertsToldList told={told} />
        </>
      </CardModelDetail>

      {isTestShown ? (
        <ConfirmModal
          title={SERVER_ALERTS_COPY.testTitle}
          error={testError}
          description={
            isTesting
              ? SERVER_ALERTS_COPY.testSending
              : testError
                ? ""
                : getTestReport()
          }
          submitButtonText={"Close"}
          isLoading={isTesting}
          onSubmit={() => {
            setIsTestShown(false);
            setTestResults([]);
            setTestError("");
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default ServerAlertsCard;

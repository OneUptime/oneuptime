import AdminModelAPI from "../../Utils/ModelAPI";
import Project from "Common/Models/DatabaseModels/Project";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ServerAlertDestinationsUtil, {
  SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE,
  SERVER_ALERT_DESTINATIONS_ROUTE,
  SERVER_ALERT_DESTINATIONS_TEST_ROUTE,
  ServerAlertDestinationKind,
  ServerAlertDestinationRegion,
  ServerAlertDestinationRow,
  ServerAlertDestinationTestResult,
} from "Common/Types/ServerSending/ServerAlertDestinations";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * WHERE OUTAGE NOTIFICATIONS GO BESIDE THE MASTER ADMINS (#12789).
 *
 * Under Outage Notifications: the alert destinations, each with Send Test
 * and Remove, and Add Destination. Every message the server-alerts job
 * sends master admins goes to each destination too - a webhook, signed;
 * Slack; Microsoft Teams; PagerDuty or Opsgenie, an incident that resolves
 * when it clears; or a OneUptime project's on-call, an alert labelled
 * oneuptime-server that resolves when it clears. The capacity emails that a
 * limit is near do not: nobody is called at night for a disk that is 80%
 * full (#18511). Another OneUptime or OneUptime Cloud is what the form
 * recommends: a project on this server goes down with it.
 *
 * The server never answers a secret, a key or more of an address than a
 * log keeps (ServerAlertDestinationRow), so a destination is not edited:
 * it is removed and added again.
 */

export const SERVER_ALERT_DESTINATIONS_CARD_TEST_ID: string =
  "server-alert-destinations";
export const SERVER_ALERT_DESTINATION_ROW_TEST_ID: string =
  "server-alert-destination";
export const SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID: string =
  "server-alert-destination-test-result";

// The most projects the form lists: a server with more types another OneUptime's.
const PROJECTS_LISTED: number = 100;

export const SERVER_ALERT_DESTINATIONS_COPY: {
  title: string;
  description: string;
  add: string;
  none: string;
  sendTest: string;
  remove: string;
  removeTitle: string;
  removeDescription: string;
  removed: string;
  added: string;
  testing: string;
  testTook: string;
  testNotTaken: string;
  testNoReason: string;
  kinds: Record<ServerAlertDestinationKind, string>;
  regions: Record<ServerAlertDestinationRegion, string>;
  kindTitle: string;
  kindDescription: string;
  nameTitle: string;
  nameDescription: string;
  namePlaceholder: string;
  webhookUrlTitle: string;
  webhookUrlDescription: string;
  secretTitle: string;
  secretDescription: string;
  slackUrlTitle: string;
  slackUrlDescription: string;
  teamsUrlTitle: string;
  teamsUrlDescription: string;
  pagerDutyKeyTitle: string;
  pagerDutyKeyDescription: string;
  opsgenieKeyTitle: string;
  opsgenieKeyDescription: string;
  regionTitle: string;
  regionDescription: string;
  remoteUrlTitle: string;
  remoteUrlDescription: string;
  apiKeyTitle: string;
  apiKeyDescription: string;
  projectTitle: string;
  projectDescription: string;
  onCallPolicyTitle: string;
  onCallPolicyDescription: string;
} = {
  title: translationKey("Alert Destinations"),
  description: translationKey(
    "Each destination here, such as Slack, Microsoft Teams or PagerDuty, is told what needs fixing and when it is over. A limit that is only near, such as a disk 80% full, is emailed to master admins alone.",
  ),
  add: translationKey("Add Destination"),
  none: translationKey(
    "No alert destinations yet: outage notifications go to master admins alone.",
  ),
  sendTest: translationKey("Send Test"),
  remove: translationKey("Remove"),
  removeTitle: translationKey("Remove Alert Destination"),
  removeDescription: translationKey(
    "Outage notifications stop going to {{name}}.",
  ),
  removed: translationKey("{{name}} removed."),
  added: translationKey("{{name}} added. Send it a test to see it arrive."),
  testing: translationKey("Sending a test…"),
  testTook: translationKey("Test sent to {{name}}."),
  testNotTaken: translationKey("Not sent: {{reason}}"),
  testNoReason: translationKey("No reason was given."),
  kinds: {
    [ServerAlertDestinationKind.Webhook]: translationKey("Webhook"),
    [ServerAlertDestinationKind.Slack]: translationKey("Slack"),
    [ServerAlertDestinationKind.MicrosoftTeams]:
      translationKey("Microsoft Teams"),
    [ServerAlertDestinationKind.PagerDuty]: translationKey("PagerDuty"),
    [ServerAlertDestinationKind.Opsgenie]: translationKey("Opsgenie"),
    [ServerAlertDestinationKind.RemoteOneUptime]: translationKey(
      "Another OneUptime or OneUptime Cloud (recommended)",
    ),
    [ServerAlertDestinationKind.ProjectOnThisServer]: translationKey(
      "A project on this server",
    ),
  },
  regions: {
    [ServerAlertDestinationRegion.US]: translationKey("US"),
    [ServerAlertDestinationRegion.EU]: translationKey("EU"),
  },
  kindTitle: translationKey("Send To"),
  kindDescription: translationKey(
    "A project on this server goes down with it: to page your on-call through OneUptime, prefer another OneUptime or OneUptime Cloud.",
  ),
  nameTitle: translationKey("Name"),
  nameDescription: translationKey("What this card lists the destination by."),
  namePlaceholder: translationKey("Platform on-call"),
  webhookUrlTitle: translationKey("Webhook URL"),
  webhookUrlDescription: translationKey(
    "Each event is posted to this address as JSON: opened, reminder, cleared or test.",
  ),
  secretTitle: translationKey("Shared Secret"),
  secretDescription: translationKey(
    "Each event is signed with it in the X-OneUptime-Signature header: sha256= and the HMAC-SHA256 of the body.",
  ),
  slackUrlTitle: translationKey("Slack Incoming Webhook URL"),
  slackUrlDescription: translationKey(
    "The channel's incoming webhook. It starts with https://hooks.slack.com/services/.",
  ),
  teamsUrlTitle: translationKey("Microsoft Teams Webhook URL"),
  teamsUrlDescription: translationKey(
    "The channel's incoming webhook, or the URL of a workflow that posts to it.",
  ),
  pagerDutyKeyTitle: translationKey("Integration Key"),
  pagerDutyKeyDescription: translationKey(
    "The Events API v2 integration key of the PagerDuty service to open incidents on.",
  ),
  opsgenieKeyTitle: translationKey("API Key"),
  opsgenieKeyDescription: translationKey(
    "The key of an API integration of the Opsgenie team to open alerts for.",
  ),
  regionTitle: translationKey("Region"),
  regionDescription: translationKey("Where the account is served from."),
  remoteUrlTitle: translationKey("OneUptime URL"),
  remoteUrlDescription: translationKey(
    "The address of the other OneUptime, such as https://oneuptime.com.",
  ),
  apiKeyTitle: translationKey("Project API Key"),
  apiKeyDescription: translationKey(
    "An API key of the project to open alerts in, from its Project Settings > Advanced > API Keys, with the permissions Project Member and Create Label.",
  ),
  projectTitle: translationKey("Project"),
  projectDescription: translationKey(
    "The project to open alerts in. Its alert on-call rules can page by the oneuptime-server label.",
  ),
  onCallPolicyTitle: translationKey("On-Call Policy ID"),
  onCallPolicyDescription: translationKey(
    "An on-call policy each alert pages, beside the project's alert on-call rules. Leave it empty to page by the rules alone.",
  ),
};

const C: typeof SERVER_ALERT_DESTINATIONS_COPY = SERVER_ALERT_DESTINATIONS_COPY;

const destinationsUrl: (route: string) => URL = (route: string): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(route);
};

// The rows the server answered, or the refusal it gave.
const readRows: (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
) => Array<ServerAlertDestinationRow> = (
  response: HTTPResponse<JSONObject> | HTTPErrorResponse,
): Array<ServerAlertDestinationRow> => {
  if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
    throw response;
  }

  return ServerAlertDestinationsUtil.parseRows(response.data);
};

// A form value as text: a URL field's value is a URL.
const asText: (value: unknown) => string = (value: unknown): string => {
  return value === undefined || value === null ? "" : String(value).trim();
};

/*
 * What the server is sent of the form: each kind's fields under the names
 * it reads (destination_from_input in Rust). The form keeps a field
 * of each kind apart, so a value typed for one kind never goes with another.
 */
export const toServerAlertDestinationInput: (
  values: JSONObject,
) => JSONObject = (values: JSONObject): JSONObject => {
  const kind: string = asText(values["kind"]);
  const input: JSONObject = { kind: kind, name: asText(values["name"]) };

  switch (kind) {
    case ServerAlertDestinationKind.Webhook:
      input["url"] = asText(values["url"]);
      input["secret"] = asText(values["secret"]);
      break;
    case ServerAlertDestinationKind.Slack:
      input["url"] = asText(values["slackUrl"]);
      break;
    case ServerAlertDestinationKind.MicrosoftTeams:
      input["url"] = asText(values["teamsUrl"]);
      break;
    case ServerAlertDestinationKind.PagerDuty:
      input["key"] = asText(values["pagerDutyKey"]);
      input["region"] = asText(values["region"]);
      break;
    case ServerAlertDestinationKind.Opsgenie:
      input["key"] = asText(values["opsgenieKey"]);
      input["region"] = asText(values["region"]);
      break;
    case ServerAlertDestinationKind.RemoteOneUptime:
      input["url"] = asText(values["remoteUrl"]);
      input["key"] = asText(values["apiKey"]);
      input["onCallPolicyId"] = asText(values["onCallPolicyId"]);
      break;
    case ServerAlertDestinationKind.ProjectOnThisServer:
      input["projectId"] = asText(values["projectId"]);
      input["onCallPolicyId"] = asText(values["onCallPolicyId"]);
      break;
  }

  return input;
};

// The kinds that are a field of the form: which one shows a field.
const isKind: (
  values: FormValues<JSONObject>,
  ...kinds: Array<ServerAlertDestinationKind>
) => boolean = (
  values: FormValues<JSONObject>,
  ...kinds: Array<ServerAlertDestinationKind>
): boolean => {
  return kinds.includes(
    (values as JSONObject)["kind"] as ServerAlertDestinationKind,
  );
};

const ServerAlertDestinationsCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [rows, setRows] = useState<Array<ServerAlertDestinationRow> | null>(
    null,
  );
  const [readError, setReadError] = useState<string>("");
  const [isAddShown, setIsAddShown] = useState<boolean>(false);
  const [isAdding, setIsAdding] = useState<boolean>(false);
  const [addError, setAddError] = useState<string>("");
  const [projects, setProjects] = useState<Array<DropdownOption>>([]);
  const [toRemove, setToRemove] = useState<ServerAlertDestinationRow | null>(
    null,
  );
  const [isRemoving, setIsRemoving] = useState<boolean>(false);
  const [removeError, setRemoveError] = useState<string>("");
  const [testingId, setTestingId] = useState<string>("");
  const [tested, setTested] = useState<
    Record<string, ServerAlertDestinationTestResult>
  >({});

  const say: (text: string, values?: Record<string, string>) => string = (
    text: string,
    values?: Record<string, string>,
  ): string => {
    return values
      ? translator.translateTemplate(text, values) || text
      : translator.translateText(text) || text;
  };

  const readDestinations: () => Promise<void> = async (): Promise<void> => {
    try {
      setRows(
        readRows(
          await API.get<JSONObject>({
            url: destinationsUrl(SERVER_ALERT_DESTINATIONS_ROUTE),
          }),
        ),
      );
      setReadError("");
    } catch (err) {
      setReadError(API.getFriendlyMessage(err));
    }
  };

  useEffect(() => {
    void readDestinations();
  }, []);

  const openAdd: () => void = (): void => {
    setAddError("");
    setIsAddShown(true);

    if (projects.length > 0) {
      return;
    }

    void AdminModelAPI.getList<Project>({
      modelType: Project,
      query: {},
      limit: PROJECTS_LISTED,
      skip: 0,
      select: { _id: true, name: true },
      sort: { name: SortOrder.Ascending },
      requestOptions: { isMultiTenantRequest: true },
    })
      .then((result: ListResult<Project>) => {
        setProjects(
          (result.data || [])
            .filter((project: Project): boolean => {
              return Boolean(project.id);
            })
            .map((project: Project): DropdownOption => {
              // A project's name, as its owner wrote it (#8065).
              return {
                value: project.id!.toString(),
                label: project.name || project.id!.toString(),
                isUserContent: true,
              };
            }),
        );
      })
      .catch(() => {
        // The project field then lists none; the other kinds still add.
      });
  };

  const add: (values: FormValues<JSONObject>) => Promise<void> = async (
    values: FormValues<JSONObject>,
  ): Promise<void> => {
    setIsAdding(true);
    setAddError("");

    try {
      setRows(
        readRows(
          await API.post<JSONObject>({
            url: destinationsUrl(SERVER_ALERT_DESTINATIONS_ROUTE),
            data: {
              destination: toServerAlertDestinationInput(values as JSONObject),
            },
          }),
        ),
      );
      setIsAddShown(false);
      Toast.success(
        say(C.added, { name: String((values as JSONObject)["name"] || "") }),
      );
    } catch (err) {
      const message: string = API.getFriendlyMessage(err);
      setAddError(say(message));
    }

    setIsAdding(false);
  };

  const remove: () => Promise<void> = async (): Promise<void> => {
    if (!toRemove) {
      return;
    }

    setIsRemoving(true);
    setRemoveError("");

    try {
      setRows(
        readRows(
          await API.post<JSONObject>({
            url: destinationsUrl(SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE),
            data: { id: toRemove.id },
          }),
        ),
      );
      Toast.success(say(C.removed, { name: toRemove.name }));
      setToRemove(null);
    } catch (err) {
      setRemoveError(say(API.getFriendlyMessage(err)));
    }

    setIsRemoving(false);
  };

  const sendTest: (row: ServerAlertDestinationRow) => Promise<void> = async (
    row: ServerAlertDestinationRow,
  ): Promise<void> => {
    setTestingId(row.id);

    let result: ServerAlertDestinationTestResult;

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: destinationsUrl(SERVER_ALERT_DESTINATIONS_TEST_ROUTE),
          data: { id: row.id },
        });

      result =
        response instanceof HTTPErrorResponse || !response.isSuccess()
          ? { took: false, said: API.getFriendlyMessage(response) }
          : ServerAlertDestinationsUtil.parseTestResult(response.data);
    } catch (err) {
      result = { took: false, said: API.getFriendlyMessage(err) };
    }

    setTested(
      (
        current: Record<string, ServerAlertDestinationTestResult>,
      ): Record<string, ServerAlertDestinationTestResult> => {
        return { ...current, [row.id]: result };
      },
    );
    setTestingId("");
  };

  const getTestLine: (row: ServerAlertDestinationRow) => ReactElement = (
    row: ServerAlertDestinationRow,
  ): ReactElement => {
    const result: ServerAlertDestinationTestResult | undefined = tested[row.id];

    if (testingId === row.id) {
      return <p className="mt-1 text-sm text-gray-500">{say(C.testing)}</p>;
    }

    if (!result) {
      return <></>;
    }

    if (!result.took) {
      return (
        <p
          className="mt-1 text-sm text-red-600"
          data-testid={SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID}
          data-took="false"
        >
          {say(C.testNotTaken, { reason: say(result.said || C.testNoReason) })}
        </p>
      );
    }

    return (
      <p
        className={`mt-1 text-sm ${result.said ? "text-amber-700" : "text-gray-600"}`}
        data-testid={SERVER_ALERT_DESTINATION_TEST_RESULT_TEST_ID}
        data-took="true"
      >
        {say(C.testTook, { name: row.name })}
        {result.said ? ` ${say(result.said)}` : ""}
      </p>
    );
  };

  const regionOptions: Array<DropdownOption> = Object.values(
    ServerAlertDestinationRegion,
  ).map((region: ServerAlertDestinationRegion): DropdownOption => {
    return { value: region, label: C.regions[region] };
  });

  return (
    <div data-testid={SERVER_ALERT_DESTINATIONS_CARD_TEST_ID}>
      <Card
        title={C.title}
        description={C.description}
        buttons={[
          {
            title: C.add,
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Add,
            onClick: openAdd,
          },
        ]}
      >
        {readError ? (
          <p className="text-sm text-red-600">{say(readError)}</p>
        ) : rows && rows.length === 0 ? (
          <p className="text-sm text-gray-500">{say(C.none)}</p>
        ) : (
          <ul className="divide-y divide-gray-100">
            {(rows || []).map((row: ServerAlertDestinationRow) => {
              return (
                <li
                  key={row.id}
                  className="py-3"
                  data-testid={SERVER_ALERT_DESTINATION_ROW_TEST_ID}
                  data-kind={row.kind}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0">
                      <p className="truncate text-sm font-medium text-gray-900">
                        {row.name}
                      </p>
                      <p className="truncate text-sm text-gray-500">
                        {say(C.kinds[row.kind])}
                        {row.target ? ` · ${row.target}` : ""}
                      </p>
                    </div>
                    <div className="flex items-center gap-2">
                      <Button
                        title={C.sendTest}
                        icon={IconProp.Bell}
                        buttonStyle={ButtonStyleType.NORMAL}
                        buttonSize={ButtonSize.Small}
                        isLoading={testingId === row.id}
                        disabled={Boolean(testingId)}
                        onClick={() => {
                          void sendTest(row);
                        }}
                      />
                      <Button
                        title={C.remove}
                        icon={IconProp.Trash}
                        buttonStyle={ButtonStyleType.DANGER_OUTLINE}
                        buttonSize={ButtonSize.Small}
                        onClick={() => {
                          setRemoveError("");
                          setToRemove(row);
                        }}
                      />
                    </div>
                  </div>
                  {getTestLine(row)}
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      {isAddShown ? (
        <BasicFormModal<JSONObject>
          title={C.add}
          name="server-alert-destination-add"
          submitButtonText={C.add}
          isSubmitting={isAdding}
          error={addError || undefined}
          onClose={() => {
            setIsAddShown(false);
          }}
          onSubmit={(values: FormValues<JSONObject>) => {
            void add(values);
          }}
          formProps={{
            name: "server-alert-destination-add",
            initialValues: {
              kind: ServerAlertDestinationKind.RemoteOneUptime,
              region: ServerAlertDestinationRegion.US,
            },
            fields: [
              {
                field: { kind: true },
                dataTestId: "server-alert-destination-kind",
                title: C.kindTitle,
                description: C.kindDescription,
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                dropdownOptions: Object.values(ServerAlertDestinationKind).map(
                  (kind: ServerAlertDestinationKind): DropdownOption => {
                    return { value: kind, label: C.kinds[kind] };
                  },
                ),
              },
              {
                field: { name: true },
                dataTestId: "server-alert-destination-name",
                title: C.nameTitle,
                description: C.nameDescription,
                placeholder: C.namePlaceholder,
                fieldType: FormFieldSchemaType.Text,
                required: true,
              },
              {
                field: { url: true },
                dataTestId: "server-alert-destination-url",
                title: C.webhookUrlTitle,
                description: C.webhookUrlDescription,
                fieldType: FormFieldSchemaType.URL,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(values, ServerAlertDestinationKind.Webhook);
                },
              },
              {
                field: { secret: true },
                dataTestId: "server-alert-destination-secret",
                title: C.secretTitle,
                description: C.secretDescription,
                fieldType: FormFieldSchemaType.Password,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(values, ServerAlertDestinationKind.Webhook);
                },
              },
              {
                field: { slackUrl: true },
                dataTestId: "server-alert-destination-slack-url",
                title: C.slackUrlTitle,
                description: C.slackUrlDescription,
                fieldType: FormFieldSchemaType.URL,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(values, ServerAlertDestinationKind.Slack);
                },
              },
              {
                field: { teamsUrl: true },
                dataTestId: "server-alert-destination-teams-url",
                title: C.teamsUrlTitle,
                description: C.teamsUrlDescription,
                fieldType: FormFieldSchemaType.URL,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.MicrosoftTeams,
                  );
                },
              },
              {
                field: { pagerDutyKey: true },
                dataTestId: "server-alert-destination-pager-duty-key",
                title: C.pagerDutyKeyTitle,
                description: C.pagerDutyKeyDescription,
                fieldType: FormFieldSchemaType.Password,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(values, ServerAlertDestinationKind.PagerDuty);
                },
              },
              {
                field: { opsgenieKey: true },
                dataTestId: "server-alert-destination-opsgenie-key",
                title: C.opsgenieKeyTitle,
                description: C.opsgenieKeyDescription,
                fieldType: FormFieldSchemaType.Password,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(values, ServerAlertDestinationKind.Opsgenie);
                },
              },
              {
                field: { region: true },
                dataTestId: "server-alert-destination-region",
                title: C.regionTitle,
                description: C.regionDescription,
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                dropdownOptions: regionOptions,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.PagerDuty,
                    ServerAlertDestinationKind.Opsgenie,
                  );
                },
              },
              {
                field: { remoteUrl: true },
                dataTestId: "server-alert-destination-remote-url",
                title: C.remoteUrlTitle,
                description: C.remoteUrlDescription,
                fieldType: FormFieldSchemaType.URL,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.RemoteOneUptime,
                  );
                },
              },
              {
                field: { apiKey: true },
                dataTestId: "server-alert-destination-api-key",
                title: C.apiKeyTitle,
                description: C.apiKeyDescription,
                fieldType: FormFieldSchemaType.Password,
                required: true,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.RemoteOneUptime,
                  );
                },
              },
              {
                field: { projectId: true },
                dataTestId: "server-alert-destination-project-id",
                title: C.projectTitle,
                description: C.projectDescription,
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                dropdownOptions: projects,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.ProjectOnThisServer,
                  );
                },
              },
              {
                field: { onCallPolicyId: true },
                dataTestId: "server-alert-destination-on-call-policy-id",
                title: C.onCallPolicyTitle,
                description: C.onCallPolicyDescription,
                fieldType: FormFieldSchemaType.Text,
                required: false,
                showIf: (values: FormValues<JSONObject>): boolean => {
                  return isKind(
                    values,
                    ServerAlertDestinationKind.RemoteOneUptime,
                    ServerAlertDestinationKind.ProjectOnThisServer,
                  );
                },
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {toRemove ? (
        <ConfirmModal
          title={C.removeTitle}
          description={say(C.removeDescription, { name: toRemove.name })}
          submitButtonText={C.remove}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isRemoving}
          error={removeError || undefined}
          onClose={() => {
            setToRemove(null);
          }}
          onSubmit={() => {
            void remove();
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default ServerAlertDestinationsCard;

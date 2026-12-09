import { formatHealthDateTime } from "./HealthTime";
import InstallationHealthActionButton from "../../Components/HealthActions/InstallationHealthActionButton";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  ClickhouseMutation,
  ClickhouseMutationsAnswer,
  ClickhouseSetting,
  getKillMutationStatement,
  parseClickhouseMutationsAnswer,
} from "Common/Types/InstallationHealth/ClickhouseMutations";
import {
  getInstallationHealthAction,
  INSTALLATION_HEALTH_ACTION_FIELDS,
  InstallationHealthActionKind,
} from "Common/Types/InstallationHealth/InstallationHealthActions";
import { ONEUPTIME_HEALTH_GUIDES } from "Common/Types/InstallationHealth/InstallationHealthGuides";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import Card from "Common/UI/Components/Card/Card";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL, IS_ENTERPRISE_EDITION } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * Mutations and merges, on the ClickHouse page of every edition (#12791).
 *
 * OneUptime Health says when a ClickHouse mutation failed, and when
 * ClickHouse refuses inserts, and its fixes send the admin here. This card
 * lists the mutations ClickHouse has not finished, oldest first. For one
 * that failed it says why, with the statement that kills it, to run with
 * clickhouse-client as the guide shows - or, on the Enterprise Edition,
 * Kill Mutation, which asks for its ID to be typed first (#12802,
 * HealthActions). Under them: the merges running and
 * the settings that bound inserts and merges. A mutation's command is never
 * shown: it can hold the values of rows (Common/Types/InstallationHealth/
 * ClickhouseMutations).
 */

export const CLICKHOUSE_MUTATIONS_API_ROUTE: string =
  "/admin/health/clickhouse-mutations";

export const CLICKHOUSE_MUTATIONS_COPY: {
  title: string;
  description: string;
  guide: string;
  notChecked: string;
  loadError: string;
  loadFailed: string;
  none: string;
  merges: { one: string; other: string };
  partsToDo: { one: string; other: string };
  startedOn: string;
  failedOn: string;
  kill: string;
  settings: string;
} = {
  title: translationKey("Mutations and merges"),
  description: translationKey(
    "The mutations ClickHouse has not finished, oldest first, and why each failed. One that keeps failing holds up the mutations after it on its table until it is killed.",
  ),
  guide: translationKey("How to run clickhouse-client"),
  notChecked: translationKey(
    "ClickHouse does not answer, so its mutations could not be read.",
  ),
  // What a page that is not the server's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "ClickHouse's mutations could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("ClickHouse's mutations could not be read."),
  none: translationKey("No mutation is unfinished or failed."),
  merges: {
    one: "{{count}} merge is running.",
    other: "{{count}} merges are running.",
  },
  partsToDo: {
    one: "{{count}} part left to change",
    other: "{{count}} parts left to change",
  },
  startedOn: translationKey("Started on {{time}}"),
  failedOn: translationKey("Failed on {{time}}: {{reason}}"),
  kill: translationKey("To kill it, run this with clickhouse-client:"),
  settings: translationKey("Insert and merge settings:"),
};

type ClickhouseMutationsState =
  | { kind: "loading" }
  | { kind: "answer"; answer: ClickhouseMutationsAnswer }
  | { kind: "failed"; message: string };

export const readClickhouseMutationsState: () => Promise<ClickhouseMutationsState> =
  async (): Promise<ClickhouseMutationsState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            CLICKHOUSE_MUTATIONS_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: ClickhouseMutationsAnswer | null =
        parseClickhouseMutationsAnswer(response.data);

      return answer
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: CLICKHOUSE_MUTATIONS_COPY.loadError };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

const Code: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  return (
    <code className="break-all rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800">
      {props.text}
    </code>
  );
};

const MutationRow: FunctionComponent<{
  mutation: ClickhouseMutation;
  // Whether a failed one offers Kill Mutation: the Enterprise Edition's.
  canKill: boolean;
  onActed?: (() => void) | undefined;
}> = (props: {
  mutation: ClickhouseMutation;
  canKill: boolean;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const mutation: ClickhouseMutation = props.mutation;

  return (
    <li
      className="space-y-1 px-4 py-3 text-sm"
      data-testid="clickhouse-mutation"
    >
      <p className="flex flex-wrap gap-x-2 break-all font-mono text-gray-900">
        <span>{`${mutation.database}.${mutation.table}`}</span>
        <span className="text-gray-500">{mutation.mutationId}</span>
      </p>
      <p className="flex flex-wrap gap-x-3 text-gray-600">
        {mutation.createdAt ? (
          <span>
            {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.startedOn, {
              time: formatHealthDateTime(mutation.createdAt),
            })}
          </span>
        ) : (
          <></>
        )}
        {mutation.partsToDo !== null ? (
          <span>
            {translator.translatePlural(
              CLICKHOUSE_MUTATIONS_COPY.partsToDo,
              mutation.partsToDo,
            )}
          </span>
        ) : (
          <></>
        )}
      </p>
      {mutation.failReason ? (
        <div className="space-y-2" data-testid="clickhouse-mutation-failed">
          <p className="break-words text-red-700">
            {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.failedOn, {
              time: formatHealthDateTime(mutation.failedAt),
              reason: mutation.failReason,
            })}
          </p>
          <p className="text-gray-600">
            {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.kill)}
          </p>
          <div data-testid="clickhouse-mutation-kill">
            <CodeBlock
              code={getKillMutationStatement(mutation)}
              language="sql"
              showCopyButton={true}
              wrapLongLines={true}
            />
          </div>
          {props.canKill ? (
            <InstallationHealthActionButton
              action={getInstallationHealthAction(
                InstallationHealthActionKind.KillClickhouseMutation,
                {
                  [INSTALLATION_HEALTH_ACTION_FIELDS.database]:
                    mutation.database,
                  [INSTALLATION_HEALTH_ACTION_FIELDS.table]: mutation.table,
                  [INSTALLATION_HEALTH_ACTION_FIELDS.mutation]:
                    mutation.mutationId,
                },
              )}
              onActed={props.onActed}
              dataTestId="clickhouse-mutation-kill-button"
            />
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
    </li>
  );
};

export const ClickhouseMutationsBody: FunctionComponent<{
  answer: ClickhouseMutationsAnswer;
  // Whether failed mutations offer Kill Mutation: on the Enterprise Edition.
  canKill?: boolean | undefined;
  // Once one was killed: the card reads the mutations again.
  onActed?: (() => void) | undefined;
}> = (props: {
  answer: ClickhouseMutationsAnswer;
  canKill?: boolean | undefined;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const answer: ClickhouseMutationsAnswer = props.answer;

  if (!answer.checked) {
    return (
      <p
        className="text-sm text-gray-600"
        data-testid="clickhouse-mutations-not-checked"
      >
        {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.notChecked)}
      </p>
    );
  }

  return (
    <div className="space-y-4" data-testid="clickhouse-mutations">
      {answer.mutations.length > 0 ? (
        <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
          {answer.mutations.map(
            (mutation: ClickhouseMutation): ReactElement => {
              return (
                <MutationRow
                  key={`${mutation.database}.${mutation.table}.${mutation.mutationId}`}
                  mutation={mutation}
                  canKill={props.canKill ?? IS_ENTERPRISE_EDITION}
                  onActed={props.onActed}
                />
              );
            },
          )}
        </ul>
      ) : (
        <p
          className="text-sm text-gray-600"
          data-testid="clickhouse-mutations-none"
        >
          {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.none)}
        </p>
      )}
      {answer.activeMerges !== null ? (
        <p className="text-sm text-gray-600" data-testid="clickhouse-merges">
          {translator.translatePlural(
            CLICKHOUSE_MUTATIONS_COPY.merges,
            answer.activeMerges,
          )}
        </p>
      ) : (
        <></>
      )}
      {answer.settings.length > 0 ? (
        <div
          className="space-y-1 text-sm text-gray-600"
          data-testid="clickhouse-insert-settings"
        >
          <p>
            {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.settings)}
          </p>
          <ul className="flex flex-wrap gap-2">
            {answer.settings.map((setting: ClickhouseSetting): ReactElement => {
              return (
                <li key={setting.name}>
                  <Code text={`${setting.name} = ${setting.value}`} />
                </li>
              );
            })}
          </ul>
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

const ClickhouseMutations: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<ClickhouseMutationsState>({
    kind: "loading",
  });
  // Bumped by Try again: the card reads the mutations again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readClickhouseMutationsState()
      .then((next: ClickhouseMutationsState): void => {
        if (isCurrent) {
          setState(next);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const renderBody: () => ReactElement = (): ReactElement => {
    if (state.kind === "loading") {
      return (
        <div data-testid="clickhouse-mutations-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            CLICKHOUSE_MUTATIONS_COPY.loadFailed,
          )}
          onRefreshClick={() => {
            setState({ kind: "loading" });
            setAttempt((count: number): number => {
              return count + 1;
            });
          }}
        />
      );
    }

    return (
      <ClickhouseMutationsBody
        answer={state.answer}
        onActed={() => {
          setAttempt((count: number): number => {
            return count + 1;
          });
        }}
      />
    );
  };

  return (
    <Card
      title={CLICKHOUSE_MUTATIONS_COPY.title}
      description={CLICKHOUSE_MUTATIONS_COPY.description}
      rightElement={
        <Link
          to={new Route(ONEUPTIME_HEALTH_GUIDES.clickhouseMutations)}
          openInNewTab={true}
          className="text-sm text-indigo-600 hover:underline"
        >
          {translator.translateTemplate(CLICKHOUSE_MUTATIONS_COPY.guide)}
        </Link>
      }
    >
      {renderBody()}
    </Card>
  );
};

export default ClickhouseMutations;

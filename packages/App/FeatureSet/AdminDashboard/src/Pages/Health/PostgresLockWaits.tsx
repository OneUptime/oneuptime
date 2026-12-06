import { formatHistoryDuration } from "./FindingsHistoryData";
import InstallationHealthActionButton from "../../Components/HealthActions/InstallationHealthActionButton";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  getInstallationHealthAction,
  INSTALLATION_HEALTH_ACTION_FIELDS,
  InstallationHealthActionKind,
} from "Common/Types/InstallationHealth/InstallationHealthActions";
import { ONEUPTIME_HEALTH_GUIDES } from "Common/Types/InstallationHealth/InstallationHealthGuides";
import {
  getCancelBackendStatement,
  getTerminateBackendStatement,
  parsePostgresLockWaitsAnswer,
  PostgresLockWait,
  PostgresLockWaitsAnswer,
} from "Common/Types/InstallationHealth/PostgresLockWaits";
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
 * Lock waits, on the PostgreSQL page of every edition (#12785).
 *
 * OneUptime Health says when queries wait on locks, and its fix sends the
 * admin here: on the Community Edition this page was only an upsell. This
 * card lists each query that waits, with the query that holds its lock,
 * and the statements that end that one, to run with psql as the guide
 * shows - or, on the Enterprise Edition, End Blocking Query, which asks for
 * the process's ID to be typed first (#12802, HealthActions). Only a
 * master admin signed in reads the statements' text
 * (Common/Types/InstallationHealth/PostgresLockWaits).
 */

export const POSTGRES_LOCK_WAITS_API_ROUTE: string =
  "/admin/health/postgres-lock-waits";

export const POSTGRES_LOCK_WAITS_COPY: {
  title: string;
  description: string;
  guide: string;
  notChecked: string;
  loadError: string;
  loadFailed: string;
  none: string;
  waiting: string;
  waitingNoTime: string;
  holding: string;
  holdingNoTime: string;
  noStatement: string;
  end: string;
} = {
  title: translationKey("Lock waits"),
  description: translationKey(
    "Each query waiting on a lock, with the query that holds it, the longest waiting first. A transaction left open keeps its locks until it ends.",
  ),
  guide: translationKey("How to run psql"),
  notChecked: translationKey(
    "PostgreSQL does not answer, so its lock waits could not be read.",
  ),
  // What a page that is not the server's answer (a proxy's, say) is said as.
  loadError: translationKey(
    "PostgreSQL's lock waits could not be read. Reload the page to try again.",
  ),
  // What failed, first, when the server's own answer explains why.
  loadFailed: translationKey("PostgreSQL's lock waits could not be read."),
  none: translationKey("No query is waiting on a lock."),
  waiting: translationKey(
    "Process {{pid}} has waited {{duration}} for a lock:",
  ),
  waitingNoTime: translationKey("Process {{pid}} is waiting for a lock:"),
  holding: translationKey(
    "Process {{pid}} holds it, in a transaction open for {{duration}}:",
  ),
  holdingNoTime: translationKey("Process {{pid}} holds it:"),
  noStatement: translationKey("No statement"),
  end: translationKey(
    "To end the query that holds the lock, run the first statement with psql. If it does not end, as when it is idle in its transaction, run the second:",
  ),
};

type PostgresLockWaitsState =
  | { kind: "loading" }
  | { kind: "answer"; answer: PostgresLockWaitsAnswer }
  | { kind: "failed"; message: string };

export const readPostgresLockWaitsState: () => Promise<PostgresLockWaitsState> =
  async (): Promise<PostgresLockWaitsState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            POSTGRES_LOCK_WAITS_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: PostgresLockWaitsAnswer | null =
        parsePostgresLockWaitsAnswer(response.data);

      return answer
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: POSTGRES_LOCK_WAITS_COPY.loadError };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

const Statement: FunctionComponent<{
  text: string | null;
  testId: string;
}> = (props: { text: string | null; testId: string }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <p
      className="break-all rounded bg-gray-50 px-2 py-1 font-mono text-xs text-gray-800"
      data-testid={props.testId}
    >
      {props.text ||
        translator.translateTemplate(POSTGRES_LOCK_WAITS_COPY.noStatement)}
    </p>
  );
};

const LockWaitRow: FunctionComponent<{
  wait: PostgresLockWait;
  // Whether it offers End Blocking Query: the Enterprise Edition's.
  canEnd: boolean;
  onActed?: (() => void) | undefined;
}> = (props: {
  wait: PostgresLockWait;
  canEnd: boolean;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const wait: PostgresLockWait = props.wait;

  return (
    <li
      className="space-y-2 px-4 py-3 text-sm"
      data-testid="postgres-lock-wait"
    >
      <div className="space-y-1">
        <p className="flex flex-wrap items-baseline gap-x-2 text-gray-900">
          <span>
            {wait.waitingSeconds !== null
              ? translator.translateTemplate(
                  POSTGRES_LOCK_WAITS_COPY.waiting,
                  {
                    pid: String(wait.waitingPid),
                    duration: formatHistoryDuration(wait.waitingSeconds),
                  },
                  { setsValuesApart: true },
                )
              : translator.translateTemplate(
                  POSTGRES_LOCK_WAITS_COPY.waitingNoTime,
                  { pid: String(wait.waitingPid) },
                  { setsValuesApart: true },
                )}
          </span>
          {wait.waitEvent ? (
            <span className="font-mono text-xs text-gray-500">
              {wait.waitEvent}
            </span>
          ) : (
            <></>
          )}
        </p>
        <Statement
          text={wait.waitingQuery}
          testId="postgres-lock-wait-waiting-query"
        />
      </div>
      <div className="space-y-1">
        <p className="flex flex-wrap items-baseline gap-x-2 text-gray-900">
          <span>
            {wait.blockingSeconds !== null
              ? translator.translateTemplate(
                  POSTGRES_LOCK_WAITS_COPY.holding,
                  {
                    pid: String(wait.blockingPid),
                    duration: formatHistoryDuration(wait.blockingSeconds),
                  },
                  { setsValuesApart: true },
                )
              : translator.translateTemplate(
                  POSTGRES_LOCK_WAITS_COPY.holdingNoTime,
                  { pid: String(wait.blockingPid) },
                  { setsValuesApart: true },
                )}
          </span>
          {wait.blockingState ? (
            <span
              className="font-mono text-xs text-gray-500"
              data-testid="postgres-lock-wait-blocking-state"
            >
              {wait.blockingState}
            </span>
          ) : (
            <></>
          )}
        </p>
        <Statement
          text={wait.blockingQuery}
          testId="postgres-lock-wait-blocking-query"
        />
      </div>
      <div className="space-y-1">
        <p className="text-gray-600">
          {translator.translateTemplate(POSTGRES_LOCK_WAITS_COPY.end)}
        </p>
        <div data-testid="postgres-lock-wait-end">
          <CodeBlock
            code={`${getCancelBackendStatement(wait.blockingPid)}\n${getTerminateBackendStatement(wait.blockingPid)}`}
            language="sql"
            showCopyButton={true}
            wrapLongLines={true}
          />
        </div>
        {props.canEnd ? (
          <InstallationHealthActionButton
            action={getInstallationHealthAction(
              InstallationHealthActionKind.TerminatePostgresBackend,
              {
                [INSTALLATION_HEALTH_ACTION_FIELDS.pid]: String(
                  wait.blockingPid,
                ),
              },
            )}
            onActed={props.onActed}
            dataTestId="postgres-lock-wait-end-button"
          />
        ) : (
          <></>
        )}
      </div>
    </li>
  );
};

export const PostgresLockWaitsBody: FunctionComponent<{
  answer: PostgresLockWaitsAnswer;
  // Whether each offers End Blocking Query: on the Enterprise Edition.
  canEnd?: boolean | undefined;
  // Once a process was ended: the card reads the lock waits again.
  onActed?: (() => void) | undefined;
}> = (props: {
  answer: PostgresLockWaitsAnswer;
  canEnd?: boolean | undefined;
  onActed?: (() => void) | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const answer: PostgresLockWaitsAnswer = props.answer;

  if (!answer.checked) {
    return (
      <p
        className="text-sm text-gray-600"
        data-testid="postgres-lock-waits-not-checked"
      >
        {translator.translateTemplate(POSTGRES_LOCK_WAITS_COPY.notChecked)}
      </p>
    );
  }

  if (answer.waits.length === 0) {
    return (
      <p
        className="text-sm text-gray-600"
        data-testid="postgres-lock-waits-none"
      >
        {translator.translateTemplate(POSTGRES_LOCK_WAITS_COPY.none)}
      </p>
    );
  }

  return (
    <ul
      className="divide-y divide-gray-100 rounded-md border border-gray-200"
      data-testid="postgres-lock-waits"
    >
      {answer.waits.map((wait: PostgresLockWait): ReactElement => {
        return (
          <LockWaitRow
            key={`${wait.waitingPid}-${wait.blockingPid}`}
            wait={wait}
            canEnd={props.canEnd ?? IS_ENTERPRISE_EDITION}
            onActed={props.onActed}
          />
        );
      })}
    </ul>
  );
};

const PostgresLockWaits: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<PostgresLockWaitsState>({
    kind: "loading",
  });
  // Bumped by Try again: the card reads the lock waits again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readPostgresLockWaitsState()
      .then((next: PostgresLockWaitsState): void => {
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
        <div data-testid="postgres-lock-waits-skeleton">
          <DetailListSkeleton fields={3} columns={1} />
        </div>
      );
    }

    if (state.kind === "failed") {
      return (
        <ErrorMessage
          message={state.message}
          whatFailed={translator.translateTemplate(
            POSTGRES_LOCK_WAITS_COPY.loadFailed,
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
      <PostgresLockWaitsBody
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
      title={POSTGRES_LOCK_WAITS_COPY.title}
      description={POSTGRES_LOCK_WAITS_COPY.description}
      rightElement={
        <Link
          to={new Route(ONEUPTIME_HEALTH_GUIDES.postgresLockWaits)}
          openInNewTab={true}
          className="text-sm text-indigo-600 hover:underline"
        >
          {translator.translateTemplate(POSTGRES_LOCK_WAITS_COPY.guide)}
        </Link>
      }
    >
      {renderBody()}
    </Card>
  );
};

export default PostgresLockWaits;

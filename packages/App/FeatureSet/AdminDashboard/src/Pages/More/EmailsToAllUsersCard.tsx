import { formatHealthDateTime } from "../Health/HealthTime";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Table from "Common/UI/Components/Table/Table";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import Column from "Common/UI/Components/Table/Types/Column";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * THE EMAILS TO ALL USERS, under the form that sends one (#18864): when each
 * was sent and by whom, how many people it went out to, how many still wait
 * for it, and who did not get it and why. Read again every 15 seconds while
 * somebody waits.
 */

export const EMAILS_TO_ALL_USERS_API_ROUTE: string =
  "/admin/email/sent-to-all-users";

export const EMAILS_TO_ALL_USERS_REFRESH_MS: number = 15 * 1000;

export const EMAILS_TO_ALL_USERS_COPY: {
  title: string;
  description: string;
  noEmailsYet: string;
  sentBy: string;
  whoDidNotGetIt: string;
  mayHaveArrived: string;
} = {
  title: translationKey("Emails to All Users"),
  description: translationKey(
    "The newest emails to all users, and how many people each has been sent to so far.",
  ),
  noEmailsYet: translationKey("No emails to all users yet."),
  sentBy: translationKey("Sent By"),
  whoDidNotGetIt: translationKey("Who Did Not Get It"),
  mayHaveArrived: translationKey(
    "It may have arrived, so it is not sent again.",
  ),
};

// Somebody who did not get an email.
export interface LeftOut {
  email: string;
  // The mail server's words. None when the server stopped on the way.
  why: string | null;
  mayHaveIt: boolean;
}

export interface EmailToAllUsers {
  id: string;
  subject: string;
  askedAt: string;
  askedBy: string | null;
  sent: number;
  waiting: number;
  failed: number;
  // Why the mail server takes none for now, and when it is tried again.
  waitsBecause: string | null;
  waitsUntil: string | null;
  // The first hundred of those who did not get it.
  leftOut: Array<LeftOut>;
}

export interface ComponentProps {
  // Reads the list again each time it changes.
  sentToAllCount: number;
}

const EmailsToAllUsersCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [emails, setEmails] = useState<Array<EmailToAllUsers>>([]);
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  // The email whose dialog says who did not get it.
  const [openEmailId, setOpenEmailId] = useState<string | null>(null);

  const loadEmails: () => Promise<void> = async (): Promise<void> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            EMAILS_TO_ALL_USERS_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setEmails(response.data["emails"] as unknown as Array<EmailToAllUsers>);
      setError("");
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    void loadEmails();
  }, [props.sentToAllCount]);

  const isAnyoneWaiting: boolean = emails.some(
    (email: EmailToAllUsers): boolean => {
      return email.waiting > 0;
    },
  );

  useEffect(() => {
    if (!isAnyoneWaiting) {
      return undefined;
    }

    const timer: ReturnType<typeof setInterval> = setInterval(() => {
      void loadEmails();
    }, EMAILS_TO_ALL_USERS_REFRESH_MS);

    return () => {
      clearInterval(timer);
    };
  }, [isAnyoneWaiting]);

  const getCountColumn: (
    id: "sent" | "waiting" | "failed",
    title: string,
  ) => Column<EmailToAllUsers> = (
    id: "sent" | "waiting" | "failed",
    title: string,
  ): Column<EmailToAllUsers> => {
    return {
      id: id,
      key: id,
      title: title,
      type: FieldType.Element,
      disableSort: true,
      getElement: (email: EmailToAllUsers): ReactElement => {
        return <span>{translator.formatNumber(email[id])}</span>;
      },
    };
  };

  const columns: Array<Column<EmailToAllUsers>> = [
    {
      id: "subject",
      key: "subject",
      title: "Subject",
      type: FieldType.Element,
      disableSort: true,
      getElement: (email: EmailToAllUsers): ReactElement => {
        return <IsolatedText text={email.subject} />;
      },
    },
    {
      id: "askedAt",
      key: "askedAt",
      title: "Started",
      type: FieldType.Element,
      disableSort: true,
      getElement: (email: EmailToAllUsers): ReactElement => {
        return (
          <span className="whitespace-nowrap">
            {getValueOrQuietDash(formatHealthDateTime(email.askedAt))}
          </span>
        );
      },
    },
    {
      id: "askedBy",
      key: "askedBy",
      title: EMAILS_TO_ALL_USERS_COPY.sentBy,
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (email: EmailToAllUsers): ReactElement => {
        return email.askedBy ? (
          <IsolatedText text={email.askedBy} />
        ) : (
          <TableEmptyValue />
        );
      },
    },
    getCountColumn("sent", "Sent"),
    getCountColumn("waiting", "Waiting"),
    getCountColumn("failed", "Failed"),
    {
      title: "Actions",
      type: FieldType.Actions,
    },
  ];

  const openEmail: EmailToAllUsers | undefined = emails.find(
    (email: EmailToAllUsers): boolean => {
      return email.id === openEmailId;
    },
  );

  return (
    <Card
      title={EMAILS_TO_ALL_USERS_COPY.title}
      description={EMAILS_TO_ALL_USERS_COPY.description}
    >
      <Table<EmailToAllUsers>
        id="emails-to-all-users"
        columnWidthsKey="emails-to-all-users"
        data={emails}
        columns={columns}
        singularLabel="Email"
        pluralLabel="Emails"
        currentPageNumber={1}
        totalItemsCount={emails.length}
        itemsOnPage={Math.max(emails.length, 1)}
        disablePagination={true}
        error={error}
        isLoading={isLoading}
        noItemsMessage={EMAILS_TO_ALL_USERS_COPY.noEmailsYet}
        onNavigateToPage={() => {
          // Every email is on one page.
        }}
        sortBy={null}
        sortOrder={SortOrder.Descending}
        onSortChanged={() => {
          // The server's order: the newest first.
        }}
        onRefreshClick={() => {
          void loadEmails();
        }}
        actionButtons={[
          {
            title: EMAILS_TO_ALL_USERS_COPY.whoDidNotGetIt,
            icon: IconProp.List,
            buttonStyleType: ButtonStyleType.NORMAL,
            isVisible: (email: EmailToAllUsers): boolean => {
              return email.leftOut.length > 0;
            },
            onClick: (
              email: EmailToAllUsers,
              onCompleteAction: () => void,
            ): void => {
              setOpenEmailId(email.id);
              onCompleteAction();
            },
          },
        ]}
        getRowNote={(email: EmailToAllUsers): ReactElement | null => {
          if (!email.waitsBecause) {
            return null;
          }

          return (
            <div
              className="space-y-1 text-xs"
              data-testid="emails-to-all-users-waits"
            >
              <p className="break-words text-red-700">
                <ErrorSentence
                  template="Last error: {{error}}"
                  error={email.waitsBecause}
                />
              </p>
              <p className="text-gray-500">
                {translator.translateTemplate("Next try: {{time}}", {
                  time: formatHealthDateTime(email.waitsUntil),
                })}
              </p>
            </div>
          );
        }}
      />

      {openEmail ? (
        <Modal
          title={EMAILS_TO_ALL_USERS_COPY.whoDidNotGetIt}
          description={<IsolatedText text={openEmail.subject} />}
          modalWidth={ModalWidth.Medium}
          closeButtonText="Close"
          onClose={() => {
            setOpenEmailId(null);
          }}
        >
          <ul className="divide-y divide-gray-200">
            {openEmail.leftOut.map((person: LeftOut): ReactElement => {
              return (
                <li
                  key={person.email}
                  className="space-y-1 py-3 text-xs"
                  data-testid="emails-to-all-users-left-out"
                >
                  <p
                    className="break-all text-sm font-medium text-gray-900"
                    dir="ltr"
                  >
                    {person.email}
                  </p>
                  {person.mayHaveIt ? (
                    <p className="text-gray-500">
                      {translator.translateText(
                        EMAILS_TO_ALL_USERS_COPY.mayHaveArrived,
                      )}
                    </p>
                  ) : (
                    <></>
                  )}
                  {person.why ? (
                    <p className="break-words text-red-700">
                      <ErrorSentence
                        template="Last error: {{error}}"
                        error={person.why}
                      />
                    </p>
                  ) : (
                    <></>
                  )}
                </li>
              );
            })}
          </ul>
          {openEmail.failed > openEmail.leftOut.length ? (
            <p className="text-sm text-gray-500">
              {translator.translateTemplate("Showing {{shown}} of {{total}}", {
                shown: translator.formatNumber(openEmail.leftOut.length),
                total: translator.formatNumber(openEmail.failed),
              })}
            </p>
          ) : (
            <></>
          )}
        </Modal>
      ) : (
        <></>
      )}
    </Card>
  );
};

export default EmailsToAllUsersCard;

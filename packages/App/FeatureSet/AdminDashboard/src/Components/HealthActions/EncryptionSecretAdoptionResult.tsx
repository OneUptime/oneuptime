import {
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  EncryptionSecretAdoptionAnswer,
  UndecryptableColumn,
  UndecryptableRow,
  getEncryptionSecretAdoptionWords,
} from "Common/Types/InstallationHealth/EncryptionSecretAdoption";
import { InstallationHealthActionAnswer } from "Common/Types/InstallationHealth/InstallationHealthActions";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import { TemplateValues, translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * WHAT ADOPTING ENCRYPTION_SECRET DID, AND WHAT STILL DOES NOT DECRYPT
 * (#13026).
 *
 * Opened once OneUptime Health's Adopt ENCRYPTION_SECRET ran, in place of
 * a toast: the list is what the master admin works from, so it stays until
 * they close it. Each stored value that does not decrypt with the key, by
 * table and column, with the first rows it is in - their name, ID and
 * project's ID - so they know which credentials to enter again; what the
 * reading did not reach in its time; and what is kept only as a hash, so
 * is never listed. On the standalone quickstart, what to do next names the
 * .env beside compose.quickstart.yml and its own docker compose commands
 * (#13405).
 */

export const ENCRYPTION_SECRET_ADOPTION_RESULT_COPY: {
  values: { one: string; other: string };
  more: { one: string; other: string };
  name: string;
  id: string;
  projectId: string;
  close: string;
} = {
  values: { one: "{{count}} value", other: "{{count}} values" },
  // The folded lists' own words, which every locale has.
  more: { one: "{{count}} more", other: "{{count}} more" },
  name: translationKey("Name"),
  id: translationKey("ID"),
  projectId: translationKey("Project ID"),
  close: translationKey("Close"),
};

const Column: FunctionComponent<{
  column: UndecryptableColumn;
  translator: Translator;
}> = (props: {
  column: UndecryptableColumn;
  translator: Translator;
}): ReactElement => {
  const column: UndecryptableColumn = props.column;
  const unlisted: number = column.count - column.rows.length;

  return (
    <li
      className="rounded-md border border-gray-200 px-3 py-2"
      data-testid="encryption-secret-adoption-column"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <code className="text-sm font-medium text-gray-900 break-all">
          {`${column.table}.${column.column}`}
        </code>
        <span className="text-xs text-gray-500 tabular-nums">
          {props.translator.translatePlural(
            ENCRYPTION_SECRET_ADOPTION_RESULT_COPY.values,
            column.count,
          )}
        </span>
      </div>
      {column.rows.length > 0 ? (
        <ul className="mt-1 space-y-1">
          {column.rows.map((row: UndecryptableRow) => {
            return (
              <li
                key={row.id}
                className="text-xs text-gray-700 flex flex-wrap gap-x-3 gap-y-0.5"
                data-testid="encryption-secret-adoption-row"
              >
                {row.name ? (
                  <span className="font-medium text-gray-900 break-all">
                    {row.name}
                  </span>
                ) : (
                  <></>
                )}
                <span>
                  <span className="text-gray-500">
                    {props.translator.translateText(
                      ENCRYPTION_SECRET_ADOPTION_RESULT_COPY.id,
                    )}
                  </span>{" "}
                  <code className="break-all">{row.id}</code>
                </span>
                {row.projectId ? (
                  <span>
                    <span className="text-gray-500">
                      {props.translator.translateText(
                        ENCRYPTION_SECRET_ADOPTION_RESULT_COPY.projectId,
                      )}
                    </span>{" "}
                    <code className="break-all">{row.projectId}</code>
                  </span>
                ) : (
                  <></>
                )}
              </li>
            );
          })}
        </ul>
      ) : (
        <></>
      )}
      {unlisted > 0 ? (
        <div
          className="text-xs text-gray-500 mt-1"
          data-testid="encryption-secret-adoption-more"
        >
          {props.translator.translatePlural(
            ENCRYPTION_SECRET_ADOPTION_RESULT_COPY.more,
            unlisted,
          )}
        </div>
      ) : (
        <></>
      )}
    </li>
  );
};

/*
 * The dialog: what was done, then what does not decrypt. `answer` is the
 * action's, with its adoption; closing it is `onClose`, and the page checks
 * again then.
 */
const EncryptionSecretAdoptionResult: FunctionComponent<{
  // The action's label, in English: Modal looks it up.
  title: string;
  // The title is in the reader's words already, drawn as given (Modal's isTitleTranslated).
  isTitleTranslated?: boolean | undefined;
  answer: InstallationHealthActionAnswer;
  adoption: EncryptionSecretAdoptionAnswer;
  onClose: () => void;
}> = (props: {
  title: string;
  isTitleTranslated?: boolean | undefined;
  answer: InstallationHealthActionAnswer;
  adoption: EncryptionSecretAdoptionAnswer;
  onClose: () => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const adoption: EncryptionSecretAdoptionAnswer = props.adoption;
  const values: TemplateValues = props.answer.values || {};
  const installKind: ServerInstallKind | undefined = getPageServerInstallKind();

  return (
    <Modal
      title={props.title}
      isTitleTranslated={props.isTitleTranslated}
      closeButtonText={ENCRYPTION_SECRET_ADOPTION_RESULT_COPY.close}
      onClose={props.onClose}
      modalWidth={ModalWidth.Medium}
    >
      <div className="space-y-3" data-testid="encryption-secret-adoption">
        <Alert
          type={adoption.isWritten ? AlertType.SUCCESS : AlertType.INFO}
          title={
            <span data-testid="encryption-secret-adoption-done">
              {translator.translateTemplate(
                adoption.isWritten
                  ? getEncryptionSecretAdoptionWords({
                      words: "adopted",
                      installKind: installKind,
                    })
                  : ENCRYPTION_SECRET_ADOPTION_WORDS.alreadyTheKey,
                values,
              )}
            </span>
          }
        />
        {adoption.undecryptable.length > 0 ? (
          <div className="space-y-2">
            <p
              className="text-sm text-gray-700"
              data-testid="encryption-secret-adoption-listed"
            >
              {translator.translateText(
                ENCRYPTION_SECRET_ADOPTION_WORDS.listed,
              )}
            </p>
            <ul className="space-y-2">
              {adoption.undecryptable.map((column: UndecryptableColumn) => {
                return (
                  <Column
                    key={`${column.table}.${column.column}`}
                    column={column}
                    translator={translator}
                  />
                );
              })}
            </ul>
          </div>
        ) : adoption.isComplete ? (
          <p
            className="text-sm text-gray-700"
            data-testid="encryption-secret-adoption-all-decrypt"
          >
            {translator.translateText(
              ENCRYPTION_SECRET_ADOPTION_WORDS.allDecrypt,
            )}
          </p>
        ) : (
          <></>
        )}
        {adoption.isComplete ? (
          <></>
        ) : (
          <p
            className="text-sm text-gray-700"
            data-testid="encryption-secret-adoption-incomplete"
          >
            {translator.translateTemplate(
              getEncryptionSecretAdoptionWords({
                words: "incomplete",
                installKind: installKind,
              }),
              values,
            )}
          </p>
        )}
        <p
          className="text-xs text-gray-500"
          data-testid="encryption-secret-adoption-hashed-only"
        >
          {translator.translateText(
            ENCRYPTION_SECRET_ADOPTION_WORDS.hashedOnly,
          )}
        </p>
      </div>
    </Modal>
  );
};

export default EncryptionSecretAdoptionResult;

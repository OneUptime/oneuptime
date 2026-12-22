import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import {
  parseUserProfileImportCsv,
  UserProfileCsvParseResult,
  UserProfileCsvRow,
} from "Common/Utils/User/UserProfileCsv";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import PhoneNumberText from "Common/UI/Components/PhoneNumber/PhoneNumberText";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/Types/Translator";
import React, {
  ChangeEvent,
  FunctionComponent,
  ReactElement,
  useMemo,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  onClose: () => void;
  onSuccess: () => void;
}

interface BulkImportFailure {
  rowNumber: number;
  email: string;
  error: string;
}

interface BulkImportResponse {
  updatedCount: number;
  createdCount: number;
  skippedCount: number;
  failed: Array<BulkImportFailure>;
}

const SAMPLE_CSV: string = [
  "email,name,phone,timezone,language",
  "alice@company.com,Alice Johnson,+14155550101,America/New_York,en",
  "bob@company.com,Bob Patel,+447700900123,Europe/London,en",
].join("\n");

const BulkImportUserProfilesModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fileInputRef: React.MutableRefObject<HTMLInputElement | null> =
    useRef<HTMLInputElement | null>(null);

  const [csvText, setCsvText] = useState<string>("");
  const [createMissingUsers, setCreateMissingUsers] = useState<boolean>(false);
  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);
  const [submitError, setSubmitError] = useState<string>("");
  const [result, setResult] = useState<BulkImportResponse | null>(null);

  const parsed: UserProfileCsvParseResult | null = useMemo(() => {
    if (!csvText.trim()) {
      return null;
    }

    return parseUserProfileImportCsv(csvText);
  }, [csvText]);

  const handleFileChange: (event: ChangeEvent<HTMLInputElement>) => void = (
    event: ChangeEvent<HTMLInputElement>,
  ): void => {
    const file: File | undefined = event.target.files?.[0];
    if (!file) {
      return;
    }

    const reader: FileReader = new FileReader();
    reader.onload = (): void => {
      if (typeof reader.result === "string") {
        setCsvText(reader.result);
        setResult(null);
        setSubmitError("");
      }
    };
    reader.readAsText(file);
  };

  const handleSubmit: () => Promise<void> = async (): Promise<void> => {
    if (!csvText.trim()) {
      setSubmitError(
        translator.translateText("Upload a CSV file or paste CSV rows first.")!,
      );
      return;
    }

    if (parsed?.fatalError) {
      setSubmitError(parsed.fatalError);
      return;
    }

    setIsSubmitting(true);
    setSubmitError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/user/bulk-update-profiles",
          ),
          data: {
            csvText: csvText,
            createMissingUsers: createMissingUsers,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        setSubmitError(API.getFriendlyMessage(response));
        return;
      }

      const data: JSONObject = response.data || {};
      const parsedResult: BulkImportResponse = {
        updatedCount: Number(data["updatedCount"] || 0),
        createdCount: Number(data["createdCount"] || 0),
        skippedCount: Number(data["skippedCount"] || 0),
        failed: Array.isArray(data["failed"])
          ? (data["failed"] as Array<JSONObject>).map((item: JSONObject) => {
              return {
                rowNumber: Number(item["rowNumber"] || 0),
                email: String(item["email"] || ""),
                error: String(item["error"] || ""),
              };
            })
          : [],
      };

      setResult(parsedResult);

      if (parsedResult.updatedCount > 0 || parsedResult.createdCount > 0) {
        props.onSuccess();
      }

      if (parsedResult.failed.length === 0) {
        Toast.success(
          translator.translateText("User profiles imported successfully.")!,
        );
        props.onClose();
      }
    } catch (err) {
      setSubmitError(API.getFriendlyMessage(err));
    } finally {
      setIsSubmitting(false);
    }
  };

  const previewRows: Array<UserProfileCsvRow> = parsed
    ? parsed.rows.slice(0, 5)
    : [];

  return (
    <Modal
      title="Import User Profiles (CSV)"
      description="Update existing users' names, phone numbers, timezones, and languages in bulk. Users whose profile changes are notified by email."
      modalWidth={ModalWidth.Large}
      submitButtonText={result ? "Import Again" : "Import Profiles"}
      submitButtonStyleType={ButtonStyleType.PRIMARY}
      isLoading={isSubmitting}
      disableSubmitButton={
        isSubmitting ||
        !csvText.trim() ||
        Boolean(parsed?.fatalError) ||
        (parsed !== null && parsed.rows.length === 0)
      }
      onClose={props.onClose}
      onSubmit={() => {
        void handleSubmit();
      }}
    >
      <div className="space-y-4">
        {submitError ? (
          <Alert type={AlertType.DANGER} title={submitError} />
        ) : null}

        {result ? (
          <Alert
            type={
              result.failed.length > 0 ? AlertType.WARNING : AlertType.SUCCESS
            }
            strongTitle="Import summary"
            title={
              <span>
                {translator.translateTemplate(
                  "{{updated}} updated, {{created}} created, {{skipped}} skipped, {{failed}} failed.",
                  {
                    updated: translator.formatNumber(result.updatedCount),
                    created: translator.formatNumber(result.createdCount),
                    skipped: translator.formatNumber(result.skippedCount),
                    failed: translator.formatNumber(result.failed.length),
                  },
                )}
              </span>
            }
          />
        ) : null}

        {result && result.failed.length > 0 ? (
          <div className="rounded-md border border-amber-200 bg-amber-50 p-3 text-xs text-amber-900 space-y-1 max-h-40 overflow-y-auto">
            {result.failed.map((failure: BulkImportFailure, index: number) => {
              return (
                <div key={`${failure.rowNumber}-${index}`}>
                  {failure.email ? (
                    <ErrorSentence
                      template="Row {{row}} ({{email}}): {{error}}"
                      error={failure.error}
                      values={{
                        row: translator.formatNumber(failure.rowNumber),
                        email: failure.email,
                      }}
                    />
                  ) : (
                    <ErrorSentence
                      template="Row {{row}}: {{error}}"
                      error={failure.error}
                      values={{
                        row: translator.formatNumber(failure.rowNumber),
                      }}
                    />
                  )}
                </div>
              );
            })}
          </div>
        ) : null}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs text-gray-600">
            <TranslatedSentence
              template="Columns: {{email}} (required), {{name}} (or {{firstName}}, {{lastName}}), {{phone}}, {{timezone}}, {{language}}."
              slots={{
                email: <code>{"email"}</code>,
                name: <code>{"name"}</code>,
                firstName: <code>{"firstName"}</code>,
                lastName: <code>{"lastName"}</code>,
                phone: <code>{"phone"}</code>,
                timezone: <code>{"timezone"}</code>,
                language: <code>{"language"}</code>,
              }}
            />
          </div>
          <div className="flex items-center gap-2">
            <input
              ref={fileInputRef}
              type="file"
              accept=".csv,text/csv"
              className="hidden"
              onChange={handleFileChange}
              data-testid="bulk-import-user-profiles-file-input"
            />
            <Button
              title="Upload CSV File"
              icon={IconProp.Upload}
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                fileInputRef.current?.click();
              }}
            />
            <Button
              title="Insert Example"
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                setCsvText(SAMPLE_CSV);
                setResult(null);
                setSubmitError("");
              }}
            />
          </div>
        </div>

        <TextArea
          value={csvText}
          placeholder={SAMPLE_CSV}
          isPlaceholderTranslated={true}
          rows={6}
          readsLeftToRight={true}
          disableSpellCheck={true}
          dataTestId="bulk-import-user-profiles-textarea"
          onChange={(value: string) => {
            setCsvText(value);
            setResult(null);
            setSubmitError("");
          }}
        />

        <Toggle
          title="Create users that do not exist yet"
          description="When off, rows whose email is not found are skipped without creating new accounts."
          value={createMissingUsers}
          dataTestId="bulk-import-create-missing-users-toggle"
          onChange={(value: boolean) => {
            setCreateMissingUsers(value);
          }}
        />

        {parsed?.fatalError ? (
          <Alert type={AlertType.DANGER} title={parsed.fatalError} />
        ) : null}

        {parsed && !parsed.fatalError ? (
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2 text-xs text-gray-600">
              <Pill
                text={translator.translatePlural(
                  {
                    one: "{{count}} row ready",
                    other: "{{count}} rows ready",
                  },
                  parsed.rows.length,
                )}
                isUserContent={true}
                tone={
                  parsed.rows.length > 0 ? PillTone.Success : PillTone.Neutral
                }
              />
              {parsed.errors.length > 0 ? (
                <Pill
                  text={translator.translatePlural(
                    {
                      one: "{{count}} row error",
                      other: "{{count}} row errors",
                    },
                    parsed.errors.length,
                  )}
                  isUserContent={true}
                  tone={PillTone.Warning}
                />
              ) : null}
              <span>
                {translator.translateText(
                  "Phone numbers added here are labeled unverified until the user verifies them.",
                )}
              </span>
            </div>

            {previewRows.length > 0 ? (
              <div className="overflow-x-auto rounded-md border border-gray-200">
                <table className="min-w-full divide-y divide-gray-200 text-xs">
                  <thead className="bg-gray-50 text-left text-gray-600">
                    <tr>
                      <th className="px-3 py-2 font-medium">
                        {translator.translateText("Email")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {translator.translateText("Name")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {translator.translateText("Phone")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {translator.translateText("Timezone")}
                      </th>
                      <th className="px-3 py-2 font-medium">
                        {translator.translateText("Language")}
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-100 bg-white">
                    {previewRows.map((row: UserProfileCsvRow) => {
                      return (
                        <tr key={row.rowNumber}>
                          <td className="px-3 py-1.5 text-gray-900">
                            {row.email}
                          </td>
                          <td className="px-3 py-1.5 text-gray-700">
                            {row.name || <TableEmptyValue />}
                          </td>
                          <td className="px-3 py-1.5 text-gray-700">
                            {row.phone ? (
                              <PhoneNumberText phoneNumber={row.phone} />
                            ) : (
                              <TableEmptyValue />
                            )}
                          </td>
                          <td className="px-3 py-1.5 text-gray-700">
                            {row.timezone || <TableEmptyValue />}
                          </td>
                          <td className="px-3 py-1.5 text-gray-700">
                            {row.language || <TableEmptyValue />}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
    </Modal>
  );
};

export default BulkImportUserProfilesModal;

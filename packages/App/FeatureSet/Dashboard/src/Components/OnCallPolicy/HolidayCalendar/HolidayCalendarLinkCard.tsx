import { getHolidayCalendarLock } from "./HolidayCalendarLock";
import {
  HolidayCalendarLinkHealth,
  getHolidayCalendarLinkHealth,
  getHolidayCalendarLinkProblem,
  readHolidayCalendarNow,
} from "./HolidayCalendarStatus";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Pill from "Common/UI/Components/Pill/Pill";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import {
  getGlobalTranslator,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * A holiday calendar's link, on its page (#12639): the public holiday
 * calendar it follows, if any, and how reading it goes. OneUptime reads it
 * every day and keeps its all-day events as the calendar's holidays; a read
 * that fails keeps those of the last good one.
 *
 *   - No link: what one does, and Add link.
 *   - A link: the host it points at (the link itself can be a secret, so it
 *     is never shown again), Working / Not working and why, when it was last
 *     read, and Read now, Change link and Remove link. Removing it forgets
 *     its holidays; those typed in stay.
 *
 * The buttons are locked, saying why, for somebody whose permission covers
 * only some schedules: every team's can follow the calendar
 * (HolidayCalendarLock).
 */

export interface ComponentProps {
  calendarId: ObjectID;
  // The link's holidays changed: read, replaced or forgotten.
  onHolidaysChanged: () => void;
}

const SELECT: JSONObject = {
  _id: true,
  name: true,
  calendarHost: true,
  lastReadAt: true,
  lastReadError: true,
  lastReadHttpStatus: true,
};

const HolidayCalendarLinkCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const [calendar, setCalendar] = useState<HolidayCalendar | null>(null);
  const [error, setError] = useState<string>("");
  const [isReading, setIsReading] = useState<boolean>(false);
  const [isLinkFormOpen, setIsLinkFormOpen] = useState<boolean>(false);
  const [isSavingLink, setIsSavingLink] = useState<boolean>(false);
  const [linkError, setLinkError] = useState<string>("");
  const [isRemoveOpen, setIsRemoveOpen] = useState<boolean>(false);
  const [isRemoving, setIsRemoving] = useState<boolean>(false);
  const [removeError, setRemoveError] = useState<string>("");

  const updateLock: string | undefined = getHolidayCalendarLock(
    new HolidayCalendar(),
    ModelAction.Update,
  );
  const updateGate: PermissionGateResult = updateLock
    ? { isAllowed: false, disabledReason: updateLock }
    : PermissionGate.check(new HolidayCalendar(), ModelAction.Update);

  const load: () => Promise<void> = async (): Promise<void> => {
    try {
      const item: HolidayCalendar | null =
        await ModelAPI.getItem<HolidayCalendar>({
          modelType: HolidayCalendar,
          id: props.calendarId,
          select: SELECT as any,
        });

      setCalendar(item);
      setError("");
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
  };

  useEffect(() => {
    void load();
  }, [props.calendarId.toString()]);

  // Read at once: the holidays of a new link are there when the page reloads.
  const readNow: () => Promise<void> = async (): Promise<void> => {
    setIsReading(true);
    setError("");

    try {
      await readHolidayCalendarNow(props.calendarId);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    await load();
    props.onHolidaysChanged();
    setIsReading(false);
  };

  const hasLink: boolean = Boolean(calendar?.calendarHost);

  const health: HolidayCalendarLinkHealth | null = calendar
    ? getHolidayCalendarLinkHealth(calendar)
    : null;

  const buttons: Array<CardButtonSchema> = [];

  if (calendar && hasLink) {
    buttons.push(
      {
        title: "Read now",
        icon: IconProp.Refresh,
        buttonStyle: ButtonStyleType.NORMAL,
        isLoading: isReading,
        disabled: !updateGate.isAllowed,
        tooltip: updateGate.isAllowed
          ? "Read it now instead of tomorrow."
          : updateGate.disabledReason,
        onClick: () => {
          void readNow();
        },
      },
      {
        title: "Change link",
        icon: IconProp.Link,
        buttonStyle: ButtonStyleType.NORMAL,
        disabled: !updateGate.isAllowed,
        tooltip: updateGate.isAllowed ? undefined : updateGate.disabledReason,
        onClick: () => {
          setLinkError("");
          setIsLinkFormOpen(true);
        },
      },
      {
        title: "Remove link",
        icon: IconProp.Close,
        buttonStyle: ButtonStyleType.NORMAL,
        disabled: !updateGate.isAllowed,
        tooltip: updateGate.isAllowed ? undefined : updateGate.disabledReason,
        onClick: () => {
          setRemoveError("");
          setIsRemoveOpen(true);
        },
      },
    );
  } else if (calendar) {
    buttons.push({
      title: "Add link",
      icon: IconProp.Link,
      buttonStyle: ButtonStyleType.NORMAL,
      disabled: !updateGate.isAllowed,
      tooltip: updateGate.isAllowed ? undefined : updateGate.disabledReason,
      onClick: () => {
        setLinkError("");
        setIsLinkFormOpen(true);
      },
    });
  }

  const reason: string = health
    ? translator.translateTemplate(health.reason, health.reasonValues)
    : "";

  return (
    <Fragment>
      <Card
        title="Calendar Link"
        description="Follow a public holiday calendar: OneUptime reads its iCal (.ics) link every day and keeps its all-day events as holidays, so next year's are there without anyone typing them in."
        buttons={buttons}
      >
        <div className="space-y-3" data-testid="holiday-calendar-link-card">
          {error ? (
            <p
              className="text-sm text-red-700"
              role="alert"
              data-testid="holiday-calendar-link-error"
            >
              <ErrorInSentence message={error} showWhereToLook={true} />
            </p>
          ) : (
            <></>
          )}

          {calendar && health && !hasLink ? (
            <p
              className="text-sm text-gray-500"
              data-testid="holiday-calendar-no-link"
            >
              {translator.translateText(
                "No link yet. The holidays of this calendar are the ones typed in above.",
              )}
            </p>
          ) : (
            <></>
          )}

          {calendar && health && hasLink ? (
            <dl className="grid grid-cols-1 gap-x-6 gap-y-3 text-sm sm:grid-cols-3">
              <div className="min-w-0">
                <dt className="text-gray-500">
                  {translator.translateText("Link")}
                </dt>
                <dd className="mt-1 min-w-0 text-gray-900">
                  <IsolatedLine
                    text={calendar.calendarHost || ""}
                    className="truncate"
                  />
                </dd>
              </div>
              <div className="min-w-0">
                <dt className="text-gray-500">
                  {translator.translateText("Status")}
                </dt>
                <dd
                  className="mt-1 space-y-1"
                  data-testid="holiday-calendar-link-health"
                >
                  <Pill
                    color={health.color}
                    text={health.label}
                    tooltip={reason}
                    isTooltipUserContent={true}
                  />
                  {health.key === "failing" ? (
                    <p className="whitespace-normal text-xs text-gray-600">
                      {reason}
                    </p>
                  ) : (
                    <></>
                  )}
                </dd>
              </div>
              <div className="min-w-0">
                <dt className="text-gray-500">
                  {translator.translateText("Last read")}
                </dt>
                <dd className="mt-1 text-gray-900">
                  {calendar.lastReadAt
                    ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                        calendar.lastReadAt,
                      )
                    : translator.translateText("Not yet")}
                </dd>
              </div>
            </dl>
          ) : (
            <></>
          )}
        </div>
      </Card>

      {isLinkFormOpen ? (
        <BasicFormModal<JSONObject>
          title={hasLink ? "Change link" : "Add link"}
          description="Paste the iCal (.ics) link of a public holiday calendar. It is read at once, and every day after that."
          submitButtonText={hasLink ? "Change link" : "Add link"}
          isLoading={isSavingLink}
          error={linkError || undefined}
          onClose={() => {
            setIsLinkFormOpen(false);
          }}
          onSubmit={async (data: JSONObject): Promise<void> => {
            setIsSavingLink(true);
            setLinkError("");

            try {
              await ModelAPI.updateById<HolidayCalendar>({
                modelType: HolidayCalendar,
                id: props.calendarId,
                data: { calendarUrl: data["calendarUrl"] as string },
              });

              setIsLinkFormOpen(false);
              setIsSavingLink(false);
              await readNow();
            } catch (err) {
              setLinkError(API.getFriendlyMessage(err));
              setIsSavingLink(false);
            }
          }}
          formProps={{
            initialValues: {},
            fields: [
              {
                field: {
                  calendarUrl: true,
                },
                title: "Calendar Link",
                // translationKey: the extractor skips copy with a link scheme in it.
                description: translationKey(
                  "Starting with https:// or webcal://. It is stored encrypted and never shown again.",
                ),
                fieldType: FormFieldSchemaType.Text,
                required: true,
                placeholder: "https://",
                customValidation: (
                  values: FormValues<JSONObject>,
                ): string | null => {
                  const problem: string | null = getHolidayCalendarLinkProblem(
                    values["calendarUrl"],
                    { isRequired: true },
                  );

                  return problem
                    ? getGlobalTranslator().translateText(problem) || problem
                    : null;
                },
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {isRemoveOpen ? (
        <ConfirmModal
          title="Remove link"
          // Named by its site, as the card shows it: the link itself is never shown again.
          description={translator.translateTemplate(
            "Stop following the link to {{host}}? The holidays read from it are forgotten. The holidays typed in stay.",
            { host: calendar?.calendarHost || "" },
          )}
          submitButtonText="Remove link"
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isRemoving}
          error={removeError || undefined}
          onClose={() => {
            setIsRemoveOpen(false);
          }}
          onSubmit={async () => {
            setIsRemoving(true);
            setRemoveError("");

            try {
              await ModelAPI.updateById<HolidayCalendar>({
                modelType: HolidayCalendar,
                id: props.calendarId,
                data: { calendarUrl: null },
              });

              setIsRemoveOpen(false);
              await load();
              props.onHolidaysChanged();
            } catch (err) {
              setRemoveError(API.getFriendlyMessage(err));
            }

            setIsRemoving(false);
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default HolidayCalendarLinkCard;

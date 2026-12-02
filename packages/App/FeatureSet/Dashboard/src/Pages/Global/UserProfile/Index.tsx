import PageComponentProps from "../../PageComponentProps";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import ProductFeedback, {
  useProductFeedbackSettings,
} from "Common/UI/Utils/ProductFeedback";
import { ProductFeedbackSettings } from "Common/Types/ProductFeedback/ProductFeedback";
import FieldType from "Common/UI/Components/Types/FieldType";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import PhoneNumberText from "Common/UI/Components/PhoneNumber/PhoneNumberText";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { THEME_CHOICES } from "Common/UI/Components/Header/IconDropdown/ThemeChoiceRow";
import {
  VIEW_SWITCH_ACTIVE_CLASS_NAME,
  VIEW_SWITCH_CLASS_NAME,
  VIEW_SWITCH_IDLE_CLASS_NAME,
} from "Common/UI/Components/ViewSwitch/ViewSwitch";
import {
  THEME_PREFERENCES,
  ThemePreference,
} from "Common/Types/Theme/ThemePreference";
import ThemeUtil, { useThemePreference } from "Common/UI/Utils/Theme";
import TimezoneUtil from "Common/UI/Utils/Timezone";
import UserUtil from "Common/UI/Utils/User";
import User from "Common/Models/DatabaseModels/User";
import { getUserChosenLanguage } from "Common/Types/UserLanguage";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import TimezoneElement from "../../../Components/Timezone/TimezoneElement";
import {
  getUserLanguageLabelOfCode,
  USER_LANGUAGE_OPTIONS,
} from "../../../Components/UserLanguage/UserLanguageOptions";
import { followUserLanguage } from "../../../Utils/DashboardLanguageSwitch";
import {
  getUserClockOptions,
  getUserClockText,
  USER_CLOCK_COPY,
} from "../../../Components/UserClock/UserClockOptions";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { isDashboardRecordingConfigured } from "../../../Utils/DashboardRecording/DashboardRecordingConfig";
import { PERSON_RECORDING_COPY } from "../../../Components/DashboardRecording/DashboardRecordingCopy";
import {
  SignInManagementState,
  SsoManagedSignInNotice,
  useSignInManagement,
} from "../../../Components/UserProfile/SignInManagement";
import PendingEmailChange, {
  PENDING_EMAIL_CHANGE_COPY,
} from "../../../Components/UserProfile/PendingEmailChange";

/*
 * "Ask me how things went" (#6832): the person's own switch for the
 * questions OneUptime asks - at the end of a guided setup, under an
 * explanation, the first-week check-in. Give feedback in Help stays.
 */
export const FEEDBACK_QUESTIONS_COPY: {
  cardTitle: string;
  cardDescription: string;
  title: string;
  onDescription: string;
  offDescription: string;
  onDescriptionWithoutGiveFeedback: string;
  offDescriptionWithoutGiveFeedback: string;
} = {
  cardTitle: translationKey("Feedback Questions"),
  cardDescription: translationKey(
    "Now and then OneUptime asks how something went: at the end of a guided setup, under an explanation, and once in a new project's first weeks. At most one question a week, and never while something is down.",
  ),
  title: translationKey("Ask me how things went"),
  onDescription: translationKey(
    "OneUptime may ask you one short question now and then. Give feedback in Help works either way.",
  ),
  offDescription: translationKey(
    "OneUptime never asks you. Give feedback in Help still works whenever you want to tell us something.",
  ),
  /*
   * The same, where the server's admins hid Give feedback (Admin Dashboard >
   * Settings > Help and Support, #10865): nothing promises it.
   */
  onDescriptionWithoutGiveFeedback: translationKey(
    "OneUptime may ask you one short question now and then.",
  ),
  offDescriptionWithoutGiveFeedback: translationKey(
    "OneUptime never asks you.",
  ),
};

/*
 * What the switch says it does, on or off. Give feedback in Help is
 * promised beside it only where the server offers it: not where its admins
 * hid it, or sent it to an address the server cannot email yet (#10865).
 */
export const getFeedbackQuestionsDescription: (data: {
  isOn: boolean;
  isGiveFeedbackOffered: boolean;
}) => string = (data: {
  isOn: boolean;
  isGiveFeedbackOffered: boolean;
}): string => {
  if (!data.isGiveFeedbackOffered) {
    return data.isOn
      ? FEEDBACK_QUESTIONS_COPY.onDescriptionWithoutGiveFeedback
      : FEEDBACK_QUESTIONS_COPY.offDescriptionWithoutGiveFeedback;
  }

  return data.isOn
    ? FEEDBACK_QUESTIONS_COPY.onDescription
    : FEEDBACK_QUESTIONS_COPY.offDescription;
};

const Home: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { i18n } = useTranslation();
  /*
   * "Ask me how things went" (#6832), wherever the server asks people at
   * all: a server whose admins switched feedback off asks nobody.
   */
  const feedbackSettings: ProductFeedbackSettings | null =
    useProductFeedbackSettings();
  const signInManagement: SignInManagementState = useSignInManagement();
  const themePreference: ThemePreference = useThemePreference();
  // Read Basic Info again once a change of email address is cancelled or sent again.
  const [basicInfoRefresher, setBasicInfoRefresher] = useState<boolean>(false);

  return (
    <Fragment>
      <CardModelDetail
        cardProps={{
          title: "Basic Info",
          description:
            "Your name and email as your team sees them, and the time zone, time format and language OneUptime uses with you.",
        }}
        name="User Profile > Basic Info"
        refresher={basicInfoRefresher}
        onSaveSuccess={(user: User) => {
          if (user.timezone) {
            UserUtil.setSavedUserTimezone(user.timezone);
          }

          /*
           * Every time on the page, and on every page after it, is written
           * on the clock they chose at once; cleared, on the browser's.
           */
          UserUtil.setSavedUserClock(user.clockFormat || null);

          /*
           * The language they picked is the Dashboard's at once, as it is on
           * every browser they sign in on (UserLanguageInit). Cleared, the
           * page stays in the language it shows.
           */
          void followUserLanguage(i18n, getUserChosenLanguage(user));
        }}
        isEditable={true}
        formFields={[
          {
            field: {
              email: true,
            },
            fieldType: FormFieldSchemaType.Email,
            placeholder: "jeff@example.com",
            required: true,
            title: "Email",
            /*
             * A new address waits for a link to it (#9821). A master admin's
             * own changes at once, and is verified again with a link.
             */
            description: UserUtil.isMasterAdmin()
              ? PENDING_EMAIL_CHANGE_COPY.masterAdminFormDescription
              : PENDING_EMAIL_CHANGE_COPY.formDescription,
            disableSpellCheck: true,
          },
          {
            field: {
              name: true,
            },
            fieldType: FormFieldSchemaType.Text,
            placeholder: "Jeff Smith",
            required: true,
            title: "Full Name",
          },
          {
            field: {
              companyPhoneNumber: true,
            },
            fieldType: FormFieldSchemaType.Phone,
            placeholder: "+14155550100",
            readsLeftToRight: true,
            description:
              "Contact phone number shown on your profile. On-call SMS and Call numbers are managed under Notification Methods.",
            required: false,
            title: "Phone Number",
          },
          {
            field: {
              timezone: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: TimezoneUtil.getTimezoneDropdownOptions(),
            placeholder: "Select Timezone",
            description:
              "Select your timezone. This will be used for all date and time related notifications sent out to you.",
            required: false,
            title: "Timezone",
          },
          {
            field: {
              clockFormat: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: getUserClockOptions(translator),
            placeholder: USER_CLOCK_COPY.automatic,
            description: USER_CLOCK_COPY.description,
            required: false,
            title: USER_CLOCK_COPY.title,
          },
          {
            field: {
              language: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: USER_LANGUAGE_OPTIONS,
            placeholder: "Not set (English)",
            description:
              "Your on-call pages and the Dashboard use this language, on every browser.",
            required: false,
            title: "Language",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: User,
          id: "user-profile",
          fields: [
            {
              field: {
                name: true,
              },
              title: "Name",
              placeholder: "No name added",
            },
            {
              field: {
                email: true,
              },
              title: "Email",
              placeholder: "No email added",
              fieldType: FieldType.Element,
              /*
               * With a new address waiting to be confirmed, if there is one,
               * and whether its link still works (#9908).
               */
              getElement: (user: User) => {
                return (
                  <PendingEmailChange
                    email={user.email?.toString() || ""}
                    pendingEmail={
                      user.newUnverifiedTemporaryEmail?.toString() || null
                    }
                    pendingEmailLinkExpires={
                      user.newUnverifiedTemporaryEmailExpires || null
                    }
                    onChanged={() => {
                      setBasicInfoRefresher((value: boolean) => {
                        return !value;
                      });
                    }}
                  />
                );
              },
            },
            {
              field: {
                companyPhoneNumber: true,
              },
              title: "Phone Number",
              fieldType: FieldType.Element,
              getElement: (user: User) => {
                if (!user.companyPhoneNumber) {
                  return (
                    <p
                      className="text-gray-500"
                      data-testid="user-profile-phone-not-set"
                    >
                      {translator.translateText("No phone number added")}
                    </p>
                  );
                }

                return (
                  <div
                    className="flex flex-wrap items-center gap-2"
                    data-testid="user-profile-phone"
                  >
                    <PhoneNumberText
                      phoneNumber={user.companyPhoneNumber.toString()}
                    />
                    {user.isCompanyPhoneNumberAddedByAdmin ? (
                      <Pill
                        text="Added by admin"
                        tone={PillTone.Info}
                        tooltip="This phone number was entered on your profile by an administrator."
                      />
                    ) : null}
                  </div>
                );
              },
            },
            {
              field: {
                timezone: true,
              },
              title: "Timezone",
              placeholder: "No timezone selected",
              fieldType: FieldType.Element,
              getElement: (user: User) => {
                // Unset reads as quiet text, as Language beside it does.
                if (!user.timezone) {
                  return (
                    <p className="text-gray-500">
                      {translator.translateText("No timezone selected")}
                    </p>
                  );
                }

                return <TimezoneElement timezone={user.timezone} />;
              },
            },
            {
              field: {
                clockFormat: true,
              },
              title: USER_CLOCK_COPY.title,
              fieldType: FieldType.Element,
              getElement: (user: User) => {
                // Automatic reads as quiet text, as an unset language does.
                if (!user.clockFormat) {
                  return (
                    <p
                      className="text-gray-500"
                      data-testid="user-profile-time-format-automatic"
                    >
                      {translator.translateText(USER_CLOCK_COPY.automatic)}
                    </p>
                  );
                }

                return (
                  <p data-testid="user-profile-time-format">
                    {getUserClockText(translator, user)}
                  </p>
                );
              },
            },
            {
              field: {
                language: true,
              },
              title: "Language",
              fieldType: FieldType.Element,
              getElement: (user: User) => {
                const language: string = getUserChosenLanguage(user);

                if (!language) {
                  return (
                    <p
                      className="text-gray-500"
                      data-testid="user-profile-language-not-set"
                    >
                      {translator.translateText("Not set (English)")}
                    </p>
                  );
                }

                return (
                  <p>
                    <IsolatedText
                      text={getUserLanguageLabelOfCode(language)}
                      dataTestId="user-profile-language"
                    />
                  </p>
                );
              },
            },
          ],
          selectMoreFields: {
            newUnverifiedTemporaryEmail: true,
            newUnverifiedTemporaryEmailExpires: true,
            isCompanyPhoneNumberAddedByAdmin: true,
          },
          modelId: UserUtil.getUserId(),
        }}
      />
      {/*
       * Appearance (Theme): Light, Dark or System segmented control alongside
       * Timezone, Time Format and Language (#12003).
       */}
      <div data-testid="user-profile-appearance-card">
        <Card
          title="Appearance"
          description="Choose how OneUptime looks on this browser. System follows your device's light or dark setting."
        >
          <div
            role="radiogroup"
            aria-label={translator.translateText("Appearance") || "Appearance"}
            data-testid="user-profile-appearance-control"
            data-theme-preference={themePreference}
            className={`${VIEW_SWITCH_CLASS_NAME} flex-wrap`}
          >
            {THEME_PREFERENCES.map((choice: ThemePreference): ReactElement => {
              const isInUse: boolean = choice === themePreference;
              const label: string =
                translator.translateText(THEME_CHOICES[choice].label) ||
                THEME_CHOICES[choice].label;

              return (
                <button
                  key={choice}
                  type="button"
                  role="radio"
                  aria-checked={isInUse}
                  data-testid={`user-profile-appearance-${choice}`}
                  className={`inline-flex items-center gap-2 rounded-md px-3.5 py-1.5 text-sm font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isInUse
                      ? VIEW_SWITCH_ACTIVE_CLASS_NAME
                      : VIEW_SWITCH_IDLE_CLASS_NAME
                  }`}
                  onClick={() => {
                    if (!isInUse) {
                      ThemeUtil.setPreference(choice);
                    }
                  }}
                >
                  <Icon
                    icon={THEME_CHOICES[choice].icon}
                    className={`h-4 w-4 ${isInUse ? "text-indigo-600" : ""}`}
                  />
                  <span>{label}</span>
                </button>
              );
            })}
          </div>
        </Card>
      </div>
      {/*
       * Project-scoped notification & on-call settings sit under User Settings;
       * cross-link them here so nobody hunts through Account vs Project menus.
       */}
      {ProjectUtil.getCurrentProjectId() ? (
        <div data-testid="user-profile-project-notifications-card">
          <Card
            title="My Notifications & On-Call"
            description="Notification methods, on-call paging rules, and event alerts are configured per project."
          >
            <div className="flex flex-wrap gap-2">
              <Button
                title="Notification Methods"
                icon={IconProp.Bell}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(
                    RouteUtil.populateRouteParams(
                      RouteMap[
                        PageMap.USER_SETTINGS_NOTIFICATION_METHODS
                      ] as Route,
                    ),
                  );
                }}
              />
              <Button
                title="How to Reach Me"
                icon={IconProp.BellRinging}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(
                    RouteUtil.populateRouteParams(
                      RouteMap[PageMap.USER_SETTINGS_ON_CALL_RULES] as Route,
                    ),
                  );
                }}
              />
              <Button
                title="Notification Settings"
                icon={IconProp.Settings}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(
                    RouteUtil.populateRouteParams(
                      RouteMap[
                        PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS
                      ] as Route,
                    ),
                  );
                }}
              />
            </div>
          </Card>
        </div>
      ) : (
        <></>
      )}
      {/*
       * Who manages the person's sign-in, when their organization does
       * (#9688): their side menu has no Security section, and this says why.
       * When only some of their projects manage it (#9763), this says why
       * their Security section is still there: the projects that keep it.
       */}
      {signInManagement?.isManagedBySso ||
      (signInManagement?.localSignInProjectNames.length || 0) > 0 ? (
        <SsoManagedSignInNotice
          ssoProviderNames={signInManagement!.ssoProviderNames}
          localSignInProjectNames={
            signInManagement!.isManagedBySso
              ? []
              : signInManagement!.localSignInProjectNames
          }
        />
      ) : (
        <></>
      )}
      {feedbackSettings?.isOn ? (
        <ModelSwitchCard<User>
          modelType={User}
          modelId={UserUtil.getUserId()}
          column="disableFeedbackQuestions"
          isInverted={true}
          cardTitle={FEEDBACK_QUESTIONS_COPY.cardTitle}
          cardDescription={FEEDBACK_QUESTIONS_COPY.cardDescription}
          title={FEEDBACK_QUESTIONS_COPY.title}
          getDescription={(isOn: boolean): string => {
            return getFeedbackQuestionsDescription({
              isOn: isOn,
              isGiveFeedbackOffered:
                feedbackSettings?.isGiveFeedbackOffered !== false,
            });
          }}
          onSaved={(isOn: boolean) => {
            const settings: ProductFeedbackSettings | null =
              ProductFeedback.getSettings();

            if (settings) {
              ProductFeedback.setSettings({ ...settings, isAskingMe: isOn });
            }
          }}
          dataTestId="user-profile-feedback-questions"
        />
      ) : (
        <></>
      )}
      {/*
       * "Record how I use setup pages" (#6834), beside the feedback
       * questions: the help-improve-OneUptime choices sit together. Only on
       * a server that records at all - OneUptime Cloud, once it is on.
       */}
      {isDashboardRecordingConfigured() ? (
        <ModelSwitchCard<User>
          modelType={User}
          modelId={UserUtil.getUserId()}
          column="disableDashboardRecording"
          isInverted={true}
          cardTitle={PERSON_RECORDING_COPY.cardTitle}
          cardDescription={PERSON_RECORDING_COPY.cardDescription}
          title={PERSON_RECORDING_COPY.title}
          getDescription={(isOn: boolean): string => {
            return isOn
              ? PERSON_RECORDING_COPY.onDescription
              : PERSON_RECORDING_COPY.offDescription;
          }}
          dataTestId="user-profile-dashboard-recording"
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default Home;

import { EnterpriseSettingsPage } from "../../Enterprise/EnterprisePlugins";
import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import AdminModelAPI from "../../Utils/ModelAPI";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import Card from "Common/UI/Components/Card/Card";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import { IS_ENTERPRISE_EDITION } from "Common/UI/Config";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface FeedbackSettingsPanelProps {
  isCloud: boolean;
  retentionInDays: number;
  onAskingFeedbackChange: (isOn: boolean) => void;
  onKeepingDocsFeedbackChange: (isOn: boolean) => void;
}

const FeedbackSettingsPanel: FunctionComponent<FeedbackSettingsPanelProps> = (
  props: FeedbackSettingsPanelProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const hasEnterpriseHelpSettings: boolean =
    IS_ENTERPRISE_EDITION &&
    (getAdminDashboardPlugins().SettingsPages || []).some(
      (page: EnterpriseSettingsPage): boolean => {
        return page.path === "help-and-support";
      },
    );

  return (
    <div className="space-y-5" data-testid="admin-feedback-settings-panel">
      <ModelSwitchCard<GlobalConfig>
        modelType={GlobalConfig}
        modelId={ObjectID.getZeroObjectID()}
        column="disableProductFeedback"
        isInverted={true}
        modelAPI={AdminModelAPI}
        cardTitle={translationKey("Ask People for Feedback")}
        cardDescription={
          /*
           * Give feedback is also emailed (#8893): on OneUptime Cloud to the
           * OneUptime team, on a self-hosted Enterprise server where
           * Settings > Help and Support sends it (#10865) - its Admin
           * Notification Email when one is set, by default - and on the
           * Community Edition to the Admin Notification Email when one is
           * set, never to OneUptime.
           */
          props.isCloud
            ? translationKey(
                "Answers are kept on this server and read here by its master admins. Give feedback is also emailed to support@oneuptime.com, and scores, never words, go to product analytics.",
              )
            : hasEnterpriseHelpSettings
              ? translationKey(
                  "Answers are kept on this server and read here by its master admins. Give feedback also goes where Settings › Help and Support sends it, the Admin Notification Email by default. Nothing goes to OneUptime.",
                )
              : translationKey(
                  "Answers are kept on this server and read here by its master admins. Give feedback is also emailed to the Admin Notification Email, when one is set. Nothing is sent to OneUptime.",
                )
        }
        title="Ask people how things went"
        getDescription={(isOn: boolean): string => {
          return isOn
            ? translationKey(
                "People are asked one short question now and then, at most once a week and never while something is down. Give feedback is in Help.",
              )
            : translationKey(
                "Nobody is asked, and Help offers no Give feedback.",
              );
        }}
        onChange={props.onAskingFeedbackChange}
        dataTestId="admin-feedback-switch"
      />

      {/*
       * "Was this page helpful?" on this server's docs (#7209): kept only
       * once switched on, and never sent anywhere else. On OneUptime Cloud
       * the docs send answers to product analytics, with consent, instead.
       */}
      {!props.isCloud ? (
        <ModelSwitchCard<GlobalConfig>
          modelType={GlobalConfig}
          modelId={ObjectID.getZeroObjectID()}
          column="keepDocsFeedback"
          modelAPI={AdminModelAPI}
          cardTitle={translationKey("Docs Feedback")}
          cardDescription={translationKey(
            "Whether this server's docs keep the answers to “Was this page helpful?” for its master admins: the page, yes or no, and what went wrong. Nothing is sent anywhere else.",
          )}
          title="Keep answers on this server"
          getDescription={(isOn: boolean): string => {
            return isOn
              ? translationKey(
                  "Each docs page says, under its question, that answers go to this server's admins.",
                )
              : translationKey(
                  "The docs keep nothing, and a no offers to tell OneUptime on GitHub.",
                );
          }}
          onChange={props.onKeepingDocsFeedbackChange}
          dataTestId="admin-feedback-docs-switch"
        />
      ) : (
        <></>
      )}

      <Card
        title="Retention and Privacy"
        description="How long saved answers stay on this server and what each row stores."
      >
        <dl className="divide-y divide-gray-100 text-sm">
          <div className="grid grid-cols-1 gap-1 py-3 sm:grid-cols-3 sm:gap-4">
            <dt className="font-medium text-gray-700">
              {translator.translateText("Data Retention")}
            </dt>
            <dd className="text-gray-600 sm:col-span-2">
              {translator.translatePlural(
                {
                  one: "Answers are kept {{count}} day, then deleted automatically. You can delete any individual answer sooner from Responses.",
                  other:
                    "Answers are kept {{count}} days, then deleted automatically. You can delete any individual answer sooner from Responses.",
                },
                props.retentionInDays,
              )}
            </dd>
          </div>
          <div className="grid grid-cols-1 gap-1 py-3 sm:grid-cols-3 sm:gap-4">
            <dt className="font-medium text-gray-700">
              {translator.translateText("Anonymous by default")}
            </dt>
            <dd className="text-gray-600 sm:col-span-2">
              {translator.translateText(
                "Saved rows store only the answer, the anonymized page route without IDs, and the OneUptime version — never a person, project, or IP address.",
              )}
            </dd>
          </div>
        </dl>
      </Card>
    </div>
  );
};

export default FeedbackSettingsPanel;

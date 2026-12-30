import AdminModelAPI from "../../../Utils/ModelAPI";
import {
  JOIN_WITHOUT_INVITATION_SWITCH_TEST_ID,
  getJoinWithoutInvitationSwitchConfirmation,
} from "./AuthenticationSwitchesCopy";
import ObjectID from "Common/Types/ObjectID";
import { BILLING_ENABLED } from "Common/UI/Config";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import GlobalConfigUtil from "Common/UI/Utils/GlobalConfig";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * Settings > Authentication's Adding People to Teams (#14611): "Add people
 * to teams without an invitation", on while GlobalConfig.
 * addTeamMembersWithoutInvitation is true. People added to a team, in a
 * dashboard or through the API, then join at once and are told so by email,
 * where they got an invitation to accept. Off until a master admin turns it
 * on, and turning it on asks first, saying what it allows: whoever may add
 * people to a team can bring any account of the server into their project
 * without asking its owner. The server then asks for Confirm It's You, which
 * the Admin Dashboard's prompt collects; turning it off asks nothing.
 *
 * Not drawn on OneUptime Cloud, where the server refuses it. A card of its
 * own, so the Authentication page itself draws every one of its switches in
 * every edition and billing state.
 */
const JoinWithoutInvitationCard: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();

  if (BILLING_ENABLED) {
    return <></>;
  }

  return (
    <ModelSwitchCard<GlobalConfig>
      modelType={GlobalConfig}
      modelId={ObjectID.getZeroObjectID()}
      column="addTeamMembersWithoutInvitation"
      modelAPI={AdminModelAPI}
      cardTitle={t(
        "pages.settings.authentication.joinWithoutInvitationCardTitle",
      )}
      cardDescription={t(
        "pages.settings.authentication.joinWithoutInvitationCardDescription",
      )}
      title={t(
        "pages.settings.authentication.joinWithoutInvitationSwitchTitle",
      )}
      getDescription={(isOn: boolean): string => {
        return isOn
          ? t(
              "pages.settings.authentication.joinWithoutInvitationSwitchOnDescription",
            )
          : t(
              "pages.settings.authentication.joinWithoutInvitationSwitchOffDescription",
            );
      }}
      getConfirmation={getJoinWithoutInvitationSwitchConfirmation}
      onSaved={(): void => {
        // The forms that add people ask anew whether they join at once.
        GlobalConfigUtil.clearCache();
      }}
      dataTestId={JOIN_WITHOUT_INVITATION_SWITCH_TEST_ID}
    />
  );
};

export default JoinWithoutInvitationCard;

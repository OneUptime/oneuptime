import AdminModelAPI from "../../../Utils/ModelAPI";
import {
  MASTER_ADMIN_TWO_FACTOR_SWITCH_TEST_ID,
  getMasterAdminTwoFactorSwitchConfirmation,
} from "./AuthenticationSwitchesCopy";
import ObjectID from "Common/Types/ObjectID";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * Settings > Authentication's Two-Factor Authentication for Master Admins
 * (#13125): "Require two-factor authentication of every master admin", on
 * while GlobalConfig.requireTwoFactorAuthForMasterAdmins is true. Off until
 * a master admin turns it on. While it is on, a master admin who signs in
 * with a password or an emailed link takes a second step, as Require Two
 * Factor Auth asks of one person, and one with no second factor sets one
 * up as they sign in (Common/Types/Accounts/MasterAdminTwoFactorRequirement).
 * Accounts single sign-on made are left out: their identity provider asks.
 *
 * Turning it on asks first: the server signs out every master admin it
 * covers who has none, but in the session that turned it on. Turning it
 * off takes Confirm It's You, which the server asks for and the Admin
 * Dashboard's prompt collects. A card of its own, so the page itself asks
 * before none of its switches.
 */
const MasterAdminTwoFactorCard: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();

  return (
    <ModelSwitchCard<GlobalConfig>
      modelType={GlobalConfig}
      modelId={ObjectID.getZeroObjectID()}
      column="requireTwoFactorAuthForMasterAdmins"
      modelAPI={AdminModelAPI}
      cardTitle={t(
        "pages.settings.authentication.masterAdminTwoFactorCardTitle",
      )}
      cardDescription={t(
        "pages.settings.authentication.masterAdminTwoFactorCardDescription",
      )}
      title={t("pages.settings.authentication.masterAdminTwoFactorSwitchTitle")}
      getDescription={(isOn: boolean): string => {
        return isOn
          ? t(
              "pages.settings.authentication.masterAdminTwoFactorSwitchOnDescription",
            )
          : t(
              "pages.settings.authentication.masterAdminTwoFactorSwitchOffDescription",
            );
      }}
      getConfirmation={getMasterAdminTwoFactorSwitchConfirmation}
      dataTestId={MASTER_ADMIN_TWO_FACTOR_SWITCH_TEST_ID}
    />
  );
};

export default MasterAdminTwoFactorCard;

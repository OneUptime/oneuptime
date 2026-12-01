import MemberOnboardingSettings from "../../Components/MemberOnboarding/MemberOnboardingSettings";
import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

/*
 * Project Settings > Basic > Member Onboarding (issue #11797).
 *
 * SettingsLayout supplies the page chrome, breadcrumbs, and side menu.
 */
const SettingsMemberOnboarding: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <MemberOnboardingSettings />
    </Fragment>
  );
};

export default SettingsMemberOnboarding;

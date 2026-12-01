import { GUIDED_SETUP_PAGE_CLASS_NAME } from "../../Components/GuidedSetup/GuidedSetupFrame";
import MemberOnboardingApi from "../../Components/GuidedSetup/MemberOnboarding/MemberOnboardingApi";
import MemberOnboardingGuidedSetup from "../../Components/GuidedSetup/MemberOnboarding/MemberOnboardingGuidedSetup";
import { MEMBER_ONBOARDING_COPY } from "../../Components/GuidedSetup/MemberOnboarding/MemberOnboardingSetup";
import { getUserSettingsBreadcrumbs } from "../../Utils/Breadcrumbs/UserSettingsBreadcrumbs";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Page from "Common/UI/Components/Page/Page";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * GUIDED MEMBER ONBOARDING PAGE (/user-settings/onboarding, issue #11797).
 *
 * Mounted outside UserSettingsLayout (just like /on-call-duty/setup sits
 * outside On-Call Duty's side menu) so a newly invited member gets a single,
 * distraction-free flow without twelve settings tabs competing for attention.
 *
 * A quiet "Finish later" action in the header always allows going straight to
 * Home (recording deferredAt so auto-open never loops) — an incident responder
 * is never locked out during a live outage.
 */
const UserSettingsGuidedOnboarding: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const [isDeferring, setIsDeferring] = useState<boolean>(false);

  const handleFinishLater: () => Promise<void> = async (): Promise<void> => {
    setIsDeferring(true);

    try {
      await MemberOnboardingApi.markDeferred();
    } catch {
      // Never trap the user on the page if the deferral write fails.
    }

    setIsDeferring(false);
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
    );
  };

  return (
    <Page
      className={GUIDED_SETUP_PAGE_CLASS_NAME}
      title={MEMBER_ONBOARDING_COPY.pageTitle}
      description={MEMBER_ONBOARDING_COPY.pageDescription}
      breadcrumbLinks={getUserSettingsBreadcrumbs(
        (
          props.pageRoute ||
          (RouteMap[PageMap.USER_SETTINGS_ONBOARDING] as Route)
        ).toString(),
      )}
      headerRight={
        <Button
          title={MEMBER_ONBOARDING_COPY.finishLater}
          buttonStyle={ButtonStyleType.SECONDARY_LINK}
          buttonSize={ButtonSize.Small}
          isLoading={isDeferring}
          dataTestId="member-onboarding-finish-later"
          onClick={() => {
            void handleFinishLater();
          }}
        />
      }
    >
      <MemberOnboardingGuidedSetup />
    </Page>
  );
};

export default UserSettingsGuidedOnboarding;

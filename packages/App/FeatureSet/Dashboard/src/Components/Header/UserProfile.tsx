import EventName from "../../Utils/EventName";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import HeaderIconDropdownButton from "Common/UI/Components/Header/HeaderIconDropdownButton";
import IconDropdownItem from "Common/UI/Components/Header/IconDropdown/IconDropdownItem";
import IconDropdownMenu from "Common/UI/Components/Header/IconDropdown/IconDropdownMenu";
import ThemeChoiceRow from "Common/UI/Components/Header/IconDropdown/ThemeChoiceRow";
import { ADMIN_DASHBOARD_URL } from "Common/UI/Config";
import BlankProfilePic from "Common/UI/Images/users/blank-profile.svg";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import User from "Common/UI/Utils/User";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

export interface ComponentProps {
  onClickUserProfile: () => void;
  onClickUserSettings?: (() => void) | undefined;
}

const DashboardUserProfile: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const [isDropdownVisible, setIsDropdownVisible] = useState<boolean>(false);

  const [profilePictureId, setProfilePictureId] = useState<ObjectID | null>(
    User.getProfilePicId(),
  );

  let userId: ObjectID | null = null;

  try {
    userId = User.getUserId();
  } catch {
    userId = null;
  }

  type SetPictureFunction = (event: CustomEvent) => void;

  const setPicture: SetPictureFunction = (event: CustomEvent): void => {
    // get data from event.
    const id: ObjectID = event.detail.id as ObjectID;

    setProfilePictureId(id);
  };

  useEffect(() => {
    GlobalEvents.addEventListener(
      EventName.SET_NEW_PROFILE_PICTURE,
      setPicture,
    );

    return () => {
      // on unmount.
      GlobalEvents.removeEventListener(
        EventName.SET_NEW_PROFILE_PICTURE,
        setPicture,
      );
    };
  }, []);

  let profileImageUrl: string = BlankProfilePic;

  if (userId) {
    const route: Route = User.getProfilePictureRoute(userId as ObjectID);
    profileImageUrl = route.toString();
  }

  const hasCurrentProject: boolean = Boolean(ProjectUtil.getCurrentProjectId());

  return (
    <>
      <HeaderIconDropdownButton
        key={profilePictureId?.toString() || "default"}
        iconImageUrl={profileImageUrl}
        name={t("userProfile.label")}
        showDropdown={isDropdownVisible}
        onClick={() => {
          setIsDropdownVisible(true);
        }}
      >
        <IconDropdownMenu>
          {/*
           * Each entry says the name of the page it opens (#7474): User
           * Profile, where it said Profile, and the Admin Dashboard, which
           * it called Admin Settings.
           */}
          <IconDropdownItem
            title={t("userProfile.profile")}
            onClick={() => {
              setIsDropdownVisible(false);
              props.onClickUserProfile();
            }}
            icon={IconProp.User}
          />

          {props.onClickUserSettings || hasCurrentProject ? (
            <IconDropdownItem
              title={t("userProfile.userSettings")}
              onClick={() => {
                setIsDropdownVisible(false);
                if (props.onClickUserSettings) {
                  props.onClickUserSettings();
                  return;
                }
                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteMap[PageMap.USER_SETTINGS] as Route,
                  ),
                );
              }}
              icon={IconProp.Bell}
            />
          ) : (
            <></>
          )}

          {User.isMasterAdmin() ? (
            <IconDropdownItem
              title={t("userProfile.adminDashboard")}
              onClick={() => {
                setIsDropdownVisible(false);
                Navigation.navigate(ADMIN_DASHBOARD_URL);
              }}
              icon={IconProp.Settings}
            />
          ) : (
            <></>
          )}

          {/*
           * Light, Dark or System - as the device is set: the person's theme
           * here, in the Admin Dashboard and on the sign-in pages.
           */}
          <ThemeChoiceRow />

          <IconDropdownItem
            title={t("userProfile.signOut")}
            onClick={() => {
              setIsDropdownVisible(false);
            }}
            url={RouteUtil.populateRouteParams(
              RouteMap[PageMap.LOGOUT] as Route,
            )}
            icon={IconProp.Logout}
          />
        </IconDropdownMenu>
      </HeaderIconDropdownButton>
    </>
  );
};

export default DashboardUserProfile;

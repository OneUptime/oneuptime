import EventName from "../../Utils/EventName";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { switchDashboardLanguage } from "../../Utils/DashboardLanguageSwitch";
import Route from "Common/Types/API/Route";
import {
  DashboardLanguage,
  SUPPORTED_DASHBOARD_LANGUAGES,
} from "Common/Types/Dashboard/DashboardLanguage";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import HeaderIconDropdownButton from "Common/UI/Components/Header/HeaderIconDropdownButton";
import IconDropdownItem from "Common/UI/Components/Header/IconDropdown/IconDropdownItem";
import IconDropdownMenu from "Common/UI/Components/Header/IconDropdown/IconDropdownMenu";
import IconDropdownRow from "Common/UI/Components/Header/IconDropdown/IconDropdownRow";
import ThemeChoiceRow from "Common/UI/Components/Header/IconDropdown/ThemeChoiceRow";
import Icon from "Common/UI/Components/Icon/Icon";
import Image from "Common/UI/Components/Image/Image";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { ADMIN_DASHBOARD_URL } from "Common/UI/Config";
import BlankProfilePic from "Common/UI/Images/users/blank-profile.svg";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import User from "Common/UI/Utils/User";
import UserLanguageUtil from "Common/UI/Utils/UserLanguage";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useId,
  useRef,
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
  const { t, i18n } = useTranslation();
  const [isDropdownVisible, setIsDropdownVisible] = useState<boolean>(false);
  const [isLanguageListOpen, setIsLanguageListOpen] = useState<boolean>(false);
  const languageToggleRef: RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const languageGroupId: string = useId();

  const [currentLanguage, setCurrentLanguage] = useState<string>(
    i18n?.resolvedLanguage || i18n?.language || "en",
  );

  useEffect(() => {
    if (!i18n || typeof i18n.on !== "function") {
      return undefined;
    }

    const handleLanguageChanged: (lng: string) => void = (
      lng: string,
    ): void => {
      setCurrentLanguage(lng);
    };

    i18n.on("languageChanged", handleLanguageChanged);

    return () => {
      if (typeof i18n.off === "function") {
        i18n.off("languageChanged", handleLanguageChanged);
      }
    };
  }, [i18n]);

  useEffect(() => {
    if (!isDropdownVisible) {
      setIsLanguageListOpen(false);
    }
  }, [isDropdownVisible]);

  const [profilePictureId, setProfilePictureId] = useState<ObjectID | null>(
    User.getProfilePicId(),
  );

  let userId: ObjectID | null = null;

  try {
    userId = User.getUserId();
  } catch {
    userId = null;
  }

  let userName: string = "";
  try {
    if (typeof User.getName === "function") {
      userName = User.getName()?.toString().trim() || "";
    }
  } catch {
    userName = "";
  }

  let userEmail: string = "";
  try {
    if (typeof User.getEmail === "function") {
      userEmail = User.getEmail()?.toString().trim() || "";
    }
  } catch {
    userEmail = "";
  }

  let isMasterAdmin: boolean = false;
  try {
    if (typeof User.isMasterAdmin === "function") {
      isMasterAdmin = Boolean(User.isMasterAdmin());
    }
  } catch {
    isMasterAdmin = false;
  }

  const activeLanguageOption: DashboardLanguage | undefined =
    SUPPORTED_DASHBOARD_LANGUAGES.find((lang: DashboardLanguage): boolean => {
      return lang.code === currentLanguage;
    }) ||
    SUPPORTED_DASHBOARD_LANGUAGES.find((lang: DashboardLanguage): boolean => {
      return currentLanguage.startsWith(`${lang.code}-`);
    }) ||
    SUPPORTED_DASHBOARD_LANGUAGES[0];

  const handleSelectLanguage: (languageCode: string) => void = (
    languageCode: string,
  ): void => {
    setCurrentLanguage(languageCode);
    setIsLanguageListOpen(false);
    languageToggleRef.current?.focus();

    if (i18n && typeof i18n.changeLanguage === "function") {
      void switchDashboardLanguage(i18n, languageCode)
        .then(async (): Promise<void> => {
          if (typeof UserLanguageUtil.saveSignedInUserLanguage === "function") {
            await UserLanguageUtil.saveSignedInUserLanguage(languageCode);
          }
        })
        .catch((): void => {
          // Keep current UI responsive if background persistence fails.
        });
    }
  };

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
          {userName || userEmail || isMasterAdmin ? (
            <div
              data-testid="user-profile-identity-header"
              className="mb-1.5 flex items-center gap-3 border-b border-gray-100 px-4 pb-2.5 pt-1.5"
            >
              <Image
                className="h-9 w-9 flex-shrink-0 rounded-full object-cover ring-1 ring-gray-200"
                imageUrl={profileImageUrl}
                alt=""
              />
              <div className="min-w-0 flex-1">
                {userName || isMasterAdmin ? (
                  <div className="flex items-center gap-1.5">
                    {userName ? (
                      <span
                        data-testid="user-profile-identity-name"
                        dir="auto"
                        className="truncate text-sm font-semibold text-gray-900"
                      >
                        {userName}
                      </span>
                    ) : (
                      <></>
                    )}
                    {isMasterAdmin ? (
                      <Pill
                        text="Master Admin"
                        tone={PillTone.Info}
                        isDotHidden={true}
                        size={PillSize.Small}
                        className="flex-shrink-0"
                        dataTestId="user-profile-master-admin-pill"
                      />
                    ) : (
                      <></>
                    )}
                  </div>
                ) : (
                  <></>
                )}
                {userEmail ? (
                  <p
                    data-testid="user-profile-identity-email"
                    dir="auto"
                    className="truncate text-xs text-gray-500"
                  >
                    {userEmail}
                  </p>
                ) : (
                  <></>
                )}
              </div>
            </div>
          ) : (
            <></>
          )}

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

          {isMasterAdmin ? (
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

          {/*
           * Compact inline Language selector right beneath Theme so changing
           * languages is reachable from the top bar without hunting for the
           * footer.
           */}
          <div role="none" data-testid="user-profile-language-row">
            <button
              ref={languageToggleRef}
              type="button"
              role="menuitem"
              tabIndex={-1}
              aria-expanded={isLanguageListOpen}
              aria-controls={isLanguageListOpen ? languageGroupId : undefined}
              data-testid="user-profile-language-toggle"
              className="mx-2 flex w-[calc(100%-1rem)] items-center gap-3 rounded-lg px-4 py-2 text-start text-sm text-gray-700 transition-colors duration-150 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:bg-gray-50 focus-visible:text-gray-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500"
              onClick={() => {
                setIsLanguageListOpen((open: boolean): boolean => {
                  return !open;
                });
              }}
            >
              <div
                className="h-5 w-5 flex-shrink-0 text-gray-400"
                aria-hidden="true"
              >
                <Icon icon={IconProp.Language} className="h-5 w-5" />
              </div>
              <span className="min-w-0 flex-1 truncate font-medium">
                {t("language.label", "Language")}
              </span>{" "}
              <span className="flex flex-shrink-0 items-center gap-1 text-xs text-gray-500">
                <span dir="auto">{activeLanguageOption?.nativeName}</span>
                <Icon
                  icon={
                    isLanguageListOpen
                      ? IconProp.ChevronUp
                      : IconProp.ChevronDown
                  }
                  className="h-3.5 w-3.5 text-gray-400"
                />
              </span>
            </button>

            {isLanguageListOpen && (
              <div
                id={languageGroupId}
                role="group"
                aria-label={t("language.switchLanguage", "Switch language")}
                data-testid="user-profile-language-list"
                className="mx-3 mt-1 max-h-52 overflow-y-auto overscroll-contain rounded-lg border border-gray-100 bg-gray-50/70 p-1"
              >
                {SUPPORTED_DASHBOARD_LANGUAGES.map(
                  (lang: DashboardLanguage): ReactElement => {
                    const isSelected: boolean =
                      lang.code === activeLanguageOption?.code;

                    return (
                      <button
                        key={lang.code}
                        type="button"
                        role="menuitemradio"
                        aria-checked={isSelected}
                        tabIndex={-1}
                        data-testid={`user-profile-language-option-${lang.code}`}
                        className={`flex w-full items-center justify-between gap-2 rounded-md px-3 py-1.5 text-start text-xs transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 ${
                          isSelected
                            ? "bg-white font-semibold text-indigo-600 shadow-sm"
                            : "text-gray-700 hover:bg-gray-100 hover:text-gray-900"
                        }`}
                        onClick={() => {
                          handleSelectLanguage(lang.code);
                        }}
                      >
                        <span dir="auto" className="truncate">
                          {lang.nativeName}
                        </span>
                        {isSelected && (
                          <span aria-hidden="true" className="flex-shrink-0">
                            <Icon
                              icon={IconProp.Check}
                              className="h-3.5 w-3.5 text-indigo-600"
                            />
                          </span>
                        )}
                      </button>
                    );
                  },
                )}
              </div>
            )}
          </div>

          <IconDropdownRow isSeparated={true}>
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
          </IconDropdownRow>
        </IconDropdownMenu>
      </HeaderIconDropdownButton>
    </>
  );
};

export default DashboardUserProfile;

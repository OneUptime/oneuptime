import Icon from "Common/UI/Components/Icon/Icon";
import {
  VIEW_SWITCH_ACTIVE_CLASS_NAME,
  VIEW_SWITCH_CLASS_NAME,
  VIEW_SWITCH_IDLE_CLASS_NAME,
} from "Common/UI/Components/ViewSwitch/ViewSwitch";
import IconProp from "Common/Types/Icon/IconProp";
import {
  THEME_PREFERENCES,
  ThemePreference,
} from "Common/Types/Theme/ThemePreference";
import ThemeUtil, { useThemePreference } from "Common/UI/Utils/Theme";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export const ACCOUNTS_THEME_SWITCHER_TEST_ID: string =
  "accounts-theme-switcher";

const THEME_OPTION_META: Readonly<
  Record<ThemePreference, { key: string; icon: IconProp }>
> = {
  [ThemePreference.Light]: {
    key: "footer.theme.light",
    icon: IconProp.Sun,
  },
  [ThemePreference.Dark]: {
    key: "footer.theme.dark",
    icon: IconProp.Moon,
  },
  [ThemePreference.System]: {
    key: "footer.theme.system",
    icon: IconProp.ComputerDesktop,
  },
};

/*
 * Quiet Light / Dark / System switcher rendered beside the language picker in
 * the Accounts footer so visitors can switch theme before signing in. Shares
 * the same localStorage preference (ThemeUtil) as the Dashboard user menu.
 */
const AccountsThemeSwitcher: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const preference: ThemePreference = useThemePreference();

  return (
    <div
      role="group"
      aria-label={t("footer.theme.label")}
      data-testid={ACCOUNTS_THEME_SWITCHER_TEST_ID}
      data-theme-preference={preference}
      className={VIEW_SWITCH_CLASS_NAME}
    >
      {THEME_PREFERENCES.map((choice: ThemePreference): ReactElement => {
        const isActive: boolean = choice === preference;
        const label: string = t(THEME_OPTION_META[choice].key);

        return (
          <button
            key={choice}
            type="button"
            aria-pressed={isActive}
            aria-label={label}
            title={label}
            data-testid={`accounts-theme-${choice}`}
            className={`inline-flex h-7 w-7 items-center justify-center rounded-md transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
              isActive
                ? VIEW_SWITCH_ACTIVE_CLASS_NAME
                : VIEW_SWITCH_IDLE_CLASS_NAME
            }`}
            onClick={() => {
              if (!isActive) {
                ThemeUtil.setPreference(choice);
              }
            }}
          >
            <Icon
              icon={THEME_OPTION_META[choice].icon}
              className={`h-3.5 w-3.5 ${isActive ? "text-indigo-600" : ""}`}
            />
          </button>
        );
      })}
    </div>
  );
};

export default AccountsThemeSwitcher;

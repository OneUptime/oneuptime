import {
  DashboardLanguage,
  SUPPORTED_DASHBOARD_LANGUAGES,
} from "Common/Types/Dashboard/DashboardLanguage";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";

export const getUserLanguageLabel: (language: DashboardLanguage) => string = (
  language: DashboardLanguage,
): string => {
  return language.nativeName === language.englishName
    ? language.nativeName
    : `${language.nativeName} (${language.englishName})`;
};

export const getUserLanguageLabelOfCode: (code: string) => string = (
  code: string,
): string => {
  const language: DashboardLanguage | undefined =
    SUPPORTED_DASHBOARD_LANGUAGES.find(
      (supported: DashboardLanguage): boolean => {
        return supported.code === code;
      },
    );

  return language ? getUserLanguageLabel(language) : code;
};

export const USER_LANGUAGE_OPTIONS: Array<DropdownOption> =
  SUPPORTED_DASHBOARD_LANGUAGES.map(
    (language: DashboardLanguage): DropdownOption => {
      return {
        value: language.code,
        label: getUserLanguageLabel(language),
        isUserContent: true,
      };
    },
  );

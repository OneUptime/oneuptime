import { PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY } from "Common/Types/Dashboard/DashboardLanguage";
import IconProp from "Common/Types/Icon/IconProp";
import {
  StatusPageLanguage,
  SUPPORTED_STATUS_PAGE_LANGUAGES,
} from "Common/Types/StatusPage/StatusPageLanguage";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import {
  getCurrentVisitorLanguage,
  onVisitorLanguageChanged,
} from "Common/UI/Utils/VisitorLanguage";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { showPageInLanguage } from "../Utils/WidgetWords";

export const LANGUAGE_SWITCHER_TEST_ID: string =
  "public-dashboard-language-switcher";

export const LANGUAGE_SWITCHER_BUTTON_TEST_ID: string = `${LANGUAGE_SWITCHER_TEST_ID}-button`;

export const getLanguageChoiceTestId: (code: string) => string = (
  code: string,
): string => {
  return `${LANGUAGE_SWITCHER_TEST_ID}-${code}`;
};

/*
 * Compact toolbar language switcher matching ThemeMenu beside it: a globe
 * icon button opening the 18 supported languages in their native names,
 * persisting the visitor's choice in localStorage so reloads keep it. The
 * whole page follows a pick at once, its widgets' words loaded first
 * (WidgetWords.ts).
 */
const LanguageSwitcher: FunctionComponent = (): ReactElement => {
  const { i18n } = useTranslation();
  const [currentLanguage, setCurrentLanguage] = useState<string>(
    i18n?.resolvedLanguage || i18n?.language || getCurrentVisitorLanguage(),
  );

  useEffect(() => {
    const handleLanguageChanged: (lng: string) => void = (
      lng: string,
    ): void => {
      setCurrentLanguage(lng);
    };

    if (typeof i18n?.on === "function") {
      i18n.on("languageChanged", handleLanguageChanged);

      return (): void => {
        i18n.off?.("languageChanged", handleLanguageChanged);
      };
    }

    return onVisitorLanguageChanged(handleLanguageChanged);
  }, [i18n]);

  const selectLanguage: (code: string) => void = (code: string): void => {
    try {
      window.localStorage?.setItem(PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY, code);
    } catch {
      // Storage can be blocked; keep switching for the current page session.
    }

    setCurrentLanguage(code);
    void showPageInLanguage(code);
  };

  return (
    <div
      data-testid={LANGUAGE_SWITCHER_TEST_ID}
      data-language={currentLanguage}
    >
      <MoreMenu
        menuIcon={IconProp.Globe}
        text=""
        ariaLabel="Switch language"
        dataTestId={LANGUAGE_SWITCHER_BUTTON_TEST_ID}
      >
        {SUPPORTED_STATUS_PAGE_LANGUAGES.map(
          (language: StatusPageLanguage): ReactElement => {
            const isInUse: boolean = language.code === currentLanguage;

            return (
              <MoreMenuItem
                key={language.code}
                text={language.nativeName}
                isUserContent={true}
                icon={isInUse ? IconProp.Check : undefined}
                isIconSpaceReserved={true}
                isChecked={isInUse}
                dataTestId={getLanguageChoiceTestId(language.code)}
                onClick={() => {
                  selectLanguage(language.code);
                }}
              />
            );
          },
        )}
      </MoreMenu>
    </div>
  );
};

export default LanguageSwitcher;

import { PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY } from "Common/Types/Dashboard/DashboardLanguage";
import { startVisitorTranslation } from "Common/UI/Utils/VisitorLanguage";

import en from "../Locales/en.json";
import de from "../Locales/de.json";
import fr from "../Locales/fr.json";
import es from "../Locales/es.json";
import it from "../Locales/it.json";
import pt from "../Locales/pt.json";
import nl from "../Locales/nl.json";
import da from "../Locales/da.json";
import no from "../Locales/no.json";
import sv from "../Locales/sv.json";
import ru from "../Locales/ru.json";
import ja from "../Locales/ja.json";
import ko from "../Locales/ko.json";
import zhCN from "../Locales/zh-CN.json";
import zhTW from "../Locales/zh-TW.json";
import hi from "../Locales/hi.json";
import fa from "../Locales/fa.json";
import ar from "../Locales/ar.json";

/*
 * A public dashboard's words in its visitor's language - the visitor's own
 * pick when they chose one in the toolbar switcher, else the browser's
 * language (Common/UI/Utils/VisitorLanguage). Its locale files hold the
 * toolbar, error screens, sign-in screens, and chunk-load recovery copy.
 * The widgets' words are the Dashboard's, and load with the board
 * (WidgetWords.ts).
 */
export const PUBLIC_DASHBOARD_LANGUAGE: string = startVisitorTranslation(
  {
    en,
    de,
    fr,
    es,
    it,
    pt,
    nl,
    da,
    no,
    sv,
    ru,
    ja,
    ko,
    "zh-CN": zhCN,
    "zh-TW": zhTW,
    hi,
    fa,
    ar,
  },
  {
    storageKey: PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY,
  },
);

/*
 * THE ONE WORD EACH LANGUAGE SAYS FOR A THING (#8628, #8691).
 *
 * #8229 made every Products-menu title its page's title, word for word
 * (OneNamePerThingGuard). The sentences of several languages still named
 * the same thing with the other word, sometimes more often than the page
 * title did:
 *
 *   - Korean said 알림 (also its word for a notification) for an alert in
 *     600 strings, beside 경고 in 1,100 and in its singular "Alert" key;
 *   - Simplified Chinese said 跟踪 for a trace beside 追踪, Hindi कतार for a
 *     queue beside क्यू;
 *   - Italian said "registro" for a log in 300 strings, beside "log" in 760
 *     and in its docs;
 *   - Danish said "overvågning" and Norwegian "overvåking" and "overvåker"
 *     for a monitor in 500 strings each, and their singular "Monitor" key
 *     read "monitoring", as German's and Swedish's did;
 *   - Danish said "måling" and Swedish "mått" for a metric beside "metrik"
 *     and "mätvärde";
 *   - Swedish named a monitor group "övervakningsgrupp", Russian a runbook
 *     "сценарий" and Traditional Chinese 操作手冊 beside their Runbooks
 *     pages' сборник инструкций and 運行手冊;
 *   - French and Persian titled the SLOs page "SLOs" where their sentences
 *     say "SLO" and "SLOها".
 *
 * And Norwegian named its metrics "metrikker" beside its Metrics page's
 * "Målinger" (#8691). Russian and Traditional Chinese named the runbook
 * Runner three ways, two of them with the runbook word they dropped
 * (агент сценария, 操作手冊代理程式), where 200 of their strings say
 * "Runner" (#8706). Twelve more languages still said "runbook agent", the
 * Runner's name before release 12, in the menu and on the page it opens,
 * French nearly everywhere (#22161).
 * Norwegian called two-factor authentication "totrinnsbekreftelse" on
 * the docs page that turns it on, and "totrinnsautentisering" in three
 * Dashboard strings, where the Dashboard's page and 12 strings say
 * "tofaktorautentisering" (#8701).
 *
 * Some said a word that names something else (#22195): Dutch read Discard
 * as "ignore", Russian, French, Italian, Korean and Hindi as "cancel", and
 * Dutch declared an incident as one explains a thing. Danish, Norwegian and
 * Hindi named an on-call schedule two ways, as Hindi did an owner, Russian
 * and both Chinese a private note, and Simplified Chinese declaring an
 * incident.
 *
 * Eleven more languages named the on-call schedule two ways, six of them in
 * hundreds of texts: with a name of its own, and with the word of a report's
 * or a backup's schedule. German said Bereitschaftsplan, Zeitplan and
 * Dienstplan, Portuguese escala and agendamento, Dutch rooster and schema,
 * Korean 스케줄 and 일정, Chinese 排班 and 计划 (排程). Traditional Chinese also
 * said on call two ways, 待命 and 值班, and Dutch an on-call policy four.
 *
 * Each language now says one word. A word like 알림 or "overvågning" also
 * has a meaning of its own (a notification, the act of monitoring), so a
 * check reads the texts whose English names the thing, and only those: a
 * text whose English names the thing says the language's word and not the
 * dropped one. The Dashboard's locale files, the docs and every other app's
 * locale folder (LOCALE_FOLDERS: the Admin Dashboard, the status pages, the
 * sign-in pages, the public dashboards, the API reference and the server's
 * emails and messages) are held to these rules (OneWordInSentencesPerThing),
 * and so is every setup guide's words (SetupGuideDocumentationInLocale) and
 * the Data Observability guide's (DataObservabilityDocumentationInLocale):
 * one list, so a rename reaches them all.
 */

/*
 * The locale folders beside the Dashboard's that a rule reads (#8828). A
 * thing the Dashboard names is named the same on a status page, a sign-in
 * page or in an email, so a rule reads every folder unless it says
 * otherwise in `folders`: a product's name, say, may rightly read otherwise
 * on a public page than in the Dashboard. No rule narrows them yet.
 */
export type LocaleFolder =
  | "Admin Dashboard"
  | "Status page"
  | "Sign-in pages"
  | "Public dashboards"
  | "API reference"
  | "Server";

// Each folder, from the packages directory.
export const LOCALE_FOLDERS: Readonly<Record<LocaleFolder, string>> = {
  "Admin Dashboard": "App/FeatureSet/AdminDashboard/src/Locales",
  "Status page": "App/FeatureSet/StatusPage/src/Locales",
  "Sign-in pages": "App/FeatureSet/Accounts/src/Locales",
  "Public dashboards": "App/FeatureSet/PublicDashboard/src/Locales",
  "API reference": "App/FeatureSet/APIReference/Locales",
  Server: "../rust/locales",
};

export const EVERY_LOCALE_FOLDER: ReadonlyArray<LocaleFolder> = Object.keys(
  LOCALE_FOLDERS,
) as Array<LocaleFolder>;

export interface SentenceRule {
  language: string;
  thing: string;
  // The English keys that name the thing.
  english: RegExp;
  // English keys that name it beside something the other word is right for.
  except?: RegExp;
  // The language's one word for the thing.
  word: RegExp;
  // The word the language no longer says for it.
  dropped: RegExp;
  /*
   * English docs lines that name the thing beside something the other word
   * is right for (a Korean line about push notifications or reminders).
   */
  docsExcept?: RegExp;
  /*
   * The English docs lines that name the thing, where they read otherwise
   * than its keys: the docs write OneUptime's Runner with a capital R, and
   * a workflow's or a CI's runner in lower case.
   */
  docsEnglish?: RegExp;
  /*
   * The locale folders beside the Dashboard's it reads: every one
   * (EVERY_LOCALE_FOLDER) unless it names fewer, with why.
   */
  folders?: ReadonlyArray<LocaleFolder>;
}

// The locale folders a rule reads.
export function foldersOf(rule: SentenceRule): ReadonlyArray<LocaleFolder> {
  return rule.folders || EVERY_LOCALE_FOLDER;
}

// English that names an ingestion key.
const INGESTION_KEY: RegExp = /\bingestion[ -]keys?\b/i;

// A Runner's English that names another agent, AWS's App Runner or the migrations' runner.
const NOT_THE_RUNNER: RegExp = /\bagent|app runner|proxy|migration/i;

/*
 * THE RUNNER'S OLD NAME, "RUNBOOK AGENT", IN EACH LANGUAGE (#22161).
 *
 * Release 12 renamed the Runbook Agent to Runner, and every sentence written
 * since says "Runner" in every language, in the form its sentence gives it:
 * Runnere, Runnern, Runner-ы, Runner를. The older sentences kept the old
 * name, so a German reader opened "Runbook-Agents" in the menu and picked a
 * "Runner" in a step. No text of any app says it now, whatever its English
 * says (RunnersLiveUnderRunbooks). Arabic is not here: it translates the
 * Runner (المشغّل) and has no other name for it.
 */
export const RUNNER_OLD_NAMES: Readonly<Record<string, RegExp>> = {
  da: /runbook[- ]?agent/i,
  de: /runbook[- ]?agent/i,
  es: /agentes? de (?:los )?runbooks?/i,
  fa: /عامل(?:‌?های?)? رانبوک/,
  fr: /agents? (?:de |des )?runbooks?/i,
  hi: /(?:runbook|रनबुक) एजेंट/i,
  it: /agent[ei] (?:di |dei )?runbook/i,
  ja: /(?:runbook|ランブック) ?エージェント/i,
  ko: /(?:runbook|런북) ?에이전트/i,
  nl: /runbook[- ]?agent/i,
  no: /runbook[- ]?agent/i,
  pt: /agentes? (?:de|dos?) runbooks?/i,
  // Not "агентные сценарии", a coding assistant's agent workflows.
  ru: /агент(?:а|у|ом|е|ы|ов|ам|ами|ах)? (?:runbook|ранбук|сборник|сценари)/i,
  sv: /runbook[- ]?agent/i,
  "zh-CN": /(?:runbook|运行手册) ?代理/i,
  "zh-TW": /(?:runbook|運行手冊|操作手冊) ?代理/i,
};

// "Runner" in a language's own letters, which its docs keep for a workflow's or a CI's runner.
const RUNNER_IN_OWN_LETTERS: Readonly<Record<string, RegExp>> = {
  fa: /اجراکننده/,
  hi: /रनर/,
  ja: /ランナー/,
  ko: /러너/,
  "zh-CN": /运行器/,
};

/*
 * DISCARD, AS WHAT IT DOES (#22195).
 *
 * Discard throws away what was not saved: the changes of a dashboard, a
 * schedule or a form. Its buttons stand beside a dialog's Cancel, which goes
 * back and keeps them. Five languages said "cancel" for it, so the two
 * buttons of one dialog read alike, and Dutch and Persian said "ignore",
 * which reads as if the changes stayed. Each says its word for throwing
 * away. A text that names cancelling or ignoring too keeps the word for it.
 */
const DISCARD_WORDS: Readonly<
  Record<string, { word: RegExp; dropped: RegExp }>
> = {
  fa: {
    word: /دور ?(?:ریخ|ریز|بریز|می‌ریز|می‌انداز|انداخ)/,
    dropped: /نادیده/,
  },
  fr: { word: /abandonn/i, dropped: /annul/i },
  hi: { word: /छोड़/, dropped: /रद्द/ },
  it: { word: /scart/i, dropped: /annull/i },
  ko: { word: /버리|버려|버린|버릴|버림|폐기/, dropped: /취소/ },
  nl: {
    word: /verwerp|verworpen/i,
    dropped: /\bneg(?:eer|eren|eert)|genegeerd/i,
  },
  ru: { word: /отбр[оа]/i, dropped: /отмен/i },
};

const DISCARD_RULES: ReadonlyArray<SentenceRule> = Object.keys(
  DISCARD_WORDS,
).map((language: string): SentenceRule => {
  return {
    language,
    thing: "Discard",
    english: /\bdiscard/i,
    except: /cancel|ignor/i,
    ...DISCARD_WORDS[language]!,
  };
});

/*
 * AN ON-CALL SCHEDULE, BY ITS OWN NAME.
 *
 * Who is on call when is not when a report runs. English says "schedule" for
 * both, and so do some languages; the others have a word for each, and their
 * on-call pages said now one, now the other. Each says its word for the
 * on-call one: German Bereitschaftsplan, which says what it is about, where
 * Dienstplan is a shift roster and Zeitplan any schedule.
 *
 * A text names an on-call schedule where it speaks of being on call, a
 * rotation, a shift, a layer, a roster, an override, a handoff or an
 * escalation too. One that says "schedule" alone is held by the page that
 * draws it (OneMeaningPerKey).
 */
const ON_CALL_SCHEDULE: RegExp =
  /^(?=.*(?<![{/.])\bschedules?\b(?!\}\}))(?=.*(?:\bon[- ]call\b|escalat|\brotation|\bshifts?\b|\blayers?\b|\broster|\boverrid|hand-?offs?))/is;

/*
 * Another schedule beside such a word: what runs on one, a calendar app's
 * own, a layer's rotation schedule (its form's section), and the verb.
 */
const ANOTHER_SCHEDULE: RegExp =
  /\b(?:runs?|checks it|pinged) on (?:a|its) schedule\b|\b(?:own|with its|rotation) schedules?\b|\bschedules? (?:maintenance|on-call shifts)\b/i;

const ON_CALL_SCHEDULE_WORDS: Readonly<
  Record<string, { word: RegExp; dropped: RegExp; besides?: RegExp }>
> = {
  da: { word: /vagtplan/i, dropped: /tidsplan|vagtordningsplan/i },
  de: { word: /bereitschaftspl[aä]n/i, dropped: /(?:zeit|dienst)pl[aä]n/i },
  // Not el horario de guardia, the hours of a schedule, nor el horario laboral.
  es: {
    word: /programaci[oó]n/i,
    dropped:
      /calendarios? de guardias?|\b(?:el|un|del|este) horario(?!s? (?:de|del|laboral|\())/i,
  },
  // برنامه is also an app.
  fa: {
    word: /زمان‌بندی/,
    dropped: /برنامه(?!‌ریز|(?:‌ها)?(?:ی|‌ی)? RUM)/,
    besides: /\bapps?\b/i,
  },
  fr: { word: /planning/i, dropped: /planification/i },
  // Not turni di reperibilità, on-call shifts.
  it: {
    word: /pianificazion/i,
    dropped: /calendari[oi] (?:di |dei )?(?:turni|reperibilit)/i,
  },
  // 일정 is a calendar's event, as in a calendar feed.
  ko: { word: /스케줄/, dropped: /일정(?!한)/, besides: /\bevents?\b/i },
  nl: { word: /rooster/i, dropped: /schema/i },
  no: { word: /vaktplan/i, dropped: /tidsplan|vakttjenesteplan/i },
  pt: { word: /\bescalas?\b/i, dropped: /agendamento|cronograma/i },
  ru: { word: /расписани/i, dropped: /график/i },
  // 计划 and 計畫 are also a plan: Terraform's, and one for incidents.
  "zh-CN": {
    word: /排班/,
    dropped: /计划(?!内|维护)|排班表|值班表|排程/,
    besides: /\bplan\b/i,
  },
  "zh-TW": {
    word: /排班/,
    dropped: /排程(?!維護)|排班表|值班表|計畫/,
    besides: /\bplan\b/i,
  },
};

const ON_CALL_SCHEDULE_RULES: ReadonlyArray<SentenceRule> = Object.keys(
  ON_CALL_SCHEDULE_WORDS,
).map((language: string): SentenceRule => {
  const { word, dropped, besides } = ON_CALL_SCHEDULE_WORDS[language]!;

  return {
    language,
    thing: "On-Call Schedules",
    english: ON_CALL_SCHEDULE,
    except: besides
      ? new RegExp(`${ANOTHER_SCHEDULE.source}|${besides.source}`, "i")
      : ANOTHER_SCHEDULE,
    word,
    dropped,
  };
});

// The Runner's rule in each language that has no wider one below (Russian, Traditional Chinese).
const RUNNER_RULES: ReadonlyArray<SentenceRule> = Object.keys(RUNNER_OLD_NAMES)
  .filter((language: string): boolean => {
    return !["ru", "zh-TW"].includes(language);
  })
  .map((language: string): SentenceRule => {
    const oldName: RegExp = RUNNER_OLD_NAMES[language]!;
    const ownLetters: RegExp | undefined = RUNNER_IN_OWN_LETTERS[language];

    return {
      language,
      thing: "Runners",
      english: /\brunners?\b/i,
      except: NOT_THE_RUNNER,
      word: /Runner/,
      dropped: ownLetters
        ? new RegExp(`${oldName.source}|${ownLetters.source}`, "i")
        : oldName,
      docsEnglish: /\bRunners?\b/,
    };
  });

export const ONE_WORD_RULES: ReadonlyArray<SentenceRule> = [
  {
    language: "ko",
    thing: "Alerts",
    english: /\balerts?\b/i,
    /*
     * A notification's 알림 stays: a notification itself, iOS's critical
     * alerts (중요 알림, a kind of notification) and a warning alert, which
     * would read 경고 경고.
     */
    except:
      /notif|\bnotice|\bnotify|\balert(?:ing)? (?:channel|rule|polic)|alertmanager|e-?mail alert|sms alert|critical(?: on-call)? alerts?|warning alerts?|warnings raise alerts/i,
    word: /경고/,
    dropped: /알림/,
    docsExcept:
      /notification|\bnotify|\bpush|reminder|critical(?: on-call)? alerts?|warning alerts?|alertmanager|e-?mail alert|sms alert/i,
  },
  {
    language: "zh-CN",
    thing: "Traces",
    english: /\btraces?\b|^Trace$/i,
    except: /track/i,
    word: /追踪/,
    dropped: /跟踪/,
  },
  {
    language: "hi",
    thing: "Queues",
    english: /\bqueues?\b/i,
    word: /क्यू/,
    dropped: /कतार/,
  },
  {
    language: "it",
    thing: "Logs",
    english: /\blogs?\b/i,
    except: /log ?in\b|log ?out\b|login|logout|\bblog/i,
    word: /\blog\b/i,
    dropped: /\bregistr[oi]\b/i,
  },
  {
    language: "da",
    thing: "Monitors",
    english: /\bmonitors?\b|^Monitor$/i,
    except: /\bmonitoring\b|watchlist/i,
    word: /monitor/i,
    dropped: /overvågning/i,
  },
  {
    language: "no",
    thing: "Monitors",
    english: /\bmonitors?\b|^Monitor$/i,
    except: /\bmonitoring\b|watchlist/i,
    word: /monitor/i,
    // The noun's forms; "overvåker" alone is also the verb (it monitors).
    dropped: /overvåking|overvåker(?=\p{L})/iu,
  },
  {
    language: "da",
    thing: "Metrics",
    english: /\bmetrics?\b/i,
    except: /measurement|reading/i,
    word: /metrik/i,
    dropped: /måling/i,
  },
  {
    language: "sv",
    thing: "Metrics",
    english: /\bmetrics?\b/i,
    word: /mätvärde/i,
    dropped: /mått/i,
  },
  {
    language: "sv",
    thing: "Monitor Groups",
    english: /\bmonitor groups?\b/i,
    word: /monitorgrupp/i,
    dropped: /övervakningsgrupp/i,
  },
  {
    language: "ru",
    thing: "Runbooks",
    english: /\brunbooks?\b/i,
    word: /сборник\p{L}* инструкций/iu,
    dropped: /сценари/i,
  },
  {
    language: "zh-TW",
    thing: "Runbooks",
    english: /\brunbooks?\b/i,
    word: /運行手冊/,
    dropped: /操作手冊|執行手冊/,
  },
  {
    // Its Metrics page and its sentences say målinger (#8691).
    language: "no",
    thing: "Metrics",
    english: /\bmetrics?\b/i,
    word: /måling/i,
    dropped: /metrikk/i,
  },
  {
    /*
     * Its Dashboard draws "tofaktorautentisering" (Two Factor
     * Authentication) in 12 strings; three said "totrinnsautentisering",
     * and the docs' account page, whose step says how to turn it on, said
     * "totrinnsbekreftelse" (#8701). Google's own "2-Step Verification",
     * which the Google Workspace page names as Google does, is not
     * OneUptime's two-factor authentication.
     */
    language: "no",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /tofaktor/i,
    dropped: /totrinn/i,
  },
  /*
   * Seven more languages named two-factor authentication two or three ways
   * (#8774). Each now says the word the Dashboard's Two Factor
   * Authentication page is named with, and Korean the one its Dashboard,
   * Admin Dashboard and docs say 49 times to the page title's 10. Google's
   * own 2-Step Verification, on the Google Workspace page, keeps Google's
   * name for it.
   */
  {
    // Tofaktorgodkendelse (the page, the Admin Dashboard) over totrinsgodkendelse (the docs).
    language: "da",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /tofaktor/i,
    dropped: /totrins|to-faktor/i,
  },
  {
    // दो-कारक प्रमाणीकरण over the transliterated टू-फ़ैक्टर ऑथेंटिकेशन and दो-चरणीय प्रमाणीकरण.
    language: "hi",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /दो-कारक/,
    dropped: /टू[- ]फ़?ैक्टर|टू फैक्टर|दो-चरणीय/,
  },
  {
    language: "ko",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /2단계 인증/,
    dropped: /이중 인증/,
  },
  {
    /*
     * A monitor's criteria are 모니터 기준, as the Korean Dashboard says
     * them (its Criteria is 기준), where the docs said 모니터 기준 and
     * 모니터 조건 by turns. A runbook rule's monitor conditions stay
     * 모니터 조건: their English says conditions.
     */
    language: "ko",
    thing: "Monitor criteria",
    english: /\bmonitor(?:'s)? criteria\b/i,
    word: /모니터(?:의)? 기준/,
    dropped: /모니터(?:의)? 조건/,
  },
  {
    // Tweefactorauthenticatie (the page, the Admin Dashboard) over tweestapsverificatie (the docs).
    language: "nl",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /tweefactor/i,
    dropped: /tweestaps|tweefactor-authenticatie/i,
  },
  {
    // 双因素身份验证 (the page, the docs) over 双重身份验证 (the Admin Dashboard) and 双因素认证.
    language: "zh-CN",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /双因素身份验证|双因素验证码/,
    dropped: /双重(?:身份)?验证|双因素认证/,
  },
  {
    language: "zh-TW",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /雙重驗證/,
    dropped: /雙因素驗證/,
  },
  {
    // "de dois fatores", as the Dashboard says it, over the docs' "em dois fatores".
    language: "pt",
    thing: "Two-factor authentication",
    english: /\btwo[- ]factor\b/i,
    word: /de dois fatores/i,
    dropped: /em dois fatores/i,
  },
  /*
   * The Security pages around it read in English in those languages, and
   * named a passkey and a backup code two ways once they were translated
   * (#8796): the Dashboard's passkey errors said "passkey" (and Traditional
   * Chinese 通行金鑰) where the sign-in page and the docs say each
   * language's word for it; the Chinese docs said 备用码 and 備用碼 where
   * the sign-in page, the Admin Dashboard and the Dashboard say 备用代码
   * and 備用代碼; the Norwegian app docs called a passkey "tilgangsnøkkel",
   * Norwegian's word for an AWS access key, and the Swedish ones "passkey".
   * Each now says the sign-in page's word.
   */
  {
    language: "da",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /adgangsnøgle/i,
    dropped: /\bpasskey/i,
  },
  {
    language: "fr",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /clés? d['’]accès/i,
    dropped: /\bpasskey/i,
  },
  {
    language: "no",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /passnøk(?:kel|ler)/i,
    dropped: /\bpasskey|tilgangsnøk/i,
  },
  {
    language: "pt",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /chaves? de acesso/i,
    dropped: /\bpasskey/i,
  },
  {
    language: "ru",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /ключ(?:и|а|ом|ей|ам|ами|ах)? доступа/i,
    dropped: /\bpasskey/i,
  },
  {
    language: "sv",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /passnyck(?:el|lar)/i,
    dropped: /\bpasskey/i,
  },
  {
    language: "zh-TW",
    thing: "Passkeys",
    english: /\bpasskeys?\b/i,
    word: /通行密鑰/,
    dropped: /通行金鑰/,
  },
  {
    language: "zh-CN",
    thing: "Backup codes",
    english: /\bbackup codes?\b/i,
    word: /备用代码/,
    dropped: /备用码/,
  },
  {
    language: "zh-TW",
    thing: "Backup codes",
    english: /\bbackup codes?\b/i,
    word: /備用代碼/,
    dropped: /備用碼/,
  },
  {
    // Runner, declined as its other strings decline it: Runner-а, Runner-ы.
    language: "ru",
    thing: "Runners",
    english: /\brunners?\b/i,
    except: NOT_THE_RUNNER,
    word: /Runner/,
    // The AI agent is a thing of its own, named as the Dashboard names it.
    dropped: /(?<!ИИ-)агент(?![а-яё]*\s+ИИ)|раннер/i,
    docsEnglish: /\bRunners?\b/,
  },
  {
    language: "zh-TW",
    thing: "Runners",
    english: /\brunners?\b/i,
    except: NOT_THE_RUNNER,
    word: /Runner/,
    // The AI agent (AI 代理) is a thing of its own, named as the Dashboard names it.
    dropped: /(?<!AI )代理|執行器/,
    docsEnglish: /\bRunners?\b/,
  },
  // The other languages' Runner, whose old name was "runbook agent" (#22161).
  ...RUNNER_RULES,
  /*
   * A node or a host that stopped reporting is Offline, and a cluster or an
   * agent whose connection dropped is Disconnected: two states the Proxmox
   * pages draw side by side. Norwegian said both Frakoblet; Offline is now
   * offline, as Online is Online, and Frakoblet stays Disconnected's (#8767).
   */
  {
    language: "no",
    thing: "Offline",
    english: /\boffline\b/i,
    except: /disconnect|not connected/i,
    word: /offline/i,
    dropped: /frakobl/i,
  },
  // Arabic said غير متصل for all three: Offline keeps it (#8767).
  {
    language: "ar",
    thing: "Disconnected",
    english: /disconnect/i,
    except: /\boffline\b|not connected/i,
    word: /منقطع/,
    dropped: /غير متصل/,
  },
  {
    language: "ar",
    thing: "Not connected",
    english: /not connected/i,
    except: /\boffline\b|disconnect/i,
    word: /غير مرتبط/,
    dropped: /غير متصل/,
  },
  /*
   * Italian spelled the abbreviation two ways: IA, as its AI key and the
   * AI agent's pages do, and AI (Agente AI di OneUptime). It says IA. Names
   * stay as written: the product's, OneUptime AI and AI SRE, and Ask AI and
   * the AI Agent, which every language's docs name in English; other
   * products' (Vertex AI, Vercel AI SDK, Azure AI Inference, Azure's AI
   * Search, Zoom AI Companion, JetBrains AI, Mistral AI) and code's
   * (Microsoft.Extensions.AI); and the permissions', which every language
   * keeps in English (Edit AI Rule, Read AI Agent Task, the Service AI Note
   * ones), as are the labels
   * the Italian Dashboard still draws in English (Generate with AI) and a
   * runbook's AI step, which its editor draws in English (#8768).
   */
  {
    language: "it",
    thing: "AI",
    english: /\bAI\b/,
    word: /\bIA\b/,
    dropped:
      /(?<!OneUptime |Vertex |Vercel |Azure |JetBrains |Mistral |Acme |Ask |with |\.)\bAI\b(?! (?:SDK|Companion|Inference|Agent|Rule|SRE|Search|Note))(?!\.\w)/,
    // A runbook's AI step and the workflow builder's AI section: their headings, their links, their table rows, the list of step types.
    docsExcept: /^#{1,6} AI$|^AI$|^\| AI \||kubectl,? (?:and|or) AI\b/,
  },
  /*
   * An alert, as the Dashboard says it in most strings (#8769): Simplified
   * Chinese 警报, not 告警; Swedish larm, not avisering, the word Swedish
   * says a notification with, so a text that names a notification too
   * keeps it.
   */
  {
    language: "zh-CN",
    thing: "Alerts",
    english: /\balert/i,
    word: /警报/,
    // 警告警报, a warning alert, holds 告警 across its two words.
    dropped: /(?<!警)告警/,
  },
  /*
   * German says an alert eine Warnung, as 2,000 of its strings and the docs
   * 3,500 times do; the noun der Alarm goes. The verb alarmieren and its
   * Alarmierung (paging) stay, and so does a real alarm the English names
   * (an optic's alarm threshold, the phone's alarm sound, a CloudWatch alarm).
   * A page to somebody on call is ein Alarm too, so a text about a phone's
   * critical alerts, which is how a page rings, keeps it.
   */
  {
    language: "de",
    thing: "Alerts",
    english: /\balerts?\b/i,
    except: /alertmanager|\balarm|\bcritical alerts?/i,
    word: /Warnung/,
    dropped: /\bAlarm(?!ier)/,
  },
  /*
   * A state, Up: aktiv, as German says an API, a port or an interface that
   * is up, beside Ausgefallen, its Down (#21832). The network map's key, a
   * device's page and a monitor's probes read "Up". What another program
   * prints stays as it prints it - Ceph's up and in, the Up docker ps lists
   * a container with, a map's PDF, which is written in English - and so
   * does a name: the alert template VM Not Backed Up, Docker's Compose Up.
   */
  {
    language: "de",
    thing: "Up",
    english: /\bUp\b(?!-)/,
    except:
      /\bOSDs? Up\b|\bUp(?:\/in| or down, in)\b|\blisted and Up\b|\b(?:Backed|Compose) Up\b|\(Up, Down or Unknown\)/,
    word: /\baktiv/i,
    dropped: /\bUp\b(?!-)/,
  },
  {
    language: "sv",
    thing: "Alerts",
    english: /\balert/i,
    except:
      /notif|notify|notified|remind|notice|announce|\bpush|critical alert/i,
    word: /\blarm/i,
    dropped: /\bavisering/i,
  },
  /*
   * Dutch says an alert een waarschuwing, as its Alerts menu
   * (Waarschuwingen), its Alert key and its other alert strings do. Melding
   * is its word for a notification (Meldingen), so a text that names a
   * notification too, or iOS's critical alerts (kritieke meldingen), keeps
   * it. The alert grouping strings of #13428 said meldingen (#13441).
   * Aanmelding (a sign-in), vermelding (an entry) and foutmelding (an error
   * message) are words of their own.
   */
  {
    language: "nl",
    thing: "Alerts",
    english: /\balerts?\b/i,
    except:
      /notif|notify|notified|remind|notice|announce|\bpush|critical alerts?/i,
    word: /waarschuwing/i,
    dropped: /\bmelding/i,
  },
  /*
   * Danish says an alert en advarsel, as its Alerts menu (Advarsler), its
   * Alert key and its other alert strings do; the noun alarm goes, which
   * the alert grouping strings of #13428 said (#13441). The verb alarmere
   * (alarmerer, alarmér) and its alarmering (alerting) stay, and so does a
   * real alarm the English names (the phone's alarm sound, a CloudWatch
   * alarm), and a page, in a text about a phone's critical alerts.
   */
  {
    language: "da",
    thing: "Alerts",
    english: /\balerts?\b/i,
    except: /alertmanager|\balarm|\bcritical alerts?/i,
    word: /advars(?:el|l)/i,
    dropped: /\balarm(?!ér|er(?:e|er|ede|et|es)\b|ering)/i,
  },
  {
    /*
     * Its Broker health section, its broker metrics and its docs say
     * بروکر; the Queues pages' broker column and picker said کارگزار, so
     * one setup guide named the broker both ways (#8799).
     */
    language: "fa",
    thing: "Brokers",
    english: /\bbrokers?\b/i,
    word: /بروکر/,
    dropped: /کارگزار/,
  },
  /*
   * The docs suites hold a page's bold labels to its Dashboard's words, but
   * the same names still read otherwise in headings and prose (#8812).
   * Persian names the control plane صفحه کنترل, as its Dashboard's Control
   * Plane and Control plane do: the Kubernetes and OpenStack pages and
   * cards, and the control plane they read. (Code such as
   * control-plane-targets.py and OpenStackControlPlane is no word.)
   */
  {
    language: "fa",
    thing: "Control Plane",
    english: /\bcontrol[ -]plane/i,
    word: /صفحه کنترل/,
    dropped: /\bcontrol[ -]plane/i,
  },
  /*
   * A database's engine metrics: Danish calls an engine Motor, so they are
   * motormetrikker, not engine-metrikker; Dutch keeps Engine and says
   * Metrieken, so engine-metrieken, not enginemetrics, enginemetrieken or
   * engine-metrics. A monitor template's name, Engine Metrics Stopped,
   * reads as every language writes it, in bold, which the docs suites hold
   * to the template (#8812).
   */
  {
    language: "da",
    thing: "Engine metrics",
    english: /\bengine metrics?\b/i,
    word: /motormetrik/i,
    dropped: /\bengine[ -]?metri/i,
  },
  {
    language: "nl",
    thing: "Engine metrics",
    english: /\bengine metrics?\b/i,
    word: /engine-metrie[kc]/i,
    dropped: /\bengine ?metri|\bengine-metrics/i,
  },
  /*
   * An ingestion key: the Ingestion Keys page's title, its Create button and
   * every sentence about one say the same word, the one the page's title and
   * the docs say (#8806). Swedish titled the card Intagningsnycklar over a
   * Skapa ingestion-nyckel button, Danish Indtagelsesnøgler over Opret
   * ingestion-nøgle, Italian Chiavi di acquisizione over Crea chiave di
   * ingestione. The seven other languages said one word already
   * (INGESTION_KEY_WORDS).
   */
  {
    language: "da",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /indtagelsesnøgl/i,
    dropped:
      /ingestion-?nøgl|ingestionsnøgl|indlæsningsnøgl|nøgle til telemetri-indtagelse/i,
  },
  {
    language: "de",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /Ingestion-Schlüssel/i,
    dropped: /Aufnahme-?schlüssel|Erfassungs-?schlüssel|Ingestion-?Key/i,
  },
  {
    language: "hi",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /इंजेशन/,
    dropped: /इन्जेशन|इनजेशन/,
  },
  {
    language: "it",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /chiav[ei] di acquisizione/i,
    dropped: /chiav[ei] di ingestione/i,
  },
  {
    language: "ja",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /取り込みキー/,
    dropped: /インジェス(?:ト|ション)キー/,
  },
  {
    language: "nl",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /ingestiesleutel/i,
    dropped: /inname-?sleutel|opnamesleutel/i,
  },
  {
    language: "no",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /inntaksnøk/i,
    dropped:
      /ingestion-?nøk|innhentingsnøk|innsamlingsnøk|nøkkel for telemetri-inntak/i,
  },
  {
    language: "ru",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /ключ\p{L}* приёма/iu,
    dropped: /приема/i,
  },
  {
    language: "sv",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /intagningsnyck/i,
    dropped:
      /ingestion-?nyck|inmatningsnyck|intagsnyck|nyckel för telemetriinmatning|telemetrinyckel för inmatning/i,
  },
  {
    language: "zh-CN",
    thing: "Ingestion Keys",
    english: INGESTION_KEY,
    word: /摄取密钥/,
    dropped: /引入密钥|采集密钥/,
  },
  /*
   * Hindi spells an event इवेंट, as its Event and Events keys, its glossary,
   * 1,059 Dashboard strings and its docs do. 18 strings (Event Labels,
   * Event Title, the trace's event attributes ...) and a few docs lines
   * spelled it ईवेंट (#8824).
   */
  {
    language: "hi",
    thing: "Events",
    english: /\bevents?\b/i,
    word: /इवेंट/,
    dropped: /ईवेंट/,
  },
  ...DISCARD_RULES,
  /*
   * Declaring an incident opens it for everybody to see. Dutch says melden,
   * as its Declare Incident button does; 13 strings and 41 docs lines said
   * verklaren, to explain, so a pill read "explained". Code that declares a
   * resource is declareren, a word of its own (#22195).
   */
  {
    language: "nl",
    thing: "Declare",
    english: /\bdeclar(?:e|es|ed|ing|ation)\b/i,
    word: /meld/i,
    dropped: /verkla(?:ar|ren|rt)/i,
  },
  /*
   * Simplified Chinese says 声明, as its Declare Incident button and 141
   * strings do, not 宣布 or 宣告, to announce, which an announcement of a
   * status page keeps (#22195).
   */
  {
    language: "zh-CN",
    thing: "Declare",
    english: /\bdeclar(?:e|es|ed|ing|ation)\b/i,
    except: /\bannounc/i,
    word: /声明/,
    dropped: /宣布|宣告/,
  },
  /*
   * Hindi says an owner स्वामी, as its Owners pages and 535 strings do;
   * 276 strings and 480 docs lines said मालिक, or ओनर in Latin's sound.
   * मालिकाना (proprietary) and Android's device owner, डिवाइस ओनर, are
   * words of their own (#22195).
   */
  {
    language: "hi",
    thing: "Owners",
    english: /\bowner(?:s|ship)?\b/i,
    word: /स्वामी|स्वामित्व/,
    dropped: /मालिक(?!ाना)|(?<!डिवाइस )ओनर/,
  },
  /*
   * A private note, as the button that adds one names it: the timeline, its
   * form and its settings said it another way (#22195). An internal note,
   * which the docs explain it with, keeps its own word.
   */
  {
    language: "zh-CN",
    thing: "Private Notes",
    english: /\bprivate notes?\b/i,
    word: /私密备注/,
    dropped: /私有备注|私人备注|私[密有人]注释/,
  },
  {
    language: "zh-TW",
    thing: "Private Notes",
    english: /\bprivate notes?\b/i,
    word: /私人備註/,
    dropped: /私人註記|私[密有]備註/,
  },
  {
    language: "ru",
    thing: "Private Notes",
    english: /\bprivate notes?\b/i,
    word: /приватн\p{L}* заметк/iu,
    dropped: /(?<!\p{L})(?:личн|закрыт|частн)\p{L}* замет/iu,
  },
  ...ON_CALL_SCHEDULE_RULES,
  /*
   * Hindi says every schedule शेड्यूल, as its docs' sentences and its other
   * schedules do; the on-call pages were named अनुसूची, a list. अनुसूचित
   * (scheduled, as maintenance is) is a word of its own (#22195).
   */
  {
    language: "hi",
    thing: "Schedules",
    english: /\bschedules?\b/i,
    word: /शेड्यूल/,
    dropped: /अनुसूच(?:ी|ि(?!त))/,
  },
  /*
   * Traditional Chinese says on call 待命, as the menu, the On-Call pages and
   * 990 strings do; 65 strings and 116 docs lines said 值班, on duty, which
   * is Simplified Chinese's word for it.
   */
  {
    language: "zh-TW",
    thing: "On-Call",
    english: /\bon[- ]call\b/i,
    word: /待命/,
    dropped: /值班/,
  },
  /*
   * A Dutch on-call policy is bereikbaarheidsbeleid, as its page's title and
   * 370 strings say; the others said bereikbaarheidsdienstbeleid,
   * oproepdienstbeleid, piketbeleid and dienstbeleid.
   */
  {
    language: "nl",
    thing: "On-Call Policies",
    english: /\bon-call polic(?:y|ies)\b/i,
    word: /bereikbaarheidsbeleid/i,
    dropped: /dienst(?:rooster)?beleid|piketbeleid/i,
  },
];

const CODE_SPAN: RegExp = /`[^`\n]+`/g;

/*
 * What a guide's words quote rather than say: code, a link (its text is the
 * title of the page it opens), a quote, an address and a placeholder - as
 * the docs check reads a docs line (OneWordInSentencesPerThing). Its bold
 * runs are its words: a Dashboard word among them is held to the locale by
 * the guide's own test.
 */
const QUOTED: RegExp =
  /`[^`]*`|\[[^\]]*\]\([^)]*\)|«[^»]*»|“[^”]*”|„[^“”]*[“”]|「[^」]*」|『[^』]*』|"[^"]*"|https?:\/\/\S+|\{\{[^}]*\}\}/g;

/*
 * The rules of `language` a piece of a guide in the Dashboard breaks (a
 * setup guide's step, a line of the Data Observability documentation): its
 * English names the thing (in its words, not its code) and its words still
 * say the word the language dropped for it. A bold run that is the locale's
 * word for something the Dashboard draws (`localeWords`) names that thing,
 * as the locale words it - the Device Registry is Italian's Registro dei
 * dispositivi - and is held to the locale by its own check.
 */
export function droppedWordsIn(
  english: string,
  translated: string,
  language: string,
  localeWords: ReadonlySet<string>,
): Array<SentenceRule> {
  const named: string = english.replace(CODE_SPAN, " ");
  const said: string = translated
    .replace(/\*\*([^*]+)\*\*/g, (run: string, words: string): string => {
      return localeWords.has(words) ? " " : run;
    })
    .replace(QUOTED, " ");

  return ONE_WORD_RULES.filter((rule: SentenceRule): boolean => {
    return (
      rule.language === language &&
      rule.english.test(named) &&
      !(rule.except && rule.except.test(named)) &&
      rule.dropped.test(said)
    );
  });
}

/*
 * Each language's word for an ingestion key, in all 17: every Dashboard and
 * Admin Dashboard string whose English names an ingestion key says it
 * (OneWordInSentencesPerThing).
 */
export const INGESTION_KEY_WORDS: Readonly<Record<string, RegExp>> = {
  ar: /استيعاب/,
  da: /indtagelsesnøgl/i,
  de: /Ingestion-Schlüssel/i,
  es: /claves? de ingesta/i,
  fa: /کلید(?:های)? دریافت/,
  fr: /clés? d['’]ingestion/i,
  hi: /इंजेशन/,
  it: /chiav[ei] di acquisizione/i,
  ja: /取り込みキー/,
  ko: /수집 키/,
  nl: /ingestiesleutel/i,
  no: /inntaksnøk/i,
  pt: /chaves? de ingestão/i,
  ru: /ключ\p{L}* приёма/iu,
  sv: /intagningsnyck/i,
  "zh-CN": /摄取密钥/,
  "zh-TW": /擷取金鑰/,
};

/*
 * ONE WORD FOR A THING ACROSS A FEATURE, WHERE A LANGUAGE NEEDS TWO (#11569).
 *
 * A word can name two things in a language and be right for each: French
 * says "balise" for an HTML tag (a session replay's script tag) and for a
 * Microsoft Teams tag, as Microsoft's own French does, and "étiquette" for
 * a cloud's tag. So these are not rules that a word is never said. They are
 * rules that a feature (the Dashboard's Components/<X> and Pages/<X>, read
 * as one) names its thing with one word: the Required Tags card titled its
 * tags "Étiquettes obligatoires" and named its Tag Key field "Clé de
 * balise", because the Tag Key key was the Schedules' and Cost Groups'
 * too, which said "balise" - in French, Danish ("tags" and "Mærkenøgle")
 * and Persian ("تگ" and "کلید برچسب"). Cloud's own word is the one the rest
 * of its pages say: étiquette, tag, تگ (OneWordForAThingPerFeature). The AI
 * agent setup's Tag row said the bare "Tag" key's word ("Balise", "Mærke",
 * "Marca", 標籤) beside its own "Only change resources tagged ...", and
 * Chinese said 标签 / 標籤 for a cloud's tags and a page's beside its
 * "Tags", 标记 / 標記, as the rest of Cloud does.
 *
 * The English that names the thing is held, past English that names
 * another thing the word is right for, or names the thing beside one (a
 * text that names a tag and a label keeps the other word for the label:
 * Persian's label is برچسب).
 */
export interface FeatureWordRule {
  language: string;
  thing: string;
  english: RegExp;
  except: RegExp;
  // The language's word for the thing.
  word: RegExp;
  // Its word for something else, which a feature never says for the thing too.
  other: RegExp;
}

// English that names a tag: a cloud's, or the key=value tags a page sets.
export const NAMES_A_TAG: RegExp = /\btag(?:s|ged|ging)?\b/i;

/*
 * English that names a tag of something else, or names a label too: an
 * HTML tag (the session replay's script tag), a Microsoft Teams tag, a
 * Docker image's tag, a warehouse query's tag, tagging telemetry or devices
 * with attributes or labels. The bare "Tag" and "Tags" keys are held, as a
 * feature draws them. The cost group rule editor names its tag field with
 * the bare "Tag" ("Balise", "Mærke"), beside its Label field, and its
 * condition ("Tag {{key}}") and its "choose the tag's key" say the field's
 * word, until #11169 gives a cost tag a key of its own there: the field is
 * left out where it is drawn (OneWordForAThingPerFeature), its sentences
 * here.
 */
export const NOT_A_TAG_OF_ITS_OWN: RegExp =
  /script tag|\bthe tag (?:above|is the same)|paste the (?:tag|snippet)|install is broken|teams tags?|\btag's members|connect (?:a |another )?(?:microsoft teams )?tag|\bin the tag\b|\ba tag (?:holds|can only)|manage tags|team's tag|load the tags|^no tags yet$|image tag|\blabels?\b|tags logs|collector that tags|bulk-add by tag|tag matching|^tag (?:database|p1|public|bullmq|functions|the|this|your)\b|tagged with|tagging by|, tagged\b|warehouses run|fix and tag|^tag \{\{key\}\}$|choose the tag's key/i;

export const FEATURE_WORD_RULES: ReadonlyArray<FeatureWordRule> = [
  {
    language: "fr",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /étiquet/i,
    other: /balis/i,
  },
  {
    language: "da",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /\btag/i,
    other: /mærke/i,
  },
  {
    language: "fa",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /تگ/,
    other: /برچسب/,
  },
  {
    language: "pt",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /\btags?\b/i,
    other: /\bmarcas?\b/i,
  },
  {
    language: "zh-CN",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /标记/,
    other: /标签/,
  },
  {
    language: "zh-TW",
    thing: "Tags",
    english: NAMES_A_TAG,
    except: NOT_A_TAG_OF_ITS_OWN,
    word: /標記/,
    other: /標籤/,
  },
];

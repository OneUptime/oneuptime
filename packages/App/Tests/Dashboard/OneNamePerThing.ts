import { HtmlMarkupReplacer, replaceHtmlMarkup } from "Common/Types/HtmlMarkup";

/*
 * EACH LANGUAGE'S ONE NAME FOR A THING IT ONCE NAMED TWO OR THREE WAYS
 * (#8029, #8030, #8031, #22254).
 *
 * A thing's name is the one its language's side menu, Products menu and page
 * titles say. The languages here said another word beside it in counts,
 * sentences and buttons, so a French reader picked "Flux de travail" in the
 * menu and read "workflow" on the page it opened:
 *
 *   - French, Italian and Danish said "workflow" under a list called "Flux
 *     de travail", "Flussi di lavoro" and "Arbejdsgange" (#8030);
 *   - Simplified Chinese said 监控项 and 监控器 beside its 监视器 list,
 *     Traditional Chinese 監視器 and 監控器 beside 監測器, and Swedish
 *     "övervakare" beside "Monitorer" (#8031);
 *   - Russian said "статус-страница" and "страница состояния" beside
 *     "страница статуса", and "дашборд" beside its "Панели" list; Hindi
 *     "स्टेटस पेज" beside "स्थिति पृष्ठ", and spelled a metric "मीट्रिक" beside
 *     "मेट्रिक"; Traditional Chinese wrote its maintenance "排程維護" beside
 *     the menu's "排定維護", and Norwegian counted "metrikker" under a list
 *     called "Målinger" (#8029);
 *   - Korean called a network device 디바이스 in most strings and 장치 in
 *     300; Dutch wrote "monitors" in 200 strings under a list called
 *     "Monitoren", and named the pages of a network's links
 *     "Locatiekoppelingen", "Apparaatkoppelingen" and "Koppelingsregels"
 *     over sentences saying "link" (#22254).
 *
 * The guard (OneNamePerThingGuard) reads every string of every app's locale
 * file for these languages, and the translated docs pages of the languages
 * whose docs say the one name too, with these patterns:
 *
 *   - word: the one name, which the menu's title says;
 *   - others: the words the language no longer says for it.
 *
 * A text whose "other" word names something else is listed with why
 * (keptKeys, by its English key; keptPhrases, a phrase taken out of a text
 * before it is read): another product's workflow keeps that product's word.
 */

export interface KeptPhrase {
  phrase: RegExp;
  why: string;
}

export interface OneName {
  // The thing's name in the Products menu, as PRODUCT_TITLES says it.
  title: string;
  // The language's one word for the thing, which its menu says.
  word: RegExp;
  // The words the language no longer says for it.
  others: RegExp;
  /*
   * A dropped word is the English word too ("monitors" in Dutch). A string
   * that is still its English copy says it in English, and is left to the
   * i18n ratchet.
   */
  othersAreEnglish?: boolean;
  // English keys whose other word names something else, each with why.
  keptKeys?: Readonly<Record<string, string>>;
  // Phrases whose other word names something else, taken out first.
  keptPhrases?: ReadonlyArray<KeptPhrase>;
}

/*
 * Swedish "övervakar" followed by a letter is the noun: övervakare,
 * övervakaren, övervakarna, övervakarstatus. Followed by anything else it is
 * the verb (Monitorn övervakar tjänsten), which stays.
 */
const SWEDISH_NOUN_FOR_A_WATCHER: RegExp = /övervakar(?=\p{L})/iu;

/*
 * The words Norwegian dropped for an on-call or incoming call policy: a
 * vakt(tjeneste)retningslinje in any form, a retningslinje for vakttjeneste
 * or for innkommende anrop, and an (innkommende) anropsretningslinje. A
 * retningslinje on its own is read by NORWEGIAN_RETNINGSLINJE_KEPT's check
 * (OneNamePerThingGuard), since Norwegian keeps the word for a guideline.
 */
export const NORWEGIAN_ON_CALL_POLICY_DROPPED: RegExp =
  /vakt(?:tjeneste-?|ordning-)?retningslinj|retningslinj\p{L}* for (?:vakttjeneste|innkommende anrop)|anropsretningslinj/iu;

/*
 * Every policy a product has is a "policy" in Norwegian, as the Dashboard
 * draws it: a vaktpolicy, a varslingspolicy, an avspillingspolicy (Session
 * Replay's), an omstartspolicy and a nettverkspolicy (Kubernetes'), a
 * page's Content Security Policy (#8527, #8562). "Retningslinje" is a
 * guideline, and is kept only where one is meant, with why: the texts below
 * are taken out of a string or a docs block before it is read for the word.
 */
export const NORWEGIAN_RETNINGSLINJE_KEPT: {
  keys: Readonly<Record<string, string>>;
  phrases: ReadonlyArray<KeptPhrase>;
} = {
  keys: {
    "Accepted Policies":
      "the legal terms a Vercel Marketplace customer accepted when installing OneUptime, which Norwegian calls retningslinjer: not a product's policy",
  },
  phrases: [
    {
      phrase: /retningslinjene deres og lokal lov/u,
      why: "a company's own guidelines (its legal and HR rules) for keeping people's AI chats: not a product's policy",
    },
    {
      phrase: /Twilios SMS-retningslinjer/u,
      why: "Twilio's own guidelines for SMS senders, which Twilio's Norwegian pages call so",
    },
  ],
};

// The word Norwegian keeps for a guideline only, in any form.
export const NORWEGIAN_RETNINGSLINJE: RegExp = /retningslinj/iu;

// Several keys kept for one reason.
function keptForOneReason(
  keys: ReadonlyArray<string>,
  why: string,
): Readonly<Record<string, string>> {
  return Object.fromEntries(
    keys.map((key: string): [string, string] => {
      return [key, why];
    }),
  );
}

/*
 * Data Observability's sentences about a BI tool's own dashboards
 * (Metabase, Superset, Tableau, Looker, Power BI) and the tables they read.
 */
const BI_TOOLS_DASHBOARDS: ReadonlyArray<string> = [
  "A BI tool whose dashboards, and the tables behind them, Data Observability reads, so a table's alerts list the dashboards built on it.",
  "A dashboard of a connected BI tool, with the watched tables its charts query.",
  "BI Dashboard",
  "BI Dashboards",
  "Dashboards Built On It",
  "Every dashboard of the BI tools above, with the watched tables its charts query - and, for Power BI, how often it is viewed and when its data last refreshed.",
  "JSON with what may read its dashboards: an API key, a user, a token or a service principal, as the tool asks. Encrypted, and never shown again.",
  "Metabase, Superset, Tableau, Looker and Power BI dashboards, and Hightouch and Census syncs, read every hour, so a table's alerts list what is built on it.",
  "No data product yet. Create one for the tables a dashboard or report reads, with when their data must land: its consumers then see if it is fresh.",
  "Read its dashboards every hour.",
];

/*
 * Other products' workflows, which the docs name by that product's own
 * word: New Relic's (its alert routing, which New Relic names Workflows in
 * every language it has) and Jira's (an issue type's statuses and
 * transitions).
 */
const ANOTHER_PRODUCTS_WORKFLOW: string =
  "another product's own workflow - New Relic's alert routing, a Jira issue's statuses and transitions - which that product names so: not a OneUptime workflow";

const PAGERDUTY_INCIDENT_WORKFLOWS: string =
  "PagerDuty's Incident Workflows, a PagerDuty feature named so in the list of what does not move to OneUptime";

const TEAMS_WORKFLOWS: string =
  "Microsoft Teams' Workflows app, which makes an incoming webhook URL: Microsoft's name for it";

/*
 * The Admin Dashboard's Microsoft Teams alert destination (#12789): the URL
 * it posts to is a Teams channel's incoming webhook, or one Teams' Workflows
 * app makes. Its strings are not translated yet, so they say Microsoft's word
 * in English; translated, they say it as "Workflows de Teams" does.
 */
const TEAMS_WORKFLOW_URL_KEYS: ReadonlyArray<string> = [
  "The channel's incoming webhook, or the URL of a workflow that posts to it.",
  "Enter a Microsoft Teams incoming webhook or workflow URL.",
];

const WORKFLOW_STEPS_MESSAGE: string =
  "the run log's own message, which the product writes in English and the page quotes as written";

const RUSSIAN_BI_DASHBOARDS: string =
  "A BI tool's own dashboard, which Russian BI users call a дашборд: set apart from OneUptime's Панели, as another product's workflow keeps its name";

export const ONE_NAME: Readonly<Record<string, ReadonlyArray<OneName>>> = {
  fr: [
    {
      title: "Workflows",
      word: /flux de travail/i,
      others: /workflow/i,
      keptKeys: keptForOneReason(TEAMS_WORKFLOW_URL_KEYS, TEAMS_WORKFLOWS),
      keptPhrases: [
        {
          phrase: /workflows?\s+(?:New Relic|dans New Relic|Jira)/i,
          why: ANOTHER_PRODUCTS_WORKFLOW,
        },
        { phrase: /Incident Workflows/, why: PAGERDUTY_INCIDENT_WORKFLOWS },
        { phrase: /Workflows de Teams/, why: TEAMS_WORKFLOWS },
        {
          phrase: /Workflow steps can do only what/,
          why: WORKFLOW_STEPS_MESSAGE,
        },
      ],
    },
  ],
  it: [
    {
      title: "Workflows",
      word: /fluss[oi] di lavoro/i,
      others: /workflow/i,
      keptKeys: keptForOneReason(TEAMS_WORKFLOW_URL_KEYS, TEAMS_WORKFLOWS),
      keptPhrases: [
        {
          phrase: /workflows?\s+(?:New Relic|in New Relic|di New Relic|Jira)/i,
          why: ANOTHER_PRODUCTS_WORKFLOW,
        },
        { phrase: /Incident Workflows/, why: PAGERDUTY_INCIDENT_WORKFLOWS },
        { phrase: /Workflows di Teams/, why: TEAMS_WORKFLOWS },
        {
          phrase: /Workflow steps can do only what/,
          why: WORKFLOW_STEPS_MESSAGE,
        },
      ],
    },
    /*
     * An on-call policy is a "policy di reperibilità", as the On-Call
     * menu (Reperibilità) and its Policy di reperibilità list say it; 48
     * Dashboard strings said "criterio di reperibilità" (#8435).
     */
    {
      title: "On-Call",
      word: /reperibilità/i,
      others: /criteri[oi] di reperibilità/i,
    },
  ],
  /*
   * "Plantão" is the On-Call menu's name, so a menu's path keeps its
   * capital ("Plantão > Prontidão"), and so does a label in Title Case
   * ("Minhas Políticas de Plantão"); in the middle of a name in sentence
   * case it is a common noun: "ID da política de plantão", as "Políticas
   * de plantão" says it (#8435). The Incidents and Alerts menus' On-Call
   * Rules are "Regras de plantão", which 28 docs lines wrote "Regras de
   * Plantão", where no Title Case word comes first (#8565).
   */
  pt: [
    {
      title: "On-Call",
      word: /plantão/i,
      others:
        /(?:^|\s)\p{Ll}\S* d[eoa] Plantão|(?<!\p{Lu}\p{Ll}*\s)Regras de Plantão/u,
    },
  ],
  da: [
    {
      title: "Workflows",
      word: /arbejdsgang/i,
      others: /workflow/i,
      keptKeys: keptForOneReason(TEAMS_WORKFLOW_URL_KEYS, TEAMS_WORKFLOWS),
      keptPhrases: [
        {
          // Jira's own word in Danish is arbejdsgang, as Atlassian's Danish screens say it.
          phrase: /New Relic-workflow\p{L}*|workflow\p{L}* i New Relic/iu,
          why: ANOTHER_PRODUCTS_WORKFLOW,
        },
        { phrase: /Incident Workflows/, why: PAGERDUTY_INCIDENT_WORKFLOWS },
        { phrase: /Teams Workflows|Teams-workflow/, why: TEAMS_WORKFLOWS },
        {
          phrase: /CI-workflows/,
          why: "a CI system's own workflows (GitHub Actions and the like), which a repository says how it is built and tested in: not OneUptime workflows",
        },
        {
          phrase: /Workflow steps can do only what/,
          why: WORKFLOW_STEPS_MESSAGE,
        },
      ],
    },
  ],
  sv: [
    {
      title: "Monitors",
      word: /monitor/i,
      others: SWEDISH_NOUN_FOR_A_WATCHER,
    },
  ],
  "zh-CN": [
    {
      title: "Monitors",
      word: /监视器/,
      others: /监控项|监控器/,
      keptPhrases: [
        {
          phrase: /^\s*\| 监控项 \||监控项原型/,
          why: "Zabbix's own words for an item and an item prototype, in the network device page's table of what a Zabbix user knows each thing as",
        },
      ],
    },
  ],
  "zh-TW": [
    {
      title: "Monitors",
      word: /監測器/,
      others: /監視器|監控器/,
    },
    {
      title: "Scheduled Maintenance",
      word: /排定維護/,
      others: /排程維護/,
    },
    /*
     * An on-call policy is a 待命策略, as the On-Call menu and every
     * Dashboard sentence say it; seven docs pages said 待命政策 (#8527).
     */
    {
      title: "On-Call",
      word: /待命/,
      others: /待命政策/,
    },
  ],
  ru: [
    {
      title: "Status Pages",
      word: /страниц\S* статуса/i,
      others: /статус-страниц|страниц\S* состояния/i,
    },
    {
      title: "Dashboards",
      word: /панел/i,
      others: /дашборд/i,
      keptKeys: keptForOneReason(BI_TOOLS_DASHBOARDS, RUSSIAN_BI_DASHBOARDS),
      keptPhrases: [
        // The docs call a BI tool's own dashboard a BI-дашборд, as the BI Dashboards section does.
        { phrase: /BI-дашборд\p{L}*/iu, why: RUSSIAN_BI_DASHBOARDS },
        { phrase: /дашборд\p{L}* Power BI/iu, why: RUSSIAN_BI_DASHBOARDS },
      ],
    },
  ],
  hi: [
    {
      title: "Status Pages",
      word: /स्थिति पृष्ठ/,
      others: /स्टेटस पेज/,
    },
    {
      title: "Metrics",
      word: /मेट्रिक/,
      others: /मीट्रिक/,
    },
  ],
  /*
   * An on-call policy is a سیاست آنکال, as the On-Call menu (آنکال) and the
   * Dashboard's sentences say it; sixteen docs pages said سیاست کشیک (#8527).
   */
  fa: [
    {
      title: "On-Call",
      word: /آنکال/,
      others: /سیاست(?:‌های)? کشیک/,
    },
  ],
  // A person's own phone or computer is 기기, a third thing (#22254).
  ko: [
    {
      title: "Network",
      word: /네트워크/,
      others: /장치/,
      keptPhrases: [
        {
          phrase: /전원 공급 장치/,
          why: "a power supply: a part inside a device, which Korean names so",
        },
        {
          phrase: /부하 분산 장치/,
          why: "a load balancer, named beside a reverse proxy: not a device on the Network pages",
        },
        {
          phrase: /보호 장치|안전장치/,
          why: "a safeguard: a measure, not a device",
        },
      ],
    },
  ],
  nl: [
    {
      title: "Monitors",
      word: /monitoren/i,
      // Not in PROBE_ALLOW_PRIVATE_NETWORK_MONITORS, an environment variable.
      others: /(?<!_)monitors\b/i,
      othersAreEnglish: true,
      keptPhrases: [
        {
          phrase: /ServiceMonitors/,
          why: "the Prometheus Operator's own name for its resource",
        },
        {
          phrase: /Auto-Add Monitors With Labels/,
          why: "a setting SLOs had in earlier versions, by the English name it had",
        },
        {
          phrase: /You do not have permission to create monitors/,
          why: "what the API answers, in English, quoted in the title of the Terraform page's advice on it",
        },
      ],
    },
    /*
     * Two sites, two devices and two storage arrays have a link between
     * them. A koppeling is a connection to a cloud account or a chat tool,
     * and what ties two records to each other (Koppelen, Ontkoppelen), and a
     * verbinding a connection of any kind (a port's, a WAN line's), so only
     * their compounds are held here; the guard reads koppeling on its own
     * beside its English (#22254).
     */
    {
      title: "Network",
      word: /netwerk/i,
      others:
        /(?:locatie|apparaat|replica)koppeling|(?:locatie|replica)verbinding|koppelingsregel/i,
    },
  ],
  no: [
    {
      title: "Metrics",
      word: /måling/i,
      others: /metrikk/i,
    },
    /*
     * An on-call policy is a vaktpolicy, and an incoming call policy a
     * policy for innkommende anrop: "policy" is the Norwegian Dashboard's
     * word for every policy it has (varslingspolicy, feilbudsjettpolicy,
     * avspillingspolicy), and a new project's first policy is named
     * "Standard vaktpolicy". The list, the menu and about a hundred
     * sentences said vaktretningslinje, vakttjenesteretningslinje or
     * retningslinje for vakttjeneste beside it (#8527; #8435 had settled on
     * the list's word, and #8527 moved the list and #8435's names to the
     * one policy's). Both nouns are common gender (en retningslinje, en
     * policy), so en, den, denne and dens stayed as they were.
     */
    {
      title: "On-Call",
      word: /vakt/i,
      others: NORWEGIAN_ON_CALL_POLICY_DROPPED,
    },
    /*
     * A network alert policy is a varslingspolicy, as a dozen Network
     * sentences say it; the Network menu's Alert Policies page and its docs
     * said Varslingsretningslinjer (#8562).
     */
    {
      title: "Network",
      word: /nettverk/i,
      others: /varslingsretningslinj/i,
    },
    /*
     * Session Replay's policy is an avspillingspolicy, as its page (Replay
     * Policy) is titled; the Session Replay docs said retningslinje some 60
     * times, and avspillingsretningslinje (#8562).
     */
    {
      title: "Real User Monitoring",
      word: /reelle brukere/i,
      others: /avspillingsretningslinj|applikasjonens retningslinj/i,
    },
  ],
};

/*
 * What a text says in words: a placeholder's name, code (a `code span`, or
 * <code> in the API reference), a tag and an address are not words a reader
 * reads as a name ({{workflowName}}, {queueName}, `workflow.yml`,
 * <code>Workflow</code>, https://.../workflows).
 *
 * The tags go last, each a space, through the shared walk
 * (replaceHtmlMarkup), which reads a "<" as a browser does: "(< slower,
 * > faster)" is words. An address goes whole first, a <placeholder> in it
 * too, and ends at a quote, as one in a tag's attribute does, so it never
 * runs on into the words of its link.
 */
const NOT_WORDS: RegExp =
  /\{\{[^{}]*\}\}|\{[A-Za-z_][\w.]*\}|`[^`]*`|<code>[\s\S]*?<\/code>|\]\([^)]*\)|https?:\/\/[^\s"]+/g;

const AS_A_SPACE: HtmlMarkupReplacer = (): string => {
  return " ";
};

export function wordsOf(text: string): string {
  return replaceHtmlMarkup(text.replace(NOT_WORDS, " "), AS_A_SPACE, {
    lessThanAsText: true,
  });
}

/*
 * The other word a text says for `name`, if any: null when the text says
 * none, or says it only inside a kept phrase.
 */
export function otherWordIn(name: OneName, text: string): string | null {
  let words: string = wordsOf(text);

  for (const kept of name.keptPhrases || []) {
    words = words.replace(
      new RegExp(kept.phrase.source, `${kept.phrase.flags.replace("g", "")}g`),
      " ",
    );
  }

  const match: RegExpExecArray | null = name.others.exec(words);

  return match ? match[0] : null;
}

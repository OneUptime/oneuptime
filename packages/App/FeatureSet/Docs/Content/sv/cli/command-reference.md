# Kommandoreferens

Varje kommando i CLI:n `oneuptime`, med dess argument, alternativ och standardvärden. Lägg till `--help` till vilket kommando som helst för att se samma sak i din terminal.

:::cards
- [Globala alternativ](#globala-alternativ): Alternativen som varje kommando tar.
- [Inloggning och kontexter](#inloggning-och-kontexter): login och context-kommandona.
- [Resurskommandon](#resurskommandon): Varje resurs operationer, fält och åtgärder.
- [Andra kommandon](#andra-kommandon): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version och help.
:::

## Kommandona

```mermaid title="Kommandona i CLI:n oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>och varje resurs"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Globala alternativ

| Alternativ | Vad det gör | Standard |
| --- | --- | --- |
| `--api-key <key>` | API-nyckeln för det här kommandot | `ONEUPTIME_API_KEY`, sedan kontextens nyckel |
| `--url <url>` | Adressen till ditt OneUptime för det här kommandot | `ONEUPTIME_URL`, sedan kontextens URL |
| `--context <name>` | Den sparade kontexten som används för det här kommandot | Den aktuella kontexten |
| `-o, --output <format>` | `json`, `table`, `wide` eller `yaml` | `table` i en terminal, `json` i en pipe |
| `--json` | Samma som `-o json` | |
| `-q, --quiet` | Skriver endast ut resurs-ID:n, ett per rad | |
| `--no-color` | Skriver ut utan färger | Färger, om inte `NO_COLOR` är satt |
| `-V, --version` | Skriver ut CLI:ns version | |
| `-h, --help` | Visar hjälpen för ett kommando | |

Alternativen står före eller efter kommandot: `oneuptime --context staging incident list` och `oneuptime incident list --context staging` gör samma sak.

Varje kommando tar `-o` och `--json`, så tabellerna nedan utelämnar dem. Ett kommando vars svar är en mening, till exempel `delete`, skriver ut meningen om inte `-o json` eller `--json` ber om JSON: se [Utdataformat](/docs/cli/output-formats#json).

## Inloggning och kontexter

### `oneuptime login`

Verifierar och sparar en API-nyckel och en adress som en kontext och gör den aktiv. Se [Logga in](/docs/cli/authentication#logga-in).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument eller alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `[api-key]` | Nej | En API-nyckel till ditt projekt (frågas efter om den utelämnas) | |
| `[instance-url]` | Nej | Adressen till ditt OneUptime, till exempel `https://oneuptime.com` | |
| `--context-name <name>` | Nej | Namnet som kontexten sparas under | `default` |
| `--api-key-stdin` | Nej | Läs API-nyckeln från standardinmatning | |
| `--skip-verify` | Nej | Spara inloggningsuppgifter utan att validera dem mot OneUptime | |

### `oneuptime context list`

Listar de sparade kontexterna; `*` markerar den aktuella. API-nycklar listas aldrig: JSON ger varje kontexts `name`, `apiUrl` och `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Gör en sparad kontext till den aktuella.

```bash
oneuptime context use <name>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<name>` | Ja | Namnet på en sparad kontext |

### `oneuptime context current`

Visar den aktuella kontextens namn och URL, och dess API-nyckel dold utom de fyra första och fyra sista tecknen.

```bash
oneuptime context current
```

### `oneuptime context delete`

Tar bort en sparad kontext. Var det den aktuella, blir den första kvarvarande kontexten aktuell.

```bash
oneuptime context delete <name>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<name>` | Ja | Namnet på en sparad kontext |

## Resurskommandon

`<resource>` är kommandot för en sorts post, från tabellen under [Resurser](#resurser), till exempel `incident` eller `monitor`. En resurs har de operationer som API:et tar för den, de flesta alla sju, och `oneuptime <resource> --help` listar dess egna. Se [Resursoperationer](/docs/cli/resource-operations) för exempel.

### `oneuptime <resource> list`

Listar poster, de nyaste först. Etiketter listas i stället efter namn, numrerade etiketter först (`2. Team` före `10. Owner`). Poster som du ordnar genom att dra dem, som incidenttillstånd, listas i den ordningen.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Alternativ | Vad det gör | Standard |
| --- | --- | --- |
| `--query <json>` | Ett filter, som JSON | Varje post som nyckeln får läsa |
| `--limit <n>` | Det högsta antalet poster att returnera, upp till 10 000 | `10` |
| `--skip <n>` | Hur många poster som hoppas över först | `0` |
| `--sort <json>` | Ordningen, som JSON: `{"<field>":"ASC"}` eller `{"<field>":"DESC"}` | De nyaste först |
| `--fields <names>` | Fälten som ska returneras, åtskilda av kommatecken; ett fält i en kopplad post efter en punkt, som i `currentIncidentState.name` | Varje fält som nyckeln får läsa |
| `--all` | Varje post som matchar, 100 åt gången, upp till 100 000, i stället för `--limit` och `--skip`. Bara poster: telemetri har ingen `--all` | |

### `oneuptime <resource> get`

Läser en post.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument eller alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID, ett UUID |
| `--fields <names>` | Nej | Fälten som ska returneras, åtskilda av kommatecken. Standard: varje fält som nyckeln får läsa |

### `oneuptime <resource> create`

Skapar en post och skriver ut den.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `--<field> <value>` | De fält som ett skapande måste ange | Ett fälts värde: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` listar dem. Bara poster |
| `--data <json>` | Nej | Posten som JSON |
| `--file <path>` | Nej | En JSON-fil med posten. Anges den tillsammans med `--data` används filen |

Flaggorna läggs ovanpå `--data` eller `--file`. Ett fält som nämner en person med användar-ID har även en flagga som nämner personen med e-postadress: `--user-email` bredvid `--user-id`.

### `oneuptime <resource> update`

Ändrar de fält du anger.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument eller alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--<field> <value>` | Nej | Ett fält som ska ändras: `oneuptime <resource> update --help` listar dem. Bara poster |
| `--data <json>` | Nej | De fält som ska ändras, som JSON |
| `--file <path>` | Nej | En JSON-fil med de fält som ska ändras. Anges den tillsammans med `--data` används filen |

### `oneuptime <resource> delete`

Tar bort en post. Ber om bekräftelse i en terminal och kräver `--force` eller `-y` i icke-interaktivt läge.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument eller alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--force` | Nej | Hoppa över bekräftelse (krävs i icke-interaktivt läge) |
| `-y, --yes` | Nej | Hoppa över bekräftelse (alias för `--force`) |
| `--workflows-run-as <value>` | Nej | Endast anpassade roller: vad arbetsflödena som körs som rollen ska köras som när den har tagits bort, `Default` eller `CustomRole`. En roll som arbetsflöden körs som tas bara bort med den |
| `--workflows-run-as-custom-role-id <id>` | Nej | Endast anpassade roller: med `--workflows-run-as CustomRole` den andra anpassade rollen de körs som |

### `oneuptime <resource> count`

Räknar poster och skriver ut talet.

```bash
oneuptime <resource> count [--query <json>]
```

| Alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `--query <json>` | Nej | Ett filter, som JSON. Utan filter varje post som nyckeln får läsa |

### `oneuptime <resource> count-by-group`

Räknar poster efter värdena i ett till tre fält och skriver ut en rad för varje värde med dess antal, de största först, upp till 1 000 rader.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `--group-by <fields>` | Ja | Ett till tre fält, åtskilda med kommatecken, till exempel `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` listar de fält som en resurs grupperas efter |
| `--query <json>` | Nej | Ett filter, som JSON. Utan filter varje post som nyckeln får läsa |

### `oneuptime <resource> fields`

Listar resursens fält: vad varje används till, dess typ, om ett skapande måste ange det, och den flagga som sätter det. Det läser dem från själva CLI:n, utan API-nyckel och utan begäran.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Flyttar en incident, ett larm eller en episod av något av dem till ditt projekts bekräftad-tillstånd, som knappen i instrumentpanelen gör. En post som redan är bekräftad, eller förbi det, lämnas som den är.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> resolve`

Flyttar en incident, ett larm eller en episod av något av dem till ditt projekts löst-tillstånd.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> start`

Flyttar en underhållshändelse till ditt projekts pågående tillstånd.

```bash
oneuptime <resource> start <id>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Händelsens ID |

### `oneuptime <resource> end`

Flyttar en underhållshändelse till ditt projekts avslutad-tillstånd.

```bash
oneuptime <resource> end <id>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Händelsens ID |

### `oneuptime <resource> add-note`

Lägger till en anteckning på en incident, ett larm, en episod av något av dem eller en underhållshändelse.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument eller alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--note <markdown>` | Ja | Anteckningen i Markdown |
| `--public` | Nej | Publicerar den på postens statussidor, där dess prenumeranter får besked. Bara incidenter, deras episoder och schemalagt underhåll |

### `oneuptime <resource> breakdown`

Endast `cloud-cost`. Vad molnen kostade under en period, uppdelat så som **Moln → Utgifter → Kostnader** delar upp det, med perioden innan bredvid varje rad: efter tjänst, region, konto, resurs, App Platforms-miljö, app, en taggs värde eller en kostnadsvys grupper. Den läser så som nyckeln får läsa kostnaderna. Se [Rapporter och exporter](/docs/telemetry/cloud-costs#rapporter-och-exporter).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--by <dimension>` | Nej | Vad utgifterna delas upp efter: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` eller `group` | `service` |
| `--tag-key <key>` | Med `--by tag` | Taggen vars värden utgifterna delas upp efter, till exempel `team` | |
| `--view <id>` | Med `--by group` | Kostnadsvyn vars grupper utgifterna delas upp efter | |
| `--period <period>` | Nej | Dagarna som läses: `this-month`, `last-month`, `last-week` eller `last-30-days`, enligt UTC-kalendern | `this-month` |
| `--start-date <date>` | Nej | Den första dagen, till exempel `2026-11-01`, i stället för `--period` | |
| `--end-date <date>` | Nej | Den sista dagen, till exempel `2026-11-30`, tillsammans med `--start-date` | |
| `--account <id...>` | Nej | Bara det här molnkontots kostnader; upprepa för fler | Alla konton |
| `--currency <code>` | Nej | Valutan, till exempel `USD` | Den som de flesta av dina konton faktureras i |
| `--basis <basis>` | Nej | Kostnadsbasen: `billed`, `amortized` eller `net` | Projektets |
| `--no-compare` | Nej | Utelämnar perioden innan | |
| `--csv` | Nej | Skriver ut den CSV som **Ladda ner CSV** på sidan Kostnader ger | |

### `oneuptime <resource> export`

Endast `cloud-cost`. Alla kostnader under en period som en FOCUS 1.2-fil, för ekonomiverktyg som läser FOCUS. Högst 93 dagar åt gången. Se [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--period <period>` | Nej | Dagarna som exporteras: `this-month`, `last-month`, `last-week` eller `last-30-days` | `last-month` |
| `--start-date <date>` | Nej | Den första dagen, till exempel `2026-10-01`, i stället för `--period` | |
| `--end-date <date>` | Nej | Den sista dagen, till exempel `2026-12-31`, tillsammans med `--start-date` | |
| `--account <id...>` | Nej | Bara det här molnkontots kostnader; upprepa för fler | Alla konton |
| `--file <path>` | Nej | Skriver filen hit | Standardutdata |

### Resurser

Varje resurs i OneUptimes API är ett kommando, med de operationer som API:et tar för den, `fields` och åtgärderna för de poster som har sådana:

{{CLI_RESOURCE_COMMANDS}}

CLI:n släpps tillsammans med OneUptime, så `oneuptime resources` listar kommandona i den version du har installerat.

### API-begäranden

Varje operation är en begäran till API:et, med nyckeln i headern `APIKey`. `<path>` är resursens API-sökväg, från `oneuptime resources`: `/incident` för `incident`, `/on-call-duty-policy` för `on-call-policy`.

| Operation | Begäran | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` och `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Ingen, eller `miscDataProps` med `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` och `groupBy` |

En åtgärd läser ditt projekts tillstånd och posten och skapar sedan en rad i postens tillståndstidslinje, som knappen i instrumentpanelen gör: `acknowledge` på en incident skapar en `incident-state-timeline`. `add-note` skapar en `incident-internal-note`, eller med `--public` en `incident-public-note`. En e-postflagga listar först projektets teammedlemmar med den adressen. När OneUptime avvisar ett fält som nyckeln inte får läsa frågar en lista eller en läsning igen utan fältet.

## Andra kommandon

### `oneuptime deploy`

Registrerar en driftsättning, eller en annan ändring, från en pipeline: den ritas i tjänstens diagram och läses av OneUptime AI när den utreder en incident. Kommandot skriver med en intagningsnyckel för telemetri, inte med en API-nyckel. Se [Driftsättningar och ändringar](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nej | Tjänsten som driftsattes | En ändring för hela projektet |
| `--service-version <version>` | Nej | Den driftsatta versionen | |
| `--previous-version <version>` | Nej | Versionen som den ersatte | |
| `--commit <sha>` | Nej | Den driftsatta committen | |
| `--repository <url>` | Nej | Repositoryt som committen finns i | |
| `--branch <name>` | Nej | Den driftsatta branchen | |
| `--pull-request <number>` | Nej | Den driftsatta pull requesten | |
| `--environment <name>` | Nej | Miljön som driftsättningen gjordes i | |
| `--title <title>` | Nej | Ändringens titel; krävs för alla sorters ändringar utom driftsättningar | `Deploy <version>` |
| `--description <text>` | Nej | Detaljer om ändringen | |
| `--type <type>` | Nej | Typen av ändring, till exempel `config-change` eller `rollback` | `deployment` |
| `--time <time>` | Nej | När den hände, till exempel `2026-10-19T10:00:00Z` | Nu |
| `--attribute <key=value...>` | Nej | Fler attribut, som `key=value`, ett eller flera | |
| `--ingestion-key <key>` | Nej | En intagningsnyckel för telemetri från projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Skickar ett dbt-projekts artefakter efter ett bygge, från CI eller ett dbt Cloud-jobb, till Dataobserverbarhet. Projektets modeller visas på tabellerna de bygger, med sin härkomst, dess tester visas bredvid OneUptimes kontroller och kan utlösa larm, och varje bygge är en körning av projektets pipeline. Kommandot läser `manifest.json` och `run_results.json` från dbt:s målmapp, skickar bara det som Dataobserverbarhet läser av dem och skriver med en intagningsnyckel för telemetri, inte med en API-nyckel. Sidan Dokumentation under Dataobserverbarhet i din instrumentpanel visar det i ett CI-jobb.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--target-path <dir>` | Nej | Mappen som dbt skrev sina artefakter till | `target` |
| `--manifest <file>` | Nej | Manifestet som skickas | `manifest.json` i målmappen |
| `--run-results <file>` | Nej | Körningsresultaten som skickas | `run_results.json` i målmappen |
| `--project <name>` | Nej | dbt-projektets namn, behövs bara när inget manifest skickas | Manifestets projekt |
| `--ingestion-key <key>` | Nej | En intagningsnyckel för telemetri från projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Skickar en iOS-apps dSYM-filer efter ett bygge, från CI eller en byggfas i Xcode, så att ramarna i dess krascher och häng under **Undantag** namnges efter sina funktioner och grupperas efter dem från en version till nästa. Kommandot läser varje dSYM på din dator: ett `.dSYM`-paket, en mapp med sådana, till exempel ett arkivs `dSYMs`-mapp, en zip med sådana så som App Store Connect lämnar ut dem, eller en dSYM:s DWARF-fil. Det skickar bara varje binärfils UUID, arkitektur och funktionsnamn och skriver med en intagningsnyckel för telemetri, inte med en API-nyckel. En binärfil vars funktioner har tagits bort utelämnas med en varning. När OneUptime är upptaget och ber det vänta, väntar det så länge som det ombeds, högst en minut, och skickar dem igen; efter femte försöket misslyckas det. Se [Ladda upp dina dSYM-filer](/docs/rum/mobile-setup#ladda-upp-dina-dsym-filer).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--app <name>` | Nej | Appen de hör till, som dess `service.name`, sparad bredvid dem | |
| `--ingestion-key <key>` | Nej | En intagningsnyckel för telemetri från projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Gör projektets datakontroller likadana som en YAML-fil, så att de förvaras i ett repository och granskas som kod. Ett fel var som helst i filen gör att ingenting tillämpas och kommandot avslutas med ett fel. Filens format finns i [Kontroller och avstämningar](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--dry-run` | Nej | Visar vad som skulle ändras, och ändrar ingenting | Av |
| `--prune` | Nej | Tar bort kontroller som en tidigare apply skapade och som filen inte längre nämner | Av |

### `oneuptime whoami`

Visar URL:en och API-nyckeln som nästa kommando kommer att använda, med nyckeln maskerad, och kontexten de kommer från. Utan `--check` anropar det inte OneUptime. Se [Kontrollera vad CLI:n kommer att använda](/docs/cli/authentication#kontrollera-vad-clin-kommer-att-använda).

```bash
oneuptime whoami [--check]
```

| Alternativ | Krävs | Vad det är |
| --- | --- | --- |
| `--check` | Nej | Frågar OneUptime om den godtar nyckeln, och visar nyckelns projekt, ditt OneUptimes version och CLI:ns |

### `oneuptime resources`

Listar varje sorts post som CLI:n har ett kommando för: dess kommando, namn i singular och plural, typ och API-sökväg, och totalen. JSON ger för var och en `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` och `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--type <type>` | Nej | `database` för poster, `analytics` för telemetri | Båda |
| `--search <term>` | Nej | Filtrerar resurser efter kommandonamn, singular- eller pluralnamn eller API-sökväg | |

### `oneuptime doctor`

Kontrollerar CLI-inloggningsuppgifter, serverns nåbarhet, versionsöverensstämmelse mellan CLI och server, autentisering och, med en master-API-nyckel, vad serverns egna kontroller hittade: de fynd som OneUptime-hälsa listar i administratörspanelen, från `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Kontrollen `server-health` misslyckas när servern listar ett fynd att åtgärda, till exempel att PostgreSQL inte svarar, och kommandot avslutas då med kod 1. Den varnar när ett fynd bara är värt en titt, eller när någon av serverns kontroller inte kunde köras, och den godkänns bara när servern inte hittade något fel. Varje fynd skrivs ut under kontrollen med sin åtgärd. Med någon annan API-nyckel hoppas kontrollen över.

Med `--json` har kontrollen `server-health` en lista `findings`, var och en med serverns stabila `id` (till exempel `postgres` eller `setup-email`), `level` (`fix` eller `warn`), `title`, `sentence`, `fix` och `link` (sidan i administratörspanelen eller guiden där det åtgärdas), och en lista `unchecked` med de kontroller som inte kunde köras, var och en med `check`, `title` och `sentence`.

Med `--compose` eller `--kubernetes` kontrollerar det själva installationen, utan API-nyckel. `--compose` kör kontrollerna i `npm run doctor` i den mapp som OneUptime installerades i med Docker Compose, den angivna eller den aktuella: mappens egna kontroller, alltså alltid de som hör till den version som är installerad där. Det kör dem med den `node` som finns i din `PATH`, precis som `npm run doctor` gör. `--kubernetes` kontrollerar den Helm-release som `kubectl` når, på vilken dator som helst med `kubectl`, Windows inräknat, utan bash, jq eller curl: varje podd och varför en inte startar eller startar om gång på gång, noderna de körs på, migrate-jobbet vid en uppgradering, PersistentVolumeClaims, autoskalningen, vad diagrammet hittade i dina värden, vad OneUptime säger är fel med sig självt, tillfrågat inifrån app-podden, och om adressen som användarna öppnar når den här OneUptime från din dator med ett certifikat som datorn litar på. `--context` anger kubectl-kontexten där, som `--kube-context` gör. `diagnose.sh` kontrollerar fortfarande databaserna inifrån deras poddar, resursanvändningen och ingressen, och skriver supportpaketet.

Båda skriver ut det de hittade med det allvarligaste först, varje fynd med sin åtgärd, under de id:n som `npm run doctor` och `diagnose.sh` ger dem, och det som OneUptime säger är fel med sig självt med samma ord. Med `--json` skriver båda ut körningen som ett enda JSON-dokument med en och samma form, den som `Scripts/Install/DoctorReport.schema.json` beskriver, vars `tool` är `npm-run-doctor` för `--compose` och `oneuptime-doctor` för `--kubernetes`. Med `-q` skriver de inte ut något när allt är bra, och annars bara det som behöver uppmärksamhet. Båda avslutas med `0` när inget behöver åtgärdas och `1` när något behöver det. `--compose` avslutas med `2` bara när doctor själv inte kunde köras eller slutföras, som `npm run doctor` gör: ett alternativ den inte tar emot, en mapp utan någon installerad OneUptime, ett supportpaket den inte kunde skriva, eller ett eget fel. En av OneUptimes egna kontroller som inte kunde köras listas där och ändrar inte koden. `--kubernetes` avslutas med `2` när inget behöver åtgärdas men en kontroll inte kunde köras, eller ingen kunde, som `diagnose.sh` gör: den fick ett alternativ den inte tar emot, det finns ingen `kubectl`, klustret går inte att nå, den kan inte avgöra vilken namnrymd OneUptime körs i, Kubernetes gav inte en behörighet som en kontroll behöver, `kubectl` kunde inte läsa det en kontroll behöver, `--component` anger en komponent som OneUptime inte kör, eller en av OneUptimes egna kontroller kunde inte köras.

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--compose [folder]` | Nej | Kontrollera den OneUptime som installerats med Docker Compose i den här mappen, med kontrollerna i `npm run doctor` | Den aktuella mappen |
| `--kubernetes` | Nej | Kontrollera den Helm-release för OneUptime som `kubectl` når | |
| `-n, --namespace <namespace>` | Nej | Med `--kubernetes`: namnrymden som OneUptime körs i | Namnrymden för poddarna med etiketten `appname=oneuptime` |
| `-r, --release <release>` | Nej | Med `--kubernetes`: Helm-releasen | Läses från app-poddens etiketter |
| `--kube-context <context>` | Nej | Med `--kubernetes`: kubectl-kontexten som ska användas | Den aktuella kontexten |
| `--component <component>` | Nej | Med `--kubernetes`: läs bara loggarna för den här komponenten, till exempel `app` eller `nginx` | Alla komponenter |
| `--all` | Nej | Lista även kontrollerna som godkändes | |
| `--logs` | Nej | Visa felen som varje komponent loggade | |
| `--since <duration>` | Nej | Med `--logs`: hur långt bakåt som ska läsas, till exempel `30m`, `6h` eller `2d` | `1h` |
| `--reference <reference>` | Nej | Med `--compose`: visa loggraderna som nämner referensen som ett felmeddelande gav | |
| `--fix` | Nej | Med `--compose`: erbjud varje åtgärd som den kan göra, och gör den när du svarar ja | |
| `--yes` | Nej | Med `--fix`: gör alla åtgärder som den erbjuder utan att fråga | |
| `--bundle` | Nej | Med `--compose`: skriv även ett arkiv att bifoga till ett supportärende. På Kubernetes skriver `diagnose.sh --bundle` det | |

### `oneuptime logs`

Frågar efter och följer applikationsloggar med smidiga filter för tjänst, allvarlighetsgrad, tidsfönster och textsökning.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Alternativ | Krävs | Vad det är | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nej | Filtrera efter tjänstnamn eller UUID | |
| `--severity <level>` | Nej | Filtrera efter allvarlighetsgrad: `Trace`, `Debug`, `Information`, `Warning`, `Error` eller `Fatal` | |
| `--since <duration>` | Nej | Relativ varaktighet som `15m`, `1h`, `24h`, `7d`, eller en ISO-tidsstämpel | `1h` |
| `--search <text>` | Nej | Filtrera loggtexter som matchar denna text | |
| `--limit <n>` | Nej | Maximalt antal loggposter per fråga | `50` |
| `-f, --follow` | Nej | Fortsätt hämta nya loggar tills avbrott | |
| `--interval <seconds>` | Nej | Avsökningsintervall i sekunder när `--follow` är aktiverat. Efter varje avsökning utan nya loggar fördubblas väntetiden, upp till 30 sekunder, och går tillbaka till detta intervall när nya loggar kommer | `2` |

### `oneuptime completion`

Genererar ett skalkompletteringsskript för `bash`, `zsh`, `fish` eller `powershell`. Skriptet kompletterar kommandona, en resurs underkommandon, varje kommandos flaggor, formaten som `-o` tar och skalen. Efter `--context`, `context use` och `context delete` erbjuder det kontexterna som är sparade i `~/.oneuptime/config.json`. De läses medan du kompletterar, med `jq`, eller med `node` där `jq` saknas, så att även en kontext som sparades efter att du läste in skriptet erbjuds.

```bash
oneuptime completion <shell>
```

| Argument | Krävs | Vad det är |
| --- | --- | --- |
| `<shell>` | Ja | Målskal: `bash`, `zsh`, `fish` eller `powershell` |

Läs in skriptet i ditt skals startfil:

| Shell | Rad att lägga till |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Skriver ut CLI:ns version, som `oneuptime --version` gör.

```bash
oneuptime version
```

### `oneuptime help`

Visar hjälpen för CLI:n, eller för ett kommando.

```bash
oneuptime help [command]
```

## Miljövariabler

| Variabel | Vad den gör |
| --- | --- |
| `ONEUPTIME_API_KEY` | API-nyckeln, när ingen `--api-key`-flagga anger en |
| `ONEUPTIME_URL` | Adressen till ditt OneUptime, när ingen `--url`-flagga anger en |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | Intagningsnyckeln för telemetri som `oneuptime deploy`, `oneuptime dbt upload` och `oneuptime dsym upload` skriver med, när ingen `--ingestion-key`-flagga anger en |
| `NO_COLOR` | Satt till valfritt värde stänger den av färger |

## Filer

| Fil | Vad den innehåller |
| --- | --- |
| `~/.oneuptime/config.json` | De sparade kontexterna, deras API-nycklar och den aktuella kontexten |

## Slutkoder

| Kod | Betydelse |
| --- | --- |
| `0` | Det fungerade |
| `1` | Det misslyckades: OneUptime avvisade begäran, eller kommandot var fel |
| `2` | Ingen användbar API-nyckel: ingen hittad, ogiltig eller under sin plan |
| `3` | Hittades inte: OneUptime svarade `404` |

Se [Slutkoder](/docs/cli/scripting#slutkoder) för exempel.

## Nästa steg

:::cards
- [CLI – Översikt](/docs/cli/index): Installera CLI:n och kör dina första kommandon.
- [Resursoperationer](/docs/cli/resource-operations): Exempel på varje operation.
- [Skript och CI/CD](/docs/cli/scripting): CLI:n i skript och pipelines.
:::

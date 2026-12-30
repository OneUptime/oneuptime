# Opdrachtreferentie

Elke opdracht van de CLI `oneuptime`, met zijn argumenten, opties en standaardwaarden. Voeg `--help` toe aan een opdracht om hetzelfde in je terminal te zien.

:::cards
- [Globale opties](#globale-opties): De opties die elke opdracht neemt.
- [Inloggen en contexten](#inloggen-en-contexten): login en de context-opdrachten.
- [Bronopdrachten](#opdrachten-voor-bronnen): De bewerkingen, velden en acties van elke bron.
- [Andere opdrachten](#andere-opdrachten): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version en help.
:::

## De opdrachten

```mermaid title="De opdrachten van de CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>en elke bron"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Globale opties

| Optie | Wat hij doet | Standaard |
| --- | --- | --- |
| `--api-key <key>` | De API-sleutel voor deze opdracht | `ONEUPTIME_API_KEY`, dan de sleutel van de context |
| `--url <url>` | Het adres van je OneUptime voor deze opdracht | `ONEUPTIME_URL`, dan de URL van de context |
| `--context <name>` | De opgeslagen context voor deze opdracht | De huidige context |
| `-o, --output <format>` | `json`, `table`, `wide` of `yaml` | `table` in een terminal, `json` in een pipe |
| `--json` | Hetzelfde als `-o json` | |
| `-q, --quiet` | Drukt alleen bron-ID's af, één per regel | |
| `--no-color` | Drukt af zonder kleuren | Kleuren, tenzij `NO_COLOR` is ingesteld |
| `-V, --version` | Drukt de versie van de CLI af | |
| `-h, --help` | Toont de hulp van een opdracht | |

De opties staan voor of na de opdracht: `oneuptime --context staging incident list` en `oneuptime incident list --context staging` doen hetzelfde.

Elke opdracht neemt `-o` en `--json` aan, dus de tabellen hieronder laten ze weg. Een opdracht waarvan het antwoord een zin is, zoals `delete`, drukt de zin af, tenzij `-o json` of `--json` om JSON vraagt: zie [Uitvoerformaten](/docs/cli/output-formats#json).

## Inloggen en contexten

### `oneuptime login`

Verifieert en slaat een API-sleutel en een adres op als context en maakt deze actief. Zie [Inloggen](/docs/cli/authentication#inloggen).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument of optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `[api-key]` | Nee | Een API-sleutel van je project (wordt gevraagd indien weggelaten) | |
| `[instance-url]` | Nee | Het adres van je OneUptime, zoals `https://oneuptime.com` | |
| `--context-name <name>` | Nee | De naam waaronder de context wordt opgeslagen | `default` |
| `--api-key-stdin` | Nee | Lees de API-sleutel van standaardinvoer | |
| `--skip-verify` | Nee | Sla inloggegevens op zonder ze bij OneUptime te valideren | |

### `oneuptime context list`

Toont de opgeslagen contexten; `*` markeert de huidige. API-sleutels worden nooit getoond: JSON geeft van elke context `name`, `apiUrl` en `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Maakt een opgeslagen context de huidige.

```bash
oneuptime context use <name>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<name>` | Ja | De naam van een opgeslagen context |

### `oneuptime context current`

Toont de naam en de URL van de huidige context, en de API-sleutel ervan verborgen op de eerste vier en laatste vier tekens na.

```bash
oneuptime context current
```

### `oneuptime context delete`

Verwijdert een opgeslagen context. Was het de huidige, dan wordt de eerste overgebleven context de huidige.

```bash
oneuptime context delete <name>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<name>` | Ja | De naam van een opgeslagen context |

## Opdrachten voor bronnen

`<resource>` is de opdracht van een soort record uit de tabel [Bronnen](#bronnen), zoals `incident` of `monitor`. Een bron heeft de bewerkingen die de API ervoor aanneemt, de meeste alle zeven, en `oneuptime <resource> --help` toont die van de bron zelf. Zie [Bewerkingen op bronnen](/docs/cli/resource-operations) voor voorbeelden.

### `oneuptime <resource> list`

Toont records, de nieuwste eerst. Labels worden in plaats daarvan op naam getoond, genummerde labels eerst (`2. Team` vóór `10. Owner`). Records die je door slepen ordent, zoals incidentstatussen, worden in die volgorde getoond.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Optie | Wat hij doet | Standaard |
| --- | --- | --- |
| `--query <json>` | Een filter, als JSON | Elk record dat de sleutel mag lezen |
| `--limit <n>` | Het grootste aantal records om terug te geven, tot 10.000 | `10` |
| `--skip <n>` | Hoeveel records eerst worden overgeslagen | `0` |
| `--sort <json>` | De volgorde, als JSON: `{"<field>":"ASC"}` of `{"<field>":"DESC"}` | De nieuwste eerst |
| `--fields <names>` | De terug te geven velden, gescheiden door komma's; een veld van een gekoppeld record na een punt, zoals in `currentIncidentState.name` | Elk veld dat de sleutel mag lezen |
| `--all` | Elk passend record, 100 tegelijk, tot 100.000, in plaats van `--limit` en `--skip`. Alleen records: telemetrie heeft geen `--all` | |

### `oneuptime <resource> get`

Leest één record.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument of optie | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record, een UUID |
| `--fields <names>` | Nee | De terug te geven velden, gescheiden door komma's. Standaard: elk veld dat de sleutel mag lezen |

### `oneuptime <resource> create`

Maakt een record en drukt het af.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Optie | Verplicht | Wat het is |
| --- | --- | --- |
| `--<field> <value>` | De velden die een aanmaak moet opgeven | De waarde van een veld: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` toont ze. Alleen records |
| `--data <json>` | Nee | Het record, als JSON |
| `--file <path>` | Nee | Een JSON-bestand met het record. Samen met `--data` opgegeven, wordt het bestand gebruikt |

De vlaggen komen bovenop `--data` of `--file`. Een veld dat iemand noemt met een gebruikers-ID heeft ook een vlag die die persoon noemt met een e-mailadres: `--user-email` naast `--user-id`.

### `oneuptime <resource> update`

Wijzigt de velden die je opgeeft.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument of optie | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record |
| `--<field> <value>` | Nee | Een veld dat moet veranderen: `oneuptime <resource> update --help` toont ze. Alleen records |
| `--data <json>` | Nee | De velden die moeten veranderen, als JSON |
| `--file <path>` | Nee | Een JSON-bestand met de velden die moeten veranderen. Samen met `--data` opgegeven, wordt het bestand gebruikt |

### `oneuptime <resource> delete`

Verwijdert een record. Vraagt om bevestiging in een terminal en vereist `--force` of `-y` in niet-interactieve modus.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument of optie | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record |
| `--force` | Nee | Bevestiging overslaan (verplicht in niet-interactieve modus) |
| `-y, --yes` | Nee | Bevestiging overslaan (alias voor `--force`) |
| `--workflows-run-as <value>` | Nee | Alleen aangepaste rollen: waarmee de workflows die met de rol draaien, draaien zodra die is verwijderd, `Default` of `CustomRole`. Een rol waarmee workflows draaien, wordt alleen hiermee verwijderd |
| `--workflows-run-as-custom-role-id <id>` | Nee | Alleen aangepaste rollen: met `--workflows-run-as CustomRole` de andere aangepaste rol waarmee ze draaien |

### `oneuptime <resource> count`

Telt records en drukt het getal af.

```bash
oneuptime <resource> count [--query <json>]
```

| Optie | Verplicht | Wat het is |
| --- | --- | --- |
| `--query <json>` | Nee | Een filter, als JSON. Zonder filter elk record dat de sleutel mag lezen |

### `oneuptime <resource> count-by-group`

Telt records op de waarden van één tot drie velden en drukt voor elke waarde een rij af met het aantal, de grootste eerst, tot 1.000 rijen.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Optie | Verplicht | Wat het is |
| --- | --- | --- |
| `--group-by <fields>` | Ja | Eén tot drie velden, gescheiden door komma's, zoals `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` toont de velden waarop een bron groepeert |
| `--query <json>` | Nee | Een filter, als JSON. Zonder filter elk record dat de sleutel mag lezen |

### `oneuptime <resource> fields`

Toont de velden van de bron: waarvoor elk dient, het type, of een aanmaak het moet opgeven, en de vlag die het instelt. Hij leest ze uit de CLI zelf, zonder API-sleutel en zonder verzoek.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Verplaatst een incident, een waarschuwing of een episode van een van beide naar de bevestigd-status van je project, net als de knop in het dashboard. Een record dat al bevestigd is, of verder, blijft zoals het is.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record |

### `oneuptime <resource> resolve`

Verplaatst een incident, een waarschuwing of een episode van een van beide naar de opgelost-status van je project.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record |

### `oneuptime <resource> start`

Verplaatst een onderhoudsgebeurtenis naar de lopend-status van je project.

```bash
oneuptime <resource> start <id>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van de gebeurtenis |

### `oneuptime <resource> end`

Verplaatst een onderhoudsgebeurtenis naar de beëindigd-status van je project.

```bash
oneuptime <resource> end <id>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van de gebeurtenis |

### `oneuptime <resource> add-note`

Voegt een notitie toe aan een incident, een waarschuwing, een episode van een van beide of een onderhoudsgebeurtenis.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument of optie | Verplicht | Wat het is |
| --- | --- | --- |
| `<id>` | Ja | De ID van het record |
| `--note <markdown>` | Ja | De notitie, in Markdown |
| `--public` | Nee | Plaatst haar op de statuspagina's van het record, waar de abonnees ervan een bericht krijgen. Alleen incidenten, hun episoden en gepland onderhoud |

### `oneuptime <resource> breakdown`

Alleen `cloud-cost`. Wat de clouds in een periode kostten, uitgesplitst zoals **Cloud → Uitgaven → Kosten** het uitsplitst, met de periode ervoor naast elke regel: per service, regio, account, resource, App Platforms-omgeving, app, de waarde van een tag of de groepen van een kostenweergave. Het leest zoals de sleutel de kosten mag lezen. Zie [Rapporten en exports](/docs/telemetry/cloud-costs#rapporten-en-exports).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--by <dimension>` | Nee | Waarnaar de uitgaven worden uitgesplitst: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` of `group` | `service` |
| `--tag-key <key>` | Met `--by tag` | De tag naar wiens waarden de uitgaven worden uitgesplitst, zoals `team` | |
| `--view <id>` | Met `--by group` | De kostenweergave naar wier groepen de uitgaven worden uitgesplitst | |
| `--period <period>` | Nee | De dagen die worden gelezen: `this-month`, `last-month`, `last-week` of `last-30-days`, volgens de UTC-kalender | `this-month` |
| `--start-date <date>` | Nee | De eerste dag, zoals `2026-11-01`, in plaats van `--period` | |
| `--end-date <date>` | Nee | De laatste dag, zoals `2026-11-30`, met `--start-date` | |
| `--account <id...>` | Nee | Alleen de kosten van dit cloudaccount; herhaal voor meer | Alle accounts |
| `--currency <code>` | Nee | De valuta, zoals `USD` | Die van de meeste van uw accounts |
| `--basis <basis>` | Nee | De kostenbasis: `billed`, `amortized` of `net` | Die van het project |
| `--no-compare` | Nee | Laat de periode ervoor weg | |
| `--csv` | Nee | Drukt de CSV af die **CSV downloaden** op de pagina Kosten geeft | |

### `oneuptime <resource> export`

Alleen `cloud-cost`. Alle kosten van een periode als een FOCUS 1.2-bestand, voor financiële tools die FOCUS lezen. Hoogstens 93 dagen tegelijk. Zie [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--period <period>` | Nee | De dagen die worden geëxporteerd: `this-month`, `last-month`, `last-week` of `last-30-days` | `last-month` |
| `--start-date <date>` | Nee | De eerste dag, zoals `2026-10-01`, in plaats van `--period` | |
| `--end-date <date>` | Nee | De laatste dag, zoals `2026-12-31`, met `--start-date` | |
| `--account <id...>` | Nee | Alleen de kosten van dit cloudaccount; herhaal voor meer | Alle accounts |
| `--file <path>` | Nee | Schrijft het bestand hierheen | De standaarduitvoer |

### Bronnen

Elke bron van de OneUptime-API is een opdracht, met de bewerkingen die de API ervoor aanneemt, `fields`, en de acties van de records die ze hebben:

{{CLI_RESOURCE_COMMANDS}}

De CLI verschijnt samen met OneUptime, dus `oneuptime resources` toont de opdrachten van de versie die je hebt geïnstalleerd.

### API-verzoeken

Elke bewerking is één verzoek aan de API, met de sleutel in de header `APIKey`. `<path>` is het API-pad van de bron, uit `oneuptime resources`: `/incident` voor `incident`, `/on-call-duty-policy` voor `on-call-policy`.

| Bewerking | Verzoek | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` en `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Geen, of `miscDataProps` met `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` en `groupBy` |

Een actie leest de statussen van je project en het record, en maakt dan een rij in de statustijdlijn van het record, net als de knop in het dashboard: `acknowledge` op een incident maakt een `incident-state-timeline`. `add-note` maakt een `incident-internal-note`, of met `--public` een `incident-public-note`. Een e-mailvlag toont eerst de teamleden van het project met dat adres. Als OneUptime een veld weigert dat de sleutel niet mag lezen, vraagt een lijst of een leesbewerking opnieuw zonder dat veld.

## Andere opdrachten

### `oneuptime deploy`

Legt een deploy, of een andere wijziging, vast vanuit een pipeline: die wordt getekend op de grafieken van de service en gelezen door OneUptime AI wanneer het een incident onderzoekt. Hij schrijft met een telemetrie-ingestiesleutel, niet met een API-sleutel. Zie [Deploys en wijzigingen](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--service <name>` | Nee | De service die is gedeployd | Een wijziging voor het hele project |
| `--service-version <version>` | Nee | De gedeployde versie | |
| `--previous-version <version>` | Nee | De versie die erdoor werd vervangen | |
| `--commit <sha>` | Nee | De gedeployde commit | |
| `--repository <url>` | Nee | De repository waarin de commit staat | |
| `--branch <name>` | Nee | De gedeployde branch | |
| `--pull-request <number>` | Nee | De gedeployde pull request | |
| `--environment <name>` | Nee | De omgeving waarnaar is gedeployd | |
| `--title <title>` | Nee | De titel van de wijziging; een ander soort dan een deploy heeft er een nodig | `Deploy <version>` |
| `--description <text>` | Nee | Details van de wijziging | |
| `--type <type>` | Nee | Het soort wijziging, zoals `config-change` of `rollback` | `deployment` |
| `--time <time>` | Nee | Wanneer het gebeurde, zoals `2026-10-19T10:00:00Z` | Nu |
| `--attribute <key=value...>` | Nee | Meer attributen, als `key=value`, een of meer | |
| `--ingestion-key <key>` | Nee | Een telemetrie-ingestiesleutel van het project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Stuurt de artefacten van een dbt-project na een build, vanuit CI of een dbt Cloud-job, naar Data Observability. De modellen ervan verschijnen bij de tabellen die ze bouwen, met hun herkomst, de tests ervan verschijnen naast de controles van OneUptime en kunnen waarschuwingen aanmaken, en elke build is een uitvoering van de pipeline van het project. Hij leest `manifest.json` en `run_results.json` uit de doelmap van dbt, stuurt alleen wat Data Observability ervan leest en schrijft met een telemetrie-ingestiesleutel, niet met een API-sleutel. De pagina Documentatie van Data Observability, in je dashboard, toont hem in een CI-job.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--target-path <dir>` | Nee | De map waarin dbt zijn artefacten heeft geschreven | `target` |
| `--manifest <file>` | Nee | Het manifest dat wordt verstuurd | `manifest.json` in de doelmap |
| `--run-results <file>` | Nee | De uitvoeringsresultaten die worden verstuurd | `run_results.json` in de doelmap |
| `--project <name>` | Nee | De naam van het dbt-project, alleen nodig als er geen manifest wordt verstuurd | Het project van het manifest |
| `--ingestion-key <key>` | Nee | Een telemetrie-ingestiesleutel van het project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Stuurt de dSYM's van een iOS-app na een build, vanuit CI of een buildfase in Xcode, zodat de frames van de crashes en vastlopers ervan in **Uitzonderingen** naar hun functies worden genoemd en van de ene release naar de volgende op die functies worden gegroepeerd. Hij leest elke dSYM op je computer: een `.dSYM`-bundel, een map ervan zoals de map `dSYMs` van een archief, een zip ervan zoals App Store Connect ze geeft, of het DWARF-bestand van een dSYM. Hij stuurt alleen de UUID, de architectuur en de functienamen van elk binair bestand en schrijft met een telemetrie-ingestiesleutel, niet met een API-sleutel. Een binair bestand waaruit de functies zijn verwijderd, wordt met een waarschuwing overgeslagen. Als OneUptime het druk heeft en vraagt te wachten, wacht hij zo lang als gevraagd, hooguit een minuut, en stuurt ze opnieuw; na de vijfde poging mislukt hij. Zie [Je dSYM's uploaden](/docs/rum/mobile-setup#je-dsyms-uploaden).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--app <name>` | Nee | De app waarvoor ze zijn, als zijn `service.name`, die naast ze wordt bewaard | |
| `--ingestion-key <key>` | Nee | Een telemetrie-ingestiesleutel van het project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Laat de gegevenscontroles van het project overeenkomen met een YAML-bestand, zodat ze in een repository worden bewaard en als code worden beoordeeld. Een fout ergens in het bestand past niets toe en eindigt met een foutmelding. Het formaat van het bestand staat in [Controles en reconciliaties](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--dry-run` | Nee | Zegt wat er zou veranderen, en verandert niets | Uit |
| `--prune` | Nee | Verwijdert controles die een eerdere apply maakte en die het bestand niet meer noemt | Uit |

### `oneuptime whoami`

Toont de URL en de API-sleutel die de volgende opdracht gebruikt, met de sleutel gemaskeerd, en de context waar ze vandaan komen. Zonder `--check` roept hij OneUptime niet aan. Zie [Controleren wat de CLI gaat gebruiken](/docs/cli/authentication#controleren-wat-de-cli-gaat-gebruiken).

```bash
oneuptime whoami [--check]
```

| Optie | Verplicht | Wat het is |
| --- | --- | --- |
| `--check` | Nee | Vraagt OneUptime of het de sleutel aanneemt, en toont het project van de sleutel, de versie van je OneUptime en die van de CLI |

### `oneuptime resources`

Toont elk soort record waarvoor de CLI een opdracht heeft: de opdracht, enkelvoudige en meervoudige namen, het type en het API-pad, en het totaal. JSON geeft van elk `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` en `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--type <type>` | Nee | `database` voor records, `analytics` voor telemetrie | Beide |
| `--search <term>` | Nee | Filtert bronnen op opdrachtnaam, enkelvoudige of meervoudige naam, of API-pad | |

### `oneuptime doctor`

Controleert CLI-inloggegevens, bereikbaarheid van de server, versiegelijkheid tussen CLI en server, authenticatie en, met een master API-sleutel, wat de eigen controles van de server vonden: de bevindingen die OneUptime-gezondheid in het Admin Dashboard toont, uit `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

De controle `server-health` mislukt wanneer de server een bevinding noemt die je moet oplossen, zoals PostgreSQL dat niet antwoordt, en de opdracht stopt dan met afsluitcode 1. Ze waarschuwt wanneer een bevinding alleen een blik waard is, of wanneer een van de controles van de server niet kon draaien, en ze slaagt alleen wanneer de server niets mis vond. Elke bevinding wordt onder de controle getoond, met hoe je haar oplost. Met elke andere API-sleutel wordt de controle overgeslagen.

Met `--json` heeft de controle `server-health` een lijst `findings`, elke bevinding met de vaste `id` van de server (zoals `postgres` of `setup-email`), `level` (`fix` of `warn`), `title`, `sentence`, `fix` en `link` (de pagina van het Admin Dashboard of de handleiding waar je haar oplost), en een lijst `unchecked` met de controles die niet konden draaien, elk met `check`, `title` en `sentence`.

Met `--compose` of `--kubernetes` controleert de opdracht zelf een installatie, zonder API-sleutel. `--compose` voert de controles van `npm run doctor` uit in de map waarin OneUptime met Docker Compose is geïnstalleerd, de opgegeven map of de huidige: de eigen controles van die map, dus altijd die van de release die daar is geïnstalleerd. Hij voert ze uit met de `node` in je `PATH`, zoals `npm run doctor` dat doet. `--kubernetes` controleert de Helm-release die `kubectl` bereikt, op elke computer met `kubectl`, Windows inbegrepen, zonder bash, jq of curl: elke pod en waarom er een niet start of steeds opnieuw start, de nodes waarop ze draaien, de migrate-Job van een upgrade, de PersistentVolumeClaims, autoscaling, wat de chart in je waarden vond, wat er volgens OneUptime zelf met OneUptime mis is, gevraagd in de app-pod, en of het adres dat mensen openen vanaf je computer deze OneUptime bereikt, met een certificaat dat je computer vertrouwt. `--context` noemt daar de kubectl-context, zoals `--kube-context` dat doet. `diagnose.sh` controleert daarnaast nog de databases van binnen hun pods, het resourcegebruik en de ingress, en schrijft het ondersteuningspakket.

Beide tonen wat ze vonden, het ernstigste eerst, elke bevinding met haar oplossing, onder de ID's die `npm run doctor` en `diagnose.sh` haar geven, en wat er volgens OneUptime zelf met OneUptime mis is, in dezelfde woorden. Met `--json` tonen beide de run als één JSON-document met één vorm, die `Scripts/Install/DoctorReport.schema.json` beschrijft, waarvan `tool` `npm-run-doctor` is voor `--compose` en `oneuptime-doctor` voor `--kubernetes`. Met `-q` tonen ze niets als alles in orde is, en anders alleen wat aandacht nodig heeft. Beide stoppen met afsluitcode `0` als er niets hoeft te worden opgelost, en `1` als dat wel zo is. `--compose` stopt alleen met `2` als de doctor zelf niet kon draaien of niet kon voltooien, zoals `npm run doctor` dat doet: een optie die hij niet aanneemt, een map waarin geen OneUptime is geïnstalleerd, een ondersteuningspakket dat hij niet kon schrijven, of een eigen fout. Een controle van OneUptime zelf die niet kon draaien, staat daar in de lijst en verandert de code niet. `--kubernetes` stopt met `2` als er niets hoeft te worden opgelost maar een controle niet kon draaien, of geen enkele, zoals `diagnose.sh` dat doet: hij kreeg een optie die hij niet aanneemt, er is geen `kubectl`, het cluster is niet bereikbaar, hij kan niet zien in welke namespace OneUptime draait, Kubernetes gaf een toestemming niet die een controle nodig heeft, `kubectl` kon niet lezen wat een controle nodig heeft, `--component` noemt een component die OneUptime niet draait, of een van de controles van OneUptime zelf kon niet draaien.

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--compose [folder]` | Nee | Controleert de OneUptime die met Docker Compose in deze map is geïnstalleerd, met de controles van `npm run doctor` | De huidige map |
| `--kubernetes` | Nee | Controleert de Helm-release van OneUptime die `kubectl` bereikt | |
| `-n, --namespace <namespace>` | Nee | Met `--kubernetes`: de namespace waarin OneUptime draait | De namespace van de pods met het label `appname=oneuptime` |
| `-r, --release <release>` | Nee | Met `--kubernetes`: de Helm-release | Gelezen uit de labels van de app-pod |
| `--kube-context <context>` | Nee | Met `--kubernetes`: de kubectl-context die wordt gebruikt | De huidige context |
| `--component <component>` | Nee | Met `--kubernetes`: leest alleen de logs van deze component, zoals `app` of `nginx` | Elke component |
| `--all` | Nee | Toont ook de controles die slaagden | |
| `--logs` | Nee | Toont de fouten die elke component logde | |
| `--since <duration>` | Nee | Met `--logs`: hoe ver terug te lezen, zoals `30m`, `6h` of `2d` | `1h` |
| `--reference <reference>` | Nee | Met `--compose`: toont de logregels die de referentie noemen die een foutmelding gaf | |
| `--fix` | Nee | Met `--compose`: biedt elke oplossing aan die de opdracht kan toepassen, en past die toe als je ja antwoordt | |
| `--yes` | Nee | Met `--fix`: past elke aangeboden oplossing toe zonder te vragen | |
| `--bundle` | Nee | Met `--compose`: schrijft ook één archief om bij een supportverzoek te voegen. Op Kubernetes schrijft `diagnose.sh --bundle` het | |

### `oneuptime logs`

Vraagt applicatielogs op en volgt ze live met filters voor service, ernst, tijdsbestek en tekstzoeken.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Optie | Verplicht | Wat het is | Standaard |
| --- | --- | --- | --- |
| `--service <name>` | Nee | Filter op servicenaam of UUID | |
| `--severity <level>` | Nee | Filter op ernst: `Trace`, `Debug`, `Information`, `Warning`, `Error` of `Fatal` | |
| `--since <duration>` | Nee | Relatieve duur zoals `15m`, `1h`, `24h`, `7d`, of een ISO-tijdstempel | `1h` |
| `--search <text>` | Nee | Filter logberichten die deze tekst bevatten | |
| `--limit <n>` | Nee | Maximaal aantal logregels per aanvraag | `50` |
| `-f, --follow` | Nee | Blijf polling uitvoeren voor nieuwe logs tot onderbreking | |
| `--interval <seconds>` | Nee | Polling-interval in seconden wanneer `--follow` actief is. Na elke poll zonder nieuwe logs verdubbelt de wachttijd, tot 30 seconden, en gaat terug naar dit interval zodra er nieuwe logs binnenkomen | `2` |

### `oneuptime completion`

Genereert een shell-aanvulscript voor `bash`, `zsh`, `fish` of `powershell`. Het script vult de opdrachten aan, de subopdrachten van een resource, de vlaggen van elke opdracht, de formaten die `-o` aanneemt, en de shells. Na `--context`, `context use` en `context delete` biedt het de contexten aan die in `~/.oneuptime/config.json` zijn opgeslagen. Het leest die op het moment dat je aanvult, met `jq`, of met `node` waar `jq` ontbreekt, zodat ook een context wordt aangeboden die je hebt opgeslagen nadat je het script laadde.

```bash
oneuptime completion <shell>
```

| Argument | Verplicht | Wat het is |
| --- | --- | --- |
| `<shell>` | Ja | Doelshell: `bash`, `zsh`, `fish` of `powershell` |

Laad het script in het opstartbestand van je shell:

| Shell | Toe te voegen regel |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Drukt de versie van de CLI af, net als `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Toont de hulp van de CLI, of die van een opdracht.

```bash
oneuptime help [command]
```

## Omgevingsvariabelen

| Variabele | Wat hij doet |
| --- | --- |
| `ONEUPTIME_API_KEY` | De API-sleutel, als geen vlag `--api-key` er een geeft |
| `ONEUPTIME_URL` | Het adres van je OneUptime, als geen vlag `--url` er een geeft |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | De telemetrie-ingestiesleutel waarmee `oneuptime deploy`, `oneuptime dbt upload` en `oneuptime dsym upload` schrijven, als geen vlag `--ingestion-key` er een geeft |
| `NO_COLOR` | Ingesteld op een willekeurige waarde, zet hij kleuren uit |

## Bestanden

| Bestand | Wat het bevat |
| --- | --- |
| `~/.oneuptime/config.json` | De opgeslagen contexten, hun API-sleutels en de huidige context |

## Exitcodes

| Code | Betekenis |
| --- | --- |
| `0` | Het is gelukt |
| `1` | Het is mislukt: OneUptime weigerde het verzoek, of de opdracht was fout |
| `2` | Geen bruikbare API-sleutel: niet gevonden, ongeldig of onder zijn abonnement |
| `3` | Niet gevonden: OneUptime antwoordde `404` |

Zie [Exitcodes](/docs/cli/scripting#exitcodes) voor voorbeelden.

## Volgende stappen

:::cards
- [CLI – Overzicht](/docs/cli/index): De CLI installeren en je eerste opdrachten uitvoeren.
- [Bewerkingen op bronnen](/docs/cli/resource-operations): Voorbeelden van elke bewerking.
- [Scripting en CI/CD](/docs/cli/scripting): De CLI in scripts en pipelines.
:::

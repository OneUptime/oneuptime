# Kommandoreference

Hver kommando i CLI'en `oneuptime` med dens argumenter, indstillinger og standardværdier. Føj `--help` til en hvilken som helst kommando for at se det samme i din terminal.

:::cards
- [Globale indstillinger](#globale-indstillinger): De indstillinger, hver kommando tager.
- [Login og kontekster](#login-og-kontekster): login og context-kommandoerne.
- [Ressourcekommandoer](#ressourcekommandoer): Hver ressources operationer, felter og handlinger.
- [Andre kommandoer](#andre-kommandoer): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version og help.
:::

## Kommandoerne

```mermaid title="Kommandoerne i CLI'en oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>og hver ressource"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Globale indstillinger

| Indstilling | Hvad den gør | Standard |
| --- | --- | --- |
| `--api-key <key>` | API-nøglen til denne kommando | `ONEUPTIME_API_KEY`, derefter kontekstens nøgle |
| `--url <url>` | Adressen på din OneUptime til denne kommando | `ONEUPTIME_URL`, derefter kontekstens URL |
| `--context <name>` | Den gemte kontekst, der bruges til denne kommando | Den aktuelle kontekst |
| `-o, --output <format>` | `json`, `table`, `wide` eller `yaml` | `table` i en terminal, `json` i en pipe |
| `--json` | Det samme som `-o json` | |
| `-q, --quiet` | Udskriver kun ressource-id'er, ét pr. linje | |
| `--no-color` | Udskriver uden farver | Farver, medmindre `NO_COLOR` er sat |
| `-V, --version` | Udskriver CLI'ens version | |
| `-h, --help` | Viser hjælpen til en kommando | |

Indstillingerne står før eller efter kommandoen: `oneuptime --context staging incident list` og `oneuptime incident list --context staging` gør det samme.

Hver kommando tager `-o` og `--json`, så tabellerne nedenfor udelader dem. En kommando, hvis svar er en sætning, for eksempel `delete`, udskriver sætningen, medmindre `-o json` eller `--json` beder om JSON: se [Outputformater](/docs/cli/output-formats#json).

## Login og kontekster

### `oneuptime login`

Bekræfter og gemmer en API-nøgle og en adresse som en kontekst og gør den til den aktuelle. Se [Log ind](/docs/cli/authentication#log-ind).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument eller indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `[api-key]` | Nej | En API-nøgle til dit projekt (spørges om, hvis udeladt) | |
| `[instance-url]` | Nej | Adressen på din OneUptime, for eksempel `https://oneuptime.com` | |
| `--context-name <name>` | Nej | Navnet, konteksten gemmes under | `default` |
| `--api-key-stdin` | Nej | Læs API-nøglen fra standardinput | |
| `--skip-verify` | Nej | Gem legitimationsoplysninger uden at validere dem mod OneUptime | |

### `oneuptime context list`

Viser de gemte kontekster; `*` markerer den aktuelle. API-nøgler vises aldrig: JSON giver hver konteksts `name`, `apiUrl` og `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Gør en gemt kontekst til den aktuelle.

```bash
oneuptime context use <name>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<name>` | Ja | Navnet på en gemt kontekst |

### `oneuptime context current`

Viser den aktuelle konteksts navn og URL og dens API-nøgle, skjult bortset fra de første fire og sidste fire tegn.

```bash
oneuptime context current
```

### `oneuptime context delete`

Sletter en gemt kontekst. Var det den aktuelle, bliver den første tilbageværende kontekst den aktuelle.

```bash
oneuptime context delete <name>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<name>` | Ja | Navnet på en gemt kontekst |

## Ressourcekommandoer

`<resource>` er kommandoen til en slags post fra tabellen under [Ressourcer](#ressourcer), for eksempel `incident` eller `monitor`. En ressource har de operationer, som API'et tager for den, de fleste alle syv, og `oneuptime <resource> --help` viser dens egne. Se [Ressourceoperationer](/docs/cli/resource-operations) for eksempler.

### `oneuptime <resource> list`

Viser poster, de nyeste først. Etiketter vises i stedet efter navn, nummererede etiketter først (`2. Team` før `10. Owner`). Poster, du ordner ved at trække dem, som hændelsestilstande, vises i den rækkefølge.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Indstilling | Hvad den gør | Standard |
| --- | --- | --- |
| `--query <json>` | Et filter som JSON | Hver post, nøglen må læse |
| `--limit <n>` | Det største antal poster, der returneres, op til 10.000 | `10` |
| `--skip <n>` | Hvor mange poster der springes over først | `0` |
| `--sort <json>` | Rækkefølgen som JSON: `{"<field>":"ASC"}` eller `{"<field>":"DESC"}` | De nyeste først |
| `--fields <names>` | De felter, der skal returneres, adskilt af kommaer; et felt i en tilknyttet post efter et punktum, som i `currentIncidentState.name` | Hvert felt, nøglen må læse |
| `--all` | Hver post, der matcher, 100 ad gangen, op til 100.000, i stedet for `--limit` og `--skip`. Kun poster: telemetri har ingen `--all` | |

### `oneuptime <resource> get`

Læser én post.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument eller indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID, et UUID |
| `--fields <names>` | Nej | De felter, der skal returneres, adskilt af kommaer. Standard: hvert felt, nøglen må læse |

### `oneuptime <resource> create`

Opretter en post og udskriver den.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `--<field> <value>` | De felter, en oprettelse skal angive | Et felts værdi: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` viser dem. Kun poster |
| `--data <json>` | Nej | Posten som JSON |
| `--file <path>` | Nej | En JSON-fil med posten. Angivet sammen med `--data` bruges filen |

Flagene lægges oven på `--data` eller `--file`. Et felt, der nævner en person ved bruger-ID, har også et flag, der nævner personen ved e-mailadresse: `--user-email` ved siden af `--user-id`.

### `oneuptime <resource> update`

Ændrer de felter, du angiver.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument eller indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--<field> <value>` | Nej | Et felt, der skal ændres: `oneuptime <resource> update --help` viser dem. Kun poster |
| `--data <json>` | Nej | De felter, der skal ændres, som JSON |
| `--file <path>` | Nej | En JSON-fil med de felter, der skal ændres. Angivet sammen med `--data` bruges filen |

### `oneuptime <resource> delete`

Sletter en post. Beder om bekræftelse i en terminal og kræver `--force` eller `-y` i ikke-interaktiv tilstand.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument eller indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--force` | Nej | Spring bekræftelse over (påkrævet i ikke-interaktiv tilstand) |
| `-y, --yes` | Nej | Spring bekræftelse over (alias for `--force`) |
| `--workflows-run-as <value>` | Nej | Kun brugerdefinerede roller: hvad de arbejdsgange, der kører som rollen, kører som, når den er slettet, `Default` eller `CustomRole`. En rolle, som arbejdsgange kører som, slettes kun med den |
| `--workflows-run-as-custom-role-id <id>` | Nej | Kun brugerdefinerede roller: med `--workflows-run-as CustomRole` den anden brugerdefinerede rolle, de kører som |

### `oneuptime <resource> count`

Tæller poster og udskriver tallet.

```bash
oneuptime <resource> count [--query <json>]
```

| Indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `--query <json>` | Nej | Et filter som JSON. Uden et filter hver post, nøglen må læse |

### `oneuptime <resource> count-by-group`

Tæller poster efter værdierne i et til tre felter og udskriver en række for hver værdi med dens antal, de største først, op til 1.000 rækker.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `--group-by <fields>` | Ja | Et til tre felter adskilt af kommaer, for eksempel `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` viser de felter, en ressource grupperer efter |
| `--query <json>` | Nej | Et filter som JSON. Uden et filter hver post, nøglen må læse |

### `oneuptime <resource> fields`

Viser ressourcens felter: hvad hvert bruges til, dets type, om en oprettelse skal angive det, og det flag, der sætter det. Den læser dem fra selve CLI'en, uden API-nøgle og uden anmodning.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Flytter en hændelse, en advarsel eller en episode af en af dem til dit projekts bekræftet-tilstand, som knappen i dashboardet gør. En post, der allerede er bekræftet eller videre, forbliver, som den er.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> resolve`

Flytter en hændelse, en advarsel eller en episode af en af dem til dit projekts løst-tilstand.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> start`

Flytter en vedligeholdelseshændelse til dit projekts igangværende tilstand.

```bash
oneuptime <resource> start <id>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Begivenhedens ID |

### `oneuptime <resource> end`

Flytter en vedligeholdelseshændelse til dit projekts afsluttet-tilstand.

```bash
oneuptime <resource> end <id>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Begivenhedens ID |

### `oneuptime <resource> add-note`

Tilføjer en note til en hændelse, en advarsel, en episode af en af dem eller en vedligeholdelseshændelse.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument eller indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--note <markdown>` | Ja | Noten i Markdown |
| `--public` | Nej | Slår den op på postens statussider, hvor dens abonnenter får besked. Kun hændelser, deres episoder og planlagt vedligeholdelse |

### `oneuptime <resource> breakdown`

Kun `cloud-cost`. Hvad skyerne kostede i en periode, opdelt som **Cloud → Forbrug → Omkostninger** opdeler det, med perioden før ved siden af hver linje: efter tjeneste, region, konto, ressource, App Platforms-miljø, app, en tags værdi eller en omkostningsvisnings grupper. Den læser, som nøglen må læse omkostningerne. Se [Rapporter og eksporter](/docs/telemetry/cloud-costs#rapporter-og-eksporter).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--by <dimension>` | Nej | Hvad forbruget opdeles efter: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` eller `group` | `service` |
| `--tag-key <key>` | Med `--by tag` | Det tag, hvis værdier forbruget opdeles efter, f.eks. `team` | |
| `--view <id>` | Med `--by group` | Den omkostningsvisning, hvis grupper forbruget opdeles efter | |
| `--period <period>` | Nej | De dage, der læses: `this-month`, `last-month`, `last-week` eller `last-30-days`, efter UTC-kalenderen | `this-month` |
| `--start-date <date>` | Nej | Den første dag, f.eks. `2026-11-01`, i stedet for `--period` | |
| `--end-date <date>` | Nej | Den sidste dag, f.eks. `2026-11-30`, sammen med `--start-date` | |
| `--account <id...>` | Nej | Kun denne cloudkontos omkostninger; gentag for flere | Alle konti |
| `--currency <code>` | Nej | Valutaen, f.eks. `USD` | Den, de fleste af dine konti faktureres i |
| `--basis <basis>` | Nej | Omkostningsgrundlaget: `billed`, `amortized` eller `net` | Projektets |
| `--no-compare` | Nej | Udelader perioden før | |
| `--csv` | Nej | Udskriver den CSV, som **Download CSV** på siden Omkostninger giver | |

### `oneuptime <resource> export`

Kun `cloud-cost`. Alle en periodes omkostninger som en FOCUS 1.2-fil til økonomiværktøjer, der læser FOCUS. Højst 93 dage ad gangen. Se [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--period <period>` | Nej | De dage, der eksporteres: `this-month`, `last-month`, `last-week` eller `last-30-days` | `last-month` |
| `--start-date <date>` | Nej | Den første dag, f.eks. `2026-10-01`, i stedet for `--period` | |
| `--end-date <date>` | Nej | Den sidste dag, f.eks. `2026-12-31`, sammen med `--start-date` | |
| `--account <id...>` | Nej | Kun denne cloudkontos omkostninger; gentag for flere | Alle konti |
| `--file <path>` | Nej | Skriver filen hertil | Standardoutput |

### Ressourcer

Hver ressource i OneUptime-API'et er en kommando med de operationer, som API'et tager for den, `fields` og handlingerne for de poster, der har dem:

{{CLI_RESOURCE_COMMANDS}}

CLI'en udgives sammen med OneUptime, så `oneuptime resources` viser kommandoerne i den version, du har installeret.

### API-anmodninger

Hver operation er én anmodning til API'et med nøglen i headeren `APIKey`. `<path>` er ressourcens API-sti fra `oneuptime resources`: `/incident` for `incident`, `/on-call-duty-policy` for `on-call-policy`.

| Operation | Anmodning | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` og `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Ingen, eller `miscDataProps` med `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` og `groupBy` |

En handling læser dit projekts tilstande og posten og opretter så en række i postens tilstandstidslinje, som knappen i dashboardet gør: `acknowledge` på en hændelse opretter en `incident-state-timeline`. `add-note` opretter en `incident-internal-note`, eller med `--public` en `incident-public-note`. Et e-mailflag viser først projektets teammedlemmer med den adresse. Når OneUptime afviser et felt, som nøglen ikke må læse, spørger en liste eller en læsning igen uden feltet.

## Andre kommandoer

### `oneuptime deploy`

Registrerer en udrulning eller en anden ændring fra en pipeline: den tegnes på tjenestens grafer og læses af OneUptime AI, når den undersøger en hændelse. Den skriver med en telemetri-indtagelsesnøgle, ikke en API-nøgle. Se [Udrulninger og ændringer](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nej | Den tjeneste, der blev udrullet | En ændring for hele projektet |
| `--service-version <version>` | Nej | Den udrullede version | |
| `--previous-version <version>` | Nej | Den version, den erstattede | |
| `--commit <sha>` | Nej | Den udrullede commit | |
| `--repository <url>` | Nej | Det repository, committen ligger i | |
| `--branch <name>` | Nej | Den udrullede branch | |
| `--pull-request <number>` | Nej | Den udrullede pull request | |
| `--environment <name>` | Nej | Det miljø, der blev udrullet til | |
| `--title <title>` | Nej | Ændringens titel; en anden slags end en udrulning skal have en | `Deploy <version>` |
| `--description <text>` | Nej | Detaljer om ændringen | |
| `--type <type>` | Nej | Typen af ændring, for eksempel `config-change` eller `rollback` | `deployment` |
| `--time <time>` | Nej | Hvornår det skete, for eksempel `2026-10-19T10:00:00Z` | Nu |
| `--attribute <key=value...>` | Nej | Flere attributter som `key=value`, én eller flere | |
| `--ingestion-key <key>` | Nej | En telemetri-indtagelsesnøgle til projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Sender et dbt-projekts artefakter efter et build, fra CI eller et dbt Cloud-job, til Dataobservabilitet. Projektets modeller vises på de tabeller, de bygger, med deres afstamning, dets tests vises ved siden af OneUptimes tjek og kan udløse advarsler, og hvert build er en kørsel af projektets pipeline. Den læser `manifest.json` og `run_results.json` fra dbt's målmappe, sender kun det, som Dataobservabilitet læser af dem, og skriver med en telemetri-indtagelsesnøgle, ikke en API-nøgle. Siden Dokumentation under Dataobservabilitet i dit dashboard viser den i et CI-job.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--target-path <dir>` | Nej | Den mappe, som dbt skrev sine artefakter til | `target` |
| `--manifest <file>` | Nej | Det manifest, der sendes | `manifest.json` i målmappen |
| `--run-results <file>` | Nej | De kørselsresultater, der sendes | `run_results.json` i målmappen |
| `--project <name>` | Nej | dbt-projektets navn, kun nødvendigt, når der ikke sendes et manifest | Manifestets projekt |
| `--ingestion-key <key>` | Nej | En telemetri-indtagelsesnøgle til projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Sender en iOS-apps dSYMs efter et build, fra CI eller en byggefase i Xcode, så stakrammerne i dens nedbrud og hængninger under **Undtagelser** navngives efter deres funktioner og grupperes efter dem fra den ene udgivelse til den næste. Den læser hver dSYM på din maskine: en `.dSYM`-pakke, en mappe med dem, såsom et arkivs `dSYMs`-mappe, en zip med dem, som App Store Connect leverer dem, eller en dSYM's DWARF-fil. Den sender kun hver binærfils UUID, arkitektur og funktionsnavne og skriver med en telemetri-indtagelsesnøgle, ikke en API-nøgle. En binærfil, hvis funktionssymboler er fjernet, udelades med en advarsel. Når OneUptime har travlt og beder den vente, venter den så længe, som den bliver bedt om, højst et minut, og sender dem igen; efter femte forsøg fejler den. Se [Upload dine dSYM'er](/docs/rum/mobile-setup#upload-dine-dsymer).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--app <name>` | Nej | Den app, de hører til, som dens `service.name`, gemt ved siden af dem | |
| `--ingestion-key <key>` | Nej | En telemetri-indtagelsesnøgle til projektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Får projektets datatjek til at matche en YAML-fil, så de opbevares i et repository og gennemgås som kode. En fejl et vilkårligt sted i filen anvender intet og afslutter med en fejl. Filens format står i [Kontroller og afstemninger](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--dry-run` | Nej | Viser, hvad der ville ændre sig, og ændrer intet | Fra |
| `--prune` | Nej | Sletter tjek, som en tidligere apply har oprettet, og som filen ikke længere nævner | Fra |

### `oneuptime whoami`

Viser den URL og den API-nøgle, som den næste kommando vil bruge, med nøglen maskeret, og den kontekst, de kommer fra. Uden `--check` kalder den ikke OneUptime. Se [Tjek, hvad CLI'en vil bruge](/docs/cli/authentication#tjek-hvad-clien-vil-bruge).

```bash
oneuptime whoami [--check]
```

| Indstilling | Påkrævet | Hvad det er |
| --- | --- | --- |
| `--check` | Nej | Spørger OneUptime, om den tager imod nøglen, og viser nøglens projekt, din OneUptimes version og CLI'ens |

### `oneuptime resources`

Viser hver slags post, som CLI'en har en kommando til: dens kommando, navne i ental og flertal, type og API-sti og det samlede antal. JSON giver for hver `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` og `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--type <type>` | Nej | `database` for poster, `analytics` for telemetri | Begge |
| `--search <term>` | Nej | Filtrerer ressourcer efter kommandonavn, entals- eller flertalsnavn eller API-sti | |

### `oneuptime doctor`

Kontrollerer CLI-legitimationsoplysninger, servertilgængelighed, versionsmatch mellem CLI og server, godkendelse og, med en master-API-nøgle, hvad serverens egne tjek har fundet: de fund, OneUptime-tilstand viser i Admin Dashboard, fra `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Tjekket `server-health` fejler, når serveren viser et fund, der skal rettes, f.eks. at PostgreSQL ikke svarer, og kommandoen afslutter så med kode 1. Det advarer, når et fund kun er værd at se på, eller når et af serverens tjek ikke kunne køre, og det består kun, når serveren intet fandt galt. Hvert fund skrives under tjekket med sin rettelse. Med enhver anden API-nøgle springes tjekket over.

Med `--json` har tjekket `server-health` en liste `findings`, hvor hvert fund har serverens faste `id` (f.eks. `postgres` eller `setup-email`), `level` (`fix` eller `warn`), `title`, `sentence`, `fix` og `link` (siden i Admin Dashboard eller vejledningen, hvor det rettes), og en liste `unchecked` over de tjek, der ikke kunne køre, hver med `check`, `title` og `sentence`.

Med `--compose` eller `--kubernetes` tjekker den selve en installation, uden API-nøgle. `--compose` kører tjekkene i `npm run doctor` i den mappe, OneUptime blev installeret i med Docker Compose, den angivne eller den aktuelle: den mappes egne tjek, altså altid dem fra den udgivelse, der er installeret dér. Den kører dem med den `node`, der ligger i din `PATH`, ligesom `npm run doctor` gør. `--kubernetes` tjekker den Helm-release, som `kubectl` når, på enhver computer med `kubectl`, Windows medregnet, uden bash, jq eller curl: hver pod, og hvorfor en ikke starter eller bliver ved med at genstarte, de noder, de kører på, en opgraderings migrate-Job, PersistentVolumeClaims, autoskalering, hvad chartet fandt i dine values, hvad OneUptime selv siger er galt, spurgt inde i app-podden, og om den adresse, folk åbner, når denne OneUptime fra din computer med et certifikat, som computeren stoler på. `--context` angiver kubectl-konteksten dér, ligesom `--kube-context` gør. `diagnose.sh` tjekker stadig databaserne inde fra deres pods, ressourceforbruget og ingressen og skriver supportpakken.

Begge udskriver det, de fandt, det værste først, hvert fund med sin rettelse, under de id'er, `npm run doctor` og `diagnose.sh` giver dem, og det, OneUptime selv siger er galt, med de samme ord. Med `--json` udskriver begge kørslen som ét JSON-dokument med én form, den, som `Scripts/Install/DoctorReport.schema.json` beskriver, hvis `tool` er `npm-run-doctor` for `--compose` og `oneuptime-doctor` for `--kubernetes`. Med `-q` udskriver de intet, når alt er i orden, og ellers kun det, der kræver opmærksomhed. Begge afslutter med `0`, når intet skal rettes, og `1`, når noget skal. `--compose` afslutter kun med `2`, når doctor selv ikke kunne køre eller blive færdig, ligesom `npm run doctor` gør: en indstilling, den ikke tager imod, en mappe uden en installeret OneUptime, en supportpakke, den ikke kunne skrive, eller en fejl i den selv. Et af OneUptimes egne tjek, der ikke kunne køre, vises dér og ændrer ikke koden. `--kubernetes` afslutter med `2`, når intet skal rettes, men et tjek ikke kunne køre, eller ingen kunne, ligesom `diagnose.sh` gør: den fik en indstilling, den ikke tager imod, der er ingen `kubectl`, klyngen kan ikke nås, den kan ikke se, hvilket namespace OneUptime kører i, Kubernetes gav ikke en tilladelse, som et tjek kræver, `kubectl` kunne ikke læse det, et tjek har brug for, `--component` nævner en komponent, som OneUptime ikke kører, eller et af OneUptimes egne tjek kunne ikke køre.

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--compose [folder]` | Nej | Tjek den OneUptime, der er installeret med Docker Compose i denne mappe, med tjekkene i `npm run doctor` | Den aktuelle mappe |
| `--kubernetes` | Nej | Tjek den OneUptime-Helm-release, som `kubectl` når | |
| `-n, --namespace <namespace>` | Nej | Med `--kubernetes`: det namespace, OneUptime kører i | Namespacet for de pods, der er mærket `appname=oneuptime` |
| `-r, --release <release>` | Nej | Med `--kubernetes`: Helm-releasen | Læses fra app-poddens labels |
| `--kube-context <context>` | Nej | Med `--kubernetes`: den kubectl-kontekst, der skal bruges | Den aktuelle kontekst |
| `--component <component>` | Nej | Med `--kubernetes`: læs kun loggene for denne komponent, f.eks. `app` eller `nginx` | Alle komponenter |
| `--all` | Nej | Vis også de tjek, der bestod | |
| `--logs` | Nej | Vis de fejl, hver komponent har logget | |
| `--since <duration>` | Nej | Med `--logs`: hvor langt tilbage der skal læses, f.eks. `30m`, `6h` eller `2d` | `1h` |
| `--reference <reference>` | Nej | Med `--compose`: vis de loglinjer, der nævner den reference, en fejlmeddelelse gav | |
| `--fix` | Nej | Med `--compose`: tilbyd hver rettelse, den kan lave, og lav den, når du svarer ja | |
| `--yes` | Nej | Med `--fix`: lav hver rettelse, den tilbyder, uden at spørge | |
| `--bundle` | Nej | Med `--compose`: skriv også ét arkiv, der kan vedhæftes en supportanmodning. På Kubernetes skriver `diagnose.sh --bundle` det | |

### `oneuptime logs`

Forespørger og følger applikationslogfiler med operatorvenlige filtre for tjeneste, alvorlighedsgrad, tidsvindue og tekstsøgning.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Indstilling | Påkrævet | Hvad det er | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nej | Filtrer efter tjenestenavn eller UUID | |
| `--severity <level>` | Nej | Filtrer efter alvorlighedsgrad: `Trace`, `Debug`, `Information`, `Warning`, `Error` eller `Fatal` | |
| `--since <duration>` | Nej | Relativ varighed såsom `15m`, `1h`, `24h`, `7d` eller et ISO-tidsstempel | `1h` |
| `--search <text>` | Nej | Filtrer logtekster, der matcher denne tekst | |
| `--limit <n>` | Nej | Maksimalt antal logposter pr. forespørgsel | `50` |
| `-f, --follow` | Nej | Fortsæt med at hente nye logfiler indtil afbrydelse | |
| `--interval <seconds>` | Nej | Forespørgselsinterval i sekunder, når `--follow` er aktiveret. Efter hver forespørgsel uden nye logfiler fordobles ventetiden, op til 30 sekunder, og den går tilbage til dette interval, når der kommer nye logfiler | `2` |

### `oneuptime completion`

Genererer et shell-fuldførelsesscript til `bash`, `zsh`, `fish` eller `powershell`. Scriptet fuldfører kommandoerne, en ressources underkommandoer, hver kommandos flag, de formater, `-o` tager, og shellene. Efter `--context`, `context use` og `context delete` tilbyder det de kontekster, der er gemt i `~/.oneuptime/config.json`. Det læser dem, når du fuldfører, med `jq`, eller med `node`, hvor der ikke er nogen `jq`, så en kontekst, du har gemt, efter at du indlæste scriptet, tilbydes også.

```bash
oneuptime completion <shell>
```

| Argument | Påkrævet | Hvad det er |
| --- | --- | --- |
| `<shell>` | Ja | Målshell: `bash`, `zsh`, `fish` eller `powershell` |

Indlæs scriptet i din shells opstartsfil:

| Shell | Linje, der skal tilføjes |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Udskriver CLI'ens version, ligesom `oneuptime --version` gør.

```bash
oneuptime version
```

### `oneuptime help`

Viser hjælpen til CLI'en eller til en kommando.

```bash
oneuptime help [command]
```

## Miljøvariabler

| Variabel | Hvad den gør |
| --- | --- |
| `ONEUPTIME_API_KEY` | API-nøglen, når intet `--api-key`-flag giver en |
| `ONEUPTIME_URL` | Adressen på din OneUptime, når intet `--url`-flag giver en |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | Den telemetri-indtagelsesnøgle, `oneuptime deploy`, `oneuptime dbt upload` og `oneuptime dsym upload` skriver med, når intet `--ingestion-key`-flag giver en |
| `NO_COLOR` | Sat til en vilkårlig værdi slår den farver fra |

## Filer

| Fil | Hvad den indeholder |
| --- | --- |
| `~/.oneuptime/config.json` | De gemte kontekster, deres API-nøgler og den aktuelle kontekst |

## Exitkoder

| Kode | Betydning |
| --- | --- |
| `0` | Det lykkedes |
| `1` | Det mislykkedes: OneUptime afviste anmodningen, eller kommandoen var forkert |
| `2` | Ingen brugbar API-nøgle: ingen fundet, ugyldig eller under sit abonnement |
| `3` | Ikke fundet: OneUptime svarede `404` |

Se [Exitkoder](/docs/cli/scripting#exitkoder) for eksempler.

## Næste skridt

:::cards
- [CLI – Oversigt](/docs/cli/index): Installér CLI'en, og kør dine første kommandoer.
- [Ressourceoperationer](/docs/cli/resource-operations): Eksempler på hver operation.
- [Scripting og CI/CD](/docs/cli/scripting): CLI'en i scripts og pipelines.
:::

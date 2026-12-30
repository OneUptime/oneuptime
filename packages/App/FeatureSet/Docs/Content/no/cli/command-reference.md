# Kommandoreferanse

Hver kommando i CLI-en `oneuptime`, med argumentene, alternativene og standardverdiene sine. Legg `--help` til en hvilken som helst kommando for å se det samme i terminalen din.

:::cards
- [Globale alternativer](#globale-alternativer): Alternativene hver kommando tar.
- [Innlogging og kontekster](#innlogging-og-kontekster): login og context-kommandoene.
- [Ressurskommandoer](#ressurskommandoer): Operasjonene, feltene og handlingene til hver ressurs.
- [Andre kommandoer](#andre-kommandoer): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version og help.
:::

## Kommandoene

```mermaid title="Kommandoene i CLI-en oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>og hver ressurs"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Globale alternativer

| Alternativ | Hva det gjør | Standard |
| --- | --- | --- |
| `--api-key <key>` | API-nøkkelen for denne kommandoen | `ONEUPTIME_API_KEY`, så kontekstens nøkkel |
| `--url <url>` | Adressen til OneUptime-en din for denne kommandoen | `ONEUPTIME_URL`, så kontekstens URL |
| `--context <name>` | Den lagrede konteksten som brukes for denne kommandoen | Den gjeldende konteksten |
| `-o, --output <format>` | `json`, `table`, `wide` eller `yaml` | `table` i en terminal, `json` i en pipe |
| `--json` | Det samme som `-o json` | |
| `-q, --quiet` | Skriver bare ut ressurs-ID-er, én per linje | |
| `--no-color` | Skriver ut uten farger | Farger, med mindre `NO_COLOR` er satt |
| `-V, --version` | Skriver ut CLI-ens versjon | |
| `-h, --help` | Viser hjelpen til en kommando | |

Alternativene står før eller etter kommandoen: `oneuptime --context staging incident list` og `oneuptime incident list --context staging` gjør det samme.

Hver kommando tar `-o` og `--json`, så tabellene nedenfor utelater dem. En kommando der svaret er en setning, for eksempel `delete`, skriver ut setningen med mindre `-o json` eller `--json` ber om JSON: se [Utdataformater](/docs/cli/output-formats#json).

## Innlogging og kontekster

### `oneuptime login`

Bekrefter og lagrer en API-nøkkel og en adresse som en kontekst, og gjør den til den aktive. Se [Logg inn](/docs/cli/authentication#logg-inn).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument eller alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `[api-key]` | Nei | En API-nøkkel til prosjektet ditt (spørres om hvis utelatt) | |
| `[instance-url]` | Nei | Adressen til OneUptime-en din, for eksempel `https://oneuptime.com` | |
| `--context-name <name>` | Nei | Navnet konteksten lagres under | `default` |
| `--api-key-stdin` | Nei | Les API-nøkkelen fra standardinndata | |
| `--skip-verify` | Nei | Lagre legitimasjon uten å validere den mot OneUptime | |

### `oneuptime context list`

Lister de lagrede kontekstene; `*` markerer den gjeldende. API-nøkler listes aldri: JSON gir `name`, `apiUrl` og `isCurrent` for hver kontekst.

```bash
oneuptime context list
```

### `oneuptime context use`

Gjør en lagret kontekst til den gjeldende.

```bash
oneuptime context use <name>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<name>` | Ja | Navnet på en lagret kontekst |

### `oneuptime context current`

Viser navnet og URL-en til den gjeldende konteksten, og API-nøkkelen dens skjult bortsett fra de fire første og fire siste tegnene.

```bash
oneuptime context current
```

### `oneuptime context delete`

Sletter en lagret kontekst. Var det den gjeldende, blir den første gjenværende konteksten gjeldende.

```bash
oneuptime context delete <name>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<name>` | Ja | Navnet på en lagret kontekst |

## Ressurskommandoer

`<resource>` er kommandoen for en type post, fra tabellen under [Ressurser](#ressurser), for eksempel `incident` eller `monitor`. En ressurs har operasjonene API-et tar for den, de fleste alle sju, og `oneuptime <resource> --help` lister dens egne. Se [Ressursoperasjoner](/docs/cli/resource-operations) for eksempler.

### `oneuptime <resource> list`

Lister poster, de nyeste først. Etiketter listes i stedet etter navn, nummererte etiketter først (`2. Team` før `10. Owner`). Poster du ordner ved å dra dem, som hendelsestilstander, listes i den rekkefølgen.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Alternativ | Hva det gjør | Standard |
| --- | --- | --- |
| `--query <json>` | Et filter, som JSON | Hver post nøkkelen kan lese |
| `--limit <n>` | Det høyeste antallet poster som returneres, opptil 10 000 | `10` |
| `--skip <n>` | Hvor mange poster som hoppes over først | `0` |
| `--sort <json>` | Rekkefølgen, som JSON: `{"<field>":"ASC"}` eller `{"<field>":"DESC"}` | De nyeste først |
| `--fields <names>` | Feltene som skal returneres, skilt med komma; et felt i en tilknyttet post etter et punktum, som i `currentIncidentState.name` | Hvert felt nøkkelen kan lese |
| `--all` | Hver post som samsvarer, 100 om gangen, opptil 100 000, i stedet for `--limit` og `--skip`. Bare poster: telemetri har ingen `--all` | |

### `oneuptime <resource> get`

Leser én post.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument eller alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID, en UUID |
| `--fields <names>` | Nei | Feltene som skal returneres, skilt med komma. Standard: hvert felt nøkkelen kan lese |

### `oneuptime <resource> create`

Oppretter en post og skriver den ut.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `--<field> <value>` | Feltene en opprettelse må oppgi | Verdien til et felt: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` lister dem. Bare poster |
| `--data <json>` | Nei | Posten som JSON |
| `--file <path>` | Nei | En JSON-fil med posten. Oppgitt sammen med `--data` brukes filen |

Flaggene legges oppå `--data` eller `--file`. Et felt som nevner en person med bruker-ID, har også et flagg som nevner personen med e-postadresse: `--user-email` ved siden av `--user-id`.

### `oneuptime <resource> update`

Endrer feltene du oppgir.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument eller alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--<field> <value>` | Nei | Et felt som skal endres: `oneuptime <resource> update --help` lister dem. Bare poster |
| `--data <json>` | Nei | Feltene som skal endres, som JSON |
| `--file <path>` | Nei | En JSON-fil med feltene som skal endres. Oppgitt sammen med `--data` brukes filen |

### `oneuptime <resource> delete`

Sletter en post. Ber om bekreftelse i en terminal og krever `--force` eller `-y` i ikke-interaktiv modus.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument eller alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--force` | Nei | Hopp over bekreftelse (påkrevd i ikke-interaktiv modus) |
| `-y, --yes` | Nei | Hopp over bekreftelse (alias for `--force`) |
| `--workflows-run-as <value>` | Nei | Bare egendefinerte roller: hva arbeidsflytene som kjører som rollen, skal kjøre som når den er slettet, `Default` eller `CustomRole`. En rolle som arbeidsflyter kjører som, slettes bare med den |
| `--workflows-run-as-custom-role-id <id>` | Nei | Bare egendefinerte roller: med `--workflows-run-as CustomRole` den andre egendefinerte rollen de kjører som |

### `oneuptime <resource> count`

Teller poster og skriver ut tallet.

```bash
oneuptime <resource> count [--query <json>]
```

| Alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `--query <json>` | Nei | Et filter, som JSON. Uten filter hver post nøkkelen kan lese |

### `oneuptime <resource> count-by-group`

Teller poster etter verdiene i ett til tre felt og skriver ut en rad for hver verdi med antallet, de største først, opptil 1 000 rader.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `--group-by <fields>` | Ja | Ett til tre felt, skilt med komma, for eksempel `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` lister feltene en ressurs grupperer etter |
| `--query <json>` | Nei | Et filter, som JSON. Uten filter hver post nøkkelen kan lese |

### `oneuptime <resource> fields`

Lister feltene til ressursen: hva hvert er til, typen, om en opprettelse må oppgi det, og flagget som setter det. Den leser dem fra selve CLI-en, uten API-nøkkel og uten forespørsel.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Flytter en hendelse, et varsel eller en episode av en av dem til prosjektets bekreftet-tilstand, slik knappen i dashbordet gjør. En post som allerede er bekreftet, eller forbi det, blir stående som den er.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> resolve`

Flytter en hendelse, et varsel eller en episode av en av dem til prosjektets løst-tilstand.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |

### `oneuptime <resource> start`

Flytter en vedlikeholdshendelse til prosjektets pågående tilstand.

```bash
oneuptime <resource> start <id>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | ID-en til hendelsen |

### `oneuptime <resource> end`

Flytter en vedlikeholdshendelse til prosjektets avsluttet-tilstand.

```bash
oneuptime <resource> end <id>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | ID-en til hendelsen |

### `oneuptime <resource> add-note`

Legger til et notat på en hendelse, et varsel, en episode av en av dem eller en vedlikeholdshendelse.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument eller alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `<id>` | Ja | Postens ID |
| `--note <markdown>` | Ja | Notatet i Markdown |
| `--public` | Nei | Publiserer det på statussidene til posten, der abonnentene får beskjed. Bare hendelser, episodene deres og planlagt vedlikehold |

### `oneuptime <resource> breakdown`

Bare `cloud-cost`. Hva skyene kostet i en periode, delt opp slik **Sky → Forbruk → Kostnader** deler det opp, med perioden før ved siden av hver linje: etter tjeneste, region, konto, ressurs, App Platforms-miljø, app, verdien til en tagg eller gruppene i en kostnadsvisning. Den leser slik nøkkelen kan lese kostnadene. Se [Rapporter og eksporter](/docs/telemetry/cloud-costs#rapporter-og-eksporter).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--by <dimension>` | Nei | Hva forbruket deles opp etter: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` eller `group` | `service` |
| `--tag-key <key>` | Med `--by tag` | Taggen som forbruket deles opp etter verdiene til, for eksempel `team` | |
| `--view <id>` | Med `--by group` | Kostnadsvisningen som forbruket deles opp etter gruppene i | |
| `--period <period>` | Nei | Dagene som leses: `this-month`, `last-month`, `last-week` eller `last-30-days`, etter UTC-kalenderen | `this-month` |
| `--start-date <date>` | Nei | Den første dagen, for eksempel `2026-11-01`, i stedet for `--period` | |
| `--end-date <date>` | Nei | Den siste dagen, for eksempel `2026-11-30`, sammen med `--start-date` | |
| `--account <id...>` | Nei | Bare kostnadene til denne skykontoen; gjenta for flere | Alle kontoer |
| `--currency <code>` | Nei | Valutaen, for eksempel `USD` | Den de fleste av kontoene dine faktureres i |
| `--basis <basis>` | Nei | Kostnadsgrunnlaget: `billed`, `amortized` eller `net` | Prosjektets |
| `--no-compare` | Nei | Utelater perioden før | |
| `--csv` | Nei | Skriver ut CSV-en som **Last ned CSV** på siden Kostnader gir | |

### `oneuptime <resource> export`

Bare `cloud-cost`. Alle kostnadene i en periode som en FOCUS 1.2-fil, for økonomiverktøy som leser FOCUS. Høyst 93 dager om gangen. Se [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--period <period>` | Nei | Dagene som eksporteres: `this-month`, `last-month`, `last-week` eller `last-30-days` | `last-month` |
| `--start-date <date>` | Nei | Den første dagen, for eksempel `2026-10-01`, i stedet for `--period` | |
| `--end-date <date>` | Nei | Den siste dagen, for eksempel `2026-12-31`, sammen med `--start-date` | |
| `--account <id...>` | Nei | Bare kostnadene til denne skykontoen; gjenta for flere | Alle kontoer |
| `--file <path>` | Nei | Skriver filen hit | Standard utdata |

### Ressurser

Hver ressurs i OneUptime-API-et er en kommando, med operasjonene API-et tar for den, `fields` og handlingene til postene som har dem:

{{CLI_RESOURCE_COMMANDS}}

CLI-en utgis sammen med OneUptime, så `oneuptime resources` lister kommandoene i versjonen du har installert.

### API-forespørsler

Hver operasjon er én forespørsel til API-et, med nøkkelen i headeren `APIKey`. `<path>` er ressursens API-sti, fra `oneuptime resources`: `/incident` for `incident`, `/on-call-duty-policy` for `on-call-policy`.

| Operasjon | Forespørsel | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` og `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Ingen, eller `miscDataProps` med `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` og `groupBy` |

En handling leser prosjektets tilstander og posten, og oppretter så en rad i tilstandstidslinjen til posten, slik knappen i dashbordet gjør: `acknowledge` på en hendelse oppretter en `incident-state-timeline`. `add-note` oppretter en `incident-internal-note`, eller med `--public` en `incident-public-note`. Et e-postflagg lister først prosjektets teammedlemmer med den adressen. Når OneUptime avviser et felt nøkkelen ikke kan lese, spør en liste eller en lesing på nytt uten feltet.

## Andre kommandoer

### `oneuptime deploy`

Registrerer en utrulling, eller en annen endring, fra en pipeline: den tegnes på tjenestens diagrammer og leses av OneUptime AI når den undersøker en hendelse. Den skriver med en telemetri-inntaksnøkkel, ikke en API-nøkkel. Se [Utrullinger og endringer](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nei | Tjenesten som ble rullet ut | En endring for hele prosjektet |
| `--service-version <version>` | Nei | Versjonen som ble rullet ut | |
| `--previous-version <version>` | Nei | Versjonen den erstattet | |
| `--commit <sha>` | Nei | Commiten som ble rullet ut | |
| `--repository <url>` | Nei | Repositoriet commiten ligger i | |
| `--branch <name>` | Nei | Branchen som ble rullet ut | |
| `--pull-request <number>` | Nei | Pull requesten som ble rullet ut | |
| `--environment <name>` | Nei | Miljøet det ble rullet ut til | |
| `--title <title>` | Nei | Endringens tittel; en annen type enn en utrulling trenger en | `Deploy <version>` |
| `--description <text>` | Nei | Detaljer om endringen | |
| `--type <type>` | Nei | Typen endring, for eksempel `config-change` eller `rollback` | `deployment` |
| `--time <time>` | Nei | Når det skjedde, for eksempel `2026-10-19T10:00:00Z` | Nå |
| `--attribute <key=value...>` | Nei | Flere attributter, som `key=value`, ett eller flere | |
| `--ingestion-key <key>` | Nei | En telemetri-inntaksnøkkel til prosjektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Sender artefaktene til et dbt-prosjekt etter et bygg, fra CI eller en dbt Cloud-jobb, til Dataobserverbarhet. Modellene vises på tabellene de bygger, med opphavet sitt, testene vises ved siden av OneUptimes sjekker og kan utløse varsler, og hvert bygg er en kjøring av prosjektets pipeline. Den leser `manifest.json` og `run_results.json` fra målmappen til dbt, sender bare det Dataobserverbarhet leser av dem, og skriver med en telemetri-inntaksnøkkel, ikke en API-nøkkel. Siden Dokumentasjon under Dataobserverbarhet i dashbordet ditt viser den i en CI-jobb.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--target-path <dir>` | Nei | Mappen dbt skrev artefaktene sine til | `target` |
| `--manifest <file>` | Nei | Manifestet som sendes | `manifest.json` i målmappen |
| `--run-results <file>` | Nei | Kjøringsresultatene som sendes | `run_results.json` i målmappen |
| `--project <name>` | Nei | Navnet på dbt-prosjektet, bare nødvendig når ikke noe manifest sendes | Manifestets prosjekt |
| `--ingestion-key <key>` | Nei | En telemetri-inntaksnøkkel til prosjektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Sender dSYM-ene til en iOS-app etter et bygg, fra CI eller en byggefase i Xcode, slik at stakkrammene i krasjene og hengene i **Unntak** får navn etter funksjonene sine og grupperes etter dem fra én utgivelse til den neste. Den leser hver dSYM på maskinen din: en `.dSYM`-pakke, en mappe med dem, for eksempel `dSYMs`-mappen i et arkiv, en zip med dem slik App Store Connect leverer dem, eller DWARF-filen til en dSYM. Den sender bare hver binærfils UUID, arkitektur og funksjonsnavn, og skriver med en telemetri-inntaksnøkkel, ikke en API-nøkkel. En binærfil der funksjonene er fjernet, utelates med en advarsel. Når OneUptime er opptatt og ber den vente, venter den så lenge som den blir bedt om, høyst ett minutt, og sender dem på nytt; etter femte forsøk feiler den. Se [Last opp dSYM-filene dine](/docs/rum/mobile-setup#last-opp-dsym-filene-dine).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--app <name>` | Nei | Appen de hører til, som dens `service.name`, lagret ved siden av dem | |
| `--ingestion-key <key>` | Nei | En telemetri-inntaksnøkkel til prosjektet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Får prosjektets datasjekker til å samsvare med en YAML-fil, slik at de ligger i et repositorium og gjennomgås som kode. En feil et sted i filen gjør at ingenting brukes, og kommandoen avsluttes med en feil. Formatet på filen står i [Kontroller og avstemminger](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--dry-run` | Nei | Sier hva som ville endret seg, og endrer ingenting | Av |
| `--prune` | Nei | Sletter sjekker en tidligere kjøring opprettet som filen ikke lenger nevner | Av |

### `oneuptime whoami`

Viser URL-en og API-nøkkelen som neste kommando vil bruke, med nøkkelen maskert, og konteksten de kommer fra. Uten `--check` kaller den ikke OneUptime. Se [Sjekk hva CLI-en vil bruke](/docs/cli/authentication#sjekk-hva-cli-en-vil-bruke).

```bash
oneuptime whoami [--check]
```

| Alternativ | Påkrevd | Hva det er |
| --- | --- | --- |
| `--check` | Nei | Spør OneUptime om den godtar nøkkelen, og viser prosjektet til nøkkelen, versjonen av OneUptime-en din og CLI-ens |

### `oneuptime resources`

Lister hver type post CLI-en har en kommando for: kommandoen, navnene i entall og flertall, typen og API-banen, og totalen. JSON gir `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` og `actions` for hver.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--type <type>` | Nei | `database` for poster, `analytics` for telemetri | Begge |
| `--search <term>` | Nei | Filtrerer ressurser etter kommandonavn, entalls- eller flertallsnavn, eller API-sti | |

### `oneuptime doctor`

Sjekker CLI-legitimasjon, servertilgjengelighet, versjonssamsvar mellom CLI og server, autentisering og, med en master-API-nøkkel, hva serverens egne sjekker fant: funnene OneUptime-tilstand viser i Admin Dashboard, fra `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Sjekken `server-health` feiler når serveren viser et funn som må rettes, for eksempel at PostgreSQL ikke svarer, og kommandoen avslutter da med kode 1. Den advarer når et funn bare er verdt en titt, eller når en av serverens sjekker ikke kunne kjøre, og den består bare når serveren ikke fant noe galt. Hvert funn skrives ut under sjekken med løsningen sin. Med en hvilken som helst annen API-nøkkel hoppes sjekken over.

Med `--json` har sjekken `server-health` en `findings`-liste, hver med serverens stabile `id` (for eksempel `postgres` eller `setup-email`), `level` (`fix` eller `warn`), `title`, `sentence`, `fix` og `link` (siden i Admin Dashboard eller veiledningen der det rettes), og en `unchecked`-liste over sjekkene som ikke kunne kjøre, hver med `check`, `title` og `sentence`.

Med `--compose` eller `--kubernetes` sjekker den selve installasjonen, uten API-nøkkel. `--compose` kjører sjekkene til `npm run doctor` i mappen OneUptime ble installert i med Docker Compose, den som er oppgitt, eller den gjeldende: mappens egne sjekker, altså alltid sjekkene til utgivelsen som er installert der. Den kjører dem med `node` fra `PATH`-en din, slik `npm run doctor` gjør. `--kubernetes` sjekker Helm-releasen som `kubectl` når, på enhver datamaskin med `kubectl`, Windows medregnet, uten bash, jq eller curl: hver pod og hvorfor en ikke starter eller stadig starter på nytt, nodene de kjører på, migrate-jobben til en oppgradering, PersistentVolumeClaim-ene, autoskalering, hva chartet fant i verdiene dine, hva OneUptime sier er galt med seg selv, spurt inne i app-poden, og om adressen folk åpner, når denne OneUptime fra datamaskinen din med et sertifikat datamaskinen stoler på. `--context` angir kubectl-konteksten der, slik `--kube-context` gjør. `diagnose.sh` sjekker fortsatt databasene fra innsiden av podene deres, ressursbruk og ingressen, og skriver støttepakken.

Begge skriver ut det de fant, det verste først, hvert funn med løsningen sin, under ID-ene `npm run doctor` og `diagnose.sh` gir dem, og hva OneUptime sier er galt med seg selv, med de samme ordene. Med `--json` skriver begge ut kjøringen som ett JSON-dokument med én form, den som `Scripts/Install/DoctorReport.schema.json` beskriver, der `tool` er `npm-run-doctor` for `--compose` og `oneuptime-doctor` for `--kubernetes`. Med `-q` skriver de ingenting ut når alt er i orden, og ellers bare det som trenger oppmerksomhet. Begge avslutter med `0` når ingenting må rettes, og `1` når noe må det. `--compose` avslutter bare med `2` når doctor selv ikke kunne kjøre eller fullføre, slik `npm run doctor` gjør: et alternativ den ikke tar imot, en mappe uten noen OneUptime installert, en støttepakke den ikke kunne skrive, eller en egen feil. En av OneUptimes egne sjekker som ikke kunne kjøre, står oppført der og endrer ikke koden. `--kubernetes` avslutter med `2` når ingenting må rettes, men en sjekk ikke kunne kjøre, eller ingen kunne, slik `diagnose.sh` gjør: den fikk et alternativ den ikke tar imot, det finnes ingen `kubectl`, klyngen kan ikke nås, den kan ikke se hvilket navnerom OneUptime kjører i, Kubernetes ga ikke en tillatelse som en sjekk trenger, `kubectl` kunne ikke lese det en sjekk trenger, `--component` nevner en komponent OneUptime ikke kjører, eller en av OneUptimes egne sjekker kunne ikke kjøre.

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--compose [folder]` | Nei | Sjekk OneUptime som er installert med Docker Compose i denne mappen, med sjekkene til `npm run doctor` | Den gjeldende mappen |
| `--kubernetes` | Nei | Sjekk Helm-releasen av OneUptime som `kubectl` når | |
| `-n, --namespace <namespace>` | Nei | Med `--kubernetes`: navnerommet OneUptime kjører i | Navnerommet til podene med etiketten `appname=oneuptime` |
| `-r, --release <release>` | Nei | Med `--kubernetes`: Helm-releasen | Lest fra etikettene til app-poden |
| `--kube-context <context>` | Nei | Med `--kubernetes`: kubectl-konteksten som skal brukes | Den gjeldende konteksten |
| `--component <component>` | Nei | Med `--kubernetes`: les bare loggene til denne komponenten, for eksempel `app` eller `nginx` | Alle komponenter |
| `--all` | Nei | List også opp sjekkene som besto | |
| `--logs` | Nei | Vis feilene hver komponent logget | |
| `--since <duration>` | Nei | Med `--logs`: hvor langt tilbake det skal leses, for eksempel `30m`, `6h` eller `2d` | `1h` |
| `--reference <reference>` | Nei | Med `--compose`: vis logglinjene som nevner referansen en feilmelding ga | |
| `--fix` | Nei | Med `--compose`: tilby hver retting den kan utføre, og utfør den når du svarer ja | |
| `--yes` | Nei | Med `--fix`: utfør hver retting den tilbyr, uten å spørre | |
| `--bundle` | Nei | Med `--compose`: skriv også ett arkiv å legge ved en henvendelse til brukerstøtte. På Kubernetes skriver `diagnose.sh --bundle` det | |

### `oneuptime logs`

Spør etter og følger applikasjonslogger med praktiske filtre for tjeneste, alvorlighetsgrad, tidsvindu og tekstsøk.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Alternativ | Påkrevd | Hva det er | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nei | Filtrer etter tjenestenavn eller UUID | |
| `--severity <level>` | Nei | Filtrer etter alvorlighetsgrad: `Trace`, `Debug`, `Information`, `Warning`, `Error` eller `Fatal` | |
| `--since <duration>` | Nei | Relativ varighet som `15m`, `1h`, `24h`, `7d`, eller et ISO-tidsstempel | `1h` |
| `--search <text>` | Nei | Filtrer loggmeldinger som samsvarer med denne teksten | |
| `--limit <n>` | Nei | Maksimalt antall loggoppføringer per spørring | `50` |
| `-f, --follow` | Nei | Fortsett å hente nye logger til avbrytelse | |
| `--interval <seconds>` | Nei | Spørreintervall i sekunder når `--follow` er aktivert. Etter hver spørring uten nye logger dobles ventetiden, opptil 30 sekunder, og den går tilbake til dette intervallet når nye logger kommer | `2` |

### `oneuptime completion`

Genererer et shell-fullføringsskript for `bash`, `zsh`, `fish` eller `powershell`. Skriptet fullfører kommandoene, underkommandoene til en ressurs, flaggene til hver kommando, formatene `-o` tar, og shellene. Etter `--context`, `context use` og `context delete` tilbyr det kontekstene som er lagret i `~/.oneuptime/config.json`. Det leser dem når du fullfører, med `jq`, eller med `node` der det ikke finnes noen `jq`, så en kontekst du har lagret etter at du lastet inn skriptet, tilbys også.

```bash
oneuptime completion <shell>
```

| Argument | Påkrevd | Hva det er |
| --- | --- | --- |
| `<shell>` | Ja | Målshell: `bash`, `zsh`, `fish` eller `powershell` |

Last inn skriptet i oppstartsfilen til shellet ditt:

| Shell | Linje som skal legges til |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Skriver ut CLI-ens versjon, slik `oneuptime --version` gjør.

```bash
oneuptime version
```

### `oneuptime help`

Viser hjelpen til CLI-en, eller til en kommando.

```bash
oneuptime help [command]
```

## Miljøvariabler

| Variabel | Hva den gjør |
| --- | --- |
| `ONEUPTIME_API_KEY` | API-nøkkelen, når ingen `--api-key`-flagg gir en |
| `ONEUPTIME_URL` | Adressen til OneUptime-en din, når ingen `--url`-flagg gir en |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | Telemetri-inntaksnøkkelen `oneuptime deploy`, `oneuptime dbt upload` og `oneuptime dsym upload` skriver med, når ingen `--ingestion-key`-flagg gir en |
| `NO_COLOR` | Satt til en hvilken som helst verdi slår den av farger |

## Filer

| Fil | Hva den inneholder |
| --- | --- |
| `~/.oneuptime/config.json` | De lagrede kontekstene, API-nøklene deres og den gjeldende konteksten |

## Avslutningskoder

| Kode | Betydning |
| --- | --- |
| `0` | Det virket |
| `1` | Det mislyktes: OneUptime avviste forespørselen, eller kommandoen var feil |
| `2` | Ingen brukbar API-nøkkel: ingen funnet, ugyldig eller under abonnementet sitt |
| `3` | Ikke funnet: OneUptime svarte `404` |

Se [Avslutningskoder](/docs/cli/scripting#avslutningskoder) for eksempler.

## Neste steg

:::cards
- [CLI – Oversikt](/docs/cli/index): Installer CLI-en og kjør de første kommandoene.
- [Ressursoperasjoner](/docs/cli/resource-operations): Eksempler på hver operasjon.
- [Skripting og CI/CD](/docs/cli/scripting): CLI-en i skript og pipelines.
:::

# CLI – Oversikt

OneUptime-CLI-en, `oneuptime`, administrerer OneUptime-prosjektet ditt fra en terminal eller et skript. Den lister, leser, oppretter, endrer, sletter og teller monitorer, hendelser, varsler, statussider og de andre postene som OneUptime-API-et tilbyr, med en API-nøkkel til prosjektet ditt.

:::cards
- [Slik virker CLI-en](#slik-virker-cli-en): En kommando, API-forespørslene den sender, og svaret den gir.
- [Installer CLI-en](#installer-cli-en): Installasjonsskriptet OneUptime-en din tilbyr, eller npm.
- [Kjør de første kommandoene](#kjør-de-første-kommandoene): Lagre API-nøkkelen din, sjekk den, og list deretter hendelsene dine.
- [Kommandoene i korte trekk](#kommandoene-i-korte-trekk): Hver kommando, og siden som forklarer den.
:::

## Slik virker CLI-en

De fleste kommandoene sender én forespørsel til OneUptimes REST API og skriver ut svaret; en handling som `acknowledge` sender de få som knappen i dashbordet sender. CLI-en henter API-nøkkelen og adressen til OneUptime-en din fra flagg, miljøvariabler eller en kontekst som `oneuptime login` har lagret. Nøkkelen avgjør hva en kommando kan lese og endre, nøyaktig som for API-et.

```mermaid title="Én kommando, én forespørsel"
flowchart TB
    T["Terminalen din<br/>eller en CI-jobb"] -->|"oneuptime incident list"| C["oneuptime-CLI"]
    K["API-nøkkelen og URL-en:<br/>flagg, miljø<br/>eller en lagret kontekst"] --> C
    C -->|"POST /api/incident/get-list"| A["OneUptimes REST API"]
    A -->|"postene nøkkelen<br/>kan lese, som JSON"| C
    C -->|"en tabell i en terminal,<br/>JSON i en pipe"| T
```

Hver ressurs i OneUptime-API-et er en kommando, 450 og flere, fra `incident` og `monitor` til `status-page-subscriber` og `telemetry-ingestion-key`, hver med operasjonene API-et tar for den. CLI-en utgis sammen med OneUptime, så CLI-en i versjonen til OneUptime-en din har en kommando for hver ressurs serveren din har. Kjør `oneuptime resources` for å liste dem.

## Før du begynner

- **Node.js og npm**, i en aktuell LTS-versjon, for å installere CLI-en.
- **En datamaskin CLI-en er bygget for**: Linux på x64 eller arm64 med glibc 2.38 eller nyere (som Ubuntu 24.04, Debian 13, Fedora 39 eller RHEL 10 og senere), macOS på Intel eller Apple silicon, eller Windows på x64. Alpine Linux og andre Linux-systemer uten glibc støttes ikke ennå.
- **En API-nøkkel til prosjektet ditt.** Opprett en under **Prosjektinnstillinger → Avansert → API-nøkler** med **Opprett API-nøkkel**: se [Opprett en API-nøkkel](/docs/api-reference/api-reference#opprett-en-api-nøkkel).
- **På OneUptime Cloud abonnementet Growth eller høyere.** Et prosjekts API-nøkler virker bare på det: se [API-nøkler og SCIM under abonnementet sitt](/docs/api-reference/api-reference#api-nøkler-og-scim-under-abonnementet-sitt).

## Installer CLI-en

Hver OneUptime tilbyr installasjonsskriptet til CLI-en for sin egen utgivelse: kommandoene nedenfor laster det ned fra `https://oneuptime.com`, så på en selvhostet OneUptime bytter du den ut med din URL. Skriptet lagres først som `install.sh`, slik at du kan lese det før du kjører det. Det spør OneUptime-en din om versjonen og installerer CLI-en i samme versjon med npm:

```bash
curl -fsSL https://oneuptime.com/install/cli -o install.sh
ONEUPTIME_URL=https://oneuptime.com bash install.sh
```

Eller installer pakken `@oneuptime/cli` fra npm selv. Den legger til kommandoen `oneuptime`, og `--version` skriver ut versjonen du har installert:

```bash
npm install -g @oneuptime/cli
oneuptime --version
```

Under installasjonen laster pakken ned CLI-en som er bygget for datamaskinen din fra OneUptime-utgivelsen på GitHub, og kontrollerer den mot sjekksummen pakken inneholder. Bak en proxy går den gjennom proxyen som `HTTPS_PROXY` eller npm-innstillingen `https-proxy` angir, og når vertene som `NO_PROXY` lister opp direkte. Uten tilgang til GitHub setter du `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` til et speil som har utgivelsens `oneuptime-cli-*`-filer, eller `ONEUPTIME_CLI_BINARY_PATH` til en CLI du har bygget selv.

CLI-en utgis sammen med OneUptime og har samme versjonsnummer. På en selvhostet OneUptime installerer du CLI-en i versjonen til OneUptime-en din, slik at kommandoene passer til postene serveren din har:

```bash
npm install -g @oneuptime/cli@<your-oneuptime-version>
```

> [!WARNING]
> CLI-versjoner før 14.0.64 stopper så snart de starter, med en feil som `Cannot find module 'Common/Models/DatabaseModels/Index'`. Installer 14.0.64 eller nyere med `npm install -g @oneuptime/cli@latest`. På en selvhostet OneUptime som er eldre enn 14.0.64, [oppgraderer du først OneUptime](/docs/installation/upgrading#slik-oppgraderer-du) og installerer deretter CLI-en i versjonen du oppgraderte til.

## Kjør de første kommandoene

:::steps
### Lagre API-nøkkelen din

Logg inn med nøkkelen og adressen til OneUptime-en din. CLI-en lagrer dem som en kontekst med navnet `default` og bruker den fra nå av:

```bash
oneuptime login <your-api-key> https://oneuptime.com
```

Den svarer `Logged in successfully. Context "default" is now active.` På en selvhostet OneUptime bruker du adressen dens i stedet for `https://oneuptime.com`.

### Sjekk nøkkelen

```bash
oneuptime whoami --check
```

`login` sjekker nøkkelen hos OneUptime før den lagrer den. `--check` spør: den viser prosjektet til nøkkelen, versjonen av OneUptime-en din og CLI-ens, og hva du skal installere når de to er ulike. Avviser OneUptime nøkkelen, se [Feilsøking](/docs/cli/authentication#feilsøking).

### List hendelsene dine

```bash
oneuptime incident list
```

De ti nyeste hendelsene vises som en tabell.

### Se hva mer du kan administrere

```bash
oneuptime resources
```

Listen viser hver type post du kan jobbe med, og kommandoen dens, for eksempel `monitor`, `status-page` eller `on-call-policy`. `oneuptime monitor fields` lister feltene til en monitor og flaggene som setter dem.
:::

## Kommandoene i korte trekk

| Kommando | Hva den gjør | Les mer |
| --- | --- | --- |
| `oneuptime login [api-key] [instance-url]` | Bekrefter og lagrer en API-nøkkel og en adresse som en kontekst | [Autentisering](/docs/cli/authentication#logg-inn) |
| `oneuptime context list`, `use`, `current`, `delete` | Lister, bytter, viser og sletter lagrede kontekster | [Autentisering](/docs/cli/authentication#kontekster) |
| `oneuptime whoami` | Viser URL-en og API-nøkkelen som neste kommando vil bruke, og med `--check` om OneUptime godtar nøkkelen | [Autentisering](/docs/cli/authentication#sjekk-hva-cli-en-vil-bruke) |
| `oneuptime doctor` | Sjekker legitimasjon, servertilgjengelighet og CLI-versjonssamsvar, og med en master-API-nøkkel viser den hva serverens egne sjekker fant | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-doctor) |
| `oneuptime logs` | Spør etter eller følger applikasjonslogger filtrert etter tjeneste, alvorlighetsgrad eller tid | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-logs) |
| `oneuptime completion <shell>` | Skriver ut et shell-fullføringsskript for `bash`, `zsh`, `fish` eller `powershell` | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-completion) |
| `oneuptime deploy` | Registrerer en utrulling, eller en annen endring, for diagrammer og OneUptime AI | [Utrullinger og endringer](/docs/telemetry/change-events) |
| `oneuptime data-checks apply` | Får prosjektets datasjekker til å samsvare med en fil i repositoriet ditt | [Kommandoreferanse](/docs/cli/command-reference) |
| `oneuptime dbt upload` | Sender artefaktene til et dbt-prosjekt etter et bygg til Dataobserverbarhet | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-dbt-upload) |
| `oneuptime dsym upload <paths...>` | Sender dSYM-ene til en iOS-app etter et bygg, så krasj og heng i den kan leses etter funksjon | [Mobiloppsett](/docs/rum/mobile-setup#last-opp-dsym-filene-dine) |
| `oneuptime <resource> list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group` | Jobber med én type post | [Ressursoperasjoner](/docs/cli/resource-operations) |
| `oneuptime <resource> fields` | Lister feltene til en ressurs og flaggene som setter dem | [Ressursoperasjoner](/docs/cli/resource-operations#se-feltene-til-en-ressurs) |
| `oneuptime <resource> acknowledge`, `resolve`, `start`, `end`, `add-note` | Gjør det knappene i dashbordet gjør på hendelser, varsler og planlagt vedlikehold | [Ressursoperasjoner](/docs/cli/resource-operations#bekreft-løs-og-legg-til-notater) |
| `oneuptime <resource> breakdown`, `export` | Deler opp skyforbruket i en periode, eller eksporterer det som en FOCUS 1.2-fil, for `cloud-cost` | [Rapporter og eksporter](/docs/telemetry/cloud-costs#rapporter-og-eksporter) |
| `oneuptime resources` | Lister typene poster med kommandoene deres | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-resources) |
| `oneuptime version` | Skriver ut CLI-ens versjon | [Kommandoreferanse](/docs/cli/command-reference#oneuptime-version) |
| `oneuptime help [command]` | Viser hjelpen til en kommando | [Få hjelp](#få-hjelp) |

## Globale alternativer

Disse alternativene virker med hver kommando, før eller etter den:

| Alternativ | Hva det gjør |
| --- | --- |
| `--api-key <key>` | API-nøkkelen for denne kommandoen, i stedet for den lagrede |
| `--url <url>` | Adressen til OneUptime-en din for denne kommandoen |
| `--context <name>` | En lagret kontekst for denne kommandoen, i stedet for den gjeldende |
| `-o, --output <format>` | `table`, `json` eller `wide`, `yaml`: se [Utdataformater](/docs/cli/output-formats) |
| `--json` | Det samme som `-o json` |
| `-q, --quiet` | Skriver bare ut ressurs-ID-er, én per linje |
| `--no-color` | Skriver ut uten farger |
| `-V, --version` | Skriver ut CLI-ens versjon |
| `-h, --help` | Viser hjelpen til kommandoen |

## Få hjelp

Hver kommando har sin egen hjelp, med argumentene, alternativene og standardverdiene sine:

```bash
oneuptime --help
oneuptime help incident
oneuptime incident list --help
```

## Neste steg

:::cards
- [Autentisering](/docs/cli/authentication): Kontekster for hvert miljø, og hvilken nøkkel en kommando bruker.
- [Ressursoperasjoner](/docs/cli/resource-operations): List, les, opprett, endre, slett og tell poster.
- [Utdataformater](/docs/cli/output-formats): Tabeller for mennesker, JSON for skript.
- [Skripting og CI/CD](/docs/cli/scripting): Avslutningskoder, jq og pipelines.
- [CLI for AI-agenter](/docs/cli/ai-agents): Når en agent kjører CLI-en, og når den bruker MCP-serveren.
- [Kommandoreferanse](/docs/cli/command-reference): Hver kommando, hvert alternativ og hver standardverdi.
:::

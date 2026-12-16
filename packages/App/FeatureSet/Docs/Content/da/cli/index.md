# CLI – Oversigt

OneUptime-CLI'en, `oneuptime`, administrerer dit OneUptime-projekt fra en terminal eller et script. Den viser, læser, opretter, ændrer, sletter og tæller monitorer, hændelser, advarsler, statussider og de andre poster, som OneUptime-API'et tilbyder, med en API-nøgle til dit projekt.

:::cards
- [Sådan virker CLI'en](#sådan-virker-clien): En kommando, de API-anmodninger, den sender, og dens svar.
- [Installér CLI'en](#installér-clien): Installationsscriptet, som din OneUptime stiller til rådighed, eller npm.
- [Kør dine første kommandoer](#kør-dine-første-kommandoer): Gem din API-nøgle, tjek den, og vis så dine hændelser.
- [Kommandoerne på et øjeblik](#kommandoerne-på-et-øjeblik): Hver kommando, og siden der forklarer den.
:::

## Sådan virker CLI'en

De fleste kommandoer sender én anmodning til OneUptimes REST API og udskriver svaret; en handling som `acknowledge` sender de få, som knappen i dashboardet sender. CLI'en tager API-nøglen og adressen på din OneUptime fra flag, miljøvariabler eller en kontekst, som `oneuptime login` har gemt. Nøglen afgør, hvad en kommando må læse og ændre, præcis som for API'et.

```mermaid title="Én kommando, én anmodning"
flowchart TB
    T["Din terminal<br/>eller et CI-job"] -->|"oneuptime incident list"| C["oneuptime-CLI"]
    K["API-nøglen og URL'en:<br/>flag, miljø<br/>eller en gemt kontekst"] --> C
    C -->|"POST /api/incident/get-list"| A["OneUptimes REST API"]
    A -->|"de poster, nøglen<br/>må læse, som JSON"| C
    C -->|"en tabel i en terminal,<br/>JSON i en pipe"| T
```

Hver ressource i OneUptime-API'et er en kommando, 450 og flere, fra `incident` og `monitor` til `status-page-subscriber` og `telemetry-ingestion-key`, hver med de operationer, som API'et tager for den. CLI'en udgives sammen med OneUptime, så CLI'en i din OneUptimes version har en kommando for hver ressource, din server har. Kør `oneuptime resources` for at vise dem.

## Før du begynder

- **Node.js og npm**, i en aktuel LTS-version, til at installere CLI'en.
- **En computer, som CLI'en er bygget til**: Linux på x64 eller arm64 med glibc 2.38 eller nyere (såsom Ubuntu 24.04, Debian 13, Fedora 39 eller RHEL 10 og senere), macOS på Intel eller Apple silicon, eller Windows på x64. Alpine Linux og andre Linux-systemer uden glibc understøttes endnu ikke.
- **En API-nøgle til dit projekt.** Opret en under **Projektindstillinger → Avanceret → API-nøgler** med **Opret API-nøgle**: se [Opret en API-nøgle](/docs/api-reference/api-reference#opret-en-api-nøgle).
- **På OneUptime Cloud abonnementet Growth eller højere.** Et projekts API-nøgler virker kun på det: se [API-nøgler og SCIM under deres abonnement](/docs/api-reference/api-reference#api-nøgler-og-scim-under-deres-abonnement).

## Installér CLI'en

Hver OneUptime stiller CLI'ens installationsscript til rådighed for sin egen udgivelse: kommandoerne nedenfor henter det fra `https://oneuptime.com`, så på en selvhostet OneUptime skal du erstatte den med din URL. Scriptet gemmes først som `install.sh`, så du kan læse det, før du kører det. Det spørger din OneUptime om dens version og installerer CLI'en i samme version med npm:

```bash
curl -fsSL https://oneuptime.com/install/cli -o install.sh
ONEUPTIME_URL=https://oneuptime.com bash install.sh
```

Eller installér selv pakken `@oneuptime/cli` fra npm. Den tilføjer kommandoen `oneuptime`, og `--version` udskriver den version, du har installeret:

```bash
npm install -g @oneuptime/cli
oneuptime --version
```

Under installationen henter pakken den CLI, der er bygget til din computer, fra OneUptime-udgivelsen på GitHub og kontrollerer den mod den checksum, pakken indeholder. Bag en proxy går den gennem den proxy, som `HTTPS_PROXY` eller npm's indstilling `https-proxy` angiver, og når de værter, som `NO_PROXY` angiver, direkte. Uden adgang til GitHub kan du sætte `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` til et spejl, der har udgivelsens `oneuptime-cli-*`-filer, eller `ONEUPTIME_CLI_BINARY_PATH` til en CLI, du selv har bygget.

CLI'en udgives sammen med OneUptime og har det samme versionsnummer. På en selvhostet OneUptime skal du installere CLI'en i din OneUptimes version, så dens kommandoer passer til de poster, din server har:

```bash
npm install -g @oneuptime/cli@<your-oneuptime-version>
```

> [!WARNING]
> CLI-versioner før 14.0.64 stopper, så snart de starter, med en fejl som `Cannot find module 'Common/Models/DatabaseModels/Index'`. Installér 14.0.64 eller nyere med `npm install -g @oneuptime/cli@latest`. På en selvhostet OneUptime, der er ældre end 14.0.64, skal du først [opgradere OneUptime](/docs/installation/upgrading#sådan-opgraderer-du) og derefter installere CLI'en i den version, du opgraderede til.

## Kør dine første kommandoer

:::steps
### Gem din API-nøgle

Log ind med nøglen og adressen på din OneUptime. CLI'en gemmer dem som en kontekst ved navn `default` og bruger den fremover:

```bash
oneuptime login <your-api-key> https://oneuptime.com
```

Den svarer `Logged in successfully. Context "default" is now active.` På en selvhostet OneUptime bruger du dens adresse i stedet for `https://oneuptime.com`.

### Tjek nøglen

```bash
oneuptime whoami --check
```

`login` tjekker nøglen hos OneUptime, før den gemmer den. `--check` spørger: den viser nøglens projekt, din OneUptimes version og CLI'ens, og hvad du skal installere, når de to er forskellige. Afviser OneUptime nøglen, så se [Fejlfinding](/docs/cli/authentication#fejlfinding).

### Vis dine hændelser

```bash
oneuptime incident list
```

De ti nyeste hændelser vises som en tabel.

### Se, hvad du ellers kan administrere

```bash
oneuptime resources
```

Listen viser hver slags post, du kan arbejde med, og dens kommando, for eksempel `monitor`, `status-page` eller `on-call-policy`. `oneuptime monitor fields` viser en monitors felter og de flag, der sætter dem.
:::

## Kommandoerne på et øjeblik

| Kommando | Hvad den gør | Læs mere |
| --- | --- | --- |
| `oneuptime login [api-key] [instance-url]` | Bekræfter og gemmer en API-nøgle og en adresse som en kontekst | [Godkendelse](/docs/cli/authentication#log-ind) |
| `oneuptime context list`, `use`, `current`, `delete` | Viser, skifter, oplyser og sletter gemte kontekster | [Godkendelse](/docs/cli/authentication#kontekster) |
| `oneuptime whoami` | Viser den URL og API-nøgle, som den næste kommando vil bruge, og med `--check` om OneUptime tager imod nøglen | [Godkendelse](/docs/cli/authentication#tjek-hvad-clien-vil-bruge) |
| `oneuptime doctor` | Kontrollerer legitimationsoplysninger, servertilgængelighed og versionsmatch for CLI og viser med en master-API-nøgle, hvad serverens egne tjek har fundet | [Kommandoreference](/docs/cli/command-reference#oneuptime-doctor) |
| `oneuptime logs` | Forespørger eller følger applikationslogfiler filtreret efter tjeneste, alvorlighedsgrad eller tid | [Kommandoreference](/docs/cli/command-reference#oneuptime-logs) |
| `oneuptime completion <shell>` | Udskriver et shell-fuldførelsesscript til `bash`, `zsh`, `fish` eller `powershell` | [Kommandoreference](/docs/cli/command-reference#oneuptime-completion) |
| `oneuptime deploy` | Registrerer en udrulning eller en anden ændring til grafer og OneUptime AI | [Udrulninger og ændringer](/docs/telemetry/change-events) |
| `oneuptime data-checks apply` | Får projektets datatjek til at matche en fil i dit repository | [Kommandoreference](/docs/cli/command-reference) |
| `oneuptime dbt upload` | Sender et dbt-projekts artefakter efter et build til Dataobservabilitet | [Kommandoreference](/docs/cli/command-reference#oneuptime-dbt-upload) |
| `oneuptime dsym upload <paths...>` | Sender en iOS-apps dSYMs efter et build, så dens nedbrud og hængninger kan læses efter funktion | [Mobilopsætning](/docs/rum/mobile-setup#upload-dine-dsymer) |
| `oneuptime <resource> list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group` | Arbejder med én slags post | [Ressourceoperationer](/docs/cli/resource-operations) |
| `oneuptime <resource> fields` | Viser en ressources felter og de flag, der sætter dem | [Ressourceoperationer](/docs/cli/resource-operations#se-en-ressources-felter) |
| `oneuptime <resource> acknowledge`, `resolve`, `start`, `end`, `add-note` | Gør det, som dashboardets knapper gør på hændelser, advarsler og planlagt vedligeholdelse | [Ressourceoperationer](/docs/cli/resource-operations#bekræft-løs-og-tilføj-noter) |
| `oneuptime <resource> breakdown`, `export` | Opdeler en periodes cloudforbrug eller eksporterer det som en FOCUS 1.2-fil, for `cloud-cost` | [Rapporter og eksporter](/docs/telemetry/cloud-costs#rapporter-og-eksporter) |
| `oneuptime resources` | Viser slagsene af poster med deres kommandoer | [Kommandoreference](/docs/cli/command-reference#oneuptime-resources) |
| `oneuptime version` | Udskriver CLI'ens version | [Kommandoreference](/docs/cli/command-reference#oneuptime-version) |
| `oneuptime help [command]` | Viser hjælpen til en kommando | [Få hjælp](#få-hjælp) |

## Globale indstillinger

Disse indstillinger virker med alle kommandoer, før eller efter dem:

| Indstilling | Hvad den gør |
| --- | --- |
| `--api-key <key>` | API-nøglen til denne kommando, i stedet for den gemte |
| `--url <url>` | Adressen på din OneUptime til denne kommando |
| `--context <name>` | En gemt kontekst til denne kommando, i stedet for den aktuelle |
| `-o, --output <format>` | `table`, `json` eller `wide`, `yaml`: se [Outputformater](/docs/cli/output-formats) |
| `--json` | Det samme som `-o json` |
| `-q, --quiet` | Udskriver kun ressource-id'er, ét pr. linje |
| `--no-color` | Udskriver uden farver |
| `-V, --version` | Udskriver CLI'ens version |
| `-h, --help` | Viser hjælpen til kommandoen |

## Få hjælp

Hver kommando har sin egen hjælp med sine argumenter, indstillinger og standardværdier:

```bash
oneuptime --help
oneuptime help incident
oneuptime incident list --help
```

## Næste skridt

:::cards
- [Godkendelse](/docs/cli/authentication): Kontekster for hvert miljø, og hvilken nøgle en kommando bruger.
- [Ressourceoperationer](/docs/cli/resource-operations): Vis, læs, opret, ændr, slet og tæl poster.
- [Outputformater](/docs/cli/output-formats): Tabeller til mennesker, JSON til scripts.
- [Scripting og CI/CD](/docs/cli/scripting): Exitkoder, jq og pipelines.
- [CLI til AI-agenter](/docs/cli/ai-agents): Hvornår en agent kører CLI'en, og hvornår den bruger MCP-serveren.
- [Kommandoreference](/docs/cli/command-reference): Hver kommando, indstilling og standardværdi.
:::

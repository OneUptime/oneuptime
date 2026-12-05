# Arkitektur

En selvhostet OneUptime-installation er en håndfuld containere: én ingress, som hver forespørgsel kommer ind gennem, ét app-image, der gør arbejdet, sonder, der kører dine monitorers tjek, og tre datalagre. Denne side viser, hvordan de hænger sammen, hvad hver enkelt gør, og hvilke forbindelser der krydser dit netværk.

```mermaid title="En selvhostet OneUptime-installation"
flowchart TB
    People["Personer<br/>og browsere"]
    Senders["Telemetriafsendere:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenter"]
    Targets["Det, du overvåger:<br/>internt og<br/>offentligt"]
    subgraph Install["Dit netværk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>dashboards,<br/>statussider,<br/>API, ingest,<br/>baggrundsjob"]
        Runner["Global Runner"]
        Probe["Sonder"]
        subgraph Data["Datalagre"]
            direction LR
            Postgres[("PostgreSQL<br/>konfiguration<br/>og tilstand")]
            ClickHouse[("ClickHouse<br/>logs, metrikker,<br/>traces")]
            Valkey[("Valkey<br/>cache og<br/>køer")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"tage job,<br/>sende resultater"| App
    Probe -->|"hente arbejde,<br/>sende resultater"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Det viser dette

- Personer når OneUptime gennem **ingress**, som afslutter TLS og sender hver forespørgsel videre til appen: Dashboardet, statussiderne, API'et og hvert ingest-endpoint, som telemetri sendes til.
- **Appen** læser og skriver sin tilstand i PostgreSQL, gemmer telemetri i ClickHouse og bruger Valkey (den BSD-licenserede fork af Redis 7.2) som cache og til de køer, dens baggrundsjob arbejder sig igennem.
- **Sonder** kan køre inde i din klynge (anbefalet) og/eller andre steder på dit netværk. De kan overvåge:
  - Interne/private tjenester bag din firewall.
  - Eksterne/offentlige ressourcer på internettet.
- Sonderesultater sendes til appen, sættes i kø i Valkey og behandles af baggrundsjobbene ind i dine datalagre. En sonde andre steder på dit netværk når appen gennem ingress, på din OneUptime-URL.
- Telemetri (metrikker, traces, logs og mere) modtages af den samme app og gemmes i ClickHouse.

> [!NOTE]
> Hvis du bruger ekstern PostgreSQL, Valkey (eller Redis) eller ClickHouse i stedet for de medfølgende, forbinder appen sig i stedet til dine eksterne endpoints. Det logiske flow forbliver det samme.

## Komponenterne

| Komponent | Docker Compose-tjeneste | Helm-chart | Hvad den gør |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Afslutter TLS, betjener dit værtsnavn og dine statussiders domæner og sender hver forespørgsel videre til appen. |
| App | `app` | `app` | Dashboardet, statussiderne, API- og ingest-endpoints og, medmindre du skiller dem ud, baggrundsjobbene. |
| Worker | En del af `app` | `worker` (slået fra som standard) | Baggrundsjobbene i deres egne pods, så tung købehandling aldrig konkurrerer med API-forespørgsler. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | En del af `app` | `telemetryWriter` (slået fra som standard) | Et lag af fast størrelse, der udfører hver ClickHouse-indsættelse, så indsættelserne holdes begrænsede, uanset hvor langt workerne skalerer. |
| Probe | `probe-1` | `probes` | Kører monitortjek og sender resultaterne tilbage. Hver medfølgende sonde er en global sonde, som alle projekter kan bruge. |
| Global Runner | `global-runner` | `globalRunner` | En [global Runner](/docs/runbooks/agents#globale-runnere): den kører JavaScript-trinnene i alle projekter, der ikke vælger deres egen Runner, hvert i en sandkasse, der kun når internettet, og OneUptime AI's koderettelser i hvert koderepositorie, der ikke vælger nogen. Den har sin egen nøgle og intet andet fra serveren. Bash-, SSH- og kubectl-trin kører på [Runnere](/docs/runbooks/agents), som du installerer der, hvor de skal køre. |
| PostgreSQL | `postgres` | `postgresql` eller `postgresOperator.cnpg` | Projekter, monitorer, hændelser, brugere og alle andre indstillinger og tilstande. |
| ClickHouse | `clickhouse` | `clickhouse` eller `clickhouseOperator.altinity` | Logs, metrikker, traces, undtagelser, profiler og monitorlogs. |
| Valkey | `valkey` | `valkey` | Cachen, jobkøerne og kortlivet tilstand som ventende push-kvitteringer. |
| ClamAV | `clamav` | `clamav` (slået fra som standard) | Scanner de filer, folk sender, for malware, før de gemmes. Den kører kun, når du slår den til: `COMPOSE_PROFILES=clamav` med Docker Compose, `clamav.enabled` med Helm. |

Alle appens roller er det samme image: Docker Compose kører dem i én `app`-container, og Helm-chartet kan køre workeren og telemetry writer som deres egne deployments. Hvordan du dimensionerer hvert lag, står i [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing).

## Forbindelser ud af dit netværk

Fire forbindelser oprettes, medmindre du ændrer en indstilling:

- Én gang om dagen spørger appen GitHubs API (`api.github.com`), om der er kommet en nyere udgivelse. Den læser også de sikkerhedsmeddelelser, som OneUptime har offentliggjort, så dine masteradministratorer får besked, når en af dem berører den version, du kører ([Opdaterings- og sikkerhedstjek](/docs/self-hosted/update-checks)). Du slår det fra med `updateCheck.disabled: true` i Helm-chartet eller med `DISABLE_UPDATE_CHECK=true` i `config.env` på Docker Compose.
- Én gang om dagen fortæller appen `oneuptime.com` din installations adresse og hvilken version den kører, så OneUptime ved, hvilke installationer der stadig kører en udgivelse med et sikkerhedsproblem. Der sendes intet om dine brugere, projekter eller overvågningsdata. Du slår det fra med `instanceCheckIn.disabled: true` i Helm-chartet eller med `DISABLE_INSTANCE_CHECK_IN=true` i `config.env` på Docker Compose.
- Tilmelder nogen sig med »Underret mig om sikkerhedsrettelser og nye udgivelser« markeret, som den er fra start, sendes personens navn og e-mail, et eventuelt firma og telefonnummer samt din installations adresse og version til `oneuptime.com`. Fjern markeringen på et netværk uden internetadgang. Når det daglige kald ovenfor er slået fra, tilbyder formularen den ikke længere, og intet sendes.
- På Kubernetes falder sonder tilbage på de offentlige resolvere `8.8.8.8` og `1.1.1.1` efter din klynges egen DNS. Sæt `dnsConfig.nameservers` til `[]` for at holde alle opslag på din egen DNS.

Alt andet forbinder sig kun udad, når du slår det til, og hver har en side, der nævner de præcise adresser, der skal tillades:

| Udgående forbindelse | Bruges til | Læs mere |
| --- | --- | --- |
| E-mail (SMTP eller SendGrids API) | Notifikationer og invitationer | [SMTP](/docs/emails/smtp) |
| Twilio | Sms og telefonopkald | [Twilio-integration](/docs/self-hosted/twilio-integration) |
| OneUptimes push-relay eller Expo | Mobile push-notifikationer | [Push-notifikationer](/docs/self-hosted/push-notifications) |
| Slack og Microsoft Teams | Notifikationer og handlinger i arbejdsområdet | [Slack-integration](/docs/self-hosted/slack-integration) |
| En LLM-udbyder som OpenAI, Anthropic, Microsoft Foundry eller en model, du selv kører | OneUptime AI | [LLM-udbydere](/docs/ai/llm-provider) |
| `oneuptime.com` | Aktivering af en Enterprise-licens online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certifikater, som OneUptime selv bestiller: til din installations adresse med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) og til statussiders egne domæner | [Statussidecertifikater](/docs/status-pages/branding-and-domains#ssl-certifikater) |
| ClamAV's signaturopdateringer, fra `database.clamav.net` | Malwarescanning af de filer, folk sender, når du slår den ClamAV til, der følger med OneUptime | [Malwarescanning](/docs/forms/sharing-and-security#malwarescanning) |

Forbindelser den anden vej – SendGrid, der leverer indgående e-mail, og Slack og Microsoft Teams, der kalder tilbage – kræver, at ingress kan nås fra internettet. Hvilke private adresser appen og sonder må nå, bestemmer du: se [Adgang til privat netværk](/docs/self-hosted/private-network-access).

OneUptimes logo ligger inde i hver e-mail, som OneUptime sender, så det vises selv på et netværk uden internetadgang, og når en e-mail åbnes, bliver ingen anden vært spurgt efter det. Et logo, du selv uploader, ligger også inde i e-mailen: dit eget logo, når det er en PNG, JPEG eller GIF, og en statussides logo, når det er en PNG, JPEG, GIF, WebP eller SVG, som OneUptime laver om til et billede i størrelse med e-mailens sidehoved. Alle andre billeder, du uploader, vises fra din OneUptime-URL, som de, der læser disse e-mails, skal kunne nå, og det samme gælder en statussides SVG-logo, hvis ord er tekst og ikke former.

## Næste trin

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installer alle komponenter på én maskine.
- [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing): Hvor meget CPU, hukommelse og disk hvert lag har brug for.
- [Egne sonder](/docs/probe/custom-probe): Kør en sonde inde i et andet netværk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Hvad Enterprise-imagesne tilføjer, og hvordan licensering fungerer.
:::

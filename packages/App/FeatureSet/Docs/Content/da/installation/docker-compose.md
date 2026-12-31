# Docker Compose

Kør en komplet, gratis OneUptime-instans på én Linux-server med Docker Compose. Denne side fører dig fra en ny server til en kørende instans og dækker derefter HTTPS, sikring til produktion, backups, opdateringer og fjernelse. Vil du i stedet arbejde på OneUptimes egen kode, så se [Lokal udvikling](/docs/installation/local-development).

:::cards
- [Installér OneUptime](#installér-oneuptime): Fra en ny server til din første konto i fem trin.
- [Opsæt HTTPS](#opsæt-https): Lad OneUptime hente et certifikat, eller sæt din egen proxy foran.
- [Tjekliste til produktion](#tjekliste-til-produktion): Hvad der skal være på plads, før der kommer rigtig trafik.
- [Opdatér OneUptime](#opdatér-oneuptime): Skift til den nyeste release.
:::

## Sådan fungerer det

Docker Compose kører hver del af OneUptime som en container på din server. Al trafik kommer ind gennem containeren `ingress`, som sender den videre til `app`. Appen gemmer sine data i PostgreSQL og ClickHouse. En medfølgende sonde kører dine monitorers tjek og melder tilbage gennem ingressen.

```mermaid title="Installationen med Docker Compose"
flowchart TB
    Users["Brugere og agenter"]
    Proxy["Din reverse<br/>proxy, valgfri"]
    Targets["Websteder,<br/>du overvåger"]
    subgraph Server["Din server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Datalagre"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"uden proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|resultater| Ingress
    Runner -->|jobs| App
    Probe -->|tjek| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Tjeneste | Image | Hvad den gør |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Modtager al trafik på port 80 og 443 og sender den videre til appen. Leverer HTTPS, når OneUptime administrerer certifikatet. |
| `app` | `oneuptime/app` | Dashboardet, API'et, statussider, indtag af telemetri og baggrundsworkerne. |
| `probe-1` | `oneuptime/probe` | En global sonde, der kører dine monitorers tjek. Den bruger værtens netværk. |
| `browser-runner` | `oneuptime/browser-runner` | De browsere, som `probe-1` kører syntetiske monitorer i: Chromium og Firefox. Kun `probe-1` kan nå den. En sonde, du selv kører, skal have sin egen: se [Kør syntetiske monitorer](/docs/probe/custom-probe#kør-syntetiske-monitorer). |
| `global-runner` | `oneuptime/runner` | Den medfølgende globale Runner, der kører runbooks' JavaScript-trin og OneUptime AI's koderettelser for alle projekter. |
| `postgres` | `postgres:17` | Konfiguration og tilstand: monitorer, hændelser, brugere. Gemt i volumet `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetri: logs, metrikker, traces og exceptions. Gemt i volumet `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | En cache, som flere OneUptime-servere deler. Én `app` holder sin cache i sin egen proces, så tjenesten starter ikke af sig selv: profilen `ha` i `COMPOSE_PROFILES` starter den, og det gør enhver profil i skalerings-overlayet også. |

En ny installation kører `postgres:17`: `npm start` sætter `POSTGRES_VERSION=17` i `config.env`, før PostgreSQL starter første gang. En installation, hvis `config.env` ikke har nogen `POSTGRES_VERSION`, kører `postgres:15`, indtil `npm run upgrade-postgres` flytter den til PostgreSQL 17 og volumet `postgres-17`, som [Flyt PostgreSQL til en nyere hovedversion](#flyt-postgresql-til-en-nyere-hovedversion) beskriver. Den selvstændige hurtigstart kører `postgres:15`.

Uden Valkey holder `app` det i sin egen hukommelse, som Valkey ellers ville holde. Den skriver det til PostgreSQL, når den stopper, så der går intet tabt, når du genstarter eller opdaterer OneUptime. Bliver den dræbt, eller svigter dens server, bliver alle, den var ved at tilkalde, stadig tilkaldt: kun de sidste sekunder af nogle få optællinger går tabt, og den, der var ved at logge ind i det øjeblik, begynder forfra. Giver du senere OneUptime en Valkey, eller slår du den fra igen, flytter det, der er talt, med, og det, der ikke må gå tabt, bliver i PostgreSQL.

> [!NOTE]
> For at køre tjenesten `valkey` skal du føje `ha` til `COMPOSE_PROFILES` og sætte `VALKEY_HOST=valkey` i `config.env`. Den kører [Valkey](https://valkey.io), den BSD-licenserede fork af Redis 7.2, konfigureret via indstillingerne `VALKEY_*`. Enhver server, der taler Redis-protokollen, virker: peg `VALKEY_HOST` på en administreret Redis, hvis du foretrækker det. Indtil 13.0.0 hed disse indstillinger `REDIS_*`; de gamle navne læses stadig, og containeren svarer stadig på værtsnavnet `redis`. En ældre `config.env` behøver ingen ændringer: når dens `VALKEY_HOST` eller `REDIS_HOST` peger på tjenesten `valkey`, og intet starter den, tømmer `npm start` indstillingen og siger det.

Til produktion i stor skala, eller når du har brug for høj tilgængelighed, så brug i stedet [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes: Docker Compose kører én kopi af hver tjeneste på én server. Se [Flyt OneUptime](/docs/installation/move) for at flytte en installation over med dens data og dens nøgler.

## Krav

Vælg serverens størrelse ud fra, hvad du vil køre på den. Det er telemetri (logs, metrikker, traces), der bestemmer hukommelse og disk; se [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing), når du kender dine mængder.

| | Anbefalet | Minimum til et homelab |
| --- | --- | --- |
| **Hukommelse** | 16 GB | 8 GB |
| **CPU** | 8 kerner | 4 kerner |
| **Disk** | 400 GB | 20 GB |
| **System** | Ubuntu 22.04, eller et andet Linux baseret på Debian, Ubuntu eller RHEL | Det samme |
| **Arkitektur** | x86-64 (`amd64`) eller ARM (`arm64`) | Det samme |

Minimum til et homelab passer til personlig og eksperimentel brug — nogle kører OneUptime på en Raspberry Pi.

Docker gemmer OneUptimes databaser under sin datamappe, `/var/lib/docker`, på systemdisken, medmindre du flytter den. Når serverens store disk er en anden, så se [Læg OneUptimes data på sin egen disk](#læg-oneuptimes-data-på-sin-egen-disk) før første start.

Du har også brug for:

- **Docker** med pluginet **Docker Compose v2** (kommandoen `docker compose`).
- **Git**, til at hente OneUptime.
- **Node.js og npm**, som kører scriptene `npm start` og `npm run update`, der pakker Docker Compose ind.
- **Porte 80, 443 og 4317** ledige på serveren. Tabellen nedenfor viser hver port, OneUptime bruger på værten.

| Værtsport | Bruges af | Indstilling | Hvad den bruges til |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Dashboardet, API'et, indtag af telemetri og validering hos Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS til din instans, når OneUptime administrerer certifikatet, og til statussider og dashboards på egne domæner. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC uden TLS, fra OpenTelemetry-exportere og fra din egen proxy. Lad indstillingen være tom for at lukke den. Se [Send OTLP via gRPC](#send-otlp-via-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lader `npm run backup` og `restore.sh` nå PostgreSQL fra selve serveren. Den er kun udgivet på `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Sondens egen server. Intet uden for serveren har brug for den. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Her giver `probe-1` den de syntetiske tjek, kun på `127.0.0.1`. Når et andet program bruger porten, siger `npm start` det: sæt den til en ledig port. |
| 5140, UDP og TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog fra dine netværksenheder. Se [Netværksbegivenheder](/docs/monitor/network-events). |
| 2055, 4739 og 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX og sFlow fra dine netværksenheder. Se [Netværkstrafik](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Holder et andet program på serveren porten, så sæt en port over 1024, f.eks. `1162`, og send dine enheders traps dertil. Se [Netværksenheds-monitor](/docs/monitor/network-device-monitor). |

`probe-1` bruger værtens netværk, så den lytter efter syslog, flowposter og SNMP-traps på alle serverens adresser. Lad kun dine netværksenheder nå de porte gennem din firewall. Du lukker en modtager ved at sætte dens indstilling til `false` i `config.env` og køre `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (alle tre flowporte) eller `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. En flowport sat til `0` lukker kun den port. Low-RAM-overlayet, `docker-compose.low-ram.yml`, holder syslog-modtageren og flow-collectoren slået fra.

Disse porte behøver ikke at være ledige. Når et andet program holder en af dem, forbliver den modtager slået fra, og resten af OneUptime kører. Sondens log siger, hvilken port den ikke kunne åbne, og `npm run doctor` nævner den indstilling, der flytter den.

Der findes også en [videogennemgang](https://youtu.be/j1SWmMW2oL4) af installationen.

## Installér OneUptime

På en ny Ubuntu-, Debian- eller RHEL-baseret server kan én kommando køre trinene nedenfor for dig. Den installerer Docker, Git og Node.js, hvor de mangler, kloner release-branchen til en mappe `oneuptime`, spørger om den adresse, folk vil bruge, og kører `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Den spørger også om administratorkontoens e-mail og adgangskode og om din mailserver; begge dele kan du springe over med Enter. Når OneUptime er oppe, kører den `npm run finish-setup`. Den tjekker administratorkontoen, HTTPS, e-mail med en test-e-mail til administratoren, sonden og backupperne og venter et par minutter på det, der kommer af sig selv, såsom certifikatet fra Let's Encrypt. Den slutter med én opsummering, der siger, hvad du skal gøre ved hvert punkt, der ikke er klaret. Kør `npm run finish-setup` i mappen `oneuptime` for at tjekke igen.

For at installere uden spørgsmål, for eksempel fra cloud-init, angiver du svarene som miljøvariabler. Kommentarerne øverst i installationsscriptet nævner dem alle. Denne kommando sætter HTTPS op med Let's Encrypt, administratorkontoen og e-mail og slår tilmelding fra:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

På en server med systemd sørger installationsprogrammet også for, at Docker starter ved hver opstart (`systemctl enable docker`), så OneUptime kommer tilbage efter en genstart.

Sådan kører du OneUptime i produktion: installationsprogrammet sætter den [fulde repository-installation](#fuld-repository-installation) nedenfor op, som `npm run update`, `npm run backup`, `npm run restore` og `npm run doctor` holder kørende. Den [selvstændige hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs) er til at prøve OneUptime.

### Selvstændig hurtigstart (ingen kloning, ingen Node.js)

Hurtigstarten kører OneUptime fra én fil, til at prøve det: til en server, du er afhængig af, bruger du installationsprogrammet ovenfor. Hurtigstarten har ingen af den fulde installations værktøjer:

- `npm run update`, som tilføjer nye indstillinger, sætter ændrede standardværdier og stopper, før en opdatering springer en hovedversion over: [Opdatér hurtigstarten](#opdatér-hurtigstarten) henter i stedet filen igen.
- `npm run backup` og `npm run restore`, og det, Serveropsætning i Admin Dashboard viser om deres backups: [Tag backup af hurtigstarten](#tag-backup-af-hurtigstarten) gør det i hånden.
- `npm run doctor` og de tjek, `npm start` udfører før og efter, at det starter OneUptime: hurtigstarten har sin egen doctor, nedenfor.
- Hukommelsesgrænser tilpasset serveren: med mindre end 16 GB hukommelse sætter du dem selv i `.env`, som filens hoved viser.
- Low-RAM- og scale-overlays.
- OTLP over gRPC på port 4317, som den fulde installation åbner: hurtigstarten åbner den kun, så længe `.env` sætter `ONEUPTIME_OTLP_GRPC_PORT`, som filens hoved viser.

Hvis du allerede har Docker med Compose v2-pluginet og vil starte OneUptime uden at klone repositoryet eller installere Node.js på værten, skal du hente den selvstændige fil `compose.quickstart.yml` med sondens seccomp-profil ved siden af og starte den i den mappe:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Ved første opstart genererer `init-secrets` tilfældige 256-bit hemmeligheder i vedvarende Docker-volumer, så genstarter genbruger dem automatisk, og ClickHouse-konfigurationen er indlejret direkte i Compose-filen. Tjenesten `browser-runner` kører dine syntetiske monitorers browsere låst ned som i den fulde installation, med seccomp-profilen i `compose.quickstart.seccomp.json`: behold den i samme mappe, ellers stopper starten, før den ændrer noget.

For at indstille en tilpasset `HOST`, HTTPS, porte, e-mail eller dine egne hemmeligheder skal du placere en standard `.env`-fil ved siden af `compose.quickstart.yml` og køre `docker compose -f compose.quickstart.yml up -d` igen. Alle indstillinger, som [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) har for appen, ingress, sonden og runneren, virker der, med samme standardværdi som i den fulde installation. Sæt en værdi med et `$` eller et `#` i enkelte anførselstegn, for eksempel `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: uden dem læser Compose `$` som starten på en variabel og `#` som starten på en kommentar.

Opret derefter administratorkontoen med det tilmeldingslink, appen skriver i sin log, når den er oppe: kun det link, som indeholder serverens opsætningstoken, kan oprette den første konto. Dette finder det:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Når noget ikke virker, så kør hurtigstartens doctor ved siden af `compose.quickstart.yml`. Den kører på OneUptimes eget image, på hurtigstartens netværk, så den har hverken brug for repositoryet eller Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Den tjekker, at PostgreSQL og ClickHouse svarer (og Valkey, når `.env` nævner en), og at appen er klar, spørger OneUptime, hvad den ser af sig selv, ligesom `npm run doctor` gør, og oplister det, der er galt, det værste først, hvert med sin rettelse, og derefter det, der er godt at vide, men ingen fejl, markeret med •, f.eks. hvilke produkter der er slået fra. Den afslutter med `1`, når noget markeret med ✗ skal rettes, og tager `--json` og `--quiet`, ligesom `npm run doctor` gør. Den ser ikke selve containerne og siger, at du skal køre `docker compose -f compose.quickstart.yml ps` for dem, medmindre du giver den Docker-socketten, skrivebeskyttet, til den kørsel:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Kør den selvstændige hurtigstart på Unraid med Compose Manager
Installer Compose Manager (eller Compose Manager Plus) fra fanen Apps i Unraid, og opret derefter vedvarende mapper på et SSD- eller cache-baseret `appdata`-share, så PostgreSQL, ClickHouse og de genererede hemmeligheder ligger uden for `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Åbn Docker i Unraid, klik på Add Stack, og kald stakken `oneuptime`. Indsæt `https://oneuptime.com/compose.quickstart.yml` på fanen Compose, og erstat blokken `volumes:` nederst med denne: data og hemmeligheder kommer i disse mapper, og de andre volumener bliver i `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

Stakken skal også have `compose.quickstart.seccomp.json`, sikkerhedsprofilen for sondens browsere, ved siden af sin Compose-fil: uden den starter intet. Hent den til stakkens mappe i Unraids terminal (dette er mappen for en stak med navnet `oneuptime`; har du valgt et andet navn eller en anden mappe, så brug den):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraids WebGUI bruger port 80 og 443, så flyt OneUptime til andre porte på fanen ENV og indstil `HOST` til din Unraid-adresse og port (eller sæt din reverse proxy foran med `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

I `compose.quickstart.yml` når `probe-1` frem til `ingress` over det interne bro-netværk `oneuptime`, så flytning af værtsportene afbryder ikke den medfølgende sonde. Klik på Compose Up, og åbn `http://192.168.1.50:8080`.
:::

### Fuld repository-installation

:::steps
### Klon release-branchen

Branchen `release` indeholder filerne til den nyeste release.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Opret config.env

Alle OneUptimes indstillinger ligger i `config.env`. Start ud fra eksemplet:

```bash
cp config.example.env config.env
```

`config.env` kommer til at indeholde alle din installations adgangskoder og nøgler. `npm start` gør den læsbar og skrivbar for dig alene (tilstand `600`), før den skriver dem, og advarer om en `config.env`, som andre brugere af serveren kan læse. Se [Opbevar hemmeligheder i dit hemmelighedslager](/docs/self-hosted/hardening#opbevar-hemmeligheder-i-dit-hemmelighedslager).

`config.example.env` viser de indstillinger, de fleste installationer ændrer. Alle andre indstillinger, OneUptimes server læser, virker også i `config.env`, f.eks. `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` til grænsen for loginforsøg: `npm start` giver den videre til OneUptime, og en indstilling, du ikke sætter, beholder sin standardværdi.

[Indstillingsreferencen](/docs/self-hosted/settings-reference) viser hver indstilling med dens standardværdi og den værdi i Helm-chartet, der sætter den.

`npm start` advarer om et navn i `config.env`, som ingen del af OneUptime læser, og nævner den indstilling, du sandsynligvis mente:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Det er kun en advarsel: OneUptime starter. `npm run doctor` siger det samme med rettelsen. De sonder og den runner, Docker Compose starter, tager deres egne indstillinger `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` og `GLOBAL_RUNNER_...`; for at give en af dem en anden indstilling skal du føje den til den tjenestes `environment` i en `docker-compose.override.yml`.

### Angiv værtsnavnet

Åbn `config.env`, og sæt `HOST` til det domænenavn eller den IP-adresse, folk skal bruge for at nå OneUptime, uden `http://`. Behold kun `localhost` for at prøve OneUptime på din egen computer. En IPv6-adresse skrives i kantede parenteser med en eventuel port efter dem, som i en webadresse: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Start OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Erstat selv pladsholderhemmelighederne før første start, som [Generér tilfældige hemmeligheder](#generér-tilfældige-hemmeligheder) viser: Kun `npm start` gør det for dig.

Et almindeligt `docker compose` læser `.env`, ikke `config.env`. Vil du køre det uden `WithConfig.sh`, så link den ene til den anden én gang: `ln -s config.env .env`. Det tilføjer stadig ikke low-RAM-overlayet (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), og variabler, som din shell eksporterer, går forud for dem i `.env`. Afhænger du af en af delene, så brug `npm start` eller `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` tjekker først serveren: Docker, hukommelse, diskplads, de porte, OneUptime bruger, og `HOST`. Den stopper ved alt, der ville forhindre OneUptime i at virke, og siger, hvad du skal ændre. Derefter giver den hver pladsholderhemmelighed i `config.env` sin egen tilfældige værdi, starter OneUptime og venter, til hver del svarer. Første start tager flere minutter, mens Docker henter imagesne, og OneUptime opretter sine databaser. Den slutter med **OneUptime is up!** og den adresse, du skal åbne.

### Opret den første konto

Åbn det tilmeldingslink, `npm start` udskriver efter **OneUptime is up!**, f.eks. `http://localhost/accounts/register?setup=...`, og tilmeld dig. Den første konto på en ny instans bliver dens masteradministrator, som kan åbne Admin Dashboard på `/admin`. Kun et link, der indeholder serverens opsætningstoken, `ONEUPTIME_SETUP_TOKEN` i `config.env`, kan oprette den konto: en tilmelding uden det afvises, så ingen, der finder din server først, kan gøre sig selv til dens administrator. `npm run status-check` udskriver linket igen. Når serveren har en konto, bruges tokenet ikke.

For at oprette kontoen uden en browser skal du sætte `ONEUPTIME_FIRST_ADMIN_EMAIL` og `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 til 100 tegn) i `config.env` før første start: OneUptime opretter kontoen, når den starter, og du kan derefter slette adgangskoden fra `config.env`. Installationsprogrammet på `https://oneuptime.com/install.sh` spørger om dem.

Alle, der kan nå siden, kan tilmelde sig efter dig. For at forhindre det åbner du Admin Dashboard, går til **Indstillinger > Godkendelse** og slår **Tillad tilmelding** fra. Personer, du inviterer til et projekt, kan stadig oprette deres konto. For at have tilmelding slået fra fra første start skal du sætte `DISABLE_SIGNUP=true` i `config.env` før den: OneUptime læser den én gang, mens serveren er ny, og kontakten bestemmer derefter.

Gør derefter opsætningen af serveren færdig på `/admin/setup`, hvor e-mail, sms og opkald sættes op og testes: se [Gør opsætningen af serveren færdig](/docs/installation/self-hosting-guide#gør-opsætningen-af-serveren-færdig).
:::

### Generér tilfældige hemmeligheder

`config.example.env` leverer hver hemmelighed som en pladsholder, der er offentlig på GitHub. `npm start` giver hver af dem sin egen tilfældige værdi, før den starter noget, og nævner de indstillinger, den har udfyldt:

| Indstilling | Hvad den beskytter |
| --- | --- |
| `ONEUPTIME_SECRET` | Kald mellem OneUptimes egne tjenester. |
| `ENCRYPTION_SECRET` | De hemmeligheder, OneUptime gemmer, som integrationstokens og SMTP-adgangskoder, og de login-tokens, den udsteder. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | De tre datalagre. |
| `REGISTER_PROBE_KEY` | Registrering af sonder hos din instans. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | De globale sonder, Docker Compose kan køre (`probe-1` kører som standard). |
| `GLOBAL_RUNNER_KEY` | Den medfølgende globale Runner, der kører alle projekters JavaScript-trin og AI-koderettelser. |
| `ONEUPTIME_SETUP_TOKEN` | Oprettelse af en ny servers første konto, dens administrator: kun et tilmeldingslink, der indeholder den, kan. Bruges ikke, når serveren har en konto. |

> [!IMPORTANT]
> Behold hemmelighederne, når OneUptime er startet. PostgreSQL tager kun sin adgangskode, når den opretter sin database, og ændrer du senere `ENCRYPTION_SECRET` alene, bliver hver værdi, der er krypteret med den gamle, ulæselig: rotér den i stedet med `npm run rotate-encryption-secret`, som krypterer hver gemt værdi igen med den nye nøgle. Derfor sætter `npm start` kun `DATABASE_PASSWORD` og `ENCRYPTION_SECRET` på en ny installation, før PostgreSQL opretter sin database.

Med Docker CLI skal du gøre `config.env` til din alene og selv erstatte pladsholderne før første start:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Den sidste kommando udskriver `0`: Der er ingen pladsholder tilbage. Løkken bruger GNU `sed`, som alle Linux-servere har, og som bevarer filens tilstand.

## Opsæt HTTPS

OneUptime leverer almindelig HTTP, indtil du vælger en af tre måder at tilføje HTTPS på:

| | Lad OneUptime hente et certifikat | Brug dit eget certifikat | Brug din egen reverse proxy |
| --- | --- | --- | --- |
| **TLS afsluttes ved** | OneUptimes `ingress`, med et gratis certifikat fra Let's Encrypt, som den selv fornyer | OneUptimes `ingress`, med et certifikat, du giver den: fra din egen certifikatudsteder, et wildcard-certifikat eller et, du har købt | Din proxy: Caddy, Nginx eller en load balancer |
| **Du skal bruge** | Et offentligt domænenavn, der peger på serveren, og port 80 og 443, der kan nås fra internettet | Et certifikat til dit domæne og dets private nøgle | En proxy og et certifikat til dit domæne |
| **Indstillinger** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statussider på egne domæner** | Virker uden ekstra opsætning | Gratis certifikater med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` eller et, du uploader til hvert domæne | Din proxy skal også levere de domæner: se [Egne domæner bag din egen proxy](#egne-domæner-bag-din-egen-proxy) |

Hvis du lægger statussider eller dashboards på egne domæner, er det enklest at lade OneUptime håndtere TLS: Ingressen bestiller og leverer selv certifikaterne til de domæner.

Med `HTTP_PROTOCOL=https` bygger OneUptime HTTPS-links, holder login-cookies på HTTPS og beder browsere om kun at nå din `HOST` over HTTPS. En browser holder sig til det i et år, på alle porte under det navn, så hvis `HOST` en dag skal svare over almindelig HTTP igen, så sæt `HSTS_MAX_AGE_SECONDS=0` i `config.env` et stykke tid før: Browsere glemmer reglen ved deres næste besøg.

### Lad OneUptime hente et certifikat

:::steps
#### Peg dit domæne på serveren

Opret en DNS-post `A` (eller `AAAA` til IPv6) for dit domæne med serverens offentlige IP-adresse som værdi. Med en `AAAA`-post skal du også slå IPv6 til for OneUptime: se [Besøgendes adresser](#besøgendes-adresser).

#### Slå hentning af certifikater til

Angiv disse værdier i `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` skal være et domænenavn: OneUptime kan ikke få et certifikat til en IP-adresse eller til `localhost`. Står `LETS_ENCRYPT_ACCOUNT_KEY` tom, laver OneUptime selv nøglen til sin Let's Encrypt-konto og gemmer den i sin database, krypteret med `ENCRYPTION_SECRET`, så en backup af databasen også gemmer den: `npm start` skriver ingen nøgle i `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` modtager fornyelsesbeskeder fra Let's Encrypt.

#### Genstart med de nye indstillinger

```bash
npm start
```

#### Åbn din instans over HTTPS

Åbn `https://oneuptime.example.com`. OneUptime bestiller certifikatet ved start og tjekker det derefter hver time og fornyer det, når der er mindre end 30 dage tilbage. Indtil det første certifikat kommer, som regel inden for få minutter, leverer ingressen et midlertidigt selvsigneret certifikat, og din browser advarer dig.
:::

### Bestil certifikater fra en anden ACME-server eller over DNS

OneUptime bestiller `HOST`'s certifikat og de egne domæners fra Let's Encrypt, som tjekker hvert navn ved at forbinde til det på port 80 fra internettet. Indstillinger i `config.env` ændrer det:

- **En anden ACME-server.** `ACME_DIRECTORY_URL` bestiller dem fra din egen certifikatudsteder, der taler ACME, f.eks. step-ca, HashiCorp Vault eller Active Directory Certificate Services, som en server uden internetadgang kan nå, eller fra en offentlig, der beder om en ekstern kontobinding, f.eks. ZeroSSL eller Sectigo.
- **`HOST`'s navn over DNS (DNS-01).** `ACME_DNS_PROVIDER` beviser `HOST`'s navn med TXT-posten `_acme-challenge.<HOST>`, som OneUptime tilføjer gennem din DNS-udbyders API før tjekket og fjerner efter det, så port 80 kan forblive lukket for internettet. Det virker med Cloudflare og Amazon Route 53. Egne domæner er deres ejeres navne, i zoner, OneUptime ikke kan skrive til: de tjekkes stadig på port 80.

Sæt dem ud over indstillingerne fra [Lad OneUptime hente et certifikat](#lad-oneuptime-hente-et-certifikat), og genstart med `npm start`. En `config.env` fra før disse indstillinger har ikke deres linjer: `npm run update` tilføjer dem.

#### Din egen ACME-server

Med step-ca, for eksempel, på et netværk, internettet ikke når:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime forbinder til ACME-serveren over HTTPS, så den skal stole på serverens certifikat: læg din certifikatudsteders rodcertifikat i den fil, `TRUSTED_CA_CERTIFICATES_FILE` nævner (se [Stol på din egen certifikatudsteder](#stol-på-din-egen-certifikatudsteder)). Uden det mislykkes bestillingen og siger det. ACME-serveren tjekker derefter `HOST`'s navn på serverens port 80 eller over DNS med `ACME_DNS_PROVIDER`. Browsere stoler på certifikatet, når de enheder, de kører på, stoler på din certifikatudsteder, og `npm run doctor` tjekker det også mod den fil.

For en ACME-server, der beder om en ekstern kontobinding, sætter du det nøgle-id og den HMAC-nøgle, den viser dig, her ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spreder kun sine bestillinger for at holde sig inden for Let's Encrypts hastighedsgrænser, når den bestiller fra Let's Encrypt. Et certifikat, der lever mindre end 90 dage, som step-ca's gør (24 timer, medmindre du ændrer det), fornyes, og **OneUptime-tilstand** og `npm run doctor` advarer om det, ved den samme andel af dets levetid som for et 90-dages certifikat: `HOST`'s fornyes i den sidste tredjedel, 8 timer før et 24-timers certifikat udløber.

#### Bevis HOST's navn over DNS

Med Cloudflare opretter du et API-token under **My Profile > API Tokens** med rettighederne **Zone > Zone > Read** og **Zone > DNS > Edit** for den zone, der indeholder `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Med Amazon Route 53 angiver du adgangsnøglen til en IAM-bruger:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

På en EC2-instans lader du adgangsnøglen være tom for i stedet at bruge rollen fra instansens profil, og du sætter instansens hop-grænse for metadata til 2, så containere kan nå den. IAM-brugeren eller -rollen skal have disse rettigheder:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime venter, til Route 53 leverer posten på alle sine navneservere, før ACME-serveren tjekker den. Når en bestilling mislykkes, siger **OneUptime-tilstand** i Admin Dashboard hvorfor, som DNS-udbyderen svarede: et token eller en nøgle, den ikke tager imod, en manglende rettighed eller ingen zone, der indeholder `HOST`. En post, OneUptime ikke kan fjerne efter en bestilling, gør ingen skade: loggen nævner den, og du kan fjerne den i hånden.

### Brug dit eget certifikat

OneUptimes ingress leverer `HOST` over HTTPS med et certifikat, du allerede har: et, din egen certifikatudsteder har udstedt, et wildcard-certifikat eller et, du har købt. Ingen proxy står foran, og intet bestilles fra Let's Encrypt.

:::steps
#### Læg certifikatet i mappen certs

Kopiér certifikatet, efterfulgt af dets kæde, og dets private nøgle ind i mappen `certs` i OneUptime-mappen, og lad kun ejeren kunne læse nøglen:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Begge filer er i PEM-format. Certifikatfilen starter med `-----BEGIN CERTIFICATE-----`: dit domænes certifikat først og derefter certifikaterne fra de udstedere, der udstedte det, sådan som `fullchain.pem` indeholder dem. Nøglefilen starter med `-----BEGIN PRIVATE KEY-----` eller en lignende linje og har ingen adgangssætning, da ingressen ikke kan indtaste en: `openssl pkey -in key.pem -out key-without-passphrase.pem` skriver den uden. En `.pfx`- eller `.p12`-fil giver begge med `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` og `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git lader dine filer i mappen `certs` være i fred.

#### Angiv filerne i config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Certifikatet skal dække `HOST`: dens navn eller et wildcard som `*.example.com`. Begge stier starter med `./certs/`: Docker Compose monterer den mappe, skrivebeskyttet, i ingressen og ingen anden mappe på denne server. En `config.env` fra før disse indstillinger har ikke linjerne: `npm run update` tilføjer dem.

#### Genstart med de nye certifikatindstillinger

```bash
npm start
```

`npm start` tjekker først filerne, ligesom ingressen gør. Den stopper, når en fil mangler, når nøglen ikke hører til certifikatet, når certifikatet ikke dækker `HOST`, er udløbet eller kommer efter sin kæde, og når `PROVISION_SSL=true` ville bestille endnu et certifikat til `HOST` ved siden af. Den siger, hvad du skal ændre, og hvilket certifikat `HOST` leveres med, når intet er galt. `npm run doctor` siger det samme.

#### Åbn din instans, og se dit certifikat

Åbn `https://oneuptime.example.com`. Din browser viser dit certifikat.
:::

For at forny certifikatet kopierer du de nye filer oven i de gamle under de samme navne. Ingressen læser dem igen hvert minut og leverer det nye certifikat inden for et minut eller to, uden genstart. Den leverer kun et par, der består dens tjek: et fornyet certifikat med den gamle nøgle leveres for eksempel ikke. Ingressen beholder så det certifikat, den har, og siger hvorfor i sin log, `docker compose logs ingress`.

**OneUptime-tilstand** i Admin Dashboard advarer 14 dage før, det certifikat, `HOST` leveres med, udløber, og sender e-mail til serverens administratorer. Den siger også, når ingressen i stedet leverer sit midlertidige certifikat, hvilket sker, når den aldrig har kunnet levere dit, og hvor du skal kigge.

Den [selvstændige hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs) monterer på samme måde mappen `certs` ved siden af `compose.quickstart.yml` i sin ingress: kopiér filerne dertil, sæt de samme linjer i dens `.env`, og kør `docker compose -f compose.quickstart.yml up -d`. Når mappen ikke findes, opretter Docker den, når hurtigstarten starter, ejet af root på Linux: opret den selv først med `mkdir certs` for at kunne kopiere filer ind i den uden `sudo`. Hurtigstarten har ingen `npm start`, der tjekker filerne: når dens ingress ikke leverer dem, siger `docker compose -f compose.quickstart.yml logs ingress` hvorfor.

### Brug din egen reverse proxy

Disse trin kører proxyen på samme server som OneUptime. Kører din proxy på en anden maskine, så spring det første trin over, peg proxyen på port 80 på denne server, og lad med din cloududbyders firewall kun proxyen nå port 80 og 443: en besøgende, der når OneUptime uden om proxyen, kan vælge den adresse, OneUptime tæller vedkommende efter.

:::steps
#### Flyt ingressen væk fra port 80 og 443

Proxyen skal bruge port 80 og 443, så flyt ingressen til andre porte, kun udgivet på serverens loopback-adresse `127.0.0.1`, så besøgende kun når OneUptime gennem din proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Den sidste linje holder også porten til OTLP over gRPC på loopback-adressen, hvor [din proxy kan nå den](#gennem-din-egen-proxy).

Sonden bruger værtens netværk og når OneUptime gennem `http://localhost`. `npm start` flytter den til ingressens nye port, `http://localhost:8080`, og siger det.

#### Fortæl OneUptime, at den står bag en proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` får de links, OneUptime bygger, til at bruge HTTPS. `TRUSTED_PROXY_HOPS=2` tæller din proxy og OneUptimes ingress, så OneUptime læser den besøgendes rigtige adresse til IP-tilladelseslister og hastighedsbegrænsninger. Læg én til for hver yderligere proxy, der tilføjer til `X-Forwarded-For`, som et CDN eller en load balancer.

#### Genstart OneUptime på de nye porte

```bash
npm start
```

`npm start` tjekker OneUptime dér, hvor ingressen nu lytter, `127.0.0.1:8080`, og slutter med **OneUptime is up!**

Kun denne server når nu ingressen. Ingressen sender anmodninger videre efter værtsnavn: Kun `HOST` og `localhost` når hele applikationen, og ethvert andet navn, også adressen `127.0.0.1`, behandles som en statussides domæne. Derfor sender din proxy `HOST` videre, det navn browseren bad om, sonden kalder `http://localhost:8080`, og tjekket, som `npm start` slutter med, forbinder ligesom `npm run doctor` til `127.0.0.1:8080` med værtsnavnet `localhost:8080`.

#### Konfigurér proxyen

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy henter og fornyer selv certifikatet, omdirigerer HTTP til HTTPS og sender WebSocket-forbindelser igennem. Genindlæs Caddy, når du har ændret filen, for eksempel med `sudo systemctl reload caddy`.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller Caddy og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
Certifikatstierne er der, hvor Certbot lægger et certifikat fra Let's Encrypt; brug stierne til dit eget certifikat, hvis det kommer et andet sted fra. Kontrollér filen, og genindlæs Nginx med `sudo nginx -t && sudo systemctl reload nginx`.

På Red Hat Enterprise Linux, systemer bygget på det som Rocky Linux og AlmaLinux, og Fedora lader SELinux ikke Nginx forbinde til OneUptime, og besøgende får **502 Bad Gateway**, indtil du kører `sudo setsebool -P httpd_can_network_connect on`.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller Nginx og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Kør Traefik på denne server som en tjeneste eller i en container med `network_mode: host`, så den når `127.0.0.1:8080`. Dens statiske konfiguration angiver indgangspunkterne, en certifikat-resolver og en længere læse-timeout, og en fil med dynamisk konfiguration sender `HOST` til OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik henter og fornyer selv certifikatet, sender værtsnavnet videre, sætter `X-Forwarded-Proto` og `X-Forwarded-For` i stedet for dem, en besøgende sender, og sender WebSocket-forbindelser og MCP-streams igennem. Fra Traefik 3 afslutter den en anmodning, den ikke har læst inden for 60 sekunder, såsom en lang upload: `readTimeout` giver den de 300 sekunder, som OneUptimes egen ingress har. Den begrænser ikke størrelsen på en anmodning, og OneUptimes ingress afviser en over 50 MB. Genstart Traefik, når du har ændret dens statiske konfiguration; den læser selv den dynamiske fil igen.

Docker-labels på OneUptimes ingress kan træde i stedet for den dynamiske fil. Angiv i så fald Docker som provider i den statiske konfiguration i stedet for `file`, og montér `/var/run/docker.sock` i Traefik, når den kører i en container:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Opret `docker-compose.override.yml` ved siden af `docker-compose.yml`, eller føj dette til den, du har; `npm start` og `npm run update` læser den:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Kør derefter `npm start`. Indgangspunkterne, certifikat-resolveren og læse-timeouten bliver i den statiske konfiguration, da labels ikke kan angive dem. `7849` er den port, ingressen tager imod HTTP på inde i sin container.

Står Cloudflares proxy også foran Traefik, så angiv Cloudflares adresser under indgangspunktets `forwardedHeaders.trustedIPs`, så Traefik beholder den besøgendes adresse, som Cloudflare sender, og sæt `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik og ingressen.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller Traefik og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy læser certifikatet, efterfulgt af dets kæde, og dets nøgle fra én fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Behold sektionen `global` i `/etc/haproxy/haproxy.cfg`, og læg disse sektioner efter den i stedet for resten:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` tager imod besøgende over IPv6 og IPv4. HAProxy sender værtsnavnet videre, som browseren sendte det, `option forwardfor` føjer den besøgendes adresse til `X-Forwarded-For`, og `timeout tunnel` holder WebSocket-forbindelser åbne, mens de er stille. Den begrænser ikke størrelsen på en anmodning, og OneUptimes ingress afviser en over 50 MB. Kontrollér filen, og genindlæs HAProxy med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller HAProxy og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
På Debian og Ubuntu slår du de moduler til, som sitet har brug for:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache føjer selv den besøgendes adresse til `X-Forwarded-For`. `upgrade=websocket` kræver Apache 2.4.47 eller nyere. Certifikatstierne er der, hvor Certbot lægger et certifikat fra Let's Encrypt; brug stierne til dit eget certifikat, hvis det kommer et andet sted fra. Slå sitet til, og genindlæs Apache med `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

På Red Hat Enterprise Linux, systemer bygget på det som Rocky Linux og AlmaLinux, og Fedora lader SELinux ikke Apache forbinde til OneUptime, og besøgende får **503 Service Unavailable**, indtil du kører `sudo setsebool -P httpd_can_network_connect on`.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller Apache og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare afslutter TLS ved sin kant, og `cloudflared` på denne server bringer hver anmodning til ingressen, så ingen port på denne server behøver at være åben mod internettet. Opret tunnelen med `cloudflared tunnel create oneuptime`, som skriver dens fil med loginoplysninger, og peg `HOST` på den med `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Flyt derefter filen med loginoplysninger til `/etc/cloudflared`, og send `HOST` til ingressen:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Kør `cloudflared` på denne server som en tjeneste eller i en container med `network_mode: host`, så den når `localhost:8080`, og genstart den, når du har ændret filen. I en tunnel, du i stedet administrerer fra Cloudflares dashboard, router du `HOST` til tjenesten `http://localhost:8080` dér.

Cloudflare sender værtsnavnet videre, sender `X-Forwarded-Proto`, føjer den besøgendes adresse til `X-Forwarded-For` og sender WebSocket-forbindelser igennem. Den afslutter en anmodning med fejl 524, når OneUptime er mere end 100 sekunder om at svare på den, hvor OneUptimes egen ingress venter 300 sekunder. Den tager imod anmodninger på op til 100 MB på sine Free- og Pro-planer, mere end de 50 MB, OneUptimes ingress tager imod.

Cloudflare sender kun de navne videre, den leverer: statussider, dashboards og formularer på deres egne domæner når kun tunnelen som zoner i din Cloudflare-konto, hver routet til tunnelen med sin egen regel over den sidste, eller som custom hostnames i Cloudflare for SaaS.

`config.env` beholder indstillingerne fra trinnene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller Cloudflare og ingressen, da `cloudflared` ikke føjer nogen adresse til `X-Forwarded-For`. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
En Application Load Balancer afslutter TLS med et certifikat fra AWS Certificate Manager og videresender hver anmodning til port 80 på denne server. Som med enhver proxy på en anden maskine springer du det første trin ovenfor over: ingressen bliver på port 80 og 443, og kun load balancerens sikkerhedsgruppe må nå dem. Sæt load balanceren op med:

- En målgruppe med protokollen `HTTP` og porten `80`, denne server som mål og sundhedstjek på stien `/status/live`, som OneUptime svarer på uanset værtsnavnet.
- En listener for `HTTPS` på port 443 med dit certifikat, der videresender til målgruppen, og en for `HTTP` på port 80, der omdirigerer til HTTPS.
- En inaktivitets-timeout på 300 sekunder i load balancerens attributter i stedet for 60, så længe som OneUptimes egen ingress venter på sine langsomste svar.

Load balanceren sender værtsnavnet videre, sender `X-Forwarded-Proto`, føjer den besøgendes adresse til `X-Forwarded-For` og sender WebSocket-forbindelser igennem. Den begrænser ikke størrelsen på en anmodning, og OneUptimes ingress afviser en over 50 MB.

`config.env` beholder indstillingerne fra det trin, der fortæller OneUptime, at den står bag en proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som tæller load balanceren og ingressen. `npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Hver af dem sender `X-Forwarded-Proto`, som fortæller OneUptime, at en besøgende kom over HTTPS. Enhver anden proxy skal også sende den, ellers holdes login-cookies for statussider og dashboards på dine egne domæner ikke på HTTPS.

#### Åbn din instans gennem proxyen

Åbn `https://oneuptime.example.com`. Du bør se OneUptimes loginside, leveret med din proxys certifikat.
:::

> [!NOTE]
> OpenTelemetry når også OneUptime gennem din proxy: over HTTP på `/otlp` og over gRPC, som [Gennem din egen proxy](#gennem-din-egen-proxy) beskriver.

### Lad sonder, agenter og CLI'en komme gennem en firewall

En webapplikationsfirewall foran OneUptime, såsom Cloudflares eller AWS WAF, kan afvise anmodninger, der ikke kommer fra en browser. OneUptimes programmer siger, hvad de hedder, i headeren `User-Agent` i hver anmodning, så du kan skrive en regel, der lader dem komme igennem:

| Program | `User-Agent` |
| --- | --- |
| [Sonder](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agenter på dine [servere](/docs/monitor/server-monitor), [Docker-værter](/docs/telemetry/docker-host) og [Kubernetes-klynger](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| AI-agenten til Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| De andre [AI-agenter til infrastruktur](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI'en](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Sammenlign hvert navn frem til skråstregen: versionen efter den ændrer sig med hver udgivelse. Alle kan sende disse navne, så lad kun reglen springe tjekkene for bots og browsere over; OneUptime kontrollerer selv hvert programs nøgle. OpenTelemetry Collectors og SDK'er sender deres egne navne, og det, en sonde [sender videre for andre systemer](/docs/probe/incoming-request-ingress), beholder afsenderens `User-Agent`.

### Egne domæner bag din egen proxy

Statussider, dashboards og formularer på deres egne domæner når også OneUptime gennem din proxy, så proxyen skal levere hvert af de domæner over HTTPS. To opsætninger gør det uden ændringer i proxyen, når nogen tilføjer et domæne, og kun for et domæne, hvis CNAME-post OneUptime har verificeret:

| | Caddy bestiller certifikaterne | HAProxy sender domænerne videre til OneUptime |
| --- | --- | --- |
| **Hvem der bestiller et domænes certifikat** | Caddy, første gang nogen åbner domænet | OneUptime, fra Let's Encrypt, når domænet er verificeret |
| **HOST's certifikat** | Caddys | Din proxys |
| **Indstillinger** | Dem fra trinnene ovenfor | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx gør ingen af delene: den bestiller ingen certifikater, og mens den afslutter TLS for `HOST`, kan den ikke også sende andre navne uændret videre og stadig navngive hver besøgende over for OneUptime. Bag Nginx uploader du et certifikat til hvert domæne under dets **Flere felter**, eller du sætter i stedet Caddy eller HAProxy foran OneUptime.

#### Lad Caddy bestille certifikaterne

Før Caddy bestiller et certifikat til et navn, den ikke har et til, spørger den OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` svarer `200` for domænet for en statusside, et dashboard eller en formular, hvis CNAME-post OneUptime har verificeret, og `404` for ethvert andet navn, så ingen kan få Caddy til at bestille certifikater til deres egne navne. Erstat Caddyfilen fra trinnene ovenfor med:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Genindlæs Caddy, for eksempel med `sudo systemctl reload caddy`. `config.env` beholder indstillingerne fra trinnene ovenfor, `TRUSTED_PROXY_HOPS=2` medregnet: Caddy erstatter enhver `X-Forwarded-For`, en besøgende sender, med den adresse, den ser.

Det første besøg på et nyligt verificeret domæne venter et par sekunder, mens Caddy bestiller dets certifikat. Et domæne, der er verificeret inden for det sidste minut, kan svare `404`, indtil minuttet er gået, da OneUptime beholder hvert svar et minut. Caddy sender hvert navn videre, som browseren sendte det, så OneUptime leverer domænets statusside, dashboard eller formular.

#### Send domænerne videre til OneUptime med HAProxy

Her afslutter HAProxy TLS for `HOST` med sit eget certifikat og sender alle andre navne uændret videre til OneUptimes ingress, som bestiller hvert domænes certifikat fra Let's Encrypt og leverer det, ligesom den gør uden en proxy foran. En forbindelse, der sendes uændret videre, har ingen `X-Forwarded-For`, som proxyen kan føje den besøgende til, så HAProxy navngiver i stedet hver besøgende med PROXY-protokollen, på hver forbindelse, den åbner til ingressen, `HOST`'s medregnet. Ingressen tilføjer så den eneste post i `X-Forwarded-For`, som OneUptime tæller, så `TRUSTED_PROXY_HOPS` går tilbage til `1`.

Ingressen ser HAProxys forbindelser komme fra gatewayen i OneUptimes Docker-netværk. Udskriv dens adresse:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Sæt den i `config.env` i stedet for `172.18.0.1`, ved siden af indstillingerne fra trinnene ovenfor:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy læser `HOST`'s certifikat, efterfulgt af dets kæde, og dets nøgle fra én fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Kontrollér filen, og genindlæs HAProxy med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, og kør så `npm start`. Ingressen tager nu kun imod forbindelser, der åbner med PROXY-protokollen, på port 8080 og 8443, og `npm start`, `npm run doctor` og den medfølgende sonde når den i stedet på `127.0.0.1:7848` (se [Bag en load balancer, der sender PROXY-protokollen](#bag-en-load-balancer-der-sender-proxy-protokollen)).

`npm run doctor -- --all` siger så `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Et eget domæne leveres med sit eget certifikat fra Let's Encrypt inden for 15 minutter efter at være verificeret: dets kolonne Status siger hvornår.

## Send OTLP via gRPC

Ingressen tager imod OTLP over gRPC uden TLS på serverens port 4317, OpenTelemetrys standard, hvor `ONEUPTIME_OTLP_GRPC_PORT` i `config.env` udgiver den. Peg en exporter på `oneuptime.example.com:4317` med TLS slået fra, og send din indtagelsesnøgle i headeren `x-oneuptime-token`. I en OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Uden TLS kan alle på netværket mellem exporteren og OneUptime læse indtagelsesnøglen og telemetrien, så brug port 4317 på et netværk, du stoler på. Over internettet sender du gRPC over TLS: til port 443, når OneUptime selv leverer sin adresse over HTTPS, med et certifikat fra Let's Encrypt (`PROVISION_SSL=true`) eller [dit eget](#brug-dit-eget-certifikat) (`SSL_CERTIFICATE_FILE`), eller gennem din egen proxy.

### Gennem din egen proxy

Din proxy afslutter TLS, så exportere sender til `oneuptime.example.com:443` over TLS, uden `insecure: true`. Sat op, som [Brug din egen reverse proxy](#brug-din-egen-reverse-proxy) viser, sender Caddy, Traefik, HAProxy og Apache gRPC videre sammen med alt andet. Nginx sender som standard ikke trailers videre, og i dem siger gRPC, om OneUptime tog imod telemetrien, så dens konfiguration sender gRPC til port 4317 som HTTP/2 uden TLS.

Enhver anden proxy skal tage imod HTTP/2 fra exportere og enten sende trailers videre eller også sende de stier, der begynder med `/opentelemetry.proto.collector.`, til port 4317. Med proxyen på en anden maskine er det port 4317 på denne server i stedet for `127.0.0.1:4317`: lad kun proxyen nå den.

### Luk porten

Lad indstillingen være tom i `config.env`, og kør `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP bliver ved med at virke på `ONEUPTIME_HTTP_PORT`. En `config.env` fra før denne indstilling har ingen linje til den, så porten forbliver lukket, indtil `npm run update` tilføjer linjen. `NGINX_HTTP2=off` slår også gRPC fra på denne port.

`npm run doctor` sender porten et kald uden nøgle, som en exporter ville, og siger, om OneUptime svarer på det.

## Besøgendes adresser

OneUptime tæller hver besøgende efter den adresse, vedkommende forbinder fra: loginbegrænsningerne, de øvrige begrænsninger pr. adresse og IP-tilladelseslisterne for statussider og dashboards læser den alle. Tre opsætninger kræver en indstilling, for at den adresse er den besøgendes egen:

| Opsætning | Indstilling |
| --- | --- |
| Folk når OneUptime via IPv6, for eksempel gennem en `AAAA`-post | IPv6 på OneUptimes netværk, i `docker-compose.override.yml` |
| Din egen reverse proxy står foran OneUptime | `TRUSTED_PROXY_HOPS=2`, med ingressen udgivet på `127.0.0.1` (se [Brug din egen reverse proxy](#brug-din-egen-reverse-proxy)) |
| En load balancer, der selv afslutter hver forbindelse, står foran: DigitalOceans, Hetzners, en Linode NodeBalancer, en AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true` med load balancerens adresser (se [Bag en load balancer, der sender PROXY-protokollen](#bag-en-load-balancer-der-sender-proxy-protokollen)) |

Uden IPv6 på OneUptimes netværk giver Docker hver besøgende, der kommer via IPv6, videre til OneUptime fra én adresse af sin egen, og OneUptime tæller dem alle som én besøgende: én persons mislykkede logins kan låse de andre ude. At slå IPv6 til kræver Docker Engine 27 eller nyere (`docker version` viser din).

:::steps
### Slå IPv6 til

Opret `docker-compose.override.yml` ved siden af `docker-compose.yml`, eller føj dette til den, du har; `npm start` og `npm run update` læser den:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Genstart OneUptime

```bash
npm stop
npm start
```

OneUptime stopper og starter igen med IPv6 på sit netværk. Dine data bevares. Docker kan ikke fjerne et netværk, som en container af din egen stadig er forbundet til, for eksempel en reverse proxy: frakobl den først fra OneUptimes netværk, og forbind den igen bagefter. Stopper `npm start` med `has active endpoints`, så frakobl den og kør `npm stop` og `npm start` igen.

### Tjek netværket

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Den skriver `"EnableIPv6": true,`.
:::

### Bag en load balancer, der sender PROXY-protokollen

En load balancer, der selv afslutter hver forbindelse, sender hver besøgende videre til OneUptime fra sin egen adresse, så OneUptime tæller dem alle som én besøgende. De fleste af den slags load balancere kan sende PROXY-protokollen, som navngiver den besøgende i starten af hver forbindelse: i DigitalOceans og Hetzners indstillinger for load balancere er det en kontakt, der hedder **Proxy Protocol**, og på en Linode NodeBalancer er det **Proxy Protocol** i hver ports konfiguration.

Slå den til på load balanceren og i `config.env` på samme tid. Når den er slået til, tager ingressen kun imod forbindelser, der åbner med PROXY-protokollen, dér, hvor `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` og `ONEUPTIME_OTLP_GRPC_PORT` udgiver den, og dropper alle andre:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` er de adresser, load balanceren forbinder til denne server fra, adskilt med kommaer: dens private netværks område eller dens egne adresser. OneUptime tager kun den besøgendes adresse fra PROXY-protokollen på forbindelser fra dem, og en forbindelse fra et hvilket som helst andet sted beholder sin egen. Kør derefter `npm start`, som stopper, hvis kontakten er slået til uden en adresse.

Lad intet andet end load balanceren nå de porte, med din cloududbyders firewall: den, der når dem fra en adresse, du stoler på, kan opgive en hvilken som helst adresse som sin egen.

Denne servers egne anmodninger, fra de medfølgende sonder, det tjek, `npm start` slutter med, og `npm run doctor`, går til `127.0.0.1:7848`, hvor ingressen tager imod dem uden PROXY-protokollen, mens den er slået til; `npm start` peger sonderne dertil og siger det. Behold `TRUSTED_PROXY_HOPS`, som den er: en load balancer, der sender PROXY-protokollen, tilføjer ingen `X-Forwarded-For`.

Den [selvstændige hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs) tager begge indstillinger i sin `.env`. Dens sonde når ingressen ved dens navn på hurtigstartens eget netværk, så peg også dér sonden på den port, der tager imod anmodninger uden PROXY-protokollen, med `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` i samme `.env`: ellers viser den Afbrudt og kører ingen monitor.

For at slå den fra tømmer du `INGRESS_PROXY_PROTOCOL` i `config.env`, slår den fra på load balanceren og kører `npm start`.

Når flere personer logger ind fra den samme private netværksadresse, siger siden **OneUptime-tilstand** i Admin Dashboard det, med den indstilling, der ændrer det.

## Bag en udgående proxy

Når denne server kun når internettet gennem en proxy, har tre dele af OneUptime brug for den. Hver tager den fra sit eget sted:

| Hvad der når internettet | Hvor dens proxy sættes |
| --- | --- |
| OneUptimes app og globale Runner samt workeren, den kritiske worker og telemetriskriveren i skaleringsoverlayet: e-mail- og SMS-udbydere, Slack, Microsoft Teams, webhooks, LLM-udbydere og Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` og `NO_PROXY` i `config.env` |
| Sonden, til de websteder, den overvåger | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` og `GLOBAL_PROBE_1_NO_PROXY` i `config.env` |
| Docker, når den henter OneUptimes images | Docker-dæmonens egen proxy |

Før den henter noget, advarer `npm start`, når en proxy er sat, men Docker-dæmonen ikke har nogen, og når din shell har en proxy, som `config.env` ikke nævner.

:::steps
### Angiv proxyen i config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Et brugernavn og en adgangskode skrives i URL'en, procentkodet: `http://user:p%40ss@proxy.corp.example:3128` for adgangskoden `p@ss`. Angiv proxyen ved en adresse, containerne når. Inde i en container er `127.0.0.1` og `localhost` selve containeren, ikke denne server.

OneUptimes egne tjenester nås altid direkte. `NO_PROXY` nævner de andre værter, der skal nås direkte, adskilt med kommaer: et navn, et suffiks som `.corp.example` eller et område som `10.0.0.0/8`. En `config.env` fra før disse linjer har dem ikke: `npm run update` tilføjer dem.

### Giv Docker-dæmonen proxyen

På Linux åbner du en drop-in-fil til Dockers tjeneste:

```bash
sudo systemctl edit docker
```

Tilføj disse linjer, og gem:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Genstart Docker. OneUptimes containere stopper, mens den genstarter:

```bash
sudo systemctl restart docker
```

`docker info` viser nu proxyen som `HTTP Proxy` og `HTTPS Proxy`. På Docker Desktop sætter du den i stedet i Docker Desktops egne indstillinger, under Resources og derefter Proxies.

### Start OneUptime med proxyen

```bash
npm start
```

Containerne oprettes igen med proxyen. `docker compose restart` læser ikke `config.env` igen.
:::

Du kan se, hvad serveren bruger, ved at åbne supportpakken i Admin Dashboard. Dens `outboundProxy` nævner proxyen ved vært og port, aldrig ved dens brugernavn eller adgangskode, og angiver de værter, der nås direkte, uanset hvad `NO_PROXY` siger. Se [Adgang til privat netværk](/docs/self-hosted/private-network-access#bag-en-udgående-proxy) for, hvilke forbindelser der bruger proxyen.

## Stol på din egen certifikatudsteder

OneUptime stoler på de offentlige certifikatudstedere. En server, hvis certifikat din egen certifikatudsteder har underskrevet, afvises, indtil OneUptime også stoler på den udsteder: et SMTP-relæ, en SSO-udbyder, en webhook, et websted, du overvåger, eller en proxy, der inspicerer TLS. Én indstilling får alle dele af OneUptime til at stole på den.

:::steps
### Læg certifikaterne på serveren

Kopiér din certifikatudsteders certifikat ind i mappen `certs` i OneUptime-mappen, og lad alle brugere på serveren læse det:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Filen er i PEM-format: den starter med `-----BEGIN CERTIFICATE-----`. For at stole på flere udstedere lægger du deres certifikater efter hinanden i filen. Et certifikat i DER-format konverteres med `openssl x509 -inform der -in ca.crt -out ca.pem`. Git lader dine filer i mappen `certs` være i fred.

### Angiv filen i config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

En sti, der ikke starter med `/`, læses fra OneUptime-mappen. En `config.env` fra før denne indstilling har ikke linjen: `npm run update` tilføjer den.

### Start OneUptime med din certifikatudsteder

```bash
npm start
```

`npm start` tjekker først filen. Den stopper, når filen mangler eller ikke indeholder noget certifikat, og siger, hvor mange certifikatudstedere OneUptime stoler på.
:::

Docker Compose monterer filen, skrivebeskyttet, i appen, ingressen, sonderne og den globale Runner og i workeren, den kritiske worker og telemetriskriveren i skaleringsoverlayet. Hver af dem stoler på den ud over de offentlige certifikatudstedere: til e-mail, single sign-on, webhooks, LLM-udbydere, Let's Encrypt eller [din egen ACME-server](#bestil-certifikater-fra-en-anden-acme-server-eller-over-dns) og hver monitor. Når de starter, giver sonderne den også til browserne i syntetiske monitorer. Den [selvstændige hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs) monterer den på samme måde i sin app, ingress, sonde, globale Runner og doctor: angiv den i dens `.env`, set fra mappen, som `compose.quickstart.yml` ligger i, for eksempel `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, og kør derefter `docker compose -f compose.quickstart.yml up -d`. Den har ingen `npm start`, der tjekker filen: når filen ikke findes, stopper starten, før den erstatter nogen container.

Hver container læser filen, når den starter. Når du har ændret filens indhold, så genstart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` og `NODE_TLS_REJECT_UNAUTHORIZED` i `config.env` når ingen container, så de ændrer intet: `npm run doctor` siger det, når den finder dem. Slå ikke certifikattjek fra for at nå sådan en server. Så kunne alle på netværket læse og ændre det, OneUptime sender.

`TWILIO_CA_BUNDLE` nævner, når den er sat, de eneste certifikatudstedere, som OneUptimes anmodninger til Twilio stoler på: ikke de offentlige og ikke dine. Lad den være tom, så stoler de anmodninger på begge.

**OneUptime-tilstand** i Admin Dashboard advarer 30 dage før, en af dine certifikatudstedere udløber, og siger, når en er udløbet, eller filen ikke kan læses. Supportpakken oplister dem i `trustedCaCertificates`: navn, udsteder, udløbsdato og fingeraftryk for hver af dem, aldrig selve filen.

## Tjekliste til produktion

Docker Compose kører én kopi af hver tjeneste på én server, hvilket passer til små teams og homelabs. Gå denne liste igennem, før du stoler på den.

| Område | Hvad du gør |
| --- | --- |
| **Hemmeligheder** | Ingen værdi i `config.env` er stadig en pladsholder `please-change-this-to-random-value`. Se [Generér tilfældige hemmeligheder](#generér-tilfældige-hemmeligheder), og [Skift databasens adgangskode](#skift-databasens-adgangskode) for en installation, der startede med pladsholderen i `DATABASE_PASSWORD`. Kun du kan læse `config.env`: `npm run doctor` siger, når andre brugere af serveren kan, og `npm run doctor -- --fix` ændrer det. Se [Opbevar hemmeligheder i dit hemmelighedslager](/docs/self-hosted/hardening#opbevar-hemmeligheder-i-dit-hemmelighedslager). |
| **HTTPS** | Folk når OneUptime over HTTPS, og `HTTP_PROTOCOL=https` er angivet. Se [Opsæt HTTPS](#opsæt-https). |
| **Tilmeldinger** | Når dit team har konti, så slå **Tillad tilmelding** fra under **Indstillinger > Godkendelse** i Admin Dashboard. |
| **Login-links** | Loginsiden tilbyder at sende folk et link på e-mail, der logger dem ind, og det kræver en mailserver. Hvis du ikke ønsker det, så slå **Lad folk logge ind med et link sendt på e-mail** fra under **Indstillinger > Godkendelse** i Admin Dashboard. Se [Log ind med et link sendt på e-mail](/docs/introduction/your-account#log-ind-med-et-link-sendt-på-e-mail). |
| **Firewall** | Kun port 80 og 443 (og SSH) er åbne mod internettet. OneUptime udgiver kun PostgreSQLs port 5400 på `127.0.0.1`. Luk enhver anden port, du udgiver, med din cloududbyders firewall: `ufw`-regler gælder ikke for porte, Docker udgiver. |
| **Start ved opstart** | Docker starter ved hver opstart, så OneUptime kommer tilbage efter en genstart. På en server med systemd udskriver `systemctl is-enabled docker` `enabled`; gør den ikke det, så kør `sudo systemctl enable docker`. Installationsprogrammet slår det til, og `npm start` og `npm run doctor` siger, når det er slået fra. |
| **Besøgendes adresser** | Siden **OneUptime-tilstand** i Admin Dashboard melder ikke, at flere personer logger ind fra den samme adresse. Se [Besøgendes adresser](#besøgendes-adresser). |
| **Backups** | Der tages backup af PostgreSQL hver dag, og kopierne forlader serveren. Se [Backup og gendannelse](#backup-og-gendannelse). En gendannelse er blevet øvet: se [Nødgendannelse](/docs/installation/disaster-recovery#øv-en-gendannelse). |
| **E-mail** | Der er sat en mailserver op under **Indstillinger > Notifikationer > E-mails** i Admin Dashboard, så OneUptime kan sende invitationer og notifikationer. Se [SMTP](/docs/emails/smtp). |
| **Disk** | Den ledige plads overvåges. ClickHouse vokser med den telemetri, du gemmer (se [Dimensionering og kapacitetsplanlægning](/docs/installation/sizing)); hver containers log er begrænset til 50 MB (3 roterede filer). Dockers datamappe ligger på en disk med plads til at vokse: se [Læg OneUptimes data på sin egen disk](#læg-oneuptimes-data-på-sin-egen-disk). |
| **Opdateringer** | OneUptime opdateres mindst én gang om ugen. Der kommer ofte nye releases. Se [Opdatér OneUptime](#opdatér-oneuptime). |
| **Overvågning udefra** | Nogen uden for OneUptime hører om det, når den stopper. Se [Hold øje med OneUptime udefra](#hold-øje-med-oneuptime-udefra). |
| **Egne metrikker** | OneUptime sender sine egne metrikker, traces og logs til noget uden for sig selv, som advarer om dem. Se [Overvåg OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Høj tilgængelighed** | Hvis du har brug for det, så skift til [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes. Se [Flyt OneUptime](/docs/installation/move). |

### Skift databasens adgangskode

PostgreSQL beholder den adgangskode, den blev oprettet med, så ændrer du kun `DATABASE_PASSWORD` i `config.env`, låser du OneUptime ude af sin database. For at give en installation, der startede med pladsholderen, sin egen adgangskode skal du ændre den i PostgreSQL og i `config.env` samtidig og derefter starte OneUptime igen:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Har du angivet `DATABASE_BACKUP_PASSWORD` og `DATABASE_RESTORE_PASSWORD`, så giv dem også den nye værdi.

## Backup og gendannelse

PostgreSQL indeholder alt, hvad du konfigurerer: monitorer, hændelser, statussider, brugere. `npm run backup` dumper det til en fil i mappen `Backups`, og `npm start` planlægger det hver nat. Enterprise Edition kan også tage backup af PostgreSQL og ClickHouse efter en tidsplan til lager, du selv ejer, fra Admin Dashboard: se [Sikkerhedskopier](/docs/installation/backups). [Nødgendannelse](/docs/installation/disaster-recovery) fortæller, hvor meget hver måde at tage backup på kan miste, og hvordan du øver en gendannelse.

:::steps
### Giv backupscriptet databasens adgangskode

Lad `DATABASE_BACKUP_PASSWORD` stå tom i `config.env` for automatisk at genbruge `DATABASE_PASSWORD` (eller angiv en separat adgangskode, hvis PostgreSQL kører eksternt).

### Kør backuppen

```bash
npm run backup
```

Den kører Docker direkte uden `sudo` og skriver `Backups/db-<date>T<time>Z-v<version>.backup`, navngivet efter hvornår den startede, i UTC, og den OneUptime-version, der lavede den. Efter en vellykket backup sletter den dem, der blev lavet mere end `BACKUP_KEEP_DAYS` dage før den (14 som standard; 0 beholder dem alle), og den nægter at starte, når mappen har mindre plads end den seneste backups størrelse plus en femtedel, i stedet for at fylde den disk, databasen ligger på. Tag backup af `config.env` (især `ENCRYPTION_SECRET` eller den fil, `ENCRYPTION_SECRET_FILE` nævner) separat. Kør den som den bruger, der ejer `config.env`, eller som root: ingen andre kan læse en privat `config.env`.

Hver kørsel fortæller OneUptime, hvordan det gik, så Serveropsætning i Admin Dashboard viser, hvornår den seneste backup blev færdig, og siger til, når en backup mislykkedes, eller den seneste er mere end en uge gammel. En kørsel, hvis dump mislykkedes, siger det og slutter med en fejl, så et cron-job kan se det.

En backup, der fejler, eller ingen backup i en uge, er noget, der skal rettes, i OneUptime-tilstand, og masteradministratorer får besked via deres [Besked om nedbrud](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper) og én gang til, når backupperne virker igen.

### Tjek den natlige backup

`npm start` planlægger `npm run backup` hver dag kl. 03:00, denne servers tid: med en systemd-timer, `oneuptime-backup.timer`, når den kører som root, ellers i `/etc/cron.d/oneuptime-backup`, ellers i din crontab. Hver planlagt kørsel skriver, hvad den gjorde, i `Backups/backup.log` og efterlader 2 GB ledigt på disken ud over sit dump (en tiendedel på en disk mindre end 20 GB): når der er mindre plads, laver den intet dump, og Serveropsætning siger, at backuppen fejlede på grund af manglende diskplads. Hvor det er en systemd-timer, siger dette, hvornår den kører næste gang:

```bash
systemctl list-timers oneuptime-backup.timer
```

I en crontab viser `crontab -l` den. For at tage backup på et andet tidspunkt skal du sætte `BACKUP_AT` i `config.env` (f.eks. `BACKUP_AT=01:30`) og køre `npm start`. For at slå tidsplanen fra skal du sætte `BACKUP_SCHEDULE=off` og køre `npm start`. `npm run doctor` siger, når tidsplanen mangler eller er forældet, og `npm run doctor -- --fix` lægger den tilbage. `npm start` planlægger intet, så længe Enterprise Editions planlagte backups er slået til, eller så længe et af dine egne cron-jobs kører `npm run backup`. `backup.sh` og `restore.sh` kører fra deres egen mappe, så `bash /opt/oneuptime/backup.sh` virker fra enhver mappe.

### Tjek, at en backup kan gendannes

En backup, der er skrevet, er endnu ikke en backup, der kan gendannes. Kør dette for at tjekke en:

```bash
npm run backup -- --verify
```

Efter backuppen gendanner den dumpet i en midlertidig PostgreSQL i Docker med `pg_restore --exit-on-error`, tæller dens projekter og fjerner den midlertidige PostgreSQL. Intet, OneUptime bruger, ændres. Når dumpet ikke kan gendannes, siger kørslen hvorfor og slutter med en fejl, og dumpet beholdes. Sæt `BACKUP_VERIFY=weekly` i `config.env`, så tjekker den natlige backup sit dump én gang om ugen og hver nat efter et tjek, der ikke bestod.

Tjekket kræver ledig diskplads, hvor Docker gemmer sine data, til en ekstra kopi af databasen. Når der ikke er nok, eller Docker ikke kan starte den midlertidige PostgreSQL, kører tjekket ikke: kørslen siger hvorfor og slutter med en fejl, og backuppen beholdes. Hvert tjek fortæller OneUptime, hvordan det gik, så Serveropsætning viser, hvornår en backup sidst blev gendannet, og hvor lang tid gendannelsen tog. Med `BACKUP_VERIFY=weekly` og intet bestået tjek i 30 dage siger Serveropsætning, at det ikke er bevist, at backupperne kan gendannes.

### Kopiér backupperne væk fra serveren

En backup på samme disk som databasen overlever ikke, at den disk går tabt.

Sæt `BACKUP_OFFSITE_DESTINATION` i `config.env`, så kopierer `npm run backup` hver backup, den laver, derhen, tjekker, at kopien har backuppens størrelse, og sletter de kopier dér, der blev lavet mere end `BACKUP_KEEP_DAYS` dage før den, aldrig den, den lige har lavet. Den kopierer med rclone i Docker-imaget `rclone/rclone`, så der er intet at installere. Står den tom, som den leveres, bliver backupperne kun på denne server. `BACKUP_OFFSITE_DESTINATION` er en af:

- `s3://my-bucket/oneuptime`: en mappe i en Amazon S3-bucket. Sæt bucketens region i `BACKUP_OFFSITE_REGION` (`us-east-1`, når den er tom) og en adgangsnøgle i `BACKUP_OFFSITE_ACCESS_KEY_ID` og `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, eller ingen af dem på en server, hvis instansrolle må bruge bucketen.
- Det samme i lager, der taler S3, f.eks. MinIO, Cloudflare R2, Backblaze B2 eller Wasabi, med dets adresse i `BACKUP_OFFSITE_ENDPOINT`, f.eks. `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: en mappe på en server, du når over SSH. Stien er fra roden af den server, så `sftp://backup@nas.example.com/~/oneuptime` er en mappe i hjemmemappen for `backup`, og `nas.example.com:2222` forbinder til port 2222. Den logger ind med den private nøgle, `BACKUP_OFFSITE_SSH_KEY` nævner, ellers `~/.ssh/id_ed25519`, `id_ecdsa` eller `id_rsa`, og kun på en server, hvis nøgle står i `~/.ssh/known_hosts`: forbind til den én gang med `ssh` for at lægge den dér. Det er filerne for den bruger, der kører backuppen; den natlige backup kører som den bruger, der kørte `npm start`.
- `/mnt/nas/oneuptime`: en mappe på denne server, f.eks. et netværksdrev, der er monteret dér.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

Nøglen, eller SSH-kontoen, skal kunne skrive, læse, vise og slette filer dér. `npm run doctor` gør hver af disse ting med en testfil og siger, hvilken der fejlede, så en fejl viser sig før nattens backup. Nøglerne og adgangssætningen vises aldrig og skrives aldrig til `Backups/backup.log`. ClickHouse-eksporten, som `--with-clickhouse` skriver, beskrevet nedenfor, kopieres med sin dump: hver af dens filer tjekkes for at være lige så stor der som her, og den slettes der sammen med dumpen. En indbygget ClickHouse-backup til `File(...)` kopieres ikke: den bliver i volumen `oneuptime_clickhouse`, på denne server. For også at have den væk fra serveren skal du skrive den til `S3(...)` eller bruge `--with-clickhouse`.

Når en kopiering fejler, bliver backuppen i mappen `Backups`, kørslen siger hvorfor og slutter med en fejl, og Serveropsætning viser backuppen som fejlende: den siger, at den seneste backup ikke blev kopieret væk fra serveren. Ellers siger Serveropsætning, om den seneste backup blev kopieret væk fra serveren eller kun ligger på denne server. En ClickHouse-eksport, der ikke kopieres hel, er også en fejlet kopiering, og det, der blev kopieret af den, slettes der. Når ClickHouse-delen er en indbygget backup til `File(...)`, siger Serveropsætning, at backuppen blev kopieret væk fra serveren, undtagen dens ClickHouse-del.

For også at kopiere `config.env`, med den `ENCRYPTION_SECRET`, en gendannelse har brug for, skal du sætte `BACKUP_OFFSITE_INCLUDE_CONFIG=true` og en lang adgangssætning i `BACKUP_OFFSITE_PASSPHRASE`. Ved siden af hver backup kopieres `config.env` krypteret med den adgangssætning som `config-<date>T<time>Z-v<version>.env.enc`. For at læse den, med OpenSSL 1.1.1 eller nyere, som spørger om adgangssætningen:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Opbevar adgangssætningen et andet sted end på denne server, f.eks. i en adgangskodeadministrator: uden den kan kopien af `config.env` ikke læses.
:::

Kun selve serveren når PostgreSQL: Den svarer på port 5400 på `127.0.0.1`. For at tage backup af den fra en anden maskine skal du åbne en SSH-tunnel fra den maskine og derefter forbinde til dens egen port 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Udgiv PostgreSQL på en adresse i et privat netværk
Hvis et værktøj på dit private netværk skal nå PostgreSQL uden en tunnel, så udgiv den også på serverens adresse i det netværk, på en port for sig. Opret `docker-compose.override.yml` ved siden af `docker-compose.yml`; `npm start` og `npm run update` læser den:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Brug serverens egen private adresse i stedet for `10.0.0.5`, aldrig en offentlig, og giv først PostgreSQL sin egen adgangskode (se [Skift databasens adgangskode](#skift-databasens-adgangskode)). Kør derefter `npm start`, så svarer PostgreSQL også på port 5401 på den adresse.
:::

ClickHouse gemmer din telemetri i Docker-volumet `oneuptime_clickhouse`. Sådan tager du backup af ClickHouse sammen med PostgreSQL:

- **Små instanser**: angiv `--with-clickhouse` (`npm run backup -- --with-clickhouse`, eller sæt `BACKUP_CLICKHOUSE=true` i `config.env`) for at eksportere hver ClickHouse-tabel til `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Store telemetrimængder (indbygget `BACKUP DATABASE`)**: sæt `CLICKHOUSE_BACKUP_DESTINATION` i `config.env` til det sted, ClickHouse skriver backuppen, og kør `npm run backup -- --clickhouse-native-backup` (eller sæt `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` gemmer den i volumen `oneuptime_clickhouse` og kræver ingen opsætning; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` holder den væk fra serveren. ClickHouse skriver den komprimeret uden at sende rækker gennem scriptet.

`--with-clickhouse` gemmer hver tabel, der indeholder rækker, én gang, ikke tabellerne og visningerne oven på dem, som OneUptime selv opretter igen. Rækkerne skrives ukomprimeret, og en kørsel afvises, når mappen ikke har plads til dem. Ingen af måderne gemmer Sikkerhedshændelsers adresse- og brugerboks, som kun husker i 30 dage, hvem en adresse eller en bruger var.

I en indbygget backups destination bliver `{BACKUP}` til dumpens navn, så hver backup får sin egen plads: ClickHouse overskriver ingen backup, og en destination med `{DAY}` fejler en måned senere, når den dags backup allerede ligger der. En `File(...)`-backup kræver plads på ClickHouses disk, og en kørsel afvises, når der er for lidt; den slettes sammen med sin dump. En backup i S3 bliver liggende, indtil bucketens egne livscyklusregler sletter den. Nøglerne står aldrig på en kommandolinje eller i det, backuppen udskriver.

Når ClickHouse-delen af en kørsel fejler, slutter kørslen med en fejl, og Serveropsætning viser backuppen som fejlende: den siger, at der blev taget backup af PostgreSQL, men at ClickHouse-backuppen fejlede.

For at gendanne ClickHouse sammen med PostgreSQL skal du køre `npm run restore -- --with-clickhouse`. Den gendanner eksporten i en ny ClickHouse-database og sætter den først derefter i stedet for OneUptimes, som den beholder som `oneuptime_old_<time>`, uden dens materialiserede visninger. Hvis et trin fejler, forbliver ClickHouses database, som den var. Når du er tilfreds med de gendannede data, så slet den gamle med kommandoen, som gendannelsen udskriver til sidst.

For at gendanne en indbygget backup i stedet skal du køre `npm run restore -- --clickhouse-native-restore`: den gendannes på samme måde. Backuppen skriver, hvor den blev lagt, uden sine nøgler, ved siden af dumpen i `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, så en backup i S3 gendannes med nøglerne i `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` gendanner den også, når backuppen ikke har nogen eksport. For at gendanne en fra et andet sted skal du angive den: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

For at gendanne PostgreSQL skal du lade PostgreSQL køre og sætte `DATABASE_RESTORE_*` i `config.env` (står `DATABASE_RESTORE_PASSWORD` tom, genbruges `DATABASE_PASSWORD`). Kør derefter `npm run restore` (eller `bash restore.sh`): den gendanner den nyeste backup i mappen `Backups`, og før den spørger, viser den, hvornår backuppen blev lavet, hvor gammel den er, dens størrelse og den version, der lavede den, og viser de fem nyeste. For at gendanne en anden skal du nævne den: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, eller sætte `DATABASE_RESTORE_FILENAME` til dens navn. Backupper, som en ældre udgivelse navngav `db-<day of the month>.backup`, gendannes på samme måde. Før den spørger, tjekker den også, at `ENCRYPTION_SECRET` er den nøgle, backuppen blev krypteret med, og stopper, når den ikke er det: sæt `ENCRYPTION_SECRET` til den værdi, den havde på den installation, der lavede backuppen, og kør den så igen. En backup, der blev lavet, mens `ENCRYPTION_SECRET` blev roteret, kræver begge nøgler fra den rotation, sådan som den installation, der lavede den, havde dem: den nye som `ENCRYPTION_SECRET` og den, den erstattede, som `ENCRYPTION_SECRET_PREVIOUS`.

Gendannelsen stopper selv OneUptime og starter den igen til sidst, så lad den køre. Før den ændrer noget, gemmer den databasen, som den er, i `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` springer dette over). Den gendanner backuppen i en ny database, opdaterer den til den installerede version af OneUptime og sætter den først derefter i stedet for OneUptimes database, som den beholder som `oneuptimedb_old_<time>`. Hvis et trin fejler, siger den hvilket, og OneUptimes database forbliver, som den var. Når du er tilfreds med de gendannede data, så drop den gamle database med den kommando, gendannelsen udskriver til sidst.

En backup kan gendannes på den version af OneUptime, der lavede den, eller en nyere. For at gå tilbage til en ældre version med en backup, den har lavet, skal du køre `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: den checker den version ud og sætter backuppen i databasens sted, før den starter den, som [Gå tilbage med Docker Compose](/docs/installation/upgrading#gå-tilbage-med-docker-compose) beskriver. `npm run rollback` går tilbage så langt som til 14.0.94: for en ældre version skal du checke dens tag ud og sætte `APP_TAG` til den, som det afsnit siger, og derefter gendanne en backup, som den version lavede. Med din egen PostgreSQL (`DATABASE_RESTORE_HOST`) skal dens bruger have ret til at oprette databaser (`ALTER USER <user> CREATEDB;`) og skal eje OneUptimes database eller være superbruger.

> [!CAUTION]
> `restore.sh` erstatter hele databasen med backuppen: alt, hvad der er ændret, siden backuppen blev lavet, er væk fra OneUptime. Den spørger, før den går i gang; tjek backuppen og det databasenavn, den viser.

## Kør kun det, du har brug for

Mange servere kører OneUptime til én opgave, f.eks. at overvåge websteder og udgive en statusside. En masteradministrator kan slå de produkter fra, som ingen bruger, for alle projekter på serveren på én gang, under **Indstillinger > Produkter** i Admin Dashboard.

- **Forudindstillinger** sætter alle kontakter med ét klik: **Overvågning og statussider** beholder Monitorer, Hændelser, Vagt, Statussider og Planlagt vedligeholdelse; **Hændelseshåndtering** tilføjer Advarsler, SLOs, Arbejdsgange og Runbooks; **Alt** beholder alle produkter. **Vælg produkter ét ad gangen** slår et enkelt produkt om. Brugere, Teams og Projektindstillinger er altid slået til.
- Et produkt, der er slået fra, forsvinder fra hvert projekts menu **Produkter**, fra Hjem og fra Søg, og **Projektindstillinger > Produkter** viser det som slået fra. Et link til en af dets sider siger, at produktet er slået fra på denne server, og hvem der kan slå det til.
- API'et, arbejdsgange og Slack-, Microsoft Teams-, Mattermost- og Matrix-apps afviser at oprette, ændre eller slette produktets poster, og Spørg AI udelader det. Læsning virker stadig, fordi produkter, der forbliver slået til, viser andres poster: en hændelse nævner sine monitorer.
- OneUptime AI starter intet arbejde på produktet: ingen undersøgelse, intet postmortem-udkast, ingen rettelse, ingen koderettelse og ingen indsigt. Mens Runbooks er slået fra, kører en runbook stadig efter sin egen tidsplan, webhook og regler, og intet andet starter en: hverken en person, automatisk afhjælpning, OneUptime AI, en sikkerhedsplaybook eller en arbejdsgang.
- Intet slettes, og det, der allerede kører, bliver ved med at køre: monitorer bliver ved med at tjekke, udgivne statussider forbliver oppe, og telemetri bliver ved med at komme, medmindre du også stopper indtaget. Et produkt, der slås til igen, kommer tilbage, som det var.

For at angive produkterne som kode skal du sætte `SERVER_PRODUCTS` i `config.env` (Helm: `products.onThisServer`) til `everything`, `monitoring-and-status-pages`, `incident-response` eller de produkter, der skal forblive slået til, efter deres nøgle, f.eks. `monitors,incidents,on-call,status-pages`. Det er en startværdi: Så snart en administrator gemmer **Indstillinger > Produkter**, gælder det, vedkommende gemte.

### Profilen Overvågning og statussider

For en server, der kun overvåger websteder og API'er og udgiver statussider, skal du angive disse i `config.env` og derefter køre `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Indstilling | Hvad den gør |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Alle projekter tilbyder Monitorer, Hændelser, Vagt, Statussider og Planlagt vedligeholdelse. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime gemmer ingen af de logs, metrikker, traces eller profiler, det får tilsendt. SNMP-traps, som sonderne videresender, gemmes heller ikke som logs, men de opretter stadig hændelser og advarsler gennem de monitorer, der holder øje med dem. Protokoller, Metrikker, Spor, Ydeevneprofiler og Undtagelser vises som slået fra. |
| `GLOBAL_RUNNER_REPLICAS=0` | Tjenesten `global-runner` starter ikke. Kun runbooks og OneUptime AI's koderettelser bruger den. |
| `MQTT_INGEST_ENABLED=false` | De MQTT-lyttere, som IoT-enheder sender til, er slået fra. |

Seks tjenester kører stadig: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` og `clickhouse`. ClickHouse bliver, fordi monitorer gemmer deres resultater og logs i den. På Kubernetes skal du sætte `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` og `globalRunner.enabled: false` i Helm-values.

**Hvad den kræver.** Målt på version 18.3.0 med Docker Compose, hver tjeneste begrænset til de samme 4 CPU-kerner, som på en server med 4 kerner. Hukommelse er det, `docker stats` rapporterer, gennemsnittet af fem målinger med 30 sekunders mellemrum:

| Tjeneste | I hvile | Med 100 monitorer |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| I alt | 1.964 MiB | 2.006 MiB |

I hvile er 10 minutter efter, at OneUptime er klar, uden monitorer. Med 100 monitorer er 30 minutter efter, at 100 Website-monitorer, der tjekker hvert minut, og en offentlig statusside, der viser dem, er tilføjet. Mens OneUptime starter, bruger tjenesterne mere i et minut eller to: op til 3.639 MiB tilsammen. I hvile brugte ingen af dem mere end en tiendedel af en CPU-kerne.

Efter de 30 minutter fyldte PostgreSQL's data 189 MiB og ClickHouse's 322 MiB, næsten alt sammen ClickHouse's egne logs: monitorernes tjek fyldte under 2 MiB.

Denne profil kører altså på en server med 4 CPU-kerner og 6 GB hukommelse, med plads til systemet, Docker og en opdatering. nginx i `ingress` starter én worker pr. kerne, så på en server med flere kerner bruger den mere: omkring 655 MiB med 32 kerner.

Én sonde tjekker med sine standardindstillinger op til 50 monitorer ad gangen: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) med 10 monitorer hver (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Den beder om flere, så snart den har plads, og er derfor ikke begrænset til 50 monitorer i minuttet: målt med 252 websteds-, API- og portmonitorer, der tjekker hvert minut, tjekkede den hver af dem hvert minut. Målingen ovenfor beholdt disse standardindstillinger: sonden tjekkede hver af de 100 monitorer hvert minut. En sonde, der kommer bagud, siger det i OneUptime-tilstand i Admin-dashboardet: hæv en af de to indstillinger i `config.env`, så den tjekker flere ad gangen.

## Hukommelsesgrænser

På en server, hvor Docker har mindre end 16 GB hukommelse, giver `npm start` ClickHouse, Valkey og `probe-1` hver sin hukommelsesgrænse og skriver den i `config.env`. OneUptimes egne tjenester kører ikke længere Node.js og har ingen grænse at sætte: `npm start` holder i stedet en andel af hukommelsen til hver af dem, lige så meget som dens Node.js-heap havde. Et travlt øjeblik får så én tjeneste til at arbejde inden for sin egen grænse i stedet for at løbe hele serveren tør for hukommelse. Med PostgreSQL's delte buffere og de holdte andele udgør grænserne tilsammen omkring fire femtedele af hukommelsen, og `npm start` viser, hvad den har sat.

| Indstilling | Hvad den begrænser | Andel af hukommelsen | Mindst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` og `browser-runner`, hver for sig: sonden og browserne i dens syntetiske kørsler | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` er 2048 MB på hver server, den sættes på: plads i `browser-runner` til én syntetisk kørsel på op til 1,5 GiB, så `probe-1` kører sine syntetiske kørsler én ad gangen, og loggen fra `browser-runner` siger det, når den starter. Den indgår ikke i de fire femtedele, da en kørsels browser, som regel 600 til 900 MiB, kun bruger sin hukommelse, mens kørslen står på. Så længe `config.env` sætter `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` eller `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, giver `npm start` ikke `probe-1` nogen grænse og siger det ved hver start: En `config.env` fra version 18.3.0 eller tidligere sætter dem til `4` og `1610612736`, fire kørsler ad gangen på op til 1,5 GiB hver, hvilket 2048 MB ikke kan rumme. Tøm begge for at få grænsen sat.

`npm start` udfylder en indstilling, der er tom eller mangler, og beholder en værdi, du har sat: en indstilling, du tømmer, dimensioneres igen ved næste start. Med 16 GB eller mere sætter den ingen, og hver tjeneste beholder sin egen standard. Den sætter heller ingen med low-RAM-overlayet, som selv begrænser hver container. En installation fra før disse indstillinger har `VALKEY_MAX_MEMORY=2gb` i `config.env`, som `npm start` beholder: når den siger, at grænserne tilsammen er for meget af hukommelsen, så tøm den indstilling.

`npm start` skriver også den hukommelse, den dimensionerede grænserne til, i `config.env` som `ONEUPTIME_MEMORY_SIZED_FOR`. Når Dockers hukommelse ændrer sig med mere end 5 %, som når du ændrer serverens størrelse, dimensionerer den igen hver grænse, der stadig har den værdi, den skrev. Med 16 GB eller mere, og uden skalerings-overlayet, tømmer den dem, så hver tjeneste igen tager sin egen standard. Den udskriver hver grænse, den ændrede. En grænse, du har ændret, bliver, som du satte den; når den er mindre end halvdelen af, hvad `npm start` ville give den, siger `npm start` det ved hver start.

ClickHouse afviser en forespørgsel, der ville bringe den over grænsen, og en fuld Valkey afviser skrivninger, som afsenderne af telemetri prøver igen. En `config.env` fra før 19.0.0 kan stadig indeholde de Node.js-heaps, som `npm start` skrev, såsom `APP_NODE_MAX_HEAP_MB`: `npm start` tømmer hver af dem, der stadig har den værdi, den skrev, da intet læser dem længere, og serveren nævner en, du selv har sat.

Med skalerings-overlayet dimensionerer `npm start` grænserne på enhver server, også med 16 GB eller mere, og holder en andel til hver replika af overlayets tjenester `worker`, `critical-worker` og `telemetry-writer`. Dens Valkey tager `SCALE_VALKEY_MAX_MEMORY`, 4 GB, når den er tom, i stedet for `VALKEY_MAX_MEMORY`, og PostgreSQL 1 GB shared buffers. Overlayet starter kun den Valkey, når `COMPOSE_PROFILES` nævner en profil, en hvilken som helst: med overlayet alene regner `npm start` ikke med nogen og overlader de 4 GB til ClickHouse. Så er tjenesternes andele mindre, og ClickHouse tager, hvad der er tilbage af 85 % af hukommelsen. Ingen tjeneste får holdt mere end 8096 MB.

| Indstilling | Hvad den begrænser | Andel af hukommelsen | Mindst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i bytes | Resten af 85 % | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` og `browser-runner`, hver for sig: sonden og browserne i dens syntetiske kørsler | 1/8 | 2048 MB |

På en server med 16 GB, hvor hvert lag kører med sine to replikaer, udgør grænserne 85 % af hukommelsen. `probe-1` kører ét syntetisk tjek ad gangen på en server med 16 GB, to ad gangen med 32 GB og fire med 64 GB. Når `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` eller `TELEMETRY_WRITER_REPLICAS` kører flere replikaer og bringer grænserne over ni tiendedele af hukommelsen, nævner `npm start` den indstilling, der skal sænkes. Tag overlayet ud på en server med 16 GB eller mere, så tømmer `npm start` de grænser, den skrev.

## Profiler til lav RAM og skalering

To Compose-overlayfiler følger med `docker-compose.yml` for at tilpasse OneUptime til begrænsede værter eller flerkernede servere uden at redigere grundfilen.

### Lav-RAM-overlay (servere med 4–8 GB)

Tilføj `docker-compose.low-ram.yml` for at begrænse containerhukommelse, tilpasse PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), begrænse Valkey (`VALKEY_MAX_MEMORY=256mb`) og ClickHouse-markcaches (`64 MiB` / `32 MiB`), slå telemetriindlæsning fra og springe `global-runner` over:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

Overlayet holder `ingress` på 512 MiB og nginx i den på to workers i stedet for én pr. kerne, så den ikke bruger mere hukommelse på en server med flere kerner. Vil du have et andet antal, så sæt `NGINX_WORKER_PROCESSES` i `config.env` og kør kommandoen ovenfor igen: hver worker bruger omkring 7 MiB, og med fire brugte `ingress` 359 MiB på version 18.3.0.

`npm start`, `npm run update` og de andre npm-scripts tilføjer overlayet, så længe `config.env` nævner det, med en `docker-compose.override.yml` efter det, når du har en. `SERVER_PRODUCTS=monitoring-and-status-pages` giver hvert projekt de produkter, overlayet er dimensioneret til: overvågning, statussider, hændelser og vagter. Indtagelse af telemetri forbliver slået fra med overlayet, uanset hvad `SERVER_PRODUCTS` siger.

Hvor Docker har mindre end 8 GB, spørger installationsprogrammet, om denne profil skal køre, og det gør `npm start` også i en terminal: svaret skrives i `config.env`, og `ONEUPTIME_COMPOSE_OVERLAY=none` husker et nej, så ingen af dem spørger igen. For at køre hele stakken skal du sætte `ONEUPTIME_COMPOSE_OVERLAY=none` og `SERVER_PRODUCTS` til de produkter, du vil have, og derefter køre `npm start`. En `config.env`, der nævner overlayet i `COMPOSE_FILE`, som denne vejledning tidligere sagde, virker fortsat.

### Skalerings-overlay og tilvalgsprofiler (servere med 16+ GB)

Tilføj `docker-compose.scale.yml` for at hæve hukommelsesgrænserne for PostgreSQL, ClickHouse og Valkey og eventuelt isolere dedikerede `worker`-, `critical-worker`-, `telemetry-writer`- og `pgbouncer`-lag med Docker Compose-profiler:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Sæt disse i `config.env`, og behold kun de profiler, du bruger, og deres indstillinger fra tabellen nedenfor, og kør derefter `npm start`. `npm start` og `npm run update` kører Compose med `config.env`, så begge beholder overlayet og dets profiler. `COMPOSE_PROFILES` nævner hver profil, du bruger: med den medfølgende ClamAV `COMPOSE_PROFILES=clamav,worker`. De beholder også en `docker-compose.override.yml`: Compose læser den kun selv, så længe `COMPOSE_FILE` ikke er sat, så de tilføjer den efter de filer, `COMPOSE_FILE` nævner.

| Profil | Hvad den tilføjer | Matchende indstillinger i `config.env` |
| --- | --- | --- |
| `worker` | Workers, der kører baggrundsjobbene i stedet for `app` (`WORKER_REPLICAS`, standard `2`). | Sæt `DISABLE_QUEUE_WORKERS=true`, så `app` kun håndterer API/UI/indlæsning. |
| `critical-worker` | Workers, der alene tager vagttilkald og eskaleringer, sondernes resultater, telemetrimonitorernes evalueringer og nye hændelsers opfølgninger, så en strøm af telemetri ikke kan sinke dem (`CRITICAL_WORKER_REPLICAS`, standard `2`). | Sæt `WORKER_QUEUES=-critical`, så `app` og `worker` overlader de køer til dem. |
| `telemetry-writer` | ClickHouse fan-in-skriverlag med fast størrelse (`TELEMETRY_WRITER_REPLICAS`, standard `2`). | Sæt `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-transaktionsforbindelsespool på intern port `6432`. | Sæt `DATABASE_HOST=pgbouncer` og `DATABASE_PORT=6432`. |

`npm start` stopper, før den starter noget, så længe `config.env` giver arbejde til et lag, der ikke ville køre, og siger, hvad der skal tilføjes: `DISABLE_QUEUE_WORKERS=true` uden en `worker`-tjeneste ville overlade køerne til ingen, så ingen notifikation ville blive sendt og intet planlagt job køre, og `WORKER_QUEUES=-critical` uden en `critical-worker`-tjeneste ville overlade tilkald til ingen. Når et lag kører på en anden server, f.eks. workers, der henter deres job fra denne servers PostgreSQL, så nævn det i `config.env`, som i `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker`-containerne starter kun kø-workers (`APP_ROLE=worker`), og `telemetry-writer`-containerne kun telemetri-endpoints (`APP_ROLE=telemetry-writer`): ingen af dem betjener API'et, UI'et eller dokumentationen eller lytter efter OTLP over gRPC eller MQTT. Skal en af dem også starte API'et, UI'et og dokumentationen, så sæt `WORKER_APP_ROLE=all` eller `TELEMETRY_WRITER_APP_ROLE=all` i `config.env`. `critical-worker`-containerne starter alene de kritiske køers workers (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), uanset hvad `WORKER_QUEUES` i `config.env` giver de andre.

Med overlayet dimensionerer `npm start` hukommelsesgrænserne efter serveren og holder en andel af hukommelsen til hver `worker`, `critical-worker` og `telemetry-writer`, som afsnittet om hukommelsesgrænser ovenfor siger.

Du kan også finjustere datalagrenes grænser direkte i `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` og Valkeys hukommelse: under dette overlay er det `SCALE_VALKEY_MAX_MEMORY` (`4gb`, når den er tom), ikke `VALKEY_MAX_MEMORY`.

Med profilen `pgbouncer` ser PostgreSQL kun de forbindelser, PgBouncers pulje åbner: højst `PGBOUNCER_DEFAULT_POOL_SIZE` (200 som standard), begrænset af `PGBOUNCER_MAX_DB_CONNECTIONS`. Når de alle er i brug, venter sætninger i PgBouncer og afvises efter `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 sekunder). **Tilstand > Kapacitet** læser PgBouncers pulje: når en sætning har ventet et sekund i den, eller sætninger venter ved to aflæsninger med et sekunds mellemrum, er **PostgreSQL-forbindelser** tæt på sin grænse, og masteradministratorerne får en e-mail. En pulje, der er fuld, uden at noget venter, er sund. Hæv `PGBOUNCER_DEFAULT_POOL_SIZE` i `config.env` inden for `PGBOUNCER_MAX_DB_CONNECTIONS` (450 som standard) og `POSTGRES_MAX_CONNECTIONS` (500 som standard), og hæv også dem, når den har brug for mere, og kør `npm start`. Eller giv PostgreSQL mere CPU, så hver sætning holder sin forbindelse i kortere tid. Ud over puljens forbindelser har PostgreSQL én for hver server, der kører baggrundsjob: På den hører serveren om nye job.

For at beholde overlayet og dets profiler gennem `npm start` og `npm run update` skal du sætte dem i `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` og `COMPOSE_PROFILES` med de profiler, du kører, f.eks. `worker,pgbouncer`. `config.example.env` viser hver indstilling, overlayet læser.

For at vide, om en server har brug for overlayet, så åbn **Admin Dashboard → OneUptime-tilstand → Kapacitet**. **Kapacitetsplan** siger, om noget på serveren er knapt: en grænse er næsten nået, eller telemetri bliver afvist. Når noget er det, udskriver den de `config.env`-linjer, der kører niveauerne i profilen `medium`, flettet med de filer og profiler, `config.env` allerede nævner, og derefter `npm start`.

## Læg OneUptimes data på sin egen disk

PostgreSQL, ClickHouse, Valkey og ClamAV gemmer deres data i Docker-volumer under Dockers datamappe: `/var/lib/docker`, medmindre du har flyttet den. På de fleste cloudservere ligger den på den lille systemdisk, selv når en større disk er tilsluttet til data, så OneUptime fylder systemdisken og lader den større stå tom. `npm start` advarer, når Dockers datamappe ligger på en disk under 100 GB, mens en større er monteret, og `npm start` og `npm run doctor` advarer, når mindre end en femtedel af dens disk er ledig. Sådan ser du, hvor Docker gemmer sine data, og hvor meget plads den disk har:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Disse trin flytter Dockers datamappe, og OneUptimes data med den, til en disk monteret på `/data`: sæt din disks monteringspunkt i stedet. OneUptime er nede fra første trin, indtil den starter igen, og kopieringen tager længere tid, jo flere data der er. Hvis Docker bruger containerd-imagelageret, bliver images i `/var/lib/containerd` på systemdisken: OneUptimes data flyttes alligevel. På en ny server er der intet at kopiere: før første `npm start` skal du sætte `data-root`, som tredje trin siger, og derefter køre `sudo systemctl restart docker`.

:::steps
### Stop OneUptime og Docker

I mappen `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Kopiér Dockers data til disken

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` bevarer hver fils ejer og rettigheder: installér den først, hvis serveren mangler den. Den gamle datamappe bliver, omdøbt, indtil OneUptime kører fra den nye.

### Peg Docker på den

Sæt `data-root` i `/etc/docker/daemon.json`. Hvis filen ikke findes, så opret den med dette:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Hvis den findes, så tilføj linjen `data-root` inden for dens krøllede parenteser med et komma mellem den og linjen før.

### Start Docker og OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Den anden kommando udskriver `/data/docker`. Hvis Docker eller OneUptime ikke starter, så sæt tingene tilbage, som de var: kør `sudo systemctl stop docker docker.socket`, tag linjen `data-root` ud af `/etc/docker/daemon.json`, kør `sudo mv /var/lib/docker.old /var/lib/docker` og `sudo systemctl start docker`, og derefter `npm start`.

### Slet den gamle kopi

Når OneUptime viser dine monitorer, hændelser og telemetri som før:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Gør disken større

Når disken, Docker gemmer sine data på, bliver fyldt, kan en cloudserver gøre den større på stedet, mens OneUptime kører. Gør disken større i din udbyders konsol, og udvid derefter dens partition og dens filsystem på serveren. Sådan ser du, hvilke det er:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For et ext4-filsystem på partition 1 af `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS skal du i stedet udvide filsystemet med `sudo xfs_growfs` og dets monteringspunkt, f.eks. `sudo xfs_growfs /`. En disk uden partitioner behøver kun at få sit filsystem udvidet. Med LVM skal du udvide partitionen og derefter den fysiske volumen og den logiske volumen med dens filsystem, f.eks. `sudo pvresize /dev/sda2` og `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` følger med pakken `cloud-guest-utils` (`cloud-utils-growpart` på RHEL-baserede systemer).

## Udfør daglige opgaver

`./oneuptime` i den mappe, OneUptime er installeret i, udfører de daglige opgaver i en Docker Compose-installation. Hver af dem virker kun på denne installations Compose-projekt: ingen kommando stopper eller fjerner containere, images eller volumes fra noget andet på serveren.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` og `restart` kræver kun Docker, så de virker på en server uden Node.js eller npm. De andre kommandoer kører de samme scripts som `npm start`, `npm run update` og resten, med Node.js og uden npm, undtagen `upgrade`, som kræver npm, ligesom `npm run upgrade` gør. npm-scriptene virker stadig. Giv `npm run logs` tjenesten efter `--`, som i `npm run logs -- app`: npm advarer om, at `--services=app` holder op med at virke. Når `./oneuptime doctor` kører doctor, nævner dens rettelser `./oneuptime`-kommandoer.

### Skift adressen, HTTPS eller produkterne

Installationsprogrammet spørger om den adresse, folk åbner OneUptime på, hvordan de forbinder over HTTPS, og hvilke produkter den kører, men kun på en ny server. `./oneuptime configure` stiller de samme spørgsmål på en installation, du allerede har. Hvert spørgsmål viser den aktuelle værdi fra `config.env`, som du beholder ved at trykke på Enter. Den ændrer kun de indstillinger, du har ændret, og starter derefter OneUptime med dem. Docker Compose genskaber kun de containere, hvis indstillinger er ændret.

```bash
./oneuptime configure
```

Sådan giver du svarene uden at blive spurgt, som i et script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` tager `http`, `letsencrypt` eller `proxy` (din egen reverse proxy). `--products` tager `everything`, `monitoring-and-status-pages` eller `incident-response`. Tilføj `--no-restart` for at ændre `config.env` uden at starte OneUptime.

Sådan læser eller ændrer du én indstilling og starter derefter OneUptime med den:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` siger, hvilke tjenester der læser indstillingen, og som `./oneuptime start` genskaber med den. Den afviser et navn, som ingen del af OneUptime læser, og nævner den indstilling, du sandsynligvis mente.

### Start OneUptime, når serveren starter op

```bash
./oneuptime enable-boot
```

Det får systemd til at starte Docker, når serveren starter op. Docker starter derefter OneUptimes containere igen.

## Opdatér OneUptime

Tag backup først, og kør derefter:

```bash
git checkout release
npm run update
```

`npm run update` tilføjer nye indstillinger fra `config.example.env` til din `config.env` (dine egne værdier bliver), henter de nye images og starter den nye udgivelse. Ligesom `npm start` slutter det med **OneUptime is up!**

De nye indstillinger kommer til sidst i `config.env` under en linje, der nævner udgivelsen, hver med kommentaren fra `config.example.env`, der forklarer den, og `npm run update` udskriver deres navne. En indstilling, som ingen udgivelse længere læser, bliver, hvor den er: `npm run update` nævner den, så du kan slette dens linje.

Den udgivelse, der kører, betjener videre, mens den nye starter. Først kører den nye udgivelses databasemigreringer i deres egen container. De fleste tager sekunder. En, der bygger et indeks på en stor tabel eller venter på en lås, kan tage mange minutter. Lad den blive færdig: stopper du den, rulles migreringen tilbage, og næste `npm start` kører den igen. Derefter starter den nye app ved siden af den gamle og tager over, når den er klar. Undervejs svarer OneUptime ikke i cirka to sekunder, mens Docker udskifter `ingress`. Hvis den nye app ikke bliver klar, betjener den gamle videre, og `npm run update` stopper og siger hvorfor med de seneste linjer af dens log.

Docker giver den gamle app et minut til at stoppe. Appen bruger det til at gøre de baggrundsjob færdige, den kører, og til at gemme de data, den holder. Et job, der stadig kører nær slutningen af det minut, bliver stoppet, og køen starter det igen efter nogle minutter.

Den anden app skal bruge 512 MB ledig hukommelse i cirka et minut. Er der mindre, siger `npm start` det, den gamle app stopper først, og OneUptime svarer ikke, før den nye er klar. Migreringerne kører da, når den nye app starter, og Docker giver den 20 minutter. Hvis de tager længere, stopper `npm run update` med `dependency failed to start`, og `npm run doctor` nævner den migrering, der stadig kører. Når den er færdig, så kør `npm start` for at starte resten.

Før den henter, tjekker `npm run update`, at disken, hvor Docker gemmer sine images, har plads til de nye: omtrent så meget, som de OneUptime-images, der kører nu, fylder, og 2 GB til databaserne oveni. Er der mindre, stopper den, før den ændrer noget, og siger, hvor meget du skal frigøre; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` opdaterer alligevel. Når den nye udgivelse kører, fjerner den de images fra tidligere udgivelser, som ingen container bruger, så de ikke fylder disken op opdatering efter opdatering. Den fjerner kun OneUptimes images, der ikke længere har et tag, og dem, denne installation har kørt, aldrig et image, som en container bruger, og aldrig et volume. Et image med et tag bliver, så længe en anden installation på serveren stadig kan have brug for det, som en stoppet staging-kopi: det nævnes, med den `docker image rm`, der fjerner det, når intet længere har brug for det. Vil du beholde dem, så kør `npm run update -- --keep-old-images`, eller sæt `ONEUPTIME_KEEP_OLD_IMAGES=true` i `config.env`. `npm run cleanup` fjerner dem, når du kører den.

`npm run update` tjekker også, hvad hentningen kræver, før den ændrer noget, ligesom `npm start` gør: den advarer, når denne server går gennem en proxy, og Docker-dæmonen ikke har nogen, og stopper ved en `IMAGE_REGISTRY`, som Docker Compose afviser. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` springer disse tjek over. Når hentningen fejler, siger Docker hvorfor, og `npm run update` siger, hvor det efterlader dig: den udgivelse, der kørte, kører stadig, og denne mappes filer og `config.env` hører nu til den nye udgivelse. Når Docker kan hente, så kør `npm run update` igen.

Før den ændrer noget, spørger `npm run update`, om den skal køre `npm run backup`. Når Enterprise Editions sikkerhedskopier er sat op, og planlagte backups er slået til, får den i stedet den app, der kører, til at tage backup af PostgreSQL, når den nye udgivelse har databasemigreringer at køre, og venter på den backup: når den fejler, stopper opdateringen med dens fejl og ændrer intet. Med `npm run backup` planlagt hver nat og ingen ved terminalen til at svare, som i et cron-job, kører den først `npm run backup`, medmindre den nye udgivelse ingen migreringer har at køre. `ONEUPTIME_SKIP_BACKUP=true npm run update` tager slet ingen backup, og `SKIP_PRE_UPGRADE_BACKUP=true npm run update` ingen af Enterprise Editions.

`npm run upgrade` gør alt dette og mere: den stopper, før den ændrer noget, når `npm run doctor` finder noget, der skal rettes, og siger bagefter, hvad der er kommet til, og hvad der er forsvundet. Se [Opgrader med én kommando](/docs/installation/upgrading#opgrader-med-én-kommando).

At skifte til en ny hovedversion (fra 13 til 14, for eksempel) kan kræve mere: Læs [Opgradering af OneUptime](/docs/installation/upgrading), før du går i gang.

`APP_TAG=release` i `config.env` henter altid den nyeste release af Community Edition. For at blive på én version sætter du `APP_TAG` til dens nummer, for eksempel `14.0.22`. Til Enterprise Edition er taggene `enterprise-release` og `enterprise-14.0.22`.

For i stedet at følge den stabile kanal skal du sætte `APP_TAG=stable` (`enterprise-stable` for Enterprise Edition) og køre `npm run update`: denne mappe følger så branchen `stable`, som indeholder den nyeste udgivelse, der har været ude i en uge uden en rettelsesudgivelse. [Udgivelseskanaler](/docs/installation/upgrading#udgivelseskanaler) fortæller mere.

For at skifte til én udgivelse og blive på den skal du køre `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: den henter den udgivelses filer og sætter `APP_TAG` til den, så udgivelsens images kører med dens egne filer. `npm run update` stopper, før den ændrer noget, når opdateringen ville springe en hovedversion over, og udskriver denne kommando for hver hovedversion efter tur.

På en server uden internetadgang tager `npm run update` udgivelsen fra en pakke, som `air-gap.sh` har gemt på en maskine, der når GitHub og Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` tjekker den, indlæser dens images og flytter filerne til den, uden `docker compose pull`. Når `npm run update` ikke kan nå GitHub og ikke har nogen pakke, siger den det og ændrer intet. `IMAGE_REGISTRY` i `config.env` henter hvert image fra dit eget registry i stedet for Docker Hub. Se [Docker Compose uden internetadgang](/docs/installation/air-gapped#docker-compose).

En indstilling, der stadig står på en standard, som en senere udgivelse med vilje har ændret, er ikke en værdi, du selv har sat: `npm run update` sætter den nye standard eller siger, hvad der ændrede sig, hvor den nye standard ændrer, hvad OneUptime gør, som [Indstillinger, hvis standard er ændret](/docs/installation/upgrading#indstillinger-hvis-standardværdi-er-ændret) viser. `ONEUPTIME_KEEP_OLD_DEFAULTS` i `config.env` beholder de indstillinger, den nævner.

Før den tager backup af noget eller henter et image, viser `npm run update` de bagudinkompatible ændringer mellem den udgivelse, der kører, og den, den skifter til, med den titel, hver udgivelses noter giver dem, og spørger i en terminal, om den skal fortsætte, som [Bagudinkompatible ændringer mellem udgivelser](/docs/installation/upgrading#bagudinkompatible-ændringer-mellem-udgivelser) siger.

### Flyt PostgreSQL til en nyere hovedversion

En ny installation kører PostgreSQL 17: `npm start` sætter `POSTGRES_VERSION=17` i `config.env`, før PostgreSQL starter første gang. En installation, hvis `config.env` ikke har nogen `POSTGRES_VERSION`, som alle installationer lavet før det, kører PostgreSQL 15, som ophører med at blive understøttet den 11. november 2027: OneUptime-tilstand advarer fra seks måneder før den dag. PostgreSQL starter ikke på data, som en anden hovedversion har lavet, så et nyt image er ikke nok: dataene flyttes med et dump og en gendannelse, hvilket `npm run upgrade-postgres` gør. Tag backup først, og kør den derefter i mappen `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Den stopper OneUptime, dumper databasen med PostgreSQL 15 i backupmappen, starter PostgreSQL 17 på et nyt volume, `oneuptime_postgres-17`, gendanner dumpet i det og tæller rækkerne i hver tabel på begge sider. Når de stemmer, sætter den `POSTGRES_VERSION=17` og `POSTGRES_VOLUME=postgres-17` i `config.env` og starter OneUptime på PostgreSQL 17. Når et trin fejler, fjerner den det nye volume og starter OneUptime igen på PostgreSQL 15 og volumet `oneuptime_postgres`, som indeholder dine data, som de gjorde.

- OneUptime er nede, mens den kører, så længe dumpet og gendannelsen tager.
- Disken skal have plads til dumpet og til en ekstra kopi af databasen.
- På en server uden adgang til Docker Hub skal du først indlæse imaget `postgres:17` med `docker load`.
- Med din egen PostgreSQL (`DATABASE_HOST`) ændrer den intet: opgrader din, som dens udbyder beskriver.
- Den selvstændige hurtigstart har ingen `npm run upgrade-postgres`: `compose.quickstart.yml` kører PostgreSQL 15.

Volumet `oneuptime_postgres` og dumpet bliver. Når OneUptime virker på PostgreSQL 17, så fjern volumet med `docker volume rm oneuptime_postgres`. Efter flytningen stopper et forsøg på at gå tilbage til en udgivelse fra før `POSTGRES_VERSION` med `npm run rollback` eller `ONEUPTIME_UPDATE_TO`, uden at noget ændres: den udgivelse ville starte PostgreSQL 15 på det gamle volume uden det, der er skrevet siden.

## Afinstallér OneUptime

Stop OneUptime, og fjern dens containere og netværk:

```bash
npm run down
```

Dine data bliver i volumerne `oneuptime_postgres` og `oneuptime_clickhouse`, og mappen `oneuptime` beholder `config.env` og dine backups. For også at slette dataene:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Slet derefter mappen `oneuptime`.

> [!CAUTION]
> `--volumes` sletter hver monitor, hændelse, bruger og al telemetri for altid. Tag backup først, hvis du kunne få brug for noget af det.

Efter `npm run upgrade-postgres` ligger PostgreSQL's data i volumet `oneuptime_postgres-17`, og `oneuptime_postgres` beholder dataene fra før flytningen, indtil du fjerner det.

## Drift af den selvstændige hurtigstart

Disse trin gælder den [selvstændige hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs). Kør dem i den mappe, der indeholder `compose.quickstart.yml`. For at stoppe den kører du `docker compose -f compose.quickstart.yml down`: dens data bliver i dens volumes, medmindre du tilføjer `--volumes`, som sletter dem for altid.

### Opdatér hurtigstarten

Tag backup først. Hent derefter begge filer igen til den samme mappe, hvor din `.env` bliver, hent de nye images, og start dem:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Hent filen hver gang: den bærer hver udgivelses indstillinger og deres standardværdier, som de nye images har brug for. Før du skifter til en ny hovedversion, så læs [Opgradering](/docs/installation/upgrading).

Den nye fil medbringer også hver ændret standardværdi for hver indstilling, din `.env` udelader, uden de advarsler, `npm run update` giver først: [Indstillinger, hvis standardværdi er ændret](/docs/installation/upgrading#indstillinger-hvis-standardværdi-er-ændret) oplister dem. Hvis din `.env` peger hurtigstarten mod din egen PostgreSQL over TLS, tjekker OneUptime databasens certifikat fra udgivelsen efter 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` er `true`) og forbinder ikke, når certifikatet ikke godkendes. Før du opdaterer, så læg den CA, der signerede det, i `DATABASE_SSL_CA` i `.env`, medmindre en offentlig CA gjorde det, eller sæt `DATABASE_SSL_REJECT_UNAUTHORIZED=false` der for at forbinde uden at tjekke det, som før.

Den nye udgivelses databasemigreringer kører, når appen starter: `up -d` venter op til 20 minutter på dem og starter `ingress`, `probe-1` og `global-runner`, når appen er klar. Hvis den stopper med `dependency failed to start`, mens `docker compose -f compose.quickstart.yml logs app` stadig siger `Still applying`, så lad migreringen blive færdig, og kør derefter `docker compose -f compose.quickstart.yml up -d` igen.

Til og med 18.7 kørte hurtigstarten en Valkey, som holdt job i kø og de godkendelser i arbejdsgange, som ingen havde svaret på endnu. Den nye udgivelse har ikke brug for den. Når du opdaterer derfra, overtager den selv det, som den gamle Valkey stadig holder, og `up -d` lader den container køre videre til det. Fjern containeren en time senere:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Vil du alligevel køre en Valkey med hurtigstarten, så sæt `COMPOSE_PROFILES=ha` og `VALKEY_HOST=valkey` i `.env`, eller `COMPOSE_PROFILES=clamav,ha`, hvis du også kører ClamAV. Den gemmer intet på disken, så når den genstarter, begynder tællerne for hastighedsgrænserne forfra. Sæt også `VALKEY_APPEND_ONLY=yes` der for at beholde dem i dens `valkey`-volume. Den medfølgende ClamAV starter kun, når `.env` har `COMPOSE_PROFILES=clamav`, og OneUptime scanner uploads med den, når `CLAMAV_HOST=clamav` også står der.

Den nye fil monterer også mappen `certs` ved siden af den i ingressen og den fil, `TRUSTED_CA_CERTIFICATES_FILE` peger på, i appen, ingressen, sonden, den globale Runner og doctor, ligesom den fulde installation gør: dit eget certifikat og din egen certifikatudsteder virker fra `.env`. Docker opretter mappen `certs`, tom, når den ikke findes. Hvis din `.env` allerede sætter `TRUSTED_CA_CERTIFICATES_FILE`, som ikke nåede nogen container før, så læg filen på plads, før du opdaterer: så længe den ikke findes, stopper `up -d` med Dockers `bind source path does not exist`, før den erstatter nogen container.

### Tag backup af hurtigstarten

PostgreSQL indeholder alt, hvad du konfigurerer. Hurtigstarten gemmer nøglerne til det i sine volumes `server-secrets` og `agent-secrets`: `ENCRYPTION_SECRET`, som krypterer de adgangskoder, OneUptime gemmer, for eksempel din SMTP-servers, databasens adgangskode og sondens nøgle. Tag backup af databasen og nøglerne sammen, med din `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Enhver med `oneuptime-secrets.tar` kan læse, hvad dumpet indeholder: opbevar begge uden for serveren, hvor kun du kan læse dem. Telemetrien i ClickHouse er ikke med i dem. Tag backup hver dag, for eksempel med cron, og bekræft derefter **Denne server bliver taget backup af** under Serveropsætning i Admin Dashboard.

### Gendan hurtigstarten

Gendan i en hurtigstart, der aldrig er startet: i en mappe på en anden server eller i en mappe med et andet navn på denne, da Docker Compose navngiver volumes efter mappen. Læg de to filer der som i [Selvstændig hurtigstart](#selvstændig-hurtigstart-ingen-kloning-ingen-nodejs), sammen med din `.env`, `oneuptime.dump` og `oneuptime-secrets.tar`, og kør derefter:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Nøglerne kommer tilbage, før PostgreSQL oprettes, så det oprettes med den gamle databaseadgangskode, og OneUptime læser det, den gamle server krypterede, din SMTP-adgangskode iblandt. En backup kan gendannes på den version af OneUptime, der lavede den, eller en nyere. For at gendanne i en hurtigstart, der allerede er startet, sletter du først dens data med `docker compose -f compose.quickstart.yml down --volumes`.

## Tjek din installation

Når noget ikke virker, så kør doctor i mappen `oneuptime`:

```bash
npm run doctor
```

Den viser, hvad der er galt, det alvorligste først, hver linje med den præcise løsning, og slutter med **Everything looks right.** eller antallet af ting, der skal rettes. Den tjekker hver container og viser de sidste linjer af loggen for dem, der ikke kører, `config.env`, at `HOST` når denne server, og at en proxy foran den sender værtsnavnet og `X-Forwarded-Proto` videre, certifikatet, når `PROVISION_SSL` er slået til, og ledig diskplads. Den spørger også OneUptime, hvad den ser af sig selv: PostgreSQL, ClickHouse og Valkey, migreringerne, køerne, telemetri, den tog imod og derefter mistede, og de tidspunkter, den ikke modtog noget i det seneste døgn, telemetri, den afviser nu, fordi dens buffer på disken eller Valkeys hukommelse er næsten fuld, om urene i PostgreSQL, ClickHouse og Valkey stemmer med dens eget, versionen og serverens opsætningstrin, såsom e-mail og sonder. Et af OneUptimes tjek, der ikke kunne køre, tælles aldrig som bestået: et, hvis egen læsning fejlede, f.eks. en forespørgsel, der løb tør for tid, markeres med ! og hvorfor, og så længe nogen ikke kunne køre, slutter doctor med, hvor mange af serverens tjek der intet fandt, og hvor mange der ikke kunne køre, aldrig med **Everything looks right.** Hvert af de tjek får nogle få sekunder, så OneUptime svarer inden for de 10, doctor venter: en database, der tager imod forbindelser, men ikke svarer i tide, markeres med ✗ som for langsom, og et tjek, der løb tør for tid, markeres med ! som et, der ikke kunne køre. Når OneUptime slet ikke svarer doctor, som når en database hænger, markeres det også med ✗ sammen med den kommando, der viser appens log. Linjer markeret med • er gode at vide, men ikke en fejl, og tælles ikke med: hvilke produkter der er slået fra på denne server, og hvor det blev valgt, og de tjek, der ikke kunne køre, fordi en database, de har brug for, ikke svarer. Et navn i `SERVER_PRODUCTS`, som OneUptime ikke kender, markeres med ! som værd at se på. `npm start` slutter med de samme tjek og nævner kun det, der kræver opmærksomhed. Doctor advarer også, når Docker ikke starter ved opstart, så OneUptime ikke ville komme tilbage efter en genstart, og markerer med • en server, hvor den ikke kan se det.

Når en start fejler, fordi Docker Compose ikke kunne starte en container, eller OneUptime ikke svarede i tide, kører `npm start` doctor, før den stopper: det sidste på skærmen er, hvad der er galt, med løsningen. Den slutter stadig med en fejl, så et script, der kører `npm start`, også stopper. `npm run update` slutter med `npm start`, så det samme gælder for en opdatering.

Når OneUptime ikke er klar, spørger doctor appen, hvad den ser af sig selv, inde fra dens container, så svaret ikke afhænger af ingress. Når appen ikke kører, tjekker den i stedet hver database fra dens egen container: om PostgreSQL accepterer `DATABASE_PASSWORD` i `config.env`, og hvis ikke hvorfor, om Valkey svarer, og hvor fuld den er, og om ClickHouse svarer.

Ledig diskplads tjekkes, hvor Docker gemmer sine images, og, inde fra hver databases container, på den disk, dens volume ligger på, så et volume på en anden disk og Docker Desktops virtuelle maskine også tjekkes. Når en disk er næsten fuld, er løsningen `npm run cleanup`, som fjerner de images fra tidligere OneUptime-udgivelser, som ingen container bruger, og aldrig et volume.

En tjeneste, der kører nu, kan være stoppet og startet igen i løbet af natten. Når en container er genstartet inden for de seneste 24 timer, siger doctor hvor mange gange, hvornår den sidst startede, og hvordan dens seneste kørsel endte, med de linjer, den udskrev i minuttet før. Når den blev dræbt, fordi den løb tør for hukommelse, nævner den den indstilling i `config.env`, der dimensionerer dens hukommelse. En tjeneste, der bruger mere end 90 % af sin containers hukommelsesgrænse, er også værd at se på, før den bliver dræbt.

OneUptimes egne tjenester – appen, sonderne, runneren og ingress – bør alle køre én udgivelse. Når de ikke gør det, f.eks. en sonde, der er blevet på imaget fra før `npm run pull`, eller en `docker-compose.override.yml`, der giver én tjeneste sit eget image, viser doctor det image, den udgivelse og det image-ID, hver kører, og siger, om `npm start` retter dem. Den siger det også, når Docker Compose ville starte en af dem på et andet image end det, den kører: et, der er hentet, siden den startede, eller et andet `APP_TAG` i `config.env`.

For også at se de seneste fejl fra hver tjeneste, hver med tjenestens navn:

```bash
npm run doctor -- --logs
```

Den viser fejlene fra den seneste time, hver med sit tidspunkt. For at læse længere tilbage skal du tilføje hvor langt, f.eks. `--since 6h` eller `--since 2d`, eller en dato, f.eks. `--since 2026-12-01`. En fejlmeddelelse i OneUptime, der giver en reference, nævner den kommando, der finder den, med referencen udfyldt. Den udskriver hver linje, der nævner referencen, med de linjer, dens tjeneste loggede lige før og efter, fra de seneste 24 timer, medmindre `--since` siger andet:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

For at lade doctor foretage de rettelser, den sikkert kan, skal du køre den med `--fix`:

```bash
npm run doctor -- --fix
```

Den retter først `config.env`, som `npm start` ville: en nøgle eller en adgangskode til et datalager, der stadig står på pladsholderen fra `config.example.env`, får sin egen tilfældige værdi. Den beholder den gamle fil som `config.env.bak-<date>-<time>` og skriver den nye helt eller slet ikke, så en fuld disk aldrig efterlader den halvt skrevet. Efter sine tjek nævner den hver anden rettelse, den kan foretage, med sin kommando, og foretager den kun, når du svarer ja:

- start en tjeneste, der er stoppet eller ikke har nogen container;
- genskab de tjenester, der bruger en værdi, den har ændret i `config.env`;
- peg de medfølgende sonder på ingress, når de kalder en port, den ikke er udgivet på;
- fjern, når en disk er næsten fuld, de images fra tidligere OneUptime-versioner, som ingen container bruger.

I et script foretager `npm run doctor -- --fix --yes` dem alle uden at spørge. `--fix` ændrer aldrig `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` eller `SERVER_PRODUCTS`, fjerner aldrig et volume eller nogen data, kører, springer over eller fortryder aldrig en migrering, flytter aldrig OneUptime til en ældre version og skifter aldrig til eller fra low-RAM-profilen. For dem siger den, hvad du skal gøre.

Den afslutter med `1`, når noget markeret med ✗ skal rettes, så et script kan køre den. Admin Dashboard viser øverst på **OneUptime-tilstand**, hvad OneUptime ser af sig selv, og på Kubernetes udskriver `HelmChart/Public/diagnose.sh` det og tjekker derefter den adresse, folk åbner, og dens certifikat. Hver linje, OneUptime skriver i sine logs, begynder med det tidspunkt, den blev skrevet, i UTC, og sit niveau. En linje, der er skrevet, mens en anmodning blev besvaret, bærer også den anmodnings reference, den, som en fejlmeddelelse viser den person, hvis anmodning fejlede: søg efter den i loggene for at finde hver linje fra den anmodning.

### Læs den fra et script

Til et script, et planlagt tjek eller en supportsag udskriver doctor sin kørsel som ét JSON-dokument og afslutter med den kode, den afslutter med uden det:

```bash
npm run --silent doctor -- --json
```

`--silent` holder npm's egne første linjer ude af outputtet. Dokumentet følger `Scripts/Install/DoctorReport.schema.json` i mappen `oneuptime`:

| Felt | Hvad det indeholder |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` på Kubernetes eller `quickstart-doctor` for den selvstændige hurtigstarts doctor. |
| `version` | Den version, OneUptime sagde, den kører, eller `null`, når den ikke svarede. |
| `checkedAt` | Hvornår doctor kørte, i UTC. |
| `target` | Hvad den tjekkede: `kind` (`docker-compose`, `docker-compose-quickstart` eller `kubernetes`), med mappen og `HOST` eller konteksten, namespacet, releasen og værten. |
| `findings` | Hvert fund: dets `id`, dets `level` (`fix`, `warn`, `note` eller `ok`), dets `source` (`server` for det, OneUptime fandt om sig selv, `host` for doctors egne tjek), dets `component`, dets `title`, dets `fix` (eller `null`) og dets `details`. |
| `skipped` | Hvert tjek, der ikke kunne køre, med hvorfor: dets `id`, `source`, `component`, `title` og `fix`. |
| `summary` | Den linje, doctor slutter med. |
| `exitCode` | `0`, `1` eller `2`: den kode, den afslutter med. |

Hvert funds `id`, f.eks. `disk-low` eller `setup-email`, forbliver det samme fra version til version, uanset hvad dets ord siger, så match på det, aldrig på `title`. OneUptimes egne fund beholder det id, OneUptime giver dem. Så længe `schemaVersion` er `1`, kan felter og id'er blive tilføjet, og ingen bliver omdøbt eller fjernet.

Til et cron-job, der kun skal sende mail, når noget er galt:

```bash
npm run --silent doctor -- --quiet
```

Den udskriver intet, når alt er i orden, og ellers det, der kræver opmærksomhed, det værste først, hvert med sin rettelse. `--fix` kører ikke med `--json` eller `--quiet`, da den spørger før hver rettelse, og det gør `--bundle` heller ikke, hvis arkiv indeholder den rapport, de ikke udskriver. På Kubernetes gør `diagnose.sh --json` og `diagnose.sh --quiet` det samme, og på den selvstændige hurtigstart gør dens doctor det, med `-T`, så Docker Compose ikke giver den nogen terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Hold øje med OneUptime udefra

OneUptime fortæller sine masteradministratorer, når dens e-mail, dens sonder eller dens databaser fejler, men den fortæller det indefra. Når serveren stopper, eller PostgreSQL, Valkey eller baggrunds-workerne gør, kan intet inde i den fortælle det til nogen. Så hold også øje med den fra et andet sted: fra OneUptime Cloud, fra en anden OneUptime eller fra en hvilken som helst oppetidstjeneste.

### Send et heartbeat

Et heartbeat er en anmodning, OneUptime sender hvert minut, mens den har det godt: PostgreSQL, ClickHouse og Valkey svarer, og en server tager sine baggrundsjob. Når en af dem stopper, gør anmodningerne det også, og den, der holder øje med dem, får besked.

1. På OneUptime Cloud eller en anden OneUptime skal du [oprette en Indgående anmodning-monitor](/docs/monitor/incoming-request-monitor#opret-en-monitor-for-indgående-anmodninger), der går offline, når der ikke kommer nogen anmodning, som i [Advar, når ping stopper](/docs/monitor/incoming-request-monitor#markér-som-offline-hvis-der-ikke-er-noget-heartbeat-i-10-minutter-en-dødmandsknap). Kopiér dens heartbeat-URL.
2. Sæt URL'en i `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Kør `npm start`.

På den selvstændige hurtigstart skal du sætte den samme linje i filen `.env` ved siden af `compose.quickstart.yml` og køre `docker compose -f compose.quickstart.yml up -d` igen.

Hver anmodning er en POST af den OneUptime-version, serveren kører, og intet andet. Toppen af **OneUptime-tilstand** i Admin Dashboard viser, hvornår den seneste blev sendt, og hvad URL'en svarede. Med `SELF_HEARTBEAT_URL` tom sender OneUptime ingen.

Når monitorens projekt [kræver en hemmelighed ved hver anmodning](/docs/monitor/incoming-request-monitor#kræv-en-hemmelighed-ved-hver-anmodning), eller en anden tjeneste beder om et bearer-token, skal du også angive den hemmelighed:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Hver anmodning har den så med som `Authorization: Bearer`, og ingen anden adresse får den tilsendt. Uden en hemmelighed, eller med en forkert, svarer et sådant projekt `401`, og **OneUptime-tilstand** siger det.

### Tjek dens adresse

`https://<HOST>/status/health` svarer `200`, så længe intet på **OneUptime-tilstand** skal rettes, og `503`, så længe noget skal, eller så længe OneUptime ikke kan se det. Den kræver intet login, så den siger ikke mere end `ok`, `degraded` eller `unknown`. Peg en HTTP-monitor på den. For at holde øje med én del ad gangen:

| Adresse | Svarer `200`, så længe |
| --- | --- |
| `/status/health` | Intet på **OneUptime-tilstand** skal rettes. |
| `/status/ready` | Appen er klar og når PostgreSQL. |
| `/status/database` | PostgreSQL svarer. |
| `/status/global-cache` | Valkey svarer, eller OneUptime kører uden. |
| `/status/analytics-database` | ClickHouse svarer. |

En adresse svarer kun, så længe serveren gør det: når hele serveren er nede, er det kun heartbeatets tavshed, der siger det. Brug begge.

OneUptimes baggrundsjob tjekker hvert 5. minut, hvad den ser af sig selv, og gemmer det, de finder, i 90 dage. **OneUptime-tilstand** viser det seneste tjek, med siden hvornår hvert problem har været der, og hvad der forsvandt inden for de seneste 24 timer, og dens side Historik viser de seneste 30 dage: hvornår hvert problem begyndte, hvornår det forsvandt, og hver dags andel af tjek, der intet fandt at rette. Historikken viser også, hvad der ændrede sig på serveren: hver `app`- eller `worker`-proces, der startede, med den version, den kører, hver versionsændring, hver kørsel af migreringer og hver gemning af serverindstillingerne, med navnene på indstillingerne og hvem der gemte dem, aldrig deres værdier. Et problem, der begyndte inden for 2 timer efter en versionsændring, en ændring af indstillinger eller en kørsel af migreringer, vises sammen med den. Hvis det seneste tjek er mere end 15 minutter gammelt, siger begge sider det: tjek, at tjenesten `app`, eller tjenesten `worker` i skalerings-overlayet, kører. Tjek igen på siden, `npm run doctor` og `diagnose.sh` tjekker altid med det samme.

Når appen starter, venter den på PostgreSQL, indtil den svarer, i stedet for at genstarte. ClickHouse og, hvor den bruger en, Valkey har nogle få sekunder til at svare. Derefter starter den uden dem: monitorer, hændelser og vagttilkald kører videre, og `/status/ready` og **OneUptime-tilstand** siger, hvilken der mangler. Hver gang den prøver igen, siger dens log, hvilken den venter på, hvorfor, og hvad der skal tjekkes. Doctor viser den samme årsag:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Ret det, linjen nævner, og kør derefter `npm start`. For i stedet at få appen til at stoppe efter et stykke tid skal du sætte `DATASTORE_BOOT_WAIT_TIMEOUT_MS` i `config.env` til den tid i millisekunder.

En fejl, som appens kode ikke håndterer (en panic), afslutter den anmodning eller det job, den opstod i, og appen kører videre: anmodningen besvares med en fejl, og jobbet prøves igen som ethvert andet job, der mislykkes. Kun når fejlen afslutter en del, som appen ikke kan undvære, for eksempel den, der henter jobbene i køen, gør appen det færdigt, den kan nå på op til 10 sekunder, og afslutter med kode 1, og Docker starter den igen. Dens log har en linje med `panicked at`, som siger, hvor i koden fejlen opstod. `npm run doctor -- --logs` viser den.

## Fejlfinding

Start med `npm run doctor`: den nævner de fleste af problemerne nedenfor med deres løsning.

Når du beder om hjælp, i et GitHub-issue eller på [oneuptime.com/support](https://oneuptime.com/support), så vedhæft det ene arkiv, `npm run doctor -- --bundle` skriver i mappen `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Det indeholder det, doctor siger, `docker compose ps`, hver containers tilstand fra `docker inspect`, de sidste 1.000 linjer af hver tjenestes log, `config.env` med hver hemmeligheds værdi erstattet af `[redacted]` og versionerne af OneUptime, Docker og imagene; når OneUptime svarer, også dens egen supportpakke og tjek. Det skrives også, mens OneUptime er nede, kun du kan læse det, og det sendes ingen steder hen: du vedhæfter det selv. Loggene kan stadig nævne dine brugere og det, de overvåger, så læs det, før du deler det.

:::details npm start stopper, før den starter OneUptime
`npm start` tjekker først serveren og stopper ved alt, der ville forhindre OneUptime i at virke: Docker eller dets Compose-plugin mangler, Docker kører ikke eller er uden for din brugers rækkevidde, et andet program holder en port, eller `HOST` er en adresse, ingen browser kan åbne. Hver linje markeret med ✗ siger, hvad du skal ændre. Ret det, og kør derefter `npm start` igen. Tager et tjek fejl om din server, så start uden tjekkene:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker siger "permission denied", når du kører npm start
Din bruger kan ikke nå Docker-dæmonen. Føj den til gruppen `docker`, log derefter ud og ind igen:

```bash
sudo usermod -aG docker $USER
```
:::

:::details Ingressen kan ikke starte, fordi port 80 eller 443 er i brug
Et andet program på serveren, ofte en webserver, holder porten. `npm start` tjekker portene, før den starter noget, og nævner den container, der holder en af dem, når Docker kører den. Stop programmet, eller flyt ingressen til andre porte, og sæt programmet foran OneUptime som beskrevet i [Brug din egen reverse proxy](#brug-din-egen-reverse-proxy).
:::

:::details npm start slutter med "Maximum retries reached"
`npm start` kører doctor, når den slutter på denne måde, og udskriver det, den finder, under meddelelsen: den tjeneste, der ikke er klar, de sidste linjer af dens log og løsningen. For at køre den igen, i mappen `oneuptime`:

```bash
npm run doctor
```

Tjekket, som `npm start` slutter med, gav op, før OneUptime svarede. Første start kan tage længere tid, end tjekket venter, mens images hentes og databaserne oprettes. Det kan en opgradering også, mens databasemigreringerne kører: appens log siger, hvilken der kører, hvert 30. sekund, mens en kører længe, og om den venter på en lås. Lad den blive færdig, da en genstart af OneUptime ruller den igangværende migrering tilbage, og næste start kører den igen. Se, hvad der kører, og læs loggene:

```bash
npm run ps
npm run logs
```

Når hver container kører, så kør tjekket igen med `npm run status-check`. Det tjekker ingressen dér, hvor `ONEUPTIME_HTTP_PORT` udgiver den, med adresse og port, som `127.0.0.1:8080`, og med værtsnavnet `localhost`, som en browser på serveren ville gøre. Med `PROVISION_SSL=true` tjekker det også `HOST` over HTTPS, dér hvor `STATUS_PAGE_HTTPS_PORT` udgiver ingressen.
:::

:::details Browseren viser "OneUptime er ikke sat op til denne adresse"
Du åbnede OneUptime på en anden adresse end dens `HOST`, for eksempel serverens IP-adresse, mens `HOST` stadig er `localhost`. Siden viser `HOST`-linjen for den adresse, du åbnede, med en knap, der kopierer den: Sæt linjen ind i `config.env`, og kør derefter `npm start`. Åbnede du adressen i `HOST`, og siger siden, at din proxy ikke sendte den videre, så indstil proxyen til at give det værtsnavn videre, som browseren bad om: Caddy gør det som standard, Nginx med `proxy_set_header Host $host;` og Apache med `ProxyPreserveHost On`.
:::

:::details Nogle sider indlæses, men liveopdateringer eller uploads fejler
Åbn OneUptime på adressen i `HOST`. Ingressen sender anmodninger videre efter værtsnavn: Kun `HOST` og `localhost` når hele applikationen, og ethvert andet navn, som serverens IP-adresse, behandles som en statussides domæne. Sæt `HOST` til det navn, folk bruger, og kør derefter `npm start`.
:::

:::details Tilmelding eller login fejler med "Page not found"
Tilmeldingssiden indlæses, men tilmelding fejler med `Page not found - /identity/signup`, og login med `Page not found - /identity/login`. Anmodningen nåede OneUptime under et andet værtsnavn end `HOST`, så ingressen sendte den videre som en statussides eget domæne, hvor OneUptimes egen tilmelding og login ikke findes. Tjek begge dele:

- `HOST` er den adresse, folk åbner, med porten, hvis de bruger en, som `oneuptime.example.com:8080`. Kør `npm start`, når du har ændret den.
- En proxy foran OneUptime giver det værtsnavn videre, som browseren bad om. Caddy gør det som standard, Nginx med `proxy_set_header Host $host;` som i [Brug din egen reverse proxy](#brug-din-egen-reverse-proxy), og Apache med `ProxyPreserveHost On`.
:::

:::details Browseren advarer om certifikatet, efter at du har angivet PROVISION_SSL
Indtil Let's Encrypt udsteder certifikatet, leverer ingressen et midlertidigt selvsigneret certifikat. Hvis advarslen bliver ved i mere end et par minutter, så tjek at:

- `HOST` er et domænenavn, ikke en IP-adresse og ikke `localhost`.
- Domænets DNS-post peger på denne server.
- Port 80 kan nås fra internettet, så Let's Encrypt kan validere domænet.

Når en bestilling fejler, logger appen en fejl, der begynder med `CoreSSL:EnsurePrimaryHostCertificate`, efterfulgt på samme linje af Let's Encrypts egen årsag og hvad du skal gøre:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Den medfølgende sonde viser Afbrudt, efter at du har flyttet ingressens port
Admin Dashboard viser sonden under **Indstillinger > Delt med alle projekter > Globale sonder**. Den når OneUptime på `GLOBAL_PROBE_1_ONEUPTIME_URL`, som som standard er `http://localhost` (port 80). `npm start` flytter den til ingressens port, så længe den peger på `localhost`. Har du sat den til en anden adresse eller startet OneUptime med Docker CLI, så sæt den til ingressens nye port, for eksempel `http://localhost:8080`, og genstart OneUptime.
:::

:::details OneUptime-tilstand siger, at PostgreSQL-forespørgsler venter på en lås
**OneUptime-tilstand** tæller de forespørgsler, der har ventet mere end 30 sekunder på en lås, og nævner den session, der holder den: dens proces-ID, applikation, bruger, adresse og tilstand, f.eks. `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Fem sådanne ventetider er noget, der skal rettes, og en, der har ventet mere end 5 minutter, er værd at se på. En ventetid på en af OneUptimes egne advisory locks tæller aldrig: en replika venter på en, mens en anden kører migreringerne, og skrivninger, der holdes til et projekts grænser, skiftes med vilje.

Den sædvanlige årsag er en session, der er efterladt i en transaktion, f.eks. en `psql`, der er efterladt åben efter `BEGIN`. Afslut den med det proces-ID, fundet nævner. Dens åbne transaktion rulles tilbage:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Afslut aldrig en session, der kører en migrering: fundet siger, når den session, der holder låsen, kører en af OneUptimes, og forespørgslerne fortsætter, når den er færdig.
:::

:::details OneUptime-tilstand siger, at en PostgreSQL-transaktion har været åben i timevis
OneUptimes egne sessioner kan ikke holde en transaktion åben længe. En anden klient af dens database kan: en `psql`, der er efterladt åben efter `BEGIN`, en lang `pg_dump`, et rapporteringsværktøj, en forberedt transaktion, som ingen har committet, eller en replikeringsslot, hvis standby eller forbruger er sakket bagud. Vacuum kan ikke fjerne en række, som sådan en transaktion måske stadig kan se, så tabeller og deres indekser vokser, og forespørgsler bliver langsommere.

**OneUptime-tilstand** nævner det, der har holdt en transaktion åben i mere end en time: sessionen med dens proces-ID, applikation, bruger, adresse og tilstand; den forberedte transaktion med dens gid; eller replikeringsslotten. Efter 6 timer, eller når den holder vacuum tilbage med mere end 100 millioner transaktions-ID'er, er det noget, der skal rettes. En backup eller en gendannelse, f.eks. `pg_dump` fra `npm run backup`, siges at være en: lad den blive færdig, medmindre den sidder fast. Afslut aldrig en session, der kører en OneUptime-migrering.

Afslut en session med det proces-ID, fundet nævner. Dens åbne transaktion rulles tilbage:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime-tilstand nævner også en tabel med mere end en million døde rækker, over en femtedel af dens levende rækker, som vacuum ikke har ryddet op i et døgn. Når intet længere holder vacuum tilbage, så kør vacuum på den tabel, fundet nævner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Hvis det sker igen, så tjek, at autovacuum er slået til, for PostgreSQL og for den tabel.
:::

:::details OneUptime-tilstand siger, at PostgreSQL, ClickHouse eller Valkey ikke svarer
**OneUptime-tilstand** siger hvorfor, med første linje af fejlen: forbindelsen blev afvist, værtsnavnet kan ikke slås op, TLS fejlede, godkendelsen fejlede, databasen findes ikke, datalageret har alle de klienter, det tillader, det er stadig ved at starte, eller det kan ikke skrive til sin disk. Rettelsen nævner de indstillinger i `config.env`, der skal ændres, f.eks. `DATABASE_PASSWORD` for en forkert PostgreSQL-adgangskode, og derefter `npm start`. En adgangskode eller en forbindelsesstreng i fejlen vises aldrig.

PostgreSQL kan svare, mens OneUptimes forespørgsler fejler: hver forbindelse i OneUptimes egen pulje er optaget af langsomme eller blokerede forespørgsler, så hver forespørgsel venter på en og fejler. OneUptime-tilstand åbner så en forbindelse for sig selv uden for puljen og siger, at puljen er fuld, mens PostgreSQL svarer. Dens PostgreSQL-låseventetider og lange transaktioner nævner de sessioner, der står i vejen: afslut dem først. En pulje, der var fuld, da tjekket begyndte, og da det sluttede, med forespørgsler, der venter, er værd at se på, selv mens dens forespørgsler stadig kommer igennem.

Hver containers pulje har `DATABASE_MAX_OPEN_CONNECTIONS` forbindelser, 50 som standard. Hvis OneUptime har brug for flere, så hæv den i `config.env` inden for PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 som standard) med plads til hver containers pulje, og kør derefter `npm start`.
:::

:::details PostgreSQL's disk er ved at blive fyldt
Den medfølgende PostgreSQL gemmer sine data i volumet `postgres` på serverens egen disk, som tjekket af ClickHouses disk allerede holder øje med. Når PostgreSQL har sin egen disk, så sæt `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` til dens størrelse (`500G`, `500Gi` eller bytes), og kør `npm start`: **OneUptime-tilstand** siger så, hvor fuld den er, medregnet hver database og WAL'en, værd at se på fra 80 % brugt og noget, der skal rettes, fra 90 %, og **Tilstand > Kapacitet** sender også masteradministratorerne en e-mail. Sæt den igen, når du gør disken større.

En replikeringsslot, som intet bruger – en standby, der er fjernet, et backup- eller change-data-capture-værktøj, der er stoppet – beholder hvert WAL-segment, siden den sidst blev brugt. OneUptime-tilstand nævner en, der beholder mere end 1 GB, med den kommando, der sletter den. Slet den kun, når intet længere har brug for den:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Når PostgreSQL afviser en skrivning, fordi dens disk er fuld, siger OneUptime-tilstand det i 10 minutter efter den seneste, uanset om størrelsen er sat, og, når PostgreSQL ikke længere svarer, at dens disk stoppede den.
:::

:::details Du har brug for én tjenestes DEBUG-linjer
I Admin Dashboard skal du åbne **OneUptime-tilstand > Diagnoseprotokoller** og hæve logniveauet for én tjeneste: appen, workeren (de kritiske workers med den), telemetry writer, de globale sonder eller den globale Runner. Vælg et niveau og hvor længe: 15 minutter, 1 time eller 4 timer. Intet genstarter, så det, du fejlsøger, forbliver, som det er. Appen, workeren og telemetry writer logger på det niveau inden for 10 sekunder; de medfølgende sonder og den globale Runner gør det fra deres næste check-in, inden for et minut. Hver går selv tilbage til `LOG_LEVEL`, når tiden er gået, eller når du vælger **Tilbage til LOG_LEVEL nu**. **Tilstandslog** registrerer, hvem der hævede hvilket niveau, og hvornår det gik tilbage. DEBUG-linjer kan indeholde følsomme data, så hæv kun niveauet, så længe du har brug for det.

For at holde én tjeneste på sit eget niveau skal du sætte dens variabel i `config.env` og køre `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` eller `GLOBAL_RUNNER_LOG_LEVEL` og med `docker-compose.scale.yml` `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` og `TELEMETRY_WRITER_LOG_LEVEL`. Står den tom, følger hver `LOG_LEVEL`.
:::

:::details En fejlmeddelelse giver en reference
Referencen, f.eks. `1a2b3c4d`, er starten af id'et for den anmodning, der fejlede, og OneUptimes svar på den anmodning nævner hele id'et i sin header `X-Request-Id`. Ingress og appen skriver begge id'et på deres linjer for anmodningen: ingress i slutningen af sin adgangslinje, som `req=` og id'et, og appen efter tidspunktet og niveauet på hver linje, den skriver, mens den besvarer, som `[ref 1a2b3c4d]`. Om en anmodning, der fejlede, skriver appen også en linje, der siger, hvilken anmodning det var, og hvad der gik galt, så en søgning i begge logs efter referencen viser, hvad der fejlede og hvorfor:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Med `LOG_FORMAT=json` indeholder hver af appens linjer referencen i feltet `reference` og hele id'et i `requestId`.

En proxy foran OneUptime kan sende sit eget id i `X-Request-Id`, så dens logs nævner den samme anmodning. OneUptime beholder et id, der starter med otte hexadecimale cifre og fortsætter med op til 120 bogstaver, cifre, punktummer, bindestreger, understreger eller koloner, f.eks. et UUID, og erstatter ethvert andet id med sit eget.
:::

## Næste trin

:::cards
- [Gør opsætningen af serveren færdig](/docs/installation/self-hosting-guide#gør-opsætningen-af-serveren-færdig): E-mail, derefter sms og opkald, hver med en test.
- [Hurtigstart](/docs/introduction/quickstart): Din første monitor, din første vagtpolitik og din første statusside.
- [Opgradering af OneUptime](/docs/installation/upgrading): Hvad hver hovedversion kræver af dig.
- [Selvhostet arkitektur](/docs/self-hosted/architecture): Hvordan komponenterne hænger sammen.
:::

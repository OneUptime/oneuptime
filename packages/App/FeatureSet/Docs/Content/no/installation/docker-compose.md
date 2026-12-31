# Docker Compose

Kjør en komplett, gratis OneUptime-instans på én Linux-server med Docker Compose. Denne siden tar deg fra en ny server til en kjørende instans, og dekker deretter HTTPS, herding for produksjon, sikkerhetskopier, oppdateringer og fjerning. Vil du heller jobbe med OneUptimes egen kode, se [Lokal utvikling](/docs/installation/local-development).

:::cards
- [Installer OneUptime](#installer-oneuptime): Fra en ny server til din første konto i fem steg.
- [Sett opp HTTPS](#sett-opp-https): La OneUptime hente et sertifikat, eller sett din egen proxy foran.
- [Sjekkliste for produksjon](#sjekkliste-for-produksjon): Hva som må være på plass før ekte trafikk kommer.
- [Oppdater OneUptime](#oppdater-oneuptime): Gå over til den nyeste releasen.
:::

## Slik fungerer det

Docker Compose kjører hver del av OneUptime som en container på serveren din. All trafikk kommer inn gjennom containeren `ingress`, som sender den videre til `app`. Appen lagrer dataene sine i PostgreSQL og ClickHouse. En medfølgende sonde kjører monitorenes sjekker og rapporterer tilbake gjennom ingressen.

```mermaid title="Installasjonen med Docker Compose"
flowchart TB
    Users["Brukere og agenter"]
    Proxy["Din reverse<br/>proxy, valgfri"]
    Targets["Nettsteder<br/>du overvåker"]
    subgraph Server["Serveren din"]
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
    Users -.->|"uten proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|resultater| Ingress
    Runner -->|jobber| App
    Probe -->|sjekker| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Tjeneste | Image | Hva den gjør |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Tar imot all trafikk på port 80 og 443 og sender den videre til appen. Leverer HTTPS når OneUptime administrerer sertifikatet. |
| `app` | `oneuptime/app` | Dashbordet, API-et, statussider, innhenting av telemetri og bakgrunnsarbeiderne. |
| `probe-1` | `oneuptime/probe` | En global sonde som kjører monitorenes sjekker. Den bruker vertens nettverk. |
| `browser-runner` | `oneuptime/browser-runner` | Nettleserne som `probe-1` kjører syntetiske monitorer i: Chromium og Firefox. Bare `probe-1` når den. En sonde du kjører selv, trenger sin egen: se [Kjør syntetiske monitorer](/docs/probe/custom-probe#kjør-syntetiske-monitorer). |
| `global-runner` | `oneuptime/runner` | Den medfølgende globale Runneren, som kjører JavaScript-trinnene i runbooks og koderettingene til OneUptime AI for alle prosjekter. |
| `postgres` | `postgres:17` | Konfigurasjon og tilstand: monitorer, hendelser, brukere. Lagret i volumet `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetri: logger, målinger, traces og unntak. Lagret i volumet `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | En hurtigbuffer som flere OneUptime-servere deler. Én `app` har hurtigbufferen i sin egen prosess, så denne tjenesten starter ikke av seg selv: profilen `ha` i `COMPOSE_PROFILES` starter den, og det gjør også enhver profil i skalerings-overlegget. |

En ny installasjon kjører `postgres:17`: `npm start` setter `POSTGRES_VERSION=17` i `config.env` før PostgreSQL starter første gang. En installasjon der `config.env` ikke har `POSTGRES_VERSION`, kjører `postgres:15` til `npm run upgrade-postgres` flytter den til PostgreSQL 17 og volumet `postgres-17`, slik [Flytt PostgreSQL til en nyere hovedversjon](#flytt-postgresql-til-en-nyere-hovedversjon) beskriver. Den frittstående hurtigstarten kjører `postgres:15`.

Uten Valkey holder `app` det Valkey ville holdt, i sitt eget minne. Den skriver det til PostgreSQL når den stopper, så ingenting går tapt når du starter OneUptime på nytt eller oppdaterer det. Blir den drept, eller svikter serveren, blir alle den skulle til å varsle, likevel varslet: bare de siste sekundene av noen få tellinger går tapt, og den som logget inn akkurat da, begynner på nytt. Gir du OneUptime en Valkey senere, eller slår du den av igjen, flyttes det som er talt, med, og det som ikke må gå tapt, blir i PostgreSQL.

> [!NOTE]
> For å kjøre tjenesten `valkey` legger du til `ha` i `COMPOSE_PROFILES` og setter `VALKEY_HOST=valkey` i `config.env`. Den kjører [Valkey](https://valkey.io), den BSD-lisensierte forken av Redis 7.2, konfigurert gjennom innstillingene `VALKEY_*`. Enhver server som snakker Redis-protokollen fungerer: pek `VALKEY_HOST` mot en administrert Redis hvis du foretrekker det. Fram til 13.0.0 het disse innstillingene `REDIS_*`; de gamle navnene leses fortsatt, og containeren svarer fortsatt på vertsnavnet `redis`. En eldre `config.env` trenger ingen endringer: når `VALKEY_HOST` eller `REDIS_HOST` i den peker på tjenesten `valkey` og ingenting starter den, tømmer `npm start` innstillingen og sier fra.

For produksjon i stor skala, eller når du trenger høy tilgjengelighet, bruk i stedet [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes: Docker Compose kjører én kopi av hver tjeneste på én server. Se [Flytt OneUptime](/docs/installation/move) for å flytte en installasjon over, med dataene og nøklene.

## Krav

Velg størrelsen på serveren etter hva du skal kjøre på den. Det er telemetrien (logger, målinger, traces) som bestemmer minne og disk; se [Dimensjonering og kapasitetsplanlegging](/docs/installation/sizing) når du kjenner volumene dine.

| | Anbefalt | Minimum for et homelab |
| --- | --- | --- |
| **Minne** | 16 GB | 8 GB |
| **CPU** | 8 kjerner | 4 kjerner |
| **Disk** | 400 GB | 20 GB |
| **System** | Ubuntu 22.04, eller et annet Linux basert på Debian, Ubuntu eller RHEL | Det samme |
| **Arkitektur** | x86-64 (`amd64`) eller ARM (`arm64`) | Det samme |

Minimum for et homelab passer for personlig og eksperimentell bruk — noen kjører OneUptime på en Raspberry Pi.

Docker lagrer OneUptimes databaser under datamappen sin (data root), `/var/lib/docker`, på systemdisken med mindre du flytter den. Når serverens store disk er en annen, ser du [Legg OneUptimes data på en egen disk](#legg-oneuptimes-data-på-en-egen-disk) før første start.

Du trenger også:

- **Docker** med tillegget **Docker Compose v2** (kommandoen `docker compose`).
- **Git**, for å hente OneUptime.
- **Node.js og npm**, som kjører skriptene `npm start` og `npm run update` som pakker inn Docker Compose.
- **Port 80, 443 og 4317** ledige på serveren. Tabellen nedenfor viser hver port OneUptime bruker på verten.

| Vertsport | Brukes av | Innstilling | Hva den er til |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Dashbordet, API-et, innhenting av telemetri og validering hos Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS for instansen din når OneUptime administrerer sertifikatet, og for statussider og dashbord på egne domener. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC uten TLS, fra OpenTelemetry-eksportører og fra din egen proxy. La innstillingen være tom for å lukke den. Se [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lar `npm run backup` og `restore.sh` nå PostgreSQL fra selve serveren. Den er bare publisert på `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Sondens egen server. Ingenting utenfor serveren trenger den. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Der `probe-1` gir den syntetiske sjekker, bare på `127.0.0.1`. Når et annet program bruker porten, sier `npm start` fra: Sett den til en ledig port. |
| 5140, UDP og TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog fra nettverksenhetene dine. Se [Nettverkshendelser](/docs/monitor/network-events). |
| 2055, 4739 og 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX og sFlow fra nettverksenhetene dine. Se [Nettverkstrafikk](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Hvis et annet program på serveren holder porten, setter du en port over 1024, som `1162`, og sender enhetenes traps dit. Se [Monitor for nettverksenhet](/docs/monitor/network-device-monitor). |

`probe-1` bruker vertens nettverk, så den lytter etter syslog, flytposter og SNMP-traps på alle adressene til serveren. La bare nettverksenhetene dine nå de portene gjennom brannmuren. For å lukke en mottaker setter du innstillingen dens til `false` i `config.env` og kjører `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (alle tre flytportene) eller `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. En flytport satt til `0` lukker bare den porten. Overlegget for lav RAM, `docker-compose.low-ram.yml`, holder syslog-mottakeren og flytinnsamleren av.

Disse portene trenger ikke å være ledige. Når et annet program holder en av dem, forblir den mottakeren av, og resten av OneUptime kjører. Loggen til sonden sier hvilken port den ikke kunne åpne, og `npm run doctor` nevner innstillingen som flytter den.

Det finnes også en [videogjennomgang](https://youtu.be/j1SWmMW2oL4) av installasjonen.

## Installer OneUptime

På en ny Ubuntu-, Debian- eller RHEL-basert server kan én kommando kjøre stegene nedenfor for deg. Den installerer Docker, Git og Node.js der de mangler, kloner release-grenen til en mappe `oneuptime`, spør om adressen folk skal bruke, og kjører `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Den spør også om e-postadressen og passordet til administratorkontoen og om e-postserveren din; begge deler kan du hoppe over med Enter. Når OneUptime er oppe, kjører den `npm run finish-setup`. Den sjekker administratorkontoen, HTTPS, e-post med en test-e-post til administratoren, sonden og sikkerhetskopiene, og venter noen minutter på det som kommer av seg selv, som sertifikatet fra Let's Encrypt. Den avslutter med én oppsummering som sier hva du skal gjøre med hvert punkt som ikke er ferdig. Kjør `npm run finish-setup` i mappen `oneuptime` for å sjekke igjen.

For å installere uten spørsmål, for eksempel fra cloud-init, gir du svarene som miljøvariabler. Kommentarene øverst i installasjonsskriptet lister opp alle. Denne kommandoen setter opp HTTPS med Let's Encrypt, administratorkontoen og e-post, og slår av registrering:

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

På en server med systemd sørger installasjonsprogrammet også for at Docker starter ved hver oppstart (`systemctl enable docker`), så OneUptime kommer tilbake etter en omstart.

Slik kjører du OneUptime i produksjon: installasjonsprogrammet setter opp den [fulle depotinstallasjonen](#full-depotinstallasjon) nedenfor, som `npm run update`, `npm run backup`, `npm run restore` og `npm run doctor` holder i gang. Den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) er for å prøve OneUptime.

### Frittstående hurtigstart (ingen kloning, ingen Node.js)

Hurtigstarten kjører OneUptime fra én fil, for å prøve det: for en server du er avhengig av, bruker du installasjonsprogrammet ovenfor. Hurtigstarten har ingen av verktøyene til den fulle installasjonen:

- `npm run update`, som legger til nye innstillinger, setter endrede standardverdier og stopper før en oppdatering hopper over en hovedversjon: [Oppdater hurtigstarten](#oppdater-hurtigstarten) laster i stedet ned filen på nytt.
- `npm run backup` og `npm run restore`, og det Serveroppsett i Admin Dashboard viser om sikkerhetskopiene deres: [Ta sikkerhetskopi av hurtigstarten](#ta-sikkerhetskopi-av-hurtigstarten) gjør det for hånd.
- `npm run doctor`, og kontrollene `npm start` gjør før og etter at den starter OneUptime: Hurtigstarten har sin egen doctor, nedenfor.
- Minnegrenser tilpasset serveren: med mindre enn 16 GB minne setter du dem selv i `.env`, slik toppen av filen viser.
- Overleggene for lav RAM og skalering.
- OTLP over gRPC på port 4317, som den fulle installasjonen åpner: Hurtigstarten åpner den bare så lenge `.env` setter `ONEUPTIME_OTLP_GRPC_PORT`, slik toppen av filen viser.

Hvis du allerede har Docker med Compose v2-tillegget og vil starte OneUptime uten å klone depotet eller installere Node.js på verten, laster du ned den frittstående filen `compose.quickstart.yml`, med sondens seccomp-profil ved siden av, og starter den i den mappen:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Ved første oppstart genererer `init-secrets` tilfeldige 256-bit hemmeligheter i vedvarende Docker-volumer slik at omstarter gjenbruker dem automatisk, og ClickHouse-konfigurasjonen er innebygd direkte i Compose-filen. Tjenesten `browser-runner` kjører nettleserne til de syntetiske monitorene dine låst ned som i den fulle installasjonen, med seccomp-profilen i `compose.quickstart.seccomp.json`: Behold den i samme mappe, ellers stopper oppstarten før den endrer noe.

For å angi en egendefinert `HOST`, HTTPS, porter, e-post eller egne hemmeligheter, plasserer du en standard `.env`-fil ved siden av `compose.quickstart.yml` og kjører `docker compose -f compose.quickstart.yml up -d` på nytt. Hver innstilling [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) har for appen, ingressen, sonden og runneren, virker der, med samme standardverdi som i den fulle installasjonen. Sett en verdi som inneholder `$` eller `#` i enkle anførselstegn, for eksempel `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: Uten dem leser Compose `$` som starten på en variabel og `#` som starten på en kommentar.

Opprett deretter administratorkontoen med registreringslenken appen skriver til loggen sin når den er oppe: Bare den lenken, som inneholder serverens oppsettstoken, kan opprette den første kontoen. Denne finner den:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Når noe ikke virker, kjører du hurtigstartens doctor ved siden av `compose.quickstart.yml`. Den kjører på OneUptimes eget image, på hurtigstartens nettverk, så den trenger verken depotet eller Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Den sjekker at PostgreSQL og ClickHouse svarer (og Valkey, når `.env` nevner en) og at appen er klar, spør OneUptime hva den ser av seg selv, slik `npm run doctor` gjør, og lister opp det som er galt, det verste først, hvert med løsningen sin, og deretter det som er verdt å vite, men ikke er en feil, merket •, for eksempel hvilke produkter som er slått av. Den avslutter med `1` når noe merket med ✗ må rettes, og tar `--json` og `--quiet` slik `npm run doctor` gjør. Den ser ikke selve containerne, og ber deg kjøre `docker compose -f compose.quickstart.yml ps` for dem, med mindre du gir den Docker-socketen, skrivebeskyttet, for den kjøringen:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Kjør den frittstående hurtigstarten på Unraid med Compose Manager
Installer Compose Manager (eller Compose Manager Plus) fra Apps-fanen i Unraid, og opprett deretter vedvarende mapper på et SSD- eller cache-basert `appdata`-område slik at PostgreSQL, ClickHouse og de genererte hemmelighetene lagres utenfor `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Åpne Docker i Unraid, klikk på Add Stack og kall stakken `oneuptime`. Lim inn `https://oneuptime.com/compose.quickstart.yml` i Compose-fanen, og bytt ut `volumes:`-blokken nederst med denne: dataene og hemmelighetene havner i disse mappene, og de andre volumene blir værende i `docker.img`:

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

Stakken trenger også `compose.quickstart.seccomp.json`, sikkerhetsprofilen for sondens nettlesere, ved siden av Compose-filen sin: uten den starter ingenting. Last den ned til stakkens mappe i terminalen på Unraid (dette er mappen til en stakk med navnet `oneuptime`; har du valgt et annet navn eller en annen mappe, bruk den):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraids WebGUI bruker portene 80 og 443, så flytt OneUptime til andre porter i ENV-fanen og sett `HOST` til din Unraid-adresse og port (eller sett din reverse proxy foran med `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

I `compose.quickstart.yml` når `probe-1` fram til `ingress` over det interne bridge-nettverket `oneuptime`, så å flytte vertsportene kobler ikke fra den medfølgende sonden. Klikk på Compose Up og åpne `http://192.168.1.50:8080`.
:::

### Full depotinstallasjon

:::steps
### Klon release-grenen

Grenen `release` inneholder filene for den nyeste releasen.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Opprett config.env

Alle innstillingene til OneUptime ligger i `config.env`. Start med eksemplet:

```bash
cp config.example.env config.env
```

`config.env` kommer til å inneholde alle passord og nøkler i installasjonen din. `npm start` gjør den lesbar og skrivbar bare for deg (modus `600`) før den skriver dem, og advarer om en `config.env` som andre brukere på serveren kan lese. Se [Oppbevar hemmeligheter i hemmelighetslageret ditt](/docs/self-hosted/hardening#oppbevar-hemmeligheter-i-hemmelighetslageret-ditt).

`config.example.env` viser innstillingene de fleste installasjoner endrer. Alle andre innstillinger OneUptimes server leser, virker også i `config.env`, som `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` for hastighetsgrensen for innlogging: `npm start` sender den videre til OneUptime, og en innstilling du ikke setter, beholder standardverdien sin.

[Innstillingsreferansen](/docs/self-hosted/settings-reference) viser hver innstilling, med standardverdien og verdien i Helm-chartet som setter den.

`npm start` advarer om et navn i `config.env` som ingen del av OneUptime leser, og nevner innstillingen du sannsynligvis mente:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Det er bare en advarsel: OneUptime starter. `npm run doctor` sier det samme, med løsningen. Sondene og runneren som Docker Compose starter, tar sine egne innstillinger `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` og `GLOBAL_RUNNER_...`; for å gi en av dem en annen innstilling legger du den til i tjenestens `environment` i en `docker-compose.override.yml`.

### Angi vertsnavnet

Åpne `config.env` og sett `HOST` til domenenavnet eller IP-adressen folk skal bruke for å nå OneUptime, uten `http://`. Behold `localhost` bare for å prøve OneUptime på din egen datamaskin. En IPv6-adresse skrives i hakeparenteser, som i en nettadresse, med en eventuell port etter dem: `HOST=[2001:db8::1]:8080`.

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
Før første start erstatter du plassholderhemmelighetene selv, som [Generer tilfeldige hemmeligheter](#generer-tilfeldige-hemmeligheter) viser: Bare `npm start` gjør det for deg.

Et vanlig `docker compose` leser `.env`, ikke `config.env`. Vil du kjøre det uten `WithConfig.sh`, lenker du den ene til den andre én gang: `ln -s config.env .env`. Det legger fortsatt ikke til overlegget for lav RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), og variabler som skallet ditt eksporterer, går foran dem i `.env`. Er du avhengig av en av delene, bruker du `npm start` eller `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` sjekker først serveren: Docker, minne, diskplass, portene OneUptime bruker, og `HOST`. Den stopper ved alt som ville hindret OneUptime i å virke, og sier hva du skal endre. Deretter gir den hver plassholderhemmelighet i `config.env` sin egen tilfeldige verdi, starter OneUptime og venter til hver del svarer. Første start tar flere minutter, mens Docker laster ned imagene og OneUptime oppretter databasene sine. Den avslutter med **OneUptime is up!** og adressen du skal åpne.

### Opprett den første kontoen

Åpne registreringslenken `npm start` skriver ut etter **OneUptime is up!**, som `http://localhost/accounts/register?setup=...`, og registrer deg. Den første kontoen på en ny instans blir hovedadministratoren, som kan åpne Admin Dashboard på `/admin`. Bare en lenke som inneholder serverens oppsettstoken, `ONEUPTIME_SETUP_TOKEN` i `config.env`, kan opprette den kontoen: En registrering uten den avvises, så ingen som finner serveren din først, kan gjøre seg selv til administrator. `npm run status-check` skriver ut lenken igjen. Når serveren har en konto, brukes ikke tokenet.

For å opprette kontoen uten nettleser setter du `ONEUPTIME_FIRST_ADMIN_EMAIL` og `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 til 100 tegn) i `config.env` før første start: OneUptime oppretter kontoen når den starter, og du kan deretter slette passordet fra `config.env`. Installasjonsprogrammet på `https://oneuptime.com/install.sh` spør etter dem.

Alle som kan nå siden, kan registrere seg etter deg. For å hindre det åpner du Admin Dashboard, går til **Innstillinger > Autentisering** og slår av **Tillat registrering**. Personer du inviterer til et prosjekt, kan fortsatt opprette kontoen sin. For å ha registrering av fra første start setter du `DISABLE_SIGNUP=true` i `config.env` før den: OneUptime leser den én gang, mens serveren er ny, og bryteren bestemmer fra da av.

Gjør deretter ferdig oppsettet av serveren på `/admin/setup`, der e-post, SMS og anrop settes opp og testes: se [Gjør ferdig oppsettet av serveren](/docs/installation/self-hosting-guide#gjør-ferdig-oppsettet-av-serveren).
:::

### Generer tilfeldige hemmeligheter

`config.example.env` leverer hver hemmelighet som en plassholder som er offentlig på GitHub. `npm start` gir hver av dem sin egen tilfeldige verdi før den starter noe, og nevner innstillingene den fylte ut:

| Innstilling | Hva den beskytter |
| --- | --- |
| `ONEUPTIME_SECRET` | Kall mellom OneUptimes egne tjenester. |
| `ENCRYPTION_SECRET` | Hemmelighetene OneUptime lagrer, som integrasjonstokener og SMTP-passord, og påloggingstokenene den utsteder. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | De tre datalagrene. |
| `REGISTER_PROBE_KEY` | Registrering av sonder hos instansen din. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | De globale sondene Docker Compose kan kjøre (`probe-1` kjører som standard). |
| `GLOBAL_RUNNER_KEY` | Den medfølgende globale Runneren, som kjører JavaScript-trinnene og AI-koderettingene til alle prosjekter. |
| `ONEUPTIME_SETUP_TOKEN` | Opprettelsen av en ny servers første konto, administratoren: Bare en registreringslenke som inneholder den, kan gjøre det. Brukes ikke når serveren har en konto. |

> [!IMPORTANT]
> Behold hemmelighetene når OneUptime har startet. PostgreSQL tar bare passordet sitt når den oppretter databasen, og endrer du bare `ENCRYPTION_SECRET` senere, blir hver verdi som er kryptert med den gamle, uleselig: Roter den i stedet med `npm run rotate-encryption-secret`, som krypterer hver lagrede verdi på nytt med den nye nøkkelen. Derfor setter `npm start` `DATABASE_PASSWORD` og `ENCRYPTION_SECRET` bare på en ny installasjon, før PostgreSQL oppretter databasen sin.

Med Docker CLI gjør du `config.env` til din alene og erstatter plassholderne selv før første start:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Den siste kommandoen skriver ut `0`: Det er ingen plassholder igjen. Løkken bruker GNU `sed`, som alle Linux-servere har, og som beholder filens modus.

## Sett opp HTTPS

OneUptime leverer vanlig HTTP til du velger en av tre måter å legge til HTTPS på:

| | La OneUptime hente et sertifikat | Bruk ditt eget sertifikat | Bruk din egen reverse proxy |
| --- | --- | --- | --- |
| **TLS avsluttes i** | OneUptimes `ingress`, med et gratis sertifikat fra Let's Encrypt som den fornyer selv | OneUptimes `ingress`, med et sertifikat du gir den: fra din egen sertifikatutsteder, et wildcard-sertifikat eller et du har kjøpt | Proxyen din: Caddy, Nginx eller en lastbalanserer |
| **Du trenger** | Et offentlig domenenavn som peker mot serveren, og portene 80 og 443 tilgjengelige fra internett | Et sertifikat for domenet ditt og den private nøkkelen til det | En proxy, og et sertifikat for domenet ditt |
| **Innstillinger** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statussider på egendefinerte domener** | Fungerer uten ekstra oppsett | Gratis sertifikater med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, eller et du laster opp for hvert domene | Proxyen din må også levere de domenene: se [Egendefinerte domener bak din egen proxy](#egendefinerte-domener-bak-din-egen-proxy) |

Hvis du legger statussider eller dashbord på egne domener, er det enklest å la OneUptime håndtere TLS: Ingressen bestiller og leverer selv sertifikatene for de domenene.

Med `HTTP_PROTOCOL=https` bygger OneUptime HTTPS-lenker, holder påloggingsinformasjonskapsler på HTTPS og ber nettlesere om å nå `HOST`-en din bare over HTTPS. En nettleser holder seg til det i ett år, på alle porter for det navnet, så hvis `HOST` en dag må svare over vanlig HTTP igjen, setter du `HSTS_MAX_AGE_SECONDS=0` i `config.env` en stund før: Nettlesere glemmer regelen ved neste besøk.

### La OneUptime hente et sertifikat

:::steps
#### Pek domenet ditt mot serveren

Opprett en DNS-post `A` (eller `AAAA` for IPv6) for domenet ditt, med serverens offentlige IP-adresse som verdi. Med en `AAAA`-post slår du også på IPv6 for OneUptime: se [Besøkendes adresser](#besøkendes-adresser).

#### Slå på henting av sertifikater

Angi disse verdiene i `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` må være et domenenavn: OneUptime kan ikke få et sertifikat for en IP-adresse eller for `localhost`. Står `LETS_ENCRYPT_ACCOUNT_KEY` tom, lager OneUptime selv nøkkelen til Let's Encrypt-kontoen sin og lagrer den i databasen sin, kryptert med `ENCRYPTION_SECRET`, så en sikkerhetskopi av databasen også tar den med: `npm start` skriver ingen nøkkel i `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` mottar fornyelsesvarsler fra Let's Encrypt.

#### Start på nytt med de nye innstillingene

```bash
npm start
```

#### Åpne instansen over HTTPS

Åpne `https://oneuptime.example.com`. OneUptime bestiller sertifikatet når den starter, sjekker det deretter hver time og fornyer det når det er mindre enn 30 dager igjen. Til det første sertifikatet kommer, vanligvis i løpet av noen minutter, leverer ingressen et midlertidig selvsignert sertifikat, og nettleseren advarer deg.
:::

### Bestill sertifikater fra en annen ACME-server, eller over DNS

OneUptime bestiller sertifikatet til `HOST` og sertifikatene til de egendefinerte domenene fra Let's Encrypt, som kontrollerer hvert navn ved å koble til det på port 80 fra internett. Innstillinger i `config.env` endrer det:

- **En annen ACME-server.** `ACME_DIRECTORY_URL` bestiller dem fra en egen sertifikatutsteder som snakker ACME, for eksempel step-ca, HashiCorp Vault eller Active Directory Certificate Services, som en server uten internettilgang kan nå; eller fra en offentlig utsteder som krever en ekstern kontobinding (external account binding), for eksempel ZeroSSL eller Sectigo.
- **Navnet til `HOST` over DNS (DNS-01).** `ACME_DNS_PROVIDER` beviser navnet til `HOST` med TXT-posten `_acme-challenge.<HOST>`, som OneUptime legger til gjennom API-et til DNS-leverandøren din før kontrollen og fjerner etterpå, så port 80 kan holdes lukket mot internett. Det fungerer med Cloudflare og Amazon Route 53. Egendefinerte domener er eiernes egne navn, i soner OneUptime ikke kan skrive til: De kontrolleres fortsatt på port 80.

Sett dem i tillegg til innstillingene fra [La OneUptime hente et sertifikat](#la-oneuptime-hente-et-sertifikat), og start på nytt med `npm start`. En `config.env` fra før disse innstillingene har ikke linjene deres: `npm run update` legger dem til.

#### Din egen ACME-server

Med step-ca, for eksempel, på et nettverk internett ikke når:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime kobler til ACME-serveren over HTTPS, så den må stole på serverens sertifikat: Legg rotsertifikatet til sertifikatutstederen din i filen `TRUSTED_CA_CERTIFICATES_FILE` angir (se [Stol på din egen sertifikatutsteder](#stol-på-din-egen-sertifikatutsteder)). Uten det feiler bestillingen og sier fra. ACME-serveren kontrollerer deretter navnet til `HOST` på port 80 på serveren, eller over DNS med `ACME_DNS_PROVIDER`. Nettlesere stoler på sertifikatet når enhetene de kjører på, stoler på sertifikatutstederen din, og `npm run doctor` kontrollerer det også mot den filen.

For en ACME-server som krever en ekstern kontobinding, angir du nøkkel-ID-en og HMAC-nøkkelen den viser deg, her ZeroSSL sine:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime sprer bestillingene sine for å holde seg innenfor Let's Encrypts hastighetsgrenser bare når den bestiller fra Let's Encrypt. Et sertifikat som varer kortere enn 90 dager, slik step-ca sine gjør (24 timer med mindre du endrer det), fornyes, og **OneUptime-tilstand** og `npm run doctor` advarer om det, ved samme andel av levetiden som for et sertifikat på 90 dager: Sertifikatet til `HOST` fornyes i den siste tredjedelen, 8 timer før et 24-timerssertifikat utløper.

#### Bevis navnet til HOST over DNS

Med Cloudflare oppretter du et API-token under **My Profile > API Tokens** med tillatelsene **Zone > Zone > Read** og **Zone > DNS > Edit** for sonen som inneholder `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Med Amazon Route 53 oppgir du tilgangsnøkkelen til en IAM-bruker:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

På en EC2-instans lar du tilgangsnøkkelen stå tom for å bruke rollen til instansprofilen i stedet, og setter hop-grensen for instansens metadata til 2, slik at containere når den. IAM-brukeren eller -rollen trenger disse tillatelsene:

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

OneUptime venter til Route 53 leverer posten på alle navneserverne sine før ACME-serveren kontrollerer den. Når en bestilling feiler, sier **OneUptime-tilstand** i Admin Dashboard hvorfor, slik DNS-leverandøren svarte: et token eller en nøkkel den ikke godtar, en manglende tillatelse, eller ingen sone som inneholder `HOST`. En post OneUptime ikke kan fjerne etter en bestilling, gjør ingen skade: Loggen nevner den, og du kan fjerne den for hånd.

### Bruk ditt eget sertifikat

OneUptimes ingress leverer `HOST` over HTTPS med et sertifikat du allerede har: et som din egen sertifikatutsteder har utstedt, et wildcard-sertifikat eller et du har kjøpt. Ingen proxy står foran, og ingenting bestilles fra Let's Encrypt.

:::steps
#### Legg sertifikatet i mappen certs

Kopier sertifikatet, etterfulgt av kjeden, og den private nøkkelen til mappen `certs` i OneUptime-mappen, og la bare eieren lese nøkkelen:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Begge filene er i PEM-format. Sertifikatfilen begynner med `-----BEGIN CERTIFICATE-----`: sertifikatet til domenet ditt først, deretter sertifikatene til utstederne som utstedte det, slik `fullchain.pem` inneholder dem. Nøkkelfilen begynner med `-----BEGIN PRIVATE KEY-----`, eller en lignende linje, og har ingen passordfrase, som ingressen ikke kan skrive inn: `openssl pkey -in key.pem -out key-without-passphrase.pem` skriver den uten. En `.pfx`- eller `.p12`-fil gir begge med `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` og `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git lar filene dine i mappen `certs` være i fred.

#### Oppgi filene i config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Sertifikatet må dekke `HOST`: navnet, eller et wildcard som `*.example.com`. Begge banene begynner med `./certs/`: Docker Compose monterer den mappen, skrivebeskyttet, i ingressen, og ingen annen mappe på denne serveren. En `config.env` fra før disse innstillingene har ikke linjene: `npm run update` legger dem til.

#### Start på nytt med de nye sertifikatinnstillingene

```bash
npm start
```

`npm start` kontrollerer filene først, slik ingressen gjør. Den stopper når en fil mangler, når nøkkelen ikke hører til sertifikatet, når sertifikatet ikke dekker `HOST`, er utløpt eller kommer etter kjeden sin, og når `PROVISION_SSL=true` i tillegg ville bestilt et annet sertifikat for `HOST`. Den sier hva du må endre, og hvilket sertifikat `HOST` leveres med når ingenting er galt. `npm run doctor` sier det samme.

#### Åpne instansen og se sertifikatet ditt

Åpne `https://oneuptime.example.com`. Nettleseren viser sertifikatet ditt.
:::

For å fornye sertifikatet kopierer du de nye filene over de gamle, med de samme navnene. Ingressen leser dem på nytt hvert minutt og leverer det nye sertifikatet innen et minutt eller to, uten omstart. Den leverer bare et par som består kontrollene: Et fornyet sertifikat med den gamle nøkkelen, for eksempel, leveres ikke. Ingressen beholder da sertifikatet den har, og sier hvorfor i loggen sin, `docker compose logs ingress`.

**OneUptime-tilstand** i Admin Dashboard advarer 14 dager før sertifikatet `HOST` leveres med, utløper, og sender e-post til serveradministratorene. Den sier også når ingressen leverer sitt midlertidige sertifikat i stedet, noe som skjer når den aldri har klart å levere ditt, og hvor du skal se.

Den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) monterer mappen `certs` ved siden av `compose.quickstart.yml` i ingressen sin på samme måte: Kopier filene dit, sett de samme linjene i `.env`-filen dens, og kjør `docker compose -f compose.quickstart.yml up -d`. Når mappen ikke finnes, lager Docker den når hurtigstarten starter, eid av root på Linux: Lag den selv først med `mkdir certs` for å kopiere filer inn i den uten `sudo`. Hurtigstarten har ingen `npm start` som kontrollerer filene: Når ingressen ikke leverer dem, sier `docker compose -f compose.quickstart.yml logs ingress` hvorfor.

### Bruk din egen reverse proxy

Disse stegene kjører proxyen på samme server som OneUptime. Kjører proxyen din på en annen maskin, hopper du over det første steget, peker proxyen mot port 80 på denne serveren og lar bare proxyen nå port 80 og 443 med brannmuren til skyleverandøren din: en besøkende som når OneUptime utenom proxyen, kan velge adressen OneUptime teller vedkommende etter.

:::steps
#### Flytt ingressen bort fra port 80 og 443

Proxyen trenger port 80 og 443, så flytt ingressen til andre porter, publisert bare på serverens loopback-adresse `127.0.0.1`, slik at besøkende bare når OneUptime gjennom proxyen din:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Den siste linjen holder også porten for OTLP over gRPC på loopback-adressen, der [proxyen din kan nå den](#gjennom-din-egen-proxy).

Sonden bruker vertens nettverk og når OneUptime gjennom `http://localhost`. `npm start` flytter den til ingressens nye port, `http://localhost:8080`, og sier fra.

#### Fortell OneUptime at den står bak en proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` får lenkene OneUptime bygger til å bruke HTTPS. `TRUSTED_PROXY_HOPS=2` teller proxyen din og OneUptimes ingress, så OneUptime leser den besøkendes ekte adresse for IP-tillatelseslister og hastighetsbegrensninger. Legg til én for hver ekstra proxy som legger til i `X-Forwarded-For`, som et CDN eller en lastbalanserer.

#### Start OneUptime på nytt på de nye portene

```bash
npm start
```

`npm start` sjekker OneUptime der ingressen nå lytter, `127.0.0.1:8080`, og avslutter med **OneUptime is up!**

Bare denne serveren når ingressen nå. Ingressen ruter forespørsler etter vertsnavn: Bare `HOST` og `localhost` når hele applikasjonen, og ethvert annet navn, også adressen `127.0.0.1`, behandles som domenet til en statusside. Derfor sender proxyen din `HOST` videre, navnet nettleseren ba om, sonden kaller `http://localhost:8080`, og sjekken som `npm start` avslutter med, kobler seg som `npm run doctor` til `127.0.0.1:8080` med vertsnavnet `localhost:8080`.

#### Konfigurer proxyen

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy henter og fornyer sertifikatet selv, omdirigerer HTTP til HTTPS og slipper WebSocket-tilkoblinger gjennom. Last inn Caddy på nytt etter at du har endret filen, for eksempel med `sudo systemctl reload caddy`.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller Caddy og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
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
Sertifikatbanene er der Certbot legger et sertifikat fra Let's Encrypt; bruk banene til ditt eget sertifikat hvis det kommer fra et annet sted. Sjekk filen og last inn Nginx på nytt med `sudo nginx -t && sudo systemctl reload nginx`.

På Red Hat Enterprise Linux, systemer som bygger på det, som Rocky Linux og AlmaLinux, og Fedora lar ikke SELinux Nginx koble til OneUptime, og besøkende får **502 Bad Gateway** til du kjører `sudo setsebool -P httpd_can_network_connect on`.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller Nginx og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Kjør Traefik på denne serveren som en tjeneste, eller i en container med `network_mode: host`, slik at den når `127.0.0.1:8080`. Den statiske konfigurasjonen angir inngangspunktene (entry points), en sertifikatløser (certificate resolver) og et lengre tidsavbrudd for lesing, og en fil med dynamisk konfigurasjon sender `HOST` til OneUptime:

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
Traefik henter og fornyer sertifikatet selv, sender vertsnavnet videre, setter `X-Forwarded-Proto` og `X-Forwarded-For` i stedet for dem en besøkende sender, og slipper WebSocket-tilkoblinger og MCP-strømmer gjennom. Fra Traefik 3 avslutter den en forespørsel den ikke har lest innen 60 sekunder, for eksempel en lang opplasting: `readTimeout` gir den de 300 sekundene til OneUptimes egen ingress. Den begrenser ikke størrelsen på forespørsler, og OneUptimes ingress avviser en over 50 MB. Start Traefik på nytt etter at du har endret den statiske konfigurasjonen; den dynamiske filen leser den på nytt av seg selv.

Docker-etiketter (labels) på OneUptimes ingress kan ta plassen til den dynamiske filen. Oppgi da Docker som leverandør (provider) i den statiske konfigurasjonen i stedet for `file`, og monter `/var/run/docker.sock` i Traefik når den kjører i en container:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Opprett `docker-compose.override.yml` ved siden av `docker-compose.yml`, eller legg dette til i den du har; `npm start` og `npm run update` leser den:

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

Kjør deretter `npm start`. Inngangspunktene, sertifikatløseren og tidsavbruddet for lesing blir i den statiske konfigurasjonen, siden etiketter ikke kan angi dem. `7849` er porten ingressen tar imot HTTP på inne i containeren sin.

Med Cloudflares proxy også foran Traefik fører du opp Cloudflares adresser under `forwardedHeaders.trustedIPs` for inngangspunktet, slik at Traefik beholder den besøkendes adresse som Cloudflare sender, og setter `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik og ingressen.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller Traefik og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy leser sertifikatet, etterfulgt av kjeden, og nøkkelen fra én fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Behold `global`-seksjonen i `/etc/haproxy/haproxy.cfg`, og legg disse seksjonene etter den, i stedet for resten:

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
`:::443 v4v6` tar imot besøkende over IPv6 og IPv4. HAProxy sender vertsnavnet videre slik nettleseren sendte det, `option forwardfor` legger den besøkendes adresse til i `X-Forwarded-For`, og `timeout tunnel` holder WebSocket-tilkoblinger åpne mens de er stille. Den begrenser ikke størrelsen på forespørsler, og OneUptimes ingress avviser en over 50 MB. Sjekk filen og last inn HAProxy på nytt med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller HAProxy og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
På Debian og Ubuntu slår du på modulene nettstedet trenger:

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
Apache legger selv den besøkendes adresse til i `X-Forwarded-For`. `upgrade=websocket` krever Apache 2.4.47 eller nyere. Sertifikatbanene er der Certbot legger et sertifikat fra Let's Encrypt; bruk banene til ditt eget sertifikat hvis det kommer fra et annet sted. Slå på nettstedet og last inn Apache på nytt med `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

På Red Hat Enterprise Linux, systemer som bygger på det, som Rocky Linux og AlmaLinux, og Fedora lar ikke SELinux Apache koble til OneUptime, og besøkende får **503 Service Unavailable** til du kjører `sudo setsebool -P httpd_can_network_connect on`.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller Apache og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare avslutter TLS i kanten av nettverket sitt, og `cloudflared` på denne serveren bringer hver forespørsel til ingressen, så ingen port på denne serveren må være åpen mot internett. Opprett tunnelen med `cloudflared tunnel create oneuptime`, som skriver legitimasjonsfilen dens, og pek `HOST` mot den med `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Flytt deretter legitimasjonsfilen til `/etc/cloudflared`, og send `HOST` til ingressen:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Kjør `cloudflared` på denne serveren som en tjeneste, eller i en container med `network_mode: host`, slik at den når `localhost:8080`, og start den på nytt etter at du har endret filen. I en tunnel du i stedet administrerer fra Cloudflares dashbord, ruter du `HOST` til tjenesten `http://localhost:8080` der.

Cloudflare sender vertsnavnet videre, sender `X-Forwarded-Proto`, legger den besøkendes adresse til i `X-Forwarded-For` og slipper WebSocket-tilkoblinger gjennom. Den avslutter en forespørsel med feil 524 når OneUptime bruker mer enn 100 sekunder på å svare på den, der OneUptimes egen ingress venter i 300 sekunder. Den tar imot forespørsler på opptil 100 MB på planene Free og Pro, mer enn de 50 MB OneUptimes ingress tar imot.

Cloudflare sender bare videre navnene den leverer: Statussider, dashbord og skjemaer på egne domener når tunnelen bare som soner i Cloudflare-kontoen din, hver rutet til tunnelen med en egen regel over den siste, eller som egendefinerte vertsnavn i Cloudflare for SaaS.

`config.env` beholder innstillingene fra stegene ovenfor: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller Cloudflare og ingressen, siden `cloudflared` ikke legger til noen adresse i `X-Forwarded-For`. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
En Application Load Balancer avslutter TLS med et sertifikat fra AWS Certificate Manager og videresender hver forespørsel til port 80 på denne serveren. Som med enhver proxy på en annen maskin hopper du over det første steget ovenfor: Ingressen blir værende på port 80 og 443, og bare sikkerhetsgruppen til lastbalansereren får nå dem. Sett opp lastbalansereren med:

- En målgruppe med protokollen `HTTP` og porten `80`, denne serveren som mål, og helsesjekker på stien `/status/live`, som OneUptime svarer på uansett vertsnavn.
- En lytter for `HTTPS` på port 443, med sertifikatet ditt, som videresender til målgruppen, og en for `HTTP` på port 80 som omdirigerer til HTTPS.
- Et tidsavbrudd for inaktivitet på 300 sekunder i attributtene til lastbalansereren, i stedet for 60, like lenge som OneUptimes egen ingress venter på de tregeste svarene sine.

Lastbalansereren sender vertsnavnet videre, sender `X-Forwarded-Proto`, legger den besøkendes adresse til i `X-Forwarded-For` og slipper WebSocket-tilkoblinger gjennom. Den begrenser ikke størrelsen på forespørsler, og OneUptimes ingress avviser en over 50 MB.

`config.env` beholder innstillingene fra steget som forteller OneUptime at den står bak en proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` og `TRUSTED_PROXY_HOPS=2`, som teller lastbalansereren og ingressen. `npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Hver av dem sender `X-Forwarded-Proto`, som forteller OneUptime at en besøkende kom over HTTPS. Enhver annen proxy må også sende den, ellers beholdes ikke påloggingsinformasjonskapslene til statussider og dashbord på de egendefinerte domenene dine på HTTPS.

#### Åpne instansen gjennom proxyen

Åpne `https://oneuptime.example.com`. Du skal se påloggingssiden til OneUptime, levert med proxyens sertifikat.
:::

> [!NOTE]
> OpenTelemetry når også OneUptime gjennom proxyen din: over HTTP på `/otlp`, og over gRPC, slik [Gjennom din egen proxy](#gjennom-din-egen-proxy) beskriver.

### Slippe sonder, agenter og CLI-en gjennom en brannmur

En webapplikasjonsbrannmur foran OneUptime, som den fra Cloudflare eller AWS WAF, kan avvise forespørsler som ikke kommer fra en nettleser. OneUptimes programmer oppgir navnet sitt i headeren `User-Agent` i hver forespørsel, så du kan skrive en regel som slipper dem gjennom:

| Program | `User-Agent` |
| --- | --- |
| [Sonder](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agenter på [serverne](/docs/monitor/server-monitor), [Docker-vertene](/docs/telemetry/docker-host) og [Kubernetes-klyngene](/docs/telemetry/kubernetes-agent) dine | `OneUptime-Agent/19.0.0` |
| AI-agenten for Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| De andre [AI-agentene for infrastrukturen](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI-en](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Sammenlign hvert navn frem til skråstreken: versjonen etter den endrer seg med hver utgivelse. Hvem som helst kan sende disse navnene, så la regelen bare hoppe over sjekkene for roboter og nettlesere; OneUptime kontrollerer selv nøkkelen til hvert program. OpenTelemetry Collectors og SDK-er sender egne navn, og det en sonde [sender videre for andre systemer](/docs/probe/incoming-request-ingress), beholder avsenderens `User-Agent`.

### Egendefinerte domener bak din egen proxy

Statussider, dashbord og skjemaer på egne domener når også OneUptime gjennom proxyen din, så proxyen må levere hvert av de domenene over HTTPS. To oppsett gjør det uten endringer i proxyen når noen legger til et domene, og bare for et domene der OneUptime har bekreftet CNAME-posten:

| | Caddy bestiller sertifikatene | HAProxy sender domenene videre til OneUptime |
| --- | --- | --- |
| **Hvem bestiller sertifikatet til et domene** | Caddy, første gang noen åpner domenet | OneUptime, fra Let's Encrypt, så snart domenet er bekreftet |
| **Sertifikatet til HOST** | Fra Caddy | Fra proxyen din |
| **Innstillinger** | De fra stegene ovenfor | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx gjør ingen av delene: Den bestiller ingen sertifikater, og mens den avslutter TLS for `HOST`, kan den ikke samtidig sende andre navn videre i sin helhet og likevel oppgi hver besøkende til OneUptime. Bak Nginx laster du opp et sertifikat for hvert domene under domenets **Flere felt**, eller setter Caddy eller HAProxy foran OneUptime i stedet.

#### La Caddy bestille sertifikatene

Før Caddy bestiller et sertifikat for et navn den ikke har noe sertifikat for, spør den OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` svarer `200` for domenet til en statusside, et dashbord eller et skjema der OneUptime har bekreftet CNAME-posten, og `404` for alle andre navn, så ingen kan få Caddy til å bestille sertifikater for egne navn. Erstatt Caddyfile-en fra stegene ovenfor med:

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

Last inn Caddy på nytt, for eksempel med `sudo systemctl reload caddy`. `config.env` beholder innstillingene fra stegene ovenfor, `TRUSTED_PROXY_HOPS=2` medregnet: Caddy erstatter enhver `X-Forwarded-For` en besøkende sender, med adressen den ser.

Det første besøket på et nylig bekreftet domene venter noen sekunder mens Caddy bestiller sertifikatet. Et domene som ble bekreftet i løpet av det siste minuttet, kan svare `404` til minuttet er over, siden OneUptime beholder hvert svar i ett minutt. Caddy sender hvert navn videre slik nettleseren sendte det, så OneUptime leverer statussiden, dashbordet eller skjemaet til det domenet.

#### Send domenene videre til OneUptime med HAProxy

Her avslutter HAProxy TLS for `HOST` med sitt eget sertifikat, og sender alle andre navn videre i sin helhet til OneUptimes ingress, som bestiller sertifikatet til hvert domene fra Let's Encrypt og leverer det, slik den gjør uten proxy foran. En tilkobling som sendes videre i sin helhet, har ingen `X-Forwarded-For` som proxyen kan legge den besøkende til i, så HAProxy oppgir i stedet hver besøkende med PROXY-protokollen, på hver tilkobling den åpner til ingressen, også den til `HOST`. Ingressen legger deretter til den eneste oppføringen i `X-Forwarded-For` som OneUptime teller, så `TRUSTED_PROXY_HOPS` går tilbake til `1`.

Ingressen ser at tilkoblingene fra HAProxy kommer fra gatewayen til OneUptimes Docker-nettverk. Skriv ut adressen dens:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Legg den i `config.env`, i stedet for `172.18.0.1`, ved siden av innstillingene fra stegene ovenfor:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy leser sertifikatet til `HOST`, etterfulgt av kjeden, og nøkkelen fra én fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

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

Sjekk filen og last inn HAProxy på nytt med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, og kjør deretter `npm start`. Ingressen tar nå bare imot tilkoblinger som åpner med PROXY-protokollen på port 8080 og 8443, og `npm start`, `npm run doctor` og den medfølgende sonden når den i stedet på `127.0.0.1:7848` (se [Bak en lastbalanserer som sender PROXY-protokollen](#bak-en-lastbalanserer-som-sender-proxy-protokollen)).

`npm run doctor -- --all` sier deretter `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Et egendefinert domene leveres med sitt eget sertifikat fra Let's Encrypt innen 15 minutter etter at det er bekreftet: Kolonnen Status sier når.

## Send OTLP over gRPC

Ingressen tar imot OTLP over gRPC uten TLS på port 4317 på serveren, standarden for OpenTelemetry, der `ONEUPTIME_OTLP_GRPC_PORT` i `config.env` publiserer den. Pek en eksportør mot `oneuptime.example.com:4317` med TLS av, og send inntaksnøkkelen din i headeren `x-oneuptime-token`. I en OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Uten TLS kan alle på nettverket mellom eksportøren og OneUptime lese inntaksnøkkelen og telemetrien, så bruk port 4317 på et nettverk du stoler på. Over internett sender du gRPC over TLS: til port 443 når OneUptime selv leverer adressen sin over HTTPS, med et sertifikat fra Let's Encrypt (`PROVISION_SSL=true`) eller [ditt eget](#bruk-ditt-eget-sertifikat) (`SSL_CERTIFICATE_FILE`), eller gjennom din egen proxy.

### Gjennom din egen proxy

Proxyen din avslutter TLS, så eksportørene sender til `oneuptime.example.com:443` over TLS, uten `insecure: true`. Satt opp slik [Bruk din egen reverse proxy](#bruk-din-egen-reverse-proxy) viser, sender Caddy, Traefik, HAProxy og Apache gRPC videre sammen med alt annet. Nginx sender som standard ikke trailere videre, og i dem sier gRPC om OneUptime tok imot telemetrien, så konfigurasjonen dens sender gRPC til port 4317, som HTTP/2 uten TLS.

Enhver annen proxy må ta imot HTTP/2 fra eksportørene, og enten sende trailere videre eller også sende banene som begynner med `/opentelemetry.proto.collector.`, til port 4317. Med proxyen på en annen maskin er det port 4317 på denne serveren i stedet for `127.0.0.1:4317`: la bare proxyen nå den.

### Lukk porten

La innstillingen være tom i `config.env`, og kjør `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP virker fortsatt på `ONEUPTIME_HTTP_PORT`. En `config.env` fra før denne innstillingen har ingen linje for den, så porten forblir lukket til `npm run update` legger til linjen. `NGINX_HTTP2=off` slår også av gRPC på denne porten.

`npm run doctor` sender porten et kall uten nøkkel, slik en eksportør ville gjort, og sier om OneUptime svarer på det.

## Besøkendes adresser

OneUptime teller hver besøkende etter adressen vedkommende kobler til fra: påloggingsgrensene, de andre grensene per adresse og IP-tillatelseslistene for statussider og dashbord leser den alle. Tre oppsett trenger en innstilling for at den adressen skal være den besøkendes egen:

| Oppsett | Innstilling |
| --- | --- |
| Folk når OneUptime over IPv6, for eksempel gjennom en `AAAA`-post | IPv6 på OneUptimes nettverk, i `docker-compose.override.yml` |
| Din egen reverse proxy står foran OneUptime | `TRUSTED_PROXY_HOPS=2`, med ingressen publisert på `127.0.0.1` (se [Bruk din egen reverse proxy](#bruk-din-egen-reverse-proxy)) |
| En lastbalanserer som selv avslutter hver tilkobling, står foran: DigitalOceans, Hetzners, en Linode NodeBalancer, en AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, med lastbalansererens adresser (se [Bak en lastbalanserer som sender PROXY-protokollen](#bak-en-lastbalanserer-som-sender-proxy-protokollen)) |

Uten IPv6 på OneUptimes nettverk sender Docker hver besøkende som kommer over IPv6 videre til OneUptime fra én adresse av sin egen, og OneUptime teller dem alle som én besøkende: én persons mislykkede pålogginger kan låse de andre ute. Å slå på IPv6 krever Docker Engine 27 eller nyere (`docker version` viser din).

:::steps
### Slå på IPv6

Opprett `docker-compose.override.yml` ved siden av `docker-compose.yml`, eller legg dette til i den du har; `npm start` og `npm run update` leser den:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Start OneUptime på nytt

```bash
npm stop
npm start
```

OneUptime stopper og starter igjen med IPv6 på nettverket sitt. Dataene dine beholdes. Docker kan ikke fjerne et nettverk som en egen container fortsatt er koblet til, for eksempel en reverse proxy: koble den fra OneUptimes nettverk først, og koble den til igjen etterpå. Stopper `npm start` med `has active endpoints`, kobler du den fra og kjører `npm stop` og `npm start` på nytt.

### Sjekk nettverket

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Den skriver ut `"EnableIPv6": true,`.
:::

### Bak en lastbalanserer som sender PROXY-protokollen

En lastbalanserer som selv avslutter hver tilkobling, sender hver besøkende videre til OneUptime fra sin egen adresse, så OneUptime teller dem alle som én besøkende. De fleste slike lastbalanserere kan sende PROXY-protokollen, som navngir den besøkende i starten av hver tilkobling: I lastbalanserer-innstillingene til DigitalOcean og Hetzner er det en bryter som heter **Proxy Protocol**, og på en Linode NodeBalancer er det **Proxy Protocol** i konfigurasjonen til hver port.

Slå den på i lastbalansereren og i `config.env` samtidig. Når den er på, tar ingressen bare imot tilkoblinger som åpner med PROXY-protokollen der `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` og `ONEUPTIME_OTLP_GRPC_PORT` publiserer den, og forkaster alle andre:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` er adressene lastbalansereren kobler til denne serveren fra, skilt med komma: området til det private nettverket, eller dens egne adresser. OneUptime tar den besøkendes adresse fra PROXY-protokollen bare på tilkoblinger fra dem, og en tilkobling fra et annet sted beholder sin egen. Kjør deretter `npm start`, som stopper hvis bryteren er på uten en adresse.

La ingenting annet enn lastbalansereren nå disse portene, med brannmuren til skyleverandøren din: Den som når dem fra en adresse du stoler på, kan oppgi hvilken som helst adresse som sin.

Serverens egne forespørsler, fra de medfølgende sondene, sjekken som avslutter `npm start`, og `npm run doctor`, går til `127.0.0.1:7848`, der ingressen tar imot dem uten PROXY-protokollen mens den er på; `npm start` peker sondene dit, og sier fra. Behold `TRUSTED_PROXY_HOPS` som den er: En lastbalanserer som sender PROXY-protokollen, legger ikke til noen `X-Forwarded-For`.

Den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) tar begge innstillingene i sin `.env`. Sonden dens når ingressen ved navn på hurtigstartens eget nettverk, så pek den også der mot porten som tar imot forespørsler uten PROXY-protokollen, med `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` i den samme `.env`: Ellers viser den Frakoblet og kjører ingen monitor.

For å slå den av tømmer du `INGRESS_PROXY_PROTOCOL` i `config.env`, slår den av i lastbalansereren og kjører `npm start`.

Når flere personer logger på fra den samme private nettverksadressen, sier siden **OneUptime-tilstand** i Admin Dashboard fra, med innstillingen som endrer det.

## Bak en utgående proxy

Når denne serveren bare når internett gjennom en proxy, trenger tre deler av OneUptime den. Hver tar den fra et eget sted:

| Hva som når internett | Hvor proxyen angis |
| --- | --- |
| OneUptimes app og globale Runner, og workeren, den kritiske workeren og telemetry writeren i skalerings-overlegget: e-post- og SMS-leverandører, Slack, Microsoft Teams, webhooks, LLM-leverandører og Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` og `NO_PROXY` i `config.env` |
| Sonden, for nettstedene den overvåker | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` og `GLOBAL_PROBE_1_NO_PROXY` i `config.env` |
| Docker, når den henter OneUptimes images | Docker-daemonens egen proxy |

Før den henter noe, advarer `npm start` når en proxy er satt, men Docker-daemonen ikke har noen, og når skallet ditt har en proxy som `config.env` ikke nevner.

:::steps
### Angi proxyen i config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Et brukernavn og passord står i URL-en, prosentkodet: `http://user:p%40ss@proxy.corp.example:3128` for passordet `p@ss`. Oppgi proxyen med en adresse containerne når. Inne i en container er `127.0.0.1` og `localhost` selve containeren, ikke denne serveren.

OneUptimes egne tjenester nås alltid direkte. `NO_PROXY` nevner de andre vertene som skal nås direkte, skilt med komma: et navn, et suffiks som `.corp.example`, eller et område som `10.0.0.0/8`. En `config.env` fra før disse linjene har dem ikke: `npm run update` legger dem til.

### Gi Docker-daemonen proxyen

På Linux åpner du en drop-in for Dockers tjeneste:

```bash
sudo systemctl edit docker
```

Legg til disse linjene og lagre:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Start Docker på nytt. OneUptimes containere stopper mens den starter på nytt:

```bash
sudo systemctl restart docker
```

`docker info` viser nå proxyen som `HTTP Proxy` og `HTTPS Proxy`. På Docker Desktop angir du den i stedet i Docker Desktops egne innstillinger, under Resources og deretter Proxies.

### Start OneUptime med proxyen

```bash
npm start
```

Containerne opprettes på nytt med proxyen. `docker compose restart` leser ikke `config.env` på nytt.
:::

For å se hva serveren bruker, åpner du Støttepakken i Admin Dashboard. Dens `outboundProxy` nevner proxyen med vert og port, aldri brukernavnet eller passordet, og viser vertene som nås direkte uansett hva `NO_PROXY` sier. Se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access#bak-en-utgående-proxy) for hvilke tilkoblinger som bruker proxyen.

## Stol på din egen sertifikatutsteder

OneUptime stoler på de offentlige sertifikatutstederne. En server med et sertifikat som din egen sertifikatutsteder har signert, avvises til OneUptime også stoler på den utstederen: et SMTP-relé, en SSO-leverandør, en webhook, et nettsted du overvåker, eller en proxy som inspiserer TLS. Én innstilling får alle deler av OneUptime til å stole på den.

:::steps
### Legg sertifikatene på serveren

Kopier sertifikatet til sertifikatutstederen din inn i mappen `certs` i OneUptime-mappen, og la alle brukere på serveren lese det:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Filen er i PEM-format: Den starter med `-----BEGIN CERTIFICATE-----`. For å stole på flere utstedere legger du sertifikatene deres etter hverandre i filen. Et sertifikat i DER-format konverteres med `openssl x509 -inform der -in ca.crt -out ca.pem`. Git lar filene dine i mappen `certs` være i fred.

### Oppgi filen i config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

En sti som ikke starter med `/`, leses fra OneUptime-mappen. En `config.env` fra før denne innstillingen har ikke linjen: `npm run update` legger den til.

### Start OneUptime med sertifikatutstederen din

```bash
npm start
```

`npm start` sjekker filen først. Den stopper når filen mangler eller ikke inneholder noe sertifikat, og sier hvor mange sertifikatutstedere OneUptime stoler på.
:::

Docker Compose monterer filen, skrivebeskyttet, i appen, ingressen, sondene og den globale Runneren, og i workeren, den kritiske workeren og telemetry writeren i skalerings-overlegget. Hver av dem stoler på den i tillegg til de offentlige sertifikatutstederne: for e-post, single sign-on, webhooks, LLM-leverandører, Let's Encrypt eller [din egen ACME-server](#bestill-sertifikater-fra-en-annen-acme-server-eller-over-dns), og alle monitorer. Når de starter, gir sondene den også til nettleserne til syntetiske monitorer. Den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) monterer den på samme måte i appen, ingressen, sonden, den globale Runneren og doctor: Angi den i `.env`-filen dens, regnet fra mappen `compose.quickstart.yml` ligger i, for eksempel `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, og kjør deretter `docker compose -f compose.quickstart.yml up -d`. Den har ingen `npm start` som kontrollerer filen: Når filen ikke finnes, stopper starten før den erstatter noen container.

Hver container leser filen når den starter. Når du har endret innholdet i filen, starter du OneUptime på nytt:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` og `NODE_TLS_REJECT_UNAUTHORIZED` i `config.env` når ingen container, så de endrer ingenting: `npm run doctor` sier fra når den finner dem. Slå ikke av sertifikatsjekker for å nå en slik server. Da kan alle på nettverket lese og endre det OneUptime sender.

`TWILIO_CA_BUNDLE`, når den er satt, nevner de eneste sertifikatutstederne som OneUptimes forespørsler til Twilio stoler på: ikke de offentlige, og ikke dine. La den være tom, så stoler disse forespørslene på begge.

**OneUptime-tilstand** i Admin Dashboard advarer 30 dager før en av sertifikatutstederne dine utløper, og sier fra når en har utløpt eller filen ikke kan leses. Støttepakken viser dem i `trustedCaCertificates`: navnet, utstederen, utløpsdatoen og fingeravtrykket til hver av dem, aldri selve filen.

## Sjekkliste for produksjon

Docker Compose kjører én kopi av hver tjeneste på én server, noe som passer for små team og homelab. Gå gjennom denne listen før du stoler på det.

| Område | Hva du gjør |
| --- | --- |
| **Hemmeligheter** | Ingen verdi i `config.env` er fortsatt en plassholder `please-change-this-to-random-value`. Se [Generer tilfeldige hemmeligheter](#generer-tilfeldige-hemmeligheter), og [Bytt databasepassordet](#bytt-databasepassordet) for en installasjon som startet med plassholderen i `DATABASE_PASSWORD`. Bare du kan lese `config.env`: `npm run doctor` sier fra når andre brukere på serveren kan det, og `npm run doctor -- --fix` endrer det. Se [Oppbevar hemmeligheter i hemmelighetslageret ditt](/docs/self-hosted/hardening#oppbevar-hemmeligheter-i-hemmelighetslageret-ditt). |
| **HTTPS** | Folk når OneUptime over HTTPS, og `HTTP_PROTOCOL=https` er satt. Se [Sett opp HTTPS](#sett-opp-https). |
| **Registreringer** | Når teamet ditt har kontoer, slår du av **Tillat registrering** under **Innstillinger > Autentisering** i Admin Dashboard. |
| **Innloggingslenker** | Innloggingssiden tilbyr å sende folk en lenke på e-post som logger dem inn, og det krever en e-postserver. Hvis du ikke vil ha det, slår du av **La folk logge inn med en lenke på e-post** under **Innstillinger > Autentisering** i Admin Dashboard. Se [Logg inn med en lenke på e-post](/docs/introduction/your-account#logg-inn-med-en-lenke-på-e-post). |
| **Brannmur** | Bare port 80 og 443 (og SSH) er åpne mot internett. OneUptime publiserer PostgreSQLs port 5400 bare på `127.0.0.1`. Lukk alle andre porter du publiserer, med skyleverandørens brannmur: `ufw`-regler gjelder ikke porter som Docker publiserer. |
| **Start ved oppstart** | Docker starter ved hver oppstart, så OneUptime kommer tilbake etter en omstart. På en server med systemd skriver `systemctl is-enabled docker` ut `enabled`; gjør den ikke det, kjører du `sudo systemctl enable docker`. Installasjonsprogrammet slår dette på, og `npm start` og `npm run doctor` sier fra når det er av. |
| **Besøkendes adresser** | Siden **OneUptime-tilstand** i Admin Dashboard sier ikke fra om at flere personer logger på fra den samme adressen. Se [Besøkendes adresser](#besøkendes-adresser). |
| **Sikkerhetskopier** | PostgreSQL sikkerhetskopieres hver dag, og kopiene forlater serveren. Se [Sikkerhetskopiering og gjenoppretting](#sikkerhetskopiering-og-gjenoppretting). En gjenoppretting er øvd: se [Katastrofegjenoppretting](/docs/installation/disaster-recovery#øv-på-en-gjenoppretting). |
| **E-post** | En e-postserver er satt opp under **Innstillinger > Varslinger > E-poster** i Admin Dashboard, slik at OneUptime kan sende invitasjoner og varslinger. Se [SMTP](/docs/emails/smtp). |
| **Disk** | Ledig plass overvåkes. ClickHouse vokser med telemetrien du beholder (se [Dimensjonering og kapasitetsplanlegging](/docs/installation/sizing)); loggen til hver container er begrenset til 50 MB (3 roterte filer). Dockers datamappe ligger på en disk med plass til å vokse: se [Legg OneUptimes data på en egen disk](#legg-oneuptimes-data-på-en-egen-disk). |
| **Oppdateringer** | OneUptime oppdateres minst én gang i uken. Det kommer ofte nye releaser. Se [Oppdater OneUptime](#oppdater-oneuptime). |
| **Overvåking utenfra** | Noen utenfor OneUptime får vite det når den stopper. Se [Overvåk OneUptime utenfra](#overvåk-oneuptime-utenfra). |
| **Egne målinger** | OneUptime sender sine egne målinger, traces og logger til noe utenfor seg selv som varsler på dem. Se [Overvåk OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Høy tilgjengelighet** | Hvis du trenger det, går du over til [Helm-chartet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes. Se [Flytt OneUptime](/docs/installation/move). |

### Bytt databasepassordet

PostgreSQL beholder passordet den ble opprettet med, så endrer du bare `DATABASE_PASSWORD` i `config.env`, stenger du OneUptime ute fra databasen sin. For å gi en installasjon som startet med plassholderen et eget passord, endrer du det i PostgreSQL og i `config.env` samtidig, og starter deretter OneUptime på nytt:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Har du satt `DATABASE_BACKUP_PASSWORD` og `DATABASE_RESTORE_PASSWORD`, gir du dem også den nye verdien.

## Sikkerhetskopiering og gjenoppretting

PostgreSQL inneholder alt du konfigurerer: monitorer, hendelser, statussider, brukere. `npm run backup` dumper den til en fil i mappen `Backups`, og `npm start` planlegger den hver natt. Enterprise Edition kan også ta sikkerhetskopi av PostgreSQL og ClickHouse etter en tidsplan, til lagring du eier, fra Admin Dashboard: se [Sikkerhetskopier](/docs/installation/backups). [Katastrofegjenoppretting](/docs/installation/disaster-recovery) sier hvor mye hver måte å ta sikkerhetskopi på kan miste, og hvordan du øver på en gjenoppretting.

:::steps
### Gi sikkerhetskopiskriptet databasepassordet

La `DATABASE_BACKUP_PASSWORD` stå tom i `config.env` for å gjenbruke `DATABASE_PASSWORD` automatisk (eller sett et eget passord hvis PostgreSQL kjører eksternt).

### Kjør sikkerhetskopieringen

```bash
npm run backup
```

Den kjører Docker direkte uten `sudo` og skriver `Backups/db-<date>T<time>Z-v<version>.backup`, navngitt etter når den startet, i UTC, og OneUptime-versjonen som laget den. Etter en vellykket sikkerhetskopi sletter den dem som ble laget mer enn `BACKUP_KEEP_DAYS` dager før den (14 som standard; 0 beholder alle), og den nekter å starte når mappen har mindre plass enn størrelsen på den forrige sikkerhetskopien og en femtedel til, i stedet for å fylle disken databasen ligger på. Ta sikkerhetskopi av `config.env` (særlig `ENCRYPTION_SECRET`, eller filen `ENCRYPTION_SECRET_FILE` nevner) separat. Kjør den som brukeren som eier `config.env`, eller som root: Ingen andre kan lese en privat `config.env`.

Hver kjøring forteller OneUptime hvordan det gikk, slik at Serveroppsett i Admin Dashboard viser når den siste sikkerhetskopien ble ferdig, og sier fra når en sikkerhetskopi mislyktes eller den siste er mer enn en uke gammel. En kjøring der dumpen mislyktes, sier det og slutter med en feil, slik at en cron-jobb merker det.

En sikkerhetskopi som feiler, eller ingen laget på en uke, er noe som må rettes i OneUptime-tilstand, og hovedadministratorene får beskjed gjennom sine [Varslinger om brudd](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper), og én gang til når sikkerhetskopiene virker igjen.

### Sjekk den nattlige sikkerhetskopien

`npm start` planlegger `npm run backup` hver dag kl. 03:00, etter serverens klokke: med en systemd-timer, `oneuptime-backup.timer`, når den kjører som root, ellers i `/etc/cron.d/oneuptime-backup`, ellers i crontaben din. Hver planlagte kjøring skriver hva den gjorde til `Backups/backup.log`, og lar 2 GB være ledig på disken i tillegg til dumpen (en tidel av en disk mindre enn 20 GB): Når det er mindre plass, lager den ingen dump, og Serveroppsett sier at sikkerhetskopien feilet på grunn av for lite diskplass. Der det er en systemd-timer, viser dette når den kjører neste gang:

```bash
systemctl list-timers oneuptime-backup.timer
```

I en crontab viser `crontab -l` den. For å ta sikkerhetskopi på et annet tidspunkt setter du `BACKUP_AT` i `config.env` (som `BACKUP_AT=01:30`) og kjører `npm start`. For å slå av tidsplanen setter du `BACKUP_SCHEDULE=off` og kjører `npm start`. `npm run doctor` sier fra når tidsplanen mangler eller er utdatert, og `npm run doctor -- --fix` legger den tilbake. `npm start` planlegger ingenting mens de planlagte sikkerhetskopiene i Enterprise Edition er på, eller mens en egen cron-jobb kjører `npm run backup`. `backup.sh` og `restore.sh` kjører fra sin egen mappe, så `bash /opt/oneuptime/backup.sh` virker fra hvilken som helst mappe.

### Sjekk at en sikkerhetskopi kan gjenopprettes

En sikkerhetskopi som er skrevet, er ennå ikke en sikkerhetskopi som kan gjenopprettes. For å sjekke en kjører du:

```bash
npm run backup -- --verify
```

Etter sikkerhetskopien gjenoppretter den dumpen i en midlertidig PostgreSQL i Docker, med `pg_restore --exit-on-error`, teller prosjektene og fjerner den midlertidige PostgreSQL-en. Ingenting OneUptime bruker, endres. Når dumpen ikke kan gjenopprettes, sier kjøringen hvorfor og avslutter med en feil, og dumpen beholdes. Sett `BACKUP_VERIFY=weekly` i `config.env`, så sjekker den nattlige sikkerhetskopien dumpen sin én gang i uken, og hver natt etter en sjekk som ikke besto.

Sjekken trenger ledig diskplass der Docker lagrer dataene sine, til en ekstra kopi av databasen. Når det ikke er nok, eller Docker ikke kan starte den midlertidige PostgreSQL-en, kjører ikke sjekken: Kjøringen sier hvorfor og avslutter med en feil, og sikkerhetskopien beholdes. Hver sjekk forteller OneUptime hvordan den gikk, så Serveroppsett viser når en sikkerhetskopi sist ble gjenopprettet og hvor lang tid gjenopprettingen tok. Med `BACKUP_VERIFY=weekly` og ingen sjekk som har bestått på 30 dager, sier Serveroppsett at det ikke er bevist at sikkerhetskopiene kan gjenopprettes.

### Kopier sikkerhetskopiene bort fra serveren

En sikkerhetskopi på samme disk som databasen overlever ikke at den disken går tapt.

Sett `BACKUP_OFFSITE_DESTINATION` i `config.env`, så kopierer `npm run backup` hver sikkerhetskopi den lager dit, sjekker at kopien har sikkerhetskopiens størrelse, og sletter kopiene der som ble laget mer enn `BACKUP_KEEP_DAYS` dager før den, aldri den den nettopp laget. Den kopierer med rclone, i Docker-imaget `rclone/rclone`, så det er ingenting å installere. Står den tom, slik den leveres, blir sikkerhetskopiene bare liggende på denne serveren. `BACKUP_OFFSITE_DESTINATION` er en av:

- `s3://my-bucket/oneuptime`: en mappe i en Amazon S3-bøtte. Sett bøttens region i `BACKUP_OFFSITE_REGION` (`us-east-1` når den er tom), og en tilgangsnøkkel i `BACKUP_OFFSITE_ACCESS_KEY_ID` og `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, eller ingen av dem på en server der instansrollen kan bruke bøtta.
- Det samme i lagring som snakker S3, som MinIO, Cloudflare R2, Backblaze B2 eller Wasabi, med adressen i `BACKUP_OFFSITE_ENDPOINT`, som `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: en mappe på en server du når over SSH. Stien er fra roten på den serveren, så `sftp://backup@nas.example.com/~/oneuptime` er en mappe i hjemmemappen til `backup`, og `nas.example.com:2222` kobler til port 2222. Den logger inn med den private nøkkelen `BACKUP_OFFSITE_SSH_KEY` nevner, ellers `~/.ssh/id_ed25519`, `id_ecdsa` eller `id_rsa`, og bare til en server med nøkkel i `~/.ssh/known_hosts`: Koble til den én gang med `ssh` for å legge den der. Dette er filene til brukeren som kjører sikkerhetskopieringen; den nattlige sikkerhetskopien kjører som brukeren som kjørte `npm start`.
- `/mnt/nas/oneuptime`: en mappe på denne serveren, som en nettverksressurs montert der.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

Nøkkelen, eller SSH-kontoen, må kunne skrive, lese, liste og slette filer der. `npm run doctor` gjør hver av disse med en testfil, og sier hvilken som feilet, så en feil viser seg før nattens sikkerhetskopi. Nøklene og passfrasen vises aldri, og skrives aldri til `Backups/backup.log`. ClickHouse-eksporten som `--with-clickhouse` skriver, beskrevet nedenfor, kopieres med dumpen sin: hver av filene dens sjekkes for å være like stor der som her, og den slettes der sammen med dumpen. En innebygd ClickHouse-sikkerhetskopi til `File(...)` kopieres ikke: den blir liggende i volumet `oneuptime_clickhouse`, på denne serveren. For å ha den borte fra serveren også, skriv den til `S3(...)`, eller bruk `--with-clickhouse`.

Når en kopiering feiler, blir sikkerhetskopien liggende i mappen `Backups`, kjøringen sier hvorfor og avslutter med en feil, og Serveroppsett viser sikkerhetskopien som feilende: Den sier at den siste sikkerhetskopien ikke ble kopiert bort fra serveren. Ellers sier Serveroppsett om den siste sikkerhetskopien ble kopiert bort fra serveren, eller bare ligger på denne serveren. En ClickHouse-eksport som ikke kopieres hel, er også en feilet kopiering, og det som ble kopiert av den, slettes der. Når ClickHouse-delen er en innebygd sikkerhetskopi til `File(...)`, sier Serveroppsett at sikkerhetskopien ble kopiert bort fra serveren, unntatt ClickHouse-delen.

For også å kopiere `config.env`, med `ENCRYPTION_SECRET` som en gjenoppretting trenger, setter du `BACKUP_OFFSITE_INCLUDE_CONFIG=true` og en lang passfrase i `BACKUP_OFFSITE_PASSPHRASE`. Ved siden av hver sikkerhetskopi kopieres `config.env` kryptert med den passfrasen, som `config-<date>T<time>Z-v<version>.env.enc`. For å lese den, med OpenSSL 1.1.1 eller nyere, som spør etter passfrasen:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Oppbevar passfrasen et annet sted enn på denne serveren, for eksempel i en passordbehandler: Uten den kan kopien av `config.env` ikke leses.
:::

Bare selve serveren når PostgreSQL: Den svarer på port 5400 på `127.0.0.1`. For å ta sikkerhetskopi av den fra en annen maskin åpner du en SSH-tunnel fra den maskinen, og kobler deretter til maskinens egen port 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publiser PostgreSQL på en adresse i et privat nettverk
Hvis et verktøy på det private nettverket ditt må nå PostgreSQL uten tunnel, publiserer du den også på serverens adresse i det nettverket, på en egen port. Opprett `docker-compose.override.yml` ved siden av `docker-compose.yml`; `npm start` og `npm run update` leser den:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Bruk serverens egen private adresse i stedet for `10.0.0.5`, aldri en offentlig, og gi først PostgreSQL et eget passord (se [Bytt databasepassordet](#bytt-databasepassordet)). Kjør deretter `npm start`, så svarer PostgreSQL også på port 5401 på den adressen.
:::

ClickHouse holder telemetrien din i Docker-volumet `oneuptime_clickhouse`. Slik sikkerhetskopierer du ClickHouse sammen med PostgreSQL:

- **Små instanser**: send inn `--with-clickhouse` (`npm run backup -- --with-clickhouse`, eller sett `BACKUP_CLICKHOUSE=true` i `config.env`) for å eksportere hver ClickHouse-tabell til `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Store telemetrimengder (innebygd `BACKUP DATABASE`)**: sett `CLICKHOUSE_BACKUP_DESTINATION` i `config.env` til stedet der ClickHouse skriver sikkerhetskopien, og kjør `npm run backup -- --clickhouse-native-backup` (eller sett `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` holder den i volumet `oneuptime_clickhouse`, uten noe å sette opp; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` holder den utenfor serveren. ClickHouse skriver den komprimert, uten å sende rader gjennom skriptet.

`--with-clickhouse` lagrer hver tabell som inneholder rader, én gang, ikke tabellene og visningene oppå dem, som OneUptime lager på nytt selv. Radene skrives ukomprimert, og en kjøring avvises når mappen ikke har plass til dem. Ingen av måtene lagrer adresse- og brukerhvelvene til Sikkerhetshendelser, som bare husker i 30 dager hvem en adresse eller en bruker var.

I målet for en innebygd sikkerhetskopi blir `{BACKUP}` navnet på dumpen, så hver sikkerhetskopi får sin egen plass: ClickHouse overskriver ingen sikkerhetskopi, og et mål med `{DAY}` feiler en måned senere, når sikkerhetskopien for den dagen allerede ligger der. En `File(...)`-sikkerhetskopi trenger plass på ClickHouse-disken, og en kjøring avvises når det er for lite; den slettes sammen med dumpen sin. En i S3 blir liggende til bøttens egne livssyklusregler sletter den. Nøklene står aldri på en kommandolinje eller i det sikkerhetskopieringen skriver ut.

Når ClickHouse-delen av en kjøring feiler, avslutter kjøringen med en feil, og Serveroppsett viser sikkerhetskopien som feilende: Den sier at PostgreSQL ble sikkerhetskopiert, men at ClickHouse-sikkerhetskopien feilet.

For å gjenopprette ClickHouse sammen med PostgreSQL, kjør `npm run restore -- --with-clickhouse`. Den gjenoppretter eksporten i en ny ClickHouse-database, og setter den først deretter i stedet for OneUptimes, som den beholder som `oneuptime_old_<time>`, uten dens materialiserte visninger. Hvis et steg feiler, forblir ClickHouse-databasen som den var. Når du er fornøyd med de gjenopprettede dataene, sletter du den gamle med kommandoen gjenopprettingen skriver ut til slutt.

For å gjenopprette en innebygd sikkerhetskopi i stedet, kjør `npm run restore -- --clickhouse-native-restore`: den gjenopprettes på samme måte. Sikkerhetskopieringen skriver hvor den havnet, uten nøklene, ved siden av dumpen i `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, så en i S3 gjenopprettes med nøklene i `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` gjenoppretter den også når sikkerhetskopien ikke har noen eksport. For å gjenopprette en fra et annet sted, oppgi den: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

For å gjenopprette PostgreSQL lar du PostgreSQL kjøre og setter `DATABASE_RESTORE_*` i `config.env` (lar du `DATABASE_RESTORE_PASSWORD` være tom, brukes `DATABASE_PASSWORD` på nytt). Kjør deretter `npm run restore` (eller `bash restore.sh`): Den gjenoppretter den nyeste sikkerhetskopien i mappen `Backups`, og før den spør, viser den når sikkerhetskopien ble laget, hvor gammel den er, størrelsen og versjonen som laget den, og lister opp de fem nyeste. For å gjenopprette en annen oppgir du den: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, eller setter `DATABASE_RESTORE_FILENAME` til navnet. Sikkerhetskopier som en eldre utgivelse kalte `db-<day of the month>.backup`, gjenopprettes på samme måte. Før den spør, sjekker den også at `ENCRYPTION_SECRET` er nøkkelen sikkerhetskopien ble kryptert med, og stopper når den ikke er det: Sett `ENCRYPTION_SECRET` til verdien den hadde på installasjonen som laget sikkerhetskopien, og kjør den deretter på nytt. En sikkerhetskopi som ble laget mens `ENCRYPTION_SECRET` ble rotert, trenger begge nøklene fra den rotasjonen, slik installasjonen som laget den, hadde dem: den nye som `ENCRYPTION_SECRET` og den den erstattet, som `ENCRYPTION_SECRET_PREVIOUS`.

Gjenopprettingen stopper OneUptime selv, og starter den igjen til slutt, så la den kjøre. Før den endrer noe, lagrer den databasen slik den er til `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` hopper over dette). Den gjenoppretter sikkerhetskopien i en ny database, oppdaterer den til versjonen av OneUptime som er installert, og setter den først deretter i stedet for OneUptimes database, som den beholder som `oneuptimedb_old_<time>`. Hvis et steg feiler, sier den hvilket, og OneUptimes database forblir som den var. Når du er fornøyd med de gjenopprettede dataene, sletter du den gamle databasen med kommandoen gjenopprettingen skriver ut til slutt.

En sikkerhetskopi kan gjenopprettes på versjonen av OneUptime som laget den, eller en nyere. For å gå tilbake til en eldre versjon med en sikkerhetskopi den laget, kjører du `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: den sjekker ut den versjonen og setter sikkerhetskopien i databasens sted før den starter den, slik [Gå tilbake på Docker Compose](/docs/installation/upgrading#gå-tilbake-på-docker-compose) beskriver. `npm run rollback` går tilbake så langt som til 14.0.94: for en eldre versjon sjekker du ut taggen dens og setter `APP_TAG` til den, slik den delen sier, og gjenoppretter deretter en sikkerhetskopi den versjonen laget. Med en egen PostgreSQL (`DATABASE_RESTORE_HOST`) trenger brukeren rett til å opprette databaser (`ALTER USER <user> CREATEDB;`), og må eie OneUptimes database eller være superbruker.

> [!CAUTION]
> `restore.sh` erstatter hele databasen med sikkerhetskopien: Det som er endret siden sikkerhetskopien ble laget, forsvinner fra OneUptime. Den spør før den starter; sjekk sikkerhetskopien og databasenavnet den viser.

## Kjør bare det du trenger

Mange servere kjører OneUptime til én oppgave, for eksempel å overvåke nettsteder og publisere en statusside. En hovedadministrator kan slå av produktene ingen bruker, for alle prosjekter på serveren på én gang, under **Innstillinger > Produkter** i Admin Dashboard.

- **Forhåndsvalg** setter alle brytere med ett klikk: **Overvåking og statussider** beholder Monitorer, Hendelser, Vakt, Statussider og Planlagt vedlikehold; **Hendelseshåndtering** legger til Varsler, SLOs, Arbeidsflyter og Runbooks; **Alt** beholder alle produkter. **Velg produkter ett og ett** slår om ett enkelt produkt. Brukere, Team og Prosjektinnstillinger er alltid på.
- Et produkt som er slått av, er borte fra menyen **Produkter** i hvert prosjekt, fra Hjem og fra Søk, og **Prosjektinnstillinger > Produkter** viser det som slått av. En lenke til en av sidene til produktet sier at produktet er slått av på denne serveren, og hvem som kan slå det på.
- API-et, arbeidsflyter og appene for Slack, Microsoft Teams, Mattermost og Matrix nekter å opprette, endre eller slette produktets poster, og Spør AI utelater det. Lesing virker fortsatt, fordi produkter som forblir på, viser andres poster: en hendelse nevner monitorene sine.
- OneUptime AI starter ikke noe arbeid på produktet: ingen undersøkelse, intet utkast til etteranalyse, ingen retting, ingen koderetting og ingen innsikt. Mens Runbooks er slått av, kjører et runbook fortsatt etter sin egen tidsplan, webhook og regler, og ingenting annet starter et: verken en person, automatisk utbedring, OneUptime AI, en sikkerhetsplaybook eller en arbeidsflyt.
- Ingenting slettes, og det som allerede kjører, fortsetter å kjøre: monitorer fortsetter å sjekke, publiserte statussider forblir oppe, og telemetri fortsetter å komme, med mindre du også stopper innhentingen. Et produkt som slås på igjen, kommer tilbake slik det var.

For å angi produktene som kode setter du `SERVER_PRODUCTS` i `config.env` (Helm: `products.onThisServer`) til `everything`, `monitoring-and-status-pages`, `incident-response` eller produktene som skal forbli på, etter nøkkel, for eksempel `monitors,incidents,on-call,status-pages`. Det er en startverdi: Så snart en administrator lagrer **Innstillinger > Produkter**, gjelder det vedkommende lagret.

### Profilen Overvåking og statussider

For en server som bare overvåker nettsteder og API-er og publiserer statussider, setter du disse i `config.env` og kjører deretter `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Innstilling | Hva den gjør |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Alle prosjekter tilbyr Monitorer, Hendelser, Vakt, Statussider og Planlagt vedlikehold. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime beholder ingen av loggene, målingene, tracene eller profilene det blir sendt. SNMP-trapene sondene videresender, beholdes heller ikke som logger, men de oppretter fortsatt hendelser og varsler gjennom monitorene som holder øye med dem. Logger, Målinger, Spor, Ytelsesprofiler og Unntak vises som slått av. |
| `GLOBAL_RUNNER_REPLICAS=0` | Tjenesten `global-runner` starter ikke. Bare runbooks og koderettingene til OneUptime AI bruker den. |
| `MQTT_INGEST_ENABLED=false` | MQTT-lytterne som IoT-enheter sender til, er slått av. |

Seks tjenester kjører fortsatt: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` og `clickhouse`. ClickHouse blir, fordi monitorer lagrer resultatene og loggene sine i den. På Kubernetes setter du `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` og `globalRunner.enabled: false` i Helm-values.

**Hva den trenger.** Målt på versjon 18.3.0 med Docker Compose, hver tjeneste begrenset til de samme 4 CPU-kjernene, som på en server med 4 kjerner. Minne er det `docker stats` rapporterer, gjennomsnittet av fem målinger med 30 sekunders mellomrom:

| Tjeneste | I ro | Med 100 monitorer |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Totalt | 1 964 MiB | 2 006 MiB |

I ro er 10 minutter etter at OneUptime er klar, uten monitorer. Med 100 monitorer er 30 minutter etter at 100 Website-monitorer som sjekker hvert minutt, og en offentlig statusside som viser dem, er lagt til. Mens OneUptime starter, bruker tjenestene mer i et minutt eller to: opptil 3 639 MiB til sammen. I ro brukte ingen av dem mer enn en tidel av en CPU-kjerne.

Etter de 30 minuttene tok PostgreSQLs data 189 MiB og ClickHouses 322 MiB, nesten alt ClickHouses egne logger: monitorenes sjekker tok under 2 MiB.

Denne profilen kjører altså på en server med 4 CPU-kjerner og 6 GB minne, med plass til systemet, Docker og en oppdatering. nginx i `ingress` starter én worker per kjerne, så på en server med flere kjerner bruker den mer: omtrent 655 MiB med 32 kjerner.

Én sonde sjekker med standardinnstillingene opptil 50 monitorer samtidig: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) med 10 monitorer hver (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Den ber om flere så snart den har plass, og er derfor ikke begrenset til 50 monitorer i minuttet: målt med 252 nettsteds-, API- og portmonitorer som sjekker hvert minutt, sjekket den hver av dem hvert minutt. Målingen ovenfor beholdt disse standardinnstillingene: sonden sjekket hver av de 100 monitorene hvert minutt. En sonde som kommer på etterskudd, sier fra i OneUptime-tilstand i Admin-dashbordet: øk en av de to innstillingene i `config.env` så den sjekker flere samtidig.

## Minnegrenser

På en server der Docker har mindre enn 16 GB minne, gir `npm start` ClickHouse, Valkey og `probe-1` hver sin minnegrense og skriver den i `config.env`. OneUptimes egne tjenester kjører ikke lenger Node.js og har ingen grense å sette: `npm start` holder i stedet av en andel av minnet til hver av dem, like mye som Node.js-heapen deres hadde. Et travelt øyeblikk får da én tjeneste til å arbeide innenfor sin egen grense i stedet for å gjøre hele serveren tom for minne. Med de delte bufferne til PostgreSQL og andelene som holdes av, utgjør grensene til sammen omtrent fire femtedeler av minnet, og `npm start` viser hva den har satt.

| Innstilling | Hva den begrenser | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` og `browser-runner`, hver for seg: sonden og nettleserne i de syntetiske kjøringene | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` er 2048 MB på hver server den settes på: plass i `browser-runner` til én syntetisk kjøring på opptil 1,5 GiB, så `probe-1` gjør de syntetiske kjøringene én om gangen, og loggen til `browser-runner` sier det når den starter. Den regnes ikke med i de fire femtedelene, siden nettleseren til en kjøring, vanligvis 600 til 900 MiB, bare bruker minnet sitt mens kjøringen pågår. Så lenge `config.env` setter `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` eller `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, gir `npm start` ingen grense til `probe-1`, og sier det ved hver start: En `config.env` fra versjon 18.3.0 eller tidligere setter dem til `4` og `1610612736`, fire kjøringer samtidig på opptil 1,5 GiB hver, som 2048 MB ikke har plass til. Tøm begge for å få grensen satt.

`npm start` fyller ut en innstilling som er tom eller mangler, og beholder en verdi du har satt: En innstilling du tømmer, dimensjoneres på nytt ved neste start. Med 16 GB eller mer setter den ingen, og hver tjeneste beholder sin egen standardverdi. Den setter heller ingen med overlegget for lav RAM, som begrenser hver container selv. En installasjon fra før disse innstillingene har `VALKEY_MAX_MEMORY=2gb` i `config.env`, som `npm start` beholder: Når den sier at grensene til sammen utgjør for mye av minnet, tømmer du den innstillingen.

`npm start` skriver også minnet den dimensjonerte grensene for, inn i `config.env`, som `ONEUPTIME_MEMORY_SIZED_FOR`. Når Dockers minne endres med mer enn 5 %, som når du endrer størrelsen på serveren, dimensjonerer den på nytt hver grense som fortsatt har verdien den skrev. Med 16 GB eller mer, og uten skalerings-overlegget, tømmer den dem, så hver tjeneste tar sin egen standard igjen. Den skriver ut hver grense den endret. En grense du har endret, blir stående slik du satte den; når den er mindre enn halvparten av det `npm start` ville gitt den, sier `npm start` fra ved hver start.

ClickHouse avviser en spørring som ville tatt den over grensen, og en full Valkey avviser skrivinger, som avsenderne av telemetri prøver på nytt. En `config.env` fra før 19.0.0 kan fortsatt inneholde Node.js-heapene som `npm start` skrev, som `APP_NODE_MAX_HEAP_MB`: `npm start` tømmer hver av dem som fortsatt har verdien den skrev, siden ingenting leser dem lenger, og serveren nevner en du har satt selv.

Med skalerings-overlegget dimensjonerer `npm start` grensene på alle servere, også med 16 GB eller mer, og holder av en andel til hver replika av overleggets tjenester `worker`, `critical-worker` og `telemetry-writer`. Valkey i overlegget tar `SCALE_VALKEY_MAX_MEMORY`, 4 GB når den er tom, i stedet for `VALKEY_MAX_MEMORY`, og PostgreSQL 1 GB delte buffere. Overlegget starter bare den Valkey-tjenesten når `COMPOSE_PROFILES` nevner en profil, uansett hvilken: med bare overlegget regner `npm start` ikke med noen og lar ClickHouse få de 4 GB. Dermed er tjenestenes andeler mindre, og ClickHouse tar det som er igjen av 85 % av minnet. Ingen tjeneste får holdt av mer enn 8096 MB.

| Innstilling | Hva den begrenser | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | Resten av 85 % | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` og `browser-runner`, hver for seg: sonden og nettleserne i de syntetiske kjøringene | 1/8 | 2048 MB |

På en server med 16 GB, der hvert lag kjører sine to replikaer, utgjør grensene 85 % av minnet. `probe-1` kjører én syntetisk sjekk om gangen på en server med 16 GB, to samtidig på 32 GB og fire på 64 GB. Når `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` eller `TELEMETRY_WRITER_REPLICAS` kjører flere replikaer og tar grensene forbi ni tideler av minnet, nevner `npm start` innstillingen du bør senke. Ta ut overlegget på en server med 16 GB eller mer, så tømmer `npm start` grensene den skrev.

## Profiler for lav RAM og skalering

To Compose-overleggsfiler følger med `docker-compose.yml` for å tilpasse OneUptime til begrensede verter eller flerkjerners servere uten å redigere grunnfilen.

### Overlegg for lav RAM (servere med 4–8 GB)

Legg på `docker-compose.low-ram.yml` for å begrense beholderminne, justere PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), begrense Valkey (`VALKEY_MAX_MEMORY=256mb`) og ClickHouse-merke hurtigbuffere (`64 MiB` / `32 MiB`), slå av telemetrimottak og hoppe over `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

Overlegget holder `ingress` på 512 MiB og nginx i den på to workers i stedet for én per kjerne, så den trenger ikke mer minne på en server med flere kjerner. For et annet antall setter du `NGINX_WORKER_PROCESSES` i `config.env` og kjører kommandoen ovenfor igjen: hver worker bruker omtrent 7 MiB, og med fire brukte `ingress` 359 MiB på versjon 18.3.0.

`npm start`, `npm run update` og de andre npm-skriptene legger til overlegget så lenge `config.env` nevner det, med en `docker-compose.override.yml` etter det når du har en. `SERVER_PRODUCTS=monitoring-and-status-pages` gir hvert prosjekt produktene overlegget er dimensjonert for: overvåking, statussider, hendelser og vakt. Inntak av telemetri forblir av med overlegget, uansett hva `SERVER_PRODUCTS` sier.

Der Docker har mindre enn 8 GB, spør installasjonsprogrammet om denne profilen skal kjøres, og det gjør også `npm start` i en terminal: Svaret havner i `config.env`, og `ONEUPTIME_COMPOSE_OVERLAY=none` beholder et nei, så ingen av dem spør igjen. For å kjøre hele stakken setter du `ONEUPTIME_COMPOSE_OVERLAY=none`, og `SERVER_PRODUCTS` til produktene du vil ha, og kjører deretter `npm start`. En `config.env` som nevner overlegget i `COMPOSE_FILE`, slik denne veiledningen pleide å si, virker fortsatt.

### Skalerings-overlegg og valgfrie profiler (servere med 16+ GB)

Legg på `docker-compose.scale.yml` for å øke minnegrensene for PostgreSQL, ClickHouse og Valkey og valgfritt skille ut dedikerte `worker`-, `critical-worker`-, `telemetry-writer`- og `pgbouncer`-lag med Docker Compose-profiler:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Sett disse i `config.env`, og behold bare profilene du bruker og innstillingene deres fra tabellen nedenfor, og kjør deretter `npm start`. `npm start` og `npm run update` kjører Compose med `config.env`, så begge beholder overlegget og profilene. `COMPOSE_PROFILES` lister opp hver profil du bruker: med den medfølgende ClamAV, `COMPOSE_PROFILES=clamav,worker`. De beholder også en `docker-compose.override.yml`: Compose leser den av seg selv bare så lenge `COMPOSE_FILE` ikke er satt, så de legger den til etter filene `COMPOSE_FILE` nevner.

| Profil | Hva den legger til | Tilsvarende innstillinger i `config.env` |
| --- | --- | --- |
| `worker` | Arbeidere som kjører bakgrunnsjobbene i stedet for `app` (`WORKER_REPLICAS`, standard `2`). | Sett `DISABLE_QUEUE_WORKERS=true` slik at `app` bare betjener API/UI/mottak. |
| `critical-worker` | Workere som alene tar vaktvarsling og eskaleringer, sondenes resultater, telemetrimonitorenes evalueringer og oppfølgingen av nye hendelser, slik at en flom av telemetri ikke kan bremse dem (`CRITICAL_WORKER_REPLICAS`, standard `2`). | Sett `WORKER_QUEUES=-critical` slik at `app` og `worker` overlater de køene til dem. |
| `telemetry-writer` | ClickHouse fan-in-skrivelag med fast størrelse (`TELEMETRY_WRITER_REPLICAS`, standard `2`). | Sett `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-transaksjonstilkoblingspool på intern port `6432`. | Sett `DATABASE_HOST=pgbouncer` og `DATABASE_PORT=6432`. |

`npm start` stopper før den starter noe så lenge `config.env` gir arbeid til et lag som ikke ville kjøre, og sier hva du skal legge til: `DISABLE_QUEUE_WORKERS=true` uten noen `worker`-tjeneste ville overlate køene til ingen, så ingen varsler ville bli sendt og ingen planlagte jobber kjørt, og `WORKER_QUEUES=-critical` uten noen `critical-worker`-tjeneste ville overlate vaktvarslingen til ingen. Når et lag kjører på en annen server, som workere som henter jobbene sine fra denne serverens PostgreSQL, nevner du det i `config.env`, som i `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker`-containerne starter bare køarbeiderne (`APP_ROLE=worker`), og `telemetry-writer`-containerne bare telemetri-endepunktene (`APP_ROLE=telemetry-writer`): ingen av dem betjener API-et, brukergrensesnittet eller dokumentasjonen, eller lytter etter OTLP over gRPC eller MQTT. Skal en av dem også starte API-et, brukergrensesnittet og dokumentasjonen, setter du `WORKER_APP_ROLE=all` eller `TELEMETRY_WRITER_APP_ROLE=all` i `config.env`. `critical-worker`-containerne starter bare workerne til de kritiske køene (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), uansett hva `WORKER_QUEUES` i `config.env` gir de andre.

Med overlegget dimensjonerer `npm start` minnegrensene etter serveren og holder av en andel av minnet til hver `worker`, `critical-worker` og `telemetry-writer`, slik avsnittet om minnegrenser ovenfor sier.

Du kan også finjustere grensene for datalagrene direkte i `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` og Valkeys minne: Under dette overlegget er det `SCALE_VALKEY_MAX_MEMORY` (`4gb` når den er tom), ikke `VALKEY_MAX_MEMORY`.

Med profilen `pgbouncer` ser PostgreSQL bare tilkoblingene PgBouncers pool åpner: høyst `PGBOUNCER_DEFAULT_POOL_SIZE` (200 som standard), begrenset av `PGBOUNCER_MAX_DB_CONNECTIONS`. Når alle er i bruk, venter spørringer i PgBouncer og avvises etter `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 sekunder). **Tilstand > Kapasitet** leser PgBouncers pool: Så snart en spørring har ventet ett sekund i den, eller spørringer venter ved to avlesninger med ett sekunds mellomrom, er **PostgreSQL-tilkoblinger** nær grensen sin, og hovedadministratorene får en e-post. En pool som er full uten at noe venter, er frisk. Øk `PGBOUNCER_DEFAULT_POOL_SIZE` i `config.env`, innenfor `PGBOUNCER_MAX_DB_CONNECTIONS` (450 som standard) og `POSTGRES_MAX_CONNECTIONS` (500 som standard), og øk også dem når det trengs mer, og kjør `npm start`. Eller gi PostgreSQL mer CPU, så hver spørring holder tilkoblingen sin kortere. I tillegg til poolens tilkoblinger har PostgreSQL én for hver server som kjører bakgrunnsjobber: På den får serveren høre om nye jobber.

For å beholde overlegget og profilene gjennom `npm start` og `npm run update` setter du dem i `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, og `COMPOSE_PROFILES` med profilene du kjører, som `worker,pgbouncer`. `config.example.env` viser alle innstillingene overlegget leser.

For å vite om en server trenger overlegget, åpner du **Admin Dashboard → OneUptime-tilstand → Kapasitet**. **Kapasitetsplan** sier om noe på serveren er knapt: En grense er nesten nådd, eller telemetri blir avvist. Når noe er det, skriver den ut linjene i `config.env` som kjører nivåene til `medium`-profilen, slått sammen med filene og profilene `config.env` allerede nevner, og deretter `npm start`.

## Legg OneUptimes data på en egen disk

PostgreSQL, ClickHouse, Valkey og ClamAV lagrer dataene sine i Docker-volumer, under Dockers datamappe: `/var/lib/docker` med mindre du har flyttet den. På de fleste skyservere ligger den på den lille systemdisken, selv når en større disk er koblet til for data, så OneUptime fyller systemdisken og lar den større stå tom. `npm start` advarer når Dockers datamappe ligger på en disk under 100 GB mens en større er montert, og `npm start` og `npm run doctor` advarer når mindre enn en femtedel av disken er ledig. For å se hvor Docker lagrer dataene sine, og hvor mye plass den disken har:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Disse trinnene flytter Dockers datamappe, og OneUptimes data med den, til en disk montert på `/data`: Sett din disks monteringspunkt i stedet. OneUptime er nede fra første trinn til den starter igjen, og kopieringen tar lengre tid jo mer data det er. Hvis Docker bruker containerds image-lager, blir imagene liggende i `/var/lib/containerd`, på systemdisken: OneUptimes data flyttes likevel. På en ny server er det ingenting å kopiere: Før første `npm start` setter du `data-root` slik det tredje trinnet sier, og kjører deretter `sudo systemctl restart docker`.

:::steps
### Stopp OneUptime og Docker

I mappen `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Kopier Dockers data til disken

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` beholder hver fils eier og tillatelser: Installer det først hvis serveren mangler det. Den gamle datamappen blir liggende, med nytt navn, til OneUptime kjører fra den nye.

### Pek Docker mot den

Sett `data-root` i `/etc/docker/daemon.json`. Hvis filen ikke finnes, oppretter du den med dette:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Hvis den finnes, legger du til `data-root`-linjen innenfor klammeparentesene, med et komma mellom den og linjen før.

### Start Docker og OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Den andre kommandoen skriver ut `/data/docker`. Hvis Docker eller OneUptime ikke starter, setter du alt tilbake slik det var: Kjør `sudo systemctl stop docker docker.socket`, ta `data-root`-linjen ut av `/etc/docker/daemon.json`, kjør `sudo mv /var/lib/docker.old /var/lib/docker` og `sudo systemctl start docker`, og deretter `npm start`.

### Slett den gamle kopien

Når OneUptime viser monitorene, hendelsene og telemetrien din som før:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Utvid disken

Når disken Docker lagrer dataene sine på, blir full, kan en skyserver utvide den på stedet mens OneUptime kjører. Gjør disken større i leverandørens konsoll, og utvid deretter partisjonen og filsystemet på serveren. For å se hvilke de er:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For et ext4-filsystem på partisjon 1 av `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS utvider du i stedet filsystemet med `sudo xfs_growfs` og monteringspunktet, som `sudo xfs_growfs /`. En disk uten partisjoner trenger bare at filsystemet utvides. Med LVM utvider du partisjonen, deretter det fysiske volumet og det logiske volumet med filsystemet, som `sudo pvresize /dev/sda2` og `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` følger med pakken `cloud-guest-utils` (`cloud-utils-growpart` på RHEL-baserte systemer).

## Kjør daglige operasjoner

`./oneuptime`, i mappen OneUptime er installert i, kjører de daglige operasjonene i en Docker Compose-installasjon. Hver av dem virker bare på Compose-prosjektet til denne installasjonen: Ingen kommando stopper eller fjerner containerne, imagene eller volumene til noe annet på serveren.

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

`logs`, `ps`, `stop` og `restart` trenger bare Docker, så de fungerer på en server uten Node.js eller npm. De andre kommandoene kjører de samme skriptene som `npm start`, `npm run update` og resten, med Node.js og uten npm, unntatt `upgrade`, som trenger npm slik `npm run upgrade` gjør. npm-skriptene fungerer fortsatt. Gi `npm run logs` tjenesten etter `--`, som i `npm run logs -- app`: npm advarer om at `--services=app` vil slutte å virke. Når `./oneuptime doctor` kjører doctor, nevner rettingene dens `./oneuptime`-kommandoer.

### Endre adressen, HTTPS eller produktene

Installasjonsprogrammet spør etter adressen folk åpner OneUptime på, hvordan de kobler til over HTTPS og hvilke produkter den kjører, men bare på en ny server. `./oneuptime configure` stiller de samme spørsmålene på en installasjon du allerede har. Hvert spørsmål viser den gjeldende verdien fra `config.env`, som du beholder ved å trykke Enter. Den endrer bare innstillingene du endret, og starter deretter OneUptime med dem. Docker Compose oppretter bare på nytt containerne der innstillingene er endret.

```bash
./oneuptime configure
```

For å gi svarene uten å bli spurt, som i et skript:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` tar `http`, `letsencrypt` eller `proxy` (din egen reverse proxy). `--products` tar `everything`, `monitoring-and-status-pages` eller `incident-response`. Legg til `--no-restart` for å endre `config.env` uten å starte OneUptime.

For å lese eller endre én innstilling, og deretter starte OneUptime med den:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` sier hvilke tjenester som leser innstillingen, og som `./oneuptime start` oppretter på nytt med den. Den avviser et navn som ingen del av OneUptime leser, og nevner innstillingen du sannsynligvis mente.

### Start OneUptime når serveren starter

```bash
./oneuptime enable-boot
```

Dette får systemd til å starte Docker når serveren starter. Docker starter deretter OneUptimes containere igjen.

## Oppdater OneUptime

Ta sikkerhetskopi først, og kjør deretter:

```bash
git checkout release
npm run update
```

`npm run update` legger til nye innstillinger fra `config.example.env` i `config.env` (dine egne verdier blir værende), henter de nye imagene og starter den nye utgivelsen. Som `npm start` avslutter det med **OneUptime is up!**

De nye innstillingene havner på slutten av `config.env`, under en linje som nevner utgivelsen, hver med kommentaren fra `config.example.env` som forklarer den, og `npm run update` skriver ut navnene deres. En innstilling som ingen utgivelse leser lenger, blir stående der den er: `npm run update` nevner den, så du kan slette linjen.

Utgivelsen som kjører, fortsetter å svare mens den nye starter. Først kjører den nye utgivelsens databasemigreringer, i en egen container. De fleste tar sekunder. En som bygger en indeks på en stor tabell, eller venter på en lås, kan ta mange minutter. La den bli ferdig: Stopper du den, rulles migreringen tilbake, og neste `npm start` kjører den på nytt. Deretter starter den nye appen ved siden av den gamle, og tar over når den er klar. Underveis svarer ikke OneUptime i omtrent to sekunder, mens Docker bytter ut `ingress`. Hvis den nye appen ikke blir klar, fortsetter den gamle å svare, og `npm run update` stopper og sier hvorfor, med de siste linjene i loggen dens.

Docker gir den gamle appen ett minutt til å stoppe. Appen bruker det til å gjøre ferdig bakgrunnsjobbene den kjører, og til å lagre dataene den holder. En jobb som fortsatt kjører mot slutten av det minuttet, blir stoppet, og køen starter den igjen etter noen minutter.

Den andre appen trenger 512 MB ledig minne i omtrent ett minutt. Er det mindre ledig, sier `npm start` det, den gamle appen stopper først, og OneUptime svarer ikke før den nye er klar. Migreringene kjører da når den nye appen starter, og Docker gir den 20 minutter. Hvis de tar lenger tid, stopper `npm run update` med `dependency failed to start`, og `npm run doctor` nevner migreringen som fortsatt kjører. Når den er ferdig, kjører du `npm start` for å starte resten.

Før den henter, sjekker `npm run update` at disken der Docker lagrer imagene sine, har plass til de nye: omtrent like mye som OneUptime-imagene som kjører nå, tar, og 2 GB til databasene i tillegg. Er det mindre, stopper den før den endrer noe, og sier hvor mye du må frigjøre; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` oppdaterer likevel. Når den nye releasen kjører, fjerner den imagene fra tidligere releaser som ingen container bruker, så de ikke fyller disken oppdatering etter oppdatering. Den fjerner bare OneUptimes images som ikke lenger har en tag, og dem denne installasjonen har kjørt, aldri et image som en container bruker, og aldri et volum. Et image med en tag blir værende så lenge en annen installasjon på serveren fortsatt kan trenge det, som en stoppet staging-kopi: det blir nevnt, med den `docker image rm` som fjerner det når ingenting lenger trenger det. For å beholde dem kjører du `npm run update -- --keep-old-images` eller setter `ONEUPTIME_KEEP_OLD_IMAGES=true` i `config.env`. `npm run cleanup` fjerner dem når du kjører den.

`npm run update` sjekker også hva hentingen trenger før den endrer noe, slik `npm start` gjør: Den advarer når denne serveren går gjennom en proxy og Docker-daemonen ikke har noen, og stopper ved en `IMAGE_REGISTRY` som Docker Compose avviser. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` hopper over disse sjekkene. Når hentingen feiler, sier Docker hvorfor, og `npm run update` sier hvor det etterlater deg: Releasen som kjørte, kjører fortsatt, og filene i denne mappen og `config.env` hører nå til den nye releasen. Når Docker kan hente, kjører du `npm run update` på nytt.

Før den endrer noe, spør `npm run update` om den skal kjøre `npm run backup`. Med sikkerhetskopiene i Enterprise Edition satt opp og planlagte sikkerhetskopier slått på får den i stedet appen som kjører, til å ta en sikkerhetskopi av PostgreSQL når den nye utgivelsen har databasemigreringer å kjøre, og venter på den sikkerhetskopien: Når den feiler, stopper oppdateringen med feilen og endrer ingenting. Med `npm run backup` planlagt hver natt og ingen ved terminalen til å svare, som i en cron-jobb, kjører den `npm run backup` først, med mindre den nye utgivelsen ikke har noen migrering å kjøre. `ONEUPTIME_SKIP_BACKUP=true npm run update` tar ingen sikkerhetskopi i det hele tatt, og `SKIP_PRE_UPGRADE_BACKUP=true npm run update` ingen av Enterprise Editions.

`npm run upgrade` gjør alt dette, og mer: Den stopper før den endrer noe når `npm run doctor` finner noe som må rettes, og sier etterpå hva som kom og hva som forsvant. Se [Oppgrader med én kommando](/docs/installation/upgrading#oppgrader-med-én-kommando).

Å gå over til en ny hovedversjon (fra 13 til 14, for eksempel) kan kreve mer: Les [Oppgradering av OneUptime](/docs/installation/upgrading) før du begynner.

`APP_TAG=release` i `config.env` henter alltid den nyeste releasen av Community Edition. For å bli på én versjon setter du `APP_TAG` til nummeret, for eksempel `14.0.22`. For Enterprise Edition er taggene `enterprise-release` og `enterprise-14.0.22`.

For heller å følge den stabile kanalen setter du `APP_TAG=stable` (`enterprise-stable` for Enterprise Edition) og kjører `npm run update`: Denne mappen følger da grenen `stable`, som inneholder den nyeste utgivelsen som har vært ute i en uke uten en rettelsesutgivelse. [Utgivelseskanaler](/docs/installation/upgrading#utgivelseskanaler) sier mer.

For å gå over til én utgivelse og bli der kjører du `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: Den sjekker ut filene til den utgivelsen og setter `APP_TAG` til den, så utgivelsens images kjører med dens egne filer. `npm run update` stopper før den endrer noe når oppdateringen ville hoppe over en hovedversjon, og skriver ut denne kommandoen for hver hovedversjon etter tur.

På en server uten internettilgang tar `npm run update` utgivelsen fra en pakke som `air-gap.sh` lagret på en maskin som når GitHub og Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` sjekker den, laster inn imagene i den og flytter filene over til den, uten `docker compose pull`. Når `npm run update` ikke når GitHub og ikke har noen pakke, sier den fra og endrer ingenting. `IMAGE_REGISTRY` i `config.env` henter alle imagene fra ditt eget register i stedet for fra Docker Hub. Se [Docker Compose uten internettilgang](/docs/installation/air-gapped#docker-compose).

En innstilling som fortsatt har en standardverdi som en senere utgivelse endret med vilje, er ingen verdi du har valgt: `npm run update` setter den nye standardverdien, eller sier hva som er endret der den nye standardverdien endrer hva OneUptime gjør, slik [Innstillinger der standardverdien er endret](/docs/installation/upgrading#innstillinger-der-standardverdien-er-endret) viser. `ONEUPTIME_KEEP_OLD_DEFAULTS` i `config.env` beholder innstillingene den nevner.

Før den tar sikkerhetskopi av noe eller henter et image, viser `npm run update` endringene som ikke er bakoverkompatible mellom utgivelsen som kjører og den den går over til, med tittelen notatene til hver utgivelse gir dem, og i en terminal spør den om den skal fortsette, slik [Endringer som ikke er bakoverkompatible mellom utgivelser](/docs/installation/upgrading#endringer-som-ikke-er-bakoverkompatible-mellom-utgivelser) sier.

### Flytt PostgreSQL til en nyere hovedversjon

En ny installasjon kjører PostgreSQL 17: `npm start` setter `POSTGRES_VERSION=17` i `config.env` før PostgreSQL starter første gang. En installasjon der `config.env` ikke har `POSTGRES_VERSION`, som alle installasjoner laget før det, kjører PostgreSQL 15, som når slutten av levetiden 11. november 2027: OneUptime-tilstand advarer fra seks måneder før den dagen. PostgreSQL starter ikke på data som en annen hovedversjon har laget, så et nytt image er ikke nok: Dataene flyttes med en dump og en gjenoppretting, som `npm run upgrade-postgres` gjør. Ta sikkerhetskopi først, og kjør den deretter i mappen `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Den stopper OneUptime, dumper databasen med PostgreSQL 15 til mappen for sikkerhetskopier, starter PostgreSQL 17 på et nytt volum, `oneuptime_postgres-17`, gjenoppretter dumpen i det og teller radene i hver tabell på begge sider. Når de stemmer, setter den `POSTGRES_VERSION=17` og `POSTGRES_VOLUME=postgres-17` i `config.env` og starter OneUptime på PostgreSQL 17. Når et steg feiler, fjerner den det nye volumet og starter OneUptime igjen på PostgreSQL 15 og volumet `oneuptime_postgres`, som inneholder dataene dine slik de gjorde.

- OneUptime er nede mens den kjører, så lenge dumpen og gjenopprettingen tar.
- Disken trenger plass til dumpen og til en ekstra kopi av databasen.
- På en server uten vei til Docker Hub laster du først imaget `postgres:17` med `docker load`.
- Med en egen PostgreSQL (`DATABASE_HOST`) endrer den ingenting: Oppgrader din slik leverandøren beskriver.
- Den frittstående hurtigstarten har ingen `npm run upgrade-postgres`: `compose.quickstart.yml` kjører PostgreSQL 15.

Volumet `oneuptime_postgres` og dumpen blir liggende. Når OneUptime virker på PostgreSQL 17, fjerner du volumet med `docker volume rm oneuptime_postgres`. Etter flyttingen stopper et forsøk på å gå tilbake til en utgivelse fra før `POSTGRES_VERSION`, med `npm run rollback` eller `ONEUPTIME_UPDATE_TO`, uten at noe er endret: Den utgivelsen ville startet PostgreSQL 15 på det gamle volumet, uten det som er skrevet siden.

## Avinstaller OneUptime

Stopp OneUptime og fjern containerne og nettverket:

```bash
npm run down
```

Dataene dine blir værende i volumene `oneuptime_postgres` og `oneuptime_clickhouse`, og mappen `oneuptime` beholder `config.env` og sikkerhetskopiene dine. For å slette dataene også:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Slett deretter mappen `oneuptime`.

> [!CAUTION]
> `--volumes` sletter hver monitor, hendelse, bruker og all telemetri for godt. Ta sikkerhetskopi først hvis du kan få bruk for noe av det.

Etter `npm run upgrade-postgres` ligger dataene til PostgreSQL i volumet `oneuptime_postgres-17`, og `oneuptime_postgres` beholder dataene fra før flyttingen til du fjerner det.

## Drift av den frittstående hurtigstarten

Disse trinnene gjelder den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs). Kjør dem i mappen som inneholder `compose.quickstart.yml`. For å stoppe den kjører du `docker compose -f compose.quickstart.yml down`: dataene blir værende i volumene, med mindre du legger til `--volumes`, som sletter dem for godt.

### Oppdater hurtigstarten

Ta sikkerhetskopi først. Last deretter ned begge filene på nytt til den samme mappen, der `.env` blir værende, hent de nye imagene og start dem:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Last ned filen hver gang: den har innstillingene til hver utgivelse og standardverdiene deres, som de nye imagene trenger. Før du går over til en ny hovedversjon, les [Oppgradering](/docs/installation/upgrading).

Den nye filen tar også med hver standardverdi som er endret, for hver innstilling `.env` utelater, uten advarslene `npm run update` gir først: [Innstillinger der standardverdien er endret](/docs/installation/upgrading#innstillinger-der-standardverdien-er-endret) viser dem. Hvis `.env` peker hurtigstarten mot din egen PostgreSQL over TLS, sjekker OneUptime sertifikatet til databasen fra og med utgivelsen etter 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` er `true`), og kobler ikke til når sertifikatet ikke godkjennes. Før du oppdaterer, legger du CA-en som signerte det, i `DATABASE_SSL_CA` i `.env` med mindre en offentlig CA gjorde det, eller setter `DATABASE_SSL_REJECT_UNAUTHORIZED=false` der for å koble til uten å sjekke det, som før.

Den nye utgivelsens databasemigreringer kjører når appen starter: `up -d` venter opptil 20 minutter på dem, og starter `ingress`, `probe-1` og `global-runner` når appen er klar. Hvis den stopper med `dependency failed to start` mens `docker compose -f compose.quickstart.yml logs app` fortsatt sier `Still applying`, lar du migreringen bli ferdig, og kjører deretter `docker compose -f compose.quickstart.yml up -d` på nytt.

Til og med 18.7 kjørte hurtigstarten en Valkey, som holdt på jobber i kø og godkjenningene i arbeidsflyter som ingen hadde svart på ennå. Den nye utgivelsen trenger ingen. Når du oppdaterer derfra, overtar den selv det den gamle Valkey fortsatt holder på, og `up -d` lar den containeren kjøre videre for det. Fjern containeren en time senere:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Vil du likevel kjøre en Valkey med hurtigstarten, setter du `COMPOSE_PROFILES=ha` og `VALKEY_HOST=valkey` i `.env`, eller `COMPOSE_PROFILES=clamav,ha` hvis du også kjører ClamAV. Den lagrer ingenting på disk, så når den starter på nytt, begynner tellerne for hastighetsgrensene forfra. Sett også `VALKEY_APPEND_ONLY=yes` der for å beholde dem i `valkey`-volumet. Den medfølgende ClamAV starter bare når `.env` har `COMPOSE_PROFILES=clamav`, og OneUptime skanner opplastinger med den når `CLAMAV_HOST=clamav` også står der.

Den nye filen monterer også mappen `certs` ved siden av seg i ingressen, og filen `TRUSTED_CA_CERTIFICATES_FILE` peker på, i appen, ingressen, sonden, den globale Runneren og doctor, slik den fulle installasjonen gjør: Ditt eget sertifikat og din egen sertifikatutsteder virker fra `.env`. Docker lager mappen `certs`, tom, når den ikke finnes. Hvis `.env` allerede setter `TRUSTED_CA_CERTIFICATES_FILE`, som ikke nådde noen container før, legger du filen på plass før du oppdaterer: Så lenge den ikke finnes, stopper `up -d` med Dockers `bind source path does not exist` før den erstatter noen container.

### Ta sikkerhetskopi av hurtigstarten

PostgreSQL inneholder alt du konfigurerer. Hurtigstarten oppbevarer nøklene til det i volumene `server-secrets` og `agent-secrets`: `ENCRYPTION_SECRET`, som krypterer passordene OneUptime lagrer, for eksempel SMTP-serverens, databasepassordet og sondens nøkkel. Ta sikkerhetskopi av databasen og nøklene sammen, med `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Alle som har `oneuptime-secrets.tar`, kan lese det dumpen inneholder: oppbevar begge utenfor serveren, der bare du kan lese dem. Telemetrien i ClickHouse er ikke med. Ta sikkerhetskopi hver dag, for eksempel med cron, og bekreft deretter **Denne serveren sikkerhetskopieres** under Serveroppsett i Admin Dashboard.

### Gjenopprett hurtigstarten

Gjenopprett til en hurtigstart som aldri har startet: i en mappe på en annen server, eller i en mappe med et annet navn på denne, siden Docker Compose gir volumene navn etter mappen. Legg de to filene der som i [Frittstående hurtigstart](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs), sammen med `.env`, `oneuptime.dump` og `oneuptime-secrets.tar`, og kjør deretter:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Nøklene kommer tilbake før PostgreSQL opprettes, så den opprettes med det gamle databasepassordet, og OneUptime leser det den gamle serveren krypterte, SMTP-passordet ditt også. En sikkerhetskopi kan gjenopprettes på versjonen av OneUptime som laget den, eller en nyere. For å gjenopprette til en hurtigstart som allerede har startet, sletter du først dataene med `docker compose -f compose.quickstart.yml down --volumes`.

## Sjekk installasjonen din

Når noe ikke virker, kjør doctor i mappen `oneuptime`:

```bash
npm run doctor
```

Den lister opp hva som er galt, det alvorligste først, hver linje med den nøyaktige løsningen, og slutter med **Everything looks right.** eller antallet ting som må rettes. Den sjekker hver container og viser de siste linjene av loggen for dem som ikke kjører, `config.env`, at `HOST` når denne serveren, og at en proxy foran den sender vertsnavnet og `X-Forwarded-Proto` videre, sertifikatet når `PROVISION_SSL` er slått på, og ledig diskplass. Den spør også OneUptime hva den ser av seg selv: PostgreSQL, ClickHouse og Valkey, migreringene, køene, telemetri den tok imot og så mistet og tidene den ikke tok imot noe det siste døgnet, telemetri den avviser nå fordi bufferen på disken eller minnet til Valkey nesten er fullt, om klokkene til PostgreSQL, ClickHouse og Valkey stemmer med dens egen, versjonen og serverens oppsettstrinn, som e-post og sonder. En sjekk fra OneUptime som ikke kunne kjøre, telles aldri som bestått: En der selve avlesningen feilet, som en spørring som gikk ut på tid, merkes med ! og årsaken, og så lenge noen ikke kunne kjøre, avslutter doctor med hvor mange av serverens sjekker som ikke fant noe, og hvor mange som ikke kunne kjøre, aldri **Everything looks right.** Hver av disse sjekkene får noen sekunder, så OneUptime svarer innen de 10 doctor venter: En database som tar imot tilkoblinger, men ikke svarer i tide, merkes med ✗ som for treg, og en sjekk som gikk ut på tid, merkes med ! som en som ikke kunne kjøre. Når OneUptime ikke svarer doctor i det hele tatt, som når en database henger, merkes også det med ✗, med kommandoen som viser appens logg. Linjer merket med • er greie å vite, men ingen feil, og telles ikke med: hvilke produkter som er slått av på denne serveren, og hvor det ble valgt, og sjekkene som ikke kunne kjøre fordi en database de trenger, ikke svarer. Et navn i `SERVER_PRODUCTS` som OneUptime ikke kjenner, merkes med ! som verdt en titt. `npm start` slutter med de samme sjekkene og nevner bare det som trenger oppmerksomhet. Doctor advarer også når Docker ikke starter ved oppstart, så OneUptime ikke ville komme tilbake etter en omstart, og merker med • en server der den ikke kan avgjøre det.

Når en start feiler, fordi Docker Compose ikke kunne starte en container eller OneUptime ikke svarte i tide, kjører `npm start` doctor før den stopper: Det siste på skjermen er hva som er galt, med løsningen. Den avslutter fortsatt med en feil, så et skript som kjører `npm start`, også stopper. `npm run update` avslutter med `npm start`, så det samme gjelder for en oppdatering.

Når OneUptime ikke er klar, spør doctor appen hva den ser av seg selv fra innsiden av containeren sin, så svaret ikke avhenger av ingressen. Når appen ikke kjører, sjekker den i stedet hver database fra dens egen container: om PostgreSQL godtar `DATABASE_PASSWORD` i `config.env`, og hvis ikke hvorfor, om Valkey svarer og hvor full den er, og om ClickHouse svarer.

Ledig diskplass sjekkes der Docker lagrer imagene sine og, fra innsiden av containeren til hver database, på disken volumet ligger på, så et volum på en annen disk og den virtuelle maskinen til Docker Desktop også sjekkes. Når en disk er nesten full, er løsningen `npm run cleanup`, som fjerner imagene fra tidligere OneUptime-utgivelser som ingen container bruker, og aldri et volum.

En tjeneste som kjører nå, kan ha stoppet og startet igjen i løpet av natten. Når en container har startet på nytt de siste 24 timene, sier doctor hvor mange ganger, når den sist startet og hvordan den siste kjøringen endte, med linjene den skrev ut i minuttet før. Når den ble drept fordi den gikk tom for minne, nevner den innstillingen i `config.env` som dimensjonerer minnet dens. En tjeneste som bruker mer enn 90 % av minnegrensen til containeren sin, er også verdt en titt, før den blir drept.

OneUptimes egne tjenester – appen, sondene, runneren og ingressen – bør alle kjøre én utgivelse. Når de ikke gjør det, som en sonde som er blitt liggende på imaget fra før `npm run pull`, eller en `docker-compose.override.yml` som gir én tjeneste et eget image, viser doctor imaget, utgivelsen og image-ID-en hver av dem kjører, og sier om `npm start` retter det. Den sier også fra når Docker Compose ville startet en av dem på et annet image enn det den kjører: et som er hentet siden den startet, eller en annen `APP_TAG` i `config.env`.

For også å se de siste feilene fra hver tjeneste, hver med tjenestens navn:

```bash
npm run doctor -- --logs
```

Den viser feilene fra den siste timen, hver med tidspunktet. For å lese lenger tilbake legger du til hvor langt, som `--since 6h` eller `--since 2d`, eller en dato, som `--since 2026-12-01`. En feilmelding i OneUptime som oppgir en referanse, nevner kommandoen som finner den, med referansen fylt inn. Den skriver ut hver linje som nevner referansen, med linjene tjenesten logget like før og etter, fra de siste 24 timene med mindre `--since` sier noe annet:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

For å la doctor gjøre de rettelsene den trygt kan, kjører du den med `--fix`:

```bash
npm run doctor -- --fix
```

Den retter først `config.env` slik `npm start` ville gjort: En nøkkel eller et datalagerpassord som fortsatt har plassholderen fra `config.example.env`, får en egen tilfeldig verdi. Den beholder den gamle filen som `config.env.bak-<date>-<time>` og skriver den nye filen helt eller ikke i det hele tatt, så en full disk aldri etterlater den halvskrevet. Etter sjekkene nevner den hver annen rettelse den kan gjøre, med kommandoen, og gjør den bare når du svarer ja:

- start en tjeneste som har stoppet, eller som ikke har noen container;
- opprett på nytt tjenestene som bruker en verdi den endret i `config.env`;
- pek de medfølgende sondene mot ingressen, når de kaller en port den ikke er publisert på;
- når en disk er nesten full, fjern imagene fra tidligere OneUptime-versjoner som ingen container bruker.

I et skript utfører `npm run doctor -- --fix --yes` alle uten å spørre. `--fix` endrer aldri `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` eller `SERVER_PRODUCTS`, fjerner aldri et volum eller noen data, kjører, hopper over eller angrer aldri en migrering, flytter aldri OneUptime til en eldre versjon, og bytter aldri til eller fra profilen for lav RAM. For disse sier den hva du skal gjøre.

Den avslutter med koden `1` når noe merket med ✗ må rettes, så et skript kan kjøre den. Admin Dashboard viser øverst på **OneUptime-tilstand** hva OneUptime ser av seg selv, og på Kubernetes skriver `HelmChart/Public/diagnose.sh` det ut og sjekker deretter adressen folk åpner, og sertifikatet. Hver linje OneUptime skriver til loggene sine, starter med tidspunktet den ble skrevet, i UTC, og nivået. En linje som ble skrevet mens en forespørsel ble besvart, har også forespørselens referanse, den en feilmelding viser personen hvis forespørsel feilet: Søk etter den i loggene for å finne alle linjene til den forespørselen.

### Les den fra et skript

For et skript, en planlagt sjekk eller en supportsak skriver doctor ut kjøringen sin som ett JSON-dokument, og avslutter med den koden den ville avsluttet med uten det:

```bash
npm run --silent doctor -- --json
```

`--silent` holder npms egne første linjer utenfor utdataene. Dokumentet følger `Scripts/Install/DoctorReport.schema.json` i mappen `oneuptime`:

| Felt | Hva det inneholder |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` på Kubernetes, eller `quickstart-doctor` for doctor i den frittstående hurtigstarten. |
| `version` | Versjonen OneUptime sa at den kjører, eller `null` når den ikke svarte. |
| `checkedAt` | Når doctor kjørte, i UTC. |
| `target` | Hva den sjekket: `kind` (`docker-compose`, `docker-compose-quickstart` eller `kubernetes`), med mappen og `HOST`, eller konteksten, navnerommet, releasen og verten. |
| `findings` | Hvert funn: dets `id`, dets `level` (`fix`, `warn`, `note` eller `ok`), dets `source` (`server` for det OneUptime fant om seg selv, `host` for doctors egne sjekker), dets `component`, dets `title`, dets `fix` (eller `null`) og dets `details`. |
| `skipped` | Hver sjekk som ikke kunne kjøre, med hvorfor: dens `id`, `source`, `component`, `title` og `fix`. |
| `summary` | Linjen doctor avslutter med. |
| `exitCode` | `0`, `1` eller `2`: koden den avslutter med. |

Hvert funns `id`, som `disk-low` eller `setup-email`, forblir den samme fra versjon til versjon, uansett hva ordene sier, så match på den, aldri på `title`. OneUptimes egne funn beholder id-en OneUptime gir dem. Så lenge `schemaVersion` er `1`, kan felt og id-er legges til, og ingen får nytt navn eller fjernes.

For en cron-jobb som bare skal sende e-post når noe er galt:

```bash
npm run --silent doctor -- --quiet
```

Den skriver ingenting når alt er i orden, og ellers det som trenger oppmerksomhet, det alvorligste først, hvert med løsningen. `--fix` kjører ikke med `--json` eller `--quiet`, siden den spør før hver rettelse, og det gjør heller ikke `--bundle`, siden arkivet dens inneholder rapporten de ikke skriver ut. På Kubernetes gjør `diagnose.sh --json` og `diagnose.sh --quiet` det samme, og på den frittstående hurtigstarten gjør doctor-en dens det, med `-T` så Docker Compose ikke gir den noen terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Overvåk OneUptime utenfra

OneUptime gir hovedadministratorene beskjed når e-posten, sondene eller databasene feiler, men det gir beskjed innenfra. Når serveren stopper, eller PostgreSQL, Valkey eller bakgrunnsworkerne gjør det, kan ingenting inne i den si fra til noen. Overvåk den derfor også fra et annet sted: fra OneUptime Cloud, fra en annen OneUptime eller fra en hvilken som helst oppetidstjeneste.

### Send et heartbeat

Et heartbeat er en forespørsel OneUptime sender hvert minutt så lenge den er frisk: PostgreSQL, ClickHouse og Valkey svarer, og en server tar bakgrunnsjobbene sine. Når en av dem stopper, gjør forespørslene det også, og den som overvåker dem, får beskjed.

1. På OneUptime Cloud eller en annen OneUptime [oppretter du en monitor for innkommende forespørsler](/docs/monitor/incoming-request-monitor#opprett-en-monitor-for-innkommende-forespørsler) som går offline når ingen forespørsel kommer inn, som i [Varsle når pingene stopper](/docs/monitor/incoming-request-monitor#marker-som-offline-hvis-det-ikke-kommer-noe-heartbeat-på-10-minutter-en-dødmannsbryter). Kopier heartbeat-URL-en.
2. Legg URL-en i `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Kjør `npm start`.

På den frittstående hurtigstarten legger du den samme linjen i `.env`-filen ved siden av `compose.quickstart.yml`, og kjører `docker compose -f compose.quickstart.yml up -d` på nytt.

Hver forespørsel er en POST av OneUptime-versjonen serveren kjører, og ingenting annet. Toppen av **OneUptime-tilstand** i Admin Dashboard viser når den siste ble sendt og hva URL-en svarte. Med `SELF_HEARTBEAT_URL` tom sender OneUptime ingen.

Når prosjektet til monitoren [krever en hemmelighet ved hver forespørsel](/docs/monitor/incoming-request-monitor#krev-en-hemmelighet-ved-hver-forespørsel), eller en annen tjeneste ber om et bearer-token, angir du også den hemmeligheten:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Hver forespørsel har den da med som `Authorization: Bearer`, og ingen annen adresse får den. Uten en hemmelighet, eller med en feil, svarer et slikt prosjekt `401`, og **OneUptime-tilstand** sier fra om det.

### Sjekk adressen

`https://<HOST>/status/health` svarer `200` så lenge ingenting på **OneUptime-tilstand** må rettes, og `503` så lenge noe må det, eller så lenge OneUptime ikke kan avgjøre det. Den krever ingen innlogging, så den sier ikke mer enn `ok`, `degraded` eller `unknown`. Pek en HTTP-monitor mot den. For å overvåke én del om gangen:

| Adresse | Svarer `200` så lenge |
| --- | --- |
| `/status/health` | Ingenting på **OneUptime-tilstand** må rettes. |
| `/status/ready` | Appen er klar og når PostgreSQL. |
| `/status/database` | PostgreSQL svarer. |
| `/status/global-cache` | Valkey svarer, eller OneUptime kjører uten. |
| `/status/analytics-database` | ClickHouse svarer. |

En adresse svarer bare så lenge serveren gjør det: Når hele serveren er nede, er det bare stillheten fra heartbeatet som sier fra. Bruk begge.

OneUptimes bakgrunnsjobber sjekker hva den ser av seg selv hvert 5. minutt, og beholder det de finner i 90 dager. **OneUptime-tilstand** viser den siste sjekken, med siden når hvert problem har vært der og hva som er ryddet opp de siste 24 timene, og siden Historikk viser de siste 30 dagene: når hvert problem begynte, når det forsvant, og hver dags andel av sjekker som ikke fant noe å rette. Historikken viser også hva som er endret på serveren: hver `app`- eller `worker`-prosess som startet, med versjonen den kjører, hver versjonsendring, hver migreringskjøring og hver lagring av serverinnstillingene, med navnene på innstillingene og hvem som lagret dem, aldri verdiene. Et problem som begynte innen 2 timer etter en versjonsendring, en innstillingsendring eller en migreringskjøring, vises sammen med den. Hvis den siste sjekken er mer enn 15 minutter gammel, sier begge sidene fra: Sjekk at tjenesten `app`, eller tjenesten `worker` i skalerings-overlegget, kjører. Knappen Sjekk på nytt på siden, `npm run doctor` og `diagnose.sh` sjekker alltid med en gang.

Når appen starter, venter den på PostgreSQL til den svarer, i stedet for å starte på nytt. ClickHouse og, der den bruker en, Valkey har noen få sekunder på seg til å svare. Så starter den uten dem: monitorer, hendelser og vakttilkallinger går videre, og `/status/ready` og **OneUptime-tilstand** sier hvilken som mangler. Hver gang den prøver igjen, skriver den i loggen hvilken den venter på, hvorfor, og hva du bør sjekke. Doctor viser samme årsak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Rett det linjen nevner, og kjør så `npm start`. Skal appen heller stoppe etter en viss tid, setter du `DATASTORE_BOOT_WAIT_TIMEOUT_MS` i `config.env` til den tiden i millisekunder.

En feil som koden i appen ikke håndterer (en panic), avslutter forespørselen eller jobben den oppsto i, og appen kjører videre: Forespørselen besvares med en feil, og jobben prøves på nytt som alle jobber som mislykkes. Bare når feilen avslutter en del appen ikke klarer seg uten, for eksempel den som henter jobbene i køen, gjør appen ferdig det den kan på opptil 10 sekunder og avslutter med kode 1, og Docker starter den igjen. Loggen har en linje med `panicked at` som sier hvor i koden feilen oppsto. `npm run doctor -- --logs` viser den.

## Feilsøking

Begynn med `npm run doctor`: den nevner de fleste av problemene nedenfor, med løsningen.

Når du ber om hjelp, i en GitHub-issue eller på [oneuptime.com/support](https://oneuptime.com/support), legger du ved det ene arkivet `npm run doctor -- --bundle` skriver i mappen `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Det inneholder det doctor-en sier, `docker compose ps`, tilstanden til hver container fra `docker inspect`, de siste 1 000 linjene i loggen til hver tjeneste, `config.env` med verdien til hver hemmelighet byttet ut med `[redacted]`, og versjonene av OneUptime, Docker og imagene; når OneUptime svarer, også dens egen støttepakke og sjekker. Det skrives også mens OneUptime er nede, bare du kan lese det, og det sendes ingen steder: Du legger det ved selv. Loggene kan likevel nevne brukerne dine og det de overvåker, så les det før du deler det.

:::details npm start stopper før den starter OneUptime
`npm start` sjekker først serveren og stopper ved alt som ville hindret OneUptime i å virke: Docker eller Compose-tillegget mangler, Docker kjører ikke eller er utenfor rekkevidde for brukeren din, et annet program holder en port, eller `HOST` er en adresse ingen nettleser kan åpne. Hver linje merket med ✗ sier hva du skal endre. Endre det, og kjør deretter `npm start` på nytt. Tar en sjekk feil om serveren din, starter du uten sjekkene:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker sier "permission denied" når du kjører npm start
Brukeren din når ikke Docker-daemonen. Legg den til i gruppen `docker`, og logg deretter ut og inn igjen:

```bash
sudo usermod -aG docker $USER
```
:::

:::details Ingressen kan ikke starte fordi port 80 eller 443 er i bruk
Et annet program på serveren, ofte en webserver, holder porten. `npm start` sjekker portene før den starter noe, og nevner containeren som holder en av dem når Docker kjører den. Stopp programmet, eller flytt ingressen til andre porter og sett programmet foran OneUptime som beskrevet i [Bruk din egen reverse proxy](#bruk-din-egen-reverse-proxy).
:::

:::details npm start avslutter med "Maximum retries reached"
`npm start` kjører doctor når den avslutter på denne måten, og skriver ut det den finner under meldingen: tjenesten som ikke er klar, de siste linjene i loggen og løsningen. For å kjøre den igjen, i mappen `oneuptime`:

```bash
npm run doctor
```

Sjekken som avslutter `npm start`, ga opp før OneUptime svarte. Første start kan ta lenger tid enn sjekken venter, mens imagene lastes ned og databasene opprettes. Det samme kan en oppgradering, mens databasemigreringene kjører: Appens logg sier hvilken som kjører, hvert 30. sekund mens en kjører lenge, og om den venter på en lås. La den bli ferdig, siden en omstart av OneUptime ruller migreringen som pågår tilbake, og neste start kjører den på nytt. Se hva som kjører, og les loggene:

```bash
npm run ps
npm run logs
```

Når hver container kjører, kjører du sjekken på nytt med `npm run status-check`. Den sjekker ingressen der `ONEUPTIME_HTTP_PORT` publiserer den, med adresse og port, som `127.0.0.1:8080`, og med vertsnavnet `localhost`, slik en nettleser på serveren ville gjort. Med `PROVISION_SSL=true` sjekker den også `HOST` over HTTPS, der `STATUS_PAGE_HTTPS_PORT` publiserer ingressen.
:::

:::details Nettleseren viser "OneUptime er ikke satt opp for denne adressen"
Du åpnet OneUptime på en annen adresse enn `HOST`, for eksempel serverens IP-adresse mens `HOST` fortsatt er `localhost`. Siden viser `HOST`-linjen for adressen du åpnet, med en knapp som kopierer den: Sett linjen inn i `config.env`, og kjør deretter `npm start`. Åpnet du adressen i `HOST`, og siden sier at proxyen din ikke sendte den videre, stiller du inn proxyen til å sende videre vertsnavnet nettleseren ba om: Caddy gjør det som standard, Nginx med `proxy_set_header Host $host;` og Apache med `ProxyPreserveHost On`.
:::

:::details Noen sider lastes, men liveoppdateringer eller opplastinger feiler
Åpne OneUptime på adressen i `HOST`. Ingressen ruter forespørsler etter vertsnavn: Bare `HOST` og `localhost` når hele applikasjonen, og ethvert annet navn, som serverens IP-adresse, behandles som domenet til en statusside. Sett `HOST` til navnet folk bruker, og kjør deretter `npm start`.
:::

:::details Registrering eller innlogging feiler med "Page not found"
Registreringssiden lastes, men registrering feiler med `Page not found - /identity/signup`, og innlogging med `Page not found - /identity/login`. Forespørselen nådde OneUptime under et annet vertsnavn enn `HOST`, så ingressen rutet den som en statussides eget domene, der OneUptimes egen registrering og innlogging ikke tilbys. Sjekk begge deler:

- `HOST` er adressen folk åpner, med porten hvis de bruker en, som `oneuptime.example.com:8080`. Kjør `npm start` etter at du har endret den.
- En proxy foran OneUptime sender videre vertsnavnet nettleseren ba om. Caddy gjør det som standard, Nginx med `proxy_set_header Host $host;` som i [Bruk din egen reverse proxy](#bruk-din-egen-reverse-proxy), og Apache med `ProxyPreserveHost On`.
:::

:::details Nettleseren advarer om sertifikatet etter at du satte PROVISION_SSL
Til Let's Encrypt utsteder sertifikatet, leverer ingressen et midlertidig selvsignert sertifikat. Hvis advarselen varer i mer enn noen minutter, sjekker du at:

- `HOST` er et domenenavn, ikke en IP-adresse og ikke `localhost`.
- Domenets DNS-post peker mot denne serveren.
- Port 80 kan nås fra internett, slik at Let's Encrypt kan validere domenet.

Når en bestilling feiler, logger appen en feil som begynner med `CoreSSL:EnsurePrimaryHostCertificate`, etterfulgt på samme linje av Let's Encrypts egen årsak og hva du skal gjøre:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Den medfølgende sonden viser Frakoblet etter at du flyttet ingressens port
Admin Dashboard viser sonden under **Innstillinger > Delt med alle prosjekter > Globale sonder**. Den når OneUptime på `GLOBAL_PROBE_1_ONEUPTIME_URL`, som er `http://localhost` (port 80) som standard. `npm start` flytter den til ingressens port så lenge den peker på `localhost`. Har du satt den til en annen adresse, eller startet OneUptime med Docker CLI, setter du den til ingressens nye port, for eksempel `http://localhost:8080`, og starter OneUptime på nytt.
:::

:::details OneUptime-tilstand sier at PostgreSQL-spørringer venter på en lås
**OneUptime-tilstand** teller spørringene som har ventet mer enn 30 sekunder på en lås, og nevner økten som holder den: prosess-ID, applikasjon, bruker, adresse og tilstand, som `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Fem slike ventinger er noe som må rettes, og én som har ventet mer enn 5 minutter, er verdt en titt. En venting på en av OneUptimes egne advisory locks teller aldri: En replika venter på en mens en annen kjører migreringene, og skrivinger som holdes til et prosjekts grenser, venter på tur med vilje.

Den vanlige årsaken er en økt som er blitt stående i en transaksjon, som en `psql` som er blitt stående åpen etter `BEGIN`. Avslutt den med prosess-ID-en funnet nevner. Den åpne transaksjonen rulles tilbake:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Avslutt aldri en økt som kjører en migrering: Funnet sier fra når økten som holder låsen, kjører en av OneUptimes, og spørringene fortsetter når den er ferdig.
:::

:::details OneUptime-tilstand sier at en PostgreSQL-transaksjon har vært åpen i flere timer
OneUptimes egne økter kan ikke holde en transaksjon åpen lenge. En annen klient av databasen kan: en `psql` som er blitt stående åpen etter `BEGIN`, en lang `pg_dump`, et rapporteringsverktøy, en forberedt transaksjon som ingen har committet, eller en replikeringsslot der standbyen eller konsumenten har sakket akterut. Vacuum kan ikke fjerne en rad en slik transaksjon fortsatt kan se, så tabellene og indeksene deres vokser, og spørringer blir tregere.

**OneUptime-tilstand** nevner hva som har holdt en transaksjon åpen i mer enn en time: økten, med prosess-ID, applikasjon, bruker, adresse og tilstand; den forberedte transaksjonen, med sin gid; eller replikeringsslotten. Etter 6 timer, eller når den holder vacuum tilbake med mer enn 100 millioner transaksjons-ID-er, er det noe som må rettes. En sikkerhetskopiering eller en gjenoppretting, som `pg_dump` i `npm run backup`, nevnes som det: La den bli ferdig med mindre den har satt seg fast. Avslutt aldri en økt som kjører en OneUptime-migrering.

Avslutt en økt med prosess-ID-en funnet nevner. Den åpne transaksjonen rulles tilbake:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime-tilstand nevner også en tabell med mer enn en million døde rader, over en femtedel av de levende radene, som vacuum ikke har ryddet på et døgn. Når ingenting holder vacuum tilbake, kjører du vacuum på tabellen funnet nevner:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Hvis det skjer igjen, sjekker du at autovacuum er på, for PostgreSQL og for den tabellen.
:::

:::details OneUptime-tilstand sier at PostgreSQL, ClickHouse eller Valkey ikke svarer
**OneUptime-tilstand** sier hvorfor, med den første linjen av feilen: Tilkoblingen ble avvist, vertsnavnet kan ikke slås opp, TLS feilet, autentiseringen feilet, databasen finnes ikke, datalageret har alle klientene det tillater, det starter fortsatt, eller det kan ikke skrive til disken sin. Løsningen nevner innstillingene i `config.env` som skal endres, som `DATABASE_PASSWORD` for et feil PostgreSQL-passord, og deretter `npm start`. Et passord eller en tilkoblingsstreng i feilen vises aldri.

PostgreSQL kan svare mens OneUptimes spørringer feiler: Alle tilkoblingene i OneUptimes egen pool er opptatt, av trege eller blokkerte spørringer, så hver spørring venter på en og feiler. OneUptime-tilstand åpner da én egen tilkobling, utenfor poolen, og sier at poolen er full mens PostgreSQL svarer. Låseventingene og de lange transaksjonene i PostgreSQL nevner øktene som står i veien: Avslutt dem først. En pool som var full da sjekken begynte og da den sluttet, med spørringer som ventet, er verdt en titt selv om spørringene fortsatt kommer gjennom.

Poolen i hver container har `DATABASE_MAX_OPEN_CONNECTIONS` tilkoblinger, 50 som standard. Trenger OneUptime flere, øker du den i `config.env` innenfor PostgreSQLs `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 som standard), med plass til poolen i hver container, og kjører deretter `npm start`.
:::

:::details Disken til PostgreSQL fylles opp
Den medfølgende PostgreSQL lagrer dataene sine i volumet `postgres`, på serverens egen disk, som disksjekken for ClickHouse allerede overvåker. Når PostgreSQL har en egen disk, setter du `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` til størrelsen (`500G`, `500Gi` eller byte) og kjører `npm start`: **OneUptime-tilstand** sier da hvor full den er, medregnet alle databaser og WAL, verdt en titt fra 80 % brukt og noe som må rettes fra 90 %, og **Tilstand > Kapasitet** sender også e-post til hovedadministratorene. Sett den på nytt når du utvider disken.

En replikeringsslot som ingenting bruker – en standby som ble fjernet, et verktøy for sikkerhetskopiering eller change data capture som stoppet – beholder hvert WAL-segment siden den sist ble brukt. OneUptime-tilstand nevner en som beholder mer enn 1 GB, med kommandoen som sletter den. Slett den bare når ingenting trenger den lenger:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Når PostgreSQL avviser en skriving fordi disken er full, sier OneUptime-tilstand fra i 10 minutter etter den siste, enten størrelsen er satt eller ikke, og når PostgreSQL ikke lenger svarer, sier den at disken stoppet den.
:::

:::details Du trenger DEBUG-linjene til én tjeneste
Åpne **OneUptime-tilstand > Diagnoselogger** i Admin Dashboard, og hev loggnivået til én tjeneste: appen, workeren (de kritiske workerne med den), telemetry writeren, de globale sondene eller den globale Runneren. Velg et nivå og hvor lenge: 15 minutter, 1 time eller 4 timer. Ingenting starter på nytt, så det du feilsøker, forblir som det er. Appen, workeren og telemetry writeren logger på det nivået innen 10 sekunder; de medfølgende sondene og den globale Runneren gjør det fra neste innsjekking, innen et minutt. Hver går tilbake til `LOG_LEVEL` av seg selv når tiden er ute, eller når du velger **Tilbake til LOG_LEVEL nå**. **Tilstandslogg** registrerer hvem som hevet hvilket nivå, og når det gikk tilbake. DEBUG-linjer kan inneholde sensitive data, så hev nivået bare så lenge du trenger det.

For å holde én tjeneste på et eget nivå setter du variabelen dens i `config.env` og kjører `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` eller `GLOBAL_RUNNER_LOG_LEVEL`, og med `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` og `TELEMETRY_WRITER_LOG_LEVEL`. Tom følger hver av dem `LOG_LEVEL`.
:::

:::details En feilmelding oppgir en referanse
Referansen, som `1a2b3c4d`, er starten på ID-en til forespørselen som feilet, og OneUptimes svar på den forespørselen oppgir hele ID-en i headeren `X-Request-Id`. Ingressen og appen skriver begge ID-en på sine linjer for forespørselen: ingressen på slutten av tilgangslinjen sin, som `req=` og ID-en, og appen etter tidspunktet og nivået på hver linje den skriver mens den svarer, som `[ref 1a2b3c4d]`. Om en forespørsel som feilet, skriver appen også en linje som sier hvilken forespørsel det var og hva som gikk galt, så et søk i begge loggene etter referansen viser hva som feilet og hvorfor:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Med `LOG_FORMAT=json` har hver av appens linjer referansen i feltet `reference`, og hele ID-en i `requestId`.

En proxy foran OneUptime kan sende en egen ID i `X-Request-Id`, så loggene dens nevner den samme forespørselen. OneUptime beholder en ID som starter med åtte heksadesimale sifre og fortsetter med opptil 120 bokstaver, sifre, punktum, bindestreker, understreker eller kolon, som en UUID, og erstatter enhver annen ID med en egen.
:::

## Neste steg

:::cards
- [Gjør ferdig oppsettet av serveren](/docs/installation/self-hosting-guide#gjør-ferdig-oppsettet-av-serveren): E-post, deretter SMS og anrop, hver med en test.
- [Hurtigstart](/docs/introduction/quickstart): Din første monitor, din første vaktpolicy og din første statusside.
- [Oppgradering av OneUptime](/docs/installation/upgrading): Hva hver hovedversjon krever av deg.
- [Selvdriftet arkitektur](/docs/self-hosted/architecture): Hvordan komponentene henger sammen.
:::

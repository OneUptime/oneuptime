# Docker Compose

Kjør en komplett, gratis OneUptime-instans på én Linux-server med Docker Compose. Denne siden tar deg fra en ny server til en kjørende instans, og dekker deretter HTTPS, herding for produksjon, sikkerhetskopier, oppdateringer og fjerning. Vil du heller jobbe med OneUptimes egen kode, se [Lokal utvikling](/docs/installation/local-development).

:::cards
- [Installer OneUptime](#installer-oneuptime): Fra en ny server til din første konto i fem steg.
- [Sett opp HTTPS](#sett-opp-https): La OneUptime hente et sertifikat, eller sett din egen proxy foran.
- [Sjekkliste for produksjon](#sjekkliste-for-produksjon): Hva som må være på plass før ekte trafikk kommer.
- [Oppdater OneUptime](#oppdater-oneuptime): Gå over til den nyeste releasen.
:::

## Slik fungerer det

Docker Compose kjører hver del av OneUptime som en container på serveren din. All trafikk kommer inn gjennom containeren `ingress`, som sender den videre til `app`. Appen lagrer dataene sine i PostgreSQL, ClickHouse og Valkey. En medfølgende sonde kjører monitorenes sjekker og rapporterer tilbake gjennom ingressen.

```mermaid title="Installasjonen med Docker Compose"
flowchart TB
    Users["Brukere og agenter"]
    Proxy["Din reverse<br/>proxy, valgfri"]
    Targets["Nettsteder<br/>du overvåker"]
    subgraph Server["Serveren din"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Datalagre"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"uten proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | Den medfølgende globale Runneren, som kjører JavaScript-trinnene i runbooks og koderettingene til OneUptime AI for alle prosjekter. |
| `postgres` | `postgres:17` | Konfigurasjon og tilstand: monitorer, hendelser, brukere. Lagret i volumet `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetri: logger, målinger, traces og unntak. Lagret i volumet `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Hurtigbuffer og køer. Den lagrer ingenting på disk med mindre du setter `VALKEY_APPEND_ONLY=yes`, som tar vare på ventende jobber og mottatt telemetri i volumet `valkey` gjennom en omstart. |

En ny installasjon kjører `postgres:17`: `npm start` setter `POSTGRES_VERSION=17` i `config.env` før PostgreSQL starter første gang. En installasjon der `config.env` ikke har `POSTGRES_VERSION`, kjører `postgres:15` til `npm run upgrade-postgres` flytter den til PostgreSQL 17 og volumet `postgres-17`, slik [Flytt PostgreSQL til en nyere hovedversjon](#flytt-postgresql-til-en-nyere-hovedversjon) beskriver. Den frittstående hurtigstarten kjører `postgres:15`.

> [!NOTE]
> Tjenesten `valkey` kjører [Valkey](https://valkey.io), den BSD-lisensierte forken av Redis 7.2, konfigurert gjennom innstillingene `VALKEY_*` i `config.env`. Enhver server som snakker Redis-protokollen fungerer — pek `VALKEY_HOST` mot en administrert Redis hvis du foretrekker det. Fram til 13.0.0 het disse innstillingene `REDIS_*`; de gamle navnene leses fortsatt, containeren svarer fortsatt på vertsnavnet `redis`, og `npm run update` skriver dem ikke om, så en eldre `config.env` trenger ingen endringer.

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
| 5140, UDP og TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog fra nettverksenhetene dine. Se [Nettverkshendelser](/docs/monitor/network-events). |
| 2055, 4739 og 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX og sFlow fra nettverksenhetene dine. Se [Nettverkstrafikk](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Sonden har ingen rettighet til en port under 1024, så på de fleste servere kan den ikke åpne denne: Sett en port over 1024, som `1162`, og send enhetenes traps dit. Se [Monitor for nettverksenhet](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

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
- Overleggene for lav RAM og skalering, den medfølgende ClamAV og Valkeys append-only-fil (`VALKEY_APPEND_ONLY`).
- OTLP over gRPC på port 4317, som den fulle installasjonen åpner: Hurtigstarten åpner den bare så lenge `.env` setter `ONEUPTIME_OTLP_GRPC_PORT`, slik toppen av filen viser.
- Din egen sertifikatutsteder (`TRUSTED_CA_CERTIFICATES_FILE`): Hurtigstarten monterer ingen slik fil.

Hvis du allerede har Docker med Compose v2-tillegget og vil starte OneUptime uten å klone depotet eller installere Node.js på verten, laster du ned den frittstående filen `compose.quickstart.yml`, med sondens seccomp-profil ved siden av, og starter den i den mappen:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Ved første oppstart genererer `init-secrets` tilfeldige 256-bit hemmeligheter i vedvarende Docker-volumer slik at omstarter gjenbruker dem automatisk, og ClickHouse-konfigurasjonen er innebygd direkte i Compose-filen. Sonden kjører nettleserne til de syntetiske monitorene dine låst ned som i den fulle installasjonen, med seccomp-profilen i `compose.quickstart.seccomp.json`: Behold den i samme mappe, ellers stopper oppstarten før den endrer noe.

For å angi en egendefinert `HOST`, HTTPS, porter, e-post eller egne hemmeligheter, plasserer du en standard `.env`-fil ved siden av `compose.quickstart.yml` og kjører `docker compose -f compose.quickstart.yml up -d` på nytt. Hver innstilling [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) har for appen, ingressen, sonden og runneren, virker der, med samme standardverdi som i den fulle installasjonen. Sett en verdi som inneholder `$` eller `#` i enkle anførselstegn, for eksempel `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: Uten dem leser Compose `$` som starten på en variabel og `#` som starten på en kommentar.

Opprett deretter administratorkontoen med registreringslenken appen skriver til loggen sin når den er oppe: Bare den lenken, som inneholder serverens oppsettstoken, kan opprette den første kontoen. Denne finner den:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Når noe ikke virker, kjører du hurtigstartens doctor ved siden av `compose.quickstart.yml`. Den kjører på OneUptimes eget image, på hurtigstartens nettverk, så den trenger verken depotet eller Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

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

`config.env` kommer til å inneholde alle passord og nøkler i installasjonen din. `npm start` gjør den lesbar og skrivbar bare for deg (modus `600`) før den skriver dem, og advarer om en `config.env` som andre brukere på serveren kan lese. Se [Oppbevar hemmeligheter i hemmelighetslageret ditt](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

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

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

`HOST` må være et domenenavn: OneUptime kan ikke få et sertifikat for en IP-adresse eller for `localhost`. `npm start` genererer automatisk `LETS_ENCRYPT_ACCOUNT_KEY` når den står tom, og `LETS_ENCRYPT_NOTIFICATION_EMAIL` mottar fornyelsesvarsler fra Let's Encrypt.

#### Start på nytt med de nye innstillingene

```bash
npm start
```

#### Åpne instansen over HTTPS

Åpne `https://oneuptime.example.com`. OneUptime bestiller sertifikatet når den starter, sjekker det deretter hver time og fornyer det når det er mindre enn 30 dager igjen. Til det første sertifikatet kommer, vanligvis i løpet av noen minutter, leverer ingressen et midlertidig selvsignert sertifikat, og nettleseren advarer deg.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#la-oneuptime-hente-et-sertifikat), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#stol-på-din-egen-sertifikatutsteder)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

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

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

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

Den siste linjen holder også OTLP over gRPC på loopback-adressen. [Gjennom din egen proxy](#gjennom-din-egen-proxy) sender den videre fra proxyen din.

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

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
Sertifikatbanene er der Certbot legger et sertifikat fra Let's Encrypt; bruk banene til ditt eget sertifikat hvis det kommer fra et annet sted. Sjekk filen og last inn Nginx på nytt med `sudo nginx -t && sudo systemctl reload nginx`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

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
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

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
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Åpne instansen gjennom proxyen

Åpne `https://oneuptime.example.com`. Du skal se påloggingssiden til OneUptime, levert med proxyens sertifikat.
:::

> [!NOTE]
> OTLP over HTTP (`/otlp`) når OneUptime gjennom proxyen din som den er. For OTLP over gRPC lar du proxyen sende det videre til port 4317: se [Gjennom din egen proxy](#gjennom-din-egen-proxy).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Flere felt**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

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

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#bak-en-lastbalanserer-som-sender-proxy-protokollen)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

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

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Gjennom din egen proxy

Proxyen din avslutter TLS og sender gRPC videre til port 4317 som HTTP/2 uten TLS. Med proxyen på denne serveren publiserer du porten bare på loopback-adressen, slik [Bruk din egen reverse proxy](#bruk-din-egen-reverse-proxy) gjør:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

La deretter proxyen sende OTLP-gRPC-tjenestene dit, ved siden av det den allerede sender til OneUptime:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Legg `location` og `http2 on;` til serveren du allerede har, og behold sertifikatet og `proxy_set_header`-linjene. Nginx før 1.25.1 tar `listen 443 ssl http2;` i stedet for `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Eksportørene sender da til `oneuptime.example.com:443` over TLS, uten `insecure: true`. Med proxyen på en annen maskin peker du den mot port 4317 på denne serveren i stedet for `127.0.0.1:4317`, og lar bare proxyen nå den porten.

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

Docker Compose monterer filen, skrivebeskyttet, i appen, ingressen, sondene og den globale Runneren, og i workeren, den kritiske workeren og telemetry writeren i skalerings-overlegget. Hver av dem stoler på den i tillegg til de offentlige sertifikatutstederne: for e-post, single sign-on, webhooks, LLM-leverandører, Let's Encrypt eller [din egen ACME-server](#order-certificates-from-another-acme-server-or-over-dns), og alle monitorer. Når de starter, gir sondene den også til nettleserne til syntetiske monitorer. Den [frittstående hurtigstarten](#frittstående-hurtigstart-ingen-kloning-ingen-nodejs) monterer ingen slik fil: For å stole på en egen sertifikatutsteder kjører du OneUptime med installasjonsprogrammet.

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
| **Hemmeligheter** | Ingen verdi i `config.env` er fortsatt en plassholder `please-change-this-to-random-value`. Se [Generer tilfeldige hemmeligheter](#generer-tilfeldige-hemmeligheter), og [Bytt databasepassordet](#bytt-databasepassordet) for en installasjon som startet med plassholderen i `DATABASE_PASSWORD`. Bare du kan lese `config.env`: `npm run doctor` sier fra når andre brukere på serveren kan det, og `npm run doctor -- --fix` endrer det. Se [Oppbevar hemmeligheter i hemmelighetslageret ditt](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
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

Nøkkelen, eller SSH-kontoen, må kunne skrive, lese, liste og slette filer der. `npm run doctor` gjør hver av disse med en testfil, og sier hvilken som feilet, så en feil viser seg før nattens sikkerhetskopi. Nøklene og passfrasen vises aldri, og skrives aldri til `Backups/backup.log`. Bare PostgreSQL-sikkerhetskopien kopieres: ClickHouse-sikkerhetskopiene som beskrives nedenfor, gjør ikke det.

Når en kopiering feiler, blir sikkerhetskopien liggende i mappen `Backups`, kjøringen sier hvorfor og avslutter med en feil, og Serveroppsett viser sikkerhetskopien som feilende: Den sier at den siste sikkerhetskopien ikke ble kopiert bort fra serveren. Ellers sier Serveroppsett om den siste sikkerhetskopien ble kopiert bort fra serveren, eller bare ligger på denne serveren.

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

For å gjenopprette PostgreSQL lar du PostgreSQL kjøre og setter `DATABASE_RESTORE_*` i `config.env` (lar du `DATABASE_RESTORE_PASSWORD` være tom, brukes `DATABASE_PASSWORD` på nytt). Kjør deretter `npm run restore` (eller `bash restore.sh`): Den gjenoppretter den nyeste sikkerhetskopien i mappen `Backups`, og før den spør, viser den når sikkerhetskopien ble laget, hvor gammel den er, størrelsen og versjonen som laget den, og lister opp de fem nyeste. For å gjenopprette en annen oppgir du den: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, eller setter `DATABASE_RESTORE_FILENAME` til navnet. Sikkerhetskopier som en eldre utgivelse kalte `db-<day of the month>.backup`, gjenopprettes på samme måte. Før den spør, sjekker den også at `ENCRYPTION_SECRET` er nøkkelen sikkerhetskopien ble kryptert med, og stopper når den ikke er det: Sett `ENCRYPTION_SECRET` til verdien den hadde på installasjonen som laget sikkerhetskopien, og kjør den deretter på nytt.

Gjenopprettingen stopper OneUptime selv, og starter den igjen til slutt, så la den kjøre. Før den endrer noe, lagrer den databasen slik den er til `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` hopper over dette). Den gjenoppretter sikkerhetskopien i en ny database, oppdaterer den til versjonen av OneUptime som er installert, og setter den først deretter i stedet for OneUptimes database, som den beholder som `oneuptimedb_old_<time>`. Hvis et steg feiler, sier den hvilket, og OneUptimes database forblir som den var. Når du er fornøyd med de gjenopprettede dataene, sletter du den gamle databasen med kommandoen gjenopprettingen skriver ut til slutt.

En sikkerhetskopi kan gjenopprettes på versjonen av OneUptime som laget den, eller en nyere. For å gå tilbake til en eldre versjon setter du `APP_TAG` i `config.env` til den og kjører `npm run update` først, og gjenoppretter deretter en sikkerhetskopi den versjonen laget. Med en egen PostgreSQL (`DATABASE_RESTORE_HOST`) trenger brukeren rett til å opprette databaser (`ALTER USER <user> CREATEDB;`), og må eie OneUptimes database eller være superbruker.

> [!CAUTION]
> `restore.sh` erstatter hele databasen med sikkerhetskopien: Det som er endret siden sikkerhetskopien ble laget, forsvinner fra OneUptime. Den spør før den starter; sjekk sikkerhetskopien og databasenavnet den viser.

## Kjør bare det du trenger

Mange servere kjører OneUptime til én oppgave, for eksempel å overvåke nettsteder og publisere en statusside. En hovedadministrator kan slå av produktene ingen bruker, for alle prosjekter på serveren på én gang, under **Innstillinger > Produkter** i Admin Dashboard.

- **Forhåndsvalg** setter alle brytere med ett klikk: **Overvåking og statussider** beholder Monitorer, Hendelser, Vakt, Statussider og Planlagt vedlikehold; **Hendelseshåndtering** legger til Varsler, SLOs, Arbeidsflyter og Runbooks; **Alt** beholder alle produkter. **Velg produkter ett og ett** slår om ett enkelt produkt. Brukere, Team og Prosjektinnstillinger er alltid på.
- Et produkt som er slått av, er borte fra menyen **Produkter** i hvert prosjekt, fra Hjem og fra Søk, og **Prosjektinnstillinger > Produkter** viser det som slått av. En lenke til en av sidene til produktet sier at produktet er slått av på denne serveren, og hvem som kan slå det på.
- API-et, arbeidsflyter og appene for Slack, Microsoft Teams og Mattermost nekter å opprette, endre eller slette produktets poster, og Spør AI utelater det. Lesing virker fortsatt, fordi produkter som forblir på, viser andres poster: en hendelse nevner monitorene sine.
- OneUptime AI starter ikke noe arbeid på produktet: ingen undersøkelse, intet utkast til etteranalyse, ingen retting, ingen koderetting og ingen innsikt. Mens Runbooks er slått av, kjører et runbook fortsatt etter sin egen tidsplan, webhook og regler, og ingenting annet starter et: verken en person, automatisk utbedring, OneUptime AI eller en sikkerhetsplaybook.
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

Seks tjenester kjører fortsatt: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` og `valkey`. ClickHouse blir, fordi monitorer lagrer resultatene og loggene sine i den. På Kubernetes setter du `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` og `globalRunner.enabled: false` i Helm-values.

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

På en server der Docker har mindre enn 16 GB minne, gir `npm start` hver tjeneste sin egen minnegrense og skriver den i `config.env`. Et travelt øyeblikk får da én tjeneste til å arbeide innenfor sin egen grense i stedet for å gjøre hele serveren tom for minne. Med de delte bufferne til PostgreSQL utgjør grensene til sammen omtrent fire femtedeler av minnet, og `npm start` viser hva den har satt.

| Innstilling | Hva den begrenser | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Node.js-heapen til `app`, i MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Node.js-heapen til `probe-1`, i MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Hele `probe-1`: Node.js-prosessen og nettleserne i de syntetiske kjøringene | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Node.js-heapen til `ingress`, i MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Node.js-heapen til `global-runner`, i MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` er 2048 MB på hver server den settes på: plass til sonden og én syntetisk kjøring på opptil 1,5 GiB, så `probe-1` gjør de syntetiske kjøringene én om gangen, og loggen sier det når den starter. Den regnes ikke med i de fire femtedelene, siden nettleseren til en kjøring, vanligvis 600 til 900 MiB, bare bruker minnet sitt mens kjøringen pågår. Så lenge `config.env` setter `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` eller `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, gir `npm start` ingen grense til `probe-1`, og sier det ved hver start: En `config.env` fra versjon 18.3.0 eller tidligere setter dem til `4` og `1610612736`, fire kjøringer samtidig på opptil 1,5 GiB hver, som 2048 MB ikke har plass til. Tøm begge for å få grensen satt.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` skriver også minnet den dimensjonerte grensene for, inn i `config.env`, som `ONEUPTIME_MEMORY_SIZED_FOR`. Når Dockers minne endres med mer enn 5 %, som når du endrer størrelsen på serveren, dimensjonerer den på nytt hver grense som fortsatt har verdien den skrev. Med 16 GB eller mer, og uten skalerings-overlegget, tømmer den dem, så hver tjeneste tar sin egen standard igjen. Den skriver ut hver grense den endret. En grense du har endret, blir stående slik du satte den; når den er mindre enn halvparten av det `npm start` ville gitt den, sier `npm start` fra ved hver start.

En Node.js-tjeneste som trenger mer enn grensen sin, stopper med `JavaScript heap out of memory` i loggene sine og starter på nytt. Fortsetter den å starte på nytt, nevner `npm run doctor` innstillingen du bør øke. ClickHouse avviser en spørring som ville tatt den over grensen, og en full Valkey avviser skrivinger, som avsenderne av telemetri prøver på nytt. `probe-2` tar `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, som `npm start` overlater til deg.

Med skalerings-overlegget dimensjonerer `npm start` grensene på alle servere, også med 16 GB eller mer, og heapene til overleggets tjenester `worker`, `critical-worker` og `telemetry-writer` sammen med dem. Valkey i overlegget tar `SCALE_VALKEY_MAX_MEMORY`, 4 GB når den er tom, i stedet for `VALKEY_MAX_MEMORY`, og PostgreSQL 1 GB delte buffere. Dermed tar de andre mindre andeler, en heap én gang for hver replika, og ClickHouse tar det som er igjen av 85 % av minnet. Ingen heap får mer enn 8096 MB, imagenes egen standard.

| Innstilling | Hva den begrenser | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Node.js-heapen til `app`, i MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | Node.js-heapen til hver `worker`, i MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | Node.js-heapen til hver `critical-worker`, i MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | Node.js-heapen til hver `telemetry-writer`, i MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | Resten av 85 % | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Node.js-heapen til `probe-1`, i MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Hele `probe-1`: Node.js-prosessen og nettleserne til de syntetiske sjekkene | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Node.js-heapen til `ingress`, i MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Node.js-heapen til hver `global-runner`, i MB | 1/40 | 384 MB |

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
| `worker` | Dedikerte BullMQ-køarbeidere (`WORKER_REPLICAS`, standard `2`). | Sett `DISABLE_QUEUE_WORKERS=true` slik at `app` bare betjener API/UI/mottak. |
| `critical-worker` | Workere som alene tar vaktvarsling og eskaleringer, sondenes resultater, telemetrimonitorenes evalueringer og oppfølgingen av nye hendelser, slik at en flom av telemetri ikke kan bremse dem (`CRITICAL_WORKER_REPLICAS`, standard `2`). | Sett `WORKER_QUEUES=-critical` slik at `app` og `worker` overlater de køene til dem. |
| `telemetry-writer` | ClickHouse fan-in-skrivelag med fast størrelse (`TELEMETRY_WRITER_REPLICAS`, standard `2`). | Sett `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-transaksjonstilkoblingspool på intern port `6432`. | Sett `DATABASE_HOST=pgbouncer` og `DATABASE_PORT=6432`. |

`npm start` stopper før den starter noe så lenge `config.env` gir arbeid til et lag som ikke ville kjøre, og sier hva du skal legge til: `DISABLE_QUEUE_WORKERS=true` uten noen `worker`-tjeneste ville overlate køene til ingen, så ingen varsler ville bli sendt og ingen planlagte jobber kjørt, og `WORKER_QUEUES=-critical` uten noen `critical-worker`-tjeneste ville overlate vaktvarslingen til ingen. Når et lag kjører på en annen server, som workere som deler denne serverens Valkey, nevner du det i `config.env`, som i `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker`-containerne starter bare køarbeiderne (`APP_ROLE=worker`), og `telemetry-writer`-containerne bare telemetri-endepunktene (`APP_ROLE=telemetry-writer`): ingen av dem betjener API-et, brukergrensesnittet eller dokumentasjonen, eller lytter etter OTLP over gRPC eller MQTT. Skal en av dem også starte API-et, brukergrensesnittet og dokumentasjonen, setter du `WORKER_APP_ROLE=all` eller `TELEMETRY_WRITER_APP_ROLE=all` i `config.env`. `critical-worker`-containerne starter bare workerne til de kritiske køene (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), uansett hva `WORKER_QUEUES` i `config.env` gir de andre.

Med overlegget dimensjonerer `npm start` minnegrensen til hver tjeneste etter serveren, heapene til `worker` og `telemetry-writer` medregnet, slik avsnittet om minnegrenser ovenfor sier.

Du kan også finjustere grensene for datalagrene direkte i `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` og Valkeys minne: Under dette overlegget er det `SCALE_VALKEY_MAX_MEMORY` (`4gb` når den er tom), ikke `VALKEY_MAX_MEMORY`.

Med profilen `pgbouncer` ser PostgreSQL bare tilkoblingene PgBouncers pool åpner: høyst `PGBOUNCER_DEFAULT_POOL_SIZE` (200 som standard), begrenset av `PGBOUNCER_MAX_DB_CONNECTIONS`. Når alle er i bruk, venter spørringer i PgBouncer og avvises etter `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 sekunder). **Helse > Kapasitet** leser PgBouncers pool: Så snart en spørring har ventet ett sekund i den, eller spørringer venter ved to avlesninger med ett sekunds mellomrom, er **PostgreSQL-tilkoblinger** nær grensen sin, og hovedadministratorene får en e-post. En pool som er full uten at noe venter, er frisk. Øk `PGBOUNCER_DEFAULT_POOL_SIZE` i `config.env`, innenfor `PGBOUNCER_MAX_DB_CONNECTIONS` (450 som standard) og `POSTGRES_MAX_CONNECTIONS` (500 som standard), og øk også dem når det trengs mer, og kjør `npm start`. Eller gi PostgreSQL mer CPU, så hver spørring holder tilkoblingen sin kortere.

For å beholde overlegget og profilene gjennom `npm start` og `npm run update` setter du dem i `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, og `COMPOSE_PROFILES` med profilene du kjører, som `worker,pgbouncer`. `config.example.env` viser alle innstillingene overlegget leser.

For å vite om en server trenger overlegget, åpner du **Admin Dashboard → OneUptime-tilstand → Kapasitet**. Under **Kapasitetsplan** holder den telemetrien serveren tok imot de siste 30 dagene, opp mot [startnivåene](/docs/installation/sizing#startnivåer), og skriver ut linjene i `config.env` som kjører nivåene til `medium`-profilen, slått sammen med filene og profilene `config.env` allerede nevner, og deretter `npm start`.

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

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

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

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## Oppdater OneUptime

Ta sikkerhetskopi først, og kjør deretter:

```bash
git checkout release
npm run update
```

`npm run update` legger til nye innstillinger fra `config.example.env` i `config.env` (dine egne verdier blir værende), henter de nye imagene og starter OneUptime på nytt. Som `npm start` avslutter det med **OneUptime is up!**

De nye innstillingene havner på slutten av `config.env`, under en linje som nevner utgivelsen, hver med kommentaren fra `config.example.env` som forklarer den, og `npm run update` skriver ut navnene deres. En innstilling som ingen utgivelse leser lenger, blir stående der den er: `npm run update` nevner den, så du kan slette linjen.

Når appen starter på nytt, gir Docker den ett minutt til å stoppe. Appen bruker det til å gjøre ferdig bakgrunnsjobbene den kjører, og til å lagre dataene den holder. En jobb som fortsatt kjører mot slutten av det minuttet, blir stoppet, og køen starter den igjen etter noen minutter.

Den nye utgivelsens databasemigreringer kjører når appen starter, før den svarer. De fleste tar sekunder. En som bygger en indeks på en stor tabell, eller venter på en lås, kan ta mange minutter. Docker gir appen 20 minutter til å bli klar, og starter `ingress`, `probe-1` og `global-runner` når den er det. I mellomtiden nevner `npm run doctor` migreringen som kjører, med appens siste linjer, og appens `/status/ready` svarer `503` med navnet og siden når. La den bli ferdig: En omstart av appen ruller migreringen tilbake, og neste start kjører den på nytt. Hvis migreringene tar lenger tid enn 20 minutter, stopper `npm run update` med `dependency failed to start`, og doctor sier hvilken som fortsatt kjører. Når den er ferdig, kjører du `npm start` for å starte resten.

Før den henter, sjekker `npm run update` at disken der Docker lagrer imagene sine, har plass til de nye: omtrent like mye som OneUptime-imagene som kjører nå, tar, og 2 GB til databasene i tillegg. Er det mindre, stopper den før den endrer noe, og sier hvor mye du må frigjøre; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` oppdaterer likevel. Når den nye releasen kjører, fjerner den imagene fra tidligere releaser som ingen container bruker, så de ikke fyller disken oppdatering etter oppdatering. Den fjerner bare OneUptimes images og dem denne installasjonen har kjørt, aldri et image som en container bruker, og aldri et volum. For å beholde dem kjører du `npm run update -- --keep-old-images` eller setter `ONEUPTIME_KEEP_OLD_IMAGES=true` i `config.env`. `npm run cleanup` fjerner dem når du kjører den.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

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

Som med `npm run update` kjører den nye utgivelsens databasemigreringer når appen starter: `up -d` venter opptil 20 minutter på dem, og starter `ingress`, `probe-1` og `global-runner` når appen er klar. Hvis den stopper med `dependency failed to start` mens `docker compose -f compose.quickstart.yml logs app` fortsatt sier `Still applying`, lar du migreringen bli ferdig, og kjører deretter `docker compose -f compose.quickstart.yml up -d` på nytt.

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

Den lister opp hva som er galt, det alvorligste først, hver linje med den nøyaktige løsningen, og slutter med **Everything looks right.** eller antallet ting som må rettes. Den sjekker hver container og viser de siste linjene av loggen for dem som ikke kjører, `config.env`, at `HOST` når denne serveren, og at en proxy foran den sender vertsnavnet og `X-Forwarded-Proto` videre, sertifikatet når `PROVISION_SSL` er slått på, og ledig diskplass. Den spør også OneUptime hva den ser av seg selv: PostgreSQL, ClickHouse og Valkey, migreringene, køene, telemetri den tok imot og så mistet og tidene den ikke tok imot noe det siste døgnet, telemetri den avviser nå fordi for mye venter i køen, om klokkene til PostgreSQL, ClickHouse og Valkey stemmer med dens egen, versjonen og serverens oppsettstrinn, som e-post og sonder. En sjekk fra OneUptime som ikke kunne kjøre, telles aldri som bestått: En der selve avlesningen feilet, som en spørring som gikk ut på tid, merkes med ! og årsaken, og så lenge noen ikke kunne kjøre, avslutter doctor med hvor mange av serverens sjekker som ikke fant noe, og hvor mange som ikke kunne kjøre, aldri **Everything looks right.** Hver av disse sjekkene får noen sekunder, så OneUptime svarer innen de 10 doctor venter: En database som tar imot tilkoblinger, men ikke svarer i tide, merkes med ✗ som for treg, og en sjekk som gikk ut på tid, merkes med ! som en som ikke kunne kjøre. Når OneUptime ikke svarer doctor i det hele tatt, som når en database henger, merkes også det med ✗, med kommandoen som viser appens logg. Linjer merket med • er greie å vite, men ingen feil, og telles ikke med: hvilke produkter som er slått av på denne serveren, og hvor det ble valgt, og sjekkene som ikke kunne kjøre fordi en database de trenger, ikke svarer. Et navn i `SERVER_PRODUCTS` som OneUptime ikke kjenner, merkes med ! som verdt en titt. `npm start` slutter med de samme sjekkene og nevner bare det som trenger oppmerksomhet. Doctor advarer også når Docker ikke starter ved oppstart, så OneUptime ikke ville komme tilbake etter en omstart, og merker med • en server der den ikke kan avgjøre det.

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

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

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

Forespørslene har ingen hemmelig header, så opprett monitoren i et prosjekt som ikke [krever en hemmelighet ved hver forespørsel](/docs/monitor/incoming-request-monitor#krev-en-hemmelighet-ved-hver-forespørsel): Et som gjør det, svarer dem med `401`.

### Sjekk adressen

`https://<HOST>/status/health` svarer `200` så lenge ingenting på **OneUptime-tilstand** må rettes, og `503` så lenge noe må det, eller så lenge OneUptime ikke kan avgjøre det. Den krever ingen innlogging, så den sier ikke mer enn `ok`, `degraded` eller `unknown`. Pek en HTTP-monitor mot den. For å overvåke én del om gangen:

| Adresse | Svarer `200` så lenge |
| --- | --- |
| `/status/health` | Ingenting på **OneUptime-tilstand** må rettes. |
| `/status/ready` | Appen er klar og når PostgreSQL og Valkey. |
| `/status/database` | PostgreSQL svarer. |
| `/status/global-cache` | Valkey svarer. |
| `/status/analytics-database` | ClickHouse svarer. |

En adresse svarer bare så lenge serveren gjør det: Når hele serveren er nede, er det bare stillheten fra heartbeatet som sier fra. Bruk begge.

OneUptimes bakgrunnsjobber sjekker hva den ser av seg selv hvert 5. minutt, og beholder det de finner i 90 dager. **OneUptime-tilstand** viser den siste sjekken, med siden når hvert problem har vært der og hva som er ryddet opp de siste 24 timene, og siden Historikk viser de siste 30 dagene: når hvert problem begynte, når det forsvant, og hver dags andel av sjekker som ikke fant noe å rette. Historikken viser også hva som er endret på serveren: hver `app`- eller `worker`-prosess som startet, med versjonen den kjører, hver versjonsendring, hver migreringskjøring og hver lagring av serverinnstillingene, med navnene på innstillingene og hvem som lagret dem, aldri verdiene. Et problem som begynte innen 2 timer etter en versjonsendring, en innstillingsendring eller en migreringskjøring, vises sammen med den. Hvis den siste sjekken er mer enn 15 minutter gammel, sier begge sidene fra: Sjekk at tjenesten `app`, eller tjenesten `worker` i skalerings-overlegget, kjører. Knappen Sjekk på nytt på siden, `npm run doctor` og `diagnose.sh` sjekker alltid med en gang.

Når appen starter, venter den på PostgreSQL, Valkey og ClickHouse til hver av dem svarer, i stedet for å starte på nytt. Hver gang den prøver igjen, skriver den i loggen hvilken den venter på, hvorfor, og hva du bør sjekke. Doctor viser samme årsak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Rett det linjen nevner, og kjør så `npm start`. Skal appen heller stoppe etter en viss tid, setter du `DATASTORE_BOOT_WAIT_TIMEOUT_MS` i `config.env` til den tiden i millisekunder.

En feil som appens kode ikke fanger, stopper appen, og Docker starter den igjen: appen kan ikke vite hva feilen etterlot halvferdig. Før den stopper, bruker den opptil 10 sekunder på å gjøre ferdig det den kan. Loggen har da en linje som starter med `Uncaught exception` og sier hvor i koden feilen skjedde. `npm run doctor -- --logs` viser den. Sett `EXIT_ON_UNCAUGHT_EXCEPTION=false` i `config.env` for heller å holde appen i gang etter en slik feil.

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
Den medfølgende PostgreSQL lagrer dataene sine i volumet `postgres`, på serverens egen disk, som disksjekken for ClickHouse allerede overvåker. Når PostgreSQL har en egen disk, setter du `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` til størrelsen (`500G`, `500Gi` eller byte) og kjører `npm start`: **OneUptime-tilstand** sier da hvor full den er, medregnet alle databaser og WAL, verdt en titt fra 80 % brukt og noe som må rettes fra 90 %, og **Helse > Kapasitet** sender også e-post til hovedadministratorene. Sett den på nytt når du utvider disken.

En replikeringsslot som ingenting bruker – en standby som ble fjernet, et verktøy for sikkerhetskopiering eller change data capture som stoppet – beholder hvert WAL-segment siden den sist ble brukt. OneUptime-tilstand nevner en som beholder mer enn 1 GB, med kommandoen som sletter den. Slett den bare når ingenting trenger den lenger:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Når PostgreSQL avviser en skriving fordi disken er full, sier OneUptime-tilstand fra i 10 minutter etter den siste, enten størrelsen er satt eller ikke, og når PostgreSQL ikke lenger svarer, sier den at disken stoppet den.
:::

:::details Du trenger DEBUG-linjene til én tjeneste
Åpne **OneUptime-tilstand > Diagnoselogger** i Admin Dashboard, og hev loggnivået til én tjeneste: appen, workeren (de kritiske workerne med den), telemetry writeren, de globale sondene eller den globale Runneren. Velg et nivå og hvor lenge: 15 minutter, 1 time eller 4 timer. Ingenting starter på nytt, så det du feilsøker, forblir som det er. Appen, workeren og telemetry writeren logger på det nivået innen 10 sekunder; de medfølgende sondene og den globale Runneren gjør det fra neste innsjekking, innen et minutt. Hver går tilbake til `LOG_LEVEL` av seg selv når tiden er ute, eller når du velger **Tilbake til LOG_LEVEL nå**. **Instanslogger** registrerer hvem som hevet hvilket nivå, og når det gikk tilbake. DEBUG-linjer kan inneholde sensitive data, så hev nivået bare så lenge du trenger det.

For å holde én tjeneste på et eget nivå setter du variabelen dens i `config.env` og kjører `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` eller `GLOBAL_RUNNER_LOG_LEVEL`, og med `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` og `TELEMETRY_WRITER_LOG_LEVEL`. Tom følger hver av dem `LOG_LEVEL`.
:::

:::details En feilmelding oppgir en referanse
Referansen, som `1a2b3c4d`, er starten på ID-en til forespørselen som feilet, og OneUptimes svar på den forespørselen oppgir hele ID-en i headeren `X-Request-Id`. Ingressen og appen skriver begge ID-en på sine linjer for forespørselen: ingressen på slutten av tilgangslinjen sin, som `req=` og ID-en, og appen etter tidspunktet og nivået på hver linje den skriver mens den svarer, som `[ref 1a2b3c4d]`. Appen skriver en feil med stakken sin, på en egen linje som nevner referansen, så et søk i begge loggene etter referansen viser hva som feilet og hvor:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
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

# Docker Compose

Draai een volledige, gratis OneUptime-instantie op één Linux-server met Docker Compose. Deze pagina brengt u van een nieuwe server naar een draaiende instantie en behandelt daarna HTTPS, het beveiligen voor productie, back-ups, updates en verwijderen. Wilt u in plaats daarvan aan de code van OneUptime zelf werken, zie dan [Lokale ontwikkeling](/docs/installation/local-development).

:::cards
- [OneUptime installeren](#oneuptime-installeren): Van een nieuwe server naar uw eerste account in vijf stappen.
- [HTTPS instellen](#https-instellen): Laat OneUptime een certificaat halen, of zet uw eigen proxy ervoor.
- [Checklist voor productie](#checklist-voor-productie): Wat geregeld moet zijn voordat er echt verkeer binnenkomt.
- [OneUptime bijwerken](#oneuptime-bijwerken): Overstappen op de nieuwste release.
:::

## Hoe het werkt

Docker Compose draait elk onderdeel van OneUptime als container op uw server. Al het verkeer komt binnen via de container `ingress`, die het naar de `app` doorstuurt. De app bewaart zijn gegevens in PostgreSQL, ClickHouse en Valkey. Een meegeleverde sonde voert de controles van uw monitors uit en meldt de resultaten terug via de ingress.

```mermaid title="De Docker Compose-installatie"
flowchart TB
    Users["Gebruikers en agents"]
    Proxy["Uw reverse<br/>proxy, optioneel"]
    Targets["Sites die u bewaakt"]
    subgraph Server["Uw server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Gegevensopslag"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"zonder proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|resultaten| Ingress
    Runner -->|taken| App
    Probe -->|controles| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Service | Image | Wat hij doet |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Ontvangt al het verkeer op poort 80 en 443 en stuurt het door naar de app. Levert HTTPS als OneUptime het certificaat beheert. |
| `app` | `oneuptime/app` | Het dashboard, de API, statuspagina's, de opname van telemetrie en de achtergrondworkers. |
| `probe-1` | `oneuptime/probe` | Een globale sonde die de controles van uw monitors uitvoert. Hij gebruikt het netwerk van de host. |
| `global-runner` | `oneuptime/runner` | De meegeleverde globale Runner, die de JavaScript-stappen van runbooks en de codecorrecties van OneUptime AI voor elk project uitvoert. |
| `postgres` | `postgres:17` | Configuration and state: monitors, incidents, users. Stored in the `postgres` volume. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetrie: logs, metrics, traces en exceptions. Opgeslagen in het volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache en wachtrijen. Hij bewaart niets op schijf, tenzij u `VALKEY_APPEND_ONLY=yes` instelt: dan bewaart hij wachtende jobs en ontvangen telemetrie bij een herstart in het volume `valkey`. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> De service `valkey` draait [Valkey](https://valkey.io), de BSD-gelicentieerde fork van Redis 7.2, geconfigureerd via de instellingen `VALKEY_*` in `config.env`. Elke server die het Redis-protocol spreekt, werkt — wijs `VALKEY_HOST` naar een beheerde Redis als u dat liever hebt. Tot 13.0.0 heetten deze instellingen `REDIS_*`; de oude namen worden nog steeds gelezen, de container luistert nog steeds naar de hostnaam `redis`, en `npm run update` herschrijft ze niet, dus een oudere `config.env` hoeft niet te worden aangepast.

Gebruik voor productie op grote schaal, of als u hoge beschikbaarheid nodig hebt, in plaats daarvan de [Helm-chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) op Kubernetes: Docker Compose draait van elke service één exemplaar op één server. Zie [OneUptime verhuizen](/docs/installation/move) om een installatie met haar gegevens en sleutels over te zetten.

## Vereisten

Kies de grootte van de server op basis van wat u erop gaat draaien. Telemetrie (logs, metrics, traces) bepaalt het geheugen en de schijf; zie [Sizing en capaciteitsplanning](/docs/installation/sizing) zodra u uw volumes kent.

| | Aanbevolen | Minimum voor een homelab |
| --- | --- | --- |
| **Geheugen** | 16 GB | 8 GB |
| **CPU** | 8 cores | 4 cores |
| **Schijf** | 400 GB | 20 GB |
| **Systeem** | Ubuntu 22.04, of een ander Linux op basis van Debian, Ubuntu of RHEL | Hetzelfde |
| **Architectuur** | x86-64 (`amd64`) of ARM (`arm64`) | Hetzelfde |

Het minimum voor een homelab is geschikt voor persoonlijk en experimenteel gebruik — sommigen draaien OneUptime op een Raspberry Pi.

Docker bewaart de databases van OneUptime onder zijn data-root, `/var/lib/docker`, op de systeemschijf, tenzij u die verplaatst. Is de grote schijf van de server een andere, zie dan vóór de eerste start [De gegevens van OneUptime op een eigen schijf zetten](#de-gegevens-van-oneuptime-op-een-eigen-schijf-zetten).

U hebt ook nodig:

- **Docker** met de plugin **Docker Compose v2** (het commando `docker compose`).
- **Git**, om OneUptime op te halen.
- **Node.js en npm**, die de scripts `npm start` en `npm run update` uitvoeren die om Docker Compose heen zijn gebouwd.
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| Hostpoort | Gebruikt door | Instelling | Waarvoor |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Het dashboard, de API, de opname van telemetrie en de validatie door Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS voor uw instantie als OneUptime het certificaat beheert, en voor statuspagina's en dashboards op eigen domeinen. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Laat `npm run backup` en `restore.sh` PostgreSQL bereiken vanaf de server zelf. Hij is alleen op `127.0.0.1` gepubliceerd. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | De eigen server van de sonde. Niets buiten de server heeft hem nodig. |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. The probe has no privilege for a port below 1024, so on most servers it cannot open this one: set a port above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM override, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

Er is ook een [video-uitleg](https://youtu.be/j1SWmMW2oL4) van de installatie.

## OneUptime installeren

Op een nieuwe Ubuntu-, Debian- of op RHEL gebaseerde server kan één commando de stappen hieronder voor u uitvoeren. Het installeert Docker, Git en Node.js waar ze ontbreken, kloont de release-branch naar een map `oneuptime`, vraagt naar het adres dat mensen gaan gebruiken en voert `npm start` uit:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Het vraagt ook naar het e-mailadres en wachtwoord van het beheerdersaccount en naar uw mailserver; beide kunt u met Enter overslaan. Zodra OneUptime draait, voert het `npm run finish-setup` uit. Dat controleert het beheerdersaccount, HTTPS, e-mail met een test-e-mail aan de beheerder, de sonde en de back-ups, en wacht een paar minuten op wat vanzelf komt, zoals het certificaat van Let's Encrypt. Het eindigt met één samenvatting die voor alles wat nog niet klaar is zegt wat u moet doen. Voer `npm run finish-setup` uit in de map `oneuptime` om opnieuw te controleren.

Om zonder vragen te installeren, bijvoorbeeld vanuit cloud-init, geeft u de antwoorden als omgevingsvariabelen. De opmerkingen bovenaan het installatiescript noemen ze allemaal. Dit commando richt HTTPS met Let's Encrypt, het beheerdersaccount en e-mail in en zet registratie uit:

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

Op een server met systemd laat het installatieprogramma Docker ook bij elke opstart starten (`systemctl enable docker`), zodat OneUptime na een herstart terugkomt.

Zo draait u OneUptime in productie: het installatieprogramma zet de [volledige installatie vanuit de repository](#volledige-installatie-vanuit-de-repository) hieronder op, die `npm run update`, `npm run backup`, `npm run restore` en `npm run doctor` draaiende houden. De [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs) is om OneUptime uit te proberen.

### Zelfstandige snelstart (geen clone, geen Node.js)

De snelstart draait OneUptime vanuit één bestand, om het uit te proberen: gebruik voor een server waarop u rekent het installatieprogramma hierboven. De snelstart heeft geen van de hulpmiddelen van de volledige installatie:

- `npm run update`, dat nieuwe instellingen toevoegt, gewijzigde standaardwaarden instelt en stopt voordat een update een hoofdversie overslaat: [De snelstart bijwerken](#de-snelstart-bijwerken) downloadt in plaats daarvan het bestand opnieuw.
- `npm run backup` en `npm run restore`, en wat Serverinstelling in het Admin Dashboard van hun back-ups toont: [Een back-up van de snelstart maken](#een-back-up-van-de-snelstart-maken) doet het met de hand.
- `npm run doctor`, en de controles die `npm start` doet voor en nadat het OneUptime start: de snelstart heeft hieronder een eigen doctor.
- Geheugenlimieten afgestemd op de server: stel ze bij minder dan 16 GB geheugen zelf in `.env` in, zoals de kop van het bestand laat zien.
- De overlay voor weinig RAM en de schaal-overlay, de meegeleverde ClamAV en het append-only-bestand van Valkey (`VALKEY_APPEND_ONLY`).
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.
- A certificate authority of your own (`TRUSTED_CA_CERTIFICATES_FILE`): the quickstart mounts no file of them.

Als u Docker met de Compose v2-plugin al hebt en OneUptime wilt starten zonder de repository te klonen of Node.js op de host te installeren, downloadt u het zelfstandige bestand `compose.quickstart.yml`, met het seccomp-profiel van de sonde ernaast, en start u het in die map:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Bij de eerste start genereert `init-secrets` willekeurige 256-bits geheimen in blijvende Docker-volumes zodat herstarts ze automatisch hergebruiken, en de ClickHouse-configuratie is rechtstreeks in het Compose-bestand opgenomen. De sonde draait de browsers van uw synthetische monitors afgeschermd zoals in de volledige installatie, met het seccomp-profiel in `compose.quickstart.seccomp.json`: houd het in dezelfde map, anders stopt de start voordat er iets verandert.

Plaats om een eigen `HOST`, HTTPS, poorten, e-mail of eigen geheimen in te stellen een standaard `.env`-bestand naast `compose.quickstart.yml` en voer opnieuw `docker compose -f compose.quickstart.yml up -d` uit. Elke instelling die [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) heeft voor de app, de ingress, de sonde en de runner werkt daar, met dezelfde standaardwaarde als in de volledige installatie. Zet een waarde met een `$` of een `#` erin tussen enkele aanhalingstekens, zoals `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: zonder die leest Compose de `$` als het begin van een variabele en de `#` als het begin van een opmerking.

Maak daarna het beheerdersaccount aan met de registratielink die de app naar zijn log schrijft zodra hij draait: alleen die link, met het installatietoken van de server, kan het eerste account aanmaken. Zo vindt u hem:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Werkt er iets niet, voer dan de doctor van de snelstart uit naast `compose.quickstart.yml`. Hij draait op het eigen image van OneUptime, op het netwerk van de snelstart, en heeft dus de repository noch Node.js nodig:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Hij controleert of PostgreSQL, Valkey en ClickHouse antwoorden en of de app klaar is, vraagt OneUptime wat het van zichzelf ziet, zoals `npm run doctor` doet, en somt op wat er mis is, het ernstigste eerst, elk met de oplossing. Hij eindigt met code `1` als iets met ✗ moet worden opgelost, en neemt `--json` en `--quiet` aan zoals `npm run doctor`. Hij ziet de containers zelf niet en zegt dat u daarvoor `docker compose -f compose.quickstart.yml ps` uitvoert, tenzij u hem voor die run de Docker-socket geeft, alleen-lezen:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

### Volledige installatie vanuit de repository

:::steps
### Kloon de release-branch

De branch `release` bevat de bestanden van de nieuwste release.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Maak config.env aan

Alle instellingen van OneUptime staan in `config.env`. Begin met het voorbeeld:

```bash
cp config.example.env config.env
```

`config.env` gaat elk wachtwoord en elke sleutel van uw installatie bevatten. `npm start` maakt het bestand alleen voor u leesbaar en schrijfbaar (modus `600`) voordat het ze erin schrijft, en waarschuwt voor een `config.env` die andere gebruikers van de server kunnen lezen. Zie [Geheimen in uw geheimenopslag bewaren](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

`config.example.env` somt de instellingen op die de meeste installaties wijzigen. Elke andere instelling die de server van OneUptime leest, werkt ook in `config.env`, zoals `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` voor de limiet op aanmeldpogingen: `npm start` geeft die door aan OneUptime, en een instelling die u niet instelt, houdt haar standaardwaarde.

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

`npm start` waarschuwt voor een naam in `config.env` die geen enkel deel van OneUptime leest, en noemt de instelling die u waarschijnlijk bedoelde:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Het is alleen een waarschuwing: OneUptime start. `npm run doctor` zegt hetzelfde, met de oplossing. De sondes en de runner die Docker Compose start, lezen hun eigen instellingen `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` en `GLOBAL_RUNNER_...`; om een van hen een andere instelling te geven, voegt u die toe aan de `environment` van die service in een `docker-compose.override.yml`.

### Stel de hostnaam in

Open `config.env` en stel `HOST` in op de domeinnaam of het IP-adres waarmee mensen OneUptime bereiken, zonder `http://`. Houd `localhost` alleen aan om OneUptime op uw eigen computer uit te proberen. Een IPv6-adres staat net als in een webadres tussen vierkante haken, met een eventuele poort erachter: `HOST=[2001:db8::1]:8080`.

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
Vervang vóór de eerste start zelf de tijdelijke geheimen, zoals [Genereer willekeurige geheimen](#genereer-willekeurige-geheimen) laat zien: alleen `npm start` doet dat voor u.
:::

`npm start` controleert eerst de server: Docker, het geheugen, de schijfruimte, de poorten die OneUptime gebruikt en `HOST`. Het stopt bij alles wat OneUptime zou verhinderen te werken, en zegt wat u moet wijzigen. Daarna geeft het elk tijdelijk geheim in `config.env` een eigen willekeurige waarde, start OneUptime en wacht tot elk onderdeel antwoordt. De eerste start duurt enkele minuten, terwijl Docker de images downloadt en OneUptime zijn databases aanmaakt. Het eindigt met **OneUptime is up!** en het adres om te openen.

### Maak het eerste account aan

Open de registratielink die `npm start` na **OneUptime is up!** toont, zoals `http://localhost/accounts/register?setup=...`, en maak een account aan. Het eerste account van een nieuwe instantie wordt de hoofdbeheerder ervan, die het Admin Dashboard op `/admin` kan openen. Alleen een link met het installatietoken van de server, `ONEUPTIME_SETUP_TOKEN` in `config.env`, kan dat account aanmaken: een registratie zonder het token wordt geweigerd, zodat niemand die uw server als eerste vindt zichzelf er beheerder van kan maken. `npm run status-check` toont de link opnieuw. Zodra de server een account heeft, wordt het token niet meer gebruikt.

Om het account zonder browser aan te maken, stelt u vóór de eerste start `ONEUPTIME_FIRST_ADMIN_EMAIL` en `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 tot 100 tekens) in `config.env` in: OneUptime maakt het account aan terwijl het start, en daarna kunt u het wachtwoord uit `config.env` verwijderen. Het installatieprogramma op `https://oneuptime.com/install.sh` vraagt ernaar.

Iedereen die de pagina kan bereiken, kan zich na u registreren. Om dat te voorkomen, opent u het Admin Dashboard, gaat u naar **Instellingen > Authenticatie** en schakelt u **Registratie toestaan** uit. Mensen die u voor een project uitnodigt, kunnen nog steeds hun account aanmaken. Om registratie vanaf de eerste start uit te hebben, zet u daarvóór `DISABLE_SIGNUP=true` in `config.env`: OneUptime leest het één keer, zolang de server nieuw is, en daarna beslist de schakelaar.

Maak daarna de server af op `/admin/setup`, waar e-mail, sms en oproepen worden ingesteld en getest: zie [De server afmaken](/docs/installation/self-hosting-guide#de-server-afmaken).
:::

### Genereer willekeurige geheimen

`config.example.env` levert elk geheim als tijdelijke waarde die openbaar op GitHub staat. `npm start` geeft elk ervan een eigen willekeurige waarde voordat het iets start, en noemt de instellingen die het heeft ingevuld:

| Instelling | Wat ze beschermt |
| --- | --- |
| `ONEUPTIME_SECRET` | Aanroepen tussen de eigen services van OneUptime. |
| `ENCRYPTION_SECRET` | De geheimen die OneUptime opslaat, zoals integratietokens en SMTP-wachtwoorden, en de aanmeldtokens die het uitgeeft. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | De drie gegevensopslagen. |
| `REGISTER_PROBE_KEY` | Het registreren van sondes bij uw instantie. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | De globale sondes die Docker Compose kan draaien (`probe-1` draait standaard). |
| `GLOBAL_RUNNER_KEY` | De meegeleverde globale Runner, die de JavaScript-stappen en AI-codefixes van alle projecten uitvoert. |
| `ONEUPTIME_SETUP_TOKEN` | Het aanmaken van het eerste account van een nieuwe server, zijn beheerder: alleen een registratielink met dit token kan dat. Niet meer gebruikt zodra de server een account heeft. |

> [!IMPORTANT]
> Houd de geheimen aan zodra OneUptime is gestart. PostgreSQL neemt zijn wachtwoord alleen over bij het aanmaken van zijn database, en `ENCRYPTION_SECRET` later enkel wijzigen maakt elke waarde die met de oude is versleuteld onleesbaar: roteer het in plaats daarvan met `npm run rotate-encryption-secret`, dat elke opgeslagen waarde opnieuw versleutelt met de nieuwe sleutel. Daarom stelt `npm start` `DATABASE_PASSWORD` en `ENCRYPTION_SECRET` alleen in bij een nieuwe installatie, voordat PostgreSQL zijn database aanmaakt.

Met de Docker CLI maakt u `config.env` alleen voor u toegankelijk en vervangt u de tijdelijke waarden zelf vóór de eerste start:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Het laatste commando geeft `0`: er is geen tijdelijke waarde meer over. De lus gebruikt GNU `sed`, dat elke Linux-server heeft en dat de modus van het bestand behoudt.

## HTTPS instellen

OneUptime levert gewoon HTTP totdat u een van twee manieren kiest om HTTPS toe te voegen:

| | OneUptime een certificaat laten halen | Uw eigen reverse proxy gebruiken |
| --- | --- | --- |
| **TLS eindigt bij** | De `ingress` van OneUptime, met een gratis Let's Encrypt-certificaat dat hij zelf vernieuwt | Uw proxy: Caddy, Nginx of een load balancer |
| **U hebt nodig** | Een openbare domeinnaam die naar de server wijst, en poorten 80 en 443 bereikbaar vanaf internet | Een proxy en een certificaat voor uw domein |
| **Instellingen** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statuspagina's op eigen domeinen** | Werken zonder extra instellingen | Uw proxy moet die domeinen ook bedienen |

Als u statuspagina's of dashboards op eigen domeinen zet, is OneUptime TLS laten afhandelen de eenvoudigste opzet: de ingress bestelt de certificaten van die domeinen zelf en levert ze uit.

Met `HTTP_PROTOCOL=https` bouwt OneUptime HTTPS-links, houdt het aanmeldcookies op HTTPS en vraagt het browsers om uw `HOST` alleen via HTTPS te bereiken. Een browser houdt zich daar een jaar aan, op elke poort van die naam. Moet `HOST` ooit weer via gewoon HTTP antwoorden, zet dan een tijd van tevoren `HSTS_MAX_AGE_SECONDS=0` in `config.env`: browsers vergeten de regel bij hun volgende bezoek.

### OneUptime een certificaat laten halen

:::steps
#### Wijs uw domein naar de server

Maak voor uw domein een DNS-record `A` (of `AAAA` voor IPv6) aan, met het openbare IP-adres van de server als waarde. Met een `AAAA`-record zet u ook IPv6 aan voor OneUptime: zie [Adressen van bezoekers](#adressen-van-bezoekers).

#### Schakel het aanvragen van certificaten in

Stel deze waarden in `config.env` in:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` moet een domeinnaam zijn: OneUptime kan geen certificaat krijgen voor een IP-adres of voor `localhost`. `npm start` genereert `LETS_ENCRYPT_ACCOUNT_KEY` automatisch als deze leeg blijft, en `LETS_ENCRYPT_NOTIFICATION_EMAIL` ontvangt verlengingsmeldingen van Let's Encrypt.

#### Herstart met de nieuwe instellingen

```bash
npm start
```

#### Open uw instantie via HTTPS

Open `https://oneuptime.example.com`. OneUptime bestelt het certificaat bij het starten, controleert het daarna elk uur en vernieuwt het als er minder dan 30 dagen over zijn. Totdat het eerste certificaat binnen is, meestal binnen enkele minuten, levert de ingress een tijdelijk zelfondertekend certificaat en waarschuwt uw browser u.
:::

### Uw eigen reverse proxy gebruiken

Deze stappen draaien de proxy op dezelfde server als OneUptime. Draait uw proxy op een andere machine, sla dan de eerste stap over, wijs de proxy naar poort 80 van deze server en laat met de firewall van uw cloudprovider alleen de proxy poort 80 en 443 bereiken: een bezoeker die OneUptime buiten de proxy om bereikt, kan het adres kiezen waarop OneUptime hem telt.

:::steps
#### Haal de ingress van poort 80 en 443 af

De proxy heeft poort 80 en 443 nodig, dus verplaats de ingress naar andere poorten, alleen gepubliceerd op het loopbackadres `127.0.0.1` van deze server, zodat bezoekers OneUptime alleen via uw proxy bereiken:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

The last line keeps OTLP over gRPC on the loopback address too. [Through your own proxy](#through-your-own-proxy) passes it on from your proxy.

De sonde gebruikt het netwerk van de host en bereikt OneUptime via `http://localhost`. `npm start` verplaatst hem naar de nieuwe poort van de ingress, `http://localhost:8080`, en meldt dat.

#### Vertel OneUptime dat het achter een proxy staat

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` laat de links die OneUptime bouwt HTTPS gebruiken. `TRUSTED_PROXY_HOPS=2` telt uw proxy en de ingress van OneUptime, zodat OneUptime voor IP-allowlists en rate limits het echte adres van de bezoeker leest. Tel er een bij voor elke volgende proxy die iets toevoegt aan `X-Forwarded-For`, zoals een CDN of een load balancer.

#### Herstart OneUptime op de nieuwe poorten

```bash
npm start
```

`npm start` controleert OneUptime waar de ingress nu luistert, `127.0.0.1:8080`, en eindigt met **OneUptime is up!**

Alleen deze server bereikt de ingress nu. De ingress stuurt verzoeken door op basis van de hostnaam: alleen `HOST` en `localhost` bereiken de hele applicatie, en elke andere naam, ook het adres `127.0.0.1`, wordt behandeld als domein van een statuspagina. Daarom geeft uw proxy `HOST` door, de naam waar de browser om vroeg, roept de sonde `http://localhost:8080` aan, en maakt de controle waarmee `npm start` eindigt, net als `npm run doctor`, verbinding met `127.0.0.1:8080` met de hostnaam `localhost:8080`.

#### Configureer de proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy haalt en vernieuwt het certificaat zelf, stuurt HTTP door naar HTTPS en laat WebSocket-verbindingen door. Laad Caddy opnieuw nadat u het bestand hebt gewijzigd, bijvoorbeeld met `sudo systemctl reload caddy`.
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
De certificaatpaden zijn de plekken waar Certbot een Let's Encrypt-certificaat neerzet; gebruik de paden van uw eigen certificaat als het ergens anders vandaan komt. Controleer het bestand en laad Nginx opnieuw met `sudo nginx -t && sudo systemctl reload nginx`.
:::

Beide sturen `X-Forwarded-Proto` mee, dat OneUptime vertelt dat een bezoeker via HTTPS kwam. Elke andere proxy moet het ook sturen, anders blijven de aanmeldcookies van statuspagina's en dashboards op uw eigen domeinen niet op HTTPS.

#### Open uw instantie via de proxy

Open `https://oneuptime.example.com`. U zou de aanmeldpagina van OneUptime moeten zien, geleverd met het certificaat van uw proxy.
:::

> [!NOTE]
> OTLP over HTTP (`/otlp`) reaches OneUptime through your proxy as it is. For OTLP over gRPC, have your proxy pass it on to port 4317: see [Through your own proxy](#through-your-own-proxy).

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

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
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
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

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Adressen van bezoekers

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| Opstelling | Instelling |
| --- | --- |
| Mensen bereiken OneUptime via IPv6, bijvoorbeeld via een `AAAA`-record | IPv6 op het netwerk van OneUptime, in `docker-compose.override.yml` |
| Uw eigen reverse proxy staat voor OneUptime | `TRUSTED_PROXY_HOPS=2`, met de ingress gepubliceerd op `127.0.0.1` (zie [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken)) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

Zonder IPv6 op het netwerk van OneUptime geeft Docker elke bezoeker die via IPv6 komt vanaf een eigen adres door aan OneUptime, en OneUptime telt hen allemaal als één bezoeker: de mislukte aanmeldingen van één persoon kunnen de anderen buitensluiten. IPv6 aanzetten vraagt Docker Engine 27 of nieuwer (`docker version` toont de uwe).

:::steps
### Zet IPv6 aan

Maak `docker-compose.override.yml` aan naast `docker-compose.yml`, of voeg dit toe aan het bestand dat u al hebt; `npm start` en `npm run update` lezen het:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Herstart OneUptime

```bash
npm stop
npm start
```

OneUptime stopt en start opnieuw, met IPv6 op zijn netwerk. Uw gegevens blijven bewaard. Docker kan geen netwerk verwijderen waaraan nog een eigen container gekoppeld is, zoals een reverse proxy: ontkoppel die eerst van het netwerk van OneUptime en koppel hem daarna weer. Stopt `npm start` met `has active endpoints`, ontkoppel hem dan en voer `npm stop` en `npm start` opnieuw uit.

### Controleer het netwerk

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Het toont `"EnableIPv6": true,`.
:::

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

Als meerdere mensen zich aanmelden vanaf één privénetwerkadres, meldt de pagina **OneUptime-gezondheid** van het Admin Dashboard dat, met de instelling die het verandert.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime with the proxy

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Checklist voor productie

Docker Compose draait van elke service één exemplaar op één server, wat past bij kleine teams en homelabs. Loop deze lijst door voordat u erop gaat vertrouwen.

| Onderdeel | Wat te doen |
| --- | --- |
| **Geheimen** | Geen enkele waarde in `config.env` is nog een tijdelijke waarde `please-change-this-to-random-value`. Zie [Genereer willekeurige geheimen](#genereer-willekeurige-geheimen), en [Wijzig het databasewachtwoord](#wijzig-het-databasewachtwoord) voor een installatie die startte met de tijdelijke waarde in `DATABASE_PASSWORD`. Alleen u kunt `config.env` lezen: `npm run doctor` meldt het als andere gebruikers van de server dat kunnen, en `npm run doctor -- --fix` verandert dat. Zie [Geheimen in uw geheimenopslag bewaren](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
| **HTTPS** | Mensen bereiken OneUptime via HTTPS en `HTTP_PROTOCOL=https` is ingesteld. Zie [HTTPS instellen](#https-instellen). |
| **Registraties** | Zodra uw team accounts heeft, schakelt u **Registratie toestaan** uit onder **Instellingen > Authenticatie** in het Admin Dashboard. |
| **Inloglinks** | De inlogpagina biedt aan mensen een link te mailen waarmee ze inloggen, en daarvoor is een mailserver nodig. Wilt u dat niet, schakel dan **Inloggen met een gemailde link toestaan** uit onder **Instellingen > Authenticatie** in het Admin Dashboard. Zie [Inloggen met een gemailde link](/docs/introduction/your-account#inloggen-met-een-gemailde-link). |
| **Firewall** | Alleen poort 80 en 443 (en SSH) staan open naar internet. OneUptime publiceert poort 5400 van PostgreSQL alleen op `127.0.0.1`. Sluit elke andere poort die u publiceert af met de firewall van uw cloudprovider: `ufw`-regels gelden niet voor poorten die Docker publiceert. |
| **Start bij het opstarten** | Docker start bij elke opstart, zodat OneUptime na een herstart terugkomt. Op een server met systemd geeft `systemctl is-enabled docker` `enabled`; is dat niet zo, voer dan `sudo systemctl enable docker` uit. Het installatieprogramma zet dit aan, en `npm start` en `npm run doctor` melden het als het uit staat. |
| **Adressen van bezoekers** | De pagina **OneUptime-gezondheid** van het Admin Dashboard meldt niet dat meerdere mensen zich aanmelden vanaf één adres. Zie [Adressen van bezoekers](#adressen-van-bezoekers). |
| **Back-ups** | PostgreSQL wordt elke dag geback-upt en de kopieën verlaten de server. Zie [Back-up en herstel](#back-up-en-herstel). Het terugzetten is geoefend: zie [Noodherstel](/docs/installation/disaster-recovery#terugzetten-oefenen). |
| **E-mail** | Er is een mailserver ingesteld onder **Instellingen > Meldingen > E-mails** in het Admin Dashboard, zodat OneUptime uitnodigingen en meldingen kan versturen. Zie [SMTP](/docs/emails/smtp). |
| **Schijf** | De vrije ruimte wordt bewaakt. ClickHouse groeit met de telemetrie die u bewaart (zie [Sizing en capaciteitsplanning](/docs/installation/sizing)); het log van elke container is begrensd op 50 MB (3 geroteerde bestanden). De data-root van Docker staat op een schijf met ruimte om te groeien: zie [De gegevens van OneUptime op een eigen schijf zetten](#de-gegevens-van-oneuptime-op-een-eigen-schijf-zetten). |
| **Updates** | OneUptime wordt minstens één keer per week bijgewerkt. Releases verschijnen vaak. Zie [OneUptime bijwerken](#oneuptime-bijwerken). |
| **Bewaking van buitenaf** | Iemand buiten OneUptime hoort het als het stopt. Zie [OneUptime van buitenaf bewaken](#oneuptime-van-buitenaf-bewaken). |
| **Eigen metrieken** | OneUptime stuurt zijn eigen metrieken, traces en logboeken naar iets buiten zichzelf dat erop waarschuwt. Zie [OneUptime bewaken](/docs/self-hosted/monitor-oneuptime). |
| **Hoge beschikbaarheid** | Als u die nodig hebt, stap dan over op de [Helm-chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) op Kubernetes. Zie [OneUptime verhuizen](/docs/installation/move). |

### Wijzig het databasewachtwoord

PostgreSQL houdt het wachtwoord waarmee het is aangemaakt, dus als u alleen `DATABASE_PASSWORD` in `config.env` wijzigt, sluit u OneUptime buiten zijn database. Om een installatie die startte met de tijdelijke waarde een eigen wachtwoord te geven, wijzigt u het tegelijk in PostgreSQL en in `config.env` en start u OneUptime daarna opnieuw:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Hebt u `DATABASE_BACKUP_PASSWORD` en `DATABASE_RESTORE_PASSWORD` ingesteld, geef ze dan ook de nieuwe waarde.

## Back-up en herstel

PostgreSQL bevat alles wat u configureert: monitors, incidenten, statuspagina's, gebruikers. `npm run backup` dumpt het naar een bestand in de map `Backups`, en `npm start` plant dat elke nacht in. De Enterprise Edition kan PostgreSQL en ClickHouse ook volgens een schema back-uppen naar uw eigen opslag, vanuit het Admin Dashboard: zie [Back-ups](/docs/installation/backups). [Noodherstel](/docs/installation/disaster-recovery) zegt hoeveel elke manier van back-uppen kan verliezen, en hoe u het terugzetten oefent.

:::steps
### Geef het back-upscript het databasewachtwoord

Laat `DATABASE_BACKUP_PASSWORD` leeg in `config.env` om automatisch `DATABASE_PASSWORD` te hergebruiken (of stel een apart wachtwoord in voor externe PostgreSQL).

### Voer de back-up uit

```bash
npm run backup
```

Het voert Docker rechtstreeks uit zonder `sudo` en schrijft `Backups/db-<date>T<time>Z-v<version>.backup`, genoemd naar het moment waarop het begon, in UTC, en naar de OneUptime-versie die hem maakte. Na een geslaagde back-up verwijdert het de back-ups die meer dan `BACKUP_KEEP_DAYS` dagen eerder zijn gemaakt (standaard 14; met 0 blijven ze allemaal bewaard), en het weigert te starten als de map minder ruimte heeft dan de grootte van de laatste back-up plus een vijfde, in plaats van de schijf te vullen waarop de database staat. Maak apart een back-up van `config.env` (vooral `ENCRYPTION_SECRET`, of het bestand dat `ENCRYPTION_SECRET_FILE` noemt). Voer het uit als de gebruiker die eigenaar is van `config.env`, of als root: niemand anders kan een afgeschermde `config.env` lezen.

Elke run vertelt OneUptime hoe die ging, zodat Serverinstelling in het Admin Dashboard laat zien wanneer de laatste back-up klaar was, en het zegt wanneer een back-up mislukte of de laatste meer dan een week oud is. Een run waarvan de dump mislukte, zegt dat en eindigt met een fout, zodat een cronjob het merkt.

Een back-up die mislukt, of een week lang geen back-up, is in OneUptime-gezondheid iets om op te lossen, en hoofdbeheerders horen het via hun [Storingsmeldingen](/docs/emails/email-providers#bericht-krijgen-als-e-mail-of-de-sondes-stoppen), en nog een keer zodra de back-ups weer werken.

### Controleer de nachtelijke back-up

`npm start` plant `npm run backup` elke dag om 03:00 in, in de tijd van deze server: met een systemd-timer, `oneuptime-backup.timer`, als het als root draait, anders in `/etc/cron.d/oneuptime-backup`, en anders in uw crontab. Elke geplande run schrijft wat hij deed naar `Backups/backup.log`, en laat naast zijn dump 2 GB vrij op de schijf (een tiende bij een schijf kleiner dan 20 GB): is er minder ruimte, dan maakt hij geen dump, en Serverinstelling meldt dat de back-up mislukte door gebrek aan schijfruimte. Waar het een systemd-timer is, ziet u hiermee wanneer hij de volgende keer draait:

```bash
systemctl list-timers oneuptime-backup.timer
```

In een crontab toont `crontab -l` hem. Om op een ander tijdstip een back-up te maken, stelt u `BACKUP_AT` in `config.env` in (zoals `BACKUP_AT=01:30`) en voert u `npm start` uit. Om het schema uit te zetten, stelt u `BACKUP_SCHEDULE=off` in en voert u `npm start` uit. `npm run doctor` meldt het als het schema ontbreekt of verouderd is, en `npm run doctor -- --fix` zet het terug. `npm start` plant niets in zolang de geplande back-ups van de Enterprise Edition aan staan, of zolang een eigen cronjob `npm run backup` uitvoert. `backup.sh` en `restore.sh` draaien vanuit hun eigen map, dus `bash /opt/oneuptime/backup.sh` werkt vanuit elke map.

### Controleer of een back-up kan worden teruggezet

Een back-up die is geschreven, is nog geen back-up die terug te zetten is. Voer dit uit om er een te controleren:

```bash
npm run backup -- --verify
```

Na de back-up zet het de dump terug in een tijdelijke PostgreSQL in Docker, met `pg_restore --exit-on-error`, telt het de projecten erin en verwijdert het de tijdelijke PostgreSQL. Niets wat OneUptime gebruikt, verandert. Laat de dump zich niet terugzetten, dan zegt de run waarom en eindigt hij met een fout, en de dump blijft bewaard. Stel `BACKUP_VERIFY=weekly` in `config.env` in, en de nachtelijke back-up controleert zijn dump één keer per week, en elke nacht na een controle die niet slaagde.

De controle heeft vrije schijfruimte nodig waar Docker zijn gegevens bewaart, voor een tweede kopie van de database. Is die er niet genoeg, of kan Docker de tijdelijke PostgreSQL niet starten, dan draait de controle niet: de run zegt waarom en eindigt met een fout, en de back-up blijft bewaard. Elke controle vertelt OneUptime hoe die ging, zodat Serverinstelling laat zien wanneer een back-up voor het laatst is teruggezet en hoelang het terugzetten duurde. Met `BACKUP_VERIFY=weekly` en geen geslaagde controle in 30 dagen meldt Serverinstelling dat niet is aangetoond dat de back-ups terug te zetten zijn.

### Kopieer de back-ups van de server af

Een back-up op dezelfde schijf als de database overleeft het verlies van die schijf niet.

Stel `BACKUP_OFFSITE_DESTINATION` in `config.env` in, en `npm run backup` kopieert elke back-up die het maakt daarheen, controleert of de kopie even groot is als de back-up, en verwijdert de kopieën daar die meer dan `BACKUP_KEEP_DAYS` dagen eerder zijn gemaakt, nooit de kopie die het net heeft gemaakt. Het kopieert met rclone, in het Docker-image `rclone/rclone`, dus er hoeft niets te worden geïnstalleerd. Blijft de instelling leeg, zoals bij levering, dan blijven de back-ups alleen op deze server. `BACKUP_OFFSITE_DESTINATION` is een van deze:

- `s3://my-bucket/oneuptime`: een map in een Amazon S3-bucket. Zet de regio van de bucket in `BACKUP_OFFSITE_REGION` (`us-east-1` als die leeg is), en een toegangssleutel in `BACKUP_OFFSITE_ACCESS_KEY_ID` en `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, of geen van beide op een server waarvan de instance-rol de bucket mag gebruiken.
- Hetzelfde in opslag die S3 spreekt, zoals MinIO, Cloudflare R2, Backblaze B2 of Wasabi, met het adres ervan in `BACKUP_OFFSITE_ENDPOINT`, zoals `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: een map op een server die u via SSH bereikt. Het pad loopt vanaf de root van die server, dus `sftp://backup@nas.example.com/~/oneuptime` is een map in de thuismap van `backup`, en `nas.example.com:2222` maakt verbinding met poort 2222. Het meldt zich aan met de privésleutel die `BACKUP_OFFSITE_SSH_KEY` noemt, anders `~/.ssh/id_ed25519`, `id_ecdsa` of `id_rsa`, en alleen bij een server waarvan de sleutel in `~/.ssh/known_hosts` staat: maak er één keer verbinding mee met `ssh` om hem daar te zetten. Dit zijn de bestanden van de gebruiker die de back-up uitvoert; de nachtelijke back-up draait als de gebruiker die `npm start` uitvoerde.
- `/mnt/nas/oneuptime`: een map op deze server, zoals een netwerkshare die daar is gekoppeld.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

De sleutel, of het SSH-account, moet daar bestanden kunnen schrijven, lezen, opsommen en verwijderen. `npm run doctor` doet elk daarvan met een testbestand en zegt welke mislukte, zodat een fout zich vóór de back-up van die nacht laat zien. De sleutels en de wachtwoordzin worden nooit getoond of naar `Backups/backup.log` geschreven. Alleen de PostgreSQL-back-up wordt gekopieerd: de ClickHouse-back-ups die hieronder worden beschreven niet.

Mislukt een kopie, dan blijft de back-up in de map `Backups`, zegt de run waarom en eindigt hij met een fout, en toont Serverinstelling de back-up als mislukt: het meldt dat de laatste back-up niet van de server af is gekopieerd. Anders meldt Serverinstelling of de laatste back-up van de server af is gekopieerd, of alleen op deze server staat.

Om ook `config.env` te kopiëren, met de `ENCRYPTION_SECRET` die het terugzetten nodig heeft, stelt u `BACKUP_OFFSITE_INCLUDE_CONFIG=true` in en een lange wachtwoordzin in `BACKUP_OFFSITE_PASSPHRASE`. Naast elke back-up wordt `config.env` gekopieerd, versleuteld met die wachtwoordzin, als `config-<date>T<time>Z-v<version>.env.enc`. Zo leest u het, met OpenSSL 1.1.1 of later, dat om de wachtwoordzin vraagt:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Bewaar de wachtwoordzin ergens anders dan op deze server, zoals in een wachtwoordmanager: zonder de wachtwoordzin is de kopie van `config.env` niet te lezen.
:::

Alleen de server zelf bereikt PostgreSQL: het antwoordt op poort 5400 van `127.0.0.1`. Om er vanaf een andere machine een back-up van te maken, opent u vanaf die machine een SSH-tunnel en maakt u daarna verbinding met de eigen poort 5400 van die machine:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details PostgreSQL publiceren op een adres in een privénetwerk
Moet een tool in uw privénetwerk PostgreSQL zonder tunnel bereiken, publiceer het dan ook op het adres van de server in dat netwerk, op een eigen poort. Maak `docker-compose.override.yml` aan naast `docker-compose.yml`; `npm start` en `npm run update` lezen het:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Zet het eigen privéadres van de server in plaats van `10.0.0.5`, nooit een openbaar adres, en geef PostgreSQL eerst een eigen wachtwoord (zie [Wijzig het databasewachtwoord](#wijzig-het-databasewachtwoord)). Voer daarna `npm start` uit, en PostgreSQL antwoordt ook op poort 5401 van dat adres.
:::

ClickHouse bewaart uw telemetrie in het Docker-volume `oneuptime_clickhouse`. Zo maakt u samen met PostgreSQL een back-up van ClickHouse:

- **Kleine installaties**: geef `--with-clickhouse` mee (`npm run backup -- --with-clickhouse`, of zet `BACKUP_CLICKHOUSE=true` in `config.env`) om elke ClickHouse-tabel naar `Backups/clickhouse-<date>T<time>Z-v<version>/` te exporteren.
- **Grote telemetrievolumes (native `BACKUP DATABASE`)**: stel `CLICKHOUSE_BACKUP_DESTINATION` in `config.env` in op de plek waar ClickHouse de back-up schrijft, en voer `npm run backup -- --clickhouse-native-backup` uit (of zet `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` bewaart hem in het volume `oneuptime_clickhouse`, zonder iets in te stellen; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` houdt hem buiten de server. ClickHouse schrijft hem gecomprimeerd, zonder rijen door het script te sturen.

`--with-clickhouse` slaat elke tabel die rijen bevat één keer op, niet de tabellen en views daarbovenop, die OneUptime zelf opnieuw aanmaakt. De rijen worden ongecomprimeerd geschreven, en een run wordt geweigerd als de map er geen ruimte voor heeft. Geen van beide manieren slaat de adres- en gebruikerskluizen van Beveiligingsgebeurtenissen op, die maar 30 dagen bijhouden wie een adres of gebruiker was.

In de bestemming van een native back-up wordt `{BACKUP}` de naam van de dump, zodat elke back-up een eigen plek heeft: ClickHouse overschrijft geen enkele back-up, en een bestemming met `{DAY}` mislukt een maand later, als de back-up van die dag er al staat. Een `File(...)`-back-up heeft ruimte nodig op de schijf van ClickHouse, en een run wordt geweigerd als er te weinig is; hij wordt samen met zijn dump verwijderd. Een back-up in S3 blijft staan tot de eigen levenscyclusregels van de bucket hem verwijderen. De sleutels staan nooit op een opdrachtregel of in wat de back-up toont.

Mislukt het ClickHouse-deel van een run, dan eindigt de run met een fout, en toont Serverinstelling de back-up als mislukt: het meldt dat er een back-up van PostgreSQL is gemaakt, maar dat de ClickHouse-back-up mislukte.

Om ClickHouse samen met PostgreSQL terug te zetten, voert u `npm run restore -- --with-clickhouse` uit. De export wordt teruggezet in een nieuwe ClickHouse-database, die pas daarna de plaats inneemt van die van OneUptime; die blijft bewaard als `oneuptime_old_<time>`, zonder zijn materialized views. Mislukt een stap, dan blijft de database van ClickHouse zoals hij was. Bent u tevreden met de teruggezette gegevens, verwijder dan de oude met het commando dat het terugzetten aan het eind toont.

Om in plaats daarvan een native back-up terug te zetten, voert u `npm run restore -- --clickhouse-native-restore` uit: die wordt op dezelfde manier teruggezet. De back-up schrijft zonder zijn sleutels op waar hij naartoe ging, naast de dump in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, dus een back-up in S3 wordt teruggezet met de sleutels in `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` zet hem ook terug als de back-up geen export heeft. Om er een van een andere plek terug te zetten, geeft u die op: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Om PostgreSQL terug te zetten, laat u PostgreSQL draaien en stelt u `DATABASE_RESTORE_*` in `config.env` in (een lege `DATABASE_RESTORE_PASSWORD` hergebruikt `DATABASE_PASSWORD`). Voer daarna `npm run restore` (of `bash restore.sh`) uit: het zet de nieuwste back-up in de map `Backups` terug, en voordat het iets vraagt, toont het wanneer die back-up is gemaakt, hoe oud hij is, zijn grootte en de versie die hem maakte, en somt het de vijf nieuwste op. Om een andere terug te zetten, geeft u die op: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, of zet u `DATABASE_RESTORE_FILENAME` op de naam ervan. Back-ups die een oudere release `db-<day of the month>.backup` noemde, worden op dezelfde manier teruggezet. Voordat het iets vraagt, controleert het ook of `ENCRYPTION_SECRET` de sleutel is waarmee de back-up is versleuteld, en stopt het als dat niet zo is: zet `ENCRYPTION_SECRET` op de waarde die het had op de installatie die de back-up maakte, en voer het daarna opnieuw uit.

Het terugzetten stopt OneUptime zelf en start het aan het eind weer, dus laat het draaien. Voordat het iets verandert, slaat het de database zoals hij is op in `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` slaat dit over). Het zet de back-up terug in een nieuwe database, brengt die naar de geïnstalleerde versie van OneUptime, en zet hem pas daarna op de plaats van de database van OneUptime, die het bewaart als `oneuptimedb_old_<time>`. Mislukt een stap, dan zegt het welke, en blijft de database van OneUptime zoals hij was. Bent u tevreden met de teruggezette gegevens, verwijder dan de oude database met het commando dat het terugzetten aan het eind toont.

Een back-up is terug te zetten op de versie van OneUptime die hem maakte, of op een nieuwere. Om terug te gaan naar een oudere versie, zet u `APP_TAG` in `config.env` op die versie en voert u eerst `npm run update` uit, en zet u daarna een back-up terug die die versie maakte. Met een eigen PostgreSQL (`DATABASE_RESTORE_HOST`) heeft de gebruiker ervan het recht nodig om databases aan te maken (`ALTER USER <user> CREATEDB;`), en moet hij eigenaar zijn van de database van OneUptime of superuser zijn.

> [!CAUTION]
> `restore.sh` vervangt de hele database door de back-up: wat er sinds het maken van de back-up is veranderd, verdwijnt uit OneUptime. Het vraagt dit voordat het begint; controleer de back-up en de databasenaam die het toont.

## Draai alleen wat u nodig hebt

Veel servers draaien OneUptime voor één taak, zoals websites bewaken en een statuspagina publiceren. Een hoofdbeheerder kan de producten die niemand gebruikt uitschakelen, voor alle projecten op de server tegelijk, onder **Instellingen > Producten** in het Admin Dashboard.

- **Voorinstellingen** zetten elke schakelaar met één klik: **Monitoring en statuspagina's** houdt Monitoren, Incidenten, Bereikbaarheid, Statuspagina's en Gepland onderhoud; **Incidentrespons** voegt Waarschuwingen, SLOs, Workflows en Runbooks toe; **Alles** houdt elk product. **Producten een voor een kiezen** zet één product om. Gebruikers, Teams en Projectinstellingen staan altijd aan.
- Een product dat uit staat, verdwijnt uit het menu **Producten** van elk project, van Start en uit Zoeken, en **Projectinstellingen > Producten** toont het als uitgeschakeld. Een link naar een van zijn pagina's zegt dat het product op deze server is uitgeschakeld en wie het kan inschakelen.
- De API, workflows en de apps voor Slack, Microsoft Teams en Mattermost weigeren records van het product aan te maken, te wijzigen of te verwijderen, en AI vragen laat het weg. Lezen werkt nog steeds, omdat producten die aan blijven records van andere tonen: een incident noemt zijn monitors.
- OneUptime AI begint geen werk aan het product: geen onderzoek, geen postmortemconcept, geen herstel, geen codefix en geen inzicht. Zolang Runbooks uit staat, draait een runbook nog steeds via zijn eigen schema, webhook en regels, en niets anders start er een: geen persoon, geen automatisch herstel, geen OneUptime AI en geen beveiligingsplaybook.
- Er wordt niets verwijderd, en wat al draait, blijft draaien: monitors blijven controleren, gepubliceerde statuspagina's blijven online en telemetrie blijft binnenkomen, tenzij u ook de opname stopt. Een product dat weer wordt ingeschakeld, komt terug zoals het was.

Om de producten als code in te stellen, zet u `SERVER_PRODUCTS` in `config.env` (Helm: `products.onThisServer`) op `everything`, `monitoring-and-status-pages`, `incident-response`, of op de producten die aan moeten blijven, op sleutel, zoals `monitors,incidents,on-call,status-pages`. Het is een beginwaarde: zodra een beheerder **Instellingen > Producten** opslaat, geldt wat die heeft opgeslagen.

### Het profiel Monitoring en statuspagina's

Voor een server die alleen websites en API's bewaakt en statuspagina's publiceert, stelt u deze waarden in `config.env` in en voert u daarna `npm start` uit:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Instelling | Wat ze doet |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Elk project biedt Monitoren, Incidenten, Bereikbaarheid, Statuspagina's en Gepland onderhoud. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime bewaart niets van de logs, metrics, traces of profielen die het krijgt. Ook de SNMP-traps die sondes doorsturen worden niet als logs bewaard, maar ze openen nog steeds incidenten en waarschuwingen via de monitors die erop letten. Logboeken, Metrieken, Traces, Prestatieprofielen en Uitzonderingen staan als uitgeschakeld. |
| `GLOBAL_RUNNER_REPLICAS=0` | De service `global-runner` start niet. Alleen runbooks en de codecorrecties van OneUptime AI gebruiken hem. |
| `MQTT_INGEST_ENABLED=false` | De MQTT-listeners waar IoT-apparaten naar sturen, staan uit. |

Zes services draaien nog: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` en `valkey`. ClickHouse blijft, omdat monitors hun resultaten en logs erin bewaren. Stel op Kubernetes `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` en `globalRunner.enabled: false` in uw Helm-values in.

**Wat het nodig heeft.** Gemeten op release 18.3.0 met Docker Compose, elke service beperkt tot dezelfde 4 CPU-cores, zoals op een server met 4 cores. Geheugen is wat `docker stats` meldt, het gemiddelde van vijf metingen met 30 seconden ertussen:

| Service | In rust | Met 100 monitors |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Totaal | 1.964 MiB | 2.006 MiB |

In rust is 10 minuten nadat OneUptime klaar is, zonder monitors. Met 100 monitors is 30 minuten na het toevoegen van 100 Website-monitors die elke minuut controleren en een openbare statuspagina die ze toont. Terwijl OneUptime start, gebruiken de services een minuut of twee meer: samen tot 3.639 MiB. In rust gebruikte geen enkele meer dan een tiende van een CPU-core.

Na die 30 minuten namen de gegevens van PostgreSQL 189 MiB in beslag en die van ClickHouse 322 MiB, bijna alles de eigen logs van ClickHouse: de controles van de monitors namen minder dan 2 MiB in beslag.

Dit profiel draait dus op een server met 4 CPU-cores en 6 GB geheugen, met ruimte voor het systeem, Docker en een update. nginx in `ingress` start één worker per core, dus op een server met meer cores gebruikt het meer: ongeveer 655 MiB bij 32 cores.

Eén sonde controleert met de standaardinstellingen tot 50 monitors tegelijk: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) van elk 10 monitors (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Ze vraagt om meer zodra er ruimte is, en is zo niet beperkt tot 50 monitors per minuut: gemeten met 252 website-, API- en poortmonitors die elke minuut controleren, controleerde ze elk daarvan elke minuut. De meting hierboven hield deze standaardinstellingen aan: de sonde controleerde elk van de 100 monitors elke minuut. Een sonde die achterloopt, meldt dat in OneUptime-gezondheid in het Admin-dashboard: verhoog een van beide instellingen in `config.env` zodat ze meer tegelijk controleert.

## Geheugenlimieten

Op een server waar Docker minder dan 16 GB geheugen heeft, geeft `npm start` elke service een eigen geheugenlimiet en schrijft die in `config.env`. Een druk moment laat dan één service binnen haar eigen limiet werken, in plaats van de hele server zonder geheugen te zetten. Met de shared buffers van PostgreSQL komen de limieten samen op ongeveer vier vijfde van het geheugen, en `npm start` toont wat het heeft ingesteld.

| Instelling | Wat ze begrenst | Deel van het geheugen | Minstens |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | De Node.js-heap van `app`, in MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | De Node.js-heap van `probe-1`, in MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Heel `probe-1`: zijn Node.js-proces en de browsers van zijn synthetische uitvoeringen | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | De Node.js-heap van `ingress`, in MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | De Node.js-heap van `global-runner`, in MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` is 2048 MB op elke server waar het wordt ingesteld: ruimte voor de sonde en één synthetische uitvoering van maximaal 1,5 GiB, zodat `probe-1` zijn synthetische uitvoeringen één voor één doet, wat zijn log bij het starten meldt. Het telt niet mee in de vier vijfde, want de browser van een uitvoering, meestal 600 tot 900 MiB, neemt zijn geheugen alleen in zolang de uitvoering loopt. Zolang `config.env` `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` of `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` instelt, geeft `npm start` `probe-1` geen limiet, en meldt het dat bij elke start: een `config.env` uit release 18.3.0 of eerder stelt ze in op `4` en `1610612736`, vier uitvoeringen tegelijk van elk maximaal 1,5 GiB, wat niet in 2048 MB past. Maak beide leeg om de limiet te laten instellen.

`npm start` vult een instelling die leeg is of ontbreekt, en laat een waarde die u instelt staan: een instelling die u leegmaakt, wordt bij de volgende start opnieuw berekend. Met 16 GB of meer stelt het er geen in, en elke service houdt haar eigen standaard. Met de overlay voor weinig RAM stelt het er ook geen in, want die begrenst elke container zelf. Een installatie van vóór deze instellingen heeft `VALKEY_MAX_MEMORY=2gb` in `config.env`, dat `npm start` laat staan: meldt het dat de limieten samen een te groot deel van het geheugen zijn, maak die instelling dan leeg.

`npm start` schrijft ook het geheugen waarvoor het de limieten berekende naar `config.env`, als `ONEUPTIME_MEMORY_SIZED_FOR`. Verandert het geheugen van Docker met meer dan 5%, zoals wanneer u de server groter of kleiner maakt, dan berekent het elke limiet die nog de waarde heeft die het schreef opnieuw. Met 16 GB of meer, en zonder de schaal-overlay, maakt het ze leeg, zodat elke service weer haar eigen standaard neemt. Het toont elke limiet die het veranderde. Een limiet die u veranderde, blijft zoals u hem instelde; is die minder dan de helft van wat `npm start` hem zou geven, dan meldt `npm start` dat bij elke start.

Een Node.js-service die meer nodig heeft dan haar limiet, stopt met `JavaScript heap out of memory` in haar logs en start opnieuw. Blijft ze herstarten, dan noemt `npm run doctor` de instelling die u moet verhogen. ClickHouse weigert een query die het boven zijn limiet zou brengen, en een volle Valkey weigert schrijfacties, die de afzenders van telemetrie opnieuw proberen. `probe-2` leest `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, die `npm start` aan u overlaat.

Met de schaal-overlay berekent `npm start` de limieten op elke server, ook bij 16 GB of meer, en daarmee ook de heaps van de services `worker`, `critical-worker` en `telemetry-writer` van de overlay. Zijn Valkey neemt `SCALE_VALKEY_MAX_MEMORY`, 4 GB als die leeg is, in plaats van `VALKEY_MAX_MEMORY`, en PostgreSQL 1 GB aan shared buffers. Daardoor krijgen de andere kleinere delen, een heap per replica, en neemt ClickHouse wat er overblijft van 85% van het geheugen. Geen enkele heap krijgt meer dan 8096 MB, de eigen standaard van de images.

| Instelling | Wat ze begrenst | Deel van het geheugen | Minstens |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | De Node.js-heap van `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | De Node.js-heap van elke `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | De Node.js-heap van elke `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | De Node.js-heap van elke `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | De rest van 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | De Node.js-heap van `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Heel `probe-1`: zijn Node.js-proces en de browsers van zijn synthetische uitvoeringen | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | De Node.js-heap van `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | De Node.js-heap van elke `global-runner`, in MB | 1/40 | 384 MB |

Op een server met 16 GB, met elke laag op haar twee replica's, komen de limieten samen op 85% van het geheugen. `probe-1` draait op een server met 16 GB één synthetische uitvoering tegelijk, twee tegelijk bij 32 GB en vier bij 64 GB. Laat `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` of `TELEMETRY_WRITER_REPLICAS` meer replica's draaien en brengt dat de limieten boven negen tiende van het geheugen, dan noemt `npm start` de instelling die u moet verlagen. Haalt u de overlay weg op een server met 16 GB of meer, dan maakt `npm start` de limieten leeg die het schreef.

## Profielen voor weinig RAM en opschaling

Naast `docker-compose.yml` worden twee Compose-overlaybestanden meegeleverd om OneUptime op beperkte hosts of multicore-servers af te stemmen zonder het basisbestand te bewerken.

### Overlay voor weinig RAM (servers met 4–8 GB)

Laag `docker-compose.low-ram.yml` eroverheen om containergeheugen te begrenzen, PostgreSQL af te stemmen (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), Valkey (`VALKEY_MAX_MEMORY=256mb`) en ClickHouse-markcaches (`64 MiB` / `32 MiB`) te begrenzen, telemetrie-inname uit te schakelen en `global-runner` over te slaan:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

De overlay beperkt `ingress` tot 512 MiB en nginx daarin tot twee workers in plaats van één per core, zodat het op een server met meer cores niet meer geheugen nodig heeft. Voor een ander aantal zet u `NGINX_WORKER_PROCESSES` in `config.env` en voert u het commando hierboven opnieuw uit: elke worker gebruikt ongeveer 7 MiB, en met vier gebruikte `ingress` 359 MiB op release 18.3.0.

`npm start`, `npm run update` en de andere npm-scripts voegen de overlay toe zolang `config.env` die noemt, met daarna een `docker-compose.override.yml` als u er een hebt. `SERVER_PRODUCTS=monitoring-and-status-pages` geeft elk project de producten waarvoor de overlay is berekend: monitoring, statuspagina's, incidenten en bereikbaarheid. Telemetrie-inname blijft uit met de overlay, wat `SERVER_PRODUCTS` ook zegt.

Heeft Docker minder dan 8 GB, dan vraagt het installatieprogramma of dit profiel moet draaien, en `npm start` in een terminal ook: het antwoord komt in `config.env`, en `ONEUPTIME_COMPOSE_OVERLAY=none` onthoudt een nee, zodat geen van beide het opnieuw vraagt. Om de volledige stack te draaien, stelt u `ONEUPTIME_COMPOSE_OVERLAY=none` in, en `SERVER_PRODUCTS` op de producten die u wilt, en voert u daarna `npm start` uit. Een `config.env` die de overlay in `COMPOSE_FILE` noemt, zoals deze handleiding vroeger zei, blijft werken.

### Schaal-overlay en optionele profielen (servers met 16+ GB)

Laag `docker-compose.scale.yml` eroverheen om geheugenlimieten voor PostgreSQL, ClickHouse en Valkey te verhogen en optioneel aparte lagen voor `worker`, `critical-worker`, `telemetry-writer` en `pgbouncer` te isoleren met Docker Compose-profielen:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Zet deze in `config.env`, met alleen de profielen die u gebruikt en hun instellingen uit de tabel hieronder, en voer daarna `npm start` uit. `npm start` en `npm run update` draaien Compose met `config.env`, dus beide behouden de overlay en zijn profielen. `COMPOSE_PROFILES` somt elk profiel op dat u gebruikt: met de meegeleverde ClamAV `COMPOSE_PROFILES=clamav,worker`. Ze behouden ook een `docker-compose.override.yml`: Compose leest die alleen vanzelf zolang `COMPOSE_FILE` niet is ingesteld, dus voegen ze hem toe na de bestanden die `COMPOSE_FILE` noemt.

| Profiel | Wat het toevoegt | Bijbehorende instellingen in `config.env` |
| --- | --- | --- |
| `worker` | Toegewijde BullMQ-wachtrijworkers (`WORKER_REPLICAS`, standaard `2`). | Stel `DISABLE_QUEUE_WORKERS=true` in zodat `app` alleen API/UI/inname afhandelt. |
| `critical-worker` | Workers die alleen de oproepen en escalaties van de bereikbaarheid, de resultaten van de sondes, de evaluaties van de telemetriemonitors en de vervolgstappen van nieuwe incidenten afhandelen, zodat een stroom telemetrie ze niet kan vertragen (`CRITICAL_WORKER_REPLICAS`, standaard `2`). | Stel `WORKER_QUEUES=-critical` in zodat `app` en `worker` die wachtrijen aan hen overlaten. |
| `telemetry-writer` | ClickHouse fan-in-schrijflaag met vaste grootte (`TELEMETRY_WRITER_REPLICAS`, standaard `2`). | Stel `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` in. |
| `pgbouncer` | PgBouncer-transactieconnectionpooler op interne poort `6432`. | Stel `DATABASE_HOST=pgbouncer` en `DATABASE_PORT=6432` in. |

`npm start` stopt voordat het iets start zolang `config.env` werk overdraagt aan een laag die niet zou draaien, en zegt wat u moet toevoegen: `DISABLE_QUEUE_WORKERS=true` zonder `worker`-service zou de wachtrijen aan niemand overlaten, zodat er geen melding zou worden verstuurd en geen geplande taak zou draaien, en `WORKER_QUEUES=-critical` zonder `critical-worker`-service zou de oproepen aan niemand overlaten. Draait een laag op een andere server, zoals workers die de Valkey van deze server delen, noem die dan in `config.env`, zoals in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

De `worker`-containers starten alleen de wachtrijworkers (`APP_ROLE=worker`), en de `telemetry-writer`-containers alleen de telemetrie-endpoints (`APP_ROLE=telemetry-writer`): geen van beide bedient de API, de UI of de documentatie, of luistert naar OTLP via gRPC of naar MQTT. Wilt u dat een ervan ook de API, de UI en de documentatie start, zet dan `WORKER_APP_ROLE=all` of `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. De `critical-worker`-containers starten alleen de workers van de kritieke wachtrijen (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), wat `WORKER_QUEUES` in `config.env` de andere ook geeft.

Met de overlay stemt `npm start` de geheugenlimiet van elke service af op de server, de heaps van `worker` en `telemetry-writer` inbegrepen, zoals het gedeelte over geheugenlimieten hierboven zegt.

U kunt datastorelimieten ook rechtstreeks in `config.env` fijn afstellen via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` en het geheugen van Valkey: onder deze overlay is dat `SCALE_VALKEY_MAX_MEMORY` (`4gb` als die leeg is), niet `VALKEY_MAX_MEMORY`.

Met het profiel `pgbouncer` ziet PostgreSQL alleen de verbindingen die de pool van PgBouncer opent: hoogstens `PGBOUNCER_DEFAULT_POOL_SIZE` (standaard 200), begrensd door `PGBOUNCER_MAX_DB_CONNECTIONS`. Zijn ze allemaal in gebruik, dan wachten statements in PgBouncer en worden ze na `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 seconden) geweigerd. **Gezondheid > Capaciteit** leest de pool van PgBouncer: zodra een statement er een seconde in heeft gewacht, of er bij twee metingen met een seconde ertussen statements wachten, zit **PostgreSQL-verbindingen** dicht bij de limiet en krijgen de hoofdbeheerders een e-mail. Een pool die vol is terwijl er niets wacht, is gezond. Verhoog `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, binnen `PGBOUNCER_MAX_DB_CONNECTIONS` (standaard 450) en `POSTGRES_MAX_CONNECTIONS` (standaard 500), verhoog die ook als dat nodig is, en voer `npm start` uit. Of geef PostgreSQL meer CPU, zodat elk statement zijn verbinding korter vasthoudt.

Om de overlay en zijn profielen aan te houden bij `npm start` en `npm run update`, stelt u ze in `config.env` in: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, en `COMPOSE_PROFILES` met de profielen die u draait, zoals `worker,pgbouncer`. `config.example.env` somt elke instelling op die de overlay leest.

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. Under **Plan**, it holds the telemetry the server took over the last 30 days to the [starting tiers](/docs/installation/sizing#starting-tiers), and prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

## De gegevens van OneUptime op een eigen schijf zetten

PostgreSQL, ClickHouse, Valkey en ClamAV bewaren hun gegevens in Docker-volumes, onder de data-root van Docker: `/var/lib/docker`, tenzij u die hebt verplaatst. Op de meeste cloudservers staat die op de kleine systeemschijf, ook als er een grotere schijf voor gegevens is gekoppeld, zodat OneUptime de systeemschijf vult en de grotere leeg laat. `npm start` waarschuwt als de data-root van Docker op een schijf van minder dan 100 GB staat terwijl er een grotere is gekoppeld, en `npm start` en `npm run doctor` waarschuwen als minder dan een vijfde van zijn schijf vrij is. Zo ziet u waar Docker zijn gegevens bewaart, en hoeveel ruimte die schijf heeft:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Deze stappen verplaatsen de data-root van Docker, en daarmee de gegevens van OneUptime, naar een schijf die op `/data` is gekoppeld: zet het koppelpunt van uw schijf op die plek. OneUptime is onbereikbaar vanaf de eerste stap tot het weer start, en het kopiëren duurt langer naarmate er meer gegevens zijn. Gebruikt Docker de image store van containerd, dan blijven de images in `/var/lib/containerd`, op de systeemschijf: de gegevens van OneUptime verhuizen toch. Op een nieuwe server is er niets te kopiëren: stel vóór de eerste `npm start` `data-root` in zoals de derde stap zegt, en voer daarna `sudo systemctl restart docker` uit.

:::steps
### Stop OneUptime en Docker

In de map `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Kopieer de gegevens van Docker naar de schijf

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` behoudt de eigenaar en de rechten van elk bestand: installeer het eerst als de server het niet heeft. De oude data-root blijft, onder een andere naam, staan tot OneUptime vanaf de nieuwe draait.

### Wijs Docker naar de schijf

Stel `data-root` in in `/etc/docker/daemon.json`. Bestaat het bestand niet, maak het dan hiermee aan:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Bestaat het wel, voeg dan de regel `data-root` toe binnen de accolades, met een komma tussen die regel en de regel ervoor.

### Start Docker en OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Het tweede commando geeft `/data/docker`. Start Docker of OneUptime niet, zet dan alles terug zoals het was: voer `sudo systemctl stop docker docker.socket` uit, haal de regel `data-root` uit `/etc/docker/daemon.json`, voer `sudo mv /var/lib/docker.old /var/lib/docker` en `sudo systemctl start docker` uit, en daarna `npm start`.

### Verwijder de oude kopie

Zodra OneUptime uw monitors, incidenten en telemetrie weer toont zoals voorheen:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Vergroot de schijf

Raakt de schijf waarop Docker zijn gegevens bewaart vol, dan kan een cloudserver hem ter plekke vergroten terwijl OneUptime draait. Vergroot de schijf in de console van uw provider, en vergroot daarna de partitie en het bestandssysteem ervan op de server. Zo ziet u welke dat zijn:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Voor een ext4-bestandssysteem op partitie 1 van `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Vergroot bij XFS in plaats daarvan het bestandssysteem met `sudo xfs_growfs` en het koppelpunt ervan, zoals `sudo xfs_growfs /`. Bij een schijf zonder partities hoeft alleen het bestandssysteem te worden vergroot. Vergroot met LVM de partitie, daarna het fysieke volume en het logische volume met zijn bestandssysteem, zoals `sudo pvresize /dev/sda2` en `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` zit in het pakket `cloud-guest-utils` (`cloud-utils-growpart` op systemen die op RHEL zijn gebaseerd).

## OneUptime bijwerken

Maak eerst een back-up en voer daarna uit:

```bash
git checkout release
npm run update
```

`npm run update` voegt nieuwe instellingen uit `config.example.env` toe aan uw `config.env` (uw eigen waarden blijven staan), haalt de nieuwe images op en herstart OneUptime. Net als `npm start` eindigt het met **OneUptime is up!**

De nieuwe instellingen komen aan het eind van `config.env`, onder een regel die de release noemt, elk met de opmerking uit `config.example.env` die haar uitlegt, en `npm run update` toont hun namen. Een instelling die geen release meer leest, blijft staan waar ze staat: `npm run update` noemt haar, zodat u haar regel kunt verwijderen.

Bij het herstarten geeft Docker de app een minuut om te stoppen. De app gebruikt die om de achtergrondtaken af te maken die hij uitvoert en om de gegevens op te slaan die hij vasthoudt. Een taak die tegen het einde van die minuut nog loopt, wordt gestopt, en de wachtrij start die na een paar minuten opnieuw.

De databasemigraties van de nieuwe release draaien terwijl de app start, voordat hij antwoordt. De meeste duren seconden. Een migratie die een index bouwt op een grote tabel, of op een lock wacht, kan vele minuten duren. Docker geeft de app 20 minuten om klaar te zijn, en start `ingress`, `probe-1` en `global-runner` zodra hij dat is. Intussen noemt `npm run doctor` de migratie die draait, met de laatste regels van de app, en antwoordt `/status/ready` van de app `503` met haar naam en sinds wanneer. Laat haar afmaken: de app herstarten draait de migratie terug, en de volgende start voert haar opnieuw uit. Duren de migraties langer dan 20 minuten, dan stopt `npm run update` met `dependency failed to start`, en de doctor zegt welke nog draait. Is ze klaar, voer dan `npm start` uit om de rest te starten.

Voordat het downloadt, controleert `npm run update` of de schijf waarop Docker zijn images bewaart ruimte heeft voor de nieuwe: ongeveer zoveel als de OneUptime-images die nu draaien innemen, en daarbovenop 2 GB voor de databases. Is er minder, dan stopt het voordat het iets verandert en zegt het hoeveel u moet vrijmaken; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` werkt toch bij. Zodra de nieuwe release draait, verwijdert het de images van eerdere releases die geen container gebruikt, zodat ze de schijf niet update na update vullen. Het verwijdert alleen images van OneUptime en die deze installatie heeft gedraaid, nooit een image die een container gebruikt, en nooit een volume. Om ze te houden, voert u `npm run update -- --keep-old-images` uit of zet u `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` verwijdert ze wanneer u het uitvoert.

Overstappen op een nieuwe hoofdversie (van 13 naar 14, bijvoorbeeld) kan meer vergen: lees [OneUptime upgraden](/docs/installation/upgrading) voordat u begint.

`APP_TAG=release` in `config.env` haalt altijd de nieuwste release van de Community Edition op. Om op één versie te blijven, stelt u `APP_TAG` in op het nummer ervan, zoals `14.0.22`. Voor de Enterprise Edition zijn de tags `enterprise-release` en `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

Om naar één release te gaan en daarop te blijven, voert u `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` uit: het checkt de bestanden van die release uit en zet `APP_TAG` erop, zodat de images van de release met haar eigen bestanden draaien. `npm run update` stopt voordat het iets verandert als de update een hoofdversie zou overslaan, en toont dit commando voor elke hoofdversie op volgorde.

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

Een instelling die nog op een standaardwaarde staat die een latere release met opzet veranderde, is geen waarde van u: `npm run update` stelt de nieuwe standaardwaarde in, of zegt wat er veranderde waar de nieuwe standaardwaarde verandert wat OneUptime doet, zoals [Instellingen waarvan de standaardwaarde is gewijzigd](/docs/installation/upgrading#instellingen-waarvan-de-standaardwaarde-is-gewijzigd) opsomt. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` behoudt de instellingen die het noemt.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## OneUptime verwijderen

Stop OneUptime en verwijder de containers en het netwerk:

```bash
npm run down
```

Uw gegevens blijven in de volumes `oneuptime_postgres` en `oneuptime_clickhouse`, en de map `oneuptime` houdt `config.env` en uw back-ups. Om ook de gegevens te verwijderen:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Verwijder daarna de map `oneuptime`.

> [!CAUTION]
> `--volumes` verwijdert elke monitor, elk incident, elke gebruiker en alle telemetrie definitief. Maak eerst een back-up als u er nog iets van nodig zou kunnen hebben.

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## De zelfstandige snelstart beheren

Deze stappen zijn voor de [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs). Voer ze uit in de map met `compose.quickstart.yml`. Voer `docker compose -f compose.quickstart.yml down` uit om hem te stoppen: zijn gegevens blijven in zijn volumes, tenzij u `--volumes` toevoegt, wat ze voorgoed verwijdert.

### De snelstart bijwerken

Maak eerst een back-up. Download daarna beide bestanden opnieuw naar dezelfde map, waar uw `.env` blijft, haal de nieuwe images op en start ze:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Download het bestand elke keer: het bevat de instellingen van elke release en hun standaardwaarden, die de nieuwe images nodig hebben. Lees [OneUptime upgraden](/docs/installation/upgrading) voordat u naar een nieuwe hoofdversie gaat.

Net als bij `npm run update` draaien de databasemigraties van de nieuwe release terwijl de app start: `up -d` wacht er tot 20 minuten op, en start `ingress`, `probe-1` en `global-runner` zodra de app klaar is. Stopt het met `dependency failed to start` terwijl `docker compose -f compose.quickstart.yml logs app` nog `Still applying` zegt, laat de migratie dan afmaken en voer daarna opnieuw `docker compose -f compose.quickstart.yml up -d` uit.

### Een back-up van de snelstart maken

PostgreSQL bevat alles wat u configureert. De snelstart bewaart de sleutels ervan in zijn volumes `server-secrets` en `agent-secrets`: `ENCRYPTION_SECRET`, dat de wachtwoorden versleutelt die OneUptime opslaat, zoals dat van uw SMTP-server, het databasewachtwoord en de sleutel van de sonde. Maak samen een back-up van de database en de sleutels, met uw `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Wie `oneuptime-secrets.tar` heeft, kan lezen wat de dump bevat: bewaar beide buiten de server, waar alleen u ze kunt lezen. De telemetrie in ClickHouse zit er niet in. Maak elke dag een back-up, bijvoorbeeld met cron, en bevestig daarna **Van deze server wordt een back-up gemaakt** onder Serverinstelling in het Admin Dashboard.

### De snelstart terugzetten

Zet de back-up terug in een snelstart die nog nooit is gestart: in een map op een andere server, of in een map met een andere naam op deze, omdat Docker Compose de volumes naar de map noemt. Zet er de twee bestanden neer zoals in [Zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs), met uw `.env`, `oneuptime.dump` en `oneuptime-secrets.tar`, en voer dan uit:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

De sleutels gaan terug voordat PostgreSQL wordt aangemaakt, dus het wordt aangemaakt met het oude databasewachtwoord, en OneUptime leest wat de oude server heeft versleuteld, uw SMTP-wachtwoord inbegrepen. Een back-up is terug te zetten op de versie van OneUptime die hem maakte, of op een nieuwere. Om terug te zetten in een snelstart die al is gestart, verwijdert u eerst zijn gegevens met `docker compose -f compose.quickstart.yml down --volumes`.

## Uw installatie controleren

Als iets niet werkt, voer dan de doctor uit in de map `oneuptime`:

```bash
npm run doctor
```

Hij somt op wat er mis is, het ernstigste eerst, elke regel met de precieze oplossing, en eindigt met **Everything looks right.** of met het aantal dingen dat u moet oplossen. Hij controleert elke container en toont de laatste regels van het log van elke container die niet draait, `config.env`, of `HOST` deze server bereikt en of een proxy ervoor de hostnaam en `X-Forwarded-Proto` doorgeeft, het certificaat als `PROVISION_SSL` aan staat, en de vrije schijfruimte. Hij vraagt ook aan OneUptime wat het van zichzelf ziet: PostgreSQL, ClickHouse en Valkey, de migraties, de wachtrijen, telemetrie die het aannam en daarna kwijtraakte en de momenten waarop het de afgelopen dag niets ontving, telemetrie die het nu weigert omdat er te veel in zijn wachtrij wacht, of de klokken van PostgreSQL, ClickHouse en Valkey gelijklopen met de zijne, de versie en de installatiestappen van de server, zoals e-mail en sondes. Een controle van OneUptime die niet kon draaien, telt nooit als geslaagd: een controle waarvan het eigen uitlezen mislukte, zoals een query waarvan de tijd om was, krijgt ! met de reden, en zolang er een niet kon draaien, eindigt de doctor met hoeveel controles van de server niets vonden en hoeveel er niet konden draaien, nooit met **Everything looks right.** Elk van die controles krijgt een paar seconden, zodat OneUptime antwoordt binnen de 10 seconden die de doctor wacht: een database die verbindingen aanneemt maar niet op tijd antwoordt, krijgt ✗ als te traag, en een controle waarvan de tijd om was, krijgt ! als een controle die niet kon draaien. Antwoordt OneUptime de doctor helemaal niet, zoals wanneer een database blijft hangen, dan krijgt ook dat ✗, met het commando dat het log van de app toont. Regels met • zijn goed om te weten maar geen fout, en tellen niet mee: welke producten op deze server zijn uitgeschakeld, en waar dat is ingesteld, en de controles die niet konden draaien omdat een database die ze nodig hebben niet antwoordt. Een naam in `SERVER_PRODUCTS` die OneUptime niet kent, krijgt ! als iets om naar te kijken. `npm start` eindigt met dezelfde controles en noemt alleen wat aandacht nodig heeft. De doctor waarschuwt ook als Docker niet bij het opstarten start, zodat OneUptime na een herstart niet zou terugkomen, en markeert met • een server waarvan hij dat niet kan zien.

Mislukt een start, omdat Docker Compose een container niet kon starten of OneUptime niet op tijd antwoordde, dan voert `npm start` de doctor uit voordat het stopt: het laatste op het scherm is wat er mis is, met de oplossing. Het eindigt nog steeds met een fout, zodat een script dat `npm start` uitvoert ook stopt. `npm run update` eindigt met `npm start`, dus hetzelfde geldt voor een update.

Is OneUptime niet klaar, dan vraagt de doctor de app van binnen zijn container wat hij van zichzelf ziet, zodat het antwoord niet van de ingress afhangt. Draait de app niet, dan controleert hij in plaats daarvan elke database vanuit haar eigen container: of PostgreSQL het `DATABASE_PASSWORD` in `config.env` aanneemt, en zo niet waarom, of Valkey antwoordt en hoe vol het is, en of ClickHouse antwoordt.

De vrije schijfruimte wordt gecontroleerd waar Docker zijn images bewaart en, van binnen de container van elke database, op de schijf waarop het volume ervan staat, zodat ook een volume op een andere schijf en de virtuele machine van Docker Desktop worden gecontroleerd. Is een schijf bijna vol, dan is de oplossing `npm run cleanup`, dat de images van eerdere OneUptime-releases verwijdert die geen container gebruikt, en nooit een volume.

Een service die nu draait, kan 's nachts zijn gestopt en opnieuw gestart. Is een container in de afgelopen 24 uur herstart, dan zegt de doctor hoe vaak, wanneer hij voor het laatst startte en hoe zijn laatste run eindigde, met de regels die hij in de minuut daarvoor toonde. Werd hij gestopt omdat zijn geheugen op was, dan noemt de doctor de instelling in `config.env` die zijn geheugen bepaalt. Een service die meer dan 90% van de geheugenlimiet van haar container gebruikt, is ook het bekijken waard, voordat ze wordt gestopt.

De eigen services van OneUptime - de app, de sondes, de runner en de ingress - moeten allemaal één release draaien. Is dat niet zo, zoals bij een sonde die op het image van vóór `npm run pull` is blijven staan, of een `docker-compose.override.yml` die één service een eigen image geeft, dan somt de doctor het image, de release en de image-ID op die elk draait, en zegt hij of `npm start` ze rechtzet. Hij zegt het ook als Docker Compose een ervan op een ander image zou starten dan het draait: een image dat is opgehaald sinds het startte, of een andere `APP_TAG` in `config.env`.

Om ook de recente fouten van elke dienst te zien, elk met de naam van de dienst:

```bash
npm run doctor -- --logs
```

Hij toont de fouten van het afgelopen uur, elk met het tijdstip ervan. Om verder terug te lezen, voegt u toe hoe ver, zoals `--since 6h` of `--since 2d`, of een datum, zoals `--since 2026-12-01`. Een foutmelding in OneUptime die een referentie geeft, noemt het commando dat die vindt, met de referentie al ingevuld. Het toont elke regel die de referentie noemt, met de regels die de service ervan vlak ervoor en erna logde, uit de afgelopen 24 uur, tenzij `--since` iets anders zegt:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Om de doctor de oplossingen te laten toepassen die hij veilig kan toepassen, voert u hem uit met `--fix`:

```bash
npm run doctor -- --fix
```

Eerst repareert hij `config.env` zoals `npm start` dat zou doen: een sleutel of datastorewachtwoord dat nog op de tijdelijke waarde uit `config.example.env` staat, krijgt een eigen willekeurige waarde. Hij bewaart het oude bestand als `config.env.bak-<date>-<time>` en schrijft het nieuwe helemaal of helemaal niet, zodat een volle schijf het nooit half geschreven achterlaat. Na zijn controles noemt hij elke andere oplossing die hij kan toepassen, met het commando ervan, en past hij die alleen toe als u ja antwoordt:

- een service starten die is gestopt, of die geen container heeft;
- de services opnieuw aanmaken die een waarde gebruiken die hij in `config.env` veranderde;
- de meegeleverde sondes naar de ingress laten wijzen, als ze een poort aanroepen waarop die niet is gepubliceerd;
- als een schijf bijna vol is, de images van eerdere OneUptime-versies verwijderen die geen container gebruikt.

In een script past `npm run doctor -- --fix --yes` ze allemaal toe zonder te vragen. `--fix` verandert nooit `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` of `SERVER_PRODUCTS`, verwijdert nooit een volume of gegevens, voert nooit een migratie uit, slaat er nooit een over en draait er nooit een terug, zet OneUptime nooit terug naar een oudere versie, en schakelt nooit over naar of van de override voor weinig RAM. Voor die dingen zegt hij wat u moet doen.

Hij eindigt met code `1` als iets met ✗ moet worden opgelost, zodat een script hem kan uitvoeren. Het Admin Dashboard toont bovenaan **OneUptime-gezondheid** wat OneUptime van zichzelf ziet, en op Kubernetes drukt `HelmChart/Public/diagnose.sh` het af en controleert daarna het adres dat mensen openen en het certificaat ervan. Elke regel die OneUptime naar zijn logs schrijft, begint met het tijdstip waarop hij is geschreven, in UTC, en zijn niveau. Een regel die is geschreven tijdens het beantwoorden van een verzoek, draagt ook de referentie van dat verzoek, dezelfde die een foutmelding toont aan de persoon wiens verzoek mislukte: zoek er in de logs naar om elke regel van dat verzoek te vinden.

### Vanuit een script uitlezen

Voor een script, een geplande controle of een supportticket drukt de doctor zijn run af als één JSON-document, en eindigt hij met dezelfde code als zonder die optie:

```bash
npm run --silent doctor -- --json
```

`--silent` houdt de eigen eerste regels van npm uit de uitvoer. Het document volgt `Scripts/Install/DoctorReport.schema.json` in de map `oneuptime`:

| Veld | Wat het bevat |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` voor `diagnose.sh` op Kubernetes, of `quickstart-doctor` voor de doctor van de zelfstandige snelstart. |
| `version` | De versie die OneUptime zei te draaien, of `null` als het niet antwoordde. |
| `checkedAt` | Wanneer de doctor draaide, in UTC. |
| `target` | Wat hij controleerde: `kind` (`docker-compose`, `docker-compose-quickstart` of `kubernetes`), met de map en `HOST`, of de context, de namespace, de release en de host. |
| `findings` | Elke bevinding: haar `id`, haar `level` (`fix`, `warn`, `note` of `ok`), haar `source` (`server` voor wat OneUptime van zichzelf vond, `host` voor de eigen controles van de doctor), haar `component`, haar `title`, haar `fix` (of `null`) en haar `details`. |
| `skipped` | Elke controle die niet kon draaien, met de reden: haar `id`, `source`, `component`, `title` en `fix`. |
| `summary` | De regel waarmee de doctor eindigt. |
| `exitCode` | `0`, `1` of `2`: de code waarmee hij eindigt. |

De `id` van elke bevinding, zoals `disk-low` of `setup-email`, blijft van versie tot versie hetzelfde, wat de woorden ervan ook zeggen, dus vergelijk daarop, nooit op `title`. De eigen bevindingen van OneUptime houden de id die OneUptime ze geeft. Zolang `schemaVersion` `1` is, kunnen er velden en id's bij komen, en wordt er geen hernoemd of verwijderd.

Voor een cronjob die alleen moet mailen als er iets mis is:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## OneUptime van buitenaf bewaken

OneUptime laat zijn hoofdbeheerders weten wanneer zijn e-mail, zijn sondes of zijn databases uitvallen, maar dat doet het van binnenuit. Stopt de server, of stoppen PostgreSQL, Valkey of de achtergrondworkers, dan kan niets daarbinnen het iemand laten weten. Bewaak het dus ook van ergens anders: vanuit OneUptime Cloud, vanuit een tweede OneUptime, of vanuit een willekeurige uptimedienst.

### Een heartbeat sturen

Een heartbeat is een verzoek dat OneUptime elke minuut verstuurt zolang het gezond is: PostgreSQL, ClickHouse en Valkey antwoorden, en een server neemt zijn achtergrondtaken op zich. Stopt een van hen, dan stoppen ook de verzoeken, en wie ze bewaakt, krijgt bericht.

1. Maak in OneUptime Cloud of een andere OneUptime een [monitor voor inkomende verzoeken](/docs/monitor/incoming-request-monitor#een-monitor-voor-inkomende-verzoeken-maken) aan die offline gaat als er geen verzoek binnenkomt, zoals in [Waarschuwen als pings uitblijven](/docs/monitor/incoming-request-monitor#als-offline-markeren-als-er-10-minuten-geen-heartbeat-komt-een-dodemansknop). Kopieer de heartbeat-URL ervan.
2. Zet de URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Voer `npm start` uit.

Zet op de zelfstandige snelstart dezelfde regel in het bestand `.env` naast `compose.quickstart.yml`, en voer opnieuw `docker compose -f compose.quickstart.yml up -d` uit.

Elk verzoek is een POST van de OneUptime-versie die de server draait, en verder niets. Bovenaan **OneUptime-gezondheid** in het Admin Dashboard ziet u wanneer het laatste is verstuurd en wat de URL antwoordde. Is `SELF_HEARTBEAT_URL` leeg, dan verstuurt OneUptime er geen.

De verzoeken hebben geen geheime header, dus maak de monitor aan in een project dat niet [bij elk verzoek een geheim vereist](/docs/monitor/incoming-request-monitor#bij-elke-aanvraag-een-geheim-vereisen): een project dat dat wel doet, antwoordt ze met `401`.

### Zijn adres controleren

`https://<HOST>/status/health` antwoordt `200` zolang er op **OneUptime-gezondheid** niets hoeft te worden opgelost, en `503` zolang dat wel zo is, of zolang OneUptime het niet kan zeggen. Het vraagt geen aanmelding, dus zegt het niet meer dan `ok`, `degraded` of `unknown`. Richt er een HTTP-monitor op. Om één onderdeel tegelijk te bewaken:

| Adres | Antwoordt `200` zolang |
| --- | --- |
| `/status/health` | Er op **OneUptime-gezondheid** niets hoeft te worden opgelost. |
| `/status/ready` | De app klaar is en PostgreSQL en Valkey bereikt. |
| `/status/database` | PostgreSQL antwoordt. |
| `/status/global-cache` | Valkey antwoordt. |
| `/status/analytics-database` | ClickHouse antwoordt. |

Een adres antwoordt alleen zolang de server dat doet: ligt de hele server plat, dan zegt alleen het uitblijven van de heartbeat dat. Gebruik beide.

De achtergrondtaken van OneUptime controleren elke 5 minuten wat het van zichzelf ziet, en bewaren wat ze vinden 90 dagen. **OneUptime-gezondheid** toont de laatste controle, met sinds wanneer elk probleem er is en wat er de afgelopen 24 uur is verholpen, en de pagina Geschiedenis toont de afgelopen 30 dagen: wanneer elk probleem begon, wanneer het verdween, en per dag het aandeel controles dat niets vond om op te lossen. De Geschiedenis toont ook wat er op de server veranderde: elk `app`- of `worker`-proces dat startte, met de versie die het draait, elke versiewijziging, elke migratierun en elke keer dat de serverinstellingen zijn opgeslagen, met de namen van de instellingen en wie ze opsloeg, nooit hun waarden. Een probleem dat binnen 2 uur na een versiewijziging, een wijziging van de instellingen of een migratierun begon, wordt daarbij getoond. Is de laatste controle meer dan 15 minuten oud, dan zeggen beide pagina's dat: controleer of de service `app`, of de service `worker` van de schaal-overlay, draait. De knop Opnieuw controleren op de pagina, `npm run doctor` en `diagnose.sh` controleren altijd meteen.

Bij het starten wacht de app op PostgreSQL, Valkey en ClickHouse tot elk ervan antwoordt, in plaats van opnieuw te starten. Bij elke nieuwe poging zegt zijn log op welke hij wacht, waarom en wat u moet controleren. De doctor toont dezelfde oorzaak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Los op wat de regel noemt en voer dan `npm start` uit. Wilt u dat de app in plaats daarvan na een tijd stopt, zet `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` dan op die tijd in milliseconden.

Een fout die de code van de app niet opvangt, stopt de app, en Docker start hem opnieuw: de app kan niet weten wat de fout half af heeft gelaten. Voordat hij stopt, neemt hij tot 10 seconden om af te maken wat hij kan. Zijn log heeft dan een regel die begint met `Uncaught exception` en zegt waar in de code de fout gebeurde. `npm run doctor -- --logs` toont die. Wilt u dat de app na zo'n fout in plaats daarvan blijft draaien, zet `EXIT_ON_UNCAUGHT_EXCEPTION=false` dan in `config.env`.

## Probleemoplossing

Begin met `npm run doctor`: het noemt de meeste van de problemen hieronder, met hun oplossing.

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

:::details npm start stopt voordat het OneUptime start
`npm start` controleert eerst de server en stopt bij alles wat OneUptime zou verhinderen te werken: Docker of de Compose-plugin ontbreekt, Docker draait niet of is voor uw gebruiker niet bereikbaar, een ander programma houdt een poort bezet, of `HOST` is een adres dat geen browser kan openen. Elke regel met ✗ zegt wat u moet wijzigen. Wijzig het en voer daarna `npm start` opnieuw uit. Vergist een controle zich in uw server, start dan zonder de controles:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker meldt "permission denied" als u npm start uitvoert
Uw gebruiker kan de Docker-daemon niet bereiken. Voeg hem toe aan de groep `docker`, meld u daarna af en weer aan:

```bash
sudo usermod -aG docker $USER
```
:::

:::details De ingress kan niet starten omdat poort 80 of 443 in gebruik is
Een ander programma op de server, vaak een webserver, houdt de poort bezet. `npm start` controleert de poorten voordat het iets start, en noemt de container die er een bezet houdt als Docker hem draait. Stop dat programma, of verplaats de ingress naar andere poorten en zet het programma vóór OneUptime, zoals beschreven in [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken).
:::

:::details npm start eindigt met "Maximum retries reached"
`npm start` voert de doctor uit als het zo eindigt, en toont onder de melding wat hij vindt: de service die niet klaar is, de laatste regels van het log ervan, en de oplossing. Om hem opnieuw uit te voeren, in de map `oneuptime`:

```bash
npm run doctor
```

De controle waarmee `npm start` eindigt, gaf op voordat OneUptime antwoordde. De eerste start kan langer duren dan de controle wacht, terwijl images worden gedownload en de databases worden aangemaakt. Dat geldt ook voor een upgrade, terwijl de databasemigraties draaien: het log van de app zegt welke er draait, elke 30 seconden zolang er een lang duurt, en of die op een lock wacht. Laat haar afmaken, want OneUptime herstarten draait de lopende migratie terug en de volgende start voert haar opnieuw uit. Kijk wat er draait en lees de logs:

```bash
npm run ps
npm run logs
```

Zodra elke container draait, voert u de controle opnieuw uit met `npm run status-check`. Die controleert de ingress waar `ONEUPTIME_HTTP_PORT` hem publiceert, met adres en poort, zoals `127.0.0.1:8080`, en met de hostnaam `localhost`, zoals een browser op de server zou doen. Met `PROVISION_SSL=true` controleert die ook `HOST` via HTTPS, waar `STATUS_PAGE_HTTPS_PORT` de ingress publiceert.
:::

:::details De browser toont "OneUptime is niet ingesteld voor dit adres"
U hebt OneUptime geopend op een ander adres dan zijn `HOST`, zoals het IP-adres van de server terwijl `HOST` nog `localhost` is. De pagina toont de `HOST`-regel voor het adres dat u opende, met een knop die hem kopieert: zet die regel in `config.env` en voer daarna `npm start` uit. Hebt u het adres in `HOST` geopend en zegt de pagina dat uw proxy het niet heeft doorgegeven, stel de proxy dan zo in dat hij de hostnaam doorgeeft die de browser vroeg: Caddy doet dat standaard, Nginx met `proxy_set_header Host $host;` en Apache met `ProxyPreserveHost On`.
:::

:::details Sommige pagina's laden, maar live-updates of uploads mislukken
Open OneUptime op het adres in `HOST`. De ingress stuurt verzoeken door op basis van de hostnaam: alleen `HOST` en `localhost` bereiken de hele applicatie, en elke andere naam, zoals het IP-adres van de server, wordt behandeld als domein van een statuspagina. Stel `HOST` in op de naam die mensen gebruiken en voer daarna `npm start` uit.
:::

:::details Registreren of aanmelden mislukt met "Page not found"
De registratiepagina laadt, maar registreren mislukt met `Page not found - /identity/signup` en aanmelden met `Page not found - /identity/login`. Het verzoek bereikte OneUptime onder een andere hostnaam dan `HOST`, dus de ingress stuurde het door als het eigen domein van een statuspagina, waar de registratie en aanmelding van OneUptime zelf niet worden aangeboden. Controleer beide:

- `HOST` is het adres dat mensen openen, met de poort als ze er een gebruiken, zoals `oneuptime.example.com:8080`. Voer `npm start` uit nadat u het hebt gewijzigd.
- Een proxy voor OneUptime geeft de hostnaam door die de browser vroeg. Caddy doet dat standaard, Nginx met `proxy_set_header Host $host;` zoals in [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken), en Apache met `ProxyPreserveHost On`.
:::

:::details De browser waarschuwt voor het certificaat nadat u PROVISION_SSL hebt ingesteld
Totdat Let's Encrypt het certificaat uitgeeft, levert de ingress een tijdelijk zelfondertekend certificaat. Blijft de waarschuwing langer dan een paar minuten staan, controleer dan of:

- `HOST` een domeinnaam is, geen IP-adres en niet `localhost`.
- Het DNS-record van het domein naar deze server wijst.
- Poort 80 vanaf internet bereikbaar is, zodat Let's Encrypt het domein kan valideren.

Als een bestelling mislukt, logt de app een fout die begint met `CoreSSL:EnsurePrimaryHostCertificate`, op dezelfde regel gevolgd door de eigen reden van Let's Encrypt en wat u moet doen:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details De meegeleverde sonde toont Verbinding verbroken nadat u de poort van de ingress hebt verplaatst
Het Admin Dashboard toont de sonde onder **Instellingen > Gedeeld met alle projecten > Globale sondes**. Hij bereikt OneUptime op `GLOBAL_PROBE_1_ONEUPTIME_URL`, standaard `http://localhost` (poort 80). `npm start` verplaatst die naar de poort van de ingress zolang hij naar `localhost` wijst. Hebt u hem op een ander adres ingesteld, of OneUptime met de Docker CLI gestart, stel hem dan in op de nieuwe poort van de ingress, bijvoorbeeld `http://localhost:8080`, en herstart OneUptime.
:::

:::details OneUptime-gezondheid meldt dat PostgreSQL-query's op een lock wachten
**OneUptime-gezondheid** telt de query's die meer dan 30 seconden op een lock hebben gewacht, en noemt de sessie die de lock vasthoudt: haar proces-ID, applicatie, gebruiker, adres en status, zoals `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Vijf van zulke wachtende query's zijn iets om op te lossen, en één die meer dan 5 minuten heeft gewacht, is het bekijken waard. Wachten op een van de eigen advisory locks van OneUptime telt nooit mee: een replica wacht op zo'n lock terwijl een andere de migraties draait, en schrijfacties die aan de limieten van een project worden gehouden, wachten met opzet op hun beurt.

De gebruikelijke oorzaak is een sessie die in een transactie is blijven hangen, zoals een `psql` die na `BEGIN` open is gebleven. Beëindig haar met het proces-ID dat de bevinding noemt. Haar open transactie wordt teruggedraaid:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Beëindig nooit een sessie die een migratie draait: de bevinding zegt het als de sessie die de lock vasthoudt een migratie van OneUptime draait, en de query's gaan verder zodra die klaar is.
:::

:::details OneUptime-gezondheid meldt dat een PostgreSQL-transactie al uren openstaat
De eigen sessies van OneUptime kunnen een transactie niet lang openhouden. Een andere client van zijn database wel: een `psql` die na `BEGIN` open is gebleven, een lange `pg_dump`, een rapportagetool, een voorbereide transactie die niemand heeft gecommit, of een replicatieslot waarvan de standby of de consument achterliep. Vacuum kan geen rij verwijderen die zo'n transactie misschien nog ziet, dus groeien tabellen en hun indexen en worden query's trager.

**OneUptime-gezondheid** noemt wat een transactie langer dan een uur heeft opengehouden: de sessie, met haar proces-ID, applicatie, gebruiker, adres en status; de voorbereide transactie, met haar gid; of het replicatieslot. Na 6 uur, of zodra het vacuum meer dan 100 miljoen transactie-ID's tegenhoudt, is het iets om op te lossen. Is het een back-up of het terugzetten van een back-up, zoals de `pg_dump` van `npm run backup`, dan zegt het dat erbij: laat die afmaken, tenzij hij vastzit. Beëindig nooit een sessie die een migratie van OneUptime draait.

Beëindig een sessie met het proces-ID dat de bevinding noemt. Haar open transactie wordt teruggedraaid:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime-gezondheid noemt ook een tabel met meer dan een miljoen dode rijen, meer dan een vijfde van zijn levende rijen, die vacuum al een dag niet heeft opgeschoond. Zodra niets vacuum nog tegenhoudt, voert u vacuum uit op de tabel die de bevinding noemt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Gebeurt het opnieuw, controleer dan of autovacuum aan staat, voor PostgreSQL en voor die tabel.
:::

:::details OneUptime-gezondheid meldt dat PostgreSQL, ClickHouse of Valkey niet antwoordt
**OneUptime-gezondheid** zegt waarom, met de eerste regel van de fout: de verbinding werd geweigerd, de hostnaam wordt niet omgezet, TLS mislukte, de authenticatie mislukte, de database bestaat niet, de datastore heeft alle clients die hij toestaat, hij start nog, of hij kan niet naar zijn schijf schrijven. De oplossing noemt de instellingen in `config.env` die u moet wijzigen, zoals `DATABASE_PASSWORD` bij een verkeerd PostgreSQL-wachtwoord, en daarna `npm start`. Een wachtwoord of een verbindingsreeks in de fout wordt nooit getoond.

PostgreSQL kan antwoorden terwijl de query's van OneUptime mislukken: elke verbinding van de eigen pool van OneUptime wordt bezet gehouden, door trage of geblokkeerde query's, dus wacht elke query op een verbinding en mislukt hij. OneUptime-gezondheid opent dan één eigen verbinding, buiten de pool, en meldt dat de pool vol is terwijl PostgreSQL antwoordt. Wachten op locks en de lange transacties van PostgreSQL in OneUptime-gezondheid noemen de sessies die in de weg zitten: beëindig die eerst. Een pool die vol was toen de controle begon en toen die eindigde, met wachtende query's, is het bekijken waard, ook als de query's nog doorkomen.

De pool van elke container bevat `DATABASE_MAX_OPEN_CONNECTIONS` verbindingen, standaard 50. Heeft OneUptime er meer nodig, verhoog het dan in `config.env` binnen de `max_connections` van PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, standaard 500), met ruimte voor de pool van elke container, en voer daarna `npm start` uit.
:::

:::details De schijf van PostgreSQL raakt vol
De meegeleverde PostgreSQL bewaart zijn gegevens in het volume `postgres`, op de eigen schijf van de server, die de schijfcontrole van ClickHouse al bewaakt. Heeft PostgreSQL een eigen schijf, stel dan `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` in op de grootte ervan (`500G`, `500Gi` of bytes) en voer `npm start` uit: **OneUptime-gezondheid** zegt dan hoe vol die is, met elke database en de WAL meegeteld, het bekijken waard vanaf 80% gebruikt en iets om op te lossen vanaf 90%, en **Gezondheid > Capaciteit** stuurt de hoofdbeheerders ook een e-mail. Stel het opnieuw in als u de schijf vergroot.

Een replicatieslot dat niets gebruikt - van een standby die is verwijderd, of van een back-up- of change-data-capture-tool die is gestopt - houdt elk WAL-segment vast sinds het voor het laatst werd gebruikt. OneUptime-gezondheid noemt een slot dat meer dan 1 GB vasthoudt, met het commando dat het verwijdert. Verwijder het alleen als niets het meer nodig heeft:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Weigert PostgreSQL een schrijfactie omdat zijn schijf vol is, dan meldt OneUptime-gezondheid dat tot 10 minuten na de laatste, of de grootte nu is ingesteld of niet, en zodra PostgreSQL niet meer antwoordt, meldt het dat zijn schijf hem heeft gestopt.
:::

:::details U hebt de DEBUG-regels van één service nodig
Open in het Admin Dashboard **OneUptime-gezondheid > Diagnoselogboeken** en verhoog het logniveau van één service: de app, de worker (met de kritieke workers erbij), de telemetrie-writer, de globale sondes of de globale Runner. Kies een niveau en hoelang: 15 minuten, 1 uur of 4 uur. Er herstart niets, dus wat u debugt, blijft zoals het is. De app, de worker en de telemetrie-writer loggen binnen 10 seconden op dat niveau; de meegeleverde sondes en de globale Runner doen dat vanaf hun volgende check-in, binnen een minuut. Elk gaat vanzelf terug naar `LOG_LEVEL` als de tijd om is, of als u **Nu terug naar LOG_LEVEL** kiest. **Logboeken van de instantie** legt vast wie welk niveau verhoogde, en wanneer het terugging. DEBUG-regels kunnen gevoelige gegevens bevatten, dus verhoog het niveau alleen zo lang als u het nodig hebt.

Om één service op een eigen niveau te houden, stelt u de variabele ervan in `config.env` in en voert u `npm start` uit: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` of `GLOBAL_RUNNER_LOG_LEVEL`, en met `docker-compose.scale.yml` `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` en `TELEMETRY_WRITER_LOG_LEVEL`. Is die leeg, dan volgt elk `LOG_LEVEL`.
:::

:::details Een foutmelding geeft een referentie
De referentie, zoals `1a2b3c4d`, is het begin van de id van het verzoek dat mislukte, en het antwoord van OneUptime op dat verzoek noemt de hele id in de header `X-Request-Id`. De ingress en de app schrijven de id allebei op hun regels van het verzoek: de ingress aan het eind van zijn toegangsregel, als `req=` en de id, en de app na het tijdstip en het niveau van elke regel die hij schrijft terwijl hij antwoordt, als `[ref 1a2b3c4d]`. De app schrijft een fout met de stack op een eigen regel die de referentie noemt, dus wie beide logs op de referentie doorzoekt, ziet wat er mislukte en waar:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

Met `LOG_FORMAT=json` bevat elke regel van de app de referentie in het veld `reference`, en de hele id in `requestId`.

Een proxy vóór OneUptime kan een eigen id meesturen in `X-Request-Id`, zodat zijn logs hetzelfde verzoek noemen. OneUptime behoudt een id die begint met acht hexadecimale cijfers en doorgaat met maximaal 120 letters, cijfers, punten, streepjes, underscores of dubbele punten, zoals een UUID, en vervangt elke andere id door een eigen id.
:::

## Volgende stappen

:::cards
- [De server afmaken](/docs/installation/self-hosting-guide#de-server-afmaken): E-mail, dan sms en oproepen, elk met een test.
- [Snelstart](/docs/introduction/quickstart): Uw eerste monitor, uw eerste dienstbeleid en uw eerste statuspagina.
- [OneUptime upgraden](/docs/installation/upgrading): Wat elke hoofdversie van u vraagt.
- [Zelf gehoste architectuur](/docs/self-hosted/architecture): Hoe de onderdelen samenwerken.
:::

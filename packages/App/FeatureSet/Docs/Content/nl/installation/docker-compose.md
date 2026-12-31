# Docker Compose

Draai een volledige, gratis OneUptime-instantie op één Linux-server met Docker Compose. Deze pagina brengt u van een nieuwe server naar een draaiende instantie en behandelt daarna HTTPS, het beveiligen voor productie, back-ups, updates en verwijderen. Wilt u in plaats daarvan aan de code van OneUptime zelf werken, zie dan [Lokale ontwikkeling](/docs/installation/local-development).

:::cards
- [OneUptime installeren](#oneuptime-installeren): Van een nieuwe server naar uw eerste account in vijf stappen.
- [HTTPS instellen](#https-instellen): Laat OneUptime een certificaat halen, of zet uw eigen proxy ervoor.
- [Checklist voor productie](#checklist-voor-productie): Wat geregeld moet zijn voordat er echt verkeer binnenkomt.
- [OneUptime bijwerken](#oneuptime-bijwerken): Overstappen op de nieuwste release.
:::

## Hoe het werkt

Docker Compose draait elk onderdeel van OneUptime als container op uw server. Al het verkeer komt binnen via de container `ingress`, die het naar de `app` doorstuurt. De app bewaart zijn gegevens in PostgreSQL en ClickHouse. Een meegeleverde sonde voert de controles van uw monitoren uit en meldt de resultaten terug via de ingress.

```mermaid title="De Docker Compose-installatie"
flowchart TB
    Users["Gebruikers en agents"]
    Proxy["Uw reverse<br/>proxy, optioneel"]
    Targets["Sites die u bewaakt"]
    subgraph Server["Uw server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Gegevensopslag"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"zonder proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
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
| `probe-1` | `oneuptime/probe` | Een globale sonde die de controles van uw monitoren uitvoert. Hij gebruikt het netwerk van de host. |
| `browser-runner` | `oneuptime/browser-runner` | De browsers waarin `probe-1` synthetische monitoren uitvoert: Chromium en Firefox. Alleen `probe-1` kan erbij. Een sonde die u zelf draait, heeft een eigen exemplaar nodig: zie [Synthetische monitoren uitvoeren](/docs/probe/custom-probe#synthetische-monitoren-uitvoeren). |
| `global-runner` | `oneuptime/runner` | De meegeleverde globale Runner, die de JavaScript-stappen van runbooks en de codecorrecties van OneUptime AI voor elk project uitvoert. |
| `postgres` | `postgres:17` | Configuratie en status: monitoren, incidenten, gebruikers. Opgeslagen in het volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetrie: logs, metrics, traces en exceptions. Opgeslagen in het volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Een cache die meerdere OneUptime-servers delen. Eén `app` bewaart zijn cache in zijn eigen proces, dus deze service start niet vanzelf: het profiel `ha` in `COMPOSE_PROFILES` start hem, en elk profiel van de schaal-overlay ook. |

Een nieuwe installatie draait `postgres:17`: `npm start` zet `POSTGRES_VERSION=17` in `config.env` voordat PostgreSQL voor het eerst start. Een installatie waarvan `config.env` geen `POSTGRES_VERSION` bevat, draait `postgres:15` totdat `npm run upgrade-postgres` haar naar PostgreSQL 17 en het volume `postgres-17` verplaatst, zoals [PostgreSQL naar een nieuwere hoofdversie verplaatsen](#postgresql-naar-een-nieuwere-hoofdversie-verplaatsen) beschrijft. De zelfstandige snelstart draait `postgres:15`.

Zonder Valkey bewaart de `app` in het eigen geheugen wat Valkey zou bewaren. Bij het stoppen schrijft hij dat naar PostgreSQL, dus bij het herstarten of bijwerken van OneUptime gaat er niets verloren. Wordt hij afgebroken of valt zijn server uit, dan wordt iedereen die hij wilde oproepen alsnog opgeroepen: alleen de laatste seconden van een paar tellingen gaan verloren, en wie op dat moment aan het inloggen was, begint opnieuw. Geeft u OneUptime later een Valkey, of zet u die weer uit, dan verhuist wat geteld is mee, en wat niet verloren mag gaan, blijft in PostgreSQL.

> [!NOTE]
> Om de service `valkey` te draaien, voegt u `ha` toe aan `COMPOSE_PROFILES` en stelt u `VALKEY_HOST=valkey` in `config.env` in. Hij draait [Valkey](https://valkey.io), de BSD-gelicentieerde fork van Redis 7.2, geconfigureerd via de instellingen `VALKEY_*`. Elke server die het Redis-protocol spreekt, werkt: wijs `VALKEY_HOST` naar een beheerde Redis als u dat liever hebt. Tot 13.0.0 heetten deze instellingen `REDIS_*`; de oude namen worden nog steeds gelezen, en de container luistert nog steeds naar de hostnaam `redis`. Een oudere `config.env` hoeft niet te worden aangepast: wanneer `VALKEY_HOST` of `REDIS_HOST` daarin naar de service `valkey` wijst en niets die start, maakt `npm start` die instelling leeg en meldt dat.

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
- **Poorten 80, 443 en 4317** vrij op de server. De tabel hieronder toont elke poort die OneUptime op de host gebruikt.

| Hostpoort | Gebruikt door | Instelling | Waarvoor |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Het dashboard, de API, de opname van telemetrie en de validatie door Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS voor uw instantie als OneUptime het certificaat beheert, en voor statuspagina's en dashboards op eigen domeinen. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP via gRPC zonder TLS, van OpenTelemetry-exporters en van uw eigen proxy. Laat de instelling leeg om hem te sluiten. Zie [OTLP via gRPC versturen](#otlp-via-grpc-versturen). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Laat `npm run backup` en `restore.sh` PostgreSQL bereiken vanaf de server zelf. Hij is alleen op `127.0.0.1` gepubliceerd. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | De eigen server van de sonde. Niets buiten de server heeft hem nodig. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Waar `probe-1` hem synthetische controles geeft, alleen op `127.0.0.1`. Gebruikt een ander programma de poort, dan zegt `npm start` dat: stel hier een vrije poort in. |
| 5140, UDP en TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog van uw netwerkapparaten. Zie [Netwerkgebeurtenissen](/docs/monitor/network-events). |
| 2055, 4739 en 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX en sFlow van uw netwerkapparaten. Zie [Netwerkverkeer](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Houdt een ander programma op de server de poort bezet, stel dan een poort boven 1024 in, zoals `1162`, en stuur de traps van uw apparaten daarheen. Zie [Netwerkapparaat-monitor](/docs/monitor/network-device-monitor). |

`probe-1` gebruikt het netwerk van de host en luistert dus op elk adres van de server naar syslog, flowrecords en SNMP-traps. Laat via uw firewall alleen uw netwerkapparaten die poorten bereiken. Om een ontvanger te sluiten, zet u zijn instelling op `false` in `config.env` en voert u `npm start` uit: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (alle drie de flowpoorten) of `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Een flowpoort die op `0` staat, sluit alleen die poort. De overlay voor weinig RAM, `docker-compose.low-ram.yml`, houdt de syslog-ontvanger en de flowcollector uit.

Deze poorten hoeven niet vrij te zijn. Houdt een ander programma er een bezet, dan blijft die ontvanger uit en draait de rest van OneUptime. Het log van de sonde zegt welke poort hij niet kon openen, en `npm run doctor` noemt de instelling die hem verplaatst.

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
- De overlay voor weinig RAM en de schaal-overlay.
- OTLP via gRPC op poort 4317, die de volledige installatie opent: de snelstart opent hem alleen zolang `ONEUPTIME_OTLP_GRPC_PORT` in `.env` is ingesteld, zoals de kop van het bestand laat zien.

Als u Docker met de Compose v2-plugin al hebt en OneUptime wilt starten zonder de repository te klonen of Node.js op de host te installeren, downloadt u het zelfstandige bestand `compose.quickstart.yml`, met het seccomp-profiel van de sonde ernaast, en start u het in die map:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Bij de eerste start genereert `init-secrets` willekeurige 256-bits geheimen in blijvende Docker-volumes zodat herstarts ze automatisch hergebruiken, en de ClickHouse-configuratie is rechtstreeks in het Compose-bestand opgenomen. De service `browser-runner` draait de browsers van uw synthetische monitoren afgeschermd zoals in de volledige installatie, met het seccomp-profiel in `compose.quickstart.seccomp.json`: houd het in dezelfde map, anders stopt de start voordat er iets verandert.

Plaats om een eigen `HOST`, HTTPS, poorten, e-mail of eigen geheimen in te stellen een standaard `.env`-bestand naast `compose.quickstart.yml` en voer opnieuw `docker compose -f compose.quickstart.yml up -d` uit. Elke instelling die [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) heeft voor de app, de ingress, de sonde en de runner werkt daar, met dezelfde standaardwaarde als in de volledige installatie. Zet een waarde met een `$` of een `#` erin tussen enkele aanhalingstekens, zoals `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: zonder die leest Compose de `$` als het begin van een variabele en de `#` als het begin van een opmerking.

Maak daarna het beheerdersaccount aan met de registratielink die de app naar zijn log schrijft zodra hij draait: alleen die link, met het installatietoken van de server, kan het eerste account aanmaken. Zo vindt u hem:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Werkt er iets niet, voer dan de doctor van de snelstart uit naast `compose.quickstart.yml`. Hij draait op het eigen image van OneUptime, op het netwerk van de snelstart, en heeft dus de repository noch Node.js nodig:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Hij controleert of PostgreSQL en ClickHouse antwoorden (en Valkey, als `.env` er een noemt) en of de app gereed is, vraagt OneUptime wat het van zichzelf ziet, zoals `npm run doctor` doet, en somt op wat er mis is, het ergste eerst, elk met de oplossing, en daarna wat het weten waard is maar geen fout is, gemarkeerd met •, zoals welke producten zijn uitgeschakeld. Hij eindigt met `1` wanneer iets dat met ✗ is gemarkeerd moet worden opgelost, en accepteert `--json` en `--quiet` zoals `npm run doctor`. De containers zelf ziet hij niet, en hij zegt daarvoor `docker compose -f compose.quickstart.yml ps` uit te voeren, tenzij u hem voor die run de Docker-socket geeft, alleen-lezen:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details De zelfstandige snelstart op Unraid uitvoeren met Compose Manager
Installeer Compose Manager (of Compose Manager Plus) via het tabblad Apps in Unraid en maak daarna blijvende mappen aan op een SSD- of cache-gebaseerde `appdata`-share zodat PostgreSQL, ClickHouse en de gegenereerde geheimen buiten `docker.img` blijven:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Open Docker in Unraid, klik op Add Stack en noem de stack `oneuptime`. Plak `https://oneuptime.com/compose.quickstart.yml` in het tabblad Compose en vervang het blok `volumes:` onderaan door dit: de gegevens en de geheimen komen in die mappen, en de andere volumes blijven in `docker.img`:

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

De stack heeft naast zijn Compose-bestand ook `compose.quickstart.seccomp.json` nodig, het beveiligingsprofiel van de browsers van de sonde: zonder dat bestand start er niets. Download het in de terminal van Unraid naar de map van de stack (dit is de map van een stack met de naam `oneuptime`; hebt u een andere naam of map gekozen, gebruik dan die):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

De WebGUI van Unraid gebruikt poorten 80 en 443, dus verplaats OneUptime in het tabblad ENV naar andere poorten en stel `HOST` in op het adres en de poort van uw Unraid-server (of zet uw reverse proxy ervoor met `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

In `compose.quickstart.yml` bereikt `probe-1` de service `ingress` via het interne bridge-netwerk `oneuptime`, waardoor het verplaatsen van de hostpoorten de meegeleverde sonde niet verbreekt. Klik op Compose Up en open `http://192.168.1.50:8080`.
:::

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

`config.env` gaat elk wachtwoord en elke sleutel van uw installatie bevatten. `npm start` maakt het bestand alleen voor u leesbaar en schrijfbaar (modus `600`) voordat het ze erin schrijft, en waarschuwt voor een `config.env` die andere gebruikers van de server kunnen lezen. Zie [Geheimen in uw geheimenopslag bewaren](/docs/self-hosted/hardening#geheimen-in-uw-geheimenkluis-bewaren).

`config.example.env` somt de instellingen op die de meeste installaties wijzigen. Elke andere instelling die de server van OneUptime leest, werkt ook in `config.env`, zoals `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` voor de limiet op aanmeldpogingen: `npm start` geeft die door aan OneUptime, en een instelling die u niet instelt, houdt haar standaardwaarde.

De [Instellingenreferentie](/docs/self-hosted/settings-reference) somt elke instelling op, met haar standaardwaarde en de waarde van de Helm-chart die haar instelt.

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

Een kale `docker compose` leest `.env`, niet `config.env`. Wilt u die zonder `WithConfig.sh` uitvoeren, koppel het ene bestand dan één keer aan het andere: `ln -s config.env .env`. De overlay voor weinig RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`) voegt die ook dan niet toe, en variabelen die uw shell exporteert gaan voor op die in `.env`. Rekent u op een van beide, gebruik dan `npm start` of `sh Scripts/Install/WithConfig.sh docker compose ...`.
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

OneUptime serveert gewoon HTTP totdat u een van drie manieren kiest om HTTPS toe te voegen:

| | OneUptime een certificaat laten halen | Uw eigen certificaat gebruiken | Uw eigen reverse proxy gebruiken |
| --- | --- | --- | --- |
| **TLS eindigt bij** | De `ingress` van OneUptime, met een gratis certificaat van Let's Encrypt dat hij zelf vernieuwt | De `ingress` van OneUptime, met een certificaat dat u hem geeft: van uw eigen certificeringsinstantie, een wildcardcertificaat of een gekocht certificaat | Uw proxy: Caddy, Nginx of een load balancer |
| **U hebt nodig** | Een openbare domeinnaam die naar de server wijst, en poorten 80 en 443 die vanaf internet bereikbaar zijn | Een certificaat voor uw domein en de bijbehorende privésleutel | Een proxy, en een certificaat voor uw domein |
| **Instellingen** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statuspagina's op eigen domeinen** | Werken zonder extra instellingen | Gratis certificaten met `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, of een certificaat dat u voor elk domein uploadt | Uw proxy moet die domeinen ook serveren: zie [Eigen domeinen achter uw eigen proxy](#eigen-domeinen-achter-uw-eigen-proxy) |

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

`HOST` moet een domeinnaam zijn: OneUptime kan geen certificaat krijgen voor een IP-adres of voor `localhost`. Blijft `LETS_ENCRYPT_ACCOUNT_KEY` leeg, dan maakt OneUptime zelf de sleutel van zijn Let's Encrypt-account en bewaart die in zijn database, versleuteld met `ENCRYPTION_SECRET`, zodat ook een back-up van de database hem bewaart: `npm start` schrijft geen sleutel in `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` ontvangt verlengingsmeldingen van Let's Encrypt.

#### Herstart met de nieuwe instellingen

```bash
npm start
```

#### Open uw instantie via HTTPS

Open `https://oneuptime.example.com`. OneUptime bestelt het certificaat bij het starten, controleert het daarna elk uur en vernieuwt het als er minder dan 30 dagen over zijn. Totdat het eerste certificaat binnen is, meestal binnen enkele minuten, levert de ingress een tijdelijk zelfondertekend certificaat en waarschuwt uw browser u.
:::

### Certificaten bestellen bij een andere ACME-server, of via DNS

OneUptime bestelt het certificaat van `HOST` en die van de eigen domeinen bij Let's Encrypt, dat elke naam controleert door er vanaf internet verbinding mee te maken op poort 80. Instellingen in `config.env` veranderen dat:

- **Een andere ACME-server.** `ACME_DIRECTORY_URL` bestelt ze bij een eigen certificeringsinstantie die ACME spreekt en die een server zonder internettoegang kan bereiken, zoals step-ca, HashiCorp Vault of Active Directory Certificate Services; of bij een openbare die om een external account binding vraagt, zoals ZeroSSL of Sectigo.
- **De naam van `HOST` via DNS (DNS-01).** `ACME_DNS_PROVIDER` bewijst de naam van `HOST` met het TXT-record `_acme-challenge.<HOST>`, dat OneUptime vóór de controle via de API van uw DNS-provider toevoegt en erna weer verwijdert, zodat poort 80 dicht kan blijven voor internet. Het werkt met Cloudflare en Amazon Route 53. Eigen domeinen zijn de namen van hun eigenaren, in zones waarin OneUptime niet kan schrijven: die worden nog steeds op poort 80 gecontroleerd.

Stel ze in naast de instellingen van [OneUptime een certificaat laten halen](#oneuptime-een-certificaat-laten-halen), en herstart met `npm start`. Een `config.env` van vóór deze instellingen heeft hun regels niet: `npm run update` voegt ze toe.

#### Uw eigen ACME-server

Met step-ca bijvoorbeeld, op een netwerk dat internet niet bereikt:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime maakt via HTTPS verbinding met de ACME-server en moet dus het certificaat van die server vertrouwen: zet het rootcertificaat van uw certificeringsinstantie in het bestand dat `TRUSTED_CA_CERTIFICATES_FILE` noemt (zie [Uw eigen certificeringsinstantie vertrouwen](#uw-eigen-certificeringsinstantie-vertrouwen)). Zonder dat mislukt de bestelling, en dat wordt gemeld. De ACME-server controleert daarna de naam van `HOST` op poort 80 van de server, of via DNS met `ACME_DNS_PROVIDER`. Browsers vertrouwen het certificaat wanneer de apparaten waarop ze draaien uw certificeringsinstantie vertrouwen, en `npm run doctor` controleert het ook aan de hand van dat bestand.

Vraagt een ACME-server om een external account binding, stel dan de sleutel-ID en de HMAC-sleutel in die hij u toont, hier die van ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spreidt zijn bestellingen alleen om binnen de rate limits van Let's Encrypt te blijven wanneer het bij Let's Encrypt bestelt. Een certificaat dat korter dan 90 dagen geldig is, zoals die van step-ca (24 uur, tenzij u dat wijzigt), wordt vernieuwd, en **OneUptime-gezondheid** en `npm run doctor` waarschuwen ervoor, op hetzelfde deel van zijn looptijd als bij een certificaat van 90 dagen: dat van `HOST` wordt in het laatste derde vernieuwd, 8 uur voordat een certificaat van 24 uur verloopt.

#### Bewijs de naam van HOST via DNS

Maak bij Cloudflare in **My Profile > API Tokens** een API-token aan met de machtigingen **Zone > Zone > Read** en **Zone > DNS > Edit** voor de zone die `HOST` bevat:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Geef bij Amazon Route 53 de toegangssleutel van een IAM-gebruiker op:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

Laat op een EC2-instantie de toegangssleutel leeg om in plaats daarvan de rol van het instantieprofiel te gebruiken, en stel de hoplimiet voor metadata van de instantie in op 2, zodat containers die bereiken. De IAM-gebruiker of -rol heeft deze machtigingen nodig:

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

OneUptime wacht tot Route 53 het record op al zijn naamservers serveert voordat de ACME-server het controleert. Mislukt een bestelling, dan zegt **OneUptime-gezondheid** in het Admin Dashboard waarom, zoals de DNS-provider antwoordde: een token of sleutel die hij niet accepteert, een ontbrekende machtiging, of geen zone die `HOST` bevat. Een record dat OneUptime na een bestelling niet kan verwijderen, kan geen kwaad: het log noemt het, en u kunt het met de hand verwijderen.

### Uw eigen certificaat gebruiken

De ingress van OneUptime serveert `HOST` via HTTPS met een certificaat dat u al hebt: een certificaat dat uw eigen certificeringsinstantie uitgaf, een wildcardcertificaat of een gekocht certificaat. Er komt geen proxy voor, en er wordt niets bij Let's Encrypt besteld.

:::steps
#### Zet het certificaat in de map certs

Kopieer het certificaat, gevolgd door zijn keten, en de privésleutel naar de map `certs` van de OneUptime-map, en maak de sleutel alleen leesbaar voor de eigenaar:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Beide bestanden zijn in PEM-vorm. Het certificaatbestand begint met `-----BEGIN CERTIFICATE-----`: eerst het certificaat van uw domein, daarna de certificaten van de instanties die het uitgaven, zoals `fullchain.pem` ze bevat. Het sleutelbestand begint met `-----BEGIN PRIVATE KEY-----`, of een vergelijkbare regel, en heeft geen wachtwoordzin, want die kan de ingress niet intypen: `openssl pkey -in key.pem -out key-without-passphrase.pem` schrijft het zonder. Een `.pfx`- of `.p12`-bestand levert beide met `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` en `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git laat uw bestanden in de map `certs` met rust.

#### Noem de bestanden in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Het certificaat moet `HOST` dekken: de naam zelf, of een wildcard zoals `*.example.com`. Beide paden beginnen met `./certs/`: Docker Compose koppelt die map alleen-lezen aan de ingress, en geen andere map van deze server. Een `config.env` van vóór deze instellingen heeft de regels niet: `npm run update` voegt ze toe.

#### Herstart met de nieuwe certificaatinstellingen

```bash
npm start
```

`npm start` controleert eerst de bestanden, zoals de ingress dat doet. Het stopt wanneer een bestand ontbreekt, wanneer de sleutel niet bij het certificaat hoort, wanneer het certificaat `HOST` niet dekt, verlopen is of na zijn keten komt, en wanneer `PROVISION_SSL=true` daarnaast nog een certificaat voor `HOST` zou bestellen. Het zegt wat u moet wijzigen, en met welk certificaat `HOST` wordt geserveerd wanneer er niets mis is. `npm run doctor` zegt hetzelfde.

#### Open uw instantie en bekijk uw certificaat

Open `https://oneuptime.example.com`. Uw browser toont uw certificaat.
:::

Om het certificaat te vernieuwen, kopieert u de nieuwe bestanden over de oude, onder dezelfde namen. De ingress leest ze elke minuut opnieuw en serveert het nieuwe certificaat binnen een minuut of twee, zonder herstart. Hij serveert alleen een paar dat zijn controles doorstaat: een vernieuwd certificaat met de oude sleutel wordt bijvoorbeeld niet geserveerd. De ingress houdt dan het certificaat dat hij heeft en zegt waarom in zijn log, `docker compose logs ingress`.

**OneUptime-gezondheid** in het Admin Dashboard waarschuwt 14 dagen voordat het certificaat waarmee `HOST` wordt geserveerd verloopt, en stuurt de serverbeheerders een e-mail. Het zegt ook wanneer de ingress in plaats daarvan zijn tijdelijke certificaat serveert, wat gebeurt wanneer hij het uwe nog nooit heeft kunnen serveren, en waar u moet kijken.

De [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs) koppelt de map `certs` naast `compose.quickstart.yml` op dezelfde manier aan zijn ingress: kopieer de bestanden daarheen, zet dezelfde regels in zijn `.env` en voer `docker compose -f compose.quickstart.yml up -d` uit. Bestaat de map niet, dan maakt Docker hem aan zodra de snelstart start, op Linux met root als eigenaar: maak hem eerst zelf aan met `mkdir certs` om er zonder `sudo` bestanden in te kopiëren. De snelstart heeft geen `npm start` dat de bestanden controleert: als zijn ingress ze niet serveert, zegt `docker compose -f compose.quickstart.yml logs ingress` waarom.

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

De laatste regel houdt ook de poort van OTLP via gRPC op het loopbackadres, waar [uw proxy hem kan bereiken](#via-uw-eigen-proxy).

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

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die Caddy en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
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
De certificaatpaden zijn de plekken waar Certbot een Let's Encrypt-certificaat neerzet; gebruik de paden van uw eigen certificaat als het ergens anders vandaan komt. Controleer het bestand en laad Nginx opnieuw met `sudo nginx -t && sudo systemctl reload nginx`.

Op Red Hat Enterprise Linux, systemen die daarop zijn gebaseerd zoals Rocky Linux en AlmaLinux, en Fedora laat SELinux Nginx geen verbinding maken met OneUptime, en bezoekers krijgen **502 Bad Gateway** totdat u `sudo setsebool -P httpd_can_network_connect on` uitvoert.

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die Nginx en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Draai Traefik op deze server als service, of in een container met `network_mode: host`, zodat hij `127.0.0.1:8080` bereikt. De statische configuratie noemt de entrypoints, een certificaatresolver en een langere leestime-out, en een bestand met dynamische configuratie stuurt `HOST` naar OneUptime:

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
Traefik haalt en vernieuwt het certificaat zelf, geeft de hostnaam door, zet `X-Forwarded-Proto` en `X-Forwarded-For` in de plaats van wat een bezoeker meestuurt, en laat WebSocket-verbindingen en MCP-streams door. Vanaf Traefik 3 breekt hij een verzoek af dat hij niet binnen 60 seconden heeft gelezen, zoals een lange upload: `readTimeout` geeft hem de 300 seconden van de eigen ingress van OneUptime. Hij beperkt de verzoekbody niet, en de ingress van OneUptime weigert er een van meer dan 50 MB. Herstart Traefik nadat u de statische configuratie hebt gewijzigd; het dynamische bestand leest hij zelf opnieuw.

Docker-labels op de ingress van OneUptime kunnen de plaats van het dynamische bestand innemen. Noem daarvoor Docker als provider in de statische configuratie in plaats van `file`, en koppel `/var/run/docker.sock` in Traefik wanneer hij in een container draait:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Maak `docker-compose.override.yml` aan naast `docker-compose.yml`, of voeg dit toe aan het bestand dat u al hebt; `npm start` en `npm run update` lezen het:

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

Voer daarna `npm start` uit. De entrypoints, de certificaatresolver en de leestime-out blijven in de statische configuratie, omdat labels ze niet kunnen instellen. `7849` is de poort waarop de ingress in zijn container HTTP aanneemt.

Staat ook de proxy van Cloudflare voor Traefik, zet dan de adressen van Cloudflare onder `forwardedHeaders.trustedIPs` van het entrypoint, zodat Traefik het adres van de bezoeker behoudt dat Cloudflare meestuurt, en stel `TRUSTED_PROXY_HOPS=3` in: Cloudflare, Traefik en de ingress.

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die Traefik en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy leest het certificaat, gevolgd door zijn keten, en de sleutel uit één bestand: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Behoud de sectie `global` van `/etc/haproxy/haproxy.cfg`, en zet deze secties erna, in plaats van de rest:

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
`:::443 v4v6` neemt bezoekers via IPv6 en IPv4 aan. HAProxy geeft de hostnaam door zoals de browser die stuurde, `option forwardfor` voegt het adres van de bezoeker toe aan `X-Forwarded-For`, en `timeout tunnel` houdt WebSocket-verbindingen open zolang ze stil zijn. Hij beperkt de verzoekbody niet, en de ingress van OneUptime weigert er een van meer dan 50 MB. Controleer het bestand en laad HAProxy opnieuw met `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die HAProxy en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
Zet op Debian en Ubuntu de modules aan die de site nodig heeft:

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
Apache voegt het adres van de bezoeker zelf toe aan `X-Forwarded-For`. `upgrade=websocket` vereist Apache 2.4.47 of nieuwer. De certificaatpaden zijn de plekken waar Certbot een Let's Encrypt-certificaat neerzet; gebruik de paden van uw eigen certificaat als het ergens anders vandaan komt. Zet de site aan en laad Apache opnieuw met `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

Op Red Hat Enterprise Linux, systemen die daarop zijn gebaseerd zoals Rocky Linux en AlmaLinux, en Fedora laat SELinux Apache geen verbinding maken met OneUptime, en bezoekers krijgen **503 Service Unavailable** totdat u `sudo setsebool -P httpd_can_network_connect on` uitvoert.

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die Apache en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare beëindigt TLS aan zijn edge, en `cloudflared` op deze server brengt elk verzoek naar de ingress, zodat geen enkele poort van deze server open hoeft te staan voor internet. Maak de tunnel aan met `cloudflared tunnel create oneuptime`, dat het bestand met de inloggegevens schrijft, en wijs `HOST` ernaar met `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Verplaats daarna het bestand met de inloggegevens naar `/etc/cloudflared`, en stuur `HOST` naar de ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Draai `cloudflared` op deze server als service, of in een container met `network_mode: host`, zodat het `localhost:8080` bereikt, en herstart het nadat u het bestand hebt gewijzigd. Beheert u de tunnel in plaats daarvan vanuit het dashboard van Cloudflare, routeer `HOST` daar dan naar de service `http://localhost:8080`.

Cloudflare geeft de hostnaam door, stuurt `X-Forwarded-Proto`, voegt het adres van de bezoeker toe aan `X-Forwarded-For` en laat WebSocket-verbindingen door. Het breekt een verzoek af met fout 524 wanneer OneUptime er meer dan 100 seconden over doet om te antwoorden, waar de eigen ingress van OneUptime 300 seconden wacht. Op de abonnementen Free en Pro accepteert het verzoekbody's tot 100 MB, meer dan de 50 MB die de ingress van OneUptime accepteert.

Cloudflare geeft alleen de namen door die het serveert: statuspagina's, dashboards en formulieren op hun eigen domeinen bereiken de tunnel alleen als zones van uw Cloudflare-account, elk naar de tunnel gerouteerd met een eigen regel boven de laatste, of als custom hostnames van Cloudflare for SaaS.

`config.env` behoudt de instellingen uit de stappen hierboven: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die Cloudflare en de ingress telt, omdat `cloudflared` geen adres aan `X-Forwarded-For` toevoegt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Een Application Load Balancer beëindigt TLS met een certificaat van AWS Certificate Manager, en stuurt elk verzoek door naar poort 80 van deze server. Sla, zoals bij elke proxy op een andere machine, de eerste stap hierboven over: de ingress blijft op poort 80 en 443, en alleen de beveiligingsgroep van de load balancer mag ze bereiken. Stel de load balancer in met:

- Een target group met het protocol `HTTP` en de poort `80`, deze server als target, en health checks op het pad `/status/live`, waarop OneUptime antwoordt wat de hostnaam ook is.
- Een listener voor `HTTPS` op poort 443, met uw certificaat, die doorstuurt naar de target group, en een voor `HTTP` op poort 80 die omleidt naar HTTPS.
- Een idle timeout van 300 seconden in de attributen van de load balancer, in plaats van 60, zo lang als de eigen ingress van OneUptime op zijn traagste antwoorden wacht.

De load balancer geeft de hostnaam door, stuurt `X-Forwarded-Proto`, voegt het adres van de bezoeker toe aan `X-Forwarded-For` en laat WebSocket-verbindingen door. Hij beperkt de verzoekbody niet, en de ingress van OneUptime weigert er een van meer dan 50 MB.

`config.env` behoudt de instellingen uit de stap die OneUptime vertelt dat het achter een proxy staat: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` en `TRUSTED_PROXY_HOPS=2`, die de load balancer en de ingress telt. `npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Elk van hen stuurt `X-Forwarded-Proto`, dat OneUptime vertelt dat een bezoeker via HTTPS kwam. Elke andere proxy moet het ook sturen, anders worden de aanmeldcookies van statuspagina's en dashboards op uw eigen domeinen niet op HTTPS gehouden.

#### Open uw instantie via de proxy

Open `https://oneuptime.example.com`. U zou de aanmeldpagina van OneUptime moeten zien, geleverd met het certificaat van uw proxy.
:::

> [!NOTE]
> Ook OpenTelemetry bereikt OneUptime via uw proxy: via HTTP op `/otlp`, en via gRPC, zoals [Via uw eigen proxy](#via-uw-eigen-proxy) beschrijft.

### Sondes, agents en de CLI door een firewall laten

Een webapplicatiefirewall vóór OneUptime, zoals die van Cloudflare of AWS WAF, kan verzoeken weigeren die niet van een browser komen. De programma's van OneUptime noemen hun naam in de header `User-Agent` van elk verzoek, zodat u een regel kunt schrijven die ze doorlaat:

| Programma | `User-Agent` |
| --- | --- |
| [Sondes](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agents op uw [servers](/docs/monitor/server-monitor), [Docker-hosts](/docs/telemetry/docker-host) en [Kubernetes-clusters](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| De AI-agent voor Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| De andere [AI-agents voor de infrastructuur](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| De [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| De [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Vergelijk elke naam tot aan de schuine streep: de versie erachter verandert met elke release. Iedereen kan deze namen versturen, dus laat de regel alleen de controles op bots en browsers overslaan; OneUptime controleert zelf de sleutel van elk programma. OpenTelemetry Collectors en SDK's sturen eigen namen, en wat een sonde [voor andere systemen doorgeeft](/docs/probe/incoming-request-ingress), houdt de `User-Agent` van de afzender.

### Eigen domeinen achter uw eigen proxy

Statuspagina's, dashboards en formulieren op hun eigen domeinen bereiken OneUptime ook via uw proxy, dus de proxy moet elk van die domeinen via HTTPS serveren. Twee opstellingen doen dat zonder dat de proxy hoeft te veranderen wanneer iemand een domein toevoegt, en alleen voor een domein waarvan OneUptime het CNAME-record heeft geverifieerd:

| | Caddy bestelt de certificaten | HAProxy geeft de domeinen door aan OneUptime |
| --- | --- | --- |
| **Wie het certificaat van een domein bestelt** | Caddy, de eerste keer dat iemand het domein opent | OneUptime, bij Let's Encrypt, zodra het domein is geverifieerd |
| **Het certificaat van HOST** | Dat van Caddy | Dat van uw proxy |
| **Instellingen** | Die van de stappen hierboven | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx doet geen van beide: het bestelt geen certificaten, en terwijl het TLS voor `HOST` beëindigt, kan het niet ook andere namen in hun geheel doorgeven en toch elke bezoeker aan OneUptime noemen. Upload achter Nginx voor elk domein een certificaat onder **Meer velden** van dat domein, of zet in plaats daarvan Caddy of HAProxy voor OneUptime.

#### Laat Caddy de certificaten bestellen

Voordat Caddy een certificaat bestelt voor een naam waarvoor het er nog geen heeft, vraagt het OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` antwoordt `200` voor het domein van een statuspagina, een dashboard of een formulier waarvan OneUptime het CNAME-record heeft geverifieerd, en `404` voor elke andere naam, zodat niemand Caddy certificaten kan laten bestellen voor eigen namen. Vervang de Caddyfile uit de stappen hierboven door:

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

Laad Caddy opnieuw, bijvoorbeeld met `sudo systemctl reload caddy`. `config.env` behoudt de instellingen uit de stappen hierboven, `TRUSTED_PROXY_HOPS=2` inbegrepen: Caddy vervangt elke `X-Forwarded-For` die een bezoeker meestuurt door het adres dat het ziet.

Het eerste bezoek aan een pas geverifieerd domein wacht een paar seconden terwijl Caddy het certificaat ervan bestelt. Een domein dat in de laatste minuut is geverifieerd, kan `404` antwoorden totdat die minuut voorbij is, omdat OneUptime elk antwoord een minuut bewaart. Caddy geeft elke naam door zoals de browser die stuurde, zodat OneUptime de statuspagina, het dashboard of het formulier van dat domein serveert.

#### Geef de domeinen met HAProxy door aan OneUptime

Hier beëindigt HAProxy TLS voor `HOST` met zijn eigen certificaat, en geeft het elke andere naam in zijn geheel door aan de ingress van OneUptime, die het certificaat van elk domein bij Let's Encrypt bestelt en serveert, zoals hij dat zonder proxy ervoor doet. Een verbinding die in haar geheel wordt doorgegeven, heeft geen `X-Forwarded-For` waaraan de proxy de bezoeker kan toevoegen, dus noemt HAProxy elke bezoeker in plaats daarvan met het PROXY-protocol, op elke verbinding die het naar de ingress opent, ook die van `HOST`. De ingress voegt dan het enige `X-Forwarded-For`-item toe dat OneUptime telt, dus gaat `TRUSTED_PROXY_HOPS` terug naar `1`.

De ingress ziet de verbindingen van HAProxy binnenkomen vanaf de gateway van het Docker-netwerk van OneUptime. Toon het adres ervan:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Zet het in `config.env`, in plaats van `172.18.0.1`, naast de instellingen uit de stappen hierboven:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy leest het certificaat van `HOST`, gevolgd door zijn keten, en de sleutel ervan uit één bestand: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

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

Controleer het bestand en laad HAProxy opnieuw met `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, en voer daarna `npm start` uit. De ingress neemt nu op poort 8080 en 8443 alleen verbindingen aan die met het PROXY-protocol openen, en `npm start`, `npm run doctor` en de meegeleverde sonde bereiken hem in plaats daarvan op `127.0.0.1:7848` (zie [Achter een load balancer die het PROXY-protocol stuurt](#achter-een-load-balancer-die-het-proxy-protocol-stuurt)).

`npm run doctor -- --all` zegt dan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Een eigen domein wordt binnen 15 minuten na de verificatie met zijn eigen Let's Encrypt-certificaat geserveerd: de kolom Status ervan zegt wanneer.

## OTLP via gRPC versturen

De ingress neemt OTLP via gRPC zonder TLS aan op poort 4317 van de server, de standaardpoort van OpenTelemetry, waar `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` hem publiceert. Wijs een exporter naar `oneuptime.example.com:4317` met TLS uit, en stuur uw ingestiesleutel mee in de header `x-oneuptime-token`. In een OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Zonder TLS kan iedereen op het netwerk tussen de exporter en OneUptime de ingestiesleutel en de telemetrie lezen, dus gebruik poort 4317 op een netwerk dat u vertrouwt. Stuur gRPC via internet over TLS: naar poort 443 wanneer OneUptime zijn adres zelf via HTTPS serveert, met een Let's Encrypt-certificaat (`PROVISION_SSL=true`) of [uw eigen certificaat](#uw-eigen-certificaat-gebruiken) (`SSL_CERTIFICATE_FILE`), of via uw eigen proxy.

### Via uw eigen proxy

Uw proxy beëindigt TLS, dus exporters versturen via TLS naar `oneuptime.example.com:443`, zonder `insecure: true`. Ingesteld zoals [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken) laat zien, geven Caddy, Traefik, HAProxy en Apache gRPC samen met al het andere door. Nginx geeft trailers standaard niet door, en daarin zegt gRPC of OneUptime de telemetrie heeft aangenomen, dus de configuratie ervan stuurt gRPC naar poort 4317, als HTTP/2 zonder TLS.

Elke andere proxy moet HTTP/2 van de exporters aannemen, en ofwel trailers doorgeven ofwel de paden die beginnen met `/opentelemetry.proto.collector.` ook naar poort 4317 sturen. Staat de proxy op een andere machine, dan is dat poort 4317 van deze server in plaats van `127.0.0.1:4317`: laat alleen de proxy die bereiken.

### De poort sluiten

Laat de instelling leeg in `config.env` en voer `npm start` uit:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP via HTTP blijft werken op `ONEUPTIME_HTTP_PORT`. Een `config.env` van vóór deze instelling heeft er geen regel voor, dus de poort blijft dicht totdat `npm run update` de regel toevoegt. `NGINX_HTTP2=off` zet gRPC op deze poort ook uit.

`npm run doctor` stuurt de poort een aanroep zonder sleutel, zoals een exporter dat zou doen, en zegt of OneUptime erop antwoordt.

## Adressen van bezoekers

OneUptime telt elke bezoeker op het adres waarvandaan hij verbinding maakt: de aanmeldlimieten, de andere limieten per adres en de IP-allowlists van statuspagina's en dashboards lezen het allemaal. Drie opstellingen hebben een instelling nodig om dat adres het eigen adres van de bezoeker te laten zijn:

| Opstelling | Instelling |
| --- | --- |
| Mensen bereiken OneUptime via IPv6, bijvoorbeeld via een `AAAA`-record | IPv6 op het netwerk van OneUptime, in `docker-compose.override.yml` |
| Uw eigen reverse proxy staat voor OneUptime | `TRUSTED_PROXY_HOPS=2`, met de ingress gepubliceerd op `127.0.0.1` (zie [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken)) |
| Een load balancer die elke verbinding zelf beëindigt, staat voor OneUptime: die van DigitalOcean of Hetzner, een Linode NodeBalancer, een AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, met de adressen van de load balancer (zie [Achter een load balancer die het PROXY-protocol stuurt](#achter-een-load-balancer-die-het-proxy-protocol-stuurt)) |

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

### Achter een load balancer die het PROXY-protocol stuurt

Een load balancer die elke verbinding zelf beëindigt, geeft elke bezoeker vanaf zijn eigen adres door aan OneUptime, dus OneUptime telt hen allemaal als één bezoeker. De meeste van zulke load balancers kunnen het PROXY-protocol sturen, dat de bezoeker aan het begin van elke verbinding noemt: in de instellingen van de load balancers van DigitalOcean en Hetzner is het een schakelaar met de naam **Proxy Protocol**, en op een Linode NodeBalancer de instelling **Proxy Protocol** in de configuratie van elke poort.

Zet het tegelijk aan op de load balancer en in `config.env`. Staat het aan, dan neemt de ingress op de poorten waarop `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` en `ONEUPTIME_OTLP_GRPC_PORT` hem publiceren alleen verbindingen aan die met het PROXY-protocol openen, en laat hij elke andere vallen:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` zijn de adressen waarvandaan de load balancer verbinding maakt met deze server, gescheiden door komma's: het bereik van zijn privénetwerk, of zijn eigen adressen. OneUptime neemt het adres van de bezoeker alleen uit het PROXY-protocol bij verbindingen vanaf die adressen, en een verbinding van elders houdt haar eigen adres. Voer daarna `npm start` uit, dat stopt als de schakelaar aan staat zonder adres.

Laat met de firewall van uw cloudprovider niets anders dan de load balancer die poorten bereiken: wie ze bereikt vanaf een adres dat u vertrouwt, kan elk adres als het zijne opgeven.

De eigen verzoeken van deze server, van de meegeleverde sondes, de controle waarmee `npm start` eindigt en `npm run doctor`, gaan naar `127.0.0.1:7848`, waar de ingress ze aanneemt zonder het PROXY-protocol zolang dat aan staat; `npm start` wijst de sondes daarheen, en meldt dat. Laat `TRUSTED_PROXY_HOPS` zoals het is: een load balancer die het PROXY-protocol stuurt, voegt geen `X-Forwarded-For` toe.

De [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs) neemt beide instellingen over uit zijn `.env`. Zijn sonde bereikt de ingress op diens naam in het eigen netwerk van de snelstart, dus wijs hem daar ook naar de poort die verzoeken zonder het PROXY-protocol aanneemt, met `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in dezelfde `.env`: anders toont hij Verbinding verbroken en draait hij geen enkele monitor.

Om het uit te zetten, maakt u `INGRESS_PROXY_PROTOCOL` leeg in `config.env`, zet u het uit op de load balancer en voert u `npm start` uit.

Als meerdere mensen zich aanmelden vanaf één privénetwerkadres, meldt de pagina **OneUptime-gezondheid** van het Admin Dashboard dat, met de instelling die het verandert.

## Achter een uitgaande proxy

Bereikt deze server het internet alleen via een proxy, dan hebben drie delen van OneUptime die nodig. Elk ervan leest hem op een andere plek:

| Wat het internet bereikt | Waar de proxy ervan wordt ingesteld |
| --- | --- |
| De app en de globale Runner van OneUptime, en de worker, de kritieke worker en de telemetry writer van de schaal-overlay: e-mail- en sms-providers, Slack, Microsoft Teams, webhooks, LLM-providers en Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` en `NO_PROXY` in `config.env` |
| De sonde, voor de sites die hij bewaakt | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` en `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, bij het ophalen van de images van OneUptime | De eigen proxy van de Docker-daemon |

Voordat het iets ophaalt, waarschuwt `npm start` wanneer er een proxy is ingesteld maar de Docker-daemon er geen heeft, en wanneer uw shell een proxy heeft die `config.env` niet noemt.

:::steps
### Stel de proxy in config.env in

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Een gebruikersnaam en wachtwoord komen in de URL, procent-gecodeerd: `http://user:p%40ss@proxy.corp.example:3128` voor het wachtwoord `p@ss`. Geef de proxy op met een adres dat de containers kunnen bereiken. In een container zijn `127.0.0.1` en `localhost` de container zelf, niet deze server.

De eigen services van OneUptime worden altijd rechtstreeks bereikt. `NO_PROXY` noemt de andere hosts die rechtstreeks worden bereikt, gescheiden door komma's: een naam, een achtervoegsel zoals `.corp.example`, of een bereik zoals `10.0.0.0/8`. Een `config.env` van vóór deze regels heeft ze niet: `npm run update` voegt ze toe.

### Geef de Docker-daemon de proxy

Open op Linux een drop-in voor de service van Docker:

```bash
sudo systemctl edit docker
```

Voeg deze regels toe en sla op:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Herstart Docker. De containers van OneUptime stoppen terwijl Docker herstart:

```bash
sudo systemctl restart docker
```

`docker info` toont de proxy nu als `HTTP Proxy` en `HTTPS Proxy`. Stel hem op Docker Desktop in plaats daarvan in de eigen instellingen van Docker Desktop in, onder Resources en daarna Proxies.

### Start OneUptime met de proxy

```bash
npm start
```

De containers worden opnieuw aangemaakt met de proxy. `docker compose restart` leest `config.env` niet opnieuw.
:::

Om te zien wat de server gebruikt, opent u het Ondersteuningspakket in het Admin Dashboard. De `outboundProxy` ervan noemt de proxy met host en poort, nooit met gebruikersnaam of wachtwoord, en somt de hosts op die rechtstreeks worden bereikt, wat `NO_PROXY` ook zegt. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access#achter-een-uitgaande-proxy) voor de verbindingen die de proxy gebruiken.

## Uw eigen certificeringsinstantie vertrouwen

OneUptime vertrouwt de openbare certificeringsinstanties. Een server waarvan uw eigen certificeringsinstantie het certificaat heeft ondertekend, wordt geweigerd totdat OneUptime die instantie ook vertrouwt: een SMTP-relay, een SSO-provider, een webhook, een site die u bewaakt, of een proxy die TLS inspecteert. Eén instelling laat elk deel van OneUptime die instantie vertrouwen.

:::steps
### Zet de certificaten op de server

Kopieer het certificaat van uw certificeringsinstantie naar de map `certs` in de OneUptime-map, en laat elke gebruiker van de server het lezen:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Het bestand is in PEM-vorm: het begint met `-----BEGIN CERTIFICATE-----`. Om meerdere instanties te vertrouwen, zet u hun certificaten na elkaar in het bestand. Een certificaat in DER-vorm zet u om met `openssl x509 -inform der -in ca.crt -out ca.pem`. Git laat uw bestanden in de map `certs` met rust.

### Noem het bestand in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Een pad dat niet met `/` begint, wordt gelezen vanuit de OneUptime-map. Een `config.env` van vóór deze instelling heeft de regel niet: `npm run update` voegt hem toe.

### Start OneUptime met uw certificeringsinstantie

```bash
npm start
```

`npm start` controleert eerst het bestand. Het stopt wanneer het bestand ontbreekt of geen certificaat bevat, en zegt hoeveel certificeringsinstanties OneUptime vertrouwt.
:::

Docker Compose koppelt het bestand alleen-lezen aan de app, de ingress, de sondes en de globale Runner, en aan de worker, de kritieke worker en de telemetry writer van de schaal-overlay. Elk daarvan vertrouwt het naast de openbare certificeringsinstanties: voor e-mail, single sign-on, webhooks, LLM-providers, Let's Encrypt of [uw eigen ACME-server](#certificaten-bestellen-bij-een-andere-acme-server-of-via-dns), en elke monitor. Bij het starten geven de sondes het ook aan de browsers van synthetische monitoren. De [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs) koppelt het op dezelfde manier aan zijn app, ingress, sonde, globale Runner en doctor: noem het in zijn `.env`, vanuit de map waarin `compose.quickstart.yml` staat, zoals `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, en voer daarna `docker compose -f compose.quickstart.yml up -d` uit. Hij heeft geen `npm start` dat het bestand controleert: als het bestand er niet is, stopt de start voordat er een container wordt vervangen.

Elke container leest het bestand wanneer hij start. Herstart OneUptime nadat u de inhoud van het bestand hebt gewijzigd:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` en `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` bereiken geen enkele container, dus ze veranderen niets: `npm run doctor` zegt dat wanneer het ze vindt. Zet de certificaatcontroles niet uit om zo'n server te bereiken. Iedereen op het netwerk zou dan kunnen lezen en wijzigen wat OneUptime verstuurt.

`TWILIO_CA_BUNDLE` noemt, als het is ingesteld, de enige certificeringsinstanties die de verzoeken van OneUptime aan Twilio vertrouwen: niet de openbare, en niet de uwe. Laat u het leeg, dan vertrouwen die verzoeken beide.

**OneUptime-gezondheid** in het Admin Dashboard waarschuwt 30 dagen voordat een van uw certificeringsinstanties verloopt, en zegt wanneer er een is verlopen of het bestand niet kan worden gelezen. Het Ondersteuningspakket somt ze op in `trustedCaCertificates`: de naam, de uitgever, de vervaldatum en de vingerafdruk van elk ervan, nooit het bestand zelf.

## Checklist voor productie

Docker Compose draait van elke service één exemplaar op één server, wat past bij kleine teams en homelabs. Loop deze lijst door voordat u erop gaat vertrouwen.

| Onderdeel | Wat te doen |
| --- | --- |
| **Geheimen** | Geen enkele waarde in `config.env` is nog een tijdelijke waarde `please-change-this-to-random-value`. Zie [Genereer willekeurige geheimen](#genereer-willekeurige-geheimen), en [Wijzig het databasewachtwoord](#wijzig-het-databasewachtwoord) voor een installatie die startte met de tijdelijke waarde in `DATABASE_PASSWORD`. Alleen u kunt `config.env` lezen: `npm run doctor` meldt het als andere gebruikers van de server dat kunnen, en `npm run doctor -- --fix` verandert dat. Zie [Geheimen in uw geheimenopslag bewaren](/docs/self-hosted/hardening#geheimen-in-uw-geheimenkluis-bewaren). |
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

PostgreSQL bevat alles wat u configureert: monitoren, incidenten, statuspagina's, gebruikers. `npm run backup` dumpt het naar een bestand in de map `Backups`, en `npm start` plant dat elke nacht in. De Enterprise Edition kan PostgreSQL en ClickHouse ook volgens een schema back-uppen naar uw eigen opslag, vanuit het Admin Dashboard: zie [Back-ups](/docs/installation/backups). [Noodherstel](/docs/installation/disaster-recovery) zegt hoeveel elke manier van back-uppen kan verliezen, en hoe u het terugzetten oefent.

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

De sleutel, of het SSH-account, moet daar bestanden kunnen schrijven, lezen, opsommen en verwijderen. `npm run doctor` doet elk daarvan met een testbestand en zegt welke mislukte, zodat een fout zich vóór de back-up van die nacht laat zien. De sleutels en de wachtwoordzin worden nooit getoond of naar `Backups/backup.log` geschreven. De ClickHouse-export die `--with-clickhouse` schrijft, hieronder beschreven, wordt met zijn dump gekopieerd: van elk van zijn bestanden wordt gecontroleerd dat het daar zo groot is als hier, en hij wordt daar samen met de dump verwijderd. Een native ClickHouse-back-up naar `File(...)` wordt niet gekopieerd: die blijft in het volume `oneuptime_clickhouse`, op deze server. Om hem ook buiten de server te hebben, schrijft u hem naar `S3(...)`, of gebruikt u `--with-clickhouse`.

Mislukt een kopie, dan blijft de back-up in de map `Backups`, zegt de run waarom en eindigt hij met een fout, en toont Serverinstelling de back-up als mislukt: het meldt dat de laatste back-up niet van de server af is gekopieerd. Anders meldt Serverinstelling of de laatste back-up van de server af is gekopieerd, of alleen op deze server staat. Een ClickHouse-export die niet volledig is gekopieerd, is ook een mislukte kopie, en wat ervan gekopieerd is, wordt daar verwijderd. Is het ClickHouse-deel een native back-up naar `File(...)`, dan meldt Serverinstelling dat de back-up van de server af is gekopieerd, behalve het ClickHouse-deel.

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

Om PostgreSQL terug te zetten, laat u PostgreSQL draaien en stelt u `DATABASE_RESTORE_*` in `config.env` in (een lege `DATABASE_RESTORE_PASSWORD` hergebruikt `DATABASE_PASSWORD`). Voer daarna `npm run restore` (of `bash restore.sh`) uit: het zet de nieuwste back-up in de map `Backups` terug, en voordat het iets vraagt, toont het wanneer die back-up is gemaakt, hoe oud hij is, zijn grootte en de versie die hem maakte, en somt het de vijf nieuwste op. Om een andere terug te zetten, geeft u die op: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, of zet u `DATABASE_RESTORE_FILENAME` op de naam ervan. Back-ups die een oudere release `db-<day of the month>.backup` noemde, worden op dezelfde manier teruggezet. Voordat het iets vraagt, controleert het ook of `ENCRYPTION_SECRET` de sleutel is waarmee de back-up is versleuteld, en stopt het als dat niet zo is: zet `ENCRYPTION_SECRET` op de waarde die het had op de installatie die de back-up maakte, en voer het daarna opnieuw uit. Een back-up die is gemaakt terwijl `ENCRYPTION_SECRET` werd geroteerd, heeft beide sleutels van die rotatie nodig, zoals de installatie die hem maakte ze had: de nieuwe als `ENCRYPTION_SECRET`, en de sleutel die hij verving als `ENCRYPTION_SECRET_PREVIOUS`.

Het terugzetten stopt OneUptime zelf en start het aan het eind weer, dus laat het draaien. Voordat het iets verandert, slaat het de database zoals hij is op in `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` slaat dit over). Het zet de back-up terug in een nieuwe database, brengt die naar de geïnstalleerde versie van OneUptime, en zet hem pas daarna op de plaats van de database van OneUptime, die het bewaart als `oneuptimedb_old_<time>`. Mislukt een stap, dan zegt het welke, en blijft de database van OneUptime zoals hij was. Bent u tevreden met de teruggezette gegevens, verwijder dan de oude database met het commando dat het terugzetten aan het eind toont.

Een back-up is terug te zetten op de versie van OneUptime die hem maakte, of op een nieuwere. Om terug te gaan naar een oudere versie met een back-up die die versie maakte, voert u `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` uit: het checkt die versie uit en zet de back-up op de plaats van de database voordat het die versie start, zoals [Teruggaan bij Docker Compose](/docs/installation/upgrading#teruggaan-bij-docker-compose) beschrijft. `npm run rollback` gaat terug tot en met 14.0.94: voor een oudere versie checkt u de tag ervan uit en zet u `APP_TAG` daarop, zoals die sectie zegt, en zet u daarna een back-up terug die die versie maakte. Met een eigen PostgreSQL (`DATABASE_RESTORE_HOST`) heeft de gebruiker ervan het recht nodig om databases aan te maken (`ALTER USER <user> CREATEDB;`), en moet hij eigenaar zijn van de database van OneUptime of superuser zijn.

> [!CAUTION]
> `restore.sh` vervangt de hele database door de back-up: wat er sinds het maken van de back-up is veranderd, verdwijnt uit OneUptime. Het vraagt dit voordat het begint; controleer de back-up en de databasenaam die het toont.

## Draai alleen wat u nodig hebt

Veel servers draaien OneUptime voor één taak, zoals websites bewaken en een statuspagina publiceren. Een hoofdbeheerder kan de producten die niemand gebruikt uitschakelen, voor alle projecten op de server tegelijk, onder **Instellingen > Producten** in het Admin Dashboard.

- **Voorinstellingen** zetten elke schakelaar met één klik: **Monitoring en statuspagina's** houdt Monitoren, Incidenten, Bereikbaarheid, Statuspagina's en Gepland onderhoud; **Incidentrespons** voegt Waarschuwingen, SLOs, Workflows en Runbooks toe; **Alles** houdt elk product. **Producten een voor een kiezen** zet één product om. Gebruikers, Teams en Projectinstellingen staan altijd aan.
- Een product dat uit staat, verdwijnt uit het menu **Producten** van elk project, van Start en uit Zoeken, en **Projectinstellingen > Producten** toont het als uitgeschakeld. Een link naar een van zijn pagina's zegt dat het product op deze server is uitgeschakeld en wie het kan inschakelen.
- De API, workflows en de apps voor Slack, Microsoft Teams, Mattermost en Matrix weigeren records van het product aan te maken, te wijzigen of te verwijderen, en AI vragen laat het weg. Lezen werkt nog steeds, omdat producten die aan blijven records van andere tonen: een incident noemt zijn monitoren.
- OneUptime AI begint geen werk aan het product: geen onderzoek, geen postmortemconcept, geen herstel, geen codefix en geen inzicht. Zolang Runbooks uit staat, draait een runbook nog steeds via zijn eigen schema, webhook en regels, en niets anders start er een: geen persoon, geen automatisch herstel, geen OneUptime AI, geen beveiligingsplaybook en geen workflow.
- Er wordt niets verwijderd, en wat al draait, blijft draaien: monitoren blijven controleren, gepubliceerde statuspagina's blijven online en telemetrie blijft binnenkomen, tenzij u ook de opname stopt. Een product dat weer wordt ingeschakeld, komt terug zoals het was.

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
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime bewaart niets van de logs, metrics, traces of profielen die het krijgt. Ook de SNMP-traps die sondes doorsturen worden niet als logs bewaard, maar ze openen nog steeds incidenten en waarschuwingen via de monitoren die erop letten. Logboeken, Metrieken, Traces, Prestatieprofielen en Uitzonderingen staan als uitgeschakeld. |
| `GLOBAL_RUNNER_REPLICAS=0` | De service `global-runner` start niet. Alleen runbooks en de codecorrecties van OneUptime AI gebruiken hem. |
| `MQTT_INGEST_ENABLED=false` | De MQTT-listeners waar IoT-apparaten naar sturen, staan uit. |

Zes services draaien nog: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` en `clickhouse`. ClickHouse blijft, omdat monitoren hun resultaten en logs erin bewaren. Stel op Kubernetes `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` en `globalRunner.enabled: false` in uw Helm-values in.

**Wat het nodig heeft.** Gemeten op release 18.3.0 met Docker Compose, elke service beperkt tot dezelfde 4 CPU-cores, zoals op een server met 4 cores. Geheugen is wat `docker stats` meldt, het gemiddelde van vijf metingen met 30 seconden ertussen:

| Service | In rust | Met 100 monitoren |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Totaal | 1.964 MiB | 2.006 MiB |

In rust is 10 minuten nadat OneUptime klaar is, zonder monitoren. Met 100 monitoren is 30 minuten na het toevoegen van 100 Website-monitoren die elke minuut controleren en een openbare statuspagina die ze toont. Terwijl OneUptime start, gebruiken de services een minuut of twee meer: samen tot 3.639 MiB. In rust gebruikte geen enkele meer dan een tiende van een CPU-core.

Na die 30 minuten namen de gegevens van PostgreSQL 189 MiB in beslag en die van ClickHouse 322 MiB, bijna alles de eigen logs van ClickHouse: de controles van de monitoren namen minder dan 2 MiB in beslag.

Dit profiel draait dus op een server met 4 CPU-cores en 6 GB geheugen, met ruimte voor het systeem, Docker en een update. nginx in `ingress` start één worker per core, dus op een server met meer cores gebruikt het meer: ongeveer 655 MiB bij 32 cores.

Eén sonde controleert met de standaardinstellingen tot 50 monitoren tegelijk: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) van elk 10 monitoren (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Ze vraagt om meer zodra er ruimte is, en is zo niet beperkt tot 50 monitoren per minuut: gemeten met 252 website-, API- en poortmonitoren die elke minuut controleren, controleerde ze elk daarvan elke minuut. De meting hierboven hield deze standaardinstellingen aan: de sonde controleerde elk van de 100 monitoren elke minuut. Een sonde die achterloopt, meldt dat in OneUptime-gezondheid in het Admin-dashboard: verhoog een van beide instellingen in `config.env` zodat ze meer tegelijk controleert.

## Geheugenlimieten

Op een server waar Docker minder dan 16 GB geheugen heeft, geeft `npm start` ClickHouse, Valkey en `probe-1` elk een eigen geheugenlimiet en schrijft die in `config.env`. De eigen services van OneUptime draaien geen Node.js meer en hebben geen limiet om in te stellen: `npm start` houdt in plaats daarvan voor elk een deel van het geheugen vrij, zoveel als zijn Node.js-heap had. Een druk moment laat dan één service binnen haar eigen limiet werken, in plaats van de hele server zonder geheugen te zetten. Met de shared buffers van PostgreSQL en de vrijgehouden delen komen de limieten samen op ongeveer vier vijfde van het geheugen, en `npm start` toont wat het heeft ingesteld.

| Instelling | Wat ze begrenst | Deel van het geheugen | Minstens |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` en `browser-runner`, elk apart: de sonde en de browsers van zijn synthetische uitvoeringen | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` is 2048 MB op elke server waar het wordt ingesteld: ruimte in `browser-runner` voor één synthetische uitvoering van maximaal 1,5 GiB, zodat `probe-1` zijn synthetische uitvoeringen één voor één doet, wat de log van `browser-runner` bij het starten meldt. Het telt niet mee in de vier vijfde, want de browser van een uitvoering, meestal 600 tot 900 MiB, neemt zijn geheugen alleen in zolang de uitvoering loopt. Zolang `config.env` `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` of `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` instelt, geeft `npm start` `probe-1` geen limiet, en meldt het dat bij elke start: een `config.env` uit release 18.3.0 of eerder stelt ze in op `4` en `1610612736`, vier uitvoeringen tegelijk van elk maximaal 1,5 GiB, wat niet in 2048 MB past. Maak beide leeg om de limiet te laten instellen.

`npm start` vult een instelling die leeg is of ontbreekt, en behoudt een waarde die u instelde: een instelling die u leegmaakt, wordt bij de volgende start opnieuw berekend. Met 16 GB of meer stelt het er geen in, en houdt elke service haar eigen standaard. Met de overlay voor weinig RAM stelt het er ook geen in, want die begrenst zelf elke container. Een installatie van vóór deze instellingen heeft `VALKEY_MAX_MEMORY=2gb` in `config.env`, wat `npm start` behoudt: zegt het dat de limieten samen te veel van het geheugen innemen, maak die instelling dan leeg.

`npm start` schrijft ook het geheugen waarvoor het de limieten berekende naar `config.env`, als `ONEUPTIME_MEMORY_SIZED_FOR`. Verandert het geheugen van Docker met meer dan 5%, zoals wanneer u de server groter of kleiner maakt, dan berekent het elke limiet die nog de waarde heeft die het schreef opnieuw. Met 16 GB of meer, en zonder de schaal-overlay, maakt het ze leeg, zodat elke service weer haar eigen standaard neemt. Het toont elke limiet die het veranderde. Een limiet die u veranderde, blijft zoals u hem instelde; is die minder dan de helft van wat `npm start` hem zou geven, dan meldt `npm start` dat bij elke start.

ClickHouse weigert een query die het boven zijn limiet zou brengen, en een volle Valkey weigert schrijfacties, die de afzenders van telemetrie opnieuw proberen. Een `config.env` van vóór 19.0.0 kan nog de Node.js-heaps bevatten die `npm start` schreef, zoals `APP_NODE_MAX_HEAP_MB`: `npm start` maakt elke heap leeg die nog de waarde heeft die het schreef, omdat niets ze meer leest, en de server noemt er een die u zelf hebt ingesteld.

Met de schaal-overlay berekent `npm start` de limieten op elke server, ook bij 16 GB of meer, en houdt het een deel vrij voor elke replica van de services `worker`, `critical-worker` en `telemetry-writer` van de overlay. Zijn Valkey neemt `SCALE_VALKEY_MAX_MEMORY`, 4 GB als die leeg is, in plaats van `VALKEY_MAX_MEMORY`, en PostgreSQL 1 GB aan shared buffers. De overlay start die Valkey alleen als `COMPOSE_PROFILES` een profiel noemt, welk dan ook: met alleen de overlay telt `npm start` er geen en laat het de 4 GB aan ClickHouse. Daardoor zijn de delen van de services kleiner, en neemt ClickHouse wat er overblijft van 85% van het geheugen. Voor geen enkele service wordt meer dan 8096 MB vrijgehouden.

| Instelling | Wat ze begrenst | Deel van het geheugen | Minstens |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | De rest van 85% | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` en `browser-runner`, elk apart: de sonde en de browsers van zijn synthetische uitvoeringen | 1/8 | 2048 MB |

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
| `worker` | Workers die de achtergrondtaken uitvoeren in plaats van `app` (`WORKER_REPLICAS`, standaard `2`). | Stel `DISABLE_QUEUE_WORKERS=true` in zodat `app` alleen API/UI/inname afhandelt. |
| `critical-worker` | Workers die alleen de oproepen en escalaties van de bereikbaarheid, de resultaten van de sondes, de evaluaties van de telemetriemonitoren en de vervolgstappen van nieuwe incidenten afhandelen, zodat een stroom telemetrie ze niet kan vertragen (`CRITICAL_WORKER_REPLICAS`, standaard `2`). | Stel `WORKER_QUEUES=-critical` in zodat `app` en `worker` die wachtrijen aan hen overlaten. |
| `telemetry-writer` | ClickHouse fan-in-schrijflaag met vaste grootte (`TELEMETRY_WRITER_REPLICAS`, standaard `2`). | Stel `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` in. |
| `pgbouncer` | PgBouncer-transactieconnectionpooler op interne poort `6432`. | Stel `DATABASE_HOST=pgbouncer` en `DATABASE_PORT=6432` in. |

`npm start` stopt voordat het iets start zolang `config.env` werk overdraagt aan een laag die niet zou draaien, en zegt wat u moet toevoegen: `DISABLE_QUEUE_WORKERS=true` zonder `worker`-service zou de wachtrijen aan niemand overlaten, zodat er geen melding zou worden verstuurd en geen geplande taak zou draaien, en `WORKER_QUEUES=-critical` zonder `critical-worker`-service zou de oproepen aan niemand overlaten. Draait een laag op een andere server, zoals workers die hun taken uit de PostgreSQL van deze server halen, noem die dan in `config.env`, zoals in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

De `worker`-containers starten alleen de wachtrijworkers (`APP_ROLE=worker`), en de `telemetry-writer`-containers alleen de telemetrie-endpoints (`APP_ROLE=telemetry-writer`): geen van beide bedient de API, de UI of de documentatie, of luistert naar OTLP via gRPC of naar MQTT. Wilt u dat een ervan ook de API, de UI en de documentatie start, zet dan `WORKER_APP_ROLE=all` of `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. De `critical-worker`-containers starten alleen de workers van de kritieke wachtrijen (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), wat `WORKER_QUEUES` in `config.env` de andere ook geeft.

Met de overlay stemt `npm start` de geheugenlimieten af op de server en houdt het een deel van het geheugen vrij voor elke `worker`, `critical-worker` en `telemetry-writer`, zoals het gedeelte over geheugenlimieten hierboven zegt.

U kunt datastorelimieten ook rechtstreeks in `config.env` fijn afstellen via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` en het geheugen van Valkey: onder deze overlay is dat `SCALE_VALKEY_MAX_MEMORY` (`4gb` als die leeg is), niet `VALKEY_MAX_MEMORY`.

Met het profiel `pgbouncer` ziet PostgreSQL alleen de verbindingen die de pool van PgBouncer opent: hoogstens `PGBOUNCER_DEFAULT_POOL_SIZE` (standaard 200), begrensd door `PGBOUNCER_MAX_DB_CONNECTIONS`. Zijn ze allemaal in gebruik, dan wachten statements in PgBouncer en worden ze na `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 seconden) geweigerd. **Gezondheid > Capaciteit** leest de pool van PgBouncer: zodra een statement er een seconde in heeft gewacht, of er bij twee metingen met een seconde ertussen statements wachten, zit **PostgreSQL-verbindingen** dicht bij de limiet en krijgen de hoofdbeheerders een e-mail. Een pool die vol is terwijl er niets wacht, is gezond. Verhoog `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, binnen `PGBOUNCER_MAX_DB_CONNECTIONS` (standaard 450) en `POSTGRES_MAX_CONNECTIONS` (standaard 500), verhoog die ook als dat nodig is, en voer `npm start` uit. Of geef PostgreSQL meer CPU, zodat elk statement zijn verbinding korter vasthoudt. Naast de verbindingen van de pool heeft PostgreSQL er één voor elke server die achtergrondtaken uitvoert: daarover hoort die van nieuwe taken.

Om de overlay en zijn profielen aan te houden bij `npm start` en `npm run update`, stelt u ze in `config.env` in: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, en `COMPOSE_PROFILES` met de profielen die u draait, zoals `worker,pgbouncer`. `config.example.env` somt elke instelling op die de overlay leest.

Om te weten of een server de overlay nodig heeft, opent u **Admin Dashboard → OneUptime-gezondheid → Capaciteit**. Het **Capaciteitsplan** zegt of er op de server iets krap is: een limiet is bijna bereikt, of telemetrie wordt geweigerd. Zodra dat zo is, toont het de `config.env`-regels voor de niveaus van het profiel `medium`, samengevoegd met de bestanden en profielen die `config.env` al noemt, en daarna `npm start`.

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

Zodra OneUptime uw monitoren, incidenten en telemetrie weer toont zoals voorheen:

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

## Dagelijkse taken uitvoeren

`./oneuptime`, in de map waarin OneUptime is geïnstalleerd, voert de dagelijkse taken van een Docker Compose-installatie uit. Elke taak werkt alleen op het Compose-project van deze installatie: geen enkel commando stopt of verwijdert de containers, images of volumes van iets anders op de server.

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

`logs`, `ps`, `stop` en `restart` hebben alleen Docker nodig, dus ze werken op een server zonder Node.js of npm. De andere commando's draaien dezelfde scripts als `npm start`, `npm run update` en de rest, met Node.js en zonder npm, behalve `upgrade`, dat npm nodig heeft zoals `npm run upgrade`. De npm-scripts werken nog steeds. Geef `npm run logs` de service na `--`, zoals in `npm run logs -- app`: npm waarschuwt dat `--services=app` zal ophouden te werken. Wanneer `./oneuptime doctor` de doctor draait, noemen zijn oplossingen `./oneuptime`-commando's.

### Het adres, HTTPS of de producten wijzigen

Het installatieprogramma vraagt naar het adres waarop mensen OneUptime openen, hoe ze via HTTPS verbinden en welke producten het draait, maar alleen op een nieuwe server. `./oneuptime configure` stelt dezelfde vragen bij een installatie die u al hebt. Elke vraag toont de huidige waarde uit `config.env`, die u behoudt door op Enter te drukken. Het wijzigt alleen de instellingen die u wijzigde, en start OneUptime daarna met die instellingen. Docker Compose maakt alleen de containers opnieuw aan waarvan de instellingen veranderden.

```bash
./oneuptime configure
```

Om de antwoorden te geven zonder dat ernaar wordt gevraagd, zoals in een script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` accepteert `http`, `letsencrypt` of `proxy` (uw eigen reverse proxy). `--products` accepteert `everything`, `monitoring-and-status-pages` of `incident-response`. Voeg `--no-restart` toe om `config.env` te wijzigen zonder OneUptime te starten.

Om één instelling te lezen of te wijzigen en OneUptime daarna ermee te starten:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` zegt welke services de instelling lezen; `./oneuptime start` maakt die opnieuw aan met de nieuwe waarde. Het weigert een naam die geen enkel deel van OneUptime leest, en noemt de instelling die u waarschijnlijk bedoelde.

### OneUptime starten wanneer de server opstart

```bash
./oneuptime enable-boot
```

Hierdoor start systemd Docker wanneer de server opstart. Docker start daarna de containers van OneUptime opnieuw.

## OneUptime bijwerken

Maak eerst een back-up en voer daarna uit:

```bash
git checkout release
npm run update
```

`npm run update` voegt nieuwe instellingen uit `config.example.env` toe aan uw `config.env` (uw eigen waarden blijven staan), haalt de nieuwe images op en start de nieuwe release. Net als `npm start` eindigt het met **OneUptime is up!**

De nieuwe instellingen komen aan het eind van `config.env`, onder een regel die de release noemt, elk met de opmerking uit `config.example.env` die haar uitlegt, en `npm run update` toont hun namen. Een instelling die geen release meer leest, blijft staan waar ze staat: `npm run update` noemt haar, zodat u haar regel kunt verwijderen.

De release die draait blijft serveren terwijl de nieuwe start. Eerst draaien de databasemigraties van de nieuwe release, in een eigen container. De meeste duren seconden. Een migratie die een index bouwt op een grote tabel, of op een lock wacht, kan vele minuten duren. Laat haar afmaken: haar stoppen draait de migratie terug, en de volgende `npm start` voert haar opnieuw uit. Daarna start de nieuwe app naast de oude, en neemt het over zodra hij klaar is. Daartussen antwoordt OneUptime ongeveer twee seconden niet, terwijl Docker `ingress` vervangt. Wordt de nieuwe app niet klaar, dan blijft de oude serveren, en stopt `npm run update` en zegt waarom, met de laatste regels van zijn log.

Docker geeft de oude app een minuut om te stoppen. De app gebruikt die om de achtergrondtaken af te maken die hij uitvoert en om de gegevens op te slaan die hij vasthoudt. Een taak die tegen het einde van die minuut nog loopt, wordt gestopt, en de wachtrij start die na een paar minuten opnieuw.

De tweede app heeft ongeveer een minuut lang 512 MB vrij geheugen nodig. Is er minder, dan zegt `npm start` dat, stopt de oude app eerst, en antwoordt OneUptime pas weer wanneer de nieuwe klaar is. De migraties draaien dan terwijl de nieuwe app start, en Docker geeft hem 20 minuten. Duren ze langer, dan stopt `npm run update` met `dependency failed to start`, en noemt `npm run doctor` de migratie die nog draait. Is ze klaar, voer dan `npm start` uit om de rest te starten.

Voordat het downloadt, controleert `npm run update` of de schijf waarop Docker zijn images bewaart ruimte heeft voor de nieuwe: ongeveer zoveel als de OneUptime-images die nu draaien innemen, en daarbovenop 2 GB voor de databases. Is er minder, dan stopt het voordat het iets verandert en zegt het hoeveel u moet vrijmaken; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` werkt toch bij. Zodra de nieuwe release draait, verwijdert het de images van eerdere releases die geen container gebruikt, zodat ze de schijf niet update na update vullen. Het verwijdert alleen images van OneUptime die geen tag meer hebben en die deze installatie heeft gedraaid, nooit een image die een container gebruikt, en nooit een volume. Een image met een tag blijft staan zolang een andere installatie op de server hem nog nodig kan hebben, zoals een gestopte staging-kopie: hij wordt genoemd, met de `docker image rm` die hem verwijdert zodra niets hem meer nodig heeft. Om ze te houden, voert u `npm run update -- --keep-old-images` uit of zet u `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` verwijdert ze wanneer u het uitvoert.

`npm run update` controleert ook wat het ophalen nodig heeft voordat het iets verandert, zoals `npm start` dat doet: het waarschuwt wanneer deze server via een proxy naar buiten gaat en de Docker-daemon er geen heeft, en stopt bij een `IMAGE_REGISTRY` die Docker Compose weigert. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` slaat deze controles over. Mislukt het ophalen, dan zegt Docker waarom, en zegt `npm run update` waar u dan staat: de release die draaide, draait nog, en de bestanden in deze map en `config.env` zijn nu die van de nieuwe release. Zodra Docker kan ophalen, voert u `npm run update` opnieuw uit.

Voordat het iets wijzigt, vraagt `npm run update` of het `npm run backup` moet uitvoeren. Met de back-ups van de Enterprise Edition ingesteld en geplande back-ups aan laat het in plaats daarvan de app die draait een back-up van PostgreSQL maken, wanneer de nieuwe release databasemigraties moet uitvoeren, en wacht het op die back-up: mislukt die, dan stopt de update met de fout ervan en verandert er niets. Met `npm run backup` elke nacht gepland en niemand aan de terminal om te antwoorden, zoals in een cronjob, voert het eerst `npm run backup` uit, tenzij de nieuwe release geen migratie hoeft uit te voeren. `ONEUPTIME_SKIP_BACKUP=true npm run update` maakt helemaal geen back-up, en `SKIP_PRE_UPGRADE_BACKUP=true npm run update` geen van de Enterprise Edition.

`npm run upgrade` doet dit allemaal, en meer: het stopt voordat het iets wijzigt wanneer `npm run doctor` iets te verhelpen vindt, en zegt daarna wat er bij kwam en wat er verdween. Zie [Upgraden met één opdracht](/docs/installation/upgrading#upgraden-met-één-opdracht).

Overstappen op een nieuwe hoofdversie (van 13 naar 14, bijvoorbeeld) kan meer vergen: lees [OneUptime upgraden](/docs/installation/upgrading) voordat u begint.

`APP_TAG=release` in `config.env` haalt altijd de nieuwste release van de Community Edition op. Om op één versie te blijven, stelt u `APP_TAG` in op het nummer ervan, zoals `14.0.22`. Voor de Enterprise Edition zijn de tags `enterprise-release` en `enterprise-14.0.22`.

Om in plaats daarvan het stabiele kanaal te volgen, stelt u `APP_TAG=stable` in (`enterprise-stable` voor de Enterprise Edition) en voert u `npm run update` uit: deze map volgt dan de branch `stable`, die de nieuwste release bevat die al een week uit is zonder herstelrelease. Meer daarover leest u in [Releasekanalen](/docs/installation/upgrading#releasekanalen).

Om naar één release te gaan en daarop te blijven, voert u `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` uit: het checkt de bestanden van die release uit en zet `APP_TAG` erop, zodat de images van de release met haar eigen bestanden draaien. `npm run update` stopt voordat het iets verandert als de update een hoofdversie zou overslaan, en toont dit commando voor elke hoofdversie op volgorde.

Op een server zonder internettoegang haalt `npm run update` de release uit een bundel die `air-gap.sh` heeft opgeslagen op een machine die GitHub en Docker Hub bereikt: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` controleert die, laadt de images ervan en zet de bestanden over naar die release, zonder `docker compose pull`. Kan `npm run update` GitHub niet bereiken en heeft het geen bundel, dan zegt het dat en verandert het niets. `IMAGE_REGISTRY` in `config.env` haalt elke image uit uw eigen registry in plaats van Docker Hub. Zie [Docker Compose zonder internettoegang](/docs/installation/air-gapped#docker-compose).

Een instelling die nog op een standaardwaarde staat die een latere release met opzet veranderde, is geen waarde van u: `npm run update` stelt de nieuwe standaardwaarde in, of zegt wat er veranderde waar de nieuwe standaardwaarde verandert wat OneUptime doet, zoals [Instellingen waarvan de standaardwaarde is gewijzigd](/docs/installation/upgrading#instellingen-waarvan-de-standaardwaarde-is-gewijzigd) opsomt. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` behoudt de instellingen die het noemt.

Voordat het een back-up maakt of een image ophaalt, somt `npm run update` de incompatibele wijzigingen op tussen de release die draait en die waarnaar het overstapt, met de titel die de notities van elke release ze geven, en vraagt het in een terminal of het verder moet gaan, zoals [Incompatibele wijzigingen tussen releases](/docs/installation/upgrading#incompatibele-wijzigingen-tussen-releases) beschrijft.

### PostgreSQL naar een nieuwere hoofdversie verplaatsen

Een nieuwe installatie draait PostgreSQL 17: `npm start` zet `POSTGRES_VERSION=17` in `config.env` voordat PostgreSQL voor het eerst start. Een installatie waarvan `config.env` geen `POSTGRES_VERSION` bevat, zoals elke installatie die daarvóór is gemaakt, draait PostgreSQL 15, dat op 11 november 2027 het einde van zijn levensduur bereikt: OneUptime-gezondheid waarschuwt vanaf zes maanden voor die dag. PostgreSQL start niet op gegevens die een andere hoofdversie heeft gemaakt, dus een nieuwe image is niet genoeg: de gegevens verhuizen via een dump die in de nieuwe versie wordt teruggezet, wat `npm run upgrade-postgres` doet. Maak eerst een back-up en voer het daarna uit in de map `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Het stopt OneUptime, dumpt de database met PostgreSQL 15 naar de map met back-ups, start PostgreSQL 17 op een nieuw volume, `oneuptime_postgres-17`, zet de dump daarin terug en telt aan beide kanten de rijen van elke tabel. Komen die overeen, dan zet het `POSTGRES_VERSION=17` en `POSTGRES_VOLUME=postgres-17` in `config.env` en start het OneUptime op PostgreSQL 17. Mislukt een stap, dan verwijdert het het nieuwe volume en start het OneUptime opnieuw op PostgreSQL 15 en het volume `oneuptime_postgres`, die uw gegevens bevatten zoals ervoor.

- OneUptime is onbereikbaar zolang de opdracht loopt: zo lang als de dump en het terugzetten duren.
- De schijf heeft ruimte nodig voor de dump en voor een tweede kopie van de database.
- Laad op een server zonder toegang tot Docker Hub eerst de image `postgres:17` met `docker load`.
- Met een eigen PostgreSQL (`DATABASE_HOST`) verandert het niets: upgrade de uwe zoals de leverancier ervan beschrijft.
- De zelfstandige snelstart heeft geen `npm run upgrade-postgres`: `compose.quickstart.yml` draait PostgreSQL 15.

Het volume `oneuptime_postgres` en de dump blijven bestaan. Zodra OneUptime werkt op PostgreSQL 17, verwijdert u het volume met `docker volume rm oneuptime_postgres`. Na de overstap stopt een terugkeer naar een release van vóór `POSTGRES_VERSION`, met `npm run rollback` of `ONEUPTIME_UPDATE_TO`, zonder iets te veranderen: die release zou PostgreSQL 15 starten op het oude volume, zonder wat er sindsdien is geschreven.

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

Na `npm run upgrade-postgres` staan de gegevens van PostgreSQL in het volume `oneuptime_postgres-17`, en houdt `oneuptime_postgres` de gegevens van vóór de overstap totdat u het verwijdert.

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

Het nieuwe bestand brengt ook elke gewijzigde standaardwaarde mee voor elke instelling die uw `.env` weglaat, zonder de waarschuwingen die `npm run update` eerst geeft: [Instellingen waarvan de standaardwaarde is gewijzigd](/docs/installation/upgrading#instellingen-waarvan-de-standaardwaarde-is-gewijzigd) somt ze op. Laat uw `.env` de snelstart via TLS naar een eigen PostgreSQL wijzen, dan controleert OneUptime vanaf de release na 18.4.0 het certificaat van de database (`DATABASE_SSL_REJECT_UNAUTHORIZED` is `true`), en maakt het geen verbinding als dat niet slaagt. Zet vóór het bijwerken de CA die het heeft ondertekend in `DATABASE_SSL_CA` in `.env`, tenzij een publieke CA dat deed, of stel daar `DATABASE_SSL_REJECT_UNAUTHORIZED=false` in om zoals voorheen zonder controle verbinding te maken.

De databasemigraties van de nieuwe release draaien terwijl de app start: `up -d` wacht er tot 20 minuten op, en start `ingress`, `probe-1` en `global-runner` zodra de app klaar is. Stopt het met `dependency failed to start` terwijl `docker compose -f compose.quickstart.yml logs app` nog `Still applying` zegt, laat de migratie dan afmaken en voer daarna opnieuw `docker compose -f compose.quickstart.yml up -d` uit.

Tot en met 18.7 draaide de snelstart een Valkey, met taken in de wachtrij en de workflowgoedkeuringen waarop nog niemand had geantwoord. De nieuwe release heeft er geen nodig. Werkt u vanaf zo'n release bij, dan neemt de nieuwe zelf over wat de oude Valkey nog bevat, en laat `up -d` die container daarvoor draaien. Verwijder de container een uur later:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Wilt u met de snelstart toch een Valkey draaien, zet dan `COMPOSE_PROFILES=ha` en `VALKEY_HOST=valkey` in de `.env`, of `COMPOSE_PROFILES=clamav,ha` als u ook ClamAV draait. Hij bewaart niets op schijf, dus na een herstart beginnen de tellers van de snelheidslimieten opnieuw. Zet daar ook `VALKEY_APPEND_ONLY=yes` om ze in zijn volume `valkey` te bewaren. De meegeleverde ClamAV start alleen als de `.env` `COMPOSE_PROFILES=clamav` bevat, en OneUptime scant uploads ermee zodra daar ook `CLAMAV_HOST=clamav` staat.

Het nieuwe bestand koppelt ook de map `certs` ernaast aan de ingress, en het bestand dat `TRUSTED_CA_CERTIFICATES_FILE` noemt aan de app, de ingress, de sonde, de globale Runner en de doctor, zoals de volledige installatie doet: uw eigen certificaat en uw eigen certificeringsinstantie werken vanuit de `.env`. Docker maakt de map `certs` leeg aan als die er niet is. Zet uw `.env` al `TRUSTED_CA_CERTIFICATES_FILE`, dat voorheen geen enkele container bereikte, leg dat bestand dan op zijn plaats voordat u bijwerkt: zolang het er niet is, stopt `up -d` met Docker's `bind source path does not exist` voordat het een container vervangt.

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

Hij somt op wat er mis is, het ernstigste eerst, elke regel met de precieze oplossing, en eindigt met **Everything looks right.** of met het aantal dingen dat u moet oplossen. Hij controleert elke container en toont de laatste regels van het log van elke container die niet draait, `config.env`, of `HOST` deze server bereikt en of een proxy ervoor de hostnaam en `X-Forwarded-Proto` doorgeeft, het certificaat als `PROVISION_SSL` aan staat, en de vrije schijfruimte. Hij vraagt ook aan OneUptime wat het van zichzelf ziet: PostgreSQL, ClickHouse en Valkey, de migraties, de wachtrijen, telemetrie die het aannam en daarna kwijtraakte en de momenten waarop het de afgelopen dag niets ontving, telemetrie die het nu weigert omdat zijn buffer op schijf of het geheugen van Valkey bijna vol is, of de klokken van PostgreSQL, ClickHouse en Valkey gelijklopen met de zijne, de versie en de installatiestappen van de server, zoals e-mail en sondes. Een controle van OneUptime die niet kon draaien, telt nooit als geslaagd: een controle waarvan het eigen uitlezen mislukte, zoals een query waarvan de tijd om was, krijgt ! met de reden, en zolang er een niet kon draaien, eindigt de doctor met hoeveel controles van de server niets vonden en hoeveel er niet konden draaien, nooit met **Everything looks right.** Elk van die controles krijgt een paar seconden, zodat OneUptime antwoordt binnen de 10 seconden die de doctor wacht: een database die verbindingen aanneemt maar niet op tijd antwoordt, krijgt ✗ als te traag, en een controle waarvan de tijd om was, krijgt ! als een controle die niet kon draaien. Antwoordt OneUptime de doctor helemaal niet, zoals wanneer een database blijft hangen, dan krijgt ook dat ✗, met het commando dat het log van de app toont. Regels met • zijn goed om te weten maar geen fout, en tellen niet mee: welke producten op deze server zijn uitgeschakeld, en waar dat is ingesteld, en de controles die niet konden draaien omdat een database die ze nodig hebben niet antwoordt. Een naam in `SERVER_PRODUCTS` die OneUptime niet kent, krijgt ! als iets om naar te kijken. `npm start` eindigt met dezelfde controles en noemt alleen wat aandacht nodig heeft. De doctor waarschuwt ook als Docker niet bij het opstarten start, zodat OneUptime na een herstart niet zou terugkomen, en markeert met • een server waarvan hij dat niet kan zien.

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

In een script past `npm run doctor -- --fix --yes` ze allemaal toe zonder te vragen. `--fix` wijzigt nooit `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` of `SERVER_PRODUCTS`, verwijdert nooit een volume of gegevens, voert nooit een migratie uit, slaat er nooit een over en draait er nooit een terug, zet OneUptime nooit terug naar een oudere versie, en schakelt nooit over naar of van het profiel voor weinig RAM. Daarvoor zegt hij wat u moet doen.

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

Hij toont niets als alles goed is, en anders wat aandacht nodig heeft, het ernstigste eerst, elk met de oplossing. `--fix` draait niet met `--json` of `--quiet`, omdat het vóór elke oplossing iets vraagt, en `--bundle` evenmin, want het archief ervan bevat het rapport dat die twee niet tonen. Op Kubernetes doen `diagnose.sh --json` en `diagnose.sh --quiet` hetzelfde, en op de zelfstandige snelstart doet de doctor ervan dat ook, met `-T` zodat Docker Compose hem geen terminal geeft: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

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

Als het project van de monitor [bij elk verzoek een geheim vereist](/docs/monitor/incoming-request-monitor#bij-elke-aanvraag-een-geheim-vereisen), of een andere dienst om een bearer-token vraagt, stel dan ook dat geheim in:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Elk verzoek draagt het dan, als `Authorization: Bearer`, en geen ander adres krijgt het. Zonder geheim, of met een verkeerd geheim, antwoordt zo'n project met `401`, en **OneUptime-gezondheid** meldt dat.

### Zijn adres controleren

`https://<HOST>/status/health` antwoordt `200` zolang er op **OneUptime-gezondheid** niets hoeft te worden opgelost, en `503` zolang dat wel zo is, of zolang OneUptime het niet kan zeggen. Het vraagt geen aanmelding, dus zegt het niet meer dan `ok`, `degraded` of `unknown`. Richt er een HTTP-monitor op. Om één onderdeel tegelijk te bewaken:

| Adres | Antwoordt `200` zolang |
| --- | --- |
| `/status/health` | Er op **OneUptime-gezondheid** niets hoeft te worden opgelost. |
| `/status/ready` | De app klaar is en PostgreSQL bereikt. |
| `/status/database` | PostgreSQL antwoordt. |
| `/status/global-cache` | Valkey antwoordt of OneUptime zonder Valkey draait. |
| `/status/analytics-database` | ClickHouse antwoordt. |

Een adres antwoordt alleen zolang de server dat doet: ligt de hele server plat, dan zegt alleen het uitblijven van de heartbeat dat. Gebruik beide.

De achtergrondtaken van OneUptime controleren elke 5 minuten wat het van zichzelf ziet, en bewaren wat ze vinden 90 dagen. **OneUptime-gezondheid** toont de laatste controle, met sinds wanneer elk probleem er is en wat er de afgelopen 24 uur is verholpen, en de pagina Geschiedenis toont de afgelopen 30 dagen: wanneer elk probleem begon, wanneer het verdween, en per dag het aandeel controles dat niets vond om op te lossen. De Geschiedenis toont ook wat er op de server veranderde: elk `app`- of `worker`-proces dat startte, met de versie die het draait, elke versiewijziging, elke migratierun en elke keer dat de serverinstellingen zijn opgeslagen, met de namen van de instellingen en wie ze opsloeg, nooit hun waarden. Een probleem dat binnen 2 uur na een versiewijziging, een wijziging van de instellingen of een migratierun begon, wordt daarbij getoond. Is de laatste controle meer dan 15 minuten oud, dan zeggen beide pagina's dat: controleer of de service `app`, of de service `worker` van de schaal-overlay, draait. De knop Opnieuw controleren op de pagina, `npm run doctor` en `diagnose.sh` controleren altijd meteen.

Bij het starten wacht de app op PostgreSQL tot die antwoordt, in plaats van opnieuw te starten. ClickHouse en, als hij die gebruikt, Valkey hebben een paar seconden om te antwoorden. Daarna start hij zonder: monitoren, incidenten en bereikbaarheidsoproepen gaan door, en `/status/ready` en **OneUptime-gezondheid** zeggen welke er ontbreekt. Bij elke nieuwe poging zegt zijn log op welke hij wacht, waarom en wat u moet controleren. De doctor toont dezelfde oorzaak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Los op wat de regel noemt en voer dan `npm start` uit. Wilt u dat de app in plaats daarvan na een tijd stopt, zet `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` dan op die tijd in milliseconden.

Een fout die de code van de app niet afhandelt (een panic), beëindigt het verzoek of de taak waarin hij optrad, en de app blijft draaien: het verzoek wordt met een fout beantwoord en de taak wordt opnieuw geprobeerd, net als elke taak die mislukt. Alleen wanneer de fout een deel beëindigt waar de app niet buiten kan, zoals het deel dat de taken uit de wachtrij haalt, maakt de app in maximaal 10 seconden af wat nog kan en stopt met code 1, waarna Docker de app opnieuw start. Het log heeft een regel met `panicked at` die zegt waar in de code de fout optrad. `npm run doctor -- --logs` toont die regel.

## Probleemoplossing

Begin met `npm run doctor`: het noemt de meeste van de problemen hieronder, met hun oplossing.

Vraagt u om hulp, in een GitHub-issue of via [oneuptime.com/support](https://oneuptime.com/support), voeg dan het ene archief toe dat `npm run doctor -- --bundle` in de map `oneuptime` schrijft, `oneuptime-support-<host>-<UTC time>.tar.gz`. Het bevat wat de doctor zegt, `docker compose ps`, de status van elke container uit `docker inspect`, de laatste 1.000 regels van het log van elke service, `config.env` met de waarde van elk geheim vervangen door `[redacted]`, en de versies van OneUptime, Docker en de images; als OneUptime antwoordt, ook zijn eigen ondersteuningspakket en controles. Het wordt ook geschreven terwijl OneUptime onbereikbaar is, alleen u kunt het lezen, en het wordt nergens heen gestuurd: u voegt het zelf toe. De logs kunnen nog steeds uw gebruikers noemen en wat ze bewaken, dus lees het voordat u het deelt.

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
Open in het Admin Dashboard **OneUptime-gezondheid > Diagnoselogboeken** en verhoog het logniveau van één service: de app, de worker (met de kritieke workers erbij), de telemetrie-writer, de globale sondes of de globale Runner. Kies een niveau en hoelang: 15 minuten, 1 uur of 4 uur. Er herstart niets, dus wat u debugt, blijft zoals het is. De app, de worker en de telemetrie-writer loggen binnen 10 seconden op dat niveau; de meegeleverde sondes en de globale Runner doen dat vanaf hun volgende check-in, binnen een minuut. Elk gaat vanzelf terug naar `LOG_LEVEL` als de tijd om is, of als u **Nu terug naar LOG_LEVEL** kiest. **Gezondheidslogboek** legt vast wie welk niveau verhoogde, en wanneer het terugging. DEBUG-regels kunnen gevoelige gegevens bevatten, dus verhoog het niveau alleen zo lang als u het nodig hebt.

Om één service op een eigen niveau te houden, stelt u de variabele ervan in `config.env` in en voert u `npm start` uit: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` of `GLOBAL_RUNNER_LOG_LEVEL`, en met `docker-compose.scale.yml` `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` en `TELEMETRY_WRITER_LOG_LEVEL`. Is die leeg, dan volgt elk `LOG_LEVEL`.
:::

:::details Een foutmelding geeft een referentie
De referentie, zoals `1a2b3c4d`, is het begin van de id van het verzoek dat mislukte, en het antwoord van OneUptime op dat verzoek noemt de hele id in de header `X-Request-Id`. De ingress en de app schrijven de id allebei op hun regels van het verzoek: de ingress aan het eind van zijn toegangsregel, als `req=` en de id, en de app na het tijdstip en het niveau van elke regel die hij schrijft terwijl hij antwoordt, als `[ref 1a2b3c4d]`. Over een verzoek dat mislukte, schrijft de app ook een regel die zegt welk verzoek het was en wat er misging, dus wie beide logs op de referentie doorzoekt, ziet wat er mislukte en waarom:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Met `LOG_FORMAT=json` bevat elke regel van de app de referentie in het veld `reference`, en de hele id in `requestId`.

Een proxy vóór OneUptime kan een eigen id meesturen in `X-Request-Id`, zodat zijn logs hetzelfde verzoek noemen. OneUptime behoudt een id die begint met acht hexadecimale cijfers en doorgaat met maximaal 120 letters, cijfers, punten, streepjes, underscores of dubbele punten, zoals een UUID, en vervangt elke andere id door een eigen id.
:::

## Volgende stappen

:::cards
- [De server afmaken](/docs/installation/self-hosting-guide#de-server-afmaken): E-mail, dan sms en oproepen, elk met een test.
- [Snelstart](/docs/introduction/quickstart): Uw eerste monitor, uw eerste bereikbaarheidsbeleid en uw eerste statuspagina.
- [OneUptime upgraden](/docs/installation/upgrading): Wat elke hoofdversie van u vraagt.
- [Zelf gehoste architectuur](/docs/self-hosted/architecture): Hoe de onderdelen samenwerken.
:::

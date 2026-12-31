# Docker Compose

Kör en komplett, kostnadsfri OneUptime-instans på en enda Linux-server med Docker Compose. Den här sidan tar dig från en ny server till en körande instans och tar sedan upp HTTPS, härdning för produktion, säkerhetskopior, uppdateringar och borttagning. Vill du i stället arbeta med OneUptimes egen kod, se [Lokal utveckling](/docs/installation/local-development).

:::cards
- [Installera OneUptime](#installera-oneuptime): Från en ny server till ditt första konto i fem steg.
- [Konfigurera HTTPS](#konfigurera-https): Låt OneUptime hämta ett certifikat, eller sätt din egen proxy framför.
- [Checklista för produktion](#checklista-för-produktion): Vad som ska vara klart innan riktig trafik kommer.
- [Uppdatera OneUptime](#uppdatera-oneuptime): Byt till den senaste releasen.
:::

## Så fungerar det

Docker Compose kör varje del av OneUptime som en container på din server. All trafik kommer in genom containern `ingress`, som skickar den vidare till `app`. Appen sparar sina data i PostgreSQL och ClickHouse. En medföljande sond kör dina monitorers kontroller och rapporterar tillbaka genom ingressen.

```mermaid title="Installationen med Docker Compose"
flowchart TB
    Users["Användare och agenter"]
    Proxy["Din omvända<br/>proxy, valfri"]
    Targets["Webbplatser<br/>du övervakar"]
    subgraph Server["Din server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Datalager"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"utan proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|resultat| Ingress
    Runner -->|jobb| App
    Probe -->|kontroller| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Tjänst | Image | Vad den gör |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Tar emot all trafik på port 80 och 443 och skickar den vidare till appen. Levererar HTTPS när OneUptime hanterar certifikatet. |
| `app` | `oneuptime/app` | Dashboarden, API:t, statussidor, inläsning av telemetri och bakgrundsarbetarna. |
| `probe-1` | `oneuptime/probe` | En global sond som kör dina monitorers kontroller. Den använder värdens nätverk. |
| `browser-runner` | `oneuptime/browser-runner` | Webbläsarna som `probe-1` kör syntetiska monitorer i: Chromium och Firefox. Bara `probe-1` når den. En sond som du kör själv behöver en egen: se [Kör syntetiska monitorer](/docs/probe/custom-probe#kör-syntetiska-monitorer). |
| `global-runner` | `oneuptime/runner` | Den medföljande globala Runnern, som kör runbooks JavaScript-steg och OneUptime AI:s kodkorrigeringar för alla projekt. |
| `postgres` | `postgres:17` | Konfiguration och tillstånd: monitorer, incidenter, användare. Lagras i volymen `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetri: loggar, mätvärden, traces och undantag. Lagras i volymen `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | En cache som flera OneUptime-servrar delar. En ensam `app` har sin cache i sin egen process, så tjänsten startar inte av sig själv: profilen `ha` i `COMPOSE_PROFILES` startar den, och det gör även alla profiler i skalningsöverlägget. |

En ny installation kör `postgres:17`: `npm start` sätter `POSTGRES_VERSION=17` i `config.env` innan PostgreSQL startar första gången. En installation vars `config.env` saknar `POSTGRES_VERSION` kör `postgres:15` tills `npm run upgrade-postgres` flyttar den till PostgreSQL 17 och volymen `postgres-17`, som [Flytta PostgreSQL till en nyare huvudversion](#flytta-postgresql-till-en-nyare-huvudversion) beskriver. Den fristående snabbstarten kör `postgres:15`.

Utan Valkey håller `app` i sitt eget minne det som Valkey skulle hålla. Den skriver det till PostgreSQL när den stannar, så inget går förlorat när du startar om eller uppdaterar OneUptime. Om den dödas eller dess server slutar fungera larmas ändå alla som den skulle till att larma: bara de sista sekunderna av några få räkningar går förlorade, och den som höll på att logga in just då börjar om. Ger du OneUptime en Valkey senare, eller stänger du av den igen, följer det som har räknats med, och det som inte får gå förlorat blir kvar i PostgreSQL.

> [!NOTE]
> För att köra tjänsten `valkey` lägger du till `ha` i `COMPOSE_PROFILES` och sätter `VALKEY_HOST=valkey` i `config.env`. Den kör [Valkey](https://valkey.io), den BSD-licensierade forken av Redis 7.2, konfigurerad via inställningarna `VALKEY_*`. Alla servrar som talar Redis-protokollet fungerar: peka `VALKEY_HOST` mot en hanterad Redis om du föredrar det. Fram till 13.0.0 hette de här inställningarna `REDIS_*`; de gamla namnen läses fortfarande, och containern svarar fortfarande på värdnamnet `redis`. En äldre `config.env` behöver inga ändringar: när dess `VALKEY_HOST` eller `REDIS_HOST` pekar på tjänsten `valkey` och inget startar den, tömmer `npm start` inställningen och säger det.

För produktion i stor skala, eller när du behöver hög tillgänglighet, använder du i stället [Helm-diagrammet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes: Docker Compose kör en kopia av varje tjänst på en enda server. Se [Flytta OneUptime](/docs/installation/move) för att flytta över en installation, med dess data och dess nycklar.

## Krav

Välj serverns storlek efter vad du ska köra på den. Det är telemetrin (loggar, mätvärden, traces) som avgör minne och disk; se [Dimensionering och kapacitetsplanering](/docs/installation/sizing) när du känner till dina volymer.

| | Rekommenderat | Minimum för ett homelab |
| --- | --- | --- |
| **Minne** | 16 GB | 8 GB |
| **CPU** | 8 kärnor | 4 kärnor |
| **Disk** | 400 GB | 20 GB |
| **System** | Ubuntu 22.04, eller en annan Linux baserad på Debian, Ubuntu eller RHEL | Samma |
| **Arkitektur** | x86-64 (`amd64`) eller ARM (`arm64`) | Samma |

Minimum för ett homelab passar för personligt och experimentellt bruk — en del kör OneUptime på en Raspberry Pi.

Docker förvarar OneUptimes databaser under sin datarot, `/var/lib/docker`, på systemdisken om du inte flyttar den. När serverns stora disk är en annan, se [Lägg OneUptimes data på en egen disk](#lägg-oneuptimes-data-på-en-egen-disk) före första starten.

Du behöver också:

- **Docker** med tillägget **Docker Compose v2** (kommandot `docker compose`).
- **Git**, för att hämta OneUptime.
- **Node.js och npm**, som kör skripten `npm start` och `npm run update` som omsluter Docker Compose.
- **Portarna 80, 443 och 4317** lediga på servern. Tabellen nedan listar varje port som OneUptime använder på värden.

| Värdport | Används av | Inställning | Vad den är till för |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Dashboarden, API:t, inläsning av telemetri och validering hos Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS för din instans när OneUptime hanterar certifikatet, och för statussidor och dashboards på egna domäner. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP över gRPC utan TLS, från OpenTelemetry-exportörer och från din egen proxy. Lämna inställningen tom för att stänga den. Se [Skicka OTLP över gRPC](#skicka-otlp-över-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Låter `npm run backup` och `restore.sh` nå PostgreSQL från själva servern. Den är bara publicerad på `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Sondens egen server. Inget utanför servern behöver den. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Där `probe-1` lämnar över syntetiska kontroller till den, bara på `127.0.0.1`. När ett annat program använder porten säger `npm start` det: sätt den till en ledig port. |
| 5140, UDP och TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog från dina nätverksenheter. Se [Nätverkshändelser](/docs/monitor/network-events). |
| 2055, 4739 och 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX och sFlow från dina nätverksenheter. Se [Nätverkstrafik](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Om ett annat program på servern använder porten anger du en port över 1024, till exempel `1162`, och skickar dina enheters traps dit. Se [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor). |

`probe-1` använder värdens nätverk, så den lyssnar efter syslog, flödesposter och SNMP-traps på varje adress på servern. Låt bara dina nätverksenheter nå de portarna genom din brandvägg. För att stänga en mottagare sätter du dess inställning till `false` i `config.env` och kör `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (alla tre flödesportarna) eller `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. En flödesport som är satt till `0` stänger bara den porten. Låg-RAM-överlägget, `docker-compose.low-ram.yml`, håller syslog-mottagaren och flödesinsamlaren avstängda.

De här portarna behöver inte vara lediga. När ett annat program håller en av dem förblir den mottagaren avstängd och resten av OneUptime körs. Sondens logg säger vilken port den inte kunde öppna, och `npm run doctor` nämner inställningen som flyttar den.

Det finns också en [videogenomgång](https://youtu.be/j1SWmMW2oL4) av installationen.

## Installera OneUptime

På en ny Ubuntu-, Debian- eller RHEL-baserad server kan ett enda kommando köra stegen nedan åt dig. Det installerar Docker, Git och Node.js där de saknas, klonar release-grenen till en mapp `oneuptime`, frågar efter adressen som folk ska använda och kör `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Det frågar också efter administratörskontots e-postadress och lösenord och efter din e-postserver; vart och ett kan du hoppa över med Enter. När OneUptime är igång kör det `npm run finish-setup`. Det kontrollerar administratörskontot, HTTPS, e-post med ett testmejl till administratören, sonden och säkerhetskopiorna, och väntar några minuter på det som kommer av sig självt, som certifikatet från Let's Encrypt. Det avslutas med en enda sammanfattning som säger vad du ska göra för varje punkt som inte är klar. Kör `npm run finish-setup` i mappen `oneuptime` för att kontrollera igen.

För att installera utan frågor, till exempel från cloud-init, anger du svaren som miljövariabler. Kommentarerna överst i installationsskriptet listar alla. Det här kommandot sätter upp HTTPS med Let's Encrypt, administratörskontot och e-post, och stänger av registrering:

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

På en server med systemd ser installationsprogrammet också till att Docker startar vid varje uppstart (`systemctl enable docker`), så att OneUptime kommer tillbaka efter en omstart.

Så kör du OneUptime i produktion: installationsprogrammet sätter upp den [fullständiga arkivinstallationen](#fullständig-arkivinstallation) nedan, som `npm run update`, `npm run backup`, `npm run restore` och `npm run doctor` håller igång. Den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs) är till för att prova OneUptime.

### Fristående snabbstart (ingen kloning, ingen Node.js)

Snabbstarten kör OneUptime från en enda fil, för att prova det: för en server du förlitar dig på använder du installationsprogrammet ovan. Snabbstarten har inget av den fullständiga installationens verktyg:

- `npm run update`, som lägger till nya inställningar, sätter ändrade standardvärden och stannar innan en uppdatering hoppar över en huvudversion: [Uppdatera snabbstarten](#uppdatera-snabbstarten) laddar i stället ner filen igen.
- `npm run backup` och `npm run restore`, och det som Serverkonfiguration i administratörspanelen visar om deras säkerhetskopior: [Säkerhetskopiera snabbstarten](#säkerhetskopiera-snabbstarten) gör det för hand.
- `npm run doctor`, och kontrollerna som `npm start` gör före och efter att den startar OneUptime: snabbstarten har en egen doctor, nedan.
- Minnesgränser anpassade efter servern: med mindre än 16 GB minne anger du dem själv i `.env`, som filens huvud visar.
- Låg-RAM- och skalningsöverläggen.
- OTLP över gRPC på port 4317, som den fullständiga installationen öppnar: snabbstarten öppnar den bara medan `.env` sätter `ONEUPTIME_OTLP_GRPC_PORT`, som filens huvud visar.

Om du redan har Docker med tillägget Compose v2 och vill starta OneUptime utan att klona arkivet eller installera Node.js på värden laddar du ned den fristående filen `compose.quickstart.yml` med sondens seccomp-profil bredvid och startar den i den mappen:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Vid första starten skapar `init-secrets` slumpmässiga 256-bitars hemligheter i beständiga Docker-volymer så att omstarter återanvänder dem automatiskt, och ClickHouse-konfigurationen ligger inbäddad direkt i Compose-filen. Tjänsten `browser-runner` kör dina syntetiska monitorers webbläsare inlåsta som i den fullständiga installationen, med seccomp-profilen i `compose.quickstart.seccomp.json`: behåll den i samma mapp, annars stannar starten innan den ändrar något.

För att ange en egen `HOST`, HTTPS, portar, e-post eller egna hemligheter lägger du en vanlig `.env`-fil bredvid `compose.quickstart.yml` och kör `docker compose -f compose.quickstart.yml up -d` igen. Varje inställning som [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) har för appen, ingressen, sonden och runnern fungerar där, med samma standardvärde som i den fullständiga installationen. Sätt ett värde som innehåller ett `$` eller ett `#` inom enkla citattecken, till exempel `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: utan dem läser Compose `$` som början på en variabel och `#` som början på en kommentar.

Skapa sedan administratörskontot med registreringslänken som appen skriver i sin logg när den är igång: bara den länken, som innehåller serverns installationstoken, kan skapa det första kontot. Det här hittar den:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

När något inte fungerar kör du snabbstartens doctor bredvid `compose.quickstart.yml`. Den körs på OneUptimes egen avbildning, i snabbstartens nätverk, så den behöver varken arkivet eller Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Den kontrollerar att PostgreSQL och ClickHouse svarar (och Valkey, när `.env` anger en) och att appen är redo, frågar OneUptime vad den ser av sig själv, som `npm run doctor` gör, och listar det som är fel, det allvarligaste först, vart och ett med sin åtgärd, och sedan det som är värt att känna till men inte är något fel, markerat med •, till exempel vilka produkter som är avstängda. Den avslutas med `1` när något som är markerat med ✗ behöver åtgärdas, och tar `--json` och `--quiet` som `npm run doctor` gör. Den ser inte själva containrarna, och säger att du ska köra `docker compose -f compose.quickstart.yml ps` för dem, om du inte ger den Docker-socketen, skrivskyddad, för den körningen:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Kör den fristående snabbstarten på Unraid med Compose Manager
Installera Compose Manager (eller Compose Manager Plus) från fliken Apps i Unraid och skapa sedan beständiga mappar på en SSD- eller cache-baserad `appdata`-resurs så att PostgreSQL, ClickHouse och de genererade hemligheterna ligger utanför `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Öppna Docker i Unraid, klicka på Add Stack och döp stacken till `oneuptime`. Klistra in `https://oneuptime.com/compose.quickstart.yml` under fliken Compose och ersätt blocket `volumes:` längst ned med det här: data och hemligheter hamnar i de mapparna, och de andra volymerna ligger kvar i `docker.img`:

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

Stacken behöver också `compose.quickstart.seccomp.json`, säkerhetsprofilen för sondens webbläsare, bredvid sin Compose-fil: utan den startar ingenting. Ladda ned den till stackens mapp i Unraids terminal (det här är mappen för en stack med namnet `oneuptime`; har du valt ett annat namn eller en annan mapp, använd den):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraids WebGUI använder portarna 80 och 443, så flytta OneUptime till andra portar på fliken ENV och ange din Unraid-adress med port i `HOST` (eller sätt din omvända proxy framför med `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

I `compose.quickstart.yml` når `probe-1` tjänsten `ingress` via det interna bridge-nätverket `oneuptime`, så att byta värdportar kopplar inte bort den medföljande sonden. Klicka på Compose Up och öppna `http://192.168.1.50:8080`.
:::

### Fullständig arkivinstallation

:::steps
### Klona release-grenen

Grenen `release` innehåller filerna för den senaste releasen.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Skapa config.env

Alla OneUptimes inställningar finns i `config.env`. Utgå från exemplet:

```bash
cp config.example.env config.env
```

`config.env` kommer att innehålla varje lösenord och nyckel i din installation. `npm start` gör den läsbar och skrivbar bara för dig (läge `600`) innan den skriver dem, och varnar för en `config.env` som andra användare på servern kan läsa. Se [Förvara hemligheter i ditt hemlighetslager](/docs/self-hosted/hardening#förvara-hemligheter-i-ditt-hemlighetslager).

`config.example.env` listar de inställningar som de flesta installationer ändrar. Varje annan inställning som OneUptimes server läser fungerar också i `config.env`, till exempel `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` för gränsen för inloggningsförsök: `npm start` skickar den vidare till OneUptime, och en inställning som du inte anger behåller sitt standardvärde.

[Inställningsreferensen](/docs/self-hosted/settings-reference) listar varje inställning, med dess standardvärde och det värde i Helm-diagrammet som sätter den.

`npm start` varnar för ett namn i `config.env` som ingen del av OneUptime läser, och nämner den inställning du förmodligen menade:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Det är bara en varning: OneUptime startar. `npm run doctor` säger detsamma, med åtgärden. Sonderna och runnern som Docker Compose startar tar sina egna inställningar `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` och `GLOBAL_RUNNER_...`; för att ge en av dem en annan inställning lägger du till den i den tjänstens `environment` i en `docker-compose.override.yml`.

### Ange värdnamnet

Öppna `config.env` och sätt `HOST` till det domännamn eller den IP-adress som folk ska använda för att nå OneUptime, utan `http://`. Behåll `localhost` bara för att prova OneUptime på din egen dator. En IPv6-adress skrivs inom hakparenteser, som i en webbadress, med en eventuell port efter dem: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Starta OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Före första starten ersätter du platshållarhemligheterna själv, som [Generera slumpmässiga hemligheter](#generera-slumpmässiga-hemligheter) visar: Bara `npm start` gör det åt dig.

Ett vanligt `docker compose` läser `.env`, inte `config.env`. Vill du köra det utan `WithConfig.sh` länkar du den ena till den andra en gång: `ln -s config.env .env`. Det lägger fortfarande inte till låg-RAM-överlägget (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), och variabler som ditt skal exporterar går före dem i `.env`. Är du beroende av något av detta använder du `npm start` eller `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` kontrollerar först servern: Docker, minnet, diskutrymmet, portarna som OneUptime använder och `HOST`. Den stannar vid allt som skulle hindra OneUptime från att fungera, och säger vad du ska ändra. Sedan ger den varje platshållarhemlighet i `config.env` ett eget slumpmässigt värde, startar OneUptime och väntar tills varje del svarar. Första starten tar flera minuter, medan Docker laddar ned imagerna och OneUptime skapar sina databaser. Den avslutas med **OneUptime is up!** och adressen du ska öppna.

### Skapa det första kontot

Öppna registreringslänken som `npm start` skriver ut efter **OneUptime is up!**, till exempel `http://localhost/accounts/register?setup=...`, och registrera dig. Det första kontot på en ny instans blir dess huvudadministratör, som kan öppna administratörspanelen på `/admin`. Bara en länk som innehåller serverns installationstoken, `ONEUPTIME_SETUP_TOKEN` i `config.env`, kan skapa det kontot: en registrering utan den avvisas, så ingen som hittar din server först kan göra sig själv till dess administratör. `npm run status-check` skriver ut länken igen. När servern har ett konto används token inte längre.

För att skapa kontot utan webbläsare sätter du `ONEUPTIME_FIRST_ADMIN_EMAIL` och `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 till 100 tecken) i `config.env` före första starten: OneUptime skapar kontot när det startar, och du kan sedan ta bort lösenordet från `config.env`. Installationsprogrammet på `https://oneuptime.com/install.sh` frågar efter dem.

Alla som kan nå sidan kan registrera sig efter dig. För att förhindra det öppnar du administratörspanelen, går till **Inställningar > Autentisering** och stänger av **Tillåt registrering**. Personer som du bjuder in till ett projekt kan fortfarande skapa sina konton. För att ha registreringen avstängd från första starten sätter du `DISABLE_SIGNUP=true` i `config.env` före den: OneUptime läser den en gång, medan servern är ny, och reglaget avgör därefter.

Gör sedan klart servern på `/admin/setup`, där e-post, sms och samtal ställs in och testas: se [Gör klart servern](/docs/installation/self-hosting-guide#gör-klart-servern).
:::

### Generera slumpmässiga hemligheter

`config.example.env` levererar varje hemlighet som en platshållare som är offentlig på GitHub. `npm start` ger var och en ett eget slumpmässigt värde innan den startar något, och nämner inställningarna den fyllde i:

| Inställning | Vad den skyddar |
| --- | --- |
| `ONEUPTIME_SECRET` | Anrop mellan OneUptimes egna tjänster. |
| `ENCRYPTION_SECRET` | Hemligheterna som OneUptime lagrar, som integrationstokens och SMTP-lösenord, och de inloggningstokens den utfärdar. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | De tre datalagren. |
| `REGISTER_PROBE_KEY` | Registrering av sonder hos din instans. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | De globala sonder som Docker Compose kan köra (`probe-1` körs som standard). |
| `GLOBAL_RUNNER_KEY` | Den medföljande globala Runnern, som kör alla projekts JavaScript-steg och AI-kodkorrigeringar. |
| `ONEUPTIME_SETUP_TOKEN` | Skapa en ny servers första konto, dess administratör: bara en registreringslänk som innehåller den kan det. Används inte när servern har ett konto. |

> [!IMPORTANT]
> Behåll hemligheterna när OneUptime har startat. PostgreSQL tar sitt lösenord bara när den skapar sin databas, och om du senare ändrar enbart `ENCRYPTION_SECRET` blir varje värde som krypterats med den gamla oläsbart: rotera den i stället med `npm run rotate-encryption-secret`, som krypterar om varje lagrat värde med den nya nyckeln. Därför sätter `npm start` `DATABASE_PASSWORD` och `ENCRYPTION_SECRET` bara på en ny installation, innan PostgreSQL skapar sin databas.

Med Docker CLI gör du `config.env` till bara din och ersätter platshållarna själv före första starten:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Det sista kommandot skriver ut `0`: ingen platshållare är kvar. Loopen använder GNU `sed`, som alla Linux-servrar har, och som behåller filens läge.

## Konfigurera HTTPS

OneUptime levererar vanlig HTTP tills du väljer ett av tre sätt att lägga till HTTPS:

| | Låt OneUptime hämta ett certifikat | Använd ditt eget certifikat | Använd din egen omvända proxy |
| --- | --- | --- | --- |
| **TLS avslutas i** | OneUptimes `ingress`, med ett kostnadsfritt certifikat från Let's Encrypt som den själv förnyar | OneUptimes `ingress`, med ett certifikat som du ger den: från din egen certifikatutfärdare, ett wildcard-certifikat eller ett som du har köpt | Din proxy: Caddy, Nginx eller en lastbalanserare |
| **Du behöver** | Ett publikt domännamn som pekar mot servern, och portarna 80 och 443 nåbara från internet | Ett certifikat för din domän och dess privata nyckel | En proxy, och ett certifikat för din domän |
| **Inställningar** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statussidor på anpassade domäner** | Fungerar utan extra konfiguration | Kostnadsfria certifikat med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, eller ett som du laddar upp för varje domän | Din proxy måste också leverera de domänerna: se [Anpassade domäner bakom din egen proxy](#anpassade-domäner-bakom-din-egen-proxy) |

Om du lägger statussidor eller dashboards på egna domäner är det enklast att låta OneUptime hantera TLS: Ingressen beställer och levererar själv certifikaten för de domänerna.

Med `HTTP_PROTOCOL=https` bygger OneUptime HTTPS-länkar, håller inloggningscookies på HTTPS och ber webbläsare att bara nå din `HOST` över HTTPS. En webbläsare håller sig till det i ett år, på alla portar för det namnet, så om `HOST` någon gång måste svara över vanlig HTTP igen sätter du `HSTS_MAX_AGE_SECONDS=0` i `config.env` en tid innan: Webbläsare glömmer regeln vid sitt nästa besök.

### Låt OneUptime hämta ett certifikat

:::steps
#### Peka din domän mot servern

Skapa en DNS-post `A` (eller `AAAA` för IPv6) för din domän, med serverns offentliga IP-adress som värde. Med en `AAAA`-post slår du också på IPv6 för OneUptime: se [Besökarnas adresser](#besökarnas-adresser).

#### Slå på hämtning av certifikat

Ange de här värdena i `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` måste vara ett domännamn: OneUptime kan inte få ett certifikat för en IP-adress eller för `localhost`. Lämnas `LETS_ENCRYPT_ACCOUNT_KEY` tom skapar OneUptime själv nyckeln till sitt Let's Encrypt-konto och sparar den i sin databas, krypterad med `ENCRYPTION_SECRET`, så att en säkerhetskopia av databasen också sparar den: `npm start` skriver ingen nyckel i `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` tar emot förnyelsemeddelanden från Let's Encrypt.

#### Starta om med de nya inställningarna

```bash
npm start
```

#### Öppna din instans över HTTPS

Öppna `https://oneuptime.example.com`. OneUptime beställer certifikatet när den startar, kontrollerar det sedan varje timme och förnyar det när det är mindre än 30 dagar kvar. Tills det första certifikatet kommer, oftast inom några minuter, levererar ingressen ett tillfälligt självsignerat certifikat och webbläsaren varnar dig.
:::

### Beställ certifikat från en annan ACME-server, eller via DNS

OneUptime beställer certifikatet för `HOST` och de anpassade domänernas certifikat från Let's Encrypt, som kontrollerar varje namn genom att ansluta till det på port 80 från internet. Inställningar i `config.env` ändrar det:

- **En annan ACME-server.** `ACME_DIRECTORY_URL` beställer dem från en egen certifikatutfärdare som talar ACME, till exempel step-ca, HashiCorp Vault eller Active Directory Certificate Services, som en server utan internetåtkomst kan nå; eller från en publik som kräver en extern kontobindning, till exempel ZeroSSL eller Sectigo.
- **Namnet i `HOST` via DNS (DNS-01).** `ACME_DNS_PROVIDER` bevisar namnet i `HOST` med TXT-posten `_acme-challenge.<HOST>`, som OneUptime lägger till via din DNS-leverantörs API före kontrollen och tar bort efter den, så att port 80 kan förbli stängd mot internet. Det fungerar med Cloudflare och Amazon Route 53. Anpassade domäner är deras ägares namn, i zoner som OneUptime inte kan skriva till: de kontrolleras fortfarande på port 80.

Ange dem utöver inställningarna i [Låt OneUptime hämta ett certifikat](#låt-oneuptime-hämta-ett-certifikat), och starta om med `npm start`. En `config.env` från före de här inställningarna har inte deras rader: `npm run update` lägger till dem.

#### Din egen ACME-server

Med step-ca, till exempel, i ett nätverk som internet inte når:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime ansluter till ACME-servern över HTTPS, så den måste lita på serverns certifikat: lägg din certifikatutfärdares rotcertifikat i filen som `TRUSTED_CA_CERTIFICATES_FILE` anger (se [Lita på din egen certifikatutfärdare](#lita-på-din-egen-certifikatutfärdare)). Utan det misslyckas beställningen och säger det. ACME-servern kontrollerar sedan namnet i `HOST` på serverns port 80, eller via DNS med `ACME_DNS_PROVIDER`. Webbläsare litar på certifikatet när enheterna de körs på litar på din certifikatutfärdare, och `npm run doctor` kontrollerar det också mot den filen.

För en ACME-server som kräver en extern kontobindning anger du nyckel-ID:t och HMAC-nyckeln som den visar dig, här ZeroSSL:s:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime sprider ut sina beställningar för att hålla sig inom Let's Encrypts hastighetsgränser bara när den beställer från Let's Encrypt. Ett certifikat som gäller kortare tid än 90 dagar, som step-ca:s gör (24 timmar om du inte ändrar det), förnyas, och varnas för av **OneUptime-hälsa** och `npm run doctor`, vid samma andel av sin livslängd som ett certifikat på 90 dagar: certifikatet för `HOST` förnyas under sin sista tredjedel, 8 timmar innan ett certifikat på 24 timmar går ut.

#### Bevisa namnet i HOST via DNS

Med Cloudflare skapar du en API-token under **My Profile > API Tokens** med behörigheterna **Zone > Zone > Read** och **Zone > DNS > Edit** för zonen som innehåller `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Med Amazon Route 53 anger du åtkomstnyckeln för en IAM-användare:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

På en EC2-instans lämnar du åtkomstnyckeln tom för att i stället använda rollen i instansens profil, och sätter instansens hop-gräns för metadata till 2, så att containrar når den. IAM-användaren eller rollen behöver de här behörigheterna:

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

OneUptime väntar tills Route 53 levererar posten på alla sina namnservrar innan ACME-servern kontrollerar den. När en beställning misslyckas säger **OneUptime-hälsa** i administratörspanelen varför, så som DNS-leverantören svarade: en token eller nyckel som den inte godtar, en behörighet som saknas, eller ingen zon som innehåller `HOST`. En post som OneUptime inte kan ta bort efter en beställning gör ingen skada: loggen namnger den, och du kan ta bort den för hand.

### Använd ditt eget certifikat

OneUptimes ingress levererar `HOST` över HTTPS med ett certifikat som du redan har: ett som din egen certifikatutfärdare har utfärdat, ett wildcard-certifikat eller ett som du har köpt. Ingen proxy står framför, och inget beställs från Let's Encrypt.

:::steps
#### Lägg certifikatet i mappen certs

Kopiera certifikatet, följt av dess kedja, och dess privata nyckel till mappen `certs` i OneUptime-mappen, och låt bara ägaren läsa nyckeln:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Båda filerna är i PEM-format. Certifikatfilen börjar med `-----BEGIN CERTIFICATE-----`: din domäns certifikat först, sedan certifikaten för de utfärdare som utfärdade det, så som `fullchain.pem` innehåller dem. Nyckelfilen börjar med `-----BEGIN PRIVATE KEY-----`, eller en liknande rad, och har ingen lösenfras, som ingressen inte kan skriva in: `openssl pkey -in key.pem -out key-without-passphrase.pem` skriver den utan. En `.pfx`- eller `.p12`-fil ger båda med `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` och `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git lämnar dina filer i mappen `certs` i fred.

#### Ange filerna i config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Certifikatet måste täcka `HOST`: dess namn, eller ett wildcard som `*.example.com`. Båda sökvägarna börjar med `./certs/`: Docker Compose monterar den mappen, skrivskyddad, i ingressen, och ingen annan mapp på den här servern. En `config.env` från före de här inställningarna har inte raderna: `npm run update` lägger till dem.

#### Starta om med de nya certifikatinställningarna

```bash
npm start
```

`npm start` kontrollerar filerna först, som ingressen gör. Den stoppar när en fil saknas, när nyckeln inte hör till certifikatet, när certifikatet inte täcker `HOST`, har gått ut eller kommer efter sin kedja, och när `PROVISION_SSL=true` dessutom skulle beställa ett annat certifikat för `HOST`. Den säger vad du ska ändra, och vilket certifikat `HOST` levereras med när inget är fel. `npm run doctor` säger detsamma.

#### Öppna din instans och se ditt certifikat

Öppna `https://oneuptime.example.com`. Din webbläsare visar ditt certifikat.
:::

För att förnya certifikatet kopierar du de nya filerna över de gamla, med samma namn. Ingressen läser dem igen varje minut och levererar det nya certifikatet inom en minut eller två, utan omstart. Den levererar bara ett par som klarar dess kontroller: ett förnyat certifikat med den gamla nyckeln, till exempel, levereras inte. Ingressen behåller då certifikatet den har och säger varför i sin logg, `docker compose logs ingress`.

**OneUptime-hälsa** i administratörspanelen varnar 14 dagar innan certifikatet som `HOST` levereras med går ut, och mejlar serverns administratörer. Den säger också när ingressen levererar sitt tillfälliga certifikat i stället, vilket händer när den aldrig har kunnat leverera ditt, och var du ska titta.

Den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs) monterar mappen `certs` bredvid `compose.quickstart.yml` i sin ingress på samma sätt: kopiera filerna dit, sätt samma rader i dess `.env` och kör `docker compose -f compose.quickstart.yml up -d`. När mappen inte finns skapar Docker den när snabbstarten startar, ägd av root på Linux: skapa den själv först med `mkdir certs` för att kunna kopiera filer till den utan `sudo`. Snabbstarten har inget `npm start` som kontrollerar filerna: när dess ingress inte levererar dem säger `docker compose -f compose.quickstart.yml logs ingress` varför.

### Använd din egen omvända proxy

De här stegen kör proxyn på samma server som OneUptime. Om din proxy körs på en annan maskin hoppar du över det första steget, pekar proxyn mot port 80 på den här servern och låter med molnleverantörens brandvägg bara proxyn nå portarna 80 och 443: en besökare som når OneUptime förbi proxyn kan välja den adress som OneUptime räknar besökaren efter.

:::steps
#### Flytta ingressen från portarna 80 och 443

Proxyn behöver portarna 80 och 443, så flytta ingressen till andra portar, publicerade bara på serverns loopback-adress `127.0.0.1`, så att besökare bara når OneUptime genom din proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Den sista raden håller också porten för OTLP över gRPC på loopback-adressen, där [din proxy kan nå den](#genom-din-egen-proxy).

Sonden använder värdens nätverk och når OneUptime via `http://localhost`. `npm start` flyttar den till ingressens nya port, `http://localhost:8080`, och säger det.

#### Berätta för OneUptime att den står bakom en proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` gör att länkarna som OneUptime bygger använder HTTPS. `TRUSTED_PROXY_HOPS=2` räknar din proxy och OneUptimes ingress, så att OneUptime läser besökarens riktiga adress för IP-tillåtelselistor och hastighetsbegränsningar. Lägg till en för varje ytterligare proxy som lägger till i `X-Forwarded-For`, som ett CDN eller en lastbalanserare.

#### Starta om OneUptime på de nya portarna

```bash
npm start
```

`npm start` kontrollerar OneUptime där ingressen nu lyssnar, `127.0.0.1:8080`, och avslutas med **OneUptime is up!**

Bara den här servern når ingressen nu. Ingressen dirigerar begäranden efter värdnamn: bara `HOST` och `localhost` når hela applikationen, och alla andra namn, även adressen `127.0.0.1`, behandlas som en statussidas domän. Därför skickar din proxy vidare `HOST`, namnet som webbläsaren bad om, sonden anropar `http://localhost:8080`, och kontrollen som `npm start` avslutas med ansluter, precis som `npm run doctor`, till `127.0.0.1:8080` med värdnamnet `localhost:8080`.

#### Konfigurera proxyn

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy hämtar och förnyar certifikatet själv, omdirigerar HTTP till HTTPS och släpper igenom WebSocket-anslutningar. Läs in Caddy igen när du har ändrat filen, till exempel med `sudo systemctl reload caddy`.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar Caddy och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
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
Certifikatsökvägarna är där Certbot lägger ett certifikat från Let's Encrypt; använd sökvägarna till ditt eget certifikat om det kommer från något annat håll. Kontrollera filen och läs in Nginx igen med `sudo nginx -t && sudo systemctl reload nginx`.

På Red Hat Enterprise Linux, system som bygger på det som Rocky Linux och AlmaLinux, och Fedora låter SELinux inte Nginx ansluta till OneUptime, och besökare får **502 Bad Gateway** tills du kör `sudo setsebool -P httpd_can_network_connect on`.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar Nginx och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Kör Traefik på den här servern som en tjänst, eller i en container med `network_mode: host`, så att den når `127.0.0.1:8080`. Dess statiska konfiguration anger ingångspunkterna, en certifikatresolver och en längre tidsgräns för läsning, och en fil med dynamisk konfiguration skickar `HOST` till OneUptime:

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
Traefik hämtar och förnyar certifikatet själv, skickar vidare värdnamnet, sätter `X-Forwarded-Proto` och `X-Forwarded-For` i stället för dem som en besökare skickar, och släpper igenom WebSocket-anslutningar och MCP-strömmar. Från och med Traefik 3 avbryter den en förfrågan som den inte har läst inom 60 sekunder, till exempel en lång uppladdning: `readTimeout` ger den de 300 sekunder som OneUptimes egen ingress har. Den begränsar inte förfrågningarnas storlek, och OneUptimes ingress avvisar en som är större än 50 MB. Starta om Traefik när du har ändrat dess statiska konfiguration; den dynamiska filen läser den in igen själv.

Docker-etiketter på OneUptimes ingress kan ersätta den dynamiska filen. Ange då Docker som leverantör i den statiska konfigurationen i stället för `file`, och montera `/var/run/docker.sock` i Traefik när den körs i en container:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Skapa `docker-compose.override.yml` bredvid `docker-compose.yml`, eller lägg till detta i den du har; `npm start` och `npm run update` läser den:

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

Kör sedan `npm start`. Ingångspunkterna, certifikatresolvern och tidsgränsen för läsning stannar i den statiska konfigurationen, eftersom etiketter inte kan ange dem. `7849` är porten som ingressen tar emot HTTP på inuti sin container.

Med Cloudflares proxy framför Traefik också listar du Cloudflares adresser under ingångspunktens `forwardedHeaders.trustedIPs`, så att Traefik behåller besökarens adress som Cloudflare skickar, och sätter `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik och ingressen.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar Traefik och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy läser certifikatet, följt av dess kedja, och dess nyckel från en enda fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Behåll avsnittet `global` i `/etc/haproxy/haproxy.cfg`, och lägg de här avsnitten efter det, i stället för resten:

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
`:::443 v4v6` tar emot besökare över IPv6 och IPv4. HAProxy skickar vidare värdnamnet som webbläsaren skickade det, `option forwardfor` lägger till besökarens adress i `X-Forwarded-For`, och `timeout tunnel` håller WebSocket-anslutningar öppna medan de är tysta. Den begränsar inte förfrågningarnas storlek, och OneUptimes ingress avvisar en som är större än 50 MB. Kontrollera filen och läs in HAProxy igen med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar HAProxy och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
På Debian och Ubuntu slår du på modulerna som webbplatsen behöver:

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
Apache lägger själv till besökarens adress i `X-Forwarded-For`. `upgrade=websocket` kräver Apache 2.4.47 eller senare. Certifikatsökvägarna är där Certbot lägger ett certifikat från Let's Encrypt; använd sökvägarna till ditt eget certifikat om det kommer från något annat håll. Slå på webbplatsen och läs in Apache igen med `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

På Red Hat Enterprise Linux, system som bygger på det som Rocky Linux och AlmaLinux, och Fedora låter SELinux inte Apache ansluta till OneUptime, och besökare får **503 Service Unavailable** tills du kör `sudo setsebool -P httpd_can_network_connect on`.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar Apache och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare avslutar TLS i sitt edge-nätverk, och `cloudflared` på den här servern för varje förfrågan till ingressen, så ingen port på den här servern behöver vara öppen mot internet. Skapa tunneln med `cloudflared tunnel create oneuptime`, som skriver dess fil med inloggningsuppgifter, och peka `HOST` mot den med `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Flytta sedan filen med inloggningsuppgifter till `/etc/cloudflared`, och skicka `HOST` till ingressen:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Kör `cloudflared` på den här servern som en tjänst, eller i en container med `network_mode: host`, så att den når `localhost:8080`, och starta om den när du har ändrat filen. I en tunnel som du i stället hanterar från Cloudflares instrumentpanel dirigerar du `HOST` till tjänsten `http://localhost:8080` där.

Cloudflare skickar vidare värdnamnet, skickar `X-Forwarded-Proto`, lägger till besökarens adress i `X-Forwarded-For` och släpper igenom WebSocket-anslutningar. Den avbryter en förfrågan med fel 524 när OneUptime tar mer än 100 sekunder på sig att svara på den, där OneUptimes egen ingress väntar 300 sekunder. Den tar emot förfrågningar på upp till 100 MB i sina planer Free och Pro, mer än de 50 MB som OneUptimes ingress tar emot.

Cloudflare skickar bara vidare de namn som den levererar: statussidor, instrumentpaneler och formulär på egna domäner når tunneln bara som zoner i ditt Cloudflare-konto, var och en dirigerad till tunneln med en egen regel ovanför den sista, eller som anpassade värdnamn i Cloudflare for SaaS.

`config.env` behåller inställningarna från stegen ovan: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar Cloudflare och ingressen, eftersom `cloudflared` inte lägger till någon adress i `X-Forwarded-For`. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
En Application Load Balancer avslutar TLS med ett certifikat från AWS Certificate Manager, och vidarebefordrar varje förfrågan till port 80 på den här servern. Som med alla proxyer på en annan maskin hoppar du över det första steget ovan: ingressen stannar på portarna 80 och 443, och bara lastbalanserarens säkerhetsgrupp får nå dem. Konfigurera lastbalanseraren med:

- En målgrupp med protokollet `HTTP` och porten `80`, den här servern som mål, och hälsokontroller på sökvägen `/status/live`, som OneUptime svarar på oavsett värdnamn.
- En lyssnare för `HTTPS` på port 443, med ditt certifikat, som vidarebefordrar till målgruppen, och en för `HTTP` på port 80 som omdirigerar till HTTPS.
- En tidsgräns för inaktivitet på 300 sekunder i lastbalanserarens attribut, i stället för 60, lika länge som OneUptimes egen ingress väntar på sina långsammaste svar.

Lastbalanseraren skickar vidare värdnamnet, skickar `X-Forwarded-Proto`, lägger till besökarens adress i `X-Forwarded-For` och släpper igenom WebSocket-anslutningar. Den begränsar inte förfrågningarnas storlek, och OneUptimes ingress avvisar en som är större än 50 MB.

`config.env` behåller inställningarna från steget som berättar för OneUptime att den står bakom en proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` och `TRUSTED_PROXY_HOPS=2`, som räknar lastbalanseraren och ingressen. `npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Var och en av dem skickar `X-Forwarded-Proto`, som berättar för OneUptime att en besökare kom över HTTPS. Alla andra proxyer måste också skicka det, annars behålls inte inloggningscookies för statussidor och instrumentpaneler på dina anpassade domäner över HTTPS.

#### Öppna din instans genom proxyn

Öppna `https://oneuptime.example.com`. Du bör se OneUptimes inloggningssida, levererad med din proxys certifikat.
:::

> [!NOTE]
> OpenTelemetry når också OneUptime genom din proxy: över HTTP på `/otlp`, och över gRPC, så som [Genom din egen proxy](#genom-din-egen-proxy) beskriver.

### Släpp sonder, agenter och CLI:n genom en brandvägg

En webbapplikationsbrandvägg framför OneUptime, som den från Cloudflare eller AWS WAF, kan avvisa förfrågningar som inte kommer från en webbläsare. OneUptimes program anger sitt namn i rubriken `User-Agent` i varje förfrågan, så du kan skriva en regel som släpper igenom dem:

| Program | `User-Agent` |
| --- | --- |
| [Sonder](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agenter på dina [servrar](/docs/monitor/server-monitor), [Docker-värdar](/docs/telemetry/docker-host) och [Kubernetes-kluster](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| AI-agenten för Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| De andra [AI-agenterna för infrastrukturen](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI:n](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Jämför varje namn fram till snedstrecket: versionen efter det ändras med varje utgåva. Vem som helst kan skicka de här namnen, så låt regeln bara hoppa över kontrollerna av botar och webbläsare; OneUptime kontrollerar själv varje programs nyckel. OpenTelemetry Collectors och SDK:er skickar egna namn, och det en sond [skickar vidare åt andra system](/docs/probe/incoming-request-ingress) behåller avsändarens `User-Agent`.

### Anpassade domäner bakom din egen proxy

Statussidor, instrumentpaneler och formulär på egna domäner når också OneUptime genom din proxy, så proxyn måste leverera var och en av de domänerna över HTTPS. Två uppsättningar gör det utan någon ändring av proxyn när någon lägger till en domän, och bara för en domän vars CNAME-post OneUptime har verifierat:

| | Caddy beställer certifikaten | HAProxy skickar vidare domänerna till OneUptime |
| --- | --- | --- |
| **Vem som beställer en domäns certifikat** | Caddy, första gången någon öppnar domänen | OneUptime, från Let's Encrypt, när domänen har verifierats |
| **Certifikatet för HOST** | Caddys | Din proxys |
| **Inställningar** | De från stegen ovan | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx gör ingetdera: den beställer inga certifikat, och medan den avslutar TLS för `HOST` kan den inte också skicka vidare andra namn orörda och ändå namnge varje besökare för OneUptime. Bakom Nginx laddar du upp ett certifikat för varje domän under dess **Fler fält**, eller sätter Caddy eller HAProxy framför OneUptime i stället.

#### Låt Caddy beställa certifikaten

Innan Caddy beställer ett certifikat för ett namn som den inte har något för frågar den OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` svarar `200` för domänen för en statussida, en instrumentpanel eller ett formulär vars CNAME-post OneUptime har verifierat, och `404` för alla andra namn, så att ingen kan få Caddy att beställa certifikat för sina egna namn. Ersätt Caddyfile från stegen ovan med:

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

Läs in Caddy igen, till exempel med `sudo systemctl reload caddy`. `config.env` behåller inställningarna från stegen ovan, `TRUSTED_PROXY_HOPS=2` inräknad: Caddy ersätter varje `X-Forwarded-For` som en besökare skickar med adressen som den ser.

Det första besöket på en nyligen verifierad domän väntar några sekunder medan Caddy beställer dess certifikat. En domän som verifierades under den senaste minuten kan svara `404` tills minuten har gått, eftersom OneUptime behåller varje svar en minut. Caddy skickar vidare varje namn som webbläsaren skickade det, så OneUptime levererar den domänens statussida, instrumentpanel eller formulär.

#### Skicka vidare domänerna till OneUptime med HAProxy

Här avslutar HAProxy TLS för `HOST` med sitt eget certifikat, och skickar vidare alla andra namn orörda till OneUptimes ingress, som beställer varje domäns certifikat från Let's Encrypt och levererar det, som den gör utan någon proxy framför. En anslutning som skickas vidare orörd har ingen `X-Forwarded-For` som proxyn kan lägga till besökaren i, så HAProxy namnger i stället varje besökare med PROXY-protokollet, på varje anslutning som den öppnar till ingressen, även den för `HOST`. Ingressen lägger då till den enda post i `X-Forwarded-For` som OneUptime räknar, så `TRUSTED_PROXY_HOPS` går tillbaka till `1`.

Ingressen ser HAProxys anslutningar komma från gatewayen i OneUptimes Docker-nätverk. Skriv ut dess adress:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Lägg den i `config.env`, i stället för `172.18.0.1`, bredvid inställningarna från stegen ovan:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy läser certifikatet för `HOST`, följt av dess kedja, och dess nyckel från en enda fil: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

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

Kontrollera filen och läs in HAProxy igen med `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, och kör sedan `npm start`. Ingressen tar nu bara emot anslutningar som öppnas med PROXY-protokollet på portarna 8080 och 8443, och `npm start`, `npm run doctor` och den medföljande sonden når den i stället på `127.0.0.1:7848` (se [Bakom en lastbalanserare som skickar PROXY-protokollet](#bakom-en-lastbalanserare-som-skickar-proxy-protokollet)).

`npm run doctor -- --all` säger sedan `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` En anpassad domän levereras med sitt eget certifikat från Let's Encrypt inom 15 minuter efter att den har verifierats: kolumnen Status visar när.

## Skicka OTLP över gRPC

Ingressen tar emot OTLP över gRPC utan TLS på port 4317 på servern, OpenTelemetrys standard, där `ONEUPTIME_OTLP_GRPC_PORT` i `config.env` publicerar den. Peka en exportör mot `oneuptime.example.com:4317` med TLS avstängt, och skicka din intagningsnyckel i headern `x-oneuptime-token`. I en OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Utan TLS kan vem som helst i nätverket mellan exportören och OneUptime läsa intagningsnyckeln och telemetrin, så använd port 4317 i ett nätverk som du litar på. Över internet skickar du gRPC över TLS: till port 443 när OneUptime själv levererar sin adress över HTTPS, med ett certifikat från Let's Encrypt (`PROVISION_SSL=true`) eller [ditt eget](#använd-ditt-eget-certifikat) (`SSL_CERTIFICATE_FILE`), eller genom din egen proxy.

### Genom din egen proxy

Din proxy avslutar TLS, så exportörer skickar till `oneuptime.example.com:443` över TLS, utan `insecure: true`. Inställda så som [Använd din egen omvända proxy](#använd-din-egen-omvända-proxy) visar skickar Caddy, Traefik, HAProxy och Apache gRPC vidare tillsammans med allt annat. Nginx skickar som standard inte vidare trailers, och i dem säger gRPC om OneUptime tog emot telemetrin, så dess konfiguration skickar gRPC till port 4317, som HTTP/2 utan TLS.

Varje annan proxy måste ta emot HTTP/2 från exportörerna, och antingen skicka vidare trailers eller också skicka de sökvägar som börjar med `/opentelemetry.proto.collector.` till port 4317. Med proxyn på en annan maskin är det port 4317 på den här servern i stället för `127.0.0.1:4317`: låt bara proxyn nå den.

### Stäng porten

Lämna inställningen tom i `config.env` och kör `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP över HTTP fortsätter att fungera på `ONEUPTIME_HTTP_PORT`. En `config.env` från före den här inställningen har ingen rad för den, så porten förblir stängd tills `npm run update` lägger till raden. `NGINX_HTTP2=off` stänger också av gRPC på den här porten.

`npm run doctor` skickar ett anrop utan nyckel till porten, som en exportör skulle göra, och säger om OneUptime svarar på det.

## Besökarnas adresser

OneUptime räknar varje besökare efter adressen som besökaren ansluter från: inloggningsgränserna, de andra gränserna per adress och IP-tillåtelselistorna för statussidor och dashboards läser den alla. Tre uppsättningar behöver en inställning för att den adressen ska vara besökarens egen:

| Uppsättning | Inställning |
| --- | --- |
| Folk når OneUptime över IPv6, till exempel genom en `AAAA`-post | IPv6 på OneUptimes nätverk, i `docker-compose.override.yml` |
| Din egen omvända proxy står framför OneUptime | `TRUSTED_PROXY_HOPS=2`, med ingressen publicerad på `127.0.0.1` (se [Använd din egen omvända proxy](#använd-din-egen-omvända-proxy)) |
| En lastbalanserare som själv avslutar varje anslutning står framför: DigitalOceans, Hetzners, en Linode NodeBalancer, en AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, med lastbalanserarens adresser (se [Bakom en lastbalanserare som skickar PROXY-protokollet](#bakom-en-lastbalanserare-som-skickar-proxy-protokollet)) |

Utan IPv6 på OneUptimes nätverk lämnar Docker vidare varje besökare som kommer över IPv6 till OneUptime från en egen adress, och OneUptime räknar dem alla som en besökare: en persons misslyckade inloggningar kan låsa ute de andra. Att slå på IPv6 kräver Docker Engine 27 eller senare (`docker version` visar din).

:::steps
### Slå på IPv6

Skapa `docker-compose.override.yml` bredvid `docker-compose.yml`, eller lägg till detta i den du har; `npm start` och `npm run update` läser den:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Starta om OneUptime

```bash
npm stop
npm start
```

OneUptime stannar och startar igen med IPv6 på sitt nätverk. Dina data behålls. Docker kan inte ta bort ett nätverk som en egen container fortfarande är ansluten till, till exempel en omvänd proxy: koppla först bort den från OneUptimes nätverk och anslut den igen efteråt. Stannar `npm start` med `has active endpoints` kopplar du bort den och kör `npm stop` och `npm start` igen.

### Kontrollera nätverket

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Det skriver ut `"EnableIPv6": true,`.
:::

### Bakom en lastbalanserare som skickar PROXY-protokollet

En lastbalanserare som själv avslutar varje anslutning lämnar vidare varje besökare till OneUptime från sin egen adress, så OneUptime räknar dem alla som en besökare. De flesta sådana lastbalanserare kan skicka PROXY-protokollet, som anger besökaren i början av varje anslutning: i DigitalOceans och Hetzners inställningar för lastbalanserare är det ett reglage som heter **Proxy Protocol**, och på en Linode NodeBalancer inställningen **Proxy Protocol** i varje ports konfiguration.

Slå på det i lastbalanseraren och i `config.env` samtidigt. När det är på tar ingressen bara emot anslutningar som börjar med PROXY-protokollet där `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` och `ONEUPTIME_OTLP_GRPC_PORT` publicerar den, och släpper alla andra:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` är adresserna som lastbalanseraren ansluter till den här servern från, åtskilda med kommatecken: intervallet för dess privata nätverk, eller dess egna adresser. OneUptime tar besökarens adress från PROXY-protokollet bara på anslutningar från dem, och en anslutning från någon annanstans behåller sin egen. Kör sedan `npm start`, som stannar om reglaget är på utan någon adress.

Låt inget annat än lastbalanseraren nå de portarna, med molnleverantörens brandvägg: den som når dem från en adress du litar på kan ange vilken adress som helst som sin.

Den här serverns egna förfrågningar, från de medföljande sonderna, kontrollen som avslutar `npm start` och `npm run doctor`, går till `127.0.0.1:7848`, där ingressen tar emot dem utan PROXY-protokollet medan det är på; `npm start` pekar sonderna dit och säger det. Behåll `TRUSTED_PROXY_HOPS` som den är: en lastbalanserare som skickar PROXY-protokollet lägger inte till någon `X-Forwarded-For`.

Den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs) tar båda inställningarna i sin `.env`. Dess sond når ingressen med dess namn i snabbstartens eget nätverk, så peka den också där mot porten som tar emot förfrågningar utan PROXY-protokollet, med `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` i samma `.env`: annars visas den som frånkopplad och kör ingen monitor.

För att stänga av det tömmer du `INGRESS_PROXY_PROTOCOL` i `config.env`, stänger av det i lastbalanseraren och kör `npm start`.

När flera personer loggar in från samma privata nätverksadress säger sidan **OneUptime-hälsa** i Admin Dashboard det, med inställningen som ändrar det.

## Bakom en utgående proxy

När den här servern når internet bara genom en proxy behöver tre delar av OneUptime den. Var och en tar den från ett eget ställe:

| Det som når internet | Var dess proxy anges |
| --- | --- |
| OneUptimes app och globala Runner, och workern, den kritiska workern och telemetriskrivaren i skalningsöverlägget: e-post- och sms-leverantörer, Slack, Microsoft Teams, webhooks, LLM-leverantörer och Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` och `NO_PROXY` i `config.env` |
| Sonden, för de webbplatser den övervakar | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` och `GLOBAL_PROBE_1_NO_PROXY` i `config.env` |
| Docker, när den hämtar OneUptimes avbildningar | Docker-daemonens egen proxy |

Innan den hämtar något varnar `npm start` när en proxy är angiven men Docker-daemonen inte har någon, och när ditt skal har en proxy som `config.env` inte anger.

:::steps
### Ange proxyn i config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Ett användarnamn och lösenord skrivs i URL:en, procentkodade: `http://user:p%40ss@proxy.corp.example:3128` för lösenordet `p@ss`. Ange proxyn med en adress som containrarna når. Inuti en container är `127.0.0.1` och `localhost` containern själv, inte den här servern.

OneUptimes egna tjänster nås alltid direkt. `NO_PROXY` anger de andra värdarna som ska nås direkt, åtskilda med kommatecken: ett namn, ett suffix som `.corp.example` eller ett intervall som `10.0.0.0/8`. En `config.env` från före de här raderna har dem inte: `npm run update` lägger till dem.

### Ge Docker-daemonen proxyn

På Linux öppnar du en drop-in-fil för Dockers tjänst:

```bash
sudo systemctl edit docker
```

Lägg till de här raderna och spara:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Starta om Docker. OneUptimes containrar stannar medan den startar om:

```bash
sudo systemctl restart docker
```

`docker info` visar nu proxyn som `HTTP Proxy` och `HTTPS Proxy`. På Docker Desktop anger du den i stället i Docker Desktops egna inställningar, under Resources och sedan Proxies.

### Starta OneUptime med proxyn

```bash
npm start
```

Containrarna skapas igen med proxyn. `docker compose restart` läser inte `config.env` igen.
:::

För att se vad servern använder öppnar du supportpaketet i administratörspanelen. Dess `outboundProxy` anger proxyn med värd och port, aldrig dess användarnamn eller lösenord, och listar de värdar som nås direkt vad `NO_PROXY` än säger. Se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access#bakom-en-utgående-proxy) för vilka anslutningar som använder proxyn.

## Lita på din egen certifikatutfärdare

OneUptime litar på de publika certifikatutfärdarna. En server vars certifikat din egen certifikatutfärdare har signerat avvisas tills OneUptime också litar på den utfärdaren: ett SMTP-relä, en SSO-leverantör, en webhook, en webbplats som du övervakar, eller en proxy som inspekterar TLS. En enda inställning får varje del av OneUptime att lita på den.

:::steps
### Lägg certifikaten på servern

Kopiera certifikatet för din certifikatutfärdare till mappen `certs` i OneUptime-mappen, och låt alla användare på servern läsa det:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Filen är i PEM-format: den börjar med `-----BEGIN CERTIFICATE-----`. För att lita på flera utfärdare lägger du deras certifikat efter varandra i filen. Ett certifikat i DER-format konverteras med `openssl x509 -inform der -in ca.crt -out ca.pem`. Git lämnar dina filer i mappen `certs` i fred.

### Ange filen i config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

En sökväg som inte börjar med `/` läses från OneUptime-mappen. En `config.env` från före den här inställningen har inte raden: `npm run update` lägger till den.

### Starta OneUptime med din certifikatutfärdare

```bash
npm start
```

`npm start` kontrollerar filen först. Den stannar när filen saknas eller inte innehåller något certifikat, och säger hur många certifikatutfärdare OneUptime litar på.
:::

Docker Compose monterar filen, skrivskyddad, i appen, ingressen, sonderna och den globala Runnern, och i workern, den kritiska workern och telemetriskrivaren i skalningsöverlägget. Var och en av dem litar på den utöver de publika certifikatutfärdarna: för e-post, enkel inloggning, webhooks, LLM-leverantörer, Let's Encrypt eller [din egen ACME-server](#beställ-certifikat-från-en-annan-acme-server-eller-via-dns), och varje monitor. När sonderna startar ger de den också till webbläsarna i syntetiska monitorer. Den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs) monterar den på samma sätt i sin app, ingress, sond, globala Runner och doctor: ange den i dess `.env`, räknat från mappen där `compose.quickstart.yml` ligger, till exempel `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, och kör sedan `docker compose -f compose.quickstart.yml up -d`. Den har inget `npm start` som kontrollerar filen: när filen inte finns stannar starten innan någon container ersätts.

Varje container läser filen när den startar. När du har ändrat vad filen innehåller startar du om OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` och `NODE_TLS_REJECT_UNAUTHORIZED` i `config.env` når ingen container, så de ändrar ingenting: `npm run doctor` säger det när den hittar dem. Stäng inte av certifikatkontrollerna för att nå en sådan server. Vem som helst i nätverket skulle då kunna läsa och ändra det OneUptime skickar.

`TWILIO_CA_BUNDLE`, när den är angiven, anger de enda certifikatutfärdare som OneUptimes förfrågningar till Twilio litar på: inte de publika, och inte dina. Lämna den tom, så litar de förfrågningarna på båda.

**OneUptime-hälsa** i administratörspanelen varnar 30 dagar innan en av dina certifikatutfärdare går ut, och säger när en har gått ut eller när filen inte kan läsas. Supportpaketet listar dem i `trustedCaCertificates`: namnet, utfärdaren, utgångsdatumet och fingeravtrycket för var och en, aldrig själva filen.

## Checklista för produktion

Docker Compose kör en kopia av varje tjänst på en enda server, vilket passar små team och homelabs. Gå igenom den här listan innan du förlitar dig på det.

| Område | Vad du gör |
| --- | --- |
| **Hemligheter** | Inget värde i `config.env` är fortfarande en platshållare `please-change-this-to-random-value`. Se [Generera slumpmässiga hemligheter](#generera-slumpmässiga-hemligheter), och [Byt databasens lösenord](#byt-databasens-lösenord) för en installation som startade med platshållaren i `DATABASE_PASSWORD`. Bara du kan läsa `config.env`: `npm run doctor` säger när andra användare på servern kan det, och `npm run doctor -- --fix` ändrar det. Se [Förvara hemligheter i ditt hemlighetslager](/docs/self-hosted/hardening#förvara-hemligheter-i-ditt-hemlighetslager). |
| **HTTPS** | Folk når OneUptime över HTTPS och `HTTP_PROTOCOL=https` är angivet. Se [Konfigurera HTTPS](#konfigurera-https). |
| **Registreringar** | När ditt team har konton stänger du av **Tillåt registrering** under **Inställningar > Autentisering** i Admin Dashboard. |
| **Inloggningslänkar** | Inloggningssidan erbjuder att skicka en länk via e-post som loggar in personen, och det kräver en e-postserver. Om du inte vill det stänger du av **Låt personer logga in med en länk via e-post** under **Inställningar > Autentisering** i Admin Dashboard. Se [Logga in med en länk via e-post](/docs/introduction/your-account#logga-in-med-en-länk-via-e-post). |
| **Brandvägg** | Bara portarna 80 och 443 (och SSH) är öppna mot internet. OneUptime publicerar PostgreSQLs port 5400 bara på `127.0.0.1`. Stäng varje annan port du publicerar med din molnleverantörs brandvägg: `ufw`-regler gäller inte portar som Docker publicerar. |
| **Start vid uppstart** | Docker startar vid varje uppstart, så att OneUptime kommer tillbaka efter en omstart. På en server med systemd skriver `systemctl is-enabled docker` ut `enabled`; gör den inte det kör du `sudo systemctl enable docker`. Installationsprogrammet slår på det här, och `npm start` och `npm run doctor` säger när det är avstängt. |
| **Besökarnas adresser** | Sidan **OneUptime-hälsa** i Admin Dashboard säger inte att flera personer loggar in från samma adress. Se [Besökarnas adresser](#besökarnas-adresser). |
| **Säkerhetskopior** | PostgreSQL säkerhetskopieras varje dag och kopiorna lämnar servern. Se [Säkerhetskopiera och återställ](#säkerhetskopiera-och-återställ). En återställning har övats: se [Katastrofåterställning](/docs/installation/disaster-recovery#öva-en-återställning). |
| **E-post** | En e-postserver är konfigurerad under **Inställningar > Notifieringar > E-post** i Admin Dashboard, så att OneUptime kan skicka inbjudningar och aviseringar. Se [SMTP](/docs/emails/smtp). |
| **Disk** | Det lediga utrymmet övervakas. ClickHouse växer med den telemetri du behåller (se [Dimensionering och kapacitetsplanering](/docs/installation/sizing)); varje containers logg är begränsad till 50 MB (3 roterade filer). Dockers datarot ligger på en disk med utrymme att växa: se [Lägg OneUptimes data på en egen disk](#lägg-oneuptimes-data-på-en-egen-disk). |
| **Uppdateringar** | OneUptime uppdateras minst en gång i veckan. Nya releaser kommer ofta. Se [Uppdatera OneUptime](#uppdatera-oneuptime). |
| **Bevakning utifrån** | Någon utanför OneUptime får veta när det stannar. Se [Övervaka OneUptime utifrån](#övervaka-oneuptime-utifrån). |
| **Egna mätvärden** | OneUptime skickar sina egna mätvärden, spår och loggar till något utanför sig som larmar på dem. Se [Övervaka OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Hög tillgänglighet** | Om du behöver det byter du till [Helm-diagrammet](https://artifacthub.io/packages/helm/oneuptime/oneuptime) på Kubernetes. Se [Flytta OneUptime](/docs/installation/move). |

### Byt databasens lösenord

PostgreSQL behåller lösenordet den skapades med, så om du bara ändrar `DATABASE_PASSWORD` i `config.env` stänger du ute OneUptime från dess databas. För att ge en installation som startade med platshållaren ett eget lösenord ändrar du det i PostgreSQL och i `config.env` samtidigt och startar sedan OneUptime igen:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Om du har angett `DATABASE_BACKUP_PASSWORD` och `DATABASE_RESTORE_PASSWORD`, ge dem också det nya värdet.

## Säkerhetskopiera och återställ

PostgreSQL innehåller allt du konfigurerar: monitorer, incidenter, statussidor, användare. `npm run backup` dumpar den till en fil i mappen `Backups`, och `npm start` schemalägger det varje natt. Enterprise Edition kan också säkerhetskopiera PostgreSQL och ClickHouse enligt ett schema, till lagring som du äger, från administratörspanelen: se [Säkerhetskopior](/docs/installation/backups). [Katastrofåterställning](/docs/installation/disaster-recovery) beskriver hur mycket varje sätt att säkerhetskopiera kan förlora, och hur du övar en återställning.

:::steps
### Ge säkerhetskopieringsskriptet databaslösenordet

Lämna `DATABASE_BACKUP_PASSWORD` tom i `config.env` för att automatiskt återanvända `DATABASE_PASSWORD` (eller ange ett separat lösenord om PostgreSQL körs externt).

### Kör säkerhetskopieringen

```bash
npm run backup
```

Den kör Docker direkt utan `sudo` och skriver `Backups/db-<date>T<time>Z-v<version>.backup`, namngiven efter när den startade, i UTC, och den OneUptime-version som gjorde den. Efter en lyckad säkerhetskopia tar den bort de som gjordes mer än `BACKUP_KEEP_DAYS` dagar före den (14 som standard; 0 behåller alla), och den vägrar starta när mappen har mindre utrymme än den senaste säkerhetskopians storlek plus en femtedel, i stället för att fylla disken som databasen ligger på. Säkerhetskopiera `config.env` (särskilt `ENCRYPTION_SECRET`, eller filen som `ENCRYPTION_SECRET_FILE` anger) separat. Kör den som användaren som äger `config.env`, eller som root: ingen annan kan läsa en privat `config.env`.

Varje körning berättar för OneUptime hur det gick, så att Serverkonfiguration i Admin Dashboard visar när den senaste säkerhetskopian blev klar, och säger till när en säkerhetskopia misslyckades eller den senaste är mer än en vecka gammal. En körning vars dump misslyckades säger det och avslutas med ett fel, så att ett cron-jobb märker det.

En säkerhetskopiering som misslyckas, eller ingen som gjorts på en vecka, är något att åtgärda i OneUptime-hälsa, och huvudadministratörer får veta det genom sina [Aviseringar om avbrott](/docs/emails/email-providers#få-veta-när-e-post-eller-sonderna-slutar-fungera), och en gång till när säkerhetskopieringen fungerar igen.

### Kontrollera den nattliga säkerhetskopieringen

`npm start` schemalägger `npm run backup` varje dag kl. 03:00, den här serverns tid: med en systemd-timer, `oneuptime-backup.timer`, när den körs som root, annars i `/etc/cron.d/oneuptime-backup`, annars i din crontab. Varje schemalagd körning skriver vad den gjorde till `Backups/backup.log`, och lämnar 2 GB ledigt på disken utöver sin dump (en tiondel av en disk som är mindre än 20 GB): när det finns mindre utrymme gör den ingen dump, och Serverkonfiguration säger att säkerhetskopieringen misslyckades på grund av för lite diskutrymme. Där det är en systemd-timer säger det här när den körs nästa gång:

```bash
systemctl list-timers oneuptime-backup.timer
```

I en crontab visar `crontab -l` den. För att säkerhetskopiera vid en annan tid sätter du `BACKUP_AT` i `config.env` (till exempel `BACKUP_AT=01:30`) och kör `npm start`. För att stänga av schemat sätter du `BACKUP_SCHEDULE=off` och kör `npm start`. `npm run doctor` säger när schemat saknas eller är inaktuellt, och `npm run doctor -- --fix` lägger tillbaka det. `npm start` schemalägger ingenting medan Enterprise Editions schemalagda säkerhetskopieringar är påslagna, eller medan ett eget cron-jobb kör `npm run backup`. `backup.sh` och `restore.sh` körs från sin egen mapp, så `bash /opt/oneuptime/backup.sh` fungerar från vilken mapp som helst.

### Kontrollera att en säkerhetskopia går att återställa

En säkerhetskopia som har skrivits är ännu inte en säkerhetskopia som går att återställa. För att kontrollera en kör du:

```bash
npm run backup -- --verify
```

Efter säkerhetskopieringen återställer den dumpen till en tillfällig PostgreSQL i Docker, med `pg_restore --exit-on-error`, räknar dess projekt och tar bort den tillfälliga PostgreSQL. Inget som OneUptime använder ändras. När dumpen inte går att återställa säger körningen varför och avslutas med ett fel, och dumpen behålls. Sätt `BACKUP_VERIFY=weekly` i `config.env`, så kontrollerar den nattliga säkerhetskopieringen sin dump en gång i veckan, och varje natt efter en kontroll som inte godkändes.

Kontrollen behöver ledigt diskutrymme där Docker förvarar sina data, för en andra kopia av databasen. När det inte räcker, eller Docker inte kan starta den tillfälliga PostgreSQL, körs inte kontrollen: körningen säger varför och avslutas med ett fel, och säkerhetskopian behålls. Varje kontroll berättar för OneUptime hur det gick, så Serverkonfiguration visar när en säkerhetskopia senast återställdes och hur lång tid återställningen tog. Med `BACKUP_VERIFY=weekly` och ingen godkänd kontroll på 30 dagar säger Serverkonfiguration att säkerhetskopiorna inte är bevisat återställningsbara.

### Kopiera säkerhetskopiorna från servern

En säkerhetskopia på samma disk som databasen överlever inte att den disken går förlorad.

Sätt `BACKUP_OFFSITE_DESTINATION` i `config.env`, så kopierar `npm run backup` varje säkerhetskopia den gör dit, kontrollerar att kopian har säkerhetskopians storlek och tar bort de kopior där som gjordes mer än `BACKUP_KEEP_DAYS` dagar före den, aldrig den som den just gjorde. Den kopierar med rclone, i Docker-avbildningen `rclone/rclone`, så det finns inget att installera. Lämnas den tom, som den levereras, stannar säkerhetskopiorna bara på den här servern. `BACKUP_OFFSITE_DESTINATION` är något av följande:

- `s3://my-bucket/oneuptime`: en mapp i en Amazon S3-bucket. Ange bucketens region i `BACKUP_OFFSITE_REGION` (`us-east-1` när den är tom), och en åtkomstnyckel i `BACKUP_OFFSITE_ACCESS_KEY_ID` och `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, eller ingen av dem på en server vars instansroll får använda bucketen.
- Samma sak i lagring som talar S3, till exempel MinIO, Cloudflare R2, Backblaze B2 eller Wasabi, med dess adress i `BACKUP_OFFSITE_ENDPOINT`, till exempel `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: en mapp på en server som du når över SSH. Sökvägen utgår från roten på den servern, så `sftp://backup@nas.example.com/~/oneuptime` är en mapp i hemmappen för `backup`, och `nas.example.com:2222` ansluter till port 2222. Den loggar in med den privata nyckel som `BACKUP_OFFSITE_SSH_KEY` anger, annars `~/.ssh/id_ed25519`, `id_ecdsa` eller `id_rsa`, och bara till en server vars nyckel finns i `~/.ssh/known_hosts`: anslut till den en gång med `ssh` för att lägga den där. Det är filerna för användaren som kör säkerhetskopieringen; den nattliga säkerhetskopieringen körs som användaren som körde `npm start`.
- `/mnt/nas/oneuptime`: en mapp på den här servern, till exempel en nätverksresurs som är monterad där.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

Nyckeln, eller SSH-kontot, behöver kunna skriva, läsa, lista och ta bort filer där. `npm run doctor` gör vart och ett av detta med en testfil och säger vilket som misslyckades, så att ett misstag syns före nattens säkerhetskopiering. Nycklarna och lösenfrasen visas aldrig och skrivs aldrig till `Backups/backup.log`. ClickHouse-exporten som `--with-clickhouse` skriver, beskriven nedan, kopieras med sin dump: var och en av dess filer kontrolleras att vara lika stor där som här, och den tas bort där tillsammans med dumpen. En inbyggd ClickHouse-säkerhetskopia till `File(...)` kopieras inte: den stannar i volymen `oneuptime_clickhouse`, på den här servern. För att ha den utanför servern också, skriv den till `S3(...)`, eller använd `--with-clickhouse`.

När en kopiering misslyckas stannar säkerhetskopian i mappen `Backups`, körningen säger varför och avslutas med ett fel, och Serverkonfiguration visar säkerhetskopieringen som misslyckad: den säger att den senaste säkerhetskopian inte kopierades från servern. Annars säger Serverkonfiguration om den senaste säkerhetskopian kopierades från servern, eller bara finns på den här servern. En ClickHouse-export som inte kopieras hel är också en misslyckad kopiering, och det som kopierades av den tas bort där. När ClickHouse-delen är en inbyggd säkerhetskopia till `File(...)` säger Serverkonfiguration att säkerhetskopian kopierades från servern, utom dess ClickHouse-del.

För att också kopiera `config.env`, med den `ENCRYPTION_SECRET` som en återställning behöver, sätter du `BACKUP_OFFSITE_INCLUDE_CONFIG=true` och en lång lösenfras i `BACKUP_OFFSITE_PASSPHRASE`. Bredvid varje säkerhetskopia kopieras `config.env` krypterad med den lösenfrasen, som `config-<date>T<time>Z-v<version>.env.enc`. För att läsa den, med OpenSSL 1.1.1 eller senare, som frågar efter lösenfrasen:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Förvara lösenfrasen någon annanstans än på den här servern, till exempel i en lösenordshanterare: utan den kan kopian av `config.env` inte läsas.
:::

Bara servern själv når PostgreSQL: den svarar på port 5400 på `127.0.0.1`. För att säkerhetskopiera den från en annan maskin öppnar du en SSH-tunnel från den maskinen och ansluter sedan till dess egen port 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publicera PostgreSQL på en adress i ett privat nätverk
Om ett verktyg i ditt privata nätverk måste nå PostgreSQL utan tunnel, publicera den även på serverns adress i det nätverket, på en egen port. Skapa `docker-compose.override.yml` bredvid `docker-compose.yml`; `npm start` och `npm run update` läser den:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Använd serverns egen privata adress i stället för `10.0.0.5`, aldrig en offentlig, och ge först PostgreSQL ett eget lösenord (se [Byt databasens lösenord](#byt-databasens-lösenord)). Kör sedan `npm start`, så svarar PostgreSQL även på port 5401 på den adressen.
:::

ClickHouse håller din telemetri i Docker-volymen `oneuptime_clickhouse`. Så här säkerhetskopierar du ClickHouse tillsammans med PostgreSQL:

- **Små instanser**: ange `--with-clickhouse` (`npm run backup -- --with-clickhouse`, eller sätt `BACKUP_CLICKHOUSE=true` i `config.env`) för att exportera varje ClickHouse-tabell till `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Stora telemetrivolymer (inbyggd `BACKUP DATABASE`)**: sätt `CLICKHOUSE_BACKUP_DESTINATION` i `config.env` till platsen där ClickHouse skriver säkerhetskopian, och kör `npm run backup -- --clickhouse-native-backup` (eller sätt `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` håller den i volymen `oneuptime_clickhouse`, utan något att ställa in; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` håller den utanför servern. ClickHouse skriver den komprimerad, utan att skicka rader genom skriptet.

`--with-clickhouse` sparar varje tabell som innehåller rader en gång, inte tabellerna och vyerna ovanpå dem, som OneUptime skapar på nytt själv. Raderna skrivs okomprimerade, och en körning nekas när mappen inte har plats för dem. Inget av sätten sparar Säkerhetshändelsers adress- och användarvalv, som bara minns vem en adress eller en användare var i 30 dagar.

I målet för en inbyggd säkerhetskopia blir `{BACKUP}` dumpens namn, så att varje säkerhetskopia får en egen plats: ClickHouse skriver inte över någon säkerhetskopia, och ett mål med `{DAY}` misslyckas en månad senare, när den dagens säkerhetskopia redan finns där. En `File(...)`-säkerhetskopia behöver utrymme på ClickHouses disk, och en körning avvisas när det finns för lite; den tas bort tillsammans med sin dump. En i S3 ligger kvar tills bucketens egna livscykelregler tar bort den. Nycklarna står aldrig på en kommandorad eller i det som säkerhetskopieringen skriver ut.

När ClickHouse-delen av en körning misslyckas avslutas körningen med ett fel, och Serverkonfiguration visar säkerhetskopieringen som misslyckad: den säger att PostgreSQL säkerhetskopierades men att ClickHouse-säkerhetskopieringen misslyckades.

För att återställa ClickHouse tillsammans med PostgreSQL kör du `npm run restore -- --with-clickhouse`. Den återställer exporten till en ny ClickHouse-databas och sätter den först därefter i stället för OneUptimes, som den behåller som `oneuptime_old_<time>`, utan dess materialiserade vyer. Om ett steg misslyckas förblir ClickHouse-databasen som den var. När du är nöjd med de återställda data tar du bort den gamla med kommandot som återställningen skriver ut i slutet.

För att i stället återställa en inbyggd säkerhetskopia kör du `npm run restore -- --clickhouse-native-restore`: den återställs på samma sätt. Säkerhetskopieringen skriver var den hamnade, utan sina nycklar, bredvid dumpen i `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, så en i S3 återställs med nycklarna i `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` återställer den också när säkerhetskopian saknar export. För att återställa en från en annan plats anger du den: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

För att återställa PostgreSQL låter du PostgreSQL köra och sätter `DATABASE_RESTORE_*` i `config.env` (lämnar du `DATABASE_RESTORE_PASSWORD` tom återanvänds `DATABASE_PASSWORD`). Kör sedan `npm run restore` (eller `bash restore.sh`): den återställer den senaste säkerhetskopian i mappen `Backups`, och innan den frågar visar den när säkerhetskopian gjordes, hur gammal den är, dess storlek och versionen som gjorde den, och listar de fem senaste. För att återställa en annan anger du den: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, eller sätt `DATABASE_RESTORE_FILENAME` till dess namn. Säkerhetskopior som en äldre version namngav `db-<day of the month>.backup` återställs på samma sätt. Innan den frågar kontrollerar den också att `ENCRYPTION_SECRET` är nyckeln som säkerhetskopian krypterades med, och stannar när den inte är det: sätt `ENCRYPTION_SECRET` till värdet den hade på installationen som gjorde säkerhetskopian och kör den sedan igen. En säkerhetskopia som gjordes medan `ENCRYPTION_SECRET` roterades behöver båda nycklarna från den rotationen, så som installationen som gjorde den hade dem: den nya som `ENCRYPTION_SECRET` och den som den ersatte som `ENCRYPTION_SECRET_PREVIOUS`.

Återställningen stoppar själv OneUptime och startar det igen i slutet, så låt det köra. Innan den ändrar något sparar den databasen som den är till `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` hoppar över det). Den återställer säkerhetskopian till en ny databas, uppdaterar den till den installerade OneUptime-versionen och sätter den först därefter i stället för OneUptimes databas, som den behåller som `oneuptimedb_old_<time>`. Om ett steg misslyckas säger den vilket, och OneUptimes databas förblir som den var. När du är nöjd med de återställda data tar du bort den gamla databasen med kommandot som återställningen skriver ut i slutet.

En säkerhetskopia kan återställas på den OneUptime-version som gjorde den, eller en nyare. För att gå tillbaka till en äldre version med en säkerhetskopia som den gjorde kör du `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: den checkar ut den versionen och lägger säkerhetskopian i databasens ställe innan den startar den, som [Gå tillbaka på Docker Compose](/docs/installation/upgrading#gå-tillbaka-på-docker-compose) beskriver. `npm run rollback` går tillbaka så långt som till 14.0.94: för en äldre version checkar du ut dess tagg och sätter `APP_TAG` till den, som det avsnittet säger, och återställer sedan en säkerhetskopia som den versionen gjorde. Med en egen PostgreSQL (`DATABASE_RESTORE_HOST`) behöver dess användare rätt att skapa databaser (`ALTER USER <user> CREATEDB;`), och måste äga OneUptimes databas eller vara superanvändare.

> [!CAUTION]
> `restore.sh` ersätter hela databasen med säkerhetskopian: det som ändrats sedan säkerhetskopian gjordes försvinner från OneUptime. Den frågar innan den börjar; kontrollera säkerhetskopian och databasnamnet som den visar.

## Kör bara det du behöver

Många servrar kör OneUptime för ett enda jobb, till exempel att övervaka webbplatser och publicera en statussida. En huvudadministratör kan stänga av de produkter som ingen använder, för alla projekt på servern på en gång, under **Inställningar > Produkter** i Admin Dashboard.

- **Förinställningar** sätter alla brytare med ett klick: **Övervakning och statussidor** behåller Monitorer, Incidenter, Jour, Statussidor och Schemalagt underhåll; **Incidenthantering** lägger till Larm, SLOs, Arbetsflöden och Runbooks; **Allt** behåller alla produkter. **Välj produkter en i taget** slår om en enskild produkt. Användare, Team och Projektinställningar är alltid på.
- En produkt som är avstängd försvinner från menyn **Produkter** i varje projekt, från Hem och från Sök, och **Projektinställningar > Produkter** visar den som avstängd. En länk till en av dess sidor säger att produkten är avstängd på den här servern och vem som kan slå på den.
- API:t, arbetsflöden och apparna för Slack, Microsoft Teams, Mattermost och Matrix vägrar att skapa, ändra eller ta bort produktens poster, och Fråga AI utelämnar den. Läsning fungerar fortfarande, eftersom produkter som förblir på visar andras poster: en incident nämner sina monitorer.
- OneUptime AI startar inget arbete på produkten: ingen undersökning, inget utkast till efteranalys, ingen åtgärd, ingen kodfix och ingen insikt. Medan Runbooks är avstängt körs en runbook fortfarande enligt sitt eget schema, sin webhook och sina regler, och inget annat startar en: varken en person, automatisk åtgärd, OneUptime AI, en säkerhetsplaybook eller ett arbetsflöde.
- Ingenting tas bort, och det som redan körs fortsätter att köras: monitorer fortsätter att kontrollera, publicerade statussidor förblir uppe och telemetri fortsätter att komma in, om du inte också stoppar inläsningen. En produkt som slås på igen kommer tillbaka som den var.

För att ange produkterna som kod sätter du `SERVER_PRODUCTS` i `config.env` (Helm: `products.onThisServer`) till `everything`, `monitoring-and-status-pages`, `incident-response` eller de produkter som ska förbli på, efter nyckel, till exempel `monitors,incidents,on-call,status-pages`. Det är ett startvärde: så snart en administratör sparar **Inställningar > Produkter** gäller det som hen sparade.

### Profilen Övervakning och statussidor

För en server som bara övervakar webbplatser och API:er och publicerar statussidor sätter du dessa i `config.env` och kör sedan `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Inställning | Vad den gör |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Varje projekt erbjuder Monitorer, Incidenter, Jour, Statussidor och Schemalagt underhåll. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime behåller inga av de loggar, mätvärden, traces eller profiler som skickas till det. SNMP-traps som sonderna vidarebefordrar behålls inte heller som loggar, men skapar fortfarande incidenter och larm genom de monitorer som bevakar dem. Loggar, Mätvärden, Spår, Prestandaprofiler och Undantag visas som avstängda. |
| `GLOBAL_RUNNER_REPLICAS=0` | Tjänsten `global-runner` startar inte. Bara runbooks och OneUptime AI:s kodkorrigeringar använder den. |
| `MQTT_INGEST_ENABLED=false` | MQTT-lyssnarna som IoT-enheter skickar till stängs av. |

Sex tjänster körs fortfarande: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` och `clickhouse`. ClickHouse blir kvar, eftersom monitorer sparar sina resultat och loggar i den. På Kubernetes sätter du `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` och `globalRunner.enabled: false` i dina Helm-values.

**Vad den behöver.** Uppmätt på version 18.3.0 med Docker Compose, varje tjänst begränsad till samma 4 CPU-kärnor, som på en server med 4 kärnor. Minne är det som `docker stats` rapporterar, medelvärdet av fem mätningar med 30 sekunders mellanrum:

| Tjänst | I vila | Med 100 monitorer |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Totalt | 1 964 MiB | 2 006 MiB |

I vila är 10 minuter efter att OneUptime är redo, utan monitorer. Med 100 monitorer är 30 minuter efter att 100 Website-monitorer som kontrollerar varje minut och en offentlig statussida som visar dem har lagts till. Medan OneUptime startar använder tjänsterna mer i en minut eller två: upp till 3 639 MiB tillsammans. I vila använde ingen av dem mer än en tiondel av en CPU-kärna.

Efter de 30 minuterna tog PostgreSQL:s data 189 MiB och ClickHouse:s 322 MiB, nästan allt ClickHouse:s egna loggar: monitorernas kontroller tog under 2 MiB.

Den här profilen körs alltså på en server med 4 CPU-kärnor och 6 GB minne, med utrymme för systemet, Docker och en uppdatering. nginx i `ingress` startar en worker per kärna, så på en server med fler kärnor använder den mer: omkring 655 MiB med 32 kärnor.

En sond kontrollerar med sina standardinställningar upp till 50 monitorer samtidigt: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) med 10 monitorer var (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Den ber om fler så snart den har plats och är därför inte begränsad till 50 monitorer i minuten: mätt med 252 webbplats-, API- och portmonitorer som kontrolleras varje minut kontrollerade den var och en av dem varje minut. Mätningen ovan behöll dessa standardinställningar: sonden kontrollerade var och en av de 100 monitorerna varje minut. En sond som hamnar efter säger det i OneUptime-hälsa i Administratörspanelen: höj någon av de två inställningarna i `config.env` så att den kontrollerar fler samtidigt.

## Minnesgränser

På en server där Docker har mindre än 16 GB minne ger `npm start` ClickHouse, Valkey och `probe-1` var sin minnesgräns och skriver den i `config.env`. OneUptimes egna tjänster kör inte längre Node.js och har ingen gräns att sätta: `npm start` håller i stället undan en andel av minnet åt var och en, lika mycket som dess Node.js-heap hade. Ett intensivt ögonblick får då en tjänst att arbeta inom sin egen gräns, i stället för att hela servern får slut på minne. Med PostgreSQL:s delade buffertar och de undanhållna andelarna blir gränserna tillsammans ungefär fyra femtedelar av minnet, och `npm start` visar vad den har satt.

| Inställning | Vad den begränsar | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` och `browser-runner`, var för sig: sonden och webbläsarna i dess syntetiska körningar | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` är 2048 MB på varje server där den sätts: plats i `browser-runner` för en syntetisk körning på upp till 1,5 GiB, så `probe-1` gör sina syntetiska körningar en i taget, vilket loggen för `browser-runner` säger när den startar. Den räknas inte in i de fyra femtedelarna, eftersom en körnings webbläsare, oftast 600 till 900 MiB, bara tar sitt minne medan körningen pågår. Så länge `config.env` sätter `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` eller `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` ger `npm start` inte `probe-1` någon gräns, och säger det vid varje start: en `config.env` från version 18.3.0 eller tidigare sätter dem till `4` och `1610612736`, fyra körningar samtidigt på upp till 1,5 GiB var, vilket inte ryms i 2048 MB. Töm båda för att få gränsen satt.

`npm start` fyller i en inställning som är tom eller saknas, och behåller ett värde som du har satt: en inställning som du tömmer dimensioneras igen vid nästa start. Med 16 GB eller mer sätter den ingen, och varje tjänst behåller sin egen standard. Den sätter inte heller någon med låg-RAM-överlägget, som själv begränsar varje container. En installation från före de här inställningarna har `VALKEY_MAX_MEMORY=2gb` i `config.env`, som `npm start` behåller: när den säger att gränserna tillsammans tar för mycket av minnet tömmer du den inställningen.

`npm start` skriver också det minne som den dimensionerade gränserna för i `config.env`, som `ONEUPTIME_MEMORY_SIZED_FOR`. När Dockers minne ändras med mer än 5 %, som när du ändrar serverns storlek, dimensionerar den om varje gräns som fortfarande har det värde den skrev. Med 16 GB eller mer, och utan skalningsöverlägget, tömmer den dem, så att varje tjänst tar sin egen standard igen. Den skriver ut varje gräns som den ändrade. En gräns som du har ändrat förblir som du satte den; när den är mindre än hälften av vad `npm start` skulle ge den säger `npm start` det vid varje start.

ClickHouse avvisar en fråga som skulle ta mer än dess gräns, och en full Valkey avvisar skrivningar, som avsändarna av telemetri försöker igen. En `config.env` från före 19.0.0 kan fortfarande innehålla de Node.js-heapar som `npm start` skrev, som `APP_NODE_MAX_HEAP_MB`: `npm start` tömmer var och en som fortfarande har värdet den skrev, eftersom inget läser dem längre, och servern nämner en som du har satt själv.

Med skalningsöverlägget dimensionerar `npm start` gränserna på varje server, även med 16 GB eller mer, och håller undan en andel åt varje replik av överläggets tjänster `worker`, `critical-worker` och `telemetry-writer`. Dess Valkey tar `SCALE_VALKEY_MAX_MEMORY`, 4 GB när den är tom, i stället för `VALKEY_MAX_MEMORY`, och PostgreSQL 1 GB delade buffertar. Överlägget startar den Valkey-tjänsten bara när `COMPOSE_PROFILES` anger en profil, vilken som helst: med bara överlägget räknar `npm start` inte med någon och lämnar de 4 GB åt ClickHouse. Därför är tjänsternas andelar mindre, och ClickHouse tar det som är kvar av 85 % av minnet. Ingen tjänst får mer än 8096 MB undanhållet.

| Inställning | Vad den begränsar | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | Resten av 85 % | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` och `browser-runner`, var för sig: sonden och webbläsarna i dess syntetiska körningar | 1/8 | 2048 MB |

På en server med 16 GB, med varje skikt på sina två repliker, uppgår gränserna till 85 % av minnet. `probe-1` kör en syntetisk kontroll i taget på en server med 16 GB, två samtidigt med 32 GB och fyra med 64 GB. När `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` eller `TELEMETRY_WRITER_REPLICAS` kör fler repliker och tar gränserna över nio tiondelar av minnet nämner `npm start` inställningen du ska sänka. Tar du bort överlägget på en server med 16 GB eller mer tömmer `npm start` gränserna den skrev.

## Profiler för låg RAM och skalning

Två Compose-överläggsfiler följer med `docker-compose.yml` för att anpassa OneUptime till begränsade värdar eller flerkärniga servrar utan att ändra grundfilen.

### Låg-RAM-överlägg (servrar med 4–8 GB)

Lägg till `docker-compose.low-ram.yml` för att begränsa containerminne, finjustera PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), begränsa Valkey (`VALKEY_MAX_MEMORY=256mb`) och ClickHouse-markcacher (`64 MiB` / `32 MiB`), stänga av telemetriinmatning och hoppa över `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

Överlägget begränsar `ingress` till 512 MiB och nginx i den till två workers i stället för en per kärna, så den behöver inte mer minne på en server med fler kärnor. För ett annat antal anger du `NGINX_WORKER_PROCESSES` i `config.env` och kör kommandot ovan igen: varje worker tar omkring 7 MiB, och med fyra använde `ingress` 359 MiB på version 18.3.0.

`npm start`, `npm run update` och de andra npm-skripten lägger till överlägget medan `config.env` anger det, med en `docker-compose.override.yml` efter det när du har en. `SERVER_PRODUCTS=monitoring-and-status-pages` ger varje projekt de produkter som överlägget är dimensionerat för: övervakning, statussidor, incidenter och jour. Intag av telemetri förblir avstängt med överlägget, vad `SERVER_PRODUCTS` än säger.

Där Docker har mindre än 8 GB frågar installationsprogrammet om den här profilen ska köras, och det gör även `npm start` i en terminal: svaret hamnar i `config.env`, och `ONEUPTIME_COMPOSE_OVERLAY=none` behåller ett nej, så att ingen av dem frågar igen. För att köra hela stacken sätter du `ONEUPTIME_COMPOSE_OVERLAY=none` och `SERVER_PRODUCTS` till de produkter du vill ha, och kör sedan `npm start`. En `config.env` som anger överlägget i `COMPOSE_FILE`, som den här guiden tidigare sa, fortsätter att fungera.

### Skalningsöverlägg och valfria profiler (servrar med 16+ GB)

Lägg till `docker-compose.scale.yml` för att höja minnesgränserna för PostgreSQL, ClickHouse och Valkey och valfritt isolera dedikerade `worker`-, `critical-worker`-, `telemetry-writer`- och `pgbouncer`-skikt med Docker Compose-profiler:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Lägg de här raderna i `config.env`, behåll bara de profiler du använder och deras inställningar från tabellen nedan, och kör sedan `npm start`. `npm start` och `npm run update` kör Compose med `config.env`, så båda behåller överlägget och dess profiler. `COMPOSE_PROFILES` listar varje profil du använder: med den medföljande ClamAV `COMPOSE_PROFILES=clamav,worker`. De behåller också en `docker-compose.override.yml`: Compose läser den själv bara medan `COMPOSE_FILE` inte är satt, så de lägger till den efter filerna som `COMPOSE_FILE` anger.

| Profil | Vad den lägger till | Motsvarande inställningar i `config.env` |
| --- | --- | --- |
| `worker` | Arbetare som kör bakgrundsjobben i stället för `app` (`WORKER_REPLICAS`, standard `2`). | Sätt `DISABLE_QUEUE_WORKERS=true` så att `app` bara sköter API/UI/inmatning. |
| `critical-worker` | Arbetare som ensamma tar jourlarm och eskaleringar, sondernas resultat, telemetrimonitorernas utvärderingar och nya incidenters uppföljningar, så att en flod av telemetri inte kan sakta ner dem (`CRITICAL_WORKER_REPLICAS`, standard `2`). | Sätt `WORKER_QUEUES=-critical` så att `app` och `worker` lämnar de köerna åt dem. |
| `telemetry-writer` | ClickHouse fan-in-skrivarskikt med fast storlek (`TELEMETRY_WRITER_REPLICAS`, standard `2`). | Sätt `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-transaktionsanslutningspool på intern port `6432`. | Sätt `DATABASE_HOST=pgbouncer` och `DATABASE_PORT=6432`. |

`npm start` stannar innan den startar något medan `config.env` lämnar arbete åt ett skikt som inte skulle köras, och säger vad du ska lägga till: `DISABLE_QUEUE_WORKERS=true` utan någon `worker`-tjänst skulle lämna köerna åt ingen, så att inga aviseringar skickas och inga schemalagda jobb körs, och `WORKER_QUEUES=-critical` utan någon `critical-worker`-tjänst skulle lämna larmandet åt ingen. När ett skikt körs på en annan server, till exempel arbetare som hämtar sina jobb från den här serverns PostgreSQL, anger du det i `config.env`, som i `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker`-containrarna startar bara köarbetarna (`APP_ROLE=worker`), och `telemetry-writer`-containrarna bara telemetri-endpoints (`APP_ROLE=telemetry-writer`): ingen av dem betjänar API:et, gränssnittet eller dokumentationen, eller lyssnar efter OTLP över gRPC eller MQTT. Ska en av dem också starta API:et, gränssnittet och dokumentationen anger du `WORKER_APP_ROLE=all` eller `TELEMETRY_WRITER_APP_ROLE=all` i `config.env`. `critical-worker`-containrarna startar bara de kritiska köernas arbetare (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), vad `WORKER_QUEUES` i `config.env` än ger de andra.

Med överlägget dimensionerar `npm start` minnesgränserna efter servern och håller undan en andel av minnet åt varje `worker`, `critical-worker` och `telemetry-writer`, som avsnittet om minnesgränser ovan beskriver.

Du kan också finjustera datalagrens gränser direkt i `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` och Valkeys minne: med det här överlägget är det `SCALE_VALKEY_MAX_MEMORY` (`4gb` när den är tom), inte `VALKEY_MAX_MEMORY`.

Med profilen `pgbouncer` ser PostgreSQL bara de anslutningar som PgBouncers pool öppnar: högst `PGBOUNCER_DEFAULT_POOL_SIZE` (200 som standard), begränsat av `PGBOUNCER_MAX_DB_CONNECTIONS`. När alla används väntar satser i PgBouncer och avvisas efter `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 sekunder). **Hälsa > Kapacitet** läser PgBouncers pool: när en sats har väntat en sekund i den, eller satser väntar vid två avläsningar med en sekunds mellanrum, är **PostgreSQL-anslutningar** nära sin gräns och huvudadministratörerna får ett e-postmeddelande. En pool som är full utan att något väntar är frisk. Höj `PGBOUNCER_DEFAULT_POOL_SIZE` i `config.env`, inom `PGBOUNCER_MAX_DB_CONNECTIONS` (450 som standard) och `POSTGRES_MAX_CONNECTIONS` (500 som standard), och höj även dem när den behöver mer, och kör `npm start`. Eller ge PostgreSQL mer CPU, så att varje sats håller sin anslutning kortare tid. Utöver poolens anslutningar har PostgreSQL en för varje server som kör bakgrundsjobb: på den får servern veta om nya jobb.

För att behålla överlägget och dess profiler genom `npm start` och `npm run update` anger du dem i `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, och `COMPOSE_PROFILES` med de profiler du kör, till exempel `worker,pgbouncer`. `config.example.env` listar varje inställning som överlägget läser.

För att ta reda på om en server behöver överlägget öppnar du **Admin Dashboard → OneUptime-hälsa → Kapacitet**. **Kapacitetsplan** säger om något på servern är knappt: en gräns är nästan nådd, eller telemetri avvisas. När något är det skriver den ut de `config.env`-rader som kör skikten i profilen `medium`, sammanslagna med de filer och profiler som `config.env` redan anger, och sedan `npm start`.

## Lägg OneUptimes data på en egen disk

PostgreSQL, ClickHouse, Valkey och ClamAV förvarar sina data i Docker-volymer, under Dockers datarot: `/var/lib/docker` om du inte har flyttat den. På de flesta molnservrar ligger den på den lilla systemdisken, även när en större disk är ansluten för data, så OneUptime fyller systemdisken och lämnar den större tom. `npm start` varnar när Dockers datarot ligger på en disk under 100 GB medan en större är monterad, och `npm start` och `npm run doctor` varnar när mindre än en femtedel av dess disk är ledig. För att se var Docker förvarar sina data, och hur mycket utrymme den disken har:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

De här stegen flyttar Dockers datarot, och OneUptimes data med den, till en disk som är monterad på `/data`: sätt din disks monteringspunkt i dess ställe. OneUptime är nere från det första steget tills det startar igen, och kopieringen tar längre tid ju mer data det finns. Om Docker använder containerds avbildningslager stannar avbildningarna i `/var/lib/containerd`, på systemdisken: OneUptimes data flyttas ändå. På en ny server finns det inget att kopiera: innan den första `npm start` sätter du `data-root` som det tredje steget säger, och kör sedan `sudo systemctl restart docker`.

:::steps
### Stoppa OneUptime och Docker

I mappen `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Kopiera Dockers data till disken

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` behåller varje fils ägare och behörigheter: installera den först om servern saknar den. Den gamla dataroten finns kvar, med ett nytt namn, tills OneUptime körs från den nya.

### Peka Docker mot den

Sätt `data-root` i `/etc/docker/daemon.json`. Om filen inte finns skapar du den med det här:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Om den finns lägger du till raden `data-root` innanför dess klammerparenteser, med ett kommatecken mellan den och raden före den.

### Starta Docker och OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Det andra kommandot skriver ut `/data/docker`. Om Docker eller OneUptime inte startar ställer du tillbaka allt som det var: kör `sudo systemctl stop docker docker.socket`, ta bort raden `data-root` ur `/etc/docker/daemon.json`, kör `sudo mv /var/lib/docker.old /var/lib/docker` och `sudo systemctl start docker`, och sedan `npm start`.

### Ta bort den gamla kopian

När OneUptime visar dina monitorer, incidenter och din telemetri som tidigare:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Utöka disken

När disken som Docker förvarar sina data på blir full kan en molnserver utöka den på plats medan OneUptime körs. Förstora disken i din leverantörs konsol och utöka sedan dess partition och dess filsystem på servern. För att se vilka de är:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

För ett ext4-filsystem på partition 1 av `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

För XFS utökar du i stället filsystemet med `sudo xfs_growfs` och dess monteringspunkt, till exempel `sudo xfs_growfs /`. En disk utan partitioner behöver bara få sitt filsystem utökat. Med LVM utökar du partitionen, och sedan den fysiska volymen och den logiska volymen med dess filsystem, till exempel `sudo pvresize /dev/sda2` och `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` ingår i paketet `cloud-guest-utils` (`cloud-utils-growpart` på RHEL-baserade system).

## Sköt den dagliga driften

`./oneuptime`, i mappen där OneUptime är installerad, kör de vardagliga åtgärderna för en Docker Compose-installation. Var och en påverkar bara den här installationens Compose-projekt: inget kommando stoppar eller tar bort containrar, avbildningar eller volymer som hör till något annat på servern.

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

`logs`, `ps`, `stop` och `restart` behöver bara Docker, så de fungerar på en server utan Node.js eller npm. De andra kommandona kör samma skript som `npm start`, `npm run update` och de övriga, med Node.js och utan npm, utom `upgrade`, som behöver npm precis som `npm run upgrade`. npm-skripten fungerar fortfarande. Ge `npm run logs` tjänsten efter `--`, som i `npm run logs -- app`: npm varnar för att `--services=app` kommer att sluta fungera. När `./oneuptime doctor` kör doctor namnger dess åtgärder `./oneuptime`-kommandon.

### Ändra adressen, HTTPS eller produkterna

Installationsprogrammet frågar efter adressen som folk öppnar OneUptime på, hur de ansluter över HTTPS och vilka produkter den kör, men bara på en ny server. `./oneuptime configure` ställer samma frågor på en installation som du redan har. Varje fråga visar det aktuella värdet från `config.env`, som du behåller genom att trycka på Enter. Den ändrar bara de inställningar som du ändrade, och startar sedan OneUptime med dem. Docker Compose skapar bara om de containrar vars inställningar ändrades.

```bash
./oneuptime configure
```

För att ge svaren utan att få frågorna, som i ett skript:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` tar `http`, `letsencrypt` eller `proxy` (din egen omvända proxy). `--products` tar `everything`, `monitoring-and-status-pages` eller `incident-response`. Lägg till `--no-restart` för att ändra `config.env` utan att starta OneUptime.

För att läsa eller ändra en enskild inställning, och sedan starta OneUptime med den:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` säger vilka tjänster som läser inställningen, och som `./oneuptime start` skapar om med den. Den avvisar ett namn som ingen del av OneUptime läser, och namnger den inställning som du förmodligen menade.

### Starta OneUptime när servern startar

```bash
./oneuptime enable-boot
```

Det gör att systemd startar Docker när servern startar. Docker startar sedan OneUptimes containrar igen.

## Uppdatera OneUptime

Säkerhetskopiera först och kör sedan:

```bash
git checkout release
npm run update
```

`npm run update` lägger till nya inställningar från `config.example.env` i din `config.env` (dina egna värden finns kvar), hämtar de nya imagerna och startar den nya versionen. Precis som `npm start` avslutas det med **OneUptime is up!**

De nya inställningarna hamnar i slutet av `config.env`, under en rad som namnger versionen, var och en med kommentaren från `config.example.env` som förklarar den, och `npm run update` skriver ut deras namn. En inställning som ingen version läser längre stannar där den är: `npm run update` namnger den, så att du kan ta bort dess rad.

Versionen som körs är i drift medan den nya startar. Först körs den nya versionens databasmigreringar i en egen container. De flesta tar några sekunder. En som bygger ett index på en stor tabell, eller väntar på ett lås, kan ta många minuter. Låt den bli klar: stoppar du den rullas migreringen tillbaka, och nästa `npm start` kör den igen. Sedan startar den nya appen bredvid den gamla och tar över när den är redo. Under tiden svarar OneUptime inte i ungefär två sekunder, medan Docker byter ut `ingress`. Om den nya appen inte blir redo är den gamla fortfarande i drift, och `npm run update` stannar och säger varför, med de sista raderna i dess logg.

Docker ger den gamla appen en minut att stoppa. Appen använder den för att göra klart de bakgrundsjobb den kör och för att spara de data den håller. Ett jobb som fortfarande körs mot slutet av den minuten stoppas, och kön startar det igen efter några minuter.

Den andra appen behöver 512 MB ledigt minne i ungefär en minut. Finns det mindre säger `npm start` det, den gamla appen stoppas först och OneUptime svarar inte förrän den nya är redo. Migreringarna körs då när den nya appen startar, och Docker ger den 20 minuter. Om de tar längre tid stannar `npm run update` med `dependency failed to start`, och `npm run doctor` namnger migreringen som fortfarande körs. När den är klar kör du `npm start` för att starta resten.

Innan den hämtar kontrollerar `npm run update` att disken där Docker förvarar sina avbildningar har plats för de nya: ungefär lika mycket som OneUptime-avbildningarna som körs nu tar, och 2 GB för databaserna därutöver. Med mindre stannar den innan den ändrar något och säger hur mycket som behöver frigöras; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` uppdaterar ändå. När den nya versionen är igång tar den bort de tidigare versionernas avbildningar som ingen container använder, så att de inte fyller disken uppdatering efter uppdatering. Den tar bara bort OneUptimes avbildningar som inte längre har någon tagg och dem som den här installationen körde, aldrig en avbildning som en container använder, och aldrig en volym. En avbildning med en tagg blir kvar så länge en annan installation på servern fortfarande kan behöva den, som en stoppad staging-kopia: den namnges, med det `docker image rm` som tar bort den när inget längre behöver den. För att behålla dem kör du `npm run update -- --keep-old-images` eller sätter `ONEUPTIME_KEEP_OLD_IMAGES=true` i `config.env`. `npm run cleanup` tar bort dem när du kör den.

`npm run update` kontrollerar också vad hämtningen behöver innan den ändrar något, som `npm start` gör: den varnar när den här servern går via en proxy och Docker-daemonen inte har någon, och stannar vid en `IMAGE_REGISTRY` som Docker Compose avvisar. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` hoppar över de här kontrollerna. När hämtningen misslyckas säger Docker varför, och `npm run update` säger var det lämnar dig: versionen som kördes körs fortfarande, och den här mappens filer och `config.env` hör nu till den nya versionen. När Docker kan hämta kör du `npm run update` igen.

Innan den ändrar något frågar `npm run update` om den ska köra `npm run backup`. Med Enterprise Editions säkerhetskopior konfigurerade och schemalagda säkerhetskopior påslagna låter den i stället appen som körs säkerhetskopiera PostgreSQL, när den nya versionen har databasmigreringar att köra, och väntar på den säkerhetskopian: när den misslyckas stoppar uppdateringen med dess fel och ändrar ingenting. Med `npm run backup` schemalagt varje natt och ingen vid terminalen som kan svara, som i ett cron-jobb, kör den `npm run backup` först, om inte den nya versionen saknar migreringar att köra. `ONEUPTIME_SKIP_BACKUP=true npm run update` tar ingen säkerhetskopia alls, och `SKIP_PRE_UPGRADE_BACKUP=true npm run update` ingen av Enterprise Editions.

`npm run upgrade` gör allt detta, och mer: den stannar innan den ändrar något när `npm run doctor` hittar något att åtgärda, och säger efteråt vad som tillkom och vad som upphörde. Se [Uppgradera med ett kommando](/docs/installation/upgrading#uppgradera-med-ett-kommando).

Att byta till en ny huvudversion (från 13 till 14, till exempel) kan kräva mer: läs [Uppgradera OneUptime](/docs/installation/upgrading) innan du börjar.

`APP_TAG=release` i `config.env` hämtar alltid den senaste releasen av Community Edition. För att stanna på en version sätter du `APP_TAG` till dess nummer, till exempel `14.0.22`. För Enterprise Edition är taggarna `enterprise-release` och `enterprise-14.0.22`.

För att i stället följa den stabila kanalen sätter du `APP_TAG=stable` (`enterprise-stable` för Enterprise Edition) och kör `npm run update`: den här mappen följer då grenen `stable`, som innehåller den senaste versionen som har funnits ute i en vecka utan någon korrigeringsversion. [Versionskanaler](/docs/installation/upgrading#versionskanaler) berättar mer.

För att flytta till en viss version och stanna på den kör du `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: den checkar ut versionens filer och sätter `APP_TAG` till den, så att versionens avbildningar körs med dess egna filer. `npm run update` stannar innan den ändrar något när uppdateringen skulle hoppa över en huvudversion, och skriver ut det här kommandot för varje huvudversion i tur och ordning.

På en server utan internetåtkomst tar `npm run update` versionen från ett paket som `air-gap.sh` sparade på en maskin som når GitHub och Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` kontrollerar det, läser in dess avbildningar och flyttar filerna till det, utan någon `docker compose pull`. När `npm run update` inte kan nå GitHub och inte har något paket säger den det och ändrar ingenting. `IMAGE_REGISTRY` i `config.env` hämtar varje avbildning från ditt eget register i stället för från Docker Hub. Se [Docker Compose utan internetåtkomst](/docs/installation/air-gapped#docker-compose).

En inställning som fortfarande har en standard som en senare version medvetet ändrade är inget värde som du har valt: `npm run update` sätter den nya standarden, eller säger vad som ändrades där den nya standarden ändrar vad OneUptime gör, som [Inställningar vars standard ändrades](/docs/installation/upgrading#inställningar-vars-standard-ändrades) listar. `ONEUPTIME_KEEP_OLD_DEFAULTS` i `config.env` behåller de inställningar som den namnger.

Innan den säkerhetskopierar något eller hämtar en avbildning listar `npm run update` de inkompatibla ändringarna mellan versionen som körs och den som den flyttar till, med den titel som varje versions versionsanteckningar ger dem, och i en terminal frågar den om den ska fortsätta, som [Inkompatibla ändringar mellan versioner](/docs/installation/upgrading#inkompatibla-ändringar-mellan-versioner) beskriver.

### Flytta PostgreSQL till en nyare huvudversion

En ny installation kör PostgreSQL 17: `npm start` sätter `POSTGRES_VERSION=17` i `config.env` innan PostgreSQL startar första gången. En installation vars `config.env` saknar `POSTGRES_VERSION`, som varje installation som gjordes före den, kör PostgreSQL 15, som når slutet av sin livslängd den 11 november 2027: OneUptime-hälsa varnar från sex månader före den dagen. PostgreSQL startar inte på data som en annan huvudversion skapade, så en ny avbildning räcker inte: data flyttas med en dump och en återställning, vilket `npm run upgrade-postgres` gör. Säkerhetskopiera först och kör den sedan i mappen `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Den stoppar OneUptime, dumpar databasen med PostgreSQL 15 till mappen för säkerhetskopior, startar PostgreSQL 17 på en ny volym, `oneuptime_postgres-17`, återställer dumpen till den och räknar raderna i varje tabell på båda sidor. När de stämmer överens sätter den `POSTGRES_VERSION=17` och `POSTGRES_VOLUME=postgres-17` i `config.env` och startar OneUptime på PostgreSQL 17. När ett steg misslyckas tar den bort den nya volymen och startar OneUptime igen på PostgreSQL 15 och volymen `oneuptime_postgres`, som innehåller dina data som tidigare.

- OneUptime är nere medan den körs, så länge som dumpen och återställningen tar.
- Disken behöver plats för dumpen och för en andra kopia av databasen.
- På en server som inte når Docker Hub läser du först in avbildningen `postgres:17` med `docker load`.
- Med en egen PostgreSQL (`DATABASE_HOST`) ändrar den ingenting: uppgradera din som dess leverantör beskriver.
- Den fristående snabbstarten har ingen `npm run upgrade-postgres`: `compose.quickstart.yml` kör PostgreSQL 15.

Volymen `oneuptime_postgres` och dumpen finns kvar. När OneUptime fungerar på PostgreSQL 17 tar du bort volymen med `docker volume rm oneuptime_postgres`. Efter flytten stannar en återgång till en version från före `POSTGRES_VERSION`, med `npm run rollback` eller `ONEUPTIME_UPDATE_TO`, utan att något har ändrats: den versionen skulle starta PostgreSQL 15 på den gamla volymen, utan det som har skrivits sedan dess.

## Avinstallera OneUptime

Stoppa OneUptime och ta bort dess containrar och nätverk:

```bash
npm run down
```

Dina data finns kvar i volymerna `oneuptime_postgres` och `oneuptime_clickhouse`, och mappen `oneuptime` behåller `config.env` och dina säkerhetskopior. För att ta bort även data:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Ta sedan bort mappen `oneuptime`.

> [!CAUTION]
> `--volumes` tar bort varje monitor, incident, användare och all telemetri för gott. Säkerhetskopiera först om du kan komma att behöva något av det.

Efter `npm run upgrade-postgres` ligger PostgreSQL:s data i volymen `oneuptime_postgres-17`, och `oneuptime_postgres` behåller data från före flytten tills du tar bort den.

## Driva den fristående snabbstarten

De här stegen gäller den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs). Kör dem i mappen som innehåller `compose.quickstart.yml`. Stoppa den med `docker compose -f compose.quickstart.yml down`: dess data stannar i dess volymer, om du inte lägger till `--volumes`, som raderar dem för gott.

### Uppdatera snabbstarten

Säkerhetskopiera först. Ladda sedan ner båda filerna igen till samma mapp, där din `.env` blir kvar, hämta de nya avbildningarna och starta dem:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Ladda ner filen varje gång: den innehåller varje versions inställningar och deras standardvärden, som de nya avbildningarna behöver. Läs [Uppgradera OneUptime](/docs/installation/upgrading) innan du går till en ny huvudversion.

Den nya filen tar också med varje ändrad standard för varje inställning som din `.env` utelämnar, utan de varningar som `npm run update` ger först: [Inställningar vars standard ändrades](/docs/installation/upgrading#inställningar-vars-standard-ändrades) listar dem. Om din `.env` pekar snabbstarten mot din egen PostgreSQL över TLS kontrollerar OneUptime databasens certifikat från versionen efter 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` är `true`), och ansluter inte när certifikatet inte godkänns. Innan du uppdaterar lägger du den CA som signerade det i `DATABASE_SSL_CA` i `.env`, om inte en offentlig CA gjorde det, eller sätter `DATABASE_SSL_REJECT_UNAUTHORIZED=false` där för att ansluta utan att kontrollera det, som förut.

Den nya versionens databasmigreringar körs när appen startar: `up -d` väntar upp till 20 minuter på dem, och startar `ingress`, `probe-1` och `global-runner` när appen är redo. Om den stannar med `dependency failed to start` medan `docker compose -f compose.quickstart.yml logs app` fortfarande säger `Still applying` låter du migreringen bli klar och kör sedan `docker compose -f compose.quickstart.yml up -d` igen.

Till och med 18.7 körde snabbstarten en Valkey, som höll jobb i kö och de godkännanden i arbetsflöden som ingen hade svarat på än. Den nya versionen behöver ingen. När du uppdaterar därifrån tar den själv över det som den gamla Valkey fortfarande håller, och `up -d` låter den containern köra vidare för det. Ta bort containern en timme senare:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Vill du ändå köra en Valkey med snabbstarten sätter du `COMPOSE_PROFILES=ha` och `VALKEY_HOST=valkey` i `.env`, eller `COMPOSE_PROFILES=clamav,ha` om du även kör ClamAV. Den sparar ingenting på disk, så när den startar om börjar räknarna för hastighetsgränserna om. Sätt även `VALKEY_APPEND_ONLY=yes` där för att behålla dem i dess volym `valkey`. Den medföljande ClamAV startar bara när `.env` har `COMPOSE_PROFILES=clamav`, och OneUptime skannar uppladdningar med den när `CLAMAV_HOST=clamav` också står där.

Den nya filen monterar också mappen `certs` bredvid den i ingressen, och filen som `TRUSTED_CA_CERTIFICATES_FILE` anger i appen, ingressen, sonden, den globala Runnern och doctor, som den fullständiga installationen gör: ditt eget certifikat och din egen certifikatutfärdare fungerar från `.env`. Docker skapar mappen `certs`, tom, när den inte finns. Om din `.env` redan sätter `TRUSTED_CA_CERTIFICATES_FILE`, som inte nådde någon container förut, lägger du filen på plats innan du uppdaterar: så länge den inte finns stannar `up -d` med Dockers `bind source path does not exist` innan någon container ersätts.

### Säkerhetskopiera snabbstarten

PostgreSQL innehåller allt du konfigurerar. Snabbstarten förvarar nycklarna till den i sina volymer `server-secrets` och `agent-secrets`: `ENCRYPTION_SECRET`, som krypterar lösenorden som OneUptime lagrar, till exempel din SMTP-servers, databaslösenordet och sondens nyckel. Säkerhetskopiera databasen och nycklarna tillsammans, med din `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Den som har `oneuptime-secrets.tar` kan läsa det som dumpen innehåller: förvara båda utanför servern, där bara du kan läsa dem. Telemetrin i ClickHouse finns inte i dem. Säkerhetskopiera varje dag, till exempel med cron, och bekräfta sedan **Den här servern säkerhetskopieras** under Serverkonfiguration i administratörspanelen.

### Återställ snabbstarten

Återställ till en snabbstart som aldrig har startats: i en mapp på en annan server, eller i en mapp med ett annat namn på den här, eftersom Docker Compose namnger volymerna efter mappen. Lägg de två filerna där som i [Fristående snabbstart](#fristående-snabbstart-ingen-kloning-ingen-nodejs), tillsammans med din `.env`, `oneuptime.dump` och `oneuptime-secrets.tar`, och kör sedan:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Nycklarna läggs tillbaka innan PostgreSQL skapas, så att den skapas med det gamla databaslösenordet, och OneUptime kan läsa det som den gamla servern krypterade, ditt SMTP-lösenord inräknat. En säkerhetskopia kan återställas på den OneUptime-version som gjorde den, eller en nyare. För att återställa till en snabbstart som har startats tar du först bort dess data med `docker compose -f compose.quickstart.yml down --volumes`.

## Kontrollera din installation

När något inte fungerar kör du doctor i mappen `oneuptime`:

```bash
npm run doctor
```

Den listar vad som är fel, det allvarligaste först, varje rad med den exakta lösningen, och slutar med **Everything looks right.** eller antalet saker att åtgärda. Den kontrollerar varje container och visar de sista raderna i loggen för dem som inte körs, `config.env`, att `HOST` når den här servern och att en proxy framför den skickar vidare värdnamnet och `X-Forwarded-Proto`, certifikatet när `PROVISION_SSL` är på, och ledigt diskutrymme. Den frågar också OneUptime vad det ser av sig självt: PostgreSQL, ClickHouse och Valkey, migreringarna, köerna, telemetri som det tog emot och sedan förlorade och de tider det inte tog emot något det senaste dygnet, telemetri som det avvisar nu för att dess buffert på disken eller Valkeys minne nästan är full, om klockorna i PostgreSQL, ClickHouse och Valkey stämmer med dess egen, versionen och serverns konfigurationssteg, som e-post och sonder. En av OneUptimes kontroller som inte kunde köras räknas aldrig som godkänd: en vars egen läsning misslyckades, till exempel en fråga som fick slut på tid, markeras med ! och varför, och så länge någon inte kunde köras slutar doctor med hur många av serverns kontroller som inte hittade något och hur många som inte kunde köras, aldrig med **Everything looks right.** Var och en av de kontrollerna får några sekunder, så att OneUptime svarar inom de 10 som doctor väntar: en databas som tar emot anslutningar men inte svarar i tid markeras med ✗ som för långsam, och en kontroll som fick slut på tid markeras med ! som en som inte kunde köras. När OneUptime inte svarar doctor alls, som när en databas hänger sig, markeras även det med ✗, med kommandot som visar appens logg. Rader markerade med • är bra att veta men inget fel, och räknas inte: vilka produkter som är avstängda på den här servern, och var det valdes, och de kontroller som inte kunde köras eftersom en databas de behöver inte svarar. Ett namn i `SERVER_PRODUCTS` som OneUptime inte känner till markeras med ! som värt en titt. `npm start` slutar med samma kontroller och nämner bara det som behöver uppmärksamhet. Doctor varnar också när Docker inte startar vid uppstart, så att OneUptime inte skulle komma tillbaka efter en omstart, och markerar med • en server där den inte kan avgöra det.

När en start misslyckas, för att Docker Compose inte kunde starta en container eller OneUptime inte svarade i tid, kör `npm start` doctor innan den stannar: det sista på skärmen är vad som är fel, med lösningen. Den slutar ändå med ett fel, så att ett skript som kör `npm start` också stannar. `npm run update` slutar med `npm start`, så detsamma gäller en uppdatering.

När OneUptime inte är redo frågar doctor appen vad den ser av sig själv inifrån dess container, så att svaret inte beror på ingressen. När appen inte körs kontrollerar den i stället varje databas från databasens egen container: om PostgreSQL accepterar `DATABASE_PASSWORD` i `config.env`, och om inte varför, om Valkey svarar och hur full den är, och om ClickHouse svarar.

Ledigt diskutrymme kontrolleras där Docker förvarar sina avbildningar och, inifrån containern för varje databas, på disken som dess volym ligger på, så att en volym på en annan disk och Docker Desktops virtuella maskin också kontrolleras. När en disk är nästan full är lösningen `npm run cleanup`, som tar bort avbildningarna från tidigare OneUptime-versioner som ingen container använder, och aldrig en volym.

En tjänst som körs nu kan ha stannat och startat igen under natten. När en container har startats om de senaste 24 timmarna säger doctor hur många gånger, när den senast startade och hur dess senaste körning slutade, med raderna den skrev ut minuten innan. När den stoppades för att minnet tog slut namnger den inställningen i `config.env` som dimensionerar dess minne. En tjänst som använder mer än 90 % av containerns minnesgräns är också värd en titt, innan den stoppas.

OneUptimes egna tjänster – appen, sonderna, runnern och ingressen – ska alla köra samma version. När de inte gör det, till exempel en sond som har blivit kvar på avbildningen från före `npm run pull`, eller en `docker-compose.override.yml` som ger en tjänst en egen avbildning, listar doctor avbildningen, versionen och avbildnings-ID:t som var och en kör, och säger om `npm start` rättar till dem. Den säger det också när Docker Compose skulle starta en av dem på en annan avbildning än den kör: en som har hämtats sedan den startade, eller en annan `APP_TAG` i `config.env`.

För att också se de senaste felen från varje tjänst, var och en med tjänstens namn:

```bash
npm run doctor -- --logs
```

Den visar felen från den senaste timmen, vart och ett med sin tid. För att läsa längre bakåt lägger du till hur långt, till exempel `--since 6h` eller `--since 2d`, eller ett datum, till exempel `--since 2026-12-01`. Ett felmeddelande i OneUptime som ger en referens namnger kommandot som hittar den, med referensen ifylld. Det skriver ut varje rad som namnger referensen, med raderna som dess tjänst loggade strax före och efter, från de senaste 24 timmarna om inte `--since` säger något annat:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

För att låta doctor göra de åtgärder som den säkert kan göra kör du den med `--fix`:

```bash
npm run doctor -- --fix
```

Först rättar den `config.env` som `npm start` skulle göra: en nyckel eller ett datalagerlösenord som fortfarande har platshållaren från `config.example.env` får ett eget slumpmässigt värde. Den behåller den gamla filen som `config.env.bak-<date>-<time>` och skriver den nya hel eller inte alls, så att en full disk aldrig lämnar den halvskriven. Efter sina kontroller namnger den varje annan åtgärd som den kan göra, med dess kommando, och gör den bara när du svarar ja:

- starta en tjänst som har stannat, eller som saknar container;
- skapa om de tjänster som använder ett värde som den ändrade i `config.env`;
- peka de medföljande sonderna mot ingressen, när de anropar en port som den inte är publicerad på;
- när en disk är nästan full, ta bort avbildningarna från tidigare OneUptime-versioner som ingen container använder.

I ett skript gör `npm run doctor -- --fix --yes` alla utan att fråga. `--fix` ändrar aldrig `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` eller `SERVER_PRODUCTS`, tar aldrig bort en volym eller några data, kör, hoppar över eller ångrar aldrig en migrering, flyttar aldrig OneUptime till en äldre version och byter aldrig till eller från låg-RAM-profilen. För dem säger den vad du ska göra.

Den avslutas med `1` när något som är markerat med ✗ behöver åtgärdas, så att ett skript kan köra den. Administratörspanelen visar vad OneUptime ser av sig självt högst upp på **OneUptime-hälsa**, och på Kubernetes skriver `HelmChart/Public/diagnose.sh` ut det och kontrollerar sedan adressen som folk öppnar och dess certifikat. Varje rad som OneUptime skriver till sina loggar börjar med tiden då den skrevs, i UTC, och dess nivå. En rad som skrevs medan en förfrågan besvarades bär också den förfrågans referens, den som ett felmeddelande visar för personen vars förfrågan misslyckades: sök efter den i loggarna för att hitta varje rad för den förfrågan.

### Läs den från ett skript

För ett skript, en schemalagd kontroll eller ett supportärende skriver doctor ut sin körning som ett enda JSON-dokument, och avslutas med samma kod som den avslutas med utan det:

```bash
npm run --silent doctor -- --json
```

`--silent` håller npm:s egna första rader utanför utdata. Dokumentet följer `Scripts/Install/DoctorReport.schema.json` i mappen `oneuptime`:

| Fält | Vad det innehåller |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` för `diagnose.sh` på Kubernetes, eller `quickstart-doctor` för den fristående snabbstartens doctor. |
| `version` | Versionen som OneUptime sa att det kör, eller `null` när det inte svarade. |
| `checkedAt` | När doctor kördes, i UTC. |
| `target` | Vad den kontrollerade: `kind` (`docker-compose`, `docker-compose-quickstart` eller `kubernetes`), med mappen och `HOST`, eller kontexten, namnrymden, releasen och värden. |
| `findings` | Varje fynd: dess `id`, dess `level` (`fix`, `warn`, `note` eller `ok`), dess `source` (`server` för det som OneUptime hittade hos sig självt, `host` för doctors egna kontroller), dess `component`, dess `title`, dess `fix` (eller `null`) och dess `details`. |
| `skipped` | Varje kontroll som inte kunde köras, med varför: dess `id`, `source`, `component`, `title` och `fix`. |
| `summary` | Raden som doctor slutar med. |
| `exitCode` | `0`, `1` eller `2`: koden som den avslutas med. |

Varje fynds `id`, till exempel `disk-low` eller `setup-email`, förblir detsamma från version till version, vad dess ord än säger, så matcha på det, aldrig på `title`. OneUptimes egna fynd behåller det id som OneUptime ger dem. Så länge `schemaVersion` är `1` kan fält och id:n läggas till, och inget byter namn eller tas bort.

För ett cron-jobb som bara ska skicka e-post när något är fel:

```bash
npm run --silent doctor -- --quiet
```

Den skriver inte ut något när allt är bra, och annars det som behöver uppmärksamhet, det allvarligaste först, vart och ett med sin lösning. `--fix` körs inte med `--json` eller `--quiet`, eftersom den frågar före varje åtgärd, och inte heller `--bundle`, vars arkiv innehåller rapporten som de inte skriver ut. På Kubernetes gör `diagnose.sh --json` och `diagnose.sh --quiet` detsamma, och på den fristående snabbstarten gör dess doctor det, med `-T` så att Docker Compose inte ger den någon terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Övervaka OneUptime utifrån

OneUptime meddelar sina huvudadministratörer när dess e-post, dess sonder eller dess databaser slutar fungera, men det meddelar dem inifrån. När servern stannar, eller PostgreSQL, Valkey eller bakgrundsarbetarna gör det, kan inget därinne säga till någon. Övervaka det därför också från något annat ställe: från OneUptime Cloud, från en andra OneUptime eller från valfri drifttidstjänst.

### Skicka ett heartbeat

Ett heartbeat är en förfrågan som OneUptime skickar varje minut medan det mår bra: PostgreSQL, ClickHouse och Valkey svarar, och en server tar dess bakgrundsjobb. När något av dem stannar gör förfrågningarna det också, och den som bevakar dem får veta det.

1. I OneUptime Cloud eller en annan OneUptime [skapar du en monitor för inkommande förfrågningar](/docs/monitor/incoming-request-monitor#skapa-en-monitor-för-inkommande-förfrågningar) som går offline när ingen förfrågan kommer in, som i [Larma när pingarna slutar](/docs/monitor/incoming-request-monitor#markera-som-offline-om-inget-heartbeat-kommit-på-10-minuter-ett-dödmansgrepp). Kopiera dess heartbeat-URL.
2. Lägg URL:en i `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Kör `npm start`.

På den fristående snabbstarten lägger du samma rad i filen `.env` bredvid `compose.quickstart.yml`, och kör `docker compose -f compose.quickstart.yml up -d` igen.

Varje förfrågan är en POST av den OneUptime-version som servern kör, och inget annat. Överst på **OneUptime-hälsa** i administratörspanelen står när den senaste skickades och vad URL:en svarade. Med `SELF_HEARTBEAT_URL` tom skickar OneUptime inga.

När monitorns projekt [kräver en hemlighet vid varje begäran](/docs/monitor/incoming-request-monitor#kräv-en-hemlighet-vid-varje-begäran), eller en annan tjänst vill ha en bearer-token, anger du även den hemligheten:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Varje begäran har den då med som `Authorization: Bearer`, och ingen annan adress får den. Utan en hemlighet, eller med en felaktig, svarar ett sådant projekt `401`, och **OneUptime-hälsa** säger det.

### Kontrollera dess adress

`https://<HOST>/status/health` svarar `200` så länge inget på **OneUptime-hälsa** behöver åtgärdas, och `503` så länge något behöver det, eller så länge OneUptime inte kan avgöra det. Den kräver ingen inloggning, så den säger inte mer än `ok`, `degraded` eller `unknown`. Rikta en HTTP-monitor mot den. För att bevaka en del i taget:

| Adress | Svarar `200` så länge |
| --- | --- |
| `/status/health` | Inget på **OneUptime-hälsa** behöver åtgärdas. |
| `/status/ready` | Appen är redo och når PostgreSQL. |
| `/status/database` | PostgreSQL svarar. |
| `/status/global-cache` | Valkey svarar, eller OneUptime körs utan. |
| `/status/analytics-database` | ClickHouse svarar. |

En adress svarar bara medan servern gör det: när hela servern är nere är det bara heartbeatets tystnad som säger det. Använd båda.

OneUptimes bakgrundsjobb kontrollerar vad det ser av sig självt var 5:e minut och behåller det de hittar i 90 dagar. **OneUptime-hälsa** visar den senaste kontrollen, med sedan när varje problem har funnits och vad som försvann de senaste 24 timmarna, och dess sida Historik visar de senaste 30 dagarna: när varje problem började, när det försvann, och varje dags andel kontroller som inte hittade något att åtgärda. Historiken visar också vad som ändrades på servern: varje `app`- eller `worker`-process som startade, med versionen den kör, varje versionsbyte, varje migreringskörning och varje gång serverinställningarna sparades, med namnen på inställningarna och vem som sparade dem, aldrig deras värden. Ett problem som började inom 2 timmar efter ett versionsbyte, en inställningsändring eller en migreringskörning visas tillsammans med den. Om den senaste kontrollen är mer än 15 minuter gammal säger båda sidorna det: kontrollera att tjänsten `app`, eller skalningsöverläggets tjänst `worker`, körs. Kontrollera igen på sidan, `npm run doctor` och `diagnose.sh` kontrollerar alltid direkt.

När appen startar väntar den på PostgreSQL tills den svarar, i stället för att starta om. ClickHouse och, där den använder en, Valkey har några sekunder på sig att svara. Sedan startar den utan dem: monitorer, incidenter och jourutlarmningar fortsätter, och `/status/ready` och **OneUptime-hälsa** säger vilken som saknas. Varje gång den försöker igen säger dess logg vilken den väntar på, varför och vad du ska kontrollera. Doctor visar samma orsak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Åtgärda det som raden nämner och kör sedan `npm start`. För att i stället låta appen stanna efter en viss tid sätter du `DATASTORE_BOOT_WAIT_TIMEOUT_MS` i `config.env` till den tiden i millisekunder.

Ett fel som appens kod inte hanterar (en panic) avslutar den begäran eller det jobb där det inträffade, och appen fortsätter att köra: begäran besvaras med ett fel, och jobbet försöks igen som alla jobb som misslyckas. Bara när felet avslutar en del som appen inte klarar sig utan, till exempel den som hämtar jobben i kön, gör appen klart det den hinner på upp till 10 sekunder och avslutas med kod 1, och Docker startar den igen. Dess logg har en rad med `panicked at` som säger var i koden felet inträffade. `npm run doctor -- --logs` visar den.

## Felsökning

Börja med `npm run doctor`: den nämner de flesta av problemen nedan, med lösningen.

När du ber om hjälp, i ett GitHub-ärende eller på [oneuptime.com/support](https://oneuptime.com/support), bifogar du det enda arkiv som `npm run doctor -- --bundle` skriver i mappen `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Det innehåller vad doctor säger, `docker compose ps`, varje containers tillstånd från `docker inspect`, de sista 1 000 raderna i varje tjänsts logg, `config.env` med varje hemlighets värde ersatt med `[redacted]`, och versionerna av OneUptime, Docker och avbildningarna; när OneUptime svarar även dess eget supportpaket och kontroller. Det skrivs även när OneUptime är nere, bara du kan läsa det, och det skickas ingenstans: du bifogar det själv. Loggarna kan ändå namnge dina användare och vad de övervakar, så läs det innan du delar det.

:::details npm start stannar innan den startar OneUptime
`npm start` kontrollerar först servern och stannar vid allt som skulle hindra OneUptime från att fungera: Docker eller Compose-tillägget saknas, Docker körs inte eller är utom räckhåll för din användare, ett annat program håller en port, eller `HOST` är en adress som ingen webbläsare kan öppna. Varje rad markerad med ✗ säger vad du ska ändra. Ändra det och kör sedan `npm start` igen. Har en kontroll fel om din server startar du utan kontrollerna:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker säger "permission denied" när du kör npm start
Din användare når inte Docker-daemonen. Lägg till den i gruppen `docker` och logga sedan ut och in igen:

```bash
sudo usermod -aG docker $USER
```
:::

:::details Ingressen kan inte starta eftersom port 80 eller 443 används
Ett annat program på servern, ofta en webbserver, håller porten. `npm start` kontrollerar portarna innan den startar något, och nämner containern som håller en av dem när Docker kör den. Stoppa programmet, eller flytta ingressen till andra portar och sätt programmet framför OneUptime enligt [Använd din egen omvända proxy](#använd-din-egen-omvända-proxy).
:::

:::details npm start avslutas med "Maximum retries reached"
`npm start` kör doctor när den slutar på det här sättet, och skriver ut vad den hittar under meddelandet: tjänsten som inte är redo, de sista raderna i dess logg och lösningen. För att köra den igen, i mappen `oneuptime`:

```bash
npm run doctor
```

Kontrollen som avslutar `npm start` gav upp innan OneUptime svarade. Den första starten kan ta längre tid än kontrollen väntar, medan avbildningarna laddas ned och databaserna skapas. Det kan även en uppgradering, medan databasmigreringarna körs: appens logg säger vilken som körs, var 30:e sekund medan en körs länge, och om den väntar på ett lås. Låt den bli klar, eftersom en omstart av OneUptime rullar tillbaka migreringen som pågår och nästa start kör den igen. Se vad som körs och läs loggarna:

```bash
npm run ps
npm run logs
```

När varje container körs kör du kontrollen igen med `npm run status-check`. Den kontrollerar ingressen där `ONEUPTIME_HTTP_PORT` publicerar den, med adress och port, som `127.0.0.1:8080`, och med värdnamnet `localhost`, som en webbläsare på servern skulle göra. Med `PROVISION_SSL=true` kontrollerar den också `HOST` över HTTPS, där `STATUS_PAGE_HTTPS_PORT` publicerar ingressen.
:::

:::details Webbläsaren visar "OneUptime är inte konfigurerat för den här adressen"
Du öppnade OneUptime på en annan adress än dess `HOST`, till exempel serverns IP-adress medan `HOST` fortfarande är `localhost`. Sidan visar `HOST`-raden för adressen du öppnade, med en knapp som kopierar den: Lägg in raden i `config.env` och kör sedan `npm start`. Öppnade du adressen i `HOST` och sidan säger att din proxy inte skickade vidare den, ställ in proxyn så att den skickar vidare värdnamnet som webbläsaren bad om: Caddy gör det som standard, Nginx med `proxy_set_header Host $host;` och Apache med `ProxyPreserveHost On`.
:::

:::details Vissa sidor läses in, men liveuppdateringar eller uppladdningar misslyckas
Öppna OneUptime på adressen i `HOST`. Ingressen dirigerar begäranden efter värdnamn: bara `HOST` och `localhost` når hela applikationen, och alla andra namn, som serverns IP-adress, behandlas som en statussidas domän. Sätt `HOST` till det namn folk använder och kör sedan `npm start`.
:::

:::details Registrering eller inloggning misslyckas med "Page not found"
Registreringssidan läses in, men registreringen misslyckas med `Page not found - /identity/signup` och inloggningen med `Page not found - /identity/login`. Begäran nådde OneUptime under ett annat värdnamn än `HOST`, så ingressen dirigerade den som en statussidas egen domän, där OneUptimes egen registrering och inloggning inte finns. Kontrollera båda:

- `HOST` är adressen folk öppnar, med porten om de använder en, som `oneuptime.example.com:8080`. Kör `npm start` när du har ändrat den.
- En proxy framför OneUptime skickar vidare värdnamnet som webbläsaren bad om. Caddy gör det som standard, Nginx med `proxy_set_header Host $host;` som i [Använd din egen omvända proxy](#använd-din-egen-omvända-proxy), och Apache med `ProxyPreserveHost On`.
:::

:::details Webbläsaren varnar för certifikatet efter att du har satt PROVISION_SSL
Tills Let's Encrypt utfärdar certifikatet levererar ingressen ett tillfälligt självsignerat certifikat. Om varningen ligger kvar i mer än några minuter kontrollerar du att:

- `HOST` är ett domännamn, inte en IP-adress och inte `localhost`.
- Domänens DNS-post pekar mot den här servern.
- Port 80 kan nås från internet, så att Let's Encrypt kan validera domänen.

När en beställning misslyckas loggar appen ett fel som börjar med `CoreSSL:EnsurePrimaryHostCertificate`, följt på samma rad av Let's Encrypts egen orsak och vad du ska göra:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Den medföljande sonden visar Frånkopplad efter att du har flyttat ingressens port
Admin Dashboard listar sonden under **Inställningar > Delat med alla projekt > Globala sonder**. Den når OneUptime på `GLOBAL_PROBE_1_ONEUPTIME_URL`, som är `http://localhost` (port 80) som standard. `npm start` flyttar den till ingressens port så länge den pekar på `localhost`. Har du satt den till en annan adress, eller startat OneUptime med Docker CLI, sätter du den till ingressens nya port, till exempel `http://localhost:8080`, och startar om OneUptime.
:::

:::details OneUptime-hälsa säger att PostgreSQL-frågor väntar på ett lås
**OneUptime-hälsa** räknar frågorna som har väntat mer än 30 sekunder på ett lås, och namnger sessionen som håller det: dess process-ID, applikation, användare, adress och tillstånd, till exempel `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Fem sådana väntningar är något att åtgärda, och en som har väntat mer än 5 minuter är värd en titt. En väntan på ett av OneUptimes egna rådgivande lås räknas aldrig: en replik väntar på ett medan en annan kör migreringarna, och skrivningar som hålls inom ett projekts gränser turas om med avsikt.

Den vanliga orsaken är en session som har lämnats i en transaktion, till exempel en `psql` som har lämnats öppen efter `BEGIN`. Avsluta den med process-ID:t som fyndet namnger. Dess öppna transaktion rullas tillbaka:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Avsluta aldrig en session som kör en migrering: fyndet säger när sessionen som håller låset kör en av OneUptimes, och frågorna fortsätter när den är klar.
:::

:::details OneUptime-hälsa säger att en PostgreSQL-transaktion har varit öppen i flera timmar
OneUptimes egna sessioner kan inte hålla en transaktion öppen länge. En annan klient till dess databas kan det: en `psql` som har lämnats öppen efter `BEGIN`, en lång `pg_dump`, ett rapportverktyg, en förberedd transaktion som ingen har committat, eller en replikeringsslot vars standby eller konsument har hamnat efter. Vacuum kan inte ta bort en rad som en sådan transaktion fortfarande kan se, så tabellerna och deras index växer och frågorna blir långsammare.

**OneUptime-hälsa** namnger det som har hållit en transaktion öppen i mer än en timme: sessionen, med dess process-ID, applikation, användare, adress och tillstånd; den förberedda transaktionen, med dess gid; eller replikeringsslotten. Efter 6 timmar, eller när den håller tillbaka vacuum med mer än 100 miljoner transaktions-ID:n, är det något att åtgärda. En säkerhetskopiering eller en återställning, som `pg_dump` i `npm run backup`, anges som en sådan: låt den bli klar om den inte har fastnat. Avsluta aldrig en session som kör en OneUptime-migrering.

Avsluta en session med process-ID:t som fyndet namnger. Dess öppna transaktion rullas tillbaka:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime-hälsa namnger också en tabell med mer än en miljon döda rader, över en femtedel av dess levande rader, som vacuum inte har rensat på ett dygn. När inget längre håller tillbaka vacuum kör du vacuum på tabellen som fyndet namnger:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Om det händer igen kontrollerar du att autovacuum är på, för PostgreSQL och för den tabellen.
:::

:::details OneUptime-hälsa säger att PostgreSQL, ClickHouse eller Valkey inte svarar
**OneUptime-hälsa** säger varför, med felets första rad: anslutningen nekades, värdnamnet går inte att slå upp, TLS misslyckades, autentiseringen misslyckades, databasen finns inte, datalagret har alla klienter det tillåter, det startar fortfarande, eller det kan inte skriva till sin disk. Lösningen namnger inställningarna i `config.env` som ska ändras, till exempel `DATABASE_PASSWORD` för ett felaktigt PostgreSQL-lösenord, och sedan `npm start`. Ett lösenord eller en anslutningssträng i felet visas aldrig.

PostgreSQL kan svara medan OneUptimes frågor misslyckas: varje anslutning i OneUptimes egen pool hålls, av långsamma eller blockerade frågor, så varje fråga väntar på en och misslyckas. OneUptime-hälsa öppnar då en egen anslutning, utanför poolen, och säger att poolen är full medan PostgreSQL svarar. Dess låsväntningar och långa transaktioner i PostgreSQL namnger sessionerna som står i vägen: avsluta dem först. En pool som var full när kontrollen började och när den slutade, med frågor som väntar, är värd en titt även medan dess frågor fortfarande går igenom.

Varje containers pool rymmer `DATABASE_MAX_OPEN_CONNECTIONS` anslutningar, 50 som standard. Om OneUptime behöver fler höjer du den i `config.env` inom PostgreSQL:s `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 som standard), med plats för varje containers pool, och kör sedan `npm start`.
:::

:::details PostgreSQL:s disk håller på att bli full
Den medföljande PostgreSQL förvarar sina data i volymen `postgres`, på serverns egen disk, som ClickHouse-diskkontrollen redan bevakar. När PostgreSQL har en egen disk sätter du `POSTGRES_VOLUME_SIZE_BYTES` i `config.env` till dess storlek (`500G`, `500Gi` eller byte) och kör `npm start`: **OneUptime-hälsa** säger då hur full den är, med varje databas och WAL inräknade, värd en titt från 80 % använt och något att åtgärda från 90 %, och **Hälsa > Kapacitet** skickar också e-post till huvudadministratörerna. Sätt den igen när du utökar disken.

En replikeringsslot som inget använder – en standby som har tagits bort, ett verktyg för säkerhetskopiering eller change data capture som har stannat – behåller varje WAL-segment sedan den senast användes. OneUptime-hälsa namnger en som behåller mer än 1 GB, med kommandot som tar bort den. Ta bara bort den när inget längre behöver den:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

När PostgreSQL avvisar en skrivning för att dess disk är full säger OneUptime-hälsa det i 10 minuter efter den senaste, oavsett om storleken är satt eller inte, och när PostgreSQL inte längre svarar säger den att dess disk stoppade den.
:::

:::details Du behöver en tjänsts DEBUG-rader
Öppna **OneUptime-hälsa > Diagnostikloggar** i administratörspanelen och höj loggnivån för en tjänst: appen, workern (med de kritiska workrarna), telemetriskrivaren, de globala sonderna eller den globala Runnern. Välj en nivå och hur länge: 15 minuter, 1 timme eller 4 timmar. Inget startas om, så det du felsöker förblir som det är. Appen, workern och telemetriskrivaren loggar på den nivån inom 10 sekunder; de medföljande sonderna och den globala Runnern gör det från sin nästa incheckning, inom en minut. Var och en går tillbaka till `LOG_LEVEL` av sig själv när tiden är ute, eller när du väljer **Tillbaka till LOG_LEVEL nu**. **Hälsologg** registrerar vem som höjde vilken nivå, och när den gick tillbaka. DEBUG-rader kan innehålla känsliga data, så höj bara nivån så länge du behöver den.

För att hålla en tjänst på en egen nivå sätter du dess variabel i `config.env` och kör `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` eller `GLOBAL_RUNNER_LOG_LEVEL`, och med `docker-compose.scale.yml` även `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` och `TELEMETRY_WRITER_LOG_LEVEL`. Tomma följer de `LOG_LEVEL`.
:::

:::details Ett felmeddelande ger en referens
Referensen, till exempel `1a2b3c4d`, är början på id:t för förfrågan som misslyckades, och OneUptimes svar på den förfrågan namnger hela id:t i sin header `X-Request-Id`. Både ingressen och appen skriver id:t på sina rader för förfrågan: ingressen i slutet av sin åtkomstrad, som `req=` följt av id:t, och appen efter tiden och nivån på varje rad den skriver medan den svarar, som `[ref 1a2b3c4d]`. Om en förfrågan som misslyckades skriver appen också en rad som säger vilken förfrågan det var och vad som gick fel, så en sökning efter referensen i båda loggarna visar vad som misslyckades och varför:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Med `LOG_FORMAT=json` har var och en av appens rader referensen i fältet `reference`, och hela id:t i `requestId`.

En proxy framför OneUptime kan skicka ett eget id i `X-Request-Id`, så att dess loggar namnger samma förfrågan. OneUptime behåller ett id som börjar med åtta hexadecimala siffror och fortsätter med upp till 120 bokstäver, siffror, punkter, bindestreck, understreck eller kolon, till exempel ett UUID, och ersätter alla andra id:n med ett eget.
:::

## Nästa steg

:::cards
- [Gör klart servern](/docs/installation/self-hosting-guide#gör-klart-servern): E-post, sedan sms och samtal, var och en med ett test.
- [Snabbstart](/docs/introduction/quickstart): Din första monitor, din första jourpolicy och din första statussida.
- [Uppgradera OneUptime](/docs/installation/upgrading): Vad varje huvudversion kräver av dig.
- [Egenvärdad arkitektur](/docs/self-hosted/architecture): Hur komponenterna hänger ihop.
:::

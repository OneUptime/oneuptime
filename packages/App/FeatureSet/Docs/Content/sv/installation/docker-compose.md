# Docker Compose

Kör en komplett, kostnadsfri OneUptime-instans på en enda Linux-server med Docker Compose. Den här sidan tar dig från en ny server till en körande instans och tar sedan upp HTTPS, härdning för produktion, säkerhetskopior, uppdateringar och borttagning. Vill du i stället arbeta med OneUptimes egen kod, se [Lokal utveckling](/docs/installation/local-development).

:::cards
- [Installera OneUptime](#installera-oneuptime): Från en ny server till ditt första konto i fem steg.
- [Konfigurera HTTPS](#konfigurera-https): Låt OneUptime hämta ett certifikat, eller sätt din egen proxy framför.
- [Checklista för produktion](#checklista-för-produktion): Vad som ska vara klart innan riktig trafik kommer.
- [Uppdatera OneUptime](#uppdatera-oneuptime): Byt till den senaste releasen.
:::

## Så fungerar det

Docker Compose kör varje del av OneUptime som en container på din server. All trafik kommer in genom containern `ingress`, som skickar den vidare till `app`. Appen sparar sina data i PostgreSQL, ClickHouse och Valkey. En medföljande sond kör dina monitorers kontroller och rapporterar tillbaka genom ingressen.

```mermaid title="Installationen med Docker Compose"
flowchart TB
    Users["Användare och agenter"]
    Proxy["Din omvända<br/>proxy, valfri"]
    Targets["Webbplatser<br/>du övervakar"]
    subgraph Server["Din server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Datalager"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"utan proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | Den medföljande globala Runnern, som kör runbooks JavaScript-steg och OneUptime AI:s kodkorrigeringar för alla projekt. |
| `postgres` | `postgres:17` | Konfiguration och tillstånd: monitorer, incidenter, användare. Lagras i volymen `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetri: loggar, mätvärden, traces och undantag. Lagras i volymen `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache och köer. Den sparar ingenting på disk om du inte sätter `VALKEY_APPEND_ONLY=yes`, som behåller köade jobb och mottagen telemetri i volymen `valkey` över en omstart. |

En ny installation kör `postgres:17`: `npm start` sätter `POSTGRES_VERSION=17` i `config.env` innan PostgreSQL startar första gången. En installation vars `config.env` saknar `POSTGRES_VERSION` kör `postgres:15` tills `npm run upgrade-postgres` flyttar den till PostgreSQL 17 och volymen `postgres-17`, som [Flytta PostgreSQL till en nyare huvudversion](#flytta-postgresql-till-en-nyare-huvudversion) beskriver. Den fristående snabbstarten kör `postgres:15`.

> [!NOTE]
> Tjänsten `valkey` kör [Valkey](https://valkey.io), den BSD-licensierade forken av Redis 7.2, konfigurerad via inställningarna `VALKEY_*` i `config.env`. Alla servrar som talar Redis-protokollet fungerar — peka `VALKEY_HOST` mot en hanterad Redis om du föredrar det. Fram till 13.0.0 hette de här inställningarna `REDIS_*`; de gamla namnen läses fortfarande, containern svarar fortfarande på värdnamnet `redis`, och `npm run update` skriver inte om dem, så en äldre `config.env` behöver inga ändringar.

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
| 5140, UDP och TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog från dina nätverksenheter. Se [Nätverkshändelser](/docs/monitor/network-events). |
| 2055, 4739 och 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX och sFlow från dina nätverksenheter. Se [Nätverkstrafik](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-traps. Sonden har ingen behörighet för en port under 1024, så på de flesta servrar kan den inte öppna den här: ange en port över 1024, till exempel `1162`, och skicka dina enheters traps dit. Se [Nätverksenhets-övervakning](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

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
- Låg-RAM- och skalningsöverläggen, den medföljande ClamAV och Valkeys append-only-fil (`VALKEY_APPEND_ONLY`).
- OTLP över gRPC på port 4317, som den fullständiga installationen öppnar: snabbstarten öppnar den bara medan `.env` sätter `ONEUPTIME_OTLP_GRPC_PORT`, som filens huvud visar.
- En egen certifikatutfärdare (`TRUSTED_CA_CERTIFICATES_FILE`): snabbstarten monterar ingen sådan fil.

Om du redan har Docker med tillägget Compose v2 och vill starta OneUptime utan att klona arkivet eller installera Node.js på värden laddar du ned den fristående filen `compose.quickstart.yml` med sondens seccomp-profil bredvid och startar den i den mappen:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Vid första starten skapar `init-secrets` slumpmässiga 256-bitars hemligheter i beständiga Docker-volymer så att omstarter återanvänder dem automatiskt, och ClickHouse-konfigurationen ligger inbäddad direkt i Compose-filen. Sonden kör dina syntetiska monitorers webbläsare inlåsta som i den fullständiga installationen, med seccomp-profilen i `compose.quickstart.seccomp.json`: behåll den i samma mapp, annars stannar starten innan den ändrar något.

För att ange en egen `HOST`, HTTPS, portar, e-post eller egna hemligheter lägger du en vanlig `.env`-fil bredvid `compose.quickstart.yml` och kör `docker compose -f compose.quickstart.yml up -d` igen. Varje inställning som [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) har för appen, ingressen, sonden och runnern fungerar där, med samma standardvärde som i den fullständiga installationen. Sätt ett värde som innehåller ett `$` eller ett `#` inom enkla citattecken, till exempel `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: utan dem läser Compose `$` som början på en variabel och `#` som början på en kommentar.

Skapa sedan administratörskontot med registreringslänken som appen skriver i sin logg när den är igång: bara den länken, som innehåller serverns installationstoken, kan skapa det första kontot. Det här hittar den:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

När något inte fungerar kör du snabbstartens doctor bredvid `compose.quickstart.yml`. Den körs på OneUptimes egen avbildning, i snabbstartens nätverk, så den behöver varken arkivet eller Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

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

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

`HOST` måste vara ett domännamn: OneUptime kan inte få ett certifikat för en IP-adress eller för `localhost`. `npm start` genererar automatiskt `LETS_ENCRYPT_ACCOUNT_KEY` om den lämnas tom, och `LETS_ENCRYPT_NOTIFICATION_EMAIL` tar emot förnyelsemeddelanden från Let's Encrypt.

#### Starta om med de nya inställningarna

```bash
npm start
```

#### Öppna din instans över HTTPS

Öppna `https://oneuptime.example.com`. OneUptime beställer certifikatet när den startar, kontrollerar det sedan varje timme och förnyar det när det är mindre än 30 dagar kvar. Tills det första certifikatet kommer, oftast inom några minuter, levererar ingressen ett tillfälligt självsignerat certifikat och webbläsaren varnar dig.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#låt-oneuptime-hämta-ett-certifikat), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#lita-på-din-egen-certifikatutfärdare)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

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

The [standalone quickstart](#fristående-snabbstart-ingen-kloning-ingen-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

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

Den sista raden håller också OTLP över gRPC på loopback-adressen. [Genom din egen proxy](#genom-din-egen-proxy) skickar den vidare från din proxy.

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
Certifikatsökvägarna är där Certbot lägger ett certifikat från Let's Encrypt; använd sökvägarna till ditt eget certifikat om det kommer från något annat håll. Kontrollera filen och läs in Nginx igen med `sudo nginx -t && sudo systemctl reload nginx`.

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

#### Öppna din instans genom proxyn

Öppna `https://oneuptime.example.com`. Du bör se OneUptimes inloggningssida, levererad med din proxys certifikat.
:::

> [!NOTE]
> OTLP över HTTP (`/otlp`) når OneUptime genom din proxy som den är. För OTLP över gRPC låter du din proxy skicka den vidare till port 4317: se [Genom din egen proxy](#genom-din-egen-proxy).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Fler fält**, or put Caddy or HAProxy in front of OneUptime instead.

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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#bakom-en-lastbalanserare-som-skickar-proxy-protokollet)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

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

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Genom din egen proxy

Din proxy avslutar TLS och skickar gRPC vidare till port 4317 som HTTP/2 utan TLS. Med proxyn på den här servern publicerar du porten bara på loopback-adressen, som [Använd din egen omvända proxy](#använd-din-egen-omvända-proxy) gör:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Låt sedan proxyn skicka OTLP:s gRPC-tjänster dit, bredvid det den redan skickar till OneUptime:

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
Lägg till `location` och `http2 on;` i den server du redan har, och behåll dess certifikat- och `proxy_set_header`-rader. Nginx före 1.25.1 tar `listen 443 ssl http2;` i stället för `http2 on;`.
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

Exportörer skickar sedan till `oneuptime.example.com:443` över TLS, utan `insecure: true`. Med proxyn på en annan maskin pekar du den mot port 4317 på den här servern i stället för `127.0.0.1:4317`, och låter bara proxyn nå den porten.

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

Docker Compose monterar filen, skrivskyddad, i appen, ingressen, sonderna och den globala Runnern, och i workern, den kritiska workern och telemetriskrivaren i skalningsöverlägget. Var och en av dem litar på den utöver de publika certifikatutfärdarna: för e-post, enkel inloggning, webhooks, LLM-leverantörer, Let's Encrypt eller [din egen ACME-server](#order-certificates-from-another-acme-server-or-over-dns), och varje monitor. När sonderna startar ger de den också till webbläsarna i syntetiska monitorer. Den [fristående snabbstarten](#fristående-snabbstart-ingen-kloning-ingen-nodejs) monterar ingen sådan fil: för att lita på en egen certifikatutfärdare kör du OneUptime med installationsprogrammet.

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

Nyckeln, eller SSH-kontot, behöver kunna skriva, läsa, lista och ta bort filer där. `npm run doctor` gör vart och ett av detta med en testfil och säger vilket som misslyckades, så att ett misstag syns före nattens säkerhetskopiering. Nycklarna och lösenfrasen visas aldrig och skrivs aldrig till `Backups/backup.log`. Bara PostgreSQL-säkerhetskopian kopieras: ClickHouse-säkerhetskopiorna som beskrivs nedan kopieras inte.

När en kopiering misslyckas stannar säkerhetskopian i mappen `Backups`, körningen säger varför och avslutas med ett fel, och Serverkonfiguration visar säkerhetskopieringen som misslyckad: den säger att den senaste säkerhetskopian inte kopierades från servern. Annars säger Serverkonfiguration om den senaste säkerhetskopian kopierades från servern, eller bara finns på den här servern.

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

För att återställa PostgreSQL låter du PostgreSQL köra och sätter `DATABASE_RESTORE_*` i `config.env` (lämnar du `DATABASE_RESTORE_PASSWORD` tom återanvänds `DATABASE_PASSWORD`). Kör sedan `npm run restore` (eller `bash restore.sh`): den återställer den senaste säkerhetskopian i mappen `Backups`, och innan den frågar visar den när säkerhetskopian gjordes, hur gammal den är, dess storlek och versionen som gjorde den, och listar de fem senaste. För att återställa en annan anger du den: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, eller sätt `DATABASE_RESTORE_FILENAME` till dess namn. Säkerhetskopior som en äldre version namngav `db-<day of the month>.backup` återställs på samma sätt. Innan den frågar kontrollerar den också att `ENCRYPTION_SECRET` är nyckeln som säkerhetskopian krypterades med, och stannar när den inte är det: sätt `ENCRYPTION_SECRET` till värdet den hade på installationen som gjorde säkerhetskopian och kör den sedan igen.

Återställningen stoppar själv OneUptime och startar det igen i slutet, så låt det köra. Innan den ändrar något sparar den databasen som den är till `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` hoppar över det). Den återställer säkerhetskopian till en ny databas, uppdaterar den till den installerade OneUptime-versionen och sätter den först därefter i stället för OneUptimes databas, som den behåller som `oneuptimedb_old_<time>`. Om ett steg misslyckas säger den vilket, och OneUptimes databas förblir som den var. När du är nöjd med de återställda data tar du bort den gamla databasen med kommandot som återställningen skriver ut i slutet.

En säkerhetskopia kan återställas på den OneUptime-version som gjorde den, eller en nyare. För att gå tillbaka till en äldre version sätter du `APP_TAG` i `config.env` till den och kör `npm run update` först, och återställer sedan en säkerhetskopia som den versionen gjorde. Med en egen PostgreSQL (`DATABASE_RESTORE_HOST`) behöver dess användare rätt att skapa databaser (`ALTER USER <user> CREATEDB;`), och måste äga OneUptimes databas eller vara superanvändare.

> [!CAUTION]
> `restore.sh` ersätter hela databasen med säkerhetskopian: det som ändrats sedan säkerhetskopian gjordes försvinner från OneUptime. Den frågar innan den börjar; kontrollera säkerhetskopian och databasnamnet som den visar.

## Kör bara det du behöver

Många servrar kör OneUptime för ett enda jobb, till exempel att övervaka webbplatser och publicera en statussida. En huvudadministratör kan stänga av de produkter som ingen använder, för alla projekt på servern på en gång, under **Inställningar > Produkter** i Admin Dashboard.

- **Förinställningar** sätter alla brytare med ett klick: **Övervakning och statussidor** behåller Monitorer, Incidenter, Jour, Statussidor och Schemalagt underhåll; **Incidenthantering** lägger till Larm, SLOs, Arbetsflöden och Runbooks; **Allt** behåller alla produkter. **Välj produkter en i taget** slår om en enskild produkt. Användare, Team och Projektinställningar är alltid på.
- En produkt som är avstängd försvinner från menyn **Produkter** i varje projekt, från Hem och från Sök, och **Projektinställningar > Produkter** visar den som avstängd. En länk till en av dess sidor säger att produkten är avstängd på den här servern och vem som kan slå på den.
- API:t, arbetsflöden och apparna för Slack, Microsoft Teams och Mattermost vägrar att skapa, ändra eller ta bort produktens poster, och Fråga AI utelämnar den. Läsning fungerar fortfarande, eftersom produkter som förblir på visar andras poster: en incident nämner sina monitorer.
- OneUptime AI startar inget arbete på produkten: ingen undersökning, inget utkast till efteranalys, ingen åtgärd, ingen kodfix och ingen insikt. Medan Runbooks är avstängt körs en runbook fortfarande enligt sitt eget schema, sin webhook och sina regler, och inget annat startar en: varken en person, automatisk åtgärd, OneUptime AI eller en säkerhetsplaybook.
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

Sex tjänster körs fortfarande: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` och `valkey`. ClickHouse blir kvar, eftersom monitorer sparar sina resultat och loggar i den. På Kubernetes sätter du `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` och `globalRunner.enabled: false` i dina Helm-values.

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

På en server där Docker har mindre än 16 GB minne ger `npm start` varje tjänst en egen minnesgräns och skriver den i `config.env`. Ett intensivt ögonblick får då en tjänst att arbeta inom sin egen gräns, i stället för att hela servern får slut på minne. Med PostgreSQL:s delade buffertar blir gränserna tillsammans ungefär fyra femtedelar av minnet, och `npm start` visar vad den har satt.

| Inställning | Vad den begränsar | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Node.js-heapen i `app`, i MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Node.js-heapen i `probe-1`, i MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Hela `probe-1`: dess Node.js-process och webbläsarna i dess syntetiska körningar | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Node.js-heapen i `ingress`, i MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Node.js-heapen i `global-runner`, i MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` är 2048 MB på varje server där den sätts: plats för sonden och en syntetisk körning på upp till 1,5 GiB, så `probe-1` gör sina syntetiska körningar en i taget, vilket dess logg säger när den startar. Den räknas inte in i de fyra femtedelarna, eftersom en körnings webbläsare, oftast 600 till 900 MiB, bara tar sitt minne medan körningen pågår. Så länge `config.env` sätter `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` eller `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` ger `npm start` inte `probe-1` någon gräns, och säger det vid varje start: en `config.env` från version 18.3.0 eller tidigare sätter dem till `4` och `1610612736`, fyra körningar samtidigt på upp till 1,5 GiB var, vilket inte ryms i 2048 MB. Töm båda för att få gränsen satt.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` skriver också det minne som den dimensionerade gränserna för i `config.env`, som `ONEUPTIME_MEMORY_SIZED_FOR`. När Dockers minne ändras med mer än 5 %, som när du ändrar serverns storlek, dimensionerar den om varje gräns som fortfarande har det värde den skrev. Med 16 GB eller mer, och utan skalningsöverlägget, tömmer den dem, så att varje tjänst tar sin egen standard igen. Den skriver ut varje gräns som den ändrade. En gräns som du har ändrat förblir som du satte den; när den är mindre än hälften av vad `npm start` skulle ge den säger `npm start` det vid varje start.

En Node.js-tjänst som behöver mer än sin gräns stannar med `JavaScript heap out of memory` i sina loggar och startar om. Fortsätter den att starta om nämner `npm run doctor` inställningen du ska höja. ClickHouse avvisar en fråga som skulle ta mer än dess gräns, och en full Valkey avvisar skrivningar, som avsändarna av telemetri försöker igen. `probe-2` tar `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, som `npm start` lämnar åt dig.

Med skalningsöverlägget dimensionerar `npm start` gränserna på varje server, även med 16 GB eller mer, och heaparna för överläggets tjänster `worker`, `critical-worker` och `telemetry-writer` med dem. Dess Valkey tar `SCALE_VALKEY_MAX_MEMORY`, 4 GB när den är tom, i stället för `VALKEY_MAX_MEMORY`, och PostgreSQL 1 GB delade buffertar. Därför tar de andra mindre andelar, en heap en gång för varje replik, och ClickHouse tar det som är kvar av 85 % av minnet. Ingen heap får mer än 8096 MB, avbildningarnas egen standard.

| Inställning | Vad den begränsar | Andel av minnet | Minst |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Node.js-heapen i `app`, i MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | Node.js-heapen i varje `worker`, i MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | Node.js-heapen i varje `critical-worker`, i MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | Node.js-heapen i varje `telemetry-writer`, i MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, i byte | Resten av 85 % | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Node.js-heapen i `probe-1`, i MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Hela `probe-1`: dess Node.js-process och webbläsarna i dess syntetiska körningar | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Node.js-heapen i `ingress`, i MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Node.js-heapen i varje `global-runner`, i MB | 1/40 | 384 MB |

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
| `worker` | Dedikerade BullMQ-köarbetare (`WORKER_REPLICAS`, standard `2`). | Sätt `DISABLE_QUEUE_WORKERS=true` så att `app` bara sköter API/UI/inmatning. |
| `critical-worker` | Arbetare som ensamma tar jourlarm och eskaleringar, sondernas resultat, telemetrimonitorernas utvärderingar och nya incidenters uppföljningar, så att en flod av telemetri inte kan sakta ner dem (`CRITICAL_WORKER_REPLICAS`, standard `2`). | Sätt `WORKER_QUEUES=-critical` så att `app` och `worker` lämnar de köerna åt dem. |
| `telemetry-writer` | ClickHouse fan-in-skrivarskikt med fast storlek (`TELEMETRY_WRITER_REPLICAS`, standard `2`). | Sätt `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-transaktionsanslutningspool på intern port `6432`. | Sätt `DATABASE_HOST=pgbouncer` och `DATABASE_PORT=6432`. |

`npm start` stannar innan den startar något medan `config.env` lämnar arbete åt ett skikt som inte skulle köras, och säger vad du ska lägga till: `DISABLE_QUEUE_WORKERS=true` utan någon `worker`-tjänst skulle lämna köerna åt ingen, så att inga aviseringar skickas och inga schemalagda jobb körs, och `WORKER_QUEUES=-critical` utan någon `critical-worker`-tjänst skulle lämna larmandet åt ingen. När ett skikt körs på en annan server, till exempel arbetare som delar den här serverns Valkey, anger du det i `config.env`, som i `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker`-containrarna startar bara köarbetarna (`APP_ROLE=worker`), och `telemetry-writer`-containrarna bara telemetri-endpoints (`APP_ROLE=telemetry-writer`): ingen av dem betjänar API:et, gränssnittet eller dokumentationen, eller lyssnar efter OTLP över gRPC eller MQTT. Ska en av dem också starta API:et, gränssnittet och dokumentationen anger du `WORKER_APP_ROLE=all` eller `TELEMETRY_WRITER_APP_ROLE=all` i `config.env`. `critical-worker`-containrarna startar bara de kritiska köernas arbetare (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), vad `WORKER_QUEUES` i `config.env` än ger de andra.

Med överlägget dimensionerar `npm start` varje tjänsts minnesgräns efter servern, heaparna för `worker` och `telemetry-writer` inräknade, som avsnittet om minnesgränser ovan beskriver.

Du kan också finjustera datalagrens gränser direkt i `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` och Valkeys minne: med det här överlägget är det `SCALE_VALKEY_MAX_MEMORY` (`4gb` när den är tom), inte `VALKEY_MAX_MEMORY`.

Med profilen `pgbouncer` ser PostgreSQL bara de anslutningar som PgBouncers pool öppnar: högst `PGBOUNCER_DEFAULT_POOL_SIZE` (200 som standard), begränsat av `PGBOUNCER_MAX_DB_CONNECTIONS`. När alla används väntar satser i PgBouncer och avvisas efter `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 sekunder). **Hälsa > Kapacitet** läser PgBouncers pool: när en sats har väntat en sekund i den, eller satser väntar vid två avläsningar med en sekunds mellanrum, är **PostgreSQL-anslutningar** nära sin gräns och huvudadministratörerna får ett e-postmeddelande. En pool som är full utan att något väntar är frisk. Höj `PGBOUNCER_DEFAULT_POOL_SIZE` i `config.env`, inom `PGBOUNCER_MAX_DB_CONNECTIONS` (450 som standard) och `POSTGRES_MAX_CONNECTIONS` (500 som standard), och höj även dem när den behöver mer, och kör `npm start`. Eller ge PostgreSQL mer CPU, så att varje sats håller sin anslutning kortare tid.

För att behålla överlägget och dess profiler genom `npm start` och `npm run update` anger du dem i `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, och `COMPOSE_PROFILES` med de profiler du kör, till exempel `worker,pgbouncer`. `config.example.env` listar varje inställning som överlägget läser.

För att ta reda på om en server behöver överlägget öppnar du **Admin Dashboard → OneUptime-hälsa → Kapacitet**. Under **Kapacitetsplan** jämför den telemetrin som servern tog emot de senaste 30 dagarna med [startnivåerna](/docs/installation/sizing#startnivåer), och skriver ut de `config.env`-rader som kör skikten i profilen `medium`, sammanslagna med de filer och profiler som `config.env` redan anger, och sedan `npm start`.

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

## Uppdatera OneUptime

Säkerhetskopiera först och kör sedan:

```bash
git checkout release
npm run update
```

`npm run update` lägger till nya inställningar från `config.example.env` i din `config.env` (dina egna värden finns kvar), hämtar de nya imagerna och startar om OneUptime. Precis som `npm start` avslutas det med **OneUptime is up!**

De nya inställningarna hamnar i slutet av `config.env`, under en rad som namnger versionen, var och en med kommentaren från `config.example.env` som förklarar den, och `npm run update` skriver ut deras namn. En inställning som ingen version läser längre stannar där den är: `npm run update` namnger den, så att du kan ta bort dess rad.

När appen startar om ger Docker den en minut att stoppa. Appen använder den för att göra klart de bakgrundsjobb den kör och för att spara de data den håller. Ett jobb som fortfarande körs mot slutet av den minuten stoppas, och kön startar det igen efter några minuter.

Den nya versionens databasmigreringar körs när appen startar, innan den svarar. De flesta tar några sekunder. En som bygger ett index på en stor tabell, eller väntar på ett lås, kan ta många minuter. Docker ger appen 20 minuter att bli redo, och startar `ingress`, `probe-1` och `global-runner` när den är det. Under tiden namnger `npm run doctor` migreringen som körs, med appens sista rader, och appens `/status/ready` svarar `503` med dess namn och sedan när den körs. Låt den bli klar: startar du om appen rullas migreringen tillbaka, och nästa start kör den igen. Om migreringarna tar längre tid än 20 minuter stannar `npm run update` med `dependency failed to start`, och doctor-kommandot säger vilken som fortfarande körs. När den är klar kör du `npm start` för att starta resten.

Innan den hämtar kontrollerar `npm run update` att disken där Docker förvarar sina avbildningar har plats för de nya: ungefär lika mycket som OneUptime-avbildningarna som körs nu tar, och 2 GB för databaserna därutöver. Med mindre stannar den innan den ändrar något och säger hur mycket som behöver frigöras; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` uppdaterar ändå. När den nya versionen är igång tar den bort de tidigare versionernas avbildningar som ingen container använder, så att de inte fyller disken uppdatering efter uppdatering. Den tar bara bort OneUptimes avbildningar och dem som den här installationen körde, aldrig en avbildning som en container använder, och aldrig en volym. För att behålla dem kör du `npm run update -- --keep-old-images` eller sätter `ONEUPTIME_KEEP_OLD_IMAGES=true` i `config.env`. `npm run cleanup` tar bort dem när du kör den.

Innan den ändrar något frågar `npm run update` om den ska köra `npm run backup`. Med Enterprise Editions säkerhetskopior konfigurerade och schemalagda säkerhetskopior påslagna låter den i stället appen som körs säkerhetskopiera PostgreSQL, när den nya versionen har databasmigreringar att köra, och väntar på den säkerhetskopian: när den misslyckas stoppar uppdateringen med dess fel och ändrar ingenting. Med `npm run backup` schemalagt varje natt och ingen vid terminalen som kan svara, som i ett cron-jobb, kör den `npm run backup` först, om inte den nya versionen saknar migreringar att köra. `ONEUPTIME_SKIP_BACKUP=true npm run update` tar ingen säkerhetskopia alls, och `SKIP_PRE_UPGRADE_BACKUP=true npm run update` ingen av Enterprise Editions.

`npm run upgrade` gör allt detta, och mer: den stannar innan den ändrar något när `npm run doctor` hittar något att åtgärda, tillämpar den nya versionens migreringar medan versionen som körs fortfarande är i drift, så att statussidorna fortsätter att svara, och säger efteråt vad som tillkom och vad som upphörde. Se [Uppgradera med ett kommando](/docs/installation/upgrading#uppgradera-med-ett-kommando).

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

Precis som med `npm run update` körs den nya versionens databasmigreringar när appen startar: `up -d` väntar upp till 20 minuter på dem, och startar `ingress`, `probe-1` och `global-runner` när appen är redo. Om den stannar med `dependency failed to start` medan `docker compose -f compose.quickstart.yml logs app` fortfarande säger `Still applying` låter du migreringen bli klar och kör sedan `docker compose -f compose.quickstart.yml up -d` igen.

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

Den listar vad som är fel, det allvarligaste först, varje rad med den exakta lösningen, och slutar med **Everything looks right.** eller antalet saker att åtgärda. Den kontrollerar varje container och visar de sista raderna i loggen för dem som inte körs, `config.env`, att `HOST` når den här servern och att en proxy framför den skickar vidare värdnamnet och `X-Forwarded-Proto`, certifikatet när `PROVISION_SSL` är på, och ledigt diskutrymme. Den frågar också OneUptime vad det ser av sig självt: PostgreSQL, ClickHouse och Valkey, migreringarna, köerna, telemetri som det tog emot och sedan förlorade och de tider det inte tog emot något det senaste dygnet, telemetri som det avvisar nu för att för mycket väntar i dess kö, om klockorna i PostgreSQL, ClickHouse och Valkey stämmer med dess egen, versionen och serverns konfigurationssteg, som e-post och sonder. En av OneUptimes kontroller som inte kunde köras räknas aldrig som godkänd: en vars egen läsning misslyckades, till exempel en fråga som fick slut på tid, markeras med ! och varför, och så länge någon inte kunde köras slutar doctor med hur många av serverns kontroller som inte hittade något och hur många som inte kunde köras, aldrig med **Everything looks right.** Var och en av de kontrollerna får några sekunder, så att OneUptime svarar inom de 10 som doctor väntar: en databas som tar emot anslutningar men inte svarar i tid markeras med ✗ som för långsam, och en kontroll som fick slut på tid markeras med ! som en som inte kunde köras. När OneUptime inte svarar doctor alls, som när en databas hänger sig, markeras även det med ✗, med kommandot som visar appens logg. Rader markerade med • är bra att veta men inget fel, och räknas inte: vilka produkter som är avstängda på den här servern, och var det valdes, och de kontroller som inte kunde köras eftersom en databas de behöver inte svarar. Ett namn i `SERVER_PRODUCTS` som OneUptime inte känner till markeras med ! som värt en titt. `npm start` slutar med samma kontroller och nämner bara det som behöver uppmärksamhet. Doctor varnar också när Docker inte startar vid uppstart, så att OneUptime inte skulle komma tillbaka efter en omstart, och markerar med • en server där den inte kan avgöra det.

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

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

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

Förfrågningarna har ingen hemlig header, så skapa monitorn i ett projekt som inte [kräver en hemlighet vid varje begäran](/docs/monitor/incoming-request-monitor#kräv-en-hemlighet-vid-varje-begäran): ett som gör det svarar dem med `401`.

### Kontrollera dess adress

`https://<HOST>/status/health` svarar `200` så länge inget på **OneUptime-hälsa** behöver åtgärdas, och `503` så länge något behöver det, eller så länge OneUptime inte kan avgöra det. Den kräver ingen inloggning, så den säger inte mer än `ok`, `degraded` eller `unknown`. Rikta en HTTP-monitor mot den. För att bevaka en del i taget:

| Adress | Svarar `200` så länge |
| --- | --- |
| `/status/health` | Inget på **OneUptime-hälsa** behöver åtgärdas. |
| `/status/ready` | Appen är redo och når PostgreSQL och Valkey. |
| `/status/database` | PostgreSQL svarar. |
| `/status/global-cache` | Valkey svarar. |
| `/status/analytics-database` | ClickHouse svarar. |

En adress svarar bara medan servern gör det: när hela servern är nere är det bara heartbeatets tystnad som säger det. Använd båda.

OneUptimes bakgrundsjobb kontrollerar vad det ser av sig självt var 5:e minut och behåller det de hittar i 90 dagar. **OneUptime-hälsa** visar den senaste kontrollen, med sedan när varje problem har funnits och vad som försvann de senaste 24 timmarna, och dess sida Historik visar de senaste 30 dagarna: när varje problem började, när det försvann, och varje dags andel kontroller som inte hittade något att åtgärda. Historiken visar också vad som ändrades på servern: varje `app`- eller `worker`-process som startade, med versionen den kör, varje versionsbyte, varje migreringskörning och varje gång serverinställningarna sparades, med namnen på inställningarna och vem som sparade dem, aldrig deras värden. Ett problem som började inom 2 timmar efter ett versionsbyte, en inställningsändring eller en migreringskörning visas tillsammans med den. Om den senaste kontrollen är mer än 15 minuter gammal säger båda sidorna det: kontrollera att tjänsten `app`, eller skalningsöverläggets tjänst `worker`, körs. Kontrollera igen på sidan, `npm run doctor` och `diagnose.sh` kontrollerar alltid direkt.

När appen startar väntar den på PostgreSQL, Valkey och ClickHouse tills var och en svarar, i stället för att starta om. Varje gång den försöker igen säger dess logg vilken den väntar på, varför och vad du ska kontrollera. Doctor visar samma orsak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Åtgärda det som raden nämner och kör sedan `npm start`. För att i stället låta appen stanna efter en viss tid sätter du `DATASTORE_BOOT_WAIT_TIMEOUT_MS` i `config.env` till den tiden i millisekunder.

Ett fel som appens kod inte fångar stoppar appen, och Docker startar den igen: appen kan inte veta vad felet lämnade halvgjort. Innan den stannar tar den upp till 10 sekunder på sig att göra klart det den kan. Dess logg har då en rad som börjar med `Uncaught exception` och säger var i koden felet inträffade. `npm run doctor -- --logs` visar den. För att i stället låta appen fortsätta köra efter ett sådant fel sätter du `EXIT_ON_UNCAUGHT_EXCEPTION=false` i `config.env`.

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
Öppna **OneUptime-hälsa > Diagnostikloggar** i administratörspanelen och höj loggnivån för en tjänst: appen, workern (med de kritiska workrarna), telemetriskrivaren, de globala sonderna eller den globala Runnern. Välj en nivå och hur länge: 15 minuter, 1 timme eller 4 timmar. Inget startas om, så det du felsöker förblir som det är. Appen, workern och telemetriskrivaren loggar på den nivån inom 10 sekunder; de medföljande sonderna och den globala Runnern gör det från sin nästa incheckning, inom en minut. Var och en går tillbaka till `LOG_LEVEL` av sig själv när tiden är ute, eller när du väljer **Tillbaka till LOG_LEVEL nu**. **Instansloggar** registrerar vem som höjde vilken nivå, och när den gick tillbaka. DEBUG-rader kan innehålla känsliga data, så höj bara nivån så länge du behöver den.

För att hålla en tjänst på en egen nivå sätter du dess variabel i `config.env` och kör `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` eller `GLOBAL_RUNNER_LOG_LEVEL`, och med `docker-compose.scale.yml` även `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` och `TELEMETRY_WRITER_LOG_LEVEL`. Tomma följer de `LOG_LEVEL`.
:::

:::details Ett felmeddelande ger en referens
Referensen, till exempel `1a2b3c4d`, är början på id:t för förfrågan som misslyckades, och OneUptimes svar på den förfrågan namnger hela id:t i sin header `X-Request-Id`. Både ingressen och appen skriver id:t på sina rader för förfrågan: ingressen i slutet av sin åtkomstrad, som `req=` följt av id:t, och appen efter tiden och nivån på varje rad den skriver medan den svarar, som `[ref 1a2b3c4d]`. Appen skriver ett fel med dess stack, på en egen rad som namnger referensen, så en sökning efter referensen i båda loggarna visar vad som misslyckades och var:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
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

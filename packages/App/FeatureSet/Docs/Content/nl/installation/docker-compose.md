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
| `postgres` | `postgres:17` | Configuratie en status: monitors, incidenten, gebruikers. Opgeslagen in het volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetrie: logs, metrics, traces en exceptions. Opgeslagen in het volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache en wachtrijen. Hij bewaart niets op schijf, tenzij u `VALKEY_APPEND_ONLY=yes` instelt: dan bewaart hij wachtende jobs en ontvangen telemetrie bij een herstart in het volume `valkey`. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> De service `valkey` draait [Valkey](https://valkey.io), de BSD-gelicentieerde fork van Redis 7.2, geconfigureerd via de instellingen `VALKEY_*` in `config.env`. Elke server die het Redis-protocol spreekt, werkt — wijs `VALKEY_HOST` naar een beheerde Redis als u dat liever hebt. Tot 13.0.0 heetten deze instellingen `REDIS_*`; de oude namen worden nog steeds gelezen, de container luistert nog steeds naar de hostnaam `redis`, en `npm run update` herschrijft ze niet, dus een oudere `config.env` hoeft niet te worden aangepast.

Gebruik voor productie op grote schaal, of als u hoge beschikbaarheid nodig hebt, in plaats daarvan de [Helm-chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) op Kubernetes: Docker Compose draait van elke service één exemplaar op één server. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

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

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

U hebt ook nodig:

- **Docker** met de plugin **Docker Compose v2** (het commando `docker compose`).
- **Git**, om OneUptime op te halen.
- **Node.js en npm**, die de scripts `npm start` en `npm run update` uitvoeren die om Docker Compose heen zijn gebouwd.
- **Poorten 80 en 443** vrij op de server. De tabel hieronder toont elke poort die OneUptime op de host gebruikt.

| Hostpoort | Gebruikt door | Instelling | Waarvoor |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Het dashboard, de API, de opname van telemetrie en de validatie door Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS voor uw instantie als OneUptime het certificaat beheert, en voor statuspagina's en dashboards op eigen domeinen. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Laat `npm run backup` en `restore.sh` PostgreSQL bereiken vanaf de server zelf. Hij is alleen op `127.0.0.1` gepubliceerd. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | De eigen server van de sonde. Niets buiten de server heeft hem nodig. |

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

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

Zo draait u OneUptime in productie: het installatieprogramma zet de [volledige installatie vanuit de repository](#volledige-installatie-vanuit-de-repository) hieronder op, die `npm run update`, `npm run backup`, `npm run restore` en `npm run doctor` draaiende houden. De [zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs) is om OneUptime uit te proberen.

### Zelfstandige snelstart (geen clone, geen Node.js)

De snelstart draait OneUptime vanuit één bestand, om het uit te proberen: gebruik voor een server waarop u rekent het installatieprogramma hierboven. De snelstart heeft geen van de hulpmiddelen van de volledige installatie:

- `npm run update`, dat nieuwe instellingen toevoegt, gewijzigde standaardwaarden instelt en stopt voordat een update een hoofdversie overslaat: [De snelstart bijwerken](#de-snelstart-bijwerken) downloadt in plaats daarvan het bestand opnieuw.
- `npm run backup` en `npm run restore`, en wat Serverinstelling in het Admin Dashboard van hun back-ups toont: [Een back-up van de snelstart maken](#een-back-up-van-de-snelstart-maken) doet het met de hand.
- `npm run doctor`, en de controles die `npm start` doet voor en nadat het OneUptime start.
- Geheugenlimieten afgestemd op de server: stel ze bij minder dan 16 GB geheugen zelf in `.env` in, zoals de kop van het bestand laat zien.
- De low-RAM- en scale-overlays, de meegeleverde ClamAV en het append-only-bestand van Valkey (`VALKEY_APPEND_ONLY`).

Als u Docker met de Compose v2-plugin al hebt en OneUptime wilt starten zonder de repository te klonen of Node.js op de host te installeren, downloadt u het zelfstandige bestand `compose.quickstart.yml`, met het seccomp-profiel van de probe ernaast, en start u het in die map:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Bij de eerste start genereert `init-secrets` willekeurige 256-bits geheimen in blijvende Docker-volumes zodat herstarts ze automatisch hergebruiken, en de ClickHouse-configuratie is rechtstreeks in het Compose-bestand opgenomen. De probe draait de browsers van uw synthetische monitors afgeschermd zoals in de volledige installatie, met het seccomp-profiel in `compose.quickstart.seccomp.json`: houd het in dezelfde map, anders stopt de start voordat er iets verandert.

Plaats om een eigen `HOST`, HTTPS, poorten, e-mail of eigen geheimen in te stellen een standaard `.env`-bestand naast `compose.quickstart.yml` en voer opnieuw `docker compose -f compose.quickstart.yml up -d` uit. Elke instelling die [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) heeft voor de app, de ingress, de probe en de runner werkt daar, met dezelfde standaardwaarde als in de volledige installatie. Zet een waarde met een `$` of een `#` erin tussen enkele aanhalingstekens, zoals `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: zonder die leest Compose de `$` als het begin van een variabele en de `#` als het begin van een opmerking.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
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

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. Het eerste account van een nieuwe instantie wordt de hoofdbeheerder ervan, die het Admin Dashboard op `/admin` kan openen. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Iedereen die de pagina kan bereiken, kan zich na u registreren. Om dat te voorkomen, opent u het Admin Dashboard, gaat u naar **Instellingen > Authenticatie** en schakelt u **Registratie toestaan** uit. Mensen die u voor een project uitnodigt, kunnen nog steeds hun account aanmaken. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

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
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

Met de Docker CLI vervangt u de tijdelijke waarden zelf vóór de eerste start:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Het laatste commando geeft `0`: er is geen tijdelijke waarde meer over. De lus gebruikt GNU `sed`, dat elke Linux-server heeft.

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

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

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

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Uw eigen reverse proxy gebruiken

Deze stappen draaien de proxy op dezelfde server als OneUptime. Draait uw proxy op een andere machine, sla dan de eerste stap over, wijs de proxy naar poort 80 van deze server en laat met de firewall van uw cloudprovider alleen de proxy poort 80 en 443 bereiken: een bezoeker die OneUptime buiten de proxy om bereikt, kan het adres kiezen waarop OneUptime hem telt.

:::steps
#### Haal de ingress van poort 80 en 443 af

De proxy heeft poort 80 en 443 nodig, dus verplaats de ingress naar andere poorten, alleen gepubliceerd op het loopbackadres `127.0.0.1` van deze server, zodat bezoekers OneUptime alleen via uw proxy bereiken:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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
De certificaatpaden zijn de plekken waar Certbot een Let's Encrypt-certificaat neerzet; gebruik de paden van uw eigen certificaat als het ergens anders vandaan komt. Controleer het bestand en laad Nginx opnieuw met `sudo nginx -t && sudo systemctl reload nginx`.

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

#### Open uw instantie via de proxy

Open `https://oneuptime.example.com`. U zou de aanmeldpagina van OneUptime moeten zien, geleverd met het certificaat van uw proxy.
:::

> [!NOTE]
> Stuur telemetrie achter uw eigen proxy via OTLP/HTTP (`/otlp`). OTLP via gRPC bereikt OneUptime alleen als zijn eigen ingress TLS afhandelt (`PROVISION_SSL=true`).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Meer velden**, or put Caddy or HAProxy in front of OneUptime instead.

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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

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

OneUptime telt elke bezoeker op het adres waarvandaan hij verbinding maakt: de aanmeldlimieten, de andere limieten per adres en de IP-allowlists van statuspagina's en dashboards lezen het allemaal. Twee opstellingen hebben een instelling nodig om dat adres het eigen adres van de bezoeker te laten zijn:

| Opstelling | Instelling |
| --- | --- |
| Mensen bereiken OneUptime via IPv6, bijvoorbeeld via een `AAAA`-record | IPv6 op het netwerk van OneUptime, in `docker-compose.override.yml` |
| Uw eigen reverse proxy staat voor OneUptime | `TRUSTED_PROXY_HOPS=2`, met de ingress gepubliceerd op `127.0.0.1` (zie [Uw eigen reverse proxy gebruiken](#uw-eigen-reverse-proxy-gebruiken)) |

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

Als meerdere mensen zich aanmelden vanaf één privénetwerkadres, meldt de pagina **OneUptime-gezondheid** van het Admin Dashboard dat, met de instelling die het verandert.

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

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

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

### Start OneUptime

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

### Start OneUptime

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
| **Geheimen** | Geen enkele waarde in `config.env` is nog een tijdelijke waarde `please-change-this-to-random-value`. Zie [Genereer willekeurige geheimen](#genereer-willekeurige-geheimen), en [Wijzig het databasewachtwoord](#wijzig-het-databasewachtwoord) voor een installatie die startte met de tijdelijke waarde in `DATABASE_PASSWORD`. |
| **HTTPS** | Mensen bereiken OneUptime via HTTPS en `HTTP_PROTOCOL=https` is ingesteld. Zie [HTTPS instellen](#https-instellen). |
| **Registraties** | Zodra uw team accounts heeft, schakelt u **Registratie toestaan** uit onder **Instellingen > Authenticatie** in het Admin Dashboard. |
| **Inloglinks** | De inlogpagina biedt aan mensen een link te mailen waarmee ze inloggen, en daarvoor is een mailserver nodig. Wilt u dat niet, schakel dan **Inloggen met een gemailde link toestaan** uit onder **Instellingen > Authenticatie** in het Admin Dashboard. Zie [Inloggen met een gemailde link](/docs/introduction/your-account#inloggen-met-een-gemailde-link). |
| **Firewall** | Alleen poort 80 en 443 (en SSH) staan open naar internet. OneUptime publiceert poort 5400 van PostgreSQL alleen op `127.0.0.1`. Sluit elke andere poort die u publiceert af met de firewall van uw cloudprovider: `ufw`-regels gelden niet voor poorten die Docker publiceert. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Adressen van bezoekers** | De pagina **OneUptime-gezondheid** van het Admin Dashboard meldt niet dat meerdere mensen zich aanmelden vanaf één adres. Zie [Adressen van bezoekers](#adressen-van-bezoekers). |
| **Back-ups** | PostgreSQL wordt elke dag geback-upt en de kopieën verlaten de server. Zie [Back-up en herstel](#back-up-en-herstel). A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **E-mail** | Er is een mailserver ingesteld onder **Instellingen > Meldingen > E-mails** in het Admin Dashboard, zodat OneUptime uitnodigingen en meldingen kan versturen. Zie [SMTP](/docs/emails/smtp). |
| **Schijf** | De vrije ruimte wordt bewaakt. ClickHouse groeit met de telemetrie die u bewaart (zie [Sizing en capaciteitsplanning](/docs/installation/sizing)); het log van elke container is begrensd op 50 MB (3 geroteerde bestanden). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Updates** | OneUptime wordt minstens één keer per week bijgewerkt. Releases verschijnen vaak. Zie [OneUptime bijwerken](#oneuptime-bijwerken). |
| **Hoge beschikbaarheid** | Als u die nodig hebt, stap dan over op de [Helm-chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) op Kubernetes. See [Move OneUptime](/docs/installation/move). |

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

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### Geef het back-upscript het databasewachtwoord

Laat `DATABASE_BACKUP_PASSWORD` leeg in `config.env` om automatisch `DATABASE_PASSWORD` te hergebruiken (of stel een apart wachtwoord in voor externe PostgreSQL).

### Voer de back-up uit

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Elke run vertelt OneUptime hoe die ging, zodat Serverinstelling in het Admin Dashboard laat zien wanneer de laatste back-up klaar was, en het zegt wanneer een back-up mislukte of de laatste meer dan een week oud is. Een run waarvan de dump mislukte, zegt dat en eindigt met een fout, zodat een cronjob het merkt.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Kopieer de back-ups van de server af

Een back-up op dezelfde schijf als de database overleeft het verlies van die schijf niet.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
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

`--with-clickhouse` slaat elke tabel die rijen bevat één keer op, niet de tabellen en views daarbovenop, die OneUptime zelf opnieuw aanmaakt. De rijen worden ongecomprimeerd geschreven, en een run wordt geweigerd als de map er geen ruimte voor heeft. Geen van beide manieren slaat de adres- en gebruikerskluizen van Security Events op, die maar 30 dagen bijhouden wie een adres of gebruiker was.

In de bestemming van een native back-up wordt `{BACKUP}` de naam van de dump, zodat elke back-up een eigen plek heeft: ClickHouse overschrijft geen enkele back-up, dus een bestemming met `{DAY}` mislukt een maand later, als de back-up van die dag er al staat. Een `File(...)`-back-up heeft ruimte nodig op de schijf van ClickHouse, en een run wordt geweigerd als er te weinig is; hij wordt samen met zijn dump verwijderd. Een back-up in S3 blijft staan tot de eigen levenscyclusregels van de bucket hem verwijderen. De sleutels staan nooit op een opdrachtregel of in wat de back-up toont.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

Om ClickHouse samen met PostgreSQL te herstellen, voert u `npm run restore -- --with-clickhouse` uit. De export wordt hersteld in een nieuwe ClickHouse-database, die pas daarna de plaats inneemt van die van OneUptime; die blijft bewaard als `oneuptime_old_<time>`, zonder zijn materialized views. Mislukt een stap, dan blijft de database van ClickHouse zoals hij was. Bent u tevreden met de herstelde gegevens, verwijder dan de oude met de opdracht die het herstel aan het eind toont.

Om in plaats daarvan een native back-up te herstellen, voert u `npm run restore -- --clickhouse-native-restore` uit: die wordt op dezelfde manier hersteld. De back-up schrijft zonder zijn sleutels op waar hij naartoe ging, naast de dump in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, dus een back-up in S3 wordt hersteld met de sleutels in `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` herstelt hem ook als de back-up geen export heeft. Om er een van een andere plek te herstellen, geeft u die op: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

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

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. Met 16 GB of meer stelt het er geen in, en elke service houdt haar eigen standaard. Met de overlay voor weinig RAM stelt het er ook geen in, want die begrenst elke container zelf. Een installatie van vóór deze instellingen heeft `VALKEY_MAX_MEMORY=2gb` in `config.env`, dat `npm start` laat staan: meldt het dat de limieten samen een te groot deel van het geheugen zijn, maak die instelling dan leeg.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

Een Node.js-service die meer nodig heeft dan haar limiet, stopt met `JavaScript heap out of memory` in haar logs en start opnieuw. Blijft ze herstarten, dan noemt `npm run doctor` de instelling die u moet verhogen. ClickHouse weigert een query die het boven zijn limiet zou brengen, en een volle Valkey weigert schrijfacties, die de afzenders van telemetrie opnieuw proberen. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Schaal-overlay en optionele profielen (servers met 16+ GB)

Laag `docker-compose.scale.yml` eroverheen om geheugenlimieten voor PostgreSQL, ClickHouse en Valkey te verhogen en optioneel aparte lagen voor `worker`, `telemetry-writer` en `pgbouncer` te isoleren met Docker Compose-profielen:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Profiel | Wat het toevoegt | Bijbehorende instellingen in `config.env` |
| --- | --- | --- |
| `worker` | Toegewijde BullMQ-wachtrijworkers (`WORKER_REPLICAS`, standaard `2`). | Stel `DISABLE_QUEUE_WORKERS=true` in zodat `app` alleen API/UI/inname afhandelt. |
| `telemetry-writer` | ClickHouse fan-in-schrijflaag met vaste grootte (`TELEMETRY_WRITER_REPLICAS`, standaard `2`). | Stel `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` in. |
| `pgbouncer` | PgBouncer-transactieconnectionpooler op interne poort `6432`. | Stel `DATABASE_HOST=pgbouncer` en `DATABASE_PORT=6432` in. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

De `worker`-containers starten alleen de wachtrijworkers (`APP_ROLE=worker`), en de `telemetry-writer`-containers alleen de telemetrie-endpoints (`APP_ROLE=telemetry-writer`): geen van beide bedient de API, de UI of de documentatie, of luistert naar OTLP via gRPC of naar MQTT. Wilt u dat een ervan ook de API, de UI en de documentatie start, zet dan `WORKER_APP_ROLE=all` of `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## OneUptime bijwerken

Maak eerst een back-up en voer daarna uit:

```bash
git checkout release
npm run update
```

`npm run update` voegt nieuwe instellingen uit `config.example.env` toe aan uw `config.env` (uw eigen waarden blijven staan), haalt de nieuwe images op en herstart OneUptime. Net als `npm start` eindigt het met **OneUptime is up!**

Bij het herstarten geeft Docker de app een minuut om te stoppen. De app gebruikt die om de achtergrondtaken af te maken die hij uitvoert en om de gegevens op te slaan die hij vasthoudt. Een taak die tegen het einde van die minuut nog loopt, wordt gestopt, en de wachtrij start die na een paar minuten opnieuw.

Voordat het downloadt, controleert `npm run update` of de schijf waarop Docker zijn images bewaart ruimte heeft voor de nieuwe: ongeveer zoveel als de OneUptime-images die nu draaien innemen, en daarbovenop 2 GB voor de databases. Is er minder, dan stopt het voordat het iets verandert en zegt het hoeveel u moet vrijmaken; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` werkt toch bij. Zodra de nieuwe release draait, verwijdert het de images van eerdere releases die geen container gebruikt, zodat ze de schijf niet update na update vullen. Het verwijdert alleen images van OneUptime en die deze installatie heeft gedraaid, nooit een image die een container gebruikt, en nooit een volume. Om ze te houden, voert u `npm run update -- --keep-old-images` uit of zet u `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` verwijdert ze wanneer u het uitvoert.

Overstappen op een nieuwe hoofdversie (van 13 naar 14, bijvoorbeeld) kan meer vergen: lees [OneUptime upgraden](/docs/installation/upgrading) voordat u begint.

`APP_TAG=release` in `config.env` haalt altijd de nieuwste release van de Community Edition op. Om op één versie te blijven, stelt u `APP_TAG` in op het nummer ervan, zoals `14.0.22`. Voor de Enterprise Edition zijn de tags `enterprise-release` en `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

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

Download het bestand elke keer: het bevat de instellingen van elke release en hun standaardwaarden, die de nieuwe images nodig hebben. Lees [Upgraden](/docs/installation/upgrading) voordat u naar een nieuwe hoofdversie gaat.

### Een back-up van de snelstart maken

PostgreSQL bevat alles wat u configureert. De snelstart bewaart de sleutels ervan in zijn volumes `server-secrets` en `agent-secrets`: `ENCRYPTION_SECRET`, dat de wachtwoorden versleutelt die OneUptime opslaat, zoals dat van uw SMTP-server, het databasewachtwoord en de sleutel van de probe. Maak samen een back-up van de database en de sleutels, met uw `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Wie `oneuptime-secrets.tar` heeft, kan lezen wat de dump bevat: bewaar beide buiten de server, waar alleen u ze kunt lezen. De telemetrie in ClickHouse zit er niet in. Maak elke dag een back-up, bijvoorbeeld met cron, en bevestig daarna **Van deze server wordt een back-up gemaakt** onder Serverinstelling in het Admin Dashboard.

### De snelstart herstellen

Herstel in een snelstart die nog nooit is gestart: in een map op een andere server, of in een map met een andere naam op deze, omdat Docker Compose de volumes naar de map noemt. Zet er de twee bestanden neer zoals in [Zelfstandige snelstart](#zelfstandige-snelstart-geen-clone-geen-nodejs), met uw `.env`, `oneuptime.dump` en `oneuptime-secrets.tar`, en voer dan uit:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

De sleutels gaan terug voordat PostgreSQL wordt aangemaakt, dus het wordt aangemaakt met het oude databasewachtwoord, en OneUptime leest wat de oude server heeft versleuteld, uw SMTP-wachtwoord inbegrepen. Een back-up is te herstellen op de versie van OneUptime die hem maakte, of op een nieuwere. Om te herstellen in een snelstart die al is gestart, verwijdert u eerst zijn gegevens met `docker compose -f compose.quickstart.yml down --volumes`.

## Uw installatie controleren

Als iets niet werkt, voer dan de doctor uit in de map `oneuptime`:

```bash
npm run doctor
```

Hij somt op wat er mis is, het ernstigste eerst, elke regel met de precieze oplossing, en eindigt met **Everything looks right.** of met het aantal dingen dat u moet oplossen. Hij controleert elke container en toont de laatste regels van het log van elke container die niet draait, `config.env`, of `HOST` deze server bereikt en of een proxy ervoor de hostnaam en `X-Forwarded-Proto` doorgeeft, het certificaat als `PROVISION_SSL` aan staat, en de vrije schijfruimte. Hij vraagt ook aan OneUptime wat het van zichzelf ziet: PostgreSQL, ClickHouse en Valkey, de migraties, de wachtrijen, de versie en de installatiestappen van de server, zoals e-mail en sondes. Regels met • zijn goed om te weten maar geen fout, en tellen niet mee: welke producten op deze server zijn uitgeschakeld, en waar dat is ingesteld. Een naam in `SERVER_PRODUCTS` die OneUptime niet kent, krijgt ! als iets om naar te kijken. `npm start` eindigt met dezelfde controles en noemt alleen wat aandacht nodig heeft. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

Om ook de recente fouten van elke dienst te zien, elk met de naam van de dienst:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

Hij eindigt met code `1` als iets met ✗ moet worden opgelost, zodat een script hem kan uitvoeren. Het Admin Dashboard toont bovenaan **OneUptime-gezondheid** wat OneUptime van zichzelf ziet, en op Kubernetes drukt `HelmChart/Public/diagnose.sh` het af en controleert daarna het adres dat mensen openen en het certificaat ervan.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime-gezondheid** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

Bij het starten wacht de app op PostgreSQL, Valkey en ClickHouse tot elk ervan antwoordt, in plaats van opnieuw te starten. Bij elke nieuwe poging zegt zijn log op welke hij wacht, waarom en wat je moet controleren. De doctor toont dezelfde oorzaak:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Los op wat de regel noemt en voer dan `npm start` uit. Wil je dat de app in plaats daarvan na een tijd stopt, zet `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` dan op die tijd in milliseconden.

Een fout die de code van de app niet opvangt, stopt de app, en Docker start hem opnieuw: de app kan niet weten wat de fout half af heeft gelaten. Voordat hij stopt, neemt hij tot 10 seconden om af te maken wat hij kan. Zijn log heeft dan een regel die begint met `Uncaught exception` en zegt waar in de code de fout gebeurde. `npm run doctor -- --logs` toont die. Wil je dat de app na zo'n fout in plaats daarvan blijft draaien, zet `EXIT_ON_UNCAUGHT_EXCEPTION=false` dan in `config.env`.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## Probleemoplossing

Begin met `npm run doctor`: het noemt de meeste van de problemen hieronder, met hun oplossing.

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
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

De controle waarmee `npm start` eindigt, gaf op voordat OneUptime antwoordde. De eerste start kan langer duren dan de controle wacht, terwijl images worden gedownload en de databases worden aangemaakt. Kijk wat er draait en lees de logs:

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

Als een bestelling mislukt, logt de app een fout die begint met `CoreSSL:EnsurePrimaryHostCertificate`, gevolgd door de reden:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details De meegeleverde sonde toont Verbinding verbroken nadat u de poort van de ingress hebt verplaatst
Het Admin Dashboard toont de sonde onder **Instellingen > Gedeeld met alle projecten > Globale sondes**. Hij bereikt OneUptime op `GLOBAL_PROBE_1_ONEUPTIME_URL`, standaard `http://localhost` (poort 80). `npm start` verplaatst die naar de poort van de ingress zolang hij naar `localhost` wijst. Hebt u hem op een ander adres ingesteld, of OneUptime met de Docker CLI gestart, stel hem dan in op de nieuwe poort van de ingress, bijvoorbeeld `http://localhost:8080`, en herstart OneUptime.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **OneUptime-gezondheid > Diagnoselogboeken** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **Logboeken van de instantie** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## Volgende stappen

:::cards
- [De server afmaken](/docs/installation/self-hosting-guide#de-server-afmaken): E-mail, dan sms en oproepen, elk met een test.
- [Snelstart](/docs/introduction/quickstart): Uw eerste monitor, uw eerste dienstbeleid en uw eerste statuspagina.
- [OneUptime upgraden](/docs/installation/upgrading): Wat elke hoofdversie van u vraagt.
- [Zelf gehoste architectuur](/docs/self-hosted/architecture): Hoe de onderdelen samenwerken.
:::

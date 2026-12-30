# Härdningsguide

Lås ned en självhostad OneUptime för ett reglerat eller air-gapped nätverk: kör dess containrar med minsta möjliga behörighet, håll dess trafik innanför din säkerhetsgräns och slå på de kontroller som säkerhetsgranskningar efterfrågar. Varje avsnitt nämner inställningen som gör det.

Det finns ingen DISA STIG för OneUptime. Den här guiden följer det som STIG- och SRG-granskningar vanligtvis kräver av en applikation på Kubernetes, och säger var ett krav uppfylls av din plattform snarare än av OneUptime. Din granskare avgör vad ditt godkännande kräver.

:::cards
- [Minsta behörighet](#kör-containrarna-med-minsta-behörighet): Vad varje container får göra, och vilka som får göra mer och varför.
- [Nätverk](#håll-trafiken-innanför-din-säkerhetsgräns): Inga utgående anslutningar på eget initiativ, och nätverkspolicyer.
- [Identitet](#styr-vem-som-loggar-in): Enkel inloggning för alla, två faktorer, sessionsgränser.
- [FIPS 140](#kryptografi-och-fips-140): Vad OneUptimes avbildningar använder, och var en validerad modul hör hemma.
:::

## Kör containrarna med minsta behörighet

Helm-chartet ger varje container det den behöver och inget mer, utan att du ställer in något. OneUptimes tjänster körs som UID 1000, ingressgatewayen som nginx egen användare och sonden som UID 65532. Ingen av dem körs som root, får fler rättigheter medan den körs eller har en token för Kubernetes-API:et. De körs under seccomp-profilen `RuntimeDefault`, på ett rotfilsystem som de inte kan skriva till. Ett namespace som tillämpar Pod Security `baseline` tar emot alla chartets poddar.

Vissa containrar behåller mer, med avsikt:

| Container | Vad den behåller | Varför |
| --- | --- | --- |
| PostgreSQL och ClickHouse | De startar som root och byter sedan till sin egen användare. | För att ge den användaren de data som en installation redan har. |
| Global Runner | Rätten att byta användare | För att köra varje steg som en egen användare. |

Ange ett enda värde för att ta bort även detta, som en namnrymd som tillämpar Pod Security `restricted` kräver. Varje steg körs då som Runnerns egen användare:

```yaml title="values.yaml"
platform:
  preset: restricted
```

På OpenShift anger du `openshift`, och på GKE Autopilot `gke-autopilot`. [Vad varje container får göra](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) listar alla containrar och deras användare. Det du anger i en tjänsts egen `podSecurityContext` eller `containerSecurityContext` går före chartets värden.

Chartet sätter med avsikt inga CPU-gränser. En container som når sin gräns stoppas under resten av varje tiondels sekund, även på en nod utan belastning, och alla förfrågningar som den håller på att besvara väntar. Ange `<service>.resources.limits.cpu` om någon av dina policyer kräver dem.

## Håll trafiken innanför din säkerhetsgräns

- **Inga utgående anslutningar på eget initiativ.** Med värdena i [Air-gapped installation](/docs/installation/air-gapped#installera-från-ditt-register) gör OneUptime inga anslutningar ut från ditt nätverk förrän någon konfigurerar en integration. [Anslutningar ut från ditt nätverk](/docs/self-hosted/architecture#anslutningar-ut-från-ditt-nätverk) listar var och en.
- **Nätverkspolicyer.** Diagrammet skapar ingen `NetworkPolicy`. Skriv dina egna: tillåt inkommande trafik bara till ingressgatewayen, låt tjänsterna nå varandra, databaserna och din DNS, och neka all annan utgående trafik. Tillåt sedan utgående trafik för varje integration som du konfigurerar, till exempel din e-postserver.
- **Privata adresser.** Bestäm vad monitorer, webhooks och arbetsflöden får nå inne i ditt nätverk. Se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).
- Sökning efter skadlig kod utan nätverksåtkomst: när du använder den medföljande ClamAV (`clamav.enabled: true` eller `COMPOSE_PROFILES=clamav`) sätter du `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) till en intern spegel för CVD-signaturer (med `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE` för HTTPS-speglar med en intern CA), eller sätter `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) med förladdade signaturer i `clamav.existingSignaturesPvc`, så att ClamAV aldrig ansluter till `database.clamav.net`.

## Kryptera trafik under överföring

- Terminera TLS för installationens adress i din lastbalanserare eller ingress, med ett certifikat från din egen certifikatutfärdare. Installationen beställer ett från Let's Encrypt bara när du slår på `ssl.provision`.
- Låt `ssl.skipVerification` vara av. Den stänger av certifikatkontrollerna för varje anrop som installationen gör; lita i stället på din interna certifikatutfärdare, med `ssl.trustedCaBundle`. Se [Lita på din egen certifikatutfärdare](/docs/self-hosted/private-network-access#lita-på-din-egen-certifikatutfärdare).
- Ladda upp ett certifikat för varje statussida på en egen domän: utan ett beställer installationen det från Let's Encrypt. Se [Statussidornas certifikat](/docs/status-pages/branding-and-domains#ssl-certifikat).

## Klara en rusning

En statussida får flest besökare medan något ligger nere, när appen har som mest att göra. Ingressgatewayen tar den lasten från appen:

- **Statussidans mikrocache.** Gatewayen sparar det som appen svarar om en statussida som är öppen för alla, under de sekunder som appen tillåter, svarar själv nästa besökare och fortsätter att leverera det medan appen startar om eller fallerar. Den sparar inget från en privat sida, en sida bakom lösenord eller enkel inloggning eller en sida med en IP-tillåtelselista, och inget som efterfrågas med en `Authorization`-header. Det enda undantaget är en sidas inbäddade statusbricka, som alla med dess länk får se: en bricka som du stänger av, eller vars token du genererar om, visas fortfarande på sin gamla länk i upp till 3 minuter. Den är på som standard: `NGINX_STATUS_PAGE_PROXY_CACHE=false` i `config.env`, eller `nginx.statusPageProxyCache.enabled: false` i Helm-diagrammet, stänger av den.
- **Sidornas egna filer.** Gatewayen sparar också de skript, formatmallar och typsnitt i OneUptimes sidor vars namn ändras med innehållet, som appen låter vem som helst spara i ett år, så att en rusnings första besök laddar dem från gatewayen, även medan appen startar om.
- **En hastighetsgräns per besökaradress.** `NGINX_EDGE_RATE_LIMIT=true` i `config.env`, eller `nginx.edgeRateLimit.enabled: true` i Helm-diagrammet, begränsar varje besökaradress till 60 begäranden per sekund mot de publika API:erna för statussidor och instrumentpanelen, och 120 till på en gång, och svarar `429` utöver det. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` och `NGINX_EDGE_RATE_LIMIT_BURST`, eller `requestsPerSecond` och `burst`, ändrar siffrorna. Slå bara på den där gatewayen ser varje besökares egen adress: bakom en proxy eller lastbalanserare som döljer den delar alla besökare på en gräns. Se [Besökarnas adresser](/docs/installation/docker-compose#besökarnas-adresser), och `nginx.service.externalTrafficPolicy` i Helm-diagrammet.

## Styr vem som loggar in

- **Enkel inloggning.** Logga in personer med SAML eller OpenID Connect mot din identitetsleverantör, i varje utgåva: se [SSO](/docs/identity/sso) och, för alla projekt på en gång, [Global SSO](/docs/identity/global-sso). En identitetsleverantör som godtar PIV- eller CAC-kort gör dem användbara i OneUptime på det här sättet.
- **Kräv det.** Slå på **Kräv SSO för inloggning** för hela servern under **Admin Dashboard > Inställningar > Enkel inloggning**: varje projekt kräver då SSO av alla utom huvudadministratörer, och inloggningssidan erbjuder bara SSO.
- **Inloggningslänkar.** Inloggningssidan erbjuder att mejla personer en länk som loggar in dem utan lösenord; tvåfaktorsautentisering gäller fortfarande. Stäng av **Låt personer logga in med en länk via e-post** under **Admin Dashboard > Inställningar > Autentisering** för att ta bort erbjudandet från sidan och stoppa länkar som redan har skickats. Se [Logga in med en länk via e-post](/docs/introduction/your-account#logga-in-med-en-länk-via-e-post).
- **Två faktorer.** Personer som loggar in med lösenord kan lägga till en autentiseringsapp eller en säkerhetsnyckel som andra faktor.
- **Två faktorer för huvudadministratörer.** Slå på **Kräv tvåfaktorsautentisering av alla huvudadministratörer** under **Admin Dashboard > Inställningar > Autentisering**, så måste varje huvudadministratör som loggar in med ett lösenord eller en länk via e-post också gå igenom ett andra steg, även den som blir huvudadministratör senare. När den slås på loggas huvudadministratörer utan en andra faktor ut, utom i sessionen som slog på den, och var och en av dem konfigurerar en autentiseringsapp eller en säkerhetsnyckel nästa gång de loggar in. Så länge den är på kan ingen huvudadministratör stänga av sin egen. Huvudadministratörer vars konton skapades av enkel inloggning utelämnas: deras identitetsleverantör ber om den andra faktorn. Bara när de loggar in med en länk via e-post går även de igenom ett andra steg.
- **Konton.** Skapa och ta bort konton från din identitetsleverantör med [SCIM](/docs/identity/scim) (Enterprise Edition), så att den som slutar förlorar åtkomsten när kontot försvinner.
- **Förslag vid inbjudan.** När personer skriver en adress för att bjuda in föreslår OneUptime folk från deras eget projekt, och erbjuder varje konto på servern bara för huvudadministratörer. Låt **Föreslå alla konton på den här servern** vara av under **Admin Dashboard > Inställningar > Autentisering** om servern har mer än en organisation: påslaget visar det namnet och e-postadressen för varje konto på servern för alla som får bjuda in personer till ett projekt.
- **Med utan inbjudan.** Den som läggs till i ett team accepterar först en inbjudan. Låt **Lägg till personer i team utan inbjudan** vara av under **Admin Dashboard > Inställningar > Autentisering** om servern har mer än en organisation: påslaget låter det alla som får lägga till personer i ett team hämta in vilket konto som helst på servern i sitt projekt utan att fråga dess ägare. Se [Lägg till personer utan inbjudan](/docs/permissions/inviting-people#lägg-till-personer-utan-inbjudan).
- **Sessioner.** Begränsa hur länge en inloggning varar, och hur länge den får vara oanvänd, med [Sessionslängd](/docs/self-hosted/session-length) (Enterprise Edition).
- **Minsta behörighet.** Ge varje person, team och API-nyckel bara de behörigheter som behövs, och varje API-nyckel ett utgångsdatum. Se [Behörigheter](/docs/permissions/index).

### Släpp in en huvudadministratör igen

En huvudadministratör som har förlorat sitt andra steg eller sitt lösenord ber en annan huvudadministratör att återställa det. Den enda släpps in igen därifrån OneUptime körs, med ett kommando:

:::tabs
@tab Docker Compose
Från mappen som OneUptime installerades i:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

Kommandot tar bort kontots autentiseringsappar, passnycklar, säkerhetsnycklar och reservkoder, avslutar dess sessioner och skriver ut en länk för att välja ett nytt lösenord. Länken fungerar en gång, inom ett dygn, för den som har den. Om ett andra steg krävdes tidigare krävs det fortfarande: kontot konfigurerar ett nytt vid nästa inloggning. Kommandot fungerar bara för huvudadministratörer och registreras i [granskningsloggen](/docs/configuration/audit-logs) (Enterprise Edition) för deras projekt.

På den fristående snabbstarten kör du `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrera vad som händer

- Slå på [Granskningsloggar](/docs/configuration/audit-logs) (Enterprise Edition) i varje projekt. Varje post registrerar vem som agerade, vad de gjorde med vilken resurs och ändringen; ingen kan redigera eller ta bort en post, och den sparas i 7 till 180 dagar.
- Skicka poster till ditt SIEM, din syslog-mottagare eller din lagring när de registreras, för att spara dem längre: se [Export av granskningslogg](/docs/configuration/audit-log-export).
- Kubernetes granskningslogg, och loggarna från din lastbalanserare och dina noder, kommer från din plattform.

## Förvara hemligheter i ditt hemlighetslager

Ge diagrammet de lösenord och nycklar det behöver som Secret-objekt i Kubernetes som du skapar, via diagrammets `existingSecret`-värden och `externalSecrets`, i stället för i `values.yaml`. [Hemligheter](/docs/self-hosted/secrets) listar var och en av dem, vad som slutar fungera när den ändras och hur du roterar den. Rotera `encryptionSecret` bara med rotationsjobbet som sidan beskriver: ett nytt värde ensamt gör varje lagrad inloggningsuppgift oläslig. Spara en kopia av `ENCRYPTION_SECRET` tillsammans med dina säkerhetskopior: en säkerhetskopia som återställs utan den läser varje inloggningsuppgift den innehåller som tom.

### Läs hemligheter från filer

Var och en av de här inställningarna kan i stället komma från en fil. Sätt `NAME_FILE` till filens sökväg, till exempel `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, så läser OneUptime `NAME` från filen, utan blanksteg och radbrytningar runt värdet:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` och `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, och Valkeys lösenord: `VALKEY_PASSWORD` och `VALKEY_SENTINEL_PASSWORD`
- Serverns e-posthemligheter: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` och `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` och `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, som tidigare

När både `NAME` och `NAME_FILE` är angivna vinner filen. När OneUptime startar nämner dess logg varje inställning som det läste från en fil, och säger när `NAME` innehöll ett annat värde. Det loggar aldrig vad en fil innehåller. En fil som det inte kan läsa, eller en tom fil, stoppar det, och loggen nämner inställningen och filen.

### Docker Compose

`config.env` innehåller varje lösenord och nyckel i en Docker Compose-installation, så bara dess ägare bör kunna läsa den:

- `npm start` och installationsprogrammet skapar `config.env` så att bara dess ägare kan läsa och skriva den (läge `600`). Det gör även `npm start` med en `config.env` som du själv kopierade från `config.example.env`, innan det skriver in hemligheterna i den.
- `npm start` och `npm run doctor` varnar för en äldre `config.env` som andra användare på servern kan läsa eller ändra. Gör den privat med `npm run doctor -- --fix`, eller med:

```bash
chmod 600 config.env
```

- Kör `npm start`, `npm run update`, `npm run doctor` och `npm run backup` som användaren som äger `config.env`, eller som root. En annan användare kan inte läsa en privat `config.env`: `npm start`, `npm run update` och `npm run doctor` avbryts, och säger vems den är och vad du ska köra. För att lämna över installationen till en annan användare ger du den användaren filen med `sudo chown <user> config.env`.
- Ingen container läser `config.env`: `npm start` lämnar dess inställningar till Docker Compose. En privat `config.env` ändrar inget för OneUptime självt.

För att hålla en hemlighet helt utanför `config.env` ger du den till appen som en Docker-hemlighet. För `ENCRYPTION_SECRET`:

:::steps
### Lägg nyckeln i en fil

Skriv nyckeln som OneUptime körs med till en fil som bara appen kan läsa. Appen körs som UID 1000. Behåll samma nyckel: en ny kan inte läsa det som OneUptime har krypterat.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Ge filen till appen

Skapa `docker-compose.override.yml` bredvid `docker-compose.yml`, eller lägg till det här i din:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

Ingressen läser nyckeln bara när den inte kan fråga appen efter sina certifikat.

### Peka OneUptime mot filen

Töm `ENCRYPTION_SECRET` i `config.env` och ange filen:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Starta OneUptime igen

```bash
npm start
```

Appen säger var den läste nyckeln:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Det skriver ut `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Spara en kopia av nyckeln tillsammans med dina säkerhetskopior: `npm run backup` sparar databasen, och en återställd databas behöver samma `ENCRYPTION_SECRET`.

För att rotera en nyckel som ligger i en fil utan att lägga tillbaka den gamla nyckeln i `config.env` kopierar du den gamla nyckeln till en andra hemlighetsfil, monterar den för appen och sätter `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` till dess sökväg medan rotationen körs.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` och hemligheterna `GLOBAL_EMAIL_` flyttas på samma sätt, utan ingressen: bara appen läser dem. Behåll `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` och `VALKEY_PASSWORD` i `config.env`: ingressen, sonderna och den ClickHouse och Valkey som Docker Compose kör läser dem också därifrån.

### Kubernetes

Diagrammet ger varje podd dess hemligheter från Secret-objekt i Kubernetes. För att i stället läsa dem från ditt hemlighetslager monterar du dem som filer med [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) och dess provider för ditt lager: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault eller Google Secret Manager. Peka sedan `NAME_FILE` mot varje fil.

Skapa en `SecretProviderClass` med namnet `oneuptime-secrets` i releasens namnrymd som lägger nyckeln i en fil med namnet `encryption-secret`. Lägg sedan till i `values.yaml`:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

`extraVolumes`, `extraVolumeMounts` och `extraEnv` på toppnivå når varje tjänst som läser de här hemligheterna, så att var och en läser samma nyckel. Diagrammet anger fortfarande `ENCRYPTION_SECRET` från sitt Secret-objekt: filen vinner, och varje podds logg nämner filen när den startar.

För att rotera en nyckel som monteras från ditt hemlighetslager utan att kopiera den gamla nyckeln till ett Secret-objekt i Kubernetes monterar du den gamla nyckeln som en andra fil (till exempel `/mnt/secrets/encryption-secret-previous`) och sätter `encryptionSecretRotation.previousSecret.file` till dess sökväg. Diagrammet anger `ENCRYPTION_SECRET_PREVIOUS_FILE` på varje podd och på rotationens Job.

Med `ONEUPTIME_SECRET_FILE` läser `helm test`, doctor-CronJob och CloudNativePG:s rapport om säkerhetskopior klusternyckeln från samma fil, så diagrammet monterar även volymen som innehåller den i deras poddar. De två CronJob-objekten körs som egna tjänstekonton, `<release>-doctor` och `<release>-postgresql-cnpg-backup-report`: ett lager som släpper in tjänstekonton efter namn måste släppa in dem också.

Lägg nyckeln som installationen körs med i ditt lager. En ny nyckel kan inte läsa det som OneUptime har krypterat. Det här skriver ut nyckeln som diagrammet skapade:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Med HashiCorp Vault använder du dess CSI-provider. Vault Agent Injector behöver annoteringar på varje podd, och diagrammet låter dig inte lägga till dem. Lösenorden till databaserna som diagrammet kör stannar i diagrammets Secret-objekt: databaserna läser dem därifrån.

## Skydda data i vila

OneUptime har konfigurationen och jobbköerna i PostgreSQL, telemetrin i ClickHouse, och cachen i Valkey. Kryptera volymerna som de använder med din lagringsplattform. Säkerhetskopiera dem och testa återställningar: Enterprise Edition säkerhetskopierar PostgreSQL och ClickHouse till S3-kompatibel lagring som du kör, som [Säkerhetskopior](/docs/installation/backups) beskriver.

ClickHouse för också egna register. Det skriver varje fråga som det kör till `system.query_log`, med dess värden ifyllda, och på loggnivåerna `debug` och `trace` skriver det villkoren som det planerar till sin serverlogg och `system.text_log`. Säkerhetsskanningarna skickar orden som de letar efter så att inget av de här registren innehåller dem, på någon loggnivå. Läsningarna som jämför en persons värden skickar dem på samma sätt, och i ett kluster hålls de också utanför frågan som varje shard får och skriver ned: en adress som någon söker efter bredvid den token som en scrub-regel döljer den bakom, ett säkerhetsärendes e-postadresser, adresser, URL:er och hashar, värdena som slås upp i hotinformation, en bevakningslistas poster, adresserna vars nätverkstrafik läses, ett mätvärdesnamn som innehåller ett värde, och en datatyps mönster, dina egna inräknade. Om du ställer in ClickHouse på dess äldre analysator (`enable_analyzer = 0`) kan `trace`-raderna i vissa versioner, bland dem 24.8, fortfarande visa ett värde som en av de här läsningarna slår upp via ett index. Andra läsningar skickar sina värden som de är, till exempel texten i en loggsökning eller en adress som skrivs in i ett filter. OneUptimes egen ClickHouse loggar på `warning` och behåller sina systemloggar under en begränsad tid. Om du kör en egen ClickHouse gör du likadant: ange `<logger><level>warning</level></logger>`, och en TTL på `system.query_log` och `system.text_log`, som filerna i [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) gör.

## Patcha

Kontrollera varje version innan den körs, som [Säkerhet i leveranskedjan](/docs/self-hosted/supply-chain-security) visar, och läs dess anteckningar i [Uppgradering](/docs/installation/upgrading). OneUptime publicerar sina säkerhetsmeddelanden på GitHub; i ett nätverk utan internetåtkomst kan [uppdateringskontrollen](/docs/self-hosted/update-checks) läsa dem från en spegel och berätta för dina huvudadministratörer när ett av dem påverkar versionen som du kör.

Ingressgatewayen kör nginx, som OneUptime bygger in i sin avbildning `nginx`, så säkerhetsrättningarna för nginx når dig i OneUptimes versioner. Så här ser du vilken nginx din gateway kör (med Docker Compose, från mappen där du installerade OneUptime):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Stäng av HTTP/2 tills du kan uppgradera

Gatewayen talar HTTP/2 på HTTPS-porten för installationens egen adress bara när den själv terminerar TLS för den adressen, med ett certifikat från Let's Encrypt (`PROVISION_SSL=true` på Docker Compose, `ssl.provision: true` på Kubernetes) eller ditt eget (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), och utan TLS på sin port för OTLP över gRPC, 4317. När en egen lastbalanserare eller ingress terminerar TLS framför den talar gatewayen bara HTTP/1.1 på HTTPS-porten.

Så när nginx rättar en sårbarhet i HTTP/2 och du inte kan uppgradera OneUptime än stänger du av HTTP/2 på en gateway som terminerar TLS. Att uppgradera är lösningen, och den här inställningen stänger HTTP/2 tills du kan. Till exempel rättade nginx 1.30.7 CVE-2026-123007 och CVE-2026-123633, som lät vem som helst som kan nå gatewayen krascha dess arbetsprocesser, och möjligen köra kod i dem. En gateway med en äldre nginx har båda, och kommer från en version som inte har den här inställningen än: uppgradera den.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Skapa sedan om containrarna med den nya `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Tillämpa den sedan:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Gatewayens logg säger då `HTTP/2 is off`. En begäran som ber om HTTP/2 får HTTP/1.1: det här skriver ut `1.1` medan HTTP/2 är av, och `2` medan det är på.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Vad som slutar fungera.** OTLP över gRPC till installationens adress. gRPC kräver HTTP/2, så gatewayen nekar en exporters anslutning, och exportern rapporterar ett TLS-fel om applikationsprotokollet. OTLP över HTTP fortsätter att fungera, och webbläsare byter till HTTP/1.1.
- **Hur länge det varar.** Tills du ändrar tillbaka det: `NGINX_HTTP2=on`, eller `nginx.http2: true` på Kubernetes. Omstarter och uppgraderingar behåller det, så ändra tillbaka det när din gateway kör en rättad nginx. Fram till dess säger `npm start` och `npm run doctor` på Docker Compose, och `helm install` och `helm upgrade` på Kubernetes, att det är av.
- **Vad det inte åtgärdar.** Något utanför HTTP/2. nginx 1.30.7 rättade också CVE-2026-118899, en överbelastningsattack över TLS 1.3 som når varje HTTPS-lyssnare med ett certifikat, även de för statussidor på egna domäner. Bara en uppgradering åtgärdar det.

## Kryptografi och FIPS 140

OneUptimes avbildningar är inte FIPS 140-validerade byggen. Dess tjänster byggs med de kryptografiska bibliotek som de använder, till exempel OpenSSL och AWS-LC, och inget av dem är en FIPS 140-validerad modul. PostgreSQL, ClickHouse och Valkey använder sina egna kryptografiska bibliotek. Att köra dina noder i FIPS-läge ändrar inte vad som körs i containrarna.

Där FIPS 140-validerad kryptografi krävs:

- Terminera TLS från utsidan av klustret i en lastbalanserare eller ingresskontroller som använder en validerad modul, och håll klustrets interna nätverk innanför din säkerhetsgräns.
- Kryptera databasernas volymer med din lagringsplattforms validerade modul.
- Prata med [OneUptime](mailto:sales@oneuptime.com) om dina krav.

### Postkvantumkryptografi (hybrid TLS 1.3-nyckelutbyte)

När OneUptimes nginx-ingress terminerar TLS (för statussidor på egna domäner eller för din installations adress med `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`) används `TLSv1.2 TLSv1.3` som standard, och postkvantum-hybrida ML-KEM-nyckelutbytesgrupper prioriteras framför klassisk ECDHE-reserv:

- **Standardgrupper för hybrid:** `X25519MLKEM768`, `SecP256r1MLKEM768` och `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM kombinerat med klassisk X25519 / NIST P-256 / P-384), med automatisk återgång till `X25519`, `prime256v1`, `secp384r1` och `secp521r1` för klienter som inte annonserar hybrida grupper.
- **Strikt TLS 1.3 eller anpassade grupper:** Ange `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` i Helm) för att stänga av TLS 1.2, eller åsidosätt `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` i Helm) för att anpassa OpenSSL-grupplistan. Föråldrade protokoll (`TLSv1`, `TLSv1.1`, `SSLv3`) accepteras aldrig. Ingressen erbjuder bara de grupper som känns igen av den OpenSSL som dess nginx är länkad mot, i din ordning, och dess logg nämner dem som den utelämnade, till exempel ML-KEM-grupperna före OpenSSL 3.5, eller ett stavfel: känner den inte igen någon erbjuder den `auto`, OpenSSL:s eget val.
- **Observerbarhet och verifiering:** Varje HTTPS-rad i ingressens åtkomstlogg registrerar `tls_proto`, `tls_cipher` och `tls_group` (`$ssl_curve`), så att du kan granska hur stor del av trafiken som förhandlar hybrid ML-KEM jämfört med klassisk ECDHE. Du kan även testa en aktiv slutpunkt med OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Detta skyddar TLS 1.3-nyckelöverenskommelsen mot harvest-now, decrypt-later-insamling. X.509-servercertifikat förblir klassiska (ECDSA/RSA) i väntan på att publika CA:er och webbläsare standardiserar postkvantumsignaturer, och FIPS 140-noteringen ovan gäller fortfarande.

## Checklista

| Krav | Var det uppfylls |
| --- | --- |
| Containrar körs utan root, utan eskalering av behörighet, med capabilities borttagna | Helm-chartets standardvärden, och `platform.preset: restricted` för databaserna och den globala Runnern |
| Inga utgående anslutningar som inte behövs | Värdena för air-gapped installation, och dina nätverkspolicyer |
| Krypterad överföring | TLS i din lastbalanserare eller ingress |
| Central inloggning, multifaktorautentisering | SSO med **Kräv SSO för inloggning**, din identitetsleverantörs faktorer |
| Kontots livscykel | SCIM från din identitetsleverantör |
| Sessionsgränser | Sessionslängd |
| Manipuleringssäker granskningslogg, centralt lagrad | Granskningsloggar och export av granskningslogg |
| Programvara från en känd källa | Signaturer för avbildningar och diagram, SBOM:er, sårbarhetsrapporter |
| Hemligheter hålls utanför läsbara filer | `config.env` läsbar bara för sin ägare; inställningar `NAME_FILE` med Docker-hemligheter eller en CSI-volym för hemligheter |
| FIPS 140-validerad kryptografi | Din lastbalanserare, ingress och lagring, som ovan |

## Nästa steg

:::cards
- [NIST SP 800-53-mappning](/docs/self-hosted/nist-800-53): Varje kontrollfamilj, vad OneUptime täcker, vad som förblir ditt ansvar.
- [Säkerhet i leveranskedjan](/docs/self-hosted/supply-chain-security): Kontrollera varje avbildning och diagrammet innan de körs.
- [Air-gapped installation](/docs/installation/air-gapped): För in en version i ett nätverk utan internet.
:::

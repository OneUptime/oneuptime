# Hardeningsgids

Beveilig een zelf gehoste OneUptime voor een gereguleerd of air-gapped netwerk: draai de containers met de minimale rechten die ze nodig hebben, houd het verkeer binnen uw grenzen, en zet de maatregelen aan waar beveiligingsbeoordelingen om vragen. Elke sectie noemt de instelling die het doet.

Er is geen DISA STIG voor OneUptime. Deze gids volgt wat STIG- en SRG-beoordelingen gewoonlijk vragen van een applicatie op Kubernetes, en zegt waar niet OneUptime maar uw platform aan een eis voldoet. Uw beoordelaar beslist wat uw autorisatie nodig heeft.

:::cards
- [Minimale rechten](#de-containers-met-minimale-rechten-draaien): Wat elke container mag, en welke meer mogen en waarom.
- [Netwerk](#het-verkeer-binnen-uw-grenzen-houden): Geen verbinding naar buiten uit zichzelf, en netwerkbeleid.
- [Identiteit](#bepalen-wie-zich-aanmeldt): Single sign-on voor iedereen, twee factoren, sessielimieten.
- [FIPS 140](#cryptografie-en-fips-140): Wat de images van OneUptime gebruiken, en waar een gevalideerde module komt.
:::

## De containers met minimale rechten draaien

De Helm-chart geeft elke container wat hij nodig heeft en niet meer, zonder dat u iets instelt. De services van OneUptime draaien als UID 1000, de ingress-gateway als de eigen gebruiker van nginx en de sonde als UID 65532. Geen ervan draait als root, krijgt tijdens het draaien meer rechten of heeft een token voor de Kubernetes-API. Ze draaien onder het seccomp-profiel `RuntimeDefault`, op een root-bestandssysteem waarin ze niet kunnen schrijven. Een namespace die Pod Security `baseline` afdwingt, neemt elke pod van de chart aan.

Sommige containers houden met opzet meer:

| Container | Wat hij houdt | Waarom |
| --- | --- | --- |
| PostgreSQL en ClickHouse | Ze starten als root en worden daarna hun eigen gebruiker. | Om die gebruiker de gegevens te geven die een installatie al heeft. |
| Globale Runner | Het recht om van gebruiker te wisselen | Om elke stap als een eigen gebruiker uit te voeren. |

Stel één waarde in om ook dit weg te nemen, zoals een namespace die Pod Security `restricted` afdwingt vereist. Elke stap draait dan als de eigen gebruiker van de Runner:

```yaml title="values.yaml"
platform:
  preset: restricted
```

Stel op OpenShift `openshift` in, en op GKE Autopilot `gke-autopilot`. [Wat elke container mag](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) noemt elke container en zijn gebruiker. Wat u in de eigen `podSecurityContext` of `containerSecurityContext` van een service instelt, gaat voor op de waarden van de chart.

De chart stelt met opzet geen CPU-limieten in. Een container die zijn limiet bereikt, wordt de rest van elke tiende seconde stilgezet, ook op een node zonder belasting, en elk verzoek dat hij aan het beantwoorden is, wacht. Stel `<service>.resources.limits.cpu` in als een van uw beleidsregels limieten vereist.

## Het verkeer binnen uw grenzen houden

- **Geen verbinding naar buiten uit zichzelf.** Met de waarden in [Air-gapped installatie](/docs/installation/air-gapped#installeren-vanuit-uw-registry) maakt OneUptime geen verbinding buiten uw netwerk totdat iemand een integratie instelt. [Verbindingen uit uw netwerk](/docs/self-hosted/architecture#verbindingen-uit-uw-netwerk) somt ze allemaal op.
- **Netwerkbeleid.** De chart maakt geen `NetworkPolicy`. Schrijf uw eigen: sta inkomend verkeer alleen toe naar de ingress-gateway, laat de services elkaar, de databases en uw DNS bereiken, en weiger al het andere uitgaande verkeer. Sta daarna uitgaand verkeer toe voor elke integratie die u instelt, zoals uw mailserver.
- **Privéadressen.** Bepaal wat monitoren, webhooks en workflows binnen uw netwerk mogen bereiken. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).
- Malwarescans zonder internettoegang: gebruikt u de meegeleverde ClamAV (`clamav.enabled: true` of `COMPOSE_PROFILES=clamav`), stel dan `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) in op een interne mirror van de CVD-signaturen (met `ssl.trustedCaBundle` of `TRUSTED_CA_CERTIFICATES_FILE` voor HTTPS-mirrors met een interne CA), of stel `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) in met vooraf geladen signaturen in `clamav.existingSignaturesPvc`, zodat ClamAV nooit verbinding maakt met `database.clamav.net`.

## Verkeer onderweg versleutelen

- Beëindig TLS voor het adres van de installatie bij uw load balancer of ingress, met een certificaat van uw eigen certificeringsinstantie. De installatie vraagt er alleen een aan bij Let's Encrypt als u `ssl.provision` aanzet.
- Laat `ssl.skipVerification` uit. Het zet de certificaatcontroles uit voor elke aanroep die de installatie doet; vertrouw in plaats daarvan uw interne certificeringsinstantie, met `ssl.trustedCaBundle`. Zie [Uw eigen certificeringsinstantie vertrouwen](/docs/self-hosted/private-network-access#uw-eigen-certificeringsinstantie-vertrouwen).
- Upload een certificaat voor elke statuspagina op een eigen domein: zonder certificaat vraagt de installatie het aan bij Let's Encrypt. Zie [Certificaten van statuspagina's](/docs/status-pages/branding-and-domains#ssl-certificaten).

## Overeind blijven bij grote drukte

Een statuspagina trekt de meeste bezoekers terwijl er iets plat ligt, wanneer de app het drukst is. De ingress-gateway neemt die last van de app over:

- **De microcache voor statuspagina's.** De gateway bewaart wat de app antwoordt over een statuspagina die voor iedereen openstaat, zo veel seconden als de app toestaat, beantwoordt de volgende bezoekers zelf, en blijft dat serveren terwijl de app opnieuw start of faalt. Hij bewaart niets van een privépagina, een pagina achter een wachtwoord of single sign-on, of een pagina met een IP-toelatingslijst, en niets wat met een `Authorization`-header wordt opgevraagd. De enige uitzondering is de ingesloten statusbadge van een pagina, die iedereen met de link mag zien: een badge die u uitzet, of waarvan u het token opnieuw genereert, blijft tot 3 minuten zichtbaar op de oude link. Hij staat standaard aan: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env`, of `nginx.statusPageProxyCache.enabled: false` in de Helm-chart, zet hem uit.
- **De eigen bestanden van de pagina's.** De gateway bewaart ook de scripts, stylesheets en lettertypen van de pagina's van OneUptime waarvan de namen met hun inhoud veranderen, en die de app iedereen een jaar laat bewaren, zodat de eerste bezoekers van een drukte ze van de gateway laden, ook terwijl de app opnieuw start.
- **Een rate limit per bezoekersadres.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env`, of `nginx.edgeRateLimit.enabled: true` in de Helm-chart, beperkt elk bezoekersadres tot 60 verzoeken per seconde op de openbare API's van statuspagina's en dashboards, plus 120 tegelijk daarbovenop, en antwoordt daarboven met `429`. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` en `NGINX_EDGE_RATE_LIMIT_BURST`, of `requestsPerSecond` en `burst`, wijzigen de getallen. Zet het alleen aan waar de gateway het eigen adres van elke bezoeker ziet: achter een proxy of load balancer die het verbergt, delen alle bezoekers één limiet. Zie [Adressen van bezoekers](/docs/installation/docker-compose#adressen-van-bezoekers), en `nginx.service.externalTrafficPolicy` in de Helm-chart.

## Bepalen wie zich aanmeldt

- **Single sign-on.** Meld mensen aan met SAML of OpenID Connect tegen uw identiteitsprovider, in elke editie: zie [SSO](/docs/identity/sso) en, voor alle projecten tegelijk, [Globale SSO](/docs/identity/global-sso). Een identiteitsprovider die PIV- of CAC-inloggegevens accepteert, brengt ze zo naar OneUptime.
- **Verplicht stellen.** Zet **SSO vereisen om aan te melden** aan voor de hele server in **Admin Dashboard > Instellingen > Single sign-on**: elk project vereist dan SSO van iedereen behalve hoofdbeheerders, en de aanmeldpagina biedt alleen SSO aan.
- **Inloglinks.** De inlogpagina biedt aan mensen een link te e-mailen die hen zonder hun wachtwoord aanmeldt; tweefactorauthenticatie blijft gelden. Zet **Inloggen met een gemailde link toestaan** uit onder **Admin Dashboard > Instellingen > Authenticatie** om de optie van de pagina te halen en al verstuurde links te stoppen. Zie [Inloggen met een gemailde link](/docs/introduction/your-account#inloggen-met-een-gemailde-link).
- **Twee factoren.** Wie zich met een wachtwoord aanmeldt, kan een authenticator-app of een beveiligingssleutel als tweede factor toevoegen.
- **Twee factoren voor hoofdbeheerders.** Zet **Tweefactorauthenticatie verplichten voor elke hoofdbeheerder** aan in **Admin Dashboard > Instellingen > Authenticatie**, en elke hoofdbeheerder die zich aanmeldt met een wachtwoord of een gemailde link, moet daarnaast een tweede stap doorlopen, ook wie later hoofdbeheerder wordt. Aanzetten meldt de hoofdbeheerders zonder tweede factor af, behalve in de sessie waarin het werd aangezet, en elk van hen stelt bij de volgende aanmelding een authenticator-app of een beveiligingssleutel in. Zolang het aanstaat, kan geen hoofdbeheerder die van zichzelf uitzetten. Hoofdbeheerders van wie het account door single sign-on is aangemaakt, worden overgeslagen: hun identiteitsprovider vraagt om de tweede factor. Alleen als ze zich aanmelden met een gemailde link, doorlopen ook zij een tweede stap.
- **Accounts.** Maak accounts aan en verwijder ze vanuit uw identiteitsprovider met [SCIM](/docs/identity/scim) (Enterprise Edition), zodat iemand die vertrekt de toegang verliest wanneer zijn account verdwijnt.
- **Uitnodigingssuggesties.** Terwijl mensen een adres typen om uit te nodigen, stelt OneUptime de eigen mensen van hun project voor, en biedt het elk account op de server alleen aan hoofdbeheerders aan. Laat **Elk account op deze server voorstellen** uit in **Admin Dashboard > Instellingen > Authenticatie** als de server meer dan één organisatie host: staat het aan, dan toont het iedereen die mensen voor een project mag uitnodigen de naam en het e-mailadres van elk account op de server.
- **Lid worden zonder uitnodiging.** Wie aan een team wordt toegevoegd, accepteert eerst een uitnodiging. Laat **Mensen zonder uitnodiging aan teams toevoegen** uit in **Admin Dashboard > Instellingen > Authenticatie** als de server meer dan één organisatie host: staat het aan, dan kan iedereen die mensen aan een team mag toevoegen elk account op de server in zijn project halen zonder de eigenaar ervan te vragen. Zie [Mensen zonder uitnodiging toevoegen](/docs/permissions/inviting-people#mensen-zonder-uitnodiging-toevoegen).
- **Sessies.** Beperk hoe lang een aanmelding duurt, en hoe lang die ongebruikt mag blijven, met [Sessieduur](/docs/self-hosted/session-length) (Enterprise Edition).
- **Minimale rechten.** Geef elke persoon, elk team en elke API-sleutel alleen de machtigingen die nodig zijn, en elke API-sleutel een vervaldatum. Zie [Gebruikers, teams en machtigingen](/docs/permissions/index).

### Een hoofdbeheerder weer binnenlaten

Een hoofdbeheerder die de tweede stap of het wachtwoord kwijt is, vraagt een andere hoofdbeheerder om die te resetten. De enige komt weer binnen met één opdracht, uitgevoerd waar OneUptime draait:

:::tabs
@tab Docker Compose
Vanuit de map waarin OneUptime is geïnstalleerd:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

De opdracht verwijdert de authenticator-apps, passkeys, beveiligingssleutels en back-upcodes van het account, beëindigt de sessies ervan en toont een link om een nieuw wachtwoord mee te kiezen. De link werkt één keer, binnen een dag, voor wie hem heeft. Werd er eerder om een tweede stap gevraagd, dan blijft dat zo: het account stelt bij de volgende aanmelding een nieuwe in. De opdracht werkt alleen voor hoofdbeheerders en wordt vastgelegd in het [auditlogboek](/docs/configuration/audit-logs) (Enterprise Edition) van hun projecten.

Bij de zelfstandige snelstart voert u `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` uit.

## Vastleggen wat er gebeurt

- Zet [Auditlogboeken](/docs/configuration/audit-logs) (Enterprise Edition) aan in elk project. Elke vermelding legt vast wie handelde, wat die met welke resource deed, en de wijziging; niemand kan een vermelding bewerken of verwijderen, en ze wordt 7 tot 180 dagen bewaard.
- Stuur vermeldingen naar uw SIEM, syslog-ontvanger of opslag terwijl ze worden vastgelegd, om ze langer te bewaren: zie [Export van auditlogboek](/docs/configuration/audit-log-export).
- Het auditlog van Kubernetes, en de logs van uw load balancer en nodes, komen van uw platform.

## Geheimen in uw geheimenkluis bewaren

Geef de chart de wachtwoorden en sleutels die hij nodig heeft als Kubernetes-secrets die u zelf maakt, via de `existingSecret`-waarden en `externalSecrets` van de chart, in plaats van in `values.yaml`. [Geheimen](/docs/self-hosted/secrets) somt ze allemaal op, wat het wijzigen ervan kapotmaakt, en hoe u ze roteert. Roteer `encryptionSecret` alleen met de rotatie-Job die die pagina beschrijft: alleen een nieuwe waarde maakt alle opgeslagen inloggegevens onleesbaar. Bewaar een kopie van `ENCRYPTION_SECRET` bij uw back-ups: een back-up die zonder die sleutel wordt teruggezet, leest alle inloggegevens die hij bevat als leeg.

### Geheimen uit bestanden lezen

Elk van deze instellingen kan in plaats daarvan uit een bestand komen. Stel `NAME_FILE` in op het pad van het bestand, zoals `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, en OneUptime leest `NAME` uit het bestand, zonder de spaties en regeleinden eromheen:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` en `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, en de wachtwoorden van Valkey: `VALKEY_PASSWORD` en `VALKEY_SENTINEL_PASSWORD`
- De e-mailgeheimen van de server: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` en `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` en `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, zoals voorheen

Zijn zowel `NAME` als `NAME_FILE` ingesteld, dan wint het bestand. Bij het starten noemt het log van OneUptime elke instelling die het uit een bestand las, en zegt het wanneer `NAME` een andere waarde had. Het logt nooit wat een bestand bevat. Een bestand dat het niet kan lezen, of een leeg bestand, laat het stoppen, en het log noemt de instelling en het bestand.

### Docker Compose

`config.env` bevat elk wachtwoord en elke sleutel van een Docker Compose-installatie, dus alleen de eigenaar ervan mag het kunnen lezen:

- `npm start` en het installatieprogramma maken `config.env` aan als alleen leesbaar en schrijfbaar voor de eigenaar (modus `600`). Dat doet `npm start` ook met een `config.env` die u zelf uit `config.example.env` hebt gekopieerd, voordat het de geheimen erin schrijft.
- `npm start` en `npm run doctor` waarschuwen voor een oudere `config.env` die andere gebruikers van de server kunnen lezen of wijzigen. Maak die privé met `npm run doctor -- --fix`, of met:

```bash
chmod 600 config.env
```

- Voer `npm start`, `npm run update`, `npm run doctor` en `npm run backup` uit als de gebruiker die eigenaar is van `config.env`, of als root. Een andere gebruiker kan een privé-`config.env` niet lezen: `npm start`, `npm run update` en `npm run doctor` stoppen, en zeggen van wie het bestand is en wat u moet uitvoeren. Om de installatie aan een andere gebruiker over te dragen, geeft u die het bestand met `sudo chown <user> config.env`.
- Geen enkele container leest `config.env`: `npm start` geeft de instellingen ervan aan Docker Compose. Een privé-`config.env` verandert niets voor OneUptime zelf.

Om een geheim helemaal buiten `config.env` te houden, geeft u het als Docker-secret aan de app. Voor `ENCRYPTION_SECRET`:

:::steps
### De sleutel in een bestand zetten

Schrijf de sleutel waarmee OneUptime draait naar een bestand dat alleen de app kan lezen. De app draait als UID 1000. Houd dezelfde sleutel: een nieuwe kan niet lezen wat OneUptime heeft versleuteld.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Het bestand aan de app geven

Maak `docker-compose.override.yml` aan naast `docker-compose.yml`, of voeg dit toe aan het uwe:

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

De ingress leest de sleutel alleen wanneer hij de app niet om zijn certificaten kan vragen.

### OneUptime naar het bestand laten wijzen

Maak in `config.env` `ENCRYPTION_SECRET` leeg en noem het bestand:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime opnieuw starten

```bash
npm start
```

De app zegt waar hij de sleutel las:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Hij toont `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Bewaar een kopie van de sleutel bij uw back-ups: `npm run backup` slaat de database op, en een teruggezette database heeft dezelfde `ENCRYPTION_SECRET` nodig.

Om een sleutel die in een bestand staat te roteren zonder de oude sleutel weer in `config.env` te zetten, kopieert u de oude sleutel naar een tweede geheimbestand, koppelt u dat voor de app en stelt u `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` in op het pad ervan zolang de rotatie loopt.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` en de `GLOBAL_EMAIL_`-geheimen gaan op dezelfde manier over, zonder de ingress: alleen de app leest ze. Houd `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` en `VALKEY_PASSWORD` in `config.env`: de ingress, de sondes, en de ClickHouse en Valkey die Docker Compose draait, lezen ze daar ook.

### Kubernetes

De chart geeft elke pod zijn geheimen uit Kubernetes-Secrets. Om ze in plaats daarvan uit uw geheimenkluis te lezen, koppelt u ze als bestanden met de [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) en de provider ervan voor uw kluis: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault of Google Secret Manager. Laat daarna `NAME_FILE` naar elk bestand wijzen.

Maak in de namespace van de release een `SecretProviderClass` met de naam `oneuptime-secrets` die de sleutel in een bestand met de naam `encryption-secret` zet. Voeg daarna toe aan `values.yaml`:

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

De `extraVolumes`, `extraVolumeMounts` en `extraEnv` op het hoogste niveau bereiken elke service die deze geheimen leest, zodat elke service dezelfde sleutel leest. De chart stelt `ENCRYPTION_SECRET` nog steeds in vanuit zijn Secret: het bestand wint, en het log van elke pod noemt het bestand bij het starten.

Om een sleutel die uit uw geheimenkluis is gekoppeld te roteren zonder de oude sleutel naar een Kubernetes-Secret te kopiëren, koppelt u de oude sleutel als een tweede bestand (zoals `/mnt/secrets/encryption-secret-previous`) en stelt u `encryptionSecretRotation.previousSecret.file` in op het pad ervan. De chart stelt `ENCRYPTION_SECRET_PREVIOUS_FILE` in op elke pod en op de rotatie-Job.

Met `ONEUPTIME_SECRET_FILE` lezen `helm test`, de doctor-CronJob en het CloudNativePG-back-uprapport de clustersleutel uit hetzelfde bestand, dus koppelt de chart het volume dat het bevat ook in hun pods. De twee CronJobs draaien onder eigen serviceaccounts, `<release>-doctor` en `<release>-postgresql-cnpg-backup-report`: een opslag die serviceaccounts op naam toelaat, moet ook deze toelaten.

Zet de sleutel waarmee de installatie draait in uw kluis. Een nieuwe sleutel kan niet lezen wat OneUptime heeft versleuteld. Dit toont de sleutel die de chart maakte:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Gebruik bij HashiCorp Vault de CSI-provider ervan. De Vault Agent Injector heeft annotaties op elke pod nodig, en die laat de chart u niet toevoegen. De wachtwoorden van de databases die de chart draait, blijven in de Secrets van de chart: de databases lezen ze daaruit.

## Gegevens in rust beschermen

OneUptime bewaart de configuratie en de takenwachtrijen in PostgreSQL, telemetrie in ClickHouse, en de cache in Valkey. Versleutel de volumes die ze gebruiken met uw opslagplatform. Maak er back-ups van, en test het terugzetten: de Enterprise Edition maakt back-ups van PostgreSQL en ClickHouse naar S3-compatibele opslag die u zelf beheert, zoals [Back-ups](/docs/installation/backups) beschrijft.

ClickHouse houdt ook eigen registraties bij. Het schrijft elke query die het uitvoert naar `system.query_log`, met de waarden ingevuld, en op de logniveaus `debug` en `trace` schrijft het de voorwaarden die het plant naar zijn serverlog en `system.text_log`. De beveiligingsscans versturen de woorden waarnaar ze zoeken zo dat geen van deze registraties ze bevat, op elk logniveau. De leesacties die de waarden van een persoon vergelijken, versturen die op dezelfde manier, en op een cluster blijven ze ook buiten de query die elke shard krijgt en opschrijft: een adres waarnaar iemand zoekt naast het token waarachter een opschoonregel het verbergt, de e-mails, adressen, URL's en hashes van een beveiligingszaak, de waarden die in threat intelligence worden opgezocht, de vermeldingen van een volglijst, de adressen waarvan het netwerkverkeer wordt gelezen, een metrieknaam die een waarde bevat, en de patronen van een gegevenstype, ook die van uzelf. Als u ClickHouse op zijn oudere analyzer zet (`enable_analyzer = 0`), kunnen de `trace`-regels van sommige versies, waaronder 24.8, nog steeds een waarde tonen die een van deze leesacties via een index opzoekt. Andere leesacties versturen hun waarden zoals ze zijn, zoals de tekst van een zoekopdracht in logs of een adres dat in een filter is getypt. De eigen ClickHouse van OneUptime logt op `warning` en bewaart zijn systeemlogs een beperkte tijd. Draait u uw eigen ClickHouse, doe dan hetzelfde: stel `<logger><level>warning</level></logger>` in, en een TTL op `system.query_log` en `system.text_log`, zoals de bestanden in [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) doen.

## Patchen

Controleer elke release voordat die draait, zoals [Beveiliging van de toeleveringsketen](/docs/self-hosted/supply-chain-security) laat zien, en lees de notities ervan in [Upgraden](/docs/installation/upgrading). OneUptime publiceert zijn beveiligingsadviezen op GitHub; op een netwerk zonder internettoegang kan de [updatecontrole](/docs/self-hosted/update-checks) ze uit een mirror lezen en uw hoofdbeheerders laten weten wanneer er een de versie raakt die u draait.

De ingress-gateway draait nginx, dat OneUptime in zijn `nginx`-image bouwt, zodat de beveiligingsfixes van nginx u bereiken in de releases van OneUptime. Om te zien welke nginx uw gateway draait (bij Docker Compose vanuit de map waarin u OneUptime hebt geïnstalleerd):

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

### Zet HTTP/2 uit totdat u kunt upgraden

De gateway spreekt HTTP/2 op de HTTPS-poort van het eigen adres van uw installatie alleen wanneer hij TLS voor dat adres zelf beëindigt, met een certificaat van Let's Encrypt (`PROVISION_SSL=true` bij Docker Compose, `ssl.provision: true` bij Kubernetes) of uw eigen certificaat (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), en zonder TLS op zijn poort voor OTLP via gRPC, 4317. Wanneer een eigen load balancer of ingress TLS ervoor beëindigt, spreekt de gateway op de HTTPS-poort alleen HTTP/1.1.

Wanneer nginx dus een kwetsbaarheid in HTTP/2 verhelpt en u OneUptime nog niet kunt upgraden, zet HTTP/2 dan uit op een gateway die TLS beëindigt. Upgraden is de oplossing, en deze instelling sluit HTTP/2 af totdat u kunt upgraden. Zo verhielp nginx 1.30.7 CVE-2026-123007 en CVE-2026-123633, waarmee iedereen die de gateway kan bereiken de workerprocessen ervan kon laten crashen, en er mogelijk code in kon laten draaien. Een gateway op een oudere nginx heeft ze allebei, en komt uit een release die deze instelling nog niet heeft: upgrade hem.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Maak daarna de containers opnieuw aan met de nieuwe `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Pas het daarna toe:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Het log van de gateway zegt dan `HTTP/2 is off`. Een verzoek dat om HTTP/2 vraagt, krijgt HTTP/1.1: dit toont `1.1` zolang HTTP/2 uit staat, en `2` zolang het aan staat.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Wat niet meer werkt.** OTLP via gRPC naar het adres van uw installatie. gRPC heeft HTTP/2 nodig, dus de gateway weigert de verbinding van een exporter, en de exporter meldt een TLS-fout over het applicatieprotocol. OTLP over HTTP blijft werken, en browsers schakelen over op HTTP/1.1.
- **Hoe lang het duurt.** Totdat u het terugzet: `NGINX_HTTP2=on`, of `nginx.http2: true` bij Kubernetes. Herstarts en upgrades houden de instelling vast, dus zet haar terug zodra uw gateway een gerepareerde nginx draait. Tot dan zeggen `npm start` en `npm run doctor` bij Docker Compose, en `helm install` en `helm upgrade` bij Kubernetes, dat HTTP/2 uit staat.
- **Wat het niet verhelpt.** Alles buiten HTTP/2. nginx 1.30.7 verhielp ook CVE-2026-118899, een denial of service via TLS 1.3 die elke HTTPS-listener met een certificaat bereikt, ook die van statuspagina's op een eigen domein. Alleen upgraden verhelpt dat.

## Cryptografie en FIPS 140

De images van OneUptime zijn geen FIPS 140-gevalideerde builds. De services ervan zijn gebouwd met de cryptografische bibliotheken die ze gebruiken, zoals OpenSSL en AWS-LC, en geen daarvan is een FIPS 140-gevalideerde module. PostgreSQL, ClickHouse en Valkey gebruiken hun eigen cryptografische bibliotheken. Uw nodes in FIPS-modus draaien verandert niets aan wat er in de containers draait.

Waar FIPS 140-gevalideerde cryptografie vereist is:

- Beëindig TLS van buiten het cluster bij een load balancer of ingress-controller die een gevalideerde module gebruikt, en houd het interne netwerk van het cluster binnen uw grenzen.
- Versleutel de volumes van de databases met de gevalideerde module van uw opslagplatform.
- Bespreek uw eisen met [OneUptime](mailto:sales@oneuptime.com).

### Post-kwantumcryptografie (hybride TLS 1.3-sleuteluitwisseling)

Wanneer de nginx-ingress van OneUptime TLS beëindigt (voor statuspagina's op eigen domeinen of voor het adres van uw installatie met `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), gebruikt deze standaard `TLSv1.2 TLSv1.3` en geeft voorrang aan hybride post-kwantum ML-KEM-sleuteluitwisselingsgroepen boven klassieke ECDHE-fallback:

- **Standaard hybride groepen:** `X25519MLKEM768`, `SecP256r1MLKEM768` en `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM gecombineerd met klassieke X25519 / NIST P-256 / P-384), met automatische fallback naar `X25519`, `prime256v1`, `secp384r1` en `secp521r1` voor clients die geen hybride groepen aanbieden.
- **Strikt TLS 1.3 of aangepaste groepen:** Stel `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` in Helm) in om TLS 1.2 uit te schakelen, of overschrijf `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` in Helm) om de OpenSSL-groepenlijst aan te passen. Verouderde protocollen (`TLSv1`, `TLSv1.1`, `SSLv3`) worden nooit geaccepteerd. De ingress biedt alleen de groepen aan die bekend zijn bij de OpenSSL waarmee zijn nginx is gelinkt, in uw volgorde, en zijn log noemt elke groep die hij heeft weggelaten, zoals de ML-KEM-groepen vóór OpenSSL 3.5, of een typefout: kent hij er geen enkele, dan biedt hij `auto` aan, de eigen keuze van OpenSSL.
- **Waarneembaarheid en verificatie:** Elke HTTPS-regel in het toegangslogboek van de ingress legt `tls_proto`, `tls_cipher` en `tls_group` (`$ssl_curve`) vast, zodat u kunt controleren hoeveel verkeer hybride ML-KEM onderhandelt ten opzichte van klassieke ECDHE. U kunt een live eindpunt ook testen met OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Dit beschermt TLS 1.3-sleutelovereenkomst tegen harvest-now, decrypt-later-verzameling. X.509-servercertificaten blijven klassiek (ECDSA/RSA) totdat publieke CA's en browsers post-kwantumhandtekeningen standaardiseren, en de bovenstaande FIPS 140-opmerking blijft van toepassing.

## Checklist

| Eis | Waar eraan wordt voldaan |
| --- | --- |
| Containers draaien zonder root, zonder escalatie van rechten, met geschrapte capabilities | De standaardwaarden van de Helm-chart, en `platform.preset: restricted` voor de databases en de globale Runner |
| Geen uitgaande verbindingen die niet nodig zijn | De air-gapped waarden, en uw netwerkbeleid |
| Versleuteld transport | TLS bij uw load balancer of ingress |
| Centrale aanmelding, meervoudige authenticatie | SSO met **SSO vereisen om aan te melden**, de factoren van uw identiteitsprovider |
| Levenscyclus van accounts | SCIM vanuit uw identiteitsprovider |
| Sessielimieten | Sessieduur |
| Manipulatiebestendig audittrail, centraal bewaard | Auditlogboeken en Export van auditlogboek |
| Software uit een bekende bron | Handtekeningen van de images en de chart, SBOM's, kwetsbaarheidsrapporten |
| Geheimen buiten leesbare bestanden gehouden | `config.env` alleen leesbaar voor de eigenaar; `NAME_FILE`-instellingen met Docker-secrets of een CSI-volume voor geheimen |
| FIPS 140-gevalideerde cryptografie | Uw load balancer, ingress en opslag, zoals hierboven |

## Volgende stappen

:::cards
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Elke familie van maatregelen, wat OneUptime afdekt, wat bij u blijft.
- [Beveiliging van de toeleveringsketen](/docs/self-hosted/supply-chain-security): Elke image en de chart controleren voordat ze draaien.
- [Air-gapped installatie](/docs/installation/air-gapped): Een release meenemen naar een netwerk zonder internet.
:::

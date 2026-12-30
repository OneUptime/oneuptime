# Hærdningsvejledning

Lås en selvhostet OneUptime ned til et reguleret eller air-gapped netværk: kør dens containere med de mindste rettigheder, de har brug for, hold dens trafik inden for din sikkerhedsgrænse, og slå de kontroller til, som sikkerhedsgennemgange spørger efter. Hvert afsnit nævner den indstilling, der gør det.

Der findes ingen DISA STIG for OneUptime. Denne vejledning følger det, som STIG- og SRG-gennemgange typisk kræver af en applikation på Kubernetes, og siger, hvor et krav opfyldes af din platform frem for af OneUptime. Din auditor afgør, hvad din driftsgodkendelse kræver.

:::cards
- [Mindst mulige rettigheder](#kør-containerne-med-mindst-mulige-rettigheder): Hvad hver container må, og hvilke der må mere og hvorfor.
- [Netværk](#hold-trafikken-inden-for-din-sikkerhedsgrænse): Ingen forbindelse ud af sig selv, og netværkspolitikker.
- [Identitet](#styr-hvem-der-logger-ind): Single sign-on for alle, to faktorer, sessionsgrænser.
- [FIPS 140](#kryptografi-og-fips-140): Hvad OneUptimes images bruger, og hvor et valideret modul hører hjemme.
:::

## Kør containerne med mindst mulige rettigheder

Helm-chartet giver hver container det, den har brug for, og ikke mere, uden at du skal indstille noget. OneUptimes tjenester kører som UID 1000, ingress-gatewayen som nginx' egen bruger og sonden som UID 65532. Ingen af dem kører som root, får flere rettigheder, mens den kører, eller har et token til Kubernetes-API'et. De kører under seccomp-profilen `RuntimeDefault` på et rodfilsystem, de ikke kan skrive til. Et namespace, der håndhæver Pod Security `baseline`, tager imod alle chartets pods.

Nogle containere beholder mere, med vilje:

| Container | Hvad den beholder | Hvorfor |
| --- | --- | --- |
| PostgreSQL og ClickHouse | De starter som root og skifter derefter til deres egen bruger. | For at give den bruger de data, en installation allerede har. |
| Global Runner | Retten til at skifte bruger | For at køre hvert trin som sin egen bruger. |

Sæt én værdi for også at fjerne det, som et namespace, der håndhæver Pod Security `restricted`, kræver. Hvert trin kører så som Runnerens egen bruger:

```yaml title="values.yaml"
platform:
  preset: restricted
```

På OpenShift sætter du `openshift` og på GKE Autopilot `gke-autopilot`. [Hvad hver container må](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) viser alle containere og deres bruger. Det, du sætter i en tjenestes egen `podSecurityContext` eller `containerSecurityContext`, går forud for chartets.

Chartet sætter med vilje ingen CPU-grænser. En container, der når sin grænse, bliver stoppet i resten af hver tiendedel af et sekund, også på en node uden belastning, og alle de forespørgsler, den er ved at besvare, venter. Sæt `<service>.resources.limits.cpu`, hvis en af dine politikker kræver dem.

## Hold trafikken inden for din sikkerhedsgrænse

- **Ingen forbindelse ud af sig selv.** Med værdierne i [Air-gapped installation](/docs/installation/air-gapped#installér-fra-dit-registry) opretter OneUptime ingen forbindelse ud af dit netværk, før nogen sætter en integration op. [Forbindelser ud af dit netværk](/docs/self-hosted/architecture#forbindelser-ud-af-dit-netværk) oplister hver af dem.
- **Netværkspolitikker.** Chartet opretter ingen `NetworkPolicy`. Skriv dine egne: tillad kun indgående trafik til ingress-gatewayen, lad tjenesterne nå hinanden, databaserne og din DNS, og afvis al anden udgående trafik. Tillad derefter udgående trafik til hver integration, du sætter op, f.eks. din mailserver.
- **Private adresser.** Bestem, hvad monitorer, webhooks og arbejdsgange må nå inde i dit netværk. Se [Adgang til privat netværk](/docs/self-hosted/private-network-access).
- Malwarescanning uden internetadgang: når du bruger den medfølgende ClamAV (`clamav.enabled: true` eller `COMPOSE_PROFILES=clamav`), sætter du `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) til et internt spejl med CVD-signaturer (med `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE` til HTTPS-spejle med en intern CA) eller sætter `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) med forudindlæste signaturer i `clamav.existingSignaturesPvc`, så ClamAV aldrig opretter forbindelse til `database.clamav.net`.

## Kryptér trafik under overførsel

- Afslut TLS for installationens adresse i din load balancer eller ingress med et certifikat fra din egen certifikatudsteder. Installationen bestiller kun et fra Let's Encrypt, når du slår `ssl.provision` til.
- Lad `ssl.skipVerification` være slået fra. Den slår certifikattjek fra for hvert kald, installationen foretager; stol i stedet på din interne certifikatudsteder med `ssl.trustedCaBundle`. Se [Stol på din egen certifikatudsteder](/docs/self-hosted/private-network-access#stol-på-din-egen-certifikatudsteder).
- Upload et certifikat til hver statusside på sit eget domæne: uden et bestiller installationen det fra Let's Encrypt. Se [Statussidecertifikater](/docs/status-pages/branding-and-domains#ssl-certifikater).

## Klar et stormløb

En statusside får flest besøgende, mens noget er nede, når appen har allermest at lave. Ingress-gatewayen tager den belastning fra appen:

- **Statussidens mikrocache.** Gatewayen gemmer det, appen svarer om en statusside, der er åben for alle, i de sekunder, appen tillader, svarer selv de næste besøgende og bliver ved med at levere det, mens appen genstarter eller fejler. Den gemmer intet fra en privat side, en side bag en adgangskode eller single sign-on eller en side med en IP-tilladelsesliste, og intet, der bliver bedt om med en `Authorization`-header. Den eneste undtagelse er en sides indlejrede statusbadge, som alle med dens link må se: en badge, du slår fra, eller hvis token du genererer igen, vises stadig på sit gamle link i op til 3 minutter. Den er slået til som standard: `NGINX_STATUS_PAGE_PROXY_CACHE=false` i `config.env` eller `nginx.statusPageProxyCache.enabled: false` i Helm-chartet slår den fra.
- **Sidernes egne filer.** Gatewayen gemmer også de scripts, stylesheets og skrifttyper i OneUptimes sider, hvis navne skifter med deres indhold, og som appen lader alle gemme i et år, så et stormløbs første besøg henter dem fra gatewayen, selv mens appen genstarter.
- **En hastighedsgrænse pr. besøgendes adresse.** `NGINX_EDGE_RATE_LIMIT=true` i `config.env` eller `nginx.edgeRateLimit.enabled: true` i Helm-chartet holder hver besøgendes adresse på 60 forespørgsler i sekundet mod de offentlige API'er til statussider og dashboards og 120 mere på én gang og svarer `429` ud over det. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` og `NGINX_EDGE_RATE_LIMIT_BURST`, eller `requestsPerSecond` og `burst`, ændrer tallene. Slå den kun til, hvor gatewayen ser hver besøgendes egen adresse: bag en proxy eller load balancer, der skjuler den, deler alle besøgende én grænse. Se [Besøgendes adresser](/docs/installation/docker-compose#besøgendes-adresser) og `nginx.service.externalTrafficPolicy` i Helm-chartet.

## Styr, hvem der logger ind

- **Single sign-on.** Log folk ind med SAML eller OpenID Connect mod din identitetsudbyder, i alle udgaver: se [SSO](/docs/identity/sso) og, for alle projekter på én gang, [Global SSO](/docs/identity/global-sso). En identitetsudbyder, der accepterer PIV- eller CAC-legitimationer, bringer dem til OneUptime på denne måde.
- **Kræv det.** Slå **Kræv SSO for at logge ind** til for hele serveren under **Admin Dashboard > Indstillinger > Single sign-on**: hvert projekt kræver så SSO af alle undtagen masteradministratorer, og loginsiden tilbyder kun SSO.
- **Login-links.** Loginsiden tilbyder at sende folk et link på e-mail, der logger dem ind uden deres adgangskode; tofaktorgodkendelse gælder stadig. Slå **Lad folk logge ind med et link sendt på e-mail** fra under **Admin Dashboard > Indstillinger > Godkendelse** for at fjerne tilbuddet fra siden og stoppe links, der allerede er sendt. Se [Log ind med et link sendt på e-mail](/docs/introduction/your-account#log-ind-med-et-link-sendt-på-e-mail).
- **To faktorer.** Folk, der logger ind med en adgangskode, kan tilføje en godkendelsesapp eller en sikkerhedsnøgle som anden faktor.
- **To faktorer for masteradministratorer.** Slå **Kræv tofaktorgodkendelse af alle masteradministratorer** til under **Admin Dashboard > Indstillinger > Godkendelse**, så skal hver masteradministrator, der logger ind med en adgangskode eller et link sendt på e-mail, gennemføre et andet trin, også en, der først bliver masteradministrator senere. Når den slås til, logges de masteradministratorer ud, der ikke har nogen, undtagen i den session, der slog den til, og hver af dem opsætter en godkendelsesapp eller en sikkerhedsnøgle, næste gang de logger ind. Mens den er slået til, kan ingen masteradministrator slå sin egen fra. Masteradministratorer, hvis konti blev oprettet med single sign-on, er udeladt: deres identitetsudbyder beder om den anden faktor. Kun når de logger ind med et link sendt på e-mail, gennemfører de også et andet trin.
- **Konti.** Opret og fjern konti fra din identitetsudbyder med [SCIM](/docs/identity/scim) (Enterprise Edition), så en, der stopper, mister adgangen, når kontoen forsvinder.
- **Forslag ved invitation.** Når folk skriver en adresse for at invitere, foreslår OneUptime folk fra deres eget projekt og tilbyder kun masteradministratorer alle konti på serveren. Lad **Foreslå alle konti på denne server** være slået fra under **Admin Dashboard > Indstillinger > Godkendelse**, hvis serveren huser mere end én organisation: slået til viser den alle, der må invitere folk til et projekt, navn og e-mail på hver konto på serveren.
- **Med uden invitation.** Den, der tilføjes til et team, accepterer først en invitation. Lad **Føj personer til teams uden invitation** være slået fra under **Admin Dashboard > Indstillinger > Godkendelse**, hvis serveren huser mere end én organisation: slået til kan alle, der må tilføje folk til et team, hente enhver konto på serveren ind i deres projekt uden at spørge dens ejer. Se [Tilføj personer uden invitation](/docs/permissions/inviting-people#tilføj-personer-uden-invitation).
- **Sessioner.** Begræns, hvor længe et login varer, og hvor længe det må stå ubrugt, med [Sessionslængde](/docs/self-hosted/session-length) (Enterprise Edition).
- **Mindst mulige rettigheder.** Giv hver person, hvert team og hver API-nøgle kun de tilladelser, de har brug for, og hver API-nøgle en udløbsdato. Se [Brugere, teams og tilladelser](/docs/permissions/index).

### Luk en masteradministrator ind igen

En masteradministrator, der har mistet sit andet trin eller sin adgangskode, beder en anden masteradministrator om at nulstille det. Den eneste lukkes ind igen derfra, hvor OneUptime kører, med én kommando:

:::tabs
@tab Docker Compose
Fra den mappe, OneUptime blev installeret i:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

Kommandoen fjerner kontoens godkendelsesapps, adgangsnøgler, sikkerhedsnøgler og backupkoder, afslutter dens sessioner og udskriver et link, hvor der kan vælges en ny adgangskode. Linket virker én gang, inden for et døgn, for den, der har det. Blev der bedt om et andet trin før, bliver der det stadig: Kontoen opsætter et nyt, næste gang den logger ind. Kommandoen virker kun for masteradministratorer og registreres i [auditloggen](/docs/configuration/audit-logs) (Enterprise Edition) for deres projekter.

På den selvstændige hurtigstart skal du køre `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrér, hvad der sker

- Slå [Auditlogs](/docs/configuration/audit-logs) (Enterprise Edition) til i hvert projekt. Hver post registrerer, hvem der handlede, hvad de gjorde ved hvilken ressource, og ændringen; ingen kan redigere eller slette en post, og den opbevares i 7 til 180 dage.
- Send poster til dit SIEM, din syslog-modtager eller dit lager, efterhånden som de registreres, for at beholde dem længere: se [Eksport af auditlog](/docs/configuration/audit-log-export).
- Kubernetes' auditlog og logs fra din load balancer og dine noder kommer fra din platform.

## Opbevar hemmeligheder i dit hemmelighedslager

Giv chartet de adgangskoder og nøgler, det har brug for, som Kubernetes-secrets, du selv opretter, gennem chartets `existingSecret`-værdier og `externalSecrets`, i stedet for i `values.yaml`. [Hemmeligheder](/docs/self-hosted/secrets) oplister hver af dem, hvad det ødelægger at ændre den, og hvordan du roterer den. Rotér kun `encryptionSecret` med det rotations-Job, siden beskriver: en ny værdi alene gør hver gemt loginoplysning ulæselig. Opbevar en kopi af `ENCRYPTION_SECRET` sammen med dine backups: en backup, der gendannes uden den, læser hver loginoplysning, den indeholder, som tom.

### Læs hemmeligheder fra filer

Hver af disse indstillinger kan i stedet komme fra en fil. Sæt `NAME_FILE` til filens sti, f.eks. `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, så læser OneUptime `NAME` fra filen, uden mellemrum og linjeskift omkring værdien:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` og `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD` og Valkeys adgangskoder: `VALKEY_PASSWORD` og `VALKEY_SENTINEL_PASSWORD`
- Serverens e-mailhemmeligheder: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` og `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` og `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, som før

Når både `NAME` og `NAME_FILE` er sat, vinder filen. Når OneUptime starter, nævner dens log hver indstilling, den læste fra en fil, og siger, når `NAME` havde en anden værdi. Den logger aldrig, hvad en fil indeholder. En fil, den ikke kan læse, eller en tom fil stopper den, og loggen nævner indstillingen og filen.

### Docker Compose

`config.env` indeholder hver adgangskode og nøgle i en Docker Compose-installation, så kun dens ejer bør kunne læse den:

- `npm start` og installationsprogrammet opretter `config.env`, så kun dens ejer kan læse og skrive den (tilstand `600`). Det gør `npm start` også med en `config.env`, du selv har kopieret fra `config.example.env`, før den skriver hemmelighederne ind i den.
- `npm start` og `npm run doctor` advarer om en ældre `config.env`, som andre brugere på serveren kan læse eller ændre. Gør den privat med `npm run doctor -- --fix` eller med:

```bash
chmod 600 config.env
```

- Kør `npm start`, `npm run update`, `npm run doctor` og `npm run backup` som den bruger, der ejer `config.env`, eller som root. En anden bruger kan ikke læse en privat `config.env`: `npm start`, `npm run update` og `npm run doctor` stopper og siger, hvis den er, og hvad der skal køres. For at overdrage installationen til en anden bruger giver du vedkommende filen med `sudo chown <user> config.env`.
- Ingen container læser `config.env`: `npm start` giver dens indstillinger videre til Docker Compose. En privat `config.env` ændrer intet for OneUptime selv.

For helt at holde en hemmelighed ude af `config.env` giver du den til appen som en Docker-secret. For `ENCRYPTION_SECRET`:

:::steps
### Læg nøglen i en fil

Skriv den nøgle, OneUptime kører med, i en fil, som kun appen kan læse. Appen kører som UID 1000. Behold den samme nøgle: en ny kan ikke læse det, OneUptime har krypteret.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Giv appen filen

Opret `docker-compose.override.yml` ved siden af `docker-compose.yml`, eller tilføj dette til din egen:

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

Ingressen læser kun nøglen, når den ikke kan spørge appen om sine certifikater.

### Peg OneUptime mod filen

Tøm `ENCRYPTION_SECRET` i `config.env`, og angiv filen:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Start OneUptime igen

```bash
npm start
```

Appen fortæller, hvor den læste nøglen:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Den udskriver `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Opbevar en kopi af nøglen sammen med dine backups: `npm run backup` gemmer databasen, og en gendannet database kræver den samme `ENCRYPTION_SECRET`.

For at rotere en nøgle, der ligger i en fil, uden at lægge den gamle nøgle tilbage i `config.env` kopierer du den gamle nøgle til endnu en hemmelighedsfil, monterer den for appen og sætter `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` til dens sti, mens rotationen kører.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` og hemmelighederne `GLOBAL_EMAIL_` flyttes på samme måde, uden ingressen: kun appen læser dem. Behold `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` og `VALKEY_PASSWORD` i `config.env`: ingressen, sonderne og den ClickHouse og Valkey, som Docker Compose kører, læser dem også derfra.

### Kubernetes

Chartet giver hver pod dens hemmeligheder fra Kubernetes-Secrets. For i stedet at læse dem fra dit hemmelighedslager monterer du dem som filer med [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) og dens provider til dit lager: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault eller Google Secret Manager. Peg derefter `NAME_FILE` mod hver fil.

Opret en `SecretProviderClass` ved navn `oneuptime-secrets` i releasens namespace, der lægger nøglen i en fil ved navn `encryption-secret`. Tilføj derefter til `values.yaml`:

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

`extraVolumes`, `extraVolumeMounts` og `extraEnv` på øverste niveau når hver tjeneste, der læser disse hemmeligheder, så hver af dem læser den samme nøgle. Chartet sætter stadig `ENCRYPTION_SECRET` fra sin Secret: filen vinder, og hver pods log nævner filen, når den starter.

For at rotere en nøgle, der er monteret fra dit hemmelighedslager, uden at kopiere den gamle nøgle til en Kubernetes-Secret monterer du den gamle nøgle som endnu en fil (for eksempel `/mnt/secrets/encryption-secret-previous`) og sætter `encryptionSecretRotation.previousSecret.file` til dens sti. Chartet sætter `ENCRYPTION_SECRET_PREVIOUS_FILE` på hver pod og på rotations-Jobbet.

Med `ONEUPTIME_SECRET_FILE` læser `helm test`, doctor-CronJobben og CloudNativePG-backuprapporten klyngenøglen fra den samme fil, så chartet monterer også det volume, der indeholder den, i deres pods. De to CronJobs kører som deres egne serviceaccounts, `<release>-doctor` og `<release>-postgresql-cnpg-backup-report`: et lager, der lukker serviceaccounts ind efter navn, skal også lukke dem ind.

Læg den nøgle, installationen kører med, i dit lager. En ny nøgle kan ikke læse det, OneUptime har krypteret. Dette udskriver den nøgle, chartet lavede:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Med HashiCorp Vault bruger du dens CSI-provider. Vault Agent Injector kræver annotationer på hver pod, og dem lader chartet dig ikke tilføje. Adgangskoderne til de databaser, chartet kører, bliver i chartets Secrets: databaserne læser dem derfra.

## Beskyt data i hvile

OneUptime gemmer konfigurationen og jobkøerne i PostgreSQL, telemetrien i ClickHouse og cachen i Valkey. Kryptér de volumes, de bruger, med din lagerplatform. Tag backup af dem, og test gendannelser: Enterprise Edition tager backup af PostgreSQL og ClickHouse til S3-kompatibelt lager, du selv kører, som [Sikkerhedskopier](/docs/installation/backups) beskriver.

ClickHouse fører også sine egne optegnelser. Den skriver hver forespørgsel, den kører, i `system.query_log` med dens værdier udfyldt, og på logniveauerne `debug` og `trace` skriver den de betingelser, den planlægger, i sin serverlog og `system.text_log`. Sikkerhedsscanningerne sender de ord, de leder efter, så ingen af disse optegnelser indeholder dem, på noget logniveau. De læsninger, der sammenligner en persons værdier, sender dem på samme måde, og i en klynge holdes de også ude af den forespørgsel, hver shard får tilsendt og skriver ned: en adresse, nogen søger efter, ved siden af det token, en scrub-regel skjuler den bag, en sikkerhedssags e-mails, adresser, URL'er og hashes, de værdier, der slås op i trusselsinformation, en overvågningslistes poster, de adresser, hvis netværkstrafik læses, et metriknavn, der indeholder en værdi, og en datatypes mønstre, også dine egne. Hvis du sætter ClickHouse til dens ældre analysator (`enable_analyzer = 0`), kan `trace`-linjerne i nogle versioner, blandt dem 24.8, stadig vise en værdi, som en af disse læsninger slår op via et indeks. Andre læsninger sender deres værdier, som de er, f.eks. teksten i en logsøgning eller en adresse, der skrives i et filter. OneUptimes egen ClickHouse logger på `warning` og beholder sine systemlogs i en begrænset tid. Hvis du kører din egen ClickHouse, så gør det samme: sæt `<logger><level>warning</level></logger>` og en TTL på `system.query_log` og `system.text_log`, som filerne i [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) gør.

## Sikkerhedsrettelser

Tjek hver udgivelse, før den kører, som [Forsyningskædesikkerhed](/docs/self-hosted/supply-chain-security) viser, og læs dens noter i [Opgradering](/docs/installation/upgrading). OneUptime offentliggør sine sikkerhedsmeddelelser på GitHub; på et netværk uden internetadgang kan [opdateringstjekket](/docs/self-hosted/update-checks) læse dem fra et spejl og give dine masteradministratorer besked, når en af dem berører den version, du kører.

Ingress-gatewayen kører nginx, som OneUptime bygger ind i sit `nginx`-image, så nginx' sikkerhedsrettelser når dig i OneUptimes udgivelser. Sådan ser du, hvilken nginx din gateway kører (på Docker Compose fra den mappe, du installerede OneUptime i):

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

### Slå HTTP/2 fra, indtil du kan opgradere

Gatewayen taler kun HTTP/2 på HTTPS-porten til din installations egen adresse, når den selv afslutter TLS for den adresse, med et certifikat fra Let's Encrypt (`PROVISION_SSL=true` på Docker Compose, `ssl.provision: true` på Kubernetes) eller dit eget (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), og uden TLS på sin port til OTLP over gRPC, 4317. Når din egen load balancer eller ingress afslutter TLS foran den, taler gatewayen kun HTTP/1.1 på HTTPS-porten.

Så når nginx retter en sårbarhed i HTTP/2, og du endnu ikke kan opgradere OneUptime, slår du HTTP/2 fra på en gateway, der afslutter TLS. Det er opgraderingen, der løser problemet, og denne indstilling lukker HTTP/2, indtil du kan. For eksempel rettede nginx 1.30.7 CVE-2026-123007 og CVE-2026-123633, som lod alle, der kan nå gatewayen, få dens worker-processer til at gå ned og muligvis køre kode i dem. En gateway med en ældre nginx har begge, og den kommer fra en udgivelse, der endnu ikke har denne indstilling: opgradér den.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Genskab derefter containerne med den nye `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Anvend den derefter:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Gatewayens log siger så `HTTP/2 is off`. En forespørgsel, der beder om HTTP/2, får HTTP/1.1: dette udskriver `1.1`, mens HTTP/2 er slået fra, og `2`, mens det er slået til.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Hvad der holder op med at virke.** OTLP over gRPC til din installations adresse. gRPC kræver HTTP/2, så gatewayen afviser en exporters forbindelse, og exporteren rapporterer en TLS-fejl om applikationsprotokollen. OTLP over HTTP virker fortsat, og browsere skifter til HTTP/1.1.
- **Hvor længe det varer.** Indtil du sætter det tilbage: `NGINX_HTTP2=on` eller `nginx.http2: true` på Kubernetes. Genstarter og opgraderinger bevarer det, så sæt det tilbage, når din gateway kører en rettet nginx. Indtil da siger `npm start` og `npm run doctor` på Docker Compose og `helm install` og `helm upgrade` på Kubernetes, at det er slået fra.
- **Hvad det ikke løser.** Alt uden for HTTP/2. nginx 1.30.7 rettede også CVE-2026-118899, et denial of service-angreb over TLS 1.3, der rammer hver HTTPS-listener med et certifikat, også dem til statussider på deres egne domæner. Kun en opgradering løser det.

## Kryptografi og FIPS 140

OneUptimes images er ikke FIPS 140-validerede builds. Dens tjenester er bygget med de kryptografiske biblioteker, de bruger, såsom OpenSSL og AWS-LC, og ingen af dem er et FIPS 140-valideret modul. PostgreSQL, ClickHouse og Valkey bruger deres egne kryptografiske biblioteker. At køre dine noder i FIPS-tilstand ændrer ikke, hvad der kører inde i containerne.

Hvor FIPS 140-valideret kryptografi er påkrævet:

- Afslut TLS udefra klyngen i en load balancer eller ingress controller, der bruger et valideret modul, og hold klyngens interne netværk inden for din sikkerhedsgrænse.
- Kryptér databasernes volumes med din lagerplatforms validerede modul.
- Tal med [OneUptime](mailto:sales@oneuptime.com) om dine krav.

### Post-kvante kryptografi (TLS 1.3 hybrid nøgleudveksling)

Når OneUptimes nginx-ingress afslutter TLS (til statussider på egne domæner eller din installations adresse med `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), bruger den som standard `TLSv1.2 TLSv1.3` og prioriterer post-kvante hybride ML-KEM-nøgleudvekslingsgrupper foran klassisk ECDHE-fallback:

- **Standard hybride grupper:** `X25519MLKEM768`, `SecP256r1MLKEM768` og `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM kombineret med klassisk X25519 / NIST P-256 / P-384), med automatisk fallback til `X25519`, `prime256v1`, `secp384r1` og `secp521r1` for klienter, der ikke annoncerer hybride grupper.
- **Streng TLS 1.3 eller brugerdefinerede grupper:** Sæt `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` i Helm) for at afvise TLS 1.2, eller tilsidesæt `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` i Helm) for at tilpasse OpenSSL-gruppelisten. Forældede protokoller (`TLSv1`, `TLSv1.1`, `SSLv3`) accepteres aldrig. Ingressen tilbyder kun de grupper, der kendes af den OpenSSL, dens nginx er linket med, i din rækkefølge, og dens log nævner dem, den har udeladt, for eksempel ML-KEM-grupperne før OpenSSL 3.5 eller en tastefejl: kender den ingen af dem, tilbyder den `auto`, OpenSSL's eget valg.
- **Observerbarhed og verifikation:** Hver HTTPS-linje i ingress-adgangsloggen registrerer `tls_proto`, `tls_cipher` og `tls_group` (`$ssl_curve`), så du kan revidere andelen af trafik, der forhandler hybrid ML-KEM frem for klassisk ECDHE. Du kan også teste et live endpoint med OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Dette beskytter TLS 1.3-nøgleudveksling mod harvest-now, decrypt-later-indsamling. X.509-servercertifikater forbliver klassiske (ECDSA/RSA), indtil offentlige CA'er og browsere standardiserer post-kvante signaturer, og FIPS 140-bemærkningen ovenfor gælder fortsat.

## Tjekliste

| Krav | Hvor det opfyldes |
| --- | --- |
| Containere kører uden root, uden eskalering af rettigheder, med capabilities fjernet | Helm-chartets standardværdier, og `platform.preset: restricted` for databaserne og den globale Runner |
| Ingen udgående forbindelser, der ikke er brug for | Værdierne til air-gapped installation og dine netværkspolitikker |
| Krypteret transport | TLS i din load balancer eller ingress |
| Centralt login, multifaktorgodkendelse | SSO med **Kræv SSO for at logge ind**, din identitetsudbyders faktorer |
| Kontoens livscyklus | SCIM fra din identitetsudbyder |
| Sessionsgrænser | Sessionslængde |
| Manipulationssikkert revisionsspor, opbevaret centralt | Auditlogs og eksport af auditlog |
| Software fra en kendt kilde | Signaturer på images og chart, SBOM'er, sårbarhedsrapporter |
| Hemmeligheder holdt ude af læsbare filer | `config.env` kun læsbar for dens ejer; `NAME_FILE`-indstillinger med Docker-secrets eller et CSI-volume til hemmeligheder |
| FIPS 140-valideret kryptografi | Din load balancer, ingress og dit lager, som ovenfor |

## Næste trin

:::cards
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Hver kontrolfamilie, hvad OneUptime dækker, hvad der forbliver dit ansvar.
- [Forsyningskædesikkerhed](/docs/self-hosted/supply-chain-security): Tjek hvert image og chartet, før de kører.
- [Air-gapped installation](/docs/installation/air-gapped): Bring en udgivelse ind i et netværk uden internet.
:::

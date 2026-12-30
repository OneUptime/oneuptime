# Herdingsveiledning

Lås ned en selvhostet OneUptime-installasjon for et regulert eller air-gapped nettverk: Kjør containerne med bare de rettighetene de trenger, hold trafikken innenfor sikkerhetsgrensen din, og slå på kontrollene som sikkerhetsgjennomganger spør etter. Hvert avsnitt nevner innstillingen som gjør det.

Det finnes ingen DISA STIG for OneUptime. Denne veiledningen følger det STIG- og SRG-gjennomganger vanligvis krever av en applikasjon på Kubernetes, og sier hvor et krav oppfylles av plattformen din i stedet for av OneUptime. Revisoren din avgjør hva godkjenningen din krever.

:::cards
- [Minst mulig rettigheter](#kjør-containerne-med-minst-mulig-rettigheter): Hva hver container får gjøre, og hvilke som får gjøre mer og hvorfor.
- [Nettverk](#hold-trafikken-innenfor-sikkerhetsgrensen-din): Ingen tilkobling ut på egen hånd, og nettverkspolicyer.
- [Identitet](#styr-hvem-som-logger-på): Enkel pålogging for alle, to faktorer, øktgrenser.
- [FIPS 140](#kryptografi-og-fips-140): Hva OneUptimes images bruker, og hvor en validert modul hører hjemme.
:::

## Kjør containerne med minst mulig rettigheter

Helm-chartet gir hver container det den trenger, og ikke mer, uten at du stiller inn noe. Tjenestene til OneUptime kjører som UID 1000, ingress-gatewayen som nginx sin egen bruker og sonden som UID 65532. Ingen av dem kjører som root, får flere rettigheter mens den kjører, eller har et token for Kubernetes-API-et. De kjører under seccomp-profilen `RuntimeDefault`, på et rotfilsystem de ikke kan skrive til. Et navnerom som håndhever Pod Security `baseline`, tar imot alle podene i chartet.

Noen containere beholder mer, med vilje:

| Container | Hva den beholder | Hvorfor |
| --- | --- | --- |
| PostgreSQL og ClickHouse | De starter som root og bytter så til sin egen bruker. | For å gi den brukeren dataene en installasjon allerede har. |
| Global Runner | Retten til å bytte bruker | For å kjøre hvert steg som sin egen bruker. |

Sett én verdi for å ta bort dette også, slik et navnerom som håndhever Pod Security `restricted`, krever. Hvert steg kjører da som Runnerens egen bruker:

```yaml title="values.yaml"
platform:
  preset: restricted
```

På OpenShift setter du `openshift`, og på GKE Autopilot `gke-autopilot`. [Hva hver container får gjøre](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) viser alle containerne og brukeren deres. Det du setter i en tjenestes egen `podSecurityContext` eller `containerSecurityContext`, går foran det chartet setter.

Chartet setter med vilje ingen CPU-grenser. En container som når grensen sin, blir stoppet i resten av hvert tidels sekund, også på en node uten belastning, og alle forespørslene den holder på å svare på, venter. Sett `<service>.resources.limits.cpu` hvis en av policyene dine krever dem.

## Hold trafikken innenfor sikkerhetsgrensen din

- **Ingen tilkobling ut på egen hånd.** Med verdiene i [Air-gapped installasjon](/docs/installation/air-gapped#installer-fra-registeret-ditt) oppretter ikke OneUptime noen tilkobling ut av nettverket ditt før noen setter opp en integrasjon. [Tilkoblinger ut av nettverket ditt](/docs/self-hosted/architecture#tilkoblinger-ut-av-nettverket-ditt) viser hver av dem.
- **Nettverkspolicyer.** Chartet oppretter ingen `NetworkPolicy`. Skriv dine egne: Tillat innkommende trafikk bare til ingress-gatewayen, la tjenestene nå hverandre, databasene og DNS-en din, og avvis all annen utgående trafikk. Tillat deretter utgående trafikk for hver integrasjon du setter opp, som e-postserveren din.
- **Private adresser.** Bestem hva monitorer, webhooks og arbeidsflyter kan nå inne i nettverket ditt. Se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).
- Skanning etter skadevare uten internettilgang: når du bruker den medfølgende ClamAV (`clamav.enabled: true` eller `COMPOSE_PROFILES=clamav`), setter du `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) til et internt speil med CVD-signaturer (med `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE` for HTTPS-speil med intern CA), eller setter `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) med forhåndslastede signaturer i `clamav.existingSignaturesPvc`, slik at ClamAV aldri kobler seg til `database.clamav.net`.

## Krypter trafikk under overføring

- Terminer TLS for installasjonens adresse på lastbalansereren eller ingressen din, med et sertifikat fra din egen sertifiseringsinstans. Installasjonen bestiller et fra Let's Encrypt bare når du slår på `ssl.provision`.
- La `ssl.skipVerification` være av. Den slår av sertifikatsjekkene for alle kall installasjonen gjør; stol heller på din interne sertifiseringsinstans, med `ssl.trustedCaBundle`. Se [Stol på din egen sertifiseringsinstans](/docs/self-hosted/private-network-access#stol-på-din-egen-sertifiseringsinstans).
- Last opp et sertifikat for hver statusside på et eget domene: Uten et slikt sertifikat bestiller installasjonen det fra Let's Encrypt. Se [Sertifikater for statussider](/docs/status-pages/branding-and-domains#ssl-sertifikater).

## Tål stor pågang

En statusside får flest besøkende mens noe er nede, akkurat når appen har mest å gjøre. Ingress-gatewayen tar den belastningen av appen:

- **Mikrohurtigbufferen for statussider.** Gatewayen tar vare på det appen svarer om en statusside som er åpen for alle, i de sekundene appen tillater, svarer de neste besøkende selv, og fortsetter å levere det mens appen starter på nytt eller svikter. Den tar ikke vare på noe fra en privat side, en side bak et passord eller enkel pålogging, eller en side med en IP-tillatelsesliste, og ingenting som er bedt om med en `Authorization`-header. Det eneste unntaket er det innebygde statusmerket til en side, som alle med lenken kan se: Et merke du slår av, eller som du genererer tokenet til på nytt, vises fortsatt på den gamle lenken i opptil 3 minutter. Den er på som standard: `NGINX_STATUS_PAGE_PROXY_CACHE=false` i `config.env`, eller `nginx.statusPageProxyCache.enabled: false` i Helm-chartet, slår den av.
- **Sidenes egne filer.** Gatewayen tar også vare på skriptene, stilarkene og skriftene til OneUptimes sider, filer som skifter navn når innholdet deres endres, og som appen lar hvem som helst beholde i et år, så de første besøkene i en pågang laster dem fra gatewayen, også mens appen starter på nytt.
- **En hastighetsgrense per besøksadresse.** `NGINX_EDGE_RATE_LIMIT=true` i `config.env`, eller `nginx.edgeRateLimit.enabled: true` i Helm-chartet, holder hver besøksadresse til 60 forespørsler i sekundet mot API-ene for offentlige statussider og dashbord, pluss 120 til på én gang, og svarer `429` utover det. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` og `NGINX_EDGE_RATE_LIMIT_BURST`, eller `requestsPerSecond` og `burst`, endrer tallene. Slå den bare på der gatewayen ser hver besøkendes egen adresse: Bak en proxy eller lastbalanserer som skjuler den, deler alle besøkende én grense. Se [Besøkendes adresser](/docs/installation/docker-compose#besøkendes-adresser), og `nginx.service.externalTrafficPolicy` i Helm-chartet.

## Styr hvem som logger på

- **Enkel pålogging.** La folk logge på med SAML eller OpenID Connect mot identitetsleverandøren din, i alle utgaver: se [SSO](/docs/identity/sso) og, for alle prosjekter på én gang, [Global SSO](/docs/identity/global-sso). En identitetsleverandør som godtar PIV- eller CAC-legitimasjon, bringer den inn i OneUptime på denne måten.
- **Krev det.** Slå på **Krev SSO for å logge på** for hele serveren under **Admin Dashboard > Innstillinger > Enkel pålogging**: Da krever hvert prosjekt SSO av alle unntatt hovedadministratorer, og påloggingssiden tilbyr bare SSO.
- **Innloggingslenker.** Innloggingssiden tilbyr å sende folk en lenke på e-post som logger dem inn uten passordet; tofaktorautentisering gjelder fortsatt. Slå av **La folk logge inn med en lenke på e-post** under **Admin Dashboard > Innstillinger > Autentisering** for å fjerne tilbudet fra siden og stoppe lenker som allerede er sendt. Se [Logg inn med en lenke på e-post](/docs/introduction/your-account#logg-inn-med-en-lenke-på-e-post).
- **To faktorer.** Folk som logger på med et passord, kan legge til en autentiseringsapp eller en sikkerhetsnøkkel som andre faktor.
- **To faktorer for hovedadministratorer.** Slå på **Krev tofaktorautentisering av alle hovedadministratorer** under **Admin Dashboard > Innstillinger > Autentisering**, så må hver hovedadministrator som logger på med et passord eller en lenke sendt på e-post, gjennomføre et andre trinn, også den som blir hovedadministrator senere. Når den slås på, logges hovedadministratorene uten en andre faktor ut, unntatt i økten som slo den på, og hver av dem setter opp en autentiseringsapp eller en sikkerhetsnøkkel neste gang de logger på. Så lenge den er på, kan ingen hovedadministrator slå av sin egen. Hovedadministratorer med kontoer som single sign-on har opprettet, utelates: Identitetsleverandøren deres ber om den andre faktoren. Bare når de logger på med en lenke sendt på e-post, gjennomfører også de et andre trinn.
- **Kontoer.** Opprett og fjern kontoer fra identitetsleverandøren din med [SCIM](/docs/identity/scim) (Enterprise Edition), så den som slutter, mister tilgangen når kontoen forsvinner.
- **Forslag ved invitasjon.** Mens folk skriver inn en adresse de vil invitere, foreslår OneUptime folk fra deres eget prosjekt, og tilbyr alle kontoer på serveren bare til hovedadministratorer. La **Foreslå alle kontoer på denne serveren** være av under **Admin Dashboard > Innstillinger > Autentisering** hvis serveren huser mer enn én organisasjon: Når den er slått på, viser den alle som kan invitere folk til et prosjekt, navnet og e-postadressen til alle kontoer på serveren.
- **Med uten invitasjon.** Den som legges til i et team, godtar først en invitasjon. La **Legg til personer i team uten invitasjon** være av under **Admin Dashboard > Innstillinger > Autentisering** hvis serveren huser mer enn én organisasjon: Når den er slått på, kan alle som får legge til folk i et team, hente en hvilken som helst konto på serveren inn i prosjektet sitt uten å spørre eieren. Se [Legg til personer uten invitasjon](/docs/permissions/inviting-people#legg-til-personer-uten-invitasjon).
- **Økter.** Begrens hvor lenge en pålogging varer, og hvor lenge den kan stå ubrukt, med [Øktlengde](/docs/self-hosted/session-length) (Enterprise Edition).
- **Minst mulig rettigheter.** Gi hver person, hvert team og hver API-nøkkel bare tillatelsene de trenger, og hver API-nøkkel en utløpsdato. Se [Tillatelser](/docs/permissions/index).

### Slipp en hovedadministrator inn igjen

En hovedadministrator som har mistet det andre trinnet eller passordet sitt, ber en annen hovedadministrator om å tilbakestille det. Den eneste slippes inn igjen derfra OneUptime kjører, med én kommando:

:::tabs
@tab Docker Compose
Fra mappen OneUptime ble installert i:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

Kommandoen fjerner kontoens autentiseringsapper, passnøkler, sikkerhetsnøkler og reservekoder, avslutter øktene og skriver ut en lenke for å velge et nytt passord. Lenken virker én gang, innen et døgn, for den som har den. Ble det bedt om et andre trinn før, blir det fortsatt det: Kontoen setter opp et nytt neste gang den logger på. Kommandoen virker bare for hovedadministratorer og registreres i [revisjonsloggen](/docs/configuration/audit-logs) (Enterprise Edition) for prosjektene deres.

På den frittstående hurtigstarten kjører du `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrer hva som skjer

- Slå på [Revisjonslogger](/docs/configuration/audit-logs) (Enterprise Edition) i hvert prosjekt. Hver oppføring registrerer hvem som handlet, hva de gjorde med hvilken ressurs, og endringen; ingen kan redigere eller slette en oppføring, og den beholdes i 7 til 180 dager.
- Send oppføringene til SIEM-et ditt, syslog-mottakeren eller lagringen din etter hvert som de registreres, for å beholde dem lenger: se [Eksport av revisjonslogg](/docs/configuration/audit-log-export).
- Revisjonsloggen til Kubernetes, og loggene fra lastbalansereren og nodene dine, kommer fra plattformen din.

## Oppbevar hemmeligheter i hemmelighetslageret ditt

Gi chartet passordene og nøklene det trenger som Kubernetes-Secrets du oppretter, gjennom chartets `existingSecret`-verdier og `externalSecrets`, i stedet for i `values.yaml`. [Hemmeligheter](/docs/self-hosted/secrets) viser hver av dem, hva som slutter å virke når den endres, og hvordan du roterer den. Roter `encryptionSecret` bare med rotasjons-Jobben siden beskriver: En ny verdi alene gjør all lagret legitimasjon uleselig. Oppbevar en kopi av `ENCRYPTION_SECRET` sammen med sikkerhetskopiene dine: Gjenopprettes en sikkerhetskopi uten den, leses all legitimasjon i den som tom.

### Les hemmeligheter fra filer

Hver av disse innstillingene kan i stedet komme fra en fil. Sett `NAME_FILE` til filens sti, som `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, så leser OneUptime `NAME` fra filen, uten mellomrommene og linjeskiftene rundt verdien:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` og `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, og passordene til Valkey: `VALKEY_PASSWORD` og `VALKEY_SENTINEL_PASSWORD`
- Serverens e-posthemmeligheter: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` og `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` og `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, som før

Når både `NAME` og `NAME_FILE` er satt, vinner filen. Ved oppstart nevner OneUptimes logg hver innstilling den leste fra en fil, og sier fra når `NAME` hadde en annen verdi. Den logger aldri hva en fil inneholder. En fil den ikke kan lese, eller en tom fil, stopper den, og loggen nevner innstillingen og filen.

### Docker Compose

`config.env` inneholder alle passord og nøkler i en Docker Compose-installasjon, så bare eieren bør kunne lese den:

- `npm start` og installasjonsprogrammet oppretter `config.env` slik at bare eieren kan lese og skrive i den (modus `600`). Det samme gjør `npm start` med en `config.env` du har kopiert fra `config.example.env` selv, før den skriver hemmelighetene inn i den.
- `npm start` og `npm run doctor` advarer om en eldre `config.env` som andre brukere på serveren kan lese eller endre. Gjør den privat med `npm run doctor -- --fix`, eller med:

```bash
chmod 600 config.env
```

- Kjør `npm start`, `npm run update`, `npm run doctor` og `npm run backup` som brukeren som eier `config.env`, eller som root. En annen bruker kan ikke lese en privat `config.env`: `npm start`, `npm run update` og `npm run doctor` stopper, og sier hvem den tilhører og hva du skal kjøre. For å overlate installasjonen til en annen bruker gir du vedkommende filen med `sudo chown <user> config.env`.
- Ingen container leser `config.env`: `npm start` gir innstillingene videre til Docker Compose. En privat `config.env` endrer ingenting for selve OneUptime.

For å holde en hemmelighet helt utenfor `config.env` gir du den til appen som en Docker-secret. For `ENCRYPTION_SECRET`:

:::steps
### Legg nøkkelen i en fil

Skriv nøkkelen OneUptime kjører med, inn i en fil som bare appen kan lese. Appen kjører som UID 1000. Behold den samme nøkkelen: En ny nøkkel kan ikke lese det OneUptime har kryptert.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Gi filen til appen

Opprett `docker-compose.override.yml` ved siden av `docker-compose.yml`, eller legg til dette i din egen:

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

Ingressen leser nøkkelen bare når den ikke kan spørre appen om sertifikatene sine.

### Pek OneUptime mot filen

I `config.env` tømmer du `ENCRYPTION_SECRET` og oppgir filen:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Start OneUptime på nytt

```bash
npm start
```

Appen sier hvor den leste nøkkelen fra:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Den skriver ut `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Oppbevar en kopi av nøkkelen sammen med sikkerhetskopiene dine: `npm run backup` lagrer databasen, og en gjenopprettet database trenger den samme `ENCRYPTION_SECRET`.

For å rotere en nøkkel som ligger i en fil, uten å legge den gamle nøkkelen tilbake i `config.env`, kopierer du den gamle nøkkelen til enda en hemmelighetsfil, monterer den for appen og setter `ENCRYPTION_SECRET_PREVIOUS_FILE` i `config.env` til stien til den mens rotasjonen kjører.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` og `GLOBAL_EMAIL_`-hemmelighetene flyttes på samme måte, uten ingressen: Bare appen leser dem. Behold `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` og `VALKEY_PASSWORD` i `config.env`: Ingressen, sondene, og ClickHouse og Valkey som Docker Compose kjører, leser dem også derfra.

### Kubernetes

Chartet gir hver pod hemmelighetene sine fra Kubernetes Secrets. For å lese dem fra hemmelighetslageret ditt i stedet monterer du dem som filer med [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) og leverandøren dens for lageret ditt: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault eller Google Secret Manager. Pek deretter `NAME_FILE` mot hver fil.

Opprett en `SecretProviderClass` med navnet `oneuptime-secrets` i navnerommet til releasen, som legger nøkkelen i en fil med navnet `encryption-secret`. Legg deretter til i `values.yaml`:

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

`extraVolumes`, `extraVolumeMounts` og `extraEnv` på toppnivå når hver tjeneste som leser disse hemmelighetene, så hver av dem leser den samme nøkkelen. Chartet setter fortsatt `ENCRYPTION_SECRET` fra sin Secret: Filen vinner, og loggen til hver pod nevner filen ved oppstart.

For å rotere en nøkkel som er montert fra hemmelighetslageret ditt, uten å kopiere den gamle nøkkelen til en Kubernetes-Secret, monterer du den gamle nøkkelen som enda en fil (for eksempel `/mnt/secrets/encryption-secret-previous`) og setter `encryptionSecretRotation.previousSecret.file` til stien til den. Chartet setter `ENCRYPTION_SECRET_PREVIOUS_FILE` på hver pod og på rotasjons-Jobben.

Med `ONEUPTIME_SECRET_FILE` leser `helm test`, doctor-CronJob-en og CloudNativePG-sikkerhetskopirapporten klyngenøkkelen fra den samme filen, så chartet monterer også volumet som inneholder den, i podene deres. De to CronJob-ene kjører som egne tjenestekontoer, `<release>-doctor` og `<release>-postgresql-cnpg-backup-report`: et lager som slipper inn tjenestekontoer etter navn, må slippe inn disse også.

Legg nøkkelen installasjonen kjører med, i lageret ditt. En ny nøkkel kan ikke lese det OneUptime har kryptert. Dette skriver ut nøkkelen chartet laget:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Med HashiCorp Vault bruker du CSI-leverandøren dens. Vault Agent Injector trenger annotasjoner på hver pod, noe chartet ikke lar deg legge til. Passordene til databasene chartet kjører, blir værende i chartets Secrets: Databasene leser dem derfra.

## Beskytt lagrede data

OneUptime holder konfigurasjonen og jobbkøene i PostgreSQL, telemetri i ClickHouse, og hurtigbufferen i Valkey. Krypter volumene de bruker, med lagringsplattformen din. Ta sikkerhetskopi av dem, og test gjenopprettinger: Enterprise Edition tar sikkerhetskopi av PostgreSQL og ClickHouse til S3-kompatibel lagring du drifter, som [Sikkerhetskopier](/docs/installation/backups) beskriver.

ClickHouse fører også egne registre. Den skriver hver spørring den kjører, inn i `system.query_log`, med verdiene fylt inn, og på loggnivåene `debug` og `trace` skriver den betingelsene den planlegger, inn i serverloggen sin og `system.text_log`. Sikkerhetsskanningene sender ordene de leter etter, slik at ingen av disse registrene inneholder dem, uansett loggnivå. Lesingene som sammenligner en persons verdier, sender dem på samme måte, og i en klynge holdes de også utenfor spørringen hver shard får tilsendt og skriver ned: en adresse noen søker etter, ved siden av tokenet en scrub-regel skjuler den bak, e-postene, adressene, URL-ene og hashene i en sikkerhetssak, verdiene som slås opp i trusseletterretning, oppføringene i en overvåkingsliste, adressene hvis nettverkstrafikk leses, et målingsnavn som inneholder en verdi, og mønstrene til en datatype, også dine egne. Hvis du setter ClickHouse til den eldre analysatoren (`enable_analyzer = 0`), kan `trace`-linjene i noen versjoner, blant dem 24.8, fortsatt vise en verdi som en av disse lesingene slår opp via en indeks. Andre lesinger sender verdiene sine som de er, som teksten i et loggsøk eller en adresse skrevet inn i et filter. OneUptimes egen ClickHouse logger på `warning` og beholder systemloggene sine i en begrenset tid. Hvis du kjører din egen ClickHouse, gjør det samme: Sett `<logger><level>warning</level></logger>`, og en TTL på `system.query_log` og `system.text_log`, slik filene i [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) gjør.

## Sikkerhetsoppdateringer

Sjekk hver utgivelse før den kjører, slik [Sikkerhet i forsyningskjeden](/docs/self-hosted/supply-chain-security) viser, og les notatene for den i [Oppgradering](/docs/installation/upgrading). OneUptime publiserer sikkerhetsmeldingene sine på GitHub; på et nettverk uten internettilgang kan [oppdateringssjekken](/docs/self-hosted/update-checks) lese dem fra et speil og si fra til hovedadministratorene dine når en av dem gjelder versjonen du kjører.

Ingress-gatewayen kjører nginx, som OneUptime bygger inn i `nginx`-imaget sitt, så sikkerhetsrettelsene til nginx når deg gjennom OneUptimes utgivelser. Slik ser du hvilken nginx gatewayen din kjører (på Docker Compose fra mappen du installerte OneUptime i):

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

### Slå av HTTP/2 til du kan oppgradere

Gatewayen snakker HTTP/2 på HTTPS-porten til installasjonens egen adresse bare når den selv terminerer TLS for den adressen, med et Let's Encrypt-sertifikat (`PROVISION_SSL=true` på Docker Compose, `ssl.provision: true` på Kubernetes) eller ditt eget (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), og uten TLS på porten for OTLP over gRPC, 4317. Når en egen lastbalanserer eller ingress terminerer TLS foran den, snakker gatewayen bare HTTP/1.1 på HTTPS-porten.

Så når nginx retter en sårbarhet i HTTP/2 og du ikke kan oppgradere OneUptime ennå, slår du av HTTP/2 på en gateway som terminerer TLS. Oppgradering er løsningen, og denne innstillingen stenger HTTP/2 til du kan. For eksempel rettet nginx 1.30.7 CVE-2026-123007 og CVE-2026-123633, som lot alle som kan nå gatewayen, krasje worker-prosessene dens, og muligens kjøre kode i dem. En gateway med en eldre nginx har begge, og kommer fra en utgivelse som ennå ikke har denne innstillingen: Oppgrader den.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Opprett deretter containerne på nytt med den nye `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Ta den deretter i bruk:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Gatewayens logg sier da `HTTP/2 is off`. En forespørsel som ber om HTTP/2, får HTTP/1.1: Dette skriver ut `1.1` mens HTTP/2 er av, og `2` mens det er på.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Hva som slutter å virke.** OTLP over gRPC til installasjonens adresse. gRPC trenger HTTP/2, så gatewayen avviser tilkoblingen fra en eksportør, og eksportøren rapporterer en TLS-feil om applikasjonsprotokollen. OTLP over HTTP fortsetter å virke, og nettlesere bytter til HTTP/1.1.
- **Hvor lenge det varer.** Til du setter den tilbake: `NGINX_HTTP2=on`, eller `nginx.http2: true` på Kubernetes. Omstarter og oppgraderinger beholder den, så sett den tilbake så snart gatewayen din kjører en rettet nginx. Inntil da sier `npm start` og `npm run doctor` på Docker Compose, og `helm install` og `helm upgrade` på Kubernetes, fra om at den er av.
- **Hva den ikke retter.** Alt utenfor HTTP/2. nginx 1.30.7 rettet også CVE-2026-118899, et tjenestenektangrep over TLS 1.3 som når hver HTTPS-lytter med et sertifikat, også dem for statussider på egne domener. Bare en oppgradering retter det.

## Kryptografi og FIPS 140

OneUptimes images er ikke FIPS 140-validerte bygg. Tjenestene til OneUptime er bygd med de kryptografiske bibliotekene de bruker, som OpenSSL og AWS-LC, og ingen av dem er en FIPS 140-validert modul. PostgreSQL, ClickHouse og Valkey bruker sine egne kryptografiske biblioteker. Å kjøre nodene dine i FIPS-modus endrer ikke det som kjører inne i containerne.

Der FIPS 140-validert kryptografi er påkrevd:

- Terminer TLS utenfra klyngen på en lastbalanserer eller ingress-kontroller som bruker en validert modul, og hold klyngens interne nettverk innenfor sikkerhetsgrensen din.
- Krypter databasenes volumer med den validerte modulen til lagringsplattformen din.
- Snakk med [OneUptime](mailto:sales@oneuptime.com) om kravene dine.

### Post-kvante kryptografi (TLS 1.3 hybrid nøkkelutveksling)

Når OneUptimes nginx-ingress terminerer TLS (for statussider på egne domener eller for installasjonens adresse med `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), bruker den som standard `TLSv1.2 TLSv1.3` og prioriterer post-kvante hybride ML-KEM-nøkkelutvekslingsgrupper foran klassisk ECDHE-fallback:

- **Standard hybride grupper:** `X25519MLKEM768`, `SecP256r1MLKEM768` og `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM kombinert med klassisk X25519 / NIST P-256 / P-384), med automatisk fallback til `X25519`, `prime256v1`, `secp384r1` og `secp521r1` for klienter som ikke annonserer hybride grupper.
- **Streng TLS 1.3 eller egendefinerte grupper:** Sett `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` i Helm) for å avvise TLS 1.2, eller overstyr `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` i Helm) for å tilpasse OpenSSL-gruppelisten. Utdaterte protokoller (`TLSv1`, `TLSv1.1`, `SSLv3`) godtas aldri. Ingressen tilbyr bare gruppene som er kjent for den OpenSSL-en nginx i ingressen er lenket med, i din rekkefølge, og loggen nevner dem den har utelatt, for eksempel ML-KEM-gruppene før OpenSSL 3.5, eller en skrivefeil: kjenner den ingen av dem, tilbyr den `auto`, OpenSSLs eget valg.
- **Observerbarhet og verifisering:** Hver HTTPS-linje i ingress-tilgangsloggen registrerer `tls_proto`, `tls_cipher` og `tls_group` (`$ssl_curve`), slik at du kan revidere hvor mye trafikk som forhandler hybrid ML-KEM kontra klassisk ECDHE. Du kan også teste et live endepunkt med OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Dette beskytter TLS 1.3-nøkkelavtaler mot harvest-now, decrypt-later-innsamling. X.509-serversertifikater forblir klassiske (ECDSA/RSA) inntil offentlige CA-er og nettlesere standardiserer post-kvante signaturer, og FIPS 140-merknaden ovenfor gjelder fortsatt.

## Sjekkliste

| Krav | Hvor det oppfylles |
| --- | --- |
| Containere kjører uten root, uten rettighetseskalering, med Linux-funksjoner fjernet | Standardverdiene i Helm-chartet, og `platform.preset: restricted` for databasene og den globale Runneren |
| Ingen utgående tilkoblinger som ikke trengs | Air-gapped-verdiene, og nettverkspolicyene dine |
| Kryptert transport | TLS på lastbalansereren eller ingressen din |
| Sentral pålogging, flerfaktorautentisering | SSO med **Krev SSO for å logge på**, faktorene til identitetsleverandøren din |
| Livssyklus for kontoer | SCIM fra identitetsleverandøren din |
| Øktgrenser | Øktlengde |
| Manipulasjonssikkert revisjonsspor, lagret sentralt | Revisjonslogger og Eksport av revisjonslogg |
| Programvare fra en kjent kilde | Signaturer for images og chart, SBOM-er, sårbarhetsrapporter |
| Hemmeligheter holdt utenfor lesbare filer | `config.env` som bare eieren kan lese; `NAME_FILE`-innstillinger med Docker-secrets eller et CSI-volum for hemmeligheter |
| FIPS 140-validert kryptografi | Lastbalansereren, ingressen og lagringen din, som ovenfor |

## Neste steg

:::cards
- [NIST SP 800-53-kartlegging](/docs/self-hosted/nist-800-53): Hver kontrollfamilie, hva OneUptime dekker, og hva som forblir ditt ansvar.
- [Sikkerhet i forsyningskjeden](/docs/self-hosted/supply-chain-security): Sjekk hvert image og chartet før de kjører.
- [Air-gapped installasjon](/docs/installation/air-gapped): Ta en utgivelse over til et nettverk uten internett.
:::

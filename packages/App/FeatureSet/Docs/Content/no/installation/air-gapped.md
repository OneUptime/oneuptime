# Air-gapped installasjon

Installer OneUptime på en Kubernetes-klynge som ikke har noen rute til internett, eller på en egen server med [Docker Compose](#docker-compose). Du tar imagene til en utgivelse og det signerte Helm-chartet over, peker chartet mot ditt eget register og lisensierer Enterprise Edition offline. Imagene og chartet er de samme som i alle andre installasjoner: Det finnes ingen egen air-gapped-utgave.

:::cards
- [Ta utgivelsen over](#ta-utgivelsen-over): Ett skript lagrer hvert image og chartet, og laster dem inn i registeret ditt.
- [Installer fra registeret ditt](#installer-fra-registeret-ditt): Verdiene som peker chartet innover.
- [Lisensier Enterprise Edition offline](#lisensier-enterprise-edition-offline): Et signert token, verifisert inne i installasjonen.
- [Det som fortsatt når ut](#det-som-fortsatt-når-ut): Hver tilkobling som er igjen, og hva du bruker i stedet.
- [Docker Compose](#docker-compose): Installer og oppdater én enkelt server fra en pakke, eller fra ditt eget register.
:::

## Før du begynner

- **En tilkoblet maskin** som når internett, med [Helm 3](https://helm.sh/docs/intro/install/) og ett av `crane`, `skopeo` eller `docker` for å kopiere images.
- **Et register inne i det isolerte nettverket** som klyngen din henter fra, og en pull secret i Kubernetes for det hvis det ber om legitimasjon.
- **En maskin inne i det isolerte nettverket** som når det registeret, med det samme verktøyet for images, og `helm` og `kubectl` for klyngen.

## Ta utgivelsen over

:::steps
### Last ned skriptet

På den tilkoblede maskinen laster du ned skriptet som alle OneUptime-installasjoner leverer, også OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Se hva utgivelsen kjører

```bash
bash air-gap.sh images --version 14.0.102
```

Den laster ned chartet til utgivelsen og skriver ut hvert image den kjører: OneUptimes egne, og imagene for PostgreSQL, ClickHouse og Valkey som chartet installerer. Legg til `--values values.yaml` så imagene for alt verdiene dine slår på, som PgBouncer, vLLM eller databaseoperatorene, også blir listet opp, og `--edition enterprise` for Enterprise Edition.

### Sjekk signaturene

Mens Sigstore fortsatt kan nås, sjekker du at hvert image og chartet er de OneUptime publiserte: se [Sikkerhet i forsyningskjeden](/docs/self-hosted/supply-chain-security).

### Lagre pakken

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Den skriver mappen `oneuptime-air-gap-14.0.102`: hvert image som en fil, chartet med signaturen sin, `diagnose.sh`, som sjekker installasjonen når den kjører, og `SHA256SUMS`, en kontrollsum for hver fil. Den lagrer `linux/amd64`-images; legg til `--platform linux/arm64` for en Arm-klynge.

### Ta mappen over

Kopier hele mappen inn i det isolerte nettverket, slik nettverket ditt tillater. Ingenting i den trenger internett på den andre siden.

### Push den inn i registeret ditt

På maskinen inne i det isolerte nettverket:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Den sjekker først hver fil mot `SHA256SUMS` og stopper uten å pushe noe hvis en av dem avviker. Deretter pusher den hvert image inn i registeret ditt med samme navn og tag, og skriver ut verdiene som peker chartet mot det. Legg til `--insecure` hvis `crane` eller `skopeo` skal nå et register med et sertifikat de ikke stoler på.
:::

## Installer fra registeret ditt

Disse verdiene flytter hvert image til registeret ditt med én innstilling, `global.imageRegistry`, og slår av hver tilkobling OneUptime oppretter på egen hånd:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Innstilling | Hva den gjør |
| --- | --- |
| `global.imageRegistry` | Henter OneUptimes images (blant dem Runnerens, som chartets kubectl-jobber også kjører) og imagene for PostgreSQL, ClickHouse, Valkey, PgBouncer og vLLM fra registeret ditt, under navnene `air-gap.sh push` brukte. |
| `image.tag` | Låser utgivelsen du tok over. |
| `imagePullSecrets` | Gir hver pod som chartet kjører, pull secret-en for registeret ditt. |
| `updateCheck.disabled` | Stopper den daglige sjekken mot GitHubs API etter nye utgivelser og sikkerhetsmeldinger. Se [Oppdaterings- og sikkerhetskontroller](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stopper den daglige innsjekkingen hos `oneuptime.com`, og tilbudet i registreringsskjemaet om e-poster om nye utgivelser derfra. |
| `dnsConfig.nameservers` | Utelater de offentlige DNS-serverne sondene faller tilbake på, så hvert oppslag holder seg på din egen DNS. |
| `probes.one.internetAccessCheckEnabled` | Hindrer sonden i å spørre kjente nettsteder, for eksempel `google.com`, om den fortsatt når internett: Den rapporterer hver mislykket sjekk som den er. På en [egendefinert sonde](/docs/probe/custom-probe) inne i det isolerte nettverket setter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Lar monitorer og webhooks nå private adresser, som alle adresser inne i det isolerte nettverket er. Se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access). |

For Enterprise Edition legger du til `type: enterprise-edition` under `image`. Installer deretter fra chartet i pakken:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` lar et image hvis navn allerede inneholder et register, være som det er, som `ghcr.io/cloudnative-pg/postgresql` fra CloudNativePG. `air-gap.sh push` lister opp disse imagene: Sett verdien som navngir hvert av dem, som `postgresOperator.cnpg.imageName`, til kopien i registeret ditt. Operatorene chartet kan installere (KEDA, CloudNativePG og ClickHouse-operatoren fra Altinity), tar registeret sitt fra sine egne verdier.

## Lisensier Enterprise Edition offline

En Enterprise Edition-installasjon uten rute ut aktiveres med et signert lisenstoken i stedet for en lisensnøkkel. En hovedadministrator leser **Instans-ID** på **Admin Dashboard > Innstillinger > Lisens**, og OneUptime utsteder et token for den instansen. Installasjonen verifiserer tokenet mot signeringsnøklene som er bygd inn i utgivelsen, og kontakter aldri OneUptime. Se [Offline aktivering](/docs/self-hosted/enterprise#offline-aktivering-installasjoner-uten-nettverkstilgang).

## Oppgrader

Oppgraderinger går samme vei. Lagre pakken for den neste utgivelsen med `air-gap.sh save --version`, ta den over, push den, endre `image.tag`, og les notatene for den utgivelsen i [Oppgradering](/docs/installation/upgrading) før du kjører `helm upgrade` med det nye chartet. Chartet kjører databasemigreringene i en egen jobb, inne i klyngen din.

## Docker Compose

En server som kjører OneUptime med [Docker Compose](/docs/installation/docker-compose), tar hver utgivelse over i en egen pakke: hvert image compose-filene kjører, blant dem imagene til databasene og sikkerhetskopiene, og utgivelsens filer, som `npm start` og `npm run update` kjører. Det samme skriptet lagrer den på den tilkoblede maskinen og laster den inn på serveren. På den tilkoblede maskinen trenger det git og et verktøy for images, ikke Helm; serveren trenger det alle Docker Compose-installasjoner trenger: Docker med Docker Compose, git og Node.js.

:::steps
### Lagre utgivelsen

På den tilkoblede maskinen:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Den skriver mappen `oneuptime-air-gap-14.0.102`: hvert image som en fil, utgivelsens filer som et git-repositorium som inneholder bare den ene utgivelsen, og `SHA256SUMS`. Legg til `--edition enterprise` for Enterprise Edition, og `--platform linux/arm64` for en Arm-server. `--source` tar utgivelsens filer fra din egen kopi av OneUptime-repositoriet i stedet for fra GitHub.

### Ta den over

Kopier hele mappen til serveren, slik nettverket ditt tillater.

### Installer den

På serveren:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Den sjekker først hver fil mot `SHA256SUMS`, og stopper uten å endre noe hvis en av dem avviker. Deretter laster den hvert image inn i Docker under navnet compose-filene kjører det med, sjekker ut utgivelsens filer i den nye mappen `oneuptime`, og skriver `config.env` for den, med `APP_TAG` satt til utgivelsen. Sett `HOST` der og innstillingene nedenfor, og start så OneUptime: `cd oneuptime && npm start`.
:::

Disse innstillingene i `config.env` slår av hver tilkobling OneUptime oppretter på egen hånd, slik chartverdiene ovenfor gjør:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Tilkoblingene som er igjen, er dem under [Det som fortsatt når ut](#det-som-fortsatt-når-ut). Innstillingene for dem står også i `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` for innlogging med MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` for sjekk av tilbakekalte sertifikater, og `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` eller `CLAMAV_HOST` for ClamAV.

### Oppdater fra en pakke

Lagre den neste utgivelsen på samme måte, ta mappen over, og kjør i installasjonens mappe:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Før den endrer noe, sjekker `npm run update` hver fil i pakken mot `SHA256SUMS`, og at pakken inneholder utgaven denne installasjonen kjører, for prosessoren til denne serveren. Deretter tar den utgivelsens filer fra pakken i stedet for fra GitHub, gjennom sjekkene hver oppdatering gjør: vernet mot å hoppe over en hovedversjon, sikkerhetskopien og plassen på disken. Den laster imagene inn i Docker før filene flyttes, hopper over `docker compose pull`, setter `APP_TAG` til utgivelsen og starter den. Les utgivelsesnotatene i [Oppgradering](/docs/installation/upgrading) først, og gå én hovedversjon om gangen, med en pakke for hver. `npm run rollback` går tilbake på samme måte, fra pakken til utgivelsen den går tilbake til: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Når `npm run update` ikke når GitHub og ikke har noen pakke, sier den fra, og hvordan du oppdaterer fra en, og endrer ingenting.

### Bruk ditt eget register

For å hente fra et register inne i det isolerte nettverket i stedet, pusher du pakken inn i det, som for chartet:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Sett deretter `IMAGE_REGISTRY` i `config.env` til registeret, slik `push` skriver det ut:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose henter da hvert image fra det, også databasenes, under navnene Docker Hub gir dem, som `registry.example.com/oneuptime/app:14.0.102` og `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` og kopieringen av sikkerhetskopiene bort fra serveren henter sine derfra også. Et register med en sti, som `registry.example.com:5000/oneuptime`, virker på samme måte. Når den er tom, kommer imagene fra Docker Hub.

Utgivelsens filer kommer fortsatt over i pakken dens: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` tar dem derfra og laster inn imagene under navnene i registeret ditt også, så ingenting hentes. Med et speil av OneUptime-repositoriet inne i det isolerte nettverket som installasjonens `origin` tar `npm run update` filene fra speilet og henter imagene fra registeret ditt, når du har pushet utgivelsen dit.

## Det som fortsatt når ut

Med verdiene ovenfor oppretter ikke OneUptime noen tilkobling ut av nettverket ditt på egen hånd. Det som er igjen, når ut bare når noen setter det opp eller bruker det:

| Tilkobling | Når | Inne i det isolerte nettverket |
| --- | --- | --- |
| Push i mobilappen | Noen logger inn i OneUptime-mobilappen på denne serveren: Push går gjennom OneUptimes push-relé på `oneuptime.com`, eller gjennom Expo med ditt eget token. | Varsle folk via e-post, webhook eller en chatserver på nettverket ditt i stedet. Se [Push-varslinger](/docs/self-hosted/push-notifications). På en Android-telefon kan appen få varslene sine gjennom en push-server du drifter selv: se [Nå telefoner uten Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush). For å varsle folk på telefonen uten internettilgang og uten APNs/FCM kan du også publisere direkte til en intern MQTT-broker med Enterprise Editions [egendefinerte varslingskanaler](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport). Bruk det sammen med [malen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) for å varsle på Android-enheter som administreres med MDM: malen er ren Kotlin, kan revideres og bruker ikke Google Mobile Services. |
| DNSSEC-sjekker i DNS-monitorer | En DNS-monitor uten egen DNS-server sjekker DNSSEC mot `8.8.8.8`. | Gi hver DNS-monitor din egen DNS-server. |
| Domenemonitorer | De leser registreringsdata fra RDAP-serverne til registrene, som finnes gjennom IANA. | Utelat domenemonitorer. |
| Sjekk av tilbakekalte sertifikater | For en monitor av en `https`-adresse spør sonden utstederen av sertifikatet om den har tilbakekalt det, på adressen sertifikatet oppgir. | Behold den for sertifikater fra din egen sertifikatutsteder, som svarer inne i det isolerte nettverket. For sertifikater fra en offentlig utsteder setter du `probes.one.certificateRevocationCheckEnabled: false`: ellers venter sonden noen sekunder på hver utsteder den ikke når. |
| Innlogging med MCP | En MCP-klient som oppgir metadataene sine med en adresse, leses fra den adressen. | Sett `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Sertifikater | Installasjonen bestiller et sertifikat fra Let's Encrypt for sin egen adresse når du slår på `ssl.provision`, og for en statussides eget domene som ikke har fått et lastet opp. | Lever installasjonens egen adresse med ditt eget sertifikat, fra `ssl.certificate.existingSecret` (se [Bruk ditt eget sertifikat](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), og last opp et sertifikat for domenet til hver statusside. For å stole på interne PKI-CA-er i OneUptime, ClickHouse S3/Ceph/MinIO-sikkerhetskopier og kald lagring samt SIP Voice Gateway uten å deaktivere TLS-verifisering, setter du `ssl.trustedCaBundle` i Helm eller `TRUSTED_CA_CERTIFICATES_FILE` i Docker Compose. |
| Skanning etter skadevare | Med `clamav.enabled` laster chartets ClamAV ned signaturene sine fra `database.clamav.net` når den starter, og holder dem oppdatert. | Pek `clamav.privateMirror` mot et internt speil med CVD-signaturer (med `ssl.trustedCaBundle` for HTTPS-speil med intern CA), sett `clamav.disableFreshclam: true` med forhåndslastede signaturer i `clamav.existingSignaturesPvc`, eller kjør din egen ClamAV-daemon og sett `clamav.host` til adressen dens. På Docker Compose setter du `CLAMAV_PRIVATE_MIRROR` eller `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrasjoner | E-post, SMS og anrop, Slack og Microsoft Teams, hostede AI-modeller: hver bare når du har satt den opp. | Bruk din egen e-postserver, en [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway) og en [modell du kjører selv](/docs/ai/llm-provider). |

[Tilkoblinger ut av nettverket ditt](/docs/self-hosted/architecture#tilkoblinger-ut-av-nettverket-ditt) viser hver tilkobling en selvhostet installasjon oppretter, med siden for hver av dem.

## Feilsøking

:::details push stopper med "does not match SHA256SUMS"
En fil ble endret på veien over. Kopier mappen på nytt; `push` pusher ingenting før hver fil stemmer. `load` og `npm run update` stopper på samme måte, før de laster inn et image eller endrer en fil.
:::

:::details Podene blir stående i ImagePullBackOff
Sjekk at `imagePullSecrets` navngir en Secret som finnes i navnerommet til releasen, og at `kubectl describe pod` viser et image under registeret ditt. Et image som fortsatt navngir et annet register, er et `global.imageRegistry` lar stå som det er skrevet: se merknaden under [Installer fra registeret ditt](#installer-fra-registeret-ditt).
:::

:::details Noe annet virker ikke
Kjør pakkens `diagnose.sh` på en datamaskin der `kubectl` når klyngen: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Den sjekker podene, databasene og adressen folk åpner, og sier hva som må rettes. Se [Sjekk installasjonen din](/docs/installation/kubernetes#sjekk-installasjonen-din).
:::

## Neste steg

:::cards
- [Sikkerhet i forsyningskjeden](/docs/self-hosted/supply-chain-security): Sjekk hvert image og chartet før de krysser over.
- [Herdingsveiledning](/docs/self-hosted/hardening): Lås ned installasjonen for et regulert nettverk.
- [NIST SP 800-53-kartlegging](/docs/self-hosted/nist-800-53): Hva OneUptime dekker, og hva som forblir ditt ansvar.
- [Enterprise Edition](/docs/self-hosted/enterprise): Utgaver, lisensiering og offline aktivering.
:::

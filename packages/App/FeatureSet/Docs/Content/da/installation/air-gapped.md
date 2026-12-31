# Air-gapped installation

Installér OneUptime på en Kubernetes-klynge, der ikke har nogen rute til internettet, eller på en server for sig med [Docker Compose](#docker-compose). Du bringer en udgivelses images og dens signerede Helm-chart over, peger chartet mod dit eget registry og licenserer Enterprise Edition offline. Images og chartet er de samme som i alle andre installationer: der findes ingen særskilt air-gapped-udgave.

:::cards
- [Bring udgivelsen over](#bring-udgivelsen-over): Ét script gemmer hvert image og chartet og lægger dem ind i dit registry.
- [Installér fra dit registry](#installér-fra-dit-registry): De værdier, der peger chartet indad.
- [Licensér Enterprise Edition offline](#licensér-enterprise-edition-offline): Et signeret token, der verificeres inde i installationen.
- [Hvad der stadig forbinder sig udad](#hvad-der-stadig-forbinder-sig-udad): Hver forbindelse, der er tilbage, og hvad du kan bruge i stedet.
- [Docker Compose](#docker-compose): Installér og opdatér en enkelt server fra en pakke eller fra dit eget registry.
:::

## Før du begynder

- **En forbundet maskine**, der når internettet, med [Helm 3](https://helm.sh/docs/intro/install/) og en af `crane`, `skopeo` eller `docker` til at kopiere images.
- **Et registry inde i det isolerede netværk**, som din klynge henter fra, og en pull-secret til Kubernetes til det, hvis det kræver loginoplysninger.
- **En maskine inde i det isolerede netværk**, der når det registry, med det samme image-værktøj og `helm` og `kubectl` til klyngen.

## Bring udgivelsen over

:::steps
### Hent scriptet

På den forbundne maskine henter du det script, som enhver OneUptime stiller til rådighed, OneUptime Cloud iberegnet:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Se, hvad udgivelsen kører

```bash
bash air-gap.sh images --version 14.0.102
```

Det henter udgivelsens chart og udskriver hvert image, den kører: OneUptimes egne og de images til PostgreSQL, ClickHouse og Valkey, som chartet udruller. Tilføj `--values values.yaml`, så images til alt, hvad dine værdier slår til, f.eks. PgBouncer, vLLM eller databaseoperatorerne, også kommer med på listen, og `--edition enterprise` til Enterprise Edition.

### Tjek signaturerne

Mens Sigstore stadig kan nås, tjekker du, at hvert image og chartet er dem, OneUptime har udgivet: se [Forsyningskædesikkerhed](/docs/self-hosted/supply-chain-security).

### Gem pakken

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Det skriver mappen `oneuptime-air-gap-14.0.102`: hvert image som en fil, chartet med dets signatur, `diagnose.sh`, som tjekker installationen, når den kører, og `SHA256SUMS`, en kontrolsum for hver fil. Det gemmer `linux/amd64`-images; tilføj `--platform linux/arm64` til en Arm-klynge.

### Bring mappen over

Kopiér hele mappen ind i det isolerede netværk, på den måde dit netværk tillader. Intet i den har brug for internettet på den anden side.

### Push den til dit registry

På maskinen inde i det isolerede netværk:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Det tjekker først hver fil mod `SHA256SUMS` og stopper uden at pushe noget, hvis en af dem afviger. Derefter pusher det hvert image ind under dit registry med samme navn og tag og udskriver de værdier, der peger chartet mod det. Tilføj `--insecure`, hvis `crane` eller `skopeo` skal nå et registry med et certifikat, de ikke stoler på.
:::

## Installér fra dit registry

Disse værdier flytter hvert image til dit registry med én indstilling, `global.imageRegistry`, og slår hver forbindelse fra, som OneUptime opretter af sig selv:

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

| Indstilling | Hvad den gør |
| --- | --- |
| `global.imageRegistry` | Henter OneUptimes images (blandt dem Runnerens, som chartets kubectl-Jobs også kører) og images til PostgreSQL, ClickHouse, Valkey, PgBouncer og vLLM fra dit registry under de navne, `air-gap.sh push` brugte. |
| `image.tag` | Fastlåser den udgivelse, du bragte over. |
| `imagePullSecrets` | Giver hver pod, som chartet kører, den pull-secret, dit registry kræver. |
| `updateCheck.disabled` | Stopper det daglige tjek af nye udgivelser og sikkerhedsmeddelelser mod GitHubs API. Se [Opdaterings- og sikkerhedstjek](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stopper den daglige indtjekning hos `oneuptime.com` og tilmeldingsformularens tilbud om e-mails om nye udgivelser derfra. |
| `dnsConfig.nameservers` | Udelader de offentlige resolvere, som sonder falder tilbage på, så hvert opslag bliver på din egen DNS. |
| `probes.one.internetAccessCheckEnabled` | Stopper sonden i at spørge kendte websteder, f.eks. `google.com`, om den stadig når internettet: den rapporterer hvert fejlet tjek, som det er. På en [brugerdefineret sonde](/docs/probe/custom-probe) inde i det isolerede netværk sætter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Lader monitorer og webhooks nå private adresser, hvilket enhver adresse inde i det isolerede netværk er. Se [Adgang til privat netværk](/docs/self-hosted/private-network-access). |

Til Enterprise Edition tilføjer du `type: enterprise-edition` under `image`. Installér derefter fra chartet i pakken:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` lader et image, hvis navn allerede indeholder et registry, være, som det er, f.eks. CloudNativePG's `ghcr.io/cloudnative-pg/postgresql`. `air-gap.sh push` oplister de images: sæt den værdi, der navngiver hvert af dem, f.eks. `postgresOperator.cnpg.imageName`, til dets kopi i dit registry. De operatorer, chartet kan installere (KEDA, CloudNativePG og Altinitys ClickHouse-operator), tager deres registry fra deres egne værdier.

## Licensér Enterprise Edition offline

En Enterprise Edition-installation uden nogen rute ud aktiveres med et signeret licenstoken i stedet for en licensnøgle. En masteradministrator aflæser **instans-ID'et** på **Admin Dashboard > Indstillinger > Licens**, og OneUptime udsteder et token til den instans. Installationen verificerer tokenet mod de signeringsnøgler, der er indbygget i udgivelsen, og kontakter aldrig OneUptime. Se [Offlineaktivering](/docs/self-hosted/enterprise#offlineaktivering-installationer-uden-netværksadgang).

## Opgradering

Opgraderinger tager samme vej. Gem den næste udgivelses pakke med `air-gap.sh save --version`, bring den over, push den, ændr `image.tag`, og læs den udgivelses noter i [Opgradering](/docs/installation/upgrading), før du kører `helm upgrade` med det nye chart. Chartet kører databasemigreringerne i sit eget job, inde i din klynge.

## Docker Compose

En server, der kører OneUptime med [Docker Compose](/docs/installation/docker-compose), får hver udgivelse bragt over i sin egen pakke: hvert image, som dens compose-filer kører, også dem til databaserne og backups, og udgivelsens filer, som `npm start` og `npm run update` kører. Det samme script gemmer den på den forbundne maskine og indlæser den på serveren. På den forbundne maskine kræver det git og et image-værktøj, ikke Helm; serveren kræver det, som enhver Docker Compose-installation kræver: Docker med Docker Compose, git og Node.js.

:::steps
### Gem udgivelsen

På den forbundne maskine:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Det skriver mappen `oneuptime-air-gap-14.0.102`: hvert image som en fil, udgivelsens filer som et git-repository, der kun indeholder den ene udgivelse, og `SHA256SUMS`. Tilføj `--edition enterprise` til Enterprise Edition og `--platform linux/arm64` til en Arm-server. `--source` tager udgivelsens filer fra din egen kopi af OneUptime-repositoryet i stedet for fra GitHub.

### Bring den over

Kopiér hele mappen til serveren, på den måde dit netværk tillader.

### Installér den

På serveren:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Det tjekker først hver fil mod `SHA256SUMS` og stopper uden at ændre noget, hvis en af dem afviger. Derefter indlæser det hvert image i Docker under det navn, compose-filerne kører det under, tjekker udgivelsens filer ud i den nye mappe `oneuptime` og skriver dens `config.env` med `APP_TAG` sat til udgivelsen. Sæt `HOST` der og indstillingerne nedenfor, og start så OneUptime: `cd oneuptime && npm start`.
:::

Disse indstillinger i `config.env` slår hver forbindelse fra, som OneUptime opretter af sig selv, ligesom chartets værdier ovenfor gør:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

De forbindelser, der er tilbage, er dem under [Hvad der stadig forbinder sig udad](#hvad-der-stadig-forbinder-sig-udad). Deres indstillinger står også i `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` til MCP-login, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` til tjek af tilbagekaldte certifikater og `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` eller `CLAMAV_HOST` til ClamAV.

### Opdatér fra en pakke

Gem den næste udgivelse på samme måde, bring dens mappe over, og kør i installationens mappe:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Før den ændrer noget, tjekker `npm run update` hver fil i pakken mod `SHA256SUMS`, og at pakken indeholder den udgave, denne installation kører, til denne servers processor. Derefter tager den udgivelsens filer fra pakken i stedet for fra GitHub, gennem de tjek, som hver opdatering foretager: spærren mod at springe en hovedversion over, backuppen og pladsen på disken. Den indlæser images i Docker, før filerne flyttes, springer `docker compose pull` over, sætter `APP_TAG` til udgivelsen og starter den. Læs først udgivelsens noter i [Opgradering](/docs/installation/upgrading), og gå én hovedversion frem ad gangen, med en pakke til hver. `npm run rollback` går tilbage på samme måde, fra pakken med den udgivelse, den går tilbage til: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Når `npm run update` ikke kan nå GitHub og ikke har nogen pakke, siger den det, og hvordan du opdaterer fra en, og ændrer intet.

### Brug dit eget registry

For i stedet at hente fra et registry inde i det isolerede netværk pusher du pakken ind i det, som for chartet:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Sæt derefter `IMAGE_REGISTRY` i `config.env` til registryet, som `push` udskriver det:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose henter så hvert image derfra, også databasernes, under de navne, Docker Hub giver dem, f.eks. `registry.example.com/oneuptime/app:14.0.102` og `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` og kopieringen af backupperne væk fra serveren tager også deres derfra. Et registry med en sti, f.eks. `registry.example.com:5000/oneuptime`, virker på samme måde. Er indstillingen tom, kommer images fra Docker Hub.

Udgivelsens filer kommer stadig over i dens pakke: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` tager dem derfra og indlæser også dens images under navnene i dit registry, så intet hentes. Med et spejl af OneUptime-repositoryet inde i det isolerede netværk som installationens `origin` tager `npm run update` filerne fra spejlet og henter images fra dit registry, når du har pushet udgivelsen dertil.

## Hvad der stadig forbinder sig udad

Med værdierne ovenfor opretter OneUptime ingen forbindelse ud af dit netværk af sig selv. Det, der er tilbage, forbinder sig kun udad, når nogen sætter det op eller bruger det:

| Forbindelse | Hvornår | Inde i det isolerede netværk |
| --- | --- | --- |
| Push til mobilappen | Nogen logger ind i OneUptimes mobilapp på denne server: push går gennem OneUptimes push-relay på `oneuptime.com` eller gennem Expo med dit eget token. | Tilkald folk via e-mail, webhook eller en chatserver på dit netværk i stedet. Se [Push-notifikationer](/docs/self-hosted/push-notifications). På en Android-telefon kan appen få sine alarmer gennem en push-server, du selv driver: se [Nå telefoner uden Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush). For at alarmere folk på deres telefoner uden internetadgang og uden APNs/FCM kan du også publicere direkte til en intern MQTT-broker med Enterprise Editions [brugerdefinerede notifikationskanaler](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport). Brug det sammen med [skabelonen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) til at alarmere på Android-enheder, der administreres med MDM: skabelonen er ren Kotlin, kan revideres og bruger ikke Google Mobile Services. |
| DNSSEC-tjek i DNS-monitorer | En DNS-monitor uden sin egen DNS-server tjekker DNSSEC mod `8.8.8.8`. | Giv hver DNS-monitor din egen DNS-server. |
| Domænemonitorer | De læser registreringsdata fra domæneregistrenes RDAP-servere, som findes via IANA. | Undlad at bruge domænemonitorer. |
| Tjek af tilbagekaldte certifikater | For en monitor af en `https`-adresse spørger sonden certifikatets udsteder, om den har tilbagekaldt det, på den adresse, certifikatet angiver. | Behold dem til certifikater fra din egen certifikatudsteder, som svarer inde i det isolerede netværk. Til certifikater fra en offentlig udsteder sætter du `probes.one.certificateRevocationCheckEnabled: false`: ellers venter sonden nogle sekunder på hver udsteder, den ikke kan nå. |
| MCP-login | En MCP-klient, der angiver sine metadata med en adresse, læses fra den adresse. | Sæt `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certifikater | Installationen bestiller et certifikat fra Let's Encrypt til sin egen adresse, når du slår `ssl.provision` til, og til en statussides eget domæne, som der ikke er uploadet et certifikat til. | Brug dit eget certifikat til installationens egen adresse, fra `ssl.certificate.existingSecret` (se [Brug dit eget certifikat](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), og upload et certifikat til hver statussides domæne. For at stole på interne PKI-CA'er på tværs af OneUptime, ClickHouse S3/Ceph/MinIO-sikkerhedskopier og kold lagring samt SIP Voice Gateway uden at deaktivere TLS-verifikation skal du angive `ssl.trustedCaBundle` i Helm eller `TRUSTED_CA_CERTIFICATES_FILE` i Docker Compose. |
| Malwarescanning | Med `clamav.enabled` henter chartets ClamAV sine signaturer fra `database.clamav.net`, når den starter, og holder dem opdateret. | Peg `clamav.privateMirror` mod et internt spejl med CVD-signaturer (med `ssl.trustedCaBundle` til HTTPS-spejle med en intern CA), sæt `clamav.disableFreshclam: true` med forudindlæste signaturer i `clamav.existingSignaturesPvc`, eller kør din egen ClamAV-dæmon, og sæt `clamav.host` til dens adresse. På Docker Compose sætter du `CLAMAV_PRIVATE_MIRROR` eller `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrationer | E-mail, sms og opkald, Slack og Microsoft Teams, hostede AI-modeller: hver især først, når du sætter den op. | Brug din egen mailserver, en [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway) og en [model, du selv kører](/docs/ai/llm-provider). |

[Forbindelser ud af dit netværk](/docs/self-hosted/architecture#forbindelser-ud-af-dit-netværk) oplister hver forbindelse, en selvhostet installation opretter, med siden for hver enkelt.

## Fejlfinding

:::details push stopper med "does not match SHA256SUMS"
En fil blev ændret på vejen over. Kopiér mappen igen; `push` pusher intet, før hver fil stemmer. `load` og `npm run update` stopper på samme måde, før de indlæser et image eller ændrer en fil.
:::

:::details Pods hænger i ImagePullBackOff
Tjek, at `imagePullSecrets` navngiver en secret, der findes i releasens namespace, og at `kubectl describe pod` viser et image under dit registry. Et image, der stadig navngiver et andet registry, er et, som `global.imageRegistry` lader stå, som det er skrevet: se noten under [Installér fra dit registry](#installér-fra-dit-registry).
:::

:::details Noget andet virker ikke
Kør pakkens `diagnose.sh` på en computer, hvis `kubectl` når klyngen: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Det tjekker pods, databaserne og den adresse, folk åbner, og siger, hvad der skal rettes. Se [Tjek din installation](/docs/installation/kubernetes#tjek-din-installation).
:::

## Næste trin

:::cards
- [Forsyningskædesikkerhed](/docs/self-hosted/supply-chain-security): Tjek hvert image og chartet, før de bringes over.
- [Hærdningsvejledning](/docs/self-hosted/hardening): Lås installationen ned til et reguleret netværk.
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Hvad OneUptime dækker, og hvad der forbliver dit ansvar.
- [Enterprise Edition](/docs/self-hosted/enterprise): Udgaver, licensering og offlineaktivering.
:::

# Air-gapped installatie

Installeer OneUptime op een Kubernetes-cluster zonder route naar het internet, of met [Docker Compose](#docker-compose) op een eigen server. U brengt de images van een release en de ondertekende Helm-chart ervan over, laat de chart naar uw eigen registry wijzen en licentieert de Enterprise Edition offline. De images en de chart zijn dezelfde als die van elke andere installatie: er is geen aparte air-gapped editie.

:::cards
- [De release overbrengen](#de-release-overbrengen): Eén script slaat elke image en de chart op, en laadt ze in uw registry.
- [Installeren vanuit uw registry](#installeren-vanuit-uw-registry): De waarden die de chart naar binnen laten wijzen.
- [De Enterprise Edition offline licentiëren](#de-enterprise-edition-offline-licentiëren): Een ondertekend token, geverifieerd binnen de installatie.
- [Wat nog naar buiten gaat](#wat-nog-naar-buiten-gaat): Elke verbinding die overblijft, en wat u in plaats daarvan gebruikt.
- [Docker Compose](#docker-compose): Eén server installeren en bijwerken vanuit een bundel, of vanuit uw eigen registry.
:::

## Voordat u begint

- **Een verbonden machine** die het internet bereikt, met [Helm 3](https://helm.sh/docs/intro/install/) en een van `crane`, `skopeo` of `docker` om images te kopiëren.
- **Een registry binnen de air gap** waaruit uw cluster pullt, en een pull-secret van Kubernetes ervoor als die om inloggegevens vraagt.
- **Een machine binnen de air gap** die die registry bereikt, met dezelfde imagetool, en `helm` en `kubectl` voor het cluster.

## De release overbrengen

:::steps
### Het script downloaden

Download op de verbonden machine het script dat elke OneUptime serveert, ook OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Bekijken wat de release draait

```bash
bash air-gap.sh images --version 14.0.102
```

Het downloadt de chart van de release en toont elke image die die draait: die van OneUptime zelf, en de images van PostgreSQL, ClickHouse en Valkey die de chart uitrolt. Voeg `--values values.yaml` toe zodat ook de images worden vermeld van alles wat uw waarden aanzetten, zoals PgBouncer, vLLM of de database-operators, en `--edition enterprise` voor de Enterprise Edition.

### De handtekeningen controleren

Controleer, zolang Sigstore nog bereikbaar is, dat elke image en de chart de exemplaren zijn die OneUptime heeft gepubliceerd: zie [Beveiliging van de toeleveringsketen](/docs/self-hosted/supply-chain-security).

### De bundel opslaan

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Het schrijft de map `oneuptime-air-gap-14.0.102`: elke image als bestand, de chart met zijn handtekening, `diagnose.sh`, dat de installatie controleert zodra die draait, en `SHA256SUMS`, een controlesom voor elk bestand. Het slaat `linux/amd64`-images op; voeg `--platform linux/arm64` toe voor een Arm-cluster.

### De map overbrengen

Kopieer de hele map naar binnen de air gap, op de manier die uw netwerk toestaat. Niets erin heeft aan de andere kant internet nodig.

### Naar uw registry pushen

Op de machine binnen de air gap:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Het controleert eerst elk bestand tegen `SHA256SUMS` en stopt zonder iets te pushen als er een afwijkt. Daarna pusht het elke image met dezelfde naam en tag naar uw registry, en toont het de waarden die de chart ernaar laten wijzen. Voeg `--insecure` toe als `crane` of `skopeo` een registry moet bereiken met een certificaat dat ze niet vertrouwen.
:::

## Installeren vanuit uw registry

Deze waarden verplaatsen elke image met één instelling, `global.imageRegistry`, naar uw registry, en zetten elke verbinding uit die OneUptime uit zichzelf maakt:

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

| Instelling | Wat het doet |
| --- | --- |
| `global.imageRegistry` | Haalt de images van OneUptime (waaronder die van de Runner, die de kubectl-Jobs van de chart ook draaien), en de images van PostgreSQL, ClickHouse, Valkey, PgBouncer en vLLM, uit uw registry, onder de namen die `air-gap.sh push` gebruikte. |
| `image.tag` | Legt de release vast die u hebt overgebracht. |
| `imagePullSecrets` | Geeft elke pod die de chart draait het pull-secret voor uw registry. |
| `updateCheck.disabled` | Stopt de dagelijkse controle op nieuwe releases en beveiligingsadviezen via de API van GitHub. Zie [Update- en beveiligingscontroles](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stopt de dagelijkse check-in bij `oneuptime.com`, en het aanbod van het registratieformulier om daarvandaan release-e-mails te ontvangen. |
| `dnsConfig.nameservers` | Laat de openbare resolvers weg waarop sondes terugvallen, zodat elke lookup op uw eigen DNS blijft. |
| `probes.one.internetAccessCheckEnabled` | Zorgt dat de sonde bekende sites, zoals `google.com`, niet meer vraagt of ze het internet nog bereikt: ze meldt elke mislukte controle zoals die is. Stel op een [aangepaste sonde](/docs/probe/custom-probe) binnen de air gap `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` in. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Laat monitoren en webhooks privéadressen bereiken, en dat is elk adres binnen de air gap. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access). |

Voeg voor de Enterprise Edition `type: enterprise-edition` toe onder `image`. Installeer daarna vanuit de chart in de bundel:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` laat een image waarvan de naam al een registry bevat zoals die is, zoals `ghcr.io/cloudnative-pg/postgresql` van CloudNativePG. `air-gap.sh push` somt die images op: stel de waarde die elk ervan noemt, zoals `postgresOperator.cnpg.imageName`, in op de kopie ervan in uw registry. De operators die de chart kan installeren (KEDA, CloudNativePG en de ClickHouse-operator van Altinity) halen hun registry uit hun eigen waarden.

## De Enterprise Edition offline licentiëren

Een installatie van de Enterprise Edition zonder route naar buiten activeert met een ondertekend licentietoken in plaats van een licentiesleutel. Een hoofdbeheerder leest de **instantie-ID** af op **Admin Dashboard > Instellingen > Licentie**, en OneUptime geeft een token uit voor die instantie. De installatie verifieert het token tegen de ondertekeningssleutels die in de release zijn ingebouwd, en neemt nooit contact op met OneUptime. Zie [Offline activeren](/docs/self-hosted/enterprise#offline-activeren-afgeschermde-installaties).

## Upgraden

Upgrades gaan langs dezelfde weg. Sla de bundel van de volgende release op met `air-gap.sh save --version`, breng hem over, push hem, wijzig `image.tag`, en lees de notities van die release in [Upgraden](/docs/installation/upgrading) voordat u `helm upgrade` met de nieuwe chart uitvoert. De chart voert de databasemigraties uit in een eigen job, binnen uw cluster.

## Docker Compose

Een server die OneUptime met [Docker Compose](/docs/installation/docker-compose) draait, brengt elke release over in een eigen bundel: elke image die de compose-bestanden ervan draaien, waaronder die van de databases en de back-ups, en de bestanden van de release, die `npm start` en `npm run update` uitvoeren. Hetzelfde script slaat de bundel op de verbonden machine op en laadt hem op de server. Op de verbonden machine heeft het git en een imagetool nodig, geen Helm; de server heeft nodig wat elke Docker Compose-installatie nodig heeft: Docker met Docker Compose, git en Node.js.

:::steps
### De release opslaan

Op de verbonden machine:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Het schrijft de map `oneuptime-air-gap-14.0.102`: elke image als bestand, de bestanden van de release als een git-repository die alleen die ene release bevat, en `SHA256SUMS`. Voeg `--edition enterprise` toe voor de Enterprise Edition, en `--platform linux/arm64` voor een Arm-server. `--source` haalt de bestanden van de release uit uw eigen kopie van de OneUptime-repository in plaats van van GitHub.

### De bundel overbrengen

Kopieer de hele map naar de server, op de manier die uw netwerk toestaat.

### De release installeren

Op de server:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Het controleert eerst elk bestand tegen `SHA256SUMS`, en stopt zonder iets te wijzigen als er een afwijkt. Daarna laadt het elke image in Docker onder de naam waaronder de compose-bestanden die draaien, checkt het de bestanden van de release uit in de nieuwe map `oneuptime`, en schrijft het de `config.env` ervan, met `APP_TAG` ingesteld op de release. Stel daar `HOST` en de instellingen hieronder in, en start daarna OneUptime: `cd oneuptime && npm start`.
:::

Deze instellingen in `config.env` zetten elke verbinding uit die OneUptime uit zichzelf maakt, zoals de waarden van de chart hierboven dat doen:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

De verbindingen die overblijven, staan onder [Wat nog naar buiten gaat](#wat-nog-naar-buiten-gaat). Hun instellingen staan ook in `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` voor het aanmelden bij MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` voor de controles op ingetrokken certificaten, en `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` of `CLAMAV_HOST` voor ClamAV.

### Bijwerken vanuit een bundel

Sla de volgende release op dezelfde manier op, breng de map ervan over, en voer in de map van de installatie uit:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Voordat het iets wijzigt, controleert `npm run update` elk bestand van de bundel tegen `SHA256SUMS`, en of de bundel de editie bevat die deze installatie draait, voor de processor van deze server. Daarna haalt het de bestanden van de release uit de bundel in plaats van van GitHub, langs de controles die elke update doet: dat er geen hoofdversie wordt overgeslagen, de back-up en de ruimte op de schijf. Het laadt de images in Docker voordat de bestanden worden verplaatst, slaat `docker compose pull` over, stelt `APP_TAG` in op de release en start die. Lees eerst de notities van de release in [Upgraden](/docs/installation/upgrading), en ga één hoofdversie tegelijk verder, met een bundel voor elke versie. `npm run rollback` gaat op dezelfde manier terug, vanuit de bundel van de release waarnaar het teruggaat: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Als `npm run update` GitHub niet kan bereiken en geen bundel heeft, zegt het dat, en hoe u vanuit een bundel bijwerkt, en wijzigt het niets.

### Uw eigen registry gebruiken

Om in plaats daarvan uit een registry binnen de air gap te pullen, pusht u de bundel erin, zoals voor de chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Stel daarna `IMAGE_REGISTRY` in `config.env` in op de registry, zoals `push` die toont:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose pullt dan elke image daaruit, ook die van de databases, onder de namen die Docker Hub ze geeft, zoals `registry.example.com/oneuptime/app:14.0.102` en `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` en de kopie van de back-ups buiten de server halen de hunne er ook uit. Een registry met een pad, zoals `registry.example.com:5000/oneuptime`, werkt op dezelfde manier. Is de instelling leeg, dan komen de images van Docker Hub.

De bestanden van de release komen nog steeds in de bundel ervan mee: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` haalt ze eruit en laadt de images ervan ook onder de namen van uw registry, zodat er niets wordt gepulld. Met een mirror van de OneUptime-repository binnen de air gap als `origin` van de installatie haalt `npm run update` de bestanden uit de mirror en pullt het de images uit uw registry, zodra u de release daarheen hebt gepusht.

## Wat nog naar buiten gaat

Met de waarden hierboven maakt OneUptime uit zichzelf geen verbinding buiten uw netwerk. Wat overblijft, gaat alleen naar buiten als iemand het instelt of gebruikt:

| Verbinding | Wanneer | Binnen de air gap |
| --- | --- | --- |
| Push van de mobiele app | Iemand meldt zich op deze server aan in de mobiele app van OneUptime: push gaat via de pushrelay van OneUptime op `oneuptime.com`, of via Expo met uw eigen token. | Roep mensen in plaats daarvan op via e-mail, een webhook of een chatserver in uw netwerk. Zie [Pushmeldingen](/docs/self-hosted/push-notifications). Op een Android-telefoon kan de app zijn oproepen via een pushserver krijgen die u zelf draait: zie [Telefoons zonder Google oproepen](/docs/self-hosted/push-notifications#push-zonder-internettoegang-met-unifiedpush). Om mensen op hun telefoon te waarschuwen zonder internettoegang en zonder APNs/FCM, kunt u met de [aangepaste meldingskanalen](/docs/self-hosted/custom-notification-channels#mqtt-broker-als-transport) van de Enterprise Edition ook rechtstreeks naar een interne MQTT-broker publiceren. Combineer dat met het [sjabloon Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) om mensen te waarschuwen op Android-apparaten die een MDM beheert: het sjabloon is puur Kotlin, is te controleren en werkt zonder Google Mobile Services. |
| DNSSEC-controles van DNS-monitoren | Een DNS-monitor zonder eigen DNS-server controleert DNSSEC tegen `8.8.8.8`. | Geef elke DNS-monitor uw eigen DNS-server. |
| Domeinmonitoren | Ze lezen registratiegegevens van de RDAP-servers van de registers, gevonden via IANA. | Laat domeinmonitoren weg. |
| Controles op ingetrokken certificaten | Voor een monitor van een `https`-adres vraagt de sonde de uitgever van het certificaat, op het adres dat het certificaat noemt, of die het heeft ingetrokken. | Laat ze aan voor certificaten van uw eigen certificeringsinstantie, die binnen de air gap antwoordt. Stel voor certificaten van een openbare instantie `probes.one.certificateRevocationCheckEnabled: false` in: anders wacht de sonde enkele seconden op elke uitgever die hij niet bereikt. |
| Aanmelden bij MCP | Een MCP-client die zijn metadata met een adres aanduidt, wordt van dat adres gelezen. | Stel `mcpOAuth.disableClientIdMetadataDocuments: true` in. |
| Certificaten | De installatie vraagt bij Let's Encrypt een certificaat aan voor haar eigen adres wanneer u `ssl.provision` aanzet, en voor het eigen domein van een statuspagina waarvoor geen certificaat is geüpload. | Serveer het eigen adres met uw eigen certificaat, uit `ssl.certificate.existingSecret` (zie [Uw eigen certificaat gebruiken](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), en upload een certificaat voor het domein van elke statuspagina. Om interne PKI-CA's te vertrouwen in OneUptime, ClickHouse S3/Ceph/MinIO-back-ups en cold tiering, en de SIP Voice Gateway zonder TLS-verificatie uit te schakelen, stelt u `ssl.trustedCaBundle` in Helm of `TRUSTED_CA_CERTIFICATES_FILE` in Docker Compose in. |
| Malwarescans | Met `clamav.enabled` downloadt de ClamAV van de chart bij het starten zijn signaturen van `database.clamav.net`, en houdt ze bijgewerkt. | Laat `clamav.privateMirror` naar een interne mirror van de CVD-signaturen wijzen (met `ssl.trustedCaBundle` voor HTTPS-mirrors met een interne CA), stel `clamav.disableFreshclam: true` in met vooraf geladen signaturen in `clamav.existingSignaturesPvc`, of draai een eigen ClamAV-daemon en stel `clamav.host` in op het adres ervan. Stel bij Docker Compose `CLAMAV_PRIVATE_MIRROR` of `CLAMAV_DISABLE_FRESHCLAM=true` in. |
| Integraties | E-mail, sms en oproepen, Slack en Microsoft Teams, gehoste AI-modellen: elk pas zodra u het instelt. | Gebruik uw eigen mailserver, een [sms- en belgateway](/docs/self-hosted/sms-and-call-gateway) en een [model dat u zelf draait](/docs/ai/llm-provider). |

[Verbindingen uit uw netwerk](/docs/self-hosted/architecture#verbindingen-uit-uw-netwerk) somt elke verbinding op die een zelf gehoste installatie maakt, met de pagina voor elke verbinding.

## Problemen oplossen

:::details push stopt met "does not match SHA256SUMS"
Een bestand is onderweg gewijzigd. Kopieer de map opnieuw; `push` pusht niets totdat elk bestand overeenkomt. `load` en `npm run update` stoppen op dezelfde manier, voordat ze een image laden of een bestand wijzigen.
:::

:::details Pods blijven in ImagePullBackOff
Controleer of `imagePullSecrets` een secret noemt dat in de namespace van de release bestaat, en of `kubectl describe pod` een image onder uw registry toont. Een image die nog een andere registry noemt, is er een die `global.imageRegistry` laat zoals die is geschreven: zie de notitie onder [Installeren vanuit uw registry](#installeren-vanuit-uw-registry).
:::

:::details Iets anders werkt niet
Voer de `diagnose.sh` van de bundel uit op een computer waarvan `kubectl` het cluster bereikt: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Het controleert de pods, de databases en het adres dat mensen openen, en zegt wat u moet verhelpen. Zie [Uw installatie controleren](/docs/installation/kubernetes#uw-installatie-controleren).
:::

## Volgende stappen

:::cards
- [Beveiliging van de toeleveringsketen](/docs/self-hosted/supply-chain-security): Elke image en de chart controleren voordat ze de air gap oversteken.
- [Hardeningsgids](/docs/self-hosted/hardening): De installatie dichttimmeren voor een gereguleerd netwerk.
- [NIST SP 800-53-mapping](/docs/self-hosted/nist-800-53): Wat OneUptime afdekt, en wat uw verantwoordelijkheid blijft.
- [Enterprise Edition](/docs/self-hosted/enterprise): Edities, licenties en offline activeren.
:::

# Air-gapped installation

Installera OneUptime på ett Kubernetes-kluster som saknar väg till internet, eller på en egen server med [Docker Compose](#docker-compose). Du för över en versions avbildningar och dess signerade Helm-diagram, pekar diagrammet mot ditt eget register och licensierar Enterprise Edition offline. Avbildningarna och diagrammet är desamma som för alla andra installationer: det finns ingen separat air-gapped-utgåva.

:::cards
- [För över versionen](#för-över-versionen): Ett skript sparar varje avbildning och diagrammet, och läser in dem i ditt register.
- [Installera från ditt register](#installera-från-ditt-register): Värdena som pekar diagrammet inåt.
- [Licensiera Enterprise Edition offline](#licensiera-enterprise-edition-offline): En signerad token, som verifieras inne i installationen.
- [Vad som fortfarande ansluter utåt](#vad-som-fortfarande-ansluter-utåt): Varje anslutning som finns kvar, och vad du kan använda i stället.
- [Docker Compose](#docker-compose): Installera och uppdatera en enskild server från ett paket, eller från ditt eget register.
:::

## Innan du börjar

- **En ansluten dator** som når internet, med [Helm 3](https://helm.sh/docs/intro/install/) och något av `crane`, `skopeo` eller `docker` för att kopiera avbildningar.
- **Ett register innanför luftgapet** som ditt kluster hämtar från, och en pull secret för Kubernetes till det om det kräver inloggningsuppgifter.
- **En dator innanför luftgapet** som når det registret, med samma avbildningsverktyg, och `helm` och `kubectl` för klustret.

## För över versionen

:::steps
### Ladda ned skriptet

Ladda ned skriptet som varje OneUptime levererar, OneUptime Cloud inräknat, på den anslutna datorn:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Se vad versionen kör

```bash
bash air-gap.sh images --version 14.0.102
```

Det laddar ned versionens diagram och skriver ut varje avbildning som den kör: OneUptimes egna, och avbildningarna för PostgreSQL, ClickHouse och Valkey som diagrammet driftsätter. Lägg till `--values values.yaml` så att avbildningarna för allt som dina värden slår på, till exempel PgBouncer, vLLM eller databasoperatorerna, också listas, och `--edition enterprise` för Enterprise Edition.

### Kontrollera signaturerna

Medan Sigstore fortfarande kan nås kontrollerar du att varje avbildning och diagrammet är de som OneUptime publicerade: se [Säkerhet i leveranskedjan](/docs/self-hosted/supply-chain-security).

### Spara paketet

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Det skriver mappen `oneuptime-air-gap-14.0.102`: varje avbildning som en fil, diagrammet med sin signatur, `diagnose.sh`, som kontrollerar installationen när den väl körs, och `SHA256SUMS`, en kontrollsumma för varje fil. Det sparar `linux/amd64`-avbildningar; lägg till `--platform linux/arm64` för ett Arm-kluster.

### För över mappen

Kopiera hela mappen in bakom luftgapet, på det sätt som ditt nätverk tillåter. Inget i den behöver internet på andra sidan.

### Pusha det till ditt register

På datorn innanför luftgapet:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Det kontrollerar först varje fil mot `SHA256SUMS` och avbryter, utan att pusha något, om någon skiljer sig. Sedan pushar det varje avbildning till ditt register med samma namn och tagg, och skriver ut värdena som pekar diagrammet mot det. Lägg till `--insecure` om `crane` eller `skopeo` ska nå ett register med ett certifikat som de inte litar på.
:::

## Installera från ditt register

De här värdena flyttar varje avbildning till ditt register med en enda inställning, `global.imageRegistry`, och stänger av varje anslutning som OneUptime gör på eget initiativ:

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

| Inställning | Vad den gör |
| --- | --- |
| `global.imageRegistry` | Hämtar OneUptimes avbildningar (bland dem Runnerns, som diagrammets kubectl-jobb också kör), och avbildningarna för PostgreSQL, ClickHouse, Valkey, PgBouncer och vLLM, från ditt register under de namn som `air-gap.sh push` använde. |
| `image.tag` | Låser versionen som du förde över. |
| `imagePullSecrets` | Ger varje podd som diagrammet kör den pull secret som ditt register kräver. |
| `updateCheck.disabled` | Stoppar den dagliga kontrollen av nya versioner och säkerhetsmeddelanden mot GitHubs API. Se [Uppdaterings- och säkerhetskontroller](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stoppar den dagliga incheckningen hos `oneuptime.com`, och registreringsformulärets erbjudande om e-post om nya versioner därifrån. |
| `dnsConfig.nameservers` | Utesluter de publika DNS-servrar som sonder faller tillbaka på, så att varje uppslagning stannar i din egen DNS. |
| `probes.one.internetAccessCheckEnabled` | Hindrar sonden från att fråga välkända webbplatser, till exempel `google.com`, om den fortfarande når internet: den rapporterar varje misslyckad kontroll som den är. På en [anpassad sond](/docs/probe/custom-probe) innanför luftgapet sätter du `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Låter monitorer och webhooks nå privata adresser, vilket varje adress innanför luftgapet är. Se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access). |

För Enterprise Edition lägger du till `type: enterprise-edition` under `image`. Installera sedan från diagrammet i paketet:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` lämnar en avbildning vars namn redan innehåller ett register som den är, till exempel CloudNativePG:s `ghcr.io/cloudnative-pg/postgresql`. `air-gap.sh push` listar de avbildningarna: sätt värdet som anger var och en, till exempel `postgresOperator.cnpg.imageName`, till dess kopia i ditt register. Operatorerna som diagrammet kan installera (KEDA, CloudNativePG och Altinitys ClickHouse-operator) tar sitt register från sina egna värden.

## Licensiera Enterprise Edition offline

En Enterprise Edition-installation utan väg ut aktiveras med en signerad licenstoken i stället för en licensnyckel. En huvudadministratör läser av **Instans-ID** under **Admin Dashboard > Inställningar > Licens**, och OneUptime utfärdar en token för den instansen. Installationen verifierar token mot signeringsnycklarna som är inbyggda i versionen och kontaktar aldrig OneUptime. Se [Offlineaktivering](/docs/self-hosted/enterprise#offlineaktivering-installationer-utan-nätverksåtkomst).

## Uppgradera

Uppgraderingar tar samma väg. Spara nästa versions paket med `air-gap.sh save --version`, för över det, pusha det, ändra `image.tag` och läs den versionens anteckningar i [Uppgradering](/docs/installation/upgrading) innan du kör `helm upgrade` med det nya diagrammet. Diagrammet kör databasmigreringarna i ett eget jobb, inne i ditt kluster.

## Docker Compose

En server som kör OneUptime med [Docker Compose](/docs/installation/docker-compose) får varje version överförd i ett eget paket: varje avbildning som dess compose-filer kör, bland dem databasernas och säkerhetskopieringens, och versionens filer, som `npm start` och `npm run update` kör. Samma skript sparar det på den anslutna datorn och läser in det på servern. På den anslutna datorn behöver det git och ett avbildningsverktyg, inte Helm; servern behöver det som varje Docker Compose-installation behöver: Docker med Docker Compose, git och Node.js.

:::steps
### Spara versionen

På den anslutna datorn:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Det skriver mappen `oneuptime-air-gap-14.0.102`: varje avbildning som en fil, versionens filer som ett git-repository som innehåller just den versionen, och `SHA256SUMS`. Lägg till `--edition enterprise` för Enterprise Edition, och `--platform linux/arm64` för en Arm-server. `--source` tar versionens filer från din egen kopia av OneUptime-repositoriet i stället för från GitHub.

### För över det

Kopiera hela mappen till servern, på det sätt som ditt nätverk tillåter.

### Installera det

På servern:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Det kontrollerar först varje fil mot `SHA256SUMS`, och avbryter utan att ändra något om någon skiljer sig. Sedan läser det in varje avbildning i Docker under det namn som compose-filerna kör den med, checkar ut versionens filer i den nya mappen `oneuptime` och skriver dess `config.env`, med `APP_TAG` satt till versionen. Ange `HOST` där och inställningarna nedan, och starta sedan OneUptime: `cd oneuptime && npm start`.
:::

De här inställningarna i `config.env` stänger av varje anslutning som OneUptime gör på eget initiativ, som diagrammets värden ovan gör:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Anslutningarna som finns kvar är de under [Vad som fortfarande ansluter utåt](#vad-som-fortfarande-ansluter-utåt). Deras inställningar finns också i `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` för MCP-inloggning, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` för kontroller av återkallade certifikat, och `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` eller `CLAMAV_HOST` för ClamAV.

### Uppdatera från ett paket

Spara nästa version på samma sätt, för över dess mapp och kör i installationens mapp:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Innan det ändrar något kontrollerar `npm run update` varje fil i paketet mot `SHA256SUMS`, och att paketet innehåller den utgåva som den här installationen kör, för den här serverns processor. Sedan tar det versionens filer från paketet i stället för från GitHub, genom de kontroller som varje uppdatering gör: spärren för huvudversioner, säkerhetskopian och utrymmet på disken. Det läser in avbildningarna i Docker innan filerna flyttas, hoppar över `docker compose pull`, sätter `APP_TAG` till versionen och startar den. Läs versionens anteckningar i [Uppgradering](/docs/installation/upgrading) först, och gå fram en huvudversion i taget, med ett paket för varje. `npm run rollback` går tillbaka på samma sätt, från paketet för den version som det går tillbaka till: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

När `npm run update` inte kan nå GitHub och inte har något paket säger det så, och hur du uppdaterar från ett paket, och ändrar ingenting.

### Använd ditt eget register

För att i stället hämta från ett register innanför luftgapet pushar du paketet till det, som för diagrammet:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Sätt sedan `IMAGE_REGISTRY` i `config.env` till registret, som `push` skriver ut det:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose hämtar då varje avbildning därifrån, även databasernas, under de namn som Docker Hub ger dem, till exempel `registry.example.com/oneuptime/app:14.0.102` och `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` och kopieringen av säkerhetskopior till en annan plats tar också sina därifrån. Ett register med en sökväg, till exempel `registry.example.com:5000/oneuptime`, fungerar på samma sätt. När inställningen är tom kommer avbildningarna från Docker Hub.

Versionens filer förs fortfarande över i dess paket: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` tar dem därifrån och läser också in dess avbildningar under ditt registers namn, så att inget hämtas. Med en spegel av OneUptime-repositoriet innanför luftgapet som installationens `origin` tar `npm run update` filerna från spegeln och hämtar avbildningarna från ditt register, när du har pushat versionen dit.

## Vad som fortfarande ansluter utåt

Med värdena ovan gör OneUptime inga anslutningar ut från ditt nätverk på eget initiativ. Det som finns kvar ansluter utåt bara när någon konfigurerar eller använder det:

| Anslutning | När | Innanför luftgapet |
| --- | --- | --- |
| Push till mobilappen | Någon loggar in i OneUptimes mobilapp på den här servern: push går via OneUptimes push-relä på `oneuptime.com`, eller via Expo med din egen token. | Larma personer via e-post, webhook eller en chattserver i ditt nätverk i stället. Se [Push-aviseringar](/docs/self-hosted/push-notifications). På en Android-telefon kan appen få sina larm via en push-server som du själv driver: se [Larma telefoner utan Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush). För mobila larm innanför luftgapet utan APNs/FCM kan du också publicera direkt till en intern MQTT-mäklare med [anpassade aviseringskanaler](/docs/self-hosted/custom-notification-channels#transport-via-mqtt-mäklare) i Enterprise Edition. Kombinera dem med den granskningsbara [mallen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), skriven helt i Kotlin och utan GMS, för larm på Android-enheter som hanteras med MDM. |
| DNSSEC-kontroller i DNS-monitorer | En DNS-monitor utan egen DNS-server kontrollerar DNSSEC mot `8.8.8.8`. | Ge varje DNS-monitor din egen DNS-server. |
| Domänmonitorer | De läser registreringsdata från domänregistrens RDAP-servrar, som hittas via IANA. | Använd inte domänmonitorer. |
| Kontroller av återkallade certifikat | För en monitor av en `https`-adress frågar sonden certifikatets utfärdare om den har återkallat det, på adressen som certifikatet anger. | Behåll dem för certifikat från din egen certifikatutfärdare, som svarar innanför luftgapet. För certifikat från en offentlig utfärdare sätter du `probes.one.certificateRevocationCheckEnabled: false`: annars väntar sonden några sekunder på varje utfärdare den inte når. |
| MCP-inloggning | En MCP-klient som anger sina metadata med en adress läses från den adressen. | Sätt `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certifikat | Installationen beställer ett certifikat från Let's Encrypt för sin egen adress när du slår på `ssl.provision`, och för en statussidas egen domän som inte har något uppladdat. | Leverera dess egen adress med ditt eget certifikat, från `ssl.certificate.existingSecret` (se [Använd ditt eget certifikat](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), och ladda upp ett certifikat för varje statussidas domän. För att lita på interna PKI-CA:er i OneUptime, ClickHouse S3/Ceph/MinIO-säkerhetskopior och kall lagring samt SIP Voice Gateway utan att inaktivera TLS-verifiering anger du `ssl.trustedCaBundle` i Helm eller `TRUSTED_CA_CERTIFICATES_FILE` i Docker Compose. |
| Skanning efter skadlig kod | Med `clamav.enabled` laddar diagrammets ClamAV ned sina signaturer från `database.clamav.net` när det startar, och håller dem uppdaterade. | Låt `clamav.privateMirror` peka på en intern spegel för CVD-signaturer (med `ssl.trustedCaBundle` för HTTPS-speglar med en intern CA), sätt `clamav.disableFreshclam: true` med förladdade signaturer i `clamav.existingSignaturesPvc`, eller kör en egen ClamAV-daemon och sätt `clamav.host` till dess adress. Med Docker Compose sätter du `CLAMAV_PRIVATE_MIRROR` eller `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrationer | E-post, SMS och samtal, Slack och Microsoft Teams, hostade AI-modeller: var och en först när du konfigurerar den. | Använd din egen e-postserver, en [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway) och en [modell som du kör](/docs/ai/llm-provider). |

[Anslutningar ut från ditt nätverk](/docs/self-hosted/architecture#anslutningar-ut-från-ditt-nätverk) listar varje anslutning som en självhostad installation gör, med sidan för var och en.

## Felsökning

:::details push avbryts med "does not match SHA256SUMS"
En fil ändrades på vägen över. Kopiera mappen igen; `push` pushar inget förrän varje fil stämmer. `load` och `npm run update` avbryter på samma sätt, innan de läser in en avbildning eller ändrar en fil.
:::

:::details Poddar fastnar i ImagePullBackOff
Kontrollera att `imagePullSecrets` anger ett Secret-objekt som finns i releasens namnrymd, och att `kubectl describe pod` visar en avbildning under ditt register. En avbildning som fortfarande anger ett annat register är en som `global.imageRegistry` lämnar som den är skriven: se anteckningen under [Installera från ditt register](#installera-från-ditt-register).
:::

:::details Något annat fungerar inte
Kör paketets `diagnose.sh` på en dator vars `kubectl` når klustret: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Det kontrollerar poddarna, databaserna och adressen som folk öppnar, och säger vad som ska åtgärdas. Se [Kontrollera din installation](/docs/installation/kubernetes#kontrollera-din-installation).
:::

## Nästa steg

:::cards
- [Säkerhet i leveranskedjan](/docs/self-hosted/supply-chain-security): Kontrollera varje avbildning och diagrammet innan de förs över.
- [Härdningsguide](/docs/self-hosted/hardening): Lås ned installationen för ett reglerat nätverk.
- [NIST SP 800-53-mappning](/docs/self-hosted/nist-800-53): Vad OneUptime täcker, och vad som förblir ditt ansvar.
- [Enterprise Edition](/docs/self-hosted/enterprise): Utgåvor, licensiering och offlineaktivering.
:::

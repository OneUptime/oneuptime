# Installazione air-gapped

Installa OneUptime su un cluster Kubernetes che non ha alcuna route verso internet, oppure su un server dedicato con [Docker Compose](#docker-compose). Porti dall'altra parte le immagini di una release e il suo chart Helm firmato, fai puntare il chart al tuo registry e attivi la licenza della Enterprise Edition offline. Le immagini e il chart sono gli stessi di ogni altra installazione: non esiste un'edizione air-gapped separata.

:::cards
- [Trasferire la release](#trasferire-la-release): Un solo script salva ogni immagine e il chart, e li carica nel tuo registry.
- [Installare dal tuo registry](#installare-dal-tuo-registry): I valori che fanno puntare il chart verso l'interno.
- [Attivare la licenza della Enterprise Edition offline](#attivare-la-licenza-della-enterprise-edition-offline): Un token firmato, verificato all'interno dell'installazione.
- [Cosa si collega ancora all'esterno](#cosa-si-collega-ancora-allesterno): Ogni connessione rimasta, e cosa usare al suo posto.
- [Docker Compose](#docker-compose): Installare e aggiornare un singolo server da un bundle, o dal tuo registry.
:::

## Prima di iniziare

- **Una macchina connessa** che raggiunge internet, con [Helm 3](https://helm.sh/docs/intro/install/) e uno tra `crane`, `skopeo` o `docker` per copiare le immagini.
- **Un registry nella rete isolata** da cui il tuo cluster scarica le immagini, e un secret di pull Kubernetes per quel registry, se chiede delle credenziali.
- **Una macchina nella rete isolata** che raggiunge quel registry, con lo stesso strumento per le immagini, e `helm` e `kubectl` per il cluster.

## Trasferire la release

:::steps
### Scaricare lo script

Sulla macchina connessa, scarica lo script che ogni OneUptime mette a disposizione, OneUptime Cloud compreso:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Vedere cosa esegue la release

```bash
bash air-gap.sh images --version 14.0.102
```

Scarica il chart della release e stampa ogni immagine che esegue: quelle di OneUptime, e le immagini di PostgreSQL, ClickHouse e Valkey che il chart distribuisce. Aggiungi `--values values.yaml` perché vengano elencate anche le immagini di tutto ciò che i tuoi valori attivano, come PgBouncer, vLLM o gli operatori dei database, e `--edition enterprise` per la Enterprise Edition.

### Verificare le firme

Finché Sigstore è ancora raggiungibile, verifica che ogni immagine e il chart siano quelli pubblicati da OneUptime: vedi [Sicurezza della supply chain](/docs/self-hosted/supply-chain-security).

### Salvare il bundle

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Scrive la cartella `oneuptime-air-gap-14.0.102`: ogni immagine come file, il chart con la sua firma, `diagnose.sh`, che controlla l'installazione una volta avviata, e `SHA256SUMS`, un checksum per ogni file. Salva le immagini `linux/amd64`; aggiungi `--platform linux/arm64` per un cluster Arm.

### Trasferire la cartella

Copia l'intera cartella nella rete isolata, nel modo che la tua rete consente. Nulla al suo interno ha bisogno di internet dall'altra parte.

### Fare il push nel tuo registry

Sulla macchina nella rete isolata:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Prima controlla ogni file rispetto a `SHA256SUMS` e si ferma, senza fare il push di nulla, se uno è diverso. Poi fa il push di ogni immagine nel tuo registry con lo stesso nome e lo stesso tag, e stampa i valori che fanno puntare il chart a quel registry. Aggiungi `--insecure` se `crane` o `skopeo` devono raggiungere un registry con un certificato di cui non si fidano.
:::

## Installare dal tuo registry

Questi valori spostano ogni immagine sul tuo registry con una sola impostazione, `global.imageRegistry`, e disattivano ogni connessione che OneUptime apre di sua iniziativa:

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

| Impostazione | Cosa fa |
| --- | --- |
| `global.imageRegistry` | Prende le immagini di OneUptime (tra cui quella del Runner, che eseguono anche i Job kubectl del chart) e le immagini di PostgreSQL, ClickHouse, Valkey, PgBouncer e vLLM dal tuo registry, con i nomi usati da `air-gap.sh push`. |
| `image.tag` | Fissa la release che hai trasferito. |
| `imagePullSecrets` | Dà a ogni pod eseguito dal chart il secret di pull per il tuo registry. |
| `updateCheck.disabled` | Interrompe il controllo giornaliero di nuove release e avvisi di sicurezza tramite l'API di GitHub. Vedi [Controlli di aggiornamento e sicurezza](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Interrompe la comunicazione giornaliera con `oneuptime.com`, e l'offerta, nel modulo di iscrizione, di ricevere da lì email sulle nuove release. |
| `dnsConfig.nameservers` | Esclude i resolver pubblici su cui ripiegano le sonde, così ogni risoluzione resta sul tuo DNS. |
| `probes.one.internetAccessCheckEnabled` | Evita che la sonda chieda a siti noti, come `google.com`, se raggiunge ancora internet: segnala ogni controllo fallito così com'è. Su una [sonda personalizzata](/docs/probe/custom-probe) nella rete isolata, imposta `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Permette a monitor e webhook di raggiungere indirizzi privati, come sono tutti gli indirizzi nella rete isolata. Vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access). |

Per la Enterprise Edition, aggiungi `type: enterprise-edition` sotto `image`. Poi installa dal chart nel bundle:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` lascia com'è un'immagine il cui nome include già un registry, come `ghcr.io/cloudnative-pg/postgresql` di CloudNativePG. `air-gap.sh push` elenca queste immagini: imposta il valore che nomina ciascuna di esse, come `postgresOperator.cnpg.imageName`, sulla sua copia nel tuo registry. Gli operatori che il chart può installare (KEDA, CloudNativePG e l'operatore ClickHouse di Altinity) prendono il loro registry dai propri valori.

## Attivare la licenza della Enterprise Edition offline

Un'installazione della Enterprise Edition senza route verso l'esterno si attiva con un token di licenza firmato invece che con una chiave di licenza. Un amministratore principale legge l'**ID dell'istanza** in **Admin Dashboard > Impostazioni > Licenza**, e OneUptime emette un token per quell'istanza. L'installazione verifica il token con le chiavi di firma incluse nella release e non contatta mai OneUptime. Vedi [Attivazione offline](/docs/self-hosted/enterprise#attivazione-offline-installazioni-isolate-dalla-rete).

## Aggiornare

Gli aggiornamenti seguono la stessa strada. Salva il bundle della release successiva con `air-gap.sh save --version`, trasferiscilo, fanne il push, cambia `image.tag`, e leggi le note di quella release in [Aggiornamento](/docs/installation/upgrading) prima di eseguire `helm upgrade` con il nuovo chart. Il chart esegue le migrazioni del database in un job dedicato, all'interno del tuo cluster.

## Docker Compose

Un server che esegue OneUptime con [Docker Compose](/docs/installation/docker-compose) riceve ogni release in un bundle tutto suo: ogni immagine che eseguono i suoi file compose, comprese quelle dei database e dei backup, e i file della release, che eseguono `npm start` e `npm run update`. Lo stesso script lo salva sulla macchina connessa e lo carica sul server. Sulla macchina connessa servono git e uno strumento per le immagini, non Helm; il server ha bisogno di ciò che serve a ogni installazione Docker Compose: Docker con Docker Compose, git e Node.js.

:::steps
### Salvare la release

Sulla macchina connessa:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Scrive la cartella `oneuptime-air-gap-14.0.102`: ogni immagine come file, i file della release come repository git che contiene solo quella release, e `SHA256SUMS`. Aggiungi `--edition enterprise` per la Enterprise Edition, e `--platform linux/arm64` per un server Arm. `--source` prende i file della release dalla tua copia del repository OneUptime invece che da GitHub.

### Trasferirlo

Copia l'intera cartella sul server, nel modo che la tua rete consente.

### Installarlo

Sul server:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Prima controlla ogni file rispetto a `SHA256SUMS`, e si ferma, senza cambiare nulla, se uno è diverso. Poi carica ogni immagine in Docker con il nome con cui la eseguono i file compose, estrae i file della release nella nuova cartella `oneuptime`, e scrive il suo `config.env`, con `APP_TAG` impostato sulla release. Imposta lì `HOST` e le impostazioni qui sotto, poi avvia OneUptime: `cd oneuptime && npm start`.
:::

Queste impostazioni in `config.env` disattivano ogni connessione che OneUptime apre di sua iniziativa, come fanno i valori del chart qui sopra:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Le connessioni che restano sono quelle in [Cosa si collega ancora all'esterno](#cosa-si-collega-ancora-allesterno). Anche le loro impostazioni sono in `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` per l'accesso MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` per i controlli di revoca dei certificati, e `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` o `CLAMAV_HOST` per ClamAV.

### Aggiornare da un bundle

Salva la release successiva allo stesso modo, trasferisci la sua cartella ed esegui, nella cartella dell'installazione:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Prima di cambiare qualsiasi cosa, `npm run update` controlla ogni file del bundle rispetto a `SHA256SUMS`, e che il bundle contenga l'edizione eseguita da questa installazione, per il processore di questo server. Poi prende i file della release dal bundle invece che da GitHub, passando per i controlli di ogni aggiornamento: la protezione sulla versione principale, il backup e lo spazio sul disco. Carica le immagini in Docker prima che i file cambino, salta `docker compose pull`, imposta `APP_TAG` sulla release e la avvia. Leggi prima le note della release in [Aggiornamento](/docs/installation/upgrading), e avanza di una versione principale alla volta, con un bundle per ciascuna. `npm run rollback` torna indietro allo stesso modo, dal bundle della release a cui torna: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Quando `npm run update` non riesce a raggiungere GitHub e non ha un bundle, lo dice, spiega come aggiornare da un bundle, e non cambia nulla.

### Usare il tuo registry

Per scaricare invece le immagini da un registry nella rete isolata, fai il push del bundle in quel registry, come per il chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Poi imposta `IMAGE_REGISTRY` in `config.env` sul registry, così come lo stampa `push`:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose scarica allora ogni immagine da lì, anche quelle dei database, con i nomi che dà loro Docker Hub, come `registry.example.com/oneuptime/app:14.0.102` e `registry.example.com/postgres:15`. Anche `backup.sh`, `restore.sh` e la copia dei backup fuori dal server prendono le loro da lì. Un registry con un percorso, come `registry.example.com:5000/oneuptime`, funziona allo stesso modo. Se l'impostazione è vuota, le immagini arrivano da Docker Hub.

I file della release arrivano comunque nel suo bundle: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` li prende da lì e carica anche le sue immagini con i nomi del tuo registry, così non viene scaricato nulla. Con un mirror del repository OneUptime nella rete isolata come `origin` dell'installazione, `npm run update` prende i file dal mirror e scarica le immagini dal tuo registry, una volta che vi hai fatto il push della release.

## Cosa si collega ancora all'esterno

Con i valori qui sopra, OneUptime non apre di sua iniziativa alcuna connessione fuori dalla tua rete. Ciò che resta si collega all'esterno solo quando qualcuno lo configura o lo usa:

| Connessione | Quando | Nella rete isolata |
| --- | --- | --- |
| Notifiche push dell'app mobile | Qualcuno accede all'app mobile di OneUptime su questo server: le notifiche push passano dal relay push di OneUptime su `oneuptime.com`, oppure da Expo con un tuo token. | Contatta invece le persone via email, webhook o un server di chat nella tua rete. Vedi [Notifiche push](/docs/self-hosted/push-notifications). Su un telefono Android l'app può ricevere i suoi avvisi tramite un server push gestito da te: vedi [Avvisa i telefoni senza Google](/docs/self-hosted/push-notifications#push-nelle-reti-isolate-con-unifiedpush). Per gli avvisi sui telefoni in una rete isolata, senza APNs/FCM, puoi anche pubblicare direttamente su un broker MQTT interno con i [canali di notifica personalizzati](/docs/self-hosted/custom-notification-channels#trasporto-tramite-broker-mqtt) della Enterprise Edition. Abbinali al [modello Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), verificabile, senza GMS e scritto in puro Kotlin, per gli avvisi sui dispositivi Android gestiti con un MDM. |
| Controlli DNSSEC dei monitor DNS | Un monitor DNS senza un proprio server DNS controlla DNSSEC tramite `8.8.8.8`. | Dai a ogni monitor DNS il tuo server DNS. |
| Monitor dei domini | Leggono i dati di registrazione dai server RDAP dei registri dei domini, trovati tramite IANA. | Non usare i monitor dei domini. |
| Controlli di revoca dei certificati | Per un monitor di un indirizzo `https`, la sonda chiede all'emittente del certificato se lo ha revocato, all'indirizzo che il certificato indica. | Lasciali attivi per i certificati della tua autorità di certificazione, che risponde nella rete isolata. Per quelli di un'autorità pubblica, imposta `probes.one.certificateRevocationCheckEnabled: false`: altrimenti la sonda attende qualche secondo ogni emittente che non riesce a raggiungere. |
| Accesso MCP | I metadati di un client MCP che li indica con un indirizzo vengono letti da quell'indirizzo. | Imposta `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certificati | L'installazione richiede un certificato a Let's Encrypt per il proprio indirizzo quando attivi `ssl.provision`, e per il dominio proprio di una pagina di stato su cui non ne è stato caricato uno. | Servi il suo indirizzo con un tuo certificato, da `ssl.certificate.existingSecret` (vedi [Usare il tuo certificato](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), e carica un certificato per il dominio di ogni pagina di stato. Per fidarsi delle CA PKI interne in OneUptime, nei backup e nel tiering a freddo S3/Ceph/MinIO di ClickHouse e nel SIP Voice Gateway senza disabilitare la verifica TLS, imposta `ssl.trustedCaBundle` in Helm o `TRUSTED_CA_CERTIFICATES_FILE` in Docker Compose. |
| Scansione antimalware | Con `clamav.enabled`, il ClamAV del chart scarica le sue firme da `database.clamav.net` all'avvio, e le mantiene aggiornate. | Punta `clamav.privateMirror` a un mirror interno di firme CVD (con `ssl.trustedCaBundle` per i mirror HTTPS con una CA interna), imposta `clamav.disableFreshclam: true` con firme precaricate in `clamav.existingSignaturesPvc`, oppure esegui un tuo demone ClamAV e imposta `clamav.host` sul suo indirizzo. Su Docker Compose, imposta `CLAMAV_PRIVATE_MIRROR` o `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrazioni | Email, SMS e chiamate, Slack e Microsoft Teams, modelli di IA ospitati: ciascuna solo una volta che l'hai configurata. | Usa il tuo server di posta, un [gateway per SMS e chiamate](/docs/self-hosted/sms-and-call-gateway) e un [modello che esegui tu](/docs/ai/llm-provider). |

[Connessioni in uscita dalla tua rete](/docs/self-hosted/architecture#connessioni-in-uscita-dalla-tua-rete) elenca ogni connessione che apre un'installazione self-hosted, con la pagina di ciascuna.

## Risoluzione dei problemi

:::details push si ferma con "does not match SHA256SUMS"
Un file è cambiato durante il trasferimento. Copia di nuovo la cartella; `push` non fa il push di nulla finché ogni file non corrisponde. `load` e `npm run update` si fermano allo stesso modo, prima di caricare un'immagine o di cambiare un file.
:::

:::details I pod restano in ImagePullBackOff
Verifica che `imagePullSecrets` nomini un secret che esiste nel namespace della release, e che `kubectl describe pod` mostri un'immagine del tuo registry. Un'immagine che nomina ancora un altro registry è una di quelle che `global.imageRegistry` lascia come sono scritte: vedi la nota sotto [Installare dal tuo registry](#installare-dal-tuo-registry).
:::

:::details Qualcos'altro non funziona
Esegui il `diagnose.sh` del bundle su un computer il cui `kubectl` raggiunge il cluster: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Controlla i pod, i database e l'indirizzo che le persone aprono, e dice cosa correggere. Vedi [Controllare l'installazione](/docs/installation/kubernetes#controllare-linstallazione).
:::

## Passaggi successivi

:::cards
- [Sicurezza della supply chain](/docs/self-hosted/supply-chain-security): Verifica ogni immagine e il chart prima che passino dall'altra parte.
- [Guida all'hardening](/docs/self-hosted/hardening): Blinda l'installazione per una rete regolamentata.
- [Mappatura dei controlli NIST SP 800-53](/docs/self-hosted/nist-800-53): Cosa copre OneUptime, e cosa resta a tuo carico.
- [Edizione Enterprise](/docs/self-hosted/enterprise): Edizioni, licenze e attivazione offline.
:::

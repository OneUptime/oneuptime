# Ambienti cloud

Un **Ambiente cloud** è il luogo in cui i tuoi container girano su una piattaforma cloud gestita: l'account e la regione di un cluster ECS, il progetto e la regione di Cloud Run, la sottoscrizione e la regione di Container Apps. OneUptime lo crea la prima volta che la tua telemetria arriva con gli attributi di risorsa giusti, e raggruppa ogni carico di lavoro che vi gira. Non c'è niente da registrare a mano.

Gli ambienti sono elencati in Piattaforme applicative, un prodotto a sé: **Piattaforme applicative → Panoramica** li raggruppa per piattaforma e mostra per primi quelli che hanno smesso di inviare dati, **Piattaforme applicative → Tutte le app** elenca ogni app che eseguono, e **Piattaforme applicative → Tutti gli ambienti** li elenca tutti. Le risorse dei tuoi account cloud, come macchine virtuali, bucket e database gestiti, sono in Cloud: vedi [Risorse cloud](/docs/telemetry/cloud-resources).

Per vedere gli ambienti o le app di un account cloud, filtra **Tutti gli ambienti** o **Tutte le app** con il chip di filtro **Account cloud**: elenca ogni account in cui si trovano gli ambienti, sotto il suo cloud, e mantiene gli account che scegli, oppure tutti gli altri. In **Cloud → Panoramica**, la scheda **Piattaforme applicative** conta gli ambienti e le app dei tuoi account cloud collegati, e ogni conteggio apre il suo elenco con il chip già impostato su quegli account. Rimuovi il chip per vedere l'elenco completo.

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): Task su Fargate o EC2, con CPU e memoria di ogni task.
- [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run): Servizi e job, elencati anche come funzioni serverless.
- [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps): Repliche, con regione e sottoscrizione impostate a mano.
- [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms): Elastic Beanstalk, App Runner, App Engine, App Service e Container Instances.
:::

## Come funziona

```mermaid title="Come la telemetria diventa un ambiente cloud"
flowchart TB
    subgraph workload["Il tuo carico di lavoro"]
        direction LR
        app["App con un<br/>SDK OpenTelemetry"]
        sidecar["Collector sidecar<br/>(facoltativo)"]
    end
    app -->|"OTLP"| sidecar
    app -->|"OTLP + token"| ingest["OneUptime"]
    sidecar -->|"OTLP + token"| ingest
    ingest -->|"cloud.platform<br/>gestita"| env["Ambiente cloud<br/>piattaforma · regione<br/>· account"]
    ingest -->|"service.name"| svc["Servizi"]
    env --> inst["Istanze<br/>una riga per task"]
```

- **Un rilevatore di risorse dice dove gira il carico di lavoro.** Un rilevatore di risorse OpenTelemetry, nell'SDK o in un collector, legge i metadati della piattaforma e imposta `cloud.platform`, `cloud.account.id` e `cloud.region` su tutto ciò che il carico di lavoro invia. Dove non esiste un rilevatore, li imposti tu.
- **L'ambiente raggruppa tutto.** Ogni carico di lavoro con la stessa piattaforma, lo stesso account e la stessa regione finisce in un unico ambiente. I servizi mantengono le proprie righe in **Servizi**.
- **Ogni task in esecuzione è un'istanza.** La scheda **Istanze** dell'ambiente elenca i suoi task, le istanze o le repliche in esecuzione, con CPU e memoria in tempo reale quando la piattaforma può fornirle.
- **Ogni servizio è un'app.** Un servizio ECS, un servizio Cloud Run o una Container App è un'app del suo ambiente, e OneUptime conserva le revisioni che esegue: vedi [App e distribuzioni](#app-e-distribuzioni).
- **Contano anche i log di CloudWatch trasmessi.** Un account AWS che [trasmette i suoi log di CloudWatch](/docs/telemetry/cloud-streaming) mette i log dei suoi servizi App Runner, dei suoi ambienti Elastic Beanstalk, e dei suoi task e cluster ECS nella scheda **Log** del loro ambiente, e l'ambiente compare con loro se nessuna app vi ha ancora inviato dati. Non creano nessuna app: un'app prende il nome dalla sua telemetria.

## Prima di iniziare

- **Una chiave di acquisizione.** Crea una chiave **Server** in **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** e copia il suo token: vedi [Creare una chiave di acquisizione](/docs/telemetry/open-telemetry#creare-una-chiave-di-acquisizione). È un segreto: ogni pagina di piattaforma mostra dove conservarlo nell'archivio di segreti di quel cloud.
- **OpenTelemetry nella tua applicazione.** Un SDK OpenTelemetry che esporta OTLP, oppure un OpenTelemetry Collector che gira accanto all'applicazione.

## Piattaforme supportate

| Piattaforma | `cloud.platform` | `cloud.*` compilati da | Identità dell'istanza | Guida |
| ------------------------- | --------------------------- | ---------------------- | --------------------------------- | ------------------------------------------------------------------ |
| AWS ECS / Fargate | `aws_ecs` | rilevatore di risorse | `aws.ecs.task.arn` | [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs) |
| AWS Elastic Beanstalk | `aws_elastic_beanstalk` | rilevatore di risorse | `host.id` | [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms) |
| AWS App Runner | `aws_app_runner` | a mano | `host.name` | [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms) |
| Google Cloud Run | `gcp_cloud_run` | rilevatore di risorse | `faas.instance` | [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run) |
| Google App Engine | `gcp_app_engine` | rilevatore di risorse | `faas.instance` | [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms) |
| Azure Container Apps | `azure_container_apps` | rilevatore di risorse | `azure.container_app.instance.id` | [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps) |
| Azure Container Instances | `azure_container_instances` | a mano | `host.name` | [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms) |
| Azure App Service | `azure_app_service` | rilevatore di risorse | `azure.app_service.instance.id` | [Altre piattaforme cloud](/docs/telemetry/cloud-other-platforms) |

- **Rilevatore di risorse:** un rilevatore di risorse OpenTelemetry, nell'SDK o nel processore `resourcedetection` del Collector, imposta per te gli attributi `cloud.*`.
- **A mano:** non esiste un rilevatore, quindi metti gli attributi in `OTEL_RESOURCE_ATTRIBUTES`. La pagina della piattaforma mostra la riga esatta.
- **I rilevatori Azure sanno meno.** I rilevatori di Container Apps non conoscono né la regione né la sottoscrizione, e quelli di App Service per Node.js e .NET non conoscono la sottoscrizione (quello del Collector sì): imposta tu ciò che manca.
- **Le grafie Azure con il punto funzionano.** I rilevatori Azure per Node.js e .NET scrivono `azure.container_apps` e `azure.app_service`. OneUptime li riscrive nei valori con il trattino basso indicati sopra quando li riceve.

## Come OneUptime identifica un ambiente

Esiste un ambiente per ogni combinazione di tre attributi di risorsa:

| Attributo | Obbligatorio | Che cos'è |
| ------------------ | -------- | ------------------------------------------------------------------------------------------- |
| `cloud.platform` | Sì | Uno dei valori di [Piattaforme supportate](#piattaforme-supportate) |
| `cloud.account.id` | No | L'ID dell'account AWS, l'ID del progetto Google Cloud o l'ID della sottoscrizione Azure |
| `cloud.region` | No | La regione, ad esempio `us-east-1`, `us-central1` o `eastus` |

OneUptime unisce i tre con `|` nella **chiave dell'ambiente**, e dà all'ambiente un nome basato sugli stessi valori, ad esempio _AWS ECS · us-east-1 · 123456789012_:

```text title="Chiavi dell'ambiente"
aws_ecs|123456789012|us-east-1
gcp_cloud_run|my-project|us-central1
azure_container_apps|00000000-0000-0000-0000-000000000000|eastus
```

> [!IMPORTANT]
> Una parte mancante resta nella chiave come segmento vuoto: `aws_ecs||us-east-1`. Così un carico di lavoro che omette `cloud.account.id` finisce in un ambiente diverso da uno che lo imposta. È il motivo più comune per cui vedi due ambienti dove te ne aspettavi uno.

### Identità dell'istanza

All'interno di un ambiente, ogni task, istanza o replica in esecuzione ottiene una riga in **Istanze**. Il suo nome viene dal primo di questi attributi di risorsa presente nella telemetria:

1. `aws.ecs.task.id`
2. `aws.ecs.task.arn` (abbreviato all'ID del task)
3. `faas.instance`
4. `azure.container_app.instance.id`
5. `azure.app_service.instance.id`
6. `service.instance.id`
7. `container.id`
8. `host.id`
9. `host.name`

L'identità propria della piattaforma viene prima di proposito. Un collector sidecar e l'SDK dell'applicazione la vedono entrambi, e sopravvive ai riavvii. Un SDK di solito inventa un nuovo `service.instance.id` per ogni processo (l'SDK Node.js lo fa per impostazione predefinita), quindi usarlo come chiave dividerebbe un task ECS in due righe. `service.instance.id` si usa quando la piattaforma non imposta un'identità propria. La colonna **Identità dell'istanza** in [Piattaforme supportate](#piattaforme-supportate) indica l'attributo usato da una configurazione tipica su ogni piattaforma.

### Aggiungere un ambiente

L'acquisizione crea gli ambienti per te, quindi non c'è nulla da inserire. Apri **Piattaforme applicative → Tutti gli ambienti** e fai clic su **Aggiungi ambiente cloud**: scegli dove gira la tua app, e la guida mostra le impostazioni OpenTelemetry di quella piattaforma, con il tuo URL di OneUptime e la tua chiave di acquisizione già inseriti. Il suo ultimo passaggio, **Attendi che si connetta**, indica quando sono arrivati i primi dati dell'ambiente e ne mostra il link. Per mostrare un altro nome, scegli **Modifica dettagli** nella scheda **Dettagli dell'ambiente** della pagina **Impostazioni** dell'ambiente e inseriscilo in **Nome visualizzato**.

## App e distribuzioni

Ogni servizio che un ambiente esegue è una sua app, chiamata come la chiama la console della piattaforma. **Piattaforme applicative → Tutte le app** elenca ogni app con la revisione che esegue e le sue richieste, il suo tasso di errore e la sua latenza p95 nell'ultima ora, e la scheda **App** di un ambiente elenca le sue. Un'app di App Service che non invia tracce vi mostra invece i numeri del suo sito da Azure Monitor: le richieste che Azure ha contato, la quota a cui ha risposto con uno stato 5xx e il tempo di risposta medio. Lo stesso fa un'app su Container Apps, Cloud Run, App Engine o App Runner, con i numeri che misura il suo cloud; le richieste di un'app ECS vengono solo dalle sue tracce.

| Piattaforma | App | Separata per | Revisione |
| --- | --- | --- | --- |
| AWS ECS / Fargate | `aws.ecs.task.family`, altrimenti `service.name` | `aws.ecs.cluster.arn` | `aws.ecs.task.revision`, altrimenti `service.version` o `container.image.tag` |
| AWS Elastic Beanstalk | `service.name` | `deployment.environment.name` | `service.version` |
| AWS App Runner | `service.name` | — | `service.version`, altrimenti `container.image.tag` |
| Google Cloud Run | `faas.name`, altrimenti `service.name` | — | `faas.version`, altrimenti `service.version` |
| Google App Engine | `faas.name`, altrimenti `service.name` | — | `faas.version`, altrimenti `service.version` |
| Azure Container Apps | `service.name` | — | `service.version`, altrimenti `container.image.tag` |
| Azure Container Instances | `service.name` | — | `service.version`, altrimenti `container.image.tag` |
| Azure App Service | `service.name` | `deployment.environment.name` | `service.version` |

Il primo attributo che la telemetria porta dà il nome all'app, quindi anche un'app su una piattaforma senza rilevatore di risorse è un'app, tramite il suo `service.name`. Lo `unknown_service` che un SDK riporta quando non è impostato alcun `service.name` non dà il nome a nessuna app.

- **Una revisione che l'app non ha mai eseguito è una distribuzione.** OneUptime registra quale revisione ha sostituito e quando. La prima revisione che OneUptime vede è l'inizio della storia dell'app, non una distribuzione.
- **Tornare indietro è un rollback.** Quando la revisione che un'app esegue non segnala nulla per 15 minuti mentre una che eseguiva prima continua a girare, OneUptime registra un rollback a quella.
- **Entrambi sono modifiche.** Ognuno è una linea tratteggiata nei grafici dell'app e dell'ambiente, una riga nel **Feed** dell'ambiente e un [evento di modifica](/docs/telemetry/change-events) che OneUptime AI legge quando indaga su un incidente nell'ambiente. **Distribuzioni recenti** in **Piattaforme applicative → Panoramica** elenca le più recenti.
- **Per ogni app si registrano al massimo 12 nuove revisioni in un'ora.** Altrimenti una `service.version` che cambia a ogni build sarebbe una distribuzione al minuto.

La pagina di un'app ha una **Panoramica** con le sue richieste, gli errori, la latenza, le istanze e le revisioni in esecuzione ora, una scheda **Revisioni** con i numeri di ogni revisione, le schede **Istanze**, **Log** e **Tracce** filtrate sull'app, e una scheda **Raccomandazioni** con i monitor che OneUptime consiglia per l'app: operazioni non riuscite, raffiche di errori, traffico che si ferma e richieste lente, letti dagli span dell'app e dalla sua `http.server.request.duration`, ciascuno collegato all'ambiente dell'app. **Configura gli avvisi** la apre; per un'app il cui nome è troppo lungo per filtrarne la telemetria, apre invece i monitor consigliati del servizio dell'app, in **Servizi**.

Un numero che l'app non ha mai inviato non viene mostrato come 0. I riquadri di richieste, tasso di errore e latenza di un'app che non ha inviato tracce mostrano **Nessuna traccia ricevuta**, e il riquadro **Istanze** di un'app in esecuzione la cui telemetria non nomina alcuna istanza mostra **Non segnalato**. Finché l'app non invia tracce, log, un'istanza e una versione, la sua **Panoramica** si apre con una **Verifica della configurazione**: una riga per ogni tipo di telemetria, **Ricevuti**, **Non ricevuto** o **Da configurare**, e cosa aggiungere.

Un'app che non invia nulla per 30 giorni viene rimossa con le sue revisioni, così come una revisione che nessuna istanza segnala per 30 giorni, a meno che l'app la esegua ancora. I giorni si contano a ritroso dall'ultima telemetria dell'ambiente, quindi un ambiente che non invia più nulla conserva le sue app. Su un OneUptime self-hosted, `CLOUD_APP_RETENTION_DAYS` imposta i 30.

## Che cosa non è un ambiente cloud

| Usi | Dove compare | Perché |
| ------------------------------------------------------------------------------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------- |
| EC2, Compute Engine, Azure VM (`aws_ec2`, `gcp_compute_engine`, `azure_vm`) | **Host** | Una macchina virtuale è un host. Vedi [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector) |
| EKS, GKE, AKS, Kubernetes autogestito | **Kubernetes** | Instradato dagli attributi `k8s.*`. Vedi [Agent Kubernetes](/docs/telemetry/kubernetes-agent) |
| Lambda, Cloud Functions, Azure Functions (`aws_lambda`, `gcp_cloud_functions`, `azure_functions`) | **Funzioni serverless** | Instradato da `faas.name`, o da `service.name` su una `cloud.platform` FaaS. Vedi [Funzioni serverless](/docs/telemetry/serverless-functions) |
| Load balancer, bucket, database gestiti e altre risorse IaaS o PaaS | **Risorse cloud** | Scoperte dalle metriche che pubblicano Azure Monitor, CloudWatch e Cloud Monitoring. Vedi [Risorse cloud](/docs/telemetry/cloud-resources) |

> [!NOTE]
> Cloud Run e App Engine compaiono in due posti di proposito. Il loro rilevatore imposta sia una `cloud.platform` gestita sia `faas.name`, quindi ogni servizio è anche una **Funzione serverless** a sé, mentre l'**Ambiente cloud** raggruppa ogni servizio di quel progetto e di quella regione. La stessa telemetria viene archiviata in entrambi.

## Collegare un carico di lavoro

Ogni pagina di piattaforma riporta questi passaggi con i comandi e le schermate di console di quel cloud. In sintesi:

:::steps
### Mettere gli attributi cloud sulla telemetria

:::tabs
@tab Collector sidecar
Un secondo container nel task, nell'istanza o nella replica. L'applicazione esporta verso `localhost:4318`, e il processore `resourcedetection` del collector imposta `cloud.*` su tutto ciò che lo attraversa. Il collector custodisce il token e, su ECS, invia anche CPU e memoria di ogni task:

```yaml title="collector.yaml"
processors:
  resourcedetection:
    detectors: [env, ecs] # [env, gcp] on Cloud Run and App Engine; [env, azurecontainerapps] on Container Apps
    timeout: 5s
```
@tab SDK direct
L'SDK dell'applicazione esporta direttamente verso OneUptime. Attiva nell'SDK il rilevatore di risorse della piattaforma, ad esempio `OTEL_NODE_RESOURCE_DETECTORS=env,host,os,aws` in Node.js: ogni pagina di piattaforma indica l'impostazione per ogni linguaggio. Nessun container in più, e nessuna CPU o memoria del container.
:::

### Esportare OTLP verso OneUptime

:::tabs
@tab Collector sidecar
```yaml title="collector.yaml"
exporters:
  otlphttp/oneuptime:
    endpoint: https://oneuptime.com/otlp
    headers:
      x-oneuptime-token: ${env:ONEUPTIME_TOKEN}
    sending_queue:
      sizer: items
      queue_size: 100000
      batch: {}

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
    metrics:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
    logs:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
```

Il collector risolve `${env:ONEUPTIME_TOKEN}` da una variabile d'ambiente che la piattaforma compila dal proprio archivio di segreti: Secrets Manager, Secret Manager o i segreti di Container Apps.
@tab SDK direct
```bash
OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_TELEMETRY_INGESTION_TOKEN"
```
:::

Se ospiti OneUptime in autonomia, usa `https://YOUR-ONEUPTIME-HOST/otlp`.

### Verificare la connessione

```bash
curl -i https://oneuptime.com/otlp/v1/validate \
  -H "x-oneuptime-token: YOUR_TELEMETRY_INGESTION_TOKEN"
```

`200` con `"valid": true` significa che il token è accettato. `401` significa che è sconosciuto, revocato, disattivato o scaduto, e il `message` della risposta dice quale. Entro un minuto dal primo span, log o metrica, l'ambiente compare in **Piattaforme applicative → Tutti gli ambienti**.
:::

> [!TIP]
> Gli stessi passaggi sono nella dashboard, con il tuo token già inserito: in **Piattaforme applicative → Tutti gli ambienti**, fai clic su **Aggiungi ambiente cloud**. Anche la scheda **Documentazione** di ogni ambiente li mostra.

## Che cosa ottieni

La **Panoramica** di un ambiente mostra:

- **Richieste**, **Tasso di errore** e **Latenza p95**, dagli span in cui le richieste entrano nei tuoi servizi, con grafici di richieste, errori e memoria nell'intervallo di tempo che scegli e una linea tratteggiata a ogni distribuzione.
- **CPU** e **Memoria** delle istanze attive, e un elenco **Istanze principali per CPU**. Provengono da metriche `container.cpu.utilization` e `container.memory.usage` che portano l'identità dell'istanza; su ECS, da `ecs.task.cpu.utilized` e `ecs.task.memory.utilized` del receiver `awsecscontainermetrics`.
- **Istanze**: quante hanno segnalato negli ultimi 15 minuti. La scheda **Istanze** ha una riga per ciascuna.
- **App**: le app che l'ambiente esegue, per prime quelle che richiedono un'occhiata, con le loro richieste e i loro errori nell'ultima ora.
- Le schede **Log**, **Tracce** e **Metriche**, filtrate sull'ambiente.

Un ambiente che non ha ancora inviato nulla mostra **In attesa**. Uno la cui telemetria si ferma per 15 minuti mostra **Disconnesso**, e lo span, log o metrica successivo lo riporta a **Connesso**. Il tempo in cui OneUptime stesso era fermo o stava recuperando non conta nei 15 minuti.

### Etichette e proprietari

- **Dalla tua telemetria:** un attributo di risorsa come `oneuptime.label.team=payments` aggiunge l'etichetta `team:payments` all'ambiente.
- **Dalle regole:** **Piattaforme applicative → Impostazioni → Regole etichette** e **Regole del proprietario** aggiungono etichette e proprietari agli ambienti corrispondenti. Le regole di Cloud sono per le risorse dei tuoi account cloud, e una regola creata prima che i due venissero separati vale per entrambi. Vedi [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules).

## Risoluzione dei problemi

[Risoluzione dei problemi cloud](/docs/telemetry/cloud-troubleshooting) esamina ogni guasto nell'ordine in cui si verifica: un ambiente che non compare mai, che finisce in **Host** o solo in **Funzioni serverless**, che non ha istanze né CPU e memoria, che mostra **Disconnesso**, che si divide in due, o che è stato creato a mano e non viene mai associato.

## Prossimi passi

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): La configurazione più comune, con una definizione del task completa.
- [Risoluzione dei problemi cloud](/docs/telemetry/cloud-troubleshooting): Cosa controllare quando un ambiente manca o è sbagliato.
- [Risorse cloud (IaaS e PaaS)](/docs/telemetry/cloud-resources): Load balancer, bucket e database gestiti, dal monitoraggio del tuo stesso cloud.
- [Funzioni serverless](/docs/telemetry/serverless-functions): Lambda, Cloud Functions e Azure Functions.
:::

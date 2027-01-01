# Collegare un account cloud

Collega un account AWS, una sottoscrizione Azure o un progetto Google Cloud dalla dashboard, e OneUptime elenca ogni risorsa che contiene, legge le loro metriche principali e dice come sta ciascuna, registra cosa vi è cambiato e cosa dice il tuo provider cloud sul loro stato, e legge quanto costa l'account e come potrebbe costare meno. Esegui un comando nel terminale del browser del tuo cloud e incolli ciò che stampa: nessun collector da far girare, niente da installare.

:::cards
- [Amazon Web Services](#amazon-web-services): Un ruolo IAM con cui OneUptime accede, o una chiave di accesso.
- [Microsoft Azure](#microsoft-azure): Un'app con i ruoli Monitoring Reader e Cost Management Reader.
- [Google Cloud](#google-cloud): Un account di servizio con sei ruoli di sola lettura.
- [Cosa legge OneUptime](#cosa-legge-oneuptime): Risorse, metriche, modifiche, eventi di stato e costi, con quale frequenza e quanto costa leggerli.
- [Costi e risparmi del cloud](/docs/telemetry/cloud-costs): Quanto costa ogni account, i modi per spendere meno e budget che avvisano.
- [Trasmettere metriche e log di CloudWatch](/docs/telemetry/cloud-streaming): Ogni metrica in pochi minuti, e CloudWatch Logs, tramite Amazon Data Firehose.
- [Trasmettere metriche e log di Azure Monitor](/docs/telemetry/cloud-streaming-azure): Le metriche chiave in pochi minuti, e i log delle risorse, letti dagli hub eventi della tua sottoscrizione.
- [Trasmettere i log di Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Ogni log appena viene scritto, inviato tramite Pub/Sub.
- [Sicurezza dei dati](#sicurezza-dei-dati): Cosa permette di leggere la connessione a Sicurezza dei dati, e cosa aggiunge al comando ogni livello.
- [Azioni di risparmio](#azioni-di-risparmio): L'accesso ristretto con cui OneUptime realizza i risparmi che approvi.
- [Consenti all'IA di correggere i problemi](#consenti-allia-di-correggere-i-problemi): Un comando in più, e OneUptime AI può correggere ciò che trova.
:::

## Come funziona

```mermaid title="Dal tuo cloud alle risorse cloud"
flowchart TB
    cmd["Un comando nel<br/>terminale del cloud"] --> access["Accesso in sola lettura"]
    access --> ou["OneUptime lo legge<br/>ogni pochi minuti"]
    ou --> res["Risorse cloud"]
    ou --> met["Metriche"]
    ou --> chg["Modifiche ed<br/>eventi di stato"]
```

- **L'accesso può solo leggere.** Il comando crea un accesso che legge le tue risorse e la loro configurazione, le loro metriche, cosa è cambiato, gli eventi di stato del tuo provider e quanto costa l'account, e nient'altro: le azioni elencate sotto su AWS, i ruoli **Monitoring Reader** e **Cost Management Reader** su Azure, con **Reservations Reader** e **Savings plan Reader** quando un amministratore globale li assegna, e sei ruoli di lettura su Google Cloud. OneUptime non legge mai dati o segreti con esso, tranne righe di log se lasci che l'IA legga i log di un account, e campioni di contenuto se li attivi per [Sicurezza dei dati](#sicurezza-dei-dati). Eliminalo per togliere l'accesso a OneUptime.
- **OneUptime legge secondo una pianificazione.** Ogni 5 minuti per Azure e Google Cloud, e ogni 10 minuti per AWS, a meno che tu non scelga un altro intervallo quando colleghi. Ogni lettura registra anche cosa è cambiato dalla precedente, e ogni 30 minuti una lettura elenca di nuovo ogni risorsa.
- **I log richiedono un passaggio in più.** Nessun cloud lascia leggere i propri log come le proprie metriche: arrivano tramite uno stream che configuri nel cloud e che il tuo cloud addebita. Una volta collegato un account, OneUptime dice cosa raccoglie e propone **Configura i log**, e in **Cloud → Collega** la riga **Log** di ogni connessione dice se i suoi log arrivano, con **Configura i log** accanto finché non arrivano.
- **Ogni risorsa ha una pagina propria.** Le risorse compaiono in **Cloud → Tutte le risorse** con il loro stato, le metriche principali, i proprietari e le etichette. La pagina di una risorsa elencata mostra anche le sue **Risorse connesse** (dove viene eseguita, cosa le invia traffico), i suoi endpoint, tag e impostazioni, e i suoi **Incidenti**, **Avvisi** e **Modifiche**. Cerca nell'elenco un indirizzo IP o un nome host, anche solo in parte, per vedere quale risorsa vi risponde.
- **Ogni account ha una pagina propria.** Gli account compaiono in **Cloud → Account** con le loro risorse per tipo e regione, i loro **Costi**, le loro **Modifiche** e una **Topologia** di come si incastrano le loro risorse.
- **Cloud si apre sulla sua panoramica.** **Cloud → Panoramica** elenca le risorse che richiedono attenzione e perché, quanto costano gli account questo mese e quanto i tuoi cloud dicono che si potrebbe risparmiare. [Costi e risparmi del cloud](/docs/telemetry/cloud-costs) spiega come vengono letti costi, risparmi e budget. Quando i tuoi account eseguono app su piattaforme applicative gestite, la scheda **Piattaforme applicative** ne conta gli ambienti e le app, e ogni conteggio apre quell'elenco in Piattaforme applicative, già filtrato su quegli account.
- **OneUptime AI legge cosa è cambiato.** Un'indagine su un incidente o un avviso collegati a una risorsa cloud legge per prime le modifiche di quella risorsa, e rilegge il log attività dell'account quando inizia.

## Prima di iniziare

- **Un Proprietario del progetto, un Amministratore del progetto o un Amministratore del cloud.** Solo loro possono collegare, testare e modificare gli account cloud.
- **Il terminale del tuo cloud** (AWS CloudShell, Azure Cloud Shell o Google Cloud Shell), con l'accesso di qualcuno che può creare un ruolo o un utente IAM, una registrazione app o un account di servizio.

## Amazon Web Services

:::steps
### Aprire il modulo AWS

Vai in **Cloud → Collega** e scegli **Amazon Web Services**.

### Eseguire il comando in AWS CloudShell

Scegli come accede OneUptime. Un **Ruolo IAM** è il modo consigliato: non viene salvato nulla di segreto e puoi eliminare il ruolo in qualsiasi momento. Il modulo mostra il comando scritto per il tuo progetto: crea un ruolo che si fida dell'account AWS di OneUptime con l'ID esterno del tuo progetto, e stampa l'ARN del ruolo.

In **Cosa leggere**, scegli questo account oppure ogni account della tua AWS Organization. Esegui il comando dell'organizzazione nel suo account di gestione: aggiunge uno StackSet che mette lo stesso ruolo in ogni account, ora e man mano che se ne aggiungono, e permette al ruolo dell'account di gestione di elencare gli account. Una connessione legge fino a 50 account.

Usa una **Chiave di accesso** quando un ruolo non è possibile: legge solo il proprio account. Questo comando crea un utente con le stesse autorizzazioni e ne stampa la chiave:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Incollare ciò che ha stampato il comando AWS

Incolla tutto ciò che il comando ha stampato in **Cosa ha stampato il comando**. OneUptime ne ricava l'ARN del ruolo, oppure l'ID della chiave di accesso e il suo segreto.

### Testare e collegare AWS

OneUptime testa la connessione appena si apre questo passaggio: accede, conta le risorse che trova e dice quanto costa leggerle. Seleziona **Collega** per salvare.
:::

Il ruolo e l'utente possono fare questo, e nient'altro:

| A cosa servono a OneUptime | Azioni |
| --- | --- |
| Trovare le risorse che segnalano metriche, e leggerne le metriche | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Dare un nome a ogni risorsa e leggerne i tag | `tag:GetResources`, `iam:ListAccountAliases` |
| Elencare ogni risorsa e la sua configurazione, tramite Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Leggere cosa è cambiato: gli eventi di gestione dell'account | `cloudtrail:LookupEvents` |
| Leggere gli eventi di stato di AWS stesso per l'account | `health:DescribeEvent*` |
| Leggere quanto costa l'account, da Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Leggere i modi per spendere meno, da Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Leggere lo stato attuale e gli eventi recenti di una risorsa durante un'indagine | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Leggere le quote dell'account durante un'indagine | `servicequotas:ListServiceQuotas` |
| Leggere righe di log, solo se lasci che l'IA legga i log di un account | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Elencare gli account dell'organizzazione, dal suo account di gestione | `organizations:ListAccounts` |

`apigateway:GET` è consentito solo sulle definizioni delle API stesse, mai sulle loro chiavi, e solo il ruolo dell'account di gestione può elencare gli account dell'organizzazione. Le letture di Cost Explorer sono consentite come tre famiglie di azioni `Get`, su costi, Savings Plans e prenotazioni, che non cambiano nulla: né il ruolo né l'utente possono acquistare, rinnovare o restituire un impegno. AWS Health risponde solo agli account con un piano di supporto Business, Enterprise On-Ramp o Enterprise: senza, OneUptime chiede di nuovo un giorno dopo.

In ogni regione, OneUptime elenca le istanze e i volumi EC2, le VPC, le subnet e i gruppi di sicurezza, i gateway NAT, i gruppi Auto Scaling, i bilanciatori di carico (Application, Network, Gateway e Classic), i cluster EKS, i cluster e i servizi ECS, le funzioni Lambda, i database RDS, ElastiCache, le code SQS, gli argomenti SNS, le tabelle DynamoDB, i flussi Kinesis, le macchine a stati di Step Functions, le API di API Gateway, i file system EFS, i domini OpenSearch, i servizi App Runner, gli ambienti Elastic Beanstalk, le ACL web WAF, i firewall Network Firewall, i pool di utenti Cognito, le API GraphQL AppSync e gli endpoint SageMaker, con i loro tag, le distribuzioni CloudFront e le loro ACL web una sola volta, in us-east-1, e gli acceleratori Global Accelerator una sola volta, in us-west-2. Registra anche come sono collegati: la subnet e la VPC in cui gira ogni risorsa e i gruppi di sicurezza che la proteggono, dove ogni bilanciatore di carico invia il traffico, e la rete e le istanze dei nodi di ogni cluster EKS. Un ruolo creato prima che OneUptime elencasse un tipo viene comunque letto senza di esso, e senza avvisi: esegui di nuovo il comando per elencare anche quel tipo, come le subnet, i gruppi di sicurezza e i cluster EKS, oppure le ACL web, i firewall, gli acceleratori, i pool di utenti, le API GraphQL e gli endpoint, che vengono allora elencati ancora prima di segnalare una metrica.

OneUptime accede a un ruolo solo quando la sua policy di attendibilità richiede l'ID esterno del tuo progetto, con la condizione `sts:ExternalId` che il comando scrive. Prima di leggere qualsiasi cosa tramite un ruolo, e di nuovo ogni giorno, OneUptime vi accede una volta con un ID esterno che nessun progetto ha: il rifiuto di AWS è il superamento del controllo, quindi il CloudTrail del ruolo mostra un `AccessDenied` di OneUptime circa una volta al giorno, quanti che siano i server OneUptime che lo leggono. Un ruolo che lascia passare quell'accesso permetterebbe a qualsiasi progetto che ne conosce l'ARN di leggere il tuo account tramite OneUptime, quindi OneUptime lo rifiuta, non legge nulla tramite esso e indica quale condizione aggiungere.

> [!NOTE]
> Su un OneUptime self-hosted, la via del **Ruolo IAM** richiede un'identità AWS propria di OneUptime che possa chiamare `sts:AssumeRole`: il ruolo IAM con cui gira il server (il ruolo dei suoi pod su Amazon EKS, impostato in `serviceAccount.annotations` del chart Helm, il suo ruolo di task su Amazon ECS o il suo profilo di istanza su Amazon EC2), oppure la chiave di un utente IAM in `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` e `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, usata ogni volta che è impostata. Senza nessuno dei due, il modulo offre una **Chiave di accesso**.

## Microsoft Azure

:::steps
### Aprire il modulo Azure

Vai in **Cloud → Collega** e scegli **Microsoft Azure**.

### Eseguire il comando in Azure Cloud Shell

Il comando crea un'app con i ruoli **Monitoring Reader** e **Cost Management Reader** sulla tua sottoscrizione attuale, prova a darle **Reservations Reader** e **Savings plan Reader** sul tenant, per elencarne le prenotazioni e i piani di risparmio, cosa che solo un amministratore globale con accesso con privilegi elevati può assegnare (per chiunque altro dice che non sono stati assegnati e prosegue), e stampa i dettagli dell'app con la data di scadenza del suo segreto:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

In **Cosa leggere**, scegli invece ogni sottoscrizione del tenant, e il ruolo viene assegnato al gruppo di gestione radice del tenant:

```bash
SCOPE="/providers/Microsoft.Management/managementGroups/$(az account show --query tenantId --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

### Incollare ciò che ha stampato il comando Azure

Incolla tutto ciò che il comando ha stampato in **Cosa ha stampato il comando**. OneUptime ne ricava `tenant`, `appId`, `password` e la sua data di scadenza.

### Testare e collegare Azure

OneUptime testa la connessione appena si apre questo passaggio. Seleziona **Collega** per salvare.
:::

Per leggere altre sottoscrizioni con la stessa app, assegnale entrambi i ruoli su ciascuna:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime legge ogni sottoscrizione che l'app può leggere, fino a 50, a meno che tu non ne elenchi alcune in **Sottoscrizioni**. Il segreto dell'app smette di funzionare alla data di scadenza: da 30 giorni prima, ogni lettura ti avvisa. Esegui di nuovo il comando e incolla ciò che stampa per dargliene uno nuovo. Una credenziale salvata viene inviata solo all'indirizzo per cui è stata inserita: cambiare il tenant o il suo cloud la richiede di nuovo.

In ogni sottoscrizione, OneUptime elenca le risorse di ogni tipo di cui legge le metriche, con i loro tag, aree geografiche e gruppi di risorse, e anche le subnet di ogni rete virtuale e ogni gruppo di sicurezza di rete, con le sue regole. Registra anche come sono collegati: la subnet e la rete virtuale in cui gira ogni macchina virtuale, interfaccia di rete e set di scalabilità, e i gruppi di sicurezza di rete che la proteggono, sulle sue interfacce e sulla sua subnet, dove ogni bilanciatore di carico e ogni gateway applicazione invia il traffico, e la rete e i set di scalabilità dei nodi di ogni cluster AKS. **Monitoring Reader** legge tutto questo, quindi non c'è altro da concedere.

## Google Cloud

:::steps
### Aprire il modulo Google Cloud

Vai in **Cloud → Collega** e scegli **Google Cloud**.

### Eseguire il comando in Google Cloud Shell

Eseguilo nel progetto da monitorare. Attiva le API che OneUptime legge, crea un account di servizio con i ruoli **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** e **Compute Recommender Viewer**, e ne stampa la chiave:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

In **Cosa leggere**, scegli invece ogni progetto dell'organizzazione, e i ruoli vengono assegnati all'organizzazione del progetto:

```bash
PROJECT_ID=$(gcloud config get-value project)
ORG_ID=$(gcloud projects get-ancestors "$PROJECT_ID" --format="value(id)" | tail -1)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

### Incollare la chiave

Incolla tutto ciò che il comando ha stampato. OneUptime legge il progetto proprio della chiave e la conserva cifrata.

### Testare e collegare Google Cloud

OneUptime testa la connessione appena si apre questo passaggio. Seleziona **Collega** per salvare.
:::

Per leggere altri progetti con lo stesso account di servizio, assegnagli questi ruoli in ciascuno ed elencali in **Progetti**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

La connessione di un'organizzazione legge fino a 50 dei suoi progetti, a meno che tu non ne elenchi alcuni in **Progetti**.

In ogni progetto, OneUptime elenca le istanze Compute Engine, le reti VPC, le subnet e le regole firewall, i bilanciatori di carico con le loro regole di forwarding e i servizi di backend, i bucket Cloud Storage, i cluster GKE, le istanze Cloud SQL, Memorystore e Spanner, i servizi Cloud Run, Cloud Functions e gli argomenti e le sottoscrizioni Pub/Sub, con le loro etichette, regioni e zone. Registra anche come sono collegati: la subnet e la rete in cui gira un'istanza e le regole firewall che le si applicano, dove ogni bilanciatore di carico invia il traffico, e la rete e le VM dei nodi di ogni cluster GKE. Un progetto con la Cloud Asset API disattivata viene comunque collegato, con un avviso che indica il comando per attivarla: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud non ha un'API per i costi di un progetto: OneUptime li legge dall'esportazione del tuo account di fatturazione verso BigQuery, non appena ne indichi la tabella in **Tabella dell'esportazione della fatturazione**. [Costi e risparmi del cloud](/docs/telemetry/cloud-costs#google-cloud) mostra come.

## Sicurezza dei dati

La stessa connessione può permettere a [Sicurezza dei dati](/docs/data-security/index) di leggere gli archivi dati dell'account: i suoi bucket, database e data warehouse. In **Altri campi**, **Sicurezza dei dati** è **Disattivato** finché non scegli diversamente, e il comando che mostra il modulo cambia di conseguenza:

| Sicurezza dei dati | Cosa può leggere Sicurezza dei dati | Cosa aggiunge il comando |
| --- | --- | --- |
| **Disattivato** | Nessuno degli archivi dell'account | Nulla |
| **Solo configurazione** | Chi può raggiungere ogni archivio, e come è cifrato, sottoposto a backup e registrato nei log. Mai i dati. | Su AWS, una seconda policy inline, `OneUptimeDataSecurity`, di azioni di lettura. Su Azure e Google Cloud, nulla: **Monitoring Reader** e **Cloud Asset Viewer** la leggono già. |
| **Configurazione e campioni di contenuto** | Tutto questo, più campioni di oggetti e righe, per trovarvi dati sensibili | Su AWS, la stessa policy con `s3:ListBucket`, `s3:GetObject` e `kms:Decrypt` solo tramite S3. Su Azure, **Storage Blob Data Reader**. Su Google Cloud, `roles/storage.objectViewer` e `roles/bigquery.dataViewer`. |

Su AWS, il comando del ruolo aggiunge la policy con una riga in più. Al livello del contenuto, è questa:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM limita le policy inline proprie di un utente a 2.048 caratteri in tutto, quindi con una **Chiave di accesso** la policy va su un gruppo, `OneUptimeDataSecurity`, a cui viene aggiunto l'utente:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

Su Azure, il livello del contenuto aggiunge **Storage Blob Data Reader** sullo stesso ambito di **Monitoring Reader**:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Storage Blob Data Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

Su Google Cloud, aggiunge i due ruoli:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/storage.objectViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.dataViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

Il comando di un livello inferiore sostituisce la policy AWS con quella del livello inferiore. **Disattivato** non aggiunge nulla, quindi lascia ciò che ha concesso un comando precedente finché non lo elimini: la policy `OneUptimeDataSecurity` su AWS, con `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, e i ruoli del livello del contenuto su Azure e Google Cloud. In ogni caso Sicurezza dei dati smette subito di leggere: legge solo ciò che indica il livello della connessione. [Configurare Sicurezza dei dati](/docs/data-security/setup) elenca ogni azione della policy, e cosa conserva Sicurezza dei dati di ciò che legge.

## Controlli dei casi di sicurezza

Su AWS, la stessa connessione può permettere a un [caso di sicurezza](/docs/telemetry/security-cases#come-oneuptime-controlla-un-passaggio) di controllare che sia stato annullato ciò che un attacco ha cambiato su un utente o un ruolo IAM: la chiave di accesso che ha creato, la password della console che ha impostato, le policy che ha collegato o scritto, i gruppi a cui ha aggiunto l'utente, il dispositivo MFA che ha attivato, l'utente o il ruolo che ha creato, e la policy di attendibilità che ha impostato su un ruolo. In **Altri campi**, **Controlli dei casi di sicurezza** è **Disattivato** finché non lo attivi, e il comando che mostra il modulo cambia di conseguenza. Ogni azione legge soltanto, e nessuna legge un segreto: l'ID di una chiave di accesso e se è attiva, mai la chiave, e che una password della console è impostata, mai la password. Il documento di una policy inline, che dice che cosa concede la policy, viene letto solo per una policy scritta dall'attacco, per distinguere il suo documento da uno che una persona ha rimesso al suo posto. Un documento scritto dall'attacco più lungo dei 1.000 caratteri che OneUptime conserva di un evento CloudTrail viene riletto per intero dalla cronologia degli eventi di CloudTrail dell'account, con l'azione `cloudtrail:LookupEvents` che ogni connessione ha per leggere cosa è cambiato.

| Cosa legge il caso di ogni utente e ruolo nominato dai suoi eventi CloudTrail | Azioni |
| --- | --- |
| L'utente, o che non esiste più | `iam:GetUser` |
| Le sue chiavi di accesso, e se ognuna è attiva | `iam:ListAccessKeys` |
| Se ha una password della console, e da quando | `iam:GetLoginProfile` |
| Le sue policy gestite, i nomi delle sue policy inline, e il documento di quella scritta dall'attacco | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| I gruppi di cui fa parte | `iam:ListGroupsForUser` |
| I suoi dispositivi MFA | `iam:ListMFADevices` |
| Il ruolo, chi considera attendibile la sua policy di attendibilità, o che non esiste più | `iam:GetRole` |
| Le policy gestite del ruolo, i nomi delle sue policy inline, e il documento di quella scritta dall'attacco | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

Il comando del ruolo aggiunge una propria policy inline, `OneUptimeSecurityCaseChecks`, con una riga in più, e lo StackSet di un'organizzazione la mette nel ruolo di ogni account:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Con una **Chiave di accesso**, la policy va su un gruppo con lo stesso nome, `OneUptimeSecurityCaseChecks`, a cui viene aggiunto l'utente:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Un caso rilegge una modifica solo tramite una connessione che raggiunge l'account in cui è stata fatta, e non chiede nulla a IAM tramite una connessione con **Controlli dei casi di sicurezza** su **Disattivato**: nomina quelle modifiche perché tu le confermi, e dice di attivarlo. **Disattivato** non aggiunge nulla, quindi lascia ciò che ha concesso un comando precedente finché non lo elimini, con `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Un comando eseguito prima che l'impostazione leggesse i ruoli concede solo le letture di un utente, e uno eseguito prima che leggesse i documenti delle policy inline non concede la lettura di alcun documento: esegui di nuovo il comando della connessione e, finché non lo fai, un caso nomina quelle modifiche perché tu le confermi e dice di eseguirlo.

## Cosa legge OneUptime

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Risorse | Ogni risorsa dei tipi che OneUptime conosce, in ogni regione che usi, da Cloud Control | Ogni risorsa delle sottoscrizioni, da Resource Graph | Ogni risorsa dei progetti, da Cloud Asset Inventory |
| Metriche | Le metriche principali di ogni servizio, come CPU, rete e controlli di stato di un'istanza | Fino a 20 metriche principali per risorsa | Le metriche principali di ogni tipo di risorsa |
| Modifiche | Gli eventi di gestione di CloudTrail | Gli eventi amministrativi del log attività | Il log di audit Admin Activity |
| Eventi di stato | AWS Health | Service Health e Resource Health | Service Health |
| Costi | Quelli di ogni giorno, fatturati, ammortizzati e netti, per servizio e regione, e per risorsa con Costi per risorsa attivo, da Cost Explorer | Quelli di ogni giorno, effettivi e ammortizzati, per risorsa e servizio, da Cost Management | Quelli di ogni giorno, con e senza i loro crediti, per servizio, regione e risorsa, dalla tua esportazione della fatturazione verso BigQuery |
| Modi per spendere meno | Cost Optimization Hub | Azure Advisor | Il Recommender |
| Impegni | Savings Plans e istanze riservate: cosa coprono e quanto se ne usa, da Cost Explorer, e ciascuno con la sua fine, da Cost Explorer e dall'API Savings Plans | Piani di risparmio e prenotazioni: cosa coprono, da Cost Management, e ciascuno con la sua fine, con Reservations Reader e Savings plan Reader | Sconti per impegno di utilizzo: cosa coprono, dalla tua esportazione della fatturazione verso BigQuery, e ogni impegno di Compute Engine con la sua fine, da Cloud Asset Inventory |
| Letto ogni | 10 minuti | 5 minuti | 5 minuti |
| Una risorsa eliminata | Archiviata quando un elenco completo non la contiene più | Archiviata quando un elenco completo non la contiene più | Archiviata quando un elenco completo non la contiene più |

Ogni lettura riprende da dove si è fermata la precedente, così ogni punto dati e ogni modifica vengono scritti una sola volta. Con **Log di audit cloud** attivo in Eventi di sicurezza, le stesse letture conservano anche i log di audit degli account come [eventi di sicurezza](/docs/telemetry/security-events#leggere-i-log-di-audit-dei-tuoi-account-cloud). La prima lettura di una nuova connessione parte entro un minuto e risale di un'ora per le metriche e di 2 ore per le modifiche; dopo una pausa, una lettura risale al massimo di 6 ore per la maggior parte delle metriche e di 24 ore per le modifiche. Una risorsa che segnala solo metriche, e che nessun elenco contiene, viene archiviata dopo 7 giorni senza metriche. Quando OneUptime non riesce a leggere un account, perché il suo segreto è scaduto o un ruolo è stato tolto, le sue risorse restano, come **Non segnala**: contano solo i giorni in cui l'account viene letto. Quando elimini una connessione o la disattivi, le sue risorse vengono archiviate 7 giorni dopo. I costi vengono letti due volte al giorno, e i modi per spendere meno e gli impegni una volta al giorno.

Le chiamate di OneUptime vengono addebitate al tuo account cloud, ai prezzi del tuo cloud. Elencare le risorse, leggere modifiche ed eventi di stato, leggere i modi per spendere meno e leggere i costi di Azure non costa nulla; leggere le metriche sì, e così leggere i costi di AWS e di Google Cloud. Il test stima il costo di ciò che trova, e leggere meno spesso costa meno: cambia **Frequenza di lettura delle metriche** in **Altri campi**.

| Cloud | Prezzo |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 ogni 1.000 metriche, e ogni metrica principale di una risorsa è una metrica per lettura |
| Costi AWS | Cost Explorer: $0.01 a richiesta. Una lettura dei costi ne fa due o poche di più, gli impegni da dieci a sedici al giorno e Costi per risorsa alcune in più al giorno |
| Azure | Le prime 1.000.000 letture di metriche al mese di ogni sottoscrizione sono gratuite, poi $0.01 ogni 1.000 |
| Google Cloud | Le prime 1.000.000 serie temporali lette al mese sono gratuite, poi $0.50 per milione |
| Costi Google Cloud | BigQuery addebita la query della tua esportazione della fatturazione: il primo 1 TiB al mese è gratuito, poi $6.25 per TiB |

Le metriche chiave di un namespace di Service Bus o Event Hubs vengono lette per ciascuna delle sue code, dei suoi topic e dei suoi event hub, suddivise per la dimensione `EntityName`, nella stessa unica chiamata per namespace e lettura: con una lettura ogni 5 minuti, un namespace di 50 code costa 12 chiamate all'ora, quanto uno di una sola coda. Una lettura ne prende fino a 1.000 per namespace, e lo segnala quando ce ne sono di più. Le metriche di ciascuno compaiono nella sua pagina in [Code](/docs/telemetry/queues#azure-service-bus), assegnate come le assegna il receiver `azure_monitor` del collector, e quando quel receiver legge anche una metrica di una coda, si tengono i suoi valori e si lasciano fuori quelli della connessione, quindi nulla viene contato due volte.

Le `Requests` di una Container App vengono lette una volta per categoria di codice di stato, perché la sua pagina distingua le risposte 5xx, in una chiamata a parte che condividono le Container App di una sottoscrizione e di una regione: con una lettura ogni 5 minuti, fino a 50 Container App costano 12 chiamate all'ora in più, quanto una sola.

Le metriche di Azure Monitor vengono lette come Microsoft consiglia per leggere molte risorse. Le risorse di una sottoscrizione, di una regione e di un tipo lette con le stesse metriche condividono chiamate `metrics:getBatch` fino a 50, ogni chiamata chiede solo aggregazioni con cui viene fornita ciascuna delle sue metriche, e al massimo 4 chiamate vengono eseguite insieme in una regione di una sottoscrizione, meno finché Azure dice di essere occupato. Una chiamata che Azure limita viene ripetuta dopo un'attesa, o tanto più tardi quanto Azure chiede, e una metrica per cui Azure era troppo occupato viene richiesta di nuovo nella stessa lettura e in quella successiva. Una metrica che Azure dice di non fornire per una risorsa non viene più richiesta per un giorno. Anche una risorsa che Azure Monitor non riesce a risolvere non viene più richiesta per un giorno, e una lettura nomina tutte queste risorse in un unico avviso, mentre le altre risorse del suo blocco vengono comunque lette, una alla volta se Azure ha rifiutato il blocco. Azure Monitor non conserva metriche dell'interfaccia di rete propria di un endpoint privato, quindi per essa non vengono mai richieste. La lettura a blocchi richiede il ruolo **Monitoring Reader** sulla sottoscrizione stessa, che il comando di configurazione assegna: dove l'app lo ha solo su alcune risorse, queste vengono lette una alla volta e la lettura lo segnala. Sopra le metriche di una risorsa, la sua pagina dice quando sono state lette l'ultima volta, e **Mostra perché** elenca quelle che non è stato possibile leggere, con la risposta di Azure.

Alcune metriche chiave che Azure Monitor conserva al massimo ogni cinque minuti, come il controllo integrità di un'app di App Service e lo spazio di archiviazione di un account Azure Cosmos DB, vengono lette in una chiamata a parte ogni 15 minuti, 3 punti per chiamata: con una lettura ogni 5 minuti, una risorsa del genere costa 4 chiamate in più all'ora, e una risorsa senza di esse nulla in più. La riga di ognuna nella pagina della sua risorsa dice che arriva ogni 5 minuti; dai a un monitor di una di esse una finestra di 30 minuti o più. Tra le loro chiamate, una risorsa conserva i loro ultimi valori finché non hanno 40 minuti, così non compaiono e scompaiono dalla sua pagina e dal suo stato, e il riquadro di ciascuno dice quanto è vecchio il suo valore. Un'app di App Service con un controllo integrità viene giudicata in base a esso: **Degradato** appena un'istanza non lo supera, e **Non integro** appena meno della metà delle sue istanze lo supera. La pagina di un account Azure Cosmos DB si apre con la dimensione dei suoi dati, la dimensione del suo indice e i suoi documenti. Azure Monitor conserva alcune metriche chiave all'ora, come la capacità usata di un account Azure Storage: vengono lette una volta all'ora, quando hanno 2 ore, e mantenute finché non hanno 4 ore. L'utilizzo del file system di un'app di App Service, che Azure Monitor conserva in periodi di sei ore, arriva ogni 6 ore, da 12 a 18 ore dopo il periodo che misura, e viene mantenuto finché non ha 19 ore.

L'uso della memoria e dei dischi di una VM di Compute Engine non è tra le metriche proprie di Google Cloud: l'[Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) lo riporta dall'interno della VM. OneUptime lo legge da ogni VM su cui è in esecuzione e valuta quanto sono pieni la sua memoria e il suo disco più pieno; la pagina di una VM senza l'agente dice che ne ha bisogno e rimanda alle istruzioni di Google per installarlo. A un progetto in cui nessuna VM lo esegue viene chiesto una volta all'ora, non a ogni lettura. A una VM che li riporta vengono proposti tre monitor consigliati in più, ciascuno su 15 minuti: la sua memoria al 95% o più, e uno qualsiasi dei suoi dischi al 90% o più e al 95% o più. L'incidente di ciascuno indica il comando `gcloud compute ssh` che mostra cosa riempie la VM, da eseguire in Google Cloud Shell. A una VM senza l'agente non viene proposto nessuno dei tre.

La scheda **Metriche** di una risorsa elenca, in **Altre metriche**, le altre metriche che il suo cloud pubblica per essa quando scegli **Elenca le metriche**, il che non costa nulla. Con **Aggiungi**, OneUptime ne legge una insieme alle metriche chiave dalla prossima lettura, per quella risorsa o per ogni risorsa del suo tipo letta dalla connessione, così puoi mostrarla nei grafici e creare avvisi come per una metrica chiave; la finestra di dialogo indica prima quanto si aggiunge alla fattura. Una metrica con dimensioni si può anche aggiungere suddivisa per una di esse, come `ApiName` di Azure o `AvailabilityZone` di un bilanciatore di carico AWS, con una serie per ogni valore, fino a 10 per risorsa. Su Google Cloud, che addebita ogni serie temporale restituita da una lettura, OneUptime chiede solo i 10 valori più attivi di ogni risorsa, e ogni ora verifica quali sono. Una VM che inizia a riportare una metrica simile, quando su di essa gira l'Ops Agent, viene letta dalla lettura successiva. Per una metrica i cui valori Google Cloud non può ordinare, i più attivi vengono trovati ogni ora tra tutti i valori, che Google Cloud addebita: la finestra di dialogo lo dice prima dell'aggiunta e li conta nel costo. **Rimuovi** elenca prima i monitor, i widget delle dashboard, gli SLO e le regole di registrazione che leggono la metrica, ciascuno come link, perché una volta rimossa la metrica non ricevono più nuovi dati. Per una metrica aggiunta per tutte le risorse del suo tipo, **Rimuovi** può invece mantenerla solo per le risorse che leggono, così le altre non costano più nulla. Si leggono al massimo 10 metriche aggiunte per una risorsa e 50 per una connessione, e i Proprietari del progetto e gli Amministratori del progetto possono aggiungerle e rimuoverle. Ogni sezione delle metriche di una risorsa conta anche le metriche chiave che questa non ha segnalato nell'intervallo di tempo mostrato: apri il conteggio per vedere da quando mancano e il motivo probabile, come una metrica che solo una replica segnala o una lettura che il cloud ha rifiutato, insieme a come risolverlo.

Due metriche principali che i loro cloud deprecano non vengono più lette: `ServerSideLatency` di un account Azure Cosmos DB, che `ServerSideLatencyDirect` e `ServerSideLatencyGateway` sostituiscono, e `pubsub.googleapis.com/topic/send_message_operation_count` di un topic Pub/Sub, che `pubsub.googleapis.com/topic/message_sizes_count` sostituisce. Un monitor Metrics che ne leggeva una ora legge ciò che la sostituisce, e **Attività recente** nella sua **Panoramica** dice cosa è cambiato: un monitor di Cosmos DB legge la latenza che il suo account riporta, in modalità diretta o gateway, con le stesse soglie, e un monitor di Pub/Sub legge i messaggi pubblicati al minuto dove leggeva le operazioni di pubblicazione al secondo, quindi ogni soglia confrontata con essa è 60 volte quella di prima. Rivedi i criteri di un monitor spostato. I grafici di una dashboard e la metrica di uno SLO si spostano allo stesso modo. Uno che non è stato possibile spostare, come un monitor di Pub/Sub che legge le pubblicazioni per codice di risposta, continua ad avere la sua metrica letta, e la sua **Panoramica** dice cosa leggere al suo posto; uno di un account Cosmos DB che non aveva riportato nessuna delle due latenze viene spostato entro un'ora da quando l'account ne riporta una.

## Cosa vedi in OneUptime

- **La pagina di un account.** In **Cloud → Account**, la panoramica di un account ne conta le risorse per tipo e regione e dice quando una connessione l'ha letto l'ultima volta. Le sue **Risorse** le elencano, le sue **Modifiche** elencano cosa vi è cambiato, prima le più recenti, e la sua **Topologia** disegna le sue regioni, le reti che contengono e cosa gira in ciascuna, con gli incidenti e gli avvisi aperti sulle risorse a cui sono collegati. In **Modifiche**, una modifica fatta da OneUptime AI riporta **OneUptime AI**, con l'incidente o l'avviso che ha corretto (a meno che non sia privato), chi l'ha approvata o che è stata applicata da sola, e un link alla sua voce nei **Attività IA** dell'account. Il suo **Feed** registra come l'account è arrivato in OneUptime, quando il suo agente IA cloud si è connesso o è stato reimpostato, e chi ha cambiato ciò che OneUptime AI può farvi. La sua vista **Connessioni** disegna a cosa è collegata ogni risorsa, attorno a essa: prima le risorse più collegate dell'account, poi la risorsa che scegli, la tua ricerca o ciò che richiede attenzione, e un clic porta una risorsa al centro. **Apri in Topologia** sulla scheda **Risorse connesse** di una risorsa la apre lì.
- **Le modifiche di una risorsa.** Una modifica viene conservata come evento di modifica collegato alla risorsa che ha cambiato e al suo account, e disegnata come indicatore sui grafici delle metriche della risorsa, insieme ai suoi incidenti e avvisi. I grafici filtrati su nessuna risorsa lasciano fuori il log attività di un account cloud, così un account molto attivo non copre i tuoi deploy; gli eventi di stato del provider restano.
- **Incidenti e avvisi.** Collega una risorsa cloud a un monitor, un incidente o un avviso nelle sue risorse collegate, e i suoi incidenti e avvisi vengono elencati nella pagina della risorsa. Un monitor di sito web, API, SSL, ping o porta il cui host porta a un endpoint di una risorsa, direttamente o tramite il suo DNS, mostra la risorsa in **Risorse cloud suggerite** sulla sua scheda **Risorse collegate**: seleziona **Collega risorsa** per collegarla.
- **Lo stato di una risorsa.** Ogni lettura conserva il valore più recente delle metriche principali di una risorsa e le valuta: una risorsa risulta **Integro**, **Degradato** o **Non integro**, con il motivo, come controlli di stato non superati o uno spazio di archiviazione quasi pieno, e **Non segnala** quando le sue metriche si fermano. **Cloud → Panoramica** e la panoramica di un account elencano ciò che richiede attenzione, il più urgente per primo. La pagina di una risorsa inizia con i numeri con cui si legge il suo tipo, come CPU, memoria, rete e dischi di una macchina virtuale, e un numero che l'ultima lettura non ha portato mostra **Non segnalato**. Una lettura salva lo stato di una risorsa appena cambia, e i numeri della sua pagina quando uno di essi si dimezza o raddoppia, oppure quando hanno 20 minuti.
- **Monitor consigliati.** Le **Raccomandazioni** di un account elencano i monitor che OneUptime consiglia per le sue risorse, per tipo di risorsa, con le risorse a cui ciascuno è destinato e quante lo hanno già: aggiungetene uno a una risorsa, o a tutte le risorse del suo tipo in una volta, e il menu laterale conta quelli ancora da configurare. La scheda **Raccomandazioni** di una risorsa propone i suoi. Ogni monitor legge le metriche principali che legge la connessione, ogni 5 minuti, sugli ultimi 30 minuti su AWS e sugli ultimi 15 su Azure e Google Cloud, ed è collegato alla sua risorsa. Una connessione letta meno spesso dà a ogni monitor una finestra più lunga, abbastanza da giudicare ogni valore che porta una lettura: letta ogni ora, le ultime 2 ore. Un monitor creato prima che l'intervallo cambiasse mantiene la sua finestra. Un conteggio, come gli errori o le richieste limitate, è sommato su quella finestra, quindi un account che [trasmette le sue metriche](/docs/telemetry/cloud-streaming) e uno che viene letto avvisano allo stesso modo, quello trasmesso prima. I giorni che mancano alla scadenza di un certificato, che ACM pubblica due volte al giorno, vengono letti una volta all'ora: il suo monitor legge gli ultimi 2 giorni e avvisa quando al certificato restano 30 giorni o meno, o quando ACM smette di pubblicarli perché è scaduto. Le connessioni di un'istanza RDS sono misurate rispetto al 90% del limite di connessioni della sua classe e del suo motore. Mentre un [evento di manutenzione](/docs/scheduled-maintenance/creating-events) contiene una risorsa, i suoi monitor non aprono incidenti né avvisi. A un'app di App Service con controllo integrità ne vengono proposti altri due, sugli ultimi 30 minuti, perché Azure Monitor conserva la sua metrica ogni cinque minuti: uno per un'istanza che non lo supera e uno per meno della metà delle sue istanze che lo superano, e ogni incidente dà il comando per Azure Cloud Shell che nomina l'istanza che non lo supera.
- **Quanto costano gli account.** **Cloud → Spesa → Costi** disegna la spesa di ogni giorno e dove va, **Cloud → Spesa → Risparmi** elenca i modi per spendere meno, **Cloud → Spesa → Budget** ti avvisa prima che un mese, un trimestre o un anno costi più del dovuto, e **Cloud → Spesa → Previsione** dice quanto i prossimi mesi sono in rotta per costare: [Costi e risparmi del cloud](/docs/telemetry/cloud-costs).

## Azioni di risparmio

La stessa connessione può permettere a OneUptime di realizzare i risparmi che trova: quelli che un proprietario approva, quelli che una regola IA per i risparmi effettua e gli arresti di una pianificazione fuori orario ([Costi e risparmi del cloud](/docs/telemetry/cloud-costs#realizzare-i-risparmi)). In **Altri campi**, **Azioni di risparmio** è su **Disattivato** finché non scegli altro, e il comando mostrato dal modulo cambia di conseguenza:

| Azioni di risparmio | Cosa può modificare OneUptime | Cosa aggiunge il comando |
| --- | --- | --- |
| **Disattivato** | Nulla: la connessione legge soltanto. | Nulla |
| **Ferma, avvia e ripulisci** | Fermare e avviare istanze e database, passare un volume gp2 a gp3, eliminare un disco non collegato dopo un'istantanea finale e ricrearlo da essa, eliminare una vecchia istantanea o un'immagine inutilizzata, e rilasciare un indirizzo inutilizzato | AWS: la policy inline `OneUptimeSavingsActions` sul ruolo o sull'utente. Azure: il ruolo personalizzato **OneUptime Savings Actions** su ogni sottoscrizione. Google Cloud: il ruolo personalizzato `oneuptimeSavingsActions` su ogni progetto, e l'API Compute Engine attivata |
| **Ferma, avvia, ripulisci e ridimensiona** | Tutto quanto sopra, e ridimensionare un'istanza o un database alla dimensione consigliata, il che li riavvia | Lo stesso, con il ridimensionamento |

La policy e i ruoli consentono queste azioni, e nient'altro:

| Cloud | Ferma, avvia e ripulisci | Ridimensiona |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

Su AWS, `ec2:CreateTags` è consentito solo mentre si crea un'istantanea o un volume, per contrassegnare ciò che OneUptime ha creato con la modifica a cui serve. Nulla cambia da solo: ogni modifica attende l'approvazione di un proprietario, una regola IA per i risparmi o una pianificazione. Per revocare l'accesso, imposta **Azioni di risparmio** su **Disattivato** ed elimina la policy o il ruolo; una modifica richiesta dopo non riesce, dice perché e non cambia nulla.

## Consenti all'IA di correggere i problemi

OneUptime AI legge ogni account collegato mentre indaga, con l'accesso in sola lettura descritto sopra. Per consentirgli di correggere anche i problemi, ad esempio riavviare un servizio, aumentarne la capacità o eseguirne il rollback, apri l'account in **Cloud → Account** e seleziona **Consenti all'IA di correggere i problemi** nella scheda **Agente IA** della sua **Panoramica**.

La finestra di dialogo pone una sola domanda, **Fin dove può spingersi l'IA?**: **Chiedimi prima**, l'impostazione predefinita, in cui OneUptime AI propone ogni correzione e una persona la approva con un clic, oppure **Applica in autonomia le correzioni sicure**, in cui le modifiche sicure vengono eseguite da sole e quelle più rischiose attendono comunque l'approvazione. Tutto il resto ha un valore predefinito sicuro in **Altri campi**. Poi mostra un solo comando, scritto per questo account: eseguilo in AWS CloudShell, Azure Cloud Shell o Google Cloud Shell, autenticato come qualcuno che può creare ruoli nell'account. Il comando crea un ruolo che può apportare solo le modifiche attivate e avvia con esso l'agente IA cloud nel tuo account. L'agente si connette da solo entro pochi minuti, e la finestra di dialogo lo segnala: non c'è nulla da reincollare.

Il comando contiene una chiave creata solo per l'agente di questo account, valida un giorno finché l'agente non si connette con essa: riapri la finestra per averne una nuova. Solo chi può reimpostare l'agente e modificare l'account ne riceve una.

Su un account AWS trovato da una connessione che legge una AWS Organization, la finestra di dialogo chiede anche **Quali account?**: l'opzione **Tutti gli account dell'organizzazione** configura un agente in ciascuno dei suoi account con un solo comando nell'AWS CloudShell dell'account di gestione, ogni agente con la propria chiave e lo stesso ruolo con privilegi minimi, e mostra quali agenti si sono connessi.

L'agente gira tutto il mese nel tuo account, fatturato dal tuo cloud ai suoi prezzi di listino. Su Google Cloud gira su una piccola VM tutta sua, in una rete che non lascia entrare nulla; per un progetto la cui organizzazione non consente a nessuna VM un indirizzo IP esterno, scegli **Cloud Run** in **Dove viene eseguito l'agente**, in **Altri campi**:

| Cloud | Cosa gira | Circa |
| --- | --- | --- |
| AWS | Un task ECS Fargate da 0.25 vCPU e 0.5 GB, più il suo indirizzo IPv4 pubblico, ai prezzi di `us-east-1` | $13 al mese |
| Azure | Una replica Container Apps da 0.25 vCPU e 0.5 GiB, dopo la concessione gratuita mensile della sottoscrizione di 180.000 vCPU-secondi e 360.000 GiB-secondi | $14 al mese |
| Google Cloud | Una VM Compute Engine `e2-micro`, con il suo disco di avvio standard da 10 GB e il suo indirizzo IPv4 esterno, ai prezzi di `us-central1`. Il livello gratuito di Google Cloud copre una VM `e2-micro` al mese in `us-central1`, `us-west1` e `us-east1` | $10 al mese |
| Google Cloud, su Cloud Run | Un'istanza Cloud Run da 1 vCPU e 0.5 GiB con la CPU sempre allocata, che occupa un'intera vCPU, dopo il livello gratuito mensile di 240.000 vCPU-secondi e 450.000 GiB-secondi | $45 al mese |

Cosa può modificare l'agente, come viene classificata e annullata ogni modifica e come leggerne i log: [Agenti IA per l'infrastruttura](/docs/ai/infrastructure-ai-agents#in-un-account-cloud).

## Risoluzione dei problemi

:::details Il test dice che la chiave o il segreto non è stato accettato
Copia tutto ciò che il comando ha stampato e incollalo di nuovo. Una chiave creata un minuto fa può impiegare un minuto per funzionare. Anche un segreto Azure scaduto viene rifiutato: esegui di nuovo il comando.
:::

:::details Il test accede, ma non riesce a leggere
Esegui di nuovo il comando: concede i ruoli di cui OneUptime ha bisogno. Su AWS, esegui il comando che il modulo mostra per questo progetto: un ruolo creato per un altro progetto si fida dell'ID esterno di quel progetto, non di questo.
:::

:::details Il ruolo fa accedere OneUptime senza l'ID esterno del tuo progetto
La sua policy di attendibilità non richiede l'ID esterno del tuo progetto con la condizione `sts:ExternalId`, quindi qualsiasi progetto che conosce l'ARN del ruolo potrebbe leggere il tuo account tramite OneUptime, e OneUptime non usa il ruolo. Aggiungi la condizione mostrata dal messaggio all'istruzione che si fida di OneUptime, oppure esegui di nuovo il comando e collega il ruolo che stampa. Un test ricontrolla subito il ruolo e, appena lo supera, le letture usano il ruolo da subito; senza un test, lo ricontrollano entro un'ora.
:::

:::details Google Cloud non lascia che il comando crei una chiave
Un criterio dell'organizzazione, `iam.disableServiceAccountKeyCreation`, può vietare le chiavi degli account di servizio. Chiedi all'amministratore della tua organizzazione un'eccezione per il progetto, oppure [invia le metriche con il tuo collector](/docs/telemetry/cloud-resources).
:::

:::details Non compare nessuna risorsa
La prima lettura elenca ogni risorsa dell'account, che segnali metriche o no. Se una connessione non funziona, **Visualizza errore** in **Cloud → Collega** dice perché la sua ultima lettura non è riuscita.
:::

:::details Mancano alcuni account dell'organizzazione
Una connessione legge fino a 50 account, sottoscrizioni o progetti, e ogni lettura lo dice quando ce ne sono di più. Collega gli altri con una connessione a parte.
:::

:::details Una lettura ha degli avvisi
Una lettura che funziona può comunque tralasciare qualcosa, come una metrica che il cloud non ha restituito per alcune risorse, o le code di un namespace oltre le prime 1.000. In **Cloud → Collega**, lo stato della connessione indica allora quanti avvisi ha avuto la sua ultima lettura: selezionali per leggerli uno per uno. Un avviso secondo cui Azure Monitor non è riuscito a risolvere alcune risorse le nomina, con la risposta di Azure: Azure Monitor non ha metriche per esse, quindi vengono richieste di nuovo solo un giorno dopo, mentre le altre vengono lette come al solito.
:::

## Prossimi passi

:::cards
- [Risorse cloud](/docs/telemetry/cloud-resources): Esegui invece il tuo OpenTelemetry Collector, o trasmetti le metriche di CloudWatch.
- [Deploy e modifiche](/docs/telemetry/change-events): Ogni modifica che OneUptime registra, e come OneUptime AI le legge.
- [Monitor di metriche](/docs/monitor/metrics-monitor): Crea avvisi sulle metriche di una risorsa.
:::

# Een cloudaccount koppelen

Koppel een AWS-account, een Azure-abonnement of een Google Cloud-project vanuit het dashboard, en OneUptime toont elke resource erin, leest hun belangrijkste metrieken en zegt hoe het met elke resource gaat, legt vast wat er in ze is gewijzigd en wat je cloudprovider over hun status zegt, en leest wat het account kost en hoe het minder zou kunnen kosten. Je voert één opdracht uit in de browserterminal van je cloud en plakt wat die toont: er is geen collector om te draaien en niets om te installeren.

:::cards
- [Amazon Web Services](#amazon-web-services): Een IAM-rol waarmee OneUptime zich aanmeldt, of een toegangssleutel.
- [Microsoft Azure](#microsoft-azure): Een app met de rollen Monitoring Reader en Cost Management Reader.
- [Google Cloud](#google-cloud): Een serviceaccount met zes rollen die alleen lezen.
- [Wat OneUptime leest](#wat-oneuptime-leest): Resources, metrieken, wijzigingen, statusgebeurtenissen en kosten, hoe vaak, en wat het lezen ervan kost.
- [Cloudkosten en besparingen](/docs/telemetry/cloud-costs): Wat elk account kost, de manieren om minder uit te geven en budgetten die waarschuwen.
- [CloudWatch-metrieken en -logboeken streamen](/docs/telemetry/cloud-streaming): Elke metriek binnen enkele minuten, en CloudWatch Logs, via Amazon Data Firehose.
- [Azure Monitor-metrieken en -logboeken streamen](/docs/telemetry/cloud-streaming-azure): Belangrijke metrieken binnen enkele minuten, en resourcelogboeken, gelezen uit Event Hubs in uw abonnement.
- [Google Cloud-logboeken streamen](/docs/telemetry/cloud-streaming-google-cloud): Elk logboek zodra het wordt geschreven, gepusht via Pub/Sub.
- [Gegevensbeveiliging](#gegevensbeveiliging): Wat de koppeling Gegevensbeveiliging laat lezen, en wat elk niveau aan de opdracht toevoegt.
- [Besparingsacties](#besparingsacties): De beperkte toegang waarmee OneUptime de besparingen doorvoert die je goedkeurt.
- [AI problemen laten oplossen](#ai-problemen-laten-oplossen): Nog één opdracht, en OneUptime AI kan oplossen wat het vindt.
:::

## Hoe het werkt

```mermaid title="Van je cloud naar cloudresources"
flowchart TB
    cmd["Eén opdracht in de<br/>terminal van je cloud"] --> access["Alleen-lezentoegang"]
    access --> ou["OneUptime leest het<br/>om de paar minuten"]
    ou --> res["Cloudresources"]
    ou --> met["Metrieken"]
    ou --> chg["Wijzigingen en<br/>statusgebeurtenissen"]
```

- **De toegang kan alleen lezen.** De opdracht maakt toegang die je resources en hun instellingen, hun metrieken, wat er is gewijzigd, de statusgebeurtenissen van je provider en wat het account kost leest, en verder niets: de acties hieronder op AWS, de rollen **Monitoring Reader** en **Cost Management Reader** op Azure, met **Reservations Reader** en **Savings plan Reader** als een globale beheerder ze toekent, en zes leesrollen op Google Cloud. OneUptime leest er nooit gegevens of geheimen mee, behalve logregels als je AI de logs van een account laat lezen, en inhoudsvoorbeelden als je ze aanzet voor [Gegevensbeveiliging](#gegevensbeveiliging). Verwijder haar om OneUptime de toegang te ontnemen.
- **OneUptime leest volgens een schema.** Elke 5 minuten voor Azure en Google Cloud, en elke 10 minuten voor AWS, tenzij je bij het koppelen een ander interval kiest. Elke keer lezen legt ook vast wat er sinds de vorige keer is gewijzigd, en elke 30 minuten toont een leesbeurt alle resources opnieuw.
- **Logboeken vragen één stap meer.** Geen enkele cloud laat zijn logboeken lezen zoals zijn metrieken: ze komen via een stream die je in de cloud instelt en die je cloud factureert. Zodra een account is gekoppeld, zegt OneUptime wat het verzamelt en biedt het **Logboeken instellen** aan, en onder **Cloud → Koppelen** zegt de regel **Logboeken** van elke verbinding of de logboeken binnenkomen, met **Logboeken instellen** ernaast zolang dat niet zo is.
- **Elke resource krijgt een eigen pagina.** Resources verschijnen onder **Cloud → Alle resources** met hun status, belangrijkste metrieken, eigenaren en labels. De pagina van een vermelde resource toont ook de **Verbonden resources** (waarin die draait, wat er verkeer naartoe stuurt), de endpoints, tags en instellingen, en de **Incidenten**, **Waarschuwingen** en **Wijzigingen**. Zoek in de lijst op een IP-adres of een hostnaam, of een deel ervan, om te zien welke resource daarop antwoordt.
- **Elk account krijgt een eigen pagina.** Accounts verschijnen onder **Cloud → Accounts** met hun resources per type en regio, hun **Kosten**, hun **Wijzigingen** en een **Topologie** van hoe hun resources samenhangen.
- **Cloud opent op zijn overzicht.** **Cloud → Overzicht** toont de resources die aandacht nodig hebben en waarom, wat de accounts deze maand kosten en wat je clouds zeggen dat er bespaard kan worden. [Cloudkosten en besparingen](/docs/telemetry/cloud-costs) legt uit hoe kosten, besparingen en budgetten worden gelezen. Als je accounts apps draaien op beheerde app-platforms, telt de kaart **App-platforms** hun omgevingen en apps, en elk getal opent die lijst in App-platforms, al gefilterd op die accounts.
- **OneUptime AI leest wat er is gewijzigd.** Een onderzoek naar een incident of waarschuwing dat aan een cloudresource is gekoppeld, leest eerst de wijzigingen van die resource en leest bij de start het activiteitenlogboek van het account opnieuw.

## Voordat je begint

- **Een Projecteigenaar, Projectbeheerder of Cloudbeheerder.** Alleen zij kunnen cloudaccounts koppelen, testen en bewerken.
- **De terminal van je cloud** (AWS CloudShell, Azure Cloud Shell of Google Cloud Shell), aangemeld als iemand die een IAM-rol of -gebruiker, een app-registratie of een serviceaccount mag maken.

## Amazon Web Services

:::steps
### Het AWS-formulier openen

Ga naar **Cloud → Koppelen** en kies **Amazon Web Services**.

### De opdracht uitvoeren in AWS CloudShell

Kies hoe OneUptime zich aanmeldt. Een **IAM-rol** is de aanbevolen manier: er wordt niets geheims opgeslagen en je kunt de rol op elk moment verwijderen. Het formulier toont de opdracht die voor je project is geschreven: die maakt een rol die het AWS-account van OneUptime vertrouwt met de externe ID van je project, en toont de ARN van de rol.

Kies onder **Wat lezen** dit account of elk account in je AWS Organization. Voer de opdracht van de organisatie uit in het beheeraccount ervan: die voegt een StackSet toe dat dezelfde rol in elk account zet, nu en wanneer er accounts bijkomen, en laat de rol van het beheeraccount de accounts tonen. Eén koppeling leest maximaal 50 accounts.

Gebruik een **Toegangssleutel** als een rol niet mogelijk is: die leest alleen zijn eigen account. Deze opdracht maakt een gebruiker met dezelfde rechten en toont diens sleutel:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Plakken wat de AWS-opdracht toonde

Plak alles wat de opdracht toonde in **Wat de opdracht heeft getoond**. OneUptime haalt er de ARN van de rol uit, of de toegangssleutel-ID en het geheim ervan.

### AWS testen en koppelen

OneUptime test de koppeling zodra deze stap opent: het meldt zich aan, telt de resources die het vindt en zegt wat het lezen ervan kost. Kies **Koppelen** om op te slaan.
:::

De rol en de gebruiker kunnen dit, en verder niets:

| Waarvoor OneUptime ze gebruikt | Acties |
| --- | --- |
| De resources vinden die metrieken melden, en hun metrieken lezen | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Elke resource een naam geven en de tags ervan lezen | `tag:GetResources`, `iam:ListAccountAliases` |
| Elke resource en de configuratie ervan tonen, via Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Lezen wat er is gewijzigd: de beheergebeurtenissen van het account | `cloudtrail:LookupEvents` |
| De eigen statusgebeurtenissen van AWS voor het account lezen | `health:DescribeEvent*` |
| Lezen wat het account kost, uit Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| De manieren lezen om minder uit te geven, uit Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| De actuele status en recente gebeurtenissen van een resource lezen tijdens een onderzoek | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| De quota van het account lezen tijdens een onderzoek | `servicequotas:ListServiceQuotas` |
| Logregels lezen, alleen als je AI de logs van een account laat lezen | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| De accounts van de organisatie tonen, vanuit het beheeraccount | `organizations:ListAccounts` |

`apigateway:GET` is alleen toegestaan op de definities van de API's zelf, nooit op hun sleutels, en alleen de rol van het beheeraccount mag de accounts van de organisatie tonen. De leesacties van Cost Explorer zijn toegestaan als drie families van `Get`-acties, voor kosten, Savings Plans en reserveringen, die niets wijzigen: noch de rol noch de gebruiker mag een toezegging kopen, verlengen of retourneren. AWS Health antwoordt alleen accounts met een Business-, Enterprise On-Ramp- of Enterprise-supportplan: zonder een plan vraagt OneUptime het een dag later opnieuw.

In elke regio toont OneUptime EC2-instanties en -volumes, VPC's, subnetten en beveiligingsgroepen, NAT-gateways, Auto Scaling-groepen, load balancers (Application, Network, Gateway en Classic), EKS-clusters, ECS-clusters en -services, Lambda-functies, RDS-databases, ElastiCache, SQS-wachtrijen, SNS-onderwerpen, DynamoDB-tabellen, Kinesis-streams, Step Functions-statusmachines, API Gateway-API's, EFS-bestandssystemen, OpenSearch-domeinen, App Runner-services, Elastic Beanstalk-omgevingen, WAF-web-ACL's, Network Firewall-firewalls, Cognito-gebruikerspools, AppSync GraphQL-API's en SageMaker-endpoints met hun tags, CloudFront-distributies en hun web-ACL's één keer, in us-east-1, en Global Accelerator-accelerators één keer, in us-west-2. Het legt ook vast hoe ze samenhangen: het subnet en de VPC waarin elke resource draait en de beveiligingsgroepen die hem beschermen, waarheen elke load balancer verkeer stuurt, en het netwerk en de node-instanties van elk EKS-cluster. Een rol die is gemaakt voordat OneUptime een type toonde, wordt nog steeds zonder dat type gelezen, zonder waarschuwing: voer de opdracht opnieuw uit om ook dat type te tonen, zoals subnetten, beveiligingsgroepen en EKS-clusters, of de web-ACL's, firewalls, accelerators, gebruikerspools, GraphQL-API's en endpoints, die dan al worden getoond voordat ze een metriek rapporteren.

OneUptime meldt zich alleen aan bij een rol als het vertrouwensbeleid ervan de externe ID van je project vereist, met de voorwaarde `sts:ExternalId` die de opdracht schrijft. Voordat OneUptime iets via een rol leest, en daarna elke dag opnieuw, meldt het zich één keer aan met een externe ID die geen enkel project heeft: weigert AWS die aanmelding, dan is de controle geslaagd, dus de CloudTrail van de rol toont ongeveer één keer per dag een `AccessDenied` van OneUptime, hoeveel OneUptime-servers hem ook lezen. Een rol die die aanmelding doorlaat, zou elk project dat de ARN ervan kent je account via OneUptime laten lezen, dus OneUptime weigert hem, leest er niets via en zegt welke voorwaarde je moet toevoegen.

> [!NOTE]
> Bij een zelfgehoste OneUptime heeft de manier met een **IAM-rol** een eigen AWS-identiteit van OneUptime nodig die `sts:AssumeRole` mag aanroepen: de IAM-rol waaronder de server draait (de rol van zijn pods op Amazon EKS, ingesteld in `serviceAccount.annotations` van de Helm-chart, zijn taakrol op Amazon ECS of zijn instanceprofiel op Amazon EC2), of de sleutel van een IAM-gebruiker in `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` en `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, die wordt gebruikt zodra die is ingesteld. Zonder een van beide biedt het formulier een **Toegangssleutel** aan.

## Microsoft Azure

:::steps
### Het Azure-formulier openen

Ga naar **Cloud → Koppelen** en kies **Microsoft Azure**.

### De opdracht uitvoeren in Azure Cloud Shell

De opdracht maakt een app met de rollen **Monitoring Reader** en **Cost Management Reader** op je huidige abonnement, probeert haar **Reservations Reader** en **Savings plan Reader** op de tenant te geven, om de reserveringen en besparingsplannen ervan te tonen, wat alleen een globale beheerder met verhoogde toegang mag (voor ieder ander meldt ze dat ze niet zijn toegekend en gaat ze verder), en toont de gegevens van de app met de datum waarop het geheim verloopt:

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

Kies onder **Wat lezen** in plaats daarvan elk abonnement in de tenant, en de rol komt op de hoofdbeheergroep van de tenant:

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

### Plakken wat de Azure-opdracht toonde

Plak alles wat de opdracht toonde in **Wat de opdracht heeft getoond**. OneUptime haalt er de `tenant`, de `appId`, het `password` en de verloopdatum uit.

### Azure testen en koppelen

OneUptime test de koppeling zodra deze stap opent. Kies **Koppelen** om op te slaan.
:::

Om meer abonnementen met dezelfde app te lezen, geef je haar beide rollen op elk ervan:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime leest elk abonnement dat de app kan lezen, maximaal 50, tenzij je er enkele vermeldt onder **Abonnementen**. Het geheim van de app werkt niet meer na de verloopdatum: vanaf 30 dagen ervoor waarschuwt elke leesbeurt ervoor. Voer de opdracht opnieuw uit en plak wat die toont om haar een nieuw geheim te geven. Opgeslagen inloggegevens worden alleen verstuurd naar het adres waarvoor ze zijn ingevoerd: bij het wijzigen van de tenant of de cloud ervan wordt er opnieuw om gevraagd.

In elk abonnement toont OneUptime de resources van elk type waarvan het metrische gegevens leest, met hun tags, regio's en resourcegroepen, en daarnaast de subnetten van elk virtueel netwerk en elke netwerkbeveiligingsgroep met haar regels. Het legt ook vast hoe ze samenhangen: het subnet en virtuele netwerk waarin elke virtuele machine, netwerkinterface en schaalset draait en de netwerkbeveiligingsgroepen die hem beschermen, op zijn interfaces en op zijn subnet, waarheen elke load balancer en application gateway verkeer stuurt, en het netwerk en de node-schaalsets van elk AKS-cluster. **Monitoring Reader** leest dat allemaal, dus er hoeft niets meer te worden toegekend.

## Google Cloud

:::steps
### Het Google Cloud-formulier openen

Ga naar **Cloud → Koppelen** en kies **Google Cloud**.

### De opdracht uitvoeren in Google Cloud Shell

Voer haar uit in het project dat je wilt bewaken. Ze zet de API's aan die OneUptime leest, maakt een serviceaccount met de rollen **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** en **Compute Recommender Viewer**, en toont de sleutel ervan:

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

Kies onder **Wat lezen** in plaats daarvan elk project in de organisatie, en de rollen komen op de organisatie van het project:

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

### De sleutel plakken

Plak alles wat de opdracht toonde. OneUptime leest het eigen project van de sleutel en slaat de sleutel versleuteld op.

### Google Cloud testen en koppelen

OneUptime test de koppeling zodra deze stap opent. Kies **Koppelen** om op te slaan.
:::

Om meer projecten met hetzelfde serviceaccount te lezen, geef je het deze rollen in elk ervan en vermeld je ze onder **Projecten**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

De koppeling van een organisatie leest maximaal 50 van haar projecten, tenzij je er enkele vermeldt onder **Projecten**.

In elk project geeft OneUptime de Compute Engine-instanties, VPC-netwerken, subnetten en firewallregels, load balancers met hun doorstuurregels en backendservices, Cloud Storage-buckets, GKE-clusters, Cloud SQL-, Memorystore- en Spanner-instanties, Cloud Run-services, Cloud Functions en Pub/Sub-onderwerpen en -abonnementen weer, met hun labels, regio's en zones. Het legt ook vast hoe ze samenhangen: het subnet en netwerk waarin een instantie draait en de firewallregels die erop van toepassing zijn, waar elke load balancer verkeer naartoe stuurt, en het netwerk en de node-VM's van elk GKE-cluster. Een project waarvan de Cloud Asset API uit staat, wordt toch gekoppeld, met een waarschuwing die de opdracht geeft om hem aan te zetten: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud heeft geen API voor de kosten van een project: OneUptime leest ze uit de export van je factureringsaccount naar BigQuery, zodra je de tabel ervan opgeeft onder **Tabel van de factuurexport**. [Cloudkosten en besparingen](/docs/telemetry/cloud-costs#google-cloud) laat zien hoe.

## Gegevensbeveiliging

Dezelfde koppeling kan [Gegevensbeveiliging](/docs/data-security/index) de gegevensopslagen van het account laten lezen: de buckets, databases en datawarehouses. Onder **Meer velden** staat **Gegevensbeveiliging** op **Uit** tot je iets anders kiest, en de opdracht die het formulier toont, verandert mee:

| Gegevensbeveiliging | Wat Gegevensbeveiliging mag lezen | Wat de opdracht toevoegt |
| --- | --- | --- |
| **Uit** | Geen enkele opslag van het account | Niets |
| **Alleen configuratie** | Wie bij elke opslag kan, en hoe die is versleuteld, geback-upt en gelogd. Nooit gegevens. | Op AWS een tweede inline-beleid, `OneUptimeDataSecurity`, met leesacties. Op Azure en Google Cloud niets: **Monitoring Reader** en **Cloud Asset Viewer** lezen dat al. |
| **Configuratie en inhoudsvoorbeelden** | Dat, en voorbeelden van objecten en rijen, om er gevoelige gegevens in te vinden | Op AWS hetzelfde beleid met `s3:ListBucket`, `s3:GetObject` en `kms:Decrypt`, alleen via S3. Op Azure **Storage Blob Data Reader**. Op Google Cloud `roles/storage.objectViewer` en `roles/bigquery.dataViewer`. |

Op AWS voegt de opdracht van de rol het beleid toe met één regel extra. Op het inhoudsniveau is dat:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM beperkt de eigen inline-beleidsdocumenten van een gebruiker tot samen 2.048 tekens, dus met een **Toegangssleutel** gaat het beleid op een groep, `OneUptimeDataSecurity`, waaraan de gebruiker wordt toegevoegd:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

Op Azure voegt het inhoudsniveau **Storage Blob Data Reader** toe, op hetzelfde bereik als **Monitoring Reader**:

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

Op Google Cloud voegt het de twee rollen toe:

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

De opdracht van een lager niveau vervangt het AWS-beleid door het lagere. **Uit** voegt niets toe, dus het laat staan wat een eerdere opdracht gaf, tot je dat verwijdert: het beleid `OneUptimeDataSecurity` op AWS, met `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, en de rollen van het inhoudsniveau op Azure en Google Cloud. Gegevensbeveiliging stopt hoe dan ook meteen met lezen: het leest alleen wat het niveau van de koppeling zegt. [Gegevensbeveiliging instellen](/docs/data-security/setup) somt elke actie van het beleid op, en wat Gegevensbeveiliging bewaart van wat het leest.

## Controles voor beveiligingszaken

Op AWS kan dezelfde koppeling een [beveiligingszaak](/docs/telemetry/security-cases#hoe-oneuptime-een-stap-controleert) laten controleren of is teruggedraaid wat een aanval aan een IAM-gebruiker of -rol heeft gewijzigd: de toegangssleutel die hij maakte, het consolewachtwoord dat hij instelde, de beleidsdocumenten die hij koppelde of schreef, de groepen waaraan hij de gebruiker toevoegde, het MFA-apparaat dat hij inschakelde, de gebruiker of rol die hij maakte, en het vertrouwensbeleid dat hij op een rol instelde. Onder **Meer velden** staat **Controles voor beveiligingszaken** op **Uit** tot je ze aanzet, en de opdracht die het formulier toont, verandert mee. Elke actie leest alleen, en geen enkele leest een geheim: van een toegangssleutel de ID en of hij actief is, nooit de sleutel, en dat er een consolewachtwoord is ingesteld, nooit het wachtwoord. Het document van een inline-beleid, dat zegt wat het beleid toestaat, wordt alleen gelezen voor een beleid dat de aanval schreef, om het document ervan te onderscheiden van een document dat iemand heeft teruggezet. Een document dat de aanval schreef en dat langer is dan de 1.000 tekens die OneUptime van een CloudTrail-gebeurtenis bewaart, wordt helemaal opnieuw gelezen uit de CloudTrail-gebeurtenisgeschiedenis van het account, met de actie `cloudtrail:LookupEvents` die elke koppeling heeft om te lezen wat er is gewijzigd.

| Wat de zaak leest van elke gebruiker en rol die in haar CloudTrail-gebeurtenissen voorkomt | Acties |
| --- | --- |
| De gebruiker, of dat hij niet meer bestaat | `iam:GetUser` |
| Zijn toegangssleutels, en of elke sleutel actief is | `iam:ListAccessKeys` |
| Of hij een consolewachtwoord heeft, en sinds wanneer | `iam:GetLoginProfile` |
| Zijn beheerde beleidsdocumenten, de namen van zijn inline-beleidsdocumenten, en het document van een inline-beleid dat de aanval schreef | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| De groepen waarin hij zit | `iam:ListGroupsForUser` |
| Zijn MFA-apparaten | `iam:ListMFADevices` |
| De rol, wie het vertrouwensbeleid ervan vertrouwt, of dat de rol er niet meer is | `iam:GetRole` |
| Het beheerde beleid van de rol, de namen van het inline beleid ervan, en het document van een inline-beleid dat de aanval schreef | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

De opdracht van de rol voegt een eigen inline-beleid toe, `OneUptimeSecurityCaseChecks`, met één regel extra, en het StackSet van een organisatie zet het in de rol van elk account:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Met een **Toegangssleutel** gaat het beleid op een groep met dezelfde naam, `OneUptimeSecurityCaseChecks`, waaraan de gebruiker wordt toegevoegd:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Een zaak leest een wijziging alleen via een koppeling die het account bereikt waarin de wijziging is gemaakt, en vraagt IAM niets via een koppeling waarvan **Controles voor beveiligingszaken** op **Uit** staat: ze noemt die wijzigingen zodat je ze zelf bevestigt, en zegt dat je de instelling moet aanzetten. **Uit** voegt niets toe, dus het laat staan wat een eerdere opdracht gaf, tot je dat verwijdert, met `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Een opdracht die werd uitgevoerd voordat de instelling rollen las, geeft alleen het lezen van een gebruiker, en een die werd uitgevoerd voordat ze de documenten van inline-beleid las, geeft het lezen van geen enkel document: voer de opdracht van de koppeling opnieuw uit, en tot je dat doet, noemt een zaak die wijzigingen zodat je ze zelf bevestigt, en zegt ze dat je de opdracht moet uitvoeren.

## Wat OneUptime leest

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Resources | Elke resource van de typen die OneUptime kent, in elke regio die je gebruikt, uit Cloud Control | Elke resource in de abonnementen, uit Resource Graph | Elke resource in de projecten, uit Cloud Asset Inventory |
| Metrieken | De belangrijkste metrieken van elke service, zoals de CPU, het netwerk en de statuscontroles van een instance | Maximaal 20 belangrijke metrieken per resource | De belangrijkste metrieken van elk resourcetype |
| Wijzigingen | De beheergebeurtenissen van CloudTrail | De beheergebeurtenissen van het activiteitenlogboek | Het auditlogboek Admin Activity |
| Statusgebeurtenissen | AWS Health | Service Health en Resource Health | Service Health |
| Kosten | Die van elke dag, gefactureerd, geamortiseerd en netto, per dienst en regio, en per resource met Kosten per resource aan, uit Cost Explorer | Die van elke dag, werkelijk en geamortiseerd, per resource en dienst, uit Cost Management | Die van elke dag, met en zonder hun tegoeden, per dienst, regio en resource, uit je factuurexport naar BigQuery |
| Manieren om minder uit te geven | Cost Optimization Hub | Azure Advisor | De Recommender |
| Toezeggingen | Savings Plans en Reserved Instances: wat ze dekken en hoeveel ervan wordt gebruikt, uit Cost Explorer, en elk afzonderlijk met het einde, uit Cost Explorer en de Savings Plans API | Besparingsplannen en reserveringen: wat ze dekken, uit Cost Management, en elk afzonderlijk met het einde, met Reservations Reader en Savings plan Reader | Kortingen voor toegezegd gebruik: wat ze dekken, uit je factuurexport naar BigQuery, en elke toezegging van Compute Engine met het einde, uit Cloud Asset Inventory |
| Gelezen elke | 10 minuten | 5 minuten | 5 minuten |
| Een verwijderde resource | Gearchiveerd zodra een volledige lijst hem niet meer bevat | Gearchiveerd zodra een volledige lijst hem niet meer bevat | Gearchiveerd zodra een volledige lijst hem niet meer bevat |

Elke leesbeurt gaat verder waar de vorige stopte, zodat elk datapunt en elke wijziging één keer wordt geschreven. Met **Cloud-auditlogboeken** aan in Beveiligingsgebeurtenissen bewaren dezelfde leesbeurten de auditlogs van de accounts ook als [beveiligingsgebeurtenissen](/docs/telemetry/security-events#de-auditlogs-van-uw-cloudaccounts-lezen). De eerste leesbeurt van een nieuwe koppeling start binnen een minuut en gaat een uur terug voor metrieken en 2 uur voor wijzigingen; na een pauze gaat een leesbeurt hooguit 6 uur terug voor de meeste metrieken en hooguit 24 uur voor wijzigingen. Een resource die alleen metrieken meldt, en die geen enkele lijst bevat, wordt na 7 dagen zonder metrieken gearchiveerd. Kan OneUptime een account niet lezen, omdat het geheim ervan is verlopen of omdat er een rol is weggehaald, dan blijven de resources ervan staan, als **Rapporteert niet**: alleen de dagen waarop het account wordt gelezen, tellen mee. Verwijder je een koppeling of zet je haar uit, dan worden haar resources 7 dagen later gearchiveerd. Kosten worden twee keer per dag gelezen, en de manieren om minder uit te geven en de toezeggingen één keer per dag.

De aanroepen van OneUptime worden aan je cloudaccount gefactureerd, tegen de prijzen van je cloud. Resources tonen, wijzigingen en statusgebeurtenissen lezen, de manieren lezen om minder uit te geven en de kosten van Azure lezen kost niets; metrieken lezen wel, en ook de kosten van AWS en Google Cloud lezen. De test schat de kosten van wat hij vindt, en minder vaak lezen kost minder: wijzig **Leesinterval voor metrieken** onder **Meer velden**.

| Cloud | Prijs |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 per 1.000 metrieken, en elke belangrijke metriek van een resource is één metriek per leesbeurt |
| AWS-kosten | Cost Explorer: $0.01 per verzoek. Een leesbeurt van de kosten doet er twee of een paar meer, de toezeggingen tien tot zestien per dag en Kosten per resource nog een paar per dag |
| Azure | De eerste 1.000.000 metriekleesbeurten per maand van elk abonnement zijn gratis, daarna $0.01 per 1.000 |
| Google Cloud | De eerste 1.000.000 gelezen tijdreeksen per maand zijn gratis, daarna $0.50 per miljoen |
| Google Cloud-kosten | BigQuery factureert de query op je factuurexport: de eerste 1 TiB per maand is gratis, daarna $6.25 per TiB |

De belangrijkste metrieken van een Service Bus- of Event Hubs-namespace worden per wachtrij, topic en event hub gelezen, opgesplitst naar de dimensie `EntityName`, in dezelfde ene aanroep per namespace en leesbeurt: bij een leesbeurt elke 5 minuten kost een namespace met 50 wachtrijen 12 aanroepen per uur, net zoveel als een namespace met één wachtrij. Een leesbeurt leest er tot 1.000 per namespace, en meldt het als er meer zijn. De metrieken van elk ervan staan op de eigen pagina onder [Wachtrijen](/docs/telemetry/queues#azure-service-bus), toegewezen zoals de `azure_monitor`-receiver van de collector ze toewijst, en waar die receiver een metriek van een wachtrij ook leest, blijven zijn waarden behouden en worden die van de koppeling weggelaten, zodat niets dubbel wordt geteld.

De `Requests` van een Container App worden eenmaal per statuscodecategorie gelezen, zodat de pagina de 5xx-antwoorden kan onderscheiden, in een eigen aanroep die de Container Apps van een abonnement en regio delen: bij een leesbeurt elke 5 minuten kosten tot 50 Container Apps 12 aanroepen per uur meer, net zoveel als één.

De metrieken van Azure Monitor worden gelezen zoals Microsoft aanraadt voor het lezen van veel resources. De resources van een abonnement, regio en type die met dezelfde metrieken worden gelezen, delen `metrics:getBatch`-aanroepen van maximaal 50, elke aanroep vraagt alleen om aggregaties waarmee elk van zijn metrieken wordt geleverd, en er lopen tegelijk hoogstens 4 aanroepen in een regio van een abonnement, minder zolang Azure zegt dat het druk is. Een aanroep die Azure beperkt, wordt na een wachttijd opnieuw gedaan, of zoveel later als Azure vraagt, en een metriek waarvoor Azure te druk was, wordt in dezelfde leesbeurt en bij de volgende opnieuw opgevraagd. Een metriek waarvan Azure zegt dat het die voor een resource niet levert, wordt een dag lang niet meer opgevraagd. Een resource die Azure Monitor niet kan omzetten, wordt ook een dag lang niet meer opgevraagd, en een leesbeurt noemt al zulke resources in één waarschuwing, terwijl de andere resources van de batch nog steeds worden gelezen, een voor een als Azure de batch weigerde. Azure Monitor houdt geen metrieken bij van de eigen netwerkinterface van een privé-eindpunt, dus daarvoor worden ze nooit opgevraagd. Lezen in batches vereist de rol **Monitoring Reader** op het abonnement zelf, die de installatieopdracht toekent: waar de app die alleen op sommige resources heeft, worden die een voor een gelezen en meldt de leesbeurt dat. Boven de metrieken van een resource staat op de pagina wanneer ze voor het laatst zijn gelezen, en **Toon waarom** toont de metrieken die niet konden worden gelezen, met het antwoord van Azure.

Een paar belangrijke metrics die Azure Monitor op zijn fijnst per vijf minuten bijhoudt, zoals de statuscontrole van een App Service-app en de opslag van een Azure Cosmos DB-account, worden elke 15 minuten in een eigen aanroep gelezen, 3 punten per aanroep: bij een uitlezing elke 5 minuten kost zo'n resource 4 aanroepen per uur meer, en een resource zonder ze niets meer. De rij van elk ervan op de pagina van de resource zegt dat hij elke 5 minuten komt; geef een monitor van zo'n metric een venster van 30 minuten of meer. Tussen hun aanroepen houdt een resource hun laatste waarden vast tot die 40 minuten oud zijn, zodat ze niet komen en gaan op zijn pagina en in zijn status, en de tegel van elk ervan zegt hoe oud de waarde is. Een App Service-app met een statuscontrole wordt erop beoordeeld: **Verminderd** zodra een instantie hem niet doorstaat, en **Ongezond** zodra minder dan de helft van zijn instanties hem doorstaat. De pagina van een Azure Cosmos DB-account begint met de grootte van zijn gegevens, de grootte van zijn index en zijn documenten. Een paar belangrijke metrics houdt Azure Monitor per uur bij, zoals de gebruikte capaciteit van een Azure Storage-account: die worden eens per uur gelezen, als ze 2 uur oud zijn, en bewaard tot ze 4 uur oud zijn. Het bestandssysteemgebruik van een App Service-app, dat Azure Monitor per zes uur bewaart, komt elke 6 uur binnen, 12 tot 18 uur na de periode die het meet, en wordt bewaard tot het 19 uur oud is.

Het geheugen- en schijfgebruik van een Compute Engine-VM zijn geen eigen metrics van Google Cloud: de [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) meldt ze vanuit de VM. OneUptime leest ze uit elke VM waarop hij draait en beoordeelt hoe vol het geheugen en de volste schijf zijn; de pagina van een VM zonder hem zegt dat die de agent nodig heeft en linkt naar de installatie-instructies van Google. Een project waarvan geen enkele VM hem draait, wordt één keer per uur gevraagd, niet bij elke uitlezing. Een VM die ze meldt, krijgt nog drie aanbevolen monitoren aangeboden, elk over 15 minuten: zijn geheugen op 95% of meer, en een van zijn schijven op 90% of meer en op 95% of meer. Het incident van elk ervan geeft de opdracht `gcloud compute ssh` die laat zien wat de VM vult, om in Google Cloud Shell uit te voeren. Een VM zonder de agent krijgt geen van de drie aangeboden.

Het tabblad **Metrieken** van een resource toont onder **Meer metrieken** de andere metrieken die zijn cloud ervoor publiceert, wanneer je **Metrieken opvragen** kiest, wat niets kost. Met **Toevoegen** leest OneUptime er vanaf de volgende leesbeurt één samen met de belangrijkste metrieken van de resource, voor die resource of voor elke resource van zijn type die de koppeling leest, zodat je hem net als een belangrijke metriek in grafieken kunt tonen en erop kunt waarschuwen; het dialoogvenster zegt vooraf wat dat aan je factuur toevoegt. Een metriek met dimensies kan ook worden toegevoegd opgesplitst naar één ervan, zoals `ApiName` bij Azure of `AvailabilityZone` bij een load balancer van AWS, als een reeks per waarde, tot 10 per resource. Bij Google Cloud, dat elke tijdreeks factureert die een leesactie teruggeeft, vraagt OneUptime alleen de 10 drukste waarden van elke resource op, en controleert elk uur welke dat zijn. Een VM die zo'n metriek begint te melden, zodra de Ops Agent erop draait, wordt vanaf de volgende leesbeurt gelezen. Bij een metriek waarvan Google Cloud de waarden niet kan rangschikken, worden de drukste elk uur gezocht uit alle waarden, die Google Cloud in rekening brengt: het dialoogvenster zegt dat voordat hij wordt toegevoegd, en telt ze mee in de kosten. **Verwijderen** noemt eerst de monitoren, dashboardwidgets, SLO's en opnameregels die de metriek lezen, elk als link, omdat ze geen nieuwe gegevens meer krijgen zodra de metriek is verwijderd. Voor een metriek die voor elke resource van zijn type is toegevoegd, kan **Verwijderen** deze in plaats daarvan alleen behouden voor de resources die ze lezen, zodat de rest niets meer kost. Er worden hooguit 10 toegevoegde metrieken per resource gelezen, en 50 per koppeling, en Projecteigenaren en Projectbeheerders kunnen ze toevoegen en verwijderen. Elke sectie van de metrieken van een resource telt ook de belangrijkste metrieken die de resource in het getoonde tijdsbereik niet meldde: klik op het aantal om te zien sinds wanneer ze ontbreken, wat de waarschijnlijke reden is, zoals een metriek die alleen een replica meldt of een leesbeurt die de cloud weigerde, en wat het verhelpt.

Twee belangrijke metrieken die hun clouds afschaffen, worden niet meer gelezen: `ServerSideLatency` van een Azure Cosmos DB-account, dat `ServerSideLatencyDirect` en `ServerSideLatencyGateway` vervangen, en `pubsub.googleapis.com/topic/send_message_operation_count` van een Pub/Sub-topic, dat `pubsub.googleapis.com/topic/message_sizes_count` vervangt. Een Metrics-monitor die er een las, leest nu wat haar vervangt, en **Recente activiteit** op zijn **Overzicht** zegt wat er veranderd is: een Cosmos DB-monitor leest de latentie die zijn account meldt, direct of via de gateway, met dezelfde drempels, en een Pub/Sub-monitor leest de gepubliceerde berichten per minuut waar hij publicatiebewerkingen per seconde las, zodat elke drempel die ermee vergeleken wordt 60 keer zo hoog is als hij was. Controleer de criteria van een verplaatste monitor. De grafieken van een dashboard en de metriek van een SLO worden op dezelfde manier verplaatst. Een monitor die niet verplaatst kon worden, zoals een Pub/Sub-monitor die publicaties per antwoordcode leest, krijgt zijn metriek nog steeds gelezen, en zijn **Overzicht** zegt wat hij in plaats daarvan moet lezen; een monitor van een Cosmos DB-account dat geen van beide latenties had gemeld, wordt binnen een uur verplaatst nadat het account er een meldt.

## Wat je in OneUptime ziet

- **De pagina van een account.** Onder **Cloud → Accounts** telt het overzicht van een account de resources per type en regio en zegt het wanneer een koppeling het voor het laatst las. De **Middelen** tonen ze, de **Wijzigingen** tonen wat er is gewijzigd, de nieuwste eerst, en de **Topologie** tekent de regio's, de netwerken erin en wat in elk draait, met de open incidenten en waarschuwingen op de resources waaraan ze zijn gekoppeld. Op **Wijzigingen** staat bij een wijziging die OneUptime AI heeft gemaakt **OneUptime AI**, met het incident of de waarschuwing die ze verhielp (tenzij die privé is), wie ze goedkeurde of dat ze vanzelf liep, en een link naar haar item in de **AI-activiteit** van het account. De **Feed** legt vast hoe het account in OneUptime kwam, wanneer de Cloud-AI-agent verbinding maakte of opnieuw werd ingesteld, en wie wijzigde wat OneUptime AI erin mag doen. De weergave **Verbindingen** tekent waarmee elke resource verbonden is, eromheen: eerst de meest verbonden resources van het account, dan de resource die je kiest, je zoekopdracht of wat aandacht nodig heeft, en een klik zet een resource in het midden. **Openen in Topologie** op de kaart **Verbonden resources** van een resource opent die daar.
- **De wijzigingen van een resource.** Een wijziging wordt bewaard als wijzigingsgebeurtenis, gekoppeld aan de resource die ze wijzigde en aan het account ervan, en getekend als markering in de metriekgrafieken van de resource, samen met de incidenten en waarschuwingen. Grafieken die op geen enkele resource zijn gefilterd, laten het activiteitenlogboek van een cloudaccount weg, zodat een druk account je deploys niet verdringt; de statusgebeurtenissen van de provider blijven erop staan.
- **Incidenten en waarschuwingen.** Koppel een cloudresource aan een monitor, een incident of een waarschuwing onder de gekoppelde resources ervan, en de incidenten en waarschuwingen worden op de pagina van de resource vermeld. Een website-, API-, SSL-, ping- of poortmonitor waarvan de host naar een endpoint van een resource leidt, rechtstreeks of via DNS, toont de resource onder **Voorgestelde cloud-resources** op de kaart **Gekoppelde resources**: kies **Resource koppelen** om hem te koppelen.
- **De status van een resource.** Elke leesbeurt bewaart de nieuwste waarde van de belangrijkste metrieken van een resource en beoordeelt ze: een resource toont **Gezond**, **Verminderd** of **Ongezond**, met de reden, zoals mislukte statuscontroles of bijna volle opslag, en **Rapporteert niet** zodra de metrieken stoppen. **Cloud → Overzicht** en het overzicht van een account tonen wat aandacht nodig heeft, het dringendste eerst. De pagina van een resource begint met de getallen waarop zijn soort wordt gelezen, zoals de CPU, het geheugen, het netwerk en de schijven van een virtuele machine, en een getal dat de laatste uitlezing niet bracht toont **Niet gerapporteerd**. Een leesbeurt slaat de status van een resource op zodra die verandert, en de getallen op zijn pagina wanneer een ervan halveert of verdubbelt, of zodra ze 20 minuten oud zijn.
- **Aanbevolen monitoren.** De **Aanbevelingen** van een account tonen de monitoren die OneUptime voor zijn resources aanbeveelt, per type resource, met de resources waarvoor elke monitor bedoeld is en hoeveel hem al hebben: voeg er een toe aan een resource, of aan alle resources van dat type tegelijk, en het zijmenu telt de monitoren die nog moeten worden ingesteld. Het tabblad **Aanbevelingen** van een resource biedt zijn eigen monitoren aan. Elke monitor leest de belangrijkste metrieken die de verbinding leest, elke 5 minuten, over de laatste 30 minuten op AWS en de laatste 15 op Azure en Google Cloud, en is gekoppeld aan zijn resource. Een verbinding die minder vaak wordt gelezen, geeft elke monitor een langer venster, lang genoeg om elke waarde te beoordelen die een leesbeurt brengt: elk uur gelezen, de laatste 2 uur. Een monitor die is gemaakt voordat het interval veranderde, houdt zijn venster. Een aantal, zoals fouten of beperkte aanvragen, wordt over dat venster opgeteld, zodat een account dat [zijn metrieken streamt](/docs/telemetry/cloud-streaming) en een account dat wordt gelezen gelijk alarmeren, het gestreamde eerder. De dagen tot een certificaat verloopt, die ACM twee keer per dag publiceert, worden eens per uur gelezen: de monitor ervan leest de laatste 2 dagen en alarmeert zodra het certificaat nog 30 dagen of minder geldig is, of zodra ACM ze niet meer publiceert omdat het verlopen is. De verbindingen van een RDS-instantie worden afgemeten aan 90% van de verbindingslimiet van haar klasse en engine. Zolang een [onderhoudsgebeurtenis](/docs/scheduled-maintenance/creating-events) een resource bevat, openen zijn monitoren geen incident of waarschuwing. Een App Service-app met een statuscontrole krijgt er nog twee aangeboden, over de laatste 30 minuten, omdat Azure Monitor de metric per vijf minuten bijhoudt: een voor een instantie die de controle niet doorstaat, en een voor minder dan de helft van de instanties die hem doorstaan; elk incident geeft de opdracht voor Azure Cloud Shell die de falende instantie noemt.
- **Wat de accounts kosten.** **Cloud → Uitgaven → Kosten** tekent de uitgaven van elke dag en waar ze naartoe gaan, **Cloud → Uitgaven → Besparingen** toont de manieren om minder uit te geven, **Cloud → Uitgaven → Budgetten** laat je weten voordat een maand, een kwartaal of een jaar meer kost dan zou moeten, en **Cloud → Uitgaven → Prognose** zegt wat de komende maanden naar verwachting kosten: [Cloudkosten en besparingen](/docs/telemetry/cloud-costs).

## Besparingsacties

Dezelfde verbinding kan OneUptime de besparingen laten doorvoeren die het vindt: die een eigenaar goedkeurt, die een AI-regel voor besparingen doorvoert, en de stops van een buiten-kantoortijdschema ([Cloudkosten en besparingen](/docs/telemetry/cloud-costs#besparingen-doorvoeren)). Onder **Meer velden** staat **Besparingsacties** op **Uit** tot je iets anders kiest, en het commando dat het formulier toont, verandert mee:

| Besparingsacties | Wat OneUptime mag wijzigen | Wat het commando toevoegt |
| --- | --- | --- |
| **Uit** | Niets: de verbinding leest alleen. | Niets |
| **Stoppen, starten en opruimen** | Instanties en databases stoppen en starten, een gp2-volume naar gp3 omzetten, een niet-gekoppelde schijf verwijderen na een laatste momentopname en haar daaruit opnieuw maken, een oude momentopname of een ongebruikt image verwijderen, en een ongebruikt adres vrijgeven | AWS: het inline-beleid `OneUptimeSavingsActions` op de rol of de gebruiker. Azure: de aangepaste rol **OneUptime Savings Actions** op elk abonnement. Google Cloud: de aangepaste rol `oneuptimeSavingsActions` op elk project, en de Compute Engine API aangezet |
| **Stoppen, starten, opruimen en formaat wijzigen** | Al het bovenstaande, en het formaat van een instantie of database wijzigen naar het aanbevolen formaat, waardoor die opnieuw start | Hetzelfde, met formaat wijzigen |

Het beleid en de rollen staan deze acties toe, en niets anders:

| Cloud | Stoppen, starten en opruimen | Formaat wijzigen |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

Op AWS is `ec2:CreateTags` alleen toegestaan terwijl een momentopname of volume wordt gemaakt, om te markeren wat OneUptime voor welke wijziging heeft gemaakt. Niets verandert vanzelf: elke wijziging wacht op de goedkeuring van een eigenaar, een AI-regel voor besparingen of een schema. Om de toegang in te trekken, zet je **Besparingsacties** op **Uit** en verwijder je het beleid of de rol; een wijziging die daarna wordt gevraagd, mislukt, zegt waarom en wijzigt niets.

## AI problemen laten oplossen

OneUptime AI leest elk gekoppeld account tijdens het onderzoeken, met de alleen-lezen-toegang hierboven. Wil je dat het ook problemen oplost, zoals een service herstarten, uitschalen of terugdraaien, open dan het account onder **Cloud → Accounts** en kies **AI problemen laten oplossen** op de kaart **AI-agent** van het **Overzicht** ervan.

Het dialoogvenster stelt één vraag, **Hoe ver mag AI gaan?**: **Eerst aan mij vragen**, de standaard, waarbij OneUptime AI elke fix voorstelt en iemand die met één klik goedkeurt, of **Veilige problemen zelf oplossen**, waarbij veilige wijzigingen vanzelf worden uitgevoerd en riskantere nog steeds op goedkeuring wachten. Al het andere heeft een veilige standaard onder **Meer velden**. Daarna toont het één opdracht, geschreven voor dit account: voer die uit in AWS CloudShell, Azure Cloud Shell of Google Cloud Shell, aangemeld als iemand die rollen in het account mag aanmaken. De opdracht maakt een rol aan die alleen de ingeschakelde wijzigingen mag doorvoeren, en start daarmee de Cloud-AI-agent in je account. De agent maakt binnen een paar minuten zelf verbinding, en het dialoogvenster meldt dat: je hoeft niets terug te plakken.

De opdracht bevat een sleutel die alleen voor de agent van dit account is gemaakt en een dag lang werkt totdat de agent ermee verbinding maakt: open het venster opnieuw voor een nieuwe. Alleen wie de agent mag resetten en het account mag bewerken, krijgt er een.

Bij een AWS-account dat is gevonden door een koppeling die een AWS Organization leest, vraagt het dialoogvenster ook **Welke accounts?**: **Elk account van de organisatie** richt met één opdracht in de AWS CloudShell van het beheeraccount een agent in elk van haar accounts in, elke agent met een eigen sleutel en dezelfde rol met minimale rechten, en toont welke agents verbinding hebben gemaakt.

De agent draait de hele maand in je account, door je cloud gefactureerd tegen de lijstprijzen ervan. In Google Cloud draait hij op een eigen kleine VM, in een netwerk dat niets binnenlaat; kies voor een project waarvan de organisatie geen enkele VM een extern IP-adres toestaat **Cloud Run** bij **Waar de agent draait**, onder **Meer velden**:

| Cloud | Wat er draait | Ongeveer |
| --- | --- | --- |
| AWS | Eén ECS Fargate-taak van 0.25 vCPU en 0.5 GB, en het openbare IPv4-adres ervan, tegen de prijzen van `us-east-1` | $13 per maand |
| Azure | Eén Container Apps-replica van 0.25 vCPU en 0.5 GiB, na de maandelijkse gratis toewijzing van het abonnement van 180.000 vCPU-seconden en 360.000 GiB-seconden | $14 per maand |
| Google Cloud | Eén `e2-micro`-VM in Compute Engine, met de standaard-opstartschijf van 10 GB en het externe IPv4-adres ervan, tegen de prijzen van `us-central1`. De gratis laag van Google Cloud dekt één `e2-micro`-VM per maand in `us-central1`, `us-west1` en `us-east1` | $10 per maand |
| Google Cloud, op Cloud Run | Eén Cloud Run-instantie van 1 vCPU en 0.5 GiB met altijd toegewezen CPU, die een hele vCPU in beslag neemt, na de maandelijkse gratis laag van 240.000 vCPU-seconden en 450.000 GiB-seconden | $45 per maand |

Wat de agent mag wijzigen, hoe elke wijziging een niveau krijgt en ongedaan wordt gemaakt, en hoe je zijn logs leest: [AI-agents voor de infrastructuur](/docs/ai/infrastructure-ai-agents#in-een-cloudaccount).

## Problemen oplossen

:::details De test zegt dat de sleutel of het geheim niet is geaccepteerd
Kopieer alles wat de opdracht toonde en plak het opnieuw. Een sleutel die een minuut geleden is gemaakt, kan een minuut nodig hebben om te werken. Een verlopen Azure-geheim wordt ook geweigerd: voer de opdracht opnieuw uit.
:::

:::details De test meldt zich aan, maar kan niet lezen
Voer de opdracht opnieuw uit: die kent de rollen toe die OneUptime nodig heeft. Voer bij AWS de opdracht uit die het formulier voor dit project toont: een rol die voor een ander project is gemaakt, vertrouwt de externe ID van dat project, niet die van dit project.
:::

:::details De rol laat OneUptime zich aanmelden zonder de externe ID van je project
Het vertrouwensbeleid ervan vereist de externe ID van je project niet met de voorwaarde `sts:ExternalId`, dus elk project dat de ARN van de rol kent, zou je account via OneUptime kunnen lezen, en OneUptime gebruikt de rol niet. Voeg de voorwaarde die de melding toont toe aan de instructie die OneUptime vertrouwt, of voer de opdracht opnieuw uit en koppel de rol die ze toont. Een test controleert de rol meteen opnieuw, en zodra die slaagt, gebruiken leesbeurten de rol direct; zonder test controleren ze hem binnen een uur opnieuw.
:::

:::details Google Cloud laat de opdracht geen sleutel maken
Een organisatiebeleid, `iam.disableServiceAccountKeyCreation`, kan sleutels voor serviceaccounts verbieden. Vraag de beheerder van je organisatie om een uitzondering voor het project, of [stuur de metrieken met je eigen collector](/docs/telemetry/cloud-resources).
:::

:::details Er verschijnen geen resources
De eerste leesbeurt toont elke resource van het account, of die nu metrieken meldt of niet. Als een koppeling niet werkt, zegt **Fout bekijken** onder **Cloud → Koppelen** waarom de laatste leesbeurt mislukte.
:::

:::details Sommige accounts van de organisatie ontbreken
Eén koppeling leest maximaal 50 accounts, abonnementen of projecten, en elke leesbeurt zegt het als het er meer zijn. Koppel de andere met een eigen koppeling.
:::

:::details Een leesbeurt heeft waarschuwingen
Een leesbeurt die werkt, kan toch iets overslaan, zoals een metriek die de cloud voor sommige resources niet teruggaf, of de wachtrijen van een namespace na de eerste 1.000. Onder **Cloud → Koppelen** zegt de status van de koppeling dan hoeveel waarschuwingen de laatste leesbeurt had: selecteer ze om ze een voor een te lezen. Een waarschuwing dat Azure Monitor sommige resources niet kon omzetten, noemt ze, met wat Azure antwoordde: Azure Monitor heeft geen metrieken van ze, dus worden ze pas een dag later opnieuw opgevraagd, terwijl de andere zoals gewoonlijk worden gelezen.
:::

## Volgende stappen

:::cards
- [Cloudresources](/docs/telemetry/cloud-resources): Draai in plaats daarvan je eigen OpenTelemetry Collector, of stream CloudWatch-metrieken.
- [Deploys en wijzigingen](/docs/telemetry/change-events): Elke wijziging die OneUptime vastlegt, en hoe OneUptime AI ze leest.
- [Metriekmonitor](/docs/monitor/metrics-monitor): Waarschuw op de metrieken van een resource.
:::

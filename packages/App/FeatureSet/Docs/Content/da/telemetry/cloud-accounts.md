# Forbind en cloudkonto

Forbind en AWS-konto, et Azure-abonnement eller et Google Cloud-projekt fra dashboardet, og OneUptime viser hver ressource i det, læser deres vigtigste metrikker og siger, hvordan hver enkelt har det, registrerer, hvad der er ændret i dem, og hvad din cloududbyder siger om deres tilstand, og læser, hvad kontoen koster, og hvordan den kunne koste mindre. Du kører én kommando i din clouds egen browserterminal og indsætter det, den udskriver: Der er ingen collector at køre og intet at installere.

:::cards
- [Amazon Web Services](#amazon-web-services): En IAM-rolle, som OneUptime logger ind med, eller en adgangsnøgle.
- [Microsoft Azure](#microsoft-azure): En app med rollerne Monitoring Reader og Cost Management Reader.
- [Google Cloud](#google-cloud): En tjenestekonto med seks roller, der kun kan læse.
- [Hvad OneUptime læser](#hvad-oneuptime-læser): Ressourcer, metrikker, ændringer, sundhedshændelser og omkostninger, hvor ofte, og hvad det koster at læse dem.
- [Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs): Hvad hver konto koster, måderne at bruge mindre på og budgetter, der advarer.
- [Stream CloudWatch-metrikker og -logge](/docs/telemetry/cloud-streaming): Hver metrik inden for minutter, og CloudWatch Logs, via Amazon Data Firehose.
- [Stream Azure Monitor-metrikker og -logge](/docs/telemetry/cloud-streaming-azure): Nøglemetrikker inden for minutter og ressourcelogge, læst fra hændelseshubs i dit abonnement.
- [Stream Google Cloud-logge](/docs/telemetry/cloud-streaming-google-cloud): Hver log, så snart den skrives, pushet via Pub/Sub.
- [Datasikkerhed](#datasikkerhed): Hvad forbindelsen lader Datasikkerhed læse, og hvad hvert niveau tilføjer til kommandoen.
- [Besparelseshandlinger](#besparelseshandlinger): Den snævre adgang, som lader OneUptime gennemføre de besparelser, du godkender.
- [Lad AI rette problemer](#lad-ai-rette-problemer): Én kommando mere, så kan OneUptime AI rette det, den finder.
:::

## Sådan virker det

```mermaid title="Fra din cloud til cloudressourcer"
flowchart TB
    cmd["Én kommando i din<br/>clouds terminal"] --> access["Skrivebeskyttet adgang"]
    access --> ou["OneUptime læser den<br/>hvert par minutter"]
    ou --> res["Cloudressourcer"]
    ou --> met["Metrikker"]
    ou --> chg["Ændringer og<br/>sundhedshændelser"]
```

- **Adgangen kan kun læse.** Kommandoen opretter en adgang, der læser dine ressourcer og deres opsætning, deres metrikker, hvad der er ændret, din udbyders sundhedshændelser og hvad kontoen koster, og intet andet: handlingerne nedenfor på AWS, rollerne **Monitoring Reader** og **Cost Management Reader** på Azure, med **Reservations Reader** og **Savings plan Reader**, når en global administrator tildeler dem, og seks læseroller på Google Cloud. OneUptime læser aldrig data eller hemmeligheder med den, undtagen loglinjer, når du lader AI læse en kontos logs, og indholdsprøver, når du slår dem til for [Datasikkerhed](#datasikkerhed). Slet den for at lukke OneUptime ude.
- **OneUptime læser efter en tidsplan.** Hvert 5. minut for Azure og Google Cloud og hvert 10. minut for AWS, medmindre du vælger et andet interval, når du forbinder. Hver læsning registrerer også, hvad der er ændret siden den forrige, og hvert 30. minut viser en læsning alle ressourcer igen.
- **Logs kræver ét trin mere.** Ingen sky lader sine logs læse på samme måde som sine metrikker: de kommer gennem en stream, du opsætter i skyen, og som din sky fakturerer. Når en konto er forbundet, siger OneUptime, hvad den indsamler, og tilbyder **Opsæt logs**, og under **Cloud → Forbind** siger linjen **Protokoller** for hver forbindelse, om dens logs kommer, med **Opsæt logs** ved siden af, så længe de ikke gør.
- **Hver ressource får sin egen side.** Ressourcer vises under **Cloud → Alle ressourcer** med deres tilstand, vigtigste metrikker, ejere og etiketter. Siden for en listet ressource viser også dens **Forbundne ressourcer** (hvad den kører i, hvad der sender trafik til den), dens endepunkter, tags og indstillinger og dens **Hændelser**, **Advarsler** og **Ændringer**. Søg i listen efter en IP-adresse eller et værtsnavn, eller en del af det, for at se, hvilken ressource der svarer på det.
- **Hver konto får sin egen side.** Konti vises under **Cloud → Konti** med deres ressourcer efter type og region, deres **Omkostninger**, deres **Ændringer** og en **Topologi** over, hvordan deres ressourcer hænger sammen.
- **Cloud åbner på sin oversigt.** **Cloud → Oversigt** viser de ressourcer, der kræver opmærksomhed, og hvorfor, hvad kontiene koster i denne måned, og hvad dine clouds siger kunne spares. [Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs) forklarer, hvordan omkostninger, besparelser og budgetter læses. Når dine konti kører apps på administrerede app-platforme, tæller kortet **App-platforme** deres miljøer og apps, og hvert tal åbner den liste i App-platforme, allerede filtreret til de konti.
- **OneUptime AI læser, hvad der er ændret.** En undersøgelse af en hændelse eller en advarsel, der er tilknyttet en cloud-ressource, læser først den ressources ændringer og læser kontoens aktivitetslog igen, når den starter.

## Før du begynder

- **En Projektejer, Projektadministrator eller Cloudadministrator.** Kun de kan forbinde, teste og redigere cloudkonti.
- **Din clouds terminal** (AWS CloudShell, Azure Cloud Shell eller Google Cloud Shell), logget ind som en, der må oprette en IAM-rolle eller -bruger, en appregistrering eller en tjenestekonto.

## Amazon Web Services

:::steps
### Åbn AWS-formularen

Gå til **Cloud → Forbind**, og vælg **Amazon Web Services**.

### Kør kommandoen i AWS CloudShell

Vælg, hvordan OneUptime logger ind. En **IAM-rolle** er den anbefalede måde: Intet hemmeligt gemmes, og du kan slette rollen når som helst. Formularen viser kommandoen skrevet til dit projekt: Den opretter en rolle, der stoler på OneUptimes AWS-konto med dit projekts eksterne id, og udskriver rollens ARN.

Under **Hvad der skal læses** vælger du denne konto eller hver konto i din AWS Organization. Kør organisationens kommando i dens administrationskonto: Den tilføjer et StackSet, der lægger den samme rolle i hver konto, nu og efterhånden som konti kommer til, og lader administrationskontoens rolle vise kontiene. Én forbindelse læser op til 50 konti.

Brug en **Adgangsnøgle**, når en rolle ikke er mulig: Den læser kun sin egen konto. Denne kommando opretter en bruger med de samme tilladelser og udskriver brugerens nøgle:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Indsæt det, AWS-kommandoen udskrev

Indsæt alt, hvad kommandoen udskrev, i **Det, kommandoen udskrev**. OneUptime finder rollens ARN eller adgangsnøglens id og dens hemmelighed.

### Test og forbind AWS

OneUptime tester forbindelsen, så snart dette trin åbner: Det logger ind, tæller de ressourcer, det finder, og siger, hvad det koster at læse dem. Vælg **Forbind** for at gemme.
:::

Rollen og brugeren kan gøre dette og intet andet:

| Hvad OneUptime bruger dem til | Handlinger |
| --- | --- |
| Finde de ressourcer, der rapporterer metrikker, og læse deres metrikker | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Navngive hver ressource og læse dens tags | `tag:GetResources`, `iam:ListAccountAliases` |
| Vise hver ressource og dens konfiguration gennem Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Læse, hvad der er ændret: kontoens administrationshændelser | `cloudtrail:LookupEvents` |
| Læse AWS' egne sundhedshændelser for kontoen | `health:DescribeEvent*` |
| Læse, hvad kontoen koster, fra Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Læse måderne at bruge mindre på, fra Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Læse en ressources aktuelle status og seneste hændelser under en undersøgelse | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Læse kontoens kvoter under en undersøgelse | `servicequotas:ListServiceQuotas` |
| Læse loglinjer, kun når du lader AI læse en kontos logs | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Vise organisationens konti fra dens administrationskonto | `organizations:ListAccounts` |

`apigateway:GET` er kun tilladt på API'ernes egne definitioner, aldrig på deres nøgler, og kun administrationskontoens rolle må vise organisationens konti. Cost Explorers læsninger er tilladt som tre familier af `Get`-handlinger, for omkostninger, Savings Plans og reservationer, som intet ændrer: hverken rollen eller brugeren må købe, forny eller returnere en forpligtelse. AWS Health svarer kun konti med en Business-, Enterprise On-Ramp- eller Enterprise-supportplan: Uden en spørger OneUptime igen en dag senere.

I hver region viser OneUptime EC2-instanser og -diskenheder, VPC'er, undernet og sikkerhedsgrupper, NAT-gateways, Auto Scaling-grupper, load balancere (Application, Network, Gateway og Classic), EKS-klynger, ECS-klynger og -tjenester, Lambda-funktioner, RDS-databaser, ElastiCache, SQS-køer, SNS-emner, DynamoDB-tabeller, Kinesis-streams, Step Functions-tilstandsmaskiner, API Gateway-API'er, EFS-filsystemer, OpenSearch-domæner, App Runner-tjenester, Elastic Beanstalk-miljøer, WAF-web-ACL'er, Network Firewall-firewalls, Cognito-brugerpuljer, AppSync GraphQL-API'er og SageMaker-endepunkter med deres tags, CloudFront-distributioner og deres web-ACL'er én gang, i us-east-1, og Global Accelerator-acceleratorer én gang, i us-west-2. Den registrerer også, hvordan de hænger sammen: det undernet og den VPC, hver ressource kører i, og de sikkerhedsgrupper, der beskytter den, hvor hver load balancer sender trafik hen, og netværket og node-instanserne i hver EKS-klynge. En rolle, der blev oprettet, før OneUptime viste en type, læses stadig uden den og uden en advarsel: kør kommandoen igen for også at vise den type, fx undernet, sikkerhedsgrupper og EKS-klynger, eller web-ACL'erne, firewallene, acceleratorerne, brugerpuljerne, GraphQL-API'erne og endepunkterne, som så vises, allerede før de rapporterer en metrik.

OneUptime logger kun ind i en rolle, når dens tillidspolitik kræver dit projekts eksterne id, med betingelsen `sts:ExternalId`, som kommandoen skriver. Før OneUptime læser noget gennem en rolle, og igen hver dag, logger OneUptime ind én gang med et eksternt id, som intet projekt har: Afviser AWS det login, er kontrollen bestået, så rollens CloudTrail viser et `AccessDenied` fra OneUptime cirka én gang om dagen, uanset hvor mange OneUptime-servere der læser den. En rolle, der lukker det login igennem, ville lade ethvert projekt, der kender dens ARN, læse din konto gennem OneUptime, så OneUptime afviser den, læser intet gennem den og siger, hvilken betingelse der skal tilføjes.

> [!NOTE]
> På en selvhostet OneUptime kræver vejen med en **IAM-rolle** en AWS-identitet, der tilhører OneUptime selv og må kalde `sts:AssumeRole`: den IAM-rolle, serveren kører som (dens pods' rolle på Amazon EKS, angivet i Helm-chartets `serviceAccount.annotations`, dens opgaverolle på Amazon ECS eller dens instansprofil på Amazon EC2), eller nøglen for en IAM-bruger i `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` og `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, som bruges, når den er sat. Uden nogen af dem tilbyder formularen en **Adgangsnøgle**.

## Microsoft Azure

:::steps
### Åbn Azure-formularen

Gå til **Cloud → Forbind**, og vælg **Microsoft Azure**.

### Kør kommandoen i Azure Cloud Shell

Kommandoen opretter en app med rollerne **Monitoring Reader** og **Cost Management Reader** på dit nuværende abonnement, forsøger at give den **Reservations Reader** og **Savings plan Reader** på tenanten for at vise dens reservationer og besparelsesplaner, hvilket kun en global administrator med forhøjet adgang må (for alle andre siger den, at de ikke blev tildelt, og fortsætter), og udskriver appens detaljer med den dato, hvor dens hemmelighed udløber:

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

Under **Hvad der skal læses** vælger du i stedet hvert abonnement i lejeren, og rollen tildeles lejerens rodadministrationsgruppe:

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

### Indsæt det, Azure-kommandoen udskrev

Indsæt alt, hvad kommandoen udskrev, i **Det, kommandoen udskrev**. OneUptime finder `tenant`, `appId`, `password` og den dato, hvor den udløber.

### Test og forbind Azure

OneUptime tester forbindelsen, så snart dette trin åbner. Vælg **Forbind** for at gemme.
:::

For at læse flere abonnementer med den samme app skal du give den begge roller på hvert af dem:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime læser hvert abonnement, appen kan læse, op til 50, medmindre du angiver nogle under **Abonnementer**. Appens hemmelighed holder op med at virke på sin udløbsdato: Fra 30 dage før advarer hver læsning om det. Kør kommandoen igen, og indsæt det, den udskriver, for at give den en ny. En gemt legitimation sendes kun til den adresse, den blev indtastet for: ændres lejeren eller dens cloud, skal den indtastes igen.

I hvert abonnement viser OneUptime ressourcerne af hver type, den læser metrikker fra, med deres tags, regioner og ressourcegrupper, og desuden hvert virtuelt netværks undernet og hver netværkssikkerhedsgruppe med dens regler. Den registrerer også, hvordan de hænger sammen: det undernet og virtuelle netværk, hver virtuel maskine, netværksgrænseflade og skaleringssæt kører i, og de netværkssikkerhedsgrupper, der beskytter den, på dens grænseflader og på dens undernet, hvor hver load balancer og application gateway sender trafik hen, og netværket og node-skaleringssættene i hver AKS-klynge. **Monitoring Reader** læser det hele, så der er intet mere at tildele.

## Google Cloud

:::steps
### Åbn Google Cloud-formularen

Gå til **Cloud → Forbind**, og vælg **Google Cloud**.

### Kør kommandoen i Google Cloud Shell

Kør den i det projekt, der skal overvåges. Den slår de API'er til, som OneUptime læser, opretter en tjenestekonto med rollerne **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** og **Compute Recommender Viewer** og udskriver dens nøgle:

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

Under **Hvad der skal læses** vælger du i stedet hvert projekt i organisationen, og rollerne tildeles projektets organisation:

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

### Indsæt nøglen

Indsæt alt, hvad kommandoen udskrev. OneUptime læser nøglens eget projekt og gemmer nøglen krypteret.

### Test og forbind Google Cloud

OneUptime tester forbindelsen, så snart dette trin åbner. Vælg **Forbind** for at gemme.
:::

For at læse flere projekter med den samme tjenestekonto skal du give den disse roller i hvert af dem og angive dem under **Projekter**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

En organisations forbindelse læser op til 50 af dens projekter, medmindre du angiver nogle under **Projekter**.

I hvert projekt viser OneUptime Compute Engine-instanser, VPC-netværk, undernet og firewallregler, load balancere med deres videresendelsesregler og backend-tjenester, Cloud Storage-buckets, GKE-klynger, Cloud SQL-, Memorystore- og Spanner-instanser, Cloud Run-tjenester, Cloud Functions samt Pub/Sub-emner og -abonnementer med deres etiketter, regioner og zoner. Den registrerer også, hvordan de hænger sammen: det undernet og netværk, en instans kører i, og de firewallregler, der gælder for den, hvad hver load balancer sender trafik til, og netværket og node-VM'erne for hver GKE-klynge. Et projekt, hvor Cloud Asset API er slået fra, forbindes stadig, med en advarsel, der giver kommandoen til at slå det til: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud har intet API til et projekts omkostninger: OneUptime læser dem fra din faktureringskontos eksport til BigQuery, så snart du angiver dens tabel under **Tabel for faktureringseksport**. [Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs#google-cloud) viser hvordan.

## Datasikkerhed

Den samme forbindelse kan lade [Datasikkerhed](/docs/data-security/index) læse kontoens datalagre: dens buckets, databaser og datavarehuse. Under **Flere felter** står **Datasikkerhed** på **Fra**, indtil du vælger andet, og den kommando, formularen viser, ændrer sig med dit valg:

| Datasikkerhed | Hvad Datasikkerhed må læse | Hvad kommandoen tilføjer |
| --- | --- | --- |
| **Fra** | Ingen af kontoens datalagre | Intet |
| **Kun konfiguration** | Hvem der kan nå hvert datalager, og hvordan det er krypteret, sikkerhedskopieret og logget. Aldrig data. | På AWS en ekstra inline-politik, `OneUptimeDataSecurity`, med læsehandlinger. På Azure og Google Cloud intet: **Monitoring Reader** og **Cloud Asset Viewer** læser det allerede. |
| **Konfiguration og indholdsprøver** | Det samme og prøver af objekter og rækker for at finde følsomme data i dem | På AWS den samme politik med `s3:ListBucket`, `s3:GetObject` og `kms:Decrypt` kun via S3. På Azure **Storage Blob Data Reader**. På Google Cloud `roles/storage.objectViewer` og `roles/bigquery.dataViewer`. |

På AWS tilføjer rollens kommando politikken med én linje mere. På indholdsniveauet er det:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM begrænser en brugers egne inline-politikker til 2.048 tegn i alt, så med en **Adgangsnøgle** lægges politikken på en gruppe, `OneUptimeDataSecurity`, som brugeren bliver medlem af:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

På Azure tilføjer indholdsniveauet **Storage Blob Data Reader** på det samme scope som **Monitoring Reader**:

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

På Google Cloud tilføjer det de to roller:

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

Et lavere niveaus kommando erstatter AWS-politikken med den lavere. **Fra** tilføjer intet, så det lader det, en tidligere kommando gav adgang til, blive på plads, indtil du sletter det: politikken `OneUptimeDataSecurity` på AWS med `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity` og indholdsniveauets roller på Azure og Google Cloud. Datasikkerhed holder under alle omstændigheder straks op med at læse: den læser kun det, forbindelsens niveau angiver. [Konfigurer Datasikkerhed](/docs/data-security/setup) viser hver handling i politikken, og hvad Datasikkerhed gemmer af det, den læser.

## Sikkerhedssagstjek

På AWS kan den samme forbindelse lade en [sikkerhedssag](/docs/telemetry/security-cases#sådan-kontrollerer-oneuptime-et-trin) tjekke, at det, et angreb ændrede på en IAM-bruger eller -rolle, er fortrudt: den adgangsnøgle, det oprettede, den konsoladgangskode, det satte, de politikker, det tilknyttede eller skrev, de grupper, det føjede brugeren til, den MFA-enhed, det aktiverede, den bruger eller rolle, det oprettede, og den tillidspolitik, det satte på en rolle. Under **Flere felter** står **Sikkerhedssagstjek** på **Fra**, indtil du slår det til, og den kommando, formularen viser, ændrer sig med det. Hver handling læser kun, og ingen læser en hemmelighed: en adgangsnøgles id og om den er aktiv, aldrig nøglen, og at en konsoladgangskode er sat, aldrig adgangskoden. En inline-politiks dokument, som siger, hvad politikken giver adgang til, læses kun for en politik, angrebet skrev, for at skelne dens dokument fra et, som en person har sat tilbage. Et dokument, angrebet skrev, som er længere end de 1.000 tegn, OneUptime gemmer af en CloudTrail-hændelse, læses helt igen fra kontoens CloudTrail-hændelseshistorik med handlingen `cloudtrail:LookupEvents`, som hver forbindelse har for at læse, hvad der er ændret.

| Hvad sagen læser om hver bruger og rolle, som dens CloudTrail-hændelser nævner | Handlinger |
| --- | --- |
| Brugeren, eller at den ikke findes længere | `iam:GetUser` |
| Dens adgangsnøgler, og om hver af dem er aktiv | `iam:ListAccessKeys` |
| Om den har en konsoladgangskode, og siden hvornår | `iam:GetLoginProfile` |
| Dens administrerede politikker, navnene på dens inline-politikker og dokumentet for en, angrebet skrev | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| De grupper, den er med i | `iam:ListGroupsForUser` |
| Dens MFA-enheder | `iam:ListMFADevices` |
| Rollen, hvem dens tillidspolitik har tillid til, eller at den er væk | `iam:GetRole` |
| Rollens administrerede politikker, navnene på dens indbyggede politikker og dokumentet for en, angrebet skrev | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

Rollens kommando tilføjer en egen inline-politik, `OneUptimeSecurityCaseChecks`, med én linje mere, og en organisations StackSet lægger den i hver kontos rolle:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Med en **Adgangsnøgle** lægges politikken på en gruppe med samme navn, `OneUptimeSecurityCaseChecks`, som brugeren bliver medlem af:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

En sag læser kun en ændring gennem en forbindelse, der når den konto, ændringen blev lavet i, og spørger ikke IAM om noget gennem en forbindelse, hvis **Sikkerhedssagstjek** står på **Fra**: den nævner de ændringer, så du kan bekræfte dem, og siger, at du skal slå indstillingen til. **Fra** tilføjer intet, så det lader det, en tidligere kommando gav adgang til, blive på plads, indtil du sletter det, med `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. En kommando, der blev kørt, før indstillingen læste roller, giver kun adgang til at læse en bruger, og en, der blev kørt, før den læste inline-politikkers dokumenter, giver ikke adgang til at læse noget dokument: kør forbindelsens kommando igen, og indtil du gør det, nævner en sag de ændringer, så du kan bekræfte dem, og siger, at du skal køre den.

## Hvad OneUptime læser

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Ressourcer | Hver ressource af de typer, OneUptime kender, i hver region, du bruger, fra Cloud Control | Hver ressource i abonnementerne, fra Resource Graph | Hver ressource i projekterne, fra Cloud Asset Inventory |
| Metrikker | De vigtigste metrikker for hver tjeneste, såsom en instans' CPU, netværk og statustjek | Op til 20 vigtige metrikker pr. ressource | De vigtigste metrikker for hver ressourcetype |
| Ændringer | CloudTrails administrationshændelser | Aktivitetsloggens administrative hændelser | Auditloggen Admin Activity |
| Sundhedshændelser | AWS Health | Service Health og Resource Health | Service Health |
| Omkostninger | Hver dags, faktureret, amortiseret og netto, efter tjeneste og region, og efter ressource med Omkostninger pr. ressource slået til, fra Cost Explorer | Hver dags, faktisk og amortiseret, efter ressource og tjeneste, fra Cost Management | Hver dags, med og uden dens kreditter, efter tjeneste, region og ressource, fra din faktureringseksport til BigQuery |
| Måder at bruge mindre på | Cost Optimization Hub | Azure Advisor | Recommender |
| Forpligtelser | Savings Plans og Reserved Instances: hvad de dækker, og hvor meget af dem der bruges, fra Cost Explorer, og hver enkelt med sit udløb, fra Cost Explorer og Savings Plans API | Besparelsesplaner og reservationer: hvad de dækker, fra Cost Management, og hver enkelt med sit udløb, med Reservations Reader og Savings plan Reader | Rabatter for forpligtet brug: hvad de dækker, fra din faktureringseksport til BigQuery, og hver Compute Engine-forpligtelse med sit udløb, fra Cloud Asset Inventory |
| Læses hvert | 10. minut | 5. minut | 5. minut |
| En slettet ressource | Arkiveres, når en fuld liste ikke længere har den | Arkiveres, når en fuld liste ikke længere har den | Arkiveres, når en fuld liste ikke længere har den |

Hver læsning fortsætter, hvor den forrige stoppede, så hvert datapunkt og hver ændring skrives én gang. Med **Cloud-auditlogs** slået til i Sikkerhedshændelser gemmer de samme læsninger også kontienes auditlogs som [sikkerhedshændelser](/docs/telemetry/security-events#læs-auditlogs-fra-dine-cloudkonti). En ny forbindelses første læsning starter inden for et minut og går en time tilbage for metrikker og 2 timer tilbage for ændringer; efter en pause går en læsning højst 6 timer tilbage for de fleste metrikker og højst 24 timer tilbage for ændringer. En ressource, der kun rapporterer metrikker, og som ingen liste har, arkiveres efter 7 dage uden metrikker. Når OneUptime ikke kan læse en konto, fordi dens hemmelighed er udløbet, eller fordi en rolle er fjernet, bliver dens ressourcer stående som **Rapporterer ikke**: kun de dage, hvor kontoen læses, tæller. Når du sletter en forbindelse eller slår den fra, arkiveres dens ressourcer 7 dage senere. Omkostninger læses to gange om dagen, og måderne at bruge mindre på og forpligtelserne én gang om dagen.

De kald, OneUptime foretager, faktureres til din cloudkonto til din clouds priser. At vise ressourcer, læse ændringer og sundhedshændelser, læse måderne at bruge mindre på og læse Azures omkostninger koster intet; at læse metrikker gør, og det samme gør det at læse AWS' og Google Clouds omkostninger. Testen anslår prisen for det, den finder, og at læse sjældnere koster mindre: Skift **Interval for læsning af metrikker** under **Flere felter**.

| Cloud | Pris |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 pr. 1.000 metrikker, og hver vigtig metrik for en ressource er én metrik pr. læsning |
| AWS-omkostninger | Cost Explorer: $0.01 pr. forespørgsel. En læsning af omkostningerne laver to eller nogle få flere, forpligtelserne ti til seksten om dagen og Omkostninger pr. ressource nogle få mere om dagen |
| Azure | De første 1.000.000 metriklæsninger om måneden for hvert abonnement er gratis, derefter $0.01 pr. 1.000 |
| Google Cloud | De første 1.000.000 læste tidsserier om måneden er gratis, derefter $0.50 pr. million |
| Google Cloud-omkostninger | BigQuery fakturerer forespørgslen på din faktureringseksport: den første 1 TiB om måneden er gratis, derefter $6.25 pr. TiB |

Et Service Bus- eller Event Hubs-navneområdes vigtigste metrikker læses for hver af dets køer, emner og event hubs, opdelt efter dimensionen `EntityName`, i det samme ene kald pr. navneområde og læsning: med en læsning hvert 5. minut koster et navneområde med 50 køer 12 kald i timen, lige så meget som et navneområde med én kø. En læsning tager op til 1.000 af dem pr. navneområde og siger det, når der er flere. Metrikkerne for hver af dem vises på dens side under [Køer](/docs/telemetry/queues#azure-service-bus), tildelt sådan som collectorens `azure_monitor`-receiver tildeler dem, og hvor den receiver også læser en metrik for en kø, beholdes dens værdier, og forbindelsens udelades, så intet tælles to gange.

En Container Apps `Requests` læses én gang pr. statuskodekategori, så dens side kan skelne dens 5xx-svar, i et kald for sig, som et abonnements og en regions Container Apps deler: med en læsning hvert 5. minut koster op til 50 Container Apps 12 kald mere i timen, lige så meget som én.

Azure Monitors metrikker læses, som Microsoft anbefaler for en, der læser mange ressourcer. Ressourcerne i et abonnement, en region og en type, der læses med de samme metrikker, deler `metrics:getBatch`-kald med op til 50, hvert kald beder kun om aggregeringer, som hver af dets metrikker leveres med, og højst 4 kald kører ad gangen i en region i et abonnement, færre mens Azure siger, at den har travlt. Et kald, som Azure begrænser, sendes igen efter en ventetid, eller så længe Azure beder om, og en metrik, som Azure havde for travlt til, efterspørges igen i den samme læsning og ved den næste. En metrik, som Azure siger, at den ikke leverer for en ressource, efterspørges ikke igen i et døgn. En ressource, som Azure Monitor ikke kan slå op, efterspørges heller ikke igen i et døgn, og en læsning nævner alle sådanne ressourcer i én advarsel, mens de andre ressourcer i dens batch stadig læses, én ad gangen, hvis Azure afviste batchen. Azure Monitor har ingen metrikker for et privat slutpunkts egen netværksgrænseflade, så de efterspørges aldrig for den. Læsning i batches kræver rollen **Monitoring Reader** på selve abonnementet, som opsætningskommandoen tildeler: hvor appen kun har den på nogle ressourcer, læses de én ad gangen, og læsningen siger det. Over en ressources metrikker siger dens side, hvornår de sidst blev læst, og **Vis hvorfor** viser dem, der ikke kunne læses, med Azures svar.

Nogle få nøglemetrikker, som Azure Monitor højst opbevarer pr. fem minutter, såsom en App Service-apps sundhedstjek og en Azure Cosmos DB-kontos lager, læses i et kald for sig hvert 15. minut, 3 punkter pr. kald: læst hvert 5. minut koster sådan en ressource 4 kald mere i timen, og en ressource uden dem intet mere. Hver af dems række på ressourcens side siger, at den kommer hvert 5. minut; giv en monitor af en af dem et vindue på 30 minutter eller mere. Mellem deres kald beholder en ressource deres seneste værdier, indtil de er 40 minutter gamle, så de ikke kommer og går på dens side og i dens tilstand, og hver af dems felt siger, hvor gammel værdien er. En App Service-app med sundhedstjek bedømmes efter det: **Forringet**, så snart en instans fejler det, og **Usund**, så snart færre end halvdelen af dens instanser består det. Siden for en Azure Cosmos DB-konto starter med dens datastørrelse, dens indeksstørrelse og dens dokumenter. Nogle få nøglemetrikker opbevarer Azure Monitor pr. time, såsom den brugte kapacitet for en Azure Storage-konto: de læses én gang i timen, når de er 2 timer gamle, og beholdes, indtil de er 4 timer gamle. En App Service-apps brug af filsystemet, som Azure Monitor gemmer i perioder på seks timer, kommer hver 6. time, 12 til 18 timer efter den periode, den måler, og beholdes, indtil den er 19 timer gammel.

En Compute Engine-VM's hukommelses- og diskforbrug er ikke Google Clouds egne metrikker: [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) rapporterer dem inde fra VM'en. OneUptime læser dem fra hver VM, der kører den, og vurderer, hvor fyldt dens hukommelse og dens mest fyldte disk er; siden for en VM uden den siger, at den skal have agenten, og linker til Googles vejledning i at installere den. Et projekt, hvor ingen VM kører den, spørges én gang i timen, ikke ved hver læsning. En VM, der rapporterer dem, tilbydes tre anbefalede monitorer mere, hver over 15 minutter: dens hukommelse på 95 % eller mere og en af dens diske på 90 % eller mere og på 95 % eller mere. Hver af dems hændelse giver kommandoen `gcloud compute ssh`, der viser, hvad der fylder VM'en, til at køre i Google Cloud Shell. En VM uden agenten tilbydes ingen af de tre.

En ressources fane **Metrikker** viser under **Flere metrikker** de andre metrikker, dens cloud udgiver for den, når du vælger **Hent metrikker**, hvilket intet koster. Med **Tilføj** læses en af dem sammen med ressourcens vigtigste metrikker fra næste læsning, for den ressource eller for hver ressource af dens type, som forbindelsen læser, så du kan vise den i diagrammer og advare på den som en vigtig metrik; dialogen siger først, hvad det lægger oven i regningen. En metrik med dimensioner kan også tilføjes opdelt efter en af dem, f.eks. `ApiName` i Azure eller `AvailabilityZone` for en load balancer i AWS, som en serie for hver værdi, op til 10 for hver ressource. På Google Cloud, som fakturerer hver tidsserie, en læsning returnerer, beder OneUptime kun om de 10 travleste værdier for hver ressource og tjekker hver time, hvilke det er. En VM, der begynder at rapportere sådan en metrik, når Ops Agent kører på den, læses fra sin næste læsning. For en metrik, hvis værdier Google Cloud ikke kan rangordne, findes de travleste hver time blandt alle værdier, som Google Cloud fakturerer: Dialogen siger det, før den tilføjes, og tæller dem med i prisen. **Fjern** nævner først de monitorer, dashboard-widgets, SLO'er og optagelsesregler, der læser metrikken, hver som et link, da de ikke får nye data, når den er fjernet. For en metrik, der er tilføjet for hver ressource af dens type, kan **Fjern** i stedet beholde den kun for de ressourcer, de læser, så resten ikke længere koster noget. Der læses højst 10 tilføjede metrikker for en ressource og 50 for en forbindelse, og Projektejere og Projektadministratorer kan tilføje og fjerne dem. Hver sektion af en ressources metrikker tæller også de vigtigste metrikker, ressourcen ikke rapporterede i det viste tidsinterval: Klik på tallet for at se, siden hvornår de mangler, hvad den sandsynlige årsag er, f.eks. en metrik, som kun en replika rapporterer, eller en læsning, som clouden afviste, og hvad der løser det.

To nøglemetrikker, som deres skyer udfaser, læses ikke længere: en Azure Cosmos DB-kontos `ServerSideLatency`, som `ServerSideLatencyDirect` og `ServerSideLatencyGateway` erstatter, og et Pub/Sub-emnes `pubsub.googleapis.com/topic/send_message_operation_count`, som `pubsub.googleapis.com/topic/message_sizes_count` erstatter. En Metrics-monitor, der læste en af dem, læser nu det, der erstatter den, og **Seneste aktivitet** på dens **Oversigt** siger, hvad der er ændret: en Cosmos DB-monitor læser den latens, dens konto rapporterer, direkte eller via gateway, med de samme tærskler, og en Pub/Sub-monitor læser de udgivne beskeder pr. minut, hvor den læste udgivelsesoperationer pr. sekund, så hver tærskel, der sammenlignes med den, er 60 gange, hvad den var. Gennemgå kriterierne for en flyttet monitor. Et dashboards diagrammer og et SLO's metrik flyttes på samme måde. En monitor, der ikke kunne flyttes, såsom en Pub/Sub-monitor, der læser udgivelser efter deres svarkode, får stadig sin metrik læst, og dens **Oversigt** siger, hvad den skal læse i stedet; en monitor for en Cosmos DB-konto, der ikke havde rapporteret nogen af de to latenstider, flyttes inden for en time, efter at kontoen rapporterer en.

## Det, du ser i OneUptime

- **En kontos side.** Under **Cloud → Konti** tæller en kontos oversigt dens ressourcer efter type og region og siger, hvornår en forbindelse sidst læste den. Dens **Ressourcer** viser dem, dens **Ændringer** viser, hvad der er ændret i den, nyeste først, og dens **Topologi** tegner dens regioner, netværkene i dem og hvad der kører i hvert, med de åbne hændelser og advarsler på de ressourcer, de er tilknyttet. På **Ændringer** står der **OneUptime AI** ved en ændring, som OneUptime AI har foretaget, med den hændelse eller advarsel, den rettede (medmindre den er privat), hvem der godkendte den, eller at den kørte af sig selv, og et link til dens post på kontoens side **AI-aktivitet**. Dens **Feed** registrerer, hvordan kontoen kom til OneUptime, hvornår dens Cloud-AI-agent oprettede forbindelse eller blev nulstillet, og hvem der ændrede, hvad OneUptime AI må gøre i den. Visningen **Forbindelser** tegner, hvad hver ressource er forbundet med, omkring den: først kontoens mest forbundne ressourcer, derefter den ressource, du vælger, din søgning eller det, der kræver opmærksomhed, og et klik flytter en ressource til midten. **Åbn i Topologi** på kortet **Forbundne ressourcer** for en ressource åbner den der.
- **En ressources ændringer.** En ændring gemmes som en ændringshændelse, der er knyttet til den ressource, den ændrede, og til dens konto, og tegnes som en markør i ressourcens metrikdiagrammer sammen med dens hændelser og advarsler. Diagrammer, der ikke er filtreret til nogen ressource, udelader en cloudkontos aktivitetslog, så en travl konto ikke fortrænger dine udrulninger; udbyderens sundhedshændelser bliver på dem.
- **Hændelser og advarsler.** Tilknyt en cloud-ressource til en monitor, en hændelse eller en advarsel under dens tilknyttede ressourcer, og dens hændelser og advarsler vises på ressourcens side. En monitor af et websted, en API, SSL, ping eller en port, hvis vært fører til et endepunkt for en ressource, direkte eller gennem dens DNS, viser ressourcen under **Foreslåede cloud-ressourcer** på sit kort **Tilknyttede ressourcer**: Vælg **Tilknyt ressource** for at tilknytte den.
- **En ressources tilstand.** Hver læsning gemmer den nyeste værdi af en ressources vigtigste metrikker og vurderer dem: En ressource viser **Sund**, **Forringet** eller **Usund**, med årsagen, f.eks. statustjek, der fejler, eller lager, der næsten er fuldt, og **Rapporterer ikke**, når dens metrikker stopper. **Cloud → Oversigt** og en kontos oversigt viser, hvad der kræver opmærksomhed, det mest presserende først. En ressources side starter med de tal, dens slags læses efter, som en virtuel maskines CPU, hukommelse, netværk og diske, og et tal, som den seneste læsning ikke bragte, viser **Ikke rapporteret**. En læsning gemmer en ressources tilstand, så snart den ændrer sig, og tallene på dens side, når et af dem halveres eller fordobles, eller når de er 20 minutter gamle.
- **Anbefalede monitorer.** En kontos **Anbefalinger** viser de monitorer, OneUptime anbefaler til dens ressourcer, efter ressourcetype, med de ressourcer, hver er til, og hvor mange der allerede har den: Tilføj en til en ressource, eller til alle ressourcer af dens type på én gang, og sidemenuen tæller dem, der stadig skal sættes op. En ressources fane **Anbefalinger** tilbyder dens egne. Hver monitor læser de vigtigste metrikker, forbindelsen læser, hvert 5. minut, over de seneste 30 minutter på AWS og de seneste 15 på Azure og Google Cloud, og er knyttet til sin ressource. En forbindelse, der læses sjældnere, giver hver monitor et længere vindue, langt nok til at bedømme hver værdi, en læsning bringer: læst hver time, de seneste 2 timer. En monitor, der blev oprettet, før intervallet ændrede sig, beholder sit vindue. Et antal, såsom fejl eller begrænsede anmodninger, lægges sammen over det vindue, så en konto, der [streamer sine metrikker](/docs/telemetry/cloud-streaming), og en, der læses, advarer ens, den streamede tidligere. De dage, et certifikat har tilbage, som ACM udgiver to gange om dagen, læses én gang i timen: dets monitor læser de seneste 2 dage og advarer, så snart certifikatet har 30 dage eller færre tilbage, eller når ACM holder op med at udgive dem, fordi det er udløbet. En RDS-instans' forbindelser måles mod 90 % af forbindelsesgrænsen for dens klasse og motor. Mens en [vedligeholdelseshændelse](/docs/scheduled-maintenance/creating-events) indeholder en ressource, åbner dens monitorer ingen hændelse eller advarsel. En App Service-app med sundhedstjek får tilbudt to mere, over de seneste 30 minutter, da Azure Monitor opbevarer dens metrik pr. fem minutter: én for en instans, der fejler det, og én for, at færre end halvdelen af dens instanser består det; hver hændelse giver kommandoen til Azure Cloud Shell, der navngiver den instans, der fejler.
- **Hvad kontiene koster.** **Cloud → Forbrug → Omkostninger** tegner hver dags forbrug, og hvor det går hen, **Cloud → Forbrug → Besparelser** viser måderne at bruge mindre på, **Cloud → Forbrug → Budgetter** giver dig besked, før en måned, et kvartal eller et år koster mere, end det bør, og **Cloud → Forbrug → Prognose** siger, hvad de kommende måneder er på vej til at koste: [Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs).

## Besparelseshandlinger

Den samme forbindelse kan lade OneUptime gennemføre de besparelser, den finder: dem, en ejer godkender, dem, en AI-regel for besparelser gennemfører, og stop fra en tidsplan uden for arbejdstid ([Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs#gennemfør-besparelser)). Under **Flere felter** står **Besparelseshandlinger** på **Fra**, indtil du vælger andet, og den kommando, formularen viser, ændres tilsvarende:

| Besparelseshandlinger | Hvad OneUptime må ændre | Hvad kommandoen tilføjer |
| --- | --- | --- |
| **Fra** | Intet: Forbindelsen læser kun. | Intet |
| **Stop, start og ryd op** | Stoppe og starte instanser og databaser, skifte et gp2-volumen til gp3, slette en ikke-tilknyttet disk efter et sidste øjebliksbillede og genskabe den fra det, slette et gammelt øjebliksbillede eller et ubrugt image og frigive en ubrugt adresse | AWS: den indlejrede politik `OneUptimeSavingsActions` på rollen eller brugeren. Azure: den brugerdefinerede rolle **OneUptime Savings Actions** på hvert abonnement. Google Cloud: den brugerdefinerede rolle `oneuptimeSavingsActions` på hvert projekt, og Compute Engine API slået til |
| **Stop, start, ryd op og ændr størrelse** | Alt ovenstående, og ændre en instans' eller databases størrelse til den anbefalede, hvilket genstarter den | Det samme, med størrelsesændring |

Politikken og rollerne tillader disse handlinger og intet andet:

| Cloud | Stop, start og ryd op | Ændr størrelse |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

På AWS er `ec2:CreateTags` kun tilladt, mens et øjebliksbillede eller et volumen oprettes, for at markere, hvad OneUptime oprettede til hvilken ændring. Intet ændres af sig selv: Hver ændring venter på en ejers godkendelse, en AI-regel for besparelser eller en tidsplan. For at tage adgangen tilbage sætter du **Besparelseshandlinger** til **Fra** og sletter politikken eller rollen; en ændring, der bedes om derefter, mislykkes, siger hvorfor og ændrer intet.

## Lad AI rette problemer

OneUptime AI læser alle forbundne konti, mens den undersøger, med den skrivebeskyttede adgang ovenfor. Hvis den også skal rette problemer, for eksempel genstarte en tjeneste, skalere den ud eller rulle den tilbage, så åbn kontoen under **Cloud → Konti**, og vælg **Lad AI rette problemer** på kortet **AI-agent** i dens **Oversigt**.

Dialogen stiller ét spørgsmål, **Hvor langt må AI gå?**: **Spørg mig først**, standarden, hvor OneUptime AI foreslår hver rettelse, og en person godkender den med ét klik, eller **Ret sikre problemer på egen hånd**, hvor sikre ændringer kører automatisk, og mere risikable stadig venter på godkendelse. Alt andet har en sikker standard under **Flere felter**. Derefter viser den én kommando, skrevet til denne konto: kør den i AWS CloudShell, Azure Cloud Shell eller Google Cloud Shell, logget ind som en, der må oprette roller i kontoen. Kommandoen opretter en rolle, der kun må foretage de ændringer, der er slået til, og starter Cloud-AI-agenten med den i din konto. Agenten opretter selv forbindelse inden for få minutter, og dialogen siger det: der er intet at indsætte tilbage.

Kommandoen indeholder en nøgle, der kun er lavet til denne kontos agent, og som virker i en dag, indtil agenten forbinder med den: Åbn dialogen igen for at få en ny. Kun den, der må nulstille agenten og redigere kontoen, får en.

På en AWS-konto, som en forbindelse, der læser en AWS Organization, har fundet, spørger dialogen også **Hvilke konti?**: valget **Alle konti i organisationen** sætter en agent op i hver af dens konti med én kommando i administrationskontoens AWS CloudShell, hver agent med sin egen nøgle og den samme rolle med mindst mulige rettigheder, og viser, hvilke agenter der har forbundet.

Agenten kører hele måneden i din konto, faktureret af din cloud til dens listepriser. I Google Cloud kører den på sin egen lille VM i et netværk, der ikke lukker noget ind; til et projekt, hvis organisation ikke giver nogen VM en ekstern IP-adresse, skal du vælge **Cloud Run** under **Hvor agenten kører** i **Flere felter**:

| Cloud | Hvad der kører | Cirka |
| --- | --- | --- |
| AWS | Én ECS Fargate-opgave på 0.25 vCPU og 0.5 GB og dens offentlige IPv4-adresse til priserne i `us-east-1` | $13 om måneden |
| Azure | Én Container Apps-replika på 0.25 vCPU og 0.5 GiB efter abonnementets månedlige gratis tildeling på 180.000 vCPU-sekunder og 360.000 GiB-sekunder | $14 om måneden |
| Google Cloud | Én `e2-micro`-VM i Compute Engine med dens standardstartdisk på 10 GB og dens eksterne IPv4-adresse til priserne i `us-central1`. Google Clouds gratis niveau dækker én `e2-micro`-VM om måneden i `us-central1`, `us-west1` og `us-east1` | $10 om måneden |
| Google Cloud, på Cloud Run | Én Cloud Run-instans på 1 vCPU og 0.5 GiB med CPU altid allokeret, som optager en hel vCPU, efter det månedlige gratis niveau på 240.000 vCPU-sekunder og 450.000 GiB-sekunder | $45 om måneden |

Hvad agenten må ændre, hvordan hver ændring placeres i et niveau og fortrydes, og hvordan du læser dens logs: [AI-agenter til infrastruktur](/docs/ai/infrastructure-ai-agents#i-en-cloudkonto).

## Fejlfinding

:::details Testen siger, at nøglen eller hemmeligheden ikke blev accepteret
Kopiér alt, hvad kommandoen udskrev, og indsæt det igen. En nøgle, der blev oprettet for et minut siden, kan være et minut om at virke. En udløbet Azure-hemmelighed afvises også: Kør kommandoen igen.
:::

:::details Testen logger ind, men kan ikke læse
Kør kommandoen igen: Den tildeler de roller, OneUptime har brug for. På AWS skal du køre den kommando, formularen viser for dette projekt: En rolle, der er lavet til et andet projekt, stoler på det projekts eksterne id, ikke på dette projekts.
:::

:::details Rollen lader OneUptime logge ind uden dit projekts eksterne id
Dens tillidspolitik kræver ikke dit projekts eksterne id med betingelsen `sts:ExternalId`, så ethvert projekt, der kender rollens ARN, kunne læse din konto gennem OneUptime, og OneUptime bruger ikke rollen. Føj den betingelse, som meddelelsen viser, til den del af tillidspolitikken, der stoler på OneUptime, eller kør kommandoen igen, og forbind den rolle, den udskriver. En test kontrollerer rollen igen med det samme, og så snart den bestås, bruger læsninger rollen med det samme; uden en test kontrollerer de den igen inden for en time.
:::

:::details Google Cloud lader ikke kommandoen oprette en nøgle
En organisationspolitik, `iam.disableServiceAccountKeyCreation`, kan forbyde nøgler til tjenestekonti. Bed din organisations administrator om en undtagelse for projektet, eller [send metrikkerne med din egen collector](/docs/telemetry/cloud-resources).
:::

:::details Der vises ingen ressourcer
Den første læsning viser hver ressource i kontoen, uanset om den rapporterer metrikker. Hvis en forbindelse ikke virker, siger **Vis fejl** under **Cloud → Forbind**, hvorfor dens seneste læsning mislykkedes.
:::

:::details Nogle af organisationens konti mangler
Én forbindelse læser op til 50 konti, abonnementer eller projekter, og hver læsning siger det, når der er flere. Forbind de andre med en forbindelse for sig.
:::

:::details En læsning har advarsler
En læsning, der virker, kan stadig udelade noget, fx en metrik, som din cloud ikke returnerede for nogle ressourcer, eller køerne i et navneområde ud over de første 1.000. Under **Cloud → Forbind** siger forbindelsens status så, hvor mange advarsler dens seneste læsning havde: vælg dem for at læse hver enkelt. En advarsel om, at Azure Monitor ikke kunne slå nogle ressourcer op, nævner dem med det, Azure svarede: Azure Monitor har ingen metrikker for dem, så de efterspørges først igen et døgn senere, mens de andre læses som sædvanligt.
:::

## Næste trin

:::cards
- [Cloudressourcer](/docs/telemetry/cloud-resources): Kør i stedet din egen OpenTelemetry Collector, eller stream CloudWatch-metrikker.
- [Udrulninger og ændringer](/docs/telemetry/change-events): Hver ændring, OneUptime registrerer, og hvordan OneUptime AI læser dem.
- [Metrikmonitor](/docs/monitor/metrics-monitor): Få besked ud fra en ressources metrikker.
:::

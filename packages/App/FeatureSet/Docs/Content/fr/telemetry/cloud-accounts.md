# Connecter un compte cloud

Connectez un compte AWS, un abonnement Azure ou un projet Google Cloud depuis le tableau de bord, et OneUptime liste chaque ressource qu'il contient, lit leurs métriques clés et dit comment se porte chacune, enregistre ce qui y a changé et ce que votre fournisseur cloud dit de leur santé, et lit ce que coûte le compte et comment il pourrait coûter moins. Vous exécutez une commande dans le terminal du navigateur de votre cloud et collez ce qu'elle affiche : aucun collecteur à faire tourner, rien à installer.

:::cards
- [Amazon Web Services](#amazon-web-services): Un rôle IAM auquel OneUptime se connecte, ou une clé d'accès.
- [Microsoft Azure](#microsoft-azure): Une application avec les rôles Monitoring Reader et Cost Management Reader.
- [Google Cloud](#google-cloud): Un compte de service avec six rôles en lecture seule.
- [Ce que lit OneUptime](#ce-que-lit-oneuptime): Ressources, métriques, modifications, événements de santé et coûts, à quelle fréquence, et ce que coûte leur lecture.
- [Coûts et économies du cloud](/docs/telemetry/cloud-costs): Ce que coûte chaque compte, les moyens de dépenser moins et des budgets qui alertent.
- [Diffuser les métriques et journaux CloudWatch](/docs/telemetry/cloud-streaming): Chaque métrique en quelques minutes, et CloudWatch Logs, via Amazon Data Firehose.
- [Diffuser les métriques et journaux Azure Monitor](/docs/telemetry/cloud-streaming-azure): Les métriques clés en quelques minutes, et les journaux de ressources, lus dans des hubs d'événements de votre abonnement.
- [Diffuser les journaux Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Chaque journal dès son écriture, envoyé via Pub/Sub.
- [Sécurité des données](#sécurité-des-données): Ce que la connexion permet à Sécurité des données de lire, et ce que chaque niveau ajoute à la commande.
- [Actions d'économie](#actions-déconomie): L'accès étroit qui permet à OneUptime de réaliser les économies que vous approuvez.
- [Laisser l'IA corriger les problèmes](#laisser-lia-corriger-les-problèmes): Une commande de plus, et OneUptime AI peut corriger ce qu'il trouve.
:::

## Fonctionnement

```mermaid title="De votre cloud aux ressources cloud"
flowchart TB
    cmd["Une commande dans<br/>le terminal du cloud"] --> access["Accès en lecture seule"]
    access --> ou["OneUptime le lit<br/>à intervalles réguliers"]
    ou --> res["Ressources cloud"]
    ou --> met["Métriques"]
    ou --> chg["Modifications et<br/>événements de santé"]
```

- **L'accès ne peut que lire.** La commande crée un accès qui lit vos ressources et leur configuration, leurs métriques, ce qui a changé, les événements de santé de votre fournisseur et ce que coûte le compte, et rien d'autre : les actions listées ci-dessous sur AWS, les rôles **Monitoring Reader** et **Cost Management Reader** sur Azure, avec **Reservations Reader** et **Savings plan Reader** quand un administrateur général les accorde, et six rôles de lecteur sur Google Cloud. OneUptime ne lit jamais de données ni de secrets avec lui, sauf des lignes de journal si vous laissez l'IA lire les journaux d'un compte, et des échantillons de contenu si vous les activez pour [Sécurité des données](#sécurité-des-données). Supprimez-le pour couper l'accès de OneUptime.
- **OneUptime lit selon un calendrier.** Toutes les 5 minutes pour Azure et Google Cloud, et toutes les 10 minutes pour AWS, sauf si vous choisissez un autre intervalle à la connexion. Chaque lecture enregistre aussi ce qui a changé depuis la précédente, et toutes les 30 minutes une lecture liste à nouveau chaque ressource.
- **Les journaux demandent une étape de plus.** Aucun cloud ne laisse lire ses journaux comme ses métriques : ils arrivent par un flux que vous configurez dans le cloud, et que votre cloud facture. Une fois un compte connecté, OneUptime indique ce qu'il collecte et propose **Configurer les journaux**, et dans **Cloud → Connecter**, la ligne **Journaux** de chaque connexion indique si ses journaux arrivent, avec **Configurer les journaux** à côté tant qu'ils n'arrivent pas.
- **Chaque ressource a sa propre page.** Les ressources apparaissent dans **Cloud → Toutes les ressources** avec leur santé, leurs métriques clés, leurs propriétaires et leurs libellés. La page d'une ressource listée montre aussi ses **Ressources connectées** (ce dans quoi elle s'exécute, ce qui lui envoie du trafic), ses points de terminaison, étiquettes et paramètres, ainsi que ses **Incidents**, **Alertes** et **Modifications**. Recherchez dans la liste une adresse IP ou un nom d'hôte, même en partie, pour voir quelle ressource y répond.
- **Chaque compte a sa propre page.** Les comptes apparaissent dans **Cloud → Comptes** avec leurs ressources par type et par région, leurs **Coûts**, leurs **Modifications** et une **Topologie** qui montre comment leurs ressources s'articulent.
- **Cloud s'ouvre sur sa vue d'ensemble.** **Cloud → Vue d'ensemble** liste les ressources qui demandent votre attention et pourquoi, ce que coûtent les comptes ce mois-ci et ce que vos clouds disent pouvoir économiser. [Coûts et économies du cloud](/docs/telemetry/cloud-costs) explique comment les coûts, les économies et les budgets sont lus. Quand vos comptes exécutent des applications sur des plateformes d'applications managées, la carte **Plateformes d'applications** compte leurs environnements et leurs applications, et chaque nombre ouvre cette liste dans Plateformes d'applications, déjà filtrée sur ces comptes.
- **OneUptime AI lit ce qui a changé.** Une investigation d'un incident ou d'une alerte liés à une ressource cloud lit d'abord les modifications de cette ressource, et relit le journal d'activité du compte à son démarrage.

## Avant de commencer

- **Un Propriétaire du projet, un Administrateur du projet ou un Administrateur du cloud.** Eux seuls peuvent connecter, tester et modifier des comptes cloud.
- **Le terminal de votre cloud** (AWS CloudShell, Azure Cloud Shell ou Google Cloud Shell), connecté en tant que personne autorisée à créer un rôle ou un utilisateur IAM, une inscription d'application ou un compte de service.

## Amazon Web Services

:::steps
### Ouvrir le formulaire AWS

Allez dans **Cloud → Connecter** et choisissez **Amazon Web Services**.

### Exécuter la commande dans AWS CloudShell

Choisissez comment OneUptime se connecte. Un **Rôle IAM** est la méthode recommandée : rien de secret n'est stocké, et vous pouvez supprimer le rôle à tout moment. Le formulaire affiche la commande écrite pour votre projet : elle crée un rôle qui fait confiance au compte AWS de OneUptime avec l'ID externe de votre projet, et affiche l'ARN du rôle.

Sous **Ce qu'il faut lire**, choisissez ce compte, ou chaque compte de votre AWS Organization. Exécutez la commande de l'organisation dans son compte de gestion : elle ajoute un StackSet qui place le même rôle dans chaque compte, maintenant et à mesure que des comptes s'ajoutent, et permet au rôle du compte de gestion de lister les comptes. Une connexion lit jusqu'à 50 comptes.

Utilisez une **Clé d'accès** lorsqu'un rôle n'est pas possible : elle ne lit que son propre compte. Cette commande crée un utilisateur avec les mêmes autorisations et affiche sa clé :

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Coller ce que la commande AWS a affiché

Collez tout ce que la commande a affiché dans **Ce que la commande a affiché**. OneUptime en extrait l'ARN du rôle, ou l'ID de la clé d'accès et son secret.

### Tester et connecter AWS

OneUptime teste la connexion dès que cette étape s'ouvre : il se connecte, compte les ressources trouvées et indique ce que coûte leur lecture. Sélectionnez **Connecter** pour enregistrer.
:::

Le rôle et l'utilisateur peuvent faire ceci, et rien d'autre :

| Ce à quoi OneUptime les utilise | Actions |
| --- | --- |
| Trouver les ressources qui signalent des métriques, et lire leurs métriques | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Nommer chaque ressource et lire ses étiquettes | `tag:GetResources`, `iam:ListAccountAliases` |
| Lister chaque ressource et sa configuration, via Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Lire ce qui a changé : les événements de gestion du compte | `cloudtrail:LookupEvents` |
| Lire les propres événements de santé d'AWS pour le compte | `health:DescribeEvent*` |
| Lire ce que coûte le compte, depuis Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Lire les moyens de dépenser moins, depuis Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Lire l'état actuel et les événements récents d'une ressource pendant une investigation | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Lire les quotas du compte pendant une investigation | `servicequotas:ListServiceQuotas` |
| Lire des lignes de journal, uniquement si vous laissez l'IA lire les journaux d'un compte | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Lister les comptes de l'organisation, depuis son compte de gestion | `organizations:ListAccounts` |

`apigateway:GET` n'est autorisé que sur les définitions des API elles-mêmes, jamais sur leurs clés, et seul le rôle du compte de gestion peut lister les comptes de l'organisation. Les lectures de Cost Explorer sont autorisées en trois familles d'actions `Get`, sur les coûts, les Savings Plans et les réservations, qui ne changent rien : ni le rôle ni l'utilisateur ne peut acheter, renouveler ou restituer un engagement. AWS Health ne répond qu'aux comptes dotés d'un plan de support Business, Enterprise On-Ramp ou Enterprise : sans lui, OneUptime redemande un jour plus tard.

Dans chaque région, OneUptime liste les instances et volumes EC2, les VPC, les sous-réseaux et les groupes de sécurité, les passerelles NAT, les groupes Auto Scaling, les équilibreurs de charge (Application, Network, Gateway et Classic), les clusters EKS, les clusters et services ECS, les fonctions Lambda, les bases de données RDS, ElastiCache, les files SQS, les sujets SNS, les tables DynamoDB, les flux Kinesis, les machines à états Step Functions, les API d'API Gateway, les systèmes de fichiers EFS, les domaines OpenSearch, les services App Runner, les environnements Elastic Beanstalk, les ACL web WAF, les pare-feu Network Firewall, les groupes d'utilisateurs Cognito, les API GraphQL AppSync et les points de terminaison SageMaker, avec leurs balises, les distributions CloudFront et leurs ACL web une seule fois, dans us-east-1, et les accélérateurs Global Accelerator une seule fois, dans us-west-2. Il enregistre aussi comment ils sont reliés : le sous-réseau et le VPC dans lesquels chaque ressource s'exécute et les groupes de sécurité qui la protègent, ce vers quoi chaque équilibreur de charge envoie le trafic, et le réseau et les instances de nœud de chaque cluster EKS. Un rôle créé avant que OneUptime ne liste un type est toujours lu sans lui, et sans avertissement : exécutez de nouveau la commande pour lister aussi ce type, comme les sous-réseaux, les groupes de sécurité et les clusters EKS, ou les ACL web, les pare-feu, les accélérateurs, les groupes d'utilisateurs, les API GraphQL et les points de terminaison, qui sont alors listés avant même de signaler une métrique.

OneUptime ne se connecte à un rôle que si sa politique d'approbation exige l'ID externe de votre projet, avec la condition `sts:ExternalId` que la commande écrit. Avant de lire quoi que ce soit par un rôle, puis à nouveau chaque jour, OneUptime s'y connecte une fois avec un ID externe qu'aucun projet n'a : le refus d'AWS est la réussite du contrôle, si bien que le CloudTrail du rôle affiche un `AccessDenied` de OneUptime environ une fois par jour, quel que soit le nombre de serveurs OneUptime qui le lisent. Un rôle qui laisse passer cette connexion laisserait tout projet qui connaît son ARN lire votre compte par OneUptime : OneUptime le refuse donc, ne lit rien par lui et indique quelle condition ajouter.

> [!NOTE]
> Sur un OneUptime auto-hébergé, la méthode **Rôle IAM** nécessite une identité AWS propre à OneUptime, autorisée à appeler `sts:AssumeRole` : le rôle IAM sous lequel tourne le serveur (le rôle de ses pods sur Amazon EKS, défini dans `serviceAccount.annotations` du chart Helm, son rôle de tâche sur Amazon ECS ou son profil d'instance sur Amazon EC2), ou la clé d'un utilisateur IAM dans `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` et `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, utilisée dès qu'elle est définie. Sans l'un ni l'autre, le formulaire propose une **Clé d'accès**.

## Microsoft Azure

:::steps
### Ouvrir le formulaire Azure

Allez dans **Cloud → Connecter** et choisissez **Microsoft Azure**.

### Exécuter la commande dans Azure Cloud Shell

La commande crée une application avec les rôles **Monitoring Reader** et **Cost Management Reader** sur votre abonnement actuel, essaie de lui donner **Reservations Reader** et **Savings plan Reader** sur le locataire, pour lister ses réservations et ses plans d'économies, ce que seul un administrateur général disposant d'un accès élevé peut accorder (pour tout autre, elle indique qu'ils n'ont pas été accordés et continue), et affiche les détails de l'application avec la date d'expiration de son secret :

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

Sous **Ce qu'il faut lire**, choisissez plutôt chaque abonnement du locataire, et le rôle est attribué au groupe d'administration racine du locataire :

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

### Coller ce que la commande Azure a affiché

Collez tout ce que la commande a affiché dans **Ce que la commande a affiché**. OneUptime en extrait le `tenant`, l'`appId`, le `password` et sa date d'expiration.

### Tester et connecter Azure

OneUptime teste la connexion dès que cette étape s'ouvre. Sélectionnez **Connecter** pour enregistrer.
:::

Pour lire d'autres abonnements avec la même application, donnez-lui les deux rôles sur chacun d'eux :

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime lit chaque abonnement que l'application peut lire, jusqu'à 50, sauf si vous en listez certains dans **Abonnements**. Le secret de l'application cesse de fonctionner à sa date d'expiration : à partir de 30 jours avant, chaque lecture vous en avertit. Exécutez à nouveau la commande et collez ce qu'elle affiche pour lui en donner un nouveau. Un identifiant enregistré n'est jamais envoyé qu'à l'adresse pour laquelle il a été saisi : modifier le locataire ou son cloud le redemande.

Dans chaque abonnement, OneUptime liste les ressources de chaque type dont il lit les métriques, avec leurs balises, régions et groupes de ressources, ainsi que les sous-réseaux de chaque réseau virtuel et chaque groupe de sécurité réseau, avec ses règles. Il enregistre aussi comment ils sont reliés : le sous-réseau et le réseau virtuel dans lesquels s'exécute chaque machine virtuelle, interface réseau et groupe identique, et les groupes de sécurité réseau qui la protègent, sur ses interfaces et sur son sous-réseau, ce vers quoi chaque équilibreur de charge et chaque passerelle d'application envoie le trafic, et le réseau et les groupes identiques de nœuds de chaque cluster AKS. **Monitoring Reader** lit tout cela : il n'y a rien de plus à accorder.

## Google Cloud

:::steps
### Ouvrir le formulaire Google Cloud

Allez dans **Cloud → Connecter** et choisissez **Google Cloud**.

### Exécuter la commande dans Google Cloud Shell

Exécutez-la dans le projet à surveiller. Elle active les API que lit OneUptime, crée un compte de service avec les rôles **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** et **Compute Recommender Viewer**, et affiche sa clé :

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

Sous **Ce qu'il faut lire**, choisissez plutôt chaque projet de l'organisation, et les rôles sont attribués à l'organisation du projet :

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

### Coller la clé

Collez tout ce que la commande a affiché. OneUptime lit le projet propre à la clé, et stocke la clé chiffrée.

### Tester et connecter Google Cloud

OneUptime teste la connexion dès que cette étape s'ouvre. Sélectionnez **Connecter** pour enregistrer.
:::

Pour lire d'autres projets avec le même compte de service, donnez-lui ces rôles dans chacun d'eux et listez-les dans **Projets** :

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

La connexion d'une organisation lit jusqu'à 50 de ses projets, sauf si vous en listez certains dans **Projets**.

Dans chaque projet, OneUptime liste les instances Compute Engine, les réseaux VPC, les sous-réseaux et les règles de pare-feu, les équilibreurs de charge avec leurs règles de transfert et leurs services de backend, les buckets Cloud Storage, les clusters GKE, les instances Cloud SQL, Memorystore et Spanner, les services Cloud Run, Cloud Functions ainsi que les sujets et abonnements Pub/Sub, avec leurs libellés, régions et zones. Il enregistre aussi comment ils sont reliés : le sous-réseau et le réseau dans lesquels une instance s'exécute et les règles de pare-feu qui s'y appliquent, ce vers quoi chaque équilibreur de charge envoie le trafic, et le réseau et les VM de nœud de chaque cluster GKE. Un projet dont l'API Cloud Asset est désactivée est tout de même connecté, avec un avertissement qui donne la commande pour l'activer : `gcloud services enable cloudasset.googleapis.com`.

Google Cloud n'a aucune API pour les coûts d'un projet : OneUptime les lit dans l'export de votre compte de facturation vers BigQuery, dès que vous indiquez sa table dans **Table de l'export de facturation**. [Coûts et économies du cloud](/docs/telemetry/cloud-costs#google-cloud) montre comment.

## Sécurité des données

La même connexion peut permettre à [Sécurité des données](/docs/data-security/index) de lire les magasins de données du compte : ses buckets, ses bases de données et ses entrepôts. Sous **Plus de champs**, **Sécurité des données** est **Désactivé** jusqu'à ce que vous choisissiez autrement, et la commande qu'affiche le formulaire change en conséquence :

| Sécurité des données | Ce que Sécurité des données peut lire | Ce qu'ajoute la commande |
| --- | --- | --- |
| **Désactivé** | Aucun des magasins de données du compte | Rien |
| **Configuration uniquement** | Qui peut accéder à chaque magasin de données, et comment il est chiffré, sauvegardé et journalisé. Jamais de données. | Sur AWS, une deuxième stratégie en ligne, `OneUptimeDataSecurity`, faite d'actions de lecture. Sur Azure et Google Cloud, rien : **Monitoring Reader** et **Cloud Asset Viewer** la lisent déjà. |
| **Configuration et échantillons de contenu** | Cela, plus des échantillons d'objets et de lignes, pour y trouver des données sensibles | Sur AWS, la même stratégie avec `s3:ListBucket`, `s3:GetObject` et `kms:Decrypt` via S3 uniquement. Sur Azure, **Storage Blob Data Reader**. Sur Google Cloud, `roles/storage.objectViewer` et `roles/bigquery.dataViewer`. |

Sur AWS, la commande du rôle ajoute la stratégie avec une ligne de plus. Au niveau de contenu, c'est :

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM limite les stratégies en ligne propres à un utilisateur à 2 048 caractères au total, donc avec une **Clé d'accès** la stratégie va sur un groupe, `OneUptimeDataSecurity`, que l'utilisateur rejoint :

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

Sur Azure, le niveau de contenu ajoute **Storage Blob Data Reader** sur la même étendue que **Monitoring Reader** :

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

Sur Google Cloud, il ajoute les deux rôles :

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

La commande d'un niveau inférieur remplace la stratégie AWS par celle de ce niveau. **Désactivé** n'ajoute rien, donc il laisse en place ce qu'une commande précédente a accordé jusqu'à ce que vous le supprimiez : la stratégie `OneUptimeDataSecurity` sur AWS, avec `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, et les rôles du niveau de contenu sur Azure et Google Cloud. Dans les deux cas, Sécurité des données cesse aussitôt de lire : elle ne lit que ce qu'indique le niveau de la connexion. [Configurer la Sécurité des données](/docs/data-security/setup) liste chaque action de la stratégie, et ce que Sécurité des données conserve de ce qu'elle lit.

## Vérifications des dossiers de sécurité

Sur AWS, la même connexion peut permettre à un [dossier de sécurité](/docs/telemetry/security-cases#comment-oneuptime-vérifie-une-étape) de vérifier que ce qu'une attaque a modifié sur un utilisateur ou un rôle IAM a été annulé : la clé d'accès qu'elle a créée, le mot de passe de console qu'elle a défini, les stratégies qu'elle a attachées ou écrites, les groupes auxquels elle a ajouté l'utilisateur, l'appareil MFA qu'elle a activé, l'utilisateur ou le rôle qu'elle a créé, et la politique d'approbation qu'elle a définie sur un rôle. Sous **Plus de champs**, **Vérifications des dossiers de sécurité** est **Désactivé** jusqu'à ce que vous l'activiez, et la commande qu'affiche le formulaire change en conséquence. Chaque action ne fait que lire, et aucune ne lit de secret : l'ID d'une clé d'accès et si elle est active, jamais la clé, et le fait qu'un mot de passe de console est défini, jamais le mot de passe. Le document d'une stratégie en ligne, qui dit ce que la stratégie accorde, n'est lu que pour une stratégie que l'attaque a écrite, afin de distinguer son document de celui qu'une personne a remis en place. Un document écrit par l'attaque qui dépasse les 1 000 caractères que OneUptime conserve d'un événement CloudTrail est relu en entier dans l'historique des événements CloudTrail du compte, avec l'action `cloudtrail:LookupEvents` dont dispose chaque connexion pour lire ce qui a changé.

| Ce que le dossier lit de chaque utilisateur et de chaque rôle que nomment ses événements CloudTrail | Actions |
| --- | --- |
| L'utilisateur, ou le fait qu'il n'existe plus | `iam:GetUser` |
| Ses clés d'accès, et si chacune est active | `iam:ListAccessKeys` |
| S'il a un mot de passe de console, et depuis quand | `iam:GetLoginProfile` |
| Ses stratégies gérées, les noms de ses stratégies en ligne, et le document de celle que l'attaque a écrite | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| Les groupes dont il fait partie | `iam:ListGroupsForUser` |
| Ses appareils MFA | `iam:ListMFADevices` |
| Le rôle, qui sa politique d'approbation approuve, ou le fait qu'il n'existe plus | `iam:GetRole` |
| Les stratégies gérées du rôle, les noms de ses stratégies en ligne, et le document de celle que l'attaque a écrite | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

La commande du rôle ajoute sa propre stratégie en ligne, `OneUptimeSecurityCaseChecks`, avec une ligne de plus, et le StackSet d'une organisation la place dans le rôle de chaque compte :

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

Avec une **Clé d'accès**, la stratégie va sur un groupe du même nom, `OneUptimeSecurityCaseChecks`, que l'utilisateur rejoint :

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Un dossier ne relit une modification que par une connexion qui atteint le compte où elle a été faite, et n'interroge pas IAM par une connexion dont **Vérifications des dossiers de sécurité** est **Désactivé** : il nomme ces modifications pour que vous les confirmiez, et indique d'activer le paramètre. **Désactivé** n'ajoute rien : il laisse donc en place ce qu'une commande précédente a accordé jusqu'à ce que vous le supprimiez, avec `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Une commande exécutée avant que le paramètre ne lise les rôles n'accorde que les lectures d'un utilisateur, et une commande exécutée avant qu'il ne lise les documents des stratégies en ligne n'accorde la lecture d'aucun document : exécutez de nouveau la commande de la connexion ; d'ici là, un dossier nomme ces modifications pour que vous les confirmiez, et indique de l'exécuter.

## Ce que lit OneUptime

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Ressources | Chaque ressource des types que connaît OneUptime, dans chaque région que vous utilisez, via Cloud Control | Chaque ressource des abonnements, via Resource Graph | Chaque ressource des projets, via Cloud Asset Inventory |
| Métriques | Les métriques clés de chaque service, comme le processeur, le réseau et les vérifications d'état d'une instance | Jusqu'à 20 métriques clés par ressource | Les métriques clés de chaque type de ressource |
| Modifications | Les événements de gestion CloudTrail | Les événements administratifs du journal d'activité | Le journal d'audit Admin Activity |
| Événements de santé | AWS Health | Service Health et Resource Health | Service Health |
| Coûts | Ceux de chaque jour, facturés, amortis et nets, par service et par région, et par ressource avec Coûts par ressource activé, depuis Cost Explorer | Ceux de chaque jour, réels et amortis, par ressource et par service, depuis Cost Management | Ceux de chaque jour, avec et sans leurs crédits, par service, région et ressource, depuis votre export de facturation vers BigQuery |
| Moyens de dépenser moins | Cost Optimization Hub | Azure Advisor | Le Recommender |
| Engagements | Savings Plans et instances réservées : ce qu'ils couvrent et la part utilisée, depuis Cost Explorer, et chacun avec sa fin, depuis Cost Explorer et l'API Savings Plans | Plans d'économies et réservations : ce qu'ils couvrent, depuis Cost Management, et chacun avec sa fin, avec Reservations Reader et Savings plan Reader | Remises sur engagement d'utilisation : ce qu'elles couvrent, depuis votre export de facturation vers BigQuery, et chaque engagement de Compute Engine avec sa fin, depuis Cloud Asset Inventory |
| Lu toutes les | 10 minutes | 5 minutes | 5 minutes |
| Une ressource supprimée | Archivée dès qu'une liste complète ne la contient plus | Archivée dès qu'une liste complète ne la contient plus | Archivée dès qu'une liste complète ne la contient plus |

Chaque lecture reprend là où la précédente s'est arrêtée, de sorte que chaque point de données et chaque modification sont écrits une seule fois. Avec **Journaux d'audit cloud** activé dans les Événements de sécurité, les mêmes lectures conservent aussi les journaux d'audit des comptes comme [événements de sécurité](/docs/telemetry/security-events#lire-les-journaux-daudit-de-vos-comptes-cloud). La première lecture d'une nouvelle connexion démarre en moins d'une minute et remonte d'une heure pour les métriques et de 2 heures pour les modifications ; après une pause, une lecture remonte au plus de 6 heures pour la plupart des métriques et de 24 heures pour les modifications. Une ressource qui ne fait que signaler des métriques, et qu'aucune liste ne contient, est archivée après 7 jours sans métriques. Quand OneUptime ne peut pas lire un compte, parce que son secret a expiré ou qu'un rôle a été retiré, ses ressources restent, avec l'état **Ne remonte plus de données** : seuls les jours où le compte est lu comptent. Quand vous supprimez une connexion ou la désactivez, ses ressources sont archivées 7 jours plus tard. Les coûts sont lus deux fois par jour, et les moyens de dépenser moins et les engagements une fois par jour.

Les appels de OneUptime sont facturés à votre compte cloud, aux tarifs de votre cloud. Lister les ressources, lire les modifications et les événements de santé, lire les moyens de dépenser moins et lire les coûts d'Azure ne coûte rien ; lire les métriques, si, tout comme lire les coûts d'AWS et de Google Cloud. Le test estime le coût de ce qu'il trouve, et lire moins souvent coûte moins cher : modifiez **Fréquence de lecture des métriques** dans **Plus de champs**.

| Cloud | Prix |
| --- | --- |
| AWS | CloudWatch `GetMetricData` : $0.01 pour 1 000 métriques, et chaque métrique clé d'une ressource compte pour une métrique par lecture |
| Coûts AWS | Cost Explorer : $0.01 par requête. Une lecture des coûts en fait deux ou quelques-unes de plus, les engagements dix à seize par jour, et Coûts par ressource quelques-unes de plus par jour |
| Azure | Les 1 000 000 premières lectures de métriques par mois de chaque abonnement sont gratuites, puis $0.01 pour 1 000 |
| Google Cloud | Les 1 000 000 premières séries temporelles lues par mois sont gratuites, puis $0.50 par million |
| Coûts Google Cloud | BigQuery facture la requête de votre export de facturation : le premier 1 Tio par mois est gratuit, puis $6.25 par Tio |

Les métriques clés d'un espace de noms Service Bus ou Event Hubs sont lues pour chacune de ses files d'attente et chacun de ses sujets et event hubs, réparties selon la dimension `EntityName`, dans le même appel unique par espace de noms et par lecture : avec une lecture toutes les 5 minutes, un espace de noms de 50 files coûte 12 appels par heure, autant qu'un espace de noms d'une seule file. Une lecture en prend jusqu'à 1 000 par espace de noms, et le signale quand il y en a davantage. Les métriques de chacun s'affichent sur sa page sous [Files d'attente](/docs/telemetry/queues#azure-service-bus), rattachées comme le récepteur `azure_monitor` du collecteur les rattache, et quand ce récepteur lit aussi une métrique d'une file, ses valeurs sont conservées et celles de la connexion laissées de côté, si bien que rien n'est compté deux fois.

Les `Requests` d'une Container App sont lues une fois par catégorie de code de statut, pour que sa page distingue ses réponses 5xx, dans un appel à part que partagent les Container Apps d'un abonnement et d'une région : avec une lecture toutes les 5 minutes, jusqu'à 50 Container Apps coûtent 12 appels par heure de plus, autant qu'une seule.

Les métriques d'Azure Monitor sont lues comme Microsoft le recommande pour lire de nombreuses ressources. Les ressources d'un abonnement, d'une région et d'un type lues avec les mêmes métriques partagent des appels `metrics:getBatch` de 50 au plus, chaque appel ne demande que des agrégations avec lesquelles chacune de ses métriques est fournie, et au plus 4 appels s'exécutent à la fois dans une région d'un abonnement, moins tant qu'Azure se dit occupé. Un appel limité par Azure est relancé après une attente, ou aussi tard qu'Azure le demande, et une métrique pour laquelle Azure était trop occupé est redemandée dans la même lecture puis à la suivante. Une métrique qu'Azure dit ne pas fournir pour une ressource n'est plus demandée pendant un jour. Une ressource qu'Azure Monitor ne peut pas résoudre n'est pas non plus redemandée pendant un jour, et une lecture nomme toutes ces ressources dans un seul avertissement, tandis que les autres ressources de son lot sont toujours lues, une par une si Azure a refusé le lot. Azure Monitor ne conserve aucune métrique de l'interface réseau propre à un point de terminaison privé, elles ne lui sont donc jamais demandées. La lecture par lots nécessite le rôle **Monitoring Reader** sur l'abonnement lui-même, que la commande de configuration accorde : là où l'application ne l'a que sur certaines ressources, celles-ci sont lues une par une, et la lecture le signale. Au-dessus des métriques d'une ressource, sa page indique quand elles ont été lues pour la dernière fois, et **Afficher la raison** liste celles qui n'ont pas pu être lues, avec la réponse d'Azure.

Quelques métriques clés qu'Azure Monitor ne conserve pas plus finement qu'à cinq minutes, comme la vérification d'intégrité d'une application App Service et le stockage d'un compte Azure Cosmos DB, sont lues dans un appel à part toutes les 15 minutes, 3 points par appel : avec une lecture toutes les 5 minutes, une telle ressource coûte 4 appels de plus par heure, et une ressource qui n'en a pas rien de plus. La ligne de chacune sur la page de sa ressource indique qu'elle arrive toutes les 5 minutes ; donnez au moniteur de l'une d'elles une fenêtre de 30 minutes ou plus. Entre leurs appels, une ressource garde leurs dernières valeurs jusqu'à ce qu'elles aient 40 minutes : elles ne disparaissent donc pas de sa page ni de sa santé d'une lecture à l'autre, et la tuile de chacune indique l'âge de sa valeur. Une application App Service dotée d'une vérification d'intégrité est jugée sur celle-ci : **Dégradé** dès qu'une instance y échoue, et **Défaillant** dès que moins de la moitié de ses instances la réussissent. La page d'un compte Azure Cosmos DB commence par la taille de ses données, celle de son index et ses documents. Azure Monitor conserve quelques métriques clés à l'heure, comme la capacité utilisée d'un compte Azure Storage : elles sont lues une fois par heure, quand elles ont 2 heures, et conservées jusqu'à ce qu'elles aient 4 heures. L'utilisation du système de fichiers d'une application App Service, qu'Azure Monitor conserve par périodes de six heures, arrive toutes les 6 heures, 12 à 18 heures après la période qu'elle mesure, et est conservée jusqu'à ce qu'elle ait 19 heures.

L'utilisation de la mémoire et des disques d'une VM Compute Engine ne fait pas partie des métriques propres à Google Cloud : l'[Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) la remonte depuis l'intérieur de la VM. OneUptime la lit sur chaque VM où il tourne et juge à quel point sa mémoire et son disque le plus plein sont remplis ; la page d'une VM sans l'agent indique qu'elle en a besoin et renvoie vers les instructions d'installation de Google. Un projet dont aucune VM ne le fait tourner est interrogé une fois par heure, pas à chaque lecture. Une VM qui les remonte se voit proposer trois moniteurs recommandés de plus, chacun sur 15 minutes : sa mémoire à 95 % ou plus, et l'un de ses disques à 90 % ou plus et à 95 % ou plus. L'incident de chacun donne la commande `gcloud compute ssh` qui montre ce qui remplit la VM, à lancer dans Google Cloud Shell. Une VM sans l'agent ne se voit proposer aucun des trois.

L'onglet **Métriques** d'une ressource liste, sous **Autres métriques**, les autres métriques que son cloud publie pour elle lorsque vous choisissez **Lister les métriques**, ce qui ne coûte rien. Avec **Ajouter**, OneUptime en lit une en même temps que les métriques clés dès la prochaine lecture, pour cette ressource ou pour toutes les ressources de son type que lit la connexion, afin que vous puissiez la tracer et créer des alertes dessus comme pour une métrique clé ; la boîte de dialogue indique d'abord ce que cela ajoute à la facture. Vous pouvez aussi ajouter une métrique qui a des dimensions en la répartissant selon l'une d'elles, comme `ApiName` sur Azure ou `AvailabilityZone` sur un équilibreur de charge AWS, avec une série pour chaque valeur, jusqu'à 10 par ressource. Sur Google Cloud, qui facture chaque série temporelle qu'une lecture renvoie, OneUptime ne demande que les 10 valeurs les plus actives de chaque ressource, et vérifie toutes les heures lesquelles elles sont. Une VM qui commence à signaler une telle métrique, dès que l'Ops Agent y tourne, est lue dès la lecture suivante. Pour une métrique dont Google Cloud ne peut pas classer les valeurs, les plus actives sont trouvées chaque heure parmi toutes les valeurs, que Google Cloud facture : la boîte de dialogue le dit avant l'ajout, et les compte dans son coût. **Supprimer** nomme d'abord les moniteurs, widgets de tableau de bord, SLO et règles d'enregistrement qui lisent la métrique, chacun sous forme de lien, car ils ne reçoivent plus de nouvelles données une fois qu'elle est supprimée. Pour une métrique ajoutée pour toutes les ressources de son type, **Supprimer** peut à la place la conserver uniquement pour les ressources qu'ils lisent, afin que les autres ne coûtent plus rien. Au plus 10 métriques ajoutées sont lues pour une ressource, et 50 pour une connexion ; les Propriétaires du projet et les Administrateurs du projet peuvent les ajouter et les supprimer. Chaque section des métriques d'une ressource compte aussi les métriques clés que celle-ci n'a pas signalées sur la plage de temps affichée : ouvrez le décompte pour voir depuis quand elles manquent, et la raison probable, comme une métrique que seul un réplica signale ou une lecture que le cloud a refusée, avec ce qui y remédie.

Deux métriques clés que leurs clouds rendent obsolètes ne sont plus lues : `ServerSideLatency` d'un compte Azure Cosmos DB, que remplacent `ServerSideLatencyDirect` et `ServerSideLatencyGateway`, et `pubsub.googleapis.com/topic/send_message_operation_count` d'un topic Pub/Sub, que remplace `pubsub.googleapis.com/topic/message_sizes_count`. Un moniteur Metrics qui lisait l'une d'elles lit désormais ce qui la remplace, et **Activité récente** dans sa **Vue d'ensemble** indique ce qui a changé : un moniteur Cosmos DB lit la latence que son compte remonte, en mode direct ou passerelle, avec les mêmes seuils, et un moniteur Pub/Sub lit les messages publiés par minute là où il lisait les opérations de publication par seconde, si bien que chaque seuil comparé à cette métrique vaut 60 fois ce qu'il valait. Vérifiez les critères d'un moniteur déplacé. Les graphiques d'un tableau de bord et la métrique d'un SLO sont déplacés de la même façon. Un moniteur qui n'a pas pu être déplacé, comme un moniteur Pub/Sub qui lit les publications par code de réponse, voit sa métrique toujours lue pour lui, et sa **Vue d'ensemble** indique quoi lire à la place ; celui d'un compte Cosmos DB qui n'avait remonté aucune des deux latences est déplacé dans l'heure qui suit la première que remonte le compte.

## Ce que vous voyez dans OneUptime

- **La page d'un compte.** Dans **Cloud → Comptes**, la vue d'ensemble d'un compte compte ses ressources par type et par région, et indique quand une connexion l'a lu pour la dernière fois. Ses **Ressources** les listent, ses **Modifications** listent ce qui y a changé, les plus récentes d'abord, et sa **Topologie** dessine ses régions, les réseaux qu'elles contiennent et ce qui s'exécute dans chacun, avec les incidents et alertes ouverts sur les ressources auxquelles ils sont liés. Dans **Modifications**, une modification faite par OneUptime AI indique **OneUptime AI**, avec l'incident ou l'alerte qu'elle a corrigé (sauf s'il est privé), qui l'a approuvée ou qu'elle s'est appliquée d'elle-même, et un lien vers son entrée dans les **Activité IA** du compte. Son **Fil d'activité** indique comment le compte est arrivé dans OneUptime, quand son agent IA cloud s'est connecté ou a été réinitialisé, et qui a modifié ce que OneUptime AI peut y faire. Sa vue **Connexions** dessine ce à quoi chaque ressource est connectée, autour d'elle : d'abord les ressources les plus connectées du compte, puis la ressource que vous choisissez, votre recherche ou ce qui demande votre attention, et un clic place une ressource au centre. **Ouvrir dans Topologie** sur la carte **Ressources connectées** d'une ressource l'y ouvre.
- **Les modifications d'une ressource.** Une modification est conservée comme un événement de changement lié à la ressource modifiée et à son compte, et dessinée comme un repère sur les graphiques de métriques de la ressource, avec ses incidents et ses alertes. Les graphiques filtrés sur aucune ressource laissent de côté le journal d'activité d'un compte cloud, pour qu'un compte très actif n'éclipse pas vos déploiements ; les événements de santé du fournisseur y restent.
- **Incidents et alertes.** Liez une ressource cloud à un moniteur, un incident ou une alerte dans ses ressources liées, et ses incidents et alertes sont listés sur la page de la ressource. Un moniteur de site web, d'API, SSL, ping ou port dont l'hôte mène à un point de terminaison d'une ressource, directement ou via son DNS, affiche la ressource sous **Ressources cloud suggérées** sur sa carte **Ressources liées** : sélectionnez **Lier la ressource** pour la lier.
- **La santé d'une ressource.** Chaque lecture garde la dernière valeur des métriques clés d'une ressource et les évalue : une ressource indique **Sain**, **Dégradé** ou **Défaillant**, avec la raison, comme des contrôles d'état en échec ou un stockage presque plein, et **Ne remonte plus de données** quand ses métriques s'arrêtent. **Cloud → Vue d'ensemble** et la vue d'ensemble d'un compte listent ce qui demande votre attention, le plus urgent d'abord. La page d'une ressource commence par les chiffres qui comptent pour son type, comme le processeur, la mémoire, le réseau et les disques d'une machine virtuelle, et un chiffre que la dernière lecture n'a pas apporté affiche **Non signalé**. Une lecture enregistre la santé d'une ressource dès qu'elle change, et les chiffres de sa page quand l'un d'eux diminue de moitié ou double, ou une fois qu'ils datent de 20 minutes.
- **Moniteurs recommandés.** Les **Recommandations** d'un compte listent les moniteurs que OneUptime recommande pour ses ressources, par type de ressource, avec les ressources auxquelles chacun s'adresse et combien l'ont déjà : ajoutez-en un à une ressource, ou à toutes les ressources de son type en une fois, et le menu latéral compte ceux qui restent à configurer. L'onglet **Recommandations** d'une ressource propose les siens. Chaque moniteur lit les métriques clés que lit la connexion, toutes les 5 minutes, sur les 30 dernières minutes sur AWS et les 15 dernières sur Azure et Google Cloud, et il est lié à sa ressource. Une connexion lue moins souvent donne à chaque moniteur une fenêtre plus longue, assez pour juger chaque valeur qu'apporte une lecture : lue toutes les heures, les 2 dernières heures. Un moniteur créé avant le changement d'intervalle garde sa fenêtre. Un nombre, comme les erreurs ou les requêtes limitées, est totalisé sur cette fenêtre : un compte qui [diffuse ses métriques](/docs/telemetry/cloud-streaming) et un compte lu alertent de la même façon, le premier plus tôt. Les jours restants d'un certificat, qu'ACM publie deux fois par jour, sont lus une fois par heure : son moniteur lit les 2 derniers jours et alerte dès qu'il reste 30 jours ou moins au certificat, ou dès qu'ACM cesse de les publier parce qu'il a expiré. Les connexions d'une instance RDS sont mesurées par rapport à 90 % de la limite de connexions de sa classe et de son moteur. Tant qu'un [événement de maintenance](/docs/scheduled-maintenance/creating-events) contient une ressource, ses moniteurs n'ouvrent ni incident ni alerte. Une application App Service dotée d'une vérification d'intégrité s'en voit proposer deux de plus, sur les 30 dernières minutes, car Azure Monitor conserve sa métrique à cinq minutes : l'un pour une instance qui y échoue, l'autre pour moins de la moitié de ses instances qui la réussissent, chaque incident donnant la commande pour Azure Cloud Shell qui nomme l'instance en échec.
- **Ce que coûtent les comptes.** **Cloud → Dépenses → Coûts** trace les dépenses de chaque jour et où elles vont, **Cloud → Dépenses → Économies** liste les moyens de dépenser moins, **Cloud → Dépenses → Budgets** vous prévient avant qu'un mois, un trimestre ou une année coûte plus qu'il ne devrait, et **Cloud → Dépenses → Prévision** dit ce que les mois à venir sont en route pour coûter : [Coûts et économies du cloud](/docs/telemetry/cloud-costs).

## Actions d'économie

La même connexion peut laisser OneUptime réaliser les économies qu'il trouve : celles qu'un propriétaire approuve, celles qu'une règle IA d'économies effectue, et les arrêts d'un planning hors heures ([Coûts et économies cloud](/docs/telemetry/cloud-costs#appliquer-des-économies)). Dans **Plus de champs**, **Actions d'économie** est sur **Désactivé** jusqu'à ce que vous choisissiez autre chose, et la commande que montre le formulaire change en conséquence :

| Actions d'économie | Ce que OneUptime peut modifier | Ce que la commande ajoute |
| --- | --- | --- |
| **Désactivé** | Rien : la connexion ne fait que lire. | Rien |
| **Arrêter, démarrer et nettoyer** | Arrêter et démarrer des instances et des bases de données, passer un volume gp2 en gp3, supprimer un disque non attaché après un instantané final et le recréer à partir de celui-ci, supprimer un ancien instantané ou une image inutilisée, et libérer une adresse inutilisée | AWS : la stratégie intégrée `OneUptimeSavingsActions` sur le rôle ou l'utilisateur. Azure : le rôle personnalisé **OneUptime Savings Actions** sur chaque abonnement. Google Cloud : le rôle personnalisé `oneuptimeSavingsActions` sur chaque projet, et l'API Compute Engine activée |
| **Arrêter, démarrer, nettoyer et redimensionner** | Tout ce qui précède, et redimensionner une instance ou une base de données à la taille recommandée, ce qui la redémarre | La même chose, avec le redimensionnement |

La stratégie et les rôles autorisent ces actions, et rien d'autre :

| Cloud | Arrêter, démarrer et nettoyer | Redimensionner |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

Sur AWS, `ec2:CreateTags` n'est autorisé que pendant la création d'un instantané ou d'un volume, pour marquer ce que OneUptime a créé avec la modification à laquelle il sert. Rien ne change de soi-même : chaque modification attend l'approbation d'un propriétaire, une règle IA d'économies ou un planning. Pour retirer l'accès, mettez **Actions d'économie** sur **Désactivé** et supprimez la stratégie ou le rôle ; une modification demandée ensuite échoue, dit pourquoi et ne change rien.

## Laisser l'IA corriger les problèmes

OneUptime AI lit chaque compte connecté pendant ses investigations, avec l'accès en lecture seule décrit ci-dessus. Pour qu'il puisse aussi corriger les problèmes, par exemple redémarrer un service, augmenter sa capacité ou le ramener à sa version précédente, ouvrez le compte dans **Cloud → Comptes** et sélectionnez **Laisser l'IA corriger les problèmes** dans la carte **Agent IA** de sa **Vue d'ensemble**.

La boîte de dialogue pose une seule question, **Jusqu'où l'IA peut-elle aller ?** : **Me demander d'abord**, la valeur par défaut, où OneUptime AI propose chaque correctif et une personne l'approuve en un clic, ou **Appliquer d'elle-même les correctifs sûrs**, où les modifications sûres s'exécutent d'elles-mêmes et les plus risquées attendent toujours une approbation. Tout le reste a une valeur par défaut sûre sous **Plus de champs**. Elle affiche ensuite une seule commande, écrite pour ce compte : exécutez-la dans AWS CloudShell, Azure Cloud Shell ou Google Cloud Shell, connecté en tant que personne autorisée à créer des rôles dans le compte. La commande crée un rôle qui ne peut effectuer que les modifications activées, et démarre avec lui l'agent IA cloud dans votre compte. L'agent se connecte de lui-même en quelques minutes, et la boîte de dialogue l'indique : il n'y a rien à recoller.

La commande contient une clé créée pour le seul agent de ce compte, valable un jour jusqu'à ce que l'agent se connecte avec elle : rouvrez la boîte de dialogue pour en obtenir une nouvelle. Seule une personne autorisée à réinitialiser l'agent et à modifier le compte en obtient une.

Sur un compte AWS trouvé par une connexion qui lit une AWS Organization, la boîte de dialogue demande aussi **Quels comptes ?** : l'option **Tous les comptes de l'organisation** installe un agent dans chacun de ses comptes avec une seule commande dans l'AWS CloudShell du compte de gestion, chaque agent avec sa propre clé et le même rôle aux droits minimaux, et indique quels agents se sont connectés.

L'agent s'exécute tout le mois dans votre compte, facturé par votre cloud à ses prix catalogue. Sur Google Cloud, il s'exécute sur une petite VM à lui, dans un réseau qui ne laisse rien entrer ; pour un projet dont l'organisation n'autorise aucune VM à avoir une adresse IP externe, choisissez **Cloud Run** dans **Où l'agent s'exécute**, sous **Plus de champs** :

| Cloud | Ce qui s'exécute | Environ |
| --- | --- | --- |
| AWS | Une tâche ECS Fargate de 0.25 vCPU et 0.5 Go, et son adresse IPv4 publique, aux prix de `us-east-1` | $13 par mois |
| Azure | Un réplica Container Apps de 0.25 vCPU et 0.5 Gio, après l'octroi gratuit mensuel de l'abonnement de 180 000 vCPU-secondes et 360 000 Gio-secondes | $14 par mois |
| Google Cloud | Une VM Compute Engine `e2-micro`, avec son disque de démarrage standard de 10 Go et son adresse IPv4 externe, aux prix de `us-central1`. L'offre gratuite de Google Cloud couvre une VM `e2-micro` par mois dans `us-central1`, `us-west1` et `us-east1` | $10 par mois |
| Google Cloud, sur Cloud Run | Une instance Cloud Run de 1 vCPU et 0.5 Gio avec un CPU toujours alloué, qui occupe un vCPU entier, après le niveau gratuit mensuel de 240 000 vCPU-secondes et 450 000 Gio-secondes | $45 par mois |

Ce que l'agent peut modifier, comment chaque modification est classée et annulée, et comment lire ses journaux : [Agents IA pour l'infrastructure](/docs/ai/infrastructure-ai-agents#dans-un-compte-cloud).

## Dépannage

:::details Le test indique que la clé ou le secret n'a pas été accepté
Copiez tout ce que la commande a affiché et collez-le à nouveau. Une clé créée il y a une minute peut mettre une minute à fonctionner. Un secret Azure expiré est refusé lui aussi : exécutez à nouveau la commande.
:::

:::details Le test se connecte, mais ne peut pas lire
Exécutez à nouveau la commande : elle accorde les rôles dont OneUptime a besoin. Sur AWS, exécutez la commande que le formulaire affiche pour ce projet : un rôle créé pour un autre projet fait confiance à l'ID externe de ce projet-là, pas à celui-ci.
:::

:::details Le rôle laisse OneUptime se connecter sans l'ID externe de votre projet
Sa politique d'approbation n'exige pas l'ID externe de votre projet avec la condition `sts:ExternalId` : tout projet qui connaît l'ARN du rôle pourrait lire votre compte par OneUptime, et OneUptime n'utilise pas le rôle. Ajoutez la condition qu'affiche le message à l'instruction qui fait confiance à OneUptime, ou exécutez à nouveau la commande et connectez le rôle qu'elle affiche. Un test vérifie à nouveau le rôle immédiatement, et dès qu'il réussit, les lectures utilisent le rôle aussitôt ; sans test, elles le vérifient à nouveau dans l'heure.
:::

:::details Google Cloud ne laisse pas la commande créer une clé
Une stratégie d'organisation, `iam.disableServiceAccountKeyCreation`, peut interdire les clés de compte de service. Demandez à l'administrateur de votre organisation une exception pour le projet, ou [envoyez les métriques avec votre propre collecteur](/docs/telemetry/cloud-resources).
:::

:::details Aucune ressource n'apparaît
La première lecture liste chaque ressource du compte, qu'elle signale des métriques ou non. Si une connexion ne fonctionne pas, **Voir l'erreur** dans **Cloud → Connecter** indique pourquoi sa dernière lecture a échoué.
:::

:::details Certains comptes de l'organisation manquent
Une connexion lit jusqu'à 50 comptes, abonnements ou projets, et chaque lecture le signale quand il y en a davantage. Connectez les autres avec une connexion à part.
:::

:::details Une lecture signale des avertissements
Une lecture qui fonctionne peut tout de même laisser quelque chose de côté, comme une métrique que le cloud n'a pas renvoyée pour certaines ressources, ou les files d'attente d'un espace de noms au-delà des 1 000 premières. Dans **Cloud → Connecter**, le statut de la connexion indique alors combien d'avertissements sa dernière lecture a eus : sélectionnez-les pour lire chacun d'eux. Un avertissement indiquant qu'Azure Monitor n'a pas pu résoudre certaines ressources les nomme, avec ce qu'Azure a répondu : Azure Monitor n'a pas de métriques pour elles, elles ne sont donc redemandées qu'un jour plus tard, tandis que les autres sont lues comme d'habitude.
:::

## Prochaines étapes

:::cards
- [Ressources cloud](/docs/telemetry/cloud-resources): Faites plutôt tourner votre propre OpenTelemetry Collector, ou diffusez les métriques CloudWatch.
- [Déploiements et changements](/docs/telemetry/change-events): Chaque modification que OneUptime enregistre, et comment OneUptime AI les lit.
- [Moniteur de métriques](/docs/monitor/metrics-monitor): Créez des alertes sur les métriques d'une ressource.
:::

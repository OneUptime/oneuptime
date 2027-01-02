# Подключение облачного аккаунта

Подключите аккаунт AWS, подписку Azure или проект Google Cloud из панели управления, и OneUptime получит список всех ресурсов в нём, будет читать их ключевые метрики и говорить, как себя чувствует каждый, записывать, что в них изменилось и что ваш облачный провайдер сообщает об их состоянии, а также читать, сколько стоит аккаунт и как он мог бы стоить меньше. Вы выполняете одну команду в браузерном терминале своего облака и вставляете то, что она выведет: не нужно запускать коллектор и ничего устанавливать.

:::cards
- [Amazon Web Services](#amazon-web-services): Роль IAM, под которой входит OneUptime, или ключ доступа.
- [Microsoft Azure](#microsoft-azure): Приложение с ролями Monitoring Reader и Cost Management Reader.
- [Google Cloud](#google-cloud): Сервисный аккаунт с шестью ролями только для чтения.
- [Что читает OneUptime](#что-читает-oneuptime): Ресурсы, метрики, изменения, события состояния и затраты, как часто и сколько стоит их чтение.
- [Затраты на облако и экономия](/docs/telemetry/cloud-costs): Сколько стоит каждый аккаунт, способы тратить меньше и бюджеты с оповещениями.
- [Передача метрик и журналов CloudWatch](/docs/telemetry/cloud-streaming): Каждая метрика в течение нескольких минут и CloudWatch Logs через Amazon Data Firehose.
- [Передача метрик и журналов Azure Monitor](/docs/telemetry/cloud-streaming-azure): Ключевые метрики в течение нескольких минут и журналы ресурсов, прочитанные из концентраторов событий в вашей подписке.
- [Передача журналов Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): Каждый журнал сразу после записи, отправленный через Pub/Sub.
- [Безопасность данных](#безопасность-данных): Что подключение позволяет читать Безопасности данных и что каждый уровень добавляет в команду.
- [Действия по экономии](#действия-по-экономии): Узкий доступ, с которым OneUptime применяет одобренную вами экономию.
- [Разрешить ИИ устранять проблемы](#разрешить-ии-устранять-проблемы): Ещё одна команда, и OneUptime AI сможет исправлять то, что находит.
:::

## Как это работает

```mermaid title="Из вашего облака в облачные ресурсы"
flowchart TB
    cmd["Одна команда<br/>в терминале облака"] --> access["Доступ только для чтения"]
    access --> ou["OneUptime читает его<br/>каждые несколько минут"]
    ou --> res["Облачные ресурсы"]
    ou --> met["Метрики"]
    ou --> chg["Изменения и<br/>события состояния"]
```

- **Доступ позволяет только читать.** Команда создаёт доступ, который читает ваши ресурсы и их настройки, их метрики, что изменилось, события состояния от вашего провайдера и затраты аккаунта, и ничего больше: перечисленные ниже действия в AWS, роли **Monitoring Reader** и **Cost Management Reader** в Azure, а также **Reservations Reader** и **Savings plan Reader**, когда их назначает глобальный администратор, и шесть ролей просмотра в Google Cloud. OneUptime никогда не читает с ним данные или секреты, кроме строк логов, если вы разрешили ИИ читать логи аккаунта, и образцов содержимого, если вы включили их для [Безопасности данных](#безопасность-данных). Удалите его, чтобы отключить OneUptime.
- **OneUptime читает по расписанию.** Каждые 5 минут для Azure и Google Cloud и каждые 10 минут для AWS, если при подключении вы не выберете другой интервал. Каждое чтение также записывает, что изменилось с предыдущего, а каждые 30 минут чтение заново получает список всех ресурсов.
- **Для журналов нужен ещё один шаг.** Ни одно облако не даёт читать свои журналы так, как читаются его метрики: они приходят через поток, который вы настраиваете в облаке и за который выставляет счёт ваше облако. Как только аккаунт подключён, OneUptime показывает, что он собирает, и предлагает **Настроить логи**, а в разделе **Облако → Подключить** строка **Журналы** у каждого подключения показывает, приходят ли его журналы, и пока они не приходят, рядом стоит **Настроить логи**.
- **У каждого ресурса своя страница.** Ресурсы появляются в разделе **Облако → Все ресурсы** со своим состоянием, ключевыми метриками, владельцами и метками. Страница ресурса из списка также показывает карточку **Связанные ресурсы** (в чём он работает, что отправляет ему трафик), его конечные точки, теги и настройки, а также вкладки **Инциденты**, **Оповещения** и **Изменения**. Найдите в списке IP-адрес или имя хоста, целиком или частично, чтобы узнать, какой ресурс на нём отвечает.
- **У каждого аккаунта своя страница.** Аккаунты появляются в разделе **Облако → Аккаунты** со своими ресурсами по типу и региону, вкладкой **Затраты**, вкладкой **Изменения** и вкладкой **Топология**, которая показывает, как связаны их ресурсы.
- **Облако открывается на своём обзоре.** **Облако → Обзор** показывает ресурсы, которым нужно внимание, и почему, сколько аккаунты стоят в этом месяце и сколько, по словам ваших облаков, можно сэкономить. [Затраты на облако и экономия](/docs/telemetry/cloud-costs) объясняет, как читаются затраты, экономия и бюджеты. Если в ваших аккаунтах работают приложения на управляемых платформах приложений, карточка **Платформы приложений** считает их среды и приложения, и каждое число открывает этот список в продукте «Платформы приложений», уже отфильтрованный по этим аккаунтам.
- **OneUptime AI читает, что изменилось.** Расследование инцидента или оповещения, связанного с облачным ресурсом, сначала читает изменения этого ресурса, а при запуске заново читает журнал активности аккаунта.

## Перед началом

- **Владелец проекта, Администратор проекта или Администратор облака.** Только они могут подключать, проверять и изменять облачные аккаунты.
- **Терминал вашего облака** (AWS CloudShell, Azure Cloud Shell или Google Cloud Shell), в который вошёл тот, кто может создать роль или пользователя IAM, регистрацию приложения или сервисный аккаунт.

## Amazon Web Services

:::steps
### Откройте форму AWS

Перейдите в **Облако → Подключить** и выберите **Amazon Web Services**.

### Выполните команду в AWS CloudShell

Выберите, как будет входить OneUptime. **Роль IAM** — рекомендуемый способ: ничего секретного не хранится, и роль можно удалить в любой момент. Форма показывает команду, написанную для вашего проекта: она создаёт роль, которая доверяет аккаунту AWS OneUptime с внешним ID вашего проекта, и выводит ARN роли.

В поле **Что читать** выберите этот аккаунт или все аккаунты вашей AWS Organization. Выполните команду организации в её управляющем аккаунте: она добавляет StackSet, который создаёт ту же роль в каждом аккаунте, сейчас и по мере появления новых аккаунтов, и позволяет роли управляющего аккаунта получать список аккаунтов. Одно подключение читает до 50 аккаунтов.

Используйте **Ключ доступа**, если роль невозможна: он читает только свой аккаунт. Эта команда создаёт пользователя с теми же разрешениями и выводит его ключ:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### Вставьте то, что вывела команда AWS

Вставьте всё, что вывела команда, в поле **Что вывела команда**. OneUptime найдёт ARN роли или ID ключа доступа и его секрет.

### Проверьте и подключите AWS

OneUptime проверяет подключение, как только открывается этот шаг: он входит, считает найденные ресурсы и сообщает, сколько стоит их чтение. Нажмите **Подключить**, чтобы сохранить.
:::

Роль и пользователь могут делать следующее, и ничего больше:

| Для чего их использует OneUptime | Действия |
| --- | --- |
| Находить ресурсы, которые отправляют метрики, и читать их метрики | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| Называть каждый ресурс и читать его теги | `tag:GetResources`, `iam:ListAccountAliases` |
| Получать список всех ресурсов и их настройки через Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| Читать, что изменилось: события управления аккаунта | `cloudtrail:LookupEvents` |
| Читать собственные события состояния AWS для аккаунта | `health:DescribeEvent*` |
| Читать, сколько стоит аккаунт, из Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| Читать способы тратить меньше, из Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| Читать текущее состояние и недавние события ресурса во время расследования | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| Читать квоты аккаунта во время расследования | `servicequotas:ListServiceQuotas` |
| Читать строки логов, только если вы разрешили ИИ читать логи аккаунта | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| Получать список аккаунтов организации из её управляющего аккаунта | `organizations:ListAccounts` |

`apigateway:GET` разрешён только для собственных определений API, никогда для их ключей, и только роль управляющего аккаунта может получать список аккаунтов организации. Чтения Cost Explorer разрешены тремя семействами действий `Get`, по затратам, Savings Plans и резервированиям, которые ничего не меняют: ни роль, ни пользователь не могут купить, продлить или вернуть обязательство. AWS Health отвечает только аккаунтам с планом поддержки Business, Enterprise On-Ramp или Enterprise: без него OneUptime спрашивает снова через день.

В каждом регионе OneUptime выводит список инстансов и томов EC2, VPC, подсетей и групп безопасности, NAT-шлюзов, групп Auto Scaling, балансировщиков нагрузки (Application, Network, Gateway и Classic), кластеров EKS, кластеров и сервисов ECS, функций Lambda, баз данных RDS, ElastiCache, очередей SQS, тем SNS, таблиц DynamoDB, потоков Kinesis, конечных автоматов Step Functions, API в API Gateway, файловых систем EFS, доменов OpenSearch, сервисов App Runner, сред Elastic Beanstalk, веб-ACL WAF, брандмауэров Network Firewall, пулов пользователей Cognito, GraphQL API в AppSync и конечных точек SageMaker с их тегами, дистрибутивы CloudFront и их веб-ACL — один раз, в us-east-1, а ускорители Global Accelerator — один раз, в us-west-2. Он также записывает, как они связаны: в какой подсети и VPC работает каждый ресурс и какие группы безопасности его защищают, куда каждый балансировщик нагрузки отправляет трафик, а также сеть и инстансы узлов каждого кластера EKS. Роль, созданная до того, как OneUptime стал выводить какой-либо тип, по-прежнему читается без него и без предупреждения: выполните команду ещё раз, чтобы выводить и этот тип, например подсети, группы безопасности и кластеры EKS, или веб-ACL, брандмауэры, ускорители, пулы пользователей, GraphQL API и конечные точки, которые тогда появляются в списке ещё до того, как передадут хоть одну метрику.

OneUptime входит в роль, только если её политика доверия требует внешний ID вашего проекта, с условием `sts:ExternalId`, которое пишет команда. Прежде чем что-либо читать через роль, и затем каждый день, OneUptime один раз входит в неё с внешним ID, которого нет ни у одного проекта: отказ AWS в этом входе и есть успешная проверка, поэтому CloudTrail роли показывает `AccessDenied` от OneUptime примерно раз в день, сколько бы серверов OneUptime её ни читало. Роль, которая пропускает такой вход, позволила бы любому проекту, знающему её ARN, читать ваш аккаунт через OneUptime, поэтому OneUptime отказывается от неё, ничего через неё не читает и сообщает, какое условие добавить.

> [!NOTE]
> В самостоятельно размещённом OneUptime для способа **Роль IAM** нужна собственная AWS-идентичность OneUptime, которой разрешено вызывать `sts:AssumeRole`: IAM-роль, под которой работает сервер (роль его подов в Amazon EKS, заданная в `serviceAccount.annotations` Helm-чарта, его роль задачи в Amazon ECS или его профиль экземпляра в Amazon EC2), либо ключ пользователя IAM в `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` и `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, который используется всегда, когда он задан. Без того и другого форма предлагает **Ключ доступа**.

## Microsoft Azure

:::steps
### Откройте форму Azure

Перейдите в **Облако → Подключить** и выберите **Microsoft Azure**.

### Выполните команду в Azure Cloud Shell

Команда создаёт приложение с ролями **Monitoring Reader** и **Cost Management Reader** в вашей текущей подписке, пытается выдать ему **Reservations Reader** и **Savings plan Reader** на уровне клиента, чтобы перечислять его резервирования и планы экономии, что может назначить только глобальный администратор с повышенным доступом (для всех остальных она сообщает, что они не назначены, и продолжает), и выводит данные приложения с датой, когда истекает его секрет:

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

В поле **Что читать** выберите вместо этого все подписки в клиенте, и роль назначается корневой группе управления клиента:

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

### Вставьте то, что вывела команда Azure

Вставьте всё, что вывела команда, в поле **Что вывела команда**. OneUptime найдёт `tenant`, `appId`, `password` и дату, когда он истекает.

### Проверьте и подключите Azure

OneUptime проверяет подключение, как только открывается этот шаг. Нажмите **Подключить**, чтобы сохранить.
:::

Чтобы читать больше подписок с тем же приложением, назначьте ему обе роли в каждой из них:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime читает все подписки, которые может читать приложение, до 50, если вы не перечислите некоторые в поле **Подписки**. Секрет приложения перестаёт работать в день истечения: за 30 дней до этого каждое чтение предупреждает об этом. Выполните команду снова и вставьте то, что она выведет, чтобы выдать новый. Сохранённые учётные данные отправляются только по тому адресу, для которого были введены: при изменении тенанта или его облака они запрашиваются снова.

В каждой подписке OneUptime выводит ресурсы всех типов, метрики которых он читает, с их тегами, регионами и группами ресурсов, а также подсети каждой виртуальной сети и каждую группу безопасности сети с её правилами. Он также записывает, как они связаны: в какой подсети и виртуальной сети работает каждая виртуальная машина, сетевой интерфейс и масштабируемый набор и какие группы безопасности сети их защищают — на интерфейсах и на подсети, куда каждый балансировщик нагрузки и шлюз приложений отправляет трафик, а также сеть и масштабируемые наборы узлов каждого кластера AKS. **Monitoring Reader** читает всё это, так что больше ничего выдавать не нужно.

## Google Cloud

:::steps
### Откройте форму Google Cloud

Перейдите в **Облако → Подключить** и выберите **Google Cloud**.

### Выполните команду в Google Cloud Shell

Выполните её в проекте, который нужно отслеживать. Она включает API, которые читает OneUptime, создаёт сервисный аккаунт с ролями **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User** и **Compute Recommender Viewer** и выводит его ключ:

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

В поле **Что читать** выберите вместо этого все проекты в организации, и роли назначаются организации проекта:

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

### Вставьте ключ

Вставьте всё, что вывела команда. OneUptime читает собственный проект ключа и хранит ключ в зашифрованном виде.

### Проверьте и подключите Google Cloud

OneUptime проверяет подключение, как только открывается этот шаг. Нажмите **Подключить**, чтобы сохранить.
:::

Чтобы читать больше проектов с тем же сервисным аккаунтом, выдайте ему эти роли в каждом из них и перечислите их в поле **Проекты**:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

Подключение организации читает до 50 её проектов, если вы не перечислите некоторые в поле **Проекты**.

В каждом проекте OneUptime перечисляет экземпляры Compute Engine, сети VPC, подсети и правила брандмауэра, балансировщики нагрузки с их правилами переадресации и серверными службами, бакеты Cloud Storage, кластеры GKE, экземпляры Cloud SQL, Memorystore и Spanner, службы Cloud Run, Cloud Functions, а также темы и подписки Pub/Sub — с их метками, регионами и зонами. Он также записывает, как они связаны: в какой подсети и сети работает экземпляр и какие правила брандмауэра к нему применяются, куда каждый балансировщик отправляет трафик, а также сеть и ВМ узлов каждого кластера GKE. Проект, в котором Cloud Asset API выключен, всё равно подключается, с предупреждением, в котором есть команда для его включения: `gcloud services enable cloudasset.googleapis.com`.

У Google Cloud нет API для затрат проекта: OneUptime читает их из экспорта вашего платёжного аккаунта в BigQuery, как только вы укажете его таблицу в поле **Таблица экспорта счетов**. [Затраты на облако и экономия](/docs/telemetry/cloud-costs#google-cloud) показывает, как это сделать.

## Безопасность данных

То же подключение может позволить [Безопасности данных](/docs/data-security/index) читать хранилища данных аккаунта: его бакеты, базы данных и аналитические хранилища. В разделе **Дополнительные поля** для **Безопасность данных** выбрано **Выключено**, пока вы не выберете другое, и команда, которую показывает форма, меняется вместе с этим выбором:

| Безопасность данных | Что может читать Безопасность данных | Что добавляет команда |
| --- | --- | --- |
| **Выключено** | Ни одно из хранилищ аккаунта | Ничего |
| **Только конфигурация** | Кто имеет доступ к каждому хранилищу и как оно шифруется, резервно копируется и журналируется. Никогда не данные. | В AWS — вторую встроенную политику `OneUptimeDataSecurity` с действиями чтения. В Azure и Google Cloud — ничего: **Monitoring Reader** и **Cloud Asset Viewer** уже читают это. |
| **Конфигурация и образцы содержимого** | Это, а также образцы объектов и строк, чтобы найти в них конфиденциальные данные | В AWS — ту же политику с `s3:ListBucket`, `s3:GetObject` и `kms:Decrypt` только через S3. В Azure — **Storage Blob Data Reader**. В Google Cloud — `roles/storage.objectViewer` и `roles/bigquery.dataViewer`. |

В AWS команда для роли добавляет политику ещё одной строкой. На уровне содержимого это:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM ограничивает собственные встроенные политики пользователя 2 048 символами в сумме, поэтому с **Ключ доступа** политика назначается группе `OneUptimeDataSecurity`, в которую входит пользователь:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

В Azure уровень содержимого добавляет **Storage Blob Data Reader** в той же области, что и **Monitoring Reader**:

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

В Google Cloud он добавляет две роли:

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

Команда более низкого уровня заменяет политику AWS политикой этого уровня. **Выключено** ничего не добавляет, поэтому то, что выдала предыдущая команда, остаётся на месте, пока вы это не удалите: политику `OneUptimeDataSecurity` в AWS — командой `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, а роли уровня содержимого — в Azure и Google Cloud. Безопасность данных в любом случае сразу перестаёт читать: она читает только то, что разрешает уровень подключения. [Настройка Безопасности данных](/docs/data-security/setup) перечисляет все действия политики и то, что Безопасность данных хранит из прочитанного.

## Проверки кейсов безопасности

В AWS то же подключение может позволить [кейсу безопасности](/docs/telemetry/security-cases#как-oneuptime-проверяет-шаг) проверить, что изменения, которые атака внесла у пользователя или роли IAM, отменены: созданный ею ключ доступа, заданный ею пароль консоли, политики, которые она прикрепила или записала, группы, в которые она добавила пользователя, включённое ею устройство MFA, созданных ею пользователя или роль и политику доверия, которую она задала роли. В разделе **Дополнительные поля** для **Проверки кейсов безопасности** выбрано **Выключено**, пока вы его не включите, и команда, которую показывает форма, меняется вместе с этим выбором. Каждое действие только читает, и ни одно не читает секретов: идентификатор ключа доступа и то, активен ли он, но никогда сам ключ, и то, что пароль консоли задан, но никогда сам пароль. Документ встроенной политики, в котором сказано, что она разрешает, читается только для политики, которую записала атака, чтобы отличить её документ от того, который вернул человек. Документ, записанный атакой, который длиннее 1 000 символов, сохраняемых OneUptime из события CloudTrail, читается целиком заново из истории событий CloudTrail аккаунта с действием `cloudtrail:LookupEvents`, которое есть у каждого подключения, чтобы читать, что изменилось.

| Что кейс читает о каждом пользователе и каждой роли, названных в его событиях CloudTrail | Действия |
| --- | --- |
| Пользователь или то, что его больше нет | `iam:GetUser` |
| Его ключи доступа и то, активен ли каждый | `iam:ListAccessKeys` |
| Есть ли у него пароль консоли, и с какого времени | `iam:GetLoginProfile` |
| Его управляемые политики, имена его встроенных политик и документ той из них, которую записала атака | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| Группы, в которых он состоит | `iam:ListGroupsForUser` |
| Его устройства MFA | `iam:ListMFADevices` |
| Роль, кому доверяет её политика доверия, или то, что роли больше нет | `iam:GetRole` |
| Управляемые политики роли, имена её встроенных политик и документ той из них, которую записала атака | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

Команда для роли добавляет ещё одной строкой отдельную встроенную политику, `OneUptimeSecurityCaseChecks`, а StackSet организации добавляет её в роль каждого аккаунта:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

С **Ключ доступа** политика назначается группе с тем же именем, `OneUptimeSecurityCaseChecks`, в которую входит пользователь:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

Кейс проверяет изменение только через подключение, которое достаёт до аккаунта, где изменение сделано, и ничего не спрашивает у IAM через подключение, у которого для **Проверки кейсов безопасности** выбрано **Выключено**: он называет такие изменения, чтобы вы подтвердили их сами, и предлагает включить этот параметр. **Выключено** ничего не добавляет, поэтому то, что выдала предыдущая команда, остаётся на месте, пока вы это не удалите командой `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks`. Команда, выполненная до того, как параметр стал читать роли, даёт только чтение пользователя, а выполненная до того, как он стал читать документы встроенных политик, не даёт чтения ни одного документа: выполните команду подключения снова, а пока вы этого не сделали, кейс называет такие изменения, чтобы вы подтвердили их сами, и предлагает её выполнить.

## Что читает OneUptime

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| Ресурсы | Все ресурсы известных OneUptime типов во всех регионах, которые вы используете, через Cloud Control | Все ресурсы в подписках, через Resource Graph | Все ресурсы в проектах, через Cloud Asset Inventory |
| Метрики | Ключевые метрики каждого сервиса, например CPU, сеть и проверки состояния инстанса | До 20 ключевых метрик на ресурс | Ключевые метрики каждого типа ресурсов |
| Изменения | События управления CloudTrail | Административные события журнала активности | Журнал аудита Admin Activity |
| События состояния | AWS Health | Service Health и Resource Health | Service Health |
| Затраты | За каждый день, начисленные, амортизированные и чистые, по сервисам и регионам, а с «Затратами по ресурсам» — и по ресурсам, из Cost Explorer | За каждый день, фактические и амортизированные, по ресурсам и сервисам, из Cost Management | За каждый день, с кредитами и без них, по сервисам, регионам и ресурсам, из вашего экспорта счетов в BigQuery |
| Способы тратить меньше | Cost Optimization Hub | Azure Advisor | Recommender |
| Обязательства | Savings Plans и зарезервированные инстансы: что они покрывают и какая их часть используется, из Cost Explorer, и каждое с окончанием, из Cost Explorer и API Savings Plans | Планы экономии и резервирования: что они покрывают, из Cost Management, и каждое с окончанием, с Reservations Reader и Savings plan Reader | Скидки за обязательство использования: что они покрывают, из вашего экспорта счетов в BigQuery, и каждое обязательство Compute Engine с окончанием, из Cloud Asset Inventory |
| Чтение каждые | 10 минут | 5 минут | 5 минут |
| Удалённый ресурс | Архивируется, когда полный список больше его не содержит | Архивируется, когда полный список больше его не содержит | Архивируется, когда полный список больше его не содержит |

Каждое чтение продолжается с того места, где остановилось предыдущее, поэтому каждая точка данных и каждое изменение записываются один раз. Если в разделе «События безопасности» включено **Журналы аудита облака**, те же чтения сохраняют журналы аудита аккаунтов и как [события безопасности](/docs/telemetry/security-events#чтение-журналов-аудита-облачных-аккаунтов). Первое чтение нового подключения начинается в течение минуты и охватывает последний час для метрик и последние 2 часа для изменений; после перерыва чтение охватывает не больше 6 часов для большинства метрик и не больше 24 часов для изменений. Ресурс, который только отправляет метрики и которого нет ни в одном списке, архивируется через 7 дней без метрик. Когда OneUptime не может прочитать аккаунт, потому что истёк его секрет или отозвана роль, его ресурсы остаются со статусом **Не передаёт данные**: считаются только дни, в которые аккаунт читается. Когда вы удаляете подключение или выключаете его, его ресурсы архивируются через 7 дней. Затраты читаются дважды в день, а способы тратить меньше и обязательства — раз в день.

Вызовы OneUptime оплачиваются в вашем облачном аккаунте по ценам вашего облака. Получение списка ресурсов, чтение изменений и событий состояния, чтение способов тратить меньше и чтение затрат Azure ничего не стоят, а чтение метрик стоит, как и чтение затрат AWS и Google Cloud. Проверка оценивает стоимость найденного, а более редкое чтение стоит дешевле: измените **Как часто читать метрики** в разделе **Дополнительные поля**.

| Облако | Цена |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $0.01 за 1 000 метрик, и каждая ключевая метрика ресурса — это одна метрика за чтение |
| Затраты AWS | Cost Explorer: $0.01 за запрос. Одно чтение затрат делает два запроса или чуть больше, обязательства — от десяти до шестнадцати в день, а «Затраты по ресурсам» — ещё несколько в день |
| Azure | Первые 1 000 000 чтений метрик в месяц для каждой подписки бесплатны, затем $0.01 за 1 000 |
| Google Cloud | Первые 1 000 000 прочитанных временных рядов в месяц бесплатны, затем $0.50 за миллион |
| Затраты Google Cloud | BigQuery берёт плату за запрос к вашему экспорту счетов: первый 1 ТиБ в месяц бесплатен, затем $6.25 за ТиБ |

Ключевые метрики пространства имён Service Bus или Event Hubs читаются для каждой его очереди, темы и концентратора событий, с разделением по измерению `EntityName`, тем же одним вызовом на пространство имён при каждом чтении: при чтении каждые 5 минут пространство имён с 50 очередями обходится в 12 вызовов в час, столько же, сколько пространство имён с одной очередью. Чтение берёт до 1 000 из них на пространство имён и сообщает, если их больше. Метрики каждой из них показываются на её странице в разделе [Очереди](/docs/telemetry/queues#azure-service-bus), распределённые так же, как их распределяет приёмник `azure_monitor` коллектора, а если этот приёмник тоже читает метрику очереди, сохраняются его значения, а значения подключения отбрасываются, так что ничего не считается дважды.

`Requests` у Container App читаются по одному разу на каждую категорию кода состояния, чтобы его страница отличала ответы 5xx, отдельным вызовом, который делят Container Apps одной подписки и региона: при чтении каждые 5 минут до 50 Container Apps обходятся в 12 вызовов в час сверх прежнего, столько же, сколько одно.

Метрики Azure Monitor читаются так, как Microsoft рекомендует при чтении множества ресурсов. Ресурсы одной подписки, одного региона и одного типа, которые читаются с одинаковыми метриками, используют общие вызовы `metrics:getBatch` до 50 ресурсов, каждый вызов запрашивает только те агрегаты, с которыми предоставляется каждая из его метрик, и в одном регионе подписки одновременно выполняется не больше 4 вызовов, а пока Azure сообщает, что занят, — меньше. Вызов, который Azure ограничивает, повторяется после паузы или через столько времени, сколько просит Azure, а метрика, для которой Azure был слишком занят, запрашивается снова в том же чтении и в следующем. Метрика, которую, по ответу Azure, он не предоставляет для ресурса, не запрашивается снова в течение суток. Ресурс, который Azure Monitor не может разрешить, тоже не запрашивается снова в течение суток, и чтение называет все такие ресурсы в одном предупреждении, а остальные ресурсы его пакета по-прежнему читаются, по одному, если Azure отклонил пакет. Azure Monitor не хранит метрик собственного сетевого интерфейса частной конечной точки, поэтому они для него никогда не запрашиваются. Для чтения пакетами нужна роль **Monitoring Reader** на самой подписке, которую выдаёт команда настройки: если у приложения она есть только на некоторых ресурсах, они читаются по одному, и чтение сообщает об этом. Над метриками ресурса на его странице указано, когда они были прочитаны в последний раз, а **Показать причину** перечисляет те, что не удалось прочитать, с ответом Azure.

Несколько ключевых метрик, которые Azure Monitor хранит с шагом не мельче пяти минут, например проверка работоспособности приложения App Service и хранилище учётной записи Azure Cosmos DB, читаются отдельным вызовом каждые 15 минут, по 3 точки за вызов: при чтении каждые 5 минут такой ресурс стоит на 4 вызова в час больше, а ресурс без них — не больше. Строка каждой из них на странице ресурса говорит, что она приходит каждые 5 минут; задайте монитору по такой метрике окно в 30 минут или больше. Между их вызовами ресурс хранит их последние значения, пока им не исполнится 40 минут, чтобы они не пропадали и не появлялись снова на его странице и в его состоянии, а на плитке каждой из них указано, насколько давно получено её значение. Приложение App Service с проверкой работоспособности оценивается по ней: **Деградация**, как только какой-либо экземпляр её не проходит, и **Неисправно**, как только её проходят меньше половины его экземпляров. Страница учётной записи Azure Cosmos DB начинается с размера её данных, размера её индекса и её документов. Несколько ключевых метрик Azure Monitor хранит с шагом в час, например занятую ёмкость учётной записи Azure Storage: они читаются раз в час, когда им уже 2 часа, и хранятся, пока им не исполнится 4 часа. Использование файловой системы приложения App Service, которое Azure Monitor хранит шестичасовыми периодами, поступает каждые 6 часов, через 12–18 часов после периода, который оно измеряет, и хранится, пока ему не исполнится 19 часов.

Использование памяти и дисков VM в Compute Engine — не собственные метрики Google Cloud: их передаёт изнутри VM [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation). OneUptime читает их с каждой VM, на которой он работает, и оценивает, насколько заполнены её память и самый заполненный диск; страница VM без него сообщает, что нужен агент, и ведёт на инструкции Google по его установке. Проект, ни на одной VM которого он не работает, опрашивается раз в час, а не при каждом чтении. Для VM, которая их передаёт, предлагаются ещё три рекомендованных монитора, каждый за 15 минут: её память на 95% и выше и любой из её дисков на 90% и выше и на 95% и выше. Инцидент каждого из них даёт команду `gcloud compute ssh`, которая показывает, что заполняет VM, для запуска в Google Cloud Shell. Для VM без агента не предлагается ни один из трёх.

Вкладка **Метрики** ресурса показывает на карточке **Другие метрики** остальные метрики, которые облако публикует для этого ресурса, когда вы нажимаете **Получить список метрик**, и это ничего не стоит. Нажмите **Добавить** у одной из них, и со следующего чтения она будет читаться вместе с ключевыми метриками — для этого ресурса или для всех ресурсов его типа, которые читает подключение, — чтобы по ней, как по ключевой метрике, можно было строить графики и настраивать оповещения; диалог заранее сообщает, сколько это добавит к счёту. Метрику с измерениями можно также добавить с разбивкой по одному из них, например по `ApiName` в Azure или по `AvailabilityZone` балансировщика нагрузки AWS: каждое значение станет отдельным рядом, не больше 10 на ресурс. Google Cloud выставляет счёт за каждый временной ряд, который возвращает чтение, поэтому OneUptime запрашивает только 10 самых активных значений каждого ресурса и каждый час проверяет, какие это значения. VM, которая начинает отправлять такую метрику, как только на ней заработает Ops Agent, читается со следующего чтения. Для метрики, значения которой Google Cloud не может ранжировать, самые активные значения каждый час ищутся среди всех значений, за которые Google Cloud выставляет счёт: диалог говорит об этом до добавления и учитывает их в стоимости. Если нажать **Удалить**, сначала будут перечислены мониторы, виджеты панелей, SLO и правила записи, которые читают эту метрику, каждый в виде ссылки, так как после её удаления они перестают получать новые данные. Если метрика добавлена для всех ресурсов своего типа, **Удалить** может вместо этого оставить её только для ресурсов, которые они читают, и остальные перестанут стоить денег. Для одного ресурса читается не больше 10 добавленных метрик, а для одного подключения — не больше 50; добавлять и удалять их могут Владельцы проекта и Администраторы проекта. Кроме того, каждый раздел метрик ресурса показывает, сколько ключевых метрик ресурс не передал за показанный диапазон времени: откройте это число, чтобы увидеть, с какого момента они не передаются, и вероятную причину — например, метрику передаёт только реплика или облако отказало в чтении — вместе со способом её устранить.

Две ключевые метрики, которые их облака выводят из употребления, больше не читаются: `ServerSideLatency` учётной записи Azure Cosmos DB, которую заменяют `ServerSideLatencyDirect` и `ServerSideLatencyGateway`, и `pubsub.googleapis.com/topic/send_message_operation_count` темы Pub/Sub, которую заменяет `pubsub.googleapis.com/topic/message_sizes_count`. Монитор Metrics, который читал одну из них, теперь читает то, что её заменяет, а **Недавние действия** на его странице **Обзор** говорят, что изменилось: монитор Cosmos DB читает задержку, которую передаёт его учётная запись, в прямом режиме или через шлюз, с теми же порогами, а монитор Pub/Sub читает опубликованные сообщения в минуту там, где читал операции публикации в секунду, поэтому каждый порог, сравниваемый с ней, в 60 раз больше прежнего. Проверьте критерии перенесённого монитора. Графики панели и метрика SLO переносятся так же. Монитор, который не удалось перенести, например монитор Pub/Sub, читающий публикации по коду ответа, по-прежнему получает свою метрику, и его **Обзор** говорит, что читать вместо неё; монитор учётной записи Cosmos DB, которая не сообщала ни одной из двух задержек, переносится в течение часа после того, как учётная запись сообщит одну из них.

## Что вы видите в OneUptime

- **Страница аккаунта.** В разделе **Облако → Аккаунты** обзор аккаунта считает его ресурсы по типу и региону и сообщает, когда подключение последний раз читало его. Вкладка **Ресурсы** перечисляет их, вкладка **Изменения** перечисляет, что в нём изменилось, начиная с новых, а вкладка **Топология** рисует его регионы, сети в них и то, что работает в каждой, с открытыми инцидентами и оповещениями на ресурсах, с которыми они связаны. На вкладке **Изменения** у изменения, которое внёс OneUptime AI, указано **OneUptime AI**, с инцидентом или оповещением, которое оно исправило (если они не приватные), тем, кто его одобрил, или пометкой, что оно применилось само, и ссылкой на его запись в разделе **Активность ИИ** аккаунта. Вкладка **Лента** показывает, как аккаунт попал в OneUptime, когда его ИИ-агент облака подключался или сбрасывался, и кто менял то, что OneUptime AI может в нём делать. Вид **Подключения** показывает, с чем связан каждый ресурс, вокруг него: сначала самые связанные ресурсы аккаунта, затем выбранный вами ресурс, ваш поиск или то, что требует внимания, а щелчок переносит ресурс в центр. **Открыть в топологии** на карточке **Связанные ресурсы** ресурса открывает его там.
- **Изменения ресурса.** Изменение хранится как событие изменения, привязанное к ресурсу, который оно изменило, и к его аккаунту, и отображается как отметка на графиках метрик ресурса вместе с его инцидентами и оповещениями. Графики, не отфильтрованные ни по одному ресурсу, не показывают журнал активности облачного аккаунта, чтобы загруженный аккаунт не вытеснял ваши развёртывания; события состояния провайдера на них остаются.
- **Инциденты и оповещения.** Свяжите облачный ресурс с монитором, инцидентом или оповещением в разделе их связанных ресурсов, и инциденты и оповещения ресурса появятся на его странице. Монитор веб-сайта, API, SSL, ping или порта, чей хост ведёт к конечной точке ресурса напрямую или через его DNS, показывает ресурс в разделе **Предлагаемые облачные ресурсы** на своей карточке **Связанные ресурсы**: нажмите **Связать ресурс**, чтобы связать его.
- **Состояние ресурса.** Каждое чтение сохраняет последнее значение ключевых метрик ресурса и оценивает их: ресурс показывает **Исправно**, **Деградация** или **Неисправно** с причиной, например проваленными проверками состояния или почти заполненным хранилищем, и **Не передаёт данные**, когда его метрики перестают поступать. **Облако → Обзор** и обзор аккаунта показывают, что требует внимания, самое срочное — первым. Страница ресурса начинается с показателей, по которым читают его вид, например ЦП, памяти, сети и дисков виртуальной машины, а показатель, которого не принесло последнее чтение, отмечен как **Не сообщено**. Чтение записывает состояние ресурса, как только оно меняется, а показатели на его странице — когда один из них уменьшается вдвое или удваивается или когда им исполняется 20 минут.
- **Рекомендованные мониторы.** Раздел **Рекомендации** аккаунта перечисляет мониторы, которые OneUptime рекомендует для его ресурсов, по типам ресурсов, с ресурсами, для которых предназначен каждый, и с числом тех, у кого он уже есть: добавьте монитор к одному ресурсу или сразу ко всем ресурсам этого типа, а боковое меню считает те, что ещё не настроены. Вкладка **Рекомендации** ресурса предлагает его собственные. Каждый монитор читает ключевые метрики, которые читает подключение, раз в 5 минут, за последние 30 минут в AWS и за последние 15 в Azure и Google Cloud, и связан со своим ресурсом. Подключение, которое читается реже, даёт каждому монитору более длинное окно, достаточное, чтобы оценить каждое значение, которое приносит чтение: при чтении раз в час — последние 2 часа. Монитор, созданный до смены интервала, сохраняет своё окно. Счётчик, например ошибок или ограниченных запросов, суммируется за это окно, поэтому аккаунт, который [передаёт метрики потоком](/docs/telemetry/cloud-streaming), и аккаунт, метрики которого читаются, оповещают одинаково, первый — раньше. Число дней до истечения сертификата, которое ACM публикует дважды в день, читается раз в час: его монитор читает последние 2 дня и оповещает, как только у сертификата остаётся 30 дней или меньше, или когда ACM перестаёт их публиковать, потому что срок сертификата истёк. Подключения экземпляра RDS сравниваются с 90% лимита подключений его класса и движка. Пока [событие обслуживания](/docs/scheduled-maintenance/creating-events) содержит ресурс, его мониторы не открывают инцидентов и оповещений. Приложению App Service с проверкой работоспособности предлагаются ещё два монитора, за последние 30 минут, так как Azure Monitor хранит его метрику с шагом в пять минут: один — когда экземпляр не проходит проверку, другой — когда её проходит меньше половины экземпляров; каждый инцидент даёт команду для Azure Cloud Shell, которая называет сбойный экземпляр.
- **Сколько стоят аккаунты.** **Облако → Расходы → Затраты** рисует расходы за каждый день и куда они уходят, **Облако → Расходы → Экономия** показывает способы тратить меньше, **Облако → Расходы → Бюджеты** предупреждает, прежде чем месяц, квартал или год обойдётся дороже, чем должен, а **Облако → Расходы → Прогноз** показывает, во что по прогнозу обойдутся ближайшие месяцы: [Затраты на облако и экономия](/docs/telemetry/cloud-costs).

## Действия по экономии

То же подключение может позволить OneUptime применять найденную экономию: ту, что одобряет владелец, ту, что применяет правило ИИ для экономии, и остановки по расписанию нерабочего времени ([Затраты и экономия в облаке](/docs/telemetry/cloud-costs#применение-экономии)). В разделе **Дополнительные поля** параметр **Действия по экономии** стоит в положении **Выключено**, пока вы не выберете другое, и команда в форме меняется соответственно:

| Действия по экономии | Что OneUptime может менять | Что добавляет команда |
| --- | --- | --- |
| **Выключено** | Ничего: подключение только читает. | Ничего |
| **Останавливать, запускать и очищать** | Останавливать и запускать экземпляры и базы данных, переводить том gp2 на gp3, удалять неподключённый диск после финального снимка и воссоздавать его из снимка, удалять старый снимок или неиспользуемый образ и освобождать неиспользуемый адрес | AWS: встроенная политика `OneUptimeSavingsActions` на роли или пользователе. Azure: настраиваемая роль **OneUptime Savings Actions** в каждой подписке. Google Cloud: настраиваемая роль `oneuptimeSavingsActions` в каждом проекте и включённый Compute Engine API |
| **Останавливать, запускать, очищать и менять размер** | Всё перечисленное, а также менять размер экземпляра или базы данных на рекомендованный, что перезапускает их | То же, с изменением размера |

Политика и роли разрешают эти действия и ничего больше:

| Облако | Останавливать, запускать и очищать | Менять размер |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

В AWS `ec2:CreateTags` разрешён только во время создания снимка или тома, чтобы пометить, что OneUptime создал для какого изменения. Ничего не меняется само: каждое изменение ждёт одобрения владельца, правила ИИ для экономии или расписания. Чтобы отозвать доступ, переведите **Действия по экономии** в **Выключено** и удалите политику или роль; изменение, запрошенное после этого, завершится ошибкой, объяснит причину и ничего не изменит.

## Разрешить ИИ устранять проблемы

OneUptime AI читает каждый подключённый аккаунт во время расследования, с доступом только для чтения, описанным выше. Чтобы он мог ещё и устранять проблемы, например перезапускать сервис, масштабировать его или откатывать, откройте аккаунт в разделе **Облако → Аккаунты** и выберите **Разрешить ИИ устранять проблемы** в карточке **ИИ-агент** на вкладке **Обзор**.

Диалог задаёт один вопрос, **Как далеко может заходить ИИ?**: **Сначала спрашивать меня**, вариант по умолчанию, когда OneUptime AI предлагает каждое исправление, а человек подтверждает его одним щелчком, или **Самостоятельно применять безопасные исправления**, когда безопасные изменения выполняются сами, а более рискованные по-прежнему ждут подтверждения. У всего остального есть безопасное значение по умолчанию в разделе **Дополнительные поля**. Затем диалог показывает одну команду, написанную для этого аккаунта: выполните её в AWS CloudShell, Azure Cloud Shell или Google Cloud Shell, войдя от имени того, кто может создавать роли в аккаунте. Команда создаёт роль, которая может вносить только включённые изменения, и запускает с ней ИИ-агент облака в вашем аккаунте. Агент сам подключается в течение нескольких минут, и диалог сообщает об этом: ничего вставлять обратно не нужно.

Команда содержит ключ, созданный только для агента этого аккаунта; он действует сутки, пока агент не подключится с ним: чтобы получить новый, откройте окно снова. Ключ получает только тот, кто может сбросить агента и редактировать аккаунт.

Для аккаунта AWS, найденного подключением, которое читает AWS Organization, диалог также спрашивает **Какие аккаунты?**: **Все аккаунты организации** одной командой в AWS CloudShell управляющего аккаунта настраивает агента в каждом из её аккаунтов, каждого со своим ключом и той же ролью с минимальными правами, и показывает, какие агенты подключились.

Агент работает весь месяц в вашем аккаунте и оплачивается через ваше облако по его прейскуранту. В Google Cloud он работает на собственной небольшой ВМ, в сети, которая ничего не пропускает внутрь; для проекта, где организация не разрешает ни одной ВМ внешний IP-адрес, выберите **Cloud Run** в поле **Где работает агент** в разделе **Дополнительные поля**:

| Облако | Что работает | Примерно |
| --- | --- | --- |
| AWS | Одна задача ECS Fargate на 0.25 vCPU и 0.5 GB и её публичный адрес IPv4 по ценам `us-east-1` | $13 в месяц |
| Azure | Одна реплика Container Apps на 0.25 vCPU и 0.5 GiB после ежемесячного бесплатного объёма подписки в 180 000 vCPU-секунд и 360 000 GiB-секунд | $14 в месяц |
| Google Cloud | Одна ВМ `e2-micro` в Compute Engine с её стандартным загрузочным диском на 10 GB и внешним адресом IPv4 по ценам `us-central1`. Бесплатный уровень Google Cloud покрывает одну ВМ `e2-micro` в месяц в `us-central1`, `us-west1` и `us-east1` | $10 в месяц |
| Google Cloud, в Cloud Run | Один экземпляр Cloud Run на 1 vCPU и 0.5 GiB с постоянно выделенным CPU, который занимает целый vCPU, после ежемесячного бесплатного уровня в 240 000 vCPU-секунд и 450 000 GiB-секунд | $45 в месяц |

Что агент может менять, как каждое изменение относится к уровню и отменяется и как читать его журналы: [ИИ-агенты инфраструктуры](/docs/ai/infrastructure-ai-agents#в-облачном-аккаунте).

## Устранение неполадок

:::details Проверка сообщает, что ключ или секрет не принят
Скопируйте всё, что вывела команда, и вставьте снова. Ключу, созданному минуту назад, может понадобиться минута, чтобы заработать. Истёкший секрет Azure тоже отклоняется: выполните команду снова.
:::

:::details Проверка выполняет вход, но не может читать
Выполните команду ещё раз: она выдаёт роли, которые нужны OneUptime. В AWS выполните команду, которую форма показывает для этого проекта: роль, созданная для другого проекта, доверяет внешнему ID того проекта, а не этого.
:::

:::details Роль пускает OneUptime без внешнего ID вашего проекта
Её политика доверия не требует внешний ID вашего проекта с условием `sts:ExternalId`, поэтому любой проект, знающий ARN роли, мог бы читать ваш аккаунт через OneUptime, и OneUptime не использует эту роль. Добавьте условие, которое показывает сообщение, в ту часть политики доверия, которая доверяет OneUptime, или выполните команду ещё раз и подключите роль, которую она выводит. При проверке подключения роль сразу проверяется заново, и как только проверка пройдена, чтения сразу начинают использовать роль; без проверки они перепроверяют её в течение часа.
:::

:::details Google Cloud не даёт команде создать ключ
Политика организации, `iam.disableServiceAccountKeyCreation`, может запрещать ключи сервисных аккаунтов. Попросите администратора вашей организации сделать исключение для проекта или [отправляйте метрики через собственный коллектор](/docs/telemetry/cloud-resources).
:::

:::details Ресурсы не появляются
Первое чтение получает список всех ресурсов аккаунта, независимо от того, отправляют ли они метрики. Если подключение не работает, кнопка **Показать ошибку** в разделе **Облако → Подключить** покажет, почему не удалось его последнее чтение.
:::

:::details Некоторых аккаунтов организации не хватает
Одно подключение читает до 50 аккаунтов, подписок или проектов, и каждое чтение сообщает, если их больше. Подключите остальные отдельным подключением.
:::

:::details У чтения есть предупреждения
Даже успешное чтение может что-то пропустить, например метрику, которую облако не вернуло для некоторых ресурсов, или очереди пространства имён сверх первых 1 000. Тогда в разделе **Облако → Подключить** статус подключения показывает, сколько предупреждений было у его последнего чтения: выберите их, чтобы прочитать каждое. Предупреждение о том, что Azure Monitor не смог разрешить некоторые ресурсы, называет их вместе с ответом Azure: у Azure Monitor нет их метрик, поэтому они запрашиваются снова только через сутки, а остальные читаются как обычно.
:::

## Что дальше

:::cards
- [Облачные ресурсы](/docs/telemetry/cloud-resources): Запустите вместо этого собственный OpenTelemetry Collector или передавайте метрики CloudWatch потоком.
- [Развёртывания и изменения](/docs/telemetry/change-events): Каждое изменение, которое записывает OneUptime, и как OneUptime AI их читает.
- [Монитор метрик](/docs/monitor/metrics-monitor): Оповещения по метрикам ресурса.
:::

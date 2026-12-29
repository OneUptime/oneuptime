# 连接云账户

在仪表板中连接 AWS 账户、Azure 订阅或 Google Cloud 项目，OneUptime 会列出其中的每个资源，读取它们的关键指标并说明每个资源的状况，记录它们发生了哪些变更以及你的云提供商对它们健康状况的说明，并读取账户的成本以及降低成本的方法。你只需在云自带的浏览器终端中运行一条命令，再粘贴它的输出：无需运行采集器，也无需安装任何东西。

:::cards
- [Amazon Web Services](#amazon-web-services): OneUptime 登录所用的 IAM 角色，或一个访问密钥。
- [Microsoft Azure](#microsoft-azure): 具有 Monitoring Reader 和 Cost Management Reader 角色的应用。
- [Google Cloud](#google-cloud): 具有六个只读角色的服务账号。
- [OneUptime 读取什么](#oneuptime-读取什么): 资源、指标、变更、健康事件和成本，多久读取一次，以及读取它们的费用是多少。
- [云成本与节省](/docs/telemetry/cloud-costs): 每个账户的成本、减少支出的方法，以及会发出警报的预算。
- [流式传输 CloudWatch 指标和日志](/docs/telemetry/cloud-streaming): 通过 Amazon Data Firehose，在几分钟内获得每个指标以及 CloudWatch Logs。
- [流式传输 Azure Monitor 指标和日志](/docs/telemetry/cloud-streaming-azure): 几分钟内获得关键指标和资源日志，从你订阅中的事件中心读取。
- [流式传输 Google Cloud 日志](/docs/telemetry/cloud-streaming-google-cloud): 每条日志一写入就通过 Pub/Sub 推送。
- [数据安全](#数据安全): 该连接让数据安全可以读取什么，以及每个级别会给命令添加什么。
- [节省操作](#节省操作): 让 OneUptime 执行你所批准节省的最小访问权限。
- [让 AI 修复问题](#让-ai-修复问题): 再运行一条命令，OneUptime AI 就能修复它发现的问题。
:::

## 工作原理

```mermaid title="从你的云到云资源"
flowchart TB
    cmd["在云的终端中<br/>运行一条命令"] --> access["只读访问权限"]
    access --> ou["OneUptime 每隔<br/>几分钟读取一次"]
    ou --> res["云资源"]
    ou --> met["指标"]
    ou --> chg["变更和<br/>健康事件"]
```

- **访问权限只能读取。** 命令创建的访问权限只读取你的资源及其配置、它们的指标、发生的变更、提供商的健康事件和账户的成本，不做其他任何事：在 AWS 上是下面列出的操作，在 Azure 上是 **Monitoring Reader** 和 **Cost Management Reader** 角色，以及全局管理员授予时的 **Reservations Reader** 和 **Savings plan Reader**，在 Google Cloud 上是六个查看者角色。OneUptime 从不通过它读取数据或机密：只有当你允许 AI 读取账户的日志时，才会读取日志行；只有当你为 [数据安全](#数据安全) 开启了内容样本时，才会读取这些样本。删除它即可切断 OneUptime 的访问。
- **OneUptime 按计划读取。** 除非你在连接时选择其他间隔，Azure 和 Google Cloud 每 5 分钟读取一次，AWS 每 10 分钟读取一次。每次读取还会记录自上次以来的变更，并且每 30 分钟会有一次读取重新列出所有资源。
- **日志还需要多走一步。** 没有哪个云允许像读取指标那样读取它的日志：日志通过你在云中设置的流传入，并由你的云计费。账户连接后，OneUptime 会说明它采集哪些内容，并提供 **设置日志**；在 **云 → 连接** 中，每个连接的 **日志** 一行会说明其日志是否到达，在日志到达之前，旁边会显示 **设置日志**。
- **每个资源都有自己的页面。** 资源会显示在 **云 → 所有资源** 中，带有其健康状况、关键指标、负责人和标签。已列出资源的页面还会显示它的 **相连的资源**（它运行在什么里面，什么向它发送流量）、它的端点、标签和设置，以及它的 **事件**、**警报** 和 **更改**。在列表中搜索 IP 地址或主机名，或其中的一部分，即可查看是哪个资源在上面应答。
- **每个账户都有自己的页面。** 账户会显示在 **云 → 账户** 中，带有按类型和区域划分的资源、它们的 **成本**、它们的 **更改**，以及显示其资源如何相互关联的 **拓扑**。
- **云从它的概览打开。** **云 → 概览** 列出需要关注的资源及原因、账户本月的成本，以及你的云认为可以节省的金额。[云成本与节省](/docs/telemetry/cloud-costs) 说明成本、节省和预算是如何读取的。如果你的账户在托管应用平台上运行应用，**应用平台** 卡片会统计其环境和应用，每个计数都会在应用平台中打开对应列表，并已按这些账户筛选。
- **OneUptime AI 会读取发生的变更。** 对关联到云资源的事件或警报的调查，会先读取该资源的变更，并在开始时重新读取账户的活动日志。

## 开始之前

- **项目所有者、项目管理员或云管理员。** 只有他们可以连接、测试和编辑云账户。
- **你的云的终端**（AWS CloudShell、Azure Cloud Shell 或 Google Cloud Shell），并以可以创建 IAM 角色或用户、应用注册或服务账号的身份登录。

## Amazon Web Services

:::steps
### 打开 AWS 表单

前往 **云 → 连接**，然后选择 **Amazon Web Services**。

### 在 AWS CloudShell 中运行命令

选择 OneUptime 的登录方式。推荐使用 **IAM 角色**：不存储任何机密，你可以随时删除该角色。表单会显示为你的项目编写的命令：它会创建一个以你项目的外部 ID 信任 OneUptime 的 AWS 账户的角色，并输出该角色的 ARN。

在 **读取范围** 中，选择此账户或你的 AWS Organization 中的每个账户。在组织的管理账户中运行组织的命令：它会添加一个 StackSet，把同一个角色放进每个账户（现有的账户和之后加入的账户），并让管理账户的角色列出这些账户。一个连接最多读取 50 个账户。

无法使用角色时，请使用 **访问密钥**：它只读取自己的账户。以下命令会创建一个具有相同权限的用户，并输出其密钥：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### 粘贴 AWS 命令的输出

将命令输出的全部内容粘贴到 **命令的输出** 中。OneUptime 会从中找出角色的 ARN，或访问密钥 ID 及其机密。

### 测试并连接 AWS

此步骤打开时，OneUptime 会测试连接：它会登录，统计找到的资源，并说明读取它们的费用。选择 **连接** 即可保存。
:::

该角色和用户只能做以下这些事：

| OneUptime 的用途 | 操作 |
| --- | --- |
| 找到上报指标的资源，并读取它们的指标 | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| 为每个资源命名并读取其标签 | `tag:GetResources`, `iam:ListAccountAliases` |
| 通过 Cloud Control 列出每个资源及其配置 | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| 读取发生的变更：账户的管理事件 | `cloudtrail:LookupEvents` |
| 读取 AWS 自己针对该账户的健康事件 | `health:DescribeEvent*` |
| 从 Cost Explorer 读取账户的成本 | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| 从 Cost Optimization Hub 读取减少支出的方法 | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| 在调查期间读取资源的当前状态和最近的事件 | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| 在调查期间读取账户的配额 | `servicequotas:ListServiceQuotas` |
| 读取日志行，仅当你允许 AI 读取账户的日志时 | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| 从组织的管理账户列出组织的账户 | `organizations:ListAccounts` |

`apigateway:GET` 只允许用于 API 自身的定义，从不用于它们的密钥，并且只有管理账户的角色可以列出组织的账户。Cost Explorer 的读取作为三个 `Get` 操作系列获得允许，分别针对成本、Savings Plans 和预留，它们不会更改任何内容：角色和用户都不能购买、续订或退还承诺。AWS Health 只响应使用 Business、Enterprise On-Ramp 或 Enterprise 支持计划的账户：没有这类计划时，OneUptime 会在一天后再次询问。

OneUptime 会列出每个区域中的 EC2 实例和卷、VPC、子网和安全组、NAT 网关、Auto Scaling 组、负载均衡器（Application、Network、Gateway 和 Classic）、EKS 集群、ECS 集群和服务、Lambda 函数、RDS 数据库、ElastiCache、SQS 队列、SNS 主题、DynamoDB 表、Kinesis 数据流、Step Functions 状态机、API Gateway API、EFS 文件系统、OpenSearch 域、App Runner 服务、Elastic Beanstalk 环境、WAF Web ACL、Network Firewall 防火墙、Cognito 用户池、AppSync GraphQL API 和 SageMaker 端点，并附上它们的标签；CloudFront 分配及其 Web ACL 只在 us-east-1 中列出一次，Global Accelerator 加速器只在 us-west-2 中列出一次。它还会记录它们之间的连接：每个资源所在的子网和 VPC 以及保护它的安全组、每个负载均衡器把流量发往何处，以及每个 EKS 集群的网络和节点实例。在 OneUptime 列出某种类型之前创建的角色仍会被读取，只是不含该类型，也不会显示警告：再次运行命令即可同时列出该类型，例如子网、安全组和 EKS 集群，或之后新增的 Web ACL、防火墙、加速器、用户池、GraphQL API 和端点，它们随后会在报告指标之前就被列出。

只有当角色的信任策略以命令写入的 `sts:ExternalId` 条件要求你项目的外部 ID 时，OneUptime 才会登录该角色。在通过角色读取任何内容之前，以及之后每天，OneUptime 都会用一个不属于任何项目的外部 ID 登录一次：AWS 拒绝这次登录即为通过，因此无论有多少台 OneUptime 服务器读取该角色，角色的 CloudTrail 大约每天只会显示一次来自 OneUptime 的 `AccessDenied`。允许这次登录通过的角色，会让任何知道其 ARN 的项目通过 OneUptime 读取你的账户，因此 OneUptime 会拒绝该角色，不通过它读取任何内容，并说明要添加哪个条件。

> [!NOTE]
> 在自托管的 OneUptime 上，**IAM 角色** 方式需要 OneUptime 自己的、可以调用 `sts:AssumeRole` 的 AWS 身份：服务器运行时使用的 IAM 角色（在 Amazon EKS 上是其 Pod 的角色，在 Helm Chart 的 `serviceAccount.annotations` 中设置；在 Amazon ECS 上是其任务角色；在 Amazon EC2 上是其实例配置文件），或者 `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` 和 `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY` 中某个 IAM 用户的密钥，设置了密钥时总是使用密钥。两者都没有时，表单会提供 **访问密钥**。

## Microsoft Azure

:::steps
### 打开 Azure 表单

前往 **云 → 连接**，然后选择 **Microsoft Azure**。

### 在 Azure Cloud Shell 中运行命令

该命令会在你当前的订阅上创建一个具有 **Monitoring Reader** 和 **Cost Management Reader** 角色的应用，尝试在租户上授予它 **Reservations Reader** 和 **Savings plan Reader**，以列出租户的预留和节省计划，只有拥有提升访问权限的全局管理员才能授予（对其他人，它会说明未授予并继续），然后输出应用的详细信息以及其机密的到期日期：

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

在 **读取范围** 中改为选择租户中的每个订阅，角色就会授予租户的根管理组：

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

### 粘贴 Azure 命令的输出

将命令输出的全部内容粘贴到 **命令的输出** 中。OneUptime 会从中找出 `tenant`、`appId`、`password` 和到期日期。

### 测试并连接 Azure

此步骤打开时，OneUptime 会测试连接。选择 **连接** 即可保存。
:::

要用同一个应用读取更多订阅，请在每个订阅上为它授予这两个角色：

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

除非你在 **订阅** 中列出一些订阅，否则 OneUptime 会读取该应用可以读取的每个订阅，最多 50 个。应用的机密会在到期日停止工作：从到期前 30 天起，每次读取都会对此发出提醒。再次运行该命令并粘贴它的输出，即可为它换一个新的机密。已保存的凭据只会发送到输入它时所针对的地址：更改租户或其所属的云时会要求再次输入。

OneUptime 会列出每个订阅中它读取指标的每种类型的资源，并附上它们的标签、区域和资源组，还会列出每个虚拟网络的子网以及每个网络安全组及其规则。它还会记录它们之间的连接：每个虚拟机、网络接口和规模集所在的子网和虚拟网络，以及在其接口和子网上保护它的网络安全组、每个负载均衡器和应用程序网关把流量发往何处，以及每个 AKS 集群的网络和节点规模集。**Monitoring Reader** 可以读取所有这些内容，因此无需再授予其他权限。

## Google Cloud

:::steps
### 打开 Google Cloud 表单

前往 **云 → 连接**，然后选择 **Google Cloud**。

### 在 Google Cloud Shell 中运行命令

在要监控的项目中运行它。它会启用 OneUptime 读取的 API，创建一个具有 **Monitoring Viewer**、**Cloud Asset Viewer**、**Logs Viewer**、**Service Health Viewer**、**BigQuery Job User** 和 **Compute Recommender Viewer** 角色的服务账号，并输出其密钥：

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

在 **读取范围** 中改为选择组织中的每个项目，角色就会授予该项目所在的组织：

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

### 粘贴密钥

粘贴命令输出的全部内容。OneUptime 会读取密钥自身所属的项目，并加密存储密钥。

### 测试并连接 Google Cloud

此步骤打开时，OneUptime 会测试连接。选择 **连接** 即可保存。
:::

要用同一个服务账号读取更多项目，请在每个项目中为它授予这些角色，并在 **项目** 中列出它们：

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

除非你在 **项目** 中列出一些项目，否则组织的连接最多读取其 50 个项目。

OneUptime 会列出每个项目中的 Compute Engine 实例、VPC 网络、子网和防火墙规则、负载均衡器及其转发规则和后端服务、Cloud Storage 存储桶、GKE 集群、Cloud SQL、Memorystore 和 Spanner 实例、Cloud Run 服务、Cloud Functions，以及 Pub/Sub 主题和订阅，并附上它们的标签、区域和可用区。它还会记录它们之间的连接：实例所在的子网和网络以及适用于它的防火墙规则、每个负载均衡器把流量发往何处，以及每个 GKE 集群的网络和节点虚拟机。Cloud Asset API 未开启的项目仍会连接，并显示一条警告，给出开启它的命令：`gcloud services enable cloudasset.googleapis.com`。

Google Cloud 没有提供项目成本的 API：OneUptime 从你的结算账户导出到 BigQuery 的数据中读取成本，只要你在 **账单导出表** 中填入它的表即可。[云成本与节省](/docs/telemetry/cloud-costs#google-cloud) 说明了具体做法。

## 数据安全

同一个连接还可以让 [数据安全](/docs/data-security/index) 读取账户的数据存储：它的存储桶、数据库和数据仓库。在 **更多字段** 下，**数据安全** 默认为 **关闭**，直到你另行选择；表单显示的命令会随之变化：

| 数据安全 | 数据安全可以读取什么 | 命令添加了什么 |
| --- | --- | --- |
| **关闭** | 不读取账户中的任何数据存储 | 无 |
| **仅配置** | 谁可以访问每个数据存储，以及它如何加密、备份和记录日志。从不读取数据。 | 在 AWS 上，添加第二个由读取操作组成的内联策略 `OneUptimeDataSecurity`。在 Azure 和 Google Cloud 上不添加任何内容：**Monitoring Reader** 和 **Cloud Asset Viewer** 已经能读取这些信息。 |
| **配置和内容样本** | 上述内容，以及对象和行的样本，用于在其中查找敏感数据 | 在 AWS 上，同一策略再加上 `s3:ListBucket`、`s3:GetObject` 和仅限通过 S3 使用的 `kms:Decrypt`。在 Azure 上，添加 **Storage Blob Data Reader**。在 Google Cloud 上，添加 `roles/storage.objectViewer` 和 `roles/bigquery.dataViewer`。 |

在 AWS 上，角色的命令会多用一行来添加该策略。在内容级别下，这一行是：

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM 把一个用户自身的内联策略总长度限制在 2,048 个字符以内，因此使用 **访问密钥** 时，该策略会放在用户所加入的组 `OneUptimeDataSecurity` 上：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

在 Azure 上，内容级别会在与 **Monitoring Reader** 相同的范围上添加 **Storage Blob Data Reader**：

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

在 Google Cloud 上，它会添加这两个角色：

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

较低级别的命令会用较低级别的策略替换 AWS 策略。**关闭** 不添加任何内容，因此之前的命令所授予的权限会保留，直到你删除它们：AWS 上的 `OneUptimeDataSecurity` 策略（使用 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity` 删除），以及 Azure 和 Google Cloud 上内容级别的角色。无论哪种情况，数据安全都会立即停止读取：它只读取连接的级别所允许的内容。[设置数据安全](/docs/data-security/setup) 列出了该策略的每个操作，以及数据安全会保留所读取内容中的哪些部分。

## 安全案例检查

在 AWS 上，同一个连接还可以让 [安全案例](/docs/telemetry/security-cases#oneuptime-如何检查一个步骤) 检查攻击对 IAM 用户或角色所做的更改已被撤销：它创建的访问密钥、它设置的控制台密码、它附加或写入的策略、它把用户加入的组、它启用的 MFA 设备、它创建的用户或角色，以及它为角色设置的信任策略。在 **更多字段** 下，**安全案例检查** 默认为 **关闭**，直到你将其开启；表单显示的命令会随之变化。每个操作都只读取，且没有一个读取机密：读取访问密钥的 ID 及其是否处于活动状态，但从不读取密钥本身；读取控制台密码已设置这一事实，但从不读取密码本身。内联策略的文档写明该策略授予什么权限，只对攻击写入的策略读取，以便区分它的文档和有人放回的文档。攻击写入的文档若超过 OneUptime 从 CloudTrail 事件中保留的 1,000 个字符，就会借助每个连接为读取发生的变更而拥有的 `cloudtrail:LookupEvents`，从账户的 CloudTrail 事件历史记录中重新完整读取。

| 案例对其 CloudTrail 事件中提到的每个用户和角色读取什么 | 操作 |
| --- | --- |
| 该用户，或它已不存在 | `iam:GetUser` |
| 它的访问密钥，以及每个密钥是否处于活动状态 | `iam:ListAccessKeys` |
| 它是否有控制台密码，以及从何时起 | `iam:GetLoginProfile` |
| 它的托管策略、它的内联策略的名称，以及攻击写入的内联策略的文档 | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| 它所在的组 | `iam:ListGroupsForUser` |
| 它的 MFA 设备 | `iam:ListMFADevices` |
| 角色、其信任策略信任的对象，或角色已不存在 | `iam:GetRole` |
| 角色的托管策略、其内联策略的名称，以及攻击写入的内联策略的文档 | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

角色的命令会多用一行添加一个单独的内联策略 `OneUptimeSecurityCaseChecks`，组织的 StackSet 会把它放进每个账户的角色中：

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

使用 **访问密钥** 时，该策略会放在用户所加入的同名组 `OneUptimeSecurityCaseChecks` 上：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

案例只通过能到达更改所在账户的连接读取更改，并且不会通过 **安全案例检查** 为 **关闭** 的连接向 IAM 询问任何内容：它会列出这些更改，由你来确认，并提示你将其开启。**关闭** 不添加任何内容，因此之前的命令所授予的权限会保留，直到你使用 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks` 删除它。在该设置读取角色之前运行的命令只授予读取用户的权限，在它读取内联策略的文档之前运行的命令则不授予读取任何文档的权限：请再次运行该连接的命令；在你这样做之前，案例会列出这些更改，由你来确认，并提示你运行它。

## OneUptime 读取什么

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| 资源 | 你使用的每个区域中 OneUptime 所知类型的每个资源，来自 Cloud Control | 订阅中的每个资源，来自 Resource Graph | 项目中的每个资源，来自 Cloud Asset Inventory |
| 指标 | 每项服务的关键指标，例如实例的 CPU、网络和状态检查 | 每个资源最多 20 个关键指标 | 每种资源类型的关键指标 |
| 变更 | CloudTrail 管理事件 | 活动日志的管理事件 | Admin Activity 审核日志 |
| 健康事件 | AWS Health | Service Health 和 Resource Health | Service Health |
| 成本 | 每天的成本，包括计费成本、摊销成本和净成本，按服务和区域，开启“按资源的成本”后还按资源，来自 Cost Explorer | 每天的成本，包括实际成本和摊销成本，按资源和服务，来自 Cost Management | 每天的成本，含与不含抵扣额度，按服务、区域和资源，来自你导出到 BigQuery 的结算数据 |
| 减少支出的方法 | Cost Optimization Hub | Azure Advisor | Recommender |
| 承诺 | Savings Plans 和预留实例：覆盖了多少以及使用了多少，来自 Cost Explorer，以及每项的结束时间，来自 Cost Explorer 和 Savings Plans API | 节省计划和预留：覆盖了什么，来自 Cost Management，以及每项的结束时间，通过 Reservations Reader 和 Savings plan Reader | 承诺使用折扣：覆盖了什么，来自你导出到 BigQuery 的结算数据，以及 Compute Engine 每项承诺的结束时间，来自 Cloud Asset Inventory |
| 读取间隔 | 10 分钟 | 5 分钟 | 5 分钟 |
| 已删除的资源 | 完整列表中不再有它时归档 | 完整列表中不再有它时归档 | 完整列表中不再有它时归档 |

每次读取都会从上一次停止的地方继续，因此每个数据点和每项变更只写入一次。在安全事件中开启 **云审计日志** 后，同样的读取也会把账户的审计日志保存为 [安全事件](/docs/telemetry/security-events#读取云账户的审计日志)。新连接的首次读取会在一分钟内开始，指标回溯一小时，变更回溯 2 小时；暂停之后，一次读取对大多数指标最多回溯 6 小时，对变更最多回溯 24 小时。只上报指标、且不在任何列表中的资源，会在 7 天没有指标后归档。 When OneUptime can't read an account, because its secret ran out or a role was taken away, its resources stay, as **Not reporting**: only the days in which the account is read count. When you delete a connection or turn it off, its resources are archived 7 days later. 成本每天读取两次，减少支出的方法和承诺每天读取一次。

OneUptime 发出的调用会按你的云的价格计入你的云账户。列出资源、读取变更和健康事件、读取减少支出的方法以及读取 Azure 的成本都不收费；读取指标收费，读取 AWS 和 Google Cloud 的成本也收费。测试会估算它找到的内容的费用，降低读取频率可以减少费用：在 **更多字段** 中修改 **指标读取间隔**。

| 云 | 价格 |
| --- | --- |
| AWS | CloudWatch `GetMetricData`：每 1,000 个指标 $0.01，每个资源的每个关键指标每次读取计为一个指标 |
| AWS 成本 | Cost Explorer：每个请求 $0.01。每次读取成本会发出两个或稍多几个请求，承诺每天十到十六个，“按资源的成本”每天再多几个 |
| Azure | 每个订阅每月的前 1,000,000 次指标读取免费，之后每 1,000 次 $0.01 |
| Google Cloud | 每月读取的前 1,000,000 个时间序列免费，之后每百万个 $0.50 |
| Google Cloud 成本 | BigQuery 对结算导出的查询收费：每月前 1 TiB 免费，之后每 TiB $6.25 |

Service Bus 或 Event Hubs 命名空间的关键指标会按 `EntityName` 维度拆分，为它的每个队列、主题和事件中心读取，每次读取仍然只对每个命名空间调用一次：每 5 分钟读取一次时，有 50 个队列的命名空间每小时调用 12 次，与只有一个队列的命名空间相同。每次读取每个命名空间最多读取 1,000 个，超出时会说明。每一个的指标都显示在 [队列](/docs/telemetry/queues#azure-service-bus) 下它自己的页面上，归属方式与 Collector 的 `azure_monitor` 接收器相同；如果该接收器也读取某个队列的同一指标，则保留它的值并舍弃连接的值，因此不会重复计数。

Container App 的 `Requests` 按状态码类别分别读取，以便其页面区分 5xx 响应；它们使用单独的一次调用，由同一订阅和区域的 Container Apps 共享：每 5 分钟读取一次时，最多 50 个 Container Apps 每小时多调用 12 次，与只有一个时相同。

Azure Monitor 的指标按 Microsoft 为读取大量资源推荐的方式读取。以相同指标读取的同一订阅、区域和类型的资源共用最多 50 个资源的 `metrics:getBatch` 调用，每个调用只请求其中每个指标都支持的聚合，一个订阅的每个区域中同时最多运行 4 个调用，在 Azure 表示繁忙期间更少。被 Azure 限流的调用会在等待后，或在 Azure 要求的时间后重新发送；Azure 过于繁忙而未能响应的指标会在同一次读取和下一次读取中再次请求。Azure 表示不为某个资源提供的指标，一天内不再请求。Azure Monitor 无法解析的资源同样一天内不再请求，一次读取会在一条警告中列出所有此类资源，而同一批中的其他资源仍会读取，如果 Azure 拒绝了整批，则逐个读取。Azure Monitor 不保存专用终结点自身网络接口的指标，因此从不为其请求指标。批量读取需要订阅本身的 **Monitoring Reader** 角色，设置命令会授予该角色：如果应用只在部分资源上拥有该角色，这些资源会逐个读取，读取结果会说明这一点。资源页面在其指标上方显示上次读取的时间，**显示原因** 会列出未能读取的指标以及 Azure 的回复。

少数关键指标在 Azure Monitor 中最细只保留五分钟粒度，例如 App Service 应用的健康检查和 Azure Cosmos DB 帐户的存储，它们每 15 分钟用单独一次调用读取，每次调用读取 3 个数据点：每 5 分钟读取一次时，这样的资源每小时多花 4 次调用，没有这类指标的资源不会多花。资源页面上，每个这类指标的行都会注明每 5 分钟一个值；为这类指标设置监视器时，请使用 30 分钟或更长的时间窗口。在两次调用之间，资源会保留这些指标的最新值，直到它们满 40 分钟，因此这些值不会在资源页面和健康状况中时有时无，每个指标的卡片都会注明其值是多久之前的。设置了健康检查的 App Service 应用按该健康检查判断：只要有一个实例未通过即为 **性能下降**，通过的实例不到一半即为 **不健康**。Azure Cosmos DB 账户的页面首先显示其数据大小、索引大小和文档数。Azure Monitor 还以一小时为粒度保存少数关键指标，例如 Azure Storage 帐户的已用容量：它们每小时读取一次，读取时已有 2 小时，并保留到满 4 小时为止。App Service 应用的文件系统使用量由 Azure Monitor 以六小时为粒度保存：它每 6 小时到达一次，在其衡量的周期之后 12 到 18 小时到达，并保留到满 19 小时为止。

Compute Engine VM 的内存和磁盘使用率不是 Google Cloud 自己的指标：它们由 VM 内部的 [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) 报告。OneUptime 从每台运行它的 VM 读取这些指标，并判断内存和最满的磁盘有多满；没有它的 VM 的页面会说明需要该代理，并链接到 Google 的安装说明。没有任何 VM 运行它的项目每小时询问一次，而不是每次读取都询问。上报这些指标的 VM 还会获得三个推荐的监视器，均按 15 分钟判断：内存达到 95% 或以上，以及任一磁盘达到 90% 或以上和 95% 或以上。每个监视器的事件都会给出 `gcloud compute ssh` 命令，在 Google Cloud Shell 中运行即可查看是什么占满了 VM。没有该代理的 VM 不会获得这三个监视器中的任何一个。

在资源的 **指标** 选项卡中选择 **列出指标** 后，**更多指标** 下会列出它所在的云为它发布的其他指标，列出不收费。**添加** 会从下一次读取开始，将其中一个指标与关键指标一起读取，可以只为该资源读取，也可以为连接读取的所有同类型资源读取，以便像关键指标一样为它绘制图表并设置警报；对话框会先说明这会让账单增加多少。带有维度的指标还可以按其中一个维度拆分后添加，例如 Azure 的 `ApiName` 或 AWS 负载均衡器的 `AvailabilityZone`，每个值各成一个序列，每个资源最多 10 个。Google Cloud 会对每次读取返回的每个时间序列计费，因此 OneUptime 只请求每个资源最活跃的 10 个值，并每小时确认一次是哪些值。VM 一旦运行 Ops Agent 并开始上报这类指标，就会从下一次读取起被读取。对于 Google Cloud 无法为其值排序的指标，每小时会从所有值中找出最活跃的值，Google Cloud 会对这些值全部计费：对话框会在添加前说明这一点，并将其计入费用。**移除** 会先列出读取该指标的监视器、仪表板小部件、SLO 和记录规则，每一项都附有链接，因为指标移除后它们将不再获得新数据。对于为所有同类型资源添加的指标，**移除** 也可以改为仅为它们读取的资源保留该指标，其余资源就不再产生费用。每个资源最多读取 10 个已添加的指标，每个连接最多 50 个，项目所有者和项目管理员可以添加和移除它们。资源指标的每个部分还会统计该资源在所显示的时间范围内未上报的关键指标：点开这个计数，即可看到它们从何时起未上报，以及可能的原因，例如只有副本才会上报的指标，或被云拒绝的读取，并附上解决方法。

两个已被其云弃用的关键指标不再读取：Azure Cosmos DB 账户的 `ServerSideLatency`，由 `ServerSideLatencyDirect` 和 `ServerSideLatencyGateway` 取代；Pub/Sub 主题的 `pubsub.googleapis.com/topic/send_message_operation_count`，由 `pubsub.googleapis.com/topic/message_sizes_count` 取代。读取其中之一的 Metrics 监视器现在读取取代它的指标，其 **概览** 上的 **最近活动** 会说明改了什么：Cosmos DB 监视器以相同的阈值读取其账户上报的延迟（direct 或 gateway 模式），Pub/Sub 监视器读取每分钟发布的消息，而不再读取每秒的发布操作，因此与之比较的每个阈值都变为原来的 60 倍。请检查已迁移监视器的标准。仪表板的图表和 SLO 的指标也以同样的方式迁移。对于无法迁移的监视器（例如按响应代码读取发布的 Pub/Sub 监视器），仍会为它读取其指标，其 **概览** 会说明应改为读取什么；两种延迟都未上报过的 Cosmos DB 帐户的监视器，会在帐户上报其中之一后的一小时内迁移。

## 你在 OneUptime 中看到的内容

- **账户的页面。** 在 **云 → 账户** 下，账户的概览会按类型和区域统计其资源，并说明某个连接上次读取它的时间。它的 **资源** 会列出这些资源，它的 **更改** 会按从新到旧列出其中发生的变更，它的 **拓扑** 会绘制它的区域、其中的网络以及每个网络中运行的内容，并在关联的资源上显示未关闭的事件和警报。在 **更改** 中，OneUptime AI 所做的更改会标为 **OneUptime AI**，并附上它修复的事件或警报、批准者（或说明它是自动执行的），以及指向账户 **AI 活动** 中对应条目的链接。它的 **动态** 会记录该账户如何来到 OneUptime、它的云 AI 代理何时连接或被重置，以及谁更改了 OneUptime AI 在其中可以做什么。**连接** 视图会在每个资源周围画出它连接到的内容：起初是账户中连接最多的资源，然后是你选择的资源、你的搜索或需要关注的内容，点击即可将某个资源移到中间。在资源的 **相连的资源** 卡片中点击 **在拓扑中打开**，即可在那里打开它。
- **资源的变更。** 一项变更会保存为一个变更事件，关联到它所变更的资源和该资源的账户，并与资源的事件和警报一起，以标记的形式绘制在资源的指标图表上。未筛选到任何资源的图表不会显示云账户的活动日志，这样繁忙的账户就不会挤掉你的部署；提供商的健康事件仍会保留在这些图表上。
- **事件和警报。** 在监视器、事件或警报的关联资源中关联一个云资源，它的事件和警报就会列在该资源的页面上。如果网站、API、SSL、ping 或端口监视器的主机直接或通过 DNS 指向某个资源的端点，该监视器的 **已关联资源** 卡片会在 **建议的云资源** 下列出该资源：选择 **关联资源** 即可关联它。
- **资源的健康状况。** 每次读取都会保存资源关键指标的最新值并加以判断：资源会显示 **健康**、**性能下降** 或 **不健康**，并附上原因，例如状态检查失败或存储快满，指标停止时会显示 **未上报**。**云 → 概览** 和账户的概览会列出需要关注的内容，最紧急的排在最前。资源页面以其类型所依据的数字开头，例如虚拟机的 CPU、内存、网络和磁盘；上次读取未带回的数字显示为 **未报告**。资源的健康状况一有变化，读取就会立即写入；页面上的数字在其中某个减半或翻倍时，或写入已满 20 分钟时写入。
- **推荐的监视器。** 账户的 **建议** 按资源类型列出 OneUptime 为其资源推荐的监视器，以及每个监视器适用的资源和已有多少资源设置了它：可以将其添加到单个资源，或一次添加到同类型的所有资源，侧边菜单会统计仍待设置的数量。资源自己的 **建议** 选项卡会提供它自己的监视器。每个监视器每 5 分钟读取一次连接所读取的关键指标，在 AWS 上读取最近 30 分钟、在 Azure 和 Google Cloud 上读取最近 15 分钟的数据，并关联到其资源。读取间隔更长的连接会为每个监视器设置更长的窗口，足以判断每次读取带来的每个值：每小时读取一次时为最近 2 小时。在间隔更改之前创建的监视器会保留其窗口。计数（例如错误或被限流的请求）会在该时间窗口内汇总，因此[以流式方式传输指标](/docs/telemetry/cloud-streaming)的账户与被读取的账户会以相同方式警报，流式传输的账户会更早警报。ACM 每天发布两次的证书剩余天数每小时读取一次：其监视器读取最近 2 天的数据，在证书剩余 30 天或更少时，或在证书过期、ACM 停止发布时警报。RDS 实例的连接数会与其实例类和引擎连接上限的 90% 进行比较。当[维护事件](/docs/scheduled-maintenance/creating-events)包含某个资源时，其监视器不会创建事件或警报。设置了健康检查的 App Service 应用还会再获得两个推荐，读取最近 30 分钟，因为 Azure Monitor 以五分钟粒度保存其指标：一个针对某个实例未通过健康检查，另一个针对通过的实例不到一半；每个事件都会给出在 Azure Cloud Shell 中运行的命令，指出未通过的实例。
- **账户的成本。** **云 → 支出 → 成本** 绘制每天的支出及其去向，**云 → 支出 → 节省** 列出减少支出的方法，**云 → 支出 → 预算** 会在某个月、季度或年度的成本超出应有水平之前告知你，**云 → 支出 → 预测** 说明未来几个月预计花费多少：[云成本与节省](/docs/telemetry/cloud-costs)。

## 节省操作

同一个连接还可以让 OneUptime 执行它发现的节省：所有者批准的节省、节省 AI 规则执行的节省，以及非工作时间计划的停止操作（[云成本与节省](/docs/telemetry/cloud-costs#执行节省)）。在 **更多字段** 中，**节省操作** 默认为 **关闭**，直到你另行选择，表单显示的命令也会随之改变：

| 节省操作 | OneUptime 可以更改什么 | 命令会添加什么 |
| --- | --- | --- |
| **关闭** | 无：连接只读取。 | 无 |
| **停止、启动和清理** | 停止和启动实例与数据库，把 gp2 卷改为 gp3，在最终快照后删除未挂载的磁盘并能从中重新创建，删除旧快照或未使用的映像，以及释放未使用的地址 | AWS：角色或用户上的内联策略 `OneUptimeSavingsActions`。Azure：每个订阅上的自定义角色 **OneUptime Savings Actions**。Google Cloud：每个项目上的自定义角色 `oneuptimeSavingsActions`，并开启 Compute Engine API |
| **停止、启动、清理和调整规格** | 以上全部，以及把实例或数据库调整为推荐的规格（会重启） | 同上，另含调整规格 |

该策略和这些角色只允许以下操作：

| 云 | 停止、启动和清理 | 调整规格 |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

在 AWS 上，只有在创建快照或卷时才允许 `ec2:CreateTags`，用于标明 OneUptime 是为哪项更改创建的。不会有任何东西自行更改：每项更改都要等待所有者批准、节省 AI 规则或计划。要收回访问权限，请把 **节省操作** 设为 **关闭**，并删除该策略或角色；之后请求的更改会失败、说明原因，并且不会更改任何东西。

## 让 AI 修复问题

OneUptime AI 在调查时会借助上面的只读访问读取每个已连接的账户。若要让它也能修复问题，例如重启服务、对其扩容或将其回滚，请在 **云 → 账户** 下打开该账户，然后在其 **概览** 的 **AI 代理** 卡片中选择 **让 AI 修复问题**。

对话框只问一个问题——**AI 可以做到哪一步？** 选择默认的 **先询问我** 时，OneUptime AI 会提出每项修复，由人一键批准；选择 **自行修复低风险问题** 时，安全的更改会自行运行，风险较高的更改仍需等待批准。其他所有设置都在 **更多字段** 下，并有安全的默认值。随后它会显示一条为此账户编写的命令：请以可以在该账户中创建角色的身份登录，在 AWS CloudShell、Azure Cloud Shell 或 Google Cloud Shell 中运行它。该命令会创建一个只能进行已开启更改的角色，并用它在你的账户中启动云 AI 代理。代理会在几分钟内自行连接，对话框也会显示这一点：无需粘贴任何内容。

该命令包含一个仅为此账户的代理创建的密钥，在代理用它连接之前一天内有效：重新打开对话框即可获取新密钥。只有可以重置代理并编辑该账户的人才能获得密钥。

对于读取 AWS Organization 的连接所找到的 AWS 账户，对话框还会询问 **哪些账户？**：选择 **组织的所有账户** 后，只需在管理账户的 AWS CloudShell 中运行一条命令，即可在组织的每个账户中各设置一个代理，每个代理都有自己的密钥和相同的最小权限角色，并列出哪些账户的代理已连接。

代理整月都在你的账户中运行，由你的云按其标价计费。在 Google Cloud 上，它运行在一台专属的小型虚拟机上，所在网络不允许任何入站连接；如果项目所属组织不允许任何虚拟机拥有外部 IP 地址，请在 **更多字段** 的 **代理的运行位置** 中选择 **Cloud Run**：

| 云 | 运行的内容 | 大约 |
| --- | --- | --- |
| AWS | 一个 0.25 vCPU、0.5 GB 的 ECS Fargate 任务及其公共 IPv4 地址，按 `us-east-1` 的价格计算 | 每月 $13 |
| Azure | 一个 0.25 vCPU、0.5 GiB 的 Container Apps 副本，扣除订阅每月 180,000 vCPU 秒和 360,000 GiB 秒的免费额度之后 | 每月 $14 |
| Google Cloud | 一台 `e2-micro` Compute Engine 虚拟机，及其 10 GB 标准启动磁盘和外部 IPv4 地址，按 `us-central1` 的价格计算。Google Cloud 的免费层级每月涵盖 `us-central1`、`us-west1` 和 `us-east1` 中的一台 `e2-micro` 虚拟机 | 每月 $10 |
| Google Cloud（Cloud Run 上） | 一个 1 vCPU、0.5 GiB 且始终分配 CPU 的 Cloud Run 实例，它会占用一整个 vCPU，扣除每月 240,000 vCPU 秒和 450,000 GiB 秒的免费层级之后 | 每月 $45 |

代理可以更改什么、每项更改如何分级和撤销，以及如何读取其日志：[基础设施 AI 代理](/docs/ai/infrastructure-ai-agents#在云账户中)。

## 故障排除

:::details 测试显示密钥或机密未被接受
复制命令输出的全部内容并重新粘贴。刚创建的密钥可能需要一点时间才能生效。已过期的 Azure 机密也会被拒绝：请再次运行该命令。
:::

:::details 测试可以登录，但无法读取
再次运行该命令：它会授予 OneUptime 所需的角色。在 AWS 上，请运行表单为此项目显示的命令：为其他项目创建的角色信任的是那个项目的外部 ID，而不是此项目的外部 ID。
:::

:::details 角色允许 OneUptime 在没有你项目外部 ID 的情况下登录
它的信任策略没有用 `sts:ExternalId` 条件要求你项目的外部 ID，因此任何知道该角色 ARN 的项目都可以通过 OneUptime 读取你的账户，OneUptime 也不会使用该角色。请将消息中显示的条件添加到信任 OneUptime 的那条语句中，或再次运行该命令并连接它输出的角色。测试会立即重新检查该角色，一旦通过，读取会立即使用该角色；不测试时，读取会在一小时内重新检查它。
:::

:::details Google Cloud 不允许该命令创建密钥
组织政策 `iam.disableServiceAccountKeyCreation` 可能禁止服务账号密钥。请向组织的管理员申请为该项目设置例外，或[使用你自己的采集器发送指标](/docs/telemetry/cloud-resources)。
:::

:::details 没有显示任何资源
首次读取会列出账户的每个资源，无论它是否上报指标。如果某个连接无法正常工作，**云 → 连接** 中的 **查看错误** 会说明其上次读取失败的原因。
:::

:::details 组织的部分账户缺失
一个连接最多读取 50 个账户、订阅或项目，超出时每次读取都会说明。请用单独的连接连接其余的账户。
:::

:::details 读取有警告
正常工作的读取仍可能遗漏一些内容，例如云没有为某些资源返回的指标，或命名空间中超出前 1,000 个的队列。此时，**云 → 连接** 中连接的状态会显示其上次读取有多少个警告：选择它即可逐条查看。Azure Monitor 无法解析某些资源的警告会列出这些资源以及 Azure 的回复：Azure Monitor 没有它们的指标，因此一天后才会再次请求，其他资源照常读取。
:::

## 后续步骤

:::cards
- [云资源](/docs/telemetry/cloud-resources): 改为运行你自己的 OpenTelemetry Collector，或以流方式发送 CloudWatch 指标。
- [部署与变更](/docs/telemetry/change-events): OneUptime 记录的每项变更，以及 OneUptime AI 如何读取它们。
- [指标监视器](/docs/monitor/metrics-monitor): 根据资源的指标发出警报。
:::

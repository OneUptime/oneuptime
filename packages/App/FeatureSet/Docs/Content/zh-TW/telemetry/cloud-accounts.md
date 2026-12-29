# 連線雲端帳戶

在儀表板中連線 AWS 帳戶、Azure 訂用帳戶或 Google Cloud 專案，OneUptime 會列出其中的每個資源，讀取它們的關鍵指標並說明每個資源的狀況，記錄它們發生了哪些變更以及你的雲端供應商對它們健康狀況的說明，並讀取帳戶的成本以及降低成本的方法。你只需在雲端自帶的瀏覽器終端機中執行一個指令，再貼上它的輸出：不需要執行收集器，也不需要安裝任何東西。

:::cards
- [Amazon Web Services](#amazon-web-services): OneUptime 登入所用的 IAM 角色，或一組存取金鑰。
- [Microsoft Azure](#microsoft-azure): 具有 Monitoring Reader 和 Cost Management Reader 角色的應用程式。
- [Google Cloud](#google-cloud): 具有六個唯讀角色的服務帳戶。
- [OneUptime 讀取什麼](#oneuptime-讀取什麼): 資源、指標、變更、健康事件和成本，多久讀取一次，以及讀取它們的費用是多少。
- [雲端成本與節省](/docs/telemetry/cloud-costs): 每個帳戶的成本、減少支出的方法，以及會發出警示的預算。
- [串流 CloudWatch 指標和日誌](/docs/telemetry/cloud-streaming): 透過 Amazon Data Firehose，在幾分鐘內取得每個指標以及 CloudWatch Logs。
- [串流 Azure Monitor 指標和日誌](/docs/telemetry/cloud-streaming-azure): 幾分鐘內取得關鍵指標和資源日誌，從你訂用帳戶中的事件中樞讀取。
- [串流 Google Cloud 日誌](/docs/telemetry/cloud-streaming-google-cloud): 每筆日誌一寫入就透過 Pub/Sub 推送。
- [資料安全](#資料安全): 這個連線讓資料安全讀取什麼，以及每個層級會在指令中新增什麼。
- [節省動作](#節省動作): 讓 OneUptime 執行你所核准節省的最小存取權。
- [讓 AI 修正問題](#讓-ai-修正問題): 再執行一個指令，OneUptime AI 就能修正它發現的問題。
:::

## 運作方式

```mermaid title="從你的雲端到雲端資源"
flowchart TB
    cmd["在雲端的終端機中<br/>執行一個指令"] --> access["唯讀存取權"]
    access --> ou["OneUptime 每隔<br/>幾分鐘讀取一次"]
    ou --> res["雲端資源"]
    ou --> met["指標"]
    ou --> chg["變更和<br/>健康事件"]
```

- **存取權只能讀取。** 指令建立的存取權只會讀取你的資源及其設定、它們的指標、發生的變更、供應商的健康事件和帳戶的成本，不做其他任何事：在 AWS 上是下方列出的動作，在 Azure 上是 **Monitoring Reader** 和 **Cost Management Reader** 角色，以及全域管理員授予時的 **Reservations Reader** 和 **Savings plan Reader**，在 Google Cloud 上是六個檢視者角色。OneUptime 從不透過它讀取資料或機密：只有當你允許 AI 讀取帳戶的日誌時，才會讀取日誌行；只有當你為 [資料安全](#資料安全) 開啟內容樣本時，才會讀取這些樣本。刪除它即可切斷 OneUptime 的存取。
- **OneUptime 依排程讀取。** 除非你在連線時選擇其他間隔，Azure 和 Google Cloud 每 5 分鐘讀取一次，AWS 每 10 分鐘讀取一次。每次讀取也會記錄自上次以來的變更，而且每 30 分鐘會有一次讀取重新列出所有資源。
- **日誌還需要多一個步驟。** 沒有任何雲端能像讀取指標那樣讀取其日誌：日誌會透過你在雲端設定的串流傳入，並由你的雲端計費。帳戶連線後，OneUptime 會說明它收集哪些內容，並提供 **設定日誌**；在 **雲端 → 連線** 中，每個連線的 **日誌** 一行會說明其日誌是否送達，在送達之前，旁邊會顯示 **設定日誌**。
- **每個資源都有自己的頁面。** 資源會顯示在 **雲端 → 所有資源** 中，附上其健康狀況、關鍵指標、擁有者和標籤。已列出資源的頁面也會顯示它的 **相連的資源**（它在什麼裡面執行，什麼向它傳送流量）、它的端點、標籤和設定，以及它的 **事件**、**警示** 和 **變更**。在清單中搜尋 IP 位址或主機名稱，或其中的一部分，即可查看是哪個資源在上面回應。
- **每個帳戶都有自己的頁面。** 帳戶會顯示在 **雲端 → 帳戶** 中，附上依類型和區域分組的資源、它們的 **成本**、它們的 **變更**，以及顯示其資源如何彼此相連的 **拓撲**。
- **雲端從它的概覽開啟。** **雲端 → 概覽** 列出需要注意的資源及原因、帳戶本月的成本，以及你的雲端認為可以節省的金額。[雲端成本與節省](/docs/telemetry/cloud-costs) 說明成本、節省和預算是如何讀取的。如果你的帳戶在受管理的應用程式平台上執行應用程式，**應用程式平台** 卡片會統計其環境與應用程式，每個計數都會在應用程式平台中開啟對應清單，並已依這些帳戶篩選。
- **OneUptime AI 會讀取發生的變更。** 對連結到雲端資源的事件或警示所做的調查，會先讀取該資源的變更，並在開始時重新讀取帳戶的活動記錄。

## 開始之前

- **專案擁有者、專案管理員或雲端管理員。** 只有他們可以連線、測試和編輯雲端帳戶。
- **你的雲端的終端機**（AWS CloudShell、Azure Cloud Shell 或 Google Cloud Shell），並以可以建立 IAM 角色或使用者、應用程式註冊或服務帳戶的身分登入。

## Amazon Web Services

:::steps
### 開啟 AWS 表單

前往 **雲端 → 連線**，然後選擇 **Amazon Web Services**。

### 在 AWS CloudShell 中執行指令

選擇 OneUptime 的登入方式。建議使用 **IAM 角色**：不會儲存任何機密，你也可以隨時刪除該角色。表單會顯示為你的專案撰寫的指令：它會建立一個以你專案的外部 ID 信任 OneUptime 的 AWS 帳戶的角色，並輸出該角色的 ARN。

在 **讀取範圍** 中，選擇此帳戶或你的 AWS Organization 中的每個帳戶。在組織的管理帳戶中執行組織的指令：它會新增一個 StackSet，把同一個角色放進每個帳戶（現有的帳戶和之後加入的帳戶），並讓管理帳戶的角色列出這些帳戶。一個連線最多讀取 50 個帳戶。

無法使用角色時，請使用 **存取金鑰**：它只會讀取自己的帳戶。以下指令會建立一個具有相同權限的使用者，並輸出其金鑰：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### 貼上 AWS 指令的輸出

將指令輸出的全部內容貼到 **指令的輸出** 中。OneUptime 會從中找出角色的 ARN，或存取金鑰 ID 及其機密。

### 測試並連線 AWS

此步驟開啟時，OneUptime 會測試連線：它會登入，計算找到的資源，並說明讀取它們的費用。選擇 **連線** 即可儲存。
:::

該角色和使用者只能做以下這些事：

| OneUptime 的用途 | 動作 |
| --- | --- |
| 找到回報指標的資源，並讀取它們的指標 | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| 為每個資源命名並讀取其標籤 | `tag:GetResources`, `iam:ListAccountAliases` |
| 透過 Cloud Control 列出每個資源及其設定 | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| 讀取發生的變更：帳戶的管理事件 | `cloudtrail:LookupEvents` |
| 讀取 AWS 自己針對該帳戶的健康事件 | `health:DescribeEvent*` |
| 從 Cost Explorer 讀取帳戶的成本 | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| 從 Cost Optimization Hub 讀取減少支出的方法 | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| 在調查期間讀取資源的目前狀態和最近的事件 | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| 在調查期間讀取帳戶的配額 | `servicequotas:ListServiceQuotas` |
| 讀取日誌行，僅當你允許 AI 讀取帳戶的日誌時 | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| 從組織的管理帳戶列出組織的帳戶 | `organizations:ListAccounts` |

`apigateway:GET` 只允許用於 API 本身的定義，從不用於它們的金鑰，而且只有管理帳戶的角色可以列出組織的帳戶。Cost Explorer 的讀取以三個 `Get` 動作系列獲得允許，分別針對成本、Savings Plans 和保留項目，它們不會變更任何內容：角色和使用者都不能購買、續約或退還承諾。AWS Health 只回應使用 Business、Enterprise On-Ramp 或 Enterprise 支援方案的帳戶：沒有這類方案時，OneUptime 會在一天後再次詢問。

OneUptime 會列出每個區域中的 EC2 執行個體和磁碟區、VPC、子網路和安全群組、NAT 閘道、Auto Scaling 群組、負載平衡器（Application、Network、Gateway 和 Classic）、EKS 叢集、ECS 叢集和服務、Lambda 函式、RDS 資料庫、ElastiCache、SQS 佇列、SNS 主題、DynamoDB 資料表、Kinesis 資料串流、Step Functions 狀態機、API Gateway API、EFS 檔案系統、OpenSearch 網域、App Runner 服務、Elastic Beanstalk 環境、WAF Web ACL、Network Firewall 防火牆、Cognito 使用者集區、AppSync GraphQL API 和 SageMaker 端點，並附上它們的標籤；CloudFront 分佈及其 Web ACL 只在 us-east-1 中列出一次，Global Accelerator 加速器只在 us-west-2 中列出一次。它還會記錄它們之間的連接：每個資源所在的子網路和 VPC 以及保護它的安全群組、每個負載平衡器把流量送往何處，以及每個 EKS 叢集的網路和節點執行個體。在 OneUptime 列出某種類型之前建立的角色仍會被讀取，只是不含該類型，也不會顯示警告：再次執行命令即可同時列出該類型，例如子網路、安全群組和 EKS 叢集，或之後新增的 Web ACL、防火牆、加速器、使用者集區、GraphQL API 和端點，它們隨後會在回報指標之前就被列出。

只有當角色的信任政策以指令寫入的 `sts:ExternalId` 條件要求你專案的外部 ID 時，OneUptime 才會登入該角色。在透過角色讀取任何內容之前，以及之後每天，OneUptime 都會用一個不屬於任何專案的外部 ID 登入一次：AWS 拒絕這次登入即為通過，因此無論有多少台 OneUptime 伺服器讀取該角色，角色的 CloudTrail 大約每天只會顯示一次來自 OneUptime 的 `AccessDenied`。允許這次登入通過的角色，會讓任何知道其 ARN 的專案透過 OneUptime 讀取你的帳戶，因此 OneUptime 會拒絕該角色，不透過它讀取任何內容，並說明要新增哪個條件。

> [!NOTE]
> 在自行託管的 OneUptime 上，**IAM 角色** 方式需要 OneUptime 自己的、可以呼叫 `sts:AssumeRole` 的 AWS 身分：伺服器執行時使用的 IAM 角色（在 Amazon EKS 上是其 Pod 的角色，在 Helm Chart 的 `serviceAccount.annotations` 中設定；在 Amazon ECS 上是其工作角色；在 Amazon EC2 上是其執行個體設定檔），或是 `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` 和 `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY` 中某個 IAM 使用者的金鑰，設定了金鑰時一律使用金鑰。兩者都沒有時，表單會提供 **存取金鑰**。

## Microsoft Azure

:::steps
### 開啟 Azure 表單

前往 **雲端 → 連線**，然後選擇 **Microsoft Azure**。

### 在 Azure Cloud Shell 中執行指令

該指令會在你目前的訂用帳戶上建立一個具有 **Monitoring Reader** 和 **Cost Management Reader** 角色的應用程式，嘗試在租用戶上授予它 **Reservations Reader** 和 **Savings plan Reader**，以列出租用戶的保留項目和節省方案，只有具備提升存取權的全域管理員才能授予（對其他人，它會說明未授予並繼續），然後輸出應用程式的詳細資料以及其機密的到期日期：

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

在 **讀取範圍** 中改為選擇租用戶中的每個訂用帳戶，角色就會授予租用戶的根管理群組：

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

### 貼上 Azure 指令的輸出

將指令輸出的全部內容貼到 **指令的輸出** 中。OneUptime 會從中找出 `tenant`、`appId`、`password` 和到期日期。

### 測試並連線 Azure

此步驟開啟時，OneUptime 會測試連線。選擇 **連線** 即可儲存。
:::

要用同一個應用程式讀取更多訂用帳戶，請在每個訂用帳戶上為它授予這兩個角色：

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

除非你在 **訂用帳戶** 中列出一些訂用帳戶，否則 OneUptime 會讀取該應用程式可以讀取的每個訂用帳戶，最多 50 個。應用程式的機密會在到期日停止運作：從到期前 30 天起，每次讀取都會對此發出提醒。再次執行該指令並貼上它的輸出，即可為它換一個新的機密。已儲存的憑證只會傳送到輸入時指定的位址：變更租用戶或其所屬的雲端時會要求再次輸入。

OneUptime 會列出每個訂用帳戶中它讀取指標的每種類型的資源，並附上它們的標籤、區域和資源群組，還會列出每個虛擬網路的子網路以及每個網路安全性群組及其規則。它還會記錄它們之間的連接：每個虛擬機器、網路介面和擴展集所在的子網路和虛擬網路，以及在其介面和子網路上保護它的網路安全性群組、每個負載平衡器和應用程式閘道把流量送往何處，以及每個 AKS 叢集的網路和節點擴展集。**Monitoring Reader** 可以讀取所有這些內容，因此無需再授與其他權限。

## Google Cloud

:::steps
### 開啟 Google Cloud 表單

前往 **雲端 → 連線**，然後選擇 **Google Cloud**。

### 在 Google Cloud Shell 中執行指令

在要監控的專案中執行它。它會啟用 OneUptime 讀取的 API，建立一個具有 **Monitoring Viewer**、**Cloud Asset Viewer**、**Logs Viewer**、**Service Health Viewer**、**BigQuery Job User** 和 **Compute Recommender Viewer** 角色的服務帳戶，並輸出其金鑰：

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

在 **讀取範圍** 中改為選擇組織中的每個專案，角色就會授予該專案所屬的組織：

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

### 貼上金鑰

貼上指令輸出的全部內容。OneUptime 會讀取金鑰本身所屬的專案，並加密儲存金鑰。

### 測試並連線 Google Cloud

此步驟開啟時，OneUptime 會測試連線。選擇 **連線** 即可儲存。
:::

要用同一個服務帳戶讀取更多專案，請在每個專案中為它授予這些角色，並在 **專案** 中列出它們：

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

除非你在 **專案** 中列出一些專案，否則組織的連線最多讀取其 50 個專案。

OneUptime 會列出每個專案中的 Compute Engine 執行個體、VPC 網路、子網路和防火牆規則、負載平衡器及其轉送規則和後端服務、Cloud Storage 值區、GKE 叢集、Cloud SQL、Memorystore 和 Spanner 執行個體、Cloud Run 服務、Cloud Functions，以及 Pub/Sub 主題和訂閱，並附上它們的標籤、區域和可用區。它也會記錄它們之間的連結：執行個體所在的子網路和網路以及套用於它的防火牆規則、每個負載平衡器把流量送往何處，以及每個 GKE 叢集的網路和節點虛擬機器。Cloud Asset API 未開啟的專案仍會連線，並顯示一則警告，提供開啟它的指令：`gcloud services enable cloudasset.googleapis.com`。

Google Cloud 沒有提供專案成本的 API：OneUptime 從你的帳單帳戶匯出到 BigQuery 的資料中讀取成本，只要你在 **帳單匯出資料表** 中填入它的資料表即可。[雲端成本與節省](/docs/telemetry/cloud-costs#google-cloud) 說明了具體做法。

## 資料安全

同一個連線可以讓 [資料安全](/docs/data-security/index) 讀取帳戶的資料儲存區：它的儲存貯體、資料庫和資料倉儲。在 **更多欄位** 下，**資料安全** 在你另行選擇之前為 **關閉**，表單顯示的指令也會隨之改變：

| 資料安全 | 資料安全可以讀取什麼 | 指令新增什麼 |
| --- | --- | --- |
| **關閉** | 不讀取帳戶的任何資料儲存區 | 無 |
| **僅設定** | 誰可以存取每個資料儲存區，以及它的加密、備份和日誌記錄方式。從不讀取資料。 | 在 AWS 上，新增第二個內嵌政策 `OneUptimeDataSecurity`，其中包含讀取動作。在 Azure 和 Google Cloud 上不新增任何內容：**Monitoring Reader** 和 **Cloud Asset Viewer** 已經能讀取這些資訊。 |
| **設定和內容樣本** | 上述內容，以及物件和資料列的樣本，用來在其中找出敏感資料 | 在 AWS 上，是同一個政策再加上 `s3:ListBucket`、`s3:GetObject`，以及僅限透過 S3 的 `kms:Decrypt`。在 Azure 上，是 **Storage Blob Data Reader**。在 Google Cloud 上，是 `roles/storage.objectViewer` 和 `roles/bigquery.dataViewer`。 |

在 AWS 上，角色的指令會多一行來新增這個政策。在內容層級時，這一行是：

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM 將使用者自己的內嵌政策合計限制在 2,048 個字元以內，因此使用 **存取金鑰** 時，政策會放在使用者所加入的群組 `OneUptimeDataSecurity` 上：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

在 Azure 上，內容層級會在與 **Monitoring Reader** 相同的範圍上新增 **Storage Blob Data Reader**：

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

在 Google Cloud 上，它會新增這兩個角色：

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

較低層級的指令會用較低層級的政策取代 AWS 政策。**關閉** 不新增任何內容，因此先前指令授予的權限會保留，直到你將其刪除：在 AWS 上是 `OneUptimeDataSecurity` 政策，用 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity` 刪除；在 Azure 和 Google Cloud 上則是內容層級的角色。無論哪種方式，資料安全都會立即停止讀取：它只讀取連線層級所允許的內容。[設定資料安全](/docs/data-security/setup) 列出政策的每個動作，以及資料安全會保留所讀取內容中的哪些部分。

## 安全案例檢查

在 AWS 上，同一個連線還可以讓 [安全案例](/docs/telemetry/security-cases#oneuptime-如何檢查一個步驟) 檢查攻擊對 IAM 使用者或角色所做的變更已被復原：它建立的存取金鑰、它設定的主控台密碼、它附加或寫入的政策、它把使用者加入的群組、它啟用的 MFA 裝置、它建立的使用者或角色，以及它為角色設定的信任政策。在 **更多欄位** 下，**安全案例檢查** 在你開啟之前為 **關閉**，表單顯示的指令也會隨之改變。每個動作都只讀取，且沒有一個讀取機密：讀取存取金鑰的 ID 及其是否為作用中，但從不讀取金鑰本身；讀取主控台密碼已設定這件事，但從不讀取密碼本身。內嵌政策的文件寫明該政策授予什麼權限，只對攻擊寫入的政策讀取，以便區分它的文件和有人放回的文件。攻擊寫入的文件若超過 OneUptime 從 CloudTrail 事件中保留的 1,000 個字元，就會藉助每個連線為讀取發生的變更而擁有的 `cloudtrail:LookupEvents`，從帳戶的 CloudTrail 事件歷史記錄中重新完整讀取。

| 案例對其 CloudTrail 事件中提到的每個使用者和角色讀取什麼 | 動作 |
| --- | --- |
| 該使用者，或它已不存在 | `iam:GetUser` |
| 它的存取金鑰，以及每個金鑰是否為作用中 | `iam:ListAccessKeys` |
| 它是否有主控台密碼，以及從何時起 | `iam:GetLoginProfile` |
| 它的受管政策、它的內嵌政策的名稱，以及攻擊寫入的內嵌政策的文件 | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| 它所在的群組 | `iam:ListGroupsForUser` |
| 它的 MFA 裝置 | `iam:ListMFADevices` |
| 角色、其信任政策信任的對象，或角色已不存在 | `iam:GetRole` |
| 角色的受管政策、其內嵌政策的名稱，以及攻擊寫入的內嵌政策的文件 | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

角色的指令會多一行來新增一個單獨的內嵌政策 `OneUptimeSecurityCaseChecks`，組織的 StackSet 會把它放進每個帳戶的角色中：

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

使用 **存取金鑰** 時，政策會放在使用者所加入的同名群組 `OneUptimeSecurityCaseChecks` 上：

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

案例只透過能到達變更所在帳戶的連線讀取變更，並且不會透過 **安全案例檢查** 為 **關閉** 的連線向 IAM 詢問任何內容：它會列出這些變更，由你來確認，並提示你將其開啟。**關閉** 不新增任何內容，因此先前指令授予的權限會保留，直到你用 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks` 將其刪除。在該設定讀取角色之前執行的指令只授予讀取使用者的權限，在它讀取內嵌政策的文件之前執行的指令則不授予讀取任何文件的權限：請再次執行該連線的指令；在你這麼做之前，案例會列出這些變更，由你來確認，並提示你執行它。

## OneUptime 讀取什麼

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| 資源 | 你使用的每個區域中 OneUptime 所知類型的每個資源，來自 Cloud Control | 訂用帳戶中的每個資源，來自 Resource Graph | 專案中的每個資源，來自 Cloud Asset Inventory |
| 指標 | 每項服務的關鍵指標，例如執行個體的 CPU、網路和狀態檢查 | 每個資源最多 20 個關鍵指標 | 每種資源類型的關鍵指標 |
| 變更 | CloudTrail 管理事件 | 活動記錄的管理事件 | Admin Activity 稽核記錄 |
| 健康事件 | AWS Health | Service Health 和 Resource Health | Service Health |
| 成本 | 每天的成本，包括計費成本、攤銷成本和淨成本，依服務和區域，開啟「依資源的成本」後還依資源，來自 Cost Explorer | 每天的成本，包括實際成本和攤銷成本，依資源和服務，來自 Cost Management | 每天的成本，含與不含抵扣點數，依服務、區域和資源，來自你匯出到 BigQuery 的帳單資料 |
| 減少支出的方法 | Cost Optimization Hub | Azure Advisor | Recommender |
| 承諾 | Savings Plans 和預留執行個體：涵蓋了多少以及使用了多少，來自 Cost Explorer，以及每項的結束時間，來自 Cost Explorer 和 Savings Plans API | 節省方案和保留項目：涵蓋了什麼，來自 Cost Management，以及每項的結束時間，透過 Reservations Reader 和 Savings plan Reader | 承諾使用折扣：涵蓋了什麼，來自你匯出到 BigQuery 的帳單資料，以及 Compute Engine 每項承諾的結束時間，來自 Cloud Asset Inventory |
| 讀取間隔 | 10 分鐘 | 5 分鐘 | 5 分鐘 |
| 已刪除的資源 | 完整清單中不再有它時封存 | 完整清單中不再有它時封存 | 完整清單中不再有它時封存 |

每次讀取都會從上一次停止的地方繼續，因此每個資料點和每項變更只會寫入一次。在安全事件中開啟 **雲端稽核日誌** 後，同樣的讀取也會把帳戶的稽核日誌保存為 [安全事件](/docs/telemetry/security-events#讀取雲端帳戶的稽核日誌)。新連線的第一次讀取會在一分鐘內開始，指標回溯一小時，變更回溯 2 小時；暫停之後，一次讀取對大多數指標最多回溯 6 小時，對變更最多回溯 24 小時。只回報指標、且不在任何清單中的資源，會在 7 天沒有指標後封存。 When OneUptime can't read an account, because its secret ran out or a role was taken away, its resources stay, as **Not reporting**: only the days in which the account is read count. When you delete a connection or turn it off, its resources are archived 7 days later. 成本每天讀取兩次，減少支出的方法和承諾每天讀取一次。

OneUptime 發出的呼叫會依你的雲端的價格計入你的雲端帳戶。列出資源、讀取變更和健康事件、讀取減少支出的方法以及讀取 Azure 的成本都不收費；讀取指標會收費，讀取 AWS 和 Google Cloud 的成本也會收費。測試會估算它找到的內容的費用，降低讀取頻率可以減少費用：在 **更多欄位** 中修改 **指標讀取間隔**。

| 雲端 | 價格 |
| --- | --- |
| AWS | CloudWatch `GetMetricData`：每 1,000 個指標 $0.01，每個資源的每個關鍵指標每次讀取計為一個指標 |
| AWS 成本 | Cost Explorer：每個請求 $0.01。每次讀取成本會發出兩個或稍多幾個請求，承諾每天十到十六個，「依資源的成本」每天再多幾個 |
| Azure | 每個訂用帳戶每月的前 1,000,000 次指標讀取免費，之後每 1,000 次 $0.01 |
| Google Cloud | 每月讀取的前 1,000,000 個時間序列免費，之後每百萬個 $0.50 |
| Google Cloud 成本 | BigQuery 會對帳單匯出的查詢收費：每月前 1 TiB 免費，之後每 TiB $6.25 |

Service Bus 或 Event Hubs 命名空間的關鍵指標會依 `EntityName` 維度拆分，為它的每個佇列、主題和事件中樞讀取，每次讀取仍然只對每個命名空間呼叫一次：每 5 分鐘讀取一次時，有 50 個佇列的命名空間每小時呼叫 12 次，與只有一個佇列的命名空間相同。每次讀取每個命名空間最多讀取 1,000 個，超出時會說明。每一個的指標都會顯示在 [佇列](/docs/telemetry/queues#azure-service-bus) 下它本身的頁面上，歸屬方式與 Collector 的 `azure_monitor` 接收器相同；如果該接收器也讀取某個佇列的同一指標，則保留它的值並捨棄連線的值，因此不會重複計算。

Container App 的 `Requests` 依狀態碼類別分別讀取，以便其頁面區分 5xx 回應；它們使用單獨的一次呼叫，由同一訂用帳戶和區域的 Container Apps 共用：每 5 分鐘讀取一次時，最多 50 個 Container Apps 每小時多呼叫 12 次，與只有一個時相同。

Azure Monitor 的指標依 Microsoft 為讀取大量資源建議的方式讀取。以相同指標讀取的同一訂用帳戶、區域和類型的資源共用最多 50 個資源的 `metrics:getBatch` 呼叫，每個呼叫只請求其中每個指標都支援的彙總，一個訂用帳戶的每個區域中同時最多執行 4 個呼叫，在 Azure 表示忙碌期間更少。被 Azure 節流的呼叫會在等待後，或在 Azure 要求的時間後重新傳送；Azure 過於忙碌而未能回應的指標會在同一次讀取和下一次讀取中再次請求。Azure 表示不為某個資源提供的指標，一天內不再請求。Azure Monitor 無法解析的資源同樣一天內不再請求，一次讀取會在一則警告中列出所有此類資源，而同一批次中的其他資源仍會讀取，如果 Azure 拒絕了整個批次，則逐一讀取。Azure Monitor 不保存私人端點本身網路介面的指標，因此從不為其請求指標。批次讀取需要訂用帳戶本身的 **Monitoring Reader** 角色，設定命令會授予該角色：如果應用程式只在部分資源上擁有該角色，這些資源會逐一讀取，讀取結果會說明這一點。資源頁面在其指標上方顯示上次讀取的時間，**顯示原因** 會列出未能讀取的指標以及 Azure 的回覆。

少數關鍵指標在 Azure Monitor 中最細只保留五分鐘的粒度，例如 App Service 應用程式的健康檢查和 Azure Cosmos DB 帳戶的儲存空間，它們每 15 分鐘以單獨一次呼叫讀取，每次呼叫讀取 3 個資料點：每 5 分鐘讀取一次時，這類資源每小時多花 4 次呼叫，沒有這類指標的資源則不會多花。資源頁面上，每個這類指標的列都會註明每 5 分鐘一個值；為這類指標設定監測器時，請使用 30 分鐘以上的時間範圍。在兩次呼叫之間，資源會保留這些指標的最新值，直到它們滿 40 分鐘，因此這些值不會在資源頁面和健康狀況中時有時無，每個指標的卡片都會註明其值是多久之前的。設定了健康檢查的 App Service 應用程式依該健康檢查判斷：只要有一個執行個體未通過即為 **效能下降**，通過的執行個體不到一半即為 **不健康**。Azure Cosmos DB 帳戶的頁面首先顯示其資料大小、索引大小和文件數。Azure Monitor 還以一小時為粒度保存少數關鍵指標，例如 Azure Storage 帳戶的已用容量：它們每小時讀取一次，讀取時已有 2 小時，並保留到滿 4 小時為止。App Service 應用程式的檔案系統使用量由 Azure Monitor 以六小時為粒度保存：它每 6 小時送達一次，在其衡量的期間之後 12 到 18 小時送達，並保留到滿 19 小時為止。

Compute Engine VM 的記憶體和磁碟使用率不是 Google Cloud 本身的指標：它們由 VM 內部的 [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) 回報。OneUptime 從每台執行它的 VM 讀取這些指標，並判斷記憶體和最滿的磁碟有多滿；沒有它的 VM 頁面會說明需要該代理程式，並連結到 Google 的安裝說明。沒有任何 VM 執行它的專案每小時詢問一次，而不是每次讀取都詢問。回報這些指標的 VM 還會獲得三個建議的監測器，均依 15 分鐘判斷：記憶體達到 95% 或以上，以及任一磁碟達到 90% 或以上和 95% 或以上。每個監測器的事件都會提供 `gcloud compute ssh` 命令，在 Google Cloud Shell 中執行即可查看是什麼佔滿了 VM。沒有該代理程式的 VM 不會獲得這三個監測器中的任何一個。

在資源的 **指標** 分頁中選擇 **列出指標** 後，**更多指標** 下會列出它所在的雲端為它發布的其他指標，列出不收費。**新增** 會從下一次讀取開始，將其中一個指標與關鍵指標一起讀取，可以只為該資源讀取，也可以為連線讀取的所有同類型資源讀取，以便像關鍵指標一樣為它繪製圖表並設定警示；對話方塊會先說明這會讓帳單增加多少。帶有維度的指標也可以依其中一個維度拆分後新增，例如 Azure 的 `ApiName` 或 AWS 負載平衡器的 `AvailabilityZone`，每個值各成一個序列，每個資源最多 10 個。Google Cloud 會對每次讀取傳回的每個時間序列計費，因此 OneUptime 只請求每個資源最活躍的 10 個值，並每小時確認一次是哪些值。VM 一旦執行 Ops Agent 並開始回報這類指標，就會從下一次讀取起被讀取。對於 Google Cloud 無法為其值排序的指標，每小時會從所有值中找出最活躍的值，Google Cloud 會對這些值全部計費：對話方塊會在新增前說明這一點，並將其計入費用。**移除** 會先列出讀取該指標的監測器、儀表板小工具、SLO 和記錄規則，每一項都附有連結，因為指標移除後它們將不再取得新資料。對於為所有同類型資源新增的指標，**移除** 也可以改為僅為它們讀取的資源保留該指標，其餘資源就不再產生費用。每個資源最多讀取 10 個已新增的指標，每個連線最多 50 個，專案擁有者和專案管理員可以新增和移除它們。資源指標的每個區段還會統計該資源在所顯示的時間範圍內未回報的關鍵指標：點開這個計數，即可看到它們從何時起未回報，以及可能的原因，例如只有副本才會回報的指標，或遭雲端拒絕的讀取，並附上解決方法。

兩個已被其雲端淘汰的關鍵指標不再讀取：Azure Cosmos DB 帳戶的 `ServerSideLatency`，由 `ServerSideLatencyDirect` 和 `ServerSideLatencyGateway` 取代；Pub/Sub 主題的 `pubsub.googleapis.com/topic/send_message_operation_count`，由 `pubsub.googleapis.com/topic/message_sizes_count` 取代。讀取其中之一的 Metrics 監測器現在讀取取代它的指標，其 **概覽** 上的 **最近活動** 會說明改了什麼：Cosmos DB 監測器以相同的閾值讀取其帳戶回報的延遲（direct 或 gateway 模式），Pub/Sub 監測器讀取每分鐘發布的訊息，而不再讀取每秒的發布作業，因此與之比較的每個閾值都變為原來的 60 倍。請檢查已遷移監測器的條件。儀表板的圖表和 SLO 的指標也以同樣的方式遷移。對於無法遷移的監測器（例如依回應代碼讀取發布的 Pub/Sub 監測器），仍會為它讀取其指標，其 **概覽** 會說明應改為讀取什麼；兩種延遲都未回報過的 Cosmos DB 帳戶的監測器，會在帳戶回報其中之一後的一小時內遷移。

## 你在 OneUptime 中看到的內容

- **帳戶的頁面。** 在 **雲端 → 帳戶** 下，帳戶的概觀會依類型和區域計算其資源，並說明某個連線上次讀取它的時間。它的 **資源** 會列出這些資源，它的 **變更** 會依從新到舊列出其中發生的變更，它的 **拓撲** 會繪製它的區域、其中的網路以及每個網路中執行的內容，並在連結的資源上顯示未關閉的事件和警示。在 **變更** 中，OneUptime AI 所做的變更會標示為 **OneUptime AI**，並附上它修正的事件或警示、核准者（或說明它是自動執行的），以及指向帳戶 **AI 活動** 中對應項目的連結。它的 **動態** 會記錄該帳戶如何來到 OneUptime、它的雲端 AI 代理程式何時連線或被重設，以及誰變更了 OneUptime AI 在其中可以做什麼。**連線** 檢視會在每個資源周圍畫出它連線到的內容：起初是帳戶中連線最多的資源，然後是你選擇的資源、你的搜尋或需要注意的內容，點擊即可將某個資源移到中間。在資源的 **相連的資源** 卡片中點擊 **在拓撲中開啟**，即可在那裡開啟它。
- **資源的變更。** 一項變更會儲存為一個變更事件，連結到它所變更的資源和該資源的帳戶，並與資源的事件和警示一起，以標記的形式繪製在資源的指標圖表上。未篩選到任何資源的圖表不會顯示雲端帳戶的活動記錄，這樣忙碌的帳戶就不會擠掉你的部署；供應商的健康事件仍會保留在這些圖表上。
- **事件和警示。** 在監測器、事件或警示的已連結資源中連結一個雲端資源，它的事件和警示就會列在該資源的頁面上。如果網站、API、SSL、ping 或連接埠監測器的主機直接或透過 DNS 指向某個資源的端點，該監測器的 **已連結的資源** 卡片會在 **建議的雲端資源** 下列出該資源：選擇 **連結資源** 即可連結它。
- **資源的健康狀況。** 每次讀取都會保存資源關鍵指標的最新值並加以判斷：資源會顯示 **健康**、**效能下降** 或 **不健康**，並附上原因，例如狀態檢查失敗或儲存空間快滿，指標停止時會顯示 **未回報**。**雲端 → 概覽** 和帳戶的概覽會列出需要注意的內容，最緊急的排在最前。資源頁面以其類型所依據的數字開頭，例如虛擬機器的 CPU、記憶體、網路和磁碟；上次讀取未帶回的數字顯示為 **未回報**。資源的健康狀況一有變更，讀取就會立即寫入；頁面上的數字在其中某個減半或加倍時，或寫入已滿 20 分鐘時寫入。
- **建議的監測器。** 帳戶的 **建議** 依資源類型列出 OneUptime 為其資源建議的監測器，以及每個監測器適用的資源和已有多少資源設定了它：可以將其新增到單一資源，或一次新增到同類型的所有資源，側邊選單會統計仍待設定的數量。資源自己的 **建議** 分頁會提供它自己的監測器。每個監測器每 5 分鐘讀取一次連線所讀取的關鍵指標，在 AWS 上讀取最近 30 分鐘、在 Azure 和 Google Cloud 上讀取最近 15 分鐘的資料，並連結到其資源。讀取間隔更長的連線會為每個監測器設定更長的視窗，足以判斷每次讀取帶來的每個值：每小時讀取一次時為最近 2 小時。在間隔變更之前建立的監測器會保留其視窗。計數（例如錯誤或被節流的請求）會在該時間範圍內加總，因此[以串流方式傳送指標](/docs/telemetry/cloud-streaming)的帳戶與被讀取的帳戶會以相同方式發出警示，串流傳送的帳戶會更早發出。ACM 每天發布兩次的憑證剩餘天數每小時讀取一次：其監測器讀取最近 2 天的資料，在憑證剩餘 30 天或更少時，或在憑證過期、ACM 停止發布時發出警示。RDS 執行個體的連線數會與其執行個體類別和引擎連線上限的 90% 進行比較。當[維護事件](/docs/scheduled-maintenance/creating-events)包含某個資源時，其監測器不會建立事件或警示。設定了健康檢查的 App Service 應用程式還會再獲得兩個建議，讀取最近 30 分鐘，因為 Azure Monitor 以五分鐘粒度保存其指標：一個針對某個執行個體未通過健康檢查，另一個針對通過的執行個體不到一半；每個事件都會提供在 Azure Cloud Shell 中執行的命令，指出未通過的執行個體。
- **帳戶的成本。** **雲端 → 支出 → 成本** 繪製每天的支出及其去向，**雲端 → 支出 → 節省** 列出減少支出的方法，**雲端 → 支出 → 預算** 會在某個月、季或年度的成本超出應有水準之前告知你，**雲端 → 支出 → 預測** 說明未來幾個月預計花費多少：[雲端成本與節省](/docs/telemetry/cloud-costs)。

## 節省動作

同一個連線也可以讓 OneUptime 執行它找到的節省：擁有者核准的節省、節省 AI 規則執行的節省，以及非上班時間排程的停止動作（[雲端成本與節省](/docs/telemetry/cloud-costs#執行節省)）。在 **更多欄位** 中，**節省動作** 預設為 **關閉**，直到你另外選擇，表單顯示的指令也會隨之改變：

| 節省動作 | OneUptime 可以變更什麼 | 指令會新增什麼 |
| --- | --- | --- |
| **關閉** | 無：連線只讀取。 | 無 |
| **停止、啟動和清理** | 停止和啟動執行個體與資料庫，把 gp2 磁碟區改為 gp3，在最終快照後刪除未連接的磁碟並能從中重新建立，刪除舊快照或未使用的映像，以及釋放未使用的位址 | AWS：角色或使用者上的內嵌政策 `OneUptimeSavingsActions`。Azure：每個訂用帳戶上的自訂角色 **OneUptime Savings Actions**。Google Cloud：每個專案上的自訂角色 `oneuptimeSavingsActions`，並開啟 Compute Engine API |
| **停止、啟動、清理和調整規格** | 以上全部，以及把執行個體或資料庫調整為建議的規格（會重新啟動） | 同上，另含調整規格 |

這項政策和這些角色只允許下列動作：

| 雲端 | 停止、啟動和清理 | 調整規格 |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

在 AWS 上，只有在建立快照或磁碟區時才允許 `ec2:CreateTags`，用來標示 OneUptime 是為哪項變更建立的。不會有任何東西自行變更：每項變更都要等待擁有者核准、節省 AI 規則或排程。要收回存取權，請把 **節省動作** 設為 **關閉**，並刪除該政策或角色；之後要求的變更會失敗、說明原因，而且不會變更任何東西。

## 讓 AI 修正問題

OneUptime AI 在調查時會透過上述的唯讀存取讀取每個已連線的帳戶。若要讓它也能修正問題，例如重新啟動服務、擴展服務或回復服務，請在 **雲端 → 帳戶** 下開啟該帳戶，然後在其 **概覽** 的 **AI 代理程式** 卡片中選擇 **讓 AI 修正問題**。

對話方塊只問一個問題——**AI 可以做到哪一步？** 選擇預設的 **先詢問我** 時，OneUptime AI 會提出每項修正，由人一鍵核准；選擇 **自行修正低風險問題** 時，安全的變更會自行執行，風險較高的變更仍需等待核准。其他所有設定都在 **更多欄位** 下，並有安全的預設值。接著它會顯示一個為此帳戶撰寫的指令：請以可在該帳戶中建立角色的身分登入，在 AWS CloudShell、Azure Cloud Shell 或 Google Cloud Shell 中執行它。該指令會建立一個只能進行已開啟變更的角色，並用它在你的帳戶中啟動雲端 AI 代理程式。代理程式會在幾分鐘內自行連線，對話方塊也會顯示這一點：不需要貼回任何內容。

該指令包含一個僅為此帳戶的代理程式建立的金鑰，在代理程式用它連線之前一天內有效：重新開啟對話方塊即可取得新金鑰。只有可以重設代理程式並編輯該帳戶的人才能取得金鑰。

對於讀取 AWS Organization 的連線所找到的 AWS 帳戶，對話方塊也會詢問 **哪些帳戶？**：選擇 **組織的所有帳戶** 後，只需在管理帳戶的 AWS CloudShell 中執行一個指令，即可在組織的每個帳戶中各設定一個代理程式，每個代理程式都有自己的金鑰和相同的最小權限角色，並列出哪些帳戶的代理程式已連線。

代理程式整個月都在你的帳戶中執行，由你的雲端依其牌價計費。在 Google Cloud 上，它執行於一台專屬的小型虛擬機器，所在網路不允許任何連入連線；如果專案所屬組織不允許任何虛擬機器擁有外部 IP 位址，請在 **更多欄位** 的 **代理程式的執行位置** 中選擇 **Cloud Run**：

| 雲端 | 執行的內容 | 大約 |
| --- | --- | --- |
| AWS | 一個 0.25 vCPU、0.5 GB 的 ECS Fargate 任務及其公用 IPv4 位址，依 `us-east-1` 的價格計算 | 每月 $13 |
| Azure | 一個 0.25 vCPU、0.5 GiB 的 Container Apps 複本，扣除訂用帳戶每月 180,000 vCPU 秒和 360,000 GiB 秒的免費額度之後 | 每月 $14 |
| Google Cloud | 一台 `e2-micro` Compute Engine 虛擬機器，及其 10 GB 標準開機磁碟和外部 IPv4 位址，依 `us-central1` 的價格計算。Google Cloud 的免費方案每月涵蓋 `us-central1`、`us-west1` 和 `us-east1` 中的一台 `e2-micro` 虛擬機器 | 每月 $10 |
| Google Cloud（Cloud Run 上） | 一個 1 vCPU、0.5 GiB 且一律分配 CPU 的 Cloud Run 執行個體，它會佔用一整個 vCPU，扣除每月 240,000 vCPU 秒和 450,000 GiB 秒的免費方案之後 | 每月 $45 |

代理程式可以變更什麼、每項變更如何分級和復原，以及如何讀取其日誌：[基礎設施 AI 代理程式](/docs/ai/infrastructure-ai-agents#在雲端帳戶中)。

## 疑難排解

:::details 測試顯示金鑰或機密未被接受
複製指令輸出的全部內容並重新貼上。剛建立的金鑰可能需要一點時間才能生效。已過期的 Azure 機密也會被拒絕：請再次執行該指令。
:::

:::details 測試可以登入，但無法讀取
再次執行該指令：它會授予 OneUptime 所需的角色。在 AWS 上，請執行表單為此專案顯示的指令：為其他專案建立的角色信任的是那個專案的外部 ID，而不是此專案的外部 ID。
:::

:::details 角色允許 OneUptime 在沒有你專案外部 ID 的情況下登入
它的信任政策沒有用 `sts:ExternalId` 條件要求你專案的外部 ID，因此任何知道該角色 ARN 的專案都能透過 OneUptime 讀取你的帳戶，OneUptime 也不會使用該角色。請將訊息中顯示的條件新增到信任 OneUptime 的那條陳述式中，或再次執行該指令並連接它輸出的角色。測試會立即重新檢查該角色，一旦通過，讀取會立即使用該角色；不測試時，讀取會在一小時內重新檢查它。
:::

:::details Google Cloud 不允許該指令建立金鑰
組織政策 `iam.disableServiceAccountKeyCreation` 可能禁止服務帳戶金鑰。請向組織的管理員申請為該專案設定例外，或[使用你自己的收集器傳送指標](/docs/telemetry/cloud-resources)。
:::

:::details 沒有顯示任何資源
第一次讀取會列出帳戶的每個資源，無論它是否回報指標。如果某個連線無法正常運作，**雲端 → 連線** 中的 **檢視錯誤** 會說明其上次讀取失敗的原因。
:::

:::details 組織的部分帳戶不見了
一個連線最多讀取 50 個帳戶、訂用帳戶或專案，超出時每次讀取都會說明。請用另一個連線連線其餘的帳戶。
:::

:::details 讀取有警告
正常運作的讀取仍可能遺漏一些內容，例如雲端沒有為某些資源傳回的指標，或命名空間中超出前 1,000 個的佇列。此時，**雲端 → 連線** 中連線的狀態會顯示其上次讀取有多少個警告：選取它即可逐一檢視。Azure Monitor 無法解析某些資源的警告會列出這些資源以及 Azure 的回覆：Azure Monitor 沒有它們的指標，因此一天後才會再次請求，其他資源照常讀取。
:::

## 後續步驟

:::cards
- [雲端資源](/docs/telemetry/cloud-resources): 改為執行你自己的 OpenTelemetry Collector，或以串流方式傳送 CloudWatch 指標。
- [部署與變更](/docs/telemetry/change-events): OneUptime 記錄的每項變更，以及 OneUptime AI 如何讀取它們。
- [指標監測器](/docs/monitor/metrics-monitor): 根據資源的指標發出警示。
:::

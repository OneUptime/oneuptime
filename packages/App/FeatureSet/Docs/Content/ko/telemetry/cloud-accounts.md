# 클라우드 계정 연결

대시보드에서 AWS 계정, Azure 구독 또는 Google Cloud 프로젝트를 연결하면 OneUptime이 그 안의 모든 리소스를 나열하고, 주요 메트릭을 읽어 각 리소스의 상태를 알려 주고, 리소스에서 무엇이 바뀌었는지와 클라우드 공급자가 리소스 상태에 대해 무엇을 알리는지 기록하며, 계정의 비용과 비용을 줄이는 방법을 읽습니다. 클라우드의 브라우저 터미널에서 명령 하나를 실행하고 출력 내용을 붙여 넣기만 하면 됩니다. 실행할 컬렉터도, 설치할 것도 없습니다.

:::cards
- [Amazon Web Services](#amazon-web-services): OneUptime이 로그인하는 IAM 역할 또는 액세스 키.
- [Microsoft Azure](#microsoft-azure): Monitoring Reader 및 Cost Management Reader 역할이 있는 앱.
- [Google Cloud](#google-cloud): 읽기 전용 역할 여섯 개가 있는 서비스 계정.
- [OneUptime이 읽는 것](#oneuptime이-읽는-것): 리소스, 메트릭, 변경 사항, 상태 이벤트, 비용을 얼마나 자주 읽으며 읽는 데 비용이 얼마인지.
- [클라우드 비용과 절감](/docs/telemetry/cloud-costs): 각 계정의 비용, 지출을 줄이는 방법, 경고를 보내는 예산.
- [CloudWatch 메트릭 및 로그 스트리밍](/docs/telemetry/cloud-streaming): 모든 메트릭을 몇 분 안에, CloudWatch Logs까지 Amazon Data Firehose로 받습니다.
- [Azure Monitor 메트릭 및 로그 스트리밍](/docs/telemetry/cloud-streaming-azure): 핵심 메트릭은 몇 분 안에, 리소스 로그도 구독의 이벤트 허브에서 읽어 옵니다.
- [Google Cloud 로그 스트리밍](/docs/telemetry/cloud-streaming-google-cloud): 기록되는 즉시 모든 로그를 Pub/Sub를 통해 푸시합니다.
- [데이터 보안](#데이터-보안): 연결이 데이터 보안에 무엇을 읽도록 허용하는지, 그리고 각 수준이 명령에 무엇을 더하는지.
- [절감 작업](#절감-작업): 승인한 절감을 OneUptime이 실행하게 하는 최소한의 액세스입니다.
- [AI가 문제를 해결하도록 허용](#ai가-문제를-해결하도록-허용): 명령 하나만 더 실행하면 OneUptime AI가 찾은 문제를 해결할 수 있습니다.
:::

## 작동 방식

```mermaid title="클라우드에서 클라우드 리소스로"
flowchart TB
    cmd["클라우드 터미널에서<br/>명령 하나 실행"] --> access["읽기 전용 액세스"]
    access --> ou["OneUptime이<br/>몇 분마다 읽음"]
    ou --> res["클라우드 리소스"]
    ou --> met["메트릭"]
    ou --> chg["변경 사항과<br/>상태 이벤트"]
```

- **액세스는 읽기만 할 수 있습니다.** 명령이 만드는 액세스는 리소스와 그 설정, 메트릭, 변경 사항, 공급자의 상태 이벤트, 계정의 비용만 읽고 그 외에는 아무것도 할 수 없습니다. AWS에서는 아래에 나열된 작업, Azure에서는 **Monitoring Reader** 및 **Cost Management Reader** 역할(전역 관리자가 부여하면 **Reservations Reader**와 **Savings plan Reader**도), Google Cloud에서는 뷰어 역할 여섯 개입니다. OneUptime은 이 액세스로 데이터나 비밀을 절대 읽지 않습니다. 다만 AI가 계정의 로그를 읽도록 허용한 경우에는 로그 줄을, [데이터 보안](#데이터-보안)의 콘텐츠 샘플을 켠 경우에는 그 샘플을 읽습니다. 삭제하면 OneUptime의 액세스가 끊깁니다.
- **OneUptime은 일정에 따라 읽습니다.** 연결할 때 다른 간격을 고르지 않으면 Azure와 Google Cloud는 5분마다, AWS는 10분마다 읽습니다. 각 읽기는 지난 읽기 이후 바뀐 내용도 기록하며, 30분마다 모든 리소스를 다시 나열합니다.
- **로그에는 한 단계가 더 필요합니다.** 어떤 클라우드도 메트릭처럼 로그를 읽게 해 주지 않습니다. 로그는 클라우드에 설정하는 스트림을 통해 들어오며, 그 비용은 클라우드가 청구합니다. 계정이 연결되면 OneUptime은 무엇을 수집하는지 알려 주고 **로그 설정**을 제안하며, **클라우드 → 연결**에서는 각 연결의 **로그** 줄이 로그가 들어오는지 알려 주고, 들어오지 않는 동안에는 그 옆에 **로그 설정**이 표시됩니다.
- **리소스마다 고유한 페이지가 있습니다.** 리소스는 **클라우드 → 모든 리소스**에 상태, 주요 메트릭, 소유자, 레이블과 함께 표시됩니다. 나열된 리소스의 페이지에는 **연결된 리소스**(실행되는 곳, 트래픽을 보내는 곳), 엔드포인트, 태그, 설정, 그리고 **인시던트**, **경고**, **변경 사항**도 표시됩니다. 목록에서 IP 주소나 호스트 이름 또는 그 일부를 검색하면 어느 리소스가 거기서 응답하는지 알 수 있습니다.
- **계정마다 고유한 페이지가 있습니다.** 계정은 **클라우드 → 계정**에 유형과 리전별 리소스, **비용**, **변경 사항**, 그리고 리소스가 어떻게 이어지는지 보여 주는 **토폴로지**와 함께 표시됩니다.
- **클라우드는 개요에서 열립니다.** **클라우드 → 개요**에는 주의가 필요한 리소스와 그 이유, 이번 달 계정의 비용, 클라우드가 절감할 수 있다고 알려 주는 금액이 나열됩니다. 비용, 절감, 예산을 읽는 방식은 [클라우드 비용과 절감](/docs/telemetry/cloud-costs)에서 설명합니다. 계정에서 관리형 앱 플랫폼으로 앱을 실행하면 **앱 플랫폼** 카드가 그 환경과 앱의 수를 세며, 각 숫자를 누르면 해당 계정으로 이미 필터링된 앱 플랫폼 목록이 열립니다.
- **OneUptime AI가 바뀐 내용을 읽습니다.** 클라우드 리소스에 연결된 인시던트나 경고를 조사할 때는 먼저 그 리소스의 변경 사항을 읽고, 시작할 때 계정의 활동 로그를 다시 읽습니다.

## 시작하기 전에

- **프로젝트 소유자, 프로젝트 관리자 또는 클라우드 관리자.** 이들만 클라우드 계정을 연결, 테스트, 편집할 수 있습니다.
- **클라우드의 터미널** (AWS CloudShell, Azure Cloud Shell 또는 Google Cloud Shell). IAM 역할이나 사용자, 앱 등록 또는 서비스 계정을 만들 수 있는 사람으로 로그인되어 있어야 합니다.

## Amazon Web Services

:::steps
### AWS 양식 열기

**클라우드 → 연결**로 이동한 다음 **Amazon Web Services**를 선택합니다.

### AWS CloudShell에서 명령 실행

OneUptime이 로그인하는 방법을 선택합니다. 권장하는 방법은 **IAM 역할**입니다. 비밀 정보가 저장되지 않으며 역할은 언제든지 삭제할 수 있습니다. 양식에는 프로젝트에 맞게 작성된 명령이 표시됩니다. 이 명령은 프로젝트의 외부 ID로 OneUptime의 AWS 계정을 신뢰하는 역할을 만들고, 역할의 ARN을 출력합니다.

**읽을 대상**에서 이 계정 또는 AWS Organization의 모든 계정을 선택합니다. 조직용 명령은 조직의 관리 계정에서 실행합니다. 이 명령은 모든 계정에 같은 역할을 두는 StackSet을 추가하고(지금 있는 계정과 나중에 들어오는 계정 모두), 관리 계정의 역할이 계정을 나열할 수 있게 합니다. 연결 하나로 계정을 최대 50개까지 읽습니다.

역할을 사용할 수 없으면 **액세스 키**를 사용합니다. 액세스 키는 자기 계정만 읽습니다. 다음 명령은 같은 권한을 가진 사용자를 만들고 그 키를 출력합니다.

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### AWS 명령의 출력 내용 붙여 넣기

명령이 출력한 내용을 모두 **명령 출력 내용**에 붙여 넣습니다. OneUptime이 역할의 ARN 또는 액세스 키 ID와 그 비밀을 찾아냅니다.

### AWS 테스트 및 연결

이 단계가 열리면 OneUptime이 연결을 테스트합니다. 로그인하고, 찾은 리소스를 세고, 읽는 데 드는 비용을 알려 줍니다. 저장하려면 **연결**을 선택합니다.
:::

이 역할과 사용자는 다음 작업만 할 수 있습니다.

| OneUptime의 용도 | 작업 |
| --- | --- |
| 메트릭을 보고하는 리소스를 찾고, 그 메트릭을 읽음 | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| 각 리소스의 이름을 정하고 태그를 읽음 | `tag:GetResources`, `iam:ListAccountAliases` |
| Cloud Control을 통해 모든 리소스와 그 구성을 나열함 | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| 바뀐 내용을 읽음: 계정의 관리 이벤트 | `cloudtrail:LookupEvents` |
| 계정에 대한 AWS 자체 상태 이벤트를 읽음 | `health:DescribeEvent*` |
| 계정의 비용을 Cost Explorer에서 읽음 | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| 지출을 줄이는 방법을 Cost Optimization Hub에서 읽음 | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| 조사 중에 리소스의 현재 상태와 최근 이벤트를 읽음 | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| 조사 중에 계정의 할당량을 읽음 | `servicequotas:ListServiceQuotas` |
| AI가 계정의 로그를 읽도록 허용한 경우에만 로그 줄을 읽음 | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| 관리 계정에서 조직의 계정을 나열함 | `organizations:ListAccounts` |

`apigateway:GET`은 API 자체의 정의에만 허용되고 키에는 허용되지 않으며, 조직의 계정은 관리 계정의 역할만 나열할 수 있습니다. Cost Explorer의 읽기는 비용, Savings Plans, 예약에 대한 세 가지 `Get` 작업 계열로 허용되며, 아무것도 바꾸지 않습니다. 역할도 사용자도 약정을 구매, 갱신, 반환할 수 없습니다. AWS Health는 Business, Enterprise On-Ramp 또는 Enterprise 지원 플랜을 사용하는 계정에만 응답합니다. 지원 플랜이 없으면 OneUptime은 하루 뒤에 다시 묻습니다.

OneUptime은 각 리전의 EC2 인스턴스와 볼륨, VPC, 서브넷과 보안 그룹, NAT 게이트웨이, Auto Scaling 그룹, 로드 밸런서(Application, Network, Gateway, Classic), EKS 클러스터, ECS 클러스터와 서비스, Lambda 함수, RDS 데이터베이스, ElastiCache, SQS 대기열, SNS 주제, DynamoDB 테이블, Kinesis 스트림, Step Functions 상태 머신, API Gateway API, EFS 파일 시스템, OpenSearch 도메인, App Runner 서비스, Elastic Beanstalk 환경, WAF 웹 ACL, Network Firewall 방화벽, Cognito 사용자 풀, AppSync GraphQL API, SageMaker 엔드포인트를 태그와 함께 나열하고, CloudFront 배포와 그 웹 ACL은 us-east-1에서, Global Accelerator 액셀러레이터는 us-west-2에서 한 번 나열합니다. 이들이 어떻게 연결되는지도 기록합니다. 각 리소스가 실행되는 서브넷과 VPC 및 이를 보호하는 보안 그룹, 각 로드 밸런서가 트래픽을 보내는 곳, 각 EKS 클러스터의 네트워크와 노드 인스턴스입니다. OneUptime이 어떤 유형을 나열하기 전에 만든 역할도 그 유형 없이 경고 없이 계속 읽힙니다. 서브넷, 보안 그룹, EKS 클러스터, 또는 그 뒤에 추가된 웹 ACL, 방화벽, 액셀러레이터, 사용자 풀, GraphQL API, 엔드포인트처럼 그 유형도 나열하려면 명령을 다시 실행하세요. 그러면 이들은 메트릭을 보고하기 전부터 나열됩니다.

OneUptime은 역할의 신뢰 정책이 명령이 작성하는 `sts:ExternalId` 조건으로 프로젝트의 외부 ID를 요구할 때만 그 역할에 로그인합니다. 역할을 통해 무엇이든 읽기 전에, 그리고 그 뒤로 매일, OneUptime은 어떤 프로젝트에도 없는 외부 ID로 한 번 로그인합니다. AWS가 이 로그인을 거부하면 통과이므로, 역할의 CloudTrail에는 역할을 읽는 OneUptime 서버가 몇 대이든 하루에 한 번 정도 OneUptime의 `AccessDenied` 가 기록됩니다. 이 로그인을 통과시키는 역할은 ARN을 아는 모든 프로젝트가 OneUptime을 통해 계정을 읽게 하므로, OneUptime은 그 역할을 거부하고, 그 역할을 통해 아무것도 읽지 않으며, 추가할 조건을 알려 줍니다.

> [!NOTE]
> 자체 호스팅 OneUptime에서 **IAM 역할** 방식을 쓰려면 `sts:AssumeRole`을 호출할 수 있는 OneUptime 자체의 AWS ID가 필요합니다. 서버가 실행되는 IAM 역할(Amazon EKS에서는 Helm 차트의 `serviceAccount.annotations`로 지정하는 파드의 역할, Amazon ECS에서는 작업 역할, Amazon EC2에서는 인스턴스 프로파일)이나 `CLOUD_CONNECT_AWS_ACCESS_KEY_ID`와 `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`에 설정한 IAM 사용자의 키이며, 키가 설정되어 있으면 항상 키를 사용합니다. 둘 다 없으면 양식은 **액세스 키**를 제공합니다.

## Microsoft Azure

:::steps
### Azure 양식 열기

**클라우드 → 연결**로 이동한 다음 **Microsoft Azure**를 선택합니다.

### Azure Cloud Shell에서 명령 실행

이 명령은 현재 구독에 **Monitoring Reader** 및 **Cost Management Reader** 역할이 있는 앱을 만들고, 테넌트의 예약과 절약 플랜을 나열하도록 테넌트에서 **Reservations Reader**와 **Savings plan Reader** 부여를 시도한 뒤(권한이 상승된 전역 관리자만 부여할 수 있으며, 그 외의 사용자에게는 부여되지 않았다고 표시하고 계속 진행합니다), 비밀이 만료되는 날짜와 함께 앱의 세부 정보를 출력합니다.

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

**읽을 대상**에서 대신 테넌트의 모든 구독을 선택하면 역할이 테넌트의 루트 관리 그룹에 부여됩니다.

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

### Azure 명령의 출력 내용 붙여 넣기

명령이 출력한 내용을 모두 **명령 출력 내용**에 붙여 넣습니다. OneUptime이 `tenant`, `appId`, `password`와 만료 날짜를 찾아냅니다.

### Azure 테스트 및 연결

이 단계가 열리면 OneUptime이 연결을 테스트합니다. 저장하려면 **연결**을 선택합니다.
:::

같은 앱으로 더 많은 구독을 읽으려면 각 구독에서 앱에 두 역할을 모두 부여합니다.

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

**구독**에 몇 개를 지정하지 않으면 OneUptime은 앱이 읽을 수 있는 모든 구독을 최대 50개까지 읽습니다. 앱의 비밀은 만료 날짜에 작동을 멈추며, 30일 전부터 읽을 때마다 이를 경고합니다. 새 비밀을 주려면 명령을 다시 실행하고 출력 내용을 붙여 넣으세요. 저장된 자격 증명은 입력할 때 지정한 주소로만 전송됩니다. 테넌트 또는 해당 클라우드를 변경하면 다시 입력해야 합니다.

OneUptime은 각 구독에서 메트릭을 읽는 모든 유형의 리소스를 태그, 지역, 리소스 그룹과 함께 나열하고, 각 가상 네트워크의 서브넷과 모든 네트워크 보안 그룹도 규칙과 함께 나열합니다. 이들이 어떻게 연결되는지도 기록합니다. 각 가상 머신, 네트워크 인터페이스, 확장 집합이 실행되는 서브넷과 가상 네트워크 및 인터페이스와 서브넷에서 이를 보호하는 네트워크 보안 그룹, 각 로드 밸런서와 애플리케이션 게이트웨이가 트래픽을 보내는 곳, 각 AKS 클러스터의 네트워크와 노드 확장 집합입니다. **Monitoring Reader**가 이 모든 것을 읽으므로 더 부여할 것은 없습니다.

## Google Cloud

:::steps
### Google Cloud 양식 열기

**클라우드 → 연결**로 이동한 다음 **Google Cloud**를 선택합니다.

### Google Cloud Shell에서 명령 실행

모니터링할 프로젝트에서 실행합니다. 이 명령은 OneUptime이 읽는 API를 켜고, **Monitoring Viewer**, **Cloud Asset Viewer**, **Logs Viewer**, **Service Health Viewer**, **BigQuery Job User**, **Compute Recommender Viewer** 역할이 있는 서비스 계정을 만든 다음 그 키를 출력합니다.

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

**읽을 대상**에서 대신 조직의 모든 프로젝트를 선택하면 역할이 프로젝트의 조직에 부여됩니다.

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

### 키 붙여 넣기

명령이 출력한 내용을 모두 붙여 넣습니다. OneUptime은 키 자체의 프로젝트를 읽고 키를 암호화해 저장합니다.

### Google Cloud 테스트 및 연결

이 단계가 열리면 OneUptime이 연결을 테스트합니다. 저장하려면 **연결**을 선택합니다.
:::

같은 서비스 계정으로 더 많은 프로젝트를 읽으려면 각 프로젝트에서 다음 역할을 부여하고 **프로젝트**에 지정합니다.

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

**프로젝트**에 몇 개를 지정하지 않으면 조직 연결은 조직의 프로젝트를 최대 50개까지 읽습니다.

OneUptime은 각 프로젝트의 Compute Engine 인스턴스, VPC 네트워크, 서브넷과 방화벽 규칙, 전달 규칙과 백엔드 서비스를 포함한 부하 분산기, Cloud Storage 버킷, GKE 클러스터, Cloud SQL·Memorystore·Spanner 인스턴스, Cloud Run 서비스, Cloud Functions, Pub/Sub 주제와 구독을 라벨, 리전, 영역과 함께 나열합니다. 이들이 어떻게 연결되는지도 기록합니다. 인스턴스가 실행되는 서브넷과 네트워크 및 적용되는 방화벽 규칙, 각 부하 분산기가 트래픽을 보내는 곳, 각 GKE 클러스터의 네트워크와 노드 VM입니다. Cloud Asset API가 꺼진 프로젝트도 연결되며, 이를 켜는 명령을 알려 주는 경고가 표시됩니다: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud에는 프로젝트 비용을 알려 주는 API가 없습니다. OneUptime은 결제 계정의 BigQuery 내보내기에서 비용을 읽으며, 그 테이블을 **결제 내보내기 테이블**에 지정하면 읽기가 시작됩니다. 방법은 [클라우드 비용과 절감](/docs/telemetry/cloud-costs#google-cloud)에서 확인하세요.

## 데이터 보안

같은 연결로 [데이터 보안](/docs/data-security/index)이 계정의 데이터 저장소, 즉 버킷, 데이터베이스, 웨어하우스를 읽게 할 수 있습니다. **추가 필드** 아래의 **데이터 보안** 은 다르게 선택하기 전까지 **꺼짐** 이며, 양식에 표시되는 명령도 선택에 따라 바뀝니다.

| 데이터 보안 | 데이터 보안이 읽을 수 있는 것 | 명령이 추가하는 것 |
| --- | --- | --- |
| **꺼짐** | 계정의 어떤 저장소도 읽지 않음 | 없음 |
| **구성만** | 각 저장소에 누가 접근할 수 있는지, 그리고 어떻게 암호화, 백업, 로깅되는지. 데이터는 절대 읽지 않습니다. | AWS에서는 읽기 작업으로 된 두 번째 인라인 정책 `OneUptimeDataSecurity`. Azure와 Google Cloud에서는 없음: **Monitoring Reader** 와 **Cloud Asset Viewer** 가 이미 이를 읽습니다. |
| **구성 및 콘텐츠 샘플** | 위의 내용에 더해, 민감한 데이터를 찾기 위한 객체와 행의 샘플 | AWS에서는 같은 정책에 `s3:ListBucket`, `s3:GetObject`, 그리고 S3를 통해서만 허용되는 `kms:Decrypt` 를 더한 것. Azure에서는 **Storage Blob Data Reader**. Google Cloud에서는 `roles/storage.objectViewer`, `roles/bigquery.dataViewer`. |

AWS에서는 역할용 명령에 한 줄이 더해져 정책이 추가됩니다. 콘텐츠 수준에서는 다음과 같습니다.

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM은 사용자 자체의 인라인 정책을 모두 합쳐 2,048자로 제한하므로, **액세스 키** 를 쓰면 정책은 사용자가 가입하는 그룹 `OneUptimeDataSecurity` 에 들어갑니다.

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

Azure에서는 콘텐츠 수준이 **Monitoring Reader** 와 같은 범위에 **Storage Blob Data Reader** 를 추가합니다.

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

Google Cloud에서는 두 역할을 추가합니다.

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

더 낮은 수준의 명령은 AWS 정책을 더 낮은 수준의 정책으로 바꿉니다. **꺼짐** 은 아무것도 추가하지 않으므로, 이전 명령이 부여한 것은 직접 삭제할 때까지 그대로 남습니다. AWS의 `OneUptimeDataSecurity` 정책은 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity` 로 삭제하고, Azure와 Google Cloud에서는 콘텐츠 수준의 역할을 삭제하세요. 어느 경우든 데이터 보안은 즉시 읽기를 멈춥니다. 연결의 수준이 허용하는 것만 읽기 때문입니다. [데이터 보안 설정하기](/docs/data-security/setup)에는 정책의 모든 작업과, 데이터 보안이 읽은 것 중 무엇을 보관하는지가 나와 있습니다.

## 보안 케이스 확인

AWS에서는 같은 연결로, 공격이 IAM 사용자나 역할에서 바꾼 것이 되돌려졌는지 [보안 케이스](/docs/telemetry/security-cases#oneuptime이-단계를-확인하는-방법)가 확인하게 할 수도 있습니다. 공격이 만든 액세스 키, 설정한 콘솔 비밀번호, 연결하거나 작성한 정책, 사용자를 추가한 그룹, 활성화한 MFA 기기, 만든 사용자나 역할, 역할에 설정한 신뢰 정책입니다. **추가 필드** 아래의 **보안 케이스 확인** 은 켜기 전까지 **꺼짐** 이며, 양식에 표시되는 명령도 이에 따라 바뀝니다. 각 작업은 읽기만 하며 비밀은 읽지 않습니다. 액세스 키의 ID와 활성 여부는 읽지만 키 자체는 읽지 않고, 콘솔 비밀번호가 설정되어 있다는 것은 읽지만 비밀번호 자체는 읽지 않습니다. 정책이 무엇을 허용하는지 담은 인라인 정책의 문서는, 그 문서를 사람이 되돌려 놓은 문서와 구별하기 위해 공격이 작성한 정책에 대해서만 읽습니다. 공격이 작성한 문서가 OneUptime이 CloudTrail 이벤트에서 보관하는 1,000자보다 길면, 모든 연결이 바뀐 내용을 읽기 위해 가진 `cloudtrail:LookupEvents` 로 계정의 CloudTrail 이벤트 기록에서 전체를 다시 읽습니다.

| 케이스가 CloudTrail 이벤트에 나온 각 사용자와 역할에 대해 읽는 것 | 작업 |
| --- | --- |
| 사용자, 또는 사용자가 더 이상 없다는 것 | `iam:GetUser` |
| 액세스 키와 각 키의 활성 여부 | `iam:ListAccessKeys` |
| 콘솔 비밀번호가 있는지와 언제부터인지 | `iam:GetLoginProfile` |
| 관리형 정책, 인라인 정책의 이름, 공격이 작성한 인라인 정책의 문서 | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| 사용자가 속한 그룹 | `iam:ListGroupsForUser` |
| MFA 기기 | `iam:ListMFADevices` |
| 역할, 그 신뢰 정책이 신뢰하는 대상, 또는 역할이 사라졌는지 | `iam:GetRole` |
| 역할의 관리형 정책, 인라인 정책 이름, 공격이 작성한 인라인 정책의 문서 | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

역할용 명령에는 한 줄이 더해져 전용 인라인 정책 `OneUptimeSecurityCaseChecks` 가 추가되고, 조직의 StackSet은 이를 모든 계정의 역할에 넣습니다.

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

**액세스 키** 를 쓰면 정책은 사용자가 가입하는 같은 이름의 그룹 `OneUptimeSecurityCaseChecks` 에 들어갑니다.

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

케이스는 변경이 이루어진 계정에 닿는 연결을 통해서만 변경을 읽고, **보안 케이스 확인** 이 **꺼짐** 인 연결을 통해서는 IAM에 아무것도 묻지 않습니다. 그런 변경은 나열해 직접 확인하게 하고, 이 설정을 켜라고 안내합니다. **꺼짐** 은 아무것도 추가하지 않으므로, 이전 명령이 부여한 것은 `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks` 로 삭제할 때까지 그대로 남습니다. 설정이 역할을 읽기 전에 실행한 명령은 사용자 읽기만 허용하고, 인라인 정책의 문서를 읽기 전에 실행한 명령은 어떤 문서 읽기도 허용하지 않습니다. 연결의 명령을 다시 실행하세요. 그때까지 케이스는 그런 변경을 나열해 직접 확인하게 하고, 명령을 실행하라고 안내합니다.

## OneUptime이 읽는 것

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| 리소스 | 사용하는 모든 리전에서 OneUptime이 아는 유형의 모든 리소스(Cloud Control에서) | 구독의 모든 리소스(Resource Graph에서) | 프로젝트의 모든 리소스(Cloud Asset Inventory에서) |
| 메트릭 | 각 서비스의 주요 메트릭(예: 인스턴스의 CPU, 네트워크, 상태 검사) | 리소스당 최대 20개의 주요 메트릭 | 각 리소스 유형의 주요 메트릭 |
| 변경 사항 | CloudTrail 관리 이벤트 | 활동 로그의 관리 이벤트 | Admin Activity 감사 로그 |
| 상태 이벤트 | AWS Health | Service Health 및 Resource Health | Service Health |
| 비용 | 매일의 비용을 청구 비용, 상각 비용, 순비용으로, 서비스와 리전별로, 리소스별 비용이 켜져 있으면 리소스별로도 Cost Explorer에서 | 매일의 비용을 실제 비용과 상각 비용으로, 리소스와 서비스별로 Cost Management에서 | 매일의 비용을 크레딧 포함과 미포함으로, 서비스, 리전, 리소스별로 BigQuery 결제 내보내기에서 |
| 지출을 줄이는 방법 | Cost Optimization Hub | Azure Advisor | Recommender |
| 약정 | Savings Plans와 예약 인스턴스: 충당 범위와 사용된 비율을 Cost Explorer에서, 각각의 종료일을 Cost Explorer와 Savings Plans API에서 | 절약 플랜과 예약: 충당 범위를 Cost Management에서, 각각의 종료일을 Reservations Reader와 Savings plan Reader로 | 약정 사용 할인: 충당 범위를 BigQuery 결제 내보내기에서, 각 Compute Engine 약정의 종료일을 Cloud Asset Inventory에서 |
| 읽기 간격 | 10분 | 5분 | 5분 |
| 삭제된 리소스 | 전체 목록에 더 이상 없으면 보관 처리 | 전체 목록에 더 이상 없으면 보관 처리 | 전체 목록에 더 이상 없으면 보관 처리 |

각 읽기는 이전 읽기가 멈춘 곳에서 이어지므로 각 데이터 포인트와 각 변경 사항은 한 번만 기록됩니다. 보안 이벤트에서 **클라우드 감사 로그**를 켜면 같은 읽기로 계정의 감사 로그도 [보안 이벤트](/docs/telemetry/security-events#클라우드-계정의-감사-로그-읽기)로 보관합니다. 새 연결의 첫 읽기는 일 분 안에 시작되며 메트릭은 한 시간, 변경 사항은 2시간 전까지 거슬러 올라가고, 중단된 뒤의 읽기는 대부분의 메트릭은 최대 6시간, 변경 사항은 최대 24시간까지 거슬러 올라갑니다. 메트릭만 보고하고 어떤 목록에도 없는 리소스는 메트릭 없이 7일이 지나면 보관 처리됩니다. When OneUptime can't read an account, because its secret ran out or a role was taken away, its resources stay, as **Not reporting**: only the days in which the account is read count. When you delete a connection or turn it off, its resources are archived 7 days later. 비용은 하루에 두 번, 지출을 줄이는 방법과 약정은 하루에 한 번 읽습니다.

OneUptime의 호출은 클라우드 요금으로 클라우드 계정에 청구됩니다. 리소스 나열, 변경 사항 및 상태 이벤트 읽기, 지출을 줄이는 방법 읽기, Azure 비용 읽기는 무료이며, 메트릭 읽기와 AWS 및 Google Cloud 비용 읽기에는 비용이 듭니다. 테스트는 찾은 항목의 비용을 추정하며, 덜 자주 읽을수록 비용이 줄어듭니다. **추가 필드**에서 **메트릭 읽기 간격**을 변경하세요.

| 클라우드 | 가격 |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: 메트릭 1,000개당 $0.01이며, 리소스의 주요 메트릭 하나는 읽기마다 메트릭 하나입니다 |
| AWS 비용 | Cost Explorer: 요청당 $0.01. 비용 읽기 한 번에 요청을 두 번 또는 조금 더, 약정은 하루에 열 번에서 열여섯 번, 리소스별 비용은 하루에 몇 번 더 보냅니다 |
| Azure | 구독마다 매월 처음 1,000,000회의 메트릭 읽기는 무료이며, 그 이후에는 1,000회당 $0.01 |
| Google Cloud | 매월 처음 1,000,000개의 시계열 읽기는 무료이며, 그 이후에는 백만 개당 $0.50 |
| Google Cloud 비용 | 결제 내보내기 쿼리는 BigQuery 요금입니다. 매월 처음 1 TiB는 무료이며, 그 이후에는 TiB당 $6.25 |

Service Bus 또는 Event Hubs 네임스페이스의 주요 메트릭은 `EntityName` 차원으로 나뉘어 큐, 토픽, 이벤트 허브마다 읽히며, 읽을 때마다 네임스페이스당 같은 한 번의 호출로 읽힙니다: 5분마다 읽으면 큐가 50개인 네임스페이스도 큐가 하나인 네임스페이스처럼 시간당 12번 호출합니다. 한 번의 읽기는 네임스페이스당 최대 1,000개를 읽고, 그보다 많으면 그렇다고 알려 줍니다. 각각의 메트릭은 Collector의 `azure_monitor` 리시버와 같은 방식으로 나뉘어 [큐](/docs/telemetry/queues#azure-service-bus) 아래 해당 페이지에 표시되며, 그 리시버도 큐의 메트릭을 읽으면 리시버의 값을 유지하고 연결의 값은 제외하므로, 어떤 것도 두 번 세지 않습니다.

Container App의 `Requests`는 페이지에서 5xx 응답을 구분할 수 있도록 상태 코드 범주마다 읽히며, 같은 구독과 리전의 Container Apps가 함께 쓰는 별도의 호출로 읽힙니다: 5분마다 읽으면 최대 50개의 Container Apps도 하나일 때처럼 시간당 12번의 호출이 늘어납니다.

Azure Monitor의 메트릭은 많은 리소스를 읽을 때 Microsoft가 권장하는 방식으로 읽힙니다. 같은 메트릭으로 읽히는 한 구독, 리전, 유형의 리소스는 최대 50개씩 `metrics:getBatch` 호출을 함께 사용하고, 각 호출은 그 안의 모든 메트릭이 제공되는 집계만 요청하며, 한 구독의 리전마다 동시에 최대 4개의 호출이 실행되고, Azure가 바쁘다고 응답하는 동안에는 더 적게 실행됩니다. Azure가 제한한 호출은 잠시 기다린 뒤, 또는 Azure가 요청하는 만큼 기다린 뒤 다시 보내지며, Azure가 너무 바빠 응답하지 못한 메트릭은 같은 읽기와 다음 읽기에서 다시 요청됩니다. Azure가 어떤 리소스에 대해 제공하지 않는다고 응답한 메트릭은 하루 동안 다시 요청되지 않습니다. Azure Monitor가 확인할 수 없는 리소스도 하루 동안 다시 요청되지 않으며, 읽기는 이러한 리소스를 모두 하나의 경고에 표시합니다. 같은 호출의 다른 리소스는 계속 읽히며, Azure가 그 호출을 거부한 경우에는 하나씩 읽힙니다. Azure Monitor는 프라이빗 엔드포인트 전용 네트워크 인터페이스의 메트릭을 보관하지 않으므로, 그 메트릭은 요청되지 않습니다. 일괄 읽기에는 구독 자체에 대한 **Monitoring Reader** 역할이 필요하며, 설정 명령이 이를 부여합니다. 앱이 일부 리소스에만 이 역할을 가진 경우 해당 리소스는 하나씩 읽히고, 읽기가 그 사실을 알립니다. 리소스 페이지의 메트릭 위에는 마지막으로 읽은 시각이 표시되고, **이유 보기**는 읽지 못한 메트릭을 Azure의 응답과 함께 나열합니다.

Azure Monitor가 가장 세밀해도 5분 단위로만 보관하는 일부 주요 메트릭(App Service 앱의 상태 확인, Azure Cosmos DB 계정의 스토리지 등)은 15분마다 별도의 호출로 읽으며, 호출당 3개의 포인트를 가져옵니다: 5분마다 읽으면 그런 리소스는 한 시간에 호출이 4번 더 들고, 그런 메트릭이 없는 리소스는 더 들지 않습니다. 리소스 페이지의 각 행에는 5분마다 들어온다고 표시됩니다. 이런 메트릭의 모니터에는 30분 이상의 기간을 지정하세요. 호출 사이에도 리소스는 그 마지막 값을 40분이 지날 때까지 유지하므로, 값이 리소스 페이지와 상태에서 나타났다 사라졌다 하지 않으며, 각 타일에는 그 값이 얼마나 오래되었는지 표시됩니다. 상태 확인이 설정된 App Service 앱은 그 상태 확인으로 판단됩니다: 인스턴스 하나라도 실패하면 **저하됨**, 통과하는 인스턴스가 절반 미만이면 **비정상**입니다. Azure Cosmos DB 계정의 페이지는 데이터 크기, 인덱스 크기, 문서 수로 시작합니다. Azure Monitor가 한 시간 단위로 보관하는 주요 메트릭도 몇 가지 있습니다(예: Azure Storage 계정의 사용 용량). 이런 메트릭은 한 시간에 한 번, 2시간 지난 값으로 읽히며, 4시간이 지날 때까지 유지됩니다. App Service 앱의 파일 시스템 사용량은 Azure Monitor가 6시간 단위로 보관하므로, 6시간마다, 측정하는 기간이 지나고 12~18시간 뒤에 들어오며, 19시간이 지날 때까지 유지됩니다.

Compute Engine VM의 메모리와 디스크 사용률은 Google Cloud 자체 메트릭이 아닙니다: VM 내부에서 [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation)가 보고합니다. OneUptime은 에이전트가 실행되는 각 VM에서 이를 읽고 메모리와 가장 많이 찬 디스크가 얼마나 찼는지 판단합니다. 에이전트가 없는 VM의 페이지에는 에이전트가 필요하다고 표시되고 Google의 설치 안내로 연결됩니다. 에이전트를 실행하는 VM이 없는 프로젝트는 읽을 때마다가 아니라 한 시간에 한 번 확인합니다. 이를 보고하는 VM에는 권장 모니터 세 가지가 더 제안되며, 모두 15분 동안 판단합니다: 메모리가 95% 이상인 경우, 그리고 디스크 중 하나가 90% 이상인 경우와 95% 이상인 경우입니다. 각 모니터의 인시던트에는 VM을 무엇이 채우는지 보여 주는 `gcloud compute ssh` 명령이 담기며, Google Cloud Shell에서 실행할 수 있습니다. 에이전트가 없는 VM에는 세 가지 중 어느 것도 제안되지 않습니다.

리소스의 **메트릭** 탭에서 **메트릭 나열**을 선택하면, 리소스의 클라우드가 그 리소스에 대해 게시하는 다른 메트릭이 **다른 메트릭** 아래에 나열되며, 나열에는 비용이 들지 않습니다. 목록의 메트릭에서 **추가**를 누르면 다음 읽기부터 그 메트릭을 주요 메트릭과 함께 읽습니다. 그 리소스에 대해서만 읽거나 연결이 읽는 같은 유형의 모든 리소스에 대해 읽을 수 있으며, 주요 메트릭처럼 차트로 보고 경고를 설정할 수 있습니다. 대화 상자는 추가하기 전에 청구 금액이 얼마나 늘어나는지 먼저 알려 줍니다. 차원이 있는 메트릭은 Azure의 `ApiName`이나 AWS 로드 밸런서의 `AvailabilityZone`처럼 그중 한 차원으로 분할해 추가할 수도 있습니다. 이때 값마다 시리즈가 하나씩 생기며, 리소스당 최대 10개까지입니다. Google Cloud는 읽기가 반환하는 시계열마다 요금을 부과하므로, OneUptime은 각 리소스에서 가장 활발한 값 10개만 요청하고 매시간 그 값이 무엇인지 확인합니다. Ops Agent가 실행되어 이런 메트릭을 보고하기 시작한 VM은 다음 읽기부터 읽습니다. Google Cloud가 값의 순위를 매길 수 없는 메트릭은 매시간 모든 값에서 가장 활발한 값을 찾으므로 Google Cloud가 그 모두에 요금을 부과합니다. 대화 상자는 추가하기 전에 이를 알리고 비용에 포함합니다. **제거**를 누르면 그 메트릭을 읽는 모니터, 대시보드 위젯, SLO, 기록 규칙이 각각 링크로 먼저 표시됩니다. 메트릭을 제거하면 이들은 새 데이터를 받지 못하게 되기 때문입니다. 유형의 모든 리소스에 추가한 메트릭은 **제거**에서 이들이 읽는 리소스에만 유지할 수도 있어, 나머지 리소스에는 더 이상 비용이 들지 않습니다. 추가한 메트릭은 리소스당 최대 10개, 연결당 최대 50개까지 읽으며, 프로젝트 소유자와 프로젝트 관리자가 추가하고 제거할 수 있습니다. 또한 리소스 메트릭의 각 섹션은 표시된 시간 범위에 리소스가 보고하지 않은 주요 메트릭의 개수를 보여 줍니다. 그 개수를 열면 언제부터 보고되지 않았는지와 가능성이 높은 이유(복제본만 보고하는 메트릭이거나 클라우드가 거부한 읽기 등)를 해결 방법과 함께 볼 수 있습니다.

클라우드가 지원 중단한 주요 메트릭 두 개는 더 이상 읽지 않습니다: Azure Cosmos DB 계정의 `ServerSideLatency`는 `ServerSideLatencyDirect`와 `ServerSideLatencyGateway`가 대체하고, Pub/Sub 토픽의 `pubsub.googleapis.com/topic/send_message_operation_count`는 `pubsub.googleapis.com/topic/message_sizes_count`가 대체합니다. 이 중 하나를 읽던 Metrics 모니터는 이제 대체하는 메트릭을 읽으며, 그 **개요**의 **최근 활동**에 무엇이 바뀌었는지 표시됩니다: Cosmos DB 모니터는 계정이 보고하는 지연 시간(direct 또는 gateway)을 같은 임계값으로 읽고, Pub/Sub 모니터는 초당 게시 작업 대신 분당 게시된 메시지를 읽으므로, 이와 비교하는 각 임계값은 이전의 60배가 됩니다. 옮겨진 모니터의 기준을 검토하세요. 대시보드의 차트와 SLO의 메트릭도 같은 방식으로 옮겨집니다. 옮길 수 없었던 모니터(예: 응답 코드별로 게시를 읽는 Pub/Sub 모니터)를 위해서는 메트릭을 계속 읽으며, 그 **개요**에서 대신 무엇을 읽어야 하는지 알려 줍니다. 두 지연 시간 중 어느 것도 보고하지 않았던 Cosmos DB 계정의 모니터는 계정이 하나를 보고한 뒤 한 시간 안에 옮겨집니다.

## OneUptime에서 보는 것

- **계정 페이지.** **클라우드 → 계정**에서 계정의 개요는 리소스를 유형과 리전별로 세고, 연결이 마지막으로 읽은 시각을 알려 줍니다. **리소스**는 리소스를 나열하고, **변경 사항**은 계정에서 바뀐 내용을 최신순으로 나열하며, **토폴로지**는 리전, 그 안의 네트워크, 각각에서 실행되는 것을 연결된 리소스의 열린 인시던트 및 경고와 함께 그립니다. **변경 사항**에서 OneUptime AI가 만든 변경에는 **OneUptime AI**라고 표시되며, 수정한 인시던트나 경고, 승인한 사람(또는 스스로 실행되었다는 사실), 그리고 계정의 **AI 활동**에 있는 해당 항목으로 가는 링크가 함께 나옵니다. **피드**는 계정이 OneUptime에 들어온 경위, 클라우드 AI 에이전트의 연결이나 재설정, 그리고 OneUptime AI가 계정에서 할 수 있는 일을 누가 변경했는지 기록합니다. **연결**은 각 리소스가 연결된 대상을 그 주위에 그립니다. 처음에는 계정에서 가장 많이 연결된 리소스를, 그다음에는 선택한 리소스, 검색 또는 주의가 필요한 항목을 가운데에 두고, 클릭하면 리소스가 가운데로 옮겨집니다. 리소스의 **연결된 리소스** 카드에서 **토폴로지에서 열기**를 누르면 그곳에서 열립니다.
- **리소스의 변경 사항.** 변경 사항은 바뀐 리소스와 그 계정에 연결된 변경 이벤트로 저장되며, 리소스의 메트릭 차트에 인시던트 및 경고와 함께 마커로 그려집니다. 어떤 리소스로도 필터링되지 않은 차트에는 클라우드 계정의 활동 로그가 나오지 않으므로, 바쁜 계정이 배포를 밀어내지 않습니다. 공급자의 상태 이벤트는 그대로 표시됩니다.
- **인시던트와 경고.** 모니터, 인시던트 또는 경고의 연결된 리소스에서 클라우드 리소스를 연결하면 그 인시던트와 경고가 리소스 페이지에 나열됩니다. 호스트가 직접 또는 DNS를 통해 리소스의 엔드포인트로 이어지는 웹사이트, API, SSL, ping 또는 포트 모니터는 **연결된 리소스** 카드의 **추천 클라우드 리소스**에 그 리소스를 표시합니다. 연결하려면 **리소스 연결**을 선택합니다.
- **리소스의 상태.** 각 읽기는 리소스 주요 메트릭의 최신 값을 보관하고 판단합니다. 리소스에는 **정상**, **저하됨** 또는 **비정상**이 상태 확인 실패나 거의 찬 스토리지 같은 이유와 함께 표시되며, 메트릭이 멈추면 **보고 없음**이 표시됩니다. **클라우드 → 개요**와 계정의 개요에는 주의가 필요한 항목이 가장 급한 것부터 나열됩니다. 리소스 페이지는 가상 머신의 CPU, 메모리, 네트워크, 디스크처럼 그 종류를 읽는 수치로 시작하며, 마지막 읽기에서 가져오지 못한 수치는 **보고되지 않음**으로 표시됩니다. 읽기는 리소스의 상태가 바뀌면 바로 기록하고, 페이지의 수치는 그중 하나가 절반이나 두 배가 되거나 기록된 지 20분이 지나면 기록합니다.
- **권장 모니터.** 계정의 **권장 사항**에는 OneUptime이 그 리소스에 권장하는 모니터가 리소스 유형별로, 각각의 대상 리소스와 이미 설정된 수와 함께 나열됩니다. 리소스 하나에 추가하거나 같은 유형의 모든 리소스에 한 번에 추가할 수 있으며, 사이드 메뉴는 아직 설정해야 하는 것을 셉니다. 리소스의 **권장 사항** 탭에는 그 리소스용 모니터가 제공됩니다. 각 모니터는 연결이 읽는 주요 메트릭을 5분마다, AWS에서는 최근 30분, Azure와 Google Cloud에서는 최근 15분에 걸쳐 읽으며, 해당 리소스에 연결됩니다. 더 드물게 읽는 연결에서는 각 모니터가 한 번의 읽기로 들어오는 모든 값을 판단할 수 있도록 더 긴 기간을 읽습니다. 1시간마다 읽으면 최근 2시간입니다. 간격을 바꾸기 전에 만든 모니터는 그 기간을 그대로 유지합니다. 오류나 제한된 요청 같은 개수는 그 기간 전체에 걸쳐 합산되므로, [메트릭을 스트리밍하는](/docs/telemetry/cloud-streaming) 계정과 읽히는 계정은 똑같이 경고하며, 스트리밍하는 계정이 더 빨리 경고합니다. ACM이 하루에 두 번 게시하는 인증서의 만료까지 남은 일수는 1시간마다 읽힙니다. 그 모니터는 최근 2일을 읽고, 인증서의 남은 기간이 30일 이하가 되거나 인증서가 만료되어 ACM이 게시를 멈추면 경고합니다. RDS 인스턴스의 연결 수는 그 클래스와 엔진의 연결 한도의 90%와 비교됩니다. [유지 관리 이벤트](/docs/scheduled-maintenance/creating-events)가 리소스를 포함하는 동안에는 그 모니터가 인시던트나 경고를 열지 않습니다. 상태 확인이 설정된 App Service 앱에는 두 가지가 더 제안되며, Azure Monitor가 그 메트릭을 5분 단위로 보관하므로 최근 30분을 읽습니다: 인스턴스가 상태 확인에 실패할 때와 인스턴스의 절반 미만만 통과할 때입니다. 각 인시던트에는 실패한 인스턴스를 알려 주는 Azure Cloud Shell용 명령이 함께 나옵니다.
- **계정의 비용.** **클라우드 → 지출 → 비용**은 매일의 지출과 그 쓰임을 그리고, **클라우드 → 지출 → 절감**은 지출을 줄이는 방법을 나열하며, **클라우드 → 지출 → 예산**은 한 달, 분기 또는 한 해의 비용이 예상보다 커지기 전에 알리고, **클라우드 → 지출 → 예측**은 앞으로의 달 비용이 얼마로 예상되는지 알려 줍니다. [클라우드 비용과 절감](/docs/telemetry/cloud-costs)을 참고하세요.

## 절감 작업

같은 연결로 OneUptime이 찾은 절감을 실행하게 할 수도 있습니다: 소유자가 승인한 것, 절감 AI 규칙이 실행하는 것, 근무 시간 외 스케줄의 중지입니다([클라우드 비용과 절감](/docs/telemetry/cloud-costs#절감-실행)). **추가 필드**의 **절감 작업**은 다른 것을 선택할 때까지 **꺼짐**이며, 양식에 표시되는 명령도 그에 맞게 바뀝니다:

| 절감 작업 | OneUptime이 변경할 수 있는 것 | 명령이 추가하는 것 |
| --- | --- | --- |
| **꺼짐** | 없음: 연결은 읽기만 합니다. | 없음 |
| **중지, 시작, 정리** | 인스턴스와 데이터베이스 중지 및 시작, gp2 볼륨의 gp3 변경, 최종 스냅샷 후 연결되지 않은 디스크 삭제와 그 스냅샷에서의 재생성, 오래된 스냅샷이나 사용하지 않는 이미지 삭제, 사용하지 않는 주소 해제 | AWS: 역할 또는 사용자의 인라인 정책 `OneUptimeSavingsActions`. Azure: 각 구독의 사용자 지정 역할 **OneUptime Savings Actions**. Google Cloud: 각 프로젝트의 사용자 지정 역할 `oneuptimeSavingsActions`와 켜 둔 Compute Engine API |
| **중지, 시작, 정리, 크기 조정** | 위의 모든 것에 더해, 인스턴스나 데이터베이스를 권장 크기로 조정(다시 시작됨) | 같은 것(크기 조정 포함) |

정책과 역할은 다음 작업만 허용합니다:

| 클라우드 | 중지, 시작, 정리 | 크기 조정 |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

AWS에서 `ec2:CreateTags`는 스냅샷이나 볼륨을 만드는 동안에만 허용되며, OneUptime이 어떤 변경을 위해 무엇을 만들었는지 표시합니다. 아무것도 저절로 바뀌지 않습니다: 모든 변경은 소유자의 승인, 절감 AI 규칙 또는 스케줄을 기다립니다. 액세스를 거두려면 **절감 작업**을 **꺼짐**으로 설정하고 정책이나 역할을 삭제하세요. 그 뒤에 요청된 변경은 이유를 알려 주며 실패하고 아무것도 바꾸지 않습니다.

## AI가 문제를 해결하도록 허용

OneUptime AI는 조사하는 동안 위의 읽기 전용 액세스로 연결된 모든 계정을 읽습니다. 서비스 재시작, 스케일 아웃, 롤백처럼 문제 해결까지 맡기려면 **클라우드 → 계정**에서 계정을 열고 그 **개요**의 **AI 에이전트** 카드에서 **AI가 문제를 해결하도록 허용**을 선택하세요.

대화 상자는 질문 하나, **AI에게 어디까지 맡기시겠습니까?** 를 묻습니다. 기본값인 **먼저 물어보기**는 OneUptime AI가 수정을 하나씩 제안하고 사람이 클릭 한 번으로 승인하는 방식이고, **안전한 수정은 스스로 적용하기**는 안전한 변경은 자동으로 실행되고 더 위험한 변경은 여전히 승인을 기다리는 방식입니다. 그 밖의 모든 것은 **추가 필드**에 안전한 기본값이 있습니다. 그다음 이 계정용으로 작성된 명령 하나를 보여 줍니다. 계정에서 역할을 만들 수 있는 사용자로 로그인해 AWS CloudShell, Azure Cloud Shell 또는 Google Cloud Shell에서 실행하세요. 명령은 켜진 변경만 할 수 있는 역할을 만들고, 그 역할로 계정 안에서 클라우드 AI 에이전트를 시작합니다. 에이전트는 몇 분 안에 스스로 연결되고 대화 상자에도 그렇게 표시됩니다. 다시 붙여 넣을 것은 없습니다.

명령에는 이 계정의 에이전트 전용으로 만든 키가 들어 있으며, 에이전트가 이 키로 연결할 때까지 하루 동안 유효합니다. 새 키는 대화 상자를 다시 열면 받을 수 있습니다. 에이전트를 재설정하고 계정을 편집할 수 있는 사람만 키를 받습니다.

AWS Organization을 읽는 연결이 찾은 AWS 계정에서는 대화 상자가 **어떤 계정에?** 도 묻습니다. **조직의 모든 계정** 을 선택하면 관리 계정의 AWS CloudShell에서 명령 하나로 조직의 모든 계정에 에이전트를 설정합니다. 각 에이전트는 자체 키와 같은 최소 권한 역할을 가지며, 어느 계정의 에이전트가 연결되었는지 목록으로 보여 줍니다.

에이전트는 계정에서 한 달 내내 실행되며, 사용 중인 클라우드가 정가로 청구합니다. Google Cloud에서는 아무것도 들어올 수 없는 전용 네트워크의 작은 전용 VM에서 실행됩니다. 조직이 VM에 외부 IP 주소를 허용하지 않는 프로젝트라면 **추가 필드**의 **에이전트 실행 위치**에서 **Cloud Run**을 선택하세요:

| 클라우드 | 실행되는 것 | 대략 |
| --- | --- | --- |
| AWS | 0.25 vCPU와 0.5 GB의 ECS Fargate 태스크 하나와 그 퍼블릭 IPv4 주소, `us-east-1` 요금 기준 | 월 $13 |
| Azure | 0.25 vCPU와 0.5 GiB의 Container Apps 복제본 하나, 구독의 월간 무료 제공량인 180,000 vCPU-초와 360,000 GiB-초를 뺀 후 | 월 $14 |
| Google Cloud | `e2-micro` Compute Engine VM 하나와 그 10 GB 표준 부팅 디스크 및 외부 IPv4 주소, `us-central1` 요금 기준. Google Cloud 무료 등급은 `us-central1`, `us-west1`, `us-east1`에서 매월 `e2-micro` VM 하나를 충당합니다 | 월 $10 |
| Google Cloud, Cloud Run에서 | CPU가 항상 할당된 1 vCPU와 0.5 GiB의 Cloud Run 인스턴스 하나(vCPU 하나를 통째로 사용), 월간 무료 등급인 240,000 vCPU-초와 450,000 GiB-초를 뺀 후 | 월 $45 |

에이전트가 변경할 수 있는 것, 각 변경의 단계와 실행 취소 방식, 로그를 읽는 방법: [인프라 AI 에이전트](/docs/ai/infrastructure-ai-agents#클라우드-계정에서).

## 문제 해결

:::details 테스트에서 키 또는 비밀이 수락되지 않았다고 표시됨
명령이 출력한 내용을 모두 복사해 다시 붙여 넣으세요. 방금 만든 키는 작동하기까지 잠시 걸릴 수 있습니다. 만료된 Azure 비밀도 거부됩니다. 명령을 다시 실행하세요.
:::

:::details 테스트에서 로그인은 되지만 읽을 수 없음
명령을 다시 실행하세요. OneUptime에 필요한 역할이 부여됩니다. AWS에서는 양식이 이 프로젝트에 대해 보여 주는 명령을 실행하세요. 다른 프로젝트용으로 만든 역할은 그 프로젝트의 외부 ID를 신뢰하며, 이 프로젝트의 외부 ID는 신뢰하지 않습니다.
:::

:::details 역할이 프로젝트의 외부 ID 없이 OneUptime의 로그인을 허용함
역할의 신뢰 정책이 `sts:ExternalId` 조건으로 프로젝트의 외부 ID를 요구하지 않으므로, 역할의 ARN을 아는 모든 프로젝트가 OneUptime을 통해 계정을 읽을 수 있고, OneUptime은 이 역할을 사용하지 않습니다. 메시지에 표시된 조건을 OneUptime을 신뢰하는 정책 문에 추가하거나, 명령을 다시 실행하고 출력되는 역할을 연결하세요. 테스트는 역할을 바로 다시 확인하며, 통과하면 읽기도 곧바로 역할을 사용합니다. 테스트하지 않으면 읽기가 한 시간 안에 역할을 다시 확인합니다.
:::

:::details Google Cloud에서 명령이 키를 만들 수 없음
조직 정책 `iam.disableServiceAccountKeyCreation`이 서비스 계정 키를 금지할 수 있습니다. 조직 관리자에게 이 프로젝트에 대한 예외를 요청하거나, [자체 컬렉터로 메트릭을 보내세요](/docs/telemetry/cloud-resources).
:::

:::details 리소스가 표시되지 않음
첫 읽기는 메트릭을 보고하는지와 관계없이 계정의 모든 리소스를 나열합니다. 연결이 작동하지 않으면 **클라우드 → 연결**의 **오류 보기**에서 마지막 읽기가 실패한 이유를 확인할 수 있습니다.
:::

:::details 조직의 일부 계정이 없음
연결 하나는 계정, 구독 또는 프로젝트를 최대 50개까지 읽으며, 더 있으면 읽을 때마다 그렇다고 알립니다. 나머지는 별도의 연결로 연결하세요.
:::

:::details 읽기에 경고가 있음
작동하는 읽기도 일부 리소스에 대해 클라우드가 반환하지 않은 메트릭이나, 네임스페이스에서 처음 1,000개를 넘는 큐처럼 일부를 빠뜨릴 수 있습니다. 그러면 **클라우드 → 연결**에서 연결 상태에 마지막 읽기의 경고 수가 표시됩니다. 선택하면 각 경고를 읽을 수 있습니다. Azure Monitor가 일부 리소스를 확인할 수 없었다는 경고에는 해당 리소스가 Azure의 응답과 함께 표시됩니다. Azure Monitor에는 그 메트릭이 없으므로 하루 뒤에야 다시 요청되며, 나머지 리소스는 평소대로 읽힙니다.
:::

## 다음 단계

:::cards
- [클라우드 리소스](/docs/telemetry/cloud-resources): 대신 자체 OpenTelemetry Collector를 실행하거나 CloudWatch 메트릭을 스트리밍합니다.
- [배포 및 변경 사항](/docs/telemetry/change-events): OneUptime이 기록하는 모든 변경 사항과 OneUptime AI가 이를 읽는 방식.
- [메트릭 모니터](/docs/monitor/metrics-monitor): 리소스의 메트릭으로 경고를 받습니다.
:::

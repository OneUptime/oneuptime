# 클라우드 환경

**클라우드 환경**은 관리형 클라우드 플랫폼에서 컨테이너가 실행되는 곳입니다. ECS 클러스터의 계정과 리전, Cloud Run 프로젝트와 리전, Container Apps 구독과 리전이 여기에 해당합니다. 올바른 리소스 속성을 가진 텔레메트리가 처음 도착하면 OneUptime이 환경을 만들고, 그곳에서 실행되는 모든 워크로드를 하나로 묶습니다. 직접 등록할 것은 없습니다.

환경은 별도의 제품인 앱 플랫폼에 표시됩니다. **앱 플랫폼 → 개요**는 환경을 플랫폼별로 묶고 응답이 끊긴 환경을 먼저 보여 주며, **앱 플랫폼 → 모든 앱**에는 환경에서 실행되는 모든 앱이, **앱 플랫폼 → 모든 환경**에는 모든 환경이 나열됩니다. 가상 머신, 버킷, 관리형 데이터베이스 같은 클라우드 계정의 리소스는 클라우드에 있습니다. [클라우드 리소스](/docs/telemetry/cloud-resources)를 참고하세요.

특정 클라우드 계정의 환경이나 앱을 보려면 **모든 환경** 또는 **모든 앱**을 **클라우드 계정** 필터 칩으로 거르세요. 이 칩은 환경이 있는 계정을 클라우드별로 나열하고, 선택한 계정 또는 나머지 모든 계정만 남깁니다. **클라우드 → 개요**의 **앱 플랫폼** 카드는 연결된 클라우드 계정에 있는 환경과 앱의 수를 세며, 각 숫자를 누르면 칩이 해당 계정으로 이미 설정된 목록이 열립니다. 칩을 지우면 전체 목록이 보입니다.

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): Fargate 또는 EC2의 태스크와 태스크별 CPU 및 메모리.
- [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run): 서버리스 함수로도 표시되는 서비스와 작업.
- [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps): 리전과 구독을 직접 설정하는 복제본.
- [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms): Elastic Beanstalk, App Runner, App Engine, App Service, Container Instances.
:::

## 작동 방식

```mermaid title="텔레메트리가 클라우드 환경이 되는 과정"
flowchart TB
    subgraph workload["워크로드"]
        direction LR
        app["OpenTelemetry SDK를<br/>사용하는 앱"]
        sidecar["사이드카 컬렉터<br/>(선택 사항)"]
    end
    app -->|"OTLP"| sidecar
    app -->|"OTLP + token"| ingest["OneUptime"]
    sidecar -->|"OTLP + token"| ingest
    ingest -->|"관리형<br/>cloud.platform"| env["클라우드 환경<br/>플랫폼 · 리전 · 계정"]
    ingest -->|"service.name"| svc["서비스"]
    env --> inst["인스턴스<br/>태스크마다 한 행"]
```

- **리소스 감지기가 워크로드가 실행되는 위치를 알려 줍니다.** SDK나 Collector에 있는 OpenTelemetry 리소스 감지기가 플랫폼의 메타데이터를 읽고, 워크로드가 보내는 모든 데이터에 `cloud.platform`, `cloud.account.id`, `cloud.region`을 설정합니다. 감지기가 없는 곳에서는 직접 설정합니다.
- **환경은 모든 것을 묶습니다.** 플랫폼, 계정, 리전이 같은 워크로드는 모두 하나의 환경에 들어갑니다. 서비스는 **서비스**에서 각자 자기 행을 유지합니다.
- **실행 중인 각 태스크가 인스턴스입니다.** 환경의 **인스턴스** 탭에는 실행 중인 태스크, 인스턴스, 복제본이 나열되며, 플랫폼이 제공할 수 있으면 실시간 CPU와 메모리도 표시됩니다.
- **각 서비스는 앱입니다.** ECS 서비스, Cloud Run 서비스, Container App은 각각 환경의 앱이며, OneUptime은 앱이 실행하는 리비전을 기록합니다. [앱과 배포](#앱과-배포)를 참고하세요.
- **스트리밍된 CloudWatch Logs도 포함됩니다.** [CloudWatch Logs를 스트리밍하는](/docs/telemetry/cloud-streaming) AWS 계정에서는 App Runner 서비스, Elastic Beanstalk 환경, ECS 작업과 클러스터의 로그가 각 환경의 **로그** 탭에 표시되며, 아직 어떤 앱도 보고하지 않은 환경은 이 로그와 함께 나타납니다. 앱은 만들어지지 않습니다. 앱은 자체 텔레메트리로 이름이 정해집니다.

## 시작하기 전에

- **수집 키.** **프로젝트 설정 → 텔레메트리 및 APM → 수집 키**에서 **서버** 키를 만들고 토큰을 복사합니다. [수집 키 만들기](/docs/telemetry/open-telemetry#수집-키-만들기)를 참고하세요. 토큰은 시크릿입니다. 해당 클라우드의 시크릿 저장소 어디에 보관하는지는 각 플랫폼 페이지에서 안내합니다.
- **애플리케이션의 OpenTelemetry.** OTLP를 내보내는 OpenTelemetry SDK, 또는 애플리케이션 옆에서 실행되는 OpenTelemetry Collector.

## 지원되는 플랫폼

| 플랫폼 | `cloud.platform` | `cloud.*`를 채우는 주체 | 인스턴스 식별자 | 가이드 |
| ------------------------- | --------------------------- | ---------------------- | --------------------------------- | ------------------------------------------------------------------ |
| AWS ECS / Fargate | `aws_ecs` | 리소스 감지기 | `aws.ecs.task.arn` | [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs) |
| AWS Elastic Beanstalk | `aws_elastic_beanstalk` | 리소스 감지기 | `host.id` | [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms) |
| AWS App Runner | `aws_app_runner` | 직접 설정 | `host.name` | [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms) |
| Google Cloud Run | `gcp_cloud_run` | 리소스 감지기 | `faas.instance` | [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run) |
| Google App Engine | `gcp_app_engine` | 리소스 감지기 | `faas.instance` | [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms) |
| Azure Container Apps | `azure_container_apps` | 리소스 감지기 | `azure.container_app.instance.id` | [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps) |
| Azure Container Instances | `azure_container_instances` | 직접 설정 | `host.name` | [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms) |
| Azure App Service | `azure_app_service` | 리소스 감지기 | `azure.app_service.instance.id` | [기타 클라우드 플랫폼](/docs/telemetry/cloud-other-platforms) |

- **리소스 감지기:** SDK 또는 Collector의 `resourcedetection` 프로세서에 있는 OpenTelemetry 리소스 감지기가 `cloud.*` 속성을 대신 설정합니다.
- **직접 설정:** 감지기가 없으므로 `OTEL_RESOURCE_ATTRIBUTES`에 속성을 넣습니다. 정확한 줄은 해당 플랫폼 페이지에 있습니다.
- **Azure 감지기는 아는 것이 적습니다.** Container Apps 감지기는 리전도 구독도 모르고, Node.js와 .NET의 App Service 감지기는 구독을 모릅니다(Collector의 감지기는 압니다). 빠진 값은 직접 설정하세요.
- **점으로 구분된 Azure 표기도 동작합니다.** Node.js와 .NET용 Azure 감지기는 `azure.container_apps`와 `azure.app_service`로 씁니다. OneUptime은 이를 받을 때 위의 밑줄 값으로 바꿉니다.

## OneUptime이 환경을 식별하는 방법

환경은 세 가지 리소스 속성의 조합마다 하나씩 존재합니다:

| 속성 | 필수 | 설명 |
| ------------------ | -------- | ------------------------------------------------------------------------------------------- |
| `cloud.platform` | 예 | [지원되는 플랫폼](#지원되는-플랫폼)의 값 중 하나 |
| `cloud.account.id` | 아니요 | AWS 계정 ID, Google Cloud 프로젝트 ID 또는 Azure 구독 ID |
| `cloud.region` | 아니요 | 리전(예: `us-east-1`, `us-central1`, `eastus`) |

OneUptime은 세 값을 `|`로 이어 **환경 키**를 만들고, 같은 값으로 환경 이름을 붙입니다(예: _AWS ECS · us-east-1 · 123456789012_):

```text title="Environment keys"
aws_ecs|123456789012|us-east-1
gcp_cloud_run|my-project|us-central1
azure_container_apps|00000000-0000-0000-0000-000000000000|eastus
```

> [!IMPORTANT]
> 빠진 부분은 키에 빈 세그먼트로 남습니다: `aws_ecs||us-east-1`. 따라서 `cloud.account.id`를 생략한 워크로드는 이를 설정한 워크로드와 다른 환경에 들어갑니다. 환경이 하나일 줄 알았는데 두 개로 보이는 가장 흔한 이유입니다.

### 인스턴스 식별자

환경 안에서 실행 중인 각 태스크, 인스턴스, 복제본은 **인스턴스**에 한 행씩 표시됩니다. 이름은 텔레메트리에 있는 다음 리소스 속성 중 처음 찾은 것에서 가져옵니다:

1. `aws.ecs.task.id`
2. `aws.ecs.task.arn`(태스크 ID로 줄임)
3. `faas.instance`
4. `azure.container_app.instance.id`
5. `azure.app_service.instance.id`
6. `service.instance.id`
7. `container.id`
8. `host.id`
9. `host.name`

플랫폼 자체의 식별자를 의도적으로 먼저 사용합니다. 사이드카 컬렉터와 애플리케이션의 SDK가 모두 볼 수 있고, 재시작해도 유지되기 때문입니다. SDK는 보통 프로세스마다 새 `service.instance.id`를 만들어 냅니다(Node.js SDK는 기본적으로 그렇게 합니다). 그래서 이것을 먼저 키로 쓰면 ECS 태스크 하나가 두 행으로 나뉩니다. `service.instance.id`는 플랫폼이 자체 식별자를 설정하지 않을 때 사용됩니다. [지원되는 플랫폼](#지원되는-플랫폼)의 **인스턴스 식별자** 열에는 각 플랫폼의 일반적인 구성에서 쓰는 속성이 나와 있습니다.

### 환경 추가하기

수집 과정에서 환경이 자동으로 만들어지므로 입력할 것이 없습니다. **앱 플랫폼 → 모든 환경**을 열고 **클라우드 환경 추가**를 클릭하세요. 앱이 실행되는 곳을 고르면, 가이드에 해당 플랫폼의 OpenTelemetry 설정이 OneUptime URL과 수집 키가 채워진 상태로 표시됩니다. 마지막 단계인 **연결 대기**가 환경의 첫 데이터가 도착한 시점을 알려 주고 환경으로 가는 링크를 보여 줍니다. 다른 이름을 표시하려면 환경의 **설정** 페이지에 있는 **환경 세부 정보** 카드에서 **세부 정보 편집**을 선택하고 **표시 이름**을 입력하세요.

## 앱과 배포

환경이 실행하는 각 서비스는 그 환경의 앱이며, 플랫폼 콘솔이 부르는 이름으로 표시됩니다. **앱 플랫폼 → 모든 앱**에는 모든 앱이 실행 중인 리비전과 지난 한 시간의 요청, 오류율, p95 지연 시간과 함께 나열되고, 환경의 **앱** 탭에는 그 환경의 앱이 나열됩니다. 트레이스를 보내지 않는 App Service 앱은 그곳에 대신 Azure Monitor의 사이트 수치를 보여 줍니다. Azure가 집계한 요청, 5xx 상태로 응답한 비율, 평균 응답 시간입니다. Container Apps, Cloud Run, App Engine, App Runner의 앱도 마찬가지로 해당 클라우드가 측정한 수치를 보여 줍니다. ECS 앱의 요청은 트레이스에서만 나옵니다.

| 플랫폼 | 앱 | 구분 기준 | 리비전 |
| --- | --- | --- | --- |
| AWS ECS / Fargate | `aws.ecs.task.family`, 없으면 `service.name` | `aws.ecs.cluster.arn` | `aws.ecs.task.revision`, 없으면 `service.version` 또는 `container.image.tag` |
| AWS Elastic Beanstalk | `service.name` | `deployment.environment.name` | `service.version` |
| AWS App Runner | `service.name` | — | `service.version`, 없으면 `container.image.tag` |
| Google Cloud Run | `faas.name`, 없으면 `service.name` | — | `faas.version`, 없으면 `service.version` |
| Google App Engine | `faas.name`, 없으면 `service.name` | — | `faas.version`, 없으면 `service.version` |
| Azure Container Apps | `service.name` | — | `service.version`, 없으면 `container.image.tag` |
| Azure Container Instances | `service.name` | — | `service.version`, 없으면 `container.image.tag` |
| Azure App Service | `service.name` | `deployment.environment.name` | `service.version` |

텔레메트리가 가진 첫 번째 속성이 앱의 이름이 되므로, 리소스 감지기가 없는 플랫폼의 앱도 `service.name`으로 앱이 됩니다. `service.name`이 설정되지 않았을 때 SDK가 보고하는 `unknown_service`는 어떤 앱의 이름도 되지 않습니다.

- **앱이 한 번도 실행하지 않은 리비전은 배포입니다.** OneUptime은 그 리비전이 어떤 리비전을 언제 대체했는지 기록합니다. OneUptime이 처음 본 리비전은 배포가 아니라 앱 기록의 시작입니다.
- **되돌아가는 것은 롤백입니다.** 앱이 실행하는 리비전이 15분 동안 아무것도 보고하지 않는데 이전에 실행하던 리비전이 계속 실행되면, OneUptime은 그 리비전으로의 롤백을 기록합니다.
- **둘 다 변경입니다.** 각각은 앱과 환경 차트의 점선, 환경 **피드**의 한 줄, 그리고 OneUptime AI가 환경의 인시던트를 조사할 때 읽는 [변경 이벤트](/docs/telemetry/change-events)가 됩니다. **앱 플랫폼 → 개요**의 **최근 배포**에는 가장 최근 것이 나열됩니다.
- **앱 하나에 대해 한 시간에 기록되는 새 리비전은 최대 12개입니다.** 그렇지 않으면 빌드마다 바뀌는 `service.version`이 매분 배포가 됩니다.

앱 페이지에는 요청, 오류, 지연 시간, 인스턴스와 지금 실행 중인 리비전을 보여 주는 **개요**, 리비전별 수치를 보여 주는 **리비전** 탭, 앱으로 필터링된 **인스턴스**, **로그**, **트레이스** 탭, 그리고 OneUptime이 앱에 권장하는 모니터를 보여 주는 **권장 사항** 탭이 있습니다. 권장 모니터는 실패한 작업, 오류 급증, 끊긴 트래픽, 느린 요청을 앱 자체의 스팬과 `http.server.request.duration`에서 읽으며, 각각 앱의 환경에 연결됩니다. **경고 설정**은 이 탭을 엽니다. 이름이 너무 길어 텔레메트리를 필터링할 수 없는 앱에서는 대신 **서비스**에 있는 앱 서비스의 권장 모니터를 엽니다.

앱이 한 번도 보내지 않은 숫자는 0으로 표시되지 않습니다. 트레이스를 보내지 않은 앱의 요청, 오류율, 지연 시간 타일에는 **수신된 트레이스 없음**이 표시되고, 텔레메트리가 인스턴스를 밝히지 않는 실행 중인 앱의 **인스턴스** 타일에는 **보고되지 않음**이 표시됩니다. 앱이 트레이스, 로그, 인스턴스, 버전을 보낼 때까지 앱의 **개요** 맨 위에는 **설정 점검**이 표시되어, 텔레메트리 종류마다 한 행씩 **수신**, **수신되지 않음**, **설정 필요** 중 하나와 무엇을 추가해야 하는지 알려 줍니다.

30일 동안 아무것도 보내지 않은 앱은 리비전과 함께 삭제되며, 30일 동안 어떤 인스턴스도 보고하지 않은 리비전도 앱이 아직 실행하고 있지 않다면 삭제됩니다. 이 일수는 환경의 마지막 텔레메트리부터 거슬러 세므로, 아무것도 보내지 않게 된 환경의 앱은 그대로 남습니다. 자체 호스팅 OneUptime에서는 `CLOUD_APP_RETENTION_DAYS`로 이 30을 설정합니다.

## 클라우드 환경이 아닌 것

| 실행 위치 | 표시되는 곳 | 이유 |
| ------------------------------------------------------------------------------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------- |
| EC2, Compute Engine, Azure VM (`aws_ec2`, `gcp_compute_engine`, `azure_vm`) | **호스트** | 가상 머신은 호스트입니다. [호스트 OpenTelemetry 수집기](/docs/telemetry/host-otel-collector)를 참고하세요 |
| EKS, GKE, AKS, 자체 관리형 Kubernetes | **Kubernetes** | `k8s.*` 속성으로 라우팅됩니다. [Kubernetes 에이전트](/docs/telemetry/kubernetes-agent)를 참고하세요 |
| Lambda, Cloud Functions, Azure Functions (`aws_lambda`, `gcp_cloud_functions`, `azure_functions`) | **서버리스 함수** | `faas.name`으로, 또는 FaaS `cloud.platform`이 있으면 `service.name`으로 라우팅됩니다. [서버리스 함수](/docs/telemetry/serverless-functions)를 참고하세요 |
| 로드 밸런서, 버킷, 관리형 데이터베이스 및 기타 IaaS·PaaS 리소스 | **클라우드 리소스** | Azure Monitor, CloudWatch, Cloud Monitoring이 게시하는 메트릭에서 발견됩니다. [클라우드 리소스](/docs/telemetry/cloud-resources)를 참고하세요 |

> [!NOTE]
> Cloud Run과 App Engine은 의도적으로 두 곳에 표시됩니다. 이들의 감지기는 관리형 `cloud.platform`과 `faas.name`을 모두 설정하므로, 각 서비스는 그 자체로 **서버리스 함수**이기도 하고, **클라우드 환경**은 그 프로젝트와 리전의 모든 서비스를 묶습니다. 같은 텔레메트리가 두 곳 모두에 기록됩니다.

## 워크로드 연결하기

각 플랫폼 페이지에는 해당 클라우드의 명령과 콘솔 화면으로 이 단계가 설명되어 있습니다. 개요는 다음과 같습니다:

:::steps
### 텔레메트리에 클라우드 속성 붙이기

:::tabs
@tab 사이드카 컬렉터
태스크, 인스턴스, 복제본 안의 두 번째 컨테이너입니다. 애플리케이션은 `localhost:4318`로 내보내고, Collector의 `resourcedetection` 프로세서가 지나가는 모든 데이터에 `cloud.*`를 붙입니다. 토큰은 Collector가 보관하며, ECS에서는 태스크별 CPU와 메모리도 보냅니다:

```yaml title="collector.yaml"
processors:
  resourcedetection:
    detectors: [env, ecs] # [env, gcp] on Cloud Run and App Engine; [env, azurecontainerapps] on Container Apps
    timeout: 5s
```
@tab SDK direct
애플리케이션의 SDK가 OneUptime으로 직접 내보냅니다. Node.js의 `OTEL_NODE_RESOURCE_DETECTORS=env,host,os,aws`처럼 SDK에서 플랫폼의 리소스 감지기를 켭니다. 언어별 설정은 각 플랫폼 페이지에 나와 있습니다. 추가 컨테이너가 없으므로 컨테이너 CPU와 메모리도 없습니다.
:::

### OneUptime으로 OTLP 내보내기

:::tabs
@tab 사이드카 컬렉터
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

Collector는 `${env:ONEUPTIME_TOKEN}`을 환경 변수에서 채웁니다. 이 환경 변수는 플랫폼이 시크릿 저장소(Secrets Manager, Secret Manager 또는 Container Apps 시크릿)에서 채웁니다.
@tab SDK direct
```bash
OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_TELEMETRY_INGESTION_TOKEN"
```
:::

OneUptime을 자체 호스팅한다면 `https://YOUR-ONEUPTIME-HOST/otlp`를 사용하세요.

### 연결 확인하기

```bash
curl -i https://oneuptime.com/otlp/v1/validate \
  -H "x-oneuptime-token: YOUR_TELEMETRY_INGESTION_TOKEN"
```

`200`과 `"valid": true`는 토큰이 받아들여졌다는 뜻입니다. `401`은 토큰을 알 수 없거나, 취소되었거나, 비활성화되었거나, 만료되었다는 뜻이며, 응답의 `message`가 그중 무엇인지 알려 줍니다. 첫 스팬, 로그 또는 메트릭이 도착하고 1분 안에 환경이 **앱 플랫폼 → 모든 환경**에 나타납니다.
:::

> [!TIP]
> 같은 단계가 토큰이 채워진 상태로 대시보드에도 있습니다. **앱 플랫폼 → 모든 환경**에서 **클라우드 환경 추가**를 클릭하면 열리고, 각 환경의 **문서** 탭에도 있습니다.

## 얻을 수 있는 것

환경의 **개요**에는 다음이 표시됩니다:

- 요청이 서비스로 들어오는 스팬에서 계산한 **요청**, **오류율**, **p95 지연 시간**과, 선택한 기간의 요청, 오류, 메모리 차트, 그리고 배포마다 그어지는 점선.
- 실행 중인 인스턴스 전체의 **CPU**와 **메모리**, 그리고 **CPU 기준 상위 인스턴스** 목록. 이 값들은 인스턴스 식별자를 가진 `container.cpu.utilization`과 `container.memory.usage` 메트릭에서 나옵니다. ECS에서는 `awsecscontainermetrics` 수신기의 `ecs.task.cpu.utilized`와 `ecs.task.memory.utilized`에서 나옵니다.
- **인스턴스**: 지난 15분 동안 보고한 인스턴스 수. **인스턴스** 탭에는 인스턴스마다 한 행이 있습니다.
- **앱**: 환경이 실행하는 앱. 살펴봐야 할 앱이 먼저 나오며, 지난 한 시간의 요청과 오류도 함께 표시됩니다.
- 환경으로 필터링된 **로그**, **트레이스**, **메트릭** 탭.

아직 아무것도 보내지 않은 환경은 **대기 중**으로 표시됩니다. 텔레메트리가 15분 동안 끊긴 환경은 **연결 끊김**으로 표시되고, 다음 스팬, 로그 또는 메트릭이 오면 **연결됨**으로 돌아옵니다. OneUptime 자체가 중단되었거나 밀린 데이터를 따라잡던 시간은 15분에 포함되지 않습니다.

### 레이블과 소유자

- **텔레메트리에서:** `oneuptime.label.team=payments` 같은 리소스 속성은 환경에 레이블 `team:payments`를 추가합니다.
- **규칙에서:** **앱 플랫폼 → 설정 → 레이블 규칙**과 **소유자 규칙**이 조건에 맞는 환경에 레이블과 소유자를 추가합니다. 클라우드의 규칙은 클라우드 계정의 리소스에 적용되며, 둘이 나뉘기 전에 만든 규칙은 양쪽 모두에 적용됩니다. [레이블 및 소유자 규칙](/docs/configuration/label-and-owner-rules)을 참고하세요.

## 문제 해결

[클라우드 문제 해결](/docs/telemetry/cloud-troubleshooting)에서는 모든 장애를 발생 순서대로 다룹니다. 환경이 전혀 나타나지 않거나, **호스트** 또는 **서버리스 함수**에만 나타나거나, 인스턴스나 CPU와 메모리가 없거나, **연결 끊김**으로 표시되거나, 둘로 나뉘거나, 직접 만들었는데 일치하지 않는 경우입니다.

## 다음 단계

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): 가장 흔한 구성과 완전한 태스크 정의.
- [클라우드 문제 해결](/docs/telemetry/cloud-troubleshooting): 환경이 없거나 잘못되었을 때 확인할 것.
- [클라우드 리소스(IaaS 및 PaaS)](/docs/telemetry/cloud-resources): 클라우드 자체 모니터링에서 가져오는 로드 밸런서, 버킷, 관리형 데이터베이스.
- [서버리스 함수](/docs/telemetry/serverless-functions): Lambda, Cloud Functions, Azure Functions.
:::

# 시작하기

OneUptime은 오픈 소스 옵저버빌리티 플랫폼입니다. 웹사이트, API, 서버가 제대로 동작하는지 확인하고, 앱이 보내는 로그, 메트릭, 트레이스를 수집하며, 무언가 고장 나면 온콜 담당자를 호출하고, 상태 페이지로 고객에게 알립니다. 이 모든 일이 하나의 제품 안에서 일어나므로, 문제를 알아챈 도구가 곧바로 팀을 호출합니다. OneUptime Cloud에서 사용하거나 자체 서버에서 실행할 수 있습니다.

## 무엇을 하고 싶으신가요?

:::cards
- [웹사이트나 API가 다운되면 알기](/docs/guides/website-down): 전 세계의 프로브에서 확인하고, 장애가 나면 이메일이나 호출을 받습니다.
- [전화, SMS, 푸시로 호출을 받고 에스컬레이션하기](/docs/guides/paging): 온콜 담당자를 호출하고, 아무도 응답하지 않으면 다음 사람을 호출합니다.
- [내 도메인에 상태 페이지 게시하기](/docs/guides/status-page): 나만의 주소에서 고객에게 무슨 일이 일어나고 있는지 알립니다.
- [로그, 메트릭, 트레이스 보내기](/docs/telemetry/open-telemetry): OpenTelemetry로 앱의 텔레메트리를 보내고, 검색하고, 경고를 받습니다.
- [서버 모니터링하기](/docs/telemetry/hosts): 명령 하나로 호스트를 추가하고, CPU, 메모리, 디스크를 지켜봅니다.
- [Kubernetes 클러스터 모니터링하기](/docs/telemetry/kubernetes-agent): Helm으로 에이전트를 설치하고, 모든 노드와 파드를 지켜봅니다.
- [팀 데려오기](/docs/permissions/index): 사람을 초대하고, 팀으로 묶고, 누가 무엇을 할 수 있는지 정합니다.
- [첫 호출부터 포스트모템까지 인시던트 진행하기](/docs/incidents/index): 인시던트를 선언하고, 팀과 함께 대응하고, 고객에게 알리고, 교훈을 얻습니다.
:::

## OneUptime이 처음이신가요?

:::cards
- [빠른 시작](/docs/introduction/quickstart): 웹사이트를 모니터링하고, 장애가 나면 호출을 받고, 상태 페이지를 게시합니다.
- [핵심 개념](/docs/introduction/core-concepts): 다른 모든 것의 바탕이 되는 몇 가지 개념과 그 연결 방식.
- [용어집](/docs/introduction/glossary): OneUptime에서 쓰는 모든 단어를 다른 이름과 함께 한두 문장으로.
- [무엇을 써야 할까요?](/docs/introduction/which-one): 인시던트와 경고, 워크플로와 런북 등 비슷해 보이는 것들을 나란히 비교합니다.
:::

직접 운영하는 서버에서 OneUptime을 실행하시나요? 먼저 [자체 호스팅 가이드](/docs/installation/self-hosting-guide)를 따라 하세요. 빈 서버에서 이메일을 보내고 사람을 호출할 수 있는 서버까지 안내합니다.

## 다른 도구에서 옮겨 오기

**프로젝트 설정 → 고급 → 다른 도구에서 가져오기**는 다른 도구의 설정을 API 키로(Uptime Kuma는 파일로) 읽습니다. 찾은 항목을 보여 주고, 체크한 항목을 만듭니다. 다른 도구에서는 아무것도 바뀌지 않으며, 가져오기를 다시 실행해도 같은 것을 두 번 만들지 않습니다.

이미 Prometheus, Loki 클라이언트, Splunk 포워더, Datadog Agent 또는 Sentry SDK로 텔레메트리를 보내고 있나요? 그대로 두고 수집 키와 함께 OneUptime으로 보내도록 바꾸기만 하면 됩니다. 방법은 [Prometheus, Loki, Splunk, Datadog & Sentry](/docs/telemetry/compatible-endpoints)를 참고하세요.

:::details 가져올 수 있는 11개 도구
| 이전 도구 | OneUptime이 읽는 항목 |
| --- | --- |
| [Opsgenie](/docs/moving-to-oneuptime/opsgenie) | 사용자, 팀, 스케줄, 에스컬레이션, 서비스 |
| [PagerDuty](/docs/moving-to-oneuptime/pagerduty) | 사용자, 팀, 스케줄, 에스컬레이션 정책, 서비스 |
| [incident.io](/docs/moving-to-oneuptime/incident-io) | 사용자, 팀, 스케줄, 에스컬레이션 경로, 서비스, 인시던트 설정 |
| [Splunk On-Call](/docs/moving-to-oneuptime/splunk-on-call) | 사용자, 팀, 로테이션, 에스컬레이션 정책 |
| [Grafana OnCall](/docs/moving-to-oneuptime/grafana-oncall) | 사용자, 팀, 스케줄, 에스컬레이션 체인 |
| [UptimeRobot](/docs/moving-to-oneuptime/uptimerobot) | 모니터와 공개 상태 페이지 |
| [Atlassian Statuspage](/docs/moving-to-oneuptime/atlassian-statuspage) | 페이지, 그 컴포넌트와 그룹, 이메일 구독자 |
| [Better Stack](/docs/moving-to-oneuptime/better-stack) | 모니터, 하트비트, 상태 페이지, 이메일 구독자 |
| [Pingdom](/docs/moving-to-oneuptime/pingdom) | 업타임 확인 |
| [StatusCake](/docs/moving-to-oneuptime/statuscake) | 업타임, SSL, 하트비트 확인 |
| [Uptime Kuma](/docs/moving-to-oneuptime/uptime-kuma) | 모니터(백업 또는 메트릭 페이지에서) |
:::

:::details OneUptime이 대체하는 도구
| 기능 | 하는 일 | 대체하는 도구 예시 |
| --- | --- | --- |
| 업타임 모니터링 | 전 세계 여러 위치에서 가용성과 응답 시간을 확인합니다. | Pingdom, UptimeRobot |
| 상태 페이지 | 서비스의 현재 상태와 이력을 고객에게 보여 줍니다. | Atlassian Statuspage |
| 인시던트 관리 | 메모, 소유자, 타임라인과 함께 인시던트를 처음부터 끝까지 관리합니다. | incident.io |
| 온콜 및 경고 | 온콜 근무를 편성하고, 누군가 응답할 때까지 에스컬레이션합니다. | PagerDuty, Opsgenie |
| 로그 관리 | 로그를 수집, 검색, 시각화합니다. | Loggly |
| 워크플로 | 작업을 자동화하고, 이미 사용 중인 도구와 OneUptime을 연결합니다. | Zapier |
| 애플리케이션 성능 모니터링 | 트레이스, 응답 시간, 처리량, 오류율을 추적합니다. | New Relic, Datadog |
| 오류 추적 | 예외를 스택 트레이스, 컨텍스트와 함께 그룹화합니다. | Sentry |
:::

## OneUptime의 구성

모든 것은 여러분이 지켜보는 대상에서 시작합니다. 모니터는 그 대상을 일정에 따라 확인하거나, 그 대상이 보내는 텔레메트리를 읽습니다. 모니터의 기준이 충족되면 OneUptime은 인시던트를 선언하거나 경고를 생성하고, 온콜 담당자를 호출하며, 원하면 인시던트를 상태 페이지에 표시합니다.

```mermaid title="실패한 확인에서 호출된 팀과 업데이트된 상태 페이지까지"
flowchart TB
    probes["프로브가 사이트와<br/>API를 확인"] --> monitors["모니터"]
    telemetry["앱과 에이전트가<br/>텔레메트리를 전송"] --> monitors
    monitors -->|"기준 충족"| problems["인시던트와 경고"]
    problems --> oncall["온콜 정책이<br/>팀을 호출"]
    problems --> status["상태 페이지가<br/>고객에게 알림"]
```

- **인시던트**는 사용자에게 영향을 주는 문제입니다. 온콜 담당자를 호출하고, 상태 페이지에 표시될 수 있습니다.
- **경고**는 사용자가 알아채기 전에 팀이 살펴봐야 할 문제입니다. 경고도 온콜 담당자를 호출할 수 있지만, 상태 페이지에는 절대 표시되지 않습니다.

[핵심 개념](/docs/introduction/core-concepts)에서 각 요소를 몇 문장으로 설명합니다.

## 문서 둘러보기

문서는 사이드바와 같이 아홉 개의 섹션으로 구성되어 있습니다. 필요한 부분을 고르세요.

:::details 모니터링
:::cards
- [모니터](/docs/monitor/create-monitor): 전 세계의 프로브에서 웹사이트, API, 포트, DNS, NTP 서버, 인증서 등을 확인합니다.
- [인프라 모니터](/docs/monitor/host-monitor): 서버, Kubernetes, Docker, VMware, 네트워크 장비, 스토리지를 지켜봅니다.
- [텔레메트리 모니터](/docs/monitor/logs-monitor): 보내는 로그, 메트릭, 트레이스, 예외, 프로파일을 기준으로 경고를 생성합니다.
- [SLO](/docs/slo/introduction): 신뢰성 목표, 오류 예산, 소진율을 추적합니다.
- [프로브](/docs/probe/custom-probe): 자체 네트워크 안에서 확인을 실행합니다.
- [OneUptime이 데이터를 받지 못할 때](/docs/monitor/when-oneuptime-is-not-receiving): OneUptime 쪽의 공백이 여러분의 다운타임으로 계산되지 않는 이유.
:::
:::

:::details 인시던트 대응
:::cards
- [인시던트](/docs/incidents/index): 인시던트를 선언, 조율, 해결하고 전체 타임라인을 남깁니다.
- [경고](/docs/alerts/index): 사용자가 알아차리기 전에 문제를 살피고, 잡음을 에피소드로 묶습니다.
- [온콜](/docs/on-call/index): 정책, 에스컬레이션 규칙, 로테이션, 누가 언제 호출되는지.
- [알림](/docs/notifications/index): OneUptime이 연락하는 방법. 알림 방법, ‘나에게 연락하는 방법’, 알림 설정.
- [상태 페이지](/docs/status-pages/index): 공개 또는 비공개 상태 페이지로 고객에게 상황을 알립니다.
- [예정된 유지 관리](/docs/scheduled-maintenance/index): 계획된 작업을 미리 알리고, 영향을 받는 모니터를 일시 중지합니다.
- [워크스페이스 연결](/docs/workspace-connections/slack): Slack과 Microsoft Teams에서 인시던트에 대응합니다.
:::
:::

:::details 옵저버빌리티
:::cards
- [텔레메트리](/docs/telemetry/open-telemetry): OpenTelemetry로 로그, 메트릭, 트레이스를 보내고 검색합니다.
- [인프라 에이전트](/docs/telemetry/hosts): 명령 하나로 호스트를 추가하고, Kubernetes, Docker, Proxmox, VMware 등을 위한 에이전트를 설치합니다.
- [앱 플랫폼](/docs/telemetry/cloud-environments): ECS 및 Fargate, Cloud Run, App Service 등 관리형 플랫폼에서 실행하는 앱을 모니터링합니다.
- [클라우드](/docs/telemetry/cloud-accounts): AWS, Azure, Google Cloud 계정을 연결하고 그 안의 모든 리소스를 모니터링합니다.
- [AI 옵저버빌리티](/docs/telemetry/ai-llm-observability): AI의 대화를 따라가고, 답변이 좋지 않을 때 알림을 받습니다.
- [보안](/docs/telemetry/security-events): 보안 이벤트와 위협 인텔리전스를 수집합니다.
- [데이터 보안](/docs/data-security/index): 버킷, 데이터베이스, 텔레메트리에 있는 민감한 데이터를 찾고, 그 보관 방식을 바로잡습니다.
- [데이터 옵저버빌리티](/docs/data-observability/index): 데이터베이스와 데이터 웨어하우스의 데이터가 늦거나, 틀리거나, 깨졌을 때 이를 알고, 그 원인이 된 실행, 배포 또는 테이블을 찾습니다.
- [실제 사용자 모니터링](/docs/rum/index): Core Web Vitals와 세션 리플레이로 실제 사용자의 경험을 측정합니다.
- [대시보드](/docs/dashboards/index): 메트릭, 로그, 모니터로 대시보드를 만듭니다.
- [인벤토리](/docs/inventory/overview): OneUptime이 알고 있는 모든 서비스, 호스트, 디바이스를 확인합니다.
:::
:::

:::details 자동화 및 AI
:::cards
- [런북](/docs/runbooks/index): 대응 절차를 팀이 실행할 수 있는 단계로 바꿉니다.
- [양식](/docs/forms/index): 누구나 양식으로 문제를 보고할 수 있고, 그 양식이 인시던트를 엽니다.
- [워크플로](/docs/workflows/index): OneUptime에서 무언가 일어날 때 작업을 자동화합니다.
- [AI](/docs/ai/ai-sre): OneUptime AI에게 인시던트와 경고 조사를 맡기고, 시스템에 대해 질문합니다.
:::
:::

:::details 통합
:::cards
- [통합](/docs/integrations/index): Jira, ServiceNow, Grafana, Datadog, Huntress, SIEM 도구, Discord, Telegram, IRC 등과 연결합니다.
:::
:::

:::details 개발자
:::cards
- [API 레퍼런스](/docs/api-reference/api-reference): REST API로 OneUptime을 자동화합니다.
- [CLI](/docs/cli/index): 터미널과 CI에서 OneUptime을 관리합니다.
- [Terraform 프로바이더](/docs/terraform/index): 모니터, 상태 페이지, 온콜을 코드로 관리합니다.
- [Crossplane 프로바이더](/docs/crossplane/index): Crossplane으로 Kubernetes에서 프로젝트를 관리합니다.
:::
:::

:::details 관리
:::cards
- [사용자와 권한](/docs/permissions/index): 사람을 초대하고, 팀을 구성하고, 할 수 있는 일을 제어합니다.
- [ID](/docs/identity/sso): SAML 또는 OIDC 싱글 사인온으로 로그인하고, SCIM으로 사용자를 프로비저닝합니다.
- [구성](/docs/configuration/label-and-owner-rules): 리소스에 레이블을 붙이고 소유자를 자동으로 지정합니다.
- [이메일](/docs/emails/smtp): OneUptime의 이메일을 자체 SMTP 서버로 보냅니다.
- [모바일 및 데스크톱 앱](/docs/mobile-desktop-apps/index): iOS, Android, macOS, Windows, Linux에서 호출을 받고 대응합니다.
:::
:::

:::details 자체 호스팅
:::cards
- [설치](/docs/installation/self-hosting-guide): 자체 OneUptime을 설치하고, 규모를 정하고, 업그레이드합니다.
- [자체 호스팅 환경](/docs/self-hosted/architecture): 자체 설치의 아키텍처, 통합, Enterprise 기능.
:::
:::

## 다음 단계

:::cards
- [빠른 시작](/docs/introduction/quickstart): 첫 모니터, 온콜 정책, 상태 페이지를 설정합니다.
- [핵심 개념](/docs/introduction/core-concepts): 다른 모든 페이지에서 쓰는 용어를 익힙니다.
- [홈 화면과 단축키](/docs/introduction/home): 대시보드에서 원하는 페이지, 설정, 작업을 찾습니다.
- [Docker Compose](/docs/installation/docker-compose): 자체 서버에서 OneUptime을 실행합니다.
:::

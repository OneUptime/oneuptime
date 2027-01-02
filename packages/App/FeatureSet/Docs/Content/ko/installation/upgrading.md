# 업그레이드

자체 호스팅 OneUptime 설치(Docker Compose 또는 Kubernetes와 Helm)를 새 버전으로 업그레이드합니다. 아래 절차를 따르고, 지금 실행 중인 버전부터 옮겨 갈 버전까지 사이에 있는 모든 메이저 버전의 노트를 읽으십시오.

:::cards
- [업그레이드하는 방법](#업그레이드하는-방법): Docker Compose와 Kubernetes의 절차입니다.
- [버전별 노트](#버전별-노트-찾기): 메이저 버전마다 해야 할 일을 한눈에 봅니다.
- [Community Edition과 Enterprise Edition 이미지](#community-edition과-enterprise-edition-이미지): 14부터 실행할 이미지입니다.
- [OneUptime 18 → 19 업그레이드](#oneuptime-18-19-업그레이드): 최신 메이저 버전입니다.
:::

## 업그레이드하는 방법

다음 세 가지 규칙을 지키면 업그레이드를 안전하게 할 수 있습니다.

- **메이저 버전은 한 번에 하나씩 업그레이드하십시오** (예: 6 → 7 → 8). 메이저 버전을 건너뛰지 마십시오.
- **마이너 릴리스와 패치 릴리스는 자유롭게 건너뛰어도 됩니다** (예: 8.1 → 8.4). 단, 해당 릴리스 노트를 따르십시오.
- **업그레이드할 때마다 먼저 백업하고**, [그 백업을 복원할 수 있는지 확인하십시오](/docs/installation/disaster-recovery#복원-미리-연습하기).

```mermaid title="메이저 버전을 한 번에 하나씩"
flowchart TB
    Find["현재 버전<br/>확인"] --> Backup["데이터<br/>백업"]
    Backup --> Read["다음 버전의<br/>노트 읽기"]
    Read --> Upgrade["그 버전으로<br/>업그레이드"]
    Upgrade --> Check["새 버전<br/>확인"]
    Check --> Target{"목표 버전에<br/>도달했나요?"}
    Target -->|아니요| Backup
    Target -->|예| Done["완료"]
```

:::steps
### 현재 버전 확인하기

마스터 관리자로 관리자 대시보드 헤더의 에디션 라벨을 여십시오. **이 설치** 에 실행 중인 버전이 표시됩니다. 인스턴스는 `/version` 에서도 버전을 알려 줍니다.

```bash
curl http://localhost/version
```

`http://localhost` 를 인스턴스 주소로 바꾸십시오. 응답은 `{"version":"14.0.22","commit":"..."}` 같은 JSON입니다.

### 데이터 백업하기

PostgreSQL을 백업하고, ClickHouse의 텔레메트리가 필요하면 ClickHouse도 백업하십시오. Docker Compose는 [백업 및 복원](/docs/installation/docker-compose#백업과-복원) 을 참조하십시오. Kubernetes에서는 볼륨 스냅샷이나 차트의 CloudNativePG 백업을 사용하십시오.

### 다음 메이저 버전의 노트 읽기

노트는 [아래 표](#버전별-노트-찾기) 에 있습니다. 업그레이드하기 전에 노트에서 요구하는 작업을 하십시오. Helm 값 이름 변경처럼 먼저 해야 하는 단계도 있습니다.

마이너 릴리스에도 호환되지 않는 변경 사항이 있을 수 있습니다. 실행 중인 릴리스와 옮겨 갈 릴리스 사이의 변경 사항을 OneUptime이 어디에 나열하는지는 [릴리스 사이의 호환되지 않는 변경 사항](#릴리스-사이의-호환되지-않는-변경-사항) 에 나와 있습니다.

### 업그레이드 실행하기

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` 는 기존 설정은 바꾸지 않고 새 설정을 `config.env` 에 추가합니다. 각 설정은 그것을 설명하는 `config.example.env` 의 주석 아래에 넣고, 그 이름을 출력합니다. 그런 다음 새 이미지를 가져오고 새 릴리스를 시작합니다. 실행 중인 릴리스는 새 릴리스가 준비될 때까지 계속 서비스합니다. 실행 중인 버전을 확인한 뒤에는 이 폴더의 파일도 업데이트합니다. 업데이트가 메이저 버전을 건너뛰게 되면, 아무것도 바꾸기 전에 멈추고 메이저 버전마다 차례로 실행할 명령을 출력합니다. 이미지를 받지 못하면 Docker의 오류 아래에 그렇다고 알려 줍니다. 실행되던 릴리스는 그대로 실행되고, 이 폴더의 파일과 `config.env`는 이미 새 릴리스의 것입니다. Docker가 이미지를 받을 수 있게 되면 `npm run update`를 다시 실행하십시오. 18.1.0 이전 릴리스에서는 `npm run update`가 메이저 버전을 건너뛰는지 확인하지 않았습니다(14.0.89 이전에는 `config.env`를 병합하지 않은 채 `git pull`을 실행하고 최신 릴리스를 시작했습니다). 그러므로 먼저 `git pull`을 실행해 새 릴리스의 확인 기능을 사용하고, 메이저 버전을 한 번에 하나씩 업그레이드하십시오.
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
자신의 릴리스 이름과 값 파일을 사용하십시오. 차트는 새 Pod가 트래픽을 처리하기 전에 별도의 Job에서 데이터베이스 마이그레이션을 실행합니다. `helm upgrade`는 메이저 버전을 건너뛰는 업그레이드를 거부하며, 마이그레이션 Job도 마찬가지입니다. 각 메이저 버전의 최신 차트를 `--version`으로 차례로 적용하십시오. 그래도 건너뛰려면, 확인한 백업을 갖춘 상태에서 해당 업그레이드에 한해 `migrate.allowMajorSkip: true`를 설정하십시오.
:::

### 새 버전 확인하기

Docker Compose에서는 `npm run update` 가 **OneUptime is up!** 으로 끝납니다. Kubernetes에서는 모든 Pod가 `Running` 이고 준비될 때까지 기다리십시오.

```bash
kubectl get pods -n <namespace>
```

그런 다음 첫 단계처럼 버전을 다시 확인하십시오. 아직 목표 버전에 도달하지 않았다면 [데이터 백업하기](#데이터-백업하기) 로 돌아가 다음 메이저 버전으로 진행하십시오.

나중에 이전 버전이 다시 실행되면(롤백이나 `config.env`에 남은 오래된 `APP_TAG` 등) **관리자 대시보드 → OneUptime 상태**에 새 버전이 데이터베이스를 마이그레이션했다고 표시됩니다. 이전 버전이 모르는 마이그레이션 수와, 새 버전이 기록해 두었다면 어떤 버전이 언제부터 실행되었는지가 나옵니다. 릴리스 노트에서 그 롤백이 안전하다고 하면 할 일은 없습니다. 그렇지 않으면 새 버전을 다시 실행하거나 업그레이드 전에 만든 백업을 복원하십시오.
:::

### 마이그레이션 다시 실행하기

새 버전은 마이그레이션으로 데이터베이스를 최신 상태로 만듭니다. 마이그레이션이 실패하거나 끝나지 않으면 **관리자 대시보드 → OneUptime 상태**에 오류와 함께 표시됩니다. 오류가 가리키는 것을 고친 다음 마이그레이션을 다시 실행하십시오:

:::tabs
@tab Docker Compose
`npm start`는 새 버전이 시작되기 전에 마이그레이션을 실행합니다. 하나라도 실패하면 그 오류와 함께 멈추고, 그전에 실행되던 버전이 계속 서비스합니다. 오류가 가리키는 것을 고친 다음 `npm start`를 다시 실행하십시오. 그전에 응답하던 것이 없으면 앱이 시작할 때 마이그레이션을 실행합니다. 로그를 읽은 다음 OneUptime을 다시 시작하십시오:
```bash
npm run logs -- app
npm stop
npm start
```
@tab Kubernetes
차트의 Job이 `helm upgrade`마다 한 번씩 마이그레이션을 실행하므로, 파드를 다시 시작해도 마이그레이션은 다시 실행되지 않습니다. Job의 로그를 읽고, Job을 삭제한 다음, 릴리스가 실행 중인 값과 차트 버전으로 릴리스를 다시 업그레이드하십시오:
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>`는 릴리스와 그 차트를 보여 줍니다. 예를 들어 버전 `18.4.0`이면 `oneuptime-18.4.0`입니다. Argo CD에서는 Job을 삭제하고 동기화하십시오. `migrate.enabled: false`이면 파드가 시작할 때 마이그레이션을 실행하므로, 대신 파드를 다시 시작하십시오.
:::

### 명령 하나로 업그레이드하기

Docker Compose에서는 `npm run upgrade`가 업그레이드 전체를 한 단계씩 실행하며, 실패한 첫 단계에서 멈추고 무엇을 그대로 두었는지 알려 줍니다:

1. **무엇이든 바꾸기 전에 확인합니다**: 실행 중인 버전과 올라갈 버전, 건너뛴 메이저 버전, 새 이미지를 받을 디스크 공간, 두 버전 사이의 호환되지 않는 변경 사항(터미널에서는 계속할지 묻습니다), 그리고 `npm run doctor`입니다. `npm run doctor`가 고치라고 하는 항목이 있으면 각각 이름을 밝히고 업그레이드를 멈춥니다. 발견된 항목을 그대로 두고 업그레이드하려면 `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade`를 실행하십시오. 새 버전이 적용할 데이터베이스 마이그레이션 수도 알려 줍니다.
2. **PostgreSQL을 백업합니다**: Enterprise Edition의 백업이 설정되어 있으면 [업그레이드 전에 만드는 백업](#업그레이드-전에-만드는-백업)에서처럼 실행 중인 앱이 백업을 만들고, 그렇지 않으면 `npm run backup`이 실행됩니다. `ONEUPTIME_SKIP_BACKUP=true`이면 백업을 건너뜁니다.
3. **이 폴더를 새 버전으로 옮깁니다**. `npm run update`와 같은 방식이며, 새 이미지를 가져오거나 `ONEUPTIME_UPDATE_BUNDLE`이 가리키는 릴리스 번들에서 불러옵니다.
4. **새 버전의 마이그레이션을 적용합니다**. 별도의 컨테이너에서 실행하며, 그동안 실행 중인 버전이 상태 페이지를 포함해 계속 서비스합니다.
5. **실행 중인 버전 옆에서 새 버전을 시작합니다.** 새 버전이 준비되면 이어받고, 이전 버전이 멈추며, `npm start`가 시작된 것을 확인합니다. 그 사이 Docker가 ingress를 교체하는 약 2초 동안 OneUptime이 응답하지 않습니다. 새 버전이 준비되지 않으면 이전 버전이 계속 서비스하고, 업그레이드는 멈추며 그 이유를 알려 줍니다.
6. **`npm run doctor`를 다시 실행합니다**. 업그레이드 이후 생기거나 사라진 것을 알려 주고, 새 버전과 함께 고칠 것이 생겼으면 되돌아가는 방법(`npm run rollback`)도 알려 줍니다.

```bash
npm run upgrade
```

`npm run update`나, `docker compose pull` 다음에 `npm start`를 실행하는 방법도 여전히 작동하며, 같은 방식으로 새 버전을 시작합니다. 두 번째 앱에는 약 1분 동안 512 MB의 여유 메모리가 필요합니다. 그보다 적으면 `npm start`가 그렇다고 알려 주고, 이전 버전이 먼저 멈추며, 새 버전이 준비될 때까지 OneUptime이 응답하지 않습니다.

### 업그레이드 보고서

업그레이드는 어떤 방법으로 실행했든 새 버전이 시작되고 15분 뒤에 **관리자 대시보드 → OneUptime 상태 → 상태 로그**에 보고서를 남깁니다. 보고서에는 이전 버전과 새 버전, 그리고 걸린 시간(업그레이드 전에 만든 백업이나 마이그레이션의 시작부터 새 버전이 시작될 때까지)이 나옵니다. 새 버전이 적용한 데이터베이스 마이그레이션과, 업그레이드 이후 생기거나 사라진 OneUptime 상태의 발견 사항도 나열합니다. 마스터 관리자는 이 보고서를 이메일로도 받습니다. 이전 버전으로 되돌아가도 보고서가 남습니다.

### 버전별 노트 찾기

| 업그레이드 | 해야 할 일 |
| --- | --- |
| [18 → 19](#oneuptime-18-19-업그레이드) | 합성 모니터를 검사하는 자체 프로브 옆에 browser runner를 시작하고, 자체 connection pooler가 prepared statement를 유지하는지 확인하고, Kubernetes 백업이 보고에 쓰는 명령을 바꾸고, 프로브를 새 이름으로 통과시킵니다. 프로브에 제공하는 파일을 그 사용자가 읽을 수 있게 합니다. 일일 수집 예산을 텔레메트리 사용량과 비교합니다. |
| [17 → 18](#oneuptime-17-18-업그레이드) | 네트워크 안의 앱을 검사하는 합성 모니터를 실행하는 프로브가 프라이빗 주소에 접근할 수 있게 합니다. 주소가 인증되지 않았다고 하는 OpenID Connect 공급자를 바꿉니다. 런북, 코드 저장소, Runner 또는 프로젝트의 시크릿에 쓰는 API 키, Terraform 구성, 워크플로에 이제 그 쓰기에 필요한 권한을 줍니다. |
| [16 → 17](#oneuptime-16-17-업그레이드) | API 스크립트에서는 행의 `order`를 쓰는 대신 이동 요청으로 행을 옮기고, 목록 중간에 행을 추가할 때는 행을 만든 다음 옮깁니다. Terraform과 OpenTofu는 바꿀 것이 없습니다. |
| [15 → 16](#oneuptime-15-16-업그레이드) | Terraform 프로바이더를 서버와 함께 업그레이드하고, 16이 더 이상 반환하지 않는 SCIM Bearer 토큰, 웹훅 주소, SNMP 자격 증명을 API 읽기에서 뺍니다. Runner를 업데이트합니다. 15의 서버는 모두 곧 교체하고, 롤백은 하루 안에만 합니다. |
| [14 → 15](#oneuptime-14-15-업그레이드) | 관리자 대시보드에서 마스터 API 키를 확인한다면 먼저 복사합니다. Terraform 프로바이더를 서버와 함께 업그레이드하고, 15가 더 이상 반환하지 않는 자격 증명을 API 읽기에서 뺍니다. 프록시 뒤에서는 프록시가 ID 공급자, 캘린더, MCP 서버, 백업 스토리지에 연결할 수 있게 합니다. 일반 텍스트를 받는 수신 요청 모니터를 확인합니다. 14의 서버는 모두 곧 교체합니다. |
| [13 → 14](#oneuptime-13-14-업그레이드) | 에디션을 고릅니다. `IS_ENTERPRISE_EDITION=true` 를 설정한 Docker Compose 설치는 `APP_TAG=enterprise-release` 로 바꿉니다. Enterprise Edition에서는 라이선스를 활성화합니다. IPv6 Ping, Port, SSL 모니터를 다시 저장합니다. AI 코드 수정은 글로벌 Runner로 옮겨집니다. 글로벌 Runner를 켜 두고, Helm에서는 `runner.keda` 를 `globalRunner.keda` 로 옮깁니다. |
| [12 → 13](#oneuptime-12-13-업그레이드) | 보통은 없습니다. Redis가 Valkey로 바뀌고, 기존 설정 이름도 계속 동작합니다. Docker Compose를 직접 실행합니까? `--remove-orphans` 를 추가하십시오. 직접 운영하는 캐시를 씁니까? [직접 운영하는 캐시를 쓰는 경우](#직접-운영하는-캐시를-쓰는-경우) 를 읽으십시오. |
| [11 → 12](#oneuptime-11-12-업그레이드) | Runbook Agent를 Runner로 다시 배포합니다. Docker Compose에서는 `ONEUPTIME_RUNNER_KEY` 를 설정합니다. Helm에서는 `aiAgent:` 를 `runner:` 로 이름을 바꿉니다. API 키에 직접 부여되어 있던 Runner 권한을 다시 부여합니다. |
| [10 → 11](#oneuptime-10-11-업그레이드) | SCIM과 팀 규정 준수 설정에는 Enterprise Edition이 필요합니다. 텔레메트리 기록을 유지하려면 업그레이드하기 전에 기존 ClickHouse 테이블의 이름을 바꾸십시오. |
| [9 → 10](#oneuptime-9-10-업그레이드) | 없습니다. |
| [8 → 9](#oneuptime-8-9-업그레이드) | Helm에서는 값에서 `oneuptimeIngress` 재정의를 제거합니다. |
| [7 → 8](#oneuptime-7-8-업그레이드) | Helm에서는 Postgres, Redis, ClickHouse의 새 값 구조로 옮겨 갑니다. 먼저 백업하십시오. |

### 릴리스 사이의 호환되지 않는 변경 사항

메이저 버전만이 아니라 마이너 릴리스에도 호환되지 않는 변경 사항이 있을 수 있습니다. 각 릴리스의 노트는 이를 Breaking changes 아래에 나열하며, 각 제목이 해야 할 일을 알려 줍니다. 업그레이드하기 전에 실행 중인 릴리스와 옮겨 갈 릴리스 사이의 변경 사항을 읽으십시오. OneUptime은 이를 최신 릴리스부터 나열합니다:

| 위치 | 시점 | 읽어 오는 곳 |
| --- | --- | --- |
| `npm run update` | 무엇이든 백업하거나, 이미지를 가져오거나, 이 폴더의 파일을 옮기기 전입니다. 터미널에서는 계속할지 묻고, `n` 을 입력하면 아무것도 바꾸지 않고 멈춥니다. 터미널에 아무도 없으면 계속합니다. | 업데이트할 릴리스에 들어 있는 목록 |
| 관리자 대시보드의 에디션 라벨과 OneUptime 상태 | 더 새로운 릴리스가 나와 있는 동안 | 매일 실행되는 [업데이트 확인](/docs/self-hosted/update-checks)이 읽는 GitHub의 각 릴리스 노트 |

`npm run update` 는 GitHub로 가는 경로가 필요 없습니다. Helm으로 업그레이드하거나 이 목록을 출력하지 않는 릴리스에서 업데이트할 때는 그 사이의 각 릴리스 노트를 [GitHub](https://github.com/OneUptime/oneuptime/releases)에서 읽으십시오.

### 기본값이 바뀐 설정

`config.env`는 `config.example.env`의 사본에서 시작했으므로 설치한 릴리스의 기본값을 담고 있습니다. 이후 릴리스가 의도적으로 기본값을 바꾸면, `npm run update`는 직접 설정한 값은 그대로 두고, 여전히 이전 기본값인 설정에는 이 표에 적힌 대로 합니다. 새 기본값을 설정하거나, 새 기본값이 OneUptime의 동작을 바꾸는 경우에는 그렇다고 알리고 설정을 그대로 둡니다. 어느 쪽이든 설정, 이전 값과 새 값, 그리고 이유를 출력합니다. 바꾸는 설정 위에는 그렇다는 주석을 쓰며, 그 설정은 한 번만 바꿉니다. 어떤 릴리스도 제공하지 않은 값은 절대 바꾸지 않습니다. `npm run doctor`는 여전히 이전 기본값인 모든 설정을 나열합니다.

| 설정 | 이전 기본값 | 새 기본값 | 이유 | `npm run update`가 하는 일 |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`, 18.0.0까지 | `true` | ClickHouse가 텔레메트리, 감사 로그 항목, 메트릭을 저장한 뒤에 확인 응답을 보내므로, 거부된 쓰기는 잃어버리지 않고 다시 시도됩니다. | 새 기본값을 설정합니다 |
| `LOG_LEVEL` | `ERROR`, 18.4.0까지 | `INFO` | 저장하지 못한 텔레메트리 같은 OneUptime의 경고도 로그에 남습니다. | 새 기본값을 설정합니다 |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`, 18.4.0까지 | 비어 있음 | 비어 있으면 브라우저 알림을 전달하는 푸시 서비스가 연락할 주소로 서버 자체의 주소(`https://`와 `HOST`)를 받습니다. | 새 기본값을 설정합니다 |
| `DATABASE_BACKUP_PASSWORD`, `DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`, 18.0.0까지 | 비어 있음 | 비어 있으면 `backup.sh`와 `restore.sh`가 `DATABASE_PASSWORD`를 사용합니다. | 새 기본값을 설정합니다 |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`, 18.0.0까지 | `false` | 켜기 전까지 모든 프로젝트에서 세션 리플레이가 꺼져 있으므로, 녹화가 먼저 ClickHouse의 디스크를 채울 수 없습니다. | 그렇다고 알리고 그대로 둡니다 |
| `DATABASE_BACKUP_DIRECTORY`, `DATABASE_RESTORE_DIRECTORY` | `/Backups`, 18.0.0까지 | `./Backups` | `./Backups`는 `config.env` 옆의 `Backups` 폴더이며, 서버 루트에 `/Backups` 폴더가 있지 않는 한 `/Backups`도 같은 곳을 뜻합니다. | 그렇다고 알리고 그대로 둡니다 |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`, 18.4.0까지 | 비어 있음 | 비어 있으면 `npm run restore`가 가장 새로운 백업을 복원하며, 묻기 전에 그 백업이 언제 만들어졌는지 보여 줍니다. | 새 기본값을 설정합니다 |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4`와 `1610612736`, 18.4.0까지 | 비어 있음 | 둘 다 비어 있는 동안 `probe-1`은 합성 검사를 메모리 한도에 맞추며, 메모리가 16 GB보다 적은 서버에서는 `npm start`가 그 한도를 줍니다. | 그렇다고 알리고 그대로 둡니다 |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | `4`, 18.4.0까지 | 비어 있음 | `probe-2`는 합성 검사를 직접 준 메모리 한도에 맞추며, 한도가 없으면 이전처럼 실행됩니다. | 새 기본값을 설정합니다 |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | `false`, 18.4.0까지 | `true` | TLS에서 OneUptime은 `DATABASE_SSL_CA`의 CA나 공개 CA가 `DATABASE_HOST`에 대해 서명한 인증서만 받아들입니다. | 새 기본값을 설정합니다. 단, `config.env`가 PostgreSQL로의 TLS를 켜 두었다면 그렇다고 알리고 그대로 둡니다 |
| `VALKEY_HOST`, 또는 이전 이름 `REDIS_HOST` | `valkey`, 18.7.6까지, 또는 `redis`, 12.0.34까지 | 비어 있음 | 비워 두면 캐시와 pub/sub가 Valkey 컨테이너 없이 노드 하나의 프로세스 안에서 실행됩니다. 여러 복제본으로 고가용성을 구성하려면 `COMPOSE_PROFILES=ha`와 `VALKEY_HOST=valkey`를 설정하십시오. | 새 기본값을 설정합니다. 단, `config.env`가 Valkey를 시작하는 고가용성 또는 확장용 Compose 프로필을 실행하거나, 그것을 함께 쓰는 다른 서버의 계층을 지정했다면(`ONEUPTIME_TIERS_ON_OTHER_HOSTS`) 그렇다고 알리고 그대로 둡니다. 19.0.0 이전 릴리스가 실행 중일 때는 그 릴리스의 큐에 있는 작업이 그 Valkey에 있으므로, 그 업데이트에서는 그렇다고 알리고 그대로 둡니다 |

독립 실행 빠른 시작에는 `npm run update`가 없습니다. [빠른 시작 업데이트](/docs/installation/docker-compose#빠른-시작-업데이트)는 파일을 다시 내려받으며, 이때 `.env`가 생략한 모든 설정에 새 기본값이 들어가지만 미리 아무것도 알리지 않습니다. 따라서 `.env`가 TLS를 통해 자체 PostgreSQL을 가리키는 빠른 시작이 18.4.0보다 새로운 릴리스를 실행하면, OneUptime은 데이터베이스의 인증서를 확인하고 확인을 통과하지 못하면 연결하지 않습니다. 업데이트하기 전에, 공개 CA가 서명한 인증서가 아니라면 인증서에 서명한 CA를 `.env`의 `DATABASE_SSL_CA`에 넣으십시오. 또는 그곳에 `DATABASE_SSL_REJECT_UNAUTHORIZED=false`를 설정하면 이전처럼 확인하지 않고 연결합니다.

이전 기본값을 유지하려면 `config.env`의 `ONEUPTIME_KEEP_OLD_DEFAULTS`에 그 설정 이름을 적으십시오. 둘 이상이면 `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL`처럼 쉼표로 구분하고, 모두 유지하려면 `true`로 설정하십시오. 그러면 `npm run update`가 그 설정을 그대로 두고, `npm run doctor`도 더 이상 나열하지 않습니다. 한 번의 업데이트에서만 모두 유지하려면 `ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update`를 실행하십시오.

OneUptime이 `TELEMETRY_WAIT_FOR_ASYNC_INSERT`를 `false`로 설정한 채 실행되는 동안에는, 유지한 것이든 아니든 OneUptime 상태가 경고합니다. Kubernetes에서는 values 파일이 생략한 부분에 차트의 기본값이 적용되지만, 18.1.0 이전에 차트에서 복사한 values 파일에는 `telemetryWaitForAsyncInsert: false`가 들어 있습니다. 이를 `true`로 설정하거나 제거한 다음 `helm upgrade`를 실행하십시오.

### 데이터 저장소 버전

OneUptime은 직접 운영하는 것을 가리키지 않는 한 자체 PostgreSQL, ClickHouse, Valkey를 실행합니다. 릴리스가 그중 하나를 다른 버전으로 옮기면, 릴리스 노트 맨 위에 이전 버전과 새 버전과 함께 그렇게 적힙니다. 이미지는 `postgres`(CloudNativePG에서는 `ghcr.io/cloudnative-pg/postgresql`), `clickhouse/clickhouse-server`, 그리고 13.0.0에서 `redis`를 대신한 `valkey/valkey`입니다. 다음 릴리스가 데이터 저장소를 옮겼습니다:

| 릴리스 | 데이터 저장소 | 설치 | 이전 | 이후 |
| --- | --- | --- | --- | --- |
| 19.1.0 | ClickHouse | Docker Compose와 Helm | `26.7.38.18` | `26.8.80.15` |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | CloudNativePG를 쓰는 Helm | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose와 Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL, ClickHouse, Redis | Helm | Bitnami 차트 | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

Helm에서 Altinity 오퍼레이터의 ClickHouse는 차트 자체의 ClickHouse와 함께 옮겨집니다. 이 오퍼레이터를 들여온 10.5.36부터 11.6.1까지는 `latest`를 실행했습니다. CloudNativePG도 10.5.36에 `latest`로 들어왔습니다.

데이터 저장소가 옮겨지는 것이 업그레이드와 되돌리기에 갖는 의미는 다음과 같습니다:

- PostgreSQL은 다른 메이저 버전이 만든 데이터로는 그 버전이 이전이든 이후이든 시작하지 않습니다. 메이저 버전을 옮기려면 덤프와 복원이 필요한데 어떤 릴리스도 이를 대신 해 주지 않으므로, 그런 이동을 거슬러 되돌아가려면 이동 전의 백업이 필요합니다. Docker Compose는 7.0.738부터 15를 실행해 왔습니다.
- ClickHouse는 이전 ClickHouse가 쓴 것을 읽지만, 이전 ClickHouse는 새 ClickHouse가 쓴 것을 읽지 못할 수 있습니다. 11.6.1에서 그 이전 릴리스로 가는 것처럼 새 버전으로의 이동을 거슬러 되돌아가려면 업그레이드 전의 ClickHouse 백업이 필요할 수 있습니다. `26.7.38.18`에서 `26.7`로 되돌아가는 것은 한 버전 안에 머뭅니다. `26.8.80.15`에서 `26.7.38.18`로도 되돌아갈 수 있습니다. 이전 버전이 새 버전이 쓴 것을 모두 읽습니다.
- Valkey는 레코드가 아니라 캐시된 값을, 19.0.0 이전 릴리스에서는 작업 큐도 보관하며, [OneUptime 12 → 13 업그레이드](#oneuptime-12-13-업그레이드)에서 설명하듯 엔진이 바뀌면 비어 있는 상태로 시작합니다. 이전 엔진으로 되돌아가면 보관하던 작업을 잃을 뿐 그 이상은 없습니다.

`npm run rollback`과 `helm rollback`은 데이터 저장소 이미지도 나머지와 함께 되돌리므로, 표의 한 행을 거슬러 되돌아가면 새 이미지가 남긴 데이터로 이전 이미지가 시작됩니다.

#### 18.1.0 이전 Helm의 PostgreSQL

18.1.0까지 차트는 `postgres:latest`를, CloudNativePG에서는 `ghcr.io/cloudnative-pg/postgresql:latest`를 실행했으므로, 설치의 데이터는 설치를 시작했을 때 가장 새로웠던 PostgreSQL의 형식입니다. 8.0.5124 이후에 시작한 설치라면 17 이상입니다. 18.1.0은 15를, CloudNativePG에서는 17을 지정하며, PostgreSQL은 더 새로운 메이저 버전이 만든 데이터로는 시작하지 않습니다. `latest`를 실행한 설치를 18.1.0 이상으로 업그레이드하기 전에 데이터의 메이저 버전을 확인하십시오:

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

`15`가 아니라면 다음처럼 values 파일에 그 버전을 지정해 두십시오:

```yaml
postgresql:
  image:
    tag: "17"
```

먼저 업그레이드했다면 PostgreSQL Pod는 PostgreSQL이 시작하기 전에 `Init:Error`에서 멈추고, `kubectl logs -n <namespace> my-oneuptime-postgresql-0 -c check-data-version`에 설정할 태그가 나옵니다. 그 태그를 설정하고 `helm upgrade`를 다시 실행하십시오. 데이터는 아무것도 바뀌지 않습니다.

CloudNativePG에서는 클러스터의 프라이머리에서 `psql`로 `SHOW server_version;`을 실행하면 버전이 나오며, `ghcr.io/cloudnative-pg/postgresql:18`처럼 `postgresOperator.cnpg.imageName`으로 그 버전을 유지합니다. `helm upgrade`는 더 오래된 버전을 거부하고, 유지할 이미지를 알려 주며, 아무것도 바꾸지 않습니다.

#### 직접 운영하는 데이터 저장소

OneUptime이 자체 데이터 저장소 대신 연결하는 외부 PostgreSQL, ClickHouse, Valkey(Helm에서는 `externalPostgres`, `externalClickhouse`, `externalValkey`)는 OneUptime과 함께 옮겨지지 않습니다. 표의 가장 최근 행이 지정하는 버전을 실행하십시오. PostgreSQL 15 이상, ClickHouse `26.8.80.15` 또는 그 이후의 26.8, 그리고 Valkey 9.1, 또는 [직접 운영하는 캐시를 쓰는 경우](#직접-운영하는-캐시를-쓰는-경우)에서 설명하는 Redis나 관리형 캐시입니다. 업그레이드가 내장 데이터 저장소를 옮기면, 업그레이드하기 전에 직접 운영하는 것도 옮기십시오.

#### 지원되는 버전

OneUptime 상태는 OneUptime 자체의 데이터 저장소와 직접 운영하는 데이터 저장소 모두에 대해, 각 데이터 저장소가 실행 중이라고 알리는 버전을 OneUptime이 실행되는 버전과 비교합니다:

| 데이터 저장소 | OneUptime이 실행되는 가장 오래된 버전 | 테스트된 최신 버전 | 새 설치가 실행하는 버전 |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.8 | 26.8 |
| Valkey | 7.2 | 9.1 | 9.1 |

- 가장 오래된 버전보다 오래된 버전은 고쳐야 할 것입니다. OneUptime 상태가 그 버전과 OneUptime이 실행되는 가장 오래된 버전을 알려 줍니다.
- 버전의 지원 종료일, 곧 그 프로젝트가 버전을 더 이상 고치지 않는 날의 6개월 전부터 OneUptime 상태가 그날과 옮겨 갈 버전을 알려 주며 경고하고, 그날이 지난 뒤에도 경고합니다. [PostgreSQL의 버전 정책](https://www.postgresql.org/support/versioning/)에 따르면 PostgreSQL 15는 2027년 11월 11일, 16은 2028년 11월 9일, 17은 2029년 11월 8일에 지원이 종료됩니다. ClickHouse는 2026년 10월 24일에 26.7 수정을 중단했습니다. ClickHouse가 수정하는 버전은 [ClickHouse의 보안 정책](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md)에 나와 있습니다.
- 테스트된 최신 버전보다 새로운 버전은 알아 둘 만한 것일 뿐 고쳐야 할 것은 아닙니다. 알려진 바로는 OneUptime이 그 버전에서도 동작합니다.

Valkey 대신 쓰는 Redis나 관리형 캐시는 Valkey 버전을 알리지 않으므로, OneUptime 상태도 그에 대해 아무것도 알리지 않습니다.

PostgreSQL을 더 새로운 메이저 버전으로 옮기려면 덤프와 복원이 필요합니다:

- Docker Compose에서는 [PostgreSQL을 더 새로운 메이저 버전으로 옮기기](/docs/installation/docker-compose#postgresql을-더-새로운-메이저-버전으로-옮기기) 에 나온 대로 `npm run upgrade-postgres` 가 OneUptime 자체의 PostgreSQL을 15에서 17로 옮기고 기존 데이터를 보관합니다. 새 설치는 처음부터 17을 실행합니다. PostgreSQL이 처음 시작되기 전에 `npm start` 가 `config.env` 에 `POSTGRES_VERSION=17` 을 설정합니다.
- Kubernetes에서는 데이터가 있는 설치의 경우 차트 자체의 PostgreSQL이 15에 머뭅니다. PostgreSQL 17은 그 데이터로 시작되지 않기 때문입니다. `postgresOperator.cnpg.migrateFrom: standalone` 으로 17을 실행하는 CloudNativePG로 옮기면 덤프와 복원으로 복사하므로, 메이저 버전을 넘어서도 옮겨집니다. [차트의 가이드](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 를 참고하십시오. 새 설치는 처음 시작하기 전에 `postgresql.image.tag: "17"` 을 설정할 수 있습니다.
- 직접 운영하는 PostgreSQL은 제공업체가 설명하는 대로 옮기십시오. 먼저 백업하십시오.

직접 운영하는 ClickHouse를 26.7에서 26.8로 옮기려면 먼저 백업한 다음, 26.7이 남긴 데이터에서 26.8을 시작하십시오. 복제본은 하나씩 옮기십시오. 덤프도 복원도 필요하지 않으며, 되돌아가야 하면 26.7이 그 데이터에서 다시 시작됩니다.

### 릴리스 채널

OneUptime은 자주 릴리스되며, 마이너 릴리스에도 호환되지 않는 변경 사항이 있을 수 있습니다. 설치가 따를 채널을 고르십시오:

| 채널 | 실행하는 것 | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | 나오는 즉시 모든 릴리스. 기본값입니다. | `APP_TAG=release` 또는 `enterprise-release` | 최신 차트 |
| `stable` | 나온 지 일주일이 지나도록 수정 릴리스가 없었던 최신 릴리스. 업데이트는 적고, 각각 검증되었습니다. | `APP_TAG=stable` 또는 `enterprise-stable` | `updateCheck.channel: stable` 을 설정한 최신 안정 릴리스의 차트 |

하루에 한 번, 안정 채널은 나온 지 7일이 지나도록 같은 메이저·마이너 버전의 수정 릴리스가 없었던 최신 릴리스로 옮겨 갑니다. 메이저 버전을 건너뛰지 않으며, 새 메이저 버전으로는 이 페이지의 그 버전 노트가 해야 할 일을 알려 준 뒤에만 옮겨 갑니다. 그러면 그 릴리스의 [GitHub](https://github.com/OneUptime/oneuptime/releases) 노트는 "Stable channel"로 시작하고, `stable` 브랜치와 이미지의 `stable` 및 `enterprise-stable` 태그가 그 릴리스를 가리킵니다. `release` 는 계속 최신 릴리스이며, `APP_TAG=18.3.0` 처럼 고정한 버전은 그대로 유지됩니다.

- Docker Compose에서는 `config.env` 에 `APP_TAG=stable` 을 설정한 다음 `npm run update` 를 실행하십시오. 이 폴더를 `stable` 브랜치로 옮기고, `APP_TAG=release` 일 때 `release` 를 따르듯이 그때부터 그 브랜치를 따릅니다. 실행 중인 릴리스가 최신 안정 릴리스보다 새로우면 아무것도 바꾸기 전에 멈춥니다. 안정 채널이 그 릴리스를 따라잡을 때까지 `APP_TAG` 를 실행 중인 릴리스로 설정해 두십시오.
- Kubernetes에서는 `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml` 로 최신 안정 릴리스의 차트(버전은 릴리스의 버전과 같습니다)로 업그레이드하고, 값 파일에 `updateCheck.channel: stable` 을 설정하십시오.

안정 채널에서는 [업데이트 확인](/docs/self-hosted/update-checks)이 안정 릴리스만 제안하며, 에디션 라벨과 바닥글의 배지가 설치가 안정 채널을 따른다고 알려 줍니다.

### 롤백하기

업그레이드 전에 실행하던 릴리스로 되돌아가면 OneUptime의 코드는 되돌아가지만 데이터는 되돌아가지 않습니다. 어떤 데이터베이스 마이그레이션도 거꾸로 실행되지 않습니다. 이전 릴리스는 새 릴리스가 남긴 데이터베이스, 즉 새 스키마와 업그레이드 이후 쓰인 모든 것 위에서 실행됩니다. 스키마 마이그레이션은 이전 메이저 버전의 릴리스가 그 마이그레이션이 만든 스키마에서 계속 동작하도록 작성되며, `npm run rollback`은 무엇이든 바꾸기 전에 되돌아갈 릴리스 이후의 마이그레이션을 읽습니다. 이전 릴리스가 새 데이터베이스에서 실행될 수 없는 경우에는 대신 업그레이드 전에 만든 백업을 복원하십시오. 그 백업 이후 쓰인 것은 잃게 됩니다. 일부 메이저 버전의 노트에는 그 버전을 거슬러 되돌아갈 때 그 밖에 필요한 것이 적혀 있으며, [메이저 버전을 거슬러 되돌아가기](#메이저-버전을-거슬러-되돌아가기)에 나열되어 있습니다. 되돌아가면 PostgreSQL, ClickHouse, Valkey도 이전 릴리스의 이미지로 돌아갑니다. 그중 어떤 이동을 같은 데이터로 되돌릴 수 있는지는 [데이터 저장소 버전](#데이터-저장소-버전)에 나와 있습니다. 19.0.0 이전 릴리스는 진행 중이던 모든 것을 이어서 하지는 않습니다. 무엇이 남겨지는지는 [19.0.0 이전 릴리스로 되돌리기](#1900-이전-릴리스로-되돌리기)를 참조하십시오.

| 설치 | 실행할 것 | 남는 것 | 대신 복원해야 할 때 |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | 새 스키마와 업그레이드 이후 쓰인 것이 담긴 데이터베이스. 값이 담긴 `config.env`와 ClickHouse의 텔레메트리. | `npm run rollback`이 멈추고 이전 릴리스가 만든 백업을 알려 줄 때, 또는 메이저 버전의 노트가 그렇게 말할 때: `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| Kubernetes(Helm) | `helm rollback my-oneuptime` | 새 릴리스의 마이그레이션 Job이 남긴 그대로의 데이터베이스와 모든 영구 볼륨. | 메이저 버전의 노트가 그렇게 말할 때: 업그레이드 전에 만든 볼륨 스냅샷이나 PostgreSQL 백업을 복원하십시오. |
| Kubernetes(Helm과 CloudNativePG) | `helm rollback my-oneuptime` | CloudNativePG 클러스터와 그 데이터. 차트는 `Cluster`를 절대 삭제하지 않습니다. | 메이저 버전의 노트가 그렇게 말할 때: CloudNativePG는 볼륨 스냅샷을 그 스냅샷에서 시작하는 새 클러스터로 복원합니다(`bootstrap.recovery`). |

다음을 아직 알지 못하는 릴리스는 이를 다르게 처리합니다. 되돌리기 전에 먼저 처리하십시오:

- **한 온콜 스케줄에만 적용되는 재정의**는 19.1.0 이전 릴리스에서는 모든 정책과 모든 스케줄에 적용됩니다. 대신하는 사람이 부재 중인 사람의 호출을 모두 받고, 대신할 사람 없이 건너뛴 사람은 재정의가 끝날 때까지 전혀 호출되지 않습니다. 각 스케줄의 **재정의**에서 아직 끝나지 않은 것을 삭제하고, 계속 필요한 것은 대신 정책에 추가하십시오.
- **요약을 기다리는 SMS와 전화**는 **온콜 → 설정 → SMS 및 전화 한도**에서 제한하는 프로젝트라도 19.1.0 이전 릴리스가 보내지 않습니다. 그 릴리스는 요약을 알지 못합니다. 기다리는 것이 없도록 되돌리기 30분 전에 제한을 끄십시오.
- **인증 앱의 코드**는 19.1.0을 하루 동안 실행한 뒤에는 19.1.0 이전 릴리스에서 거부됩니다. 그때부터 코드의 시크릿이 암호화되어 저장되기 때문입니다. 되돌리려면 하루 안에 하십시오. 그 뒤에는 이런 코드로 로그인하는 사람이 백업 코드나 보안 키를 쓰거나, 다시 업그레이드할 때까지 마스터 관리자가 그 사람의 2단계 인증을 끕니다.

#### Docker Compose에서 되돌리기

```bash
npm run rollback
```

`npm run rollback`은 `npm start`와 `npm run update`가 기록해 둔, 이번 릴리스 전에 실행된 릴리스로 되돌아갑니다. 릴리스가 시작되지 않은 업데이트 뒤에는 그때까지 실행되던 릴리스로 되돌아갑니다. 다른 릴리스로 되돌아가려면 `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`처럼 그 릴리스를 지정하십시오. 릴리스의 태그를 체크아웃하고 `config.env`의 `APP_TAG`를 그 릴리스로 설정한 다음(Enterprise Edition에서는 `enterprise-` 접두사를 붙입니다), 릴리스의 이미지를 받아 릴리스 자체의 compose 파일로 시작합니다. 무엇이든 바꾸기 전에 그 릴리스 이후의 스키마 마이그레이션을 읽으며, 그중 하나가 그 릴리스가 쓰는 것을 삭제하거나 바꾸면 아무것도 바꾸지 않고 그 릴리스가 만든 가장 새로운 백업을 알려 줍니다. `npm run update`처럼 무엇이든 바꾸기 전에 이미지를 받는 데 필요한 것을 확인하며, `ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback`은 이 확인을 건너뜁니다. 이전 릴리스의 이미지를 받지 못하면 Docker의 오류 아래에 그렇다고 알려 줍니다. 실행되던 릴리스는 그대로 실행되고, 이 폴더의 파일과 `config.env`는 이미 이전 릴리스의 것입니다. Docker가 이미지를 받을 수 있게 되면 `npm run rollback`을 다시 실행하고, 이전 릴리스에 `npm run rollback`이 없으면 `npm start`를 실행하십시오.

이전 릴리스가 만든 백업으로 되돌아가려면 백업을 지정하십시오:

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

백업 이름은 그 백업을 만든 릴리스로 끝나며, `npm run restore`는 복원하기 전에 그 릴리스를 보여 줍니다. `npm run rollback`은 `restore.sh --rollback`으로 백업을 데이터베이스 자리에 넣는데, 이 명령은 대체하는 데이터베이스를 먼저 저장하고 백업의 스키마를 그대로 유지합니다. 그런 다음 백업을 만든 릴리스를 그 위에서 시작합니다. 백업 이후 쓰인 것은 잃게 됩니다. 그때 그 릴리스의 이미지를 받지 못하면, `npm run rollback`이 알려 주듯이 OneUptime은 백업 위에서 멈춘 채로 남습니다. Docker가 이미지를 받을 수 있게 되면 `npm start`가 그 위에서 릴리스를 시작합니다.

`npm run rollback`은 14.0.94까지 되돌아갈 수 있습니다. 그보다 이전 릴리스로 되돌아가려면 그 태그를 체크아웃하고 `APP_TAG`를 그 릴리스로 설정한 다음 `npm run pull`과 `npm start`를 실행하십시오.

`APP_TAG`는 되돌아간 릴리스에 머물므로 `npm run update`는 OneUptime을 그 릴리스에 그대로 두며, `ONEUPTIME_UPDATE_TO=<version> npm run update`는 다른 릴리스로 옮깁니다. 다시 가장 새로운 릴리스를 따라가려면 `APP_TAG`를 `release`로(Enterprise Edition에서는 `enterprise-release`로) 되돌리고 업데이트하십시오:

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### Kubernetes에서 되돌리기

```bash
helm rollback my-oneuptime
```

`helm rollback`은 차트, 값, 이미지를 이전 리비전으로 되돌립니다. `helm history my-oneuptime`은 리비전을 나열하며, `helm rollback my-oneuptime <revision>`은 그중 하나로 되돌아갑니다. 게시된 차트처럼 `image.tag`가 버전을 지정하는 동안에는 이미지도 되돌아갑니다. `release`는 모든 릴리스를 따라가므로, 파드가 다시 가장 새로운 이미지를 받게 됩니다. 데이터베이스는 새 릴리스의 마이그레이션 Job이 남긴 그대로이며, 이전 릴리스의 파드가 그 위에서 실행됩니다.

CloudNativePG에서는 `helm.sh/resource-policy: keep`이 차트의 `Cluster`와 그 볼륨을 `helm rollback`과 `helm uninstall`을 거쳐도 그대로 남겨 둡니다. CloudNativePG는 차트의 [PostgreSQL 노트](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots)에서 설명하듯 볼륨 스냅샷을 그 스냅샷에서 시작하는 새 클러스터로 복원합니다(`bootstrap.recovery`).

#### 19.0.0 이전 릴리스로 되돌리기

19.0.0 이전 릴리스는 Node.js에서 실행되며, 그 이후 릴리스가 나중에 할 작업을 두는 곳을 보지 않습니다. 예약된 워크플로, Runbook 일정, 유지 관리 기간, 공지, 알림은 계속됩니다. 다음은 그렇지 않습니다.

- **기다리고 있는 워크플로 실행**은 **대기** 블록에서 기다리든 승인을 기다리든 다시 깨어나지 않습니다. 각 실행은 **대기 중**으로 남아 있다가 예정된 시각에서 10분 뒤에 남은 단계 없이 **오류**로 끝납니다. `npm run rollback`은 되돌리기 전에 이를 나열하고, **워크플로 → 실행 기록**은 각 프로젝트의 것을 보여 줍니다. 그 워크플로를 직접 다시 실행하십시오.
- **전환 직전 1분 동안의 인시던트**는 선언된 뒤 최대 6분이 지나서야 온콜 담당자를 호출할 수 있습니다.
- **예약된 워크플로가 두 번 실행될 수 있습니다.** Kubernetes에서 두 릴리스의 파드가 함께 실행되는 1분 동안의 일입니다.
- **업그레이드 이후 만들거나 바꾼 워크플로 일정**은 이전 릴리스가 대기열을 별도의 Valkey에 두는 경우(`VALKEY_QUEUE_HOST`) 최대 한 시간 늦게 시작될 수 있습니다. 제시간에 시작하게 하려면 되돌리기 전에 그 Valkey의 키 `queue:schedules-reconciled:*`를 삭제하십시오.
- **진행 중인 런북 실행**은 아무도 이어받지 않으며, 각각 단계의 시간이 지나면 실패로 끝납니다. 되돌리기 전에 끝나기를 기다리거나, 해당 런북을 직접 다시 실행하십시오. **런북 → 실행**에서 목록을 볼 수 있습니다.
- **ClickHouse가 아직 받아들이지 않은 텔레메트리**는 Docker Compose에서는 `telemetry-wal` 볼륨에 남으며, 이전 릴리스는 이 볼륨을 읽지 않습니다. ClickHouse가 응답하는 동안 되돌리십시오. 그러면 앱이 보관하던 것을 몇 초 안에 기록합니다. 그래도 볼륨에 남아 있는 것은 다시 업그레이드할 때 기록됩니다.
- **AI 에이전트가 이벤트용으로 등록한 웹훅**과 **획득한 자율성**에서 선택한 내용은 이전 릴리스가 알지 못합니다. 필요하면 그곳에서 다시 등록하고 선택하십시오. 다시 업데이트하면 돌아옵니다.
- **업그레이드 이후 들어온 프로필**은 18.4.0 이전 릴리스에서 함수가 일부만 표시됩니다. 그 릴리스는 OneUptime이 호출 스택을 프로필마다가 아니라 한 번만 저장한다는 것을 알지 못합니다. 그곳의 프로필 모니터는 창에 더 새로운 프로필만 남을 때까지 **함수 비율(%)** 을 실제보다 작게 구합니다. 나머지 프로필은 다시 업데이트하면 온전히 돌아옵니다.

#### 업그레이드 전에 만드는 백업

Enterprise Edition의 [백업](/docs/installation/backups)이 설정되어 있고 예약된 백업이 켜져 있으면, 실행할 데이터베이스 마이그레이션이 있는 업그레이드는 먼저 PostgreSQL을 백업하고, 그 백업이 성공할 때까지 마이그레이션을 하나도 실행하지 않습니다. 실행 중인 릴리스가 백업을 만들므로 그동안에도 OneUptime은 계속 서비스합니다. **설정 → 백업**은 이 백업을 **업그레이드 전**으로 나열합니다. 이전 릴리스가 더 새로운 데이터베이스에서 실행될 수 없을 때 복원할 백업이 바로 이것입니다. 다른 백업처럼 복원하면 되며, 그 뒤에 쓰인 내용은 사라집니다. 이 백업은 다음 업그레이드의 백업이 성공할 때까지 아무리 오래되어도 남습니다.

실행할 마이그레이션이 없는 업그레이드는 백업을 만들지 않습니다. 백업이 실패하거나, 취소되거나, `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`(60) 안에 끝나지 않으면 마이그레이션은 실행되지 않고 업그레이드는 백업의 오류와 함께 멈춥니다. 다른 방법으로 데이터를 백업해 두고 이 백업 없이 한 번 업그레이드하려면, 그 업그레이드에 `SKIP_PRE_UPGRADE_BACKUP=true`를 설정하십시오.

:::tabs
@tab Docker Compose
`npm run update`는 무엇이든 바꾸기 전에, 실행 중인 앱이 계속 서비스하는 동안 백업을 만들게 하고 30초마다 진행 상황을 알려 줍니다. 새 릴리스는 시작할 때 그 백업을 찾아 바로 마이그레이션합니다. `docker compose pull`과 `npm start`를 쓰면 새 릴리스의 마이그레이션은 실행 중인 릴리스가 만드는 백업을 기다립니다. 실행 중인 릴리스가 없으면 3분 동안 기다린 다음 백업 없이 계속하고, 그렇다고 알려 줍니다.
@tab Kubernetes
마이그레이션 Job은 실행 중인 릴리스의 파드가 만드는 백업을 기다립니다. `migrate.hook: true`이면 Job이 pre-upgrade 훅이므로 `helm upgrade`도 백업을 기다립니다. 그만큼 여유 있는 `--timeout`을 주십시오. Job의 `activeDeadlineSeconds`를 설정했다면 `migrate.preUpgradeBackup.timeoutMinutes`(60)만큼 늘어납니다. `migrate.preUpgradeBackup.skip: true`이면 백업 없이 한 번 업그레이드합니다.
:::

#### 메이저 버전을 거슬러 되돌아가기

다음 메이저 버전의 노트에는 위의 내용 외에 그 버전을 거슬러 되돌아갈 때 필요한 것이 적혀 있습니다:

| 되돌아가기 | 필요한 것 |
| --- | --- |
| 16에서 15로 | 업그레이드 후 하루 안에 되돌아가십시오. 그 뒤에는 16이 암호화한 키와 자격 증명을 15가 읽을 수 없습니다. [16에서 해야 할 일](#16에서-해야-할-일)을 참고하십시오. |
| 14에서 13으로 | [13으로 롤백하기](#13으로-롤백하기)를 참고하십시오. Kubernetes 에이전트 차트는 `helm rollback`으로 되돌아가며, 업그레이드 후 일주일 안이라면 클러스터 안의 Runner도 함께 돌아옵니다. [Kubernetes 에이전트 차트: Kubernetes AI 에이전트](#kubernetes-에이전트-차트-kubernetes-ai-에이전트)를 참고하십시오. |
| 13에서 12로 | 13에 머물 것이 확실해질 때까지 이전 캐시 Secret과 `REDIS_*` 설정을 유지하십시오. [12로 롤백하기](#12로-롤백하기)를 참고하십시오. |
| 12에서 11로 | 업그레이드 전에 만든 백업을 복원하십시오. [OneUptime 11 → 12 업그레이드](#oneuptime-11-12-업그레이드)를 참고하십시오. |
| 11에서 10으로 | 기존 ClickHouse 테이블의 이름을 바꿨다면 먼저 원래대로 되돌리십시오. [업그레이드 전에 기존 테이블 이름 바꾸기](#업그레이드-전에-기존-테이블-이름-바꾸기)를 참고하십시오. |

## Community Edition과 Enterprise Edition 이미지

OneUptime은 이제 애플리케이션을 두 가지 이미지로 제공합니다. **Community Edition** 은 Apache 2.0 라이선스의 오픈 소스이며, SAML과 OIDC 싱글 사인온, 전역 SSO, "Require SSO to sign in"을 포함합니다. **Enterprise Edition** 은 저장소의 `ee/` 디렉터리에 있는 엔터프라이즈 모듈인 SCIM, 팀 규정 준수, 감사 로그, 관리자 대시보드의 엔터프라이즈 Health 대시보드를 추가합니다. 이 변경 전에는 두 에디션이 같은 코드를 실행했고, 어떤 기능을 켤지는 `IS_ENTERPRISE_EDITION` 이 정했습니다. 이제는 이미지가 정하며, Community 이미지에는 `ee/` 디렉터리가 들어 있지 않습니다.

기능 전체 비교, 라이선스 세부 정보, 에디션을 바꿀 때 일어나는 일은 [엔터프라이즈 에디션](/docs/self-hosted/enterprise) 페이지에 있습니다.

### 업그레이드 전에 할 일

- **SCIM 없는 Community Edition:** 없습니다. 평소처럼 업그레이드하십시오.
- **사용자 정의 역할, IP 허용 목록, 상태 페이지 접근 제어를 쓰거나 Powered by OneUptime을 숨긴 Community Edition:** 사용자 정의 역할, IP 허용 목록, 상태 페이지 접근 제어는 Enterprise Edition으로 옮겨졌습니다. 이미 설정한 것은 계속 적용되며, 제거할 수는 있지만 만들거나 바꿀 수는 없습니다. 상태 페이지에는 다시 Powered by OneUptime이 표시됩니다. 계속 관리하려면 Enterprise 이미지로 바꾸십시오.
- **`image.type: enterprise-edition` 을 쓰는 Helm:** 없습니다. 차트는 이미 `enterprise-` 이미지를 가져오며, 이제 이 이미지에 엔터프라이즈 모듈이 들어 있습니다.
- **`IS_ENTERPRISE_EDITION=true` 를 쓰는 Docker Compose:** 업그레이드할 때 `config.env` 에서 `APP_TAG=enterprise-release` (또는 `enterprise-<version>`)를 설정해 Enterprise 이미지로 바꾸십시오. `APP_TAG=release` 는 Community 이미지이며, `IS_ENTERPRISE_EDITION=true` 는 더 이상 아무것도 켜지 않습니다. `IS_ENTERPRISE_EDITION=true` 인 동안에는 `npm run update` 가 이 변경을 대신 해 주며(`release` 는 `enterprise-release` 가 되고, 고정한 `13.0.7` 은 `enterprise-13.0.7` 이 됩니다), 바꾼 내용을 출력합니다. 이제 Community 이미지에 `IS_ENTERPRISE_EDITION=true` 가 설정되어 있으면, 애플리케이션은 SCIM 프로비저닝과 감사 로깅을 조용히 멈추는 대신 **시작을 거부합니다**. 오류 메시지는 설정할 내용을 알려 줍니다. Enterprise Edition을 계속 쓰려면 `APP_TAG=enterprise-<version>`, Community Edition을 실행하려면 `IS_ENTERPRISE_EDITION=false` 입니다.
- **SCIM이 이미 설정된 Community 이미지:** 이 업그레이드로 디프로비저닝을 포함한 SCIM 프로비저닝이 멈춥니다. 계속 쓰려면 Enterprise 이미지로 바꾸십시오. 그렇지 않다면 업그레이드하기 전에 [Enterprise에서 Community로 전환](/docs/self-hosted/enterprise#enterprise에서-community로-전환) 을 읽으십시오. 무엇이 멈추는지, 누구를 먼저 제거해야 하는지 설명합니다. Community Edition을 실행하려면 `IS_ENTERPRISE_EDITION=false` 도 설정하십시오. 싱글 사인온에는 영향이 없습니다. Community 이미지도 싱글 사인온을 제공합니다.

설정은 절대 삭제되지 않으며, 어느 방향으로 에디션을 바꾸든 마이그레이션이 필요 없습니다.

### 업그레이드 후의 라이선스

이제 Enterprise Edition은 자신의 라이선스를 확인합니다.

- **라이선스 키가 있는 설치** 는 계속 실행됩니다. 시작할 때와 하루에 한 번 OneUptime에서 라이선스를 확인합니다. 라이선스가 만료되어도 30일의 유예 기간 동안은 모든 것이 계속 동작하며, 그 뒤에는 라이선스가 없는 설치와 같은 일이 일어납니다.
- **라이선스가 없는 설치** (예: `IS_ENTERPRISE_EDITION=true` 만으로 Enterprise Edition을 실행하던 설치)는 이 버전을 처음 시작한 때부터 14일의 평가판 기간을 받습니다. **SCIM이나 감사 로깅을 쓴다면 평가판 기간이 끝나기 전에 라이선스를 활성화하십시오.** 평가판 기간이 끝나면 SCIM 프로비저닝이 멈추고 감사 로깅이 기록을 멈춥니다. 엔터프라이즈 설정도 읽기 전용이 되고, 엔터프라이즈 Health 대시보드는 잠깁니다. 싱글 사인온에는 영향이 없습니다. 라이선스를 활성화하면 다시 시작하지 않아도 바로 모든 것이 재개됩니다. 평가판 기간은 평가용입니다. Enterprise Edition을 프로덕션에서 쓰려면 OneUptime Enterprise 구독이 필요합니다. [라이선스가 만료되었거나 없을 때](/docs/self-hosted/enterprise#라이선스가-만료되었거나-없을-때) 를 참조하십시오.
- **네트워크와 분리된 설치** 는 키 대신 서명된 라이선스 토큰으로 활성화할 수 있습니다. [오프라인 활성화](/docs/self-hosted/enterprise#오프라인-활성화네트워크와-분리된-설치) 를 참조하십시오.

### OneUptime Cloud 고객

달라지는 것은 없습니다. OneUptime Cloud는 Enterprise Edition을 실행하며, 어떤 기능을 쓸 수 있는지는 여전히 요금제가 정합니다. SSO, OIDC, SCIM, 팀 규정 준수는 Scale 요금제 이상, 감사 로그는 Enterprise 요금제입니다. Scale 요금제 프로젝트에는 이전에 업그레이드 안내가 표시되던 SSO, OIDC, SCIM, 팀 규정 준수 설정이 이제 표시됩니다.

### API와 엔드포인트 변경

- `GET /api/global-config/license` 는 라이선스 키, 라이선스 토큰, 인스턴스 목록, 인스턴스 ID, 버전 세부 정보를 마스터 관리자에게만 반환합니다. 다른 호출자는 에디션과 라이선스 상태를 받습니다.
- 자체 호스팅 설치는 더 이상 `/api/enterprise-license/` 아래의 라이선스 서버 엔드포인트를 제공하지 않습니다. 이 엔드포인트는 oneuptime.com만 사용합니다.
- SCIM 엔드포인트는 Enterprise Edition에서 경로가 그대로 유지되므로 ID 공급자 설정은 바뀌지 않습니다. Community Edition에서는 `404` 를 반환합니다. Enterprise Edition에서는 라이선스가 만료된 동안(평가판 기간이나 유예 기간 이후) 요청을 거부하고, 라이선스가 활성화되면 바로 다시 응답합니다.
- SSO와 OIDC 엔드포인트(SAML 로그인 URL과 ACS URL, OIDC 리디렉션 URI, 전역 SSO 엔드포인트)는 경로가 그대로 유지되며, 라이선스 상태와 관계없이 두 에디션 모두에서 제공됩니다.

## OneUptime 18 → 19 업그레이드

OneUptime 19는 서버, 프로브, Runner, CLI, 에이전트를 Node.js 대신 Rust로 실행하고, 백그라운드 작업을 PostgreSQL에 보관하며, 합성 모니터의 브라우저를 별도의 `browser-runner` 컨테이너에서 실행합니다. 18에서 업그레이드하십시오. 아직 17이라면 먼저 17 → 18을 하십시오.

### 19에서 해야 할 일

1. **직접 실행하는 프로브가 합성 모니터를 검사한다면, 그 옆에 `browser-runner`를 시작하십시오.** 19.0.0부터 프로브의 이미지에는 브라우저가 없습니다. 브라우저는 두 번째 컨테이너인 `oneuptime/browser-runner`에서 실행됩니다. Docker Compose는 `probe-1` 옆에 하나를, Helm 차트는 각 프로브의 Pod에 하나를 시작하므로, 이 경우에는 할 일이 없습니다. `docker run`, 설치 스크립트, 또는 자체 Compose 파일이나 Deployment로 시작한 프로브는 [합성 모니터 실행](/docs/probe/custom-probe#합성-모니터-실행)을 따르십시오. 독립 실행 빠른 시작에서는 [Docker Compose](/docs/installation/docker-compose)의 설명대로 `compose.quickstart.yml`과 `compose.quickstart.seccomp.json`을 다시 내려받으십시오. 어떤 프로브도 검사할 수 없는 합성 모니터는 자기 페이지에 그 사실을 표시하고, 소유자에게 한 번 알립니다.
2. **PostgreSQL 앞에 자체 커넥션 풀러가 있다면, 그것이 prepared statement를 유지하는지 확인하십시오.** 19.0.0부터 OneUptime은 이를 유지하지 않는 트랜잭션 모드의 풀러 뒤에서는 시작하지 않습니다. PgBouncer는 1.21부터 `max_prepared_statements`가 0보다 크면 이를 유지합니다. 기본값은 1.24부터 200이고, 그 전에는 0입니다. 풀링을 쓰는 엔드포인트라면 제공업체에 같은 내용을 문의하거나, `DATABASE_HOST`(Helm에서는 `externalPostgres.host`)가 PostgreSQL 자체를 가리키게 하십시오. `npm start`는 실행 중인 릴리스를 교체하기 전에 풀러에 확인하고, Kubernetes에서는 새 Pod가 연결될 때까지 이전 Pod가 응답합니다. OneUptime이 함께 제공하는 PgBouncer는 이를 유지합니다. 트랜잭션 모드의 자체 풀러를 쓴다면 `DATABASE_DIRECT_HOST`와 `DATABASE_DIRECT_PORT`(Helm에서는 `externalPostgres.direct`)도 PostgreSQL 자체의 주소로 설정하십시오. OneUptime은 새 백그라운드 작업을 그곳에서 알게 되며, 설정하지 않으면 각 작업이 최대 10초 늦게 시작됩니다.
3. **PostgreSQL, Valkey 또는 ClickHouse의 인증서 때문에 업그레이드가 멈추면, 메시지가 알려 주는 것을 바꾸십시오.** OneUptime은 예전처럼 TLS로 연결하는 데이터 저장소의 인증서를 확인합니다. PostgreSQL의 인증서를 거부하는 동안에는 시작하지 않고, Valkey나 ClickHouse의 인증서를 거부하면 그것 없이 계속 실행됩니다. 그래서 `npm start`와 `npm run update`는 실행 중인 릴리스를 교체하기 전에 각 데이터 저장소에 확인하고, Kubernetes에서는 마이그레이션 Job이 멈추고 이전 Pod가 응답합니다. 메시지는 무엇이 잘못되었고 어떤 설정을 바꿔야 하는지 알려 줍니다. 인증서는 서버용이고 OneUptime이 연결하는 호스트의 이름을 담고 있으며, 인증서와 그것에 서명한 CA가 모두 만료되지 않았고, CA 설정에 그 CA(CA임을 나타내는 `CA:TRUE` 표시 포함)나 인증서 자체가 들어 있을 때 받아들여집니다. 공개 CA라면 설정을 비워 두십시오. 독립 실행 빠른 시작에서는 새 릴리스를 시작하기 전에 확인하십시오:

   ```bash
   docker compose -f compose.quickstart.yml pull app
   docker compose -f compose.quickstart.yml run --rm --no-deps -T app migrate --check-connection
   ```

   다음은 `db.example.com`용으로 받아들여지는 인증서를 만듭니다. 데이터 저장소에 `server.crt`와 `server.key`를 주고, `server.crt`를 `DATABASE_SSL_CA`, `VALKEY_TLS_CA` 또는 `CLICKHOUSE_TLS_CA`에 넣으십시오(Helm에서는 데이터 저장소의 `ca` 값에):

   ```bash
   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=db.example.com" -addext "subjectAltName=DNS:db.example.com" -keyout server.key -out server.crt
   ```

   세 가지는 더 이상 받아들여지지 않습니다. `BEGIN TRUSTED CERTIFICATE` 블록에 든 CA는 이 설정들에서 읽히지 않습니다. `openssl x509 -in old.pem -out new.pem`으로 새로 쓰십시오. `localhost`용 인증서는 `DATABASE_HOST`가 IP 주소로 지정하는 PostgreSQL에는 통하지 않습니다. 위의 `DNS:db.example.com` 대신 `IP:10.0.0.5`를 써서 그 주소가 담긴 인증서를 만드십시오. 그리고 정해진 이름에만 서명할 수 있는 CA(`nameConstraints`)는 인증서가 데이터 저장소를 어떤 방식으로 지정하든 그 제한을 받습니다. 그 데이터 저장소에 서명할 수 있는 CA를 만드십시오.
4. **Kubernetes 백업이 결과를 OneUptime에 알린다면, 업그레이드한 직후에 그 명령을 바꾸십시오.** 19.0.0부터 이미지에는 Node.js가 없습니다. 백업 작업에서 `node scripts/backup-check-in.js`를 `oneuptime backup-check-in`으로 바꾸고, 그 뒤에 오는 부분은 그대로 두십시오. Velero 훅에서는 `node`와 `/usr/src/app/scripts/backup-check-in.js`를 `/usr/local/bin/oneuptime`과 `backup-check-in`으로 바꾸십시오. 바꾸기 전까지는 백업이 만들어졌어도 백업 작업이 실패하고, 로그에 `exec: "node": executable file not found in $PATH`가 나옵니다. Velero는 아무 말도 하지 않으며, 7일이 지나면 **서버 설정**에서 백업을 오래된 것으로 표시합니다. 차트가 CloudNativePG 백업에 대해 보고하는 것은 바꿀 필요가 없습니다. [OneUptime에 백업 알리기](/docs/installation/kubernetes#oneuptime에-백업-알리기)를 참고하십시오.
5. **방화벽이나 봇 필터가 프로브를 이름으로 통과시킨다면, 업그레이드하기 전에 새 이름을 통과시키십시오.** 19.0.0부터 웹사이트 모니터와 API 모니터의 검사는 `User-Agent`로 `OneUptime-Probe/<version>`을 보냅니다. 예를 들면 `OneUptime-Probe/19.0.0`입니다. 18.7까지는 `axios/<version>`이었습니다. 이전 이름만 아는 규칙은 프로브가 업데이트되자마자 검사를 거부하고, 웹사이트가 정상인데도 모니터가 오프라인이 됩니다. 자체 `User-Agent` 헤더를 설정한 API 모니터는 계속 그것을 보냅니다.
6. **자체 매니페스트나 `docker run` 명령으로 OneUptime을 실행하고 캐시 이름이 `redis`라면, 업그레이드하기 전에 `VALKEY_HOST=redis`를 설정하십시오.** 18.7까지는 `VALKEY_HOST`와 `REDIS_HOST`가 모두 설정되지 않았을 때 OneUptime이 `redis`에서 캐시를 찾았습니다. 19.0.0부터는 그런 경우 그 캐시 없이 실행되며, 각 복제본이 카운터, 잠금, 실시간 업데이트를 혼자만 보관합니다. Docker Compose와 Helm 차트에서는 할 일이 없습니다.
7. **Kerberos 티켓이나 인증서처럼 자체 파일을 프로브에 준다면, 사용자 `65532`가 읽을 수 있게 하십시오.** 19.0.0부터 프로브는 이 사용자로 실행됩니다. 18.7까지는 root로 실행되었으므로, root만 읽을 수 있는 파일은 이제 읽지 못합니다. 프로브를 업그레이드하기 전에 바꾸십시오. 호스트에서는 `sudo chown 65532 <file>`이 이 일을 합니다. Kubernetes에서는 Pod의 `securityContext`에 있는 `fsGroup: 65532`가 Secret이나 ConfigMap의 파일에 대해 이 일을 하며, Helm 차트가 이를 설정합니다.

   모니터가 Windows 통합 인증으로 SQL Server에 로그인한다면, 프로브가 읽을 수 있는 keytab이나 티켓을 가질 때까지 검사가 실패하고 모니터는 오프라인이 됩니다. [SQL 쿼리 모니터](/docs/monitor/sql-monitor)의 **Windows 통합 인증**에 설명된 대로 프로브에 keytab을 주고 `KRB5_CLIENT_KTNAME`에 지정하십시오. 그러면 프로브가 티켓을 직접 받고 갱신합니다. 티켓을 직접 갱신한다면 이 사용자로 하고, 티켓을 `KRB5CCNAME`에 지정하십시오. 프로브는 root의 티켓이 있는 `/tmp/krb5cc_0`를 더 이상 보지 않습니다. 이제 프로브 자체 이미지인 `oneuptime/probe`만 이 방식으로 로그인할 수 있습니다. Windows에 있는 프로브나 그 이미지 밖에서 실행되는 프로브는 더 이상 할 수 없습니다. ODBC 드라이버가 필요 없으므로 설정에서 `SQL_SERVER_ODBC_DRIVER`를 빼십시오.

   18.7까지의 Compose 파일처럼 프로브를 `no-new-privileges`와 함께 시작한다면, 이를 빼거나 Docker를 26 이상으로 업데이트하십시오. 26 이전의 Docker는 이 옵션이 있으면 root가 아닌 사용자에게 핑 권한을 주지 않습니다. 그러면 Ping 모니터와 IP 모니터는 대신 포트 80으로 연결을 시도하는데, 많은 호스트가 여기에 응답하지 않으며, 네트워크 검색 스캔은 아무것도 찾지 못합니다. [사용자 지정 프로브](/docs/probe/custom-probe)의 **프로브가 핑을 보내는 데 필요한 것**에 프로브에 이 권한을 주는 다른 방법이 있습니다.
8. **일일 수집 예산을 설정했다면, 업그레이드하기 전에 텔레메트리 사용량과 비교하십시오.** 19.0.0부터 예산은 **텔레메트리 사용량**이나 청구와 마찬가지로 텔레메트리가 저장되는 행을 셉니다. 18.7까지는 도착한 양을 셌습니다. 요청 하나에서는 서비스나 호스트의 속성이 모든 레코드에 대해 한 번만 나오지만, 저장되면 행마다 반복됩니다. 그래서 같은 텔레메트리가 예전보다 몇 배로 계산될 수 있고, 하루에 충분하던 예산이 정오 전에 소진될 수도 있습니다. 그러면 예산이 초기화될 때까지 그 신호가 거부되고, 거부된 것은 잃게 됩니다. Admin Dashboard의 [텔레메트리 사용량](/docs/telemetry/usage)은 줄곧 저장된 양을 세어 왔습니다. 그곳에서 신호마다 가장 많았던 날을 찾아, 그보다 작은 예산을 **설정 → 서버 → 수집 예산**이나 프로젝트의 **수집 예산** 페이지에서 올리십시오. 수집 키, 팀, 레이블의 예산도 같은 방식으로 셉니다. 속도 제한은 계속 도착한 양을 셉니다.
9. **자체 대시보드나 경고가 Node.js에만 있는 메트릭을 읽는다면, 바꾸십시오.** OneUptime은 더 이상 Node.js에서 실행되지 않으므로, 19.0.0부터 `process.runtime.nodejs.memory.heap.used`, `process.runtime.nodejs.memory.heap.total`, `process.runtime.nodejs.memory.heap.limit`, `process.runtime.nodejs.memory.heap.utilization`, `process.runtime.nodejs.memory.external`, `process.runtime.nodejs.memory.array_buffers`, `process.runtime.nodejs.gc.duration`, `process.runtime.nodejs.active_resources`, `oneuptime.process.uncaught_exception.count`, `oneuptime.process.unhandled_rejection.count`을 기록하지 않습니다. 이들에 대한 경고는 다시는 발생하지 않습니다. 대신 컨테이너의 메모리 한도에 대한 `process.runtime.nodejs.memory.rss`를 지켜보십시오. 다른 메트릭은 이름이 그대로입니다. [OneUptime 모니터링](/docs/self-hosted/monitor-oneuptime)을 참고하십시오.
10. **사람들이 온콜 담당자에게 연락하려고 Twilio 번호로 전화한다면, 업그레이드한 뒤에 그 번호를 바꾸십시오.** 19.0.0부터 Twilio가 통화가 끝났음을 OneUptime에 알리므로, 메시지를 읽어 주는 동안 전화를 끊은 사람은 바로 부재중 전화가 됩니다. 그 뒤로 수신 전화 정책에 추가하는 번호에는 이 설정이 되어 있습니다. 그 전에 추가한 번호는 하나씩 직접 설정해야 합니다. Twilio Console에서 번호를 열고 **Call status changes**를 HTTP POST로 `https://<your host>/notification/incoming-call/ended`로 설정하십시오. 그때까지 정책의 소유자는 그런 전화를 26시간이 지나서야 알게 됩니다. [수신 전화 정책](/docs/on-call/incoming-call-policy)을 참고하십시오.
11. **SIP Voice Gateway를 실행한다면, 19.1.0으로 업그레이드하기 전에 설정 두 가지를 확인하십시오.** `SIP_VOICE_GATEWAY_SECRET`이 없으면 더 이상 전화를 걸지 않고, `SIP_INBOUND_ALLOWED_IPS`가 없으면 전화를 받지 않습니다. 지금까지는 게이트웨이에 접근할 수 있는 사람이면 누구나 전화를 걸게 하거나 전화를 걸어 올 수 있었습니다. 첫 번째는 OneUptime이 요청에 서명할 때 쓰는 시크릿으로, 두 번째는 전화 시스템의 주소를 쉼표로 구분해 설정하십시오. Helm chart에서는 `sipVoiceGateway.gatewaySecret`과 `sipVoiceGateway.inbound.allowedIps`입니다. 둘 중 무엇이 빠졌는지는 게이트웨이가 시작할 때 로그에 나옵니다.
12. **GKE에서 실행되는 프로브가 자기 클러스터 안의 서비스를 합성 모니터로 검사한다면, 19.2.0으로 업그레이드하기 전에 그 프로브에 프라이빗 네트워크를 허용하십시오.** GKE는 이런 서비스에 공인 주소처럼 보이는 주소를 할당합니다. 19.2.0부터 프라이빗 네트워크 검사가 허용되지 않은 프로브는 웹사이트 모니터와 API 모니터에서처럼 합성 모니터에서도 이런 주소를 거부하고, 모니터는 오프라인이 됩니다. Helm 차트에서는 `probes.<key>.allowPrivateNetworkMonitors: true`를, 그 밖에서는 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`를 설정하십시오.
13. **서버가 이메일을 보낼 수 없다면, 서버의 SSO, Google, Microsoft로 처음 로그인할 때 기존 비밀번호가 한 번 제거된다고 사용자에게 알리십시오.** 이런 서버는 누구의 이메일 주소도 인증한 적이 없으므로, 누군가 다른 사람의 주소로 계정을 만들었을 수 있습니다. 19.2.0으로 업그레이드한 뒤 이 중 하나로 처음 로그인하면, OneUptime은 계정에 있던 비밀번호, 패스키, 2단계 인증, 연결된 MCP 클라이언트를 제거하고, 다른 모든 곳에서 로그아웃시킨 다음, 이를 알리는 페이지를 표시합니다. 프로젝트 자체의 공급자로 로그인하면 아무것도 제거되지 않습니다. 비밀번호가 제거된 뒤에도 사용자는 같은 방법으로 로그인할 수 있고, **사용자 프로필 → 보안 → 비밀번호 관리**에서 새 비밀번호를 설정할 수 있습니다. 단, 속한 모든 프로젝트가 **SSO로 로그인 관리**를 켜 둔 사람은 비밀번호를 설정할 수 없으며, 설정할 필요도 없습니다. 업그레이드할 때 이미 마스터 관리자인 사람의 것은 모두 그대로 남습니다. 나중에 마스터 관리자로 지정한 사람의 것은 남지 않으므로, 그 사람은 바로 새 비밀번호를 설정해야 합니다. 그래야 로그인에 쓰는 공급자에 장애가 생겨도 로그인할 수 있습니다. 서버 전체가 SSO를 요구하는 동안에는 다른 사용자가 저장한 것이 그대로 남고, SSO를 쓰지 않은 세션과 MCP 클라이언트의 연결만 끝납니다.
14. **외부 사람이 서버에 가입할 수 있었다면, 서버의 계정을 살펴보십시오.** 17.0.0까지 자체 호스팅 서버는 가입한 모든 사람의 이메일 주소를 인증된 것으로 취급했으므로, 누군가 다른 사람의 주소로 계정을 만들었을 수 있습니다. 관리자 대시보드에서 **사용자**를 열고 모르는 계정이 있는지 찾아보십시오. 있어서는 안 되는 계정은 삭제하십시오. 계정의 주인은 알지만 비밀번호를 누가 정했는지 모른다면, 그 계정의 **인증** 페이지를 열고 **로그인 설정 지우기**를 클릭하십시오. 그러면 계정의 비밀번호, 패스키, 2단계 인증이 제거됩니다. 계정의 주인은 **비밀번호를 잊으셨나요?**, SSO, Google, Microsoft 중 하나로 다시 로그인할 수 있습니다. MCP 클라이언트는 연결된 채로 남으므로, 대시보드에서 각 프로젝트의 **프로젝트 설정 → AI → MCP 서버**를 살펴보십시오.
15. **모바일 앱이 `HOST`와 다른 주소로 서버에 연결한다면, 앱에서 주소를 바꾸십시오.** 19.2.0부터 SSO, Google, Microsoft로 로그인하면, 앱은 그 사람을 로그인시킨 서버가 앱이 연결된 서버인지 확인합니다. 같은 서버라도 앱에 내부 이름 같은 다른 주소가 설정되어 있으면, 앱이 서버의 주소가 무엇인지 알려 줍니다. 그 주소를 앱에 입력하십시오.
16. **AI 클라이언트가 읽기 전용으로 OneUptime에 연결되어 있거나 연결된 적이 있다면, 그 클라이언트가 읽을 수 있었던 키를 교체하십시오.** 19.2.0 전에는 클라이언트를 연결한 사람이 레코드를 변경할 수 있으면, 이런 클라이언트도 그 레코드의 비밀 키를 이름으로 요청해 받을 수 있었습니다. 워크플로의 웹훅 URL이나 이메일 주소에 들어 있는 키와, 모니터로 데이터를 보낼 때 쓰는 키입니다. 이제는 이런 키를 전혀 받지 못하지만, 이미 읽은 키는 교체할 때까지 계속 작동합니다. **프로젝트 설정 → AI → MCP 서버**에는 지금 연결된 클라이언트가 나열되고, 각 클라이언트가 할 수 있는 일이 **접근**에 표시됩니다. 연결을 해제한 클라이언트는 더 이상 나열되지 않지만, 그 클라이언트가 읽은 키도 계속 작동합니다. 워크플로에서는 웹훅 트리거의 **URL 재설정**이나 이메일 트리거의 **주소 재설정**을 클릭하십시오. 모니터에서는 **설정** 페이지의 **수신 요청 비밀 키 재설정**, **서버 모니터 비밀 키 재설정** 또는 **Reset Address**를 클릭하십시오. 그런 다음 이전 URL, 주소, 키를 쓰던 모든 곳에 새것을 넣으십시오. 이런 키가 필요한 클라이언트는 **읽기 및 쓰기**로 다시 연결해야 합니다.
17. **역할, 팀 또는 API 키가 레이블이나 소유한 리소스로 제한되어 있다면, 필요한 것에 여전히 접근할 수 있는지 확인하십시오.** 19.2.0부터 이 제한은 더 많은 곳에 적용됩니다.
    - 어떤 레코드에 속하면서 자체 레이블이 없는 것은 그 레코드의 레이블을 따릅니다. 보안 케이스의 노트, 작업, 증거는 해당 인시던트의 레이블을, 테이블의 소유자, 보고된 문제, 계보는 해당 데이터 저장소의 레이블을, 네트워크 사이트의 링크와 기록은 해당 프로브의 레이블을, Runner의 작업은 해당 런북의 레이블을 따릅니다.
    - 자체 권한이 있는 필드는 그 권한이 미치는 레코드에서만 표시되고 변경할 수 있습니다. Runner의 작업이 출력한 내용, 검색 스캔의 SNMP 자격 증명, 상태 페이지 구독자의 웹훅 주소, Runner의 키 같은 필드입니다. 그 밖의 레코드에서 이런 필드를 건드리는 변경은 전체가 거부되고, 메시지가 그 필드를 알려 줍니다.
    - 프로젝트 전체가 쓰는 것에는 프로젝트 전체에 대한 역할이 필요합니다. 휴일 캘린더를 변경할 때와, Code를 GitHub나 다른 코드 호스트에 연결할 때가 그렇습니다. 온콜 스케줄을 따르는 Slack 사용자 그룹이나 Microsoft Teams 태그는 그 스케줄 중 하나 이상에 적용되는 역할로 변경할 수 있습니다.
    - 레이블로 제한된 권한이나 차단은 마지막 레이블이 삭제되면 함께 제거됩니다. 14.0.95 전에는 제거되지 않고 남아 프로젝트 전체에 적용되었습니다. 업그레이드는 그렇게 남은 것을 구별할 수 있는 한 제거합니다. 팀이나 API 키의 권한 중 레이블이 하나도 남지 않은 것은 구별할 수 없습니다. 그러므로 프로젝트 전체에 적용되는 권한을 살펴보고, 일부 레이블에만 적용하려던 권한이 있다면 레이블을 다시 선택하거나 그 권한을 삭제하십시오. 팀의 그런 권한을 열면 **특정 레이블이 있는 리소스만**이 선택되어 있고, 레이블은 선택되어 있지 않습니다.

    업그레이드한 뒤 필요한 것이 보이지 않는 사람이 있거나 스크립트가 거부된다면, 보이지 않거나 거부된 것이 속한 레코드(인시던트, 데이터 저장소, 프로브, 런북, Runner, 상태 페이지 등)에 그 역할의 레이블 중 하나를 붙이거나, 그 역할을 프로젝트 전체에 대해 부여하십시오.
18. **스크립트나 Terraform이 모니터, 워크플로, 양식 또는 텔레메트리의 비밀 키를 정한다면, 레코드마다 서로 다른 키를 주십시오.** 19.2.0부터 다른 레코드가 가진 키나 예전에 다른 프로젝트가 가졌던 키는 거부되며, Terraform에서 고정된 키에 `create_before_destroy`를 쓰는 것도 거부됩니다. 이미 키를 공유하는 레코드가 있다면, 그 키로 보낸 것은 그중 하나만 받습니다. 업그레이드한 뒤, 해당 프로젝트의 소유자들은 그런 레코드의 이름과 그중 어느 것이 받고 있는지를 알려 주는 이메일을 받습니다. 나머지 레코드의 키를 재설정하고, 그 레코드로 보내는 쪽에 새 키를 넣으십시오. 서버가 이메일을 보내지 않는다면, 로그에서 `These records have the same key`를 검색하십시오.
19. **프로젝트에 같은 서비스, 클러스터 또는 애플리케이션이 표기만 다르게 두 개 있다면, 텔레메트리를 받는 쪽을 남기십시오.** 19.2.0부터 텔레메트리는 먼저 있던 것이 아니라, 전송된 이름과 표기가 정확히 같은 것으로 들어갑니다. `Prod`와 `prod` 같은 쌍을 찾아보십시오. 필요한 모니터, 소유자, 레이블을 텔레메트리를 받는 쪽으로 옮기고, 다른 쪽을 삭제하십시오.

### 19의 다른 변경 사항

업그레이드한 뒤 OneUptime의 동작을 바꾸는 변경 사항입니다. 작업이 대기열에 남은 Node.js 릴리스에서 업데이트하거나, Helm 차트로 설치하거나, 프로브 이미지를 기반으로 이미지를 만들거나, RFC 3164 syslog를 보내거나, MySQL 또는 SQL Server 연결을 사용하거나, API, CLI 또는 MCP 서버를 스크립트에서 사용하거나, 사용자가 싱글 사인온으로 로그인하게 하거나, 사용자 정의 역할이나 차단을 지정하거나, Kubernetes 에이전트나 인프라 에이전트를 실행한다면 읽어 보십시오.

:::details 19의 다른 변경 사항 읽기
- **Node.js에서 실행되던 릴리스(18.7까지)에서 업데이트할 때는, 먼저 큐에 있는 작업을 끝내게 하십시오.** 그 릴리스들은 백그라운드 작업을 Valkey(BullMQ)에 두었고, OneUptime은 이제 PostgreSQL에 둡니다. Docker Compose에서 `npm run update`와 `npm run upgrade`는 이전 릴리스가 큐를 비울 때까지 최대 2분을 기다리고, 무엇이 남았는지 알려 주며, 터미널에서는 계속하기 전에 묻습니다. 전날의 인시던트, 경고, 에피소드, 유지 관리에 대해 아직 남아 있던 일(온콜 호출 등)은 새 릴리스가 스스로 끝냅니다. 이전 Valkey의 큐에 아직 남아 있는 텔레메트리와 워크플로 실행도 이어서 처리합니다. `VALKEY_HOST`가 지정하는 Valkey이거나, Docker Compose에서는 이전 릴리스가 실행 상태로 남겨 둔 Valkey입니다. 다른 큐에 남은 작업은 실행되지 않습니다. 그 Valkey에 아무것도 남지 않으면 `npm start`가 그 컨테이너를 제거합니다. 독립 실행 빠른 시작에서는 직접 제거합니다. [빠른 시작 업데이트](/docs/installation/docker-compose#빠른-시작-업데이트) 부분을 참고하십시오. Kubernetes에서는 [차트의 업그레이드 노트](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/upgrade-notes.md#upgrade-notes)에 큐가 비었는지 보여 주는 명령이 있습니다. 큐가 비면 `helm upgrade`를 실행하십시오. Pod가 하나씩 교체되는 동안, 새 서버는 이전 서버가 멈출 때까지 예약된 작업을 이전 서버에 맡기므로 두 번 실행되는 작업은 없습니다. 큐가 차트 바깥에 자체 Valkey를 가진 경우(`externalValkey.queue.host`)에만 그 업그레이드에 `deployment.updateStrategy.type: Recreate`를 추가하십시오. 그 경우에는 새 서버가 이전 서버를 보지 못합니다.
- **19.0.0부터 앱은 받은 텔레메트리를 ClickHouse가 저장할 때까지 디스크에 보관합니다.** Docker Compose는 이를 위한 볼륨을 제공하고, Helm에서는 `telemetryWal.volume`이 각 파드가 보관하는 위치를 정합니다. 기본값은 `disk`(노드 디스크의 `emptyDir`로, 컨테이너가 다시 시작해도 남습니다)이며, 그 밖에 `memory`, `claim`, `""`(파드의 `/tmp`)가 있습니다. 앱 컨테이너를 읽기 전용 루트 파일 시스템에서 직접 실행한다면 `TELEMETRY_WAL_DIR`이 가리키는 디렉터리에 볼륨을 마운트하십시오. 볼륨이 없으면 앱은 최대 24 MiB를 메모리에 보관하고 이를 로그에 남기며, 컨테이너가 멈추면 ClickHouse가 아직 저장하지 않은 것을 잃습니다.
- **19.1.0부터 Helm 차트는 컨테이너에 필요하지 않은 것을 빼앗습니다.** 컨테이너는 root가 아니라 자체 사용자로 실행되고, 권한을 더 얻지 않으며, 사용하는 capability만 유지하고, `RuntimeDefault` seccomp 프로필 아래 읽기 전용 루트 파일 시스템에서 실행되며, Kubernetes API 토큰을 갖지 않습니다. PostgreSQL과 ClickHouse는 기존 데이터를 자체 사용자에게 넘기기 위해 여전히 root로 시작합니다. 업그레이드는 데이터베이스를 한 번 다시 시작하며 데이터를 옮기지 않습니다. 직접 설정한 값은 그대로 남습니다. 이 파드에 무언가를 추가한 경우에만 할 일이 있습니다. Kubernetes API를 사용하는 컨테이너에는 `automountServiceAccountToken: true`를, OneUptime 이미지에 쓰는 것에는 `<service>.containerSecurityContext.readOnlyRootFilesystem: false`를 설정하십시오. `platform.preset: none`은 이전 릴리스의 파드로 되돌립니다. [각 컨테이너가 할 수 있는 일](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)에 모든 컨테이너가 나와 있습니다.
- **19.1.0부터 프로브 이미지에는 프로브가 시작하는 프로그램만 들어 있습니다.** 셸, 패키지 관리자, `dig`, `nslookup`, `kinit`, `klist`가 더 이상 없으므로 취약점 스캐너가 이들과 함께 들어오던 항목을 더는 나열하지 않습니다. Windows 통합 인증을 사용하는 SQL Server의 확인을 포함해 모든 확인은 이전과 같이 작동합니다. 프로브의 컨테이너에서 명령을 실행하거나 그 이미지를 기반으로 직접 이미지를 만드는 경우에만 할 일이 있습니다. [프로브 안에서 테스트하기](/docs/probe/custom-probe#프로브-안에서-테스트하기)에 그곳에서 작동하는 명령이 나와 있습니다. `oneuptime lookup`이 `nslookup`을 대신합니다. 직접 만드는 이미지의 Dockerfile은 여전히 파일을 복사할 수 있지만 명령은 더 이상 실행할 수 없습니다. 인증 기관의 인증서는 `/etc/ssl/certs/`에 복사하십시오.
- **19.1.0부터 ingress는 주소에 들어 있는 키를 로그에 남기지 않습니다.** 하트비트, 워크플로의 웹훅, 비밀번호 재설정 링크는 주소만 알면 누구나 사용할 수 있는데, ingress는 그 주소를 액세스 로그에, 그리고 앱이 응답하지 않을 때는 오류 로그에도 그대로 기록했습니다. 이제 액세스 로그는 키 대신 `[REDACTED]`를 기록하고, 오류 로그는 이런 주소를 생략합니다. 업그레이드 전의 로그에는 키가 그대로 남아 있습니다. 키를 가져서는 안 되는 사람이 그 로그를 읽을 수 있었다면 키를 교체하십시오. 19.2.0부터는 양식이 이메일로 보내는 요청의 비공개 링크와 새 서버의 첫 계정을 만드는 가입 링크도 ingress가 로그에 남기지 않습니다. 19.1.0과 그 이전 버전의 로그에는 이런 링크가 아직 남아 있을 수 있습니다. 가입 링크는 계정이 생긴 뒤에는 쓸모가 없지만, 요청으로 가는 링크는 계속 작동합니다. 링크를 가져서는 안 되는 사람이 그 로그를 읽을 수 있었다면 양식의 **후속 조치**를 끄십시오. 그러면 양식이 보낸 링크는 후속 조치를 다시 켤 때까지 작동하지 않습니다. OneUptime 앞단에 둔 자체 프록시, WAF, CDN은 기록하지 않도록 설정하지 않는 한 전체 주소를 계속 기록합니다.
- **19.1.0부터 OneUptime 자체의 ClickHouse는 장기 지원 버전인 26.8을 실행합니다.** ClickHouse는 26.8을 1년 동안 수정하며, 26.7은 10월에 수정을 중단했습니다. 할 일은 없습니다. 업그레이드는 ClickHouse를 기존 데이터에서 한 번 다시 시작하며, 이전 릴리스로 되돌아갈 수 있습니다. 이제 ClickHouse는 멈추기 전에 실행 중인 쿼리가 끝나기를 Docker Compose에서는 최대 45초, Kubernetes에서는 최대 90초 동안 기다리므로, 다시 시작해도 저장 중인 데이터가 끊기지 않습니다. ClickHouse 자체의 메트릭을 `system.asynchronous_metrics`나 Prometheus 엔드포인트에서 읽는다면 CPU 코어, 디스크, 네트워크 인터페이스별 메트릭의 이름이 새로 바뀝니다. 설정에서 `asynchronous_metrics_key_values_mode`를 `legacy_names`로 두면 이전 이름이 유지됩니다. 직접 운영하는 ClickHouse는 직접 옮길 때까지 그대로입니다. [직접 운영하는 데이터 저장소](#직접-운영하는-데이터-저장소)를 참조하십시오.
- **19.0.0부터 시각에 시간대가 없는 syslog 메시지는, 그 시각과 도착한 시각이 5분 넘게 차이 나면 도착한 시각으로 저장됩니다.** `/syslog/v1/logs`로 보낸 RFC 3164 메시지(`Feb  5 17:32:18`)가 그렇습니다. 18.7까지는 그 시각을 UTC로 읽어, 현지 시각으로 설정된 디바이스의 로그가 몇 시간 어긋나게 저장되었습니다. 디바이스의 시각은 `syslog.deviceTime`에 남습니다. 자체 릴레이가 메시지를 쓴 지 5분이 지난 뒤에 보낸다면, RFC 5424로 보내게 하십시오. 그 시각에는 시간대가 있어 그대로 유지됩니다.
- **2026년 12월의 `enterprise-test` 이미지를 감사 로그 내보내기를 켠 채로 실행했다면, 워크플로의 키와 토큰을 바꾸십시오.** 2026년 12월 14일부터 그 이미지는 워크플로의 단계를 입력된 그대로 헤더, 본문, 주소, 스크립트와 함께 감사 로그에 기록했고, Runbook 단계가 출력한 내용도 기록했습니다. 내보내기는 그 모두를 보냈습니다. 정식 릴리스가 그렇게 한 적은 없습니다. 이제 감사 로그는 어떤 단계가 바뀌었는지만 알리고 단계에 무엇이 입력되었는지는 절대 알리지 않으며, 그 이미지가 기록한 항목도 그 내용 없이 보냅니다. 단계에 입력된 모든 키, 토큰, 비밀번호를 교체하고, 새 값은 비밀 [워크플로우 변수](/docs/workflows/variables)에 보관하고, 대상에 있는 그 기간의 데이터를 삭제하십시오.
- **2026년 12월의 `enterprise-test` 이미지가 감사 로그 내보내기용으로 쓴 파일은 이름이 다릅니다.** 그 이미지는 파일 이름을 `audit-<first entry id>-<16 characters>.ndjson`으로 지었고, 압축하지 않았으며, 시간별 폴더 없이 날짜별로 저장했습니다. 정식 릴리스가 그렇게 한 적은 없습니다. 파일은 [감사 로그 내보내기](/docs/configuration/audit-log-export)의 설명대로 이름이 지어지고 압축되며, 내보내기는 마지막으로 보낸 항목 다음부터 이어집니다. 어떤 작업이 파일을 이름으로 불러온다면, 그 기간의 파일을 그 이름으로 한 번 더 불러오게 하십시오.
- **OneUptime은 이제 MySQL 연결 문자열의 `ssl-mode`가 말하는 대로 동작합니다.** 데이터 옵저버빌리티와 데이터 보안에서 18.7까지의 릴리스는 이 설정을 무시하고 TLS 없이 연결했습니다. 설정이 TLS를 요구하면, TLS를 제공하지 않거나 인증서를 신뢰할 수 없는 데이터베이스는 이제 거부되고, 오류가 바꿔야 할 설정을 알려 줍니다. [PostgreSQL, Redshift, MySQL로의 TLS](/docs/data-observability/connect#postgresql-redshift-mysql로의-tls)에 각 값이 하는 일이 정리되어 있습니다.
- **19.0.0부터 데이터 옵저버빌리티와 데이터 보안은 Windows 계정으로 SQL Server에 로그인하지 않습니다.** 연결 문자열에 Windows 계정이 있는 데이터베이스(`User Id=DOMAIN\user` 또는 `Authentication=NTLM`)는 더 이상 읽지 않으며, 그 페이지가 이를 알려 줍니다. [읽기 전용 SQL Server 로그인](/docs/data-observability/connect#엔진별-읽기-전용-로그인)을 지정하세요.
- **19.0.0부터 `oneuptime` CLI는 JSON과 YAML에서 날짜를 API가 보내는 것과 같은 객체로 출력합니다.** 18.7까지는 텍스트였습니다. 레코드의 `"createdAt": "2026-10-14T09:12:44.000Z"`은 이제 `"createdAt": {"_type": "DateTime", "value": "2026-10-14T09:12:44.000Z"}`이므로, 스크립트가 `.createdAt.value`를 읽게 하십시오: `oneuptime incident list -o json | jq -r '.[].createdAt.value'`. `jq -r '.[] | .createdAt.value? // .createdAt'`를 쓰면 스크립트가 두 CLI의 날짜를 모두 읽습니다.
- **19.0.0부터 `oneuptime` CLI의 `list`와 `get`은 비밀 필드를 뺍니다.** 18.7까지는 수집 키의 `secretKey`, LLM 공급자의 `apiKey`, 싱글 사인온의 `clientSecret`을 출력했습니다. 그런 필드를 읽는 스크립트는 필드 이름을 지정합니다: `oneuptime llm-provider list --fields name,apiKey -o json`.
- **에이전트와 `oneuptime` 명령은 거부하는 인증서의 무엇이 잘못되었는지 알려 줍니다.** 오늘 유효하고 연결할 주소의 이름을 담은 인증서를, 그것에 서명한 기관이나 인증서 자체를 신뢰할 때 받아들입니다. 신뢰하는 것은 자신의 머신이나 컨테이너가 신뢰하는 것과, `NODE_EXTRA_CA_CERTS`가 지정하는 PEM 파일에 든 것입니다. `ONEUPTIME_AI_DATABASE_CA_FILE`를 설정한 곳에서는 데이터베이스의 AI 에이전트가 그 파일만 신뢰합니다. Common Name에만 있는 이름도 인정되며, X.509 버전 1 인증서도 인정됩니다. XCP-ng의 인증서만 subjectAltName에 주소가 있어야 합니다. 에이전트는 무엇을 바꿔야 하는지 로그에 쓰고 OneUptime AI에도 알립니다. 위 단계의 `openssl` 명령은 받아들여지는 인증서를 만듭니다.
- **19.0.0부터 Kubernetes 에이전트는 로그 리더, 비용 에이전트, AI 에이전트를 `oneuptime/agent` 이미지에서 실행합니다.** `kubernetes-log-tailer`, `kubernetes-cost-agent`, `kubernetes-ai-agent` 이미지는 더 이상 빌드되지 않으며, 18.7.0이 마지막 버전입니다. 노드가 미러나 이미지 허용 목록을 거쳐 받아 온다면, 차트를 업그레이드하기 전에 `oneuptime/agent`를 추가하십시오. 설치한 차트의 값을 쓰는 `helm upgrade --reuse-values`처럼 이전 이미지 중 하나를 여전히 실행하게 되는 업그레이드는 무엇이든 바꾸기 전에 멈추고, 그 설정(`logs.api.image.repository`, `cost.agent.image.repository` 또는 `aiAgent.image.repository`)을 알려 주는 메시지를 냅니다. 대신 `--reset-then-reuse-values`로 업그레이드하고, 이 중 하나를 이전 이미지의 미러로 설정해 두었다면 `oneuptime/agent`의 미러로 설정하십시오.
- **19.0.0부터 인프라 에이전트는 Arch Linux용, Termux용, 미리 빌드된 OpenBSD 패키지로는 더 이상 게시되지 않습니다.** Linux(`.tar.gz`, `.deb`, `.rpm`, Alpine `.apk`), FreeBSD(x86-64 `.tar.gz`), macOS, Windows용으로 게시되며, [서버 / VM 모니터](/docs/monitor/server-monitor) 페이지에 나온 방법으로 설치합니다. systemd, OpenRC(Alpine/Gentoo/Artix), SysV init, FreeBSD `rc.d`, 또는 OpenBSD `rc.d`/`rcctl`(소스에서 빌드한 경우)은 스스로 고릅니다. Arch Linux에서는 에이전트의 `stop`과 `uninstall`을 실행하고, `sudo pacman -R oneuptime-infrastructure-agent`으로 패키지를 제거한 다음, 설치 스크립트로 설치하고 `configure`와 `start`를 다시 실행하십시오. Termux에서는 18.7.0 에이전트를 그대로 두십시오. 보고는 계속하지만 더 이상 수정은 제공되지 않습니다.
- **19.0.0부터는 계정의 이메일 주소를 비우거나 잘못된 형식으로 저장할 수 없습니다. 그전에 주소를 잃은 계정에는 다시 주소를 지정하세요.** 18.7.1부터 18.7.6까지는 API로 빈 이메일 주소를 저장하면 계정에 주소가 남지 않아 아무도 다시 로그인할 수 없었습니다. 그런 계정을 찾으려면 **관리자 대시보드 → 사용자** 목록을 **이메일**로 정렬하세요. 주소가 없는 계정이 맨 앞에 나옵니다. 각 계정을 열고 **사용자 편집**을 선택한 다음 주소를 다시 입력하세요.
- **19.0.0부터 MCP 서버의 `get_`와 `list_` 도구는 비밀 필드를 뺍니다.** 18.7까지는 워크플로의 `webhookSecretKey`, 모니터의 `incomingRequestSecretKey`, 상태 페이지의 `embeddedOverallStatusToken`을 응답에 담았습니다. 그런 필드가 필요한 에이전트는 `select`에 이름을 지정합니다.
- **19.1.0부터 각 모니터는 간격 안의 자기 분에 확인됩니다.** 지금까지 15분마다 확인되는 모니터는 모두 :00, :15, :30, :45에 때가 되어, 프로브가 한 시간에 네 번 모두 한꺼번에 확인해야 했습니다. 이제 확인이 간격 전체에 분산됩니다. 확인 사이의 간격은 정확히 그대로이고, 이전보다 늦어지는 시간은 1시간 미만입니다. 정확한 시각에 확인해야 하는 모니터는 그 시각을 적은 cron 표현식으로 유지할 수 있습니다. [프로브가 확인하는 시점](/docs/monitor/criteria-and-statuses#프로브가-확인하는-시점)을 참조하세요.
- **19.1.0부터 대시보드의 PromQL은 메트릭 페이지가 붙인 이름으로 프로젝트의 메트릭을 찾습니다.** 지금까지 위젯은 메트릭의 단위를 알지 못했습니다. 어떤 단위가 붙은 이름으로도 메트릭을 찾았고, `{__name__=~"system_memory_.+"}` 같은 이름 패턴은 단위가 없는 이름과 일치했습니다. 이제 둘 다 `system_memory_usage_bytes`처럼 메트릭 자체의 단위를 따르며, 단위가 없는 이름으로도 여전히 찾을 수 있습니다. 쿼리가 다른 단위의 이름을 쓰는 위젯은 업그레이드 후 데이터가 없고, 그렇다고 알려 줍니다. [쿼리가 아무것도 찾지 못할 때](/docs/telemetry/promql#쿼리가-아무것도-찾지-못할-때)를 참조하세요.
- **19.1.0부터 몇몇 곳에서는 다시 로그인해야 합니다.** 비밀번호가 있는 상태 페이지나 대시보드의 방문자는 업그레이드 후 비밀번호를 한 번 더 입력합니다. 이메일 주소를 바꾸는 사람은 모든 곳에서 로그아웃됩니다. 리셀러의 토큰은 1년이 아니라 1시간 동안 유효하며, 이전의 토큰은 더 이상 작동하지 않습니다.
- **19.1.0부터 모바일 앱의 싱글 사인온에는 최신 버전의 앱이 필요합니다.** 오래된 앱에는 업데이트하라는 안내가 나옵니다.
- **19.1.0부터 새 주소에는 자격 증명을 다시 입력해야 합니다.** 네트워크 디바이스의 호스트 이름, OpenID Connect 제공자의 발급자, LLM 제공자의 기본 URL처럼 저장된 자격 증명을 보내는 곳을 바꿀 때는 자격 증명도 함께 입력하세요. 그러지 않으면 변경이 거부됩니다.
- **19.1.0부터 API로 프로브나 AI 에이전트의 키를 받는 사람은 프로젝트 소유자와 프로젝트 관리자뿐입니다**. 키를 직접 정할 수 있는 사람도 이들뿐입니다. 그 밖에 만들 수 있는 사람은 이들에게 키를 요청합니다. 생성 요청의 응답에는 호출한 사람이 읽을 수 없는 것이 빠집니다.
- **19.1.0부터 마스터 관리자의 일부 작업은 본인인지 다시 확인합니다**. 큐에 있는 작업을 다시 시도하거나 버리는 것, 쿼리 콘솔, 백업의 복원이나 삭제가 그렇습니다. API 키를 쓰는 스크립트로는 더 이상 이 작업을 할 수 없습니다.
- **19.1.0부터 데이터베이스 바깥에 접근하는 SQL은 거부됩니다**. SQL 모니터, 데이터 검사, 저장된 쿼리에서 서버의 파일을 읽거나 다른 서버에 질의하는 함수와, 제한을 푸는 ClickHouse 설정이 이에 해당합니다. 이런 쿼리를 쓰는 SQL 모니터는 오프라인이 되고, 그 이유를 알려 줍니다.
- **19.1.0부터 인시던트나 경고의 AI는 작업하기 전에 묻습니다.** 스레드는 **자동 실행**이 아니라 **실행 전 확인**으로 시작합니다. 모드를 선택한 적이 있는 사람은 그 모드를 유지합니다.
- **19.1.0부터 Kubernetes 에이전트는 etcd의 인증서를 확인합니다.** `controlPlane.etcd`를 `https://` 주소로 설정했다면, 그 인증서에 서명한 CA를 지정하세요.
- **19.1.0부터 TypeScript SDK는 비어 있거나 상대적인 OneUptime 주소를 거부합니다**. `/`로 시작하지 않는 경로도 거부합니다.
- **19.1.0부터 대시보드의 `$__rate_interval`은 메트릭이 전송되는 간격을 따릅니다.** 지금까지는 짧은 시간 범위에서 모든 메트릭이 1분이었기 때문에, 1분에 한 번 전송되는 메트릭에서 `rate()`는 포인트를 하나만 찾거나 하나도 찾지 못했습니다. 이제는 메트릭 포인트 사이 간격의 4배이며, 적어도 1분입니다. 끊겨 있거나 데이터가 없던 차트에는 업그레이드 후 선이 나타납니다. 30초마다 전송되는 메트릭은 이 길이가 2분입니다. `rate()`의 선은 더 매끄러워지고, `increase()`는 두 배의 시간을 세므로 숫자도 약 두 배가 됩니다. 15초마다 또는 더 자주 전송되는 메트릭은 달라지지 않습니다. 기존 길이를 유지하려면 `rate(http_requests_total[1m])`처럼 쿼리에 직접 쓰세요.
- **19.2.0부터 OneUptime은 하트비트나 웹훅 주소로 온 요청의 쿠키를 더 이상 보관하지 않습니다.** OneUptime을 사용하는 브라우저에서 그런 주소를 열면 그 사람의 세션도 함께 전송되었고, 모니터나 워크플로의 실행을 읽을 수 있는 사람은 거기서 세션을 읽을 수 있었습니다. 업그레이드는 모니터가 보관하는 요청에서 쿠키를 제거합니다. 다른 곳에 기록된 것은 남습니다. 본문에 요청의 헤더를 인용한 인시던트, 경고, 노트와, 모니터 및 워크플로의 로그가 그렇습니다. 브라우저에서 그런 주소를 열었을 수 있는 사람은 한 번 로그아웃하게 하십시오. 그러면 그 세션이 바로 끝납니다. 그러지 않아도 세션은 늦어도 30일 뒤에 저절로 끝납니다.
- **19.2.0부터 이메일 주소를 인증하는 링크가 비밀번호를 요구할 수 있습니다.** 가입할 때 쓴 브라우저에서는 이메일로 받은 링크를 예전처럼 한 번 클릭하면 됩니다. 다른 브라우저나 다른 기기에서는 페이지가 가입할 때 정한 비밀번호를 묻습니다. 비밀번호 없이 계속할 수도 있습니다. 그러면 비밀번호가 제거되고, 새 비밀번호를 설정하거나 이메일로 받은 링크로 로그인합니다. 이메일 주소를 변경하는 사람은 자기 계정에 로그인되어 있는 브라우저에서 링크를 열어야 합니다.
- **19.2.0부터 마스터 관리자가 된 사람은 다시 로그인해야 합니다.** 마스터 관리자가 되면 그 사람의 세션이 끝납니다. 프로젝트 자체의 SSO 공급자로 로그인한 마스터 관리자는 업그레이드 후 15분 안에 로그아웃되며, 비밀번호나 서버 자체의 공급자처럼 다른 방법으로 다시 로그인합니다.
- **19.2.0부터 프로젝트 자체의 공급자가 만들었거나 그 공급자로 처음 로그인한 계정은, 주인이 이메일 주소를 인증하면 그동안 추가된 것이 제거됩니다.** 자체 호스팅 서버에 해당하는 내용입니다. 서버의 SSO, Google, Microsoft 또는 이메일로 받은 링크로 처음 로그인하면, 그런 계정에 있던 비밀번호, 패스키, 2단계 인증, MCP 클라이언트가 제거되고 다른 모든 곳에서 로그아웃됩니다. 이 사실은 페이지나 이메일로 알려 줍니다.
- **19.2.0부터 실제로는 있을 수 없을 만큼 큰 SAML 응답은 받아들이지 않습니다.** 요소와 속성이 합쳐서 50,000개를 넘거나, 서명된 텍스트가 8 MB를 넘는 응답은 거부됩니다. 그룹이 10,000개 있어도 두 한도를 넘지 않습니다. 거부된 사람에게는 ID 공급자에서 무엇을 바꿔야 하는지 표시됩니다. ID 공급자가 OneUptime에 필요한 그룹만 보내게 하십시오.
- **19.2.0부터 차단된 프로젝트의 공급자로는 아무도 로그인할 수 없으며**, 이름을 바꾼 도메인은 다시 인증해야 합니다.
- **19.2.0부터 OneUptime Cloud는 프로젝트의 로그인 공급자마다 사용자에게 확인을 요청합니다.** 업그레이드 전에 프로젝트의 싱글 사인온을 확인한 사람은 그때 프로젝트에 있던 공급자로 계속 로그인할 수 있습니다. 그 뒤에 추가된 공급자는 이메일로 한 번 더 확인을 요청하며, 인증서, 발급자, 주소, 클라이언트 ID, 이메일 클레임 중 하나가 바뀐 공급자도 마찬가지입니다. 그러므로 인증서를 갱신하기 전에 사용자에게 알리십시오. 2단계 인증을 쓰는 사람에게는 공급자마다 한 번 코드를 요구합니다. 자체 호스팅 서버는 이 중 어느 것도 요구하지 않습니다.
- **19.2.0부터 차단이 있는 사람은 차단된 권한을 남에게 줄 수 없습니다.** 자신이 속한 팀 중 하나가 권한을 차단한다면, 그 권한을 일부라도 포함하는 권한을 더 이상 팀, 사용자 정의 역할, API 키에 줄 수 없고, 그런 권한이 있는 팀에 누군가를 초대할 수 없으며, 그런 권한으로 실행되도록 워크플로를 설정할 수도 없습니다. 거부 메시지는 어떤 차단 때문인지 알려 줍니다. 차단이 있는 프로젝트 소유자도 팀에는 여전히 모든 권한을 줄 수 있습니다. 차단이 있는 API 키에도 그 차단이 적용됩니다. 스크립트가 사람, 팀, 권한을 추가하는 데 쓰는 키에서는 차단을 제거하십시오.
- **19.2.0부터는 프로젝트를 떠나도 팀의 차단에서 벗어날 수 없습니다.** 싱글 사인온이나 SCIM이 사람을 프로젝트의 팀에 넣는 경우, 마지막으로 남은 팀이 권한을 차단하는 사람은 더 이상 스스로 프로젝트를 떠날 수 없습니다. 프로젝트 소유자가 팀에서 제거해야 합니다. 프로젝트의 초대 하나를 거절하면 그 프로젝트의 초대를 모두 거절하게 됩니다. 하나를 수락하면 모두 수락하게 되는 것과 같습니다.
- **19.2.0부터 여러 레코드를 한꺼번에 변경하려면 그 레코드를 읽는 권한도 필요합니다.** 기존 레코드에 레이블 규칙, 소유자 규칙, 이름 지정 규칙을 실행할 때, 화상 통화 연결을 다시 연결할 때, 모니터 템플릿의 변경 사항을 적용할 때가 그렇습니다. 기본 제공 역할에는 두 권한이 모두 있습니다. 거부된 사용자 정의 역할이나 API 키에는 메시지가 알려 주는 권한을 주십시오. 모니터 편집에 대한 차단은 이제 템플릿의 변경 사항에도 적용되고, 네트워크 지도에서 디바이스를 숨기는 것에 대한 차단은 발견된 디바이스 목록에도 적용됩니다.
- **19.2.0부터 모니터 그룹의 가동 시간은 Read Monitor Status Timeline 권한이 있는 사람에게만 표시됩니다.** 모니터 그룹을 읽는 기본 제공 역할에는 모두 이 권한이 있습니다. 사용자 정의 역할이나 API 키에 이 권한이 없다면 부여하십시오.
- **19.2.0부터 개인정보 보호 규칙이 비공개로 만든 인시던트는 공개로 바뀌어도 상태 페이지에 표시되지 않습니다**. 표시하려면 그 인시던트를 상태 페이지에 표시하도록 설정하십시오.
- **19.2.0부터 OneUptime이 비공개 인시던트나 경고에 대해 기록하는 변경에는 내용이 더 적게 담깁니다**. 수정이나 런북이 실행되었다는 사실과 그 위치, 시각, 결과만 담깁니다. 이 변경은 프로젝트의 텔레메트리를 읽을 수 있는 모든 사람이 읽을 수 있습니다. 그전에 기록된 변경에는 기록된 지 1년 뒤에 삭제될 때까지 명령이나 런북의 제목이 계속 표시됩니다.
- **19.2.0부터 Runner의 작업 중에서 OneUptime AI의 호출을 볼 수 있는 사람이 줄어듭니다.** AI가 Runner를 통해 MCP 서버를 사용할 때, 그 호출은 호출의 계기가 된 조사, 대화 또는 수정을 읽을 수 있는 사람만 읽을 수 있습니다. 업그레이드 전의 호출은 더 이상 표시되지 않습니다.
- **19.2.0부터 OneUptime AI의 풀 리퀘스트를 기록하려면 그 저장소를 편집하는 권한이 필요합니다.** 이는 `/api/ai-agent-task-pull-request`로 풀 리퀘스트를 기록하는 스크립트나 API 키, 그리고 직접 만든 AI 에이전트나 Runner에만 해당합니다. 직접 만든 에이전트와 Runner는 작업이 끝난 뒤 하루까지만 기록할 수 있으며, 주소는 `http://`나 `https://`로 시작해야 합니다.
- **19.2.0부터 브라우저는 양식 자체의 페이지에서만 양식을 보낼 수 있습니다.** 웹사이트에서 스크립트로 OneUptime 양식을 보내면 오류(403)를 받습니다. 대신 양식으로 연결되는 링크를 두거나, 서버에서 요청을 보내십시오. 상태 페이지에 있는 양식은 그 페이지에만 응답합니다.
- **19.2.0부터 빈 줄만 있는 IP 허용 목록은 아무도 들여보내지 않습니다**. 18.7까지의 릴리스와 같습니다. 19.0.0과 19.1.0은 모두를 들여보냈습니다. 이런 목록은 API, Terraform 또는 워크플로로만 저장할 수 있었습니다. 주소를 입력하거나, 모두를 들여보내려면 목록을 비우십시오. 상태 페이지는 **접근 → 추가 설정 → IP 허용 목록**에서, 대시보드는 **공유 설정 → 추가 설정 → IP 허용 목록**에서 변경합니다. 자체 호스팅 서버에서는 다음 쿼리로 그런 상태 페이지를 찾을 수 있고, `"StatusPage"` 대신 `"Dashboard"`를 쓰면 대시보드를 찾을 수 있습니다:

  ```sql
  SELECT "_id", "projectId", "name" FROM "StatusPage" WHERE "deletedAt" IS NULL AND "ipWhitelist" <> '' AND "ipWhitelist" !~ '\S';
  ```

- **19.2.0부터 삭제된 상태 페이지의 공지는 그 페이지의 레이블을 유지합니다.** 그전에 삭제된 페이지의 레이블은 더 이상 알 수 없습니다. 레이블 때문에 그런 공지를 읽을 수 없던 사람도 이제 읽을 수 있습니다. 따라서 프로젝트의 공지를 읽을 수 있는 모든 사람에게 보여 줄 것이 아닌 공지는 삭제하십시오.
- **19.2.0부터 `/status-page-api/master-page/<id>`의 응답에는 `statusPage.slug`가 더 이상 없습니다.** 스크립트가 이를 읽는다면 페이지의 ID를 사용하십시오.
- **19.2.0부터 업그레이드는 읽을 수 없는 레코드를 만나도 계속 진행됩니다**. 설정이 수백 단계로 중첩된 모니터가 그런 예입니다. 업그레이드는 그 레코드를 그대로 두고, 로그에 `A row cannot be read from the database`와 레코드의 ID를 남깁니다. 레코드를 새로 만들고 이전 것을 삭제하십시오.
- **19.2.0부터 400일 전까지의 텔레메트리는 원래 시각 그대로 저장됩니다.** 그보다 오래된 로그, 스팬, 프로파일과 현재보다 하루 이상 미래의 시각이 찍힌 텔레메트리는 도착한 시각으로 저장됩니다. 차트와 모니터는 이를 도착한 날의 것으로 셉니다. 로그, 스팬, 프로파일의 원래 시각은 `oneuptime.original_time` 속성에 남습니다. 이 기간보다 오래된 메트릭은 저장되지 않습니다. 더 오래된 기록을 자체 서버로 가져오려면, 먼저 `TELEMETRY_MAX_AGE_DAYS`를 기록이 거슬러 올라가는 일수(최대 3,650)로 설정하고, 가져온 뒤에는 설정을 되돌리십시오. 기록은 시각 순서대로 보내십시오. 아주 많은 날짜에 걸친 지난 텔레메트리를 한꺼번에 보내면 한동안 거부됩니다(429).
- **19.2.0부터는 프로젝트 하나가 텔레메트리 모니터 검사를 위한 서버의 자리를 모두 차지할 수 없습니다.** 자리의 4분의 1은 이런 검사가 적은 프로젝트를 위해 남겨 둡니다. 그래서 프로젝트가 하나뿐인 서버는 이런 검사를 한 번에 25개가 아니라 19개까지 실행합니다. 업그레이드한 뒤 검사가 늦어지면 `TELEMETRY_MONITOR_EVALUATION_CONCURRENCY`를 높이십시오.
- **19.2.0부터 OneUptime은 필터의 조건을 어떤 순서로 평가할지 ClickHouse에 알려 줍니다.** 이를 위해 보내는 설정은 `allow_reorder_prewhere_conditions`, `enable_multiple_prewhere_read_steps`, `allow_hyperscan` 세 가지입니다. 직접 운영하는 ClickHouse는 24.10 이상이어야 세 가지를 모두 지원합니다. 그보다 오래된 버전에서는 OneUptime이 지원되지 않는 설정을 빼고 읽으며, 이를 자체 로그에 남깁니다. 이 경우 ClickHouse를 업그레이드하십시오. ClickHouse의 설정 프로필에서 세 가지 중 하나라도 변경할 수 없게 해 두었다면, OneUptime이 연결에 사용하는 사용자에게는 변경을 허용하십시오. 그러지 않으면 ClickHouse가 모든 읽기를 거부합니다.
- **19.2.0부터 더 많은 것에 한도가 있습니다.** 일반적인 사용으로는 어느 한도에도 가까워지지 않지만, 스크립트는 한도를 넘을 수 있습니다. 한도를 넘으면, 표에 다른 설명이 없는 한 거부되며 메시지가 그 한도를 알려 줍니다.

  | 대상 | 한도 |
  | --- | --- |
  | 텔레메트리의 종류별 보존 기간 | 3,650일 |
  | 프로젝트에서 켜져 있는 스크럽 규칙(로그와 트레이스 각각) | 10,000개와 8 MB. 이를 넘으면 일부를 끌 때까지 프로젝트의 로그나 트레이스가 거부됩니다(503). |
  | 모니터 단계 | 기준 500개, 필터 1,000개, 값마다 10,000자 |
  | 텔레메트리 모니터 | 쿼리 50개와 수식 50개, 쿼리마다 속성 필터 50개, 찾는 텍스트마다 2,000자, 검사 한 번에 읽는 양 384 MB(`TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK`). 한도를 넘은 모니터는 변경할 때까지 판단되지 않습니다. 모니터의 로그에 그렇게 표시되고, 한 시간 동안 이어지면 소유자에게 알립니다. |
  | DNS, DNSSEC, 도메인, 외부 상태 페이지, SNMP, 네트워크 디바이스 모니터의 **타임아웃**과 **재시도** | 15분과 20회. 이보다 큰 값은 이 값으로 처리됩니다. |
  | 요청 하나가 검색하는 텍스트 | 모두 합쳐 8,192자. 텍스트는 찾는 필드마다 한 번씩 셉니다. |
  | 로그, 트레이스 또는 메트릭의 필터 하나에 있는 와일드카드 패턴 | 모두 합쳐 20,000자 |
  | API의 필터 | 그룹 32개, 그룹마다 열 16개, 256 KiB |
  | 소스 맵 | JSON 값 1,000,000개. 이미 저장된 더 큰 소스 맵으로는 더 이상 스택 추적을 해석하지 않습니다. |
  | 텔레메트리의 이름 또는 ID | 512자. 나머지는 잘립니다. |
:::

## OneUptime 17 → 18 업그레이드

OneUptime 18은 XCP-ng를 모니터링합니다. Xen Orchestra 옆에서 실행되는 에이전트가 각 풀의 호스트, VM, 스토리지를 그 페이지, 모니터, 경고 템플릿과 함께 추가합니다. [XCP-ng](/docs/telemetry/xcp-ng)를 참조하십시오. 또한 프로젝트 구성원이 하는 일 중 더 많은 것을 그 역할이 허용하는 범위로 제한합니다. 합성 모니터의 브라우저가 불러오는 주소, ID 공급자가 인증하지 않은 이메일 주소로 하는 로그인, 그리고 워크플로, API 키, Terraform이 런북, 코드 저장소, Runner, 프로젝트의 시크릿에 쓸 수 있는 내용이 그렇습니다. 17에서 업그레이드하십시오. 아직 16이라면 먼저 16 → 17을 하십시오.

### 18에서 해야 할 일

1. **합성 모니터가 네트워크 안의 앱을 검사한다면, 그 프로브가 프라이빗 주소에 접근할 수 있게 하십시오.** 그 모니터를 실행하는 프로브에 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`를 설정하거나, Helm 차트에서는 `probes.<key>.allowPrivateNetworkMonitors`를 `true`로 설정하고 프로브를 다시 시작하십시오. 루프백, 링크 로컬 주소, 클라우드 메타데이터 엔드포인트에 있는 페이지는 모든 프로브에서 거부됩니다. 그런 모니터는 프로브가 접근할 수 있는 앱의 주소를 가리키게 하십시오.
2. **OpenID Connect 공급자가 주소를 인증하지 않았다고 한다면, 업그레이드하기 전에 공급자를 바꾸십시오.** OneUptime 18은 `email_verified`가 `false`인 주소로는 아무도 로그인시키지 않습니다. [ID 공급자가 인증하지 않은 이메일 주소](/docs/identity/sso#id-공급자가-인증하지-않은-이메일-주소)에 따라 공급자를 바꾸십시오.
3. **런북, 코드 저장소, Runner 또는 프로젝트의 시크릿에 쓰는 API 키, Terraform 구성, 워크플로에 이제 그 쓰기에 필요한 권한을 주십시오.** 어떤 권한인지는 아래의 다른 변경 사항에 나와 있습니다.

### 18의 다른 변경 사항

이 변경 사항들은 업그레이드 후 OneUptime의 동작을 바꿉니다. 셀프 호스팅 서버가 알림 로그나 실행 로그를 30일이나 90일보다 오래, 또는 인시던트와 경고의 원인이 된 검사 전체를 90일보다 오래 보관해야 하거나, 합성 모니터가 프라이빗 주소를 검사하거나, OpenID Connect로 로그인하거나 레코드에 이미지를 붙여 넣는 사람이 있거나, API 키, Terraform 또는 워크플로가 런북, 코드 저장소, Runner 또는 프로젝트의 시크릿에 쓰거나, 마스터 관리자가 ClickHouse의 디스크 알림을 꺼 두었다면 읽으십시오.

:::details 18의 다른 변경 사항 읽기
- **18.4.0 다음 릴리스부터는 기존 서버를 포함한 모든 자체 호스팅 서버에서 ClickHouse의 디스크가 차 갈 때 마스터 관리자에게 알립니다.** 그 알림인 OneUptime 상태의 ClickHouse 페이지에 있는 **용량이 높을 때 알림**은 마스터 관리자가 켜지 않는 한 꺼져 있었습니다. 이제 기본으로 켜져 있으며, **업그레이드는 꺼져 있던 곳에서도 이 알림을 켭니다**. OneUptime은 관리자가 끈 서버와 관리자가 페이지를 한 번도 열지 않은 서버를 구별할 수 없기 때문입니다. 마스터 관리자는 ClickHouse 디스크가 페이지의 임계값(바꾸지 않았다면 80%)에 이르면 이메일을, 90%에서 또 한 통을 받고, 90%에서는 **관리자 대시보드 → 설정 → 알림 → 이메일**에서 고른 채널을 통해 푸시와 SMS로 장애 알림도 받습니다. ClickHouse의 디스크는 **관리자 대시보드 → OneUptime 상태 → 용량**에 다른 한도와 함께 지난 30일의 추이, 언제 가득 찰지와 함께 나열됩니다. 디스크가 얼마나 찼든 14일 안에 가득 찰 것으로 예측되면 이메일을 받고, 3일 안이면 두 번째 이메일을 받습니다. 알림을 받지 않으려면 업그레이드 후 **용량이 높을 때 알림**을 다시 끄십시오. 이메일과 장애 알림이 꺼지며, 디스크는 계속 용량 페이지에 표시됩니다. 자동 정리는 켜지 않는 한 꺼진 상태로 유지됩니다. 새 서버는 이 설정을 갖춘 채 시작할 수 있습니다. [ClickHouse 디스크](/docs/self-hosted/clickhouse-disk)를 참고하십시오.
- **셀프 호스팅 서버는 관리자가 더 오래 보관하지 않는 한 알림 로그는 30일 후에, 실행 로그는 90일 후에 삭제합니다.** 18 이전에는 셀프 호스팅 서버가 프로젝트가 보내고 실행한 모든 것의 로그를 영구히 보관했고, PostgreSQL은 그때마다 커졌습니다. 알림 로그는 이메일, SMS, 전화, 푸시 알림, 웹훅, WhatsApp·Telegram·워크스페이스 메시지이고, 실행 로그는 워크플로 실행, 온콜 정책 실행과 그 실행이 보낸 호출, 데이터 파이프라인 실행, AI 로그입니다. 이제 매일 실행되는 정리 작업이 30일보다 오래된 알림 로그와 90일보다 오래된 실행 로그를 삭제하며, 많이 쌓인 로그는 이후 며칠에 걸쳐 삭제합니다. 아직 진행 중인 워크플로 실행이나 온콜 정책 실행은 아무리 오래되어도 보관합니다. 더 오래, 또는 영구히 보관하려면 업그레이드 직후 **관리자 대시보드 > 설정 > 데이터 보존**에서 더 긴 기간이나 영구 보관을 고르십시오. OneUptime Cloud는 이전처럼 자체 기간을 유지합니다. [데이터 보존](/docs/telemetry/data-retention)을 참고하십시오.
- **인시던트, 경고, 모니터 상태 변경은 셀프 호스팅 서버의 관리자가 더 오래 보관하지 않는 한, 원인이 된 검사 전체를 90일 동안 보관하고 그 후에는 요약을 보관합니다.** 18 이전에는 각각이 응답 본문을 포함한 검사 전체를 레코드가 보관되는 동안 계속 보관했고, 웹사이트 모니터의 검사마다 PostgreSQL에서 수십 킬로바이트를 차지했습니다. 이제 매시간 실행되는 작업이 90일보다 오래된 검사를 요약(상태 코드, 응답 시간, 일치한 조건)으로 줄입니다. 대부분의 API 검사처럼 이미 작은 검사는 그대로 두며, 많이 쌓인 검사는 처음 며칠에 걸쳐 처리합니다. 그 후 **로그 보기**는 요약과 그 이유를 알려 주는 메모를 표시합니다. **원인 보기**는 이전과 같습니다. 검사 전체를 더 오래, 또는 영구히 보관하려면 업그레이드 직후 **관리자 대시보드 > 설정 > 데이터 보존**에서 더 긴 기간이나 영구 보관을 고르십시오. PostgreSQL은 줄어든 검사가 비운 공간을 다시 사용하지만 디스크에 돌려주지는 않습니다. 돌려주려면 pg_repack, 또는 실행되는 동안 각 테이블을 잠그는 `VACUUM FULL`을 `MonitorStatusTimeline`, `IncidentStateTimeline`, `AlertStateTimeline`, `Incident`, `Alert`에 실행하십시오. OneUptime Cloud는 검사 전체를 90일 동안 보관합니다. [데이터 보존](/docs/telemetry/data-retention)을 참고하십시오.
- **합성 모니터의 브라우저는 그것을 허용하는 프로브에서만 프라이빗 주소에 접근하며, 루프백, 링크 로컬, 클라우드 메타데이터 주소에는 절대 접근하지 않습니다.** 18 이전에는 합성 모니터의 브라우저가 프로브가 접근할 수 있는 주소라면 어디든 불러왔으며, 클라우드 VM의 자격 증명을 내주는 클라우드 메타데이터 엔드포인트도 그중 하나였습니다. 이제 브라우저가 불러오는 모든 것과 스크립트의 모든 HTTP 요청은 프로브를 거치며, 프로브는 여기에 API 및 Website 모니터에 적용되는 것과 같은 프라이빗 네트워크 정책을 적용합니다. 프라이빗 주소는 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`가 `true`인 곳에서만 허용되고, 루프백, 링크 로컬, 클라우드 메타데이터 주소는 어디에서도 허용되지 않습니다. 프로브가 거부한 탐색은 실패하며, 그 이유가 스크립트의 오류가 되고 실행 로그에 그 거부가 기록됩니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참조하세요.
- **무언가를 실행하는 단계가 있는 런북을 만들려면 런북의 단계를 바꾸는 권한이 필요합니다.** 런북의 JavaScript, Bash, SSH, kubectl 단계는 프로젝트의 Runner에서 실행되고, HTTP request 단계는 그 단계가 지정한 시크릿 Runbook 변수와 함께 전송되며, AI 단계는 프로젝트의 LLM 공급자에게 요청합니다. 그런 단계를 저장하는 데는 이미 `ProjectOwner`, `ProjectAdmin`, `RunbookAdmin` 또는 `EditRunbook`이 필요했으며, 이제 그런 단계가 있는 런북을 만드는 데도 이 중 하나가 필요합니다. 그 밖의 사람이 만드는 것은 거부되며, 아무것도 기록되지 않습니다. Manual 단계만 있거나 단계가 없는 런북은 이전처럼 만들어집니다. 그런 단계가 있는 런북을 만드는 API 키나 Terraform 구성에는 이제 이 권한 중 하나가 필요합니다.
- **OpenID Connect 로그인은 ID 공급자가 인증하지 않았다고 하는 이메일 주소를 거부합니다.** `email_verified`를 `false`로, 또는 true도 false도 아닌 값으로 보내는 글로벌 또는 프로젝트 OpenID Connect 공급자는 웹과 모바일 앱 모두에서 그 주소로 아무도 로그인시키지 않습니다. 누군가 공급자의 자기 계정에 다른 사람의 주소(마스터 관리자의 주소 포함)를 넣었을 수 있기 때문입니다. `true`를 보내거나 Microsoft Entra ID처럼 `email_verified`를 아예 보내지 않는 공급자는 이전처럼 로그인시킵니다. authentik 2025.10 이상은 기본 `email` 범위 매핑으로 모든 사람에게 `false`를 보내고, Keycloak도 주소를 인증하지 않은 사람에게는 그렇게 보냅니다. [ID 공급자가 인증하지 않은 이메일 주소](/docs/identity/sso#id-공급자가-인증하지-않은-이메일-주소)에 따라 바꾸세요. 비밀번호가 있는 마스터 관리자는 그동안에도 비밀번호로 로그인할 수 있습니다.
- **기본 권한으로 실행되는 워크플로는 더 이상 Runbook 변수, 모니터 시크릿, BI 도구 연결, 위협 인텔리전스 피드를 바꾸지 않습니다.** 프로젝트 구성원은 워크플로를 만들 수 있고 그 단계는 프로젝트 관리자로 동작하므로, 그런 단계로 자체 머신에서 Runbook이 실행하는 내용을 바꾸거나, 자신이 읽을 수 없는 자격 증명을 원하는 서버로 보낼 수 있었습니다. 이제 그런 단계는 거부됩니다. 단계는 오류 출력으로 진행하며, 실행 로그에는 그 변경에 필요한 권한이 표시됩니다. 이 중 하나를 교체하는 워크플로에는 기본보다 많은 권한이 필요합니다. 워크플로의 설정에서 프로젝트 소유자로, 또는 그 권한을 가진 사용자 정의 역할로 실행되게 하세요. [워크플로 단계가 할 수 있는 일](/docs/workflows/configuration#워크플로-단계가-할-수-있는-일)을 참고하세요.
- **무언가를 실행하는 런북 단계를 작성할 수 있는 사람만 코드 저장소의 명령을 설정하거나 그 Runner를 고르며, Runner의 키를 읽을 수 있는 사람만 키를 고릅니다.** 저장소의 설정, 빌드, 테스트 명령은 여러분의 Runner에서 그 권한으로 실행됩니다. 이 명령을 설정하거나 바꾸거나 제거하거나 저장소의 Runner를 고르려면 이제 저장소 자체의 권한에 더해 `ProjectOwner`, `ProjectAdmin`, `RunbookAdmin` 또는 `EditRunbook`이 필요합니다. 그 밖의 사람이 쓰는 것은 API, Terraform, 기본 권한으로 실행되는 워크플로 어디에서든 거부되며, 저장소 설정의 Runner 카드는 그 사람에게 잠깁니다. 직접 고른 키로 Runner를 만들거나 Runner의 키를 바꾸려면 `ProjectOwner`, `ProjectAdmin` 또는 `RunbookAdmin`이 필요하고, Runner를 만들 때 응답에 키가 담기는 것도 이들뿐입니다. Runner가 프로젝트를 위해 실행하는 명령(Bash 및 kubectl 단계와 저장소의 명령)은 더 이상 Runner 자체의 `ONEUPTIME_RUNNER_` 설정을 보지 못합니다. 이를 설정하는 API 키나 Terraform 구성에는 이제 이 권한 중 하나가 필요합니다. [Code](/docs/ai/ai-agent)를 참조하세요.
- **레코드에 붙여 넣은 비공개 이미지는 그 이미지를 추가한 사람과, 이미지를 보여 주는 레코드를 읽을 수 있는 사람에게만 열립니다.** 인시던트, 노트, 템플릿, 사용자 정의 필드, 모니터의 인시던트 설정에 붙여 넣은 이미지의 주소는 프로젝트의 모든 구성원에게 그 이미지를 열어 주었습니다. 18.1.0부터는 이미지를 추가한 사람과, 이미지를 보여 주는 프로젝트의 레코드를 읽을 수 있는 구성원에게, 그 역할과 라벨이 그 레코드를 읽게 해 주는 만큼만 열립니다. 역할이 모니터만 읽는 구성원은 더 이상 인시던트의 스크린샷을 주소로 열 수 없고, 그 밖의 사람은 존재하지 않는 이미지가 받는 것과 같은 응답을 받습니다. 더 이상 어떤 레코드도 보여 주지 않는 이미지(본문에서 지웠거나 그 레코드가 삭제된 이미지)는 이미지를 추가한 사람에게만 열립니다. 상태 페이지에 표시되는 이미지는 이전처럼 모든 사람에게 표시됩니다. [노트의 첨부 파일](/docs/incidents/notes-owners-and-feed#노트의-첨부-파일)을 참조하세요.
- **18.1.0 다음 릴리스부터는 업그레이드가 배포되는 동안 붙여 넣은 이미지가 하루 뒤 그 레코드를 읽을 수 있는 사람에게 열립니다.** 업그레이드가 배포되는 동안 아직 실행 중인 이전 릴리스의 서버(Kubernetes에서는 각각이 교체될 때까지 이전 Pod가 계속 응답합니다)는 자신이 저장하는 이미지를 어떤 레코드가 보여 주는지 기록하지 않습니다. 그래서 그 서버가 새로 붙여 넣은 이미지와 함께 저장한 레코드는 그 이미지를 붙여 넣은 사람에게만 보여 주며, 18.1.0에서는 누군가 그 레코드를 다시 저장할 때까지 그렇습니다. 18.1.0 다음 릴리스부터는 Workers가 처음 시작된 지 하루 뒤에 18.1.0 조금 전부터 저장된 모든 레코드를 레코드 종류마다 한 번씩 다시 읽고, 각 레코드가 보여 주는 이미지를 기록합니다. 그때부터 그 이미지는 그 레코드를 읽을 수 있는 사람에게 열리며, 18.1.0으로의 이전 업그레이드가 배포되는 동안 이전 릴리스의 서버가 저장한 것도 포함됩니다. 따로 할 일은 없지만, 이전 릴리스의 서버는 그 하루 안에 모두 교체하세요. Workers가 그 종류를 읽은 뒤에 그런 서버가 저장한 레코드는 새로 붙여 넣은 이미지를 붙여 넣은 사람에게만 보여 주며, 다시 저장될 때까지 그렇습니다.
:::

## OneUptime 16 → 17 업그레이드

OneUptime 17에서는 Terraform과 OpenTofu가 한 번의 apply로 목록에 번호를 매길 수 있습니다. `order`로 번호가 매겨지는 목록은 다섯 가지입니다. 상태 페이지의 그룹과 리소스, 온콜 정책의 에스컬레이션 규칙, 온콜 스케줄의 레이어, 그리고 레이어에 속한 사람입니다. 이전에는 행의 `order`를 쓰면 그 행이 이동하고, 그 행이 지나간 행들은 옆으로 비켜났습니다. Terraform과 OpenTofu는 행마다 한 번씩, 정해진 순서 없이 써서 목록에 번호를 매기므로 apply가 수렴하지 않았고, 다음 계획에는 새로운 차이가 나타났으며 그중에는 같은 번호의 두 행도 있었습니다. 이제 `order`를 쓰면 그 행만 배치되고, 행을 옮기는 것은 별도의 요청입니다. 16에서 업그레이드하십시오. 아직 15라면 먼저 15 → 16을 하십시오.

Terraform과 OpenTofu는 바꿀 것이 없습니다. 프로바이더는 바뀐 속성만 보내므로, 이미 출시된 프로바이더 버전도 서버를 업그레이드하면 수렴합니다. 다음 apply는 모든 행을 구성된 번호에 두고, 그 뒤의 계획은 비어 있습니다. 대시보드에서 행을 옮기는 것은 이전과 같이 작동합니다.

### 17에서 해야 할 일

1. **API 스크립트가 행의 `order`를 써서 행을 옮긴다면, 대신 이동 요청을 보내게 하십시오.** 행의 `order`에 대한 `PUT`은 이제 그 행만 배치하며, 그 행이 지나가는 행들은 더 이상 옆으로 비켜나지 않습니다. 행을 옮기려면 `POST /api/<resource>/<id>/move`를 `{ "placeOfId": "<id>" }`와 함께 보내십시오. 행은 지정한 행의 자리를 차지하고, 그 사이의 행들은 옮긴 행이 있던 쪽으로 한 자리씩 이동하며, 목록은 새 순서대로 1..n 번호가 다시 매겨집니다.
2. **API 스크립트가 목록 중간에 행을 추가한다면, 행을 만든 다음 옮기게 하십시오.** 다른 행이 가진 번호로 만든 행은 이제 그 번호를 그 행과 함께 쓰며, 그 자리부터의 행들을 아래로 밀어내지 않습니다. `order` 없이 행을 만들면 마지막 행 뒤에 들어가므로, 그다음 그 행이 앞에 와야 할 행의 자리로 옮기십시오.

### 17의 다른 변경 사항

이 변경 사항들은 업그레이드 후 OneUptime의 동작을 바꿉니다. API, Terraform 또는 OpenTofu로 이 목록에 번호를 매기거나 반복 템플릿으로 유지 관리를 예약한다면 읽으십시오.

:::details 17의 다른 변경 사항 읽기
- **번호가 같은 행은 ID 순서로 읽히며, 번호 사이의 빈자리는 아무것도 바꾸지 않습니다.** 목록의 두 행은 apply가 진행되는 동안, 또는 구성이 같은 번호를 주면 계속해서 번호를 함께 쓸 수 있으며, 삭제된 행은 이제 뒤의 행들이 올라오는 대신 빈자리를 남깁니다. 번호가 같은 그룹과 리소스는 ID 순서로 표시되고, 레이어도 같은 방식으로 순위가 정해지며, 레이어의 사람들도 같은 방식으로 교대합니다. 온콜 정책은 번호가 같은 두 단계를 ID 순서대로 차례로 호출합니다. 17 이전에는 두 번째 단계가 호출되지 않았습니다. 정책의 다음 단계는 현재 단계 다음의 첫 단계이며, 번호가 하나 더 큰 단계가 아닙니다.
- **반복 유지 관리 템플릿은 시계가 바뀌어도 이벤트의 시각을 유지하고, 매월 템플릿은 그 달의 날짜를 유지합니다.** 템플릿의 다음 이벤트는 이전 이벤트에 고정된 밀리초를 더한 것이었습니다. 하루는 24시간, 한 달은 30.4375일이었습니다. 그래서 시계를 바꾸는 시간대에서는 매일 02:00의 유지 관리가 겨울 내내 01:00에 실행되었고, 매월 1일의 유지 관리는 1월 31일, 이어서 3월 2일로 밀려났습니다. 이제 템플릿에는 시간대(**반복** 단계의 **시간대**)가 있으며, 각 이벤트는 첫 번째 이벤트를 그 시간대의 달력에서 일, 주, 월 또는 년 단위로 옮긴 것입니다. 새 템플릿은 만든 사람의 시간대로 시작합니다. 이미 있는 모든 템플릿에는 **UTC** 가 설정됩니다. 지금까지 이벤트를 계산하던 시간대이므로, 앞으로의 매시, 매일, 매주 이벤트는 하나도 이동하지 않습니다. 매월 또는 매년 템플릿은 다음 이벤트부터 첫 번째 이벤트의 날짜와 시각으로 돌아갑니다. 이미 만들어진 이벤트는 시각이 그대로입니다. 일광 절약 시간으로 바뀌는 시계를 기준으로 시각을 정한 반복 템플릿은 각각 열어 그 시간대를 고르고 다음 이벤트를 확인하세요. 그 뒤로는 이벤트가 그곳에서 첫 번째 이벤트의 시각을 유지합니다. API와 Terraform은 `timezone`으로 IANA 시간대 이름을 받습니다. 시간대 없이 만든 템플릿은 만든 사람의 프로필 시간대를, API 키로 만들면 UTC를 받으며, 시간대가 아닌 이름은 거부됩니다. [반복 이벤트](/docs/scheduled-maintenance/templates#반복-이벤트)를 참조하세요.
- **네트워크 사이트에 소유자가 생기고, `Owned` 범위가 이를 좁힙니다.** 사이트의 사람과 팀은 사이트가 비정상일 때 발생하는 경고를 소유하며, `Owned` 범위의 권한(`ProjectMember` 등)은 이전에는 모든 사이트를 변경했지만 이제는 그 사람이나 팀이 소유한 사이트만 변경하고 삭제합니다. 사이트는 여전히 모두 읽히므로 어떤 사이트든 디바이스에 고를 수 있습니다. 사이트를 관리하는 사람을 그 소유자로 지정하세요. 사이트의 **소유자** 페이지나 **사이트** 목록의 **일괄 작업**에 있는 **소유자 추가**로 지정할 수 있습니다. [네트워크 사이트](/docs/monitor/network-sites)를 참고하세요.
:::

## OneUptime 15 → 16 업그레이드

OneUptime 16은 저장하는 비밀 중 더 많은 것을 데이터베이스 덤프나 백업을 읽는 사람에게 쓸모없게 만들고, 비공개 인시던트나 경고에 관한 OneUptime AI의 코드 작업은 그 레코드를 읽을 수 있는 사람에게만 보이게 합니다. 프로브, 에이전트, 수집기, 디바이스, 웹훅, ID 공급자가 OneUptime에 제시하는 키와 토큰은 암호화되고, SCIM Bearer 토큰은 해시로 저장되며 만들 때만 표시됩니다. 웹훅 주소와 SNMP 자격 증명도 암호화되며, 웹훅 로그에는 주소의 호스트만 남습니다. 15에서 업그레이드하십시오. 아직 14라면 먼저 14 → 15를 하십시오.

업그레이드는 기존 키를 그대로 두므로, 업그레이드가 배포되는 동안 아직 실행 중인 15의 서버는 이를 계속 확인하고, 하루 뒤 Workers가 이를 그 자리에서 암호화하거나 해시합니다. 16.0.0으로의 업그레이드는 기존 웹훅 주소와 SNMP 자격 증명을 실행 중에 암호화합니다. 16.0.0 다음 릴리스부터는 업그레이드가 이것들도 작성된 그대로 두고, Workers가 하루 뒤에 암호화합니다. 이를 사용하는 프로브, 에이전트, 디바이스, 스크립트, 웹훅, ID 공급자는 다시 설정할 필요 없이 계속 작동합니다.

### 16에서 해야 할 일

1. **Terraform 또는 OpenTofu로 OneUptime을 관리한다면 서버와 함께 프로바이더도 업그레이드하십시오** (`terraform init -upgrade`: 프로바이더의 버전은 OneUptime의 버전을 따릅니다). 15의 프로바이더는 16이 더 이상 반환하지 않는 SCIM 연결의 Bearer 토큰을 요청하므로, `terraform plan`이 모든 `oneuptime_status_page_scim`에서 실패합니다.
2. **16이 더 이상 반환하지 않는 자격 증명을 API 스크립트의 읽기에서 빼십시오.** `select`에 SCIM 연결의 `bearerToken`을 지정한 읽기는 거부됩니다. SCIM Bearer 토큰은 그 연결을 만드는 요청에서만 표시됩니다. 알림 규칙이 그 웹훅의 `webhookUrl`을 `userWebhook`을 통해 읽는 것도 거부되며, 뷰어 또는 설정 뷰어만 가진 키로 네트워크 디바이스의 기존 `snmpV3Auth`를 읽는 것도 마찬가지입니다.
3. **서버와 함께 Runner도 업데이트하십시오.** 16 이전의 Runner는 비공개 인시던트나 경고에 관한 수정 풀 리퀘스트를 받지 못합니다.
4. **15의 서버는 모두 곧 교체하고, 롤백은 하루 안에만 하십시오.** 업그레이드 중에 아직 실행 중인 15의 서버는 16에서 만들거나 재설정한 키를 거부하고, 암호화된 웹훅 주소나 SNMP 자격 증명을 잘못된 값으로 읽기 때문에, 교체될 때까지 이를 사용하는 전송과 폴링은 실패합니다. 업그레이드 하루 뒤 Workers가 이전에 저장된 키를 암호화하거나 해시합니다. 그 후에 롤백하면 15는 그 키를 읽을 수 없으므로, 각 키를 재설정하고 새 키를 이전 키를 사용하던 곳에 전달하십시오. 16.0.0으로의 업그레이드는 모든 웹훅 주소와 SNMP 자격 증명을 실행 중에 암호화합니다. 거기서 롤백하면 언제든 15는 이를 읽을 수 없으므로, 다시 입력하거나 업그레이드 전에 만든 백업을 복원하십시오. 16.0.0 다음 릴리스부터는 업그레이드가 이를 작성된 그대로 두고, Workers가 키와 마찬가지로 하루 뒤에 암호화합니다. [16의 다른 변경 사항](#16의-다른-변경-사항)을 참조하십시오.

### 16의 다른 변경 사항

이 변경 사항들은 업그레이드 후 OneUptime의 동작을 바꿉니다. SCIM, 웹훅, SNMP를 쓰거나 비공개 인시던트와 경고에 관한 OneUptime AI의 코드 작업을 쓴다면 읽으십시오.

:::details 16의 다른 변경 사항 읽기
- **OneUptime에 제시되는 키는 암호화되고, SCIM Bearer 토큰은 해시로 저장되며 만들 때만 표시됩니다.** 프로브, Runner, AI 에이전트의 키, 텔레메트리 수집 키, IoT 디바이스의 비밀, 모니터의 비밀 키, 워크플로와 런북의 웹훅 키, 워크플로의 이메일 키, 상태 페이지의 임베드 토큰, 데이터 제품의 배지 토큰, 구독자의 구독 취소 토큰은 작성된 그대로 저장되어 있었기 때문에 데이터베이스 덤프나 백업에 모두 들어 있었습니다. 이제 각각 암호화되어 저장되며, 이를 표시하는 페이지에는 이전처럼 표시됩니다. SCIM Bearer 토큰은 해시로 저장됩니다. 연결을 추가하거나 **Bearer 토큰 재설정**을 할 때 한 번만 표시되므로 그때 복사하십시오. API는 생성 응답에서만 이를 반환하며, `select`에 `bearerToken`을 지정한 읽기는 거부합니다. 키를 사용하는 것은 다시 설정할 필요가 없습니다. 프로브, 에이전트, 수집기, 디바이스, 스크립트, 웹훅, 배지, ID 공급자는 가지고 있는 키로 계속 작동합니다. 업그레이드는 각 키를 그대로 두고 키를 찾는 데 쓰는 해시를 추가하므로, 업그레이드 중에 아직 실행 중인 이전 릴리스의 서버도 계속 키를 확인합니다. 하루 뒤 Workers가 이전에 저장된 키를 그 자리에서 암호화하거나 해시합니다. 그날 만들거나 재설정한 키는 즉시 보호된 상태로 저장되며, 이전 릴리스의 서버는 교체될 때까지 그 키를 거부합니다. 그날 이후에 롤백하면 이전 릴리스는 보호된 키를 읽을 수 없습니다. 각 키를 재설정하고, 새 키를 이전 키를 사용하던 곳에 전달하십시오.
- **비공개 인시던트나 경고에 관한 OneUptime AI의 코드 작업도 그 소유자를 따릅니다.** 비공개 인시던트나 경고의 조사나 그 수정 중 하나에서 시작된 Code 작업, 그 답장, 그 풀 리퀘스트는 저장소의 작업을 읽을 수 있는 모든 사람에게 표시되었습니다. 이제는 Code의 목록, 필터, 검색, 개수에서도 레코드를 읽을 수 있는 사람만 읽으며, 레코드가 삭제되면 프로젝트 소유자와 프로젝트 관리자만 읽습니다. 비공개 레코드에서 풀 리퀘스트를 여는 것(**수정 풀 리퀘스트 열기**, **코드에 풀 리퀘스트 열기**, 또는 포스트모템의 조치 항목을 위한 것)에는 이제 그 수정을 승인하는 것과 같은 권한이 레코드를 소유한 팀을 통해 필요하며, 레코드의 페이지에서는 그 버튼들이 잠기고 이유가 표시됩니다. 비공개 레코드에 관한 수정 풀 리퀘스트는 저장소에 접근할 수 있는 모든 사람이 읽으므로 더 이상 레코드의 제목이나 조사의 분석을 인용하지 않으며, 이 릴리스 이전의 Runner는 그런 수정을 받지 않습니다. Runner를 업데이트하세요. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참고하세요.
- **비공개 인시던트나 경고를 담은 코드 작업도 그 소유자를 따릅니다.** 비공개 인시던트나 경고를 컨텍스트로 요청한 Code 작업, 답장이 하나를 추가한 작업, 포스트모템 조치 항목의 작업, 그리고 OneUptime AI가 비공개 레코드의 AI 대화나 그에 대해 질문한 AI에게 질문에서 연 풀 리퀘스트는 저장소의 작업과 풀 리퀘스트를 읽을 수 있는 모든 사람이 읽었습니다. 이제는 그것이 담은 모든 레코드를 읽을 수 있는 사람만 읽습니다. 업그레이드는 기존 작업과 풀 리퀘스트를 저장된 내용으로 연결하지만, AI에게 질문에서 연 풀 리퀘스트는 예외이며 이전처럼 읽힙니다. 비공개 인시던트의 조치 항목에 대한 요청은 이제 인시던트를 번호로만 부릅니다. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참고하세요.
- **프로덕션 리뷰, 채팅의 풀 리퀘스트, 수정 표시도 비공개 레코드를 따릅니다.** 리뷰의 인시던트가 비공개가 되기 전에 저장된 프로덕션 리뷰는 이제 그 인시던트를 읽을 수 있는 사람에게만 보여 줍니다. OneUptime AI가 채팅에서 여는 풀 리퀘스트에는 채팅이 하나씩 열었거나 목록에서 인용한 비공개 인시던트와 경고도 담깁니다. 예외의 수정, 조사의 수정 풀 리퀘스트, 트레이스의 성능 수정, 수정의 코드 풀 리퀘스트, AI 인사이트나 프로파일의 함수에 대해 진행 중인 수정은 이제 열 수 없는 비공개 레코드를 담은 작업에 대해 진행 상황을 보여 주는 대신 작업이 숨겨졌다고 알려 줍니다. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참고하세요.
- **웹훅 주소와 SNMP 자격 증명은 암호화되어 저장되고, 로그는 웹훅 주소를 호스트로만 남깁니다.** Slack, Microsoft Teams, Discord 웹훅은 주소에 시크릿을 담고 있고, SNMP 커뮤니티 문자열이나 v3 키는 해당 디바이스를 열 수 있으므로, 데이터베이스 덤프나 백업에는 이것들이 바로 쓸 수 있는 상태로 들어 있었습니다. 이제 상태 페이지 구독자의 Slack, Microsoft Teams, 웹훅 구독 주소, 웹훅 알림 방법, OpenStack 프로젝트 공지, 사용자 지정 알림 채널의 주소, 채널의 서명 시크릿, 그리고 네트워크 디바이스와 검색 스캔의 SNMP 자격 증명이 암호화되어 저장됩니다. 16.0.0으로의 업그레이드는 기존 값을 실행 중에 암호화하고, 그다음 릴리스는 다음 안내대로 업그레이드 하루 뒤에 암호화합니다. 모든 알림, 폴링, 스캔, 가져오기는 작성된 그대로의 값을 계속 사용합니다. 프로젝트의 웹훅 로그는 주소의 스킴과 호스트만 남기며(`https://hooks.slack.com/•••`), 업그레이드 이전의 로그도 마찬가지입니다. 온콜 로그는 알림을 보낸 웹훅을 주소 대신 이름으로 나타냅니다. 16.0.0으로 업그레이드할 때는 업그레이드 중에 아직 실행 중인 이전 릴리스의 서버가 암호화된 주소나 자격 증명을 잘못된 값으로 읽기 때문에, 교체될 때까지 그 서버의 전송과 폴링은 실패하며, 그 사이에 그 서버가 저장한 값은 다시 저장되거나 16.0.0 다음 릴리스가 암호화할 때까지 작성된 그대로 저장됩니다.
- **16.0.0 다음 릴리스부터는 웹훅 주소와 SNMP 자격 증명이 업그레이드 하루 뒤에 암호화되므로, 업그레이드가 배포되는 동안 15의 서버는 이를 계속 사용합니다.** 15에서 그런 릴리스로 업그레이드하면 업그레이드는 기존 값을 작성된 그대로 남겨 둡니다. 업그레이드가 배포되는 동안 아직 실행 중인 15의 서버(Kubernetes에서는 마이그레이션이 실행되는 동안 이전 Pod가 계속 응답합니다)는 이를 사용해 알림과 웹훅을 계속 보내고 디바이스를 계속 폴링합니다. 하루 뒤 Workers가 각 값을 그 자리에서 암호화하며, 그 서버가 그 사이에 저장한 값도 포함됩니다. 그 서버가 로그에 남긴 웹훅 주소는 호스트만 남깁니다. 그 하루 동안 저장된 주소나 자격 증명은 즉시 암호화되어 저장되며, 15의 서버는 교체될 때까지 이를 사용할 수 없습니다. 그 하루 안에 롤백하면 15는 업그레이드 전에 저장된 모든 주소와 자격 증명을 읽습니다. 그 뒤에 롤백하면 읽을 수 없으므로, 업그레이드 전에 만든 백업을 복원하거나 각 값을 다시 입력하세요. 16.0.0으로 업그레이드한 설치에서는 16.0.0이 실행 중에 이를 암호화했으므로, 다음 릴리스는 암호화된 값을 그대로 두고, 16.0.0이 배포되는 동안 15의 서버가 작성된 그대로 저장한 값을 Workers가 암호화합니다. Workers는 15로의 업그레이드가 배포되는 동안 14의 서버가 작성된 그대로 저장한 자격 증명과 인증서 키도 암호화합니다. SNMP v3 자격 증명이 오래된 `snmpV3Auth` 객체에만 있던 네트워크 디바이스는 ping만 받는 대신 다시 SNMP로 워크됩니다. 16.0.0 다음 릴리스로의 업그레이드가 이를 디바이스의 v3 필드로 옮기고, 디바이스 설정에 표시됩니다. 프로젝트의 Twilio 인증 토큰은 다시 최대 500자까지 쓸 수 있습니다. 약 350자보다 긴 토큰은 거부되었습니다.
- **API나 Terraform으로 만든 새 온콜 정책 알림 규칙은 “주요 업데이트만”으로 시작합니다.** 온콜 정책의 Slack, Microsoft Teams, Mattermost 규칙은 규칙 페이지에서 만들었을 때만 현재 온콜 담당자와 담당자가 없는 때로 시작했고, API나 Terraform으로 `updatesToPost` 없이 만든 규칙은 모든 업데이트를 게시했습니다. 이제 그런 규칙도 `["OnCallNow", "NobodyOnCall"]` 으로 시작하며, `updatesToPost` 를 빼고 수정하면 규칙이 게시하는 업데이트가 유지되므로, 이를 한 번도 설정하지 않는 Terraform 구성이 다음 변경 때 규칙을 모든 업데이트로 바꾸지 않습니다. 기존 규칙은 바뀌지 않습니다. 새 규칙이 모든 업데이트를 게시하게 하려면 `"updatesToPost": null` 을 보내세요. [온콜 메시지](/docs/workspace-connections/slack#온콜-메시지)를 참조하세요.
- **수신 요청 모니터의 백그라운드 검사는 이제 들어온 그대로의 요청만 읽습니다.** 14.0.106부터 수신 요청 모니터는 최신 요청을 두 가지로 보관합니다. 하나는 들어온 그대로이며, 30초마다 실행되는 검사가 이를 다시 평가합니다. 다른 하나는 개요, API, 그리고 다른 모든 읽는 쪽이 받는 사본으로, 비밀과 개인 데이터가 마스킹되어 있습니다. 검사는 지금까지 둘 다 읽었습니다. 업그레이드 중에도 14.0.106보다 오래된 서버가 들어온 그대로 한 번만 보관한 요청을 평가하고 마스킹하기 위해서였습니다. 이제는 들어온 그대로의 요청만, 두 개 대신 하나를 읽고, 이전과 같이 평가합니다. 15에서 업그레이드할 때는 아무것도 할 필요가 없습니다. 14.0.106 이후의 모든 릴리스는 각 요청을 두 가지 형태로 모두 보관합니다.
:::

## OneUptime 14 → 15 업그레이드

OneUptime 15는 저장하는 비밀을 데이터베이스 덤프나 백업을 읽는 사람에게 쓸모없게 만들고, 비공개 인시던트, 경고, 에피소드는 그 소유자만 다룰 수 있게 합니다. 마스터 API 키와 프로젝트의 API 키는 해시로 저장되어 만들 때만 표시되고, 프로젝트가 메일, 채팅 앱, 웹훅, 사용자 정의 도메인을 위해 저장하는 자격 증명은 암호화되어 더 이상 다시 읽을 수 없습니다. 비공개 레코드에 관한 호출, 런북, 수정은 그 소유자에게서 권한을 얻으며, 워크플로는 더 이상 비공개 레코드에 대해 동작하지 않습니다. 14에서 업그레이드하십시오. 아직 13이라면 먼저 13 → 14를 하십시오.

업그레이드가 기존 키를 해시하고 기존 자격 증명을 암호화하므로, 이를 사용하는 스크립트, 연동, 채팅 앱은 변경 없이 계속 작동합니다.

### 15에서 해야 할 일

1. **관리자 대시보드에서 마스터 API 키를 확인한다면 업그레이드하기 전에 복사하십시오.** 15부터는 그 페이지에 키가 표시되지 않으며, 새 키를 만들면 이전 키는 작동을 멈춥니다. 시크릿 관리자에 보관하는 키라면 할 일이 없습니다.
2. **Terraform 또는 OpenTofu로 OneUptime을 관리한다면 서버와 함께 프로바이더도 업그레이드하십시오** (`terraform init -upgrade`: 프로바이더의 버전은 OneUptime의 버전을 따릅니다). 14의 프로바이더는 15가 더 이상 반환하지 않는 자격 증명을 요청하므로, `terraform plan`이 모든 `oneuptime_smtp_config`와 상태 페이지, 대시보드, 양식 도메인에서 실패하고, 프로바이더는 자신이 만든 API 키의 `api_key`를 다음 refresh에서 잃습니다.
3. **15가 더 이상 반환하지 않는 자격 증명을 API 스크립트의 읽기에서 빼십시오.** `select`에 프로젝트 SMTP 구성의 `password`, `clientSecret`, `amazonSesSecretAccessKey`, `sendgridApiKey`, `mailgunApiKey`, `postmarkServerToken`, `resendApiKey` 또는 사용자 정의 도메인의 `customCertificateKey`를 지정한 읽기는 거부됩니다. API 키는 그 키를 만들거나 재설정하는 요청에서만 표시됩니다.
4. **서버가 프록시를 거쳐 인터넷에 연결한다면 프록시가 ID 공급자, 캘린더, MCP 서버, 백업 스토리지에 연결할 수 있게 하십시오.** OIDC 싱글 사인온, 외부 캘린더, MCP 서버, 백업은 이제 서버가 HTTP로 하는 다른 연결처럼 `HTTPS_PROXY`, `HTTP_PROXY` 또는 `ALL_PROXY`에 설정된 프록시를 사용합니다. 자체 네트워크에 있는 Keycloak, Exchange 서버, MinIO처럼 프록시가 연결할 수 없는 호스트는 `NO_PROXY`에 나열하십시오. [기타 아웃바운드 연결](/docs/self-hosted/private-network-access#기타-아웃바운드-연결)을 참조하십시오.
5. **발신자가 일반 텍스트를 보내는 수신 요청 모니터의 기준을 확인하십시오.** 15는 JSON이 아닌 `text/plain` 본문을 텍스트 그대로 읽지만, 14는 이를 `{}`로 읽었습니다. 따라서 기본 기준에서는 텍스트에 `error`가 들어 있으면 그런 모니터가 오프라인이 되고 인시던트를 엽니다. `backup failed: error 42`뿐 아니라 `0 errors`도 마찬가지입니다. 이제 워크플로의 요청 본문도 그 텍스트입니다. [요청 본문 보내기](/docs/monitor/incoming-request-monitor#요청-본문-보내기)를 참조하십시오.
6. **비공개 인시던트, 경고, 에피소드를 소유한 팀에 구성원이 호출하고 런북을 실행할 때 쓰는 권한을 주고, 워크플로가 비공개 레코드로 하던 일을 다른 곳으로 옮기십시오.** 비공개 레코드에 관한 호출, 그 레코드에서 런북을 실행하는 일, OneUptime AI가 그 레코드에 제안한 수정에 대한 조치는 이제 그 레코드를 소유한 팀과 소유자로 지정된 사람에게서 권한을 얻으며, 워크플로 단계는 더 이상 비공개 레코드를 보거나 변경하지 않습니다. [15의 다른 변경 사항](#15의-다른-변경-사항)을 참조하십시오.
7. **14의 서버는 모두 곧 교체하십시오.** 15로의 업그레이드는 프로젝트가 메일, 채팅 앱, 웹훅용으로 저장한 자격 증명과 사용자 지정 도메인의 인증서 키를 그 자리에서 암호화합니다(14.1 이전의 14 릴리스에서 올라온다면 서버 자체의 메일, SMS, 통화 자격 증명도, 14.0.56 이전 릴리스에서 올라온다면 프로젝트의 Twilio 인증 토큰도 암호화합니다). 그동안 아직 실행 중인 14의 서버는 이를 잘못된 값으로 읽기 때문에, 교체될 때까지 그 서버가 보내는 메일, SMS, 통화, 채팅 메시지, 웹훅은 실패하고, 그 서버가 제공하는 사용자 지정 도메인은 HTTPS에 실패할 수 있습니다. Kubernetes에서는 새 Pod가 준비될 때까지 이전 Pod가 응답하며, `migrate.hook: true`이면 모든 마이그레이션 동안에도 응답합니다. 14로 롤백하면 서버는 이를 읽을 수 없습니다. 업그레이드 전에 만든 백업을 복원하거나 다시 입력하십시오.

### 15의 다른 변경 사항

이 변경 사항들은 업그레이드 후 OneUptime의 동작을 바꿉니다. 마스터 API 키, 프로젝트 API 키, Terraform을 쓰거나 비공개 인시던트, 경고, 에피소드를 쓴다면 읽으십시오.

:::details 15의 다른 변경 사항 읽기
- **마스터 API 키는 해시로 저장되며, 만들 때만 표시됩니다.** 이 키는 모든 프로젝트에 root 권한으로 접근하며, 작성된 그대로 저장되었기 때문에 데이터베이스 덤프나 백업에 작동하는 키가 들어 있었습니다. 이제는 해시만 저장되며, 업그레이드가 가지고 있는 키를 해시합니다. 이 키를 사용하는 스크립트와 연동은 변경 없이 계속 작동합니다. **관리자 대시보드 > 설정 > API 키**에는 더 이상 키가 표시되지 않습니다. 키가 설정되어 있는지만 표시되며, **키 만들기** 또는 **키 재설정**이 새 키를 한 번 보여 주므로 그때 복사하십시오. 키를 시크릿 관리자에 보관하지 않고 그 페이지에서 확인하고 있다면 업그레이드 전에 복사하십시오. 그 후에는 **키 재설정**으로 새 키를 만들 수 있으며, 이전 키는 작동하지 않습니다. 새 키는 즉시 작동하며, **활성화됨**으로 끌 수 있습니다. API는 더 이상 `masterApiKey`를 반환하지 않으며, API를 통해 기록되는 키를 거부합니다. 이전 릴리스로 되돌리면 페이지에 키의 해시가 표시되는데, 이는 키가 아닙니다. 그곳에서 새 키를 생성하십시오.
- **프로젝트의 API 키는 해시로 저장되며, 각 키는 만들 때만 표시됩니다.** 키가 작성된 그대로 저장되었기 때문에 데이터베이스 덤프나 백업에 모든 프로젝트의 작동하는 키가 들어 있었습니다. 이제는 해시만 저장되며, 업그레이드가 가지고 있는 키를 해시합니다. 이 키로 로그인하는 스크립트, 연동, Terraform 구성은 변경 없이 계속 작동합니다. **프로젝트 설정 → 고급 → API 키**는 새 키를 만들거나 재설정할 때 한 번 보여 주므로 그때 복사하십시오. 키 대신 각 키가 어떻게 끝나는지 표시합니다. API는 더 이상 키를 다시 읽어 주지 않습니다. 만들기 응답이 키를 한 번 반환하며, `POST /api-key/:id/reset-key`가 새 키를 만듭니다. Terraform 또는 OpenTofu로 API 키를 관리한다면 서버와 함께 프로바이더도 업그레이드하십시오. 새 프로바이더는 만들기 응답의 `api_key`를 state에 유지하지만, 이전 프로바이더는 다음 refresh에서 이를 지웁니다. 가져온 키에는 `oneuptime_api_key` 데이터 소스처럼 키 값이 없습니다. 업그레이드 중에 아직 실행 중인 이전 릴리스의 서버는 키가 해시되면 교체될 때까지 그 키를 거부합니다. 이전 릴리스로 되돌리면 각 키가 새 키로 바뀌며, 키 페이지에 표시됩니다. 이전 키를 사용하던 곳에 새 키를 주십시오.
- **비공개 레코드에 관해 하는 일도 그 소유자를 따르며, 워크플로는 비공개 레코드에 대해 동작하지 않습니다.** 비공개 인시던트, 경고, 에피소드에 관해 호출하기(**온콜 정책 실행**, **지금 호출**, 그리고 Slack, Microsoft Teams, Mattermost 또는 OneUptime AI에서의 호출), 그에 연결된 런북을 시작하거나 그 실행을 진행하기, 그리고 OneUptime AI가 제안한 수정을 승인하거나, 시험 실행하거나, 거절하기는 이제 레코드 변경과 마찬가지로 그 레코드를 소유한 팀, 소유자로 지정된 사람, 또는 프로젝트 소유자와 프로젝트 관리자에게서 권한을 얻습니다. 그 밖의 사람은 이유와 함께 거부되며, 레코드 페이지에서는 그 버튼들이 이유를 알리며 잠깁니다. 레코드의 온콜 정책 실행, 런북 실행, 수정, 그리고 그에 관한 이메일, SMS, 전화, 푸시 알림, WhatsApp, Telegram, Slack, Microsoft Teams 메시지, 웹훅, AI 요청의 로그는 이제 그 레코드를 읽을 수 있는 사람만 읽습니다. 워크플로 단계는 더 이상 비공개 레코드나 그에 속한 것을 보거나 변경하지 않으며, 워크플로는 더 이상 그런 레코드에서 시작되지 않습니다. 비공개 레코드를 소유한 팀에 구성원이 사용할 호출 및 런북 권한을 주고, 워크플로가 비공개 레코드로 하던 일은 사람이 하거나 레코드 자체의 온콜 규칙과 알림 규칙으로 옮기세요. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참고하세요.
- **런북 실행과 수정은 그 인시던트나 경고와 함께 삭제되며, 다른 레코드는 비공개 레코드를 읽을 수 있는 사람에게만 그것을 보여 줍니다.** 이제 인시던트나 경고를 삭제하면 어떤 방법으로 삭제하든, 이미 삭제되던 노트, 온콜 정책 실행, 로그와 함께 그 런북 실행과 OneUptime AI가 제안한 수정도 삭제됩니다. 업그레이드는 이미 인시던트나 경고보다 오래 남아 있던 런북 실행과 수정을 삭제합니다. 인시던트도 경고도 가리키지 않는 수정, 그 수정이 시작한 실행, 그리고 런북 규칙이나 자동 수정이 시작했으며 인시던트, 경고, 유지 관리 이벤트 중 어느 것도 가리키지 않는 실행입니다. 비공개 인시던트, 경고 또는 에피소드를 가리키지만 그 일부는 아닌 레코드(Data Security 문제, 보안 케이스, 양식 제출, 세션 리플레이 등)는 이제 그 제목과 다른 필드를 그것을 읽을 수 있는 사람에게만 보여 줍니다. 비공개 레코드에 관한 런북 실행이나 수정을 위해 Runner가 실행한 명령과 그 출력은 이제 그 레코드를 읽을 수 있는 사람만 읽으며, 삭제된 수정의 명령은 프로젝트 소유자 및 프로젝트 관리자만 읽습니다. OneUptime AI가 채팅을 위해 실행한 명령은 이제 질문한 사람만 읽고, 비공개 레코드에 관한 조사의 명령은 그 레코드를 읽을 수 있는 사람만 읽습니다. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참고하세요.
:::

## OneUptime 13 → 14 업그레이드

OneUptime 14는 애플리케이션을 두 에디션으로 나누며, 어떤 에디션을 실행할지는 가져오는 이미지가 정합니다. **Community Edition** (Apache-2.0, 태그 `release` 와 `<version>`)에는 SAML SSO, OpenID Connect, 전역 SSO, "Require SSO to sign in"이 포함됩니다. 저장소의 `ee/` 디렉터리가 들어 있지 않으므로 SCIM 프로비저닝, 팀 규정 준수 설정, 감사 로그, 관리자 대시보드의 **상태** 대시보드, 관리자 대시보드의 **쿼리 콘솔** 은 이 이미지에 전혀 없습니다. **Enterprise Edition** (태그 `enterprise-release` 와 `enterprise-<version>`)에는 이것들이 들어 있으며, 실행 중에 Enterprise 라이선스를 확인합니다. OneUptime 13은 이런 확인을 한 적이 없습니다. 싱글 사인온은 이 라이선스에 의존하지 않습니다.

위의 [Community Edition과 Enterprise Edition 이미지](#community-edition과-enterprise-edition-이미지) 가 이 변경의 참조 문서입니다. 에디션마다 무엇이 들어 있는지, 배포 유형마다 무엇을 설정해야 하는지, 라이선스가 무엇을 하는지 설명합니다. 이 섹션은 업그레이드 자체입니다. 13에서 업그레이드하십시오. 아직 12라면 먼저 12 → 13을 하십시오.

어느 에디션에서도 삭제되는 것은 없습니다. 싱글 사인온은 두 에디션에서 똑같이 동작하며, SSO와 OIDC 설정과 "Require SSO to sign in" 설정은 그대로 유지됩니다. SCIM 설정과 지금까지 기록된 감사 로그는 데이터베이스에 남습니다. Community Edition은 이것들을 제공하지 않을 뿐이며, 어느 방향으로 에디션을 바꾸든 마이그레이션이 필요 없습니다.

### 해야 할 일

1. **이 설치에서 실행할 에디션을 정하십시오.** SCIM 프로비저닝, 팀 규정 준수 설정, 감사 로그를 쓰거나 관리자 대시보드의 **상태** 대시보드가 필요하다면 Enterprise Edition입니다. 그 밖의 경우에는 정할 것이 없습니다. Community Edition이 지금 쓰고 있는 것이며, SAML SSO와 OpenID Connect를 포함합니다.
2. **Helm에서는 값 파일에 에디션을 설정하십시오:** `image.type: enterprise-edition` (기본값은 `community-edition`). `image.tag` 는 건드리지 마십시오. 차트가 알아서 `enterprise-` 접두사를 붙이므로 `image.tag: release` 는 `oneuptime/app:enterprise-release` 를 가져옵니다. 이 값은 새로운 것이 아닙니다. 이미 `enterprise-edition` 을 쓰고 있다면 바꿀 것이 없습니다. 이미 가져오는 태그에 이제 `ee/` 가 들어 있습니다.
3. **Docker Compose에서는 `config.env` 에 `APP_TAG=enterprise-release` 를 설정하십시오** (버전을 고정하려면 `enterprise-<version>`). `APP_TAG=release` 는 Community 이미지입니다. 13의 설치를 멈추게 하는 것은 이것뿐입니다. 13에서 Compose의 Enterprise 설치는 `APP_TAG=release` 에 `IS_ENTERPRISE_EDITION=true` 를 더한 조합이었는데, 이 조합은 이제 SCIM 프로비저닝과 감사 로깅이 조용히 멈춘 Community Edition으로 올라오는 대신 **시작을 거부합니다**. `IS_ENTERPRISE_EDITION=true` 인 동안에는 `npm run update` 가 `APP_TAG` 를 대신 다시 써 주며(`release` 는 `enterprise-release` 가 되고, 고정한 `13.0.8` 은 `enterprise-13.0.8` 이 됩니다), 바꾼 내용을 출력합니다. 대신 이미지를 직접 가져온다면 먼저 `APP_TAG` 를 직접 설정하십시오.
4. **Enterprise Edition에서는 라이선스를 활성화하십시오.** 라이선스가 없는 설치는 Enterprise Edition을 처음 시작한 때부터 세어 14일의 평가판 기간을 받습니다. 업그레이드의 경우 이는 OneUptime을 처음 설치한 날이 아니라 업그레이드한 날입니다. 마스터 관리자가 관리자 대시보드의 설정 > 라이선스 에서 활성화합니다. 네트워크와 분리된 설치는 대신 서명된 토큰으로 활성화합니다. [라이선싱](/docs/self-hosted/enterprise#라이선싱) 을 참조하십시오.
5. **ID 공급자가 SCIM으로 사용자를 디프로비저닝하는 동안 이 설치를 Community Edition으로 실행한다면, 업그레이드하기 전에 누가 접근 권한을 가지고 있는지 검토하십시오.** SCIM 디프로비저닝이 멈추므로 ID 공급자에서 제거한 사람도 OneUptime 계정을 유지하며, "Require SSO to sign in"이 적용되지 않는 한 그 계정의 메일함에 아직 접근할 수 있는 사람은 누구나 "비밀번호 찾기"로 비밀번호를 설정하고 로그인할 수 있습니다. 먼저 그 사용자들을 제거하십시오: [Enterprise에서 Community로 전환](/docs/self-hosted/enterprise#enterprise에서-community로-전환).
6. **Ping, Port, SSL 모니터로 IPv6 주소를 모니터링한다면 업그레이드 후에 그 모니터들을 다시 저장하십시오.** 14 이전에 저장한 대상은 잘린 채로 저장되었을 수 있습니다. [IPv6 Ping, Port, SSL 모니터](#ipv6-ping-port-ssl-모니터) 를 참조하십시오.
7. **OneUptime AI가 저장소의 코드를 수정한다면 글로벌 Runner를 켜 두십시오.** 이제 글로벌 Runner가 공유 Runner가 하던 AI 코드 수정을 맡으며, Docker Compose의 `runner` 서비스와 차트의 `runner` 배포는 없어졌습니다. `GLOBAL_RUNNER_REPLICAS=0` 또는 `globalRunner.enabled: false` 를 설정했다면 글로벌 Runner를 다시 켜거나, Code에서 그 저장소에 [자체 Runner를 고르십시오](/docs/ai/ai-agent#저장소의-runner-선택하기). Helm에서는 values에서 `runner:` 를 빼고 `runner.keda` 를 `globalRunner.keda` 로 옮기십시오.

### 에디션: 바뀐 것과 바뀌지 않은 것

| | 13까지 | 14부터 |
| --- | --- | --- |
| 엔터프라이즈 코드 | 모든 이미지에 포함, `IS_ENTERPRISE_EDITION=true` 로 켬 | `ee/` 에 있으며 `enterprise-` 이미지에만 포함 |
| Helm의 선택자 | `image.type` | `image.type` – 바뀌지 않았지만 이제 이미지가 다름 |
| Compose의 선택자 | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise 라이선스 | 실행 중에 확인한 적 없음 | 시작할 때와 하루에 한 번 확인 |
| SSO와 OIDC 엔드포인트 | 두 에디션에서 같은 경로 | 두 에디션에서 같은 경로, 라이선스 상태와 무관 |
| SCIM 엔드포인트 | 두 에디션에서 같은 경로 | Enterprise에서 같은 경로, Community에서는 `404` |
| 엔터프라이즈 설정 | 저장되고 적용됨 | 어느 쪽이든 저장되고, Enterprise에서 적용됨 |

마이그레이션이 하나 실행됩니다. 행이 하나뿐인 `GlobalConfig` 테이블에 NULL을 허용하는 열 `enterpriseEditionFirstSeenAt` 을 추가하는 것이므로 즉시 끝납니다. ClickHouse 마이그레이션은 없고, 삭제되는 것도 없으며, 어느 방향으로 에디션을 바꾸든 마이그레이션이 필요 없습니다.

### Enterprise Edition의 라이선스 일정

- **라이선스가 없는 설치** 는 Enterprise Edition을 처음 시작한 때부터 세어 14일의 평가판 기간으로 실행됩니다. 평가판 기간에는 모든 엔터프라이즈 기능이 동작하며, 끝나기 전에 에디션 라벨이 경고합니다. 평가판 기간은 평가용입니다. Enterprise Edition을 프로덕션에서 쓰려면 OneUptime Enterprise License에 따른 구독이 필요합니다.
- **만료되는 라이선스** 는 만료일로부터 30일의 유예 기간을 받으며, 그동안 모든 엔터프라이즈 기능이 동작하고 에디션 라벨이 경고합니다.
- **평가판 기간 이후, 또는 그 유예 기간 이후** 라이선스가 활성화될 때까지: ID 공급자의 SCIM 요청이 거부되고 감사 로깅이 기록을 멈춥니다. 엔터프라이즈 설정은 읽기 전용이 됩니다. 여전히 보고, 삭제하고, SCIM 베어러 토큰을 재설정할 수 있으며, 인시던트 때 필요한 것은 이것입니다. 관리자 대시보드의 Health 대시보드와 Query Console은 잠깁니다.
- **삭제되는 것은 없으며, 핵심 모니터링은 전혀 영향을 받지 않습니다.** 모니터, 경고, 인시던트, 온콜, 상태 페이지, 텔레메트리는 라이선스의 대상이 아니며, 로그인도 마찬가지입니다. SSO와 OIDC 로그인, "Require SSO to sign in", 마스터 관리자를 포함한 모든 사용자의 비밀번호 로그인은 라이선스 상태와 관계없이 똑같이 동작합니다. 라이선스를 활성화하면 다시 시작하지 않아도 이미 있는 설정 그대로 SCIM 프로비저닝과 감사 로깅이 복원됩니다.
- **이미 가지고 있는 라이선스 키는 받아들여집니다**. "unverified" 라이선스로 취급되며, 만료일과 좌석 한도는 라이선스 서버가 이 설치에 이미 알려 준 내용에서 가져오고, 그 만료일 이후 같은 30일의 유예 기간을 받습니다. 앞으로 발급되는 라이선스는 서명되어 있으며 애플리케이션이 직접 검증합니다. 이번 업그레이드에 새 키는 필요 없습니다.
- **이 설치가 만료일을 한 번도 기록하지 않은 키** 는 멈추지 않고 평가판 기간 동안 계속 동작합니다. 라이선스 서버는 키와 만료일을 따로 기록하므로, 만료일을 한 번도 전달받지 못한 키를 가진 설치가 있을 수 있습니다. 그런 설치는 라이선스가 없는 설치와 똑같이 취급됩니다. Enterprise Edition을 처음 시작한 때부터 세어 14일의 평가판 기간 동안 모든 엔터프라이즈 기능이 동작하고, 평가판 기간 이후에는 위와 같은 것들이 멈춥니다. 라이선스가 이 상태인 동안에는 설치가 가진 라이선스 기록이 이미 불완전하므로 좌석 한도가 적용되지 않습니다. 마스터 관리자가 설정 > 라이선스 에서 라이선스를 다시 활성화하거나, 매일 실행되는 라이선스 동기화가 oneuptime.com에서 만료일을 가져오면 다시 시작하지 않아도 복원됩니다.

전체 상태 표는 [라이선스가 만료되었거나 없을 때](/docs/self-hosted/enterprise#라이선스가-만료되었거나-없을-때) 에 있습니다.

### Docker Compose: 이미지 태그 고르기

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **`IS_ENTERPRISE_EDITION=true` 인 동안에는 `npm run update` 가 `APP_TAG` 를 옮깁니다**. 같은 버전의 Enterprise 이미지로 옮기고, 바꾼 내용을 출력합니다. 주석과 따옴표는 유지하고, 이미 `enterprise-` 태그인 `APP_TAG` 는 그대로 두며, 두 번째 실행에서는 아무것도 바꾸지 않습니다.
- **이미지를 직접 가져오면 이 단계를 건너뛰게 되며**, 그러면 애플리케이션은 시작할 때 설정할 내용을 정확히 알려 주는 오류와 함께 종료됩니다. Enterprise Edition을 계속 쓰려면 `APP_TAG=enterprise-<version>`, Community Edition을 실행하려면 `IS_ENTERPRISE_EDITION=false` 입니다.
- **의도적으로 Community Edition으로 옮기려면** `APP_TAG=release` 와 `IS_ENTERPRISE_EDITION=false` 를 설정하십시오. ID 공급자가 SCIM으로 사용자를 디프로비저닝한다면 먼저 위의 5번을 읽으십시오.
- 이번 릴리스를 위해 `config.env` 에서 그 밖에 바꿀 것은 없습니다.

### Helm: 이미지 유형 고르기

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **이미 `image.type: enterprise-edition` 인 설치는 값을 바꿀 필요가 없습니다.** 차트는 오래전부터 태그 앞에 접두사를 붙여 왔으며, 새로운 점은 `enterprise-` 이미지에 `ee/` 가 들어 있다는 것입니다. 이번 릴리스부터 위의 일정에 따라 라이선스가 적용됩니다.
- **`image.tag: release` 가 기본값입니다**. 따라서 유동 태그에 머물러 있는 차트는 값을 전혀 바꾸지 않아도 다음 업그레이드에서 14로 옮겨 갑니다. 그 설치가 `community-edition` 에서 SCIM을 설정해 두었다면 같은 업그레이드에서 `image.type: enterprise-edition` 을 설정하십시오.
- **`IS_ENTERPRISE_EDITION` 은 여전히 차트가 내보냅니다**. 두 값이 어긋나지 않도록 `image.type` 에서 파생됩니다. 이 값은 아무것도 제어하지 않습니다. Community 이미지에서 `extraEnv` 로 `true` 를 강제하면 애플리케이션이 시작을 거부할 뿐입니다. 차트를 통해 `ONEUPTIME_EDITION` 을 설정하지 마십시오.
- **차트의 프로브는 다시 `probes.<key>.allowPrivateNetworkMonitors` 를 따릅니다** ([#3879](https://github.com/OneUptime/oneuptime/issues/3879)). 설정하지 않으면 아무것도 바뀌지 않으며(기본값은 계속 `false`), 차트의 프로브는 전역 프로브이므로 인스턴스의 모든 프로젝트의 모니터에 적용됩니다. 루프백, 링크 로컬, `169.254.169.254` 는 무엇을 설정하든 계속 차단됩니다.

### 14의 다른 변경 사항

이 변경 사항들은 업그레이드 후 OneUptime의 동작을 바꾸며, 대부분은 따로 할 일이 없습니다. 개별 권한으로 구성한 사용자 지정 역할이나 API 키, 인시던트·경고·유지 관리의 사용자 지정 상태, Terraform이나 API, SSO, Slack과 Microsoft Teams 앱을 쓰거나, 제대로 동작하는 메일 서버가 없는 서버를 운영한다면 읽으십시오.

:::details 14의 다른 변경 사항 읽기
- **OTLP 수집은 큐가 배치를 받아들인 뒤에만 배치를 확인합니다.** 13은 먼저 `200` 으로 응답한 뒤 나중에 큐에 넣었기 때문에, 큐가 거부한 배치는 조용히 사라졌습니다. 14는 대신 `Telemetry queue unavailable. Please retry.` 와 함께 `503` 으로 응답하고, gRPC 엔드포인트는 `UNAVAILABLE` 을 반환합니다. 둘 다 다시 시도할 수 있으며, 익스포터는 다시 시도합니다. 이는 로그, 메트릭, 트레이스, 프로파일에 적용됩니다. 따로 할 일은 없지만, 예전에는 데이터가 사라지던 곳에서 이제 익스포터의 재시도와 큐의 배압이 보입니다. 수집 용량을 산정한다면 알아 두면 좋습니다.
- **관리자 대시보드의 Health 대시보드와 Query Console에는 Enterprise Edition이 필요합니다**. PostgreSQL과 Valkey의 상태 경고도 마찬가지입니다. 13에서는 `IS_ENTERPRISE_EDITION=true` 만으로 쓸 수 있었으므로, 이것들을 쓰던 Community 설치에는 눈에 보이는 손실입니다. ClickHouse 용량 모니터링과 그 정리, 마이그레이션 상태, 전역 프로브, 지원 번들은 두 에디션 모두에 있습니다.
- **프로브의 프록시를 통해 IP 주소에 접근하는 HTTPS 모니터가 다시 동작합니다.** 프로브는 IP를 TLS 서버 이름으로 보냈는데, 이는 유효한 서버 이름이 아니어서 Node가 바로 거부하므로, `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` 를 설정한 전역 프로브에서 `https://<private IP>` 를 대상으로 하는 모니터는 핸드셰이크에 실패했습니다. 이제 프로브는 IP 대상에 대해 서버 이름을 생략하고, IP 자체를 기준으로 인증서를 확인합니다. 호스트 이름 대상은 바뀌지 않습니다.
- **`oneuptime` CLI가 실제 버전을 알려 줍니다**. `--version` 에서 자리 표시자 대신 실제 버전을 반환합니다.
- **새 경고나 에피소드는 생성할 때 지정한 상태에서 시작합니다.** API, Terraform(`current_alert_state_id`, `current_incident_state_id`), 워크플로는 대시보드의 **초기 상태** 필드처럼 경고, 경고 에피소드, 인시던트 에피소드가 시작할 상태를 지정할 수 있습니다. 예전에는 그 상태가 프로젝트의 생성 상태로 바뀌었기 때문에, 이를 설정한 Terraform 구성은 계획과 다른 값을 받았습니다. 상태를 지정하지 않은 생성은 여전히 생성 상태에서 시작하며, 다른 프로젝트의 상태는 거부됩니다. [새 레코드가 시작하는 상태](/docs/api-reference/api-reference#새-레코드가-시작하는-상태) 를 참조하십시오.
- **이미 인지됨이나 해결됨으로 생성된 레코드는 아무도 호출하지 않습니다.** **초기 상태**, 템플릿의 시작 상태, API, Terraform, 워크플로를 통해 나중 상태로 생성된 인시던트, 경고, 에피소드는 더 이상 온콜 정책을 실행하지 않으며, 대신 피드에 그 사실이 기록됩니다. 해결됨으로 생성된 레코드는 에피소드로 그룹화되거나, 해결 조치가 실행되거나, OneUptime AI가 조사하거나, Slack이나 Microsoft Teams 채널을 받는 일도 더 이상 없으며, 해결됨으로 생성된 인시던트는 모니터의 상태와 모니터링을 건드리지 않고 SLA도 시작하지 않습니다. 인지됨으로 생성된 레코드는 SLA를 이미 응답한 상태로 시작합니다. 모니터가 여는 모든 레코드처럼 생성 상태로 생성된 레코드는 바뀌지 않습니다. [이미 인지되었거나 해결된 상태로 선언](/docs/incidents/declaring-incidents#이미-인지되었거나-해결된-상태로-선언된-인시던트) 을 참조하십시오.
- **해결 상태 이후의 상태는 어디서나 해결된 것으로 집계됩니다.** 해결 상태 뒤에 둔 상태(예: **해결됨** 아래의 **Closed** 상태)에 있는 인시던트, 경고, 에피소드는 어떤 곳에서는 해결된 것으로, 다른 곳에서는 열린 것으로 집계되었습니다. 이제 모두 하나의 규칙을 따릅니다. 프로젝트의 해결 상태와 그 이후의 모든 상태는 해결된 것입니다. 그런 상태의 레코드는 **활성 인시던트** 와 **활성 경고** 목록과 사이드 메뉴의 카운터, 대시보드의 인시던트와 경고 목록, 활성 에피소드, 모바일 앱의 열린 레코드 목록에서 빠집니다. Slack과 Microsoft Teams 요약은 이를 해결된 것으로 집계하고, 상태 페이지의 타임라인은 그런 행을 해결된 것으로 표시합니다. 인시던트나 경고가 그런 상태에 있는 모니터나 SLO 소진율 규칙은, 예전에는 기존 것을 아직 열려 있는 것으로 보았지만 이제 다음에 발동할 때 새 것을 엽니다. 인시던트를 그런 상태로 바로 옮기면 **해결됨** 처럼 해결되며, **해결됨** 을 지나 옮겨도 더 이상 에피소드를 다시 열거나 인시던트의 새 SLA를 시작하지 않습니다. 사용자 지정 상태가 모두 해결 상태보다 위에 있는 프로젝트에서는 달라지는 것이 없습니다. [활성 인시던트 목록](/docs/incidents/states-and-severities#활성-인시던트-목록) 을 참조하십시오.
- **인지 상태 이후의 상태는 어디서나 인지된 것으로 집계됩니다.** 인지 상태와 해결 상태 사이에 둔 상태(예: **인지됨** 아래의 **Investigating** 상태)에 있는 인시던트, 경고, 에피소드는 이미 온콜 호출을 멈추었지만, 모바일 앱과 Microsoft Teams는 여전히 **Acknowledge** 를 표시했고, 그 상태의 경고나 에피소드를 (Teams, Slack, 온콜 페이지에서) 인지하면 **인지됨** 으로 되돌아갔습니다. 이제 모두 하나의 규칙을 따릅니다. 프로젝트의 인지 상태, 그 이후의 모든 상태, 해결 상태는 인지된 것으로 집계됩니다. 그런 레코드에는 어디에서도 **Acknowledge** 가 표시되지 않으며, 인지하려고 하면 되돌리는 대신 거부됩니다("... is already acknowledged."). 그 레코드에 대한 자신의 호출을 인지한 대응자는 그 호출을 완료할 뿐입니다. 레코드를 그런 상태로 바로 옮기면 이제 인시던트의 SLA가 응답됨으로 표시되며(예전에는 인시던트가 해결될 때까지 응답되지 않은 채로 남아 응답 목표를 위반할 수 있었습니다), 개요의 인지까지 걸린 시간, **Time to Acknowledge** 메트릭, 측정값, Slack과 Microsoft Teams 요약의 MTTA에서 그 레코드의 인지로 집계됩니다. 인지되지 않고 해결된 레코드는 개요가 이미 보여 주던 대로 해결된 시점에 인지된 것으로 집계됩니다. **인지됨** 목록 필터도 그런 상태의 레코드를 표시하며, **Time in State** 메트릭의 `isAcknowledgedState` 속성은 그런 레코드에 대해 `true` 입니다. 사용자 지정 상태가 모두 인지 상태보다 위에 있는 프로젝트에서는 달라지는 것이 없습니다. [인지가 하는 일](/docs/incidents/states-and-severities#인지가-하는-일) 을 참조하십시오.
- **에피소드는 인시던트와 경고가 따르는 규칙에 따라 상태를 거칩니다.** 인시던트나 경고의 에피소드는 대시보드의 상태 타임라인, Slack, Microsoft Teams, API, Terraform에서 상태 목록의 위쪽으로 되돌릴 수 있었고(예: 해결된 에피소드를 **인지됨** 으로 되돌리기), 그 이동은 에피소드의 인시던트나 경고에도 전달되었습니다. 이제 순서상 에피소드의 현재 상태보다 앞에 있는 상태로의 이동은 인시던트가 받는 것과 같은 오류("Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.")로 거부되며, 아무것도 바뀌지 않습니다. 그룹화 규칙의 **최근 해결된 에피소드 다시 열기** 옵션은 OneUptime 자체의 이동으로서 여전히 에피소드를 다시 엽니다. 실수로 설정한 상태를 바로잡으려면 인시던트처럼 에피소드의 상태 타임라인에서 그 행을 삭제하십시오. 에피소드는 남아 있는 마지막 행의 상태로 돌아가며, 에피소드를 해결한 행을 삭제하면 해결 시각이 지워집니다. 에피소드는 각 인시던트나 경고를 그 자체의 상태가 갈 곳으로만 옮깁니다. 이미 그 상태이거나 그보다 뒤에 있는 것은 그 자리에 머뭅니다.
- **레코드의 현재 상태를 쓰는 것도 같은 규칙을 따릅니다.** API나 Terraform(`currentIncidentStateId`, `currentAlertStateId`, `currentScheduledMaintenanceStateId`)으로 인시던트, 경고, 에피소드, 유지 관리 이벤트의 현재 상태를 업데이트할 때, 그것이 레코드를 목록의 위쪽으로 되돌리는 것이면 무엇이든 저장되기 전에 같은 오류로 거부됩니다. 예전에는 쓰기가 레코드에 도달한 뒤 상태 타임라인이 그것을 거부해, 레코드가 타임라인에 한 번도 없었던 상태로 남았습니다. 인시던트 에피소드의 상태를 쓰면 이제 경고 에피소드의 상태 쓰기가 이미 그랬던 것처럼 에피소드의 상태 타임라인에 기록되고 그 인시던트들이 옮겨집니다. 이전 상태를 설정하는 Terraform 계획은 apply에서 실패합니다. 상태를 순서대로 설정하거나, 상태 타임라인의 행으로 상태를 바꾸십시오.
- **Slack과 Microsoft Teams의 Change State는 레코드가 다음으로 옮겨 갈 수 있는 상태만 제시합니다.** 도달할 수 있는 마지막 상태에 있는 레코드는 모든 선택이 거부될 양식 대신 "There is no later state to move this incident to." 라는 응답을 받습니다. 대시보드 헤더의 **상태 변경** 메뉴도 같은 규칙을 따릅니다.
- **목록의 위쪽으로 되돌려진 유지 관리 이벤트의 오류는 다른 오류와 같은 형식으로 바뀌었습니다:** "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states." (예전에는 `ScheduledMaintenance` 와 `scheduledMaintenance states` 라고 되어 있었습니다). 예전 문구와 비교하던 스크립트에는 새 문구가 필요합니다. [순서는 실제 제약입니다](/docs/incidents/states-and-severities#순서는-표시-취향이-아니라-실제-제약입니다) 를 참조하십시오.
- **인시던트를 해결하면 그 인시던트가 붙잡고 있는 모니터만 돌려줍니다.** OneUptime은 이제 인시던트가 모니터의 상태를 붙잡고 있는지 기록합니다. 한 번 해결된 뒤 다시 열린 인시던트는 다시 해결될 때 더 이상 모니터를 정상 상태로 돌려놓지 않으므로, 그동안 모니터가 받은 상태(프로브, 유지 관리, 수동 설정에서 온 것)는 그대로 남습니다. 인시던트가 열려 있는 동안 그 모니터나, 모니터를 옮기는 상태를 바꾸면 인시던트가 다시 그것들을 붙잡습니다. 업그레이드 전의 인시던트는 늘 그랬듯이 다음 해결 때 모니터를 돌려줍니다. [해결이 하는 일](/docs/incidents/states-and-severities#해결이-하는-일) 을 참조하십시오.
- **인시던트나 경고의 에피소드는 에피소드의 구성원을 통해서만 설정됩니다.** `incidentEpisodeId` 와 `alertEpisodeId` (그리고 관계 `incidentEpisode` 와 `alertEpisode`)는 읽기 전용입니다. API, Terraform(`incident_episode_id`, `alert_episode_id`), MCP 도구, 워크플로는 레코드를 에피소드에 추가하지 않고도 이것들을 쓸 수 있었기 때문에, 에피소드 개요에 그 **구성원** 페이지에 없는 인시던트나 경고가 표시되었고, 에피소드를 설정해 생성한 레코드는 그룹화되지 않았습니다. 이제 이 값 중 하나를 보내는 생성이나 업데이트는 에피소드의 구성원을 안내하는 메시지와 함께 거부됩니다. `POST /api/incident-episode-member` (또는 `/api/alert-episode-member`)로 레코드를 추가하고, 그 구성원을 삭제해 빼면 에피소드 참조도 그에 따라 바뀝니다. 읽기는 바뀌지 않습니다. `incident_episode_id` 나 `alert_episode_id` 를 설정하는 Terraform 구성은, 이제 이 값을 읽기만 하는 공급자로 업그레이드하는 즉시 그 설정을 제거해야 합니다. 구성원 자격은 리소스 `oneuptime_incident_episode_member` 와 `oneuptime_alert_episode_member` 로 관리합니다. [인시던트나 경고가 속한 에피소드](/docs/api-reference/api-reference#인시던트나-경고가-속한-에피소드) 를 참조하십시오.
- **새 수신 전화 에스컬레이션 규칙은 30초가 아니라 20초 동안 벨이 울립니다.** 많은 전화기는 받지 않은 전화를 30초 안에 음성 사서함으로 보내며, 응답한 음성 사서함은 전화를 다음 규칙으로 넘기지 않고 거기서 끊습니다. 대시보드의 **벨 울림 시간(초)** 필드, API(`escalateAfterSeconds`), Terraform 공급자(`escalate_after_seconds`)는 이제 새 규칙을 20으로 시작합니다. 기존 규칙은 벨 울림 시간을 유지하며, 업그레이드는 열의 기본값만 바꿉니다. `escalate_after_seconds` 를 생략한 Terraform 구성은 공급자를 업그레이드하는 즉시 관리하는 규칙에 대해 `30 -> 20` 을 계획합니다. 30을 유지하려면 `escalate_after_seconds = 30` 을 설정하십시오. [수신 전화 정책](/docs/on-call/incoming-call-policy) 을 참조하십시오.
- **Slack과 Microsoft Teams 요약은 시계가 바뀌어도 같은 시각을 유지합니다.** 이제 요약에는 시간대가 있으며, 일정은 그 시계로 읽힙니다. 지금까지는 UTC로 읽혔기 때문에, 베를린에서 09:00으로 설정한 요약은 겨울 시간으로 돌아가면 현지에서 08:00에 도착했습니다. 업그레이드는 기존의 각 요약에 생성자 프로필의 시간대(대시보드가 그 요약을 보여 주던 시계)를 주고, 시간대가 있는 생성자가 없는 경우(API 키가 만든 경우)에는 지금까지 읽히던 UTC를 줍니다. 업그레이드 중에 다음 발송이 밀리지 않습니다. 다음 발송부터는 한 시간 밀렸던 요약이 첫 요약의 시각으로 돌아가고, 29일에서 31일 사이의 월간 요약도 더 이상 28일로 밀리지 않습니다. API와 Terraform(`timezone`)은 IANA 시간대 이름을 받습니다. 시간대 없이 생성한 요약은 생성자 프로필의 시간대를, API 키가 생성한 경우에는 UTC를 받으며, 시간대가 아닌 이름은 거부됩니다. [요약](/docs/workspace-connections/slack#요약) 을 참조하십시오.
- **인시던트나 알림 피드의 "업데이트됨" 항목에는 바뀐 것만 기록됩니다.** 제목만 바꾼 뒤 **인시던트 세부 정보** 카드를 저장하거나, API 클라이언트, 워크플로, 스크립트가 인시던트나 알림을 그대로 다시 쓰면, 그 레코드가 가지고 있던 제목, 설명, 근본 원인, 해결 메모, 라벨을 되풀이하는 항목이 추가되었고(인시던트나 알림의 Slack과 Microsoft Teams 채널에도 게시되었습니다), 라벨이나 **리마인더 보내기** 스위치를 포함한 모든 쓰기는 아무것도 바뀌지 않아도 리마인더 간격을 다시 시작했기 때문에, 자주 편집되는 인시던트는 리마인더를 계속 미루었습니다. 이제 바뀐 값마다 한 줄이 기록되고, 아무것도 바꾸지 않은 저장에는 아무것도 기록되지 않습니다. 리마인더 규칙이 다시 적용되고 간격이 다시 시작되는 것은 심각도나 라벨이 바뀌거나 **리마인더 보내기** 를 전환할 때뿐입니다. 똑같이 읽히는 텍스트는(줄 바꿈과 앞뒤 공백을 제외하고) 같은 것으로 보며, 라벨은 순서와 관계없이 같은 집합으로 봅니다. 알림은 이제 예전에는 제목이 함께 바뀌지 않으면 사라지던, 페이지에서 바꾼 근본 원인도 기록하며, 비운 설명, 근본 원인, 해결 메모도 기록합니다. 모든 라벨을 제거하면 "All labels removed." 로 기록됩니다. [피드에 기록되는 내용](/docs/incidents/notes-owners-and-feed#피드가-기록하는-것) 을 참조하십시오.
- **유지 관리 이벤트나 모니터 피드의 "업데이트됨" 항목에도 바뀐 것만 기록됩니다.** 아무것도 바꾸지 않고 이벤트의 **유지 관리 세부 정보** 카드나 **영향받는 리소스** 카드, 또는 모니터의 세부 정보를 저장하거나, API 클라이언트, 워크플로, Terraform, 스크립트가 이벤트나 모니터를 그대로 다시 쓰면, 그 레코드가 가지고 있던 제목(모니터의 이름), 기간, 설명, 리마인더, 상태 페이지, 영향받는 리소스, 라벨을 되풀이하는 항목이 추가되었고(그 Slack과 Microsoft Teams 채널에도 게시되었습니다), 이벤트의 라벨이나 **리마인더 보내기** 스위치를 포함한 모든 쓰기는 그 리마인더 간격을 다시 시작했습니다. 이제 바뀐 값마다 한 줄이 기록되고, 아무것도 바꾸지 않은 저장에는 아무것도 기록되지 않습니다. 이벤트의 리마인더 규칙이 다시 적용되는 것은 라벨이 바뀌거나 **리마인더 보내기** 를 전환할 때뿐입니다. 시각은 어떻게 쓰였든 같은 순간을 가리키면 같은 것으로 보며, 리마인더, 상태 페이지, 영향받는 리소스, 라벨은 순서와 관계없이 같은 집합으로 봅니다. 이벤트의 설명, 리마인더, 상태 페이지, 라벨, 또는 모니터의 설명이나 라벨을 비운 것도 이제 기록되며, 모니터의 이름, 설명, 라벨 이름은 Markdown으로 읽히지 않고 입력한 그대로 표시됩니다. **예정됨** 에서 **진행 중** 과 **종료됨** 사이에 둔 사용자 지정 상태로 바로 옮긴 이벤트는 이제 **진행 중** 처럼 시작합니다. 모니터는 지금까지 그대로 머물던 대신 이벤트의 **모니터 상태를 다음으로 변경** 값으로 옮겨 갑니다. [유지 관리 이벤트](/docs/status-pages/subscribers#유지-관리-이벤트) 를 참조하십시오.
- **진행 중 이전의 사용자 지정 상태에 있는 유지 관리 이벤트는 정해진 시각에 시작하며, 예정된 이벤트로 목록에 표시됩니다.** **예정됨** 에서 **진행 중** 위에 둔 사용자 지정 상태(예: "Confirmed" 단계)로 옮긴 유지 관리 이벤트는 **시작** 시각이 되어도 시작되지 않았습니다. 누군가 직접 옮길 때까지 모니터는 유지 관리에 들어가지 않았고, 소유자와 구독자도 알림을 받지 못했습니다. 상태 페이지와 그 RSS 및 Atom 피드의 예정된 이벤트, Microsoft Teams 앱의 예정된 유지 관리에서도 사라졌으며, 이벤트 전의 구독자 리마인더는 버려졌습니다. 이제 **예정됨** 에 남겨 둔 이벤트처럼 정해진 시각에 시작하며, 그때까지는 다가오는 이벤트로 목록에 표시되고 리마인더도 발송됩니다. 그런 상태에 있으면서 시작 시각이 이미 지난 이벤트는 업그레이드 후 1분 안에 시작되고(**종료** 시각도 지났다면 1분 뒤에 종료되고), 모든 시작과 종료처럼 소유자와 구독자에게 알립니다. 따라서 업그레이드하기 전에 뒤에 남겨진 그런 이벤트를 모두 앞으로 진행시키거나 삭제하십시오. **예정됨** 앞에 둔 사용자 지정 상태(초안이나 승인 단계)는 예전처럼 여전히 사람의 판단에 맡겨집니다. 이와 함께 작은 변경 네 가지가 있습니다. 이벤트의 상태가 바뀔 때마다 이벤트가 다루는 네트워크 사이트의 상태가 바로 계산됩니다. 현재 상태의 항목이 **상태 타임라인** 에서 삭제되어 이벤트가 되돌아가는 경우에도 마찬가지이며, 지금까지는 되돌아갈 때 5분마다의 스캔을 기다렸습니다. 이벤트는 **완료됨** 과 그 뒤에 둔 모든 사용자 지정 상태("Archived")에서 완료된 것으로 봅니다. 리마인더 규칙을 바꾼 뒤에도 소유자의 리마인더가 그 이벤트에 대해 다시 예약되지 않으며, Microsoft Teams는 노트로 바꿀 반응을 찾을 때 그 이벤트를 닫힌 것으로 취급하고, 피드와 상태 페이지의 타임라인은 그 이벤트를 완료된 것으로 표시합니다. 이벤트의 **측정** 카드는 헤더처럼 **종료됨** 뒤에 둔 사용자 지정 상태의 이벤트를 끝난 것으로 취급하며, "종료 상태 진입"과 "완료 상태 진입"은 이벤트가 끝났거나 완료된 상태로의 전환이므로, **진행 중** 에서 바로 완료된 이벤트는 그 시점에 종료를 기록합니다. 그리고 네 가지 기본 플래그 중 둘 이상을 가진 상태는 이제 이벤트 헤더와 서버에서 똑같이 읽힙니다. 사용자 지정 상태가 없는 프로젝트에서는 네트워크 사이트와 측정에 대한 변경만 보입니다. [유지 관리 이벤트](/docs/status-pages/subscribers#유지-관리-이벤트) 를 참조하십시오.
- **진행 중 이후의 사용자 지정 상태에 있는 유지 관리 이벤트는 어디서나 진행 중으로 집계됩니다.** **진행 중** 에서 **종료됨** 위에 둔 사용자 지정 상태(예: "Verifying" 단계)로 옮긴 유지 관리 이벤트는 모니터를 유지 관리 중으로 두었지만, 그 밖의 어떤 것도 그 이벤트를 진행 중으로 보지 않았습니다. 상태 페이지의 개요에서는 완전히 빠졌고, 이벤트가 다루는 네트워크 사이트와 텔레메트리 시계열은 더 이상 음소거되지 않았으며, 그 모니터의 SLO 소진율 알림이 발동했고, **예정된 유지 관리** 와 **홈** 아래의 **진행 중** 목록, 그 메뉴 배지, **진행 중인 유지 관리** 타일에서도 빠졌고, Microsoft Teams 앱에도 표시되지 않았으며, **종료** 시각이 되어도 아무것도 그 이벤트를 종료하지 않았습니다. 누군가 옮길 때까지 모니터를 유지 관리 중으로 둔 채 그 상태에 머물렀습니다. 이제 모두 하나의 규칙을 따릅니다. 이벤트는 진행 중 상태와, **진행 중** 과 **종료됨** 사이에 둔 모든 사용자 지정 상태에서 진행 중입니다. 그런 이벤트는 진행 중인 이벤트처럼 **종료** 시각에 종료되며, **이벤트가 종료될 때** 가 켜져 있으면 구독자에게 알립니다. 따라서 종료 시각이 지나도 "Verifying" 에 남아 있는 이벤트는 업그레이드 후 1분 안에 종료됩니다. **종료됨** 뒤에 둔 사용자 지정 상태("Reviewing")는 끝난 상태입니다. **진행 중** 이나 "Verifying" 에서 이벤트를 그곳으로 옮기면, 지금까지는 모니터가 계속 유지 관리 중으로 남았지만 이제 **종료됨** 처럼 이벤트를 종료하며, 이벤트 헤더는 더 이상 그 이벤트에 **종료됨(으)로 표시** 를 제시하지 않습니다. **진행 중** 앞에 둔 상태는 여전히 시작을 기다립니다. 이벤트를 시작하거나 종료하는 사용자 지정 상태로 이벤트를 직접 옮기면, **진행 중(으)로 표시** 나 **종료됨(으)로 표시** 처럼 **상태 페이지 구독자에게 알림** 이 실행됩니다. 상태 페이지의 예정된 이벤트 페이지와 그 RSS 및 Atom 피드는 페이지의 기록 기간보다 먼저 시작된 진행 중인 이벤트도 표시합니다. 사용자 지정 상태가 모두 **진행 중** 앞에 있는 프로젝트에서는 달라지는 것이 없습니다. 이와 함께 작은 수정 세 가지가 있습니다. 리마인더 규칙이 시작을 기다리는 경우 이벤트의 **시작** 시각을 옮기면 첫 리마인더도 함께 옮겨 갑니다. 모니터를 제외한 마지막 영향받는 리소스를 빼면 피드에 "No other affected resources." 로 기록됩니다. 시간대 없이 쓴 **시작** 이나 **종료** 시각은 저장되는 방식대로 UTC로 비교되므로, UTC가 아닌 시간대로 실행되는 서버가 실제로 없었던 이동을 기록하지 않습니다. [유지 관리 이벤트](/docs/status-pages/subscribers#유지-관리-이벤트) 를 참조하십시오.
- **비밀을 그대로 다시 저장해도 아무것도 바뀌지 않습니다.** 모니터 비밀, 워크플로 변수, 런북 비밀이나 자격 증명, LLM 공급자의 API 키, OIDC 클라이언트 비밀 등 OneUptime이 암호화해 저장하는 값은 저장할 때마다 다시 암호화되기 때문에, 그 값을 바꾸지 않고 다시 보내는 저장이 변경처럼 보였습니다. 레코드의 **On Update** 워크플로를 실행하고, 열려 있는 대시보드에 레코드를 보내고, 감사 로그에 항목을 추가했습니다. 이제 그대로 다시 쓴 값은 바뀌지 않은 것으로 봅니다. 새 값은 여전히 이 세 가지를 모두 하며, 암호화된 채로 저장됩니다.
- **OneUptime Cloud에서는 요금제 아래로 내려가면 API 키가 동작을 멈추고, SCIM은 사람을 제거하는 일만 합니다.** 프로젝트의 API 키에는 **Growth** 가 필요하고, SCIM 연결(프로젝트와 그 상태 페이지의 것)에는 **Scale** 이 필요합니다. 지금까지는 평가판 기간이 끝나거나 프로젝트가 하위 요금제로 옮겨도 계속 동작했습니다. 이제 프로젝트의 API 키로 하는 모든 요청(REST API, Terraform, CLI, API 키로 연결한 MCP 클라이언트)은 요금제를 알려 주는 메시지와 함께 `402` 로 거부되고, 사람이나 그룹을 추가하거나 바꿀 모든 SCIM 요청은 SCIM 오류 형식으로 `402` 로 거부됩니다. SCIM은 모든 요금제에서 사람을 비활성화하고, 삭제하고, 제거하는 일을 계속하므로, 떠나는 사람은 여전히 접근 권한을 잃습니다. 삭제되는 것은 없습니다. 프로젝트가 요금제로 돌아오면 1분 안에 그대로 완전히 다시 동작합니다. 요금제 변경으로 이것들이 멈추면 프로젝트 소유자가 이메일을 받으며, 이미 이 요금제 아래에 있던 프로젝트의 소유자는 이번 업그레이드 후 무엇이 멈췄고 어떻게 다시 켜는지 알려 주는 이메일을 한 통 받습니다. **프로젝트 설정** > **결제 및 청구서** > **결제** 에서 하위 요금제가 멈추거나 제한하는 개수를 알려 줍니다. 로그인하는 사람, 로그인으로 연결한 MCP 클라이언트, 텔레메트리 수집 키, 프로브 키, 에이전트 키는 영향을 받지 않으며, 자체 호스팅 설치(요금제 없음)에서는 달라지는 것이 없습니다. [요금제 아래의 API 키와 SCIM](/docs/api-reference/api-reference#플랜-미만의-api-키와-scim) 을 참조하십시오.
- **텍스트로 쓴 스위치는 그대로 저장되는 스위치가 되며, 아무것도 바꾸지 않는 저장은 아무것도 시작하지 않습니다.** API, Terraform, 워크플로는 켜짐/꺼짐 필드를 텍스트나 숫자로 보낼 수 있습니다. 켜짐은 `"true"`, `"yes"`, `"on"`, `"1"`, `1`, 꺼짐은 `"false"`, `"no"`, `"off"`, `"0"`, `0` 입니다. 데이터베이스는 이것들을 늘 켜짐이나 꺼짐으로 저장했지만, OneUptime 자체는 텍스트를 읽었습니다. `"isVisibleOnStatusPage": "true"` 로 보낸 유지 관리 이벤트는 이미지가 비공개로 남은 채 상태 페이지에 나타나서 그곳에서 이미지가 로드되지 않았고, `"isArchived": "false"` 로 보낸 모니터는 보관되지 않은 채로 남았지만 누가 언제 보관했는지가 표시되었습니다. 이제 OneUptime이 읽는 모든 곳에서 이 값들은 데이터베이스가 저장하는 켜짐이나 꺼짐입니다. `"maybe"`, `""`, `2` 처럼 데이터베이스가 저장할 수 없는 값은 서버 오류 대신 필드를 알려 주는 메시지(`isEnabled must be true or false.`)와 함께 `400` 으로 거부됩니다. 여기에는 예전에는 기본값으로 읽히던, SLO 소진율 규칙의 경고와 인시던트 옵션에 대한 `""` 도 포함됩니다. 레코드가 이미 가지고 있는 값(꺼짐으로 보낸 꺼진 스위치, 0으로 보낸 0인 개수, 순서만 다른 같은 라벨)으로 레코드를 다시 쓰면 더 이상 **On Update** 워크플로가 실행되지 않고, 실시간 업데이트도 보내지 않으며, 감사 로그에 항목도 추가하지 않습니다. 실제 변경에 대한 항목에는 바뀐 필드만 나열됩니다. 워크플로의 **Fields to watch** 은 이제 업데이트가 바꾸는 필드만 감지하며, 그 필드의 모든 변경을 감지합니다. 스위치를 감시하는 워크플로는 예전에는 놓치던, 스위치가 꺼질 때도 실행됩니다. [스위치](/docs/api-reference/api-reference#스위치) 를 참조하십시오.
- **Runner가 프로젝트 설정에서 런북으로 옮겨 갔습니다.** 이제 Runner는 **런북 → Runner** (`…/runbooks/runners`)에, Runner 자격 증명은 **런북 → Runner → 자격 증명** (`…/runbooks/runner-credentials`)에, 단계를 실행하는 런북 옆에 있습니다. 기존 URL `…/settings/runners` 와 `…/settings/runner-credentials` 는 리디렉션되므로 북마크는 계속 동작합니다. 그 밖에 바뀌는 것은 없습니다. Runner는 ID, 키, 기능, 권한을 유지하며, 여전히 AI 코드 수정과 AI 해결 명령을 실행합니다. 이번 릴리스보다 오래된 Runner 이미지는 여전히 로그 메시지에 "Project Settings > Runners" 라고 기록합니다. 이는 런북 → Runner로 읽으십시오.
- **실시간 업데이트는 그것을 연 로그인과 함께 끝나며, 모든 요청이 요구하는 것을 똑같이 요구합니다.** 열려 있는 페이지의 실시간 업데이트(헤더의 카운터, 라이브 로그, AI 채팅)는 이제 그 로그인이 끝나면 멈춥니다. 로그아웃, 비밀번호 변경, 차단, 또는 15분짜리 액세스 토큰이 만료될 때입니다. 토큰이 만료되기 1분 전에 페이지가 로그인을 갱신하고 스스로 다시 연결하므로 실시간 업데이트는 계속됩니다. 갱신할 수 없는 로그인은 예전처럼 사용자를 로그인 페이지로 보냅니다. SSO를 요구하는 프로젝트나 인스턴스는 SSO로 로그인한 페이지에만 실시간 업데이트를 주며, 그렇지 않은 페이지에는 요청이 이미 그랬던 것처럼 SSO로 로그인하게 합니다. 요구 사항을 켤 때 이미 열려 있던 페이지도 포함됩니다. 누군가의 권한 변경, 차단, 마스터 관리자 역할의 상실은 변경을 한 서버뿐 아니라 모든 앱 서버에서 그 사람의 열린 페이지에 바로 도달합니다. 각 앱 서버는 채널 `oneuptime:realtime:access-changes` 를 구독하는 Valkey 연결을 하나 더 유지합니다. 그 채널에 도달할 수 없으면 서버는 권한은 30초 안에, 차단은 1분 안에, 세션이나 새로 요구된 SSO 로그인은 액세스 토큰의 15분 안에 따라잡습니다. [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **프로젝트의 SSO 공급자를 끄거나 삭제하면 그 공급자가 준 로그인이 끝납니다.** SSO가 필요한 곳에서는 꺼지거나 삭제된 SAML 또는 OIDC 공급자로 로그인한 사람이 다음 요청에서 다시 SSO로 로그인해야 하고, 열려 있는 페이지는 실시간 업데이트를 받지 못하며, 그 로그인으로 연결한 MCP 클라이언트는 다시 연결해야 합니다. 공급자를 다시 켜도 그 로그인은 돌아오지 않으며, 업그레이드 시점에 이미 꺼져 있던 공급자는 업그레이드 때 꺼진 것으로 봅니다. 새 인증서나 클라이언트 비밀을 쓰면 모두 로그인 상태로 유지됩니다. 프로젝트가 SSO를 요구하는 동안에는 "Require SSO to Sign In"을 끌 때까지 마지막 공급자와 요구하는 공급자를 끄거나 삭제할 수 없습니다. 서버 전체가 SSO를 요구할 때는 다른 공급자가 켜질 때까지 프로젝트의 마지막 공급자를 끄거나 삭제할 수 없습니다. [SSO](/docs/identity/sso#공급자-끄기-또는-삭제) 를 참조하십시오.
- **전역 SSO 공급자와 상태 페이지 SSO 공급자도 같은 방식으로 로그인을 끝내며, "Require SSO to Sign In"을 켜려면 공급자가 필요합니다.** 전역 SAML 또는 OIDC 공급자를 끄거나 삭제하면 프로젝트의 공급자처럼 그 공급자가 준 로그인이 끝나며, 다시 켜도 돌아오지 않습니다. 업그레이드 시점에 이미 꺼져 있던 전역 공급자는 업그레이드 때 꺼진 것으로 봅니다. SSO를 요구하는 프로젝트(스스로 요구하거나 서버 전체가 요구하기 때문에)에 로그인할 공급자가 없어지게 만드는 전역 공급자나 그 연결된 프로젝트에 대한 변경은, 해당 프로젝트를 알려 주며 거부됩니다. 프로젝트나 서버 전체에서 "Require SSO to Sign In"을 켜는 것은 그곳에 사람을 로그인시킬 공급자가 없는 한 거부되며, 메시지는 먼저 설정할 것을 알려 줍니다. 상태 페이지의 SSO 또는 OIDC 공급자를 끄거나 삭제하면 그 공급자가 로그인시킨 비공개 사용자가 로그아웃되며, SSO를 요구하는 상태 페이지는 더 이상 비밀번호로 시작한 세션을 유지하지 않습니다. SSO로만 로그인했던 비공개 사용자는 업그레이드 후 한 번 더 로그인합니다. [전역 SSO](/docs/identity/global-sso#공급자-끄기-또는-삭제) 와 [상태 페이지](/docs/status-pages/index#sso와-oidc) 를 참조하십시오.
- **프로젝트 생성도 SSO 규칙을 따르며, 사람의 로그인을 허용하는 변경은 모든 앱 서버에 바로 도달합니다.** 서버 전체가 로그인에 SSO를 요구하는 동안에는, 새 프로젝트에는 아직 자체 공급자가 없으므로 프로젝트를 생성하려면 모든 프로젝트에 사람을 로그인시키는 활성화된 전역 SSO 공급자가 필요합니다. 그런 공급자가 없으면 프로젝트 생성이 거부되며, 메시지는 서버 관리자에게 공급자를 활성화하도록 요청합니다. 마스터 관리자는 여전히 프로젝트를 생성할 수 있습니다. "Require SSO to Sign In"을 이미 켠 채로 생성한 프로젝트도 같은 것을 요구합니다. 공급자나 전역 공급자의 연결을 활성화하는 것, 전역 공급자의 연결된 프로젝트 제한을 해제하는 것, 프로젝트나 서버 전체에서 "Require SSO to Sign In"을 끄는 것은, 로그인을 끝내는 변경이 이미 그랬던 것처럼, 다른 서버의 캐시된 응답이 1분 뒤 만료될 때를 기다리지 않고 이제 모든 앱 서버에 바로 도달합니다. 같은 설정에 대한 두 변경이 정확히 같은 순간에 저장된 경우에만, 앱 서버가 따라잡는 데 여전히 최대 1분이 걸릴 수 있습니다. [SSO](/docs/identity/sso#프로젝트에-sso-필수-지정) 와 [전역 SSO](/docs/identity/global-sso#sso-필수-지정) 를 참조하십시오.
- **"Require SSO to Sign In"을 켠 채로 다시 저장하면 켤 때처럼 검사합니다.** 프로젝트나 서버 전체의 "Require SSO to Sign In"을 켬으로 보내는 저장이나, 프로젝트의 필수 공급자를 지정하는 저장은 이제 설정이 이미 그 값이어도 검사합니다. API, Terraform 등 저장할 때마다 모든 설정을 보내는 도구의 저장이 여기에 해당합니다. 그곳에 사람을 로그인시킬 공급자가 없거나 프로젝트의 필수 공급자가 꺼져 있는 동안에는, 그 밖에 무엇이 바뀌든 그런 저장은 켤 때와 같은 메시지로 거부됩니다. 먼저 공급자를 활성화하거나 설정을 끄십시오. 설정을 끄는 것과 필수 공급자를 비우는 것은 거부되지 않습니다. [SSO](/docs/identity/sso#프로젝트에-sso-필수-지정) 를 참조하십시오.
- **제대로 동작하는 메일 서버가 없어도 로그인 페이지에 이메일 로그인 링크가 표시됩니다.** 업그레이드 후 자체 호스팅 서버의 로그인 페이지에 **로그인 링크를 이메일로 받기**가 표시되어, 비밀번호 대신 이메일로 받은 링크로 로그인할 수 있습니다. 제대로 동작하는 메일 서버가 없는 서버에도 계속 표시되며, 이메일은 도착하지 않습니다. 페이지에서 없애려면 **관리자 대시보드 > 설정 > 인증**에서 **이메일로 보낸 링크로 로그인 허용**을 끄십시오. [이메일로 받은 링크로 로그인](/docs/introduction/your-account#이메일로-받은-링크로-로그인) 을 참조하십시오.
- **읽을 수 없는 레코드는 더 이상 변경하거나 삭제할 수 없으며, 아무것에도 도달하지 않는 ID 기반 변경은 그 사실을 알려 줍니다.** 대시보드, API, Terraform, MCP 도구, 워크플로에서의 변경이나 삭제는 이제 호출자가 읽을 수 있는 레코드에만 도달하며, 다른 레코드를 통해 읽는 레코드에는 호출자가 읽을 수 있는 레코드를 통해서만 도달합니다. OneUptime이 제공하는 역할은 예전처럼 동작합니다. 어떤 종류의 레코드를 변경하거나 삭제할 수 있는 역할은 모두 그것을 읽을 수 있고, 알림 역할은 여전히 알림이 어느 인시던트에 연결되어 있는지 볼 수 있으며, 텔레메트리 역할은 여전히 메트릭 파이프라인의 규칙과 소스 맵을 읽을 수 있고, 모두 여전히 자신에게 보낸 알림의 로그를 읽을 수 있습니다. 바뀌는 것은 개별 권한으로 구성한 사용자 지정 역할과 API 키입니다.
  - 어떤 종류의 레코드를 변경하거나 삭제할 권한에는 그것을 읽을 권한이 필요합니다. 인시던트를 읽을 권한이 없는 `EditProjectIncident` 는 어떤 인시던트도 변경하지 않습니다. 읽기가 일부 라벨이나 일부 소유자로 제한된 역할은 변경이나 삭제 권한이 아무리 넓어도 그 레코드만 변경하고 삭제하며, 읽기에 대한 차단은 변경과 삭제도 없앱니다.
  - 다른 레코드를 통해 읽는 레코드(인시던트나 경고의 노트, 상태 페이지의 공지와 도메인, 온콜 정책의 에스컬레이션 규칙 등)에는 그 다른 레코드를 읽을 권한이 필요합니다. 인시던트를 읽을 권한이 없는 `ReadIncidentInternalNote` 는 예전에는 모든 인시던트의 노트에 도달했지만, 이제 어떤 노트에도 도달하지 않습니다. 인시던트 읽기에 대한 라벨 기반 차단은 그 라벨이 있는 인시던트의 노트를 제외합니다.
  - ID로 레코드를 변경하거나 삭제하는 것(`PUT` 또는 `DELETE /api/<resource>/<id>`, 그리고 경로 `update-item` 과 `delete-item`)은 레코드가 없거나 호출자가 읽을 수 없으면 `404` 를, 호출자가 읽을 수는 있지만 변경할 수 없으면 `422` 를 반환합니다. 예전에는 삭제가 아무것도 삭제하지 않고 `200` 을 반환했고, 업데이트는 두 경우 모두 `422` 를 반환했습니다. Terraform은 destroy 중의 `404` 를 이미 삭제된 것으로 읽습니다.

  사용자 지정 역할이나 API 키에는 변경이나 삭제 권한마다 읽기 권한을, 노트나 공지의 권한에는 부모의 읽기 권한을 함께 주십시오. 프로젝트 관리자가 있는 API 키는 이제 이미 변경할 수 있던 프로젝트의 SSO와 OIDC 공급자도 읽습니다. [읽을 수 없는 레코드의 변경이나 삭제](/docs/api-reference/api-reference#읽을-수-없는-레코드의-변경과-삭제) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **다른 레코드를 통해 읽는 레코드는 생성자가 읽을 수 있는 레코드 아래에만 생성됩니다.** 인시던트, 경고, 에피소드, 유지 관리 이벤트의 노트, 상태 타임라인, 피드, 상태 페이지의 공지, 도메인, 그룹, 소유자, 온콜 정책의 에스컬레이션 규칙 등 다른 레코드를 통해 읽는 레코드는, 대시보드, API, Terraform, MCP 도구 어디에서든 호출자가 읽을 수 있는 레코드 아래에만 생성됩니다. 판단은 읽기와 같은 규칙을 따릅니다. 호출자의 읽기 권한이 도달하는 라벨이나 소유자에서 읽기에 대한 라벨 기반 차단이 없애는 것을 뺀 것입니다. 호출자가 읽을 수 없는 레코드는 없는 것처럼, 필드와 ID를 알려 주는 `400` 으로 거부되며, 아무것도 기록되지 않습니다. 비공개 인시던트, 경고, 에피소드는 직접 또는 팀을 통한 소유자와 프로젝트 소유자 및 프로젝트 관리자에게서만 이것들을 받습니다. 공지는 호출자가 읽을 수 있는 상태 페이지(그 모든 페이지)에만 생성되며, 상태 페이지를 읽을 권한이 일부에만 도달하는 호출자는 적어도 하나를 지정합니다. OneUptime이 제공하는 역할은 예전처럼 동작하며, 생성 위치의 레코드를 프로젝트 전체에서 읽는 사용자 지정 역할이나 API 키도 마찬가지입니다. 바뀌는 것은 개별 권한으로 구성한 것입니다. 인시던트를 읽을 권한이 없는 `CreateIncidentInternalNote` 는 예전에는 어떤 인시던트에도 노트를 추가할 수 있었지만 이제 노트를 생성하지 않으며, 일부 라벨이나 **소유** 범위로 제한된 `ReadProjectIncident` 가 있으면 그 인시던트에만 노트를 추가합니다. 모니터의 상태 타임라인도 같은 규칙을 따릅니다. 누군가 선언하거나 변경한 인시던트는 그 사람이 읽을 수 있는 모니터의 상태를 바꾸고, 나머지는 그대로 둡니다. 사용자 지정 역할이나 API 키에는 이 생성 권한마다 생성 위치의 레코드를 읽을 권한을 함께 주십시오. [요청이 지정하는 레코드](/docs/api-reference/api-reference#요청이-지정하는-레코드) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **다른 레코드 아래로 옮기거나 목록에 레코드를 더할 때는 변경하는 사람이 읽을 수 있는 레코드만 대상이 되며, 라벨이나 소유 범위로 제한된 만들기 권한은 만드는 레코드에도 적용됩니다.** 다른 레코드를 통해 읽는 레코드를 옮기는 변경(더 많은 상태 페이지에 게시하는 공지, 다른 서비스로 옮기는 규칙)은 생성과 같은 규칙을 따릅니다. 부모로 추가하는 각 레코드는 호출자가 읽을 수 있는 것이어야 하며, 그렇지 않으면 변경은 필드와 ID를 알려 주는 `400` 으로 거부되고 아무것도 기록되지 않습니다. 생성이나 변경이 나열하는 레코드(인시던트의 모니터, 경고의 서비스, 유지 관리 이벤트의 상태 페이지)는, 호출자에게 그 종류의 레코드를 읽을 권한이 있으면 그 권한을, 어떤 경우든 읽기에 대한 라벨 기반 차단을 따릅니다. 변경이 부모나 목록으로 그대로 두는 것은 다시 검사하지 않습니다. 라벨로 제한된 만들기 권한은, 같은 종류의 레코드를 만드는 다른 권한이 프로젝트 전체에 도달하지 않는 한, 그 라벨 중 하나가 있는 레코드(자체 라벨이 없는 레코드라면 라벨이 있는 레코드 아래의 레코드)만 만들며, 만들기 권한에 대한 라벨 기반 차단은 그 라벨 중 하나가 있는 레코드를 거부합니다. 둘 다 라벨을 알려 주는 `422` 로 거부됩니다. **소유** 범위의 만들기 권한은 모니터, 상태 페이지, 그 밖에 자체 소유자가 있는 레코드를 그 소유자가 되는 사람을 위해서만 만들며, 노트는 그 사람이나 그 사람의 팀이 소유한 인시던트에만 만듭니다. 권한이 프로젝트 전체에 도달하는 역할과 API 키는 예전처럼 동작합니다. 라벨로 제한된 역할에는 만드는 모든 레코드에 그 라벨 중 하나를 붙이십시오. 모니터, 인시던트, 경고, 유지 관리 이벤트, 상태 페이지, 템플릿을 생성할 때 고른 소유자와, 온콜 정책을 생성할 때 고른 첫 에스컬레이션 규칙은, 생성자의 읽기가 새 레코드에 도달하지 않아도 생성자를 위해 추가됩니다. 추가할 권한이 도달하지 않는 선택(예: 새 레코드에 없는 라벨로 제한된 경우)은 생성을 거부시키며, 아무것도 저장되지 않습니다. [요청이 지정하는 레코드](/docs/api-reference/api-reference#요청이-지정하는-레코드) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **쓰기가 지정하는 레코드 하나와 레코드 라벨의 변경도 호출자의 권한을 따릅니다.** 생성이나 변경이 자체 필드에서 지정하는 레코드 하나(경고의 모니터, 상태 페이지 리소스가 보여 주는 모니터, 비용 예산의 서비스, 런북 실행이 연결된 인시던트)는 두 이름 중 어느 것으로 지정하든 쓰기가 나열하는 레코드와 같은 규칙을 따릅니다. 그 종류의 레코드를 읽을 호출자 권한 밖에 있거나, 읽기에 대한 차단이 없애는 라벨을 가진 레코드는 필드와 ID를 알려 주는 `400` 으로 거부되며, 아무것도 기록되지 않습니다. 변경은 다른 레코드를 지정할 때만 이를 검사합니다. OneUptime의 전역 프로브와 AI 에이전트는 계속 모든 프로젝트에 열려 있습니다. 서비스가 호출자를 위해 채우는 레코드(인시던트 템플릿이 그 템플릿으로 선언한 인시던트에 추가하는 모니터, 상태 페이지, 온콜 정책)도 무엇이든 저장되기 전, 인시던트가 번호를 받기 전에 같은 방식으로 검사합니다. 레코드가 가진 라벨의 변경은 그 레코드를 변경할 호출자 권한 안에 머무릅니다. 권한이 라벨로 제한되어 있으면 레코드는 그 라벨 중 하나를 유지하고, 레코드 변경에 대한 라벨 기반 차단은 그 라벨 중 하나를 붙이는 것을 거부합니다. 둘 다 라벨을 알려 주는 `422` 로 거부됩니다. 만들기 권한이 자신이 소유한 것에만 도달하는 생성자는 저장 직후, 레코드에 다른 일이 일어나기 전에 소유자가 되며, 그것이 실패하면 레코드가 다시 제거되고 생성은 `500` 으로 거부됩니다. 모니터, 인시던트, 경고, 유지 관리 이벤트와 그 템플릿의 소유자는 이제 상태 페이지와 서비스의 소유자처럼 소유한 레코드를 통해 읽습니다. 권한이 프로젝트 전체에 도달하는 역할과 API 키는 예전처럼 동작합니다. 라벨로 제한된 사용자 지정 역할이나 API 키에는 그것이 지정하는 레코드의 읽기 권한을 주십시오. [요청이 지정하는 레코드](/docs/api-reference/api-reference#요청이-지정하는-레코드) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **구독, 규칙의 Run Now, LLM 공급자 목록, AI 명령 계획의 승인이 도달하는 범위는 허용된 범위 안에 머무릅니다.**
  - 상태 페이지 구독은 자기 상태 페이지의 리소스만 지정합니다. 상태 페이지에서의 가입이나 변경은 페이지가 보여 주는 리소스만 지정하므로 모니터가 보관된 리소스는 지정하지 않으며, 팀, API 키, 워크플로가 하는 생성이나 변경은 구독자 페이지의 리소스만 지정합니다. 그 밖의 리소스는 존재하지 않는 리소스처럼 필드와 ID를 알려 주는 `400` 으로 거부됩니다. 변경은 추가하는 리소스에 대해서만 확인하므로, 구독은 이미 지정한 것을 유지합니다. 이전에 저장된, 다른 페이지의 리소스를 지정하는 구독은 그대로 남습니다. 늘 그랬듯이 자기 페이지의 리소스를 통해서만 이벤트 알림을 받습니다.
  - 네트워크의 사이트 할당, 디바이스 라벨, 자동 가져오기 규칙의 **지금 실행** 에는 다른 모든 규칙의 **지금 실행** 처럼 프로젝트 전체에 도달하는 권한이 필요합니다. 규칙 편집과 `EditNetworkDevice`, 자동 가져오기 규칙이라면 `CreateNetworkDevice`, 규칙에 모니터 템플릿이 있으면 `CreateProjectMonitor` 입니다. 라벨이나 소유 리소스로 제한된 권한은 `422` 로 거부되며, 실행이 바꾸는 리소스에 대한 팀의 라벨 기반 차단도 모든 규칙의 **지금 실행** 에서 마찬가지로 거부됩니다. 실행이 그 라벨을 가진 리소스도 바꾸게 되기 때문입니다. 규칙을 실행하는 역할이나 API 키에는 이 권한들을 프로젝트의 모든 리소스를 범위로 하여 주십시오.
  - LLM 공급자는 프로젝트의 설정을 읽을 수 있는 프로젝트 구성원(`ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer`, `SettingsAdmin`, `SettingsMember`, `SettingsViewer`, `ReadProjectLlm`)만 읽습니다. 로그인하지 않은 요청은 `401` 을 받습니다. **프로젝트 설정 → AI → LLM 공급자** 의 전역 LLM 공급자 목록은 로그인한 누구에게나 이름, 설명, 가격을 보여 줍니다.
  - SSH 명령이 있는 AI 명령 계획을 승인하려면 런북 단계에서 자격 증명을 지정할 때처럼 런북 자격 증명을 읽을 권한(`ReadRunbookCredential`, 또는 `ProjectOwner` 나 `ProjectAdmin`)이 필요합니다. 이 권한이 없으면 승인은 `422` 로 거부되고 아무것도 실행되지 않습니다. OneUptime AI가 묻지 않고 명령을 실행하게 하는 자동 해결 규칙(OneUptime AI의 명령 구성, **승인 없이 수정**, 명령 허용 목록)을 저장하려면, 저장으로 그것이 켜지거나(그런 규칙을 켜는 경우 포함) 허용 목록 패턴이나 Runner가 추가될 때 같은 권한이 필요합니다. 이미 그렇게 실행되는 규칙은 계속 실행되며, 범위를 좁히거나 그것을 끄는 데는 더 필요한 것이 없습니다. SSH 자격 증명을 가진 Runner에서 **AI 해결 명령 실행** 을 켜려면 같은 권한이 필요합니다. 이미 그것을 실행하는 Runner는 계속 실행합니다. `ProjectMember` 와 런북 역할은 팀에 `ReadRunbookCredential` 이 추가되면 그런 계획을 승인합니다.
  [구독자가 리소스와 이벤트 유형을 고르게 하기](/docs/status-pages/subscribers#구독자가-리소스와-이벤트-유형을-고르게-하기), [기존 리소스에 규칙 실행](/docs/configuration/run-rules-now#시작하기-전에), [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **리소스의 소유자와 자격 증명을 담은 설정은 그것을 읽을 수 있는 사람만 지정할 수 있습니다.** 모든 리소스(온콜 정책과 스케줄, 모니터 그룹, 대시보드, 수신 전화 정책, 워크플로, 런북, 프로브, 호스트와 클러스터, SLO 등)의 소유자는 이제 모니터, 상태 페이지, 서비스의 소유자처럼 소유한 리소스를 통해 나열, 읽기, 추가, 제거됩니다. 라벨로 제한된 역할이나 API 키는 그 라벨을 가진 리소스의 소유자에 도달하고, 리소스 읽기에 대한 라벨 기반 차단은 그 소유자를 제외하며, 소유자에만 대한 권한은 어떤 소유자에도 도달하지 않습니다. 수신 전화 정책의 소유자는 이제 온콜 역할 대신 정책 자체의 역할(`SettingsAdmin`, `SettingsMember`, `SettingsViewer`)을 따릅니다. SMTP 서버, 통화 및 SMS 공급자, 런북 자격 증명, SNMP 자격 증명, 화상 통화 연결, API 키를 지정하는 생성이나 변경(상태 페이지의 SMTP 서버나 통화 및 SMS 공급자, 수신 전화 정책의 공급자, Kubernetes 클러스터가 OneUptime AI에 주는 자격 증명, 네트워크 디바이스나 사이트의 SNMP 자격 증명, 화상 통화의 연결, API 키 권한의 키, 런북의 SSH 및 Kubernetes 단계의 자격 증명)에는 그 종류의 설정을 읽을 권한이 필요하며, 없으면 필드와 ID를 알려 주는 `400` 으로 거부됩니다. 레코드가 이미 지정한 설정을 유지하는 변경은 검사하지 않습니다. `StatusPageAdmin` 처럼 상태 페이지는 편집하지만 프로젝트의 SMTP 서버나 통화 및 SMS 공급자를 읽을 수 없는 역할은 더 이상 상태 페이지에 그것을 고르지 못합니다. 런북 작성자가 단계에서 자격 증명을 지정하려면 `ReadRunbookCredential` 이 필요합니다. 구매할 번호를 검색하는 것과 통화 및 SMS 공급자가 소유한 번호를 나열하는 것에는 지정한 공급자에 대해 같은 읽기 권한이 필요합니다. 프로젝트를 어디서 구매했는지(리셀러, 리셀러 요금제, 라이선스)는 OneUptime만 설정합니다. `resellerId`, `resellerPlanId`, `resellerLicenseId` 나 그 관계를 보내는 프로젝트 생성은, 그 값들의 변경이 이미 그랬던 것처럼 필드를 알려 주는 `400` 으로 거부됩니다. [요청이 지정하는 레코드](/docs/api-reference/api-reference#요청이-지정하는-레코드) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **소유자 추가와 제거는 `Owned` 범위를 따릅니다.** 리소스의 소유자를 추가하고 제거하는 권한(`MonitorAdmin`, `MonitorMember`, `ProjectMember` 등, 팀에 직접 또는 사용자 정의 역할을 통해 부여된 것)이 `Owned` 범위로 제한되어 있으면, 이제 그 권한은 해당 구성원이나 그 팀이 소유한 리소스에서만 소유자를 추가하고 제거합니다. 다른 리소스를 얼마나 더 읽을 수 있든 마찬가지입니다. 이전에는 읽을 수 있는 모든 리소스의 소유자에 닿았습니다. 소유자는 여전히 리소스를 통해 읽으며, 프로젝트 전체에 대한 권한, API 키, 워크플로 단계는 어떤 소유자든 추가하고 제거합니다. 소유하지 않은 리소스의 소유자를 관리하는 사람에게는 그 권한을 프로젝트 전체로, 또는 라벨로 제한해 부여하십시오. [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **소유자가 있는 모든 리소스를 `Owned` 범위가 좁힙니다.** 모니터 그룹, 온콜 스케줄, 경고와 인시던트의 에피소드, 수신 통화 정책, 인시던트와 유지 관리 템플릿, 프로브, Runner, AI 에이전트에도 소유자가 있으며, `Owned` 범위로 제한된 권한(`MonitorAdmin`, `OnCallMember`, `ProjectMember` 등)은 이제 해당 구성원이나 그 팀이 소유한 것만 변경하고 삭제하며, 소유자도 그것들에서만 추가하고 제거합니다. 그중 하나에 속한 것도 함께 따릅니다. 스케줄의 레이어, 그 안의 사람들과 공유 캘린더 링크, 수신 통화 정책의 에스컬레이션 규칙, 에피소드의 메모, 상태 변경, 역할 구성원, 모니터 그룹에 든 모니터가 그렇습니다. 인시던트와 경고는 하나씩이든 여러 개를 한꺼번에든, 그 사람이나 그 팀이 소유한 것만 에피소드에 추가됩니다. 모니터 그룹, 에피소드, 수신 통화 정책은 소유한 것만 읽게 되었고, 프로브, Runner, AI 에이전트, 온콜 스케줄, 템플릿은 고를 수 있도록 여전히 모두 읽습니다. 다만 Runner의 키는 소유한 경우에만 보입니다. `Owned` 범위로 제한된 권한으로 그중 하나를 만든 사람은 그 소유자가 됩니다. 아무도 소유하지 않은 것은 프로젝트 전체에 대한 권한으로만 변경되므로, 팀이 맡은 것에는 그 팀을 소유자로 지정하십시오. 그룹화 규칙이 여는 에피소드는 그 규칙의 에피소드 소유자를 가집니다. [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **모든 부여와 범위는 도달하는 곳을 좁히며, 읽을 수 없는 레코드를 ID로 읽으면 `404` 가 반환됩니다.** 같은 규칙이 이제 아직 닿지 않던 곳에도 적용됩니다.
  - ID로 레코드 하나를 읽으면(`POST /api/<resource>/<id>/get-item`) 레코드가 없거나, 다른 프로젝트에 있거나, 호출자가 읽을 수 없을 때 `404` 를 반환합니다. ID 기반 변경이나 삭제가 이미 그렇듯이 어느 경우든 같은 응답입니다. 예전에는 빈 본문과 함께 `200` 을 반환했습니다. 대시보드는 그런 레코드를 예전처럼 찾을 수 없는 것으로 표시합니다. MCP 도구는 목록 도구를 안내하는 찾을 수 없음 오류로 응답하고, CLI는 코드 `3` 으로 종료합니다. Terraform 공급자는 새로 고칠 때 더 이상 읽을 수 없는 리소스를 상태에서 제거하고, 다음 계획에서 그것을 다시 생성합니다. Terraform이 쓰는 API 키에는 관리하는 모든 리소스를 읽을 권한과 라벨을 주십시오([문제 해결](/docs/terraform/troubleshooting#리소스가-state에서-사라지고-다음-apply가-다시-만듦) 참조).
  - 라벨로 제한된 **All Operational Resources** 권한(`ReadAllOperationalResources`, `EditAllOperationalResources`, `DeleteAllOperationalResources`)은 라벨과 관계없이 프로젝트의 모든 모니터, 인시던트, 상태 페이지와 그 밖의 운영 리소스에 도달했습니다. 이제는 같은 라벨로 제한된 각 리소스 자체의 권한처럼 그 라벨 중 하나를 가진 리소스에 도달하며, 그 권한에 대한 라벨 기반 차단은 그 라벨을 가진 리소스를 부여 범위에서 뺍니다. 모든 리소스가 필요한 팀이나 API 키는 이 권한을 **전체** 범위로 가집니다.
  - 역할이 **소유** 범위로만 인시던트를 읽을 수 있다면, 인시던트를 통해 읽는 레코드(노트, 상태 타임라인, 피드 등)는 레코드 자체에 대한 권한의 범위와 관계없이 읽기, 변경, 삭제 모두에서 그 역할의 사람이나 그 팀이 소유한 인시던트의 것입니다. 경고, 에피소드, 예정된 유지 관리, 모니터, 온콜 정책, 상태 페이지 등 다른 레코드를 그것을 통해 읽는 모든 레코드도 마찬가지입니다. 에피소드의 노트나 상태 페이지의 공지는 예전에는 모든 에피소드나 상태 페이지의 것에 도달했습니다.
  - 텔레메트리(로그, 트레이스, 메트릭, 예외, 프로파일, 세션 재생) 삭제는 호출자가 텔레메트리를 읽고 삭제할 수도 있는 리소스에서 라벨 기반 차단이 없애는 것을 뺀 범위에 머무르며, 한 번에 한 프로젝트에서 이루어집니다. 호출자의 모든 프로젝트에 걸친 요청은 거부됩니다. 아무것에도 도달하지 않는 ID 기반의 한 행 삭제는 `404` 를, 호출자가 행을 읽을 수는 있지만 삭제할 수 없으면 `422` 를 반환합니다.
  - 상태 페이지의 SAML과 OIDC 로그인 공급자는 `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `Viewer` 와 **Read Status Page SSO** 및 **Read Status Page OIDC** 권한이 읽으며, 상태 페이지를 읽을 수 있는 모든 구성원이 읽는 것은 아닙니다. 상태 페이지 자체의 로그인 페이지에는 영향이 없습니다.

  [ID로 레코드 하나 읽기](/docs/api-reference/api-reference#id로-레코드-하나-읽기) 와 [사용자, 팀 및 권한](/docs/permissions/index) 을 참조하십시오.
- **Runbook Member는 런북을 실행하며 만들지 않습니다.** `RunbookMember` 는 편집은 못 해도 런북, Runner, 그 소유자를 만들고 삭제할 수 있었습니다. 이제는 런북과 그 실행을 열고 실행하며(실행 시작, 단계 완료나 건너뛰기, 취소), 그중 어느 것도 만들거나 바꾸거나 삭제하지 않습니다. 런북을 만드는 사람에게는 `RunbookAdmin` 을 주십시오. 역할은 또한 그 역할 자체의 부여로 읽은, 라벨과 소유 범위가 도달하는 런북만 실행합니다. 예전에는 일부 라벨로 제한된 `RunbookMember` 가 런북 페이지, 그 API, 해결 제안 승인을 통해 프로젝트의 모든 런북을 실행할 수 있었습니다. 런북을 실행할 수 없는 사람에게는 **지금 실행** 이 잠기고, 툴팁에 이유가 표시됩니다. `WorkflowMember` 는 더 이상 워크플로의 소유자를 추가하거나 제거하지 않습니다. [권한](/docs/runbooks/configuration#권한) 을 참조하십시오.
- **결제 역할은 이름 그대로의 일을 합니다.** `BillingViewer` 는 프로젝트의 결제 페이지와 레코드(요금제와 구독, 청구서, 사용량, 잔액, AI 크레딧, 결제 수단, 결제 연락처)를 읽으며 아무것도 바꾸지 않습니다. `BillingMember` 는 청구서도 내려받고 결제 연락처를 바꾸며, `BillingAdmin` 은 `BillingMember` 가 하는 일을 하고 SMS, 전화, WhatsApp, Telegram을 켜고 끕니다. 예전에는 `BillingViewer` 나 `BillingMember` 만 가진 팀이나 API 키는 이 중 아무것도 읽을 수 없었고, 결제 페이지는 소유자를 제외한 모두에게 실패했습니다. **Manage Billing** 은 이제 청구서를 읽고 결제하는 일도 합니다. 요금제, 결제 수단, 잔액을 바꾸고 청구서를 결제하려면 여전히 `ProjectOwner` 나 **Manage Billing** 이 필요합니다. 다른 모든 사람에게는 이 버튼들이 잠기며, 누가 할 수 있는지 표시됩니다.
- **소유자에게 가는 이메일은 팀 차단을 따릅니다.** 프로젝트 소유자가 받는 이메일(요금제 변경, 요금제에 따른 중단, AI 한도와 크레딧, 잔액 부족)은 `ProjectOwner` 를 가진 구성원에게 가며, 팀이 그것을 차단한 사람에게는 더 이상 가지 않습니다. 대기 중인 초대는 구성원 자격이 아닙니다.
- **모든 역할의 설명이 그 역할이 하는 일을 말합니다.** 역할 선택기의 설명을 각 역할의 권한과 대조했습니다. 역할이 실제로 하는 것보다 많은 것을 약속하던 설명(`SettingsAdmin` 의 API 키, 팀, 라벨, SSO, 도메인, `TelemetryAdmin` 의 파이프라인과 수집 키, `MonitorAdmin` 의 프로브와 비밀, `StatusPageAdmin` 의 SSO)은 이제 역할이 하는 일을 말하고, `ProjectMember` 의 "can view most resources"처럼 너무 적게 말하던 설명은 역할이 바꾸는 것을 말합니다. 다른 어떤 역할도 할 수 있던 일을 잃지 않았습니다. 잃은 것은 위의 `RunbookMember` 와 `WorkflowMember` 뿐입니다. **Create Team** 은 더 이상 `ProjectMember`, `SettingsAdmin`, `SettingsMember` 에 제시되지 않습니다. 팀 이름에는 `ProjectAdmin` 이나 **Create Team** 이 필요하므로, 이 역할들은 팀을 만들 수 없었습니다.
- **완료되지 않은 Slack, Microsoft Teams, GitHub 연결은 시작한 페이지에서 이유를 알려 줍니다.** 완료 중에 실패한 연결(Slack이 거부한 토큰 교환, 실패한 읽기나 쓰기)은 브라우저를 아무 응답 없이 기다리게 둘 수 있었습니다. 거부된 Slack이나 GitHub 연결은 빈 오류 페이지로 끝났고, Microsoft Teams와 GitHub 연결은 Microsoft나 GitHub가 응답한 내용을 그대로 보여 줄 수 있었습니다. 이제 브라우저는 항상 연결을 시작한 페이지(프로젝트 설정이나 자신의 사용자 설정의 Slack 또는 Microsoft Teams, 코드 저장소의 GitHub)로 돌아가며, 그 페이지가 연결되지 않았다는 사실과 이유를 사용자의 언어로 알려 주고, 바로 그 자리에 연결 버튼을 보여 줍니다. 공급자가 응답한 내용은 서버 로그에만 남습니다. 더 이상 쓸 수 없는 링크는 `/dashboard/connect-return` 으로 가며, 여기서 열려 있는 프로젝트에서 공급자 페이지를 엽니다. 설정할 것은 없습니다. Slack 앱, Microsoft 앱 등록, GitHub App의 리디렉션 URL은 그대로입니다. [Slack](/docs/self-hosted/slack-integration#문제-해결), [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#연결이-완료되지-않음), [GitHub](/docs/self-hosted/github-integration#문제-해결) 을 참조하십시오.
- **서버 관리자는 프로젝트 안에서 어떤 요금제에도 묶이지 않습니다.** 결제가 켜진 곳에서는 서버 관리자가 API 자체의 경로로 프로젝트 안에서 한 요청(테스트 알림, GitHub 연결 시작)은 프로젝트의 요금제에 묶였지만, 레코드 생성은 묶이지 않았습니다. 이제는 어디서나 하나의 규칙이 적용됩니다. 프로젝트 안에서 작업하는 서버 관리자는 어떤 요금제에도 묶이지 않고, 그 밖의 모든 사람은 프로젝트의 요금제에 묶입니다. 결제가 꺼진 설치(자체 호스팅의 기본값)에서는 달라지는 것이 없습니다.
- **상태를 바꾸는 데는 상태 타임라인의 권한만 필요합니다.** 인시던트, 경고, 에피소드, 유지 관리 이벤트는 상태를, 모니터는 상태값을 상태 타임라인의 새 행으로 바꾸며, 그 뒤 레코드가 새 상태를 갖습니다. 이 두 번째 쓰기는 사용자 자신의 권한으로 이루어졌기 때문에, **Create Incident State Timeline** 은 있지만 **Edit Incident** 는 없는 사용자 지정 역할(또는 **Edit Incident** 에 차단이 있는 팀)은 변경이 타임라인에 기록되어도 인시던트에서는 거부되어 인시던트가 예전 상태로 남았습니다. 이제는 타임라인 행이 허용되면 OneUptime이 직접 레코드의 상태를 쓰므로, 그런 역할도 상태를 바꿉니다. 팀이 상태를 바꾸지 못하게 하려고 편집에 대한 차단을 쓰고 있었다면, 대신 상태 타임라인의 만들기 권한을 차단하십시오. 변경과 함께 게시하는 노트에는 여전히 노트 자체의 권한이 필요합니다. 시작한 뒤 실패한 상태 변경도 더 이상 같은 레코드의 다음 변경을 붙잡지 않습니다. 다음 변경은 바로 진행되며, 예전에는 약 10초를 기다린 뒤 두 변경이 엇갈리지 않게 하는 잠금 없이 진행했습니다. [상태 바꾸기](/docs/permissions/index#상태-변경) 를 참조하십시오.
- **인시던트를 선언하면서 경고를 인지하는 데 필요한 것은 다른 곳에서 경고를 인지하는 데 필요한 것과 같습니다.** 경고를 인지하는 확인란을 선택한 채로 경고에서 인시던트를 선언하면(API에서는 `acknowledgeAlertsToLink`), 인지하는 경고마다 **Create Alert State Timeline** 에 더해 **Edit Alert** 가 필요해서, 같은 경고를 각 페이지에서 하나씩 인지할 때보다 더 많은 것을 요구했습니다. 이제는 경고 페이지에서처럼 라벨, 소유자, 각 경고의 공개 범위로 좁혀진 **Create Alert State Timeline** 만 필요합니다. 따라서 이 권한은 있지만 **Edit Alert** 는 없는 사용자 지정 역할(또는 **Edit Alert** 에 차단이 있는 팀)도 선언하면서 경고를 인지합니다. **Create Alert State Timeline** 에 대한 차단은 여전히 팀이 이를 하지 못하게 하며, 기본 제공 역할에는 달라지는 것이 없습니다. 대시보드의 확인란도 같은 것을 요구하며, Terraform은 경고에서 인시던트를 선언하지 않으므로 그쪽은 바뀌지 않습니다. [선언하면서 경고 인지하기](/docs/incidents/linked-alerts#선언하면서-경고-인지하기) 를 참조하십시오.
- **수신 전화 정책의 전화번호는 정책의 역할을 따릅니다.** 번호 조회(`POST /api/notification/phone-number/search` 와 `/list-owned`)에는 수신 전화 정책을 읽을 권한과 통화 및 SMS 구성을 읽을 권한이 필요합니다. 그래서 이제 **뷰어** 와 **Settings** 역할이 번호를 조회할 수 있으며, **Read Incoming Call Policy** 만 가진 사용자 지정 역할은 예전에는 들어간 뒤 구성을 찾을 수 없다는 말을 들었지만 이제 "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings."로 거부됩니다. 번호 구매, 연결, 해제(`/purchase`, `/assign-existing`, `/release`)에는 수신 전화 정책을 편집할 권한이 필요하며, 이제 **설정 관리자** 와 **설정 구성원** 이 정책 자체에서처럼 여기서도 그 권한을 가집니다. 어느 한 권한에 대한 팀의 라벨 없는 차단은 예전에는 무시되었지만 이제 그 권한을 없앱니다. 대시보드의 **전화번호 추가** 와 **해제** 버튼은 API가 거부할 사람에게도 잠긴 채로 화면에 남습니다. 번호 구매는 여전히 사용자 자신의 Twilio 계정에 청구되며, 결제 권한은 필요 없습니다. Terraform은 전화번호를 관리하지 않으므로 그쪽은 바뀌지 않습니다. [전화번호를 추가하고 해제할 수 있는 사람](/docs/on-call/incoming-call-policy#전화번호를-추가하고-해제할-수-있는-사람) 을 참조하십시오.
- **Slack과 Microsoft Teams 양식은 그것을 쓰는 OneUptime 구성원으로 동작합니다.** Slack의 `/incident` 와 `/maintenance`, Microsoft Teams의 `create incident` 와 `create maintenance` 카드, **Execute On-Call Policy** 선택기는 프로젝트의 모든 심각도, 모니터, 모니터 상태, 온콜 정책, 라벨을 나열했으며, Slack의 `/incident` 는 연결 여부와 관계없이 작업 공간의 누구에게나 열려 있었습니다. 이제는 채팅 계정을 OneUptime에 연결하지 않은 사람에게 연결하도록 요청하고, 인시던트를 선언하거나 이벤트를 만들거나 정책을 실행할 수 없는 사람에게는 양식이 열리기 전에 그 사실을 알리며, 각 목록에는 그 구성원이 읽을 수 있는 것만 담고, 제출은 구성원 자신의 권한으로 이루어집니다. 그 구성원이 읽을 수 없는 레코드나 다른 프로젝트의 레코드는 프로젝트에 없는 레코드처럼 거부되며, 아무것도 만들어지지 않습니다. Teams의 모니터와 온콜 정책 보기도 구성원으로서 읽으며, 카드에서 정책을 에스컬레이션하려면 정책을 실행할 권한이 필요합니다. 연결된 계정 없이 Slack에서 선언하는 것을 되살리는 프로젝트 설정은 없습니다. REST API와 Terraform은 바뀌지 않습니다. [Slack](/docs/workspace-connections/slack#slack-에서-인시던트와-유지-관리-만들기) 과 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-에서-인시던트와-유지-관리-만들기) 를 참조하십시오.
- **Slack과 Microsoft Teams 버튼은 그것을 누른 OneUptime 구성원으로 동작합니다.** 인시던트, 경고, 에피소드, 유지 관리 이벤트의 **Acknowledge**, **Resolve**, **Change State**, **Mark as Ongoing**, **Mark as Complete**, **Add Note**, **Execute On-Call Policy** 와 반응으로 메시지에서 저장하는 노트는, 이제 같은 동작에 대해 대시보드가 하는 것과 같은 변경을 구성원 자신의 권한으로 하며, 그 구성원이 한 것으로 기록합니다. OneUptime에서 그 변경을 할 수 없는 구성원, 구성원의 라벨 밖이나 다른 프로젝트의 레코드, 프로젝트의 요금제에 포함되지 않는 변경은 거부되며, 아무것도 바뀌지 않습니다. Microsoft Teams의 **Acknowledge** 와 **Resolve** 에는 인시던트나 경고를 편집할 권한이 필요했지만, 대시보드의 상태 패널처럼 이제는 상태를 바꿀 권한(**Create Incident State Timeline**, **Create Alert State Timeline**)이 필요합니다. 둘 중 하나만 가진 사용자 지정 역할을 검토하십시오. **Change State** 는 구성원이 읽을 수 있는 상태만 나열합니다. Teams의 **Escalate** 는 카드가 다루는 인시던트, 경고, 에피소드에 대해 정책을 실행하며, 그중 어느 것도 다루지 않는 카드에는 대신 응답을 보냅니다. 보관된 온콜 정책을 실행해도, 레코드의 **온콜 정책 실행** 에서든 API에서든 아무도 호출하지 않으며, 실행 로그에 그 이유가 기록됩니다. 그런 정책으로 인시던트를 선언할 때 이미 그랬던 것과 같습니다. [Slack](/docs/workspace-connections/slack#slack-에서-인시던트-경고-이벤트-조치하기) 과 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-에서-인시던트-경고-이벤트-조치하기) 를 참조하십시오.
- **Ask AI의 동작은 질문한 사람으로 이루어집니다.** Ask AI에서 인시던트나 경고를 인지하거나 해결하는 것, 온콜 정책으로 호출하는 것, 런북을 실행하는 것, 인시던트의 심각도를 바꾸는 것, AI 조사를 시작하는 것, 저장소에 코드를 쓰는 것은, 이제 같은 동작에 대해 대시보드가 하는 것과 같은 변경을 질문한 사람 자신의 권한, 라벨, 소유자로 하며, 그 사람이 한 것으로 기록합니다. 인지와 해결에는 인시던트나 경고를 편집할 권한이 필요했지만, 대시보드의 상태 패널처럼 이제는 상태를 바꿀 권한(**Create Incident State Timeline**, **Create Alert State Timeline**)이 필요합니다. 호출에는 인시던트를 편집할 권한이 필요했지만 이제는 온콜 정책을 실행할 권한(**Execute On-Call Policies**)이 필요하고, 런북 실행에는 런북을 편집할 권한이 필요했지만 이제는 런북 실행을 시작할 권한(**Create Runbook Execution**)이 필요합니다. 예전 권한만 있고 새 권한이 없는 사용자 지정 역할을 검토하십시오. 거부된 동작은 아무것도 바꾸지 않으며, Ask AI가 이유를 알려 줍니다. Slack과 Microsoft Teams에서의 AI 응답과 자율 AI 조사는 이 동작 중 어느 것도 하지 않습니다. [Ask AI](/docs/ai/ask-ai#작업은-사용자-본인으로-수행됩니다) 를 참조하십시오.
- **SSH 자격 증명은 런북 자격 증명을 읽을 수 있는 사람을 통해서만 OneUptime AI의 명령을 실행하는 Runner에 도달합니다.** **AI 해결 명령 실행** 이 켜진 Runner로 SSH 런북 자격 증명을 만들거나 그런 Runner를 자격 증명에 추가하려면, SSH 자격 증명을 가진 Runner에서 그 스위치를 켤 때 이미 그렇듯이 이제 런북 자격 증명을 읽을 권한(`ReadRunbookCredential`, 또는 `ProjectOwner` 나 `ProjectAdmin`)이 필요합니다. 이 권한이 없으면 저장은 Runner를 알려 주는 `422` 로 거부됩니다. 자격 증명은 업그레이드 전에 할당된 Runner를 유지하며, Runner 제거, 가지고 있는 Runner 그대로의 자격 증명 저장, Kubernetes 자격 증명에는 더 필요한 것이 없습니다. 그 권한이 없는 사람이 그런 자격 증명을 만들거나 스위치를 켜는 것은 프로젝트에서 한 번에 하나씩 저장됩니다. 다른 저장을 너무 오래 기다리거나 Valkey에 도달할 수 없는 그런 저장은 잠시 후 다시 시도하라는 `400` 으로 거부됩니다. 스위치를 바꾸지 않고 Runner를 저장하는 것(예: 설명 편집)은 누가 저장하든 기다리지 않으며 Valkey도 필요 없습니다. 워크플로의 단계는 프로젝트 관리자로 동작하지만, 런북 자격 증명이나 자격 증명을 담은 다른 설정의 읽기를 빌려 받지는 않습니다. OneUptime AI의 명령이 런북 자격 증명을 쓰게 할 단계나, SMTP 서버, 통화 및 SMS 공급자, SNMP 자격 증명, 화상 통화 연결, API 키, 런북 자격 증명을 지정하는 단계는 거부되며, 실행 로그에 그것을 읽을 수 있는 사람이 변경해야 한다고 기록됩니다. 14.0.26부터 14.0.31까지에서 업그레이드하는 경우: 이 릴리스들은 대신 워크플로의 단계를 마지막으로 저장한 사람에 대해 확인했으며, 그 사람은 워크플로의 읽기 전용 열 `lastSavedByUserId` 에 기록되었습니다. 이 열은 시작할 때 삭제되고, API와 Terraform은 더 이상 이 열을 반환하지 않으며, 단계는 누가 워크플로를 저장했든 거부됩니다. [Runbook 자격 증명이 제거되었습니다](#runbook-자격-증명이-제거되었습니다) 와 [워크플로 단계가 할 수 있는 일](/docs/workflows/configuration#워크플로-단계가-할-수-있는-일) 을 참조하십시오.
- **LLM 공급자의 추가 매개변수는 API 키처럼 읽히며, 기본 URL은 그것을 읽을 수 있는 사람만 바꿉니다.** 공급자의 **추가 매개변수** 는 요청마다 공급자에게 전송되며 토큰이나 헤더를 담을 수 있으므로, 이제 **API 키** 처럼 프로젝트 소유자와 프로젝트 관리자(`ProjectOwner`, `ProjectAdmin`)만 읽습니다. 다른 구성원과 그 역할을 가진 API 키는 `additionalParams` 를 요청하면 `422` 를 받습니다. 대신 새 읽기 전용 필드 `hasAdditionalParams` 를 읽을 수 있으며, 이 필드는 매개변수가 저장되어 있는지 알려 주고 읽을 때마다 매개변수에서 계산됩니다. 공급자를 편집할 수 있는 구성원은 여전히 API 키와 매개변수를 바꿀 수 있습니다. API 키와 매개변수는 공급자의 **기본 URL** 로 전송되므로, 이제 `baseUrl` 을 바꾸는 데도 `ProjectOwner` 나 `ProjectAdmin` 이 필요합니다. 그 밖의 사람은 누가 바꿀 수 있는지 알려 주는 `422` 를 받습니다. Terraform 공급자와 MCP 서버는 API 키가 읽을 수 없는 것을 빼므로, `additional_params` 나 `base_url` 을 관리하는 Terraform API 키에는 `ProjectOwner` 나 `ProjectAdmin` 이 필요합니다. 공급자를 읽는 사람은 모두 그 **기본 URL** 을 읽으므로, 여기에 키와 토큰을 넣지 마십시오. [공급자를 볼 수 있는 사람](/docs/ai/llm-provider#llm-공급자-설정하기) 을 참조하십시오.
- **프로브와 AI 에이전트는 그 프로젝트의 구성원만 읽습니다.** 프로젝트의 프로브나 AI 에이전트를 읽으려면 **뷰어**, **설정 뷰어**, **Read Probe**, **Read AI Agent** 처럼 그것을 읽을 수 있는 역할(프로브의 경우 모니터 역할도)이 필요하며, 로그인한 사용자도 API 키도 없는 요청에는 `401` 로 응답합니다. 모니터, 모니터의 프로브, 네트워크 디바이스, 그 검색 스캔, 네트워크 사이트를 읽거나 만들거나 편집할 수 있는 사람은 프로브 선택기가 프로젝트의 프로브에 대해 보여 주는 것(이름, 설명, 아이콘, 상태, 새 모니터가 그 프로브로 시작하는지 여부)을 읽지만, 프로브의 키, 버전, 라벨, 패킷 캡처 보고서는 읽지 못합니다. 프로브의 키는 프로젝트 소유자와 프로젝트 관리자에게만 남습니다. 전역 프로브 목록은 로그인한 사용자에게만 응답합니다.
- **업데이트나 삭제는 자기 프로젝트를 지정합니다.** 로그인한 사용자의 프로젝트 레코드 업데이트나 삭제 중, 프로젝트를 지정하지 않거나(`tenantid` 헤더 없음) 자신의 모든 프로젝트에 걸쳐 요청하는 것(`is-multi-tenant-query` 헤더)은 프로젝트 ID를 전달하라는 `400` 으로 거부됩니다. 예전에는 그런 요청이 `500` 으로 실패했습니다. API 키는 자기 프로젝트에서 동작하고, Dashboard와 모바일 앱은 변경과 함께 항상 프로젝트를 보내므로, 둘 다 영향을 받지 않습니다. [변경은 한 번에 한 프로젝트에서 이루어집니다](/docs/api-reference/api-reference#변경은-한-번에-한-프로젝트씩) 를 참조하십시오.
- **앱이 기다리기를 멈춘 데이터베이스 문장은 취소됩니다.** 문장이 `DATABASE_QUERY_TIMEOUT_MS` (기본값 35초)를 넘겨 실행되면, 앱은 이제 그것을 그냥 포기하는 대신 데이터베이스에서 취소하고 그 문장이 실행되던 연결을 닫습니다. PgBouncer 뒤에서는 그런 문장이 계속 실행되었고, 그 문장이 포함된 생성은 첫 요청이 실패했다는 통보를 받은 뒤에, 그 연결을 쓰는 다음 요청에 의해 커밋될 수 있었습니다. 문장이 그렇게 오래 실행되는 요청은 이제 데이터베이스가 취소를 확인할 때까지 최대 5초 더 기다린 뒤 예전처럼 실패합니다. 차트의 PgBouncer는 이제 빈 서버 연결을 기다리며 큐에서 30초를 기다린 문장을 거부하므로(`pgbouncer.queryWaitTimeoutSeconds`. PgBouncer 자체의 기본값은 120초), 앱이 포기한 뒤에 그 문장이 시작되는 일은 없습니다. 자체 PgBouncer나 관리형 풀링 엔드포인트를 운영한다면 그 `query_wait_timeout` 을 `DATABASE_QUERY_TIMEOUT_MS` 보다 작게 설정하고, 앱의 데이터베이스 역할에 `statement_timeout` 을 계속 설정해 두십시오. 취소가 데이터베이스에 도달하지 못하는 문장은 여전히 이것으로 끝납니다. SSO 로그인 설정이나 OneUptime AI가 쓸 수 있는 Runner와 자격 증명에 대한 변경 중 쓰기가 취소된 것은, 이제 다른 그런 변경을 최대 1분 붙잡는 대신 바로 잠금을 돌려줍니다.
- **자리 표시자로 남은 `ENCRYPTION_SECRET`은 더 이상 로그인 토큰에 서명하지 않습니다.** `ENCRYPTION_SECRET`이 설정되지 않았거나 `secret`이거나 `config.example.env`가 설정하는 `please-change-this-to-random-value`인 설치는 지금까지 그 공개된 값으로 로그인 토큰에 서명했습니다. 이제는 처음 시작할 때 생성해 데이터베이스에 보관하는 임의의 키로 서명하므로, 업그레이드 후에는 스스로 갱신할 수 없는 로그인, 즉 SSO와 상태 페이지 또는 대시보드의 비밀번호를 한 번 더 요청합니다. [임의의 비밀 값 생성](/docs/installation/docker-compose#임의의-비밀-값-생성)에서 보여 주는 대로 자체 `ENCRYPTION_SECRET`을 설정한 설치에는 변화가 없습니다.
- **워크플로의 필드 목록에 알기 쉬운 이름이 붙고, 지켜보는 관련 레코드의 변경이 감지됩니다.** **On Update** 트리거의 **Listen on**은 이제 **Fields to watch**이고, **Select Fields**는 **Fields to pass on**입니다. 둘 다 목록에서 고르며, 저장된 워크플로는 가지고 있던 필드를 그대로 유지합니다. `{"currentIncidentState": true}` 처럼 관련 레코드 자체를 지켜보던 트리거는 한 번도 실행되지 않았습니다. 업데이트가 바꾸는 것은 레코드의 `currentIncidentStateId` 이기 때문입니다. 이제는 그 ID가 바뀌면 실행되므로, 그동안 조용히 멈춰 있던 워크플로를 확인하십시오. **워크플로 실행**은 ID뿐 아니라 번호나 이름으로도 레코드를 찾고, 트리거에 입력한 JSON을 JSON으로 보냅니다. Manual 트리거의 **JSON**은 객체로 도착하므로, 이후 단계는 **Text to JSON** 단계 없이 그 필드를 읽습니다.
- **로그인 쿠키는 HTTPS에 머물고, HTTPS 설치는 브라우저에 그곳에 머물라고 알립니다.** OneUptime은 쿠키를 `Secure` 없이 설정했기 때문에, HTTPS로 로그인한 브라우저도 같은 주소로 보내는 일반 HTTP 요청마다 세션을 함께 보냈습니다. 이제 브라우저가 HTTPS에 있는 동안 OneUptime이 설정하는 모든 쿠키는 `Secure`이며, `HTTP_PROTOCOL=https`인 설치는 자신의 `HOST`에 대해 `Strict-Transport-Security`를 보냅니다. 이를 받은 브라우저는 그 이름에 모든 포트에서 일 년 동안 HTTPS로만 접속합니다(`HSTS_MAX_AGE_SECONDS`, 이제 `config.example.env`에 들어 있습니다. `0`이면 브라우저가 이를 잊습니다). 사용자 지정 도메인의 상태 페이지와 대시보드는 HTTPS로 제공될 때마다 `Secure` 쿠키를 받고, `Strict-Transport-Security`는 받지 않습니다. 업그레이드 전부터 브라우저에 있던 쿠키는 세션이 갱신될 때나 다음 로그인 때 교체됩니다. `HTTP_PROTOCOL=https`에서는 HTTPS로 로그인해야 합니다. `HOST`에 일반 HTTP로 로그인하면 더 이상 로그인 상태가 유지되지 않습니다. 직접 운영하는 프록시 뒤에서는 그 프록시가 `X-Forwarded-Proto`를 보내는지 확인하세요. Caddy와 [HTTPS 설정](/docs/installation/docker-compose#https-설정)의 Nginx 예시는 보냅니다. 일반 HTTP로 제공되는 설치(`HTTP_PROTOCOL=http`)에는 변화가 없습니다.
- **OneUptime은 자리 표시자로 남은 `ONEUPTIME_SECRET`을 거부합니다.** OneUptime의 자체 서비스는 호출이 자신들 중 하나에서 왔다는 것을 `ONEUPTIME_SECRET`으로 서로 증명하며, 저장소가 이 값으로 제공하는 값은 이제 어느 호출자가 보내든 거부됩니다. 설정되지 않음, `secret`, 또는 `config.example.env`의 자리 표시자(모두 `please-change-this`를 포함합니다)가 그렇습니다. 그런 값을 그대로 둔 설치도 앱과 워커에 대해서는 바꿀 것이 없습니다. 이들은 대신 설치 자체의 토큰 서명 키에서 파생한 키로 서로를 호출합니다. 이제 `npm start`와 `npm run update`는 `ONEUPTIME_SECRET`이 아직 자리 표시자이면 `config.env`에서 임의의 값을 넣습니다. 컨테이너를 다른 방법으로 시작하거나 Helm에서 `oneuptimeSecret`을 자리 표시자로 설정했는데 직접 만든 스크립트가 `ONEUPTIME_SECRET`으로 OneUptime을 호출한다면, [임의의 비밀 값 생성](/docs/installation/docker-compose#임의의-비밀-값-생성)에서 보여 주는 대로 그 값을 긴 임의의 값으로 설정하세요. 자체 `ONEUPTIME_SECRET`을 설정한 설치에는 변화가 없습니다.
- **OneUptime 자체 서비스는 `ONEUPTIME_SECRET`을 헤더에 담아, 그것을 받는 경로에만 보냅니다.** 이 경로들은 요청 헤더 `clusterkey`에서만 이 값을 읽습니다. URL에 이 값을 담은 요청은 거부됩니다. OneUptime의 어디에서도 호출하지 않던 경로는 제거되었습니다. 큐 통계와 실패한 작업(`GET .../queue/stats`, `GET .../queue/size`, `GET .../queue/failed`)과 대기 중인 모니터(`GET /monitor/pending-count/...`, `GET /monitor/pending-list/...`)입니다. 관리자 대시보드의 지원 번들에서 큐를 볼 수 있습니다. `ONEUPTIME_SECRET`으로 경로를 호출하는 스크립트는 이제 이 값을 `clusterkey` 헤더로 보내야 하며, 이 값을 URL에 넣은 적이 있다면 앱과 이 값을 쓰는 모든 서비스의 `ONEUPTIME_SECRET`을 바꾸세요. 설치 자체의 서비스는 롤링 업그레이드 중에도 바꿀 것이 없습니다.
- **PostgreSQL은 이제 서버 자신에서만 응답하고, 새 설치는 고유한 데이터베이스 비밀번호로 시작합니다.** `docker-compose.yml`은 PostgreSQL의 포트 5400을 서버의 모든 주소에 게시했습니다. 이제는 `127.0.0.1`에만 게시되며, `npm run backup`과 `restore.sh`는 전처럼 그곳에 접근합니다. 개발 스택도 PostgreSQL, ClickHouse, Valkey 포트를 같은 방식으로 게시합니다. 다른 컴퓨터에서 포트 5400에 연결하던 것은 이제 SSH 터널이나, [백업과 복원](/docs/installation/docker-compose#백업과-복원)에 나온 대로 게시한 사설 주소가 필요합니다. 새 설치에서는 `DATABASE_PASSWORD`가 아직 `config.example.env`의 자리 표시자라면, PostgreSQL이 데이터베이스를 만들기 전에 `npm start`가 임의의 값으로 바꿉니다. 데이터베이스가 이미 있는 설치는 비밀번호를 그대로 유지하며, 그 값이 자리 표시자인 동안 `npm start`가 경고합니다. 바꾸는 방법은 [데이터베이스 비밀번호 바꾸기](/docs/installation/docker-compose#데이터베이스-비밀번호-바꾸기)를 참고하세요. `docker-compose.yml`의 포트 줄을 주석 처리했다면 `git pull`이 그 파일에서 멈춥니다. `git checkout docker-compose.yml`을 실행한 다음 다시 pull하세요. Helm 설치에는 변화가 없습니다.
- **함께 제공되는 Runner는 이제 저장소의 명령을 실행하지 않으며, 필요한 것만 가집니다.** Docker Compose(그 `runner` 서비스)와 Helm 차트(`runner.enabled`)가 시작하는 Runner는 자체 Runner가 없는 모든 프로젝트의 AI 코드 수정을 처리합니다. 이 Runner는 이제 코드 저장소의 설정, 빌드, 테스트 명령을 실행하지 않으며, 그 코드 에이전트에는 명령을 실행하는 도구가 없습니다. 수정이 작성되고, 풀 리퀘스트는 검증을 건너뜀으로 표시한 채 열리며, 저장소 자체의 CI가 변경을 확인합니다. 또한 앱의 전체 환경 대신 자신의 OneUptime URL, 키, 텔레메트리 설정만으로 시작합니다. `runner.extraEnv`나 Compose override로 준 설정은 그대로 남습니다. 풀 리퀘스트가 열리기 전에 수정을 빌드하고 테스트하려면 [자체 Runner를 실행하세요](/docs/ai/ai-agent#자체-runner-실행하기). 이전처럼 수정을 검증합니다. 직접 설치한 Runner에는 변화가 없습니다.
- **잘못된 2단계 인증 코드는 어디에서 오든 계정 단위로 셉니다.** 로그인의 비밀번호가 맞으면, 인증 앱의 잘못된 코드는 어떤 주소나 네트워크에서 입력되든 그 계정의 것으로 셉니다. 연속 5번이 되면 다음 코드는 확인되기 전에 기다리며, 처음에는 1분, 잘못된 코드마다 두 배로 늘어 최대 1시간입니다. 백업 코드는 따로 세므로 인증 앱의 잘못된 코드가 백업 코드를 막는 일은 없고, 보안 키는 결코 막히지 않습니다. 대기가 시작되면 계정 소유자에게 이메일이 가며, 많아야 하루에 한 번입니다. 코드가 맞는 로그인, 새 비밀번호, 또는 마스터 관리자의 2단계 인증 재설정으로 대기가 끝나고, 잘못된 코드는 마지막 코드로부터 하루가 지나면 잊힙니다. 다섯 번 안에 코드를 맞게 입력하는 사람에게는 아무것도 달라지지 않습니다. [내 계정](/docs/introduction/your-account)을 참고하세요.
- **전역 프로브와 번들 Runner는 더 이상 저장소가 함께 제공하는 키로 인증하지 않습니다.** 전역 프로브는 설치의 모든 프로젝트 모니터를 실행하고, 번들 Runner는 모든 프로젝트의 AI 코드 수정을 처리하므로, 이들이 제시하는 키는 설치 자체의 것이어야 하며 OneUptime 저장소에 공개된 값이어서는 안 됩니다. `REGISTER_PROBE_KEY`(전역 프로브를 등록합니다), 전역 프로브 자신의 키(`GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY`), 그리고 Runner의 `ONEUPTIME_RUNNER_KEY`는 이제 설정되지 않았거나 `secret`이거나 `config.example.env`의 자리 표시자(모두 `please-change-this`를 포함합니다)일 때 거부됩니다. `npm start`와 `npm run update`는 각 값이 아직 자리 표시자이면 `config.env`에서 임의의 값을 넣고, 번들 프로브는 모니터를 잃지 않고 새 키로 다시 등록됩니다. Helm 차트는 이미 그 모두에 대해 임의의 값을 생성합니다. 컨테이너를 다른 방법으로 시작하거나, 이 키 중 하나가 자리 표시자인 채로 전역 프로브나 클러스터 내 Runner를 실행한다면, [임의의 비밀 값 생성](/docs/installation/docker-compose#임의의-비밀-값-생성)에서 보여 주는 대로 긴 임의의 값으로 설정하세요. 그때까지 그 프로브나 Runner는 등록할 수 없습니다. 이미 자신의 키를 가진, 직접 설치한 프로브와 Runner, 그리고 자체 키를 설정한 설치에는 변화가 없습니다.
- **프로브, Runner, 인프라 에이전트, OneUptime 자체 서비스는 호출한 서버에서만 리디렉션을 따릅니다.** 그 키 중 하나를 담은 요청은 같은 주소로, 또는 그 주소가 `http`에서 `https`로 바뀐 곳으로만 리디렉션을 따르고, 다른 곳으로는 따르지 않습니다. 다른 서버로의 리디렉션은 요청을 실패시키며, 오류에 그 서버가 표시됩니다. OneUptime 주소가 다른 호스트 이름(예: 옛 도메인에서 새 도메인)으로 리디렉션한다면, 프로브와 Runner의 `ONEUPTIME_URL`과 인프라 에이전트의 `--oneuptime-url`을 리디렉션되는 주소로 설정하세요. 바로 응답하거나 `http`에서 `https`로만 바뀌는 주소에는 변화가 없습니다.
- **번들 ClickHouse와 Valkey가 각자의 비밀번호를 갖게 됩니다.** `CLICKHOUSE_PASSWORD` 또는 `VALKEY_PASSWORD`가 `config.env`에서 아직 `config.example.env`의 자리 표시자라면, 이제 `npm start`와 `npm run update`가 기존 설치에서도 여기에 임의의 값을 줍니다. 이는 `CLICKHOUSE_HOST` 또는 `VALKEY_HOST`가 Docker Compose가 실행하는 ClickHouse 또는 Valkey를 가리키는 동안에만 이루어집니다. 둘 다 시작할 때마다 비밀번호를 받으므로 같은 시작이 새 비밀번호로 둘을 다시 만들고, ClickHouse는 데이터를 유지합니다. 둘 중 하나에 로그인하는 자체 도구에는 `config.env`의 새 값이 필요합니다. 다른 곳에서 실행하는 ClickHouse나 캐시의 자리 표시자는 그대로 두며, `npm start`가 이를 알려 줍니다. 이제 앱은 시작할 때 `REGISTER_PROBE_KEY`가 설정되지 않았거나 저장소가 함께 제공하는 값일 때, 또는 데이터 저장소의 비밀번호가 그런 값일 때에도 경고합니다. 프로브, Runner, AI 에이전트의 키는 더 이상 그런 값으로 설정할 수 없으며, 그런 키를 가진 자체 Runner는 대시보드에서 키를 재설정하고 새 키를 Runner에 줄 때까지 연결되지 않습니다. Helm과 Altinity 오퍼레이터(`clickhouseOperator.altinity.enabled`)에서는 새 설치가 오퍼레이터 자신의 ClickHouse 사용자에게 차트가 모든 설치에 함께 제공하는 비밀번호 대신 임의의 비밀번호를 줍니다. 기존 설치는 비밀번호를 유지하며, `helm upgrade`가 변경 방법을 알려 줍니다.
- **수신 이메일에는 나만의 웹훅 시크릿이 필요합니다.** `INBOUND_EMAIL_DOMAIN`이 설정되면 OneUptime은 웹훅 URL이 `INBOUND_EMAIL_WEBHOOK_SECRET`으로 끝날 때만 SendGrid의 이메일을 받습니다. 그 값이 비어 있거나 설정 가이드의 자리 표시자인 동안 모든 이메일은 `503`으로 거부되고 어떤 이메일도 Incoming Email Monitor나 워크플로에 닿지 않습니다. 앱은 시작할 때 이를 알려 주며, `helm upgrade`도 마찬가지입니다. SendGrid의 Inbound Parse 설정에 있는 Destination URL이 이미 나만의 긴 무작위 값으로 끝난다면 `INBOUND_EMAIL_WEBHOOK_SECRET`을 그 값으로 설정하세요. 그렇지 않다면 [OneUptime 구성하기](/docs/self-hosted/sendgrid-inbound-email#oneuptime-구성하기)에서 보여 주는 것처럼 먼저 그 URL이 새 값으로 끝나게 한 다음, 시크릿을 같은 값으로 설정하세요. Docker Compose에서는 `config.env`에 설정하고 `npm start`를 실행하고, Helm에서는 `inboundEmail.webhookSecret`을 설정하고 `helm upgrade`를 실행합니다. SendGrid는 거부된 이메일을 최대 사흘 동안 다시 시도하므로, 그사이에 보낸 이메일은 값이 설정되는 대로 도착합니다. 자체 시크릿을 이미 설정한 설치에는 아무 변화가 없습니다.
- **번들 Runner는 자신의 키로 등록하며, `ONEUPTIME_SECRET`을 갖지 않습니다.** Docker Compose(그 `runner` 서비스)와 Helm 차트(`runner.enabled`)가 시작하는 Runner는 이제 앱에도 전달되는 자신의 `ONEUPTIME_RUNNER_KEY`로 등록하므로, 그 컨테이너는 더 이상 OneUptime 자체 서비스가 서로를 호출할 때 쓰는 키인 `ONEUPTIME_SECRET`을 갖지 않습니다. `npm run update`와 `helm upgrade`가 이를 설정합니다. 컨테이너를 다른 방법으로 시작한다면, 앱에 Runner의 `ONEUPTIME_RUNNER_KEY`를 주고, Runner에서 `ONEUPTIME_RUNNER_SHARED`를 `true`로 설정하고, 그 환경에서 `ONEUPTIME_SECRET`을 빼세요. 이전 릴리스의 Runner나 아직 `ONEUPTIME_SECRET`을 받는 Runner는 계속 그것으로 등록하며, 앱은 그 Runner를 업데이트해야 한다고 로그에 남깁니다.
- **글로벌 Runner가 OneUptime AI의 코드 수정을 맡고, 공유 Runner는 없어졌습니다.** 함께 제공되는 글로벌 Runner와 마스터 관리자가 추가한 모든 글로벌 Runner는 이제 **글로벌 Runner**에서 작업하는 모든 코드 저장소에서 작업합니다. 이는 글로벌 Runner를 사용하는 프로젝트에서, Code의 Runner 설정에서 이를 고른 저장소이거나, 기본 Runner가 없는 프로젝트에서 Runner를 고르지 않은 저장소입니다. 글로벌 Runner를 끈 프로젝트와 자체 Runner를 고른 저장소에는 변화가 없습니다. 글로벌 Runner에서는 수정이 저장소 자체의 설정, 빌드, 테스트 명령을 절대 실행하지 않으며, 코드 에이전트에는 명령을 실행하는 도구가 없습니다. 수정은 작성되어 검증을 건너뜀으로 표시한 채 검토용으로 열리며, 이는 이전의 공유 Runner와 같습니다. 자체 Runner는 계속 수정을 빌드하고 테스트합니다. [자체 Runner 실행하기](/docs/ai/ai-agent#자체-runner-실행하기)를 참조하세요. 글로벌 Runner는 HTTPS로 인터넷에 있는 Git 서버에만 접근합니다. 단, 자체 호스팅 OneUptime에서는 서버 자신이 접근할 수 있는 사설 Git 서버에 접근할 수 있습니다. Bash, SSH, kubectl 단계, OneUptime AI의 명령, 자격 증명이 필요한 단계는 여전히 절대 실행하지 않습니다. 글로벌 Runner는 자신이 맡은 수정을 위해서만 동작합니다. 그 수정의 세부 정보와 저장소 토큰은 그 수정을 작업하는 동안에만 받습니다. 모든 Runner에서, GitHub 저장소의 수정에 주어지는 토큰은 이제 GitHub 앱이 접근할 수 있는 모든 저장소가 아니라 그 하나의 저장소에만 접근하며, 수정이 끝나면 Runner가 그 토큰을 취소합니다. 위의 노트에서 번들 Runner라고 부르는 별도의 공유 Runner는 없어졌습니다. Docker Compose에는 더 이상 `runner` 서비스가 없으며 `ONEUPTIME_RUNNER_KEY`, `ONEUPTIME_RUNNER_PORT`, `ONEUPTIME_RUNNER_ONEUPTIME_URL`도 더 이상 쓰지 않습니다. `npm run update`가 이전 컨테이너를 제거하며(Compose를 직접 실행한다면 `docker compose up -d --remove-orphans`가 제거합니다), 이 세 줄은 `config.env`에서 지워도 됩니다. Helm 차트에는 더 이상 `runner` 배포가 없으며 `runner.*` 값은 무시됩니다. 오래된 values 파일이 계속 동작하도록 스키마는 이 값을 계속 받아들입니다. values에서 `runner:`를 빼고, `runner.keda`를 같은 필드를 가진 `globalRunner.keda`로 옮기세요. `ONEUPTIME_RUNNER_SHARED`를 `true`로 설정해 공유 Runner로 시작한 Runner는 이제 공유 Runner가 없어졌다고 로그에 남기고 멈춥니다. 배포에서 제거하세요. `GLOBAL_RUNNER_REPLICAS=0` 또는 `globalRunner.enabled: false`를 설정했다면, 이제 그 설정이 **글로벌 Runner**에서 작업하는 저장소의 AI 코드 수정도 멈춥니다. 글로벌 Runner를 다시 켜거나, Code에서 그 저장소에 자체 Runner를 고르세요. 관리자 대시보드의 **설정 → AI** 아래에 있던 글로벌 AI 에이전트 페이지는 제거되었습니다. 글로벌 Runner를 관리하려면 **설정**, 이어서 **글로벌 Runner**를 여세요. 그 페이지의 글로벌 AI 에이전트 ID와 키로 시작한 Runner는 더 이상 작업을 받지 않으며, 그렇다고 알립니다. 대신 글로벌 Runner의 ID와 키로 시작하세요. 프로젝트가 12.0 이전에 만든 AI 에이전트는 이전처럼 계속 동작합니다. [글로벌 Runner](/docs/runbooks/agents#글로벌-runner)를 참조하세요.
- **프로브와 Runner의 잘못된 키를 셉니다.** 한 주소는 15분 동안 하나의 프로브, Runner 또는 AI 에이전트에 대해 서로 다른 잘못된 키를 10개까지만, 그리고 `REGISTER_PROBE_KEY`에 대해 서로 다른 잘못된 값을 10개까지만 보낼 수 있습니다. 그 뒤에는 그 프로브, Runner 또는 에이전트에 대한 요청이나 등록에, 15분이 끝날 때까지 올바른 키라도 `429`로 응답합니다. 재설정 전의 키를 아직 보내는 프로브나 Runner는 아무리 자주 호출해도 잘못된 키 하나만 보내므로, 그 때문에 거부되는 일은 없습니다. 사설 네트워크 주소, 즉 번들 프로브와 Runner가 호출하는 곳에서 보낸 키는 전혀 세지 않으므로, 그 옆에서 보낸 것 때문에 이들이 거부되는 일은 없습니다.
- **모든 설치가 자체 글로벌 Runner를 실행합니다.** Docker Compose의 새 `global-runner` 서비스와 Helm 차트의 `globalRunner` 배포가, 자체 Runner를 고르지 않은 모든 프로젝트의 JavaScript 단계를 각각 인터넷에만 접근할 수 있는 샌드박스에서 실행합니다. 이 Runner는 자체 키인 `GLOBAL_RUNNER_KEY`를 가지며(`npm start`와 `npm run update`가 무작위 값을 주고 차트가 생성합니다), 서버의 다른 것은 아무것도 갖지 않습니다. Runner를 고른 단계는 그 Runner를 유지하며, 기존 Runbook 시크릿은 그 **글로벌 Runner가 사용할 수 있음** 스위치를 켜야만 글로벌 Runner에 전달됩니다. 끄려면 `config.env`에서 `GLOBAL_RUNNER_REPLICAS=0`을 설정하거나, 차트에서 `globalRunner.enabled`를 `false`로 설정합니다. [글로벌 Runner](/docs/runbooks/agents#글로벌-runner)를 참조하세요.
- **Runbook 시크릿과 Runbook 단계가 쓰던 자격 증명은 Runbook 변수가 되었습니다.** Runbook에는 워크플로처럼 변수가 있습니다. 모든 Runbook이 사용할 수 있는 전역 변수는 **런북 → 설정 → 전역 변수**에, Runbook 자체 변수는 그 Runbook의 **설정 → 변수**에 있습니다. 변수는 일반 값이거나 시크릿이며, 시크릿은 암호화되고 다시 읽을 수 없으며 단계 출력에서 가려집니다. 각 Runbook 시크릿은 이제 같은 이름의 시크릿 전역 변수이며, 값과 Runner, 그리고 이제 **글로벌 Runner가 사용할 수 있음**이라고 불리는 글로벌 Runner 스위치를 그대로 가지고, `{{runbookSecrets.NAME}}`도 여전히 그 변수를 읽습니다. SSH 단계는 이제 bash 스크립트를 실행하고 시크릿 변수로 로그인하며, Kubernetes 단계는 이제 kubeconfig 변수로 kubectl 명령 스크립트를 실행하는 kubectl 단계입니다. 저장된 모든 단계는 이 형태로 옮겨졌고, 자격 증명이 담고 있던 내용은 시크릿 전역 변수로 복사되었으며, 하던 일을 그대로 합니다. 자격 증명은 OneUptime AI 자체 명령을 위해 **런북 → Runner**의 **AI Access** 페이지에 남았고, 옮겨진 Kubernetes 단계는 자격 증명과 동작을 유지했으므로 이 릴리스보다 오래된 Runner도 이전처럼 그 단계를 실행했지만, 그 뒤 [Runbook 자격 증명이 제거되었습니다](#runbook-자격-증명이-제거되었습니다). 새 kubectl 단계와, 스크립트나 kubeconfig를 바꾼 옮겨진 단계에는 이 릴리스의 Runner가 필요합니다. 더 오래된 Runner는 그런 단계를 실패시키고 그 사실을 알리므로 Runner를 업데이트하세요. [Runbook 변수](/docs/runbooks/variables)를 참고하세요.
- **더 많은 구성에서 방문자가 자신의 주소를 유지합니다.** OneUptime은 로그인 제한, 그 밖의 주소별 제한, IP 허용 목록을 위해 방문자가 접속해 오는 주소로 방문자를 셉니다. 이제 ingress가 IPv4뿐 아니라 IPv6에서도 수신하며, Docker Compose 네트워크의 IPv6는 `docker-compose.override.yml`에서 켤 수 있습니다(Docker Engine 27 이상). 그래서 IPv6로 온 방문자는 Docker가 넘겨줄 때 쓰는 주소가 아니라 자신의 주소를 유지합니다. 같은 서버의 직접 운영하는 리버스 프록시가 입구라면 ingress를 `127.0.0.1`에서만 공개해(`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`) 방문자가 프록시를 통해서만 OneUptime에 닿게 하세요. `npm start`는 ingress가 아직 모든 주소에 공개되어 있는 동안 이를 알려 줍니다. Helm에서는 `nginx.service.externalTrafficPolicy: Local`이 주소를 넘겨주는 로드 밸런서를 거쳐도 각 방문자의 주소를 유지합니다. 이 값이 설정되지 않은 동안에는 `helm install`과 `helm upgrade`가 이를 알립니다. **관리자 대시보드 → OneUptime 상태**는 여러 사람이 같은 사설 네트워크 주소에서 로그인하면 이를 알립니다. 이 중 하나를 설정하기 전까지 네트워크와 Service는 그대로 유지됩니다. 어떤 값이든 nginx가 거부하던 `NGINX_LISTEN_OPTIONS`가 이제 동작합니다. [방문자 주소](/docs/installation/docker-compose#방문자-주소)를 참고하세요.
- **코드 저장소가 Runner를 선택하고, Runner에서 AI 코드 수정 스위치가 사라집니다.** 코드의 저장소 설정에서 AI가 그 저장소에서 작업할 Runner를 선택하며, 아무것도 선택하지 않은 저장소는 프로젝트가 글로벌 Runner를 사용하는 동안 글로벌 Runner에서 작업합니다. 업그레이드는 각 프로젝트의 선택을 이어받습니다. 프로젝트의 저장소들은 **Runs AI Code Fixes** 가 켜져 있던 Runner(가장 최근에 응답한 Runner)를 선택하고, 스위치는 제거됩니다. 이제 Runner는 자신을 선택한 저장소의 코드 작업만 가져가며, 그 저장소의 토큰도 그 Runner만 받습니다. 어떤 저장소도 선택하지 않은 Runner는 아무것도 가져가지 않습니다. [저장소의 Runner 선택하기](/docs/ai/ai-agent#저장소의-runner-선택하기)를 참조하세요.
- **OneUptime AI는 모든 런북으로, 또는 규칙이 허용한 런북으로만 수정하며, 규칙은 자신의 Runner를 고릅니다.** 자동 해결 규칙은 더 이상 **수정 방법** 을 묻지 않습니다. OneUptime AI는 일치하는 것을 영향을 받은 클러스터나 호스트의 AI 에이전트를 통해 수정하고, 프로젝트의 맞는 런북 - 모든 런북 또는 규칙이 **추가 필드** 에서 지정한 **런북** 만 - 을 실행할 수 있으며, 규칙이 거기서 고른 **Runner** 에서 자체 명령을 실행합니다. 규칙이 없으면 OneUptime AI는 새 인시던트나 경고마다 맞는 런북도 승인을 받도록 제안합니다. **수정 방법** 을 **런북** 으로 저장한 규칙은 일치할 때마다 계속 런북을 시작합니다(**매번 실행**). Runner에서는 **AI 해결 명령 실행** 스위치가 사라집니다. 규칙을 위해, 또는 Kubernetes 클러스터의 AI 액세스를 위해 Runner를 골라야 OneUptime AI의 명령이 그 Runner에서 실행되며, SSH 자격 증명이 있는 Runner를 고르려면 Runbook 자격 증명을 읽을 권한이 필요합니다. 업그레이드 후에도 각 규칙은 하던 일을 계속합니다. AI가 명령을 만들고 Runner를 지정하지 않았던 규칙은 실행되던 프로젝트의 Runner를 지정하고, 그런 Runner가 하나뿐이었다면 그 Runner를 고릅니다. 어떤 Runner의 스위치도 바뀌지 않으므로, 스위치가 꺼진 Runner에 연결된 클러스터는 AI 에이전트 페이지에서 Runner를 다시 고르라고 요청합니다. [조사하고 수정하는 인시던트](/docs/ai/ai-sre#조사하고-수정하는-인시던트)를 참조하세요.
- **런북 단계는 실행되기 전에 승인을 요청합니다.** 승인 스위치는 그 앞 단계가 아니라 붙잡아 두는 단계 자체에 있습니다( **이 단계를 실행하기 전에 승인 필요** ). 업그레이드는 모든 런북의 승인을 옮겨 각 승인이 원래 멈추던 곳에서 멈추게 합니다. 어떤 단계 다음의 승인은 다음 단계 앞의 승인이 되고, 뒤에 Manual 단계가 오는 단계 다음의 승인은 그 Manual 단계 자체의 멈춤이 되며, 마지막 단계 다음의 승인은 끝에 추가되는 Manual 단계 **Approve the result** 가 됩니다. 이미 시작된 실행은 시작된 방식대로 끝납니다. API와 Terraform에서 이 스위치는 `requireApprovalBeforeRunning` 입니다. `requireApproval` 도 계속 동작하며 그 단계 다음의 승인을 뜻하므로, 이를 켜는 Terraform 구성은 업그레이드 후 `steps` 의 제자리 업데이트를 한 번 계획하고, 이를 적용해도 런북이 실행되는 방식은 바뀌지 않습니다. [실패 처리와 승인](/docs/runbooks/authoring#실패-처리와-승인) 을 참조하십시오.
- **Runner를 선택하지 않은 코드 저장소는 프로젝트의 기본 Runner를 따릅니다.** 이전에는 기본 Runner가 있는 프로젝트에서도 글로벌 Runner에서 작업했고, GitHub App이 가져온 저장소는 기본값의 복사본으로 시작해 나중에 기본값이 바뀌어도 옮겨 가지 않았습니다. 이제 아무것도 선택하지 않은 저장소는 프로젝트의 기본 Runner에서 작업하며, Runbook 단계처럼 기본값과 함께 옮겨 갑니다. 기본값이 없는 프로젝트에서는 이전처럼 글로벌 Runner에서 작업합니다. 업그레이드는 모든 저장소를 지금 작업하는 곳에 그대로 둡니다. 이미 기본 Runner가 있는 프로젝트에서 아무것도 선택하지 않은 저장소는 대신 **글로벌 Runner** 를 선택하고, Runner를 선택한 저장소는 그 Runner를 유지합니다. API와 Terraform에서는 `isGlobalRunnerPicked` 가 저장소가 **글로벌 Runner** 를 선택했음을 나타냅니다. [저장소의 Runner 선택하기](/docs/ai/ai-agent#저장소의-runner-선택하기)를 참조하세요.
- **서버 전체에 SSO가 필수인 동안 로그인 페이지에는 SSO만 표시되고, 글로벌 공급자는 한 페이지에 모입니다.** 서버 전체에 "Require SSO to Sign In"이 켜져 있으면 로그인, SSO, 가입 페이지에 켜져 있는 글로벌 SSO 공급자마다 버튼이 표시되며 비밀번호, 패스키, Microsoft 로그인, 가입은 없습니다. 서버도 비밀번호로 로그인하는 스크립트를 포함해 이런 시도를 거부하며, `/accounts/admin-login`에서 마스터 관리자의 비밀번호나 패스키로만 계속 로그인할 수 있습니다. 비밀번호로 로그인한 사람은 프로젝트를 열려면 SSO로 로그인하며, 이 페이지는 이제 그 프로젝트에 로그인시키는 글로벌 공급자도 보여 줍니다. Admin Dashboard에서는 Global SSO와 Global OIDC 목록이 설정 아래의 SSO 페이지 하나로 합쳐졌고, 공급자 아래에 "Require SSO to Sign In"이 있으며, 예전 주소로 이 페이지가 열립니다. [글로벌 SSO](/docs/identity/global-sso#sso-필수-지정)를 참조하세요.
- **소유 범위의 권한은 그 권한을 가진 팀 자신이 소유한 것에 닿습니다.** **소유** 범위로 제한된 팀의 권한은 작업하는 사람이나 그 사람의 어느 팀이든 소유한 리소스에 닿았습니다. 소유한 인시던트를 변경할 수 있는 팀과 소유한 인시던트를 보기만 할 수 있는 다른 팀에 모두 속한 사람은 두 번째 팀의 인시던트도 변경할 수 있었습니다. 이제 각 팀의 소유 범위 권한은 그 사람이 소유한 것과 그 팀이 소유한 것에 닿으며, 그 사람의 다른 팀만 소유한 것에는 절대 닿지 않습니다. 이는 리소스의 읽기, 변경, 삭제, 리소스 소유자의 추가와 제거(그러므로 이 방법으로 첫 번째 팀을 두 번째 팀 인시던트의 소유자로 만들 수 없습니다), 속한 레코드에서 소유자를 가져오는 노트나 그 밖의 레코드, 그리고 텔레메트리에 적용됩니다. 사용자 정의 역할의 소유 범위 권한은 그 역할을 받은 각 팀이 소유한 것에 닿습니다. 프로젝트 전체에 대한 권한이나 라벨로 제한된 권한, 그리고 본인이 직접 소유한 것은 이전과 같습니다. 다른 팀의 소유에 의존하던 사람은 자기 팀도 그 리소스의 소유자로 지정하거나, 프로젝트 전체에 대한 권한을 받아야 합니다. [범위](/docs/permissions/index#범위-허용-권한이-미치는-넓이) 를 참조하십시오.
- **라벨로 제한된 팀의 권한은 어떤 범위로 저장되어 있든 다시 그 라벨로 제한됩니다.** 범위 열은 기본값 "전체"와 함께 추가되었으므로, 이전 설치에서 라벨로 제한한 권한은 모두 "전체"로 저장되었고, API나 Terraform 호출자가 라벨과 함께 범위 없이 쓰는 권한도 마찬가지입니다. 그리고 대시보드가 그런 권한을 **특정 레이블이 있는 리소스만** 으로 표시하는 동안, 모든 검사는 그런 행을 프로젝트 전체에 닿는 것으로 읽었습니다. 이제 그 권한은 대시보드가 보여 주는 대로 그 라벨 중 하나를 가진 리소스에 닿습니다. 모든 리소스에 닿아야 하는 팀에는 라벨 없는 권한이 필요합니다. 프로젝트 소유자, 프로젝트 관리자, Settings 역할과 결제 역할은 이전처럼 프로젝트 전체에 닿습니다.
- **라벨을 삭제하면 그 라벨로만 제한된 권한이 제거됩니다.** 팀, API 키, 사용자 정의 역할의 권한 중 라벨이 모두 삭제된 권한은 라벨이 사라지면 아무 데도 닿지 않아야 하지만, 남은 라벨이 없어 프로젝트 전체에 대한 권한으로 읽혔습니다. 이제 그 권한은 라벨보다 먼저 제거되므로, 모두가 할 수 있는 일은 삭제 전과 같게 유지됩니다. 다른 라벨이 남아 있는 권한은 그대로 남습니다.
- **비공개 인시던트, 경고, 에피소드는 그것을 소유한 팀을 통해서만 변경됩니다.** 인시던트를 변경할 수 있는 팀과, 비공개 인시던트를 소유하지만 보기만 할 수 있는 다른 팀에 모두 속한 사람은 첫 번째 팀을 통해 그 인시던트를 변경할 수 있었습니다. 편집, 상태 변경, 메모·소유자·역할 추가, 삭제를 대시보드, API, 일괄 작업, Slack, Microsoft Teams, OneUptime AI에서 할 수 있었습니다. 이제 비공개 레코드는 그것을 소유한 팀의 권한(각각의 범위와 라벨이 적용됨)과 소유자로 지정된 사람의 권한으로만 변경되며, 메모, 소유자, 상태 기록, 역할, 연결, 에피소드 멤버, 통화도 마찬가지입니다. 상태 기록, 공개 메모, 역할, SLA, 측정값도 이제 다른 부분처럼 그 레코드를 읽을 수 있는 사람만 읽습니다. 프로젝트 소유자와 프로젝트 관리자, 워크플로 단계는 이전처럼 모든 비공개 레코드를 변경합니다. 비공개 레코드를 소유하지만 권한이 없는 팀의 멤버는 그 레코드를 볼 수는 있어도 하나도 변경할 수 없으며, 대기 중인 초대로는 더 이상 팀의 비공개 레코드가 보이지 않습니다. 비공개 레코드를 소유한 팀에 그 멤버가 사용해야 할 권한을 주거나, 그 멤버를 소유자로 만드세요. [비공개 인시던트, 경고, 에피소드](/docs/permissions/index#비공개-인시던트-경고-에피소드)를 참조하세요.
- 옮겨지거나 엄격해진 엔드포인트(`GET /api/global-config/license` 와 자체 호스팅 설치가 더 이상 제공하지 않는 라이선스 서버 엔드포인트 포함)는 위의 [API와 엔드포인트 변경](#api와-엔드포인트-변경) 을 참조하십시오.
:::

### 워크플로 단계는 프로젝트 관리자로 동작합니다

워크플로의 Find, Create, Update, Delete 단계와 On Create, On Update, On Delete 트리거는 지금까지 OneUptime 자체로 동작했기 때문에, 권한, 열, 요금제 검사가 전혀 적용되지 않았습니다. 이제는 워크플로 프로젝트의 **프로젝트 관리자** 로, 프로젝트의 요금제에 따라 동작합니다. [워크플로 단계가 할 수 있는 일](/docs/workflows/configuration#워크플로-단계가-할-수-있는-일) 을 참조하십시오.

기존 워크플로에서 바뀌는 점:

- 팀, 팀 구성원, 팀 권한, 사용자 정의 역할, API 키 권한을 만들거나 바꾸거나 삭제하는 단계는 무엇을 부여하든 거부되며, **프로젝트 소유자**와 **프로젝트 관리자**도 예외가 아닙니다. 워크플로 단계는 누가 프로젝트에 접근하는지 바꾸지 않습니다. 이러한 변경은 프로젝트의 팀과 API 키를 관리하는 사람이 합니다.
- 피드 항목을 편집하거나 삭제하던 단계, 알림 로그를 쓰던 단계, OneUptime이 스스로 관리하는 값(검증된 CNAME, 팀의 보호 스위치, 주요 인시던트 역할, 알림과 리마인더 필드, 현재 온콜 담당자, SLO의 결과, 비공개 사용자의 비밀번호 재설정 토큰…)을 설정하던 단계, 레코드를 다른 부모로 옮기던 단계는 거부됩니다. 목록은 그 페이지에 있습니다.
- `createdIncidentTemplateId` 를 보내 템플릿에서 선언하던 **Create One Incident** 단계는 거부됩니다. 대신 단계의 **인시던트 템플릿** 설정에서 템플릿을 고르고, **JSON Object** 에서 `createdIncidentTemplateId` 를 빼십시오. 그러면 단계는 대시보드처럼 템플릿에서 인시던트를 선언하고(단계가 설정하는 것은 상태를 포함해 모두 우선합니다), 템플릿의 소유자를 추가하며, 템플릿을 기록합니다. 아직 이 열을 보내는 단계의 실행 로그는 그 설정을 안내합니다. [템플릿에서 인시던트 선언하기](/docs/workflows/components#템플릿으로-인시던트-선언하기) 를 참조하십시오.
- 프로브나 AI 에이전트를 누가 만들었는지 선택하는 단계는 거부됩니다.
- SMTP 서버, 통화 및 SMS 공급자, SNMP 자격 증명, 화상 통화 연결, API 키, 런북 자격 증명을 지정하는 단계는 거부됩니다. 예를 들어 상태 페이지의 SMTP 서버를 설정하거나 API 키에 권한을 부여하는 단계입니다. 단계는 자격 증명을 담은 설정의 읽기를 절대 빌려 받지 않습니다. 그 변경은 그것을 읽을 수 있는 사람이 해야 합니다. 레코드가 이미 지정한 것을 유지하거나 비우는 단계는 거부되지 않습니다.
- OneUptime Cloud에서는 프로젝트 요금제에 포함되지 않는 것을 만들거나 바꾸는 단계가 대시보드처럼 필요한 요금제를 알려 주며 거부됩니다.
- Update 단계는 더 이상 프로젝트를 쓰지 않습니다. 레코드는 예전처럼 자기 프로젝트에 머무릅니다.

거부된 단계는 거부된 변경을 하지 않고 **오류** 출력으로 진행하며, 실행 로그에 단계와 이유가 기록됩니다(Create Many 단계는 거부된 레코드에서 멈추고, 그 전에 만든 레코드는 유지합니다). 업그레이드 후 워크플로의 **실행 기록** 에서 거부된 단계가 있는지 확인하십시오.

바뀌지 않는 점: API, Terraform, MCP 서버는 이미 호출자에게 이런 검사를 적용했고 지금도 그러므로, 이것들에는 바뀌는 것이 없습니다. 다른 시스템과 통신하는 워크플로 단계(API, 이메일, 채팅, Custom Code, AI)는 영향을 받지 않습니다. 워크플로를 편집하거나 실행할 수 있는 사람도 바뀌지 않습니다.

이제 감사 로그는 워크플로 단계가 하는 변경을 기록하며, 당시의 이름으로 워크플로를 표시합니다. 예전에는 시스템 이벤트였고, **시스템 이벤트 저장** 이 켜져 있을 때만 기록되었습니다. 감사 로그의 새 열 두 개 `workflowId` 와 `workflowName` 은 시작할 때 추가되며, 업그레이드 전에 기록된 항목은 예전처럼 읽힙니다.

Slack과 Microsoft Teams 동작도 프로젝트의 요금제를 따릅니다. 온콜이 포함되지 않은 요금제에서 채팅으로 온콜 정책을 호출하면 대시보드에서처럼 필요한 요금제를 알려 주며 거부됩니다.

### IPv6 Ping, Port, SSL 모니터

앞뒤에 공백이 붙은 채 붙여 넣은 Ping이나 Port 대상(루킹 글래스나 라우터 설정에서 주소를 복사하면 이렇게 됩니다)은 잘린 채로 저장되었습니다. `2001:518:2800:9::2 ` 는 호스트 `2001` 과 포트 `518` 이 되었습니다. 두 부분 모두 유효하기 때문에 아무것도 실패하지 않았고 오류도 표시되지 않았으며, 모니터는 아무도 입력하지 않은 호스트를 감시했을 뿐입니다. IPv4 주소는 나눌 콜론이 없으므로 영향을 받지 않았습니다. 14는 구문 분석을 고치며, 함께 macOS와 FreeBSD 프로브에서 IPv6 Ping 모니터가 즉시 영구적으로 실패하던 문제(실제 장애로 보고되었습니다)와 IPv6 SSL 모니터가 `ENOTFOUND` 로 실패하던 문제도 고칩니다.

이미 저장된 대상에 대한 마이그레이션은 없으므로, **업그레이드 후 IPv6 Ping, Port, SSL 모니터를 하나씩 다시 열어 다시 저장하고**, 표시되는 대상을 확인하십시오. macOS나 FreeBSD 프로브에서 계속 실패하던 모니터가 사실대로 보고하기 시작할 것이며, 그 결과 인시던트가 해결되거나 새 인시던트가 생길 수 있습니다.

### 로그와 트레이스의 속성 값 검색은 인덱스를 사용합니다

`@http.route:/orders` 나 패싯 사이드바에서 클릭한 값처럼 속성 값으로 필터링한 로그와 트레이스는 지금까지 시간 범위의 모든 로그 줄이나 스팬의 속성을 읽었습니다. 부하가 큰 설치에서는 몇 시간 이상을 검색하면 45초 쿼리 제한에서 멈출 수 있었습니다. 14는 로그와 스팬 테이블의 속성 값에 인덱스를 추가하므로, 이런 검색은 그 값을 담을 수 있는 테이블 부분만 읽습니다. 목록, 차트, 패싯 개수, 내보내기는 이전과 같은 결과를 더 빨리 돌려줍니다.

가장 도움이 되는 것은 요청 경로나 사용자, 테넌트, 주문, 세션 ID처럼 적은 행만 가진 값입니다. `GET` 처럼 대부분의 행이 가진 값은 크게 빨라지지 않으며, 와일드카드, "포함", 제외, 비교, `@k:*` 는 이전만큼 읽습니다.

할 일은 없습니다. 시작할 때 OneUptime은 `LogItemV3` 와 `SpanItemV3` 를 다시 쓰지 않고 인덱스를 추가하고, 새 로그와 스팬은 도착하는 대로 인덱싱합니다. 그런 다음 ClickHouse가 이미 있는 로그와 스팬을 백그라운드에서 수집 및 검색과 함께 인덱싱합니다. 각 행의 속성을 한 번 읽으며, 보관 중인 모든 데이터를 한 번 검색하는 정도의 작업입니다. 오래된 날짜는 작업이 도달하는 대로 빨라집니다. 인덱스는 이 두 테이블의 크기를 몇 퍼센트 늘리며, 측정에서는 4%였습니다.

백그라운드 인덱싱 진행 상황을 보려면 `clickhouse-client` 에서 다음을 실행하세요. 아직 인덱싱 중인 테이블마다 남은 파트 수를 보여 주고, 인덱싱이 끝나면 아무것도 보여 주지 않습니다.

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

아주 큰 설치에서 인덱싱 때문에 시스템이 느려지면 멈추세요(`oneuptime` 은 기본 클러스터 이름입니다).

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

아직 도달하지 않은 날짜는 그 후 다시 병합되거나 보존 기간이 지날 때까지 이전처럼 검색됩니다.

### Kubernetes 에이전트 차트: Kubernetes AI 에이전트

`kubernetes-agent` 차트는 이제 기본으로 **Kubernetes AI 에이전트** 를 실행합니다. 이는 작은 읽기 전용 Pod 하나(`component=ai-agent`, 이미지 `oneuptime/agent`)로, OneUptime AI가 그 클러스터의 인시던트나 경고를 조사하는 동안 `kubectl` 을 실행할 수 있게 합니다. `aiAccess.enabled=true` 가 설치하던 클러스터 내 Runner를 대체합니다. OneUptime 12에서 폐지된 AI Agent와는 관련이 없습니다([독립 실행형 AI Agent를 실행했다면](#독립-실행형-ai-agent를-실행했다면)).

- **차트보다 OneUptime 서버를 먼저 업그레이드하십시오.** AI 에이전트에는 오래된 서버에는 없는 API가 필요합니다. 그런 서버에 대해서는 "This OneUptime server does not have the Kubernetes AI agent API"를 로그에 남기고 5분마다 다시 시도하는데, 그때는 차트 업그레이드가 이미 기존 클러스터 내 Runner를 제거한 뒤입니다. 서버를 업그레이드할 수 있을 때까지는 서버에 맞는 차트 버전을 설치하십시오(`--version <your OneUptime version>`).
- **업그레이드가 대기한다면 이미지를 미러링하거나 에이전트를 끄십시오.** 차트 업그레이드는 `docker.io/oneuptime/agent` 를 가져오는 Pod를 추가합니다. 노드가 미러나 이미지 허용 목록을 통해 이미지를 가져오고, `--wait` 나 `--atomic`, Terraform, Flux로 업그레이드한다면, 이미지를 미러링하고 `aiAgent.image.repository` (비공개 레지스트리라면 `aiAgent.imagePullSecrets` 도)를 설정하거나 `--set aiAgent.enabled=false` 를 전달하십시오. 그렇지 않으면 Pod가 준비되지 않고, 업그레이드가 시간 초과되며, `--atomic` 이 릴리스 전체를 롤백합니다.
- **`aiAccess` 설정은 이어집니다.** 쓰기 접근, 네임스페이스 목록, 노드 작업 스위치, `aiAccess.extraEnv` 는 대응하는 `aiAgent.*` 값을 설정할 때까지 계속 적용되며, 그 값이 항상 우선합니다. `aiAccess.enabled=false` 는 AI 에이전트를 끄지 않으며(끄는 것은 `--set aiAgent.enabled=false` 입니다), `aiAccess.image` 와 `aiAccess.resources` 는 이어지지 않습니다.
- **클러스터의 AI 설정은 유지되며**, 서버 업그레이드가 두 가지를 바꿉니다. 누군가 Runner(클러스터 내 Runner든 다른 Runner든)의 연결을 해제하거나 삭제한 클러스터는 kubectl 접근이 꺼진 상태로 시작하고, 프로젝트가 **Enable AI Command Execution** 을 한 번도 켜지 않은 클러스터의 **자동** 이나 **승인 건너뛰기** 는 **승인 요청** 이 됩니다.
- **차트를 다운그레이드하려면 `helm rollback` 을 쓰고**, `helm upgrade --version <older version>` 은 쓰지 마십시오. 오래된 차트의 스키마는 릴리스에 저장된 `aiAgent` 값을 거부합니다. 업그레이드 후 일주일 안에는 롤백이 클러스터 내 Runner를 되돌리며, AI 에이전트가 멈추면 Runner가 스스로 다시 연결됩니다. 그 뒤에는 OneUptime이 기존 Runner를 제거했을 수 있으며, 롤백한 Runner는 API나 Terraform으로 클러스터에 다시 연결하거나(클러스터의 **AI Access Runner**. 프로젝트 소유자, 프로젝트 관리자, **Edit AI Rule** 이 할 수 있습니다) 차트를 다시 업그레이드할 때까지 쓰이지 않습니다.

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

릴리스 이름과 네임스페이스가 다르면 자신의 것을 사용하십시오. 자세한 내용은 Kubernetes 에이전트 페이지의 [에이전트 업그레이드](/docs/telemetry/kubernetes-agent#에이전트-업그레이드) 에 있으며, [AI SRE – 클러스터 접근](/docs/ai/ai-sre#클러스터-액세스-oneuptime-ai가-kubectl을-실행하게-하기) 은 에이전트가 할 수 있는 일과 찾은 문제를 고치게 하는 방법을 설명합니다.

### AI가 할 수 있는 일은 AI 에이전트에서 설정합니다

Kubernetes 클러스터나 인프라 리소스에서의 조사와 수정은 이제 AI 에이전트 자체의 설정입니다. 차트의 `aiAgent.investigation` 과 `aiAgent.fixes`, 또는 리소스 AI 에이전트가 실행되는 곳의 `ONEUPTIME_AI_INVESTIGATION` 과 `ONEUPTIME_AI_FIXES` 입니다. 에이전트가 이를 보고하고, OneUptime이 이를 적용하며, AI 에이전트 페이지는 이를 읽기 전용으로 보여 줍니다. **변경** 은 무언가를 저장하는 대신 각 옵션의 명령을 보여 줍니다.

- **고른 설정은 유지됩니다.** 누군가 AI 에이전트 페이지에서 AI 설정을 고른 클러스터나 리소스는, 에이전트의 구성이 그 설정을 지정할 때까지 그것을 유지합니다. 이번 릴리스보다 오래된 에이전트나 차트는 아무것도 보고하지 않으며, 페이지가 예전처럼 설정합니다.
- **설정을 지정하는 구성이 우선합니다.** 그러면 OneUptime은 구성이 더 이상 그것을 지정하지 않을 때까지 다른 곳(AI 에이전트 페이지, API, Terraform)에서 한 변경을 거부합니다. 명령 허용 목록은 페이지에 남습니다.
- **아직 아무것도 고르지 않았다면: 에이전트의 기본값.** 조사는 켜짐, 수정은 에이전트에 쓰기 접근이 있으면 **승인 요청**, 없으면 **꺼짐** 입니다.
- 연결한 Runner를 통해 AI 명령을 실행하는 클러스터는 페이지에서 설정을 유지합니다.

명령은 [AI SRE – 클러스터 접근](/docs/ai/ai-sre#클러스터-액세스-oneuptime-ai가-kubectl을-실행하게-하기) 과 [인프라 AI 에이전트](/docs/ai/infrastructure-ai-agents#ai가-할-수-있는-일-에이전트가-설정) 에 있습니다.

### Runbook 자격 증명이 제거되었습니다

**런북 → Runner**의 **AI Access** 페이지가 없어졌고, 그 페이지가 담고 있던 Runbook 자격 증명도 함께 없어졌습니다. 이 자격 증명은 OneUptime AI 자체 명령이 SSH로 서버에, 또는 클러스터 밖의 Runner에서 Kubernetes 클러스터에 닿는 방법이었습니다. 이제 호스트와 Kubernetes 클러스터에는 자체 AI 에이전트가 있어 OneUptime AI의 명령을 자체 접근 권한으로 실행하며, Runbook 단계는 [Runbook 변수](/docs/runbooks/variables)로 로그인합니다.

업그레이드 후 달라지는 점:

- **자격 증명이 삭제됩니다.** 아직 자격 증명을 지정하던 Runbook 단계는 변수로 옮기는 작업이 다른 단계를 옮긴 것과 같은 방식으로 먼저 시크릿 Runbook 변수로 옮겨지고, 이전처럼 실행됩니다. 서버가 더 이상 키를 복호화할 수 없는 경우처럼 옮길 수 없는 자격 증명은 유지되며, 업그레이드 로그에 그 이름과 이유가 기록됩니다. 이전에 옮겨진 Kubernetes 단계는 더 이상 오래된 Runner를 위한 자격 증명이나 동작을 유지하지 않습니다. 모든 kubectl 단계에는 14.0.79 이상의 Runner가 필요합니다.
- **OneUptime AI는 SSH 명령을 실행하지 않습니다.** SSH 명령이 들어 있는 계획은 더 이상 승인되지 않으며, 업그레이드 전에 대기열에 들어간 명령은 이유를 알리며 실패합니다. 호스트는 그 [AI 에이전트](/docs/ai/infrastructure-ai-agents)를 통해, 또는 SSH 단계가 변수로 로그인하는 Runbook으로 고칩니다.
- **클러스터 밖의 Runner에 대한 클러스터의 바인딩이 해제됩니다.** OneUptime AI는 Kubernetes 에이전트 차트가 설치하는 Kubernetes AI 에이전트를 통해 그 클러스터에 닿으며, 그 AI 설정은 다른 모든 클러스터처럼 그 에이전트의 구성을 따릅니다. 아직 이전 클러스터 내 Runner에 바인딩된 클러스터는 차트를 업그레이드할 때까지 그 바인딩을 유지합니다.
- **네 가지 Runbook Credential 권한이 제거됩니다.** 그 권한을 가진 모든 팀, API 키, 사용자 지정 역할에서 제거되며, 그 밖에 가진 것은 바뀌지 않습니다.
- **API와 Terraform.** `RunbookCredential`과 Terraform 리소스 `oneuptime_runbook_credential`이 없어졌고, Kubernetes 클러스터의 `aiAccessCredentialId`(`ai_access_credential_id`)도 없어졌습니다. Runbook 단계에 `credentialId`를 주는 저장은 거부됩니다. 단계를 변수로 로그인하는 스크립트로 작성하세요.

**AI Access** 페이지의 이전 주소는 **런북 → Runner**를 엽니다.

### AI 활성화가 유일한 AI 스위치입니다

**프로젝트 설정 → AI → AI 기능** 에는 스위치가 세 개 있었습니다. **Enable Auto-Remediation** 과 **Enable AI Command Execution (for Runners)** 는 없어졌으며, 자동 해결과 Runner의 AI 명령은 **AI 활성화** 가 켜져 있으면 실행됩니다. **AI 활성화** 를 끄면 AI 없이 런북을 시작하는 자동 해결 규칙을 포함해 다른 모든 AI 기능과 함께 이것들도 멈춥니다. 따라서 이미 **AI 활성화** 가 꺼진 프로젝트는 업그레이드 후 그 규칙을 더 이상 실행하지 않습니다. 규칙을 유지하려면 **AI 활성화** 를 켜십시오.

이 두 스위치는 일부 수정을 막고 있었습니다. 스위치가 사라져도 사람의 판단 없이 시스템을 바꾸기 시작하는 일이 없도록, 서버 업그레이드는 그런 수정을 먼저 묻는 방식으로 바꿉니다.

- **Enable Auto-Remediation** 을 꺼 두었던 프로젝트에서는 **Full Auto** 규칙이 **제안** 이 되고, **자동** 이나 **승인 건너뛰기** 로 설정된 클러스터와 리소스는 **승인 요청** 이 됩니다.
- **Enable AI Command Execution** 을 한 번도 켜지 않은 프로젝트에서는 AI가 명령을 구성하게 하는 **Full Auto** 규칙이 **제안** 이 됩니다. 클러스터에 연결한 Runner를 통해(Kubernetes 자격 증명으로) AI가 접근하는 Kubernetes 클러스터는 **자동** 이나 **승인 건너뛰기** 에서 **승인 요청** 으로 바뀝니다. Kubernetes AI 에이전트를 통해 접근하는 클러스터는 모드를 유지하며, 리소스도 마찬가지입니다. 이것들에는 그 스위치가 필요한 적이 없었습니다.

꺼지는 것은 없습니다. 스위치 중 하나가 조용히 붙잡고 있던 규칙, 클러스터, 리소스가 수정을 제안하기 시작하며, 각 수정은 여전히 사람을 기다립니다. 프로젝트에서 자동 해결을 막으려면 **AI 활성화** 를 끄거나, **새 인시던트 자동 수정** 과 **새 경고 자동 수정** 을 끄십시오(인시던트 또는 경고 → AI → 설정. [새 인시던트와 경고의 수정에는 자체 스위치가 있습니다](#새-인시던트와-경고의-수정에는-자체-스위치가-있습니다) 참조). `enableAutoRemediation` 이나 `enableAiCommandExecution` (Terraform에서는 `enable_auto_remediation` 이나 `enable_ai_command_execution`)을 설정하는 API 클라이언트와 Terraform 구성은 이것들의 설정을 멈춰야 합니다.

### 새 프로젝트는 모든 AI 기능이 켜진 채로 시작합니다

업그레이드 후에 만든 프로젝트는 인시던트와 경고의 자동 조사뿐 아니라 모든 AI 기능이 켜진 채로 시작합니다. 포스트모템 초안(인시던트 → AI → 설정)과, 수정 풀 리퀘스트 및 예상된 거부 예외의 자동 보관을 포함한 AI Insights(AI → 인사이트 → 설정)입니다. OneUptime AI가 인시던트와 경고를 위해 여는 풀 리퀘스트는 수정의 일부이며, 수정은 꺼진 채로 시작합니다. [풀 리퀘스트 스위치가 자동 해결 규칙으로 옮겨졌습니다](#풀-리퀘스트-스위치가-자동-해결-규칙으로-옮겨졌습니다) 를 참조하십시오.

이미 있는 프로젝트는 현재 설정을 유지하며, 업그레이드가 무언가를 켜지는 않습니다. 켜져 있다고 해서 실행되는 것도 아닙니다. 각 기능에는 여전히 LLM 공급자(OneUptime Cloud에서는 AI 크레딧도)가 필요하고, 풀 리퀘스트를 여는 기능에는 연결된 저장소와 코드 수정 기능을 가진 Runner가 필요합니다. 각 설정 페이지에서 하나씩 끄거나, **AI 활성화** 로 모두 끄십시오.

API로 만든 프로젝트에서 이 필드 중 하나를 `false` 로 설정하면 그 기능은 꺼진 채로 유지됩니다. 이 속성들에 대한 Terraform 공급자의 기본값은 여전히 `false` 이므로, Terraform으로 만든 프로젝트는 구성에서 이것들을 `true` 로 설정하지 않는 한 꺼진 채로 시작합니다.

### AI에는 기본적으로 한도가 없습니다

AI가 스스로 하는 작업에 대한 모든 한도는 이제 선택 사항이며, 아무도 설정하지 않은 한도는 적용되지 않습니다. 기존 프로젝트에서 이 설정 중 하나를 비워 두었다면, 예전에는 기본값이 적용되었지만 이제는 한도가 없습니다.

| 설정 | 이전 | 현재 |
| --- | --- | --- |
| **조사할 최소 심각도** (경고) | 프로젝트의 상위 두 심각도 단계 | 모든 심각도 |
| **재조사 대기 시간(분)** (인시던트와 경고) | 30분 | 대기 시간 없음: 모든 인시던트와 경고를 조사 |
| **동시 인시던트 조사 최대 수**, **동시 경고 조사 최대 수** | 3, 설정한 값은 1–25로 제한됨 | 한도 없음: 모든 조사가 바로 시작 |
| **인시던트 AI 수정 작업 일일 한도**, **경고 AI 수정 작업 일일 한도** | UTC 기준 하루 25개 | 한도 없음 |
| 인시던트와 경고 밖의 AI 작업: 인사이트 분류, 그리고 예외, 인사이트, 성능에 대한 수정 작업 | 한 번에 3회 실행, UTC 기준 하루 25개 수정 작업 | 한도 없음 |
| **열린 수정 풀 리퀘스트 최대 수** (저장소의 **설정** 페이지) | 5 | 상한 없음 |

프로젝트가 이미 설정한 값은 그대로 유지되며, 아무것도 마이그레이션되지 않습니다. 동시 실행 상한이 더 이상 25로 제한되지 않는다는 점을 빼면 예전처럼 동작하며, 상한은 1 이상의 어떤 숫자든 될 수 있습니다. 조사는 상한이 있는 레인에서만 빈자리를 기다리며 대기열에 들어가고, 대기 중인 조사는 여전히 30분 뒤 만료됩니다. 0은 예전에 일시 중지하던 곳에서 여전히 일시 중지합니다. 하루 수정 작업 한도가 0이면 그 레인의 수정 작업을 일시 중지하고, **열린 수정 풀 리퀘스트 최대 수** 가 0이면 그 저장소에서 AI 수정 풀 리퀘스트를 막습니다. 대기 시간은 여전히 최대 1440분(하루)으로 제한됩니다.

예전 한도를 유지하려면 직접 설정하십시오. **인시던트 → AI → 설정** 과 **경고 → AI → 설정** 에서 **조사할 최소 심각도**, 대기 시간, 동시 실행 상한, 하루 수정 작업 한도를, 각 저장소의 **설정** 페이지에서 **열린 수정 풀 리퀘스트 최대 수** 를 설정합니다. 인시던트와 경고 밖의 AI 작업에는 설정이 없으므로 이 한도 없이 실행됩니다. **인시던트 AI 토큰 일일 한도** 와 **경고 AI 토큰 일일 한도** (0은 여전히 그 레인을 일시 중지합니다)이나 조사 시간 한도는 바뀌지 않습니다. 이것들은 이미 기본적으로 설정되지 않은 상태, 즉 한도가 없는 상태였습니다.

인시던트와 경고의 사이드 메뉴에서도 AI 페이지가 바뀌었습니다. 각 메뉴의 **AI** 섹션은 **에피소드** 바로 다음에 있고 열 때까지 접혀 있으며, OneUptime AI가 그 신호 유형에 대해 하는 모든 일을 담고 있습니다. 새로 생긴 **인사이트** 와 **로그**, 그다음 **조사** 라고 불리던 페이지인 **설정**, **해결** 이라고 불리던 페이지인 **자동 해결 규칙** 입니다. 주소는 `…/settings/ai` 와 `…/settings/auto-remediation-rules` 에서 `…/ai/settings` 와 `…/ai/auto-remediation-rules` 로 옮겨졌습니다. 기존 주소는 새 페이지를 열므로 북마크는 계속 동작합니다.

### AI 실행에는 이제 시간 제한만 남았습니다

OneUptime AI의 실행은 전에는 정해진 횟수에서 멈췄습니다. 예를 들어 조사는 모델 호출 100회와 도구 호출 300회, 코드 작업은 모델 호출 40회와 출력 토큰 100,000개였습니다. 이 한도는 없어졌습니다. 이제 실행은 작업에 필요한 만큼 호출하며, 최대 120분 동안 계속됩니다. 시간 제한이 설정되지 않은 조사는 전에는 제한이 없었지만, 이제는 역시 120분에 멈춥니다. 같은 자리를 맴도는 조사나 답변은 여전히 루프 감지가 멈추며, 어떤 실행이든 멈출 수 있습니다.

기존 프로젝트에서는 어려운 질문에 전보다 많은 호출이 쓰일 수 있고, 그만큼 토큰과, OneUptime Cloud에서는 AI 크레딧도 더 쓰입니다. 하루 사용량은 여전히 프로젝트의 일일 한도가 제한합니다. 모든 실행을 더 작게 제한하려면 **프로젝트 설정 → AI → AI 기능** 의 **추가 설정** 에서 **실행당 모델 호출 수**, **실행당 도구 호출 수**, **실행당 토큰 수** 또는 **실행당 시간 제한(분)** 을 설정하세요. 그중 하나에 도달한 실행은 찾은 것으로 답하고 어떤 한도 때문에 멈췄는지 알려 줍니다. 마이그레이션되는 것은 없습니다. 전에는 이 설정이 있는 프로젝트가 없었습니다.

이번 릴리스 이전의 Runner는 여전히 모델 호출 40회와 출력 토큰 100,000개에서 코드 작업을 멈춥니다. 이 한도를 없애려면 Runner를 업그레이드하세요.

### 하루 AI 한도를 위해 AI Logs에 인덱스가 추가됩니다

프로젝트의 하루 AI 한도(**프로젝트 설정 → AI → AI 기능 → 추가 설정**)와 인시던트 및 경고의 하루 토큰 한도는 AI를 호출할 때마다 그날의 AI Logs를 합산합니다. 지금까지는 프로젝트가 기록한 모든 AI Logs를 읽었으며, 자체 호스팅 설치는 그것을 모두 보관합니다. 업그레이드는 AI Logs(`LlmLog`)에 프로젝트와 각 호출 시각에 대한 인덱스를 추가하므로, 각 검사는 그날의 것만 읽습니다. AI Logs 페이지도 프로젝트의 로그를 더 빨리 나열합니다.

할 일은 없습니다. 인덱스는 업그레이드 중에 온라인으로 만들어지며(`CREATE INDEX CONCURRENTLY`), 만드는 동안에도 AI 호출은 계속 동작합니다. 큰 AI Logs 테이블에서는 몇 분 걸립니다. 생성은 백업처럼 오래 실행 중인 트랜잭션 하나 뒤에서 최대 2분 기다리며, 최대 15분 동안 실행됩니다. 끝내지 못하더라도 업그레이드는 완료되며, 한도는 인덱스 없이 계속 동작하고, 로그에 그 사실과 인덱스를 만드는 방법이 기록됩니다. OneUptime 데이터베이스에서 트랜잭션 밖에서 언제든 다음을 실행하십시오.

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

완료되지 않은(INVALID) 사본이 남았다고 로그에 나오면, 먼저 `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";` 로 삭제하십시오. 이는 업그레이드 중에 백업이 실행될 때 일어납니다. 백업은 끝날 때까지 테이블을 붙잡습니다. 업그레이드 전에 이 방법으로 만든 인덱스는 그대로 유지됩니다.

`migrate.hook: true` 인 Helm에서는 `helm upgrade` 가 마이그레이션을 기다리며, 기본값은 5분입니다. AI Logs 테이블이 매우 크다면 이번 업그레이드를 `--timeout 20m` 으로 실행하십시오.

### 새 인시던트와 경고의 수정에는 자체 스위치가 있습니다

**인시던트 → AI → 설정** 과 **경고 → AI → 설정** 에는 각각 새 스위치 **새 인시던트 자동 수정** 과 **새 경고 자동 수정** 이 있습니다. 꺼져 있는 동안에는 그 종류의 새로운 것이 아무것도 수정되지 않습니다. Kubernetes 클러스터나 호스트의 수정도, 자동 해결 규칙도 없습니다. OneUptime AI가 인프라를 바꾸게 하므로 새 프로젝트에서도 꺼진 채로 시작합니다. **AI 활성화** 는 여전히 모든 AI를 한 번에 끕니다.

업그레이드는 각 프로젝트가 예전에 수정하던 것을 계속 수정하게 합니다.

- 인시던트(또는 경고)에 대한 활성화된 자동 해결 규칙이 있던 프로젝트나, Kubernetes 클러스터나 호스트 중 어느 하나에 수정이 켜져 있던 프로젝트에서는 스위치가 켜집니다. 그 밖의 경우에는 꺼집니다.
- 규칙이 설정되어 있으면 이제 그중 하나와 일치하는 인시던트만 수정됩니다. 지금까지 OneUptime AI는 규칙 내용과 관계없이 연결된 클러스터와 호스트의 모든 인시던트를 수정했기 때문에, 활성화된 규칙이 있고 클러스터나 호스트에 수정이 켜진 프로젝트에는 모든 인시던트와 일치하고 OneUptime AI가 수정하게 하는 규칙 **Fix every incident with OneUptime AI** (또는 **Fix every alert with OneUptime AI**)가 하나 더 생깁니다. 다른 규칙과 일치하는 것만 수정하려면 이 규칙을 삭제하십시오.
- 자동 해결 규칙은 이제 세 가지를 묻습니다. 어떤 인시던트인지(조건), **수정 방법** (**OneUptime AI** 또는 **런북**), **승인** (**수정 전에 승인 요청** 또는 **승인 없이 수정**)입니다. AI 설정이 없는 기존 규칙은 **런북** 규칙이며 예전처럼 런북을 실행합니다. AI가 명령을 구성하거나 런북을 고르게 하던 규칙은 계속 그렇게 합니다. 그 밖의 설정(명령 허용 목록, 명령 Runner, 검증 기간, 자동 해결)은 유지되며, API나 Terraform으로 설정합니다. 대시보드는 더 이상 이것들을 보여 주지 않습니다.
- 규칙은 별도의 페이지에서 AI 설정 페이지의 **추가 설정** 으로 옮겨졌으며, 어떤 인시던트(또는 경고)를 조사할지 좁히는 새 **조사 규칙** 옆에 있습니다. 조사 규칙이 없으면 모두 조사합니다. `…/ai/auto-remediation-rules` 와 `…/settings/auto-remediation-rules` 는 AI 설정 페이지를 엽니다.

API 클라이언트와 Terraform 구성은 프로젝트의 `enableAutomaticIncidentRemediation` 과 `enableAutomaticAlertRemediation` (Terraform에서는 `enable_automatic_incident_remediation` 과 `enable_automatic_alert_remediation`)으로 수정을 켤 수 있으며, 규칙의 `remediationAction` (`OneUptimeAI` 또는 `Runbooks`)으로 수정 방법을 지정할 수 있습니다. 이를 지정하지 않고 만든, 런북이 있고 AI 설정이 없는 규칙은 예전에 실행되던 대로 **런북** 규칙입니다.

### 풀 리퀘스트 스위치가 자동 해결 규칙으로 옮겨졌습니다

**Open a fix pull request when an investigation finds a code change** 와 **Open a pull request that adds missing telemetry** 는 더 이상 **인시던트 → AI → 설정** 과 **경고 → AI → 설정** 의 스위치가 아닙니다. 대신 각 자동 해결 규칙이 **추가 필드** 의 **수정 풀 리퀘스트** 와 **텔레메트리 풀 리퀘스트** 로 가지며, 둘 다 새 규칙에서 켜져 있습니다. 풀 리퀘스트는 여전히 **새 인시던트 자동 수정** (또는 **새 경고 자동 수정**) 이 켜져 있는 동안에만 스스로 열립니다:

- 규칙이 없으면 두 풀 리퀘스트가 연결된 어느 저장소에서든 열립니다.
- 규칙이 있으면 풀 리퀘스트는 규칙과 일치하는 인시던트(또는 경고)에 대해서만, 일치하는 규칙에서 그것이 켜져 있을 때, 일치하는 규칙이 **코드 저장소** 에서 지정한 저장소에서만 열립니다. 아무것도 지정하지 않은 규칙은 연결된 모든 저장소를 허용하며, 조사 규칙도 같은 방식으로 OneUptime AI가 읽을 수 있는 저장소를 지정합니다.

모든 프로젝트는 선택을 그대로 유지합니다:

- 수정이 꺼져 있거나 두 스위치가 모두 켜져 있던 프로젝트는 규칙을 그대로 유지하며, 규칙의 스위치는 켜진 상태로 시작합니다.
- 수정이 켜져 있고 스위치가 꺼져 있던 프로젝트는 그 종류의 각 규칙에서 그 스위치가 꺼집니다. 그 종류의 활성화된 규칙이 없으면 규칙 **All incidents** (또는 **All alerts**) 하나가 추가됩니다. 이 규칙은 모든 대상과 일치하고, 규칙이 없을 때의 OneUptime AI처럼 묻지 않고 수정하며, 두 스위치를 프로젝트의 설정대로 유지합니다. 그 풀 리퀘스트를 열려면 이 규칙에서 스위치를 켜거나 규칙을 삭제하십시오.
- 조사의 **Open Fix PR from this analysis** 는 바뀌지 않습니다.

규칙의 **Runner** 에는 내 Runner와 **글로벌 Runner** 가 표시됩니다. **AI agent on the cluster or host** 는 없어졌습니다. 영향을 받은 클러스터나 호스트의 명령은 규칙이 무엇을 고르든 항상 그 AI 에이전트를 거칩니다. 아무것도 고르지 않았던 규칙은 **글로벌 Runner** 로 표시되며 이전처럼 수정합니다. OneUptime AI는 글로벌 Runner에서 Bash 명령을 실행하지 않습니다.

API 클라이언트와 Terraform 구성에서는 프로젝트 필드 `enableAutomaticIncidentCodeFixes`, `enableIncidentInstrumentationFixTasks`, `enableAutomaticAlertCodeFixes`, `enableAlertInstrumentationFixTasks`(Terraform의 `enable_automatic_incident_code_fixes` 등)가 없어집니다. 구성에서 제거하십시오. 자동 해결 규칙의 `openCodeFixPullRequests` 와 `openTelemetryPullRequests`(`open_code_fix_pull_requests` 와 `open_telemetry_pull_requests`)는 설정하지 않으면 `true` 이며, 두 종류의 규칙 모두 `codeRepositories`(`code_repositories`)에 저장소를 지정합니다. 비어 있으면 연결된 모든 저장소입니다.

### 조사 규칙과 자동 해결 규칙은 이제 AI 규칙입니다

**인시던트 → AI → 설정** 과 **경고 → AI → 설정** 의 **추가 설정** 아래에는 규칙 표가 두 개 있었습니다. OneUptime AI가 조사하는 인시던트(또는 경고)를 좁히는 조사 규칙과, 수정하는 대상과 방법을 좁히는 자동 해결 규칙입니다. 조사 없는 수정은 없으므로 이제 하나의 표, **AI 규칙** 이 되었습니다. 규칙의 조건은 한 번만 쓰고, 규칙은 일치하는 대상을 OneUptime AI가 언제 조사할지, 그리고 그것을 수정할지와 그 방법을 정합니다. [조사하고 수정하는 인시던트](/docs/ai/ai-sre#조사하고-수정하는-인시던트)를 참고하세요.

업그레이드 후에도 각 프로젝트의 AI는 인시던트와 경고 모두에 대해 하던 일을 그대로 합니다.

- 같은 인시던트와 일치하고(같은 조건, 둘 다 활성화 또는 둘 다 비활성화) 같은 MCP 서버, 코드 저장소, LLM 공급자를 허용하는 조사 규칙과 자동 해결 규칙은 하나의 규칙이 됩니다. 자동 해결 규칙이 조사 규칙의 대기 후에 조사도 하게 됩니다. 이름, 수정, 런북, Runner, 풀 리퀘스트 스위치는 그대로 유지됩니다.
- 그 밖의 조사 규칙은 이름, 조건, 대기, MCP 서버, 코드 저장소, LLM 공급자를 그대로 가진 채, 조사하고 수정하지 않는 AI 규칙이 됩니다.
- 그 밖의 자동 해결 규칙은 이전처럼 수정합니다. 활성화된 조사 규칙이 조사 대상을 정하던 곳에서는 조사하지 않으므로(**조사 및 수정** 열에 **조사 안 함** 이 표시됨) 조사 대상은 바뀌지 않습니다. 그렇지 않던 곳에서는 LLM 공급자를 고르지 않는 한 조사도 합니다. 그리고 활성화된 규칙이 이제 조사하게 되면, 프로젝트에 **Investigate every incident**(또는 **Investigate every alert**)도 추가됩니다. 모든 대상을 조사하고 아무것도 수정하지 않는 규칙으로, 모든 인시던트가 계속 조사되게 합니다. 단, 조사하는 규칙이 이미 모든 대상과 일치하면 추가되지 않습니다.
- 활성화된 조사 규칙이 조사 대상을 정하고 활성화된 자동 해결 규칙이 수정 대상을 정하지 않던 곳에서는, 수정이 켜져 있는 동안 모든 인시던트가 수정되었습니다. 수정이 켜진 프로젝트에는 **Fix every incident**(또는 **Fix every alert**)가 추가됩니다. 규칙이 없을 때 OneUptime AI가 하던 대로 모든 대상을 수정하고 조사는 하지 않는 규칙입니다. 수정이 꺼진 프로젝트에는 수정하는 규칙이 추가되지 않습니다. 나중에 그 프로젝트에서 수정을 켜려면 먼저 수정하는 규칙을 추가하세요. 규칙이 있으면 OneUptime AI는 수정하는 규칙과 일치하는 대상만 수정합니다.

API 클라이언트와 Terraform 구성: AI 규칙은 `/api/auto-remediation-rule` 에 있는 `AutoRemediationRule` 이며, 자동 해결 규칙이 가졌던 경로, 권한, ID를 그대로 씁니다. `investigates` 와 `fixes` 가 규칙이 하는 일을 나타내며(설정하지 않으면 `false` 와 `true` 이므로 이전에 작성된 클라이언트는 계속 수정만 하는 규칙을 만듭니다), `onlyIfOpenAfterMinutes` 가 대기 시간입니다. Terraform에서는 `oneuptime_ai_rule` 입니다. `oneuptime_auto_remediation_rule` 도 계속 동작하지만 더 이상 권장되지 않으며, `moved` 블록으로 규칙을 교체하지 않고 옮길 수 있습니다. 조사 규칙의 경로 `/api/ai-investigation-rule` 은 대신 쓸 것을 알려 주며 `410 Gone` 으로 응답하고, `oneuptime_investigation_rule` 은 없어졌습니다. 그런 규칙은 `investigates` 를 `true`, `fixes` 를 `false` 로 설정한 `oneuptime_ai_rule` 로 작성하세요.

규칙의 권한은 자동 해결 규칙의 권한이며, 이름이 **Create AI Rule**, **Edit AI Rule**, **Delete AI Rule**, **Read AI Rule** 로 바뀌었습니다. 이 권한을 가진 사용자 지정 역할은 이제 조사만 하는 규칙도 관리할 수 있습니다. 이전에는 프로젝트 소유자나 프로젝트 관리자가 필요했습니다.

### 에디션과 라이선스 확인하기

- **관리자 대시보드 헤더의 에디션 라벨** 은 실행 중인 에디션을 알려 주며, Enterprise Edition에서는 라이선스 상태도 함께 알려 줍니다.
- **Compose:** `docker compose images` 는 실행 중인 태그를 나열합니다. Enterprise Edition에서는 모든 OneUptime 이미지에 `enterprise-` 접두사가 붙습니다.
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` 는 Pod가 실행하는 이미지를 출력하며, 같은 접두사 규칙이 적용됩니다.
- SCIM 엔드포인트로 두 경우를 구분할 수 있습니다. `404` 는 이 이미지에 `ee/` 가 없다는 뜻(Community Edition)이고, `402` 나 `403` 은 Enterprise Edition이 주의가 필요한 라이선스로 실행 중이라는 뜻입니다.

### 13으로 롤백하기

- 두 에디션과 두 릴리스는 같은 데이터를 읽으며, 스키마 변경은 13이 무시하는 NULL 허용 열 하나뿐이므로, 이미지를 롤백해도 데이터베이스 작업은 필요 없습니다.
- **Docker Compose:** 실행하던 13 릴리스를 체크아웃하고(`git checkout 13.0.8`), `APP_TAG` 를 그 릴리스로 설정한 다음(`13.0.8`, 또는 `enterprise-13.0.8`), `npm run pull` 과 `npm start` 를 실행하십시오. `npm run rollback` 은 14.0.94까지만 되돌아갑니다. 13에서는 `IS_ENTERPRISE_EDITION=true` 가 엔터프라이즈 기능을 켜므로, 쓰고 있었다면 되돌려 두십시오.
- **Helm:** `helm rollback my-oneuptime`, 또는 `image.tag` 를 `13.0.8` 로 고정합니다.
- 14를 실행해도 엔터프라이즈 설정은 건드려지지 않으므로, 롤백하면 원래대로의 설정을 찾게 됩니다.

> [!TIP]
> Enterprise Edition에서는 평가판 기간이 끝날 때가 아니라 업그레이드하는 날 라이선스를 활성화하십시오. SCIM 프로비저닝과 감사 로깅을 계속 실행하게 하는 것은 활성화이며, 평가판 기간은 처음 설치한 날이 아니라 이번 업그레이드부터 계산됩니다.

## OneUptime 12 → 13 업그레이드

OneUptime 13은 내장 캐시 및 큐 엔진을 Redis에서 [Valkey](https://valkey.io) 로 바꿉니다. Redis 7.4는 BSD 라이선스를 떠났고, 원래 Redis 기여자 대부분이 Valkey로 옮겨 갔습니다. Valkey는 Redis 7.2의 포크이며 같은 프로토콜을 씁니다. 소켓 위로는 아무것도 바뀌지 않았으며, 원한다면 여전히 OneUptime이 실제 Redis나 Redis 호환 관리형 서비스를 쓰게 할 수 있습니다.

설정하는 모든 것의 이름이 이제 Valkey를 따릅니다. 설정은 `VALKEY_*`, Helm 값은 `valkey:` / `externalValkey:`, Kubernetes 객체는 `<release>-valkey*` 입니다. **기존 이름도 모두 계속 동작하므로**, 손대지 않은 `config.env` 나 `values.yaml` 은 그대로 업그레이드되어 계속 실행됩니다. 꼭 수정해야 하는 설정은 없고, 마이그레이션할 데이터도 없습니다. 캐시는 신뢰할 수 있는 원본이 아니며, Postgres와 ClickHouse는 건드리지 않습니다.

해야 할 일은 배포 방식에 따라 다릅니다.

- **Docker Compose:** 평소처럼 업그레이드하되, 중요한 플래그가 하나 있습니다. [Docker Compose 업그레이드](#docker-compose-업그레이드) 를 참조하십시오.
- **Helm:** 값은 바꿀 필요가 없지만, 캐시 Pod가 다시 만들어지고 빈 상태로 돌아옵니다. [Helm 업그레이드](#helm-업그레이드) 를 참조하십시오.
- **직접 운영하는 캐시를 OneUptime이 쓰게 하는 경우** (관리형 Redis, ElastiCache, Memorystore, 자체 Valkey): [직접 운영하는 캐시를 쓰는 경우](#직접-운영하는-캐시를-쓰는-경우) 를 읽으십시오. 이것은 조용히 서버에 도달하지 못하게 될 수 있는 유일한 구성입니다.
- **Kubernetes 객체 이름을 기준으로 한 대시보드, 경고, 네트워크 정책, 스크립트가 있는 경우:** 그 이름이 바뀝니다. [Helm 업그레이드](#helm-업그레이드) 를 참조하십시오.

### 바뀐 것과 바뀌지 않은 것

| | 12까지 | 13부터 |
| --- | --- | --- |
| 엔진 | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 설정 | `REDIS_*` | `VALKEY_*` – `REDIS_*` 도 여전히 읽음 |
| Compose 서비스 | `redis` | `valkey` – 여전히 호스트 이름 `redis` 에 응답 |
| Helm 값 | `redis:`, `externalRedis:` | `valkey:`, `externalValkey:` – 기존 키도 여전히 적용 |
| Kubernetes 객체 | `<release>-redis`, `<release>-redis-master` | `<release>-valkey`, `<release>-valkey-master` |
| 생성되는 Secret | `<release>-redis` 의 `redis-password` | `<release>-valkey` 의 `valkey-password` |
| 외부 캐시 Secret | `<release>-external-redis` | `<release>-external-valkey` |

이름이 바뀐 설정 열 개는 `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_DB`, `VALKEY_USERNAME`, `VALKEY_PASSWORD`, `VALKEY_IP_FAMILY`, `VALKEY_TLS_CA`, `VALKEY_TLS_CERT`, `VALKEY_TLS_KEY`, `VALKEY_TLS_SENTINEL_MODE` 입니다. 두 이름 모두로 설정이 있으면 앱은 `VALKEY_*` 쪽을 우선합니다. Helm 차트는 이 충돌을 반대로 해결합니다. 기존 `redis:` 키가 새 기본값보다 우선하므로, 손대지 않은 값 파일은 예전과 똑같이 동작합니다.

**캐시는 한 번 다시 시작합니다**. 컨테이너가 교체되므로 두 배포 방식 모두 마찬가지입니다. 캐시는 빈 상태로 돌아오며, 이전 캐시가 가지고 있던 것은 아무것도 넘어오지 않습니다. 캐시된 값은 사라지고, 대기 중이거나 지연되었거나 백오프 중이던 BullMQ 작업은 잃게 됩니다. 반복 작업과 cron 작업은 다시 연결할 때 스스로 다시 등록됩니다. 전송 중인 텔레메트리나 워크플로 재시도가 중요하다면 한가한 시간에 업그레이드하십시오.

### Docker Compose 업그레이드

일반 업데이트만 하면 됩니다.

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **Compose를 직접 실행한다면 `--remove-orphans` 를 쓰십시오.** `npm run update` 와 `npm run start` 는 이미 이 플래그를 전달하며, 기존 `redis` 컨테이너를 제거하는 것이 바로 이 플래그입니다. 그 컨테이너를 계속 실행해 두면 컨테이너 두 개가 호스트 이름 `redis` 에 응답하며, 연결이 무작위로 오래된 컨테이너에 도달합니다.
- **`config.env` 는 다시 쓰이지 않습니다.** `npm run update` 는 보통 `config.example.env` 에 있고 파일에 없는 설정을 모두 추가하지만, 이 열 개는 이름 변경으로 인식하고 값(`REDIS_PASSWORD` 포함)을 그 자리에 그대로 둡니다. 유지한 설정은 출력됩니다.
- 자신의 키를 `VALKEY_*` 로 바꾸는 것은 선택 사항이며, 나중에 안전하게 할 수 있습니다. 설정 하나에는 이름 하나만 설정하십시오.
- **`docker-compose.override.yml` 에서 캐시 변수를 설정한다면 `VALKEY_*` 로 이름을 바꾸십시오.** 기본 파일은 이제 `REDIS_HOST` 에서 `VALKEY_HOST` 를 설정하고, 앱은 `VALKEY_HOST` 를 먼저 읽으므로, `REDIS_HOST` 만 설정하는 재정의는 더 이상 우선하지 않습니다.

### Helm 업그레이드

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **값을 바꿀 필요는 없습니다.** `redis:` 와 `externalRedis:` 는 여전히 동작합니다. 그 아래에 설정한 것은 새 기본값 `valkey:` / `externalValkey:` 위에 덧입혀지며, `helm upgrade` 는 찾은 기존 키를 나열한 `DEPRECATED VALUES` 알림을 출력합니다. 편할 때 이름을 바꾸십시오.
- **바뀌는 비밀번호는 없습니다.** 차트는 기존 Secret `<release>-redis` 에서 비밀번호를 읽어, 새 비밀번호를 만들지 않고 `<release>-valkey` 로 옮깁니다.
- **기존 Secret 두 개는 모두 유지됩니다.** `<release>-redis` 와, 자체 캐시를 쓰는 경우의 `<release>-external-redis` 에는 `helm.sh/resource-policy: keep` 주석이 붙어 있어, 이제 쓰이지 않는 사본을 담은 채 남습니다. 업그레이드가 안정되면 삭제하십시오. 단, 먼저 [롤백](#12로-롤백하기) 을 읽으십시오.
- **객체 이름이 바뀝니다.** `<release>-redis` 나 `<release>-redis-master` 를 기준으로 하는 모든 것(Grafana 대시보드, 경고 규칙, NetworkPolicy, ServiceMonitor, 백업 작업)을 업데이트하십시오.
- Service는 기존 이름 `<release>-redis-master` 로도 게시되므로, 아직 교체되지 않은 Pod는 롤아웃 내내 이름을 확인하지 못하는 대신 스스로 다시 연결합니다. 모든 워크로드가 교체되면 `valkey.legacyServiceAlias: false` 를 설정해 이 이름을 없애십시오.
- **`persistence.enabled: true` 를 설정했다면**, 새 StatefulSet이 새 볼륨 `data-<release>-valkey-0` 을 요청합니다. 기존 `data-<release>-redis-0` 에는 아무것도 저장된 적이 없으므로, 비용이 나가지 않도록 삭제하십시오.

### 직접 운영하는 캐시를 쓰는 경우

OneUptime이 운영하지 않는 캐시를 쓰게 하는 것은 여전히 완전히 지원되며, 반대편 서버는 Valkey, Redis, Redis 호환 관리형 서비스 중 무엇이든 될 수 있습니다. 바뀌는 것은 그것을 설정하는 블록의 이름입니다.

- 값 파일에서 `externalRedis:` 를 `externalValkey:` 로 바꾸십시오. 선택 사항이지만(기존 키도 여전히 적용됩니다), 이제 차트가 문서화하는 것은 이쪽입니다.
- 차트는 새 이름 `<release>-external-valkey` 로 Secret을 다시 만듭니다. 기존 `<release>-external-redis` 는 유지되지만 더 이상 업데이트되지 않으므로, 자신의 매니페스트가 이름으로 그것을 참조한다면 참조 대상을 바꾸십시오.
- **`extraEnv` 재정의는 캐시에 도달하지 않게 되며, 이 실패는 조용히 일어납니다.** `externalValkey:` 블록 대신 `extraEnv: [{name: REDIS_HOST, ...}]` 로 관리형 캐시를 가리킨다면, 항목은 여전히 `REDIS_HOST` 자리를 차지하지만 이제 앱은 `VALKEY_HOST` 를 먼저 읽으며, 차트는 그 값을 자체 클러스터 내 캐시로 설정합니다. 재정의는 Pod 사양에 있지만 무시됩니다. 그 항목들을 `VALKEY_*` 로 이름을 바꾸거나, 지원되는 방법인 `externalValkey:` 로 설정을 옮기십시오. `helm upgrade` 는 차트 전체의 `extraEnv` 항목에 대해 경고하지만, 서비스별 `<service>.extraEnv` 목록은 볼 수 없으므로 그것들은 직접 확인하십시오. Compose에서 같은 경우는 `REDIS_HOST` 만 설정하는 재정의 파일입니다.

### 업그레이드 확인하기

- **관리자 대시보드 → OneUptime 상태 → Valkey** 에 메모리 수치와 함께 "Connected"가 표시되어야 합니다. 이는 상태 경고 이메일이 쓰는 것과 같은 도달 가능성 검사입니다.
- **Compose:** `docker compose ps` 에 `valkey` 서비스가 나오고 `redis` 컨테이너는 나오지 않습니다.
- **Helm:** `kubectl get pods,svc -n <namespace>` 에 Running 상태의 `<release>-valkey-0` 과 Service `<release>-valkey-master` 가 나옵니다. 업그레이드가 출력한 사용 중단 알림을 다시 보려면 `helm get notes my-oneuptime` 을 실행하십시오.
- 더 자세히 보려면 `HelmChart/Public/diagnose.sh` 가 캐시 메모리, 제거, 연결 상태를 보고하며, 기존 객체 이름과 새 객체 이름을 모두 이해합니다.

### 12로 롤백하기

- **Helm:** `helm rollback` 은 동작합니다. 12 차트가 자신이 만든 Secret `<release>-redis` 가 아직 그 자리에 있는 것을 찾아 비밀번호를 재사용하기 때문입니다. 기존 Secret을 유지하는 이유가 이것입니다. 13에 머무를 것이 확실해질 때까지 삭제하지 마십시오.
- **Docker Compose:** 확실해질 때까지 `config.env` 에서 `REDIS_*` 이름을 유지하십시오. OneUptime 12는 `REDIS_*` 만 읽으므로, 키 이름을 바꾼 `config.env` 로 롤백하면 캐시에 비밀번호가 설정되지 않은 채로 남고, 캐시는 Compose 네트워크에서 완전히 열린 채로 시작하며 앱은 인증하지 못합니다. 두 이름을 같은 값으로 모두 유지하는 방법도 동작합니다.
- 롤백하면 캐시가 다시 한 번 재시작되며, 같은 콜드 스타트 비용이 듭니다.

### 의도적으로 Redis로 남긴 이름

이것들은 실수가 아니며, 어느 것도 조치가 필요하지 않습니다.

- **API의 형태는 그대로입니다.** 인스턴스 상태 페이로드의 `components.redis` 와 `summary.redis`, 경로 `/api/admin/health/redis`, 관리자 Query Console의 엔진 값 `redis` 는 표시용 텍스트가 아니라 프로토콜 키입니다. 이것들을 기준으로 작성한 스크립트는 계속 동작합니다.
- **Redis 프로토콜 용어:** `redis-cli`, `INFO` 의 `redis_version` 필드, 상태 알림이 비교에 쓰는 메모리 기준선의 저장 키. 이 키의 이름을 바꾸면 모든 인스턴스의 기록이 버려집니다.
- **기본 호스트 이름은 18.7까지 `redis`로 남아 있었습니다**. `VALKEY_HOST`와 `REDIS_HOST`를 모두 설정하지 않는, 직접 작성한 매니페스트와 단순한 `docker run` 구성을 위한 것입니다. 19.0.0부터는 기본값이 없습니다. [19에서 해야 할 일](#19에서-해야-할-일)을 참고하십시오.
- 내부 클래스 이름과 Postgres 열 이름. 독자가 볼 일이 없으며, 이름을 바꾸면 마이그레이션이 필요합니다.

## OneUptime 11 → 12 업그레이드

OneUptime 12는 두 구성 요소를 하나로 합칩니다. **Runbook Agent** (런북 단계를 실행하려고 자신의 호스트에 설치하던 컨테이너)와 **AI Agent** (AI 코드 수정을 하던 서비스)는 이제 하나의 구성 요소인 **OneUptime Runner** 가 되었으며, Docker 이미지 `oneuptime/runner` 로 제공됩니다. 기존 이미지 `oneuptime/runbook-agent` 와 `oneuptime/ai-agent` 는 더 이상 빌드하거나 게시하지 않습니다. 기존 태그는 계속 가져올 수 있지만, 앞으로 업데이트되지 않습니다.

Runner는 대시보드에서 Runner마다 켜고 끄는 여러 **기능** 을 가질 수 있는 설치된 컨테이너 하나입니다. **런북 실행** (기본으로 켜짐), **Runs AI Code Fixes** (기본으로 꺼짐), **AI 해결 명령 실행** (기본으로 꺼짐)입니다. 기능 변경은 Runner의 다음 하트비트에서 반영되며, 다시 시작할 필요가 없습니다. 이 구성 요소가 평소 어떻게 동작하는지는 [Runner](/docs/runbooks/agents) 를 참조하십시오.

해야 할 일은 배포 방식에 따라 다릅니다.

- **모두:** [자동으로 일어나는 일](#자동으로-일어나는-일) 과 [옮겨진 대시보드 페이지](#옮겨진-대시보드-페이지) 를 읽으십시오.
- **호스트에 Runbook Agent를 설치한 경우:** 새 이미지로 다시 배포하십시오. [Runbook Agent 다시 배포하기](#runbook-agent-다시-배포하기) 를 참조하십시오.
- **Docker Compose:** 환경 변수 이름 변경과 **보안에 관련된 단계 하나** 가 있습니다. [Docker Compose 배포](#docker-compose-배포) 를 참조하십시오.
- **Helm:** 값 파일의 이름 변경이며, 건너뛰면 검증에 실패합니다. [Helm 배포](#helm-배포) 를 참조하십시오.
- **에이전트 권한을 직접 부여받았던 API 키:** 다시 부여하십시오. [권한: 팀은 마이그레이션되고 API 키는 마이그레이션되지 않습니다](#권한-팀은-마이그레이션되고-api-키는-마이그레이션되지-않습니다) 를 참조하십시오.

### 자동으로 일어나는 일

데이터베이스에서 손으로 할 일은 없습니다. v12는 처음 시작할 때 다음을 하는 마이그레이션을 실행합니다.

- Postgres 테이블과 열의 이름을 바꿉니다(`RunbookAgent` → `Runner`, `RunbookAgentJob` → `RunnerJob`, 그리고 그에 맞는 소유자, 라벨, 조인 테이블). Runner의 ID, 키, 작업 기록은 건드리지 않습니다. 이는 이름 변경이지 재등록이 아닙니다.
- **팀** 에 대한 모든 권한 부여를 기존 권한 이름 `…RunbookAgent…` 에서 새 이름 `…Runner…` 로 옮기므로, 팀 역할은 다시 할당하지 않아도 계속 동작합니다. (API 키에 대한 직접 부여는 예외입니다. 아래를 참조하십시오.)

API도 호환성을 유지합니다.

- `/api/runbook-agent`, `/api/runbook-agent-job`, `/api/runbook-agent-owner-team`, `/api/runbook-agent-owner-user` 에 대한 요청은 서버에서 해당하는 `/runner…` 로 다시 쓰이므로, 기존 스크립트는 계속 동작합니다.
- 에이전트용 수집 경로 `/runbook-agent-ingest` 는 새 `/runner-ingest` 와 함께 계속 제공되므로, **아직 다시 배포하지 않은 Runbook Agent 컨테이너는 v12 서버에 대해 하트비트를 보내고 Bash와 JavaScript 단계를 계속 실행합니다**. 각 컨테이너는 다시 배포해야 할 에이전트를 알려 주는 사용 중단 경고를 서버에 기록합니다.

### Runbook Agent 다시 배포하기

기존 에이전트는 Bash와 JavaScript 단계를 그대로 계속 실행하므로 이것이 업그레이드를 막지는 않지만, 곧 하십시오.

- **SSH와 Kubernetes 단계(v12에서 추가)는 기존 에이전트에서 실패합니다.** 서버는 기존 에이전트가 그것을 가져가는 것을 막지 않으므로, 아직 `runbook-agent` 이미지에 있는 에이전트는 SSH나 Kubernetes 작업을 가져가서 `Unsupported step type` 으로 실패시킵니다. 보통은 런북이 실행되는 인시던트 한가운데서입니다. 그 에이전트를 대상으로 하는 SSH나 Kubernetes 단계를 작성하기 **전에** 에이전트를 다시 배포하십시오.
- 기존 이미지는 앞으로 어떤 종류의 업데이트도 받지 않습니다.

다시 배포한다는 것은 새 이미지와 새 변수 이름으로 설치 명령을 다시 실행한다는 뜻입니다. 에이전트의 ID와 키는 **바뀌지 않습니다** (같은 데이터베이스 행). 이름은 바꾸고 값은 그대로 두십시오.

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

(또는 **런북 → Runner** 에서 Runner를 열고 **설정 지침 표시** 를 써서 미리 채워진 명령을 얻으십시오.)

환경 변수로 에이전트를 조정했다면 이름을 바꾸십시오. 새 이미지는 기존 이름을 **조용히 무시합니다**.

| 이전 (Runbook Agent) | 새 이름 (Runner) |
| --- | --- |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

### 독립 실행형 AI Agent를 실행했다면

**설정 → AI → AI 에이전트** 페이지는 없어졌고, `oneuptime/ai-agent` 이미지는 더 이상 빌드되지 않습니다. AI Agent 컨테이너를 직접 설치했다면 Runner로 바꾸십시오.

:::steps
1. **런북 → Runner** 에서 Runner를 만들고, **설정 지침 표시** 의 명령으로 설치하십시오.
2. 그 Runner에서 **Runs AI Code Fixes** 을 켜십시오. 변경은 다음 하트비트에서 반영됩니다.
:::

기존 AI Agent 자격 증명으로도 기존 방식의 대체 경로(코드 수정만 가능하며, 실제 Runner를 만들라는 경고가 로그에 기록됩니다)를 통해 새 `oneuptime/runner` 이미지가 시작됩니다. 이는 마이그레이션 동안의 다리로 여기고, 최종 형태로 삼지 마십시오.

### Docker Compose 배포

Compose 서비스 `ai-agent` 는 이제 `runner` 입니다. 일반적인 `npm run update` 흐름으로 업그레이드하면 새 변수가 `config.env` 에 자동으로 추가되고 스택이 시작되지만, 아래의 키 경고를 읽으십시오. `config.env` 나 재정의를 직접 관리한다면 이름 변경은 다음과 같습니다.

| 이전 | 새 이름 |
| --- | --- |
| `AI_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `AI_AGENT_ONEUPTIME_URL` | `ONEUPTIME_RUNNER_ONEUPTIME_URL` |
| `AI_AGENT_PORT` | `ONEUPTIME_RUNNER_PORT` |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER` |

기존 `AI_AGENT_*` 줄은 `config.env` 에 남겨 두어도 됩니다. 이제 아무것도 그것을 읽지 않습니다.

**중요: `ONEUPTIME_RUNNER_KEY` 를 무작위 값으로 설정하십시오.** 템플릿 병합은 이 키를 문자 그대로의 자리 표시자 `please-change-this-to-random-value` 로 추가합니다. 기존 `AI_AGENT_KEY` 값은 이어지지 **않습니다**. 이 키는 인스턴스 전체의 Runner를 등록하고 AI 코드 수정 프로토콜(저장소 접근 토큰 발급 포함)을 인증하므로, 공개적으로 알려진 자리 표시자를 그대로 두면 보안 구멍이 됩니다. v12를 시작하기 전에 긴 무작위 값으로 설정하십시오(기존 `AI_AGENT_KEY` 값을 재사용해도 됩니다).

**고아가 된 `ai-agent` 컨테이너를 제거하십시오.** `npm start` 는 `--remove-orphans` 와 함께 Compose를 실행해 이 컨테이너를 정리합니다. `docker compose up -d` 를 직접 실행한다면 `--remove-orphans` 를 추가하십시오(또는 `docker rm -f` 로 기존 컨테이너를 제거하십시오). 그렇지 않으면 기존 AI Agent가 계속 실행되면서 새 Runner와 나란히 코드 수정 작업을 계속 가져갑니다.

### Helm 배포

- 값 재정의에 있는 `aiAgent:` 블록의 이름을 `runner:` 로 바꾸십시오. 모든 하위 키(`enabled`, `replicaCount`, `resources`, `keda` 등)는 그대로입니다. 이는 호환되지 않는 변경입니다. 차트 스키마가 알 수 없는 키를 거부하므로, `aiAgent:` 블록이 남아 있는 동안 `helm upgrade` 는 **검증에 실패합니다**.
- 워크로드 이름이 `<release>-ai-agent` 에서 `<release>-runner` 로 바뀝니다. 기존 이름을 기준으로 하는 모든 것(대시보드, 경고, 네트워크 정책)을 업데이트하십시오.
- 릴리스 Secret의 키가 `ai-agent-key` 에서 `runner-key` 로 바뀝니다. 업그레이드할 때 새 키가 생성되고 클러스터 내 Runner가 자동으로 다시 등록되므로, 외부의 무언가가 기존 Secret 값을 참조하지 않는 한 할 일은 없습니다.
- 의도적으로 바꾸지 않은 것: KEDA 확장 메트릭의 이름은 여전히 `oneuptime_ai_agent_queue_size` 입니다. 사용자 지정 스케일러에서 이름을 바꾸지 마십시오.

### 권한: 팀은 마이그레이션되고 API 키는 마이그레이션되지 않습니다

권한 열두 개의 이름이 바뀌었습니다(`CreateRunbookAgent` → `CreateRunner`, `EditRunbookAgent` → `EditRunner`, `DeleteRunbookAgent` → `DeleteRunner`, `ReadRunbookAgent` → `ReadRunner`, 그리고 `…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` 과 `…RunbookAgentOwnerUser` → `…RunnerOwnerUser` 에 대해서도 같은 네 동사). **팀** 을 통한 부여는 자동으로 마이그레이션됩니다. **API 키에 직접** 붙인 부여는 마이그레이션되지 않습니다. 이 열두 권한 중 하나를 가지고 있던 키는 업그레이드 후 그 접근 권한을 잃습니다. 대시보드에서 그 키들에 새 `…Runner…` 권한을 다시 부여하십시오. 권한 계열 `RunbookSecret`, `RunbookCredential`, `RunbookExecution` 은 이름이 그대로입니다.

또한 v12는 구멍을 하나 막습니다. 런북 실행을 시작하려면 이제 `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `CreateRunbookExecution`, `RunbookAdmin`, `RunbookMember` 중 하나를 가진 인증된 호출자가 필요하며, 실행을 진행하거나 취소하는 데는 `EditRunbookExecution` 도 허용됩니다. 인증 없는 실행은 더 이상 동작하지 않으며, 읽기 전용 역할(예: `RunbookViewer`)은 더 이상 실행을 시작할 수 없습니다. 런북을 실행하는 API 자동화에는 `CreateRunbookExecution` 이 필요합니다.

### 옮겨진 대시보드 페이지

기존 URL에서의 리디렉션은 없습니다. 북마크와 내부 위키 링크를 업데이트하십시오.

| 페이지 | 이전 위치 | 새 위치 |
| --- | --- | --- |
| Runner (이전 이름 "Agents") | 런북 → 설정 → Agents (`…/runbooks/settings/agents`) | 설정 → Runner (`…/settings/runners`) |
| Runner 자격 증명 | 런북 → 설정 → 자격 증명 (`…/runbooks/settings/credentials`) | 설정 → Runner 자격 증명 (`…/settings/runner-credentials`) |
| AI 에이전트 | 설정 → AI → AI 에이전트 (`…/settings/ai-agents`) | 제거됨 – **Runs AI Code Fixes** 기능을 가진 Runner가 대체 |

런북 비밀은 원래 자리인 런북 → 설정 → 비밀에 그대로 있습니다.

12와 13에서는 페이지가 이 위치에 있었습니다. 14에서는 두 Runner 페이지가 다시 옮겨져 **런북 → Runner** (`…/runbooks/runners`)와 **런북 → Runner → 자격 증명** (`…/runbooks/runner-credentials`)이 되었으며, 표에 있는 12와 13의 URL은 그곳으로 리디렉션됩니다. [14의 다른 변경 사항](#14의-다른-변경-사항) 을 참조하십시오.

### 12의 새 기능, 실수로 켤 것은 없습니다

v12는 AI가 구성한 해결 명령을 추가합니다. AI가 명령 계획을 제안하고, 그것을 Runner에 넘겨 실행하게 할 수 있습니다. 이와 관련된 모든 것은 기본으로 꺼져 있으며, 두 번 동의할 때까지 꺼진 채로 있습니다. 프로젝트 수준의 **AI command execution** 설정과 Runner별 **AI 해결 명령 실행** 기능이 모두 켜져 있어야 하며, 그 용도로 설정한 런북과 규칙만 참여합니다. 업그레이드는 여기서 아무것도 바꾸지 않습니다.

> [!TIP]
> 모든 메이저 업그레이드와 마찬가지로, 업그레이드하기 전에 Postgres를 백업하고(v11로 롤백한다는 것은 그 백업을 복원한다는 뜻입니다), 먼저 스테이징에서 테스트하고, 단계별로 업그레이드하십시오. 11 → 12 순서로, 오래된 메이저 버전에서 건너뛰지 마십시오.

## OneUptime 10 → 11 업그레이드

OneUptime 11에는 업그레이드하기 전에 주의해야 할 변경이 두 가지 있습니다.

1. **SCIM 프로비저닝과 팀 규정 준수 설정이 Enterprise Edition으로 옮겨졌습니다** – 자체 호스팅 Community 빌드에서 이것들을 쓴다면 이 부분을 먼저 읽으십시오.
2. **ClickHouse 텔레메트리 저장소가 다시 구축되었습니다** – 과거 텔레메트리를 이어 가고 싶다면 관련이 있습니다.

이 페이지는 두 가지 모두에 대해 무엇이 바뀌는지, 누가 조치해야 하는지, 그리고 (텔레메트리 재구축의 경우) 기록을 마이그레이션하는 데 필요한 모든 쿼리를 설명합니다.

### SCIM과 팀 규정 준수 설정에는 이제 Enterprise Edition이 필요합니다

v11에서는 다음 접근 관리 기능이 **OneUptime Enterprise Edition** 으로 옮겨졌으며, 더 이상 무료 오픈 소스(Community) 빌드에 포함되지 않습니다.

- **SCIM 사용자 프로비저닝** – 프로젝트와 상태 페이지
- **팀 규정 준수 설정**

프로젝트 로그인과 상태 페이지 로그인 모두에 대해 SAML SSO, OpenID Connect(OIDC), 전역(인스턴스 전체) SSO는 Community Edition에 포함됩니다. [Community Edition과 Enterprise Edition 이미지](#community-edition과-enterprise-edition-이미지) 를 참조하십시오.

**업그레이드 후에 보게 되는 것:** Community Edition 빌드에서 SCIM이나 팀 규정 준수 설정을 구성했다면, 설정 페이지에 구성 양식 대신 업그레이드 안내가 표시되고 구성을 더 이상 바꿀 수 없습니다. 기존 구성은 **데이터베이스에 보존되며**, 아무것도 삭제되지 않고, 인스턴스가 Enterprise Edition을 실행하면 바로 다시 동작합니다.

**이용 조건:**

- **자체 호스팅:** **Enterprise Edition** 빌드가 필요합니다.
- **OneUptime Cloud:** **Scale** 요금제(또는 그 이상)가 필요합니다.

**SCIM에 의존하고 자체 호스팅한다면**, [support@oneuptime.com](mailto:support@oneuptime.com) 으로 Enterprise Edition 라이선스를 요청하는 이메일을 보내고 v10에서 v11로 업그레이드했다고 알려 주십시오. 다시 사용할 수 있도록 도와드립니다. 팀이 업그레이드 도중이고 이 때문에 프로비저닝이 막혔다면, 프로덕션을 업그레이드하기 전에 연락 주십시오. 함께 계획하겠습니다.

### v11에서 바뀌는 점(텔레메트리 저장소)

텔레메트리(로그, 트레이스, 메트릭, 예외, 프로파일, 모니터 로그, 감사 로그)는 시간 기반 파티셔닝, 열별 압축 코덱, 새 엔터티 모델 열을 갖춘 새 ClickHouse 테이블로 옮겨집니다.

| 이전 테이블 | 새 테이블 |
| --- | --- |
| `LogItemV2` | `LogItemV3` |
| `MetricItemV2` | `MetricItemV3` |
| `SpanItemV2` | `SpanItemV3` |
| `ExceptionItemV2` | `ExceptionItemV3` |
| `ProfileItemV2` | `ProfileItemV3` |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2` | `MonitorLogV3` |
| `AuditLogV1` | `AuditLogV2` |

모든 텔레메트리 테이블에서 열 두 개의 이름이 바뀝니다. `serviceId` → `primaryEntityId`, `serviceType` → `primaryEntityType` 입니다. 이는 호환되지 않는 이름 변경입니다. **`serviceId`/`serviceType` 필터로 OneUptime 분석 API를 직접 쿼리한다면 새 이름으로 업데이트하십시오.** OneUptime 안의 대시보드, 모니터, 경고는 자동으로 마이그레이션됩니다.

전환은 **앞으로만** 진행됩니다. 새 테이블은 빈 상태로 시작하고, 업그레이드 후 수집된 모든 텔레메트리는 바로 그곳에 들어가며, 기록은 시간이 지나면서 자연스럽게 채워집니다. 기존 테이블은 디스크 공간을 되찾기 위해 업그레이드 중에 **자동으로 삭제됩니다**. 기록을 이어 갈 선택지를 남기고 싶다면 업그레이드 **전에** 이름을 바꾸십시오([업그레이드 전에 기존 테이블 이름 바꾸기](#업그레이드-전에-기존-테이블-이름-바꾸기)).

> [!IMPORTANT]
> **이미 11.0.0이나 11.0.1을 쓰고 있습니까?** 이 릴리스들은 기존 테이블을 유지했습니다(TTL로 비워졌으며, 복사는 "업그레이드 후 언제든" 실행할 수 있었습니다). 그 이후의 모든 업데이트는 **시작할 때 그것들을 삭제합니다**. 기록 복사가 아직 필요한데 하지 않았다면, 업데이트를 적용하기 전에 기존 테이블의 이름을 바꾸십시오([업그레이드 전에 기존 테이블 이름 바꾸기](#업그레이드-전에-기존-테이블-이름-바꾸기)).

### 조치가 필요한 사람

- **새 설치:** 할 일이 없습니다.
- **업그레이드 전 텔레메트리를 UI에서 볼 필요가 없는 업그레이드:** 할 일이 없습니다. 텔레메트리 페이지는 업그레이드 시점 이후의 데이터만 보여 줍니다. 기존 테이블은 업그레이드 중에 삭제됩니다.
- **업그레이드 전 텔레메트리를 보고 싶은 업그레이드:** 업그레이드 **전에** 기존 테이블의 이름을 바꾸고([업그레이드 전에 기존 테이블 이름 바꾸기](#업그레이드-전에-기존-테이블-이름-바꾸기)), 그 뒤 언제든 수동 복사를 실행하십시오.

늘 그렇듯이 메이저 버전은 단계별로 업그레이드하고(10 → 11, 건너뛰지 마십시오), 업그레이드하기 전에 Postgres와 ClickHouse를 백업하십시오.

### 선택 사항: 텔레메트리 기록 이어 가기

첫 단계는 **업그레이드 전에** 실행하고, 그 뒤의 모든 단계는 **업그레이드가 완전히 시작된 뒤에** 실행합니다(새 테이블과 그 구체화된 뷰가 있어야 합니다). ClickHouse 호스트에서 직접 연결하십시오. 네이티브 프로토콜에는 HTTP 시간 제한이 없으므로, 몇 시간 걸리는 문장도 문제없습니다.

```bash
clickhouse-client --database oneuptime
```

시작하기 전에 알아 두면 좋은 점:

- 복사는 OneUptime이 실행 중일 때도 안전하게 할 수 있습니다. 새 텔레메트리는 새 테이블에 독립적으로 기록되고, 복사한 기록은 그 뒤에 채워집니다.
- 규모가 크면 몇 시간(수백 GB)이 걸린다고 예상하십시오.
- 아래의 모든 문장에는 `insert_deduplication_token` 이 있고, 새 테이블에는 중복 제거 기간이 있습니다. 따라서 **중간에 실패한 문장을 다시 실행해도 안전합니다** (이미 삽입된 블록은 메트릭 롤업에서도 건너뜁니다). 단, 너무 늦지 않게 다시 실행하십시오. 실시간 수집이 많으면 이 기간(테이블당 최근 10,000개의 삽입 블록)이 결국 오래된 토큰을 밀어냅니다.
- 메트릭을 복사하면 미리 집계된 대시보드 롤업도 자동으로 다시 만들어집니다(복사한 각 행이 롤업의 구체화된 뷰에 다시 들어갑니다). 그래서 메트릭 복사는 다른 복사보다 느리므로, 마지막에 실행하십시오.

:::details 복사 단계별 안내
:::steps
#### 업그레이드 전에 기존 테이블 이름 바꾸기

업그레이드는 시작할 때 기존 테이블을 삭제하므로, 복사 원본으로 쓸 테이블을 먼저 그 대상에서 빼십시오. 아무것도 테이블에 쓰거나 다시 만들 수 없도록 OneUptime을 멈춘 뒤(배포를 축소합니다) 이름을 바꾸십시오. `RENAME TABLE` 은 즉시 끝나는 메타데이터 작업이며, `IF EXISTS` 덕분에 설치에 없었던 테이블은 일괄 작업에서 건너뜁니다(10.0.x 중반보다 오래된 배포에는 `AuditLogV1` 이나 일부 `…V2` 테이블이 아예 없을 수 있으며, 그 경우 복사할 그 유형의 기록은 없습니다).

```sql
RENAME TABLE IF EXISTS LogItemV2 TO LogItemV2_backup;
RENAME TABLE IF EXISTS MetricItemV2 TO MetricItemV2_backup;
RENAME TABLE IF EXISTS SpanItemV2 TO SpanItemV2_backup;
RENAME TABLE IF EXISTS ExceptionItemV2 TO ExceptionItemV2_backup;
RENAME TABLE IF EXISTS ProfileItemV2 TO ProfileItemV2_backup;
RENAME TABLE IF EXISTS ProfileSampleItemV2 TO ProfileSampleItemV2_backup;
RENAME TABLE IF EXISTS MonitorLogV2 TO MonitorLogV2_backup;
RENAME TABLE IF EXISTS AuditLogV1 TO AuditLogV1_backup;
RENAME TABLE IF EXISTS MetricItemAggMV1mByHost TO MetricItemAggMV1mByHost_backup;
```

그런 다음 업그레이드하고, OneUptime이 완전히 시작될 때까지 기다린 뒤 계속하십시오.

> [!WARNING]
> 이름을 바꾼 뒤 v10으로 롤백한다면(v10은 시작할 때 기존 이름의 빈 테이블을 다시 만듭니다), v10을 다시 시작하기 전에 `_backup` 테이블의 이름을 원래대로 되돌리십시오. 그렇지 않으면 롤백 중에 수집된 텔레메트리가 다시 만들어진 테이블에 들어가고, 이후 업그레이드에서 삭제됩니다.

#### 원본 파티션 나열하기

각 기존 테이블에는 파티션이 최대 16개 있습니다. 원본 테이블마다 다음을 실행합니다.

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### 복사 문장 생성하기

열 구성은 설치마다 조금씩 다를 수 있으므로(오래된 배포에는 최근 추가된 열이 없을 수 있습니다), 고정된 문장을 복사해 붙여 넣는 대신 실행 중인 스키마에서 문장을 생성하십시오. `WITH` 절의 `src` 와 `dst` 를 위 표의 테이블 쌍 중 하나로 설정하고(원본에는 첫 단계의 `_backup` 접미사가 붙어 있습니다), 실행하십시오.

```sql
WITH 'LogItemV2_backup' AS src, 'LogItemV3' AS dst
SELECT concat(
  'INSERT INTO ', dst, ' (`', arrayStringConcat(groupArray(name), '`, `'), '`)',
  ' SELECT ', arrayStringConcat(groupArray(selectExpr), ', '),
  ' FROM ', src,
  ' WHERE _partition_id = ''{PARTITION}''',
  ' ORDER BY ', (SELECT sorting_key FROM system.tables WHERE database = currentDatabase() AND name = dst), ', _id',
  ' SETTINGS max_execution_time = 0, max_partitions_per_insert_block = 0, insert_deduplication_token = ''v3copy:', dst, ':{PARTITION}'', deduplicate_blocks_in_dependent_materialized_views = 1'
) AS copy_sql
FROM (
  SELECT name,
    multiIf(name = 'primaryEntityId', 'serviceId', name = 'primaryEntityType', 'serviceType', name) AS srcName,
    if(srcName = name, concat('`', name, '`'), concat('`', srcName, '` AS `', name, '`')) AS selectExpr,
    position
  FROM system.columns
  WHERE database = currentDatabase() AND table = dst
    AND srcName IN (SELECT name FROM system.columns WHERE database = currentDatabase() AND table = src)
  ORDER BY position
);
```

생성된 문장은 두 테이블에 공통인 열만 복사하고(새 열은 기본값을 받습니다), `serviceId`/`serviceType` 의 이름을 그 자리에서 바꾸며, 재시도할 때 중복 제거가 가능한 동일한 블록이 나오도록 행을 결정적으로 정렬하고, 이 크기의 문장에 필요한 실행 시간과 파티션 수 제한을 풉니다.

#### 한 번에 파티션 하나씩 실행하기

생성된 문장의 `{PARTITION}` (`WHERE` 와 토큰, 두 곳에 나옵니다)을 나열한 각 파티션 ID로 바꾸십시오. 문장을 하나씩 실행한 다음, 테이블 쌍마다 나열, 생성, 실행을 반복하십시오.

> [!NOTE]
> 설치에 원본 테이블이 없었다면 첫 단계에서 건너뛰었으므로, 그 파티션을 나열하면 `UNKNOWN_TABLE` 로 실패합니다. 그 쌍은 그냥 건너뛰십시오. 복사할 그 유형의 기록은 없습니다.

문장이 중간에 실패하면 **같은** 문장을 바로 다시 실행하십시오. 이미 커밋된 블록은 중복 제거됩니다. 훨씬 나중에 다시 실행한다면 먼저 행 수를 비교하십시오([복사 검증하기](#복사-검증하기)).

#### 선택 사항: 호스트별 메트릭 롤업 복사하기

복사한 원시 메트릭 행은 서비스 수준의 롤업을 자동으로 다시 만들지만, **호스트별** 롤업은 다시 만들지 않습니다(기존 행에는 호스트 엔터티 키가 없습니다). 첫 단계에서 이름을 바꾼 기존 롤업 테이블이 이 기록의 유일한 원본입니다. 호스트 이름에서 새 키를 계산해 이어 가십시오.

```sql
INSERT INTO MetricItemAggMV1mByHostV2 (projectId, name, hostEntityKey, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
SELECT
  projectId,
  name,
  substring(lower(hex(SHA256(concat(projectId, '|host|host.name=', lower(trimBoth(hostIdentifier)))))), 1, 16) AS hostEntityKey,
  bucketTime,
  valueSumState,
  valueCountState,
  valueMinState,
  valueMaxState,
  retentionDate
FROM MetricItemAggMV1mByHost_backup
ORDER BY projectId, name, hostIdentifier, bucketTime, _id
SETTINGS max_execution_time = 0, insert_deduplication_token = 'v3copy:MetricItemAggMV1mByHostV2:all';
```

`ORDER BY` 가 중요합니다. 다시 실행할 때 동일한 삽입 블록이 나오게 하여 중복 제거 토큰이 그것을 알아볼 수 있게 합니다. 이것이 없으면 재시도가 조용히 건너뛰어지거나 두 번 집계될 수 있습니다. (예외적인 경우: `\`, `|`, `=` 가 들어간 호스트 이름은 RFC-1123에서 유효한 호스트 이름 문자가 아니므로 애플리케이션과 다른 키가 계산됩니다. 그런 호스트가 있다는 것을 알지 않는 한 무시하십시오.)

#### 복사 검증하기

테이블 쌍마다 합계를 비교하십시오(새 테이블에는 업그레이드 후의 행도 들어 있으므로, 기존 테이블보다 크거나 같아야 합니다).

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### 백업 삭제하기

이름을 바꾼 테이블은 보존 TTL을 유지하므로 스스로 비워지고 줄어들지만, 복사가 만족스러우면 디스크 공간을 바로 되찾기 위해 삭제하십시오.

```sql
DROP TABLE IF EXISTS LogItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS SpanItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ExceptionItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileSampleItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MonitorLogV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS AuditLogV1_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemAggMV1mByHost_backup SETTINGS max_table_size_to_drop = 0;
```

(`max_table_size_to_drop = 0` 은 그 한 문장에 대해 서버의 50 GB 삭제 보호를 풉니다.)
:::
:::

> [!TIP]
> 모든 메이저 업그레이드와 마찬가지로, 먼저 스테이징 환경에서 테스트하고, 프로덕션에서 복사에 의존하기 전에 텔레메트리가 새 테이블로 들어오는지 확인하십시오.

## OneUptime 9 → 10 업그레이드

수동 조치가 필요한 변경은 없습니다. [업그레이드하는 방법](#업그레이드하는-방법) 을 따르십시오.

## OneUptime 8 → 9 업그레이드

Helm 차트는 더 이상 Kubernetes Ingress 리소스를 만들지 않습니다. OneUptime에는 이미 TLS를 종료하고, 상태 페이지 도메인을 관리하며, 플랫폼의 트래픽을 라우팅하는 인그레스 게이트웨이 컨테이너가 포함되어 있으므로, 클러스터 인그레스 컨트롤러가 더 이상 필요하지 않습니다.

- 업그레이드하기 전에 자신의 `values.yaml` 파일에서 `oneuptimeIngress` 재정의를 모두 제거하십시오. 이 키들은 이제 무시되며, 남겨 두면 검증 오류가 발생합니다.
- 내장 인그레스 게이트웨이를 노출하려는 방식(예: `LoadBalancer`, `NodePort`, 또는 외부 로드 밸런서와 함께 쓰는 `ClusterIP`)이 `nginx.service.type` 에 반영되어 있는지 확인하십시오.
- 상태 페이지나 기본 호스트의 DNS 레코드가 여전히 OneUptime 인그레스 게이트웨이 앞에 있는 Service나 로드 밸런서를 가리키는지 확인하십시오.
- 업그레이드 후 내장 게이트웨이를 통해 TLS 인증서가 계속 갱신되는지, 상태 페이지 도메인이 올바르게 확인되는지 확인하십시오.

## OneUptime 7 → 8 업그레이드

Kubernetes에서 실행한다면 호환되지 않는 중요한 변경이 있습니다.

- [Bitnami 라이선스 변경](https://github.com/bitnami/charts/issues/35164) 때문에 더 이상 Postgres, Redis, ClickHouse에 Bitnami 차트를 쓰지 않습니다
- 이 변경은 이전 버전과 호환되지 않습니다. Helm 차트 `values.yaml` 의 새 구조를 따라야 합니다.
- 업그레이드하기 전에 데이터(Postgres, ClickHouse, 그리고 모든 영구 볼륨)를 백업하십시오.

> [!TIP]
> 먼저 스테이징 환경에서 업그레이드를 테스트하십시오. 프로덕션을 업그레이드하기 전에 워크로드가 정상이고 데이터가 온전한지 확인하십시오.

## 다음 단계

:::cards
- [Docker Compose](/docs/installation/docker-compose): 단일 서버 인스턴스를 설치하고, 백업하고, 업데이트합니다.
- [엔터프라이즈 에디션](/docs/self-hosted/enterprise): 에디션, 라이선스, 에디션 간 전환입니다.
- [사이징 및 용량 계획](/docs/installation/sizing): 설치가 커지기 전에 리소스를 계획합니다.
- [아키텍처](/docs/self-hosted/architecture): 구성 요소가 어떻게 맞물리는지 설명합니다.
:::

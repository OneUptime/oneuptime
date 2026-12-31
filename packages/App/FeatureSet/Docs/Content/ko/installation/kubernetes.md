# Kubernetes 및 Helm

Helm 차트로 자체 Kubernetes 클러스터에서 OneUptime을 실행합니다. 이 페이지는 OneUptime 서버가 직접 제공하므로 인터넷에 연결되지 않아도 열리며, 실행 중인 버전의 차트를 설명합니다. 차트가 받는 모든 값은 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)에 있는 차트 자체 문서에 나와 있습니다.

:::cards
- [차트 설치하기](#차트-설치하기): 값 파일 하나와 명령 두 개.
- [데이터 백업하기](#데이터-백업하기): PostgreSQL과 ClickHouse를 클러스터 밖의 스토리지로.
- [키 보관하기](#키-보관하기): 이것이 없으면 백업을 읽을 수 없습니다.
- [OneUptime 바깥에서 지켜보기](#oneuptime-바깥에서-지켜보기): 멈추면 다른 곳에서 알 수 있습니다.
- [문제 해결](#문제-해결): diagnose.sh, 파드 로그, OneUptime 상태, 그리고 먼저 확인할 것.
:::

## 차트 설치하기

사용자가 쓸 도메인 이름이나 IP 주소를 `http://` 없이 적고 실행할 규모를 정한 `values.yaml`을 만듭니다:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale`은 모든 파드와 볼륨의 크기를 정합니다. `small`은 각 서비스의 파드를 하나씩 실행하며, 한 팀이나 체험용입니다. `medium`은 각각 두 개씩 자동 확장과 함께 실행하며, 프로덕션용입니다. `scale: auto`이면 차트가 클러스터의 노드를 보고 둘 중 하나를 고릅니다. 각 규모가 텔레메트리를 얼마나 보관하는지는 [사이징](/docs/installation/sizing)에 나와 있습니다. `scale`이 없으면 각 서비스가 적은 CPU와 메모리로 파드를 하나씩 실행하며, 그러면 빠지는 것을 설치 안내가 알려 줍니다. 또는 스크립트가 클러스터를 읽고 `values.yaml`을 대신 작성하도록 할 수 있습니다: [또는 configure.sh가 작성하게 하기](#또는-configuresh가-작성하게-하기)를 참고하세요.

그다음 차트를 설치합니다:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**제대로 되었다면** `kubectl get pods`가 모든 파드를 `Running`으로 보여 주고, 그 주소에서 OneUptime이 열립니다. 그다음은 [자체 호스팅 가이드](/docs/installation/self-hosting-guide)에서 이어집니다: HTTPS, 관리자 계정, 그리고 이메일, SMS, 전화.

클러스터 안에서 확인하려면 `helm test my-oneuptime --logs`를 실행하세요. OneUptime에게 무엇이 잘못되었는지 묻고, 예를 들어 연결할 수 없는 데이터베이스나 실패한 마이그레이션 같은 문제를 각각 해결 방법과 함께 출력합니다. 새 서버에서 아직 남은 설정 단계(이메일과 HTTPS 등)는 목록에 나오지만 테스트를 실패시키지는 않습니다.

### 또는 configure.sh가 작성하게 하기

`configure.sh`는 클러스터를 읽고 Docker Compose 설치 프로그램이 묻는 질문을 그대로 물은 뒤, 차트용 주석이 달린 `values.yaml`을 작성합니다:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

사용자가 열 주소, OneUptime에 도달하는 방법(차트 자체 로드 밸런서, ingress 컨트롤러, Gateway 또는 각 노드의 포트), HTTPS가 끝나는 위치(Let's Encrypt 인증서를 쓰는 차트의 게이트웨이, ingress 컨트롤러·Gateway·프록시 또는 없음), 규모, 자체 데이터베이스 사용 여부, 그리고 GitOps 도구가 차트를 설치하는지 여부를 묻습니다. 각 질문은 읽은 클러스터에 알맞은 답을 기본값으로 제안합니다.

`kubectl`의 현재 컨텍스트에 있는 클러스터를 `kubectl get`으로 읽기만 하며 아무것도 변경하지 않습니다:

- 노드: 어느 클라우드에서 실행 중인지와 `scale: auto`가 그로부터 무엇을 고를지 확인하기 위해;
- `LoadBalancer` Service가 여기서 주소를 받을 수 있는지: 클라우드의 로드 밸런서, MetalLB 또는 Cilium;
- ingress 클래스, Gateway 및 cert-manager의 ClusterIssuer;
- StorageClass: 기본값이 없으면 이를 알리고 존재하는 항목을 제시합니다;
- 네임스페이스의 Pod Security 수준 및 클러스터가 OpenShift 또는 GKE Autopilot인지 여부;
- KEDA 또는 CloudNativePG가 이미 실행 중인지 여부;
- 주소가 어디로 해석되는지.

작성되는 값은 OneUptime에 도달하는 방법과 TLS가 끝나는 위치를 각각 한 단어인 `exposure`와 `tls`로 적고, 각 설정에 주석을 붙입니다. `helm template`으로 차트에 대조해 확인한 다음, 그 값으로 OneUptime을 설치하는 `helm upgrade --install` 명령을 출력합니다. 비밀번호는 전혀 묻지 않으며 어떤 파일에도 쓰지 않습니다. 자체 데이터베이스나 `helm template`으로 차트를 렌더링하는 GitOps 도구에는 Secret이 필요하며, 이를 위해 최초 설치 전에 한 번 실행할 `kubectl create secret` 명령을 담은 `oneuptime-secrets.sh`를 작성합니다.

CI 등에서 질문 없이 실행하려면 `ONEUPTIME_HOST`와 다른 답을 환경 변수로 지정합니다. 전체 목록은 `bash configure.sh --help`에서 볼 수 있습니다:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

`kubectl`과 `helm`, 그리고 macOS의 `/bin/bash`인 bash 3.2 이상이 필요합니다. 도달할 수 있는 클러스터가 없으면 사용자의 답변만으로 값을 작성합니다.

### 관리자 계정 만들기

새 서버의 첫 계정은 마스터 관리자가 되며, 서버의 설정 토큰이 담긴 가입 링크로만 만들 수 있습니다. 차트는 토큰을 `my-oneuptime-secrets` Secret에 보관하고, `helm install`은 링크를 출력하는 명령을 출력합니다:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

브라우저 없이 OneUptime이 시작할 때 계정을 만들게 하려면, 비밀번호를 Secret에 넣고 `values.yaml`에 그 Secret을 지정하세요:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

서버에 계정이 생기면 둘 다 더 이상 쓰이지 않으며, 그 Secret은 지워도 됩니다. 첫 시작부터 가입을 꺼서 프로젝트에 초대된 사람만 계정을 만들 수 있게 하려면 `disableSignup: true`도 설정하세요. OneUptime은 서버가 새것일 때 이 값을 한 번만 읽습니다: 그 뒤로는 Admin Dashboard의 **설정 > 인증**에 있는 **가입 허용**이 정합니다.

### 설치 확인하기

무언가 작동하지 않으면 `kubectl`이 클러스터에 연결되는 컴퓨터에서 `diagnose.sh`를 실행하세요. doctor가 Docker Compose를 확인하듯 Helm 설치를 확인합니다. 모든 파드와 시작되지 않는 파드의 이유, 멈춘 업그레이드, PostgreSQL, ClickHouse, Valkey, OneUptime이 스스로 잘못되었다고 말하는 것, 사람들이 여는 주소와 그 인증서, 인그레스를 확인합니다. 읽기만 하며, 찾은 것을 심각한 순서대로 각각의 해결 방법과 함께 보여 주며 끝납니다. 모든 OneUptime은 자기 릴리스의 스크립트를 제공합니다:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

릴리스와 네임스페이스는 스크립트가 스스로 찾으며, 찾지 못하면 `--namespace`와 `--release`로 지정하세요. OneUptime이 응답하지 않는 동안에는 이전 릴리스도 확인하는 최신 릴리스의 스크립트를 `https://oneuptime.com/install/diagnose`에서 내려받으세요. 고칠 것이 있으면 `1`로, 확인을 실행하지 못하면 `2`로 종료합니다.

### bash 없이 확인하기

Windows를 포함해 bash가 없는 컴퓨터에서는 [OneUptime CLI](/docs/cli/index)가 `kubectl`만으로 릴리스를 확인합니다:

```bash
oneuptime doctor --kubernetes
```

`diagnose.sh`와 같은 방식으로 릴리스와 네임스페이스를 찾고, `--namespace`, `--release`, `--context`, `--logs`, `--json`도 똑같이 받습니다. 먼저 잘못되는 것들을 `diagnose.sh`가 발견 사항에 붙이는 것과 같은 id와 같은 종료 코드로 확인합니다. 각 파드와 파드가 시작되지 않는 이유, 노드, 업그레이드의 migrate Job, 볼륨, 자동 확장, 차트가 값에서 찾은 것, OneUptime이 스스로 잘못되었다고 말하는 것, 그리고 사용자의 컴퓨터에서 본, 사람들이 여는 주소입니다. `diagnose.sh`는 이에 더해 데이터베이스를 각 파드 안에서 확인하고, 리소스 사용량과 ingress도 확인하며, 지원 번들을 작성합니다.

## 데이터 백업하기

OneUptime은 클러스터의 영구 볼륨에 데이터를 보관합니다. PostgreSQL에는 프로젝트, 모니터, 인시던트, 상태 페이지, 사용자가, ClickHouse에는 로그, 트레이스, 메트릭이 들어 있습니다. 다음 방법 중 하나로 두 가지 모두를 클러스터 밖의 스토리지에 백업하세요:

- **엔터프라이즈 에디션의 예약 백업.** Admin Dashboard의 **설정 > 백업**에서 설정합니다. [백업](/docs/installation/backups)을 참고하세요.
- **클라우드 제공업체의 영구 볼륨 백업**. 예를 들어 PostgreSQL과 ClickHouse 디스크의 예약 스냅샷입니다.
- **CloudNativePG의 볼륨 스냅샷 백업**. PostgreSQL이 CloudNativePG 오퍼레이터에서 실행될 때 사용할 수 있습니다. `values.yaml`에서 켠 다음 변경 사항을 적용합니다:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

이 일정으로 PostgreSQL이 매일 03:00에 백업됩니다. CloudNativePG는 오래된 볼륨 스냅샷을 지우지 않으므로, 더 이상 필요 없는 스냅샷은 직접 지우세요. 각 방법으로 얼마나 잃을 수 있는지, 복원을 어떻게 미리 연습하는지는 [재해 복구](/docs/installation/disaster-recovery)에 나와 있습니다.

### OneUptime에 백업 알리기

스냅샷은 알려 주지 않는 한 OneUptime이 볼 수 없습니다. 백업이 끝날 때마다 백업 도구가 이 명령을 실행하게 하고, 실패한 백업이라면 `succeeded` 대신 `failed`를 넣으세요:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

이 명령은 클러스터 키를 가진 OneUptime app 파드에서 실행되며, 방금 백업이 끝났다고 OneUptime에 알립니다. `kubectl`이 클러스터에 연결되는 곳이면 어디서든 실행하세요.

이 명령은 `--size-bytes`로 백업의 크기를, `--finished-at`으로 끝난 시각(예: `--finished-at 2026-12-04T03:00:00Z`)을 알릴 수도 있습니다. `--finished-at`이 없으면 OneUptime은 명령이 실행된 시각을 사용합니다.

그러면 Admin Dashboard의 **서버 설정** 페이지에 있는 백업 항목이 마지막 백업이 끝난 시각을 보여 줍니다. 마지막 백업이 실패하면 그렇다고 알려 주고, 7일 동안 끝난 백업이 없으면 백업을 오래된 것으로 표시합니다.

CloudNativePG 백업을 켜 두었다면 차트가 대신 OneUptime에 알립니다: 매시간 작은 CronJob이 가장 최근 백업이 어떻게 되었는지 보고합니다. 이를 끄려면 `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`를 설정하세요.

Velero를 쓴다면 Schedule에 백업 후 훅을 추가하세요. Velero는 클러스터 키를 가진 OneUptime app 파드에서, 그 파드를 백업한 뒤에 이 훅을 실행합니다. 훅은 백업이 실행되었다는 것만 OneUptime에 알리며, 백업의 모든 부분이 잘 되었는지는 알리지 않습니다:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

다른 도구를 쓴다면 백업을 실행하는 스크립트의 끝에 이 명령을 넣어, 실패한 백업도 그렇다고 알리게 하세요:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

백업에서 이 명령을 실행할 수 없다면 대신 백업 항목에서 **이 서버는 백업되고 있습니다**를 클릭하세요. 그러면 OneUptime이 그 말을 믿습니다.

## 키 보관하기

OneUptime이 암호화한 것은 암호화에 쓴 `encryptionSecret`으로만 읽을 수 있습니다. 업그레이드가 바꾸지 않도록 `oneuptimeSecret`과 `encryptionSecret`을 `values.yaml`에 직접 설정하고, 사본을 백업과 함께 클러스터 밖에 보관하세요:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime 바깥에서 지켜보기

OneUptime은 이메일, 프로브, 데이터베이스에 장애가 나면 마스터 관리자에게 알리지만, 그 알림은 안에서 보냅니다. 클러스터, PostgreSQL, Valkey, worker 파드가 멈추면 안에서는 아무것도 누구에게도 알릴 수 없습니다. 그러니 다른 곳에서도 지켜보세요: OneUptime Cloud에서, 두 번째 OneUptime에서, 또는 아무 가동 시간 모니터링 서비스에서.

하트비트를 보내세요: OneUptime이 정상인 동안, 즉 PostgreSQL, ClickHouse, Valkey가 응답하고 어떤 서버가 백그라운드 작업을 맡는 동안 매분 보내는 요청입니다. OneUptime Cloud나 다른 OneUptime에서, 요청이 오지 않으면 오프라인이 되는 [수신 요청 모니터를 만드세요](/docs/monitor/incoming-request-monitor#수신-요청-모니터-만들기). [핑이 멈추면 알리기](/docs/monitor/incoming-request-monitor#10분-동안-하트비트가-없으면-오프라인으로-표시데드맨-스위치)와 같은 방식입니다. 그 하트비트 URL을 `values.yaml`에 넣고 변경을 적용하세요:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

각 요청은 OneUptime 버전을 담은 POST이며, 그 밖에는 아무것도 없습니다. Admin Dashboard의 **OneUptime 상태** 맨 위에 마지막 요청을 보낸 시각과 URL의 응답이 나옵니다.

모니터의 프로젝트가 [모든 요청에 시크릿을 요구](/docs/monitor/incoming-request-monitor#모든-요청에-시크릿-요구하기)하거나 다른 서비스가 Bearer 토큰을 요구하면, 그 시크릿도 설정하세요. 그러면 각 요청이 시크릿을 `Authorization: Bearer`로 담아 보내며, 다른 주소로는 보내지 않습니다:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

시크릿이 없거나 잘못되면 그런 프로젝트는 `401`로 응답하고, **OneUptime 상태**에 그 사실이 표시됩니다.

URL에는 모니터의 키가 들어 있으므로, 차트는 시크릿과 마찬가지로 URL도 Secret에 보관하고 OneUptime의 파드는 둘 다 거기서 읽습니다. 대신 직접 만든 Secret을 쓰려면 그 안의 `heartbeatUrl` 키에 URL을, 시크릿이 있으면 `heartbeatSecret` 키에 시크릿을 넣으세요. 그런 다음 그 Secret의 이름만 지정하세요:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

`https://<host>/status/health`에도 HTTP 모니터를 걸어 두세요. **OneUptime 상태**에 고칠 것이 없으면 `200`을, 고칠 것이 있거나 OneUptime이 판단할 수 없으면 `503`을 응답합니다. 로그인이 필요 없으므로 `ok`, `degraded`, `unknown` 이상은 말하지 않습니다. `/status/database`, `/status/global-cache`, `/status/analytics-database`는 PostgreSQL, Valkey, ClickHouse가 응답하는 동안 `200`을 응답합니다.

## 문제 해결

`kubectl`이 클러스터에 연결되는 컴퓨터에서 [`diagnose.sh`](#설치-확인하기)부터 실행하세요. 파드, 데이터베이스, 볼륨, 인그레스, 사람들이 여는 주소를 확인한 다음, OneUptime이 스스로 잘못되었다고 말하는 것을 각각의 해결 방법과 가이드 링크와 함께 출력합니다:

```bash
bash diagnose.sh
```

Admin Dashboard는 같은 발견 사항을 **OneUptime 상태** 맨 위에 나열하며, [OneUptime 상태](/docs/self-hosted/oneuptime-health)는 각 발견 사항을 확인하고 고치는 명령과 함께 설명합니다. `helm test my-oneuptime --logs`는 아무것도 내려받지 않고 클러스터 안에서 OneUptime에 발견 사항을 묻습니다.

OneUptime의 각 파드가 지난 한 시간 동안 기록한 오류도 보려면 `--logs`를 추가하세요. 각 줄에 파드와 시각이 함께 나옵니다. `--since`로 더 이전까지 읽고, `--component`로 nginx처럼 한 구성 요소의 파드만 읽습니다:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

모든 레플리카와 모든 컨테이너를 init 컨테이너까지 읽으며, 다시 시작된 컨테이너는 재시작 전의 실행도 읽습니다. 그 로그에 멈춘 이유가 나옵니다. 각 구성 요소마다 마지막 오류 10개와 오류 수가 표시됩니다. 스크립트 없이도 OneUptime의 모든 파드에는 `appname=oneuptime` 레이블이 있으므로 `kubectl`로 같은 로그를 읽을 수 있습니다:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

레이블을 쓰면 `kubectl logs`는 `--tail=-1`을 주지 않는 한 각 로그의 마지막 10줄만 읽고, `--ignore-errors`를 주지 않는 한 아직 시작 중인 첫 파드에서 멈춥니다.

### 차트가 경고하는 것

`helm install`과 `helm upgrade`는 값에 대한 차트의 경고로 끝납니다. 거부되는 수신 이메일, 더 이상 캐시에 닿지 않는 설정, 인그레스 컨트롤러를 우회하는 두 번째 진입로, 작동할 수 없는 자동 확장 등입니다. 이 경고는 CI 로그에서는 스크롤되어 사라지고, Argo CD와 Flux는 전혀 보여 주지 않습니다. 차트는 경고를 app 파드가 마운트하는 ConfigMap `<release>-chart-findings`에도 기록합니다. **OneUptime 상태**는 각 경고를 해결 방법과 함께 나열하며, `diagnose.sh`는 무엇보다 먼저 경고를 출력합니다.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

각 경고가 가리키는 값을 Helm 값에서 바꾸고 `helm upgrade`를 실행하거나, Argo CD에서 애플리케이션을 동기화하세요. 차트가 경고 없이 렌더링되면 경고가 사라집니다. **OneUptime 상태**에 경고를 읽을 수 없었다고 표시되면 `helm upgrade`나 동기화를 다시 실행해 차트가 ConfigMap을 다시 쓰게 하세요.

### 파드가 준비되지 않음

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** 파드가 요청하는 CPU나 메모리를 가진 노드가 없거나, 볼륨 클레임이 바인딩되지 않았습니다. 어느 쪽인지는 `kubectl describe pod`가 알려 줍니다.
- **Running이지만 준비되지 않음:** app, worker, 텔레메트리 기록기, ingest의 각 파드는 시작할 때 PostgreSQL이 응답할 때까지 기다리므로 Kubernetes가 파드를 다시 시작하지 않습니다. 파드의 로그에 왜 기다리는지(예: 데이터베이스가 거부하는 비밀번호) 나옵니다. 그 줄이 가리키는 것을 Helm 값에서 고친 다음 `helm upgrade`를 실행하세요. ClickHouse나 Valkey를 기다리는 파드는 없습니다. 둘 중 하나가 응답하지 않으면 파드의 로그와 **OneUptime Health**가 알려 줍니다. 업그레이드 후에는 새 파드가 릴리스의 마이그레이션도 기다립니다. [migrate Job이 실패함](#migrate-job이-실패함)을 참고하세요.
- **CrashLoopBackOff:** 마지막 재시작 전 실행의 로그에 멈춘 이유가 나오며, `diagnose.sh`는 컨테이너, 마지막 실행이 어떻게 끝났는지, 그 실행 로그의 첫 오류 줄을 알려 줍니다. `kubectl describe pod`의 `OOMKilled`는 메모리가 더 필요하다는 뜻입니다. Helm 값의 해당 섹션에서 `resources.limits.memory`를 높인 다음 `helm upgrade`를 실행하세요.
- **ImagePullBackOff:** 클러스터가 이미지를 가져올 수 없습니다. 노드가 레지스트리에 연결되는지 확인하세요.

app 파드가 무엇을 기다리는지는 로그에 나옵니다:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### migrate Job이 실패함

차트의 기본값인 `migrate.hook: false`에서는 `helm upgrade`가 바로 반환됩니다. migrate Job이 새 릴리스의 데이터베이스 마이그레이션을 백그라운드에서 적용하고, 새 파드는 준비되지 않은 상태로 이를 기다리며, 그동안 이전 파드가 계속 서비스합니다. `migrate.hook: true`이면 `helm upgrade`가 Job을 기다리며, Job이 실패하면 함께 실패합니다. `diagnose.sh`는 Job이 실패했을 때 로그의 끝부분과 함께 알려 주며, 15분 넘게 실행 중일 때도 알려 줍니다. 로그를 읽으세요:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

로그가 가리키는 것을 고친 다음, [마이그레이션 다시 실행](/docs/installation/upgrading#마이그레이션-다시-실행하기)에 나온 대로 마이그레이션을 다시 실행하세요.

### 주소가 열리지 않거나 인증서를 신뢰할 수 없음

`diagnose.sh`는 클러스터 안과 내 컴퓨터에서 사람들이 여는 주소에 요청해 보고, 찾은 내용을 알려 줍니다. 그런 다음 OneUptime 앞에 있는 것을 살펴보세요:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

직접 운영하는 인그레스 컨트롤러(`ingress.enabled`)를 쓴다면 Ingress에 주소가 있고 그 호스트가 `host`와 같은지 확인하세요. cert-manager를 쓴다면 인증서가 발급되거나 갱신되지 않은 이유를 `kubectl describe certificate`가 알려 줍니다. 각 방법은 [HTTPS 켜기](/docs/installation/self-hosting-guide#https-켜기)에 나와 있습니다.

### 볼륨이 가득 참

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Helm 값에서 볼륨의 크기(`postgresql.primary.persistence.size` 또는 `clickhouse.persistence.size`)를 늘린 다음 `helm upgrade`를 실행하세요. 스토리지 클래스가 허용하면 차트가 클레임을 그 자리에서 늘립니다. OneUptime 상태의 **ClickHouse** 페이지에 있는 자동 정리가 ClickHouse 디스크가 가득 차지 않게 해 줍니다.

### 백그라운드 작업이 실행되지 않음

`worker.enabled`로 백그라운드 작업을 `my-oneuptime-worker` 파드로 옮기지 않는 한 `app` 파드가 백그라운드 작업을 실행합니다. 어떤 파드도 큐의 작업을 가져가지 않는 동안에는 호출과 알림이 기다립니다:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[어떤 서버도 큐를 처리하지 않을 때](/docs/self-hosted/architecture#어떤-서버도-큐를-처리하지-않을-때)에 작업을 다시 가져가게 하는 방법이 나와 있습니다.

### 실시간 업데이트가 브라우저에 도달하지 않음

페이지는 `/realtime/socket`으로 연결하는 WebSocket으로, 또는 WebSocket을 열 수 없는 곳에서는 롱 폴링으로 스스로 업데이트됩니다. 차트의 게이트웨이는 둘 다 전달하며, 각 페이지의 롱 폴링 요청을 한 app 파드로 보냅니다. 직접 운영하는 인그레스 컨트롤러 뒤에서는 다음을 확인하세요:

- Ingress가 게이트웨이를 가리키는지(`ingress.serviceName`을 설정하지 않으면 그렇습니다)
- 컨트롤러가 `Upgrade`와 `Connection` 헤더를 전달하는지(ingress-nginx와 Traefik은 기본적으로 전달합니다)
- 컨트롤러가 연결을 1분보다 오래 열어 두는지. `ingress.className: nginx`이면 차트가 300초 타임아웃을 설정합니다. 다른 컨트롤러라면 `ingress.annotations`에서 읽기 및 전송 타임아웃을 60초보다 길게 설정한 다음 `helm upgrade`를 실행하세요.

**OneUptime 상태** 맨 위에서 브라우저의 실시간 업데이트를 테스트하고, 무엇이 막았는지 알려 줍니다.

## 다음 단계

:::cards
- [자체 호스팅 가이드](/docs/installation/self-hosting-guide): 빈 클러스터에서 호출을 보내는 서버까지.
- [업그레이드](/docs/installation/upgrading): 업그레이드할 때마다 먼저 백업합니다.
- [백업](/docs/installation/backups): 엔터프라이즈 에디션의 예약 백업.
- [OneUptime 이전](/docs/installation/move): Docker Compose나 다른 클러스터에서 데이터와 키를 그대로 가져옵니다.
:::

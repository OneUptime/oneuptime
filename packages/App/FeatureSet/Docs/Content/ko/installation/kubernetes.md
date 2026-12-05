# Kubernetes 및 Helm

Helm 차트로 자체 Kubernetes 클러스터에서 OneUptime을 실행합니다. 이 페이지는 OneUptime 서버가 직접 제공하므로 인터넷에 연결되지 않아도 열리며, 실행 중인 버전의 차트를 설명합니다. 차트가 받는 모든 값은 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)에 있는 차트 자체 문서에 나와 있습니다.

:::cards
- [차트 설치하기](#차트-설치하기): 값 파일 하나와 명령 두 개.
- [데이터 백업하기](#데이터-백업하기): PostgreSQL과 ClickHouse를 클러스터 밖의 스토리지로.
- [키 보관하기](#키-보관하기): 이것이 없으면 백업을 읽을 수 없습니다.
- [OneUptime 바깥에서 지켜보기](#oneuptime-바깥에서-지켜보기): 멈추면 다른 곳에서 알 수 있습니다.
:::

## 차트 설치하기

사용자가 쓸 도메인 이름이나 IP 주소를 `http://` 없이 적은 `values.yaml`을 만듭니다:

```yaml title="values.yaml"
host: oneuptime.example.com
```

그다음 차트를 설치합니다:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**제대로 되었다면** `kubectl get pods`가 모든 파드를 `Running`으로 보여 주고, 그 주소에서 OneUptime이 열립니다. 그다음은 [자체 호스팅 가이드](/docs/installation/self-hosting-guide)에서 이어집니다: HTTPS, 관리자 계정, 그리고 이메일, SMS, 전화.

클러스터 안에서 확인하려면 `helm test my-oneuptime --logs`를 실행하세요. OneUptime에게 무엇이 잘못되었는지 묻고, 예를 들어 연결할 수 없는 데이터베이스나 실패한 마이그레이션 같은 문제를 각각 해결 방법과 함께 출력합니다. 새 서버에서 아직 남은 설정 단계(이메일과 HTTPS 등)는 목록에 나오지만 테스트를 실패시키지는 않습니다.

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

이 일정으로 PostgreSQL이 매일 03:00에 백업됩니다. CloudNativePG는 오래된 볼륨 스냅샷을 지우지 않으므로, 더 이상 필요 없는 스냅샷은 직접 지우세요.

### OneUptime에 백업 알리기

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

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

`https://<host>/status/health`에도 HTTP 모니터를 걸어 두세요. **OneUptime 상태**에 고칠 것이 없으면 `200`을, 고칠 것이 있거나 OneUptime이 판단할 수 없으면 `503`을 응답합니다. 로그인이 필요 없으므로 `ok`, `degraded`, `unknown` 이상은 말하지 않습니다. `/status/database`, `/status/global-cache`, `/status/analytics-database`는 PostgreSQL, Valkey, ClickHouse가 응답하는 동안 `200`을 응답합니다.

## 다음 단계

:::cards
- [자체 호스팅 가이드](/docs/installation/self-hosting-guide): 빈 클러스터에서 호출을 보내는 서버까지.
- [업그레이드](/docs/installation/upgrading): 업그레이드할 때마다 먼저 백업합니다.
- [백업](/docs/installation/backups): 엔터프라이즈 에디션의 예약 백업.
:::

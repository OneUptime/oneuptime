# Kubernetes 및 Helm

Helm 차트로 자체 Kubernetes 클러스터에서 OneUptime을 실행합니다. 이 페이지는 OneUptime 서버가 직접 제공하므로 인터넷에 연결되지 않아도 열리며, 실행 중인 버전의 차트를 설명합니다. 차트가 받는 모든 값은 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)에 있는 차트 자체 문서에 나와 있습니다.

:::cards
- [차트 설치하기](#차트-설치하기): 값 파일 하나와 명령 두 개.
- [데이터 백업하기](#데이터-백업하기): PostgreSQL과 ClickHouse를 클러스터 밖의 스토리지로.
- [키 보관하기](#키-보관하기): 이것이 없으면 백업을 읽을 수 없습니다.
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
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

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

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

OneUptime은 OneUptime 밖에서 만든 백업을 볼 수 없습니다. 백업이 실행되기 시작하면 Admin Dashboard의 **서버 설정** 페이지에서 백업 항목의 **이 서버는 백업되고 있습니다**를 클릭하세요. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## 키 보관하기

OneUptime이 암호화한 것은 암호화에 쓴 `encryptionSecret`으로만 읽을 수 있습니다. 업그레이드가 바꾸지 않도록 `oneuptimeSecret`과 `encryptionSecret`을 `values.yaml`에 직접 설정하고, 사본을 백업과 함께 클러스터 밖에 보관하세요:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## 다음 단계

:::cards
- [자체 호스팅 가이드](/docs/installation/self-hosting-guide): 빈 클러스터에서 호출을 보내는 서버까지.
- [업그레이드](/docs/installation/upgrading): 업그레이드할 때마다 먼저 백업합니다.
- [백업](/docs/installation/backups): 엔터프라이즈 에디션의 예약 백업.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::

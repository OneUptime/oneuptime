# OneUptime 이전

자체 호스팅 OneUptime을 사용자, 모니터, 인시던트, 저장된 자격 증명, 프로브와 함께 옮기세요. 새 Docker Compose 서버로, Docker Compose에서 Kubernetes로, 새 Kubernetes 클러스터로, 또는 번들 PostgreSQL에서 클라우드 제공업체가 운영하는 PostgreSQL로 옮길 수 있습니다. Each path on this page was run end to end on OneUptime 19.0.0, its scripts and its Helm chart.

:::cards
- [이전하기 전에](#이전하기-전에): 모든 이전이 지키는 순서와 그 이유.
- [Docker Compose에서 Docker Compose로](#docker-compose에서-docker-compose로): 같은 설치를 새 서버로.
- [Docker Compose에서 Kubernetes로](#docker-compose에서-kubernetes로): `config.env`에서 Helm 차트로.
- [Kubernetes에서 Kubernetes로](#kubernetes에서-kubernetes로): 릴리스를 새 클러스터로.
- [관리형 PostgreSQL로 옮기기](#관리형-postgresql로-옮기기): 번들 PostgreSQL 대신 Amazon RDS, Cloud SQL 또는 Azure Database for PostgreSQL.
- [설정과 차트 값](#설정과-차트-값): 각 `config.env` 설정이 차트의 어떤 값이 되는지.
:::

## 이전하기 전에

모든 이전은 같은 단계를 이 순서대로 밟습니다:

1. **키가 먼저입니다.** 새 설치가 처음 시작되기 전에 기존 설치의 `ENCRYPTION_SECRET`과 다른 키들을 넣어 두세요. OneUptime은 저장하는 자격 증명을 `ENCRYPTION_SECRET`으로 암호화하며, 다른 키로 암호화된 데이터베이스에서는 시작되지 않습니다. PostgreSQL은 데이터베이스를 만들 때만 비밀번호를 받고, 프로브는 자신의 키가 있어야만 모니터를 유지합니다.
2. **양쪽이 같은 버전이어야 합니다.** 기존 설치를 먼저 업데이트한 다음 새 설치에 그 버전을 설치하세요. 백업은 더 새로운 버전에도 복원되지만, 이전과 업그레이드를 한꺼번에 하면 문제 하나에 원인이 둘이 됩니다.
3. **OneUptime을 멈춘 채로 백업하세요.** OneUptime을 멈추고 데이터베이스는 실행 상태로 둔 채 백업하세요. 그러면 백업 뒤에는 아무것도 기록되지 않습니다.
4. **빈 데이터베이스에 복원하세요.** 새 설치의 데이터베이스에서는 OneUptime이 한 번도 시작된 적이 없어야 합니다.
5. **ClickHouse를 옮기거나, 텔레메트리 없이 시작하세요.** ClickHouse에는 로그, 트레이스, 메트릭이 들어 있습니다. ClickHouse 자체의 `BACKUP`과 `RESTORE`로 이것들을 옮깁니다. 둘 다 건너뛰면 새 설치는 텔레메트리 없이 시작합니다.
6. **시작하고 확인하세요.** OneUptime은 `ENCRYPTION_SECRET`이 데이터를 암호화한 키일 때만 시작됩니다. 로그인해 모니터를 찾고, Admin Dashboard에서 **OneUptime 상태**를 여세요. 고쳐야 할 것이 하나도 나오지 않아야 합니다.
7. **DNS를 바꾸고, 프로브가 새 설치를 가리키게 하세요.** 기존 설치는 멈춘 채로 두세요. 같은 데이터를 가진 두 설치가 모두 팀을 호출하게 됩니다.

Kubernetes처럼 Valkey가 실행되는 곳에서는 Valkey에 캐시, 카운터, 잠금이 들어 있으며, 그 안의 어떤 것도 옮기지 않습니다. 새 설치가 며칠 동안 예상대로 실행될 때까지 기존 설치와 그 볼륨, 백업을 남겨 두세요.

엔터프라이즈 에디션에서는 Admin Dashboard가 만드는 백업이 Docker Compose든 Kubernetes든 새 설치에 복원되므로, 이 백업으로 설치를 Docker Compose에서 Helm 차트로 옮길 수도 있습니다. [새 서버로 이전](/docs/installation/backups#새-서버로-이전)을 참고하세요. 그곳의 첫 단계도 이 페이지의 첫 단계, 곧 키입니다.

## Docker Compose에서 Docker Compose로

각 명령은 해당 단계가 가리키는 서버의 `oneuptime` 폴더에서 실행하세요.

:::steps
### 새 서버로 config.env 복사하기

새 서버에서 [OneUptime 설치](/docs/installation/docker-compose#oneuptime-설치)처럼 release 브랜치를 클론하고, 기존 서버의 `config.env`를 새 폴더에 복사하세요. `you@old-server:oneuptime` 자리에 기존 서버의 주소와 폴더를 넣으세요:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

아직 `npm start`를 실행하지 마세요. 처음 시작할 때 `config.env`의 비밀번호로 데이터베이스가 만들어집니다. `HOST`는 그대로 두세요. 이메일의 링크, 상태 페이지, 프로브, 에이전트가 모두 이 주소를 씁니다. OneUptime이 파일에서 읽는 키([파일에서 시크릿 읽기](/docs/self-hosted/hardening#파일에서-시크릿-읽기) 참고)는 `config.env`에 없으므로, 그 파일과 `docker-compose.override.yml`도 같은 경로로 복사하세요.

### 기존 서버 업데이트하기

[OneUptime 업데이트](/docs/installation/docker-compose#oneuptime-업데이트)에 나온 대로 기존 서버를 최신 릴리스로 업데이트해, 두 서버가 같은 버전을 실행하게 하세요:

```bash
git checkout release
npm run update
```

그런 다음 기존 서버가 실행하는 버전이 새 폴더에 있는 버전과 같은지 확인하세요:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

첫 줄은 주소를 바꿔 어디서든 실행하고, 둘째 줄은 새 서버의 `oneuptime` 폴더에서 실행하세요.

### 기존 서버를 멈추고 백업하기

기존 서버에서 OneUptime을 멈추고, PostgreSQL과 ClickHouse만 시작한 뒤 백업하세요:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup`은 PostgreSQL의 백업을 `Backups/db-<date>T<time>Z-v<version>.backup`에 쓰고, ClickHouse가 자체 백업인 `move`를 볼륨에 쓰게 합니다. 마지막 줄은 그것을 `move-clickhouse` 폴더로 복사합니다. ClickHouse의 백업에는 데이터 두 배만큼의 공간이 필요합니다. 볼륨에 한 번, `move-clickhouse`에 한 번입니다. 텔레메트리를 두고 오려면 `npm run backup`만 실행하고 [새 서버에서 ClickHouse 복원하기](#새-서버에서-clickhouse-복원하기)는 건너뛰세요.

그런 다음 기존 서버의 데이터베이스도 멈추세요:

```bash
npm stop
```

### 새 서버로 백업 복사하기

기존 서버에서:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### 새 서버의 데이터베이스 시작하기

새 서버에서 PostgreSQL과 ClickHouse만 시작하세요. PostgreSQL은 `config.env`의 비밀번호로 데이터베이스를 만들며, 이 데이터베이스는 비어 있습니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### 새 서버에서 ClickHouse 복원하기

ClickHouse의 백업을 볼륨에 복사하고, 소유자를 ClickHouse로 바꾼 뒤 복원하세요:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

마지막 줄에 복원의 ID와 `RESTORED`가 출력됩니다. `oneuptime`은 `config.env`의 `CLICKHOUSE_DATABASE`입니다. 바꿨다면 그 자리에 직접 설정한 값을 넣으세요. OneUptime은 PostgreSQL이 복원되면 아래의 `npm start`로 시작하므로, ClickHouse를 PostgreSQL보다 먼저 복원합니다.

### 새 서버에서 PostgreSQL 복원하기

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore`는 `ENCRYPTION_SECRET`이 백업을 암호화한 키인지 확인하고, 아니면 멈춥니다. 백업을 새 데이터베이스에 복원하고, 이 버전으로 올린 뒤, 빈 데이터베이스 자리에 넣습니다. `--no-safety-backup`은 빈 데이터베이스의 백업을 건너뜁니다. OneUptime이 실행 중이 아니었으므로 복원은 시작을 `npm start`에 맡기며, 이 명령은 **OneUptime is up!** 메시지로 끝납니다. 복원이 단계마다 하는 일은 [백업과 복원](/docs/installation/docker-compose#백업과-복원)을 참고하세요.

### 새 서버 확인하기

OneUptime이 시작됐다면 `ENCRYPTION_SECRET`은 데이터를 암호화한 키입니다. OneUptime은 다른 키로 암호화된 데이터베이스에서는 시작되지 않습니다. 기존 서버의 계정으로 로그인해 프로젝트, 모니터, 인시던트를 찾으세요. Admin Dashboard의 **OneUptime 상태**에는 고쳐야 할 것이 하나도 나오지 않습니다. 그런 다음 두 서버 모두에서 ClickHouse 백업의 사본을 지우세요:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

기존 서버에서 `move`는 `clickhouse` 볼륨 안에 있으며, 볼륨을 지울 때까지 그대로 남습니다.

### DNS가 새 서버를 가리키게 하기

`HOST`의 DNS 레코드가 새 서버를 가리키게 하세요. 새 서버의 프로브와 Runner는 기존 키로 실행되므로, 모니터까지 모두 기존 서버의 것 그대로입니다. 다른 곳에서 실행하는 프로브, 에이전트, 수집기는 `HOST`에 연결하므로 DNS 레코드를 따라옵니다. 새 서버가 며칠 동안 예상대로 실행될 때까지 기존 서버는 볼륨과 함께 멈춘 채로 두세요.
:::

## Docker Compose에서 Kubernetes로

`npm run export-helm-values`는 `config.env`를 Helm 차트의 값으로 바꾸고, 데이터는 백업으로 옮깁니다. `helm`과 `kubectl`을 실행하는 컴퓨터에서 먼저 다음을 설정하세요:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### config.env를 Helm 값으로 내보내기

Docker Compose 서버의 `oneuptime` 폴더에서:

```bash
npm run export-helm-values
```

이 명령은 `oneuptime-values.yaml`을 씁니다. `config.env`가 `config.example.env`와 다르게 바꾼 모든 설정의 차트 값이 들어 있고, 주소, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, 프로브와 Runner의 키, 데이터베이스 비밀번호는 항상 들어 있습니다. OneUptime이 읽지만 차트에 자체 값이 없는 설정은 `extraEnv`에 들어갑니다. 각 설정이 어떤 값이 되었는지 출력하고, 옮기지 않은 설정은 이유와 함께 이름을 알려 주니 그 목록을 읽으세요. 이 파일에는 키가 들어 있으므로 `config.env`만큼 안전하게 보관하세요. `helm`을 실행하는 컴퓨터로 복사하세요.

이전 `config.example.env`가 기본값으로 제공하던 값에 그대로 있는 설정(예: `VAPID_SUBJECT=mailto:support@oneuptime.com`)은 여러분이 고른 값이 아닙니다. `npm run update`가 그 기본값을 스스로 바꾸는 설정이면, 내보내기는 그 설정을 차트의 기본값에 맡깁니다. `npm run update`가 결정을 여러분에게 맡기는 설정이면, 내보내기는 그 설정을 옮깁니다. 어느 쪽이든 내보내기는 설정 이름과 이유를 알려 줍니다. `ONEUPTIME_KEEP_OLD_DEFAULTS`에 이름이 있는 설정은 여러분의 값으로 옮겨집니다.

`DATABASE_HOST`, `CLICKHOUSE_HOST` 또는 `VALKEY_HOST`로 지정한 직접 운영하는 PostgreSQL, ClickHouse 또는 Valkey는 `externalPostgres`, `externalClickhouse` 또는 `externalValkey`로 들어가고, 차트 자체의 것은 꺼집니다. 데이터는 이미 그곳에 있으니 아래에서 그 백업과 복원은 건너뛰세요.

### 같은 버전의 차트 설치하기

Docker Compose 서버가 실행하는 버전을 찾은 다음, 그 버전의 차트를 OneUptime 자체 파드는 일단 끈 채로 설치하세요. `deployment.disableDeployments`는 PostgreSQL, ClickHouse, Valkey만 시작합니다.

```bash
curl -s https://oneuptime.example.com/version
VERSION=19.0.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

인그레스처럼 Docker Compose에는 필요 없었지만 클러스터에는 필요한 것은 `-f values.yaml`로 더하세요. [차트 설치하기](/docs/installation/kubernetes#차트-설치하기)를 참고하세요. `kubectl get pods -n $NAMESPACE`에 PostgreSQL, ClickHouse, Valkey 파드가 `Running`으로 나올 때까지 기다리세요.

### Docker Compose를 멈추고 백업하기

Docker Compose 서버에서 OneUptime을 멈추고, PostgreSQL과 ClickHouse만 시작한 뒤 백업하세요:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

`Backups/db-<date>T<time>Z-v<version>.backup`과 `move-clickhouse` 폴더를 `kubectl`을 실행하는 컴퓨터로 복사하세요. 텔레메트리를 두고 오려면 `npm run backup`만 실행하고 [Kubernetes에서 ClickHouse 복원하기](#kubernetes에서-clickhouse-복원하기)는 건너뛰세요.

### Kubernetes에서 PostgreSQL 복원하기

백업을 PostgreSQL 파드에 복사하고, 데이터베이스가 비어 있는지 확인하세요:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

`0`이 출력되면 그 데이터베이스에서 OneUptime이 시작된 적이 없는 것입니다. `npm run restore`가 쓰는 플래그로 백업을 복원한 뒤 사본을 지우세요:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb`는 차트의 데이터베이스(`postgresql.auth.database`)로, 직접 정한 `DATABASE_NAME`도 이 값으로 내보내졌습니다. 이 단계는 차트 자체의 PostgreSQL을 위한 것입니다. CloudNativePG를 쓰려면 먼저 차트의 PostgreSQL로 옮긴 다음 [CloudNativePG로 마이그레이션](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md)을 따르세요.

### Kubernetes에서 ClickHouse 복원하기

ClickHouse의 백업을 파드에 복사하고, 소유자를 ClickHouse로 바꾸고, 복원한 뒤 사본을 지우세요:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

복원은 ID와 `RESTORED`를 출력합니다. 이 단계는 파드의 볼륨에 데이터를 두는 차트 자체의 ClickHouse를 위한 것으로, 데이터 옆에 백업을 둘 공간이 필요합니다.

### Kubernetes에서 OneUptime 시작하기

`deployment.disableDeployments` 없이 같은 버전과 값 파일로 릴리스를 업그레이드하세요:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

migrate Job이 먼저 실행되는데, 이 버전의 데이터에서는 할 일이 없습니다. 그다음 OneUptime의 파드가 시작됩니다. `kubectl get pods -n $NAMESPACE`에 모든 파드가 `Running`이고 준비된 것으로 나오면, `helm test $RELEASE -n $NAMESPACE --logs`가 OneUptime에 무엇이 잘못됐는지 묻습니다. Docker Compose 서버의 계정으로 로그인해 모니터를 찾고, Admin Dashboard에서 **OneUptime 상태**를 여세요.

### DNS가 클러스터를 가리키게 하기

`HOST`의 DNS 레코드가 클러스터의 인그레스를 가리키게 하세요. 차트의 프로브 `probes.one`은 `GLOBAL_PROBE_1_KEY`를 키로 쓰므로, 모니터까지 모두 Docker Compose 서버의 `probe-1` 그대로입니다. 클러스터가 며칠 동안 예상대로 실행될 때까지 Docker Compose 서버는 볼륨과 함께 멈춘 채로 두세요.
:::

## Kubernetes에서 Kubernetes로

각 명령은 해당 단계가 가리키는 클러스터에서 `kubectl`과 `helm`으로 실행하세요. `kubectl config use-context`가 둘 다 전환합니다. 먼저 다음을 설정하세요:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 값과 키 복사하기

기존 클러스터에서 릴리스의 값을 저장하고, 차트가 만든 키와 비밀번호를 출력하세요:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

출력된 각 키를 차트에서의 이름으로 `values.yaml`에 설정하세요:

| 출력되는 이름 | 설정할 이름 |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

`existingSecret` 또는 `externalSecrets` 값으로 지정한 직접 만든 Secret에 보관하는 키는 그곳에 그대로 둡니다. 새 클러스터에도 그 Secret을 만드세요. 이제 `values.yaml`에 키가 들어 있으므로, 키만큼 안전하게 보관하세요.

### 새 클러스터에 같은 버전 설치하기

기존 클러스터에서 `helm list -n $NAMESPACE`를 실행하면 릴리스가 실행하는 차트가 `oneuptime-19.0.0`처럼 나옵니다. 새 클러스터에 그 버전을 OneUptime 자체 파드는 일단 끈 채로 설치하세요:

```bash
VERSION=19.0.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### 기존 클러스터를 멈추고 백업하기

기존 클러스터에서 데이터베이스는 실행 상태로 둔 채 OneUptime의 파드를 멈추세요:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

파드 안에서 PostgreSQL을 덤프하고, 덤프를 밖으로 복사한 뒤 사본이 같은지 확인하세요:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

그런 다음 ClickHouse가 스스로 백업하게 하고, 그 백업을 밖으로 복사하세요:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP`은 ID와 `BACKUP_CREATED`를 출력합니다. 텔레메트리를 두고 오려면 이 단계를 건너뛰세요.

### 새 클러스터에서 복원하기

새 클러스터에서 `DUMP=oneuptime-move.dump`로 두고 [Kubernetes에서 PostgreSQL 복원하기](#kubernetes에서-postgresql-복원하기)와 [Kubernetes에서 ClickHouse 복원하기](#kubernetes에서-clickhouse-복원하기)의 명령으로 PostgreSQL과 ClickHouse를 복원하세요.

### 새 클러스터에서 OneUptime 시작하기

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

[Kubernetes에서 OneUptime 시작하기](#kubernetes에서-oneuptime-시작하기)에서처럼 확인하세요.

### DNS가 새 클러스터를 가리키게 하기

`HOST`의 DNS 레코드가 새 클러스터의 인그레스를 가리키게 하세요. 프로브는 기존 키를 그대로 가지므로, 모니터까지 모두 기존 클러스터의 것 그대로입니다. 새 클러스터가 며칠 동안 예상대로 실행될 때까지 기존 릴리스는 볼륨과 함께 멈춘 채로 두세요.
:::

## 관리형 PostgreSQL로 옮기기

OneUptime의 PostgreSQL을 Amazon RDS, Google Cloud SQL, Azure Database for PostgreSQL처럼 클라우드 제공업체가 운영하는 PostgreSQL로 옮기세요. OneUptime, ClickHouse, 키는 그대로 둡니다.

:::steps
### 데이터베이스 만들기

관리형 PostgreSQL에 OneUptime용 사용자와 그 사용자가 소유한 데이터베이스를 만드세요. 이 사용자는 데이터베이스도 만들 수 있어야 합니다. `npm run restore`는 새 데이터베이스에 복원한 다음 이름을 바꾸기 때문입니다.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Docker Compose에서는 설치가 실행하는 메이저 버전, 즉 `config.env`의 `POSTGRES_VERSION`(새 설치에서는 17, 설정하지 않으면 15)을 쓰세요. `npm run backup`은 그 버전의 `pg_dump`로 덤프하는데, 이것은 더 새로운 서버를 덤프할 수 없습니다.

### OneUptime을 멈추고 PostgreSQL 백업하기

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
[기존 클러스터를 멈추고 백업하기](#기존-클러스터를-멈추고-백업하기)에서처럼 OneUptime의 파드를 멈추고 파드 안에서 PostgreSQL을 덤프하되, 덤프를 밖으로 복사하지는 마세요. `VERSION`은 릴리스가 실행하는 차트 버전으로, `helm list -n $NAMESPACE`에 나옵니다.
:::

### OneUptime이 관리형 PostgreSQL을 가리키게 하기

:::tabs
@tab Docker Compose
데이터베이스의 주소로 `config.env`에 다음을 설정하세요. `DATABASE_BACKUP_*` 설정은 야간 백업이 계속 이 데이터베이스를 백업하게 하고, `DATABASE_RESTORE_*` 설정은 다음 단계가 복원할 곳입니다:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

제공업체가 TLS를 요구하면 `DATABASE_SSL_ENABLED=true`와 `DATABASE_SSL_REJECT_UNAUTHORIZED=true`를 설정해 OneUptime이 데이터베이스의 인증서를 검사하게 하세요. 인증서에 서명한 CA는 Azure Database for PostgreSQL처럼 공개 CA가 서명한 경우가 아니면 `DATABASE_SSL_CA`에 넣으세요. Amazon RDS와 Google Cloud SQL에는 자체 CA가 있습니다([제공업체별로 필요한 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). `DATABASE_SSL_CERT`와 `DATABASE_SSL_KEY`는 클라이언트 인증서를 요구할 때만 설정하세요.
@tab Kubernetes
릴리스가 사용하는 `values.yaml`에서 차트의 PostgreSQL을 끄고 관리형 PostgreSQL을 지정하세요:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

제공업체가 TLS를 요구하면 `externalPostgres.ssl.enabled: true`와 `externalPostgres.ssl.verify: true`를 설정해 OneUptime이 데이터베이스의 인증서를 검사하게 하고, 공개 CA가 서명한 경우가 아니면 서명한 CA를 `externalPostgres.ssl.ca`에 넣으세요([제공업체별로 필요한 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). `externalPostgres.ssl.cert`와 `externalPostgres.ssl.key`는 클라이언트 인증서를 요구할 때만 설정하세요.
:::

### 관리형 PostgreSQL로 복원하기

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
복원은 가장 최근의 백업, 곧 방금 만든 백업을 관리형 PostgreSQL의 새 데이터베이스에 복원하고, 빈 데이터베이스 자리에 넣습니다. 그런 다음 `npm start`가 그 위에서 OneUptime을 시작합니다.
@tab Kubernetes
PostgreSQL 파드에서 관리형 PostgreSQL로 덤프를 복원하세요. 파드가 관리형 PostgreSQL에 닿을 수 있어야 합니다:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

그런 다음 새 값으로 OneUptime을 시작하세요:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### 관리형 PostgreSQL에서 OneUptime 확인하기

로그인해 모니터를 찾고, Admin Dashboard에서 **OneUptime 상태**를 여세요. 번들 PostgreSQL의 데이터는 그대로 남습니다. Docker Compose에서는 `postgres` 컨테이너가 계속 실행되는 `postgres` 볼륨에, Kubernetes에서는 `$RELEASE-postgresql`의 `PersistentVolumeClaim`에 있습니다. OneUptime이 관리형 PostgreSQL에서 며칠 동안 예상대로 실행되면 지우세요.
:::

## 설정과 차트 값

`npm run export-helm-values`는 차트에 대응하는 값이 있는 모든 `config.env` 설정에 차트 값을 주고, 나머지는 이름을 알려 줍니다. 이전에 가장 필요한 것들은 다음과 같습니다:

| `config.env` | 차트의 값 |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `POSTGRES_VERSION` | `postgresql.image.tag` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| 엔터프라이즈 에디션의 `APP_TAG` 또는 `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| `HSTS_MAX_AGE_SECONDS`처럼 OneUptime이 읽지만 차트에 값이 없는 설정 | `extraEnv` |

`DATABASE_HOST`, `CLICKHOUSE_HOST` 또는 `VALKEY_HOST`가 직접 운영하는 서버를 가리키면 차트 자체의 것은 꺼집니다. 곧 `postgresql.enabled`, `clickhouse.enabled` 또는 `valkey.enabled`가 `false`가 됩니다. 이미지는 차트의 버전이 정하므로, `APP_TAG`의 버전은 설치할 때의 `--version`이 됩니다.

## 문제 해결

:::details RESTORE가 테이블에 이미 데이터가 있다고 함
복원 전에 OneUptime이 새 ClickHouse에서 시작되어 그곳에 데이터를 썼습니다. 데이터베이스는 실행 상태로 둔 채 OneUptime을 다시 멈추고, 아직 아무 데이터도 없는 새 설치의 ClickHouse 데이터베이스를 지운 뒤 다시 복원하세요. Docker Compose에서는:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Kubernetes에서는 복원할 때처럼 같은 줄을 ClickHouse 파드의 `clickhouse-client`로 보내세요.
:::

:::details RESTORE가 Permission denied라고 함
백업 사본의 소유자가 그것을 복사한 사용자여서 ClickHouse가 읽을 수 없습니다. 복원 명령의 `chown` 줄을 다시 실행한 다음 복원을 실행하세요.
:::

:::details 백업이 File 백업이 이미 있다고 함
이전 시도가 ClickHouse의 볼륨에 백업을 남겼습니다. 그것을 지운 다음 다시 백업하세요. Docker Compose에서는:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Kubernetes에서는 ClickHouse 파드에서 `rm -rf /var/lib/clickhouse/backups/move`를 실행하세요.
:::

:::details 무언가가 이미 있어서 pg_restore가 멈춤
복원 전에 OneUptime이 차트의 데이터베이스에서 시작되어 테이블을 만들었습니다. 데이터베이스에 아직 아무 데이터도 없는 새 설치에서 데이터베이스를 지우고, 다시 만든 뒤, 다시 복원하세요:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime이 시작되지 않음: ENCRYPTION_SECRET이 맞는 키가 아님
새 설치의 `ENCRYPTION_SECRET`이 데이터를 암호화한 키와 다릅니다. [ENCRYPTION_SECRET이 데이터베이스와 맞지 않을 때](/docs/self-hosted/secrets#encryption_secret이-데이터베이스와-맞지-않을-때)에 나온 대로 기존 키를 설정하고 OneUptime을 다시 시작하세요.
:::

## 다음 단계

:::cards
- [백업](/docs/installation/backups): 설치를 옮기는 데에도 쓰이는 엔터프라이즈 에디션의 예약 백업.
- [Kubernetes 및 Helm](/docs/installation/kubernetes): 직접 운영하는 클러스터에서 OneUptime을 실행합니다.
- [시크릿](/docs/self-hosted/secrets): 설치가 가진 모든 키와, 키를 바꾸면 무엇이 깨지는지.
:::

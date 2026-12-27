# ClickHouse 디스크

ClickHouse는 서버의 모든 텔레메트리, 즉 로그, 메트릭, 트레이스, 예외, 프로파일을 보관합니다. 디스크 하나가 가득 차면 ClickHouse는 텔레메트리 저장을 멈춥니다. OneUptime은 5분마다 모든 ClickHouse 디스크를 확인하고, 디스크가 가득 차기 전에 마스터 관리자에게 알립니다.

:::cards
- [받는 알림](#받는-알림): 이메일, 그다음 중단 알림.
- [언제 가득 차는지](#언제-가득-차는지): 예측과 각 디스크의 지난 30일.
- [알림 바꾸거나 끄기](#알림-바꾸거나-끄기): ClickHouse 페이지의 스위치 하나.
- [ClickHouse에 공간 더 주기](#clickhouse에-공간-더-주기): 더 큰 디스크, 또는 더 적은 텔레메트리.
- [자동 정리](#자동-정리): 가장 오래된 텔레메트리를 삭제해 공간을 만듭니다.
- [구성에서 설정하기](#구성에서-설정하기): 새 서버를 위한 Helm 값이나 `config.env`.
- [ClickHouse가 텔레메트리를 거부할 때](#clickhouse가-텔레메트리를-거부할-때): 읽기 전용 테이블과 Keeper.
- [보존 기간이 지난 텔레메트리](#보존-기간이-지난-텔레메트리): ClickHouse가 삭제했어야 하는 것과 그 공간을 확보하는 방법.
:::

## 받는 알림

가장 많이 찬 디스크가 기준입니다. 클러스터에서는 모든 샤드와 레플리카 중 가장 많이 찬 디스크입니다. 얼마나 찼든 14일 안에 가득 찰 것으로 예측되는 디스크도 기준이 됩니다. [언제 가득 차는지](#언제-가득-차는지)를 참고하세요.

| 디스크 사용률 | 일어나는 일 |
| --- | --- |
| 80%, 알림 임계값 | **OneUptime 상태 > 용량**에 **ClickHouse 디스크**가 공간을 늘려 주는 설정과 함께 한도에 근접으로 표시됩니다. 모든 마스터 관리자가 이메일을 받습니다. |
| 14일 안에 가득 찰 것으로 예측됨 | 임계값에 이르렀을 때와 같습니다. 이메일에 디스크가 언제 가득 찰지 나옵니다. |
| 3일 안에 가득 찰 것으로 예측됨 | 모든 마스터 관리자가 심각으로 표시된 두 번째 이메일을 받습니다. |
| 90% | 모든 마스터 관리자가 심각으로 표시된 두 번째 이메일을 받고, Admin Dashboard의 **OneUptime 상태 > 중단 알림**에서 고른 채널을 통해 푸시와 SMS로 중단 알림도 받습니다. |
| 임계값보다 5%포인트 낮음(75%) | 다시 정상입니다. 다음에 디스크가 다시 차면 다시 알림을 받습니다. |
| 중단 알림 후 85% 미만 | 디스크에 다시 여유가 생겼다는 중단 알림이 갑니다. |

각 이메일은 한 번만 발송됩니다. 디스크에 다시 여유가 생겼다는 중단 알림은 5분 이내에 발송되고, 그 밖의 중단 알림은 최대 1시간에 한 번 발송됩니다.

이 알림은 새 서버든 업그레이드한 서버든 모든 서버에서 켜져 있습니다. 알림이 꺼져 있던 릴리스에서 업그레이드한 서버는 알림을 켭니다. [업그레이드](/docs/installation/upgrading#18의-다른-변경-사항)를 참고하세요.

## 언제 가득 차는지

OneUptime은 ClickHouse가 이미 알고 있는 것으로 각 ClickHouse 디스크가 언제 가득 찰지 예측합니다. 지난 7일(온전한 하루 기준) 동안 하루치 텔레메트리가 디스크에서 차지하는 크기와, 하루치 텔레메트리가 보존 기간에 따라 삭제되기 전까지 남아 있는 기간입니다. 그래서 보존 기간이 유지하는 양까지 아직 차오르는 중인 디스크는 가득 찬다고 하지 않습니다. 15일 동안 보존되는 텔레메트리는 첫날 분량이 삭제되면 더 이상 디스크를 늘리지 않습니다. 이 예측은 텔레메트리만 다룹니다. Docker Compose의 PostgreSQL, 이미지, 백업처럼 디스크에서 그 밖에 늘어나는 것은 디스크가 얼마나 찼는지에 포함되므로, 80%와 90%의 이메일에 반영됩니다.

- **OneUptime 상태 > 용량**과 **OneUptime 상태 > ClickHouse**에 각 디스크의 지난 30일이 표시되며, "하루 40 GB씩이면 약 5일 뒤 가득 찹니다"처럼 언제 가득 찰지, 또는 "텔레메트리는 보존 기간에 이르면 더 늘지 않습니다. 다른 것이 늘지 않는다면 그때 디스크 사용량은 500 GB 중 약 480 GB입니다"처럼 텔레메트리가 어디에서 더 늘지 않는지 알려 줍니다.
- **OneUptime 상태 > 용량**의 **용량 계획**은 디스크에 데이터가 안정되는 양의 1.5배를 담을 여유가 있는지와, 그만큼 담을 수 있는 크기를 알려 줍니다. Kubernetes에서는 그 크기를 설정하는 `helm upgrade`와 함께, Docker Compose에서는 서버 디스크를 늘릴 크기로 알려 줍니다.
- 14일 안에 가득 찰 것으로 예측되는 디스크는 얼마나 찼든 한도에 근접한 것으로 봅니다. 모든 마스터 관리자가 언제 가득 찰지 알려 주는 이메일을 받고, OneUptime 상태에 그 날짜와 함께 **ClickHouse 디스크** 발견 사항이 표시됩니다. 3일 안이면 심각으로 표시된 두 번째 이메일을 받고, 이 발견 사항은 고쳐야 할 것이 됩니다. 푸시와 SMS로 보내는 중단 알림은 여전히 사용률 90%에서 발송됩니다.
- 새 서버에는 아직 기록이 충분하지 않다고 표시됩니다. 예측하려면 디스크에 3일 치 텔레메트리가 있어야 합니다.
- 응답하지 않는 노드처럼 ClickHouse의 파트를 읽을 수 없는 곳에서는 대신 디스크 자체의 샘플로 예측합니다. 지난 2주 동안 하루에서 다음 날까지의 변화량의 중앙값입니다.
- ClickHouse가 삭제했어야 하는 텔레메트리가 남아 있는 테이블은 보존 기간이 적용되지 않고 있으므로 그 텔레메트리를 모두 유지하는 것으로 예측됩니다. [보존 기간이 지난 텔레메트리](#보존-기간이-지난-텔레메트리)를 참고하세요.

OneUptime은 각 디스크와 용량 페이지에 있는 다른 모든 한도의 샘플을 1시간에 한 번 기록해 400일 동안 보관합니다. 그보다 오래된 샘플은 워커가 삭제합니다.

차오르는 디스크에 공간을 더 주려면 Kubernetes에서는 `clickhouse.persistence.size`(Altinity 오퍼레이터에서는 `clickhouseOperator.altinity.persistence.size`)를 늘리고 `helm upgrade`를 실행하세요. Docker Compose에서는 ClickHouse가 실행되는 서버의 디스크를 늘리세요. 또는 텔레메트리를 덜 보관하세요. [ClickHouse에 공간 더 주기](#clickhouse에-공간-더-주기)를 참고하세요.

## 알림 바꾸거나 끄기

:::steps
### ClickHouse 페이지 열기
Admin Dashboard에서 **OneUptime 상태**를 연 다음 **ClickHouse**를 여세요.

### 용량 정책 편집하기
**용량 정책 편집**을 선택하세요. **용량이 높을 때 알림**을 끄거나 **알림 임계값(%)** 값을 바꾼 다음 저장하세요.
:::

- 끄면 ClickHouse의 디스크에 대한 이메일과 중단 알림이 발송되지 않습니다. **OneUptime 상태 > 용량**에는 여전히 디스크가 얼마나 찼는지 표시됩니다.
- 임계값이 90%보다 높으면 두 번째 이메일과 중단 알림이 90% 대신 임계값에서 발송됩니다.

## ClickHouse에 공간 더 주기

| 설치 | 할 일 |
| --- | --- |
| Kubernetes (Helm) | `clickhouse.persistence.size`를, Altinity 오퍼레이터에서는 `clickhouseOperator.altinity.persistence.size`를 늘리고 `helm upgrade`를 실행하세요. 스토리지 클래스가 허용하면 차트가 볼륨을 그 자리에서 늘립니다. |
| Docker Compose | Docker Compose가 실행되는 서버의 디스크를 늘리세요. ClickHouse는 그 디스크에 있는 `clickhouse` 볼륨에 데이터를 보관합니다. |
| 모두 | 텔레메트리를 덜 보관하세요. **프로젝트 설정 > 텔레메트리 및 APM > 데이터 보존**에서 보존 기간을 줄이세요. [데이터 보존](/docs/telemetry/data-retention)을 참고하세요. |

## 자동 정리

자동 정리는 ClickHouse 페이지에서 켜지 않는 한 꺼져 있습니다.

켜져 있으면, 디스크가 정리 시작 임계값(바꾸지 않았다면 90%)에 이를 때 OneUptime이 모든 디스크가 정리 목표(바꾸지 않았다면 80%)로 돌아올 때까지 클러스터 전체에서 가장 오래된 텔레메트리 파티션을 영구적으로 삭제합니다. 삭제된 텔레메트리는 백업이 없으면 되돌릴 수 없습니다.

각 실행은 **OneUptime 상태 > 상태 로그**에 기록되며, 가장 많이 찬 디스크에서 사용된 공간 중 텔레메트리가 얼마였는지도 함께 표시됩니다. Docker Compose에서 PostgreSQL, 이미지, 백업이 같은 디스크에 있을 때처럼 대부분이 다른 데이터였다면, 정리해도 목표에 이르지 못할 수 있습니다. [OneUptime의 데이터를 전용 디스크에 두거나](/docs/installation/docker-compose#oneuptime의-데이터를-전용-디스크에-두기), `npm run cleanup`으로 이전 릴리스의 이미지를 지우세요.

## 구성에서 설정하기

Helm이나 Docker Compose로 설치한 서버는 이 설정을 미리 갖춘 채 시작할 수 있습니다. Helm 차트의 `clickhouseCapacity` 값에, Docker Compose라면 `config.env`에 설정하세요:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm 값 | `config.env` | 받는 값 |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` 또는 `false`. `false`가 아니면 켜짐 |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | 1에서 100 사이의 정수 퍼센트. 설정하지 않으면 80 |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` 또는 `false`. `true`가 아니면 꺼짐 |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | 1에서 100 사이의 정수 퍼센트. 설정하지 않으면 90 |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | 1에서 100 사이의 정수 퍼센트로, 시작 임계값보다 낮아야 합니다. 설정하지 않으면 80 |

- 이 값은 서버가 새것일 때 한 번만 읽힙니다. 그 뒤로는 ClickHouse 페이지가 설정을 보관하고 적용 중인 설정을 보여 줍니다.
- 나중에 구성에서 바꾼 값은 적용되지 않습니다. 페이지에서 바꾸세요.
- 각 값은 페이지에서와 같은 방식으로 검사됩니다. 시작 임계값보다 높은 목표처럼 거부될 값은 빠지며, 서버 로그에 그 이유가 남습니다. 나머지 값은 그대로 설정됩니다.
- OneUptime의 기본값을 유지하려면 값을 비워 두세요.

## ClickHouse가 텔레메트리를 거부할 때

OneUptime이 텔레메트리를 보관하는 ClickHouse 테이블은 단일 서버에서도 모두 복제 테이블이며, ClickHouse Keeper가 이를 조정합니다. 단일 서버에서는 Keeper가 ClickHouse 안에서 실행되고 로그를 ClickHouse의 디스크에 보관하므로, 디스크가 가득 차면 Keeper가 멈출 수 있습니다. Keeper 세션을 잃은 테이블은 읽기 전용으로 바뀌며, ClickHouse는 계속 응답하면서도 그 테이블에 대한 모든 삽입을 거부합니다. OneUptime 상태의 개요와 `npm run doctor`가 이를 알려 줍니다:

| 발견 사항 | 의미 |
| --- | --- |
| **ClickHouse 삽입 거부** | 지난 10분 동안 ClickHouse가 텔레메트리를 거부했으며, 그 이유를 알려 줍니다: `NOT_ENOUGH_SPACE`(디스크가 가득 참), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` 또는 `NO_ZOOKEEPER`(Keeper), `AUTHENTICATION_FAILED`(OneUptime의 ClickHouse 비밀번호를 더 이상 받지 않음). OneUptime이 그 텔레메트리를 보관하고 있다가 ClickHouse가 받아들이면 저장하는지, 아니면 저장되지 않았는지도 알려 줍니다. |
| **ClickHouse 읽기 전용 테이블** | ClickHouse가 읽기 전용으로 둔 테이블의 이름. |
| **ClickHouse Keeper** | ClickHouse가 Keeper에 연결할 수 없습니다. |
| **ClickHouse 분산 삽입** | ClickHouse가 샤드로 보내려고 보관했지만 전달하지 못한 텔레메트리와 그 테이블. |

설치에 맞는 방법으로 `clickhouse-client`를 열어 아래 문을 실행하고, ClickHouse의 로그에서 오류를 확인하세요:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` 대신 릴리스 이름을 쓰세요. Altinity 오퍼레이터를 쓴다면 `kubectl get pods`로 ClickHouse와 Keeper 파드를 나열할 수 있습니다.
:::

읽기 전용 테이블을 되돌리려면:

:::steps
### ClickHouse에 공간 주기
디스크가 가득 찼다면 먼저 [ClickHouse에 공간을 더 주세요](#clickhouse에-공간-더-주기).

### Keeper 확인하기
단일 서버에서는 Keeper가 곧 ClickHouse이므로 ClickHouse의 로그에서 Keeper 오류를 확인하세요. Altinity 오퍼레이터를 쓴다면 `<release>-clickhouse-keeper` 파드를 확인하세요.

### 읽기 전용 테이블 다시 시작하기
`clickhouse-client`에서 테이블을 나열한 다음 각각 다시 시작하세요:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Keeper에 있는 테이블의 메타데이터를 잃었다고 ClickHouse가 알리면, 대신 그 테이블에서 `SYSTEM RESTORE REPLICA`를 실행하세요.
:::

샤드로 보내려고 보관 중인 텔레메트리는 전달하지 못한 이유를 확인하세요:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

멈춘 샤드, 읽기 전용 테이블, 가득 찬 디스크처럼 `last_exception`이 가리키는 문제를 고치세요. 그러면 ClickHouse가 스스로 파일을 보냅니다. 테이블에서 `SYSTEM FLUSH DISTRIBUTED`를 실행하면 바로 보냅니다.

## 보존 기간이 지난 텔레메트리

ClickHouse는 보존 기간이 지난 텔레메트리를 백그라운드 병합에서 삭제합니다. 보존 기간이 같은 하루치 행은 보존 기간이 끝난 뒤 첫 자정에 함께 삭제됩니다. 디스크가 거의 가득 차면 병합이 실행될 수 없고, 실패한 뮤테이션이 병합을 막을 수도 있습니다. 그러면 텔레메트리가 남아 디스크가 보존 설정이 허용하는 것보다 빨리 찹니다.

ClickHouse가 적어도 이틀 전에 삭제했어야 하는 텔레메트리를 아직 보관하고 있으면 OneUptime 상태가 테이블, 파티션, 크기와 함께 알려 줍니다. **OneUptime 상태 > ClickHouse**에는 그 텔레메트리가 ClickHouse 디스크를 얼마나 차지하는지가 모든 레플리카의 사본을 합쳐 **보존 기간 지남**으로 표시됩니다.

- 파티션은 모든 노드에서 파티션 전체가 보존 기간을 지났을 때만 집계됩니다. 어느 샤드에서든 아직 보존 기간 안의 텔레메트리가 남아 있는 날은 집계되지 않습니다.
- 이 값은 모든 노드에서 ClickHouse의 파트를 읽어 구합니다. 노드가 응답하지 않는 동안에는 알 수 없으므로 **보존 기간 지남**에 대시가 표시됩니다.

설치에 맞는 방법으로 `clickhouse-client`를 열어 아래 문을 실행하세요:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` 대신 릴리스 이름을 쓰세요. Altinity 오퍼레이터를 쓴다면 `kubectl get pods`로 ClickHouse와 Keeper 파드를 나열할 수 있습니다.
:::

그 공간을 확보하려면:

:::steps
### ClickHouse가 병합하게 하기
디스크가 거의 가득 찼다면 [ClickHouse에 공간을 더 주세요](#clickhouse에-공간-더-주기). 그런 다음 `clickhouse-client`에서 실패한 뮤테이션을 찾아 고치거나 중지하세요:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### 보존 기간 적용하기
OneUptime 상태가 알려 주는 각 파티션에 가장 오래된 것부터 ClickHouse가 보존 기간을 적용하게 하세요. OneUptime 상태는 가장 오래된 파티션에 대한 명령을 데이터베이스와 클러스터를 채워 보여 줍니다. 예를 들면 다음과 같습니다:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

이 명령은 보존 기간이 지난 행만 삭제합니다. 끝날 때까지 `system.mutations`에서 진행 상황을 지켜보세요:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### 또는 파티션 삭제하기
공간을 바로 확보하려면 대신 모든 노드에서 파티션을 삭제하세요. `max_partition_size_to_drop = 0`은 이 문에 한해 50 GB가 넘는 파티션의 삭제를 막는 ClickHouse의 보호 장치를 해제합니다:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## 다음 단계

:::cards
- [사이징 및 용량 계획](/docs/installation/sizing): ClickHouse에 필요한 디스크 용량.
- [데이터 보존](/docs/telemetry/data-retention): 텔레메트리를 보관하는 기간.
:::

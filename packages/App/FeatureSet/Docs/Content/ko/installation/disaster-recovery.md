# 재해 복구

디스크, 볼륨 또는 서버 전체를 잃으면 무엇을 잃는지, 각 백업 방법으로 데이터를 얼마나 잃을 수 있는지, 복원에 얼마나 걸리는지, 그리고 필요해지기 전에 백업이 복원되는지 확인하는 방법을 설명합니다. 명령은 OneUptime 18.4와 그 스크립트, Helm 차트의 것입니다.

:::cards
- [각 볼륨에 담긴 것](#각-볼륨에-담긴-것): 잃으면 무엇을 잃는지, 어떻게 복구하는지, OneUptime이 알려 주는지.
- [백업으로 잃을 수 있는 양](#백업으로-잃을-수-있는-양): 각 백업 방법의 복구 시점과 대략적인 복구 시간.
- [복원 미리 연습하기](#복원-미리-연습하기): 아무것도 대체하지 않는 곳에 백업을 복원하고, 확인하고, 걸린 시간을 잽니다.
- [서버 밖에 보관할 것](#서버-밖에-보관할-것): 백업, 키, 라이선스.
- [VALKEY_APPEND_ONLY를 켜야 할 때](#valkey_append_only를-켜야-할-때): 거의 필요하지 않으며, Valkey가 실행되는 곳에서만 해당합니다. Valkey가 다시 시작되어도 큐에 있는 작업은 사라지지 않습니다.
:::

## 각 볼륨에 담긴 것

OneUptime은 데이터를 두 가지 데이터 저장소에 보관합니다. PostgreSQL에는 설정한 모든 것이 들어 있어, 백업 없이 잃으면 처음부터 다시 시작해야 합니다. ClickHouse에는 텔레메트리가 들어 있으며, OneUptime은 텔레메트리 없이도 실행할 수 있습니다. Kubernetes처럼 Valkey도 실행되는 곳에서는 Valkey에 캐시, 카운터, 잠금이 들어 있으며, OneUptime이 이를 다시 만듭니다.

### Docker Compose의 볼륨

Docker Compose는 각 데이터 저장소를 프로젝트 이름을 딴 Docker 볼륨에 보관합니다. `COMPOSE_PROJECT_NAME`을 바꾸지 않았다면 이름은 `oneuptime_` 뒤에 볼륨 이름이 붙은 것입니다. `docker volume ls`로 볼륨을 나열할 수 있습니다.

| 볼륨 | 담긴 것 | 잃었을 때의 손실 | 복구 방법 | OneUptime이 알려 주나요? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | 설정한 모든 것: 프로젝트, 모니터, 인시던트, 온콜 정책, 상태 페이지, 사용자, 업로드한 파일, 서버 자체의 설정. | 모든 것. OneUptime이 계정이 없는 새 서버로 다시 시작합니다. | `npm run restore`로 마지막 백업을 복원하거나([백업과 복원](/docs/installation/docker-compose#백업과-복원) 참고), 엔터프라이즈 에디션의 백업을 복원합니다([백업 복원](/docs/installation/backups#백업-복원) 참고). | 아니요. 새 서버처럼 가입 페이지를 보여 줍니다. PostgreSQL이 응답하지 않는 동안에는 **OneUptime 상태**에 **PostgreSQL** (`postgres`) 항목이 나열됩니다. |
| `oneuptime_postgres-17` | `npm run upgrade-postgres`가 `oneuptime_postgres`에 있던 모든 것을 옮긴 뒤의 PostgreSQL 17 데이터. 그러면 `config.env`에 `POSTGRES_VOLUME=postgres-17`이 설정됩니다. | 모든 것. 옮기기 전에 `oneuptime_postgres`를 잃었을 때와 같습니다. `oneuptime_postgres`를 제거하기 전까지는 그 볼륨에 옮기기 전의 데이터가 남아 있지만, 그 뒤에 쓴 내용은 없습니다. | `oneuptime_postgres`와 마찬가지로 `npm run restore`로 마지막 백업을 복원합니다. | 아니요. `oneuptime_postgres`와 같습니다. |
| `oneuptime_clickhouse` | 로그, 메트릭, 트레이스, 예외, 모니터 로그, 그리고 ClickHouse가 테이블에 쓰는 데 필요한 ClickHouse Keeper의 테이블 기록. | 텔레메트리 이력. OneUptime은 시작할 때 빈 테이블을 만들고, 그때부터 새 텔레메트리를 보관합니다. | ClickHouse 백업을 복원하거나([새 서버에서 ClickHouse 복원하기](/docs/installation/move#새-서버에서-clickhouse-복원하기) 참고), 빈 테이블로 시작합니다. | 아니요. ClickHouse가 응답하지 않는 동안: **ClickHouse** (`clickhouse`). 디스크가 가득 차면: **ClickHouse 디스크** (`clickhouse-disk`). |
| `oneuptime_valkey` | 없음. 단, `COMPOSE_PROFILES`에 `ha`가 있어 Valkey가 실행되고 `VALKEY_APPEND_ONLY=yes`이면 OneUptime의 캐시를 담습니다. | 기껏해야 요청 제한 카운터 같은 카운터입니다. 실행을 기다리는 작업과 그 밖에 잃어서는 안 되는 모든 것은 PostgreSQL에 있습니다. | 복원할 것이 없습니다. OneUptime이 캐시를 다시 채웁니다. | 아니요. Valkey가 응답하지 않는 동안: **Valkey** (`valkey`). 볼륨에 쓸 수 없을 때: **Valkey 영속성** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | `COMPOSE_PROFILES=clamav`로 ClamAV를 실행할 때, ClamAV의 악성 코드 시그니처. | 시그니처를 새로 내려받아야 합니다. ClamAV가 응답할 때까지 업로드가 거부됩니다. | 복원할 것이 없습니다. ClamAV가 시작할 때 시그니처를 내려받습니다. | 아니요. |
| `oneuptime_sip-voice-gateway-voices` | `COMPOSE_PROFILES=sip-voice-gateway`로 SIP Voice Gateway를 실행할 때, 이를 위해 넣어 둔 Piper 음성. | 그 음성들. 다시 넣을 때까지 게이트웨이는 이미지에 포함된 eSpeak-NG로 통화를 읽어 줍니다. | Piper `.onnx` 파일과 해당 `.onnx.json` 파일을 다시 넣습니다([에어갭 환경 SMS 및 통화](/docs/self-hosted/air-gapped-sms-and-calls) 참고). | 아니요. |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | `probe-1`과 `browser-runner`가 서로를 알아보는 키로, 시작할 때마다 새로 만들어집니다. | 없음. | 복원할 것이 없습니다. | 아니요. |

Valkey가 없으면 `app`은 Valkey가 보관할 것을 자신의 메모리에 보관합니다. 멈출 때 이를 PostgreSQL에 기록하므로 OneUptime을 재시작하거나 업데이트해도 아무것도 잃지 않습니다. 강제로 종료되거나 서버가 고장 나도 호출하려던 사람은 모두 호출됩니다. 몇몇 집계의 마지막 몇 초만 사라지고, 그 순간 로그인하던 사람은 처음부터 다시 합니다. 나중에 OneUptime에 Valkey를 마련하거나 다시 끄면 집계도 함께 옮겨지고, 잃어서는 안 되는 것은 PostgreSQL에 남습니다.

`oneuptime` 폴더에 있는 두 가지도 그만큼 중요합니다:

- **`config.env`** 에는 `ENCRYPTION_SECRET`과 다른 키들이 들어 있습니다. 다만 `ENCRYPTION_SECRET_FILE`이 가리키는 파일처럼 OneUptime이 파일에서 읽는 키는 예외이며, 그 파일도 그만큼 중요합니다. OneUptime은 다른 `ENCRYPTION_SECRET`으로 암호화된 데이터베이스로는 시작하지 않으며, 로그와 `npm run doctor`가 그 이유를 알려 줍니다. OneUptime이 키를 확인하기 전의 데이터베이스라면 OneUptime은 시작하지만, 저장된 자격 증명이 빈 값으로 읽히고, 비밀번호 로그인이 실패하며, **OneUptime 상태**에 **암호화 시크릿** (`encryption-secret-mismatch`) 항목이 나열됩니다. [시크릿](/docs/self-hosted/secrets)을 참고하세요.
- **`Backups`** 에는 `npm run backup`이 만든 백업이 들어 있습니다. 서버 밖으로 복사해 두지 않았다면 디스크가 고장 날 때 백업도 함께 잃습니다.

### Kubernetes의 볼륨

차트는 각 데이터 저장소를 PersistentVolumeClaim에 보관하며, 아래에서 `<release>`는 릴리스의 이름입니다. `kubectl get pvc -n <namespace>`로 볼륨을 나열할 수 있습니다.

| 볼륨 | 담긴 것 | 잃었을 때의 손실 | 복구 방법 | OneUptime이 알려 주나요? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | 내장 PostgreSQL: Docker Compose에서와 마찬가지로 설정한 모든 것. | 모든 것. OneUptime이 계정이 없는 새 서버로 다시 시작합니다. | 마지막 백업을 복원합니다. 클라우드의 볼륨 스냅샷, 덤프([덤프에서 내장 PostgreSQL 복원](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) 참고), 또는 엔터프라이즈 에디션의 백업([백업 복원](/docs/installation/backups#백업-복원) 참고)입니다. | 아니요. Docker Compose에서와 같습니다. PostgreSQL이 응답하지 않는 동안: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | 내장 ClickHouse: 텔레메트리와 그 Keeper의 테이블 기록. | 텔레메트리 이력. | ClickHouse 백업을 복원합니다. 엔터프라이즈 에디션의 백업이나 ClickHouse 자체 백업입니다([Kubernetes에서 ClickHouse 복원하기](/docs/installation/move#kubernetes에서-clickhouse-복원하기) 참고). 또는 빈 테이블로 시작합니다. 빈 테이블은 다음 `helm upgrade` 때 migrate Job이 만듭니다. | 아니요. ClickHouse가 응답하지 않는 동안: **ClickHouse** (`clickhouse`). 디스크가 가득 차면: **ClickHouse 디스크** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | `valkey.master.persistence.enabled`일 때만: OneUptime의 캐시. | 기껏해야 요청 제한 카운터 같은 카운터입니다. 실행을 기다리는 작업과 그 밖에 잃어서는 안 되는 모든 것은 PostgreSQL에 있습니다. | 복원할 것이 없습니다. | 아니요. 응답하지 않는 동안: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | CloudNativePG를 쓸 때: 인스턴스마다 PostgreSQL 사본 하나. | 하나: 다른 인스턴스에 같은 데이터가 있으므로 잃는 것이 없습니다. 다만 프라이머리의 볼륨을 잃으면 스탠바이가 아직 받지 못한 마지막 쓰기를 잃을 수 있습니다. 전부: 모든 것. | 하나: CloudNativePG가 다른 인스턴스로부터 인스턴스를 다시 만듭니다. 전부: 볼륨 스냅샷을 복원합니다([볼륨 스냅샷에서 CloudNativePG 클러스터 복원](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) 참고). | 아니요. PostgreSQL이 응답하지 않는 동안: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, ClickHouse 레플리카마다 하나 | Altinity 오퍼레이터를 쓸 때: 레플리카마다 텔레메트리 사본 하나. | 하나: 다른 레플리카에 같은 데이터가 있는 동안에는 잃는 것이 없습니다. 전부: 텔레메트리 이력. | 하나: 레플리카가 새 볼륨에서 실행되면 **OneUptime 상태 > ClickHouse**에서 따라잡았는지 확인합니다. 전부: 내장 ClickHouse와 같습니다. | **OneUptime 상태 > ClickHouse**에 뒤처지거나 없는 레플리카가 나열됩니다(엔터프라이즈 에디션). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Altinity 오퍼레이터를 쓸 때: 복제 테이블의 기록을 보관하는 ClickHouse Keeper. | 하나: 나머지 둘이 여전히 합의하므로 잃는 것이 없습니다. 둘 이상: ClickHouse의 테이블이 읽기 전용으로 바뀌어 새 텔레메트리가 저장되지 않을 수 있습니다. | 하나: 새 Keeper가 나머지 둘로부터 따라잡습니다. 둘 이상: Keeper가 실행되면 읽기 전용인 각 테이블에서 [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica)를 실행합니다. | **OneUptime 상태 > ClickHouse**에 읽기 전용 레플리카와 Keeper 연결이 표시됩니다(엔터프라이즈 에디션). |

키는 볼륨에 있지 않습니다. 값에 직접 설정하지 않았다면 차트가 `<release>-secrets` Secret에 보관합니다. `helm uninstall`은 그 Secret과 볼륨을 그대로 두지만, 네임스페이스를 삭제하면 둘 다 삭제됩니다. 키의 사본을 클러스터 밖에 보관하세요. [키 보관하기](/docs/installation/kubernetes#키-보관하기)를 참고하세요.

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## 백업으로 잃을 수 있는 양

복원은 백업을 만든 시점으로 되돌리며, 그 뒤에 쓰인 것은 잃습니다. 두 백업 사이의 시간이 잃을 수 있는 양, 즉 복구 시점입니다. 복원에 걸리는 시간, 즉 복구 시간은 데이터 크기와 디스크에 따라 달라집니다.

| 백업 방법 | 복구 시점: 복원으로 잃을 수 있는 것 | 복구 시간(대략) |
| --- | --- | --- |
| 매일 밤 `npm run backup` (Docker Compose) | 최대 하루: 이 서버의 시간으로 03:00에 실행됩니다(`BACKUP_AT`). ClickHouse도 백업하지 않는 한 PostgreSQL만 백업합니다. 서버를 잃으면 서버 밖으로 복사해 둔 백업만 남습니다. | 백업을 다시 복사해 오는 시간, PostgreSQL 복원(아래 참고), 그리고 OneUptime을 멈췄다가 다시 시작하는 몇 분. |
| 엔터프라이즈 에디션의 백업 | 최대 두 백업 사이의 시간(**빈도**에 따라 1시간에서 1주일)과 백업 한 번에 걸리는 시간. | 스토리지에서 백업을 내려받는 시간, PostgreSQL 복원(아래 참고), 그리고 백업을 다시 복사해 오는 ClickHouse 복원. |
| CloudNativePG의 볼륨 스냅샷 (Kubernetes) | 최대 두 스냅샷 사이의 시간: [데이터 백업하기](/docs/installation/kubernetes#데이터-백업하기)의 일정이면 하루. PostgreSQL만. | 크기와 관계없이 보통 몇 분: 새 클러스터의 볼륨이 스냅샷으로부터 만들어집니다. |
| 클라우드의 볼륨 스냅샷 | 최대 두 스냅샷 사이의 시간. | 크기와 관계없이 보통 몇 분: 각 볼륨이 스냅샷으로부터 만들어집니다. |
| 차트의 내장 PostgreSQL을 직접 덤프 | 마지막으로 덤프한 뒤의 모든 것. | 덤프를 다시 복사해 오는 시간, PostgreSQL 복원(아래 참고), 그리고 OneUptime을 멈췄다가 다시 시작하는 시간. |

규모를 가늠할 수 있도록 예를 들면, `npm run restore`처럼 `pg_restore`를 작업 하나로 실행했을 때, SSD 스토리지와 PostgreSQL 15를 쓰는 바쁜 클라우드 서버에서 행이 없는 OneUptime의 테이블 1,200개와 인덱스 4,900개는 1분 30초, 인덱스가 세 개인 2.5 GB 테이블(덤프 370 MB)은 1분이 걸렸습니다. 그러니 몇 분에 데이터베이스 1 GB마다 약 30초를 더해 잡으세요. 인덱스가 많은 테이블과 느린 디스크는 더 오래 걸립니다. 일부 클라우드에서는 스냅샷으로 만든 볼륨이 데이터를 스냅샷에서 모두 가져올 때까지 처음에는 느리게 읽힙니다. 실제 수치는 연습에서 얻을 수 있습니다. [복원 미리 연습하기](#복원-미리-연습하기)를 참고하세요.

### 특정 시점 복구 없음

OneUptime의 어떤 에디션에도 특정 시점 복구는 없습니다. 위의 모든 방법은 백업이나 스냅샷을 만든 시점으로 되돌리며, 두 시점 사이의 어느 순간으로도 되돌리지 않습니다. PostgreSQL을 임의의 시점으로 복원하려면 미리 쓰기 로그(WAL)를 쓰이는 대로 보관해야 하는데, OneUptime은 이를 설정하지 않습니다:

- **직접 운영하는 PostgreSQL**: [pgBackRest](https://pgbackrest.org)나 [WAL-G](https://github.com/wal-g/wal-g)로 미리 쓰기 로그를 서버 밖의 스토리지에 보관합니다.
- **관리형 PostgreSQL**: Amazon RDS, Google Cloud SQL, Azure Database for PostgreSQL 등은 원하는 일수만큼 특정 시점 복구를 유지합니다. [관리형 PostgreSQL로 옮기기](/docs/installation/move#관리형-postgresql로-옮기기)를 참고하세요.
- **CloudNativePG와 [Barman Cloud 플러그인](https://cloudnative-pg.io/plugin-barman-cloud/)**: 미리 쓰기 로그를 오브젝트 스토리지에 보관합니다. 차트는 이를 설정하지 않습니다.

ClickHouse에도 특정 시점 복구는 없습니다. ClickHouse 백업은 백업을 만든 시점 그대로입니다.

### PostgreSQL과 ClickHouse는 서로 다른 시점에 백업됩니다

`npm run backup`과 엔터프라이즈 에디션은 PostgreSQL을 먼저 백업한 다음 ClickHouse를 백업합니다. PostgreSQL 백업은 덤프가 시작된 시점입니다. ClickHouse 백업은 덤프가 끝난 뒤에 시작되며, 각 테이블을 ClickHouse가 읽은 시점의 상태로 담습니다. 그래서 ClickHouse에는 덤프에 걸린 몇 분 동안의 텔레메트리와 모니터 로그가 조금 더 들어 있습니다. 위의 2.5 GB 테이블이라면 30초 분량입니다. 두 볼륨의 스냅샷은 스토리지가 함께 찍지 않는 한 찍은 시점만큼 떨어져 있습니다. Docker Compose는 보통 두 볼륨을 한 디스크에 두며, 그 디스크의 스냅샷은 두 볼륨을 같은 시점에 찍습니다.

함께 복원하면 둘은 여전히 함께 작동합니다. 다만 그 몇 분 동안의 텔레메트리가 복원된 PostgreSQL에 없는 모니터, 인시던트, 서비스를 가리킬 수 있습니다. PostgreSQL만 복원하면 ClickHouse에는 백업 이후에 쓰인 텔레메트리가 남으며, 그 텔레메트리의 모니터와 서비스는 더 이상 없을 수도 있습니다.

## 복원 미리 연습하기

백업은 실제로 복원해 보기 전까지는 복원할 수 있는지 알 수 없습니다. 아무것도 대체하지 않는 곳에 백업을 복원하고, 담긴 것을 확인하고, 걸린 시간을 재세요. 그 시간이 복구 시간의 대부분입니다. 백업이 실행되기 시작하면 한 번, 메이저 업그레이드 후마다, 그리고 몇 달에 한 번씩 연습하세요.

### Docker Compose에서 연습하기

`npm run restore`는 OneUptime이 자신의 데이터베이스로 계속 실행되는 동안 다른 이름의 데이터베이스에 복원합니다. ClickHouse의 테이블을 대체하는 `--with-clickhouse`는 빼고 실행하세요. 연습과 연습 사이에는 `npm run backup -- --verify`나 `config.env`의 `BACKUP_VERIFY=weekly`가 덤프를 임시 PostgreSQL에 복원해 보고 복원되는지 알려 줍니다. [백업이 복원되는지 확인](/docs/installation/docker-compose#백업이-복원되는지-확인)을 참고하세요.

:::steps
#### 복원 대상을 임시 데이터베이스로 지정하기

`config.env`에서 `DATABASE_RESTORE_NAME`을 존재하지 않는 데이터베이스로 설정하세요:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### 최신 백업을 그곳에 복원하기

```bash
time npm run restore
```

확인을 묻기 전에 대상 데이터베이스로 `oneuptimedb_rehearsal`이 표시되는지 확인하세요. 명령은 `config.env`의 `ENCRYPTION_SECRET`이 백업을 만들 때의 키인지 확인하고(`ENCRYPTION_SECRET_FILE`이 설정되어 있으면 확인할 수 없으며 그렇다고 알려 줍니다), 백업을 `oneuptimedb_rehearsal`에 복원한 뒤 OneUptime을 실행 중인 채로 둡니다. 서버 밖으로 보낸 사본으로 연습하려면 먼저 그 사본을 `Backups` 폴더에 넣고 이름을 지정하세요: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### 임시 데이터베이스에 담긴 것 확인하기

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

나오는 수는 백업을 만든 날의 수입니다.

#### 임시 데이터베이스 삭제하기

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

그런 다음 `config.env`의 `DATABASE_RESTORE_NAME`을 `oneuptimedb`로, 또는 바꿨다면 사용 중인 `DATABASE_NAME`으로 되돌리세요.
:::

1년에 한 번은 서버 전체를 잃는 상황을 연습하세요. 다른 서버에서 서버 밖에 보관한 것만 가지고 [Docker Compose에서 Docker Compose로](/docs/installation/move#docker-compose에서-docker-compose로)의 단계를 따라 하세요.

### 엔터프라이즈 에디션의 백업 연습하기

프로덕션이 아닌 스테이징 설치에서 연습하세요. 복원은 실행되는 설치의 데이터를 대체합니다. 스테이징은 전용 스토리지에서 백업을 복원하므로 자체 백업 설정을 유지하며, 프로덕션 스토리지에 백업하지 않습니다. 연습과 연습 사이에는 주간 [복원 훈련](/docs/installation/backups#복원-훈련)이 최신 백업을 운영 중인 데이터베이스 옆의 임시 데이터베이스에 복원하며, 서버 설정에 훈련이 마지막으로 통과한 시각이 표시됩니다.

:::steps
#### 백업을 전용 스토리지에 복사하기

프로덕션에서 **설정 → 백업**의 최신 백업 등 백업 하나를 고르고, 그 폴더(`oneuptime/backups/<backup>/`)를 그 안의 모든 것과 함께 대상에서 다른 용도로 쓰지 않는 버킷이나 컨테이너의 같은 경로로 복사하세요. 그러면 스테이징 설치는 그곳에서 읽고 쓰며, 프로덕션 백업에는 절대 손대지 않습니다.

#### 스테이징 OneUptime 설치하기

다른 서버나 클러스터에 백업을 만든 버전이나 그보다 새 버전의 엔터프라이즈 에디션을 프로덕션의 `ENCRYPTION_SECRET`으로 설치하세요([OneUptime 이전](/docs/installation/move) 참고). 복원에는 라이선스가 필요하지 않으므로, 평가판 기간 중인 새 설치에서도 복원할 수 있습니다.

#### 스테이징에서 백업 복원하기

스테이징의 **설정 → 백업**에서 전용 버킷을 대상으로 설정하세요. 백업이 목록에 표시되면 [백업 복원](/docs/installation/backups#백업-복원)에 나온 대로 복원하고, 걸린 시간을 기록하세요.

#### 스테이징을 확인한 다음 제거하기

프로덕션의 계정으로 로그인해 모니터를 찾고, **OneUptime 상태**를 열어 **암호화 시크릿** 발견 사항이 없는지 확인하세요. 복원이 스테이징 자체의 백업 설정을 유지했으므로, 스테이징은 프로덕션 스토리지에 백업한 적이 없습니다. 스테이징을 제거하고 그 버킷을 삭제하세요.
:::

### Kubernetes에서 연습하기

- **내장 PostgreSQL:** 계속 실행되는 OneUptime의 데이터베이스 옆의 새 데이터베이스에 덤프를 복원하세요. [덤프에서 내장 PostgreSQL 복원](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)의 2단계와 3단계를 실행하고, 행을 확인한 다음 새 데이터베이스를 삭제하세요.
- **CloudNativePG:** OneUptime의 클러스터 옆에 별도의 클러스터로 볼륨 스냅샷을 복원하세요. [볼륨 스냅샷에서 CloudNativePG 클러스터 복원](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)의 1단계와 2단계를 실행하고, 그 데이터를 OneUptime의 데이터와 비교한 다음, 그 클러스터를 삭제하세요: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## 서버 밖에 보관할 것

서버 자체 디스크에 있는 사본은 그 디스크와 함께 사라집니다. 다음은 다른 리전이나 다른 클라우드 계정처럼 다른 곳에 보관하세요:

- **백업.** Docker Compose에서는 `BACKUP_OFFSITE_DESTINATION`이 각 백업을 서버 밖으로 복사합니다. [백업을 서버 밖으로 복사](/docs/installation/docker-compose#백업을-서버-밖으로-복사)를 참고하세요. 엔터프라이즈 에디션은 선택한 스토리지에 백업을 쓰므로, 같은 서버나 클러스터에 있지 않은 스토리지를 선택하세요. 클라우드가 허용한다면 클라우드의 스냅샷은 다른 리전이나 계정에 보관하세요.
- **키.** Docker Compose에서는 `config.env`입니다. `BACKUP_OFFSITE_INCLUDE_CONFIG=true`가 이 파일을 비밀번호 관리자처럼 다른 곳에 보관하는 암호 문구로 암호화해 각 백업 옆에 복사합니다. OneUptime이 파일에서 읽는 키([파일에서 시크릿 읽기](/docs/self-hosted/hardening#파일에서-시크릿-읽기) 참고)는 그 사본에 들어 있지 않으므로 그 파일도 보관하세요. Kubernetes에서는 값과 `<release>-secrets` Secret입니다. [값과 키 복사하기](/docs/installation/move#값과-키-복사하기)를 참고하세요. `ENCRYPTION_SECRET`이 없으면 OneUptime은 복원된 데이터베이스로 시작하지 않습니다.
- **백업 대상.** 엔터프라이즈 에디션에서는 버킷, 그 지역이나 엔드포인트, 그리고 버킷을 읽을 수 있는 키입니다. OneUptime은 이것들을 백업이 복원하는 데이터베이스에 저장하므로, 새 설치가 백업을 찾으려면 다른 곳에서 이 정보를 가져와야 합니다.
- **라이선스.** 라이선스 키를 보관하세요. 복원된 데이터베이스는 라이선스를 되살리지만, 비어 있는 새 데이터베이스는 활성화하려면 키가 필요합니다. 오프라인 라이선스 토큰은 발급된 설치에서만 작동합니다. [라이선싱](/docs/self-hosted/enterprise#라이선싱)을 참고하세요.

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## VALKEY_APPEND_ONLY를 켜야 할 때

거의 필요하지 않으며, Valkey가 실행되는 곳, 즉 Kubernetes 또는 `COMPOSE_PROFILES`에 `ha`가 있는 Docker Compose에서만 해당합니다. Valkey가 없으면 이 설정은 아무 일도 하지 않습니다. Valkey는 OneUptime의 캐시와 잠깐만 쓰이는 카운터 및 잠금을 담습니다. 기본 상태에서는 디스크에 아무것도 남기지 않으므로 서버 재부팅, 이미지 업데이트, 충돌로 다시 시작되면 비워지고, OneUptime이 동작하면서 다시 채웁니다. 실행을 기다리는 작업은 PostgreSQL에 있으므로 하나도 사라지지 않습니다.

요청 제한 카운터 같은 카운터를 다시 시작한 뒤에도 유지하려면 켜세요. Docker Compose에서는 `config.env`에 설정한 다음 `npm start`를 실행하세요.

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

그러면 Valkey는 볼륨에 추가 전용 파일을 최대 1초 늦게 기록합니다. 이 파일은 약 `VALKEY_MAX_MEMORY`까지 디스크 공간을 차지하고, 파일을 다시 쓸 때 만드는 복사본에 메모리를 사용합니다. Kubernetes에서는 `valkey.master.persistence.enabled: true`가 같은 역할을 합니다.

Valkey가 파일을 쓸 수 없으면 **OneUptime 상태**에 **Valkey 영속성** (`valkey-persistence-failed`) 항목이 나열됩니다.

## 다음 단계

:::cards
- [백업과 복원](/docs/installation/docker-compose#백업과-복원): Docker Compose의 `npm run backup`과 `npm run restore`.
- [백업](/docs/installation/backups): 직접 소유한 스토리지로 일정에 따라 실행하는 엔터프라이즈 에디션의 백업.
- [OneUptime 이전](/docs/installation/move): 새 서버나 클러스터에 설치를 복원합니다.
:::

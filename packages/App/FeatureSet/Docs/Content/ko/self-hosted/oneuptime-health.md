# OneUptime 상태

OneUptime은 5분마다 데이터베이스, 백그라운드 작업, 프로브, 주소, 설정을 스스로 검사합니다. 확인이 필요한 것은 Admin Dashboard의 **OneUptime 상태** 맨 위에 가장 심각한 것부터 나열됩니다. 서버에서는 Docker Compose의 `npm run doctor`, Kubernetes의 `helm test`와 `diagnose.sh`가 같은 발견 사항을 출력합니다. 각 발견 사항은 이 페이지의 해당 섹션이나, 그 내용을 모두 다루는 가이드로 연결됩니다.

:::cards
- [시작하기 전에](#시작하기-전에): 발견 사항이 나열되는 곳과 이 페이지에서 쓰는 명령.
- [응답하지 않는 데이터 저장소](#응답하지-않는-데이터-저장소): PostgreSQL, ClickHouse, Valkey.
- [PostgreSQL 상태](#postgresql-상태): 연결, OneUptime의 풀, 잠금 대기, 장기 트랜잭션, 테이블 팽창, 트랜잭션 ID 수명, 디스크와 복제 슬롯, 읽기 레플리카, 풀러, PostgreSQL의 TLS 인증서.
- [Valkey 상태](#valkey-상태): 제거 정책, 메모리, 연결, 디스크 저장.
- [ClickHouse 상태](#clickhouse-상태): 거부된 삽입, 뮤테이션, 파트, 디스크, 스키마.
- [텔레메트리와 시계](#텔레메트리와-시계): 거부된 텔레메트리와 서로 맞지 않는 시계.
- [프로브](#프로브): 배치, 핑, 합성 브라우저, 레플리카.
- [Address and certificates](#주소와-인증서): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [설정, 라이선스, 메시징](#설정-라이선스-메시징): 환경 변수, 시작 마이그레이션, 마스터 관리자의 2단계 인증, Enterprise 라이선스, 메시징과 사용자 지정 채널, Slack과 Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [실행할 수 없었던 검사](#실행할-수-없었던-검사): OneUptime이 검사 대상을 읽을 수 없었을 때.
- [자체 가이드가 있는 발견 사항](#자체-가이드가-있는-발견-사항): 마이그레이션과 업그레이드, 백그라운드 작업과 예약 작업, 프로세스와 릴리스, ClickHouse의 거부된 삽입과 보존, 시크릿, 하트비트, 네트워크, Twilio의 콜백, 업데이트.
:::

## 시작하기 전에

Docker Compose용 명령은 서버에서, OneUptime을 설치한 폴더에서 실행합니다. Kubernetes용 명령은 [Kubernetes 및 Helm](/docs/installation/kubernetes)에서처럼 릴리스 이름 `my-oneuptime`을 사용합니다. 그 자리에 자신의 릴리스 이름을 넣고, OneUptime이 kubectl의 현재 네임스페이스에서 실행되지 않으면 각 명령에 `-n <namespace>`를 추가하세요. 이 명령들은 OneUptime과 함께 제공되는 PostgreSQL, ClickHouse, Valkey에 연결합니다. 직접 운영하는 것을 쓴다면 같은 쿼리를 자신의 클라이언트로 실행하세요.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs --services=app
```
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh`도 같은 내용을 출력하며, 파드, 볼륨, 인그레스도 검사합니다. [문제 해결](/docs/installation/kubernetes#문제-해결)을 참고하세요.
:::

## 응답하지 않는 데이터 저장소

### PostgreSQL이 응답하지 않음

PostgreSQL에는 프로젝트, 모니터, 인시던트, 상태 페이지, 사용자가 저장됩니다. PostgreSQL이 응답하지 않는 동안 OneUptime은 아무것도 읽거나 저장할 수 없습니다. 흔한 원인은 가능성이 높은 순서로, 컨테이너나 파드가 멈췄거나 계속 다시 시작되는 경우, 디스크가 가득 찬 경우, OneUptime이 연결할 때 쓰는 비밀번호가 PostgreSQL의 비밀번호와 다른 경우, 메모리가 부족한 경우, 모든 연결이 사용 중인 경우입니다.

발견 사항에 PostgreSQL의 디스크가 가득 찼다고 나오면 [PostgreSQL 디스크](#postgresql-디스크)를 참고하세요. PostgreSQL은 응답하는데 OneUptime의 풀이 가득 찼다고 나오면 PostgreSQL은 실행 중입니다. [PostgreSQL 연결 풀](#postgresql-연결-풀)을 참고하세요.

:::tabs
@tab Docker Compose
실행 중인지 확인하고, 멈춘 이유를 읽으세요:

```bash
npm run ps
npm run logs --services=postgres
df -h
```

디스크가 가득 찼다면 서버의 공간을 확보한 다음 `npm start`를 실행하세요. 로그에 `password authentication failed`가 있다면 `config.env`의 `DATABASE_PASSWORD`를 PostgreSQL을 만들 때 쓴 비밀번호로 되돌린 다음 `npm start`를 실행하세요. 그 밖의 경우에는 `npm start`를 실행해 다시 시작하세요.
@tab Kubernetes
실행 중인지 확인하고, 멈춘 이유를 읽으세요:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`kubectl describe`에 `OOMKilled`가 있다면 Helm 값에서 `postgresql.primary.resources.limits.memory`를 높이세요. 디스크가 가득 찼다면 `postgresql.primary.persistence.size`를 늘리세요. 그런 다음 `helm upgrade`를 실행하세요. 직접 운영하는 PostgreSQL(`externalPostgres`)이라면 실행 중인지, 이 클러스터에서 연결할 수 있는지 확인하세요.
:::

### ClickHouse가 응답하지 않음

ClickHouse에는 로그, 메트릭, 트레이스, 모니터 결과가 저장됩니다. ClickHouse가 응답하지 않는 동안에는 이 중 어느 것도 저장되지 않습니다. 흔한 원인은 컨테이너나 파드가 멈춘 경우, 디스크가 가득 찬 경우, 메모리가 부족한 경우입니다.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

디스크가 가득 찼다면 서버의 공간을 확보하고 OneUptime 상태의 **ClickHouse** 페이지에서 자동 정리를 켠 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`kubectl describe`에 `OOMKilled`가 있다면 `clickhouse.resources.limits.memory`를 높이세요. 디스크가 가득 찼다면 `clickhouse.persistence.size`를 늘리세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### Valkey가 응답하지 않음

Valkey에는 백그라운드 작업 큐와 실시간 업데이트가 있습니다. Valkey가 응답하지 않는 동안에는 백그라운드 작업과 실시간 업데이트가 멈춥니다. 큐가 별도의 Valkey에서 실행되면(`VALKEY_QUEUE_HOST`, 또는 Helm 값의 `valkey.queue.enabled`) 발견 사항에 **큐 Valkey**라고 나오며, 텔레메트리 수집과 프로브 업데이트도 멈춥니다. 흔한 원인은 컨테이너나 파드가 멈춘 경우, 메모리가 부족한 경우, OneUptime이 연결할 때 쓰는 비밀번호가 Valkey의 비밀번호와 다른 경우입니다.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Valkey가 작동하면 마지막 명령이 `PONG`으로 응답합니다. `npm start`를 실행해 다시 시작하세요. 직접 운영하는 Valkey라면 `config.env`의 `VALKEY_HOST`와 `VALKEY_QUEUE_HOST`가 그 Valkey를 가리키는지, 서버에서 연결할 수 있는지 확인하세요.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`my-oneuptime-valkey-queue-0` 파드는 `valkey.queue.enabled`일 때만 있습니다. `kubectl describe pod`에 `OOMKilled`가 있다면 `valkey.master.resources.limits.memory`(큐 Valkey는 `valkey.queue.master.resources.limits.memory`)를 높인 다음 `helm upgrade`를 실행하세요.
:::

## PostgreSQL 상태

### PostgreSQL 연결

PostgreSQL이 `max_connections`에 가까워졌습니다. 모든 연결이 사용 중이 되면 새 연결을 거부하고, 요청과 백그라운드 작업이 실패합니다.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
누가 연결을 잡고 있는지 확인하세요:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

PgBouncer를 실행하세요. `config.env`에 `DATABASE_HOST=pgbouncer`와 `DATABASE_PORT=6432`를 설정하고 `docker-compose.scale.yml`의 `pgbouncer` 프로필을 시작하세요. 또는 `config.env`의 `POSTGRES_MAX_CONNECTIONS`를 높이세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
누가 연결을 잡고 있는지 확인하세요:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Helm 값에 `pgbouncer.enabled: true`를 설정하세요. 또는 PostgreSQL의 `max_connections`를 높이고, 각 파드가 여는 연결 수인 `deployment.databaseMaxOpenConnections`를 낮추세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### PostgreSQL 연결 풀

각 OneUptime 프로세스는 PostgreSQL에 정해진 수까지만 연결을 엽니다. 이것이 풀이며, 기본값은 50입니다. 검사가 시작될 때와 끝날 때 모두 풀이 가득 차 있었고, 쿼리가 연결을 기다렸습니다. 너무 오래 기다린 쿼리는 실패합니다. 흔한 원인은 연결을 잡고 있는 느리거나 막힌 쿼리입니다. **PostgreSQL 잠금 대기**와 **PostgreSQL 장기 트랜잭션**이 길을 막는 세션을 알려 주므로 그것부터 고치세요. 프로세스의 쿼리가 실패할 때까지 기다리면 그 프로세스의 **PostgreSQL** 발견 사항에 PostgreSQL은 응답하지만 풀이 가득 찼다고 나오며, 이 해결 방법은 그 경우에도 적용됩니다.

:::tabs
@tab Docker Compose
어떤 컨테이너가 어떤 상태로 연결을 잡고 있는지, 그리고 가장 오래 실행된 쿼리를 확인하세요:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

OneUptime에 연결이 더 필요하면 `config.env`의 `DATABASE_MAX_OPEN_CONNECTIONS`를 기본값인 50보다 높게 설정하되, 모든 컨테이너의 풀을 합쳐 PostgreSQL의 `max_connections`(`POSTGRES_MAX_CONNECTIONS`)를 넘지 않게 하세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
어떤 파드가 어떤 상태로 연결을 잡고 있는지, 그리고 가장 오래 실행된 쿼리를 확인하세요:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

OneUptime에 연결이 더 필요하면 Helm 값의 `deployment.databaseMaxOpenConnections`나 구성 요소별 `databaseMaxOpenConnections`를 높이되, 모든 파드의 풀을 합쳐 PostgreSQL의 `max_connections`를 넘지 않게 하세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### PostgreSQL 잠금 대기

쿼리가 다른 쿼리가 잡고 있는 잠금을 기다리고 있습니다. 같은 행이 필요한 요청과 백그라운드 작업도 함께 기다립니다. 흔한 원인은 오래 실행되는 트랜잭션 하나, 또는 멈춘 프로세스가 실행 중인 채로 남긴 쿼리입니다.

모든 에디션에서 OneUptime 상태의 **PostgreSQL** 페이지가 **잠금 대기** 아래에 이를 나열합니다. 기다리는 각 쿼리, 그 잠금을 잡고 있는 쿼리, 그 쿼리를 끝내는 문입니다. 아래처럼 `psql`로 실행하세요. 첫 번째 문은 쿼리를 취소하고, 두 번째 문은 연결을 끊어 열린 채 남은 트랜잭션도 끝냅니다.

:::tabs
@tab Docker Compose
기다리는 각 쿼리, 그 쿼리를 막는 쿼리, 기다린 시간을 나열하세요:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

막고 있는 쿼리를 `blocking_pid`로 끝내세요. 부드러운 방법부터 쓰세요:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
기다리는 각 쿼리, 그 쿼리를 막는 쿼리, 기다린 시간을 나열하세요:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

막고 있는 쿼리를 `blocking_pid`로 끝내세요. 부드러운 방법부터 쓰세요:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 장기 트랜잭션

트랜잭션이 1시간 넘게 열려 있어서, 그 트랜잭션이 아직 볼 수 있는 행을 vacuum이 제거하지 못합니다. 테이블과 인덱스가 커지고 쿼리가 느려집니다. OneUptime 자체의 세션은 트랜잭션을 그렇게 오래 열어 둘 수 없습니다. 하지만 데이터베이스의 다른 클라이언트는 그럴 수 있습니다. `BEGIN` 후 열어 둔 `psql`, 오래 걸리는 `pg_dump`, 리포팅 도구, 아무도 커밋하지 않은 준비된 트랜잭션, 스탠바이나 소비자가 뒤처진 복제 슬롯 등입니다. 발견 사항은 그중 어느 것인지 알려 줍니다. 세션이면 프로세스 ID와 함께, 준비된 트랜잭션이면 gid와 함께, 아니면 복제 슬롯을 알려 줍니다. 6시간이 지나거나 vacuum을 트랜잭션 ID 1억 개 넘게 붙잡게 되면 고쳐야 할 것이 됩니다. 백업이나 복원은 멈춘 것이 아니라면 끝나게 두고, OneUptime 마이그레이션을 실행하는 세션은 절대 끝내지 마세요. 중간에 끝난 마이그레이션은 다음 시작 때 처음부터 다시 실행됩니다.

:::tabs
@tab Docker Compose
가장 오래 열려 있는 트랜잭션과 준비된 트랜잭션을 나열하세요:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 세션을 프로세스 ID로 끝내세요. 그러면 그 트랜잭션이 롤백됩니다. 준비된 트랜잭션은 그것을 준비한 애플리케이션이 하듯이 gid로 커밋하거나 롤백하세요:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

스탠바이나 소비자가 사라진 복제 슬롯은 [PostgreSQL 복제 슬롯](#postgresql-복제-슬롯)에 나온 대로 삭제하세요.
@tab Kubernetes
가장 오래 열려 있는 트랜잭션과 준비된 트랜잭션을 나열하세요:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 세션을 프로세스 ID로 끝내세요. 그러면 그 트랜잭션이 롤백됩니다. 준비된 트랜잭션은 그것을 준비한 애플리케이션이 하듯이 gid로 커밋하거나 롤백하세요:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

스탠바이나 소비자가 사라진 복제 슬롯은 [PostgreSQL 복제 슬롯](#postgresql-복제-슬롯)에 나온 대로 삭제하세요.
:::

### PostgreSQL 테이블 팽창

한 테이블에 죽은 행이 100만 개 넘게 있고, 이는 살아 있는 행의 5분의 1이 넘으며, vacuum이 하루 동안 이 테이블을 정리하지 않았습니다. 죽은 행은 업데이트와 삭제가 남기는 행으로, vacuum이 제거할 때까지 남아 있습니다. 그동안 테이블과 인덱스가 커지고, 그 테이블을 읽는 쿼리가 느려집니다. 무언가가 vacuum을 붙잡고 있으면 발견 사항이 그것을 알려 줍니다. 아직 붙잡혀 있는 행은 vacuum이 제거할 수 없으므로, [PostgreSQL 장기 트랜잭션](#postgresql-장기-트랜잭션)에 나온 대로 그것부터 끝내세요.

:::tabs
@tab Docker Compose
죽은 행이 가장 많은 테이블, 각 테이블이 마지막으로 vacuum된 시점, autovacuum이 켜져 있는지를 확인하세요:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 테이블을 vacuum하세요:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

다시 발생하면 PostgreSQL과 그 테이블에 autovacuum이 켜져 있는지 확인하세요.
@tab Kubernetes
죽은 행이 가장 많은 테이블, 각 테이블이 마지막으로 vacuum된 시점, autovacuum이 켜져 있는지를 확인하세요:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 테이블을 vacuum하세요:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

다시 발생하면 PostgreSQL과 그 테이블에 autovacuum이 켜져 있는지 확인하세요.
:::

### PostgreSQL 트랜잭션 ID 수명

PostgreSQL은 트랜잭션에 번호를 매기며, 번호가 바닥나기 전에 오래된 행을 동결해야 합니다. autovacuum이 따라가지 못하면 가장 오래된 트랜잭션 ID가 한계에 가까워지고, 한계에 이르면 PostgreSQL은 데이터를 보호하기 위해 쓰기를 받지 않습니다. 흔한 원인은 autovacuum이 꺼져 있거나 너무 느린 경우, 또는 오랫동안 열려 있는 트랜잭션이 행의 동결을 막는 경우입니다.

:::tabs
@tab Docker Compose
각 데이터베이스의 수명, 가장 오래된 테이블, 열린 채로 있는 트랜잭션을 확인하세요:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

몇 시간째 열려 있는 트랜잭션은 `pg_terminate_backend(<pid>)`로 끝내고, 가장 오래된 테이블을 동결하세요:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
각 데이터베이스의 수명, 가장 오래된 테이블, 열린 채로 있는 트랜잭션을 확인하세요:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

몇 시간째 열려 있는 트랜잭션은 `pg_terminate_backend(<pid>)`로 끝내고, 가장 오래된 테이블을 동결하세요:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 디스크

PostgreSQL의 볼륨이 차오르고 있거나, 디스크가 가득 차서 PostgreSQL이 쓰기를 거부했습니다. 모든 인시던트, 경고, 모니터 상태 변경, 온콜 이벤트는 PostgreSQL에 저장됩니다. 디스크가 가득 차면 PostgreSQL은 모든 쓰기를 거부하고, WAL을 쓸 수 없게 되면 멈추며, OneUptime도 함께 멈춥니다. OneUptime은 모든 데이터베이스와 WAL의 크기를 볼륨 크기와 비교하며, 80% 사용부터는 살펴볼 만한 것, 90%부터는 고쳐야 할 것으로 알려 줍니다. **상태 > 용량**은 마스터 관리자에게 이메일도 보냅니다. 거부된 쓰기는 어떤 설치에서든 마지막 거부 후 10분 동안 보고됩니다. 아무것도 사용하지 않는 복제 슬롯이 볼륨에 WAL을 붙잡고 있으면 발견 사항이 그 슬롯을 알려 줍니다. [PostgreSQL 복제 슬롯](#postgresql-복제-슬롯)을 참고하세요.

:::tabs
@tab Docker Compose
함께 제공되는 PostgreSQL은 데이터를 서버 자체 디스크의 `postgres` 볼륨에 보관하며, 이 디스크는 **ClickHouse 디스크** 발견 사항이 이미 감시하고 있습니다. 디스크가 얼마나 찼는지, 무엇이 공간을 차지하는지 확인하세요:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

서버 디스크의 공간을 확보하거나 디스크를 늘리세요. PostgreSQL에 전용 디스크가 있다면 `config.env`의 `POSTGRES_VOLUME_SIZE_BYTES`를 그 크기(`500G`, `500Gi` 또는 바이트 수)로 설정하고 `npm start`를 실행하세요. 그러면 OneUptime이 디스크가 얼마나 찼는지 알려 줄 수 있습니다. 디스크를 늘리면 다시 설정하세요.
@tab Kubernetes
차트는 OneUptime에 PostgreSQL 볼륨의 크기를 알려 줍니다. `postgresql.primary.persistence.size`(기본값 25Gi)이며, CloudNativePG를 쓰면 `postgresOperator.cnpg.persistence.size`입니다. 직접 운영하는 PostgreSQL이라면 `externalPostgres.volumeSize`를 그 디스크의 크기로 설정하세요. 볼륨이 얼마나 찼는지, StorageClass가 볼륨을 늘릴 수 있는지 확인하세요:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Helm 값에서 크기를 늘리고 `helm upgrade`를 실행하세요. StorageClass가 볼륨 확장을 허용하면 볼륨이 그 자리에서 커집니다. 직접 운영하는 PostgreSQL은 실행되는 곳에서 디스크를 늘린 다음 `externalPostgres.volumeSize`를 새 크기로 설정하세요.
:::

### PostgreSQL 복제 슬롯

복제 슬롯은 스탠바이나 소비자가 아직 받지 않은 모든 WAL 세그먼트를 보관합니다. 제거된 스탠바이나 멈춘 백업 또는 변경 데이터 캡처 도구처럼 더 이상 아무것도 슬롯을 사용하지 않으면, 슬롯은 세그먼트를 영원히 보관하고 PostgreSQL의 디스크가 차오릅니다. 발견 사항은 아무것도 사용하지 않으면서 1 GB가 넘는 WAL을 보관하는 슬롯을 알려 주며, 10 GB나 볼륨의 5분의 1을 넘으면 고쳐야 할 것으로 알려 줍니다. 더 이상 아무것도 슬롯을 필요로 하지 않을 때만 삭제하세요. 스탠바이나 도구가 아직 슬롯을 필요로 한다면 그것을 다시 가동해 따라잡게 하세요.

:::tabs
@tab Docker Compose
슬롯, 각 슬롯을 무언가가 사용하는지, 각 슬롯이 보관하는 WAL을 나열하세요:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 슬롯을 삭제하세요:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
슬롯, 각 슬롯을 무언가가 사용하는지, 각 슬롯이 보관하는 WAL을 나열하세요:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

발견 사항이 알려 준 슬롯을 삭제하세요:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

직접 운영하는 PostgreSQL이라면 같은 문을 자신의 클라이언트로 실행하세요.
:::

### PostgreSQL 읽기 레플리카

OneUptime은 읽기 전용 쿼리를 읽기 레플리카로 보내는데, 레플리카가 응답하지 않아 쿼리가 대신 프라이머리로 갑니다. 잃는 것은 없지만 프라이머리가 모든 작업을 맡습니다.

:::tabs
@tab Docker Compose
`config.env`의 `DATABASE_READ_REPLICA_HOST`와 `DATABASE_READ_REPLICA_PORT`가 레플리카를 가리킵니다. 그 값이 무엇인지, app이 레플리카에 연결하지 못한 이유가 무엇인지 확인하세요:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

레플리카를 시작하거나 주소를 고친 다음 `npm start`를 실행하세요. 레플리카를 그만 쓰려면 `DATABASE_READ_REPLICA_HOST`를 비우고 `npm start`를 실행하세요.
@tab Kubernetes
CloudNativePG에서는 `postgresOperator.cnpg.instances`가 1보다 크면 차트가 OneUptime을 읽기 전용 Service로 향하게 합니다. 직접 운영하는 PostgreSQL에서는 `externalPostgres.readReplica.host`와 `externalPostgres.readReplica.port`가 레플리카를 가리킵니다. 레플리카가 실행 중인지 확인하세요:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

레플리카를 시작하거나 주소를 고친 다음 `helm upgrade`를 실행하세요. 레플리카를 그만 쓰려면 `postgresOperator.cnpg.readReplica.enabled: false`를 설정하거나 `externalPostgres.readReplica.host`를 비우세요.
:::

### PostgreSQL 세션 설정

OneUptime은 연결할 때 PostgreSQL에 `lock_timeout`과 `jit=off`를 요청합니다. PostgreSQL 앞에 있는 연결 풀러(직접 운영하는 PgBouncer 등)가 이를 버렸기 때문에, 쿼리가 잠금을 끝없이 기다릴 수 있습니다.

:::tabs
@tab Docker Compose
자신의 클라이언트로 풀러를 거쳐 연결하고 `SHOW lock_timeout; SHOW jit;` 문을 실행해 세션이 받는 값을 확인하세요. 풀러가 무엇을 버리든 모든 세션이 이 설정을 갖도록 데이터베이스에 설정하세요:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

또는 PgBouncer 구성의 `ignore_startup_parameters`에 `options`를 추가하세요.
@tab Kubernetes
차트 자체의 PgBouncer는 이미 이 설정을 전달하며(`pgbouncer.ignoreStartupParameters`), 차트의 PostgreSQL에는 `lock_timeout`이 설정되어 있습니다. 직접 운영하는 풀러나 PostgreSQL이라면 데이터베이스에 설정하세요:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

외부 PostgreSQL이라면 같은 문을 자신의 클라이언트로 실행하세요.
:::

### PostgreSQL TLS 인증서

OneUptime이 PostgreSQL의 인증서를 확인하지 않고 TLS로 PostgreSQL에 연결합니다. 연결은 암호화되지만, 둘 사이에 끼어들 수 있는 사람은 누구나 데이터베이스로 가장해 OneUptime이 보내는 내용을 읽을 수 있습니다. 인증서를 확인하게 하면 OneUptime은 지정한 CA가(지정하지 않았다면 공개 CA가) 연결 대상 호스트에 대해 서명한 인증서일 때만 연결합니다.

:::tabs
@tab Docker Compose
`config.env`가 무엇을 요청하는지 확인하세요:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

`DATABASE_SSL_REJECT_UNAUTHORIZED=true`를 설정하고, 공개 CA가 서명한 것이 아니라면 PostgreSQL의 인증서에 서명한 CA를 `DATABASE_SSL_CA`에 넣은 다음 `npm start`를 실행하세요. 인증서가 검증을 통과하지 못하면 OneUptime은 연결하지 않으며, app의 로그에 그 이유가 나옵니다:

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
app이 Helm 값에서 무엇을 받는지 확인하세요:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

`externalPostgres.ssl.verify: true`를 설정하고, 공개 CA가 서명한 것이 아니라면 PostgreSQL의 인증서에 서명한 CA를 `externalPostgres.ssl.ca`에 넣은 다음 `helm upgrade`를 실행하세요. 인증서가 검증을 통과하지 못하면 OneUptime은 연결하지 않으며, app과 migrate Job이 그 이유를 로그에 남깁니다:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Valkey 상태

### Valkey 제거 정책

`maxmemory-policy`가 `noeviction`이 아니면 Valkey는 공간을 만들기 위해 키를 버립니다. 백그라운드 작업 큐와 그 잠금은 Valkey에 있으므로, Valkey가 작업이나 잠금을 아무 말 없이 버릴 수 있습니다.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime 자체의 Valkey는 `noeviction`으로 시작합니다. 직접 운영하는 Valkey라면 그 구성에 `maxmemory-policy noeviction`을 설정하세요.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

차트의 Valkey는 `noeviction`으로 시작합니다. `valkey.commonConfiguration`을 설정한다면 이 값을 유지하세요. 직접 운영하거나 관리형 Valkey를 쓴다면 그곳에 `maxmemory-policy noeviction`을 설정하세요.
:::

### Valkey 메모리

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

`config.env`의 `VALKEY_MAX_MEMORY`(비어 있으면 `2gb`)를 높인 다음 `npm start`를 실행하세요. 큐가 계속 커지면 워커가 뒤처진 것입니다. [어떤 서버도 큐를 처리하지 않을 때](/docs/self-hosted/architecture#어떤-서버도-큐를-처리하지-않을-때)를 참고하세요.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

`valkey.master.resources.limits.memory`를 높이거나(Valkey의 `maxmemory`는 그 일부입니다) `valkey.maxmemory`를 설정하세요. 큐를 캐시와 분리하려면 `valkey.queue.enabled: true`를 설정하세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### Valkey 키 제거

Valkey가 공간을 만들기 위해 키를 버렸고, 그와 함께 백그라운드 작업, 속도 제한 카운터 또는 잠금도 버려졌습니다. 제거 정책이 `noeviction`이 아니고 메모리가 가득 찼을 때 발생합니다. [Valkey 제거 정책](#valkey-제거-정책)과 [Valkey 메모리](#valkey-메모리)에 나온 대로 둘 다 고치세요.

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey 거부된 연결

Valkey가 `maxclients`에 도달해 연결을 거부했습니다. app, worker, 프로브의 연결이 모두 하나씩 계산됩니다.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

`app`과 `worker` 컨테이너 수를 줄이거나, 직접 운영하는 Valkey의 구성에서 `maxclients`를 높이세요.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

app, worker, 텔레메트리 기록기가 확장되는 최대 레플리카 수를 낮추거나, `valkey.commonConfiguration`으로 `maxclients`를 높인 다음 `helm upgrade`를 실행하세요.
:::

### Valkey 영속성

Valkey가 디스크에 쓰지 못했습니다. 쓸 수 있게 될 때까지 모든 쓰기를 `MISCONF` 오류로 거부할 수 있습니다. 흔한 원인은 가득 찬 디스크, 쓸 수 없는 볼륨, 또는 fork를 허용하지 않는 호스트입니다.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

서버의 공간을 확보하세요. 로그에 fork가 실패했다고 나오면 호스트에서 `sysctl`로 `vm.overcommit_memory = 1`을 설정하세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

볼륨이 가득 찼다면 `valkey.master.persistence.size`를 늘린 다음 `helm upgrade`를 실행하세요.
:::

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse 상태

### ClickHouse 삽입 배압

ClickHouse가 삽입을 거부하고 있어서 OneUptime이 텔레메트리를 붙잡아 두고 워커가 기다립니다. 흔한 원인은 디스크가 거의 가득 찬 경우, 병합이 뒤처진 경우([ClickHouse 활성 파트](#clickhouse-활성-파트)), 너무 많은 삽입이 동시에 실행되는 경우입니다.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

디스크 공간을 확보한 다음, 동시에 실행되는 삽입이 줄어들도록 `config.env`의 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`를 낮추고 `npm start`를 실행하세요.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

디스크가 거의 가득 찼다면 `clickhouse.persistence.size`를 늘리고, 동시에 실행되는 삽입이 줄어들도록 `app.telemetryFanInMaxConcurrentInserts`(`worker.enabled`이면 `worker.telemetryFanInMaxConcurrentInserts`도)를 낮추세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

OneUptime 상태의 **ClickHouse** 페이지에서 **ClickHouse 용량**은 디스크와 각 테이블이 차지하는 양을 보여 주고, **뮤테이션 및 병합**은 실행 중인 병합과 삽입 및 병합의 한도를 정하는 설정을 보여 줍니다.

### ClickHouse 뮤테이션

ClickHouse가 뮤테이션을 실행하지 못했습니다. 뮤테이션은 보존과 정리에 쓰이는 `ALTER TABLE ... DELETE` 및 `UPDATE` 문입니다. 실패한 뮤테이션은 다시 시도되며, 같은 테이블에서 그 뒤의 뮤테이션을 막습니다.

모든 에디션에서 OneUptime 상태의 **ClickHouse** 페이지가 **뮤테이션 및 병합** 아래에 이를 나열합니다. ClickHouse가 끝내지 못한 각 뮤테이션, 각각이 실패한 이유, 그 뮤테이션을 중지하는 문입니다. 실패의 원인(흔히 가득 찬 디스크)을 고치세요. 성공할 수 없는 뮤테이션을 중지하려면 아래처럼 그 문을 `clickhouse-client`로 실행하세요.

:::tabs
@tab Docker Compose
실패한 뮤테이션을 각각 실패한 이유와 함께 나열하세요:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason`이 알려 주는 원인(흔히 가득 찬 디스크)을 고치세요. 성공할 수 없는 뮤테이션을 멈추려면 페이지에 표시된 문을 따옴표 사이에 넣으세요:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
실패한 뮤테이션을 각각 실패한 이유와 함께 나열하세요:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason`이 알려 주는 원인(흔히 가득 찬 디스크)을 고치세요. 성공할 수 없는 뮤테이션을 멈추려면 페이지에 표시된 문을 따옴표 사이에 넣으세요:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse 활성 파트

삽입할 때마다 파트가 하나 기록되며, ClickHouse는 백그라운드에서 파트를 병합합니다. 한 파티션에 활성 파트가 너무 많다는 것은 병합이 뒤처졌다는 뜻이며, 300개에 이르면 ClickHouse가 그 파티션에 대한 삽입을 거부합니다. 흔한 원인은 작은 삽입이 많은 경우, 또는 ClickHouse의 병합에 CPU나 디스크 속도가 부족한 경우입니다.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime은 이미 텔레메트리 삽입을 배치로 묶습니다. 배치를 더 크게, 더 적게 만드세요. `config.env`에서 `TELEMETRY_FANIN_MAX_WAIT_MS`를 높이고 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`를 낮춘 다음 `npm start`를 실행하세요. 그래도 병합이 뒤처지면 서버에 CPU를 더 주세요.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime은 이미 텔레메트리 삽입을 배치로 묶습니다. 배치를 더 크게, 더 적게 만드세요. `app.telemetryFanInMaxWaitMs`를 높이고 `app.telemetryFanInMaxConcurrentInserts`를 낮추세요(`worker.enabled`이면 `worker` 아래의 같은 값도). `clickhouse.resources`로 ClickHouse에 CPU를 더 주세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### ClickHouse 디스크

ClickHouse의 디스크가 차오르고 있습니다. 디스크가 가득 차면 ClickHouse는 텔레메트리 저장을 멈춥니다.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

서버 디스크에 공간을 더 주거나 OneUptime이 덜 보관하게 하세요. OneUptime 상태의 **ClickHouse** 페이지에 있는 **ClickHouse 용량 정책** 아래에서 자동 정리를 켜고, 가장 많이 보내는 프로젝트의 보존 기간을 줄이세요.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

`clickhouse.persistence.size`를 늘리고 `helm upgrade`를 실행하세요. 스토리지 클래스가 허용하면 차트가 볼륨을 그 자리에서 늘립니다. 또는 OneUptime 상태의 **ClickHouse** 페이지에 있는 **ClickHouse 용량 정책** 아래에서 자동 정리를 켜세요.
:::

곧 가득 찰 것으로 예측된 디스크도 해결 방법은 같습니다. OneUptime이 어떻게 예측하는지는 [언제 가득 차는지](/docs/self-hosted/clickhouse-disk#언제-가득-차는지)에 나와 있습니다.

### ClickHouse 스키마

업그레이드할 때마다 ClickHouse의 테이블이 릴리스의 모델과 동기화됩니다. 동기화는 추가만 합니다. 타입이 모델과 다른 열은 그대로 남고, 만들 수 없는 구체화된 뷰는 빠지므로 그 뷰가 채우는 텔레메트리는 더 이상 채워지지 않습니다. OneUptime 상태의 **마이그레이션** 페이지에 최근 동기화가 하지 못한 것이 나열됩니다. 릴리스의 데이터 마이그레이션이 아직 이를 바꿀 수 있습니다. 남은 데이터 마이그레이션이 없다면 그 페이지에 나열된 내용과 함께 OneUptime의 GitHub에 이슈를 여세요. 열을 바꾸거나 뷰를 다시 만드는 것은 데이터 마이그레이션이 할 일입니다.

:::tabs
@tab Docker Compose
OneUptime은 시작할 때 스키마를 동기화합니다. 동기화가 로그에 남긴 내용과 ClickHouse에 있는 열의 타입을 읽으세요:

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
차트의 migrate Job이 `helm upgrade`마다 한 번씩 스키마를 동기화합니다. 동기화가 로그에 남긴 내용과 ClickHouse에 있는 열의 타입을 읽으세요:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`migrate.enabled: false`이면 app 파드가 시작할 때 스키마를 동기화합니다. 대신 `kubectl logs deploy/my-oneuptime-app --tail=2000`의 출력을 읽으세요.
:::

### 저장되지 않은 감사 로그 항목

워커는 각 감사 로그 항목을 ClickHouse에 저장하며, ClickHouse가 거부하면 약 하루 동안 다시 시도합니다. 발견 사항은 아직 저장되지 않은 항목이 적어도 몇 개인지 알려 줍니다. 감사 로그의 큐는 마스터 관리자가 다시 시도하거나 버릴 때까지 그 항목을 담은 작업을 최근 10,000개까지 보관하며, 항목은 다른 어디에도 저장되지 않습니다. 먼저 ClickHouse가 삽입을 거부하는 이유(예: 공간이 없는 디스크)를 찾으세요. [ClickHouse가 텔레메트리를 거부할 때](/docs/self-hosted/clickhouse-disk#clickhouse가-텔레메트리를-거부할-때)를 참고하세요. ClickHouse가 항목을 받아들이면 Admin Dashboard의 **OneUptime 상태** 첫 페이지에서 이 발견 사항 아래의 **다시 시도**를 선택하세요. **버리기**는 항목을 영구히 삭제합니다. [감사 로그 항목을 저장하지 못했을 때](/docs/self-hosted/architecture#감사-로그-항목을-저장하지-못했을-때)를 참고하세요.

:::tabs
@tab Docker Compose
`npm run doctor`는 항목이 저장되거나 버려질 때까지 저장되지 않은 항목 수를 알려 줍니다:

```bash
npm run doctor
```
@tab Kubernetes
`helm test`는 항목이 저장되거나 버려질 때까지 저장되지 않은 항목 수를 알려 줍니다:

```bash
helm test my-oneuptime --logs
```
:::

## 텔레메트리와 시계

### 텔레메트리 거부

OneUptime은 따라잡을 수 없는 텔레메트리를 거부하고, 보낸 쪽에 나중에 다시 시도하라고 알립니다. 큐 Valkey가 메모리의 `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`보다 많이 쓰는 동안에는 모든 프로젝트의 텔레메트리를 거부하고, 한 프로젝트의 한 종류 텔레메트리가 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT`개 넘는 배치로 대기하는 동안에는 그 텔레메트리를 거부합니다. 어느 경우든 모니터는 계속 검사합니다.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

모든 프로젝트가 거부되면 `config.env`의 `VALKEY_MAX_MEMORY`로 Valkey에 메모리를 더 준 다음, 큐에 왜 그렇게 많이 쌓였는지 찾으세요. 워커가 뒤처졌거나 ClickHouse가 워커가 저장하려는 것을 거부하고 있을 것입니다. 한 프로젝트만 거부되면 그 프로젝트의 **수집 예산** 페이지에서 예산을 설정하거나 `config.env`의 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` 값을 높이세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

모든 프로젝트가 거부되면 `valkey.master.resources.limits.memory`(별도의 큐 Valkey라면 `valkey.queue.master.resources.limits.memory`)를 높인 다음, 큐에 왜 그렇게 많이 쌓였는지 찾으세요. 워커가 뒤처졌거나 ClickHouse가 워커가 저장하려는 것을 거부하고 있을 것입니다. 한 프로젝트만 거부되면 그 프로젝트의 **수집 예산** 페이지에서 예산을 설정하거나 `telemetry.projectQueueLimit` 값을 높이세요. 그런 다음 `helm upgrade`를 실행하세요.
:::

### 시계 불일치

OneUptime app의 시계와 데이터 저장소의 시계가 다릅니다. OneUptime은 양쪽이 기록한 시간을 비교하므로, 모니터와 프로브가 늦거나 오프라인인 것처럼 보이고 차트에서 데이터가 빠질 수 있습니다. 시계가 어긋난 곳마다 chrony나 systemd-timesyncd로 시간 동기화를 켜세요.

:::tabs
@tab Docker Compose
컨테이너는 호스트의 시계를 사용합니다. 서버에서, 그리고 데이터 저장소가 다른 곳에서 실행된다면 그 호스트에서도 시계를 확인하세요:

```bash
timedatectl status
```

`System clock synchronized: no`가 나오면 `sudo timedatectl set-ntp true` 등으로 시간 동기화를 켜세요.
@tab Kubernetes
파드는 노드의 시계를 사용합니다. app과 각 데이터 저장소의 시계를 내 시계와 비교하세요:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

시계가 어긋난 모든 노드에서, 그리고 데이터 저장소가 클러스터 밖에서 실행된다면 그 호스트에서도 시간 동기화를 켜세요.
:::

## 프로브

### 프로브 배치 설정

프로브가 한 번에 몇 개의 모니터만 가져오는 모니터링 워커를 많이 실행하고 있어서, 필요보다 훨씬 자주 PostgreSQL에 작업을 요청합니다. 각각 더 많은 모니터를 가져오는 더 적은 수의 워커가 같은 수의 모니터를 더 적은 쿼리로 검사합니다.

:::tabs
@tab Docker Compose
OneUptime이 실행하는 두 프로브는 `config.env`에서 설정합니다. `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` 값을 높이고(예: `50`) `GLOBAL_PROBE_1_MONITORING_WORKERS`를 낮추세요. `GLOBAL_PROBE_2_`도 마찬가지입니다. 그런 다음 `npm start`를 실행하세요. 직접 실행하는 프로브는 `PROBE_MONITOR_FETCH_LIMIT`, `PROBE_MONITORING_WORKERS`를 사용합니다.
@tab Kubernetes
Helm 값에서 `probes.<name>.monitorFetchLimit` 값을 높이고(예: `50`) `probes.<name>.monitoringWorkers`를 낮춘 다음 `helm upgrade`를 실행하세요. 직접 실행하는 프로브는 `PROBE_MONITOR_FETCH_LIMIT`, `PROBE_MONITORING_WORKERS`를 사용합니다.
:::

### 프로브 ICMP 핑

프로브가 네이티브 ICMP 핑을 보낼 수 없어서 핑 모니터가 대체 방식으로 전환되거나 실패합니다. 프로브에는 `NET_RAW` 기능이나, 프로브의 사용자를 포함하는 `net.ipv4.ping_group_range`가 필요합니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

OneUptime의 프로브 `probe-1`과 `probe-2`에는 `NET_RAW`가 부여됩니다. 직접 실행하는 프로브라면 `docker run`에 `--cap-add NET_RAW`를 추가하거나, Compose 서비스에 `cap_add: [NET_RAW]`를 추가하세요.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

차트는 프로브에 `NET_RAW`를 부여합니다. 이를 제거하는 Pod Security admission 수준이나 정책이 있으면 핑이 작동하지 않습니다. 프로브의 파드에 이를 허용하거나, 파드 보안 컨텍스트에서 sysctl `net.ipv4.ping_group_range`를 `0 2147483647`로 설정하세요.
:::

### 프로브 신세틱 브라우저

프로브가 합성 브라우저 검사를 안정적으로 실행할 수 없습니다. Chromium이 없거나 `/dev/shm`이 너무 작습니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

OneUptime의 프로브 이미지에는 Chromium이 들어 있습니다. 프로브에 최소 512 MiB의 공유 메모리를 주세요. `config.env`의 `GLOBAL_PROBE_1_SHM_SIZE`(또는 `GLOBAL_PROBE_2_SHM_SIZE`)이며, 비어 있으면 `512m`입니다. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

차트는 `probes.<name>.syntheticMonitorSharedMemorySizeLimit` 크기(비어 있으면 `512Mi`)의 메모리 기반 `/dev/shm`을 마운트합니다. 검사에 공유 메모리가 부족하면 이 값을 높인 다음 `helm upgrade`를 실행하세요. Chromium이 들어 있는, OneUptime이 제공하는 프로브 이미지를 사용하세요.
:::

### 프로브 레플리카 상태

프로브의 사본 중 일부에 문제가 있어서 그 모니터가 늦게 검사되거나 아예 검사되지 않습니다. 문제의 종류마다 별도의 발견 사항이 되며, 발견 사항은 호스트 이름으로 사본을 알려 주고 그 종류에 맞는 설정 하나를 알려 줍니다. OneUptime 상태의 **글로벌 프로브** 페이지에 있는 **프로브 레플리카** 아래에 연결된 각 프로브의 사본이 호스트 이름, 버전, 마지막 보고 시점, 무엇이 문제인지와 함께 나열됩니다.

- **버린 결과**: 프로브가 검사 결과를 OneUptime에 넘기지 못했습니다. OneUptime이 다시 시작하는 중이었거나 연결할 수 없었거나, 큐가 가득 차서 바쁘다고 응답했으며, 프로브의 로그에 그중 무엇인지 나옵니다. 프로브의 어떤 설정으로도 버린 결과를 되돌릴 수 없습니다. 원인을 고친 다음 프로브를 다시 시작하세요. 집계는 프로브가 시작된 시점부터 계산됩니다.
- **합성 검사 대기 중**: 프로브가 동시에 실행하는 것보다 많은 합성 검사가 있습니다. 더 많이 실행하게 하고, 그에 필요한 메모리를 주세요. 검사 하나에 최대 1.5 GiB입니다.
- **디바이스 폴링 대기 중**: 프로브가 허용된 최대 수의 네트워크 디바이스를 동시에 폴링하고 있습니다. 더 많이 폴링하게 하고, 그에 맞는 CPU를 주세요.
- **CPU 부족**: 프로브가 멈칫거려서 검사가 시간 초과될 수 있고 그 모니터가 다운된 것처럼 보입니다. CPU를 더 주세요.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

`probe-1`은 `config.env`에서 다음을 설정하고, `probe-2`는 `GLOBAL_PROBE_2_`로 시작하는 같은 설정을 쓴 다음 `npm start`를 실행하세요:

- 합성 검사 대기 중: `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`를 높이세요. 이 값이 설정되면 `npm start`가 프로브에 메모리 제한을 두지 않으므로, 서버에 그만한 메모리가 있어야 합니다.
- 디바이스 폴링 대기 중: `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`를 높이세요.
- CPU 부족: 프로브에는 CPU 설정이 없습니다. 서버에 CPU를 더 주거나 `GLOBAL_PROBE_1_MONITORING_WORKERS`를 낮추세요.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Helm 값에서 다음을 설정한 다음 `helm upgrade`를 실행하세요:

- 합성 검사 대기 중: `probes.<name>.syntheticMonitorMaxConcurrency`를 높이고, 그에 맞게 `probes.<name>.resources.limits.memory`도 검사 하나당 약 1.5 GiB씩 높이세요. 프로브는 메모리 제한에 들어가는 만큼, 최대 4개까지 동시에 실행합니다. 제한 때문에 그보다 적게 실행된다면 제한을 높이세요.
- 디바이스 폴링 대기 중: `probes.<name>.networkDevicePollConcurrency`를 높이세요.
- CPU 부족: `probes.<name>.resources.requests.cpu`를 높이고, CPU 제한이 있다면 그것도 함께 높이세요.
:::

직접 실행하는 프로브는 `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, `PROBE_MONITORING_WORKERS`를 사용합니다.

### 프로브 시계

글로벌 프로브가 체크인할 때 그 시계가 OneUptime의 시계와 30초 넘게, 발견 사항에 나온 만큼 어긋나 있었습니다. 일회용 코드로 로그인하는 모니터를 위해 프로브가 만드는 코드가 실패할 수 있고, 프로브가 검사에 찍는 시간도 그만큼 어긋납니다. 5분을 넘으면 고쳐야 할 발견 사항이 됩니다. 프로브가 실행되는 곳에서 chrony나 systemd-timesyncd로 시간 동기화를 켜세요.

:::tabs
@tab Docker Compose
OneUptime의 프로브 `probe-1`과 `probe-2`는 서버의 시계를 사용합니다. 서버의 시계를 확인하세요:

```bash
timedatectl status
```

`System clock synchronized: no`가 나오면 `sudo timedatectl set-ntp true` 등으로 시간 동기화를 켜세요.
@tab Kubernetes
프로브의 파드는 노드의 시계를 사용합니다. 프로브의 시계를 app의 시계와 비교하세요:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

시계가 어긋난 노드에서 시간 동기화를 켜세요.
:::

### 프로브 인터넷 연결

글로벌 프로브가 인터넷에 연결되었다가 연결을 잃었습니다. 프로브는 시작할 때와 10분마다 자체 프록시 설정을 거쳐 HTTPS로 잘 알려진 사이트에 요청하는데, 발견 사항에 나온 시각 이후로 어느 사이트에도 닿지 못했습니다. 다시 닿을 때까지 프로브는 공개 주소에 대한 실패한 검사의 결과를 보류하므로, 그 모니터들은 각각 인시던트를 여는 대신 상태를 유지하며, 사설 주소에 대한 검사는 계속 보고합니다. **모니터 테스트** 실행은 절대 보류되지 않습니다. 방화벽 규칙, 프록시(`HTTP_PROXY`, `HTTPS_PROXY`), DNS 리졸버, NAT 게이트웨이 등 프로브가 인터넷으로 나가는 경로를 복구하세요. 시작한 뒤로 사이트에 한 번도 닿지 못한 프로브는 에어갭 환경으로 간주되며, 실패한 검사를 이전처럼 보고합니다. 직접 실행하는 프로브는 `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`로 모든 결과를 보고합니다.

프로브의 로그에 연결을 잃은 시각과 이유, 다시 인터넷에 닿은 시각이 나옵니다:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### 프로브 간 일치

글로벌 프로브가 지난 10분 동안 다른 프로브에서는 정상으로 보인 모니터에 대한 검사 대부분에 실패했습니다. 따라서 모니터보다는 이 프로브에서 그 모니터까지의 경로에 문제가 있을 가능성이 큽니다. 두 개 이상의 프로브가 검사하는 모니터만 계산됩니다. 이 프로브가 연결할 수 있는 것과 다른 프로브가 연결할 수 있는 것을 비교하세요. 방화벽 규칙, 프록시, DNS 리졸버, 그 모니터 주소로 가는 경로입니다. 프로브의 로그에 각 검사가 실패한 이유가 나옵니다:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### 보고를 멈춘 글로벌 프로브

다른 글로벌 프로브는 아직 보고하는데, 이 글로벌 프로브는 발견 사항이 알려 주는 시각 이후로 보고하지 않았습니다. 이 프로브의 모니터는 다른 프로브로만 검사되며, 다른 프로브가 검사하지 않는 모니터는 전혀 검사되지 않습니다. 발견 사항이 각각 몇 개인지 알려 줍니다. 흔한 원인은 컨테이너나 파드가 멈췄거나 계속 다시 시작되는 경우, OneUptime의 주소에 연결할 수 없는 경우, 또는 서버가 더 이상 이 프로브의 키를 모르는 경우입니다. 이 프로브를 더 이상 실행하지 않는다면 **설정 > 글로벌 프로브**의 **모니터 이동**으로 모니터를 다른 글로벌 프로브로 옮긴 다음, 그곳에서 이 프로브를 삭제하세요.

:::tabs
@tab Docker Compose
실행 중인지 확인하고, 멈춘 이유를 읽어 보세요:

```bash
npm run ps
npm run logs --services=probe-1
```

그런 다음 `npm start`를 실행해 다시 시작하세요. 두 번째 프로브라면 `probe-2`를 사용하세요.
@tab Kubernetes
실행 중인지 확인하고, 멈춘 이유를 읽어 보세요:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

그런 다음 `kubectl rollout restart deploy/my-oneuptime-probe-one`으로 다시 시작하세요. Helm 값의 `probes`에 있는 각 프로브는 `my-oneuptime-probe-<key>`로 실행됩니다.
:::

## 주소와 인증서

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### 공유 방문자 주소

여러 사람이 하나의 사설 네트워크 주소에서 로그인했습니다. OneUptime은 방문자를 주소로 세기 때문에 이들을 한 명으로 셉니다. 그래서 한 사람의 로그인 실패로 다른 사람들까지 잠길 수 있습니다. 보통은 OneUptime 앞에 있는 무언가가 모든 방문자를 자신의 주소로 바꿔 OneUptime에 넘깁니다. 이 사람들이 한 대의 컴퓨터나 하나의 VPN을 함께 쓰는 경우라면 바꿀 것이 없습니다.

직접 운영하는 프록시는 각 방문자의 주소를 전달할 수 있지만, OneUptime은 그 프록시가 유일한 진입로일 때만 이를 믿을 수 있습니다. 프록시를 우회해 OneUptime에 도달하는 사람은 OneUptime이 보는 주소를 마음대로 정할 수 있기 때문입니다. 따라서 먼저 프록시를 유일한 진입로로 만든 다음, 그 프록시를 세도록 설정하세요.

:::tabs
@tab Docker Compose
직접 운영하는 프록시가 없다면 원인은 Docker입니다. Docker는 IPv6로 들어오는 모든 사람을 하나의 주소로 OneUptime에 넘깁니다. [방문자 주소](/docs/installation/docker-compose#방문자-주소)에 나온 대로 OneUptime의 네트워크에서 IPv6를 켜세요.

이 서버에서 직접 운영하는 프록시 뒤에 있다면, 방문자가 프록시를 통해서만 OneUptime에 도달하도록 OneUptime의 포트를 루프백 주소에만 게시하세요. 그런 다음 프록시를 세도록 설정하세요:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2`는 여러분의 프록시와 OneUptime의 ingress를 셉니다. CDN처럼 `X-Forwarded-For`에 값을 덧붙이는 프록시가 더 있다면 하나씩 더하세요. 그런 다음 `npm start`를 실행하세요. 프록시가 다른 머신에 있다면 방화벽으로 프록시만 포트 80과 443에 연결할 수 있게 하세요. 각 단계는 [직접 운영하는 리버스 프록시 사용](/docs/installation/docker-compose#직접-운영하는-리버스-프록시-사용)에 나와 있습니다. DigitalOcean이나 Hetzner의 로드 밸런서처럼 각 연결을 직접 종료하는 로드 밸런서는 `X-Forwarded-For`를 덧붙이지 않습니다. [PROXY 프로토콜을 보내는 로드 밸런서 뒤에서](/docs/installation/docker-compose#proxy-프로토콜을-보내는-로드-밸런서-뒤에서)에 나온 대로 로드 밸런서가 PROXY 프로토콜을 보내게 하고, `INGRESS_PROXY_PROTOCOL=true`와 함께 `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`에 그 주소를 설정하세요.
@tab Kubernetes
차트의 gateway Service가 `LoadBalancer`나 `NodePort`라면 gateway까지 가는 동안 각 방문자의 주소가 유지되게 하세요. Helm 값에 다음을 설정한 다음 `helm upgrade`를 실행하세요:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

직접 운영하는 인그레스 컨트롤러(`ingress.enabled`) 뒤에 있다면, 대신 컨트롤러 자체의 Service에 `externalTrafficPolicy: Local`을 설정하세요. 차트는 컨트롤러가 유일한 진입로가 되도록 gateway의 Service를 내부용으로 만들고, 컨트롤러의 클래스에 맞게 `trustedProxyHops`를 설정합니다.

AWS Classic Load Balancer처럼 연결을 직접 종료하는 로드 밸런서는 정책과 관계없이 자신의 주소를 보여 줍니다. 차트 가이드의 [PROXY 프로토콜을 보내는 로드 밸런서 뒤에서](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol)에 나온 대로 로드 밸런서가 PROXY 프로토콜을 보내게 하고 `nginx.proxyProtocol.enabled: true`와 함께 `nginx.proxyProtocol.trustedAddresses`에 그 주소를 설정하거나, PROXY 프로토콜을 읽는 인그레스 컨트롤러를 앞에 두고 차트의 Ingress를 통해 사람들이 들어오게 하세요. 공유 주소를 보완하려고 `trustedProxyHops`를 높이지 마세요. 방문자가 실제로 거치는 프록시 수를 넘어서면 방문자가 직접 쓴 항목을 읽게 됩니다.
:::

### 실시간 업데이트

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
프록시는 `/realtime/socket`에 대해 `Upgrade`와 `Connection` 헤더를 전달하고, 연결을 1분보다 오래 열어 두어야 합니다. Caddy, NGINX, Traefik용 설정은 [프록시 구성](/docs/installation/docker-compose#프록시-구성)에 나와 있습니다.
@tab Kubernetes
OneUptime의 gateway는 WebSocket을 전달합니다. 직접 운영하는 인그레스 컨트롤러 뒤에 있다면 컨트롤러의 읽기 및 전송 타임아웃을 1분보다 길게 늘리고, WebSocket을 전달하게 하세요. [실시간 업데이트가 브라우저에 도달하지 않음](/docs/installation/kubernetes#실시간-업데이트가-브라우저에-도달하지-않음)을 참고하세요.
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#자체-프록시를-통해) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#프록시-구성) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#설치-확인하기) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### TLS 인증서

OneUptime 도메인 중 하나의 인증서가 만료되어 브라우저가 이를 거부합니다. OneUptime은 Let's Encrypt에서 받은 인증서를 스스로 갱신합니다. 갱신이 실패하는 흔한 원인은 더 이상 서버를 가리키지 않는 DNS 레코드, 또는 Let's Encrypt가 연결할 수 없는 포트 80과 443입니다.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

도메인의 DNS 레코드가 서버를 가리키게 하고, 포트 80과 443을 인터넷에 연 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

도메인의 DNS 레코드가 클러스터의 로드 밸런서를 가리키게 하고, Let's Encrypt가 포트 80과 443에 연결할 수 있게 하세요. cert-manager를 쓴다면 `kubectl describe certificate`가 갱신되지 않은 이유를 알려 줍니다.
:::

### TLS 인증서 검증

`NODE_TLS_REJECT_UNAUTHORIZED=0`은 OneUptime이 만드는 모든 HTTPS 연결의 인증서 검사를 끄므로, 네트워크에 있는 누구나 OneUptime이 보내는 내용을 읽고 바꿀 수 있습니다. 대신 설정 하나로 네트워크가 사용하는 인증 기관을 신뢰하게 하세요. 각 단계는 [자체 인증 기관 신뢰하기](/docs/self-hosted/private-network-access#자체-인증-기관-신뢰하기)에 나와 있습니다.

:::tabs
@tab Docker Compose
`NODE_TLS_REJECT_UNAUTHORIZED`를 설정하는 `docker-compose.override.yml`에서 이 설정을 제거하세요. `config.env`는 이 설정도, `NODE_EXTRA_CA_CERTS`도 어떤 컨테이너에 넘기지 않습니다. 인증 기관의 인증서를 서버의 PEM 파일에 넣고, `config.env`의 `TRUSTED_CA_CERTIFICATES_FILE`로 그 파일을 지정하세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
`ssl.skipVerification`을 `false`로 설정하고, 모든 `extraEnv`에서 `NODE_TLS_REJECT_UNAUTHORIZED`를 제거하세요. 인증 기관의 인증서를 `ssl.trustedCaBundle`에 넣으면 OneUptime의 코드를 실행하는 모든 파드에 마운트됩니다. 그런 다음 `helm upgrade`를 실행하세요.
:::

### 자체 인증 기관

OneUptime은 공개 인증 기관 외에도 지정된 자체 인증 기관을 신뢰합니다. SMTP 릴레이, SSO 공급자, 웹훅, 모니터링하는 사이트, TLS를 검사하는 프록시에 쓰입니다. 발견 사항은 인증 기관 파일을 읽을 수 없거나 파일에 인증서가 없어 OneUptime이 그 인증 기관이 서명한 서버를 거부한다고 알려 주거나, 그중 하나가 곧 만료되거나 이미 만료되었다고 알려 줍니다.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

두 번째 명령은 `TRUSTED_CA_CERTIFICATES_FILE`이 가리키는 파일의 인증서를 나열합니다. 각 인증서의 만료일, 그다음 주체가 나옵니다. 갱신된 인증서를 포함해 인증 기관의 인증서를 PEM 형식으로 그 파일에 넣고, 누구나 읽을 수 있게 하세요(`chmod 644`). 그런 다음 OneUptime을 다시 시작하세요: `npm stop`, 그다음 `npm start`. `npm run doctor`도 이 파일을 검사합니다.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

마지막 명령은 번들의 인증서를 나열합니다. 각 인증서의 만료일, 그다음 주체가 나옵니다. `ssl.trustedCaBundle.pem`을 쓴다면 인증서를 `ca.pem`에 직접 넣으세요. `ca.crt`가 아닌 키를 쓴다면 `ca\.crt` 자리에 그 키를 쓰세요. 갱신된 인증서를 포함해 인증 기관의 인증서를 PEM 형식으로 번들에 넣으세요. 그런 다음 `helm upgrade`를 실행하고, 번들이 직접 만든 ConfigMap이나 Secret이라면 OneUptime의 파드를 다시 시작하세요. 파드는 시작할 때 번들을 읽습니다.
:::

각 단계는 [자체 인증 기관 신뢰하기](/docs/self-hosted/private-network-access#자체-인증-기관-신뢰하기)에 나와 있습니다.

### 사용자 정의 도메인 인증서

OneUptime은 프로젝트가 추가하는 각 사용자 정의 도메인에 대해 Let's Encrypt에 인증서를 주문하고 스스로 갱신합니다. 도메인의 주문이 계속 실패하면 발견 사항이 원인이 어느 쪽에 있는지에 따라 그 도메인을 알려 줍니다:

- DNS나 CAA 레코드처럼 도메인의 프로젝트만 고칠 수 있는 원인: 이 서버에서는 바꿀 것이 없습니다. 프로젝트의 **사용자 정의 도메인** 페이지에 있는 도메인의 **상태**에 이유가 나오며, OneUptime은 계속 시도합니다.
- Let's Encrypt가 연결할 수 없는 포트 80이나, 여기서 연결할 수 없는 Let's Encrypt처럼 이 서버 쪽에 있는 원인: 각 주문이 도메인 옆에 Let's Encrypt가 밝힌 이유를 로그로 남깁니다. 원인을 고치면 OneUptime이 스스로 인증서를 갱신합니다.

프로젝트가 업로드한 인증서는 그 프로젝트만 갱신할 수 있습니다. 프로젝트가 **사용자 정의 도메인** 페이지에서 갱신된 인증서를 업로드합니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

`worker` 컨테이너가 실행 중이라면 `npm run logs --services=worker`도 읽으세요. 이 서버의 포트 80을 인터넷에 열고, 서버가 Let's Encrypt에 연결할 수 있게 하세요.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

`worker.enabled`이면 `kubectl logs deploy/my-oneuptime-worker`도 읽으세요. Let's Encrypt가 로드 밸런서나 인그레스를 통해 포트 80에 연결할 수 있게 하고, 파드가 Let's Encrypt에 연결할 수 있게 하세요.
:::

## 설정, 라이선스, 메시징

### 환경 구성

OneUptime이 시작할 때 읽은 설정에 사용할 수 없는 값이 있어서 기본값으로 대체되었습니다. 발견 사항이 각 설정을 알려 줍니다.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

`config.env`의 값을 고치세요. 숫자가 필요한 곳에는 숫자를, 스위치에는 `true` 또는 `false`를 넣으세요. 그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Helm 값에서 값을 고친 다음 `helm upgrade`를 실행하세요.
:::

### 시작 마이그레이션

OneUptime이 시작할 때마다, 그리고 Kubernetes에서는 각 migrate Job에서, 시작 마이그레이션이 `GLOBAL_LLM_PROVIDER_*`의 LLM 공급자처럼 환경이 설정하는 것을 적용합니다. 실패한 마이그레이션은 OneUptime이 그래도 시작되도록 건너뛰며, 그 마이그레이션이 적용하는 것은 적용되지 않은 상태입니다. OneUptime 상태의 **마이그레이션** 페이지와 로그에 나오는 오류가 고쳐야 할 것(대개 설정)을 알려 줍니다. 마이그레이션이 실패 없이 실행되면 발견 사항이 사라집니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

`config.env`의 설정을 고친 다음 `npm start`를 실행하세요. OneUptime은 시작할 때 시작 마이그레이션을 실행합니다.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Helm 값에서 값을 고치고 `helm upgrade`를 실행하세요. 바뀌는 값이 없다면 app 파드를 다시 시작하세요. 각 파드는 시작할 때 시작 마이그레이션을 실행합니다.
:::

### 마스터 관리자의 2단계 인증

마스터 관리자는 이 서버의 모든 설정을 바꾸고 모든 프로젝트와 사용자를 관리할 수 있으므로, 비밀번호 하나만 도난당해도 서버를 빼앗길 수 있습니다. 발견 사항은 비밀번호만으로 로그인하는 마스터 관리자를 모두 알려 줍니다. 각 마스터 관리자가 [2단계 인증 켜기](/docs/introduction/your-account#2단계-인증-켜기)에 나온 대로 대시보드의 자기 프로필에서 2단계 인증을 켜야 합니다. SSO로 계정이 만들어진 마스터 관리자는 제외됩니다. 그들의 ID 공급자가 두 번째 인증 요소를 요구하기 때문입니다.

:::tabs
@tab Docker Compose
`npm run doctor`는 아직 비밀번호만으로 로그인하는 마스터 관리자를 알려 줍니다. 그들이 2단계 인증을 켠 뒤에 다시 실행하세요:

```bash
npm run doctor
```
@tab Kubernetes
`helm test`는 아직 비밀번호만으로 로그인하는 마스터 관리자를 알려 줍니다. 그들이 2단계 인증을 켠 뒤에 다시 실행하세요:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise 라이선스

Enterprise 라이선스가 만료되었거나 유효하지 않아 Enterprise Edition의 기능이 제한됩니다. Admin Dashboard에서 **설정 > 라이선스**를 열어 라이선스를 확인하고, 그곳에서 갱신하거나 교체하세요. Community 기능은 계속 작동합니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### 메시징 채널

WhatsApp이나 Telegram 같은 서버의 메시징 채널 중 하나를 통한 알림이 발견 사항에 나온 오류와 함께 실패하고 있습니다. Admin Dashboard의 **설정** 아래에 있는 해당 채널 페이지에서 자격 증명을 확인하고, 그곳에서 테스트 메시지를 보내세요.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### 사용자 지정 채널

서버의 사용자 지정 채널 중 하나를 통한 호출이 발견 사항에 나온 시각 이후로 전달되지 않았습니다. Admin Dashboard의 **설정 > 사용자 지정 채널**에 있는 채널의 **상태**에 이유가 나옵니다. 서비스가 응답한 상태 코드, 또는 서비스가 제때 응답하지 않았거나, 연결을 거부했거나, 호스트 이름을 찾을 수 없거나, OneUptime이 거부하는 TLS 인증서를 쓴다는 내용입니다. 서비스를 고친 다음 그곳에서 **테스트 보내기**를 선택하세요. 다음 호출이나 테스트가 전달되면 발견 사항이 사라집니다. [채널이 전달을 멈추면](/docs/self-hosted/custom-notification-channels#채널이-전달을-멈추면)을 참고하세요.

OneUptime이 서비스에 연결되는지 보려면 OneUptime 자체 서버에서 요청해 보세요. 오류 상태라도 HTTP 상태가 돌아오면 연결되는 것이고, 그렇지 않으면 오류가 그 이유를 알려 줍니다:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
:::

### Slack 및 Microsoft Teams

Slack 앱과 Microsoft Teams 앱의 설정은 서버의 설정이므로, 하나가 작동을 멈추면 모든 프로젝트에서 한꺼번에 멈춥니다. 각 발견 사항은 무엇이 잘못되었는지 해결 방법과 함께 알려 주고, 앱의 가이드인 [Slack](/docs/self-hosted/slack-integration#oneuptime-상태에-slack-앱이-작동하지-않는다고-표시되면) 또는 [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#oneuptime-상태에-microsoft-teams-앱이-작동하지-않는다고-표시되면)로 연결됩니다. api.slack.com에 있는 Slack 앱 페이지나 Azure 포털의 앱 등록에서 값을 다시 복사한 다음 설정하세요:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

그런 다음 `npm start`를 실행하세요.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

그런 다음 `helm upgrade`를 실행하세요.
:::

### 중단 알림을 받는 사람 없음

이 서버의 이메일이 작동을 멈추면 OneUptime은 마스터 관리자에게 이메일로 알릴 수 없습니다. 대신 마스터 관리자가 OneUptime 앱에 로그인한 각 기기로 푸시를 보내거나, Admin Dashboard의 **설정 > 알림 > 이메일**에 있는 **중단 알림** 카드에 입력된 번호로 SMS를 보내 알립니다. 이 발견 사항은 둘 다 아무에게도 닿지 않는다는 뜻입니다. 푸시가 닿는 기기를 가진 마스터 관리자가 없고, 문자를 받을 번호도 없습니다. 마스터 관리자로 OneUptime 앱에 로그인하거나, 그 카드에 문자를 받을 번호를 입력하세요. 문자는 서버 자체의 SMS 설정을 통해 발송됩니다. 그런 다음 그곳에서 **테스트 보내기**를 선택하세요. 각 방법이 어떻게 되었는지 알려 줍니다. [이메일이나 프로브가 멈추면 알림 받기](/docs/emails/email-providers#이메일이나-프로브가-멈추면-알림-받기)를 참고하세요.

:::tabs
@tab Docker Compose
`npm run doctor`는 푸시나 SMS가 마스터 관리자에게 닿을 때까지 이를 알려 줍니다:

```bash
npm run doctor
```
@tab Kubernetes
`helm test`는 푸시나 SMS가 마스터 관리자에게 닿을 때까지 이를 알려 줍니다:

```bash
helm test my-oneuptime --logs
```
:::

### 실패하는 온콜 호출

지난 1시간 동안 모든 프로젝트에서 온콜 호출이 전달되지 못했습니다. 발견 사항은 그 수와 공급자가 응답한 코드를 알려 줍니다. Admin Dashboard의 **OneUptime 상태** 아래 **전달**은 각 코드의 의미, 영향받는 프로젝트 수, 그 호출이 서버의 설정을 거쳤는지 프로젝트 자체 설정을 거쳤는지를 나열합니다. 코드가 가리키는 설정이나 공급자 계정을 고치세요. 서버의 설정은 Admin Dashboard의 **설정** 아래 해당 페이지에서, 프로젝트 자체의 Twilio 계정, SMTP 서버 또는 워크스페이스 연결은 그 프로젝트에서 고칩니다. 각 메시지와 공급자가 응답한 내용은 그 프로젝트의 [알림 로그](/docs/notifications/notification-logs)에 있습니다.

발견 사항은 실패가 멈추고 1시간 뒤에 사라집니다:

:::tabs
@tab Docker Compose
그때까지는 `npm run doctor`가 이를 나열합니다:

```bash
npm run doctor
```
@tab Kubernetes
그때까지는 `helm test`가 이를 나열합니다:

```bash
helm test my-oneuptime --logs
```
:::

### 시작되지 않는 온콜 정책

지난 1시간 동안 온콜 정책 실행을 시작할 수 없어 아무도 호출하지 못했습니다. 발견 사항은 그 수를 알려 줍니다. 예를 들어 데이터베이스가 시간 초과되었거나 정책이 바로 전에 삭제되었으면 실행이 시작되지 않습니다. 로그에는 `could not be started`가 있는 줄에 각 실행의 정책, 그 실행의 대상인 인시던트, 경고 또는 에피소드, 그리고 이유가 나옵니다. 시작된 실행은 해당 기록의 온콜 탭에 나오므로, 더 호출해야 하는 사람은 직접 호출하세요. 발견 사항은 시작되지 않은 마지막 실행 후 1시간이 지나면 사라집니다.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "could not be started"
```

`worker` 컨테이너가 실행 중이라면 `npm run logs --services=worker`도 읽으세요.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

`worker.enabled`라면 `kubectl logs deploy/my-oneuptime-worker`도 읽으세요.
:::

### 이메일 반송과 스팸 신고

서버 자체의 메일 서비스가 지난 24시간 동안 서버가 보낸 이메일 중 너무 많은 이메일이 영구 반송되었거나 스팸으로 표시되었다고 알렸습니다. [반송과 스팸 신고 읽기](/docs/emails/email-providers#반송과-스팸-신고-읽기)를 참고하세요. 메일 서비스는 반송률이 5%에 이르거나 신고율이 0.1%를 넘는 계정을 검토하며, Amazon SES는 10%나 0.5%에서 계정을 일시 중지할 수 있습니다. 그러면 서버가 보내는 모든 이메일이 실패합니다. 두 비율은 Admin Dashboard의 **설정 > 알림 > 이메일**에 있는 **반송 및 스팸 신고** 카드에 나옵니다.

- 반송: 같은 페이지의 **메일 서버가 거부한 주소**에 반송된 각 주소가 나열되고, 각 프로젝트의 **이메일 로그**에는 반송된 이메일이 표시됩니다. 그 주소를 상태 페이지 구독자와 알림 방법에서 빼세요.
- 스팸 신고: 상태 페이지 이메일은 요청한 구독자에게만 보내고, 클릭 한 번으로 구독을 해지할 수 있게 하세요.

비율은 서버가 받은 이벤트만 셉니다. 서버가 거부한 요청과 저장하지 못한 이벤트는 앱 로그에 나옵니다:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## 실행할 수 없었던 검사

OneUptime은 검사 대상을 읽을 수 없었을 때 정상이라고 하지 않고 그 사실을 알려 줍니다. 데이터 저장소의 시계, 텔레메트리를 거부하고 있는지, `ENCRYPTION_SECRET`이 데이터베이스를 암호화한 키인지 등입니다. 이유는 app의 로그에서 `AdminHealth`가 들어 있는 줄에 나옵니다. 대개 데이터 저장소가 응답하지 않은 것이므로 그 발견 사항부터 고치세요. 그런 다음 **다시 확인**을 선택하세요.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## 자체 가이드가 있는 발견 사항

다음 발견 사항은 Docker Compose와 Kubernetes에서 각각을 다루는 가이드로 연결됩니다:

| 발견 사항 | 가이드 |
| --- | --- |
| 실패했거나 아직 실행 중인 데이터베이스 마이그레이션, 그리고 멈춘 업그레이드 | [마이그레이션 다시 실행하기](/docs/installation/upgrading#마이그레이션-다시-실행하기) |
| 백그라운드 작업, 큐 워커, 예약 작업, OneUptime 자체 검사 | [어떤 서버도 큐를 처리하지 않을 때](/docs/self-hosted/architecture#어떤-서버도-큐를-처리하지-않을-때) |
| 계속 실패하는 백그라운드 작업 | [백그라운드 작업이 계속 실패할 때](/docs/self-hosted/architecture#백그라운드-작업이-계속-실패할-때) |
| 실행되지 않거나, 계속 실패하거나, 건너뛰어지는 예약 작업 | [예약 작업이 멈추거나 계속 실패할 때](/docs/self-hosted/architecture#예약-작업이-멈추거나-계속-실패할-때) |
| 프로세스 재시작, 메모리, 이벤트 루프, 누락된 프로세스 | [프로세스가 계속 다시 시작될 때](/docs/self-hosted/architecture#프로세스가-계속-다시-시작될-때) |
| 섞인 버전, 파드마다 다른 설정, 글로벌 프로브의 릴리스 | [OneUptime의 각 부분이 서로 다른 릴리스나 설정으로 실행될 때](/docs/self-hosted/architecture#oneuptime의-각-부분이-서로-다른-릴리스나-설정으로-실행될-때) |
| 글로벌 Runner | [글로벌 Runner가 하트비트를 멈추면](/docs/runbooks/agents#글로벌-runner가-하트비트를-멈추면) |
| ClickHouse의 거부된 삽입, 읽기 전용 테이블, Keeper, 분산 삽입 | [ClickHouse가 텔레메트리를 거부할 때](/docs/self-hosted/clickhouse-disk#clickhouse가-텔레메트리를-거부할-때) |
| 보존 기간이 지난 텔레메트리 | [보존 기간이 지난 텔레메트리](/docs/self-hosted/clickhouse-disk#보존-기간이-지난-텔레메트리) |
| 가득 찰 것으로 예측된 ClickHouse 디스크 | [언제 가득 차는지](/docs/self-hosted/clickhouse-disk#언제-가득-차는지) |
| 하트비트 | [OneUptime 바깥에서 지켜보기](/docs/installation/docker-compose#oneuptime-바깥에서-지켜보기), [Kubernetes](/docs/installation/kubernetes#oneuptime-바깥에서-지켜보기)에서는 같은 이름의 섹션 |
| 수신 중단, 유실된 텔레메트리 | [OneUptime이 데이터를 받지 못할 때](/docs/monitor/when-oneuptime-is-not-receiving) |
| 지연된 글로벌 프로브, 프로브 작업 분배 | [프로브가 지연됨](/docs/probe/custom-probe#프로브가-지연됨) |
| 주소, 그리고 사람들이 그 주소에서 받는 인증서 | [HTTPS 켜기](/docs/installation/self-hosting-guide#https-켜기) |
| DNS와 네트워크 | [기타 아웃바운드 연결](/docs/self-hosted/private-network-access#기타-아웃바운드-연결) |
| 암호화 시크릿 | [ENCRYPTION_SECRET이 데이터베이스와 맞지 않을 때](/docs/self-hosted/secrets#encryption_secret이-데이터베이스와-맞지-않을-때), 그리고 OneUptime이 기본으로 제공한 값이라면 [ENCRYPTION_SECRET 교체하기](/docs/self-hosted/secrets#encryption_secret-교체하기) |
| 글로벌 프로브 등록 | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| 클러스터 키 | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| 데이터 저장소 비밀번호 | [데이터 저장소 비밀번호](/docs/self-hosted/secrets#데이터-저장소-비밀번호) |
| 수신 이메일 | [OneUptime 구성하기](/docs/self-hosted/sendgrid-inbound-email#oneuptime-구성하기) |
| Twilio 콜백 거부됨 | [네트워크 액세스 설정](/docs/self-hosted/twilio-integration#3-네트워크-액세스-설정) |
| 이 서버에 도달하지 않는 Twilio 콜백 | [프라이빗 배포에서 콜백 공개하기](/docs/self-hosted/twilio-integration#프라이빗-배포에서-콜백-공개하기) |
| Kubernetes의 Helm 차트 | [차트가 경고하는 것](/docs/installation/kubernetes#차트가-경고하는-것) |
| 텔레메트리 쓰기 | [기본값이 바뀐 설정](/docs/installation/upgrading#기본값이-바뀐-설정) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#빠른-시작-업데이트) |
| 데이터 저장소 버전: OneUptime이 실행되는 버전보다 오래되었거나, 지원이 종료되었거나, OneUptime이 테스트된 버전보다 새로운 경우 | [데이터 저장소 버전](/docs/installation/upgrading#데이터-저장소-버전) |

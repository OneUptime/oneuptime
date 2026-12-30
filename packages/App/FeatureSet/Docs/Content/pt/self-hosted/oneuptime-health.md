# Integridade do OneUptime

O OneUptime verifica a si mesmo a cada 5 minutos: os bancos de dados, os trabalhos em segundo plano, as sondas, o endereço e as configurações dele. O que precisa de atenção aparece no topo de **Integridade do OneUptime** no Admin Dashboard, o mais grave primeiro. No servidor, `npm run doctor` no Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` no início rápido independente, e `helm test` e `diagnose.sh` no Kubernetes, imprimem as mesmas descobertas. Cada descoberta tem um link para a seção dela nesta página, ou para o guia que a trata por completo.

:::cards
- [Antes de começar](#antes-de-começar): Onde as descobertas aparecem, e os comandos que esta página usa.
- [Armazenamentos de dados que não respondem](#armazenamentos-de-dados-que-não-respondem): PostgreSQL, ClickHouse e Valkey.
- [Integridade do PostgreSQL](#integridade-do-postgresql): Conexões, o pool do OneUptime, esperas por bloqueio, transações longas, inchaço de tabelas, idade do ID de transação, o disco e os slots de replicação, a réplica de leitura, um pooler e o certificado TLS do PostgreSQL.
- [Saúde do Valkey](#saúde-do-valkey): A política de remoção, a memória, as conexões e a gravação em disco.
- [Integridade do ClickHouse](#integridade-do-clickhouse): Inserções recusadas, mutações, partes, o disco e o esquema.
- [Telemetria e relógios](#telemetria-e-relógios): Telemetria recusada e relógios que não concordam.
- [Sondas](#sondas): Agrupamento, pings, o navegador sintético e as réplicas.
- [Endereço e certificados](#endereço-e-certificados): Endereços dos visitantes, atualizações ao vivo, o proxy na frente do OneUptime, TLS e a sua própria autoridade certificadora.
- [Configurações, licença e mensagens](#configurações-licença-e-mensagens): Variáveis de ambiente, migrações de inicialização, a autenticação de dois fatores dos administradores mestres, a licença Enterprise, os canais de mensagens e os personalizados, e o Slack e o Microsoft Teams.
- [Visto do host e do cluster](#visto-do-host-e-do-cluster): O que o doctor agendado encontrou no servidor ou no cluster, e quando os relatórios dele param.
- [Verificações que não puderam ser executadas](#verificações-que-não-puderam-ser-executadas): Quando o OneUptime não conseguiu ler o que verifica.
- [Descobertas com um guia próprio](#descobertas-com-um-guia-próprio): Migrações e atualizações, trabalhos em segundo plano e agendados, processos e versões, as inserções recusadas e a retenção do ClickHouse, os segredos, o heartbeat, a rede, os callbacks do Twilio e as atualizações.
:::

## Antes de começar

Os comandos para o Docker Compose rodam no servidor, na pasta em que o OneUptime foi instalado. Os comandos para o Kubernetes usam o nome de release `my-oneuptime`, como em [Kubernetes e Helm](/docs/installation/kubernetes): coloque o seu no lugar dele e acrescente `-n <namespace>` a cada um quando o OneUptime não roda no namespace atual do kubectl. Eles alcançam o PostgreSQL, o ClickHouse e o Valkey que vêm com o OneUptime. Se você roda os seus próprios, execute as mesmas consultas com o seu próprio cliente.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Início rápido independente
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Execute-os ao lado de `compose.quickstart.yml`. O doctor roda na própria imagem do OneUptime, então não precisa nem do repositório nem do Node.js: veja [Início rápido independente](/docs/installation/docker-compose#início-rápido-independente-sem-clonar-sem-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

O `diagnose.sh` imprime o mesmo, e também verifica os pods, os volumes e o ingress: veja [Solução de problemas](/docs/installation/kubernetes#solução-de-problemas).
:::

## Armazenamentos de dados que não respondem

### O PostgreSQL não responde

O PostgreSQL guarda projetos, monitores, incidentes, páginas de status e usuários. Enquanto ele não responde, o OneUptime não consegue ler nem salvar nada. As causas mais comuns, da mais provável para a menos provável: o contêiner ou o pod dele parou ou fica reiniciando, o disco dele está cheio, a senha com que o OneUptime se conecta não é a do PostgreSQL, ele ficou sem memória, ou todas as conexões estão ocupadas.

Quando a descoberta diz que o disco do PostgreSQL está cheio, veja [Disco do PostgreSQL](#disco-do-postgresql). Quando diz que o pool do OneUptime está cheio enquanto o PostgreSQL responde, o PostgreSQL está rodando: veja [Pool de conexões do PostgreSQL](#pool-de-conexões-do-postgresql).

:::tabs
@tab Docker Compose
Veja se ele está rodando, e leia por que parou:

```bash
npm run ps
npm run logs -- postgres
df -h
```

Disco cheio: libere espaço no servidor e depois execute `npm start`. `password authentication failed` no log: defina `DATABASE_PASSWORD` no `config.env` de volta para a senha com que o PostgreSQL foi criado, depois execute `npm start`. Caso contrário, execute `npm start` para iniciá-lo de novo.
@tab Kubernetes
Veja se ele está rodando, e leia por que parou:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` no `kubectl describe`: aumente `postgresql.primary.resources.limits.memory` nos seus values do Helm. Disco cheio: aumente `postgresql.primary.persistence.size`. Depois execute `helm upgrade`. Com um PostgreSQL próprio (`externalPostgres`), verifique se ele está rodando e se este cluster consegue alcançá-lo.
:::

### O ClickHouse não responde

O ClickHouse guarda logs, métricas, traces e resultados de monitores. Enquanto ele não responde, nada disso é salvo. Os monitores de logs, métricas e traces esperam por ele. Todos os outros monitores, os incidentes e os acionamentos de plantão continuam. O OneUptime também inicia sem ele e passa a usá-lo assim que ele responde. As causas mais comuns: o contêiner ou o pod dele parou, o disco dele está cheio, ou ele ficou sem memória.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

Disco cheio: libere espaço no servidor e ative a limpeza automática na página **ClickHouse** da Integridade do OneUptime, depois execute `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` no `kubectl describe`: aumente `clickhouse.resources.limits.memory`. Disco cheio: aumente `clickhouse.persistence.size`. Depois execute `helm upgrade`.
:::

### O Valkey não responde

O Valkey guarda o cache do OneUptime, os contadores dos seus limites de taxa e os seus bloqueios, e transmite as atualizações ao vivo. Enquanto ele não responde, as atualizações ao vivo param e ninguém consegue entrar, porque as tentativas não podem ser contadas. Os monitores, os acionamentos de plantão e os demais trabalhos em segundo plano continuam. O OneUptime também inicia sem ele e passa a usá-lo assim que ele responde. As causas mais comuns: o contêiner ou o pod dele parou, ele ficou sem memória, ou a senha com que o OneUptime se conecta não é a do Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

O último comando responde `PONG` quando o Valkey funciona. Execute `npm start` para iniciá-lo de novo. Com um Valkey seu, verifique se `VALKEY_HOST` em `config.env` aponta para ele e se o servidor consegue alcançá-lo.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` no `kubectl describe pod`: aumente `valkey.master.resources.limits.memory`, depois execute `helm upgrade`.
:::

## Integridade do PostgreSQL

### Conexões do PostgreSQL

O PostgreSQL está perto de `max_connections`. Quando todas as conexões estão ocupadas, ele recusa novas, e as requisições e os trabalhos em segundo plano falham.

A Integridade do OneUptime compara cada conexão com o que o usuário do banco de dados do OneUptime pode abrir, e a julga por uma única regra nas descobertas dela, em **Integridade > Capacidade** e nos e-mails dela, e nas notificações de interrupção. A partir de 80%, vale uma olhada: a Capacidade diz que ele está perto do limite e envia e-mail aos administradores mestres. A partir de 90%, é algo a corrigir: o e-mail da Capacidade é marcado como crítico, e sai uma notificação de interrupção. A notificação diz que acabou assim que a contagem volta a ficar abaixo de 80%.

:::tabs
@tab Docker Compose
Veja quem ocupa as conexões:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Rode o PgBouncer: inicie o perfil `pgbouncer` do `docker-compose.scale.yml`, com `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432` no `config.env`. Ou aumente `POSTGRES_MAX_CONNECTIONS` no `config.env`. Depois execute `npm start`.
@tab Kubernetes
Veja quem ocupa as conexões:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Defina `pgbouncer.enabled: true` nos seus values do Helm. Ou aumente o `max_connections` do PostgreSQL e diminua `deployment.databaseMaxOpenConnections`, as conexões que cada pod abre. Depois execute `helm upgrade`.
:::

### Pool de conexões do PostgreSQL

Cada processo do OneUptime abre no máximo um número fixo de conexões com o PostgreSQL, o pool dele: 50 por padrão. O pool estava cheio quando a verificação começou e quando terminou, e consultas esperaram por uma conexão. Uma consulta que espera demais falha. Consultas lentas ou bloqueadas que seguram as conexões são a causa mais comum: **Esperas de bloqueio no PostgreSQL** e **Transações longas do PostgreSQL** indicam as sessões que atrapalham, então corrija essas primeiro. Quando as consultas de um processo esperam até falhar, a descoberta **PostgreSQL** dele diz que o pool está cheio enquanto o PostgreSQL responde, e esta correção também vale para ela.

:::tabs
@tab Docker Compose
Veja quais contêineres ocupam conexões, em que estado, e as consultas que estão rodando há mais tempo:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se o OneUptime precisar de mais conexões, defina `DATABASE_MAX_OPEN_CONNECTIONS` no `config.env` acima de 50, o padrão, mantendo o pool de cada contêiner dentro do `max_connections` do PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Depois execute `npm start`.
@tab Kubernetes
Veja quais pods ocupam conexões, em que estado, e as consultas que estão rodando há mais tempo:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se o OneUptime precisar de mais conexões, aumente `deployment.databaseMaxOpenConnections` nos seus values do Helm, ou o `databaseMaxOpenConnections` próprio de um componente, mantendo o pool de cada pod dentro do `max_connections` do PostgreSQL. Depois execute `helm upgrade`.
:::

### Esperas de bloqueio no PostgreSQL

Há consultas esperando por bloqueios que outras consultas mantêm. As requisições e os trabalhos em segundo plano que precisam das mesmas linhas esperam com elas. A causa mais comum é uma transação longa, ou uma consulta deixada rodando por um processo que parou.

A página **PostgreSQL** da Integridade do OneUptime as lista em **Esperas por bloqueio**, em todas as edições: cada consulta que espera, a consulta que mantém o bloqueio dela e as instruções que encerram essa consulta. Execute-as com o `psql`, como abaixo: a primeira cancela a consulta, e a segunda encerra a conexão dela, o que também encerra uma transação deixada aberta.

:::tabs
@tab Docker Compose
Liste cada consulta que espera, a consulta que a bloqueia e há quanto tempo ela espera:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre a consulta que bloqueia com o `blocking_pid` dela, primeiro com delicadeza:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Liste cada consulta que espera, a consulta que a bloqueia e há quanto tempo ela espera:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre a consulta que bloqueia com o `blocking_pid` dela, primeiro com delicadeza:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Transações longas do PostgreSQL

Uma transação está aberta há mais de uma hora, então o vacuum não consegue remover as linhas que ela ainda pode ver: as tabelas e os índices delas crescem, e as consultas ficam mais lentas. As próprias sessões do OneUptime não conseguem manter uma aberta por tanto tempo. Outro cliente do banco de dados dele consegue: um `psql` deixado aberto depois de `BEGIN`, um `pg_dump` longo, uma ferramenta de relatórios, uma transação preparada que ninguém confirmou, ou um slot de replicação cujo standby ou consumidor ficou para trás. A descoberta indica qual: a sessão, com o ID do processo; a transação preparada, com o gid dela; ou o slot de replicação. Passadas 6 horas, ou quando ela atrasa o vacuum em mais de 100 milhões de IDs de transação, é algo a corrigir. Deixe um backup ou uma restauração terminar, a menos que esteja travado, e nunca encerre uma sessão que executa uma migração do OneUptime: uma migração encerrada no meio recomeça na próxima inicialização.

:::tabs
@tab Docker Compose
Liste as transações abertas há mais tempo e as transações preparadas:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre a sessão que a descoberta indica com o ID do processo dela, o que desfaz a transação dela. Confirme ou desfaça uma transação preparada com o gid dela, como faria a aplicação que a preparou:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Remova um slot de replicação cujo standby ou consumidor não existe mais, como mostra [Slot de replicação do PostgreSQL](#slot-de-replicação-do-postgresql).
@tab Kubernetes
Liste as transações abertas há mais tempo e as transações preparadas:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre a sessão que a descoberta indica com o ID do processo dela, o que desfaz a transação dela. Confirme ou desfaça uma transação preparada com o gid dela, como faria a aplicação que a preparou:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Remova um slot de replicação cujo standby ou consumidor não existe mais, como mostra [Slot de replicação do PostgreSQL](#slot-de-replicação-do-postgresql).
:::

### Inchaço de tabelas do PostgreSQL

Uma tabela tem mais de um milhão de linhas mortas, mais de um quinto das linhas vivas dela, e o vacuum não a limpa há um dia. Linhas mortas são o que as atualizações e as exclusões deixam para trás até que o vacuum as remova: até lá, a tabela e os índices dela crescem, e as consultas que a leem ficam mais lentas. Quando algo atrasa o vacuum, a descoberta o indica: encerre isso primeiro, como mostra [Transações longas do PostgreSQL](#transações-longas-do-postgresql), já que o vacuum não consegue remover uma linha que ainda está retida.

:::tabs
@tab Docker Compose
Veja as tabelas com mais linhas mortas, quando cada uma passou pelo vacuum pela última vez e se o autovacuum está ativado:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Execute o vacuum na tabela que a descoberta indica:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se acontecer de novo, verifique se o autovacuum está ativado, no PostgreSQL e nessa tabela.
@tab Kubernetes
Veja as tabelas com mais linhas mortas, quando cada uma passou pelo vacuum pela última vez e se o autovacuum está ativado:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Execute o vacuum na tabela que a descoberta indica:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se acontecer de novo, verifique se o autovacuum está ativado, no PostgreSQL e nessa tabela.
:::

### Idade do ID de transação do PostgreSQL

O PostgreSQL numera as transações, e precisa congelar as linhas antigas antes que os números acabem. Quando o autovacuum não dá conta, o ID de transação mais antigo cresce em direção ao limite, onde o PostgreSQL para de aceitar gravações para proteger os dados. As causas mais comuns: o autovacuum está desativado ou lento demais, ou uma transação que ficou aberta por muito tempo o impede de congelar linhas.

:::tabs
@tab Docker Compose
Veja a idade de cada banco de dados, as tabelas mais antigas e as transações que continuam abertas:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre uma transação que está aberta há horas com `pg_terminate_backend(<pid>)`, e congele as tabelas mais antigas:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Veja a idade de cada banco de dados, as tabelas mais antigas e as transações que continuam abertas:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Encerre uma transação que está aberta há horas com `pg_terminate_backend(<pid>)`, e congele as tabelas mais antigas:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Disco do PostgreSQL

O volume do PostgreSQL está enchendo, ou o PostgreSQL recusou uma gravação porque o disco está cheio. Cada incidente, alerta, mudança de status de monitor e evento de plantão é salvo no PostgreSQL. Quando o disco dele enche, ele recusa todas as gravações, e para quando não consegue gravar o WAL: o OneUptime para junto. O OneUptime conta todos os bancos de dados e o WAL em relação ao tamanho do volume: merece atenção a partir de 80% de uso, é algo a corrigir a partir de 90%. **Integridade > Capacidade** também manda e-mail aos administradores mestres. Uma gravação recusada é informada por 10 minutos depois da última, em qualquer instalação. Quando um slot de replicação que nada usa mantém WAL no volume, a descoberta o indica: veja [Slot de replicação do PostgreSQL](#slot-de-replicação-do-postgresql).

:::tabs
@tab Docker Compose
O PostgreSQL incluído guarda os dados no volume `postgres`, no próprio disco do servidor, que a descoberta **Disco do ClickHouse** já acompanha. Veja quão cheio o disco está, e o que ocupa o espaço:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Libere espaço no disco do servidor, ou aumente-o. Quando o PostgreSQL tem um disco próprio, defina `POSTGRES_VOLUME_SIZE_BYTES` no `config.env` com o tamanho dele (`500G`, `500Gi` ou bytes) e execute `npm start`, para que o OneUptime possa dizer quão cheio ele está. Defina de novo quando aumentar o disco.
@tab Kubernetes
O chart informa ao OneUptime o tamanho do volume do PostgreSQL: `postgresql.primary.persistence.size` (25Gi por padrão), ou `postgresOperator.cnpg.persistence.size` com o CloudNativePG. Para um PostgreSQL próprio, defina `externalPostgres.volumeSize` com o tamanho do disco dele. Veja quão cheio o volume está, e se a StorageClass dele consegue aumentá-lo:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Aumente o tamanho nos seus values do Helm e execute `helm upgrade`: o volume cresce no lugar quando a StorageClass dele permite expansão de volume. Aumente o disco do seu próprio PostgreSQL onde ele roda, depois defina `externalPostgres.volumeSize` com o novo tamanho.

Um armazenamento como o `local-path`, que o k3s usa, `hostPath` ou NFS não limita um volume ao seu tamanho: o `df` acima mostra então o disco que está por baixo, com mais espaço do que a descoberta conta. Informe ao OneUptime o tamanho desse disco com `extraEnv` nos seus values do Helm, execute `helm upgrade`, e defina de novo quando aumentar o disco:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Quando o ClickHouse também guarda os dados nesse disco, a descoberta **Disco do ClickHouse** acompanha o disco inteiro.
:::

### Slot de replicação do PostgreSQL

Um slot de replicação mantém cada segmento de WAL que o standby ou o consumidor dele ainda não recebeu. Quando nada usa mais o slot, como um standby que foi removido ou uma ferramenta de backup ou de captura de alterações de dados que parou, ele os mantém para sempre, e o disco do PostgreSQL enche. A descoberta indica um slot que nada usa e que mantém mais de 1 GB de WAL, e o considera algo a corrigir a partir de 10 GB ou de um quinto do volume. Remova-o só quando nada mais precisar dele. Se um standby ou uma ferramenta ainda precisa dele, coloque-o de volta no ar para que se atualize.

:::tabs
@tab Docker Compose
Liste os slots, se algo usa cada um, e o WAL que cada um mantém:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Remova o slot que a descoberta indica:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Liste os slots, se algo usa cada um, e o WAL que cada um mantém:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Remova o slot que a descoberta indica:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Com um PostgreSQL próprio, execute as mesmas instruções com o seu próprio cliente.
:::

### Réplica de leitura do PostgreSQL

O OneUptime envia as consultas somente leitura a uma réplica de leitura, e a réplica não responde, então elas vão para o primário. Nada se perde, mas o primário faz todo o trabalho.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` e `DATABASE_READ_REPLICA_PORT` no `config.env` indicam a réplica. Veja quais são, e por que o app não conseguiu alcançá-la:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Inicie a réplica, ou corrija o endereço dela, depois execute `npm start`. Para deixar de usá-la, esvazie `DATABASE_READ_REPLICA_HOST` e execute `npm start`.
@tab Kubernetes
Com o CloudNativePG, o chart aponta o OneUptime para o Service somente leitura dele quando `postgresOperator.cnpg.instances` é maior que 1. Com um PostgreSQL próprio, `externalPostgres.readReplica.host` e `externalPostgres.readReplica.port` indicam a réplica. Veja se as réplicas estão rodando:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Inicie a réplica, ou corrija o endereço dela, depois execute `helm upgrade`. Para deixar de usá-la, defina `postgresOperator.cnpg.readReplica.enabled: false`, ou esvazie `externalPostgres.readReplica.host`.
:::

### Configurações de sessão do PostgreSQL

Com `DATABASE_LOCK_TIMEOUT_MS` e `DATABASE_DISABLE_JIT` definidos, o OneUptime pede ao PostgreSQL `lock_timeout` e `jit=off` quando se conecta. Um pooler de conexões na frente do PostgreSQL, como o seu próprio PgBouncer, os descartou, então uma consulta pode esperar por um bloqueio sem fim.

:::tabs
@tab Docker Compose
Conecte-se pelo seu pooler com o seu próprio cliente e execute `SHOW lock_timeout; SHOW jit;` para ver o que uma sessão recebe. Defina-os no banco de dados, para que toda sessão os tenha, seja o que for que o pooler descarte:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Ou acrescente `options` a `ignore_startup_parameters` na configuração do seu PgBouncer.
@tab Kubernetes
O próprio PgBouncer do chart já os repassa (`pgbouncer.ignoreStartupParameters`), e o PostgreSQL dele já vem com `lock_timeout`. Com um pooler ou um PostgreSQL próprio, defina-os no banco de dados:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Para um PostgreSQL externo, execute as mesmas instruções com o seu próprio cliente.
:::

### Certificado TLS do PostgreSQL

O OneUptime se conecta ao PostgreSQL por TLS sem verificar o certificado do PostgreSQL. A conexão é criptografada, mas quem conseguir se colocar entre eles pode se passar pelo banco de dados e ler o que o OneUptime envia. Quando passa a verificar o certificado, o OneUptime só se conecta quando a CA que você indicar, ou, sem nenhuma, uma CA pública, o assinou para o host a que ele se conecta.

:::tabs
@tab Docker Compose
Veja o que o `config.env` pede:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Defina `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, coloque em `DATABASE_SSL_CA` a CA que assinou o certificado do PostgreSQL, a menos que tenha sido uma CA pública, e execute `npm start`. Quando o certificado não passa, o OneUptime não se conecta, e o log do app diz por quê:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Veja o que o app recebe dos seus values:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Defina `externalPostgres.ssl.verify: true`, com a CA que assinou o certificado do PostgreSQL em `externalPostgres.ssl.ca`, a menos que tenha sido uma CA pública, e execute `helm upgrade`. Quando o certificado não passa, o OneUptime não se conecta, e o app e o Job de migração registram por quê:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Saúde do Valkey

### Política de remoção do Valkey

O Valkey descarta chaves para abrir espaço quando o `maxmemory-policy` dele não é `noeviction`. Os bloqueios e os contadores do OneUptime ficam no Valkey, então ele pode descartar um bloqueio ou um contador sem dizer nada.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

O próprio Valkey do OneUptime inicia com `noeviction`. Com um Valkey próprio, defina `maxmemory-policy noeviction` na configuração dele.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

O Valkey do chart inicia com `noeviction`: mantenha-o se você definir `valkey.commonConfiguration`. Com um Valkey próprio ou gerenciado, defina `maxmemory-policy noeviction` nele.
:::

### Memória do Valkey

O Valkey está perto do `maxmemory` dele, ou não tem nenhum. Quando fica cheio, ele recusa gravações: ninguém consegue entrar, e a telemetria é recusada.

A Integridade do OneUptime o julga por uma única regra nas descobertas dela, em **Integridade > Capacidade** e nos e-mails dela, e nas notificações de interrupção. A partir de 70% do `maxmemory`, vale uma olhada: a Capacidade diz que ele está perto do limite e envia e-mail aos administradores mestres. A partir de 85%, é algo a corrigir: o OneUptime recusa telemetria a partir daí (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`; quando você a define mais baixa, é a partir dela que passa a ser algo a corrigir), o e-mail da Capacidade é marcado como crítico, e sai uma notificação de interrupção. A notificação diz que acabou assim que o Valkey volta a ficar abaixo de 70%. Um Valkey sem `maxmemory` também vale uma olhada: ele cresce até o servidor dele ficar sem memória, e então é encerrado à força.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Aumente `VALKEY_MAX_MEMORY` no `config.env` (`2gb` quando vazio), depois execute `npm start`. O OneUptime não guarda nele nem telemetria nem trabalhos em segundo plano, então descubra o que o enche, como outro programa que usa o mesmo Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Aumente `valkey.master.resources.limits.memory` (o `maxmemory` do Valkey é uma parte dele), ou defina `valkey.maxmemory`. Depois execute `helm upgrade`.
:::

### Remoções de chaves no Valkey

O Valkey descartou chaves para abrir espaço, e com elas contadores de limite de taxa, bloqueios ou dados em cache. Isso acontece quando a política de remoção não é `noeviction` e a memória está cheia. Corrija as duas coisas, como em [Política de remoção do Valkey](#política-de-remoção-do-valkey) e [Memória do Valkey](#memória-do-valkey).

O Valkey conta as chaves que removeu desde o momento em que iniciou. A Integridade do OneUptime diz quantas ele removeu nos últimos 30 minutos, com a contagem desde que iniciou: ela guarda no Valkey uma leitura dos contadores do Valkey a cada poucos minutos, e as compara. Meia hora depois da última remoção, a descoberta desaparece, e a notificação de interrupção também, sem reiniciar o Valkey. Sem uma leitura anterior, uma contagem num Valkey que iniciou há menos de uma hora conta como recente; uma num Valkey que está rodando há mais tempo não é informada, já que o OneUptime não consegue saber quando aconteceu.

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

### Conexões rejeitadas no Valkey

O Valkey recusou conexões porque chegou a `maxclients`. Cada conexão de app e worker conta.

Como com as chaves removidas, a Integridade do OneUptime diz quantas conexões ele recusou nos últimos 30 minutos, e a descoberta desaparece meia hora depois da última. A partir de 100 nesse tempo, é algo a corrigir.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Rode menos contêineres `app` e `worker`, ou aumente `maxclients` na configuração do seu próprio Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Diminua o número máximo de réplicas para o qual o app, o worker e o gravador de telemetria escalam, ou aumente `maxclients` com `valkey.commonConfiguration`, depois execute `helm upgrade`.
:::

### Persistência do Valkey

O Valkey não conseguiu gravar no disco. Até conseguir, ele pode recusar todas as gravações com um erro `MISCONF`. As causas mais comuns: um disco cheio, um volume em que ele não consegue gravar, ou um host que não o deixa fazer fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Libere espaço no servidor. Se o log disser que o fork falhou, defina `vm.overcommit_memory = 1` no host com `sysctl`. Depois execute `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Volume cheio: aumente `valkey.master.persistence.size`, depois execute `helm upgrade`.
:::

### Valkey reiniciado

O Valkey reiniciou no último dia: o contêiner ou pod dele foi reiniciado, encerrado por causa da memória ou movido para outro nó, ou o servidor dele foi reiniciado. Por padrão, o Valkey não guarda nada em disco, então volta vazio. Nenhum job na fila se perde, pois as filas do OneUptime estão no PostgreSQL. Os caches, os contadores de limites de taxa e os bloqueios que o Valkey guardava, o OneUptime recria aos poucos; portanto, o que resta é descobrir por que ele reiniciou.

O Valkey pode manter o que guarda após um reinício, mas isso tem um custo: ele grava cada alteração em disco, em um arquivo somente de acréscimo sincronizado a cada segundo, o que ocupa espaço em disco e acrescenta um pouco de latência em um disco lento. No Kubernetes, o limite de memória dele também é definido mais baixo, para deixar espaço para regravar o arquivo.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Para manter o que o Valkey guarda após um reinício, defina `VALKEY_APPEND_ONLY=yes` em `config.env` e depois execute `npm start`. O Valkey reinicia uma vez para ativar isso, e esse reinício não mantém o que ele guardava.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Para manter o que o Valkey guarda após um reinício, defina `valkey.master.persistence.enabled: true`, em um disco rápido, e depois execute `helm upgrade`. O Kubernetes não deixa uma atualização adicionar um volume ao StatefulSet do Valkey, então antes disso exclua o StatefulSet e deixe o pod dele rodando: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Integridade do ClickHouse

### Contrapressão de inserção no ClickHouse

O ClickHouse está recusando inserções, então o OneUptime retém a telemetria e os workers dele esperam. As causas mais comuns: o disco dele está quase cheio, as mesclagens estão atrasadas ([Partes ativas do ClickHouse](#partes-ativas-do-clickhouse)), ou há inserções demais rodando ao mesmo tempo.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Libere espaço em disco, depois diminua `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` no `config.env` para que menos inserções rodem ao mesmo tempo, e execute `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Aumente `clickhouse.persistence.size` quando o disco estiver quase cheio, e diminua `app.telemetryFanInMaxConcurrentInserts` (e `worker.telemetryFanInMaxConcurrentInserts` com `worker.enabled`) para que menos inserções rodem ao mesmo tempo. Depois execute `helm upgrade`.
:::

Na página **ClickHouse** da Integridade do OneUptime, **Capacidade do ClickHouse** mostra os discos e o que cada tabela guarda, e **Mutações e mesclagens** mostra as mesclagens em andamento e as configurações que limitam as inserções e as mesclagens.

### Mutações do ClickHouse

O ClickHouse não conseguiu executar mutações: as instruções `ALTER TABLE ... DELETE` e `UPDATE` que a retenção e a limpeza usam. Uma mutação que falhou é tentada de novo, e segura as mutações seguintes da tabela dela.

A página **ClickHouse** da Integridade do OneUptime as lista em **Mutações e mesclagens**, em todas as edições: cada mutação que o ClickHouse não terminou, por que cada uma falhou e a instrução que encerra essa mutação. Corrija o que a fez falhar, muitas vezes um disco cheio. Para encerrar uma que não tem como dar certo, execute a instrução dela com o `clickhouse-client`, como abaixo.

:::tabs
@tab Docker Compose
Liste as mutações que falharam, com o motivo de cada falha:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrija o que `latest_fail_reason` indica, muitas vezes um disco cheio. Para parar uma mutação que não tem como dar certo, coloque entre as aspas a instrução que a página mostra:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Liste as mutações que falharam, com o motivo de cada falha:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrija o que `latest_fail_reason` indica, muitas vezes um disco cheio. Para parar uma mutação que não tem como dar certo, coloque entre as aspas a instrução que a página mostra:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Partes ativas do ClickHouse

Cada inserção grava uma parte, e o ClickHouse mescla as partes em segundo plano. Uma partição com partes ativas demais significa que as mesclagens estão atrasadas; com 300, o ClickHouse recusa inserções nela. As causas mais comuns: muitas inserções pequenas, ou um ClickHouse sem CPU ou velocidade de disco suficientes para as mesclagens.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

O OneUptime já agrupa as inserções de telemetria. Deixe os lotes maiores e menos numerosos: defina `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` no `config.env`, depois execute `npm start`. As inserções passam a rodar uma após a outra, cada uma com o que chegou nesse meio-tempo, e a telemetria nova aparece um ou dois segundos mais tarde. Dê mais CPU ao servidor se as mesclagens continuarem atrasadas.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

O OneUptime já agrupa as inserções de telemetria. Deixe os lotes maiores e menos numerosos quando só um pod recebe telemetria: defina `app.telemetryFanInMaxConcurrentInserts` como `1` (o mesmo em `worker` com `worker.enabled`). As inserções passam a rodar uma após a outra, cada uma com o que chegou nesse meio-tempo, e a telemetria nova aparece um ou dois segundos mais tarde. Com vários desses pods, deixe em `4`: o ClickHouse junta sozinho as inserções deles, e um número menor pode gerar mais partes. Dê mais CPU ao ClickHouse com `clickhouse.resources`. Depois execute `helm upgrade`.
:::

### Disco do ClickHouse

O disco do ClickHouse está enchendo. Quando estiver cheio, o ClickHouse para de salvar telemetria.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Dê mais espaço ao disco do servidor, ou faça o OneUptime guardar menos: ative a limpeza automática em **Política de capacidade do ClickHouse**, na página **ClickHouse** da Integridade do OneUptime, e encurte a retenção dos projetos que mais enviam.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Aumente `clickhouse.persistence.size` e execute `helm upgrade`: o chart aumenta o volume no lugar quando a storage class dele permite. Ou ative a limpeza automática em **Política de capacidade do ClickHouse**, na página **ClickHouse** da Integridade do OneUptime.
:::

Um disco com previsão de encher em breve tem a mesma correção: [Quando ele enche](/docs/self-hosted/clickhouse-disk#quando-ele-enche) diz como o OneUptime faz a previsão.

### Esquema do ClickHouse

Cada atualização sincroniza as tabelas do ClickHouse com os modelos da versão. A sincronização só acrescenta: uma coluna cujo tipo difere do modelo fica como está, e uma visão materializada que ela não consegue criar fica de fora, então a telemetria que essa visão preenche deixa de ser preenchida. A página **Migrações** da Integridade do OneUptime lista o que a última sincronização não conseguiu fazer. Uma migração de dados da versão ainda pode mudar isso. Quando não restar nenhuma, abra uma issue no GitHub do OneUptime com o que essa página lista: mudar uma coluna, ou recriar uma visão, é trabalho de uma migração de dados.

:::tabs
@tab Docker Compose
O OneUptime sincroniza o esquema ao iniciar. Leia o que a sincronização registrou, e o tipo da coluna no ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
O Job de migração do chart sincroniza o esquema, uma vez a cada `helm upgrade`. Leia o que a sincronização registrou, e o tipo da coluna no ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Com `migrate.enabled: false`, os pods do app o sincronizam ao iniciar: leia `kubectl logs deploy/my-oneuptime-app --tail=2000` em vez disso.
:::

### Entradas do registro de auditoria não armazenadas

Um worker armazena cada entrada do registro de auditoria no ClickHouse, e tenta de novo por cerca de um dia quando o ClickHouse a recusa. A descoberta diz quantas entradas, no mínimo, ainda não foram armazenadas: a fila do registro de auditoria guarda os jobs que as contêm, os 10.000 jobs mais recentes, até que um administrador mestre os tente de novo ou os descarte, e as entradas não ficam guardadas em nenhum outro lugar. Primeiro descubra por que o ClickHouse recusa inserções, como um disco sem espaço: veja [Quando o ClickHouse recusa telemetria](/docs/self-hosted/clickhouse-disk#quando-o-clickhouse-recusa-telemetria). Quando ele voltar a aceitá-las, escolha **Tentar novamente** abaixo desta descoberta, na primeira página de **Integridade do OneUptime** no Admin Dashboard. **Descartar** as remove para sempre. Veja [Quando as entradas do registro de auditoria não puderam ser armazenadas](/docs/self-hosted/architecture#quando-as-entradas-do-registro-de-auditoria-não-puderam-ser-armazenadas).

:::tabs
@tab Docker Compose
O `npm run doctor` diz quantas entradas não foram armazenadas, até que sejam armazenadas ou descartadas:

```bash
npm run doctor
```
@tab Kubernetes
O `helm test` diz quantas entradas não foram armazenadas, até que sejam armazenadas ou descartadas:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetria e relógios

### Telemetria recusada

O OneUptime recusa a telemetria que não consegue acompanhar, e diz aos remetentes para tentarem de novo mais tarde. Ele recusa a telemetria de todos os projetos enquanto o Valkey usa mais de `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` da memória. O buffer onde a telemetria espera pelo ClickHouse tem limites próprios: veja [Buffer de telemetria quase cheio](#buffer-de-telemetria-quase-cheio). Os monitores continuam verificando de qualquer forma.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Para todos os projetos: dê mais memória ao Valkey com `VALKEY_MAX_MEMORY` no `config.env`. O OneUptime não guarda nele nem telemetria nem trabalhos em segundo plano, então descubra o que o enche, como outro programa que usa o mesmo Valkey. Para um projeto: defina os orçamentos dele na página **Orçamentos de ingestão** dele. Depois execute `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Para todos os projetos: aumente `valkey.master.resources.limits.memory`. O OneUptime não guarda nele nem telemetria nem trabalhos em segundo plano, então descubra o que o enche, como outro programa que usa o mesmo Valkey. Para um projeto: defina os orçamentos dele na página **Orçamentos de ingestão** dele. Depois execute `helm upgrade`.
:::

### Buffer de telemetria quase cheio

Cada processo do OneUptime que recebe telemetria a guarda em um buffer no próprio disco até o ClickHouse armazená-la. Quando o ClickHouse armazena telemetria mais devagar do que ela chega, o buffer enche: a partir de 85%, o processo recusa a telemetria de todos os projetos até o buffer voltar a ficar abaixo de 68%, e a partir da metade, recusa a telemetria de um projeto que ocupe metade do buffer ou mais. Os remetentes são orientados a tentar de novo mais tarde. Os monitores continuam verificando de qualquer forma.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrija primeiro o que deixa o ClickHouse lento: [Contrapressão de inserção no ClickHouse](#contrapressão-de-inserção-no-clickhouse) e [Disco do ClickHouse](#disco-do-clickhouse) explicam como. Para um projeto que ocupa a maior parte do buffer: defina os orçamentos dele na página **Orçamentos de ingestão** dele. Para que o buffer comporte mais enquanto o ClickHouse se recupera, aumente `TELEMETRY_FANIN_MAX_PENDING_BYTES` no `config.env`: o buffer pode chegar a quatro vezes esse valor no disco. Depois execute `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrija primeiro o que deixa o ClickHouse lento: [Contrapressão de inserção no ClickHouse](#contrapressão-de-inserção-no-clickhouse) e [Disco do ClickHouse](#disco-do-clickhouse) explicam como. Para um projeto que ocupa a maior parte do buffer: defina os orçamentos dele na página **Orçamentos de ingestão** dele. Cada pod do app tem o próprio buffer: para que ele comporte mais enquanto o ClickHouse se recupera, aumente `app.telemetryFanInMaxPendingBytes`; o buffer pode chegar a quatro vezes esse valor no disco do pod. Depois execute `helm upgrade`.
:::

### Relógios divergentes

O relógio do app do OneUptime e o relógio de um armazenamento de dados diferem. O OneUptime compara os horários que os dois gravam, então monitores e sondas podem parecer atrasados ou offline, e os gráficos podem perder dados. Ative a sincronização de horário, com o chrony ou o systemd-timesyncd, onde quer que um relógio esteja errado.

:::tabs
@tab Docker Compose
Os contêineres usam o relógio do host. Verifique-o no servidor, e no host do armazenamento de dados se ele roda em outro lugar:

```bash
timedatectl status
```

`System clock synchronized: no`: ative a sincronização de horário, por exemplo com `sudo timedatectl set-ntp true`.
@tab Kubernetes
Os pods usam o relógio do nó deles. Compare o do app e o de cada armazenamento de dados com o seu:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Ative a sincronização de horário em cada nó cujo relógio esteja errado, e no host do armazenamento de dados se ele roda fora do cluster.
:::

## Sondas

### Agrupamento de sondas

Uma sonda roda muitos workers de monitoramento que buscam poucos monitores de cada vez, então ela pede trabalho ao PostgreSQL com muito mais frequência do que precisa. Menos workers, cada um buscando mais monitores, verificam o mesmo número com menos consultas.

:::tabs
@tab Docker Compose
O `config.env` configura as duas sondas que o OneUptime roda: aumente `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (por exemplo para `50`) e diminua `GLOBAL_PROBE_1_MONITORING_WORKERS`, e o mesmo para `GLOBAL_PROBE_2_`. Depois execute `npm start`. Uma sonda que você mesmo roda usa `PROBE_MONITOR_FETCH_LIMIT` e `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Aumente `probes.<name>.monitorFetchLimit` (por exemplo para `50`) e diminua `probes.<name>.monitoringWorkers` nos seus values do Helm, depois execute `helm upgrade`. Uma sonda que você mesmo roda usa `PROBE_MONITOR_FETCH_LIMIT` e `PROBE_MONITORING_WORKERS`.
:::

### Pings ICMP da sonda

A sonda não consegue enviar pings ICMP nativos, então os monitores de ping recorrem a outro método ou falham. Uma sonda precisa da capability `NET_RAW`, ou de um `net.ipv4.ping_group_range` que inclua o usuário dela.

Veja [O que uma sonda precisa para fazer ping](/docs/probe/custom-probe#o-que-uma-sonda-precisa-para-fazer-ping).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

As sondas do OneUptime, `probe-1` e `probe-2`, recebem `NET_RAW`. Se o achado citar `no-new-privileges`, seus arquivos do Compose são mais antigos que a imagem da sonda: execute `npm run update`, que leva os dois à mesma versão. Uma sonda que você mesmo roda: acrescente `--cap-add NET_RAW` ao `docker run` dela, ou `cap_add: [NET_RAW]` ao serviço do Compose dela.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

O chart define o sysctl `net.ipv4.ping_group_range` como `0 2147483647` nos pods das sondas dele, para que façam ping sem a capability `NET_RAW`. Se uma sonda ainda não conseguir fazer ping, acrescente esse sysctl a `probes.<name>.podSecurityContext.sysctls` nos seus valores do Helm: uma lista definida ali substitui a do chart.
:::

### Navegador sintético da sonda

A sonda não consegue executar verificações sintéticas no navegador, porque nenhum `browser-runner` responde a ela. Os navegadores rodam em um segundo contêiner ao lado da sonda. A descoberta diz o que a sonda encontrou, e um monitor sintético que nenhuma outra sonda verifica não é verificado até que ele responda.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` inicia o `browser-runner` ao lado de `probe-1`: execute-o quando a lista não tiver nenhum. Quando o log disser que a porta 4100 está em uso, defina `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` no `config.env` como uma porta livre, depois execute `npm start`. Uma sonda que você mesmo executa, ou `probe-2`, precisa de um próprio: veja [Executar monitores sintéticos](/docs/probe/custom-probe#executar-monitores-sintéticos).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

O chart executa o `browser-runner` no pod de cada sonda. Quando o pod não tem esse contêiner, `probes.<name>.browserRunner.enabled` está `false` nos seus valores do Helm: defina-o como `true`, depois execute `helm upgrade`. Uma sonda que você mesmo executa precisa de um próprio: veja [Executar monitores sintéticos](/docs/probe/custom-probe#executar-monitores-sintéticos).
:::

Uma sonda anterior à 18.8 executa ela mesma os navegadores. Atualize-a, ou dê a ela o Chromium e pelo menos 512 MiB de `/dev/shm`.

### Saúde das réplicas da sonda

Cópias de uma sonda estão com problemas, então os monitores delas são verificados com atraso ou não são verificados. Cada tipo de problema é uma descoberta própria: ela indica as cópias pelo hostname, e a configuração para aquele tipo. Em **Réplicas das sondas**, na página **Sondas globais** da Integridade do OneUptime, cada cópia de cada sonda conectada aparece com o hostname, a versão, quando se reportou pela última vez e o que há de errado com ela.

- **Resultados descartados**: a sonda não conseguiu entregar os resultados das verificações ao OneUptime. O OneUptime estava reiniciando ou fora de alcance, ou respondeu que estava ocupado enquanto a fila dele estava cheia, e o log da sonda diz qual foi o caso. Nenhuma configuração da sonda os traz de volta: corrija isso, depois reinicie a sonda, já que a contagem vale desde que ela iniciou.
- **Verificações sintéticas aguardando**: ela tem mais verificações sintéticas do que roda ao mesmo tempo. Deixe-a rodar mais, e dê a ela a memória para isso: até 1,5 GiB cada.
- **Consultas a dispositivos aguardando**: ela consulta tantos dispositivos de rede ao mesmo tempo quanto pode. Deixe-a consultar mais, e dê a ela a CPU correspondente.
- **Falta de CPU**: ela trava, então as verificações dela podem estourar o tempo e os monitores delas parecem fora do ar. Dê mais CPU a ela.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Defina isto no `config.env` para `probe-1`, ou o mesmo com `GLOBAL_PROBE_2_` para `probe-2`, depois execute `npm start`:

- Verificações sintéticas aguardando: aumente `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Quando ela está definida, o `npm start` não dá nenhum limite de memória à sonda, então o servidor precisa ter a memória.
- Consultas a dispositivos aguardando: aumente `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Falta de CPU: as sondas não têm configuração de CPU. Dê mais CPU ao servidor, ou diminua `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Defina isto nos seus values do Helm, depois execute `helm upgrade`:

- Verificações sintéticas aguardando: aumente `probes.<name>.syntheticMonitorMaxConcurrency`, e `probes.<name>.browserRunner.resources.limits.memory` na mesma proporção, cerca de 1,5 GiB para cada. A sonda roda ao mesmo tempo tantas quantas cabem no limite de memória dela, até 4: enquanto o limite a restringe a menos, aumente o limite.
- Consultas a dispositivos aguardando: aumente `probes.<name>.networkDevicePollConcurrency`.
- Falta de CPU: aumente `probes.<name>.resources.requests.cpu`, e o limite de CPU dela junto, se ela tiver um.
:::

Uma sonda que você mesmo roda usa `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` e `PROBE_MONITORING_WORKERS`.

### Relógio da sonda

O relógio de uma sonda global estava mais de 30 segundos diferente do relógio do OneUptime quando ela se reportou, pela diferença que a descoberta indica. Os códigos de uso único que ela gera para monitores que entram com eles podem falhar, e os horários que ela marca nas verificações ficam errados na mesma medida. Acima de cinco minutos, é uma descoberta a corrigir. Ative a sincronização de horário, com o chrony ou o systemd-timesyncd, onde a sonda roda.

:::tabs
@tab Docker Compose
As sondas do OneUptime, `probe-1` e `probe-2`, usam o relógio do servidor. Verifique-o:

```bash
timedatectl status
```

`System clock synchronized: no`: ative a sincronização de horário, por exemplo com `sudo timedatectl set-ntp true`.
@tab Kubernetes
Os pods de uma sonda usam o relógio do nó deles. Compare o da sonda com o do app:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Ative a sincronização de horário no nó cujo relógio está errado.
:::

### Acesso da sonda à internet

Uma sonda global alcançou a internet e depois perdeu o acesso. Quando inicia, e a cada dez minutos, ela consulta sites conhecidos por HTTPS, pelas próprias configurações de proxy, e desde o horário que a descoberta indica não alcançou nenhum deles. Até alcançá-los de novo, ela retém os resultados das verificações que falharam em endereços públicos, para que os monitores deles mantenham o status em vez de cada um abrir um incidente, e continua informando as verificações de endereços privados. Uma execução de **Testar monitor** nunca é retida. Restaure a saída da sonda para a internet: as regras de firewall, o proxy (`HTTP_PROXY`, `HTTPS_PROXY`), o resolvedor de DNS e o gateway NAT dela. Uma sonda que não alcançou os sites desde que iniciou é considerada air-gapped, e informa as verificações que falharam como antes. Uma sonda que você mesmo roda informa todas com `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Para informar toda verificação que falhou em um endereço público, em vez de retê-la enquanto uma sonda global está offline, defina `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` no `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` para `probe-2`) e execute `npm start` com o Docker Compose, ou defina `probes.<name>.holdResultsWhenOffline: false` nos seus valores do Helm e execute `helm upgrade` no Kubernetes. Em uma rede mantida fora da internet de propósito, desative a própria verificação nos mesmos lugares, com `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` ou `probes.<name>.internetAccessCheckEnabled: false`: a sonda não consulta nenhum desses sites, e esta descoberta não aparece para ela.

O log da sonda diz quando ela perdeu o acesso, por quê, e quando alcançou a internet de novo:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Concordância entre sondas

Uma sonda global falhou na maioria das verificações de monitores que outras sondas viram no ar nos últimos 10 minutos, então é mais provável que o problema esteja no caminho desta sonda até esses monitores do que nos monitores. Só contam os monitores que duas ou mais sondas verificam. Compare o que esta sonda consegue alcançar com o que as outras sondas conseguem: as regras de firewall, o proxy, o resolvedor de DNS e as rotas dela até os endereços desses monitores. O log dela diz por que cada verificação falhou:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### Uma sonda global parou de se reportar

Uma sonda global não se reporta desde o horário que a descoberta indica, enquanto outra sonda global ainda se reporta. Os monitores dela são verificados só pelas outras sondas deles, e um monitor que nenhuma outra sonda verifica não é verificado: a descoberta diz quantos de cada. As causas mais comuns: o contêiner ou o pod dela parou ou fica reiniciando, ela não consegue alcançar o endereço do OneUptime, ou o servidor não reconhece mais a chave dela. Se você não a roda mais, mova os monitores dela para outra sonda global com **Mover monitores** em **Configurações > Sondas globais**, depois exclua-a ali.

:::tabs
@tab Docker Compose
Veja se ela está rodando, e leia por que parou:

```bash
npm run ps
npm run logs -- probe-1
```

Depois execute `npm start` para iniciá-la de novo. Para a segunda sonda, use `probe-2`.
@tab Kubernetes
Veja se ela está rodando, e leia por que parou:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Depois inicie-a de novo com `kubectl rollout restart deploy/my-oneuptime-probe-one`. Cada sonda dos `probes` dos values do Helm roda como `my-oneuptime-probe-<key>`.
:::

## Endereço e certificados

**Rede e domínios**, em **Integridade do OneUptime** no Admin Dashboard, mostra numa só página o que esta seção verifica, com a correção de cada coisa que falha: o seu endereço aberto do jeito que os visitantes o abrem (o nome dele, o nome de host e o HTTPS com que ele chega ao OneUptime, WebSockets, requisições de 50 MB, OTLP sobre gRPC, HSTS e o certificado que as pessoas recebem), como o OneUptime distingue os endereços dos visitantes, quantos domínios personalizados os projetos têm, quantos dos certificados deles não renovam ou expiram, e por quê, e cada serviço fora do servidor que as configurações dele usam, alcançado diretamente ou pelo seu proxy de saída. Ela só consulta os hosts que as suas configurações indicam. Ela conta os domínios personalizados sem nomear nenhum: cada um é do seu projeto, cuja **Saúde da configuração** diz o que há de errado. Abrir a página mostra o que as verificações encontraram por último, e as executa quando nenhuma rodou no último dia; **Executar novamente** as executa agora. **Copiar para o suporte** copia tudo, e o Pacote de suporte traz o mesmo em `networkAndDomains`.

### Endereço de visitante compartilhado

Várias pessoas entraram a partir de um mesmo endereço de rede privada. O OneUptime conta um visitante pelo endereço dele, então as conta como uma só: as tentativas de login que falham de uma pessoa podem bloquear as outras. Normalmente algo na frente do OneUptime entrega a ele todos os visitantes a partir de um endereço próprio. Nada precisa mudar se essas pessoas compartilham um computador ou uma VPN.

Um proxy próprio pode repassar o endereço de cada visitante, mas o OneUptime só pode confiar nele enquanto o proxy for a única entrada: quem alcança o OneUptime contornando o proxy escolhe o endereço que o OneUptime vê. Então primeiro faça do proxy a única entrada, depois conte-o.

:::tabs
@tab Docker Compose
Sem um proxy próprio, é o Docker: ele entrega ao OneUptime todos que chegam por IPv6 a partir de um único endereço. Ative o IPv6 na rede do OneUptime, como mostra [Endereços dos visitantes](/docs/installation/docker-compose#endereços-dos-visitantes).

Atrás de um proxy próprio neste servidor, publique as portas do OneUptime só no endereço de loopback, para que os visitantes o alcancem apenas pelo proxy. Depois conte o proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` conta o seu proxy e o ingress do OneUptime: acrescente um para cada proxy a mais que acrescenta ao `X-Forwarded-For`, como uma CDN. Depois execute `npm start`. Com o proxy em outra máquina, deixe só o proxy alcançar as portas 80 e 443, com o seu firewall. [Usar seu próprio proxy reverso](/docs/installation/docker-compose#usar-seu-próprio-proxy-reverso) tem cada passo. Um balanceador de carga que encerra cada conexão ele mesmo, como o da DigitalOcean ou o da Hetzner, não acrescenta `X-Forwarded-For`: faça-o enviar o protocolo PROXY, e defina `INGRESS_PROXY_PROTOCOL=true` com os endereços dele em `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, como mostra [Atrás de um balanceador de carga que envia o protocolo PROXY](/docs/installation/docker-compose#atrás-de-um-balanceador-de-carga-que-envia-o-protocolo-proxy).
@tab Kubernetes
Com o Service do gateway do chart como `LoadBalancer` ou `NodePort`, mantenha o endereço de cada visitante no caminho até o gateway. Defina isto nos seus values do Helm, depois execute `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Atrás de um ingress controller próprio (`ingress.enabled`), defina `externalTrafficPolicy: Local` no Service do próprio controller. O chart torna interno o Service do gateway, para que o controller seja a única entrada, e define `trustedProxyHops` para a classe do controller.

Um balanceador de carga que encerra a conexão ele mesmo, como um AWS Classic Load Balancer, mostra o próprio endereço seja qual for a política: faça-o enviar o protocolo PROXY, e defina `nginx.proxyProtocol.enabled: true` com os endereços dele em `nginx.proxyProtocol.trustedAddresses`, como mostra [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) no guia do chart; ou coloque na frente um ingress controller que leia o protocolo PROXY, e traga as pessoas pelo Ingress do chart. Não aumente `trustedProxyHops` para compensar um endereço compartilhado: além dos proxies pelos quais um visitante realmente passa, ele lê uma entrada que o próprio visitante escreve.
:::

### Atualizações ao vivo

As páginas se atualizam sozinhas por uma conexão com `/realtime/socket`. Um proxy na frente do OneUptime que não repassa os cabeçalhos `Upgrade` e `Connection` interrompe os WebSockets; um que fecha conexões que ficam abertas os corta; um que espalha as requisições de long-polling de uma página por servidores App diferentes quebra a alternativa. Quando nenhuma das conexões de um dia inteiro teve um WebSocket, o OneUptime diz que um proxy na frente dele bloqueia os WebSockets, com a correção para o proxy que [a verificação do endereço](#o-proxy-na-frente-do-oneuptime) indicou por último; uma conexão WebSocket resolve isso.

:::tabs
@tab Docker Compose
O seu proxy precisa repassar os cabeçalhos `Upgrade` e `Connection` para `/realtime/socket`, e manter as conexões abertas por mais de um minuto. [Configure o proxy](/docs/installation/docker-compose#configure-o-proxy) tem as configurações para Caddy, NGINX e Traefik.
@tab Kubernetes
O gateway do OneUptime repassa os WebSockets. Atrás de um ingress controller próprio, aumente os tempos limite de leitura e de envio dele para mais de um minuto, e deixe-o repassar WebSockets: veja [As atualizações ao vivo não chegam ao navegador](/docs/installation/kubernetes#as-atualizações-ao-vivo-não-chegam-ao-navegador).
:::

### O proxy na frente do OneUptime

O `npm run doctor` e o `diagnose.sh` fazem o OneUptime abrir o endereço que as pessoas abrem, através do que estiver na frente dele, do jeito que os navegadores e os exportadores fazem. Cada coisa que não passa é uma descoberta, com a linha a mudar no proxy que respondeu:

- **O nome de host.** O OneUptime distingue o próprio endereço, as páginas de status e os domínios personalizados pelo cabeçalho `Host`, então o proxy precisa repassar o que o navegador enviou. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Um proxy que termina o TLS precisa enviar `X-Forwarded-Proto: https`, senão o OneUptime gera links `http://` e não mantém os cookies de login no HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** As atualizações ao vivo abrem um WebSocket em `/realtime/`. Sem ele, as páginas recorrem ao long-polling, que é mais lento e precisa que as requisições de cada página cheguem ao mesmo servidor App. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` e `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, em **Network**.
- **Requisições de 50 MB.** O OneUptime aceita requisições de até 50 MB: anexos, capturas de tela das sondas, lotes de telemetria. O Nginx recusa mais de 1 MB, a menos que seja configurado de outra forma: `client_max_body_size 50M;`. ingress-nginx: a anotação `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP sobre gRPC.** Nada a mudar, a menos que exportadores enviem OTLP sobre gRPC para este endereço. Nesse caso, o proxy precisa falar HTTP/2 e estar configurado como explica [Pelo seu próprio proxy](/docs/installation/docker-compose#pelo-seu-próprio-proxy).

O OneUptime reconhece o proxy pelas respostas dele: os cabeçalhos `Server` e `Via`, e as páginas de erro dele. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare e os balanceadores de carga da AWS e do Google Cloud recebem cada um a sua própria linha; qualquer outro recebe as linhas dos mais comuns. A verificação envia cerca de 55 MB pelo proxy, dos quais o OneUptime não guarda nada. Um `HOST` do próprio servidor, como `localhost`, não é verificado.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Mude no seu proxy a linha que uma descoberta indica, recarregue o proxy e depois execute `npm run doctor` de novo. [Configure o proxy](/docs/installation/docker-compose#configure-o-proxy) tem configurações para o Caddy e o Nginx que deixam tudo passar. Sem um proxy seu, o ingress do OneUptime responde, e deixa tudo passar.
@tab Kubernetes
```bash
bash diagnose.sh
```

O `diagnose.sh` executa a verificação a partir de um pod app, através do que estiver na frente da release: [Verificar a sua instalação](/docs/installation/kubernetes#verificar-a-sua-instalação) diz como obtê-lo. O gateway do chart deixa tudo passar, assim como um ingress controller da classe `nginx` (`ingress.enabled`), com as anotações que o chart define no Ingress dele. Para outra classe, acrescente o que o controller dela precisa em `ingress.annotations` nos seus values do Helm, depois execute `helm upgrade` e o `diagnose.sh` de novo. Um balanceador de carga ou uma CDN na frente do cluster é configurado no próprio console.
:::

### Certificado TLS

O certificado de um dos domínios do OneUptime expirou, então os navegadores o recusam. O OneUptime renova sozinho os certificados que obteve do Let's Encrypt; quando a renovação falha, as causas mais comuns são um registro DNS que não aponta mais para o servidor, ou as portas 80 e 443, que o Let's Encrypt não consegue alcançar.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Aponte o registro DNS do domínio para o servidor, abra as portas 80 e 443 para a internet, depois execute `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Aponte o registro DNS do domínio para o balanceador de carga do cluster, e deixe o Let's Encrypt alcançar as portas 80 e 443. Com o cert-manager, `kubectl describe certificate` diz por que ele não renovou.
:::

### Certificados de domínios personalizados

O OneUptime não consegue renovar os certificados dos domínios personalizados de alguns projetos, por uma causa neste servidor: a porta 80 está fechada para a internet, o servidor não alcança o Let's Encrypt, ou a conta dele no Let's Encrypt atingiu um limite. O achado aparece quando as renovações falham há um dia e restam menos de três semanas a um certificado, então há tempo antes de os navegadores recusarem o domínio. Um domínio que falha por uma causa própria, como o registro DNS dele, não é contado: em vez disso, os proprietários do projeto dele recebem um e-mail.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Abra a porta 80 para a internet, no firewall do servidor e no seu provedor de nuvem, e faça com que ela chegue ao OneUptime: um proxy na frente precisa repassar `/.well-known/acme-challenge/`. Deixe o servidor alcançar `acme-v02.api.letsencrypt.org` por HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Deixe o Let's Encrypt alcançar a porta 80 do balanceador de carga do cluster, e faça um proxy na frente do OneUptime repassar `/.well-known/acme-challenge/`. Deixe os pods do OneUptime alcançarem `acme-v02.api.letsencrypt.org` por HTTPS.
:::

Não há nada para reiniciar: o OneUptime tenta de novo sozinho, no máximo seis horas depois da última tentativa. **Rede e domínios** conta os domínios personalizados que ainda não renovam, por motivo.

### Verificação de certificado TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` desativa a verificação de certificados em toda conexão HTTPS que o OneUptime faz, então qualquer pessoa na rede pode ler e alterar o que ele envia. Em vez disso, confie na autoridade certificadora que a sua rede usa, com uma configuração: [Confiar na sua própria autoridade certificadora](/docs/self-hosted/private-network-access#confiar-na-sua-própria-autoridade-certificadora) tem cada passo.

:::tabs
@tab Docker Compose
Remova `NODE_TLS_REJECT_UNAUTHORIZED` do `docker-compose.override.yml` que o define: o `config.env` não o repassa, nem o `NODE_EXTRA_CA_CERTS`, a nenhum contêiner. Coloque o certificado da sua autoridade certificadora num arquivo PEM no servidor, e indique-o com `TRUSTED_CA_CERTIFICATES_FILE` no `config.env`. Depois execute `npm start`.
@tab Kubernetes
Defina `ssl.skipVerification` como `false`, e remova `NODE_TLS_REJECT_UNAUTHORIZED` de qualquer `extraEnv`. Informe o certificado da sua autoridade certificadora em `ssl.trustedCaBundle`, que o monta em todo pod que roda o código do OneUptime. Depois execute `helm upgrade`.
:::

### A sua própria autoridade certificadora

O OneUptime confia nas autoridades certificadoras próprias que lhe são dadas, além das públicas: para um relay SMTP, um provedor de SSO, um webhook, um site monitorado ou um proxy que inspeciona TLS. A descoberta diz que o arquivo delas não pôde ser lido ou não contém nenhum certificado, então o OneUptime recusa os servidores que elas assinaram, ou que uma delas expira em breve ou já expirou.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

O segundo comando lista os certificados do arquivo que `TRUSTED_CA_CERTIFICATES_FILE` indica: a validade de cada um, depois o assunto dele. Coloque os certificados das suas autoridades certificadoras nesse arquivo em PEM, incluindo os renovados, e deixe todos lerem o arquivo (`chmod 644`). Depois reinicie o OneUptime: `npm stop`, depois `npm start`. O `npm run doctor` também verifica o arquivo.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

O último comando lista os certificados do pacote: a validade de cada um, depois o assunto dele; com `ssl.trustedCaBundle.pem`, coloque-os você mesmo em `ca.pem`; com uma chave diferente de `ca.crt`, indique-a no lugar de `ca\.crt`. Coloque os certificados das suas autoridades certificadoras no pacote em PEM, incluindo os renovados. Depois execute `helm upgrade`, e reinicie os pods do OneUptime quando o pacote for um ConfigMap ou Secret seu: eles o leem ao iniciar.
:::

[Confiar na sua própria autoridade certificadora](/docs/self-hosted/private-network-access#confiar-na-sua-própria-autoridade-certificadora) tem cada passo.

## Configurações, licença e mensagens

### Configuração de ambiente

Uma configuração que o OneUptime leu ao iniciar tem um valor que ele não consegue usar, então ele voltou ao padrão. A descoberta indica cada configuração.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Corrija o valor no `config.env`: um número onde se espera um número, `true` ou `false` para um interruptor. Depois execute `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Corrija o valor nos seus values do Helm, depois execute `helm upgrade`.
:::

### Migração de inicialização

Toda vez que o OneUptime inicia, e em cada Job de migração no Kubernetes, as migrações de inicialização dele aplicam o que o ambiente define, como o provedor de LLM de `GLOBAL_LLM_PROVIDER_*`. Uma que falha é pulada para que o OneUptime ainda inicie, e o que ela aplicaria não foi aplicado. O erro dela, na página **Migrações** da Integridade do OneUptime e no log, indica o que corrigir, na maioria das vezes uma configuração. A descoberta some quando a migração roda sem falhar.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Corrija a configuração no `config.env`, depois execute `npm start`: o OneUptime executa as migrações de inicialização ao iniciar.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Corrija o valor nos seus values do Helm e execute `helm upgrade`, ou, quando nenhum valor muda, reinicie os pods do app: cada um executa as migrações de inicialização ao iniciar.
:::

### Autenticação de dois fatores para administradores principais

Um administrador mestre pode mudar todas as configurações deste servidor e gerenciar todos os projetos e usuários, então uma senha roubada bastaria para tomar o servidor. A descoberta indica cada administrador mestre que entra só com a senha. Cada um deles ativa a autenticação de dois fatores no próprio perfil, no Dashboard, como mostra [Ativar a autenticação de dois fatores](/docs/introduction/your-account#ativar-a-autenticação-de-dois-fatores). Ou ative **Exigir autenticação de dois fatores de todos os administradores mestres** em **Admin Dashboard > Configurações > Autenticação**: cada um deles configura então um app autenticador ou uma chave de segurança no próximo login. Até que todos o tenham feito, a descoberta não nomeia ninguém: diz quantos ainda faltam, e você não precisa fazer nada. Ficam de fora os administradores mestres cujas contas foram criadas pelo login único: o provedor de identidade deles pede o segundo fator.

:::tabs
@tab Docker Compose
O `npm run doctor` indica os administradores mestres que ainda entram só com a senha. Execute-o de novo quando eles tiverem ativado a autenticação de dois fatores:

```bash
npm run doctor
```
@tab Kubernetes
O `helm test` indica os administradores mestres que ainda entram só com a senha. Execute-o de novo quando eles tiverem ativado a autenticação de dois fatores:

```bash
helm test my-oneuptime --logs
```
:::

### Licença Enterprise

A licença Enterprise expirou ou não é válida, então os recursos da Enterprise Edition ficam restritos. Abra **Configurações > Licença** no Admin Dashboard para vê-la, e renove-a ou substitua-a ali. Os recursos da Community continuam funcionando.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Canal de mensagens

As notificações por um dos canais de mensagens do servidor, como WhatsApp ou Telegram, estão falhando, com o erro que a descoberta indica. Verifique as credenciais do canal na página dele em **Configurações** no Admin Dashboard, e envie uma mensagem de teste dali.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Canal personalizado

Os acionamentos por um dos canais personalizados do servidor não passam desde o horário que a descoberta indica. O **Status** do canal, em **Configurações > Canais personalizados** no Admin Dashboard, diz por quê: o status que o serviço dele respondeu, ou que o serviço não respondeu a tempo, recusou a conexão, tem um nome de host que não é encontrado, ou um certificado TLS que o OneUptime recusa. Corrija o serviço, depois selecione **Enviar teste** ali: o próximo acionamento ou teste que passar limpa a descoberta. Veja [Quando um canal para de entregar](/docs/self-hosted/custom-notification-channels#quando-um-canal-para-de-entregar).

Para ver se o OneUptime alcança o serviço, pergunte a partir do próprio servidor do OneUptime. Qualquer status HTTP, até um status de erro, significa que alcança; caso contrário, o erro diz por que não:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack e Microsoft Teams

As configurações dos apps do Slack e do Microsoft Teams são do servidor, então quando um deles para de funcionar, para em todos os projetos ao mesmo tempo. Cada descoberta diz o que está errado, com a correção, e tem um link para o guia do app dela: [Slack](/docs/self-hosted/slack-integration#quando-a-integridade-do-oneuptime-diz-que-o-app-do-slack-não-funciona) ou [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#quando-a-integridade-do-oneuptime-diz-que-o-app-do-microsoft-teams-não-funciona). Copie os valores de novo da página do seu app do Slack em api.slack.com, ou do registro do app no portal do Azure, depois defina-os:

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

Depois execute `npm start`.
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

Depois execute `helm upgrade`.
:::

### As notificações de interrupção não alcançam ninguém

Quando o e-mail deste servidor para de funcionar, o OneUptime não consegue avisar os administradores mestres por e-mail. Ele os avisa por push, em cada dispositivo em que eles entraram no app do OneUptime, ou por SMS, para o número informado no cartão **Notificações de interrupção** em **Integridade do OneUptime** no Admin Dashboard. A descoberta diz que nenhum dos dois chegaria a ninguém: nenhum administrador mestre tem um dispositivo que o push alcança, e nenhum número recebe SMS. Entre no app do OneUptime como administrador mestre, ou informe nesse cartão um número para receber SMS, que passa pelas próprias configurações de SMS do servidor. Depois selecione **Enviar teste** ali: ele diz o que cada forma fez. Veja [Ser avisado quando o e-mail ou as sondas param](/docs/emails/email-providers#ser-avisado-quando-o-e-mail-ou-as-sondas-param).

:::tabs
@tab Docker Compose
O `npm run doctor` diz isso até que o push ou o SMS alcance um administrador mestre:

```bash
npm run doctor
```
@tab Kubernetes
O `helm test` diz isso até que o push ou o SMS alcance um administrador mestre:

```bash
helm test my-oneuptime --logs
```
:::

### Acionamentos de plantão falhando

Acionamentos de plantão não foram entregues na última hora, em todos os projetos: a descoberta diz quantos, e os códigos com que os provedores responderam. **Entrega**, em **Integridade do OneUptime** no Admin Dashboard, lista cada código com o que ele significa, quantos projetos ele afeta e se esses acionamentos passaram pelas configurações do servidor ou pelas de um projeto. Corrija as configurações ou a conta do provedor que o código indica: as do servidor na página delas em **Configurações** no Admin Dashboard, e a conta do Twilio, o servidor SMTP ou a conexão de workspace próprios de um projeto nesse projeto. Cada mensagem, e o que o provedor respondeu, está nos [logs de notificação](/docs/notifications/notification-logs) do projeto dela.

A descoberta some uma hora depois que as falhas param:

:::tabs
@tab Docker Compose
O `npm run doctor` a lista até lá:

```bash
npm run doctor
```
@tab Kubernetes
O `helm test` a lista até lá:

```bash
helm test my-oneuptime --logs
```
:::

### Políticas de plantão que não iniciam

Execuções de políticas de plantão não puderam ser iniciadas na última hora, então não acionaram ninguém: a descoberta diz quantas. Uma execução não inicia quando, por exemplo, o banco de dados estoura o tempo ou a política dela foi excluída um instante antes. O log indica a política de cada execução, o incidente, o alerta ou o episódio para o qual ela era, e o motivo, numa linha com `could not be started`. A aba de plantão desse registro mostra as execuções que iniciaram: acione manualmente qualquer outra pessoa de que ele precise. A descoberta some uma hora depois da última execução que não iniciou.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Leia também `npm run logs -- worker` quando os contêineres `worker` estiverem rodando.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Leia também `kubectl logs deploy/my-oneuptime-worker` com `worker.enabled`.
:::

### Devoluções de e-mail e denúncias de spam

O próprio serviço de e-mail do servidor informou que e-mails demais dos que o servidor enviou nas últimas 24 horas foram devolvidos em definitivo, ou marcados como spam: veja [Ler devoluções e denúncias de spam](/docs/emails/email-providers#ler-devoluções-e-denúncias-de-spam). Os serviços de e-mail revisam uma conta cuja taxa de devolução chega a 5% ou cuja taxa de denúncias passa de 0,1%, e o Amazon SES pode pausar uma com 10% ou 0,5%: então todo e-mail que o servidor envia falha. As duas taxas ficam no cartão **Devoluções e denúncias de spam**, em **Configurações > Notificações > E-mails** no Admin Dashboard.

- Devoluções: **Endereços recusados pelo servidor de e-mail**, na mesma página, lista cada endereço que foi devolvido, e o **Registro de e-mails** de cada projeto marca os e-mails devolvidos. Tire esses endereços dos assinantes das páginas de status e dos métodos de notificação.
- Denúncias de spam: envie e-mails das páginas de status só para os assinantes que pediram por eles, e mantenha o cancelamento da inscrição a um clique.

As taxas contam só os eventos que o servidor aceitou. Uma requisição POST que ele recusou, e um evento que ele não conseguiu salvar, ficam no log do app:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Visto do host e do cluster

O OneUptime verifica a si mesmo por dentro, então não consegue ver um contêiner próprio que reinicia sem parar, o disco do servidor enchendo, ou um pod que nunca inicia. O doctor agendado verifica essas coisas por fora, e informa o que encontra à Integridade do OneUptime: em **Visto do host** no Docker Compose, e em **Visto do cluster** no Kubernetes, cada um com o horário do último relatório dele. Os administradores mestres são avisados uma vez de uma descoberta a corrigir, como são avisados das descobertas do próprio OneUptime. Um relatório contém as palavras e a correção de cada descoberta, e nunca uma linha de log nem uma configuração.

- No Docker Compose, o `npm start` agenda o `npm run doctor -- --report` a cada 15 minutos, com um timer do systemd, ou com uma linha do cron onde não pode usar o systemd. O `DOCTOR_SCHEDULE` no `config.env` diz com que frequência: `5m`, `10m`, `15m`, `30m` ou `1h`, ou `off`.
- No Kubernetes, o CronJob do doctor do chart do Helm roda o `diagnose.sh` no namespace do OneUptime a cada 15 minutos. A Role dele lê ali os pods, os eventos, os Jobs, os Deployments, os volume claims e os autoscalers do OneUptime, e nunca um segredo, um log ou um shell. O `doctor.schedule.everyMinutes` nos seus valores do Helm diz com que frequência, e `doctor.schedule.enabled: false` o desativa.

### Visto do host ou do cluster

Cada descoberta traz o que o doctor encontrou, e a correção dela. Uma verificação que não pôde ser executada aparece abaixo delas, com o motivo e o que fazer. Quando o doctor não conseguiu verificar nada, essa é a descoberta, com o motivo e aquilo de que ele precisa. Execute o doctor para ver cada uma por completo:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Corrija o que ele diz. O próximo relatório deixa de fora o que foi corrigido, e a descoberta some.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Corrija o que ele diz. O próximo relatório do CronJob deixa de fora o que foi corrigido, e a descoberta some.
:::

### Nenhum relatório do doctor agendado

A Integridade do OneUptime avisa quando nenhum relatório chegou durante o dobro do intervalo do agendamento: o que só o host ou o cluster vê não é verificado até que chegue um.

:::tabs
@tab Docker Compose
Veja se o agendamento roda, e por que uma execução não informou nada:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Sem o systemd, `crontab -l` mostra a linha dele, ou `/etc/cron.d/oneuptime-doctor`, como root. O `npm start` restaura o agendamento. Para pará-lo, defina `DOCTOR_SCHEDULE=off` no `config.env` e execute `npm start`.
@tab Kubernetes
Veja as últimas execuções do CronJob, e leia o log de uma delas:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Um Job que falhou diz o motivo no log dele. Enquanto o OneUptime é instalado ou atualizado, uma execução que ainda não o encontra pronto termina sem erro, e a próxima verifica de novo. O Kubernetes exclui um Job que falhou um dia depois que ele termina.

Para pará-lo, defina `doctor.schedule.enabled` como `false` nos seus valores do Helm e execute `helm upgrade`. A Integridade do OneUptime para de esperar pelos relatórios dele 7 dias depois do último.
:::

## Verificações que não puderam ser executadas

O OneUptime diz quando não conseguiu ler o que verifica, em vez de dizer que está tudo bem: os relógios dos armazenamentos de dados dele, se ele recusa telemetria, ou se o `ENCRYPTION_SECRET` é a chave com que o banco de dados foi criptografado. O motivo está no log do app, numa linha que cita `AdminHealth`. Na maioria das vezes, um armazenamento de dados não respondeu: corrija essa descoberta primeiro. Depois escolha **Verificar novamente**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Descobertas com um guia próprio

Estas descobertas têm um link para o guia que as trata, para o Docker Compose e o Kubernetes:

| Descoberta | Guia |
| --- | --- |
| Migrações de banco de dados que falharam ou ainda estão rodando, e uma atualização que parou | [Executar as migrações de novo](/docs/installation/upgrading#executar-as-migrações-de-novo) |
| Trabalhos em segundo plano, workers de fila, trabalhos agendados e as próprias verificações do OneUptime | [Quando nenhum servidor processa as filas](/docs/self-hosted/architecture#quando-nenhum-servidor-processa-as-filas) |
| Trabalhos em segundo plano que continuam falhando | [Quando as tarefas em segundo plano continuam falhando](/docs/self-hosted/architecture#quando-as-tarefas-em-segundo-plano-continuam-falhando) |
| Trabalhos agendados que não rodam, continuam falhando ou são pulados | [Quando uma tarefa agendada para ou continua falhando](/docs/self-hosted/architecture#quando-uma-tarefa-agendada-para-ou-continua-falhando) |
| Reinicializações de processos, memória, event loop e processos ausentes | [Quando um processo continua reiniciando](/docs/self-hosted/architecture#quando-um-processo-continua-reiniciando) |
| Versões misturadas, configurações que diferem entre pods, e a versão de uma sonda global | [Quando partes do OneUptime executam versões ou configurações diferentes](/docs/self-hosted/architecture#quando-partes-do-oneuptime-executam-versões-ou-configurações-diferentes) |
| Runners globais | [Quando um Runner global para de enviar heartbeats](/docs/runbooks/agents#quando-um-runner-global-para-de-enviar-heartbeats) |
| Inserções recusadas pelo ClickHouse, tabelas somente leitura, o Keeper e as inserções distribuídas | [Quando o ClickHouse recusa telemetria](/docs/self-hosted/clickhouse-disk#quando-o-clickhouse-recusa-telemetria) |
| Telemetria além da retenção | [Telemetria além da retenção](/docs/self-hosted/clickhouse-disk#telemetria-além-da-retenção) |
| Disco do ClickHouse com previsão de encher | [Quando ele enche](/docs/self-hosted/clickhouse-disk#quando-ele-enche) |
| Heartbeat | [Monitorar o OneUptime de fora](/docs/installation/docker-compose#monitorar-o-oneuptime-de-fora), no [Kubernetes](/docs/installation/kubernetes#monitorar-o-oneuptime-de-fora) |
| Sem receber dados, e telemetria perdida | [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving) |
| Sondas globais atrasadas, e o agendamento das sondas | [Uma sonda está atrasada](/docs/probe/custom-probe#uma-sonda-está-atrasada) |
| O endereço, e o certificado com que as pessoas o acessam | [Ativar o HTTPS](/docs/installation/self-hosting-guide#ativar-o-https) |
| DNS e rede | [Outras conexões de saída](/docs/self-hosted/private-network-access#outras-conexões-de-saída) |
| Segredo de criptografia | [Quando o ENCRYPTION_SECRET não corresponde ao banco de dados](/docs/self-hosted/secrets#quando-o-encryption_secret-não-corresponde-ao-banco-de-dados), e [Rotacionar o ENCRYPTION_SECRET](/docs/self-hosted/secrets#rotacionar-o-encryption_secret) para o que vinha com o OneUptime |
| Registro de sondas globais | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Chave do cluster | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Senhas dos armazenamentos de dados | [Senhas dos armazenamentos de dados](/docs/self-hosted/secrets#senhas-dos-armazenamentos-de-dados) |
| E-mail recebido | [Configure o OneUptime](/docs/self-hosted/sendgrid-inbound-email#configure-o-oneuptime) |
| Callbacks do Twilio recusados | [3. Configure o acesso à rede](/docs/self-hosted/twilio-integration#3-configure-o-acesso-à-rede) |
| Callbacks do Twilio que não chegam a este servidor | [Publicar callbacks a partir de uma implantação privada](/docs/self-hosted/twilio-integration#publicar-callbacks-a-partir-de-uma-implantação-privada) |
| Chart do Helm, no Kubernetes | [O que o chart avisa](/docs/installation/kubernetes#o-que-o-chart-avisa) |
| Gravações de telemetria | [Configurações cujo padrão mudou](/docs/installation/upgrading#configurações-cujo-padrão-mudou) |
| Versão, uma atualização em andamento e um banco de dados que uma versão mais nova migrou | [Atualização](/docs/installation/upgrading), no início rápido independente [Atualizar o início rápido](/docs/installation/docker-compose#atualizar-o-início-rápido) |
| Versões dos armazenamentos de dados: mais antigas do que o OneUptime suporta, no fim da vida útil, ou mais novas do que aquelas com que o OneUptime é testado | [Versões dos armazenamentos de dados](/docs/installation/upgrading#versões-dos-armazenamentos-de-dados) |

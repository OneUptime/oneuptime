# Recuperação de desastres

O que você perde com um disco, um volume ou um servidor inteiro, quantos dados cada forma de fazer backup pode perder, quanto tempo uma restauração leva, e como verificar se os seus backups se restauram antes de precisar deles. Os comandos são os do OneUptime 18.4, dos scripts dele e do chart do Helm dele.

:::cards
- [O que cada volume guarda](#o-que-cada-volume-guarda): O que perdê-lo custa, como recuperar e se o OneUptime avisa você.
- [Quanto um backup pode perder](#quanto-um-backup-pode-perder): O ponto de recuperação e um tempo de recuperação indicativo de cada forma de fazer backup.
- [Ensaiar uma restauração](#ensaiar-uma-restauração): Restaure um backup onde ele não substitui nada, verifique-o e cronometre-o.
- [Guarde isto fora do servidor](#guarde-isto-fora-do-servidor): Os backups, as chaves e a licença.
- [Quando ativar o VALKEY_APPEND_ONLY](#quando-ativar-o-valkey_append_only): Raramente, e só onde um Valkey está em execução. Um reinício dele não perde nenhum trabalho na fila.
:::

## O que cada volume guarda

O OneUptime guarda os dados dele em dois armazenamentos de dados. O PostgreSQL guarda tudo o que você configura: perca-o sem um backup, e você recomeça do zero. O ClickHouse guarda a telemetria, sem a qual o OneUptime consegue rodar. Onde também há um Valkey em execução, como no Kubernetes, ele guarda caches, contadores e bloqueios, que o OneUptime recria.

### Volumes no Docker Compose

O Docker Compose guarda cada armazenamento de dados em um volume do Docker com o nome do projeto: `oneuptime_` e o nome do volume, a menos que você tenha mudado `COMPOSE_PROJECT_NAME`. `docker volume ls` os lista.

| Volume | O que guarda | O que perdê-lo custa | Como recuperar | O OneUptime avisa você? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Tudo o que você configura: projetos, monitores, incidentes, políticas de plantão, páginas de status, usuários, arquivos enviados e as configurações do próprio servidor. | Tudo. O OneUptime recomeça como um servidor novo, sem nenhuma conta. | Restaure o último backup com `npm run restore` (veja [Backup e restauração](/docs/installation/docker-compose#backup-e-restauração)), ou o da Enterprise Edition (veja [Restaurar um backup](/docs/installation/backups#restaurar-um-backup)). | Não: ele mostra a página de cadastro, como um servidor novo faz. Enquanto o PostgreSQL não responde, a **Integridade do OneUptime** lista **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Os dados do PostgreSQL 17, depois que o `npm run upgrade-postgres` moveu para lá tudo o que o `oneuptime_postgres` guardava: o `config.env` então diz `POSTGRES_VOLUME=postgres-17`. | Tudo, como perder o `oneuptime_postgres` custaria antes da mudança. Até você remover o `oneuptime_postgres`, ele guarda os dados de antes da mudança, sem o que foi gravado depois. | Restaure o último backup com `npm run restore`, como para o `oneuptime_postgres`. | Não, como para o `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Logs, métricas, traces, exceções e logs de monitores, e os registros das tabelas do ClickHouse Keeper, de que o ClickHouse precisa para gravar nelas. | O histórico da telemetria. O OneUptime cria tabelas vazias quando inicia, e guarda a telemetria nova daí em diante. | Restaure um backup do ClickHouse (veja [Restaurar o ClickHouse no novo servidor](/docs/installation/move#restaurar-o-clickhouse-no-novo-servidor)), ou comece com tabelas vazias. | Não. Enquanto o ClickHouse não responde: **ClickHouse** (`clickhouse`). Quando o disco dele enche: **Disco do ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | Nada, a menos que um Valkey esteja em execução, com `ha` em `COMPOSE_PROFILES`, e `VALKEY_APPEND_ONLY=yes`: nesse caso, o cache do OneUptime. | No máximo contadores como os dos limites de taxa: os jobs que esperam para ser executados, e tudo o mais que não pode ser perdido, estão no PostgreSQL. | Nada a restaurar. O OneUptime preenche o cache novamente. | Não. Enquanto o Valkey não responde: **Valkey** (`valkey`). Quando ele não consegue gravar no volume: **Persistência do Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | As assinaturas de malware do ClamAV, quando `COMPOSE_PROFILES=clamav` o executa. | Um novo download das assinaturas. Os envios de arquivos são recusados até o ClamAV responder. | Nada a restaurar: o ClamAV as baixa quando inicia. | Não. |
| `oneuptime_sip-voice-gateway-voices` | As vozes do Piper colocadas nele para o SIP Voice Gateway, quando `COMPOSE_PROFILES=sip-voice-gateway` o executa. | Essas vozes. O gateway fala as chamadas com o eSpeak-NG, que a imagem dele traz, até que sejam colocadas nele de novo. | Coloque nele de novo os arquivos `.onnx` do Piper e os arquivos `.onnx.json` deles (veja [SMS e chamadas em rede isolada](/docs/self-hosted/air-gapped-sms-and-calls)). | Não. |
| `oneuptime_telemetry-wal` | Os logs, as métricas e os traces que o app aceitou e ainda não gravou no ClickHouse, os de cada contêiner do app em uma pasta própria. Fica vazio, exceto enquanto o ClickHouse está fora do ar ou ocupado. | Essa telemetria, embora quem a enviou tenha sido informado de que ela foi recebida. Enquanto o ClickHouse responde, nada: o app grava no ClickHouse em segundos o que aceita. | Nada a restaurar: o Docker cria o volume de novo no próximo `npm start`. Um contêiner que inicia grava no ClickHouse o que os contêineres que pararam deixaram nele. | Não. Enquanto o ClickHouse não responde: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | A chave pela qual `probe-1` e `browser-runner` se reconhecem, criada de novo a cada início. | Nada. | Nada a restaurar. | Não. |

Sem o Valkey, o `app` guarda na própria memória o que o Valkey guardaria. Ele grava isso no PostgreSQL quando para, então nada se perde ao reiniciar ou atualizar o OneUptime. Se ele for encerrado à força ou o servidor falhar, todos que ele ia acionar ainda são acionados: só se perdem os últimos segundos de algumas contagens, e quem estava entrando naquele momento começa de novo. Se depois você der um Valkey ao OneUptime, ou voltar a desativá-lo, as contagens vão junto, e o que não pode se perder continua no PostgreSQL.

Duas coisas na pasta `oneuptime` importam tanto quanto:

- **`config.env`** guarda o `ENCRYPTION_SECRET` e as outras chaves, a menos que o OneUptime leia uma delas de um arquivo, como o que `ENCRYPTION_SECRET_FILE` nomeia: esse arquivo importa tanto quanto. O OneUptime não inicia em um banco de dados criptografado com outro `ENCRYPTION_SECRET`, e o log dele e o `npm run doctor` dizem por quê. Em um banco de dados de antes de o OneUptime verificar a chave dele, ele inicia, as credenciais que ele armazena são lidas como vazias, os logins com senha falham, e a **Integridade do OneUptime** lista **Segredo de criptografia** (`encryption-secret-mismatch`). Veja [Segredos](/docs/self-hosted/secrets).
- **`Backups`** guarda os backups que o `npm run backup` faz. Um disco que falha os leva junto, a menos que eles tenham sido copiados para fora do servidor.

### Volumes no Kubernetes

O chart guarda cada armazenamento de dados em um PersistentVolumeClaim, em que `<release>` é o nome do seu release. `kubectl get pvc -n <namespace>` os lista.

| Volume | O que guarda | O que perdê-lo custa | Como recuperar | O OneUptime avisa você? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | O PostgreSQL embutido: tudo o que você configura, como no Docker Compose. | Tudo. O OneUptime recomeça como um servidor novo, sem nenhuma conta. | Restaure o último backup: o snapshot do volume na sua nuvem, um dump (veja [Restaurar o PostgreSQL embutido a partir de um dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), ou o backup da Enterprise Edition (veja [Restaurar um backup](/docs/installation/backups#restaurar-um-backup)). | Não, como no Docker Compose. Enquanto o PostgreSQL não responde: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | O ClickHouse embutido: a telemetria, e os registros das tabelas do Keeper dele. | O histórico da telemetria. | Restaure um backup do ClickHouse: o da Enterprise Edition, ou o do próprio ClickHouse (veja [Restaurar o ClickHouse no Kubernetes](/docs/installation/move#restaurar-o-clickhouse-no-kubernetes)). Ou comece com tabelas vazias, que o Job de migração cria no próximo `helm upgrade`. | Não. Enquanto o ClickHouse não responde: **ClickHouse** (`clickhouse`). Quando o disco dele enche: **Disco do ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Somente com `valkey.master.persistence.enabled`: o cache do OneUptime. | No máximo contadores como os dos limites de taxa: os jobs que esperam para ser executados, e tudo o mais que não pode ser perdido, estão no PostgreSQL. | Nada a restaurar. | Não. Enquanto ele não responde: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Com o CloudNativePG: uma cópia do PostgreSQL para cada instância. | Um: nada, já que os outros guardam os mesmos dados. Perder o do primário pode perder as últimas gravações que os standbys ainda não tinham recebido. Todos: tudo. | Um: o CloudNativePG reconstrói a instância a partir das outras. Todos: restaure um snapshot de volume (veja [Restaurar o cluster CloudNativePG a partir de um snapshot de volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Não. Enquanto o PostgreSQL não responde: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, um para cada réplica do ClickHouse | Com o operador Altinity: uma cópia da telemetria para cada réplica. | Um: nada, enquanto a outra réplica guarda os mesmos dados. Todos: o histórico da telemetria. | Um: depois que a réplica rodar em um volume novo, verifique em **Integridade do OneUptime > ClickHouse** se ela alcançou a outra. Todos: como para o ClickHouse embutido. | **Integridade do OneUptime > ClickHouse** lista uma réplica atrasada ou ausente (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Com o operador Altinity: o ClickHouse Keeper, que guarda os registros das tabelas replicadas. | Um: nada, já que os outros dois ainda concordam. Mais de um: as tabelas do ClickHouse podem ficar somente leitura, e a telemetria nova não é salva. | Um: o novo alcança os outros dois. Mais de um: depois que o Keeper rodar, execute [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) em cada tabela somente leitura. | **Integridade do OneUptime > ClickHouse** mostra as réplicas somente leitura e a conexão com o Keeper (Enterprise Edition). |

As chaves não ficam em um volume: o chart as guarda no Secret `<release>-secrets`, a menos que você as defina nos seus values. `helm uninstall` deixa esse Secret e os volumes no lugar, e excluir o namespace exclui os dois. Guarde uma cópia das chaves fora do cluster: veja [Guardar as suas chaves](/docs/installation/kubernetes#guardar-as-suas-chaves).

A telemetria que os pods do app e da ingestão aceitaram e ainda não gravaram no ClickHouse também não está em nenhum volume: os pods de um Deployment não guardam disco. Quando um pod para enquanto o ClickHouse está fora do ar, ele passa essas linhas a outro pod do seu Deployment, que as guarda no próprio log e as grava no ClickHouse assim que consegue. Um pod que para sem nenhum outro em execução, ou que é parado antes de terminar, perde essas linhas.

## Quanto um backup pode perder

Uma restauração traz de volta o momento em que o backup dela foi feito, e perde o que foi gravado depois: o tempo entre dois backups é o quanto você pode perder, o seu ponto de recuperação. Quanto tempo uma restauração leva, o seu tempo de recuperação, depende do tamanho dos dados e dos seus discos.

| Como você faz backup | Ponto de recuperação: o que uma restauração pode perder | Tempo de recuperação, indicativo |
| --- | --- | --- |
| `npm run backup`, toda noite (Docker Compose) | Até um dia: ele roda às 03:00, no horário deste servidor (`BACKUP_AT`). Só o PostgreSQL, a menos que você também faça backup do ClickHouse. Quando o servidor se perde, só sobram os backups copiados para fora dele. | A cópia de volta, a restauração do PostgreSQL (abaixo) e alguns minutos para parar o OneUptime e iniciá-lo de novo. |
| Os backups da Enterprise Edition | Até o tempo entre dois backups, de uma hora a uma semana (**Com que frequência**), e o tempo que um backup leva. | O download do backup do seu armazenamento, a restauração do PostgreSQL (abaixo) e a restauração do ClickHouse, que copia o backup dele de volta. |
| Os snapshots de volume do CloudNativePG (Kubernetes) | Até o tempo entre dois snapshots: um dia com o agendamento de [Fazer backup dos seus dados](/docs/installation/kubernetes#fazer-backup-dos-seus-dados). Só o PostgreSQL. | Normalmente minutos, seja qual for o tamanho: o volume do novo cluster é criado a partir do snapshot. |
| Os snapshots dos volumes na sua nuvem | Até o tempo entre dois snapshots. | Normalmente minutos, seja qual for o tamanho: cada volume é criado a partir do snapshot dele. |
| Um dump do PostgreSQL embutido no chart, feito à mão | Tudo desde a última vez que você fez um. | A cópia de volta, a restauração do PostgreSQL (abaixo) e o tempo para parar o OneUptime e iniciá-lo de novo. |

Para ter uma ideia, com o `pg_restore` em um único job, como o `npm run restore` o executa, em um servidor de nuvem ocupado com armazenamento SSD e PostgreSQL 15: as 1.200 tabelas do OneUptime e os 4.900 índices delas, sem nenhuma linha, levaram um minuto e meio, e uma tabela de 2,5 GB com três índices, um dump de 370 MB, levou um minuto. Então conte alguns minutos, e cerca de meio minuto a mais para cada GB de banco de dados. Tabelas com muitos índices, e discos mais lentos, levam mais tempo. Em algumas nuvens, um volume criado a partir de um snapshot lê devagar no começo, até que os dados dele tenham sido buscados no snapshot. Os seus próprios números vêm de um ensaio: veja [Ensaiar uma restauração](#ensaiar-uma-restauração).

### Sem recuperação para um ponto no tempo

Nenhuma edição do OneUptime tem recuperação para um ponto no tempo. Cada forma acima traz de volta o momento em que o backup ou o snapshot foi feito, nunca um momento entre dois. Para restaurar o PostgreSQL em qualquer momento, o write-ahead log dele precisa ser arquivado à medida que é gravado, o que o OneUptime não configura:

- **Um PostgreSQL seu**, com o [pgBackRest](https://pgbackrest.org) ou o [WAL-G](https://github.com/wal-g/wal-g) arquivando o write-ahead log dele em um armazenamento fora do servidor dele.
- **Um PostgreSQL gerenciado**, como o Amazon RDS, o Google Cloud SQL ou o Azure Database for PostgreSQL, que mantém a recuperação para um ponto no tempo por quantos dias você escolher. Veja [Para um PostgreSQL gerenciado](/docs/installation/move#para-um-postgresql-gerenciado).
- **O CloudNativePG com o [plugin Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**, que arquiva o write-ahead log em armazenamento de objetos. O chart não o configura.

O ClickHouse também não tem recuperação para um ponto no tempo: um backup do ClickHouse é o momento em que ele foi feito.

### O PostgreSQL e o ClickHouse têm backup em momentos diferentes

O `npm run backup` e a Enterprise Edition fazem backup primeiro do PostgreSQL, depois do ClickHouse. O backup do PostgreSQL é o momento em que o dump dele começou. O backup do ClickHouse começa quando o dump termina, e é cada tabela como estava quando o ClickHouse a leu. Então o ClickHouse guarda um pouco mais: a telemetria e os logs de monitores dos minutos que o dump levou: meio minuto para a tabela de 2,5 GB acima. Os snapshots de dois volumes estão tão distantes quanto os momentos em que foram feitos, a menos que o seu armazenamento os faça juntos. O Docker Compose normalmente guarda os dois volumes em um único disco, e um snapshot desse disco pega os dois em um só momento.

Restaurados juntos, os dois ainda funcionam juntos: a telemetria desses minutos pode nomear monitores, incidentes ou serviços que o PostgreSQL restaurado não tem. Restaure só o PostgreSQL, e o ClickHouse guarda a telemetria gravada desde o backup, de monitores e serviços que podem não existir mais.

## Ensaiar uma restauração

Enquanto um backup não tiver sido restaurado, você não sabe se ele pode ser. Restaure um onde ele não substitui nada, verifique o que ele guarda e cronometre-o: esse tempo é a maior parte do seu tempo de recuperação. Faça isso assim que os seus backups rodarem, depois de cada atualização de versão principal e a cada poucos meses.

### Ensaiar no Docker Compose

O `npm run restore` restaura em um banco de dados de outro nome enquanto o OneUptime continua rodando no dele. Execute-o sem `--with-clickhouse`, que substituiria as tabelas do ClickHouse. Entre os ensaios, `npm run backup -- --verify`, ou `BACKUP_VERIFY=weekly` no `config.env`, restaura o dump em um PostgreSQL temporário e diz se ele se restaura: veja [Verificar se um backup se restaura](/docs/installation/docker-compose#verifique-se-um-backup-se-restaura).

:::steps
#### Aponte a restauração para um banco de dados temporário

No `config.env`, defina `DATABASE_RESTORE_NAME` como um banco de dados que não existe:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Restaure nele o backup mais recente

```bash
time npm run restore
```

Antes de ele perguntar, verifique se ele nomeia `oneuptimedb_rehearsal` como o banco de dados de destino. Ele verifica se o `ENCRYPTION_SECRET` no `config.env` é a chave com que o backup foi feito (com `ENCRYPTION_SECRET_FILE` definido, ele não consegue, e diz isso), restaura o backup em `oneuptimedb_rehearsal` e deixa o OneUptime rodando. Para ensaiar a cópia que saiu do servidor, coloque-a primeiro na pasta `Backups`, e nomeie-a: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Verifique o que o banco de dados temporário guarda

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

As contagens são as do dia em que o backup foi feito.

#### Exclua o banco de dados temporário

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Depois volte `DATABASE_RESTORE_NAME` no `config.env` para `oneuptimedb`, ou para o seu `DATABASE_NAME` se você o mudou.
:::

Uma vez por ano, ensaie a perda do servidor inteiro: em outro servidor, siga [Do Docker Compose para o Docker Compose](/docs/installation/move#do-docker-compose-para-o-docker-compose) só com o que você guarda fora do servidor.

### Ensaiar os backups da Enterprise Edition

Ensaie em uma instalação de staging, nunca em produção: uma restauração substitui os dados da instalação em que roda. O staging restaura o backup a partir de um armazenamento próprio, então mantém as próprias configurações de backup e nunca faz backup no seu armazenamento de produção. Entre os ensaios, o [teste de restauração](/docs/installation/backups#testes-de-restauração) semanal restaura o backup mais recente em bancos de dados temporários ao lado dos que estão em uso, e a Configuração do servidor mostra quando um passou pela última vez.

:::steps
#### Copie um backup para um armazenamento próprio

Escolha um backup na produção, como o mais recente em **Configurações → Backups**, e copie a pasta dele, `oneuptime/backups/<backup>/` com tudo o que há nela, do seu destino para um bucket ou contêiner que não é usado para mais nada, no mesmo caminho. A instalação de staging então lê e grava ali, nunca nos seus backups de produção.

#### Instale um OneUptime de staging

Instale a Enterprise Edition em outro servidor ou cluster, na versão que fez o backup ou em uma mais nova, com o `ENCRYPTION_SECRET` da produção (veja [Mover o OneUptime](/docs/installation/move)). Uma restauração não precisa de licença, então uma instalação nova, no período de teste dela, consegue restaurar.

#### Restaure o backup no staging

Em **Configurações → Backups** no staging, configure o bucket próprio dele como destino. O backup aparece listado ali: restaure-o como diz [Restaurar um backup](/docs/installation/backups#restaurar-um-backup), e anote quanto tempo leva.

#### Verifique o staging e depois remova-o

Entre com uma conta da produção, encontre os seus monitores e abra a **Integridade do OneUptime**: ela não lista nenhuma descoberta **Segredo de criptografia**. A restauração manteve as próprias configurações de backup do staging, então o staging nunca fez backup no seu armazenamento de produção. Desinstale-o e exclua o bucket dele.
:::

### Ensaiar no Kubernetes

- **O PostgreSQL embutido:** restaure um dump em um banco de dados novo ao lado do banco do OneUptime, que continua rodando: execute as etapas 2 e 3 de [Restaurar o PostgreSQL embutido a partir de um dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), verifique as linhas e depois exclua o banco de dados novo.
- **CloudNativePG:** restaure um snapshot de volume em um cluster próprio, ao lado do cluster do OneUptime: execute as etapas 1 e 2 de [Restaurar o cluster CloudNativePG a partir de um snapshot de volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), compare os dados dele com os do OneUptime e depois exclua esse cluster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Guarde isto fora do servidor

Uma cópia no próprio disco do servidor se perde com esse disco. Guarde isto em outro lugar, como outra região ou outra conta de nuvem:

- **Os backups.** No Docker Compose, `BACKUP_OFFSITE_DESTINATION` copia cada um para fora do servidor: veja [Copie os backups para fora do servidor](/docs/installation/docker-compose#copie-os-backups-para-fora-do-servidor). A Enterprise Edition grava os backups dela no armazenamento que você escolhe: escolha um armazenamento que não esteja no mesmo servidor ou cluster. Guarde os snapshots da sua nuvem em outra região ou conta, onde a sua nuvem permitir.
- **As chaves.** No Docker Compose, o `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` o copia ao lado de cada backup, criptografado com uma frase secreta que você guarda em outro lugar, como um gerenciador de senhas. Uma chave que o OneUptime lê de um arquivo (veja [Ler segredos de arquivos](/docs/self-hosted/hardening#ler-segredos-de-arquivos)) não está nessa cópia: guarde o arquivo também. No Kubernetes, os seus values e o Secret `<release>-secrets`: veja [Copiar os values e as chaves](/docs/installation/move#copiar-os-values-e-as-chaves). Sem o `ENCRYPTION_SECRET`, o OneUptime não inicia em um banco de dados restaurado.
- **O destino dos backups.** Na Enterprise Edition, o bucket, a região ou o endpoint dele, e uma chave que possa lê-lo. O OneUptime os guarda no banco de dados que os backups restauram, então uma instalação nova precisa deles de outro lugar para encontrar os backups.
- **A licença.** Guarde a sua chave de licença: um banco de dados restaurado traz a licença dele de volta, e um novo, vazio, precisa da chave para ativar. Um token de licença offline só funciona na instalação para a qual foi emitido. Veja [Licenciamento](/docs/self-hosted/enterprise#licenciamento).

### Continuidade da licença Enterprise offline em uma recuperação de desastres

O `instanceId` de uma instalação Enterprise fica no PostgreSQL (`GlobalConfig`), e cada token de licença offline assinado está vinculado a esse `instanceId`:

- Restauração a frio (backup ou snapshot do PostgreSQL): restaurar o PostgreSQL em um servidor ou cluster substituto restaura o `instanceId` original. O token de licença offline de produção (seja restaurado no PostgreSQL ou montado por `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) continua válido logo depois da restauração.
- Warm standby (banco de dados PostgreSQL separado e vazio): um standby inicializado do zero gera um `instanceId` diferente. Dê a um warm standby um token offline próprio se ele estiver em execução antes do failover, ou aponte-o para uma cópia replicada ou restaurada do PostgreSQL de produção, para que ele herde o `instanceId` da produção ao ser promovido.
- Veja [Licenciamento offline declarativo com GitOps](/docs/self-hosted/enterprise#licenciamento-offline-declarativo-com-gitops) para a rotação do Secret do Kubernetes e os tokens de não produção.

## Quando ativar o VALKEY_APPEND_ONLY

Raramente, e só onde um Valkey está em execução: no Kubernetes, ou no Docker Compose com `ha` em `COMPOSE_PROFILES`. Sem um, a configuração não faz nada. O Valkey guarda o cache do OneUptime, além de contadores e bloqueios de curta duração. Como vem de fábrica, ele não guarda nada em disco; portanto, um reinício, por uma reinicialização do servidor, uma atualização da sua imagem ou uma falha, o esvazia, e o OneUptime o preenche novamente aos poucos. Os jobs que esperam para ser executados estão no PostgreSQL, então nenhum se perde.

Ative-o para manter os contadores, como os dos limites de taxa, após um reinício. No Docker Compose, defina-o em `config.env` e depois execute `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

O Valkey passa então a gravar um arquivo somente de acréscimo no seu volume, com no máximo um segundo de atraso, que ocupa espaço em disco até cerca de `VALKEY_MAX_MEMORY`, e memória para a cópia que faz quando regrava o arquivo. No Kubernetes, `valkey.master.persistence.enabled: true` faz o mesmo.

Quando o Valkey não consegue gravar o arquivo dele, a **Integridade do OneUptime** lista **Persistência do Valkey** (`valkey-persistence-failed`).

## Próximos passos

:::cards
- [Backup e restauração](/docs/installation/docker-compose#backup-e-restauração): `npm run backup` e `npm run restore` no Docker Compose.
- [Backups](/docs/installation/backups): Os backups da Enterprise Edition, agendados, em um armazenamento seu.
- [Mover o OneUptime](/docs/installation/move): Restaure uma instalação em um servidor ou cluster novo.
:::

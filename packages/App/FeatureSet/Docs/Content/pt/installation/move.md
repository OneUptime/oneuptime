# Mover o OneUptime

Mova um OneUptime auto-hospedado, com os usuários, monitores, incidentes, credenciais guardadas e sondas dele, para um novo servidor Docker Compose, do Docker Compose para o Kubernetes, para um novo cluster Kubernetes, ou do PostgreSQL incluído para um que o seu provedor de nuvem roda. Os comandos são os do OneUptime 18.4, dos scripts dele e do chart do Helm dele.

:::cards
- [Antes de mover](#antes-de-mover): A ordem que toda mudança segue, e por quê.
- [Do Docker Compose para o Docker Compose](#do-docker-compose-para-o-docker-compose): A mesma instalação num novo servidor.
- [Do Docker Compose para o Kubernetes](#do-docker-compose-para-o-kubernetes): Do `config.env` para o chart do Helm.
- [Do Kubernetes para o Kubernetes](#do-kubernetes-para-o-kubernetes): Uma release num novo cluster.
- [Para um PostgreSQL gerenciado](#para-um-postgresql-gerenciado): Amazon RDS, Cloud SQL ou Azure Database for PostgreSQL no lugar do incluído.
- [Configurações e values do chart](#configurações-e-values-do-chart): Em qual value do chart cada configuração do `config.env` se transforma.
:::

## Antes de mover

Toda mudança segue os mesmos passos, nesta ordem:

1. **As chaves primeiro.** Dê à nova instalação o `ENCRYPTION_SECRET` e as outras chaves da antiga antes que ela inicie pela primeira vez. O OneUptime criptografa as credenciais que guarda com o `ENCRYPTION_SECRET`, e não inicia num banco de dados criptografado com outra chave. O PostgreSQL só aceita a senha quando cria o banco de dados, e uma sonda só mantém os monitores dela com a própria chave.
2. **A mesma versão nas duas.** Atualize primeiro a instalação antiga, depois instale essa versão na nova. Um backup também se restaura numa versão mais nova, mas uma mudança e uma atualização ao mesmo tempo deixam duas causas para um mesmo problema.
3. **Faça backup com o OneUptime parado.** Pare o OneUptime, mantenha os bancos de dados dele rodando, e faça o backup deles: nada é gravado depois do backup.
4. **Restaure num banco de dados vazio.** O banco de dados da nova instalação nunca teve o OneUptime iniciado nele.
5. **Mova o ClickHouse, ou comece sem a sua telemetria.** O ClickHouse guarda os seus logs, traces e métricas. O `BACKUP` e o `RESTORE` dele os movem. Pule os dois, e a nova instalação começa sem nenhum deles.
6. **Inicie, e verifique.** O OneUptime só inicia quando o `ENCRYPTION_SECRET` é a chave com que os dados dele foram criptografados. Entre, encontre os seus monitores, e abra **Integridade do OneUptime** no Admin Dashboard: ela não lista nada a corrigir.
7. **Mude o DNS, e aponte as suas sondas para a nova instalação.** Mantenha a antiga parada: duas instalações com os mesmos dados acionam, ambas, a sua equipe.

Onde um Valkey está em execução, como no Kubernetes, ele guarda caches, contadores, bloqueios e as aprovações de workflows que ninguém respondeu ainda, e nada nele é movido: faça com que essas aprovações sejam respondidas antes. Sem um, como no Docker Compose, as aprovações estão no PostgreSQL e são movidas com ele. Mantenha a instalação antiga, os volumes e os backups dela até que a nova tenha rodado como você espera por alguns dias.

Na Enterprise Edition, os backups que o Admin Dashboard faz se restauram na nova instalação, no Docker Compose ou no Kubernetes, então eles também movem uma instalação do Docker Compose para o chart do Helm: veja [Mudar para um novo servidor](/docs/installation/backups#mudar-para-um-novo-servidor). O primeiro passo dele é o primeiro passo desta página: as chaves.

## Do Docker Compose para o Docker Compose

Execute cada comando na pasta `oneuptime` do servidor que ele indica.

:::steps
### Copiar o config.env para o novo servidor

No novo servidor, clone o branch release, como faz [Instalar o OneUptime](/docs/installation/docker-compose#instalar-o-oneuptime), e copie o `config.env` do servidor antigo para a nova pasta. Coloque o endereço e a pasta do seu servidor antigo no lugar de `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Não execute `npm start` ainda: a primeira inicialização cria os bancos de dados, com as senhas do `config.env`. Mantenha o `HOST` como está: os links nos e-mails, as páginas de status, as sondas e os agentes, todos o usam. Uma chave que o OneUptime lê de um arquivo (veja [Ler segredos de arquivos](/docs/self-hosted/hardening#ler-segredos-de-arquivos)) não está no `config.env`: copie esse arquivo e o seu `docker-compose.override.yml` também, para os mesmos caminhos.

### Atualizar o servidor antigo

Atualize o servidor antigo para a versão mais recente, como diz [Atualizar o OneUptime](/docs/installation/docker-compose#atualizar-o-oneuptime), para que os dois rodem a mesma versão:

```bash
git checkout release
npm run update
```

Depois verifique se a versão que o servidor antigo roda é a que a nova pasta contém:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Execute a primeira linha em qualquer lugar, com o seu endereço, e a segunda na pasta `oneuptime` do novo servidor.

### Parar o servidor antigo e fazer o backup dele

No servidor antigo, pare o OneUptime, inicie só o PostgreSQL e o ClickHouse, e faça o backup deles:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

O `npm run backup` grava o backup do PostgreSQL em `Backups/db-<date>T<time>Z-v<version>.backup`, e faz o ClickHouse gravar o dele, `move`, no volume dele. A última linha copia isso para a pasta `move-clickhouse`. O backup do ClickHouse precisa de espaço para os dados dele duas vezes: no volume dele, e em `move-clickhouse`. Para deixar a sua telemetria para trás, execute só `npm run backup`, e pule [Restaurar o ClickHouse no novo servidor](#restaurar-o-clickhouse-no-novo-servidor).

Depois pare também os bancos de dados do servidor antigo:

```bash
npm stop
```

### Copiar os backups para o novo servidor

A partir do servidor antigo:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Iniciar os bancos de dados do novo servidor

No novo servidor, inicie só o PostgreSQL e o ClickHouse. O PostgreSQL cria o banco de dados dele com a senha do `config.env`, e o banco de dados fica vazio:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Restaurar o ClickHouse no novo servidor

Copie o backup do ClickHouse para o volume dele, torne o ClickHouse dono dele, e restaure-o:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

A última linha imprime o id da restauração e `RESTORED`. `oneuptime` é o `CLICKHOUSE_DATABASE` do `config.env`: coloque o seu no lugar dele se você o mudou. O ClickHouse vem antes do PostgreSQL porque o OneUptime inicia assim que o PostgreSQL é restaurado, com o `npm start` abaixo.

### Restaurar o PostgreSQL no novo servidor

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

O `npm run restore` verifica se o `ENCRYPTION_SECRET` é a chave com que o backup foi criptografado, e para se não for. Ele restaura o backup num novo banco de dados, atualiza-o para esta versão, e o coloca no lugar do vazio. `--no-safety-backup` deixa de fora um backup do banco de dados vazio. O OneUptime não estava rodando, então a restauração deixa a inicialização para o `npm start`, que termina com **OneUptime is up!** Veja [Backup e restauração](/docs/installation/docker-compose#backup-e-restauração) para o que a restauração faz em cada passo.

### Verificar o novo servidor

O OneUptime iniciou, então o `ENCRYPTION_SECRET` é a chave com que os seus dados foram criptografados: o OneUptime não inicia num banco de dados criptografado com outra. Entre com uma conta do servidor antigo, e encontre os seus projetos, monitores e incidentes. No Admin Dashboard, **Integridade do OneUptime** não lista nada a corrigir. Depois exclua as cópias do backup do ClickHouse, nos dois servidores:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

No servidor antigo, `move` fica no volume `clickhouse`, que fica como está até você excluir o volume.

### Apontar o DNS para o novo servidor

Aponte o registro DNS do `HOST` para o novo servidor. A sonda e o runner dele rodam com as chaves antigas, então são os do servidor antigo, com monitores e tudo. As sondas, os agentes e os coletores que você roda em outros lugares se conectam ao `HOST`, e seguem o registro DNS. Mantenha o servidor antigo parado, com os volumes dele, até que o novo tenha rodado como você espera por alguns dias.
:::

## Do Docker Compose para o Kubernetes

O `npm run export-helm-values` transforma o `config.env` nos values do chart do Helm, e os dados se movem como backups. Defina isto primeiro, no computador em que você roda `helm` e `kubectl`:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Exportar o config.env para values do Helm

No servidor Docker Compose, na pasta `oneuptime`:

```bash
npm run export-helm-values
```

Ele grava `oneuptime-values.yaml`: os values do chart para cada configuração que o `config.env` mudou em relação ao `config.example.env`, e sempre para o endereço, o `ENCRYPTION_SECRET`, o `ONEUPTIME_SECRET`, as chaves da sonda e do runner e as senhas dos bancos de dados. Uma configuração que o OneUptime lê e para a qual o chart não tem um value próprio vai para `extraEnv`. Ele mostra o value em que cada configuração se transformou, e indica cada configuração que não levou, com o motivo: leia essa lista. O arquivo contém as suas chaves, então guarde-o com o mesmo cuidado que o `config.env`. Copie-o para o computador em que você roda `helm`.

Uma configuração que ainda está num valor padrão que um `config.example.env` mais antigo trazia, como `VAPID_SUBJECT=mailto:support@oneuptime.com`, não foi escolhida por você. Se o `npm run update` muda esse valor padrão por conta própria, a exportação deixa a configuração com o valor padrão do chart. Se o `npm run update` deixa a decisão com você, a exportação a leva. Em ambos os casos, a exportação indica a configuração e diz por quê. Uma configuração que o `ONEUPTIME_KEEP_OLD_DEFAULTS` indica é levada como sua.

Um PostgreSQL, ClickHouse ou Valkey próprio, indicado por `DATABASE_HOST`, `CLICKHOUSE_HOST` ou `VALKEY_HOST`, vai para `externalPostgres`, `externalClickhouse` ou `externalValkey`, e o do próprio chart é desativado. Os seus dados já estão lá: pule o backup e a restauração dele abaixo.

### Instalar o chart na mesma versão

Descubra a versão que o servidor Docker Compose roda, depois instale o chart dessa versão, com os pods do próprio OneUptime desativados por enquanto: `deployment.disableDeployments` inicia só o PostgreSQL, o ClickHouse e o Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Acrescente `-f values.yaml` com o que o cluster precisa e o Docker Compose não precisava, como o ingress dele: veja [Instalar o chart](/docs/installation/kubernetes#instalar-o-chart). Espere até que `kubectl get pods -n $NAMESPACE` mostre os pods do PostgreSQL, do ClickHouse e do Valkey `Running`.

### Parar o Docker Compose e fazer o backup dele

No servidor Docker Compose, pare o OneUptime, inicie só o PostgreSQL e o ClickHouse, e faça o backup deles:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Copie `Backups/db-<date>T<time>Z-v<version>.backup` e a pasta `move-clickhouse` para o computador em que você roda `kubectl`. Para deixar a sua telemetria para trás, execute só `npm run backup`, e pule [Restaurar o ClickHouse no Kubernetes](#restaurar-o-clickhouse-no-kubernetes).

### Restaurar o PostgreSQL no Kubernetes

Copie o backup para o pod do PostgreSQL, e verifique se o banco de dados está vazio:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Ele imprime `0`: o OneUptime não iniciou nele. Restaure o backup nele, com as flags que o `npm run restore` usa, depois exclua a cópia:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` é o banco de dados do chart, `postgresql.auth.database`, para o qual um `DATABASE_NAME` próprio foi exportado. Estes passos são para o PostgreSQL do próprio chart. Para o CloudNativePG, mova primeiro para o PostgreSQL do chart, depois siga [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Restaurar o ClickHouse no Kubernetes

Copie o backup do ClickHouse para o pod dele, torne o ClickHouse dono dele, restaure-o, depois exclua a cópia:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

A restauração imprime o id dela e `RESTORED`. Estes passos são para o ClickHouse do próprio chart, que guarda os dados no volume do pod: ele precisa de espaço para o backup ao lado dos dados.

### Iniciar o OneUptime no Kubernetes

Atualize a release sem `deployment.disableDeployments`, com a mesma versão e os mesmos arquivos de values:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

O Job de migração roda primeiro, sem nada a fazer em dados desta versão, depois os pods do OneUptime iniciam. Quando `kubectl get pods -n $NAMESPACE` mostrar todos os pods `Running` e prontos, `helm test $RELEASE -n $NAMESPACE --logs` pergunta ao OneUptime o que há de errado com ele. Entre com uma conta do servidor Docker Compose, encontre os seus monitores, e abra **Integridade do OneUptime** no Admin Dashboard.

### Apontar o DNS para o cluster

Aponte o registro DNS do `HOST` para o ingress do cluster. A sonda do chart, `probes.one`, tem `GLOBAL_PROBE_1_KEY` como chave: ela é o `probe-1` do servidor Docker Compose, com monitores e tudo. Mantenha o servidor Docker Compose parado, com os volumes dele, até que o cluster tenha rodado como você espera por alguns dias.
:::

## Do Kubernetes para o Kubernetes

Execute cada comando com `kubectl` e `helm` no cluster que o passo dele indica: `kubectl config use-context` troca os dois. Defina isto primeiro:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Copiar os values e as chaves

No cluster antigo, salve os values da release, e imprima as chaves e as senhas que o chart criou:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Defina cada chave que ele imprime no `values.yaml`, com o nome dela no chart:

| Impressa como | Defina como |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

As chaves que você guarda em Secrets próprios, indicados pelos values `existingSecret` ou `externalSecrets`, ficam lá: crie esses Secrets no novo cluster também. O `values.yaml` agora contém as suas chaves: guarde-o com o mesmo cuidado que elas.

### Instalar a mesma versão no novo cluster

`helm list -n $NAMESPACE` no cluster antigo mostra o chart que a release roda, como `oneuptime-18.4.0`. Instale essa versão no novo cluster, com os pods do próprio OneUptime desativados por enquanto:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Parar o cluster antigo e fazer o backup dele

No cluster antigo, pare os pods do OneUptime, mantendo os bancos de dados dele rodando:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Faça o dump do PostgreSQL no pod dele, copie o dump para fora, e verifique se a cópia é igual:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Depois faça o ClickHouse fazer o backup de si mesmo, e copie isso para fora:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

O `BACKUP` imprime o id dele e `BACKUP_CREATED`. Para deixar a sua telemetria para trás, pule-o.

### Restaurar no novo cluster

No novo cluster, restaure o PostgreSQL e o ClickHouse com os comandos de [Restaurar o PostgreSQL no Kubernetes](#restaurar-o-postgresql-no-kubernetes) e [Restaurar o ClickHouse no Kubernetes](#restaurar-o-clickhouse-no-kubernetes), com `DUMP=oneuptime-move.dump`.

### Iniciar o OneUptime no novo cluster

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Verifique-o como em [Iniciar o OneUptime no Kubernetes](#iniciar-o-oneuptime-no-kubernetes).

### Apontar o DNS para o novo cluster

Aponte o registro DNS do `HOST` para o ingress do novo cluster. As sondas têm as chaves antigas, então são as do cluster antigo, com monitores e tudo. Mantenha a release antiga parada, com os volumes dela, até que o novo cluster tenha rodado como você espera por alguns dias.
:::

## Para um PostgreSQL gerenciado

Mova o PostgreSQL do OneUptime para um que o seu provedor de nuvem roda, como o Amazon RDS, o Google Cloud SQL ou o Azure Database for PostgreSQL. O OneUptime, o ClickHouse e as chaves ficam onde estão.

:::steps
### Criar o banco de dados

Crie um usuário para o OneUptime no PostgreSQL gerenciado, e um banco de dados de que ele seja o dono. O usuário também pode criar bancos de dados: o `npm run restore` restaura num novo banco de dados, depois o renomeia.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

No Docker Compose, use a versão principal que a sua instalação roda, `POSTGRES_VERSION` no `config.env` (17 numa instalação nova, 15 quando não está definida): o `npm run backup` faz o dump com o `pg_dump` dessa versão, que não consegue fazer o dump de um servidor mais novo.

### Parar o OneUptime e fazer o backup do PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Pare os pods do OneUptime e faça o dump do PostgreSQL no pod dele, como faz [Parar o cluster antigo e fazer o backup dele](#parar-o-cluster-antigo-e-fazer-o-backup-dele), sem copiar o dump para fora. `VERSION` é a versão do chart que a release roda, que `helm list -n $NAMESPACE` mostra.
:::

### Apontar o OneUptime para o PostgreSQL gerenciado

:::tabs
@tab Docker Compose
Defina isto no `config.env`, com o endereço do seu banco de dados. As configurações `DATABASE_BACKUP_*` mantêm o backup noturno nele, e as configurações `DATABASE_RESTORE_*` indicam onde o próximo passo restaura:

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

Quando o seu provedor pedir TLS, defina `DATABASE_SSL_ENABLED=true` e `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, para que o OneUptime verifique o certificado do banco de dados. Ponha a CA que o assinou em `DATABASE_SSL_CA`, a menos que uma CA pública o tenha assinado, como no Azure Database for PostgreSQL: o Amazon RDS e o Google Cloud SQL têm a sua própria ([a CA de que cada provedor precisa](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Defina `DATABASE_SSL_CERT` e `DATABASE_SSL_KEY` só quando ele pedir um certificado de cliente.
@tab Kubernetes
Desative o PostgreSQL do chart, e indique o seu, no `values.yaml` com que a release roda:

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

Quando o seu provedor pedir TLS, defina `externalPostgres.ssl.enabled: true` e `externalPostgres.ssl.verify: true`, para que o OneUptime verifique o certificado do banco de dados, com a CA que o assinou em `externalPostgres.ssl.ca`, a menos que uma CA pública o tenha assinado ([a CA de que cada provedor precisa](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Defina `externalPostgres.ssl.cert` e `externalPostgres.ssl.key` só quando ele pedir um certificado de cliente.
:::

### Restaurar no PostgreSQL gerenciado

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
A restauração leva o backup mais novo, o que você acabou de fazer, para um novo banco de dados no PostgreSQL gerenciado, e o coloca no lugar do vazio. O `npm start` então inicia o OneUptime nele.
@tab Kubernetes
Restaure o dump do pod do PostgreSQL no PostgreSQL gerenciado, que o pod precisa alcançar:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Depois inicie o OneUptime com os novos values:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Verificar o OneUptime no PostgreSQL gerenciado

Entre, encontre os seus monitores, e abra **Integridade do OneUptime** no Admin Dashboard. Os dados do PostgreSQL incluído ficam onde estavam: no Docker Compose, no volume `postgres`, em que o contêiner `postgres` continua rodando, e no Kubernetes, no `PersistentVolumeClaim` de `$RELEASE-postgresql`. Exclua-os quando o OneUptime tiver rodado no gerenciado como você espera por alguns dias.
:::

## Configurações e values do chart

O `npm run export-helm-values` dá ao chart um value para cada configuração do `config.env` que tem um, e indica as outras. As que uma mudança mais precisa:

| `config.env` | O value do chart |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, ou `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, ou `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, ou `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` da Enterprise Edition, ou `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Uma configuração que o OneUptime lê e para a qual o chart não tem value, como `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Com `DATABASE_HOST`, `CLICKHOUSE_HOST` ou `VALKEY_HOST` indicando um servidor próprio, o do próprio chart é desativado: `postgresql.enabled`, `clickhouse.enabled` ou `valkey.enabled` fica `false`. A versão do chart escolhe as imagens, então a versão do `APP_TAG` é a `--version` que você instala.

## Solução de problemas

:::details O RESTORE diz que uma tabela já contém dados
O OneUptime iniciou no novo ClickHouse antes da restauração, e gravou nele. Pare o OneUptime de novo, mantendo os bancos de dados rodando, depois exclua o banco de dados do ClickHouse da nova instalação, que ainda não contém nada seu, e restaure de novo. No Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

No Kubernetes, envie a mesma linha ao `clickhouse-client` no pod do ClickHouse, como faz a restauração.
:::

:::details O RESTORE diz Permission denied
A cópia do backup pertence ao usuário que a copiou, e o ClickHouse não consegue lê-la. Execute de novo a linha `chown` da restauração, depois a restauração.
:::

:::details O backup diz que o backup File já existe
Uma tentativa anterior deixou o backup dela no volume do ClickHouse. Exclua-o, depois faça o backup de novo. No Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

No Kubernetes, execute `rm -rf /var/lib/clickhouse/backups/move` no pod do ClickHouse.
:::

:::details O pg_restore para porque algo já existe
O OneUptime iniciou no banco de dados do chart antes da restauração, e criou as tabelas dele. Na nova instalação, em que o banco de dados ainda não contém nada seu, exclua-o, crie-o de novo, e restaure de novo:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details O OneUptime não inicia: o ENCRYPTION_SECRET não é a chave
A nova instalação tem um `ENCRYPTION_SECRET` diferente daquele com que os seus dados foram criptografados. Defina o antigo, como diz [Quando o ENCRYPTION_SECRET não corresponde ao banco de dados](/docs/self-hosted/secrets#quando-o-encryption_secret-não-corresponde-ao-banco-de-dados), e inicie o OneUptime de novo.
:::

## Próximos passos

:::cards
- [Backups](/docs/installation/backups): Os backups agendados da Enterprise Edition, que também movem uma instalação.
- [Kubernetes e Helm](/docs/installation/kubernetes): Rode o OneUptime no seu próprio cluster.
- [Segredos](/docs/self-hosted/secrets): Cada chave que uma instalação tem, e o que mudá-la quebra.
:::

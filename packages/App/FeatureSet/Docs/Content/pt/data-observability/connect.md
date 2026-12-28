# Conectar um banco de dados

A Observabilidade de dados lê cada banco de dados com um login que só lê o catálogo dele: quais tabelas e views ele contém, as colunas, linhas e o tamanho delas, e quando mudaram. Esta página mostra o mínimo de que cada mecanismo precisa, como manter a string de conexão dentro da sua rede com uma sonda ou com o Database Agent que você já executa, e como alterar, remover ou excluir um banco de dados depois.

## Antes de começar

- **Uma função que possa conectar bancos de dados**: Proprietário do projeto, Administrador do projeto ou Administrador de telemetria.
- **Um login somente leitura**, criado com as instruções abaixo. As verificações que você adicionar depois leem linhas das tabelas que verificam, então conceda ao login `SELECT` nessas tabelas só quando adicionar uma.

## Escolha quem se conecta

Em **Observabilidade de dados > Bancos de dados**, escolha **Conectar um banco de dados** e depois:

- **O OneUptime conecta**: cole uma string de conexão. Ela é armazenada criptografada, usada apenas pelos workers do OneUptime e nunca mais é exibida.
- **Uma sonda na minha rede conecta**: escolha uma das suas sondas e informe o nome da variável de ambiente, na sonda, que contém a string de conexão, como `ORDERS_DB_URL`. A string de conexão nunca sai da sua rede. Veja [Sondas personalizadas](/docs/probe/custom-probe).
- **Meu Database Agent conecta**: escolha o servidor de banco de dados ao lado do qual o [Database Agent](/docs/telemetry/databases) dele já roda e informe o banco de dados a ler nesse servidor (ou deixe o nome do banco de dados vazio no MySQL e no MariaDB para acompanhar todos os bancos de dados que o login dele pode ler). O agente o lê com logins do próprio ambiente, então nenhum login é salvo no OneUptime. Veja [Por meio de um Database Agent](#por-meio-de-um-database-agent).

Um banco de dados já conectado para a Segurança de dados também é observado, sem nada para conectar, assim como cada dataset do BigQuery que a sua [conexão de nuvem](/docs/telemetry/cloud-accounts) encontrou.

## Bancos de dados que você pode conectar

**Bancos de dados que você pode conectar**, em **Bancos de dados**, lista o que o seu projeto já conhece e ninguém conectou: bancos de dados com os quais os seus traces conversam, os das suas contas de nuvem e os que o Monitoramento de banco de dados acompanha. **Conectar** inicia o formulário a partir do que se sabe de cada um, com uma string de conexão para preencher. **Dispensar** impede que um volte. Nada é lido até que você o conecte.

## Por meio de um Database Agent

Um Database Agent já alcança o servidor de banco de dados dele e envia as métricas desse servidor. Ele também pode ler os bancos de dados PostgreSQL, MySQL e MariaDB desse servidor para a Observabilidade de dados, assim que o responsável por ele ativar isso: adicione `ONEUPTIME_DATA_OBSERVABILITY=true` ao `.env` do agente e execute `docker compose up -d`. Até lá, o agente aparece com **Observabilidade de dados desativada**, e um banco de dados conectado por meio dele diz o que fazer.

O OneUptime informa ao agente qual banco de dados ler (ou todos os bancos de dados acessíveis que não sejam do sistema em um servidor MySQL ou MariaDB quando nenhum banco de dados for informado) e quais verificações estão pendentes, cada uma com o seu tipo e a tabela e as colunas que lê. Ele nunca envia uma instrução nem um login. O agente monta cada instrução sozinho, a partir das mesmas formas fixas que os coletores do próprio OneUptime usam, e executa cada uma em uma transação somente leitura com limite de 30 segundos. Ele só executa uma verificação quando cada tabela e coluna que ela cita está no catálogo que ele acabou de ler, vincula cada valor com o qual a verificação compara e devolve um número por verificação, nunca uma linha. As verificações **SQL personalizado** e **Linhas com falha** só rodam onde o responsável pelo agente define `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`; nos outros lugares elas avisam isso, e todas as demais verificações rodam.

O agente lê o catálogo com `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, ou com o login do coletor, e executa as verificações com `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, ou com o login do catálogo: conceda a cada um só o que as abas abaixo listam para ele. O README do agente lista todas as variáveis.

## Um login somente leitura, por mecanismo

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Requer PostgreSQL 10 ou posterior. A string de conexão: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. O OneUptime lê `pg_class`, `pg_stat_user_tables` e `pg_attribute`: uma tabela mudou quando os contadores de inserção, atualização ou exclusão dela se moveram, e foi lida quando os contadores de varredura se moveram.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Requer MySQL 5.7 ou posterior, ou MariaDB 10.1 ou posterior. `performance_schema` permite que o OneUptime veja escritas e leituras entre uma coleta e outra; sem ele, `information_schema.TABLES` ainda diz quando cada tabela mudou pela última vez. Informe um banco de dados para acompanhar somente ele, ou deixe-o de fora (e conceda permissões em `*.*` em vez de `orders.*`) para acompanhar todos os bancos de dados que o login pode ler, exceto os do próprio servidor.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` permite que o OneUptime leia tamanhos, últimas atualizações e últimas leituras.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Conecte-se com uma string de conexão PostgreSQL ao endpoint do cluster ou do workgroup, como `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` permite que o OneUptime leia contagens de linhas e tamanhos, as últimas escritas e leituras de todos os usuários, e a linhagem a partir do log de consultas. Sem isso, a mudança nas linhas de uma tabela ainda diz quando ela mudou.
@tab Snowflake
```sql
CREATE ROLE ONEUPTIME_READER;
GRANT USAGE ON DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON ALL SCHEMAS IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT REFERENCES ON ALL TABLES IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON WAREHOUSE CHECKS_WH TO ROLE ONEUPTIME_READER;
GRANT IMPORTED PRIVILEGES ON DATABASE SNOWFLAKE TO ROLE ONEUPTIME_READER;
CREATE USER ONEUPTIME_READER DEFAULT_ROLE = ONEUPTIME_READER RSA_PUBLIC_KEY = 'MIIBIjANBgkqh...';
GRANT ROLE ONEUPTIME_READER TO USER ONEUPTIME_READER;
```

O Snowflake é lido pela SQL API dele, com autenticação por par de chaves. Conecte-se com JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

O catálogo é lido com `SHOW`, que não precisa de warehouse, então a coleta não consome créditos. Só as verificações rodam no warehouse, no agendamento que você der a elas.
@tab Google BigQuery
Cada dataset que a sua conexão de nuvem encontrou é observado com a conta de serviço dessa conexão. Conceda a ela **BigQuery Metadata Viewer** e **BigQuery Job User** no projeto para ler o catálogo, **BigQuery Data Viewer** nas tabelas que as suas verificações leem, e **BigQuery Resource Viewer** para a linhagem a partir dos jobs dele.

Cada coleta lê a `__TABLES__` do dataset (linhas, bytes e última alteração, sem custo) e a `INFORMATION_SCHEMA.COLUMNS` dele (cobrada pelo mínimo de 10 MB do BigQuery). Para conectar um dataset sem uma conexão de nuvem, informe um JSON com uma chave de conta de serviço:

```json
{ "projectId": "my-project", "dataset": "analytics", "location": "US", "serviceAccountJson": { "type": "service_account", "...": "..." } }
```
@tab ClickHouse
```sql
CREATE USER oneuptime_reader IDENTIFIED BY '...' SETTINGS readonly = 2;
GRANT SHOW TABLES, SHOW COLUMNS ON *.* TO oneuptime_reader;
GRANT SELECT ON system.parts TO oneuptime_reader;
GRANT SELECT ON system.part_log TO oneuptime_reader;
GRANT SELECT ON system.query_log TO oneuptime_reader;
```

O ClickHouse é lido pela interface HTTP dele, na porta 8443 com TLS (ClickHouse Cloud) ou 8123 sem: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Informe um banco de dados para observar só ele, ou omita-o para observar todos os bancos de dados, exceto os do próprio servidor. `system.parts` permite que o OneUptime veja cada inserção (um merge não conta), `system.part_log`, onde o servidor o mantém, dá o horário de cada inserção, e `system.query_log` dá as últimas leituras e a linhagem uma vez por hora. Toda instrução roda em modo somente leitura, então nem mesmo um login que pudesse escrever consegue escrever.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Um catálogo do Unity Catalog é um banco de dados. Conecte-se com uma entidade de serviço, ou com um token de acesso pessoal como `"token"` no lugar de `clientId` e `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

O catálogo, as colunas dele e o último commit de cada tabela Delta vêm da API REST do Unity Catalog, sem SQL warehouse, então a coleta não consome computação. As verificações, e a linhagem e as últimas leituras de `system.access.table_lineage` uma vez por hora, rodam no SQL warehouse que você indicar; conceda à entidade de serviço **Can use** nele.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Requer Oracle Database 12.1 ou posterior. O Oracle é lido pelo próprio protocolo, sem instalar um cliente Oracle: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. O usuário vê as tabelas que pode ler: conceda `READ` em cada tabela a monitorar, o que permite consultá-las sem nunca bloqueá-las ou alterá-las. `SELECT_CATALOG_ROLE` permite ao OneUptime ler o tamanho de cada tabela, e `ALL_TAB_MODIFICATIONS` dá os inserts, updates e deletes de cada tabela desde as últimas estatísticas, e quando ela mudou pela última vez.
@tab Amazon Athena
Um banco de dados do Glue é um banco de dados. Suas tabelas e views, suas colunas e estatísticas, e o último commit de cada tabela Iceberg vêm da API do Glue Data Catalog, que não lê dados e não custa nada. As verificações são executadas como consultas do Athena no workgroup que você indicar. Conecte-se com as chaves de um usuário ou função do IAM que possa chamar `glue:GetDatabase` e `glue:GetTables` e, para as verificações, executar consultas do Athena no workgroup com acesso de leitura aos dados das tabelas:

```json
{ "region": "us-east-1", "accessKeyId": "AKIA...", "secretAccessKey": "...", "database": "analytics", "workgroup": "primary", "outputLocation": "s3://acme-athena-results/oneuptime/" }
```
@tab MongoDB
```javascript
use admin
db.createUser({
  user: "oneuptime_reader",
  pwd: "...",
  roles: [{ role: "readAnyDatabase", db: "admin" }]
})
```

Requer MongoDB 4.4 ou posterior. O MongoDB é lido pelo próprio driver: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`, ou `mongodb://` com os hosts de um replica set. Um banco de dados no caminho é o único monitorado; sem ele, cada banco que o usuário pode ler é monitorado, e `{ role: "read", db: "orders" }` no lugar de `readAnyDatabase` o limita a um. Os documentos, o tamanho e as escritas de cada coleção vêm de `$collStats`, e quando ela recebeu o último documento, do seu `_id` mais recente. Seus campos vêm do esquema JSON do validador ou, senão, dos nomes e tipos dos campos dos seus 100 documentos mais recentes, calculados no banco para que nenhum valor saia dele. Os documentos são lidos em um secundário quando há um, e uma verificação personalizada é um pipeline de agregação, em JSON.
@tab Microsoft Dataverse
O OneUptime se conecta ao ambiente como um aplicativo. Registre um no Microsoft Entra ID e dê a ele um segredo do cliente. Depois, adicione-o ao ambiente como usuário de aplicativo: no Power Platform admin center, abra o ambiente e depois **Settings** > **Users + permissions** > **Application users** > **New app user**. Dê a ele uma função de segurança que possa ler as tabelas que você observa.

Conecte-se com JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Ou com uma string de conexão do Dataverse, no formato que os SDKs dele aceitam: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Omita o tenant e o ambiente diz em qual ele está.

Um ambiente contém centenas de tabelas próprias, então só estas são observadas: as principais tabelas de negócio (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` e `annotation`) e as suas próprias tabelas personalizadas. As tabelas dos aplicativos da Microsoft, cujos nomes começam com `msdyn_`, `adx_` ou outro prefixo `ms`, ficam de fora. Informe qualquer outra tabela pelo nome lógico dela para observá-la também: `"tables": ["msdyn_workorder", "systemuser"]`.

A cada cinco minutos, a Web API dá a definição de cada tabela, as linhas dela e o `modifiedon` mais recente, que é quando ela mudou pela última vez. As linhas vêm da contagem que o Dataverse faz uma vez por dia, então podem estar até um dia atrasadas. As colunas são lidas uma vez por hora. Cada coleta faz duas requisições, e mais uma por tabela observada, que contam para o limite do aplicativo de 6.000 requisições em cinco minutos. Uma requisição que falha por um momento no Dataverse, ou para a qual ele pede alguns segundos de espera, é enviada de novo, no máximo duas vezes; quando ele pede uma espera maior, o restante das leituras espera a próxima coleta. Se o Dataverse não consegue ler uma tabela, só ela fica de fora, com o código e a mensagem de erro do próprio Dataverse, e é ignorada até a próxima tentativa: uma hora depois, em seguida duas horas, depois quatro, até um dia. A página do banco de dados lista as tabelas ignoradas em **Tabelas ignoradas**. **Coletar agora** pede todas de novo de uma vez, e uma mudança nas tabelas do ambiente ou no aplicativo que as lê faz o mesmo. Exclua uma tabela para parar de lê-la.

As verificações rodam como SQL somente leitura no endpoint TDS do ambiente, na porta 1433 ou 5558, conectadas como o mesmo aplicativo. O endpoint fica ativado, a menos que um administrador o tenha desativado. Onde o controle de acesso no nível do usuário estiver ativado para ele, a função do aplicativo precisa do privilégio **Allow user to access TDS endpoint**. O SQL dele não tem expressões regulares, nem `WITH`, nem amostra, então uma verificação ali lê todas as linhas.
:::

## TLS para PostgreSQL, Redshift e MySQL

A string de conexão diz se o OneUptime usa TLS e o que ele verifica. Sempre que uma string do PostgreSQL ou do Redshift pede TLS, o OneUptime verifica o certificado e o host que ele nomeia; por isso `sslmode=require` é tão rigoroso quanto `sslmode=verify-full`, diferente do que acontece no `psql`.

| PostgreSQL e Redshift | MySQL e MariaDB | O que faz |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` ou `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Conecta com TLS, e só a um banco de dados cujo certificado é confiável e nomeia o host da string de conexão. |
| | `ssl-mode=VERIFY_CA` com `ssl-ca` | Conecta com TLS, e só a um banco de dados cujo certificado foi assinado pela autoridade em `ssl-ca`, seja qual for o host que ele nomeia. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Conecta com TLS e aceita qualquer certificado. Alguém entre o OneUptime e o banco de dados poderia ler a senha e os dados, então use isto só em uma rede em que você confia. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Conecta sem TLS. |
| Nenhum destes | Nenhum destes | Usa TLS onde o banco de dados o oferece, com qualquer certificado, e conecta sem TLS nos demais casos. |

Um certificado é confiável quando uma autoridade certificadora pública o assinou. Para um assinado pela sua própria autoridade, conecte por meio de uma sonda e informe o arquivo que contém o certificado da autoridade, pelo caminho dele na sonda: adicione `sslrootcert=/path/to/ca.pem` a uma string do PostgreSQL ou do Redshift, ou `ssl-ca=/path/to/ca.pem` a uma do MySQL. Se você mesmo opera o OneUptime, pode em vez disso [confiar na sua própria autoridade certificadora](/docs/self-hosted/private-network-access#confiar-na-sua-própria-autoridade-certificadora) para todas as conexões de uma vez.

## O que é lido, e com que frequência

| O quê | Quando |
| --- | --- |
| Tabelas, views, colunas, linhas, tamanho e última alteração | A cada cinco minutos |
| Verificações | A cada 15 minutos, hora, 6 horas ou dia, conforme cada uma indica |
| Linhagem e últimas leituras a partir do histórico de consultas | Uma vez por hora, desde a última leitura |

Toda instrução roda em modo somente leitura, com um tempo limite de instrução e de bloqueio onde o mecanismo os tem. Quando o Snowflake, o Databricks, o BigQuery, o Athena, o ClickHouse ou o Dataverse recusa uma requisição ou falha nela momentaneamente, com um 429, um 503 ou a própria resposta de que está ocupado demais, ela é enviada de novo, no máximo duas vezes e com até um minuto de espera por coleta, e nunca de um jeito que possa rodar uma instrução duas vezes. A string de conexão nunca é registrada em log e é retirada de toda mensagem de erro. Uma estatística que o login não pode ler fica de fora, com um aviso no banco de dados; a coleta nunca falha por causa disso. Conexões a endereços privados são recusadas no OneUptime Cloud: use uma sonda.

## Gerenciar um banco de dados

Cada banco de dados tem uma página **Configurações**: escolha **Configurações** na linha dele em **Bancos de dados** ou no menu dele.

- **Editar detalhes** o renomeia. A Segurança de dados mostra o mesmo nome.
- **Alterar conexão** dá a ele um novo login, outra sonda ou um Database Agent. Uma string de conexão salva nunca mais é exibida: deixe o campo vazio para mantê-la. Passar um banco de dados para um Database Agent exclui a string de conexão salva dele, a menos que a Segurança de dados amostre o conteúdo do banco de dados com ela.
- **Parar de monitorar**, na **Visão geral** dele, deixa de lê-lo por um tempo e mantém as tabelas e o histórico delas. **Monitorar novamente** recomeça. Até ser lido de novo, as tabelas dele mostram **Não monitorada** no lugar da atualidade delas: nenhuma é dada como atrasada, e um produto de dados é julgado pelas suas outras tabelas.
- **Remover da Observabilidade de dados** deixa de lê-lo e esquece as tabelas dele, as verificações delas e o histórico delas. A Segurança de dados mantém o banco de dados, a conexão dele e o que as varreduras encontraram, e ele volta a ser oferecido em **Bancos de dados que você pode conectar**.
- **Excluir banco de dados** o exclui do OneUptime, com o que a Observabilidade de dados e a Segurança de dados guardam dele. A confirmação lista antes o que será excluído.

Um banco de dados aqui também é um repositório de dados da Segurança de dados. Enquanto a Segurança de dados depender dele (ela encontrou o banco de dados, alguém o adicionou lá, ou ele tem descobertas, problemas, varreduras, proprietários ou um registro de tratamento associados), só quem pode excluir repositórios de dados da Segurança de dados pode excluí-lo, e só quem pode editá-los pode alterar a conexão com a qual a Segurança de dados amostra o conteúdo. As configurações avisam isso junto ao botão correspondente. Os monitores que observam um banco de dados são mantidos quando ele sai: exclua-os em **Monitores**.

## Réplicas de leitura

Uma réplica de leitura do PostgreSQL ou do SQL Server não move os seus contadores de escrita, então uma tabela nela pode parecer inalterada enquanto muda. O OneUptime percebe que é uma réplica, deixa os contadores de fora, avisa no banco de dados e recorre ao tamanho e às linhas da tabela. Conecte o primário sempre que possível, ou informe uma [coluna de freshness](/docs/data-observability/table-health) para as tabelas que importam.

## Caminhos de armazenamento

Nem tudo de que você depende está em um banco de dados. Uma exportação que chega a um bucket toda noite pode estar tão atrasada, ou incompleta, quanto qualquer tabela. Em **Caminhos de armazenamento**, escolha **Editar caminhos** para um bucket que a sua [conexão de nuvem](/docs/telemetry/cloud-accounts) encontrou, no Amazon S3, no Google Cloud Storage ou em uma conta de armazenamento Azure, e informe os caminhos que importam, um por linha. No Azure, comece cada um com o nome do contêiner.

Cada caminho passa então a aparecer em **Tabelas**: o objeto mais recente dele é quando ele mudou pela última vez, os objetos dele são as linhas e o tamanho deles é o tamanho dele, e valem os mesmos alertas. Só são lidos nomes, tamanhos e horários, nunca um objeto. Um caminho com mais de 10000 objetos não tem contagem, tamanho nem objeto mais recente exatos, e avisa: informe um mais restrito.

## Solução de problemas

- **O banco de dados aparece como Database Agent não pronto.** O agente não consegue lê-lo agora, e a página do banco de dados diz por quê: o servidor dele não tem nenhum Database Agent conectado, ou o agente está desativado para a Observabilidade de dados (`ONEUPTIME_DATA_OBSERVABILITY=true` o ativa), não dá sinal, é antigo demais (execute o `install.sh` dele de novo) ou está em um servidor que não é PostgreSQL nem MySQL.
- **O banco de dados aparece como Falhou.** A mensagem dele diz por quê: um host que o OneUptime não consegue alcançar, um login recusado, um modo TLS que o servidor não aceita. Para um banco de dados dentro da sua rede, conecte-o por meio de uma sonda. No caso de Snowflake, Databricks, BigQuery, Athena, ClickHouse e Dataverse, a mensagem informa o que estava sendo lido, o código e a mensagem de erro do próprio serviço e o ID da requisição ou da consulta que o suporte dele pode rastrear, quando o serviço fornece um. **Coletar agora** tenta de novo imediatamente, e a página mostra como foi.
- **As tabelas não mostram a última alteração.** O login não consegue ler as estatísticas do mecanismo: conceda o que a aba do seu mecanismo lista, ou espere as linhas de uma tabela mudarem duas vezes.
- **Uma tabela está faltando.** Ela está em um esquema que o login não pode usar, ou está excluída no banco de dados. Conceda `USAGE` no esquema dela, ou remova a exclusão.
- **Uma tabela do MySQL não tem colunas.** O login precisa de `REFERENCES`, como acima: ele mostra as colunas de uma tabela sem dar nenhuma leitura das linhas dela.
- **Um ambiente do Dataverse diz que recusou o aplicativo.** Adicione o aplicativo ao ambiente como usuário de aplicativo, com uma função de segurança que possa ler as tabelas, como na aba Microsoft Dataverse.
- **Uma tabela do Dataverse é ignorada.** O Dataverse não conseguiu lê-la, e **Tabelas ignoradas**, na página do banco de dados, diz por quê, nas palavras do próprio Dataverse. Se a função de segurança do aplicativo não pode ler a tabela, dê a ela acesso de leitura e depois escolha **Coletar agora**: todas as tabelas ignoradas são pedidas de novo de uma vez.
- **Uma tabela do Dataverse está faltando.** Só as principais tabelas de negócio e as suas próprias tabelas personalizadas são observadas. Informe-a em `tables`, pelo nome lógico dela.

## Próximos passos

:::cards
- [Saúde das tabelas](/docs/data-observability/table-health): O que cada coleta aprende sobre cada tabela, e os alertas que ela recomenda.
- [Verificações e reconciliações](/docs/data-observability/checks): Regras sobre o que uma tabela contém.
:::

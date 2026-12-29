# Dimensionamento e planejamento de capacidade

Planeje CPU, memória e disco para um OneUptime auto-hospedado no Kubernetes com o [chart do Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensione separadamente os três armazenamentos de dados – **ClickHouse**, **PostgreSQL** e **Valkey** – e a aplicação, comece por uma das camadas abaixo e ajuste quando tiver números reais.

> [!IMPORTANT]
> Os padrões do chart não são um dimensionamento de produção. Sem um perfil `scale`, os serviços que ele executa solicitam **pouca CPU e memória**, cerca de 2 CPUs e 4 GiB no total, e o PostgreSQL e o ClickHouse não recebem limite de memória e recebem volumes pequenos de **25 Gi**, para que o chart se instale em qualquer cluster. Para qualquer coisa além de um teste, defina o perfil `scale` e os volumes que as [camadas iniciais](#camadas-iniciais) dão para a sua telemetria.

Usa em vez disso a instalação com Docker Compose em um único servidor? O dimensionamento dela é mais simples: veja os [requisitos](/docs/installation/docker-compose#requisitos) (recomendados 16 GB de memória, 8 núcleos e 400 GB de disco).

:::cards
- [O que faz cada armazenamento crescer](#o-que-faz-cada-armazenamento-crescer): Três armazenamentos que crescem com três coisas diferentes.
- [Camadas iniciais](#camadas-iniciais): O perfil `scale` e os volumes para a sua telemetria.
- [Alta disponibilidade](#alta-disponibilidade): Réplicas e failover para cada armazenamento.
- [Retenção](#a-retenção-e-como-ela-afeta-o-armazenamento): A configuração que multiplica o seu disco.
:::

## Dimensione a sua instalação

:::steps
1. Descubra quanta telemetria você envia: os GB de logs, métricas e traces por dia. Meça-a numa instalação pequena, se puder.
2. Decida por quantos dias mantê-la. A retenção multiplica o disco do ClickHouse (veja [Retenção](#a-retenção-e-como-ela-afeta-o-armazenamento)).
3. Calcule o disco do ClickHouse com a [fórmula de armazenamento](#fórmula-de-armazenamento) e depois o do PostgreSQL e o do Valkey nas seções deles.
4. Encontre a sua telemetria e a sua retenção nas [camadas iniciais](#camadas-iniciais), e defina nos seus values do Helm o perfil `scale` e os volumes que elas indicam.
5. Ative a [alta disponibilidade](#alta-disponibilidade) nos armazenamentos que precisarem dela e depois acompanhe o uso real e ajuste.
:::

## O que faz cada armazenamento crescer

O OneUptime precisa de três armazenamentos de dados em produção. Cada um cresce com algo diferente, então dimensione-os de forma independente.

```mermaid title="Com o que cada armazenamento cresce"
flowchart TB
    Tel["Logs, métricas,<br/>traces"] -->|"taxa de<br/>ingestão<br/>× retenção"| CH[("ClickHouse")]
    State["Monitores,<br/>incidentes,<br/>usuários,<br/>filas de tarefas"] -->|"número de<br/>entidades,<br/>histórico<br/>e tarefas"| PG[("PostgreSQL")]
    Work["Cache,<br/>contadores,<br/>bloqueios"] -->|"atividade"| VK[("Valkey")]
```

| Armazenamento | O que guarda | O que determina o tamanho |
| --- | --- | --- |
| **ClickHouse** | Toda a telemetria – logs, métricas, traces, exceções, perfis | A telemetria: **taxa de ingestão × retenção**. É ~95% do seu armazenamento e o custo principal. |
| **PostgreSQL** | Configuração e estado – monitores, incidentes, alertas, usuários, equipes, projetos, workflows, páginas de status, dashboards. As filas das tarefas em segundo plano | **Número de entidades e histórico**, não o volume de telemetria. Cresce devagar. As gravações crescem com as tarefas. |
| **Valkey** | Cache, contadores, bloqueios e atualizações ao vivo | **Atividade**: requisições, logins e páginas abertas ao mesmo tempo. Limitado pela memória e modesto. Não é uma fonte da verdade. |

O OneUptime nunca precisa de armazenamento de objetos (S3, MinIO) para funcionar. Com o chart do Helm, o ClickHouse pode guardar a telemetria mais antiga em um bucket seu do S3, do GCS ou do Azure, como a sua camada fria: veja [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Os backups em armazenamento de objetos também precisam de um bucket: o plugin Barman Cloud para o CloudNativePG, ou o [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) para o ClickHouse. O backup do CloudNativePG do próprio chart (`postgresOperator.cnpg.backup`) tira snapshots de volume e não precisa de armazenamento de objetos. O CloudNativePG nunca apaga snapshots antigos: remova-os você mesmo, senão eles não param de crescer.

## ClickHouse – o fator principal

Quase todo o seu armazenamento e boa parte da memória vão para o ClickHouse, porque cada linha de log, ponto de métrica, span de trace e exceção fica lá.

### Fórmula de armazenamento

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

O dia a mais fica no disco antes da exclusão de cada meia-noite (veja [Retenção](#a-retenção-e-como-ela-afeta-o-armazenamento)). A compressão depende do sinal; as [camadas iniciais](#camadas-iniciais) consideram 3, uma mistura de logs e métricas:

| Sinal | Compressão típica | O que a altera |
| --- | --- | --- |
| Logs | Cerca de 5:1 | Logs comprimem bem. |
| Métricas | Cerca de 2:1 | Uma alta **cardinalidade** de rótulos aumenta disco e memória mais rápido do que o volume bruto. Mantenha baixa a cardinalidade dos rótulos. |
| Traces | Entre os dois | Os atributos de span que você envia. |

### Exemplo prático

Uma frota de **10 clusters**, cada um com cerca de 10 nós e 100 pods registrando logs no nível INFO, produz aproximadamente **50–150 GB de logs brutos por cluster em 30 dias** (cerca de 1,7–5 GB por dia por cluster). Na frota toda, somando métricas e traces e depois da compressão, reserve aproximadamente **5–15 GB por dia de telemetria comprimida**.

| Retenção | Uma réplica | 2 réplicas + 30% de folga |
| --- | --- | --- |
| 30 dias | ~150–450 GB | **~0,4–1,2 TB** |
| 90 dias | ~0,45–1,35 TB | **~1,2–3,5 TB** |

O armazenamento cresce **de forma linear com a retenção**: uma janela de 90 dias custa cerca de três vezes uma de 30.

Quando o servidor estiver rodando, **Admin Dashboard → Integridade do OneUptime → Capacidade** mostra o quanto o disco do ClickHouse está cheio, os últimos 30 dias dele e quando ele vai encher, e os administradores mestres recebem um e-mail a 80%, ou assim que a previsão for de que ele encha em até 14 dias, e de novo a 90%. Veja [Disco do ClickHouse](/docs/self-hosted/clickhouse-disk).

### Memória e tipo de disco

- **Use NVMe ou SSD.** A telemetria é pesada em escrita, com rajadas de leituras de agregação; o ClickHouse sofre em discos giratórios.
- **Dê ao ClickHouse memória de sobra.** Consultas de agregação consomem muita memória. Como regra geral, dimensione a memória para 25–50% dos seus dados comprimidos *quentes* (consultados recentemente), com um mínimo prático de 16 GB para qualquer frota de produção real.
- **Controle a cardinalidade das métricas.** Ela é a maior alavanca isolada sobre a memória e o disco do ClickHouse. Imponha convenções de rótulos de baixa cardinalidade onde você coleta métricas e acompanhe o número de séries ativas.

## PostgreSQL – configuração e estado

O PostgreSQL guarda a sua configuração e o seu estado operacional, não telemetria, então cresce devagar e fica pequeno perto do ClickHouse. Mesmo instalações grandes costumam ficar na casa das dezenas de GB. O volume padrão de **25 Gi** basta para instalações pequenas; planeje 50–100 GB para as maiores, com folga para o histórico de incidentes e alertas.

Ele também guarda as filas das tarefas em segundo plano do OneUptime: os resultados das sondas, os acionamentos de plantão, as notificações, os workflows e as tarefas agendadas. Cada tarefa é uma linha gravada quando ela entra na fila, alterada quando um worker a pega e quando ela termina, e excluída mais tarde. Por isso, as gravações do PostgreSQL crescem com o número de verificações que os seus monitores fazem: coloque-o em um SSD. Cada servidor que processa as filas também mantém uma conexão aberta, pela qual fica sabendo de novas tarefas. Enquanto os workers dão conta, as filas ocupam pouco espaço, pois cada uma guarda só as suas últimas tarefas concluídas. Quando eles se atrasam, ou nenhum servidor processa uma fila, as tarefas dela se acumulam no disco do PostgreSQL até rodarem: veja [Quando nenhum servidor processa as filas](/docs/self-hosted/architecture#quando-nenhum-servidor-processa-as-filas).

Os incidentes e os alertas resolvidos ficam até cada projeto escolher por quanto tempo mantê-los. Para sujeitar todos os projetos a um limite, defina **Manter por no máximo** em **Admin Dashboard → Configurações → Servidor → Retenção de dados**: veja [Um limite para o servidor inteiro](/docs/incidents/settings#um-limite-para-o-servidor-inteiro).

Com muitas réplicas de app, workers e sondas, as conexões com o banco podem acabar antes do armazenamento. Cada pod abre até 50 conexões por padrão, e o PostgreSQL incluído permite 500. Justamente para isso, o chart inclui um pooler de conexões **PgBouncer** opcional (`pgbouncer.enabled`): ative-o em instalações com muitas réplicas.

## Valkey – cache, contadores e bloqueios

A camada de cache executa o [Valkey](https://valkey.io), o fork do Redis 7.2 com licença BSD, como cache e para contadores como os dos limites de taxa, bloqueios e atualizações ao vivo. Qualquer servidor compatível com o protocolo Redis pode substituí-lo, e o dimensionamento abaixo vale nos dois casos. Ele é **limitado pela memória**, e a persistência fica **desativada por padrão**: não é uma fonte da verdade e pode ser reconstruído. As tarefas em segundo plano esperam no PostgreSQL, então o acúmulo delas não o enche; 2–8 GB de memória atendem a maioria das instalações. O chart dá a ele um limite de memória de 4 Gi e limita seus dados a 75% disso, 3 GiB (`valkey.maxmemory`), onde ele recusa gravações. A política de remoção dele é `noeviction`, então acompanhe a memória: quando ela enche, ninguém consegue entrar.

## Processamento da aplicação

Além dos armazenamentos de dados, dimensione as cargas de trabalho sem estado. Até você definir os `resources` delas, cada uma roda com **solicitações pequenas e um limite de memória**: 4 Gi para o app, cada sonda e o `browser-runner` dela, 3 Gi para os workers e o telemetry writer, e 2 Gi para o gateway de entrada, sem limite de CPU. O que você define nos `resources` de uma carga de trabalho substitui tudo isso, então defina as solicitações e o limite juntos. Cada uma roda com uma réplica, exceto o telemetry writer, que tem duas.

| Carga de trabalho | Chave dos values | Cresce com |
| --- | --- | --- |
| App: dashboard, API e ingestão | `app` | Usuários, chamadas de API e telemetria recebida |
| Workers, quando separados do app | `worker` | Telemetria e processamento de jobs em segundo plano |
| Probes | `probes` | O número de monitores ativos |
| Gateway de entrada | `nginx` | O volume de requisições |
| Telemetry writer, quando ativado | `telemetryWriter` | Não com a carga: ele agrupa cada inserção de telemetria no ClickHouse, então é dimensionado pelo que o ClickHouse aguenta |

O limite de memória do seu contêiner (`resources.limits.memory`) é o máximo que cada uma pode usar: o Kubernetes encerra e reinicia a que precisa de mais. Aumente o limite para dar mais memória a ela. Nenhuma roda mais Node.js, então não há heap para dimensionar, e `NODE_OPTIONS` não muda nada.

O chart inclui o **KEDA**, para que o app, os workers, as sondas e o Runner global escalem conforme a fila acumulada. Ative `keda.enabled` junto com o `keda.enabled` de cada serviço (por exemplo, `app.keda.enabled`). Com um perfil `scale`, só `keda.enabled` basta para os workers, os workers críticos, o telemetry writer e a camada de ingestão que o perfil executa: o `keda.enabled` próprio deles vem sem valor, e `false` deixa qualquer um deles fora do KEDA. Num cluster que ainda não tem KEDA, a mesma instalação o traz: veja o [guia do KEDA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) do chart. Serviços que o KEDA não gerencia podem usar em vez disso um autoscaler por CPU ou memória (`autoscaling`).

Você não precisa configurar sessões persistentes (sticky sessions) para as réplicas do app. Uma página abre suas atualizações ao vivo como um único WebSocket: uma só requisição, depois da qual a conexão fica com o pod do app que a respondeu. Em uma rede que bloqueia WebSockets, o navegador recorre ao HTTP long-polling, cujas requisições precisam chegar todas ao mesmo pod do app, e o gateway de entrada as mantém em um só: a resposta dele à primeira define o cookie `oneuptime_realtime_route`, que indica o pod do app que respondeu, e as requisições seguintes da página vão para esse pod enquanto ele estiver rodando. Ele faz isso pelos seus pools de conexões com o app: com `nginx.upstreamKeepalive.enabled: false`, envia cada requisição a qualquer pod do app, e o long-polling só funciona com uma réplica do app. Se o seu próprio ingress controller envia as requisições ao app no lugar do gateway (`nginx.enabled: false`), configure lá a afinidade por cookie para `/realtime`.

## Executar muitos monitores

Cada worker de cada sonda pede aos pods da aplicação, em lotes, os monitores que estão na hora de verificar, e cada monitor pendente vai para exatamente um deles. Todos os monitores verificados a cada minuto ficam pendentes juntos no início de cada minuto, por isso o que conta é a rapidez com que os monitores de um minuto inteiro são distribuídos. Os que são verificados com menos frequência têm cada um o seu próprio minuto no intervalo, por isso um minuto traz só uma parte deles: veja [Quando as sondas verificam](/docs/monitor/criteria-and-statuses#quando-as-sondas-verificam). Os números abaixo foram medidos antes disso, com 39.700 monitores (28.200 verificados a cada minuto e 11.500 a cada cinco minutos, todos no mesmo) numa sonda de 20 réplicas, com cada instrução da base de dados 50 ou 100 ms mais lenta do que numa máquina ociosa, como numa base de dados ocupada.

### Distribuir os monitores em lotes maiores

Aumente o limite de busca de cada sonda (`monitorFetchLimit` no chart do Helm, `PROBE_MONITOR_FETCH_LIMIT` nos outros casos) de 10 para 50. Cada pedido distribui então cinco vezes mais monitores por mais ou menos o mesmo custo. Com três pods da aplicação e instruções 50 ms mais lentas, os 28.200 monitores de cada minuto foram distribuídos em 19 segundos, contra 44 com um limite de 10, e os 39.700 que ficam pendentes a cada cinco minutos em 19 segundos, contra 57. Uma réplica da sonda executa então até workers × limite de busca verificações ao mesmo tempo, 150 com 3 workers: dê-lhe a memória para isso, ou adicione réplicas.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Manter o limite de agendamento no padrão

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) é quantos pedidos de sondas cada pod da aplicação atende ao mesmo tempo: um quinto do seu pool da base de dados, 10 de 50. Cada pod tem o seu, por isso os pods da aplicação que adiciona trazem o deles. Com os 39.700 pendentes ao mesmo tempo e instruções 100 ms mais lentas, uma sonda recebeu 313 monitores por segundo de um pod da aplicação, 659 de três e 763 de seis, e subir o limite para 20 acrescentou 7%. Uma sonda sozinha pode usar todas as vagas de um pod, e as sondas que competem repartem-nas de forma justa. As execuções de Test Monitor têm 2 vagas próprias, por isso um teste chega a uma sonda dentro do seu ciclo de dez segundos, por mais ocupados que estejam os monitores. Aumente o limite apenas se os pedidos das sondas continuarem à espera de uma vaga enquanto a base de dados tem folga, e aumente com ele o pool da base de dados do pod.

### Uma sonda ou muitas

Coloque cada monitor nas sondas a partir das quais precisa de verificar. Cada monitor pendente vai para uma única réplica da sua sonda, por mais réplicas que peçam ao mesmo tempo, por isso uma sonda com muitas réplicas acompanha tão bem como muitas sondas. Quando os monitores estão atrasados e nenhum pedido espera por uma vaga, faltam sondas: adicione réplicas, ou deixe o KEDA escalar cada sonda pelos monitores que tem pendentes.

### Escalar pelo que as sondas esperam

`/metrics/probe-scheduling`, na porta da aplicação, soma a visão de cada pod da aplicação do último minuto. Escale os pods da aplicação pelo seu `queueDepth` com o KEDA, além de CPU e memória, e alerte quando os monitores forem distribuídos com atraso:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Campo | O que indica |
| --- | --- |
| `queueDepth` | Os pedidos de sondas à espera de uma vaga agora, em todos os pods da aplicação. Acima de 0 durante minutos: adicione pods da aplicação. |
| `slotWaitP95Ms` | Quanto tempo os pedidos esperaram por uma vaga, no pod da aplicação mais ocupado. |
| `refusalsPerMinute` | Os pedidos de sondas a que o servidor respondeu estar ocupado. |
| `reconnectsAskedPerMinute` | As respostas que pediram à ligação de uma sonda que voltasse a ligar-se, para que o pedido seguinte possa ir para outro pod da aplicação: poucas por segundo enquanto um pod da aplicação está atrasado. Acima de 0 durante minutos: adicione pods da aplicação. |
| `dispatchLagP95Seconds` | Com que atraso os monitores foram distribuídos, desde o momento em que o seu intervalo os tornou pendentes. Perto do seu intervalo mais curto enquanto nenhum pedido espera: adicione réplicas das sondas. |
| `monitorsLateByAnIntervalPerMinute` | Os monitores distribuídos com um intervalo inteiro de atraso: verificações que ficaram por fazer. |
| `monitorTestWaitP95Seconds` | Quanto tempo as execuções de Test Monitor esperaram por uma sonda. |

## Camadas iniciais

Encontre a telemetria que você envia por dia e por quanto tempo a guarda, e depois defina nos seus values do Helm o perfil `scale` e os volumes da linha. Um volume marcado "o do perfil" é o que o perfil dá a uma instalação nova; defina os outros você mesmo, como `clickhouse.persistence.size` e `postgresql.primary.persistence.size`. A [página de dimensionamento](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) do chart do Helm tem a mesma tabela, com tudo o que cada perfil executa.

| Telemetria por dia, antes da compressão | Guardada por | `scale` | Volume do ClickHouse | Volume do PostgreSQL | Os pods solicitam, no mínimo | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Até 7 GB | 15 dias | `small` | 50Gi, o do perfil | 25Gi, o do perfil | 2,0 CPUs, 4,1 GiB | `docker-compose.yml` |
| Até 7 GB | 30 dias | `small` | 100Gi | 25Gi, o do perfil | 2,0 CPUs, 4,1 GiB | `docker-compose.yml` |
| Até 30 GB | 15 dias | `medium` | 200Gi, o do perfil | 100Gi, o do perfil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Até 30 GB | 30 dias | `medium` | 400Gi | 100Gi, o do perfil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Até 30 GB | 90 dias | `medium` | 1200Gi | 100Gi, o do perfil | 9,9 CPUs, 19,8 GiB | `docker-compose.yml` e `docker-compose.scale.yml` |
| Até 100 GB | 30 dias | `large` | 1Ti em cada um dos 2 shards, o do perfil | 500Gi, o do perfil | 44,3 CPUs, 131,3 GiB | Nenhum |
| Até 100 GB | 90 dias | `large` | 2Ti em cada um dos 2 shards | 500Gi, o do perfil | 44,3 CPUs, 131,3 GiB | Nenhum |
| Até 400 GB | 90 dias | `petabyte` | 4Ti em cada um dos 4 shards, o do perfil | 2Ti, o do perfil | 119,0 CPUs, 348,0 GiB | Nenhum |

Os volumes do ClickHouse vêm da [fórmula de armazenamento](#fórmula-de-armazenamento), não de uma instalação medida: acompanhe o seu próprio disco e ajuste, como diz [Meça antes de se comprometer](#meça-antes-de-se-comprometer). As linhas `large` e `petabyte` precisam de `highAvailability: true` em uma instalação nova: ele executa o ClickHouse no operador Altinity, com os shards do perfil e duas réplicas de cada um. Os volumes delas são os de cada réplica, definidos como `clickhouseOperator.altinity.persistence.size`, e o do PostgreSQL como `postgresOperator.cnpg.persistence.size`.

As solicitações são o que os pods do OneUptime e os bancos de dados embutidos solicitam com o menor número de pods, antes que o escalonamento automático acrescente algum. Com `highAvailability`, os operadores executam os bancos de dados em mais pods, cada um com as suas próprias solicitações: três instâncias do PostgreSQL, duas réplicas de cada shard do ClickHouse e três nós do ClickHouse Keeper. O Docker Compose executa tudo em um único servidor, então ele vai até `medium`, com os arquivos que a linha nomeia (veja [Docker Compose](/docs/installation/docker-compose)).

Um perfil dimensiona apenas volumes novos. Para uma instalação que já tem os seus volumes, defina o tamanho maior e execute `helm upgrade`: o chart aumenta cada volume no lugar, onde a storage class dele permite.

Cada pod que recebe telemetria também a escreve em um log no disco do próprio nó até que o ClickHouse a tenha armazenado. Se os nós têm discos pequenos ou lentos, dê um volume a esse log: defina `telemetryWal.volume` do chart como `claim`, com uma `telemetryWal.storageClass` mais rápida, ou como `memory`. A [página de configuração](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) do chart os compara.

Essas camadas dimensionam o backend do OneUptime. O agente que você instala em cada cluster monitorado é tratado na página [Agente do Kubernetes](/docs/telemetry/kubernetes-agent), que também mostra como reduzir o volume de dados que ele envia.

## Alta disponibilidade

Os armazenamentos de dados embutidos no chart rodam por padrão como **instâncias únicas**, em todo perfil `scale`. Em uma instalação nova, `highAvailability: true` torna o PostgreSQL e o ClickHouse altamente disponíveis com uma só configuração:

| Armazenamento | Para alta disponibilidade |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` o executa no operador [CloudNativePG](https://cloudnative-pg.io) incluído (`postgresOperator.cnpg.enabled`) com **3 instâncias** (`postgresOperator.cnpg.instances`): um primário e dois hot standbys, com failover automático. |
| **ClickHouse** | `highAvailability: true` o executa no operador [Altinity](https://github.com/Altinity/clickhouse-operator) incluído (`clickhouseOperator.altinity.enabled`) com **2 ou mais réplicas por shard** (`clickhouseOperator.altinity.cluster.replicasCount`). O ClickHouse Keeper incluído roda em **3 nós** para o quórum. Adicione shards (`shardsCount`) quando o disco ou a memória de um nó virar o limite. |
| **Valkey** | O chart não replica o Valkey: o cache continua sendo um **único pod**. Para um cache com failover, aponte o OneUptime para um Redis ou Valkey seu com Sentinel (`externalValkey.sentinel`), ou para o endpoint primário de um serviço gerenciado (`externalValkey`), não para um em modo cluster. |

> [!WARNING]
> `highAvailability: true` não move nenhum dado. Em uma instalação existente, os bancos de dados de instância única ficam onde estão, e as notas da instalação imprimem a atualização que move cada um para o seu operador, como descrevem os guias do chart – para o [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) e para o [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Ativar você mesmo qualquer um dos operadores iniciaria um banco de dados novo e vazio, então o chart recusa isso até que os dados sejam movidos.

## A retenção e como ela afeta o armazenamento

A retenção da telemetria é um **TTL do ClickHouse contado em dias**. Toda edição tem o padrão do projeto, em **Configurações do projeto > Telemetria e APM > Retenção de dados** (**Retenção Padrão (Dias)**); quando nada está definido, ele é de 15 dias. A [Enterprise Edition](/docs/self-hosted/enterprise) acrescenta substituições: por sinal (logs, traces, métricas, perfis), por severidade do log e status do trace, e por serviço ou recurso.

Logs, métricas, traces, exceções e perfis são apagados um dia por vez, na primeira meia-noite (horário do servidor do ClickHouse) depois do fim da retenção, o que evita que o ClickHouse reescreva cada dia deles a cada poucas horas enquanto expira. Cada retenção segue por conta própria: traces com erro mantidos por 90 dias não mantêm no disco o resto dos traces do mesmo dia. Pouco antes da meia-noite, ainda fica no disco até um dia a mais do que a janela de retenção: dimensione logs, métricas, traces, exceções e perfis para **dias de retenção + 1**.

Como a retenção multiplica o armazenamento do ClickHouse, decida-a antes de dimensionar o disco. Para guardar a telemetria mais antiga em um armazenamento mais barato, o chart do Helm pode movê-la para um bucket seu do S3, do GCS ou do Azure conforme o ClickHouse enche o volume dele: veja [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Para uma retenção de conformidade de vários anos, aumente a janela de retenção e dimensione o armazenamento do ClickHouse, ou o bucket dele, de acordo, ou exporte para um arquivo externo de sua escolha.

## Meça antes de se comprometer

O volume de telemetria varia enormemente com o detalhamento dos logs das aplicações, o número de namespaces, o intervalo de coleta e se há logging DEBUG ativado em algum lugar. Trate as camadas acima como pontos de partida: **colete dados do seu ambiente por pelo menos quatro semanas**, meça os GB reais por dia de cada sinal e depois dimensione a retenção e o armazenamento a partir de dados reais.

Depois que o OneUptime estiver rodando, **Admin Dashboard → Integridade do OneUptime → Capacidade** mede isso para você, em **Plano de capacidade**. Ele soma a telemetria que cada um dos últimos 30 dias ocupou, calcula em quanto o disco do ClickHouse se estabiliza e lê as verificações de capacidade. As camadas acima dizem por onde começar, não o máximo que um perfil aguenta. O plano só se guia por elas onde nenhum perfil foi escolhido; ele indica um maior assim que algo no servidor está justo: um limite quase atingido, ou telemetria recusada porque chega mais rápido do que o ClickHouse a armazena. Ele diz o que mediu e em quais dias, e mostra a mudança: no Kubernetes, um `helm upgrade` que define `scale` e, quando o volume do ClickHouse não tem espaço para uma vez e meia o tamanho em que os dados dele se estabilizam, o tamanho do volume; no Docker Compose, as linhas do `config.env` a adicionar antes de `npm start`.

## Próximos passos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Requisitos para uma instalação em um único servidor.
- [Arquitetura auto-hospedada](/docs/self-hosted/architecture): Como os componentes se encaixam.
- [Agente do Kubernetes](/docs/telemetry/kubernetes-agent): O coletor que envia a telemetria de um cluster.
- [Enterprise Edition](/docs/self-hosted/enterprise): As substituições de retenção e os outros recursos Enterprise.
:::

# Monitor de Docker Swarm

Um monitor de Docker Swarm acompanha os contêineres por trás das tarefas de serviço de um cluster Swarm e avisa você quando uma tarefa reinicia, esquenta demais ou fica sem memória. Ele lê as métricas de contêineres que o agente Docker Swarm do OneUptime envia, então nada é sondado de fora: instale o agente e depois crie o monitor a partir de um modelo ou da sua própria consulta.

A partir da versão 0.161.3 dos arquivos dele, o agente também envia a cada minuto o estado do próprio swarm, então um monitor pode acompanhar os próprios nós e serviços: um nó que não está pronto, ou um serviço que executa menos réplicas do que quer.

:::cards
- [Criar o monitor](#criar-um-monitor-de-docker-swarm): Seis passos no painel.
- [Modelos](#modelos-de-alerta-prontos): Sete alertas prontos, um incidente por nó, serviço ou tarefa.
- [Métricas](#métricas-coletadas): As métricas de contêiner com que você pode alertar.
- [Filtros](#configurações-do-monitor): Restringir um monitor a um serviço, uma tarefa ou uma imagem.
:::

## Como funciona

O agente Docker Swarm do OneUptime é executado em um nó manager. O coletor dele lê as estatísticas dos contêineres no daemon do Docker desse nó a cada 30 segundos, marca cada lote com o nome do cluster, `docker.swarm.cluster.name`, e as métricas de cada tarefa com o serviço e o nó dela. Um pequeno leitor de inventário ao lado dele lê os nós, serviços e tarefas do cluster pela API do Swarm a cada 5 minutos. Os primeiros dados registram o cluster no OneUptime.

A cada minuto, o leitor de inventário também lê do manager se cada nó está pronto e quantas réplicas cada serviço quer e executa, e envia isso como métricas. É assim que **Node Not Ready** e **Service Replicas Mismatch** ficam sabendo de um nó ou de um serviço com problemas em um ou dois minutos, não em cinco.

O coletor só vê os contêineres do nó em que roda. Para ter métricas de todos os nós, execute o coletor em cada nó com o mesmo `DOCKER_SWARM_CLUSTER_NAME`.

Um monitor de Docker Swarm está vinculado a um cluster. A cada minuto, ele executa sua consulta sobre as métricas dos contêineres desse cluster e compara o resultado com seus critérios.

```mermaid title="De um cluster Swarm ao incidente"
flowchart TB
    subgraph cluster["Seu cluster Swarm"]
        direction LR
        manager["Agente em<br/>um manager"]
        others["Coletores nos<br/>outros nós"]
    end
    manager -->|"métricas e<br/>inventário"| oneuptime["OneUptime"]
    others -->|"métricas"| oneuptime
    oneuptime -->|"primeiros dados"| registered["Cluster registrado"]
    oneuptime --> monitor["Monitor de<br/>Docker Swarm"]
    monitor -->|"a cada minuto"| criteria{"Critérios<br/>atendidos?"}
    criteria -->|"sim"| incident["Incidente<br/>ou alerta"]
    criteria -->|"não"| online["Monitor online"]
```

## Antes de começar

- **Instale o agente Docker Swarm** em um nó manager. O [guia do agente Docker Swarm](/docs/telemetry/docker-swarm) cobre a instalação e a atualização, e como executar o coletor nos outros nós.
- **Verifique se o cluster está registrado.** Ele aparece em **Produtos → Infraestrutura → Docker Swarm → Todos os clusters**, com o nome do `DOCKER_SWARM_CLUSTER_NAME` do agente, assim que chegam os primeiros dados.

## Criar um monitor de Docker Swarm

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**.

### Escolher Docker Swarm

Em **Tipo de monitor**, clique em **Mais tipos de monitor** e escolha **Docker Swarm** em **Infraestrutura**, ou digite `swarm` na caixa de busca. Informe um **Nome** – ele é usado nos títulos de incidentes e alertas – e clique em **Próximo**.

### Escolher o cluster

Em **Docker Swarm Monitor Configuration**, escolha o cluster em **Cluster do Docker Swarm**. Todo cluster que enviou dados está na lista. Depois da escolha, uma linha abaixo do campo diz se estão chegando dados. **Adicionar cluster Docker Swarm** abre passos de configuração com as suas chaves já preenchidas, que esperam os primeiros dados.

### Escolher o que monitorar

Um monitor novo começa com **Cluster Stopped Reporting**, em **Sobre o que alertar**. Para vigiar outra coisa:

- **Alterar** – escolha outro [modelo](#modelos-de-alerta-prontos). Ele define a métrica, a agregação, o intervalo de tempo e os limites, e substitui os critérios abaixo pelos dele. Você ainda pode mudar o **Intervalo de tempo**.
- **Custom Metric** (em **Mais campos**) – escolha uma métrica em **Docker Swarm Metric** e depois defina **Agregação** e **Intervalo de tempo**. Os [filtros](#configurações-do-monitor) a restringem a algumas tarefas.
- **Avançado** (em **Mais campos**) – monte você mesmo consultas e fórmulas em **Selecionar Métricas**. Use **Agrupar por** `resource.container.name` para avaliar cada tarefa separadamente.

### Revisar os critérios

Abra cada critério em **Critérios** e confira sua **Métrica**, **Agregação**, **Condição** e **Limite**. Um modelo os preenche. Com **Custom Metric** ou **Avançado**, o monitor começa com os [critérios padrão](#critérios-padrão), que só percebem uma métrica que não envia dados, então defina o seu próprio limite.

### Criar o monitor

Clique em **Criar monitor**. O OneUptime abre a página do monitor e o avalia a cada minuto. Os incidentes e alertas que ele gera também aparecem nas páginas **Incidentes** e **Alertas** do cluster.
:::

> [!TIP]
> Para configurar vários modelos de uma vez, abra o cluster em **Produtos → Infraestrutura → Docker Swarm** e vá para **Recomendações**. Escolha os modelos que quiser, escolha quem é acionado, e o OneUptime cria um monitor por modelo.

## Configurações do monitor

| Campo | Aba | O que faz |
| --- | --- | --- |
| **Cluster do Docker Swarm** | Todas | Obrigatório. Restringe cada consulta a `resource.docker.swarm.cluster.name`. As métricas de uma tarefa trazem `container.runtime=docker`, como as de um host Docker, e o agente nunca aplica `host.name`, então o monitor não filtra por nenhum dos dois. |
| **Nome do serviço** | Custom Metric, Avançado | Opcional. Correspondência exata com `resource.docker.swarm.service.name`, o serviço como `docker service ls` o nomeia, por exemplo `web` (`<stack>_web` em um stack). |
| **Nome do nó** | Custom Metric, Avançado | Opcional. Correspondência exata com `resource.docker.swarm.node.name`, o nome de host do nó como `docker node ls` o mostra, por exemplo `swarm-node-1`. O agente nesse nó o aplica a partir de `DOCKER_SWARM_NODE_NAME`. |
| **Nome do contêiner** | Custom Metric, Avançado | Opcional. Correspondência exata com `resource.container.name`. O contêiner de uma tarefa se chama `<service>.<slot>.<taskid>`, por exemplo `web.1.abc123`. |
| **Imagem do contêiner** | Custom Metric, Avançado | Opcional. Corresponde a `resource.container.image.name` com ou sem o digest que o Swarm fixa na imagem: `nginx:latest` também corresponde a `nginx:latest@sha256:…`, um digest que você digitar é ignorado, e um nome sem tag significa `:latest`. |
| **Docker Swarm Metric** | Custom Metric | Uma métrica do [catálogo](#métricas-coletadas). |
| **Agregação** | Custom Metric | Como as amostras são combinadas: **Média**, **Máximo**, **Mínimo**, **Soma** ou **Contagem**. Começa na agregação usual da métrica. |
| **Intervalo de tempo** | Todas | A janela móvel que a consulta lê, de **Past 1 Minute** a **Past 365 Days**. Um monitor novo começa em **Past 1 Minute**; os modelos definem a sua. |
| **Selecionar Métricas** | Avançado | O construtor de consultas: **Métrica**, **Agregar por**, **Filtrar por atributos**, **Agrupar por**, além de **Adicionar métrica** e **Adicionar fórmula** para combinar consultas. |

> [!NOTE]
> **Nome do serviço** e **Nome do nó** precisam dos arquivos do agente a partir da versão 0.161.2: os mais antigos não enviam nem o serviço nem o nó. [Atualize o agente](/docs/telemetry/docker-swarm#atualizando-o-agente) em cada nó em que ele roda.

## Modelos de alerta prontos

A lista **Sobre o que alertar** oferece sete modelos. Cada um monta um monitor completo: uma consulta, um critério que dispara e outro que recupera. **Node Not Ready** agrupa a consulta por nó, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** por serviço, `resource.docker.swarm.service.name`, e os modelos de tarefa por `resource.container.name`, então cada nó, serviço ou tarefa é avaliado separadamente e recebe o próprio incidente e o próprio alerta, cuja causa raiz lista os afetados e seus valores. Os limites são pontos de partida que você pode editar.

Os modelos de tarefa também leem apenas as tarefas do Swarm: um contêiner iniciado de outra forma em um nó, entre eles o do próprio agente, fica de fora. Uma consulta de **Custom Metric** ou **Avançado** lê todos os contêineres que o agente informa; o filtro **Nome do serviço** a restringe às tarefas de um serviço.

Salvo indicação contrária na tabela, um critério só dispara quando a condição vale em todos os minutos da sua janela, e se recupera 10% além do limite para que um valor oscilando na linha não fique mudando de estado.

| Modelo | Gravidade | Monitora | Dispara quando | Recupera quando |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Crítico | `container.memory.percent`, Count sobre todos os contêineres do cluster, últimos 10 minutos | Nenhum dado durante toda a janela | Os dados voltam a chegar |
| Node Not Ready | Crítico | `docker.swarm.node.ready`, Min por `resource.docker.swarm.node.name`, últimos 5 minutos | Abaixo de 1 | Em 1 |
| Service Replicas Mismatch | Aviso | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (ambas com Avg) por `resource.docker.swarm.service.name`, últimos 15 minutos | Acima de 0 | Em 0 ou menos |
| Task Down (Low Uptime) | Crítico | `container.uptime`, Min por tarefa, último 1 minuto | Qualquer valor está abaixo de 60 segundos | Todos os valores estão em 66 segundos ou mais |
| High Task CPU Usage | Aviso | `container.cpu.utilization`, Avg por tarefa, últimos 5 minutos | Acima de 80 (% de um núcleo) | Em 72 ou menos |
| High Task Memory Usage | Aviso | `container.memory.percent`, Avg por tarefa, últimos 5 minutos | Acima de 85% | Em 76,5% ou menos |
| High Task Process Count | Aviso | `container.pids.count`, Max por tarefa, últimos 5 minutos | Acima de 2000 | Em 1800 ou menos |

**Gravidade** é o rótulo que o seletor mostra. O incidente e o alerta que um modelo cria começam com a gravidade de incidente e de alerta mais alta do seu projeto; altere-as nos critérios.

> [!NOTE]
> **Cluster Stopped Reporting** dispara quando nada chega do cluster por dez minutos: os nós que executam o agente estão fora do ar, ou o agente parou, perdeu a rota até o OneUptime ou teve o token revogado. Ele se resolve quando os dados voltam. Quando os dados param, os outros modelos não têm nada para comparar e mantêm o último status, então é este que avisa você. Um nó sem tarefas continua enviando dados, porque o agente roda como um contêiner e envia os do seu próprio contêiner.

> [!NOTE]
> **Task Down (Low Uptime)** dispara com uma única amostra recente porque um reinício é um evento, não um nível. O Swarm dá a uma tarefa substituta um contêiner novo, e portanto uma série nova, e é por isso que o modelo procura um tempo de atividade abaixo de um minuto, e não um 0. Uma implantação ou um aumento de escala também o disparam, e ele se resolve quando as novas tarefas passam de um minuto de atividade. Uma tarefa que morre e não é substituída não envia nada, então não é detectada.

> [!NOTE]
> **Node Not Ready** e **Service Replicas Mismatch** leem as séries que o leitor de inventário do agente envia de um manager, a partir da versão 0.161.3 dos arquivos dele. Um agente mais antigo não envia nenhuma delas, então os dois modelos não têm nada para ler e nunca disparam: [atualize o agente](/docs/telemetry/docker-swarm#atualizando-o-agente); um sinal ao lado da versão dele na visão geral do cluster mostra quando ele está desatualizado. Service Replicas Mismatch espera quinze minutos para que uma atualização gradual, que substitui as tarefas de um serviço aos poucos, não acione ninguém. Um serviço do tipo job executa as tarefas até o fim, não tem réplicas que possam faltar e fica de fora.

## Métricas coletadas

O coletor do agente usa o receptor `docker_stats` do OpenTelemetry, então as métricas são as métricas de contêiner padrão, uma série por contêiner de tarefa. Não há métricas `docker_swarm_*`: nós, serviços e tarefas são acompanhados como inventário, nas páginas **Serviços**, **Tarefas**, **Nós** e relacionadas do cluster.

Ao lado delas, a partir da versão 0.161.3 dos arquivos dele, o leitor de inventário do agente envia a cada minuto o estado do próprio swarm: as três métricas em [Swarm](#swarm).

### CPU

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU usada pelo contêiner de uma tarefa em cada intervalo de 30 segundos, em que 100% é um núcleo de CPU inteiro. |

### Memória

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Memória usada pelo contêiner de uma tarefa. |
| `container.memory.percent` | % | Memória usada como porcentagem do limite do contêiner, ou da memória total do nó quando o serviço não define limite. |

### Rede

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Bytes recebidos pelo contêiner de uma tarefa. Um contador de toda a vida útil. |
| `container.network.io.usage.tx_bytes` | bytes | Bytes enviados pelo contêiner de uma tarefa. Um contador de toda a vida útil. |

### Contêiner

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `container.pids.count` | count | Tarefas dentro do contêiner de uma task: o controlador pids do cgroup conta threads além de processos. Um aumento repentino pode indicar uma fork bomb ou um vazamento de threads. |
| `container.uptime` | segundos | Há quanto tempo o contêiner de uma tarefa está em execução. Uma tarefa reagendada ou reiniciada começa um contêiner novo em 0. |

Cada série traz a identidade do contêiner como atributos de recurso: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (quando o agente sabe o nome do nó) e `resource.docker.swarm.cluster.name`.

### Swarm

| Métrica | Unidade | Descrição |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Se um nó está pronto, como os managers o veem: 1 enquanto está, 0 enquanto está fora do ar, desconectado ou desconhecido. Uma série por nó. |
| `docker.swarm.service.replicas.desired` | count | As tarefas que um serviço replicado ou global quer em execução: as réplicas dele, ou, em um serviço global, os nós em que ele deve rodar. Uma série por serviço. |
| `docker.swarm.service.replicas.running` | count | As tarefas do serviço que estão em execução. Abaixo do número desejado, faltam réplicas ao serviço. |

A série de um nó traz `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` e `resource.docker.swarm.node.role`; a de um serviço traz `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` e, em um stack, `resource.docker.swarm.stack.namespace`. As duas trazem `resource.docker.swarm.cluster.name`.

## Critérios de monitoramento

Um critério compara uma das consultas ou fórmulas do monitor com um limite. Os critérios de um monitor de Docker Swarm não têm **Tipo de filtro**: cada regra verifica o valor da métrica, com estes campos.

| Campo | O que faz |
| --- | --- |
| **Métrica** | A consulta ou fórmula a verificar, pelo nome da variável. |
| **Agregação** | Como os valores da janela viram uma única resposta: **Média**, **Soma**, **Valor máximo**, **Valor mínimo**, **Todos os valores** (todos os valores precisam corresponder, na janela inteira) ou **Qualquer valor** (basta um). |
| **Condição** | **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a**, **Igual a** ou **Diferente de** – ou uma condição de anomalia: **Anomalamente alto**, **Anomalamente baixo** ou **Anômalo**. **Sem dados** corresponde quando a consulta não retornou nada na janela, e **Com dados** quando retornou algo. **Previsão acima de** e **Previsão abaixo de** correspondem quando a tendência da métrica na janela tiver passado do limite ao fim de **Horizonte**. |
| **Limite** | O valor com que comparar. Uma lista de unidades fica ao lado quando a métrica tem unidade. Não aparece em condições de anomalia. |
| **Sensibilidade** | Só condições de anomalia. **Baixo** (4σ), **Médio** (3σ, o padrão) ou **Alto** (2σ). |
| **Janela de linha de base** | Só condições de anomalia. 14 dias (o padrão), 28, 60 ou 90 dias de histórico. |
| **Se não houver dados** | Em **Mais campos**. O que acontece quando a janela não tem amostras: **Ignore** (o padrão), **Treat As Zero** ou **Gatilho**. |

As condições de anomalia comparam cada valor com a mesma hora da semana na linha de base. Elas ficam em um estado "Learning", e não geram nada, até a janela de linha de base ter histórico suficiente. Este monitor filtra suas consultas por atributos, então cada consulta, e cada série de uma consulta agrupada, é comparada com o próprio histórico, até onde suas métricas são mantidas. Se isso for menos de duas semanas, uma soma, uma contagem ou uma consulta sobre um histograma permanece nesse estado para sempre, e todo o resto é comparado com todas as séries da métrica. Um percentil de um histograma sempre permanece nesse estado.

Cada critério também diz o que fazer quando corresponde: mudar o status do monitor, criar um alerta ou declarar um incidente. Os critérios são verificados de cima para baixo, e o primeiro que corresponde decide.

### Critérios padrão

Um monitor que você não cria a partir de um modelo começa com dois critérios:

| Ordem | Critério | Corresponde quando | Então |
| --- | --- | --- | --- |
| 1 | Verificar se _nome do monitor_ está offline | A primeira consulta não tem dados em toda a janela | Marca o monitor como **Offline** e declara o incidente "_nome do monitor_ está offline", que se resolve sozinho quando o monitor se recupera. |
| 2 | Verificar se _nome do monitor_ está online | A primeira consulta tem dados | Marca o monitor como **Operacional**. |

> [!IMPORTANT]
> Um valor de `0` é um dado, então uma métrica que costuma ser zero, como reinícios ou erros, não deixa o monitor offline. Para receber alertas sobre um valor, comece por um modelo ou adicione um critério com um limite. Quando nenhum dado chega e nenhum critério corresponde, o monitor mantém o status e os incidentes abertos continuam abertos: silêncio não é recuperação. O mesmo vale para um recurso que fica em silêncio enquanto outros enviam dados, até que ele volte a enviar, seja arquivado ou complete 24 horas em silêncio. O tempo em que o próprio OneUptime não recebia dados nunca conta como falta de dados: uma verificação cuja janela o inclui espera, como explica [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).

## Solução de problemas

:::details O cluster não aparece na lista Docker Swarm Cluster
Os clusters se registram sozinhos a partir dos dados do agente. Verifique se o agente está em execução em um nó manager, se `DOCKER_SWARM_CLUSTER_NAME` está definido e se o cluster aparece em **Produtos → Infraestrutura → Docker Swarm → Todos os clusters**. O [guia do agente Docker Swarm](/docs/telemetry/docker-swarm) traz as verificações a executar no nó.
:::

:::details Só algumas tarefas têm métricas
O coletor lê o daemon do Docker do nó em que roda, então só vê as tarefas desse nó. Execute o coletor em cada nó com o mesmo `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details Um monitor filtrado por serviço ou por nó não encontra dados
**Nome do serviço** e **Nome do nó** correspondem a `resource.docker.swarm.service.name` e `resource.docker.swarm.node.name`, que o agente envia a partir da versão 0.161.2 dos arquivos dele: [atualize-o](/docs/telemetry/docker-swarm#atualizando-o-agente). O nome do nó vem de `DOCKER_SWARM_NODE_NAME` no `.env` de cada nó, que o script de instalação grava; em um nó configurado de outra forma, adicione-o lá.
:::

:::details Todas as tarefas aparecem como uma única série
Agrupe pelo atributo de recurso, `resource.container.name`, como fazem os modelos. O `container.name` sem prefixo não corresponde a nada, então todas as tarefas se fundem em uma única série com o nome vazio.
:::

:::details Node Not Ready ou Service Replicas Mismatch nunca dispara
Os dois leem as séries que o leitor de inventário do agente envia a partir da versão 0.161.3 dos arquivos dele, e somente de um manager: [atualize o agente](/docs/telemetry/docker-swarm#atualizando-o-agente) e confira se o leitor de inventário roda em um manager (`docker node ls` precisa funcionar lá). A página **Métricas** do cluster mostra se `docker.swarm.node.ready` está chegando.
:::

## Próximos passos

:::cards
- [Agente Docker Swarm](/docs/telemetry/docker-swarm): Instalar e atualizar o agente que este monitor lê.
- [Monitor de Docker](/docs/monitor/docker-monitor): Monitorar os contêineres de um único host Docker.
- [Visão geral dos incidentes](/docs/incidents/index): O que acontece depois que um critério declara um incidente.
- [Agendamentos de plantão](/docs/on-call/schedules): Decidir quem é acionado quando uma tarefa falha.
:::

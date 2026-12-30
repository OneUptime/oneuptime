# Monitor de Kubernetes

Um monitor de Kubernetes alerta com base nas métricas que o agente de Kubernetes do OneUptime envia de um cluster: nós, pods, contêineres, cargas de trabalho, autoescaladores e o plano de controle. Comece por um modelo de alerta pronto, escolha uma única métrica ou escreva sua própria consulta e depois defina o limite que abre um alerta ou um incidente.

:::cards
- [Instalar o agente](/docs/monitor/kubernetes-agent): Um único comando do Helm coloca o cluster no OneUptime.
- [Criar o monitor](#criar-um-monitor-de-kubernetes): Escolher o cluster e depois um modelo, uma métrica ou uma consulta.
- [Modelos de alerta](#modelos-de-alerta-prontos): Vinte e seis alertas prontos, de um cluster silencioso a etcd.
- [Critérios](#critérios-de-monitoramento): Limites estáticos e detecção de anomalias.
:::

## Como funciona

O agente envia as métricas do cluster para o OneUptime via OTLP, cada uma marcada com o nome do cluster (`k8s.cluster.name`, o `clusterName` do chart). Os primeiros dados de um nome novo registram o cluster em **Kubernetes**, e a partir daí o cluster pode ser escolhido em um monitor de Kubernetes. A cada minuto, o monitor consulta essas métricas no seu **Intervalo de tempo**, agrega os valores e compara o resultado com seus critérios.

```mermaid title="Das métricas do cluster ao incidente"
flowchart TB
    agent["Agente de Kubernetes"] -->|"Métricas OTLP"| metrics["Métricas do cluster"]
    metrics --> monitor["Monitor de Kubernetes"]
    monitor -->|"Critérios atendidos"| incident["Alerta ou incidente"]
```

## Antes de começar

- O agente de Kubernetes do OneUptime em execução no cluster. Consulte [Agente Kubernetes (instalação via Helm)](/docs/monitor/kubernetes-agent); o cluster aparece em **Kubernetes** alguns minutos depois da instalação.
- Para os modelos do plano de controle (**etcd No Leader**, **API Server Request Saturation**, **Scheduler Backlog**): a coleta do plano de controle pelo agente, `controlPlane.enabled`, que lê o API server de imediato; o etcd e o scheduler também precisam ter os endpoints deles listados (veja [Ative o monitoramento do plano de controle](/docs/telemetry/kubernetes-agent#ative-o-monitoramento-do-plano-de-controle)). Clusters gerenciados (EKS, GKE, AKS) não expõem esses endpoints, então esses monitores nunca recebem dados neles.
- Para os modelos de custo (**Cluster Daily Cost Over Budget**, **Namespace Daily Cost Over Budget**, **High Idle Spend**): o monitoramento de custos do agente, que fica desativado até você ativá-lo com `--set cost.enabled=true` (veja [Observabilidade de custos do Kubernetes](/docs/telemetry/kubernetes-cost)).

## Criar um monitor de Kubernetes

:::steps
### Começar um monitor novo

Acesse **Monitores** e clique em **Criar monitor**. Em **Mais tipos de monitor**, escolha **Kubernetes** – ou digite `k8s` na caixa de busca.

### Escolher o cluster

Selecione-o em **Cluster Kubernetes**. A lista contém todo cluster a partir do qual o agente informou. Depois da escolha, uma linha abaixo do campo diz se estão chegando dados. **Adicionar cluster Kubernetes** abre passos de configuração com as suas chaves já preenchidas, que esperam os primeiros dados.

### Escolher o que monitorar

Um monitor novo começa com **Cluster Stopped Reporting**, em **Sobre o que alertar**; **Alterar** escolhe outro modelo. **Custom Metric** e **Avançado** ficam em **Mais campos**:

| Onde | O que você escolhe |
| --- | --- |
| **Sobre o que alertar** | Um [modelo de alerta pronto](#modelos-de-alerta-prontos). Ele preenche a métrica, o escopo, o intervalo de tempo e os critérios; você ainda pode mudar o **Intervalo de tempo**. |
| **Custom Metric** | Uma métrica do [catálogo de métricas](#catálogo-de-métricas) e depois seu **Escopo do recurso**, filtros, **Agregação** (Média, Máximo, Mínimo, Soma ou Contagem) e **Intervalo de tempo**. |
| **Avançado** | O **Escopo do recurso**, os filtros e o **Intervalo de tempo**, além das suas próprias consultas de métricas e fórmulas em **Selecionar Métricas**, com um gráfico ao vivo do resultado. |

### Definir os critérios

Defina quando o monitor muda de status e quando abre um alerta ou um incidente – consulte [Critérios de monitoramento](#critérios-de-monitoramento). Um modelo já os preencheu: revise os limites, as gravidades e as políticas de plantão.

### Salvar o monitor

Conclua o formulário e salve. O monitor aparece em **Monitores**, e seu status segue os seus critérios desde a primeira avaliação.
:::

## Opções de configuração

### Escopo do recurso e filtros

**Escopo do recurso** define o nível em que a métrica é avaliada e decide quais filtros o formulário mostra. Todos os filtros são opcionais.

| Escopo | Monitora | Filtros |
| --- | --- | --- |
| Cluster | O cluster inteiro | — |
| Namespace | Os recursos de um namespace | **Namespace** |
| Carga de trabalho | Um deployment, statefulset, daemonset, job ou cronjob | **Namespace**, **Tipo de Carga de Trabalho**, **Nome da Carga de Trabalho** |
| Nó | Um nó do cluster | **Nome do nó** |
| Pod | Um pod | **Namespace**, **Nome do Pod** |

As métricas de um contêiner e de um pod carregam os nomes das cargas de trabalho às quais o pod pertence (o pod de um Deployment carrega o nome do Deployment e o do seu ReplicaSet), então o escopo Carga de trabalho monitora os contêineres e pods dessa carga de trabalho. As métricas próprias de uma carga de trabalho, como os pods com falha de um Job, carregam apenas o nome da sua própria carga de trabalho: limite-as ao tipo dessa carga de trabalho.

### Intervalo de tempo

**Intervalo de tempo** é a janela que a consulta de métricas cobre a cada avaliação do monitor, de **Past 1 Minute** a **Past 365 Days**. Janelas curtas (de 1 a 15 minutos) servem para alertas; as mais longas suavizam métricas ruidosas.

### Consultas de métricas e fórmulas

Na aba **Avançado**, cada consulta indica uma métrica, como seus valores são agregados e filtros de atributos opcionais. Uma **fórmula** combina consultas com aritmética – os modelos de utilização de nós, por exemplo, dividem o uso pela capacidade alocável.

## Catálogo de métricas

A aba **Custom Metric** oferece estas métricas, agrupadas por tipo de recurso:

| Categoria | Métricas |
| --- | --- |
| Pod | Consumo de CPU do Pod, Uso de memória do Pod, Fase do Pod (código), Uso do sistema de arquivos do Pod, Capacidade do volume, Espaço livre do volume, Utilização do limite de memória do Pod, Utilização do limite de CPU do Pod, E/S de rede do Pod (acumulada, ambas as direções) |
| Nó | Consumo de CPU do nó, CPU alocável do nó, Uso de memória do nó, Working set de memória do nó, Uso do sistema de arquivos do nó, Memória alocável do nó, Condição Ready do nó, Condição MemoryPressure do nó, Condição DiskPressure do nó, Condição PIDPressure do nó, Sistema de arquivos disponível do nó, Capacidade do sistema de arquivos do nó |
| Contêiner | Reinicializações do contêiner, Reinicializações do contêiner (aumento), Limite de CPU do contêiner, Solicitação de CPU do contêiner, Limite de memória do contêiner, Solicitação de memória do contêiner, Contêiner pronto, Sistema de arquivos disponível do contêiner, Capacidade do sistema de arquivos do contêiner |
| Carga de trabalho | Réplicas disponíveis do Deployment, Réplicas desejadas do Deployment, Nós desejados do DaemonSet, Nós agendados incorretamente do DaemonSet, Nós prontos do DaemonSet, Réplicas desejadas do StatefulSet, Réplicas prontas do StatefulSet, Pods com falha do Job, Pods com falha do Job (aumento), Pods bem-sucedidos do Job |
| HPA | Réplicas atuais do HPA, Réplicas desejadas do HPA, Réplicas máximas do HPA, Réplicas mínimas do HPA |
| Plano de controle | etcd tem um líder, Solicitações em andamento do servidor de API, Pods pendentes do agendador |
| Custo | Custo do cluster, Custo ocioso, Custo da carga de trabalho, Eficiência de custo da carga de trabalho |

> [!NOTE]
> **Consumo de CPU do Pod** e **Consumo de CPU do nó** estão em núcleos, não em porcentagem: `0.18` é 0,18 de um núcleo. **Fase do Pod (código)** é um código (1 Pending, 2 Running, 3 Succeeded, 4 Failed, 5 Unknown) – agregue-o com Máximo ou Mínimo, nunca com Soma. As métricas do plano de controle só chegam quando a coleta do plano de controle pelo agente está ativada. **Condição Ready do nó** vale 1 em Ready, 0 em NotReady e -1 em Unknown, que é o que um nó que caiu informa: alerte abaixo de 1. **Reinicializações do contêiner** é o contador acumulado de reinícios do contêiner; **Reinicializações do contêiner (aumento)** é o que o agente envia com cada amostra: os reinícios desde a sua amostra anterior do contêiner, então a soma numa janela dá os reinícios nela. Ela carrega o que **Reinicializações do contêiner** carrega, incluindo os nomes das cargas de trabalho do pod do contêiner, mas não o ID do contêiner, que muda a cada reinício. **Pods com falha do Job** é o contador acumulado de pods com falha de um Job; **Pods com falha do Job (aumento)** é o que o agente envia com cada amostra: os pods do Job que falharam desde a sua amostra anterior do Job, então a soma numa janela dá as falhas nela. Ela carrega o que **Pods com falha do Job** carrega: o nome e o namespace do Job.

## Critérios de monitoramento

### O que é avaliado

Esses monitores sempre avaliam o **Valor da métrica** – o valor da consulta de métricas ou da fórmula configurada. O formulário de critérios não tem seletor de tipo de filtro; ele mostra **Métrica**, **Agregação**, **Condição** e **Limite**.

### Tipos de agregação

| Agregação | Descrição |
| --- | --- |
| Média | Valor médio na janela de tempo |
| Soma | Soma de todos os valores |
| Valor máximo | Valor mais alto na janela de tempo |
| Valor mínimo | Valor mais baixo na janela de tempo |
| Todos os valores | Todos os valores precisam atender ao critério e cobrir toda a janela de tempo |
| Qualquer valor | Pelo menos um valor precisa corresponder |

### Condições

Limites estáticos são comparados com o **Limite** que você informa: **Maior que**, **Menor que**, **Maior ou igual a**, **Menor ou igual a**, **Igual a** e **Diferente de**. **Sem dados** corresponde quando a consulta não retornou nada na janela, e **Com dados** quando retornou algo.

A detecção de anomalias por linha de base não precisa de limite. Escolha uma destas condições, e o formulário mostra **Sensibilidade** e **Janela de linha de base** no lugar:

| Condição | Corresponde quando o valor |
| --- | --- |
| **Anomalamente alto** | Sobe acima da faixa esperada |
| **Anomalamente baixo** | Cai abaixo da faixa esperada |
| **Anômalo** | Sai da faixa esperada em qualquer direção |

Cada amostra é comparada com uma linha de base da mesma hora da semana construída a partir da **Janela de linha de base** (14 dias por padrão; 28, 60 ou 90 dias). **Sensibilidade** define a largura da faixa esperada: **Baixo (4σ — apenas desvios graves)**, **Médio (3σ — recomendado)**, o padrão, ou **Alto (2σ — mais ruidoso, serviços muito estáveis)**. As condições de anomalia ficam em um estado "Learning" e não produzem alertas até essa hora da semana ter duas semanas de histórico. Este monitor filtra suas consultas por atributos, então cada consulta, e cada série de uma consulta agrupada, é comparada com o próprio histórico, até onde suas métricas são mantidas. Se isso for menos de duas semanas, uma soma, uma contagem ou uma consulta sobre um histograma permanece nesse estado para sempre, e todo o resto é comparado com todas as séries da métrica. Um percentil de um histograma sempre permanece nesse estado.

**Se não houver dados**, em **Mais campos**, decide o que acontece quando a consulta não retorna nada na janela: **Ignore** (o padrão) não corresponde, **Gatilho** trata o silêncio como o problema e **Treat As Zero** compara um zero. O tempo em que o próprio OneUptime não estava recebendo nunca é ausência de dados: uma verificação cuja janela contém esse tempo espera no lugar, como explica [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).

## Modelos de alerta prontos

A lista de **Sobre o que alertar** traz estes modelos, agrupados por categoria. Cada um preenche dois critérios: um que marca o monitor como offline e abre um incidente e um alerta enquanto a condição vale, e outro que o traz de volta para online quando ela deixa de valer.

| Modelo | Categoria | Dispara quando | Gravidade |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | Disponibilidade | Nenhum dado chega do agente do cluster por 10 minutos | Crítico |
| CrashLoopBackOff Detection | Carga de trabalho | Um contêiner reiniciou mais de uma vez em 15 minutos e ficou pronto menos da metade desse tempo | Crítico |
| Pod Stuck in Pending | Agendamento | Algum pod está na fase Pending em todas as amostras de uma janela de 15 minutos | Aviso |
| Node Not Ready | Nó | Um nó informa NotReady ou para de informar seu status (Unknown) | Crítico |
| Node Under Pressure | Nó | Um nó informa MemoryPressure, DiskPressure ou PIDPressure por 10 minutos | Aviso |
| High Node CPU Utilization | Nó | O uso médio de CPU de um nó passa de 90% da CPU alocável | Aviso |
| High Node Memory Utilization | Nó | O working set médio de memória de um nó passa de 85% da memória alocável | Aviso |
| Deployment Replica Mismatch | Carga de trabalho | Um deployment tem menos réplicas disponíveis do que o desejado por 15 minutos | Aviso |
| StatefulSet Replica Mismatch | Carga de trabalho | Um StatefulSet tem menos réplicas prontas do que o desejado por 15 minutos | Aviso |
| Job Failures | Carga de trabalho | Um pod de um job falhou em 15 minutos | Aviso |
| etcd No Leader | Plano de controle | O etcd não tem líder eleito | Crítico |
| API Server Request Saturation | Plano de controle | O servidor de API mantém 200 ou mais requisições em andamento durante toda a janela | Crítico |
| Scheduler Backlog | Agendamento | A fila de pods pendentes do scheduler não fica vazia por 5 minutos | Aviso |
| High Node Disk Usage | Armazenamento | O sistema de arquivos de um nó está mais de 85% cheio | Aviso |
| Node Image Disk Almost Full | Armazenamento | O disco em que um nó mantém as imagens de contêiner está mais de 85% cheio | Aviso |
| PVC Almost Full | Armazenamento | Uma reivindicação de volume persistente está mais de 90% cheia | Aviso |
| DaemonSet Pods Not Ready | Carga de trabalho | Um DaemonSet tem nós sem um pod seu pronto por 15 minutos | Aviso |
| DaemonSet Misscheduled Nodes | Carga de trabalho | Um DaemonSet executa pods em nós que não correspondem mais ao seu seletor de nós, afinidade ou tolerâncias | Aviso |
| High Node CPU Request Commitment | Nó | A soma das requisições de CPU dos contêineres de um nó passa de 90% da CPU alocável | Aviso |
| High Node Memory Request Commitment | Nó | A soma das requisições de memória dos contêineres de um nó passa de 90% da memória alocável | Aviso |
| HPA Saturated at Max Replicas | Carga de trabalho | Um HPA escalado acima do seu `minReplicas` opera em 90% ou mais do seu `maxReplicas` | Crítico |
| Pod Memory Saturating Container Limit | Carga de trabalho | Um pod usa mais de 90% do limite de memória dos seus contêineres | Crítico |
| Pod CPU Saturating Container Limit | Carga de trabalho | Um pod usa mais de 90% do limite de CPU dos seus contêineres | Aviso |
| Cluster Daily Cost Over Budget | Custo | O custo do cluster no último dia passa de 100, um orçamento para você ajustar ao seu | Aviso |
| Namespace Daily Cost Over Budget | Custo | O custo de um namespace no último dia passa de 20, um orçamento para você ajustar ao seu | Aviso |
| High Idle Spend | Custo | Mais de 40% do custo do cluster no último dia foi gasto com capacidade ociosa | Aviso |

Os modelos baseados em métricas por objeto avaliam cada nó, pod, deployment, job, DaemonSet ou HPA separadamente, então um cluster com vários pods com problema recebe um incidente por pod em vez de um único para o cluster inteiro.

Os modelos de custo leem as métricas que o OneUptime grava a partir das linhas de custo por hora do agente, um ponto por hora, então somam o último dia; os orçamentos deles ficam na moeda do cluster, USD por padrão.

**High Node CPU Request Commitment** e **High Node Memory Request Commitment** contam apenas as requisições (requests) dos pods que não terminaram, como faz o escalonador. O cluster continua informando as requisições de um pod em Succeeded ou Failed, como o de um Job concluído, até que o pod seja excluído: essas não são contadas.

**Node Image Disk Almost Full** lê o disco em que, segundo o kubelet, cada contêiner em execução grava os próprios arquivos, porque o agente não informa por si só o disco de imagens de um nó. Nas configurações habituais é o disco de imagens, mas não em todo nó: onde um nó mantém as imagens no sistema de arquivos raiz, como a maioria, é o sistema de arquivos raiz, então o modelo dispara junto com **High Node Disk Usage**; com o sistema de arquivos de imagens dividido do kubelet (`KubeletSeparateDiskGC`), é o disco em que os contêineres gravam, e não o das imagens; e um nó sem contêiner em execução não informa nada. As recomendações de um cluster o oferecem quando algum nó mantém as imagens em um disco próprio, o que a lista de nós então mostra na coluna **Disco de imagens**; a lista de **Sobre o que alertar** o traz para qualquer cluster. Por padrão, o kubelet apaga as imagens não usadas quando um disco que guarda as imagens chega a 85% de ocupação e despeja pods quando menos de 15% dele está livre, então este modelo e **High Node Disk Usage** disparam em 85% e trazem o monitor de volta para online em 80%, o nível a que a limpeza de imagens leva o disco. Em um nó cujas imagens têm um disco próprio, o kubelet despeja pods pelo sistema de arquivos raiz a partir de 90%, então ali **High Node Disk Usage** dispara antes de o despejo começar.

**Cluster Stopped Reporting** dispara quando nada chega do agente do cluster por dez minutos: o agente foi desinstalado ou falha repetidamente, sua chave de API foi revogada, ele perdeu a rota até o OneUptime ou o servidor de API do cluster parou de responder a ele. Ele se resolve quando os dados voltam. Quando os dados param, os outros modelos não têm nada para comparar e mantêm o último status, então é este que avisa você.

> [!NOTE]
> **CrashLoopBackOff Detection** soma `k8s.container.restarts.increase`, que o agente envia com cada amostra: os reinícios desde a sua amostra anterior do contêiner. Assim conta cada reinício, por mais distantes que estejam as amostras, se resolve sozinho quando os reinícios param, e um pod recriado começa uma contagem nova em vez de ser lido como reinícios. Um agente mais antigo não envia `k8s.container.restarts.increase`: [atualize-o](/docs/monitor/kubernetes-agent#atualização) primeiro. Um monitor criado a partir do modelo antes disso lê quanto `k8s.container.restarts` cresceu dentro de cada minuto, o que deixa passar cerca de metade dos reinícios de um crash loop: exclua-o e crie o modelo de novo.

> [!NOTE]
> **Job Failures** soma `k8s.job.failed_pods.increase`, que o agente envia com cada amostra: os pods do Job que falharam desde a sua amostra anterior do Job. Assim conta cada falha, por mais distantes que estejam as amostras, se resolve sozinho quando as falhas param, e um Job recriado com o mesmo nome começa uma contagem nova em vez de ser lido como falhas. As falhas anteriores à primeira amostra de um Job pelo agente são o ponto de partida da sua contagem, então um Job que falha no seu primeiro meio minuto e nunca tenta de novo pode passar despercebido. Um agente mais antigo não envia `k8s.job.failed_pods.increase`: [atualize-o](/docs/monitor/kubernetes-agent#atualização) primeiro. Um monitor criado a partir do modelo antes disso lê quanto `k8s.job.failed_pods` cresceu dentro de cada minuto, o que deixa passar cerca de metade das falhas: exclua-o e crie o modelo de novo.

### Pegar as causas, não só os sintomas

Os modelos de nível de nó (High Node CPU Utilization, High Node Memory Utilization, Node Not Ready, Pod Stuck in Pending) disparam no *fim* de uma cadeia de esgotamento de recursos, quando o cluster já está degradado. Três modelos disparam no *início* dela, que costuma ser onde está a correção:

- **Pod Memory Saturating Container Limit** e **Pod CPU Saturating Container Limit** pegam uma carga de trabalho encostada nos próprios limites. Passar de um limite de memória causa um OOMKill imediato; passar de um limite de CPU faz o kernel limitar o pod, que fica mais lento sem nunca dar erro. Os dois são a causa habitual por trás de CrashLoopBackOff e de latência sem explicação.
- **HPA Saturated at Max Replicas** pega um autoescalador sem folga. Uma carga de trabalho com limites por pod baixos demais é limitada ou encerrada, o que infla justamente a métrica em que o HPA se baseia para escalar – então o autoescalador continua adicionando réplicas igualmente sem recursos, até chegar ao teto. Aumentar os limites é a correção; aumentar `maxReplicas` piora a situação.

Ative-os juntos em todo namespace que executa uma carga de trabalho com autoescalonamento: a combinação separa "precisa mesmo de mais capacidade" de "tem poucos recursos por pod".

> [!NOTE]
> Os dois modelos de limite de pod dividem o uso do pod pela **soma** dos limites dos seus contêineres, então pods com sidecars são medidos corretamente. O valor de memória de pod do kubelet inclui cache de páginas recuperável, então uma carga de trabalho que usa muitos arquivos pode ficar alta no modelo de memória sem nunca sofrer OOMKill: leia como "chegando perto do limite", e não como "prestes a ser encerrado".

## Solução de problemas

:::details O cluster não aparece na lista Cluster Kubernetes
Os clusters se registram sozinhos a partir dos dados do agente, com o `clusterName` com que o agente foi instalado. Verifique se os pods do agente estão em execução e se o cluster aparece em **Produtos → Infraestrutura → Kubernetes → Todos os clusters**. [Agente Kubernetes (instalação via Helm)](/docs/monitor/kubernetes-agent) cobre a instalação e o que verificar quando nenhum dado chega.
:::

:::details Um modelo do plano de controle nunca dispara
**etcd No Leader**, **API Server Request Saturation** e **Scheduler Backlog** leem métricas que só a coleta do plano de controle pelo agente obtém. Ative `controlPlane.enabled` nos valores do Helm do agente; ela vem desativada por padrão. Isso lê o API server. O etcd e o scheduler rodam nos nós do plano de controle, então **etcd No Leader** e **Scheduler Backlog** também precisam de `controlPlane.etcd.endpoints` e `controlPlane.scheduler.endpoints` definidos com endereços que o pod do agente consiga alcançar (veja [Ative o monitoramento do plano de controle](/docs/telemetry/kubernetes-agent#ative-o-monitoramento-do-plano-de-controle)). Clusters gerenciados (EKS, GKE, AKS) não expõem esses endpoints, então neles esses monitores nunca recebem dados.
:::

:::details Um limite de CPU nunca dispara
**Consumo de CPU do Pod** e **Consumo de CPU do nó** estão em núcleos, não em porcentagem, então um limite de `80` significa 80 núcleos. Defina o limite em núcleos, ou comece por **High Node CPU Utilization** ou **Pod CPU Saturating Container Limit**, que comparam uma porcentagem.
:::

:::details CrashLoopBackOff Detection não disparou com um reinício
O modelo dispara quando um contêiner reinicia mais de uma vez em 15 minutos enquanto ficou pronto menos da metade desse tempo, então uma reinicialização isolada (ou um contêiner que reiniciou e voltou logo) não alerta. Ele lê `k8s.container.restarts.increase`, que um agente mais antigo não envia: [atualize o agente](/docs/monitor/kubernetes-agent#atualização). Um monitor criado a partir do modelo antes disso lê quanto `k8s.container.restarts` cresceu entre duas amostras do mesmo minuto, e deixa passar os reinícios entre as amostras de dois minutos: exclua-o e crie o modelo de novo. Se `filters.metrics.include` lista as métricas que o agente envia, adicione `k8s.container.restarts.increase`. Um monitor limitado a uma carga de trabalho também precisa dos nomes das cargas de trabalho em `k8s.container.restarts.increase`, que um agente mais antigo envia sem eles: [atualize o agente](/docs/monitor/kubernetes-agent#atualização).
:::

:::details Job Failures não disparou com um Job com falha
O modelo dispara quando um pod de um Job falha em 15 minutos, e se resolve quinze minutos após a última falha. Ele lê `k8s.job.failed_pods.increase`, que um agente mais antigo não envia: [atualize o agente](/docs/monitor/kubernetes-agent#atualização). Um monitor criado a partir do modelo antes disso lê quanto `k8s.job.failed_pods` cresceu entre duas amostras do mesmo minuto, e deixa passar as falhas entre as amostras de dois minutos: exclua-o e crie o modelo de novo. As falhas anteriores à primeira amostra de um Job pelo agente são o ponto de partida da sua contagem, então um Job cujo único pod falha no seu primeiro meio minuto passa despercebido. Se `filters.metrics.include` lista as métricas que o agente envia, adicione `k8s.job.failed_pods.increase`. Um monitor limitado a uma carga de trabalho deve nomear o próprio Job: os pods com falha de um Job carregam o nome e o namespace dele, não o CronJob que o criou.
:::

## Próximos passos

:::cards
- [Agente Kubernetes (instalação via Helm)](/docs/monitor/kubernetes-agent): Instalar, atualizar e ajustar o agente com o Helm.
- [Agente Kubernetes](/docs/telemetry/kubernetes-agent): Filtros de namespace, métricas do plano de controle, filtros de gravidade de logs e o agente de IA.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alertar com base em qualquer métrica, incluindo as métricas personalizadas e eBPF do agente.
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Colocar o pod ou o nó que violou o limite nos títulos dos incidentes.
:::

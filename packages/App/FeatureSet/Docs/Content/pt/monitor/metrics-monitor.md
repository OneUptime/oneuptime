# Monitor de métricas

Um monitor de métricas consulta as métricas que seus aplicativos e sua infraestrutura enviam ao OneUptime, combina-as com fórmulas quando você precisa de uma razão ou de um total, e compara o resultado com seus critérios em um intervalo de tempo móvel. Use-o para taxas de requisições, proporções de erros, profundidade de filas, CPU, memória e disco (qualquer série numérica), com um alerta por host ou por contêiner quando você o agrupa.

:::cards
- [Criar o monitor](#criar-um-monitor-de-métricas): Consultas, fórmulas, um intervalo de tempo e critérios.
- [Como ele é avaliado](#como-ele-é-avaliado): Pontos de dados, fórmulas e a agregação dos critérios.
- [Exemplo prático](#exemplo-prático-uma-fila-que-cresce): Os mesmos dados com cada agregação.
- [Alertas por série](#alertas-por-série-group-by): Um alerta por host, contêiner ou ponto de montagem.
:::

## Como funciona

```mermaid title="Das consultas de métricas a um status, a cada minuto"
flowchart TB
    Src["Aplicativos e hosts"] -->|OpenTelemetry| Store[("Métricas no OneUptime")]
    Store --> Query["Consultas a, b<br/>um ponto de dados por intervalo"]
    Query --> Formula["Fórmulas, como a / b * 100"]
    Formula --> Reduce["Agregação do critério<br/>Média, Máximo, Any Value"]
    Reduce --> Check{"Condição atendida?"}
    Check -->|Sim| Act["Mudar o status,<br/>alerta ou incidente"]
```

A cada minuto, o OneUptime executa cada consulta de métricas do monitor sobre o seu intervalo de tempo. Uma consulta retorna um ponto de dados por intervalo de agrupamento, e as fórmulas combinam as consultas intervalo a intervalo. Cada critério então reduz os pontos de dados da consulta ou da fórmula que verifica (à sua média, ao seu máximo ou a um teste de cada ponto) e compara o resultado com o seu limite.

## Antes de começar

- Seus aplicativos ou sua infraestrutura enviam métricas ao OneUptime pelo OpenTelemetry. Veja [OpenTelemetry](/docs/telemetry/open-telemetry).
- Saiba o nome da métrica e os atributos pelos quais você quer filtrar ou agrupar. As listas **Métrica** e **Agrupar por** só oferecem nomes e atributos que o OneUptime já recebeu.

## Criar um monitor de métricas

:::steps
### Começar um novo monitor

Vá para **Monitores** e clique em **Criar monitor**. Ou, no explorador de métricas, monte o gráfico que você quer observar e clique em **Criar monitor a partir desta visualização**: o novo monitor já começa com as consultas dele.

### Escolher Metrics

Em **Tipo de monitor**, clique em **Mais tipos de monitor** e escolha **Métricas** em **Telemetria**, ou digite `metrics` na caixa de pesquisa. Digite um **Nome** e clique em **Próximo**.

### Adicionar as consultas de métricas

Em **Métrica a observar**, escolha uma **Métrica** e como agregá-la com **Agregar por**. Abra **Filtros e agrupamento** para filtrar por atributos ou para agrupar com **Agrupar por**. Clique em **Adicionar métrica** para outra consulta, ou em **Adicionar fórmula** para combiná-las. O gráfico abaixo das consultas mostra as últimas horas, com o valor da regra como uma linha vermelha, para você ver os valores que a regra vai verificar.

### Dizer quando alertar

Em **Quando alertar**, escolha em **Medido como** como a métrica é medida, uma **Janela de tempo**, uma **Condição** e um **Valor**. Quando a etapa tem mais de uma consulta ou fórmula, escolha também a **Métrica** que a regra lê. A frase abaixo deles repete a regra em palavras simples.

### Escolher o que acontece

Em **O que acontece**, escolha **Criar um alerta**, **Declarar um incidente** ou **Ambos**, e dê a ele um título e uma severidade. Enquanto a regra corresponde, o monitor mostra o status indicado em **Mais campos**; quando deixa de corresponder, o monitor volta ao seu status padrão e o alerta ou o incidente se resolve sozinho.

### Criar o monitor

Clique em **Criar monitor**. O monitor abre na sua página **Visão geral**, e sua primeira avaliação acontece em até um minuto. O cartão no topo da página mostra o que o monitor verifica, como ele o lê, nas últimas três horas: o valor de cada critério é uma linha sobre a consulta ou fórmula que ele compara, com o lado que alerta sombreado, e as mudanças de status do monitor e os incidentes e alertas que ele abre ficam marcados na linha do tempo, para você ver o quão perto a métrica está de alertar. Escolha outro intervalo de tempo, arraste sobre um gráfico para ampliar ou altere e adicione métricas ali mesmo; um valor sobre uma soma ou uma contagem é desenhado em intervalos cujos pontos duram um minuto, como o monitor os conta.
:::

## O que ele consulta

### Consultas de métricas

| Campo | O que faz | Padrão |
| --- | --- | --- |
| **Métrica** | A métrica a consultar. | Obrigatório |
| **Agregar por** | Como os valores de cada intervalo de tempo são combinados em um ponto de dados: Méd, Soma, Min, Max, Contagem, ou um percentil (P50, P75, P90, P95 ou P99). | Méd |
| **Filtrar por atributos** (em **Filtros e agrupamento**) | Somente as séries cujos atributos atendem a estas condições. | Nenhum filtro |
| **Agrupar por** (em **Filtros e agrupamento**) | Uma série por valor único destes atributos (veja [Alertas por série](#alertas-por-série-group-by)). | Uma só série |

Cada consulta e cada fórmula recebe uma variável (`a`, `b`, `c` e assim por diante), na ordem em que você as adiciona. Um critério indica por essa variável a consulta ou a fórmula que compara, e não é salvo quando o monitor não tem nenhuma com esse nome. Um monitor salvo antes de o OneUptime verificar isso ainda pode ter um critério assim: em vez disso, ele é avaliado pela primeira consulta, e a página do monitor e o log das verificações dizem isso até você escolher outra.

### Fórmulas

Uma fórmula combina variáveis de consulta com `+`, `-`, `*`, `/`, `%`, `^` e parênteses, intervalo a intervalo. Você pode escrever as variáveis com ou sem um `$` na frente:

- `a / b * 100`: a parte de `b` que `a` representa, em porcentagem
- `a + b`: duas métricas somadas
- `a - b`: a diferença entre elas

### Janela de tempo móvel

A **Janela de tempo** em **Quando alertar** define até onde cada avaliação olha para trás: **Último 1 minuto**, **Últimos 5 minutos**, **Últimos 10 minutos**, **Últimos 15 minutos**, **Últimos 30 minutos**, **Última 1 hora**, **Últimas 2 horas**, **Últimas 3 horas**, **Últimas 6 horas**, **Últimas 12 horas**, **Últimas 24 horas**, **Últimos 2 dias**, **Últimos 3 dias**, **Últimos 7 dias**, **Últimos 14 dias**, **Últimos 30 dias**, **Últimos 60 dias**, **Últimos 90 dias**, **Últimos 180 dias** ou **Últimos 365 dias**.

Quanto maior a janela, mais largo é cada intervalo de agrupamento, então um ponto de dados representa mais tempo:

| Janela de tempo | Um ponto de dados por |
| --- | --- |
| De Último 1 minuto a Últimas 3 horas | minuto |
| Últimas 6 horas, Últimas 12 horas | 5 minutos |
| Últimas 24 horas | 15 minutos |
| Últimos 2 dias, Últimos 3 dias | 30 minutos |
| Últimos 7 dias | hora |
| Últimos 14 dias, Últimos 30 dias | dia |
| De Últimos 60 dias a Últimos 180 dias | semana |
| Últimos 365 dias | mês |

## Como ele é avaliado

- **A cada minuto.** Um monitor de métricas não é verificado por sondas, por isso não tem intervalo para configurar nem página **Sondas e intervalo**.
- **Primeiro as consultas, depois as fórmulas.** Cada consulta retorna um ponto de dados por intervalo de agrupamento do intervalo de tempo, de acordo com o seu **Agregar por**. As fórmulas são calculadas para cada intervalo a partir dos pontos de dados das consultas. Uma consulta que conta o que aconteceu, a soma ou a contagem de um contador ou de um histograma, conta 0 em um intervalo em que não tem nenhum ponto de dados, depois que o intervalo terminou há um minuto, então uma parcela de falhas é 0% onde nada falhou. Um medidor, uma média ou um percentil sem ponto de dados é desconhecido, e a fórmula deixa esse intervalo de fora.
- **Depois, a medida da regra.** A regra reduz os pontos de dados da sua métrica ao que compara com o seu valor, como diz **Medido como**:

| Medido como | Nos critérios personalizados | A condição é verificada contra… |
| --- | --- | --- |
| A média | Média | a média dos pontos de dados |
| A soma | Soma | a soma dos pontos de dados |
| O maior valor | Maximum Value | o ponto de dados mais alto |
| O menor valor | Minimum Value | o ponto de dados mais baixo |
| Cada valor (a janela inteira) | All Values | cada ponto de dados: todos precisam atender à condição e cobrir todo o intervalo de tempo |
| Algum valor (em qualquer momento) | Any Value | cada ponto de dados: basta que um atenda à condição |

- **Critérios de cima para baixo.** Em um monitor sem Group By, o primeiro critério que corresponde decide, então coloque o mais grave primeiro. Um monitor agrupado verifica todos os critérios para cada série (veja [A avaliação dos critérios é diferente](#a-avaliação-dos-critérios-é-diferente)).
- **Nenhum dado não é zero.** Quando a consulta não retorna pontos de dados no intervalo de tempo, a regra faz o que diz **Se não houver dados**, em **Mais campos** de **Quando alertar**: **Nada** (o padrão: a regra não corresponde), **Contar como zero** ou **Alertar, como se correspondesse**. A média e os percentis de um histograma não têm ponto de dados enquanto nada é medido: um serviço sem requisições não tem tempo de resposta.
- **Uma série que termina equivale à ausência de dados.** Quando o receiver Prometheus de um coletor não consegue mais ler uma série, porque a coleta falhou ou a série desapareceu, ele envia um marcador de obsolescência: um ponto de dados sem valor. A série termina ali. Um marcador nunca é um valor de 0: um intervalo de agrupamento que só contém marcadores não tem nenhum ponto de dados, e um marcador ao lado de valores reais não muda nenhum deles. Por isso, uma coleta que falhou nunca dispara uma regra que alerta abaixo de um limite, e uma regra que alerta sobre o silêncio dispara assim que o intervalo de tempo não contém nada além de marcadores.
- **Cada valor precisa de todo o intervalo de tempo.** Uma série atende a uma regra medida como **Cada valor (a janela inteira)** só quando seus pontos de dados cobrem o intervalo de tempo, do início até agora, sem uma lacuna de mais de um ponto de dados ausente. Os dados que continuam chegando atrasados (os do CloudWatch, ou os de um coletor cujo relógio está atrasado) contam até onde chegam, e o alerta ou o incidente mostra com quanto atraso eles chegam. Um host, um contêiner ou um deployment que acabou de começar a enviar dados, ou que ficou em silêncio por um tempo, espera até ter dados de um intervalo de tempo inteiro, e o log de avaliação mostra até onde chegou: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Uma série cujo alerta ou incidente já está aberto é julgada apenas pelos seus pontos de dados, então uma lacuna curta nos dados não o resolve. Quando a métrica envia dados com menos frequência do que dura o intervalo de tempo, um ponto de dados isolado vale pelo intervalo inteiro depois de alguns minutos; para julgar quanto tempo um valor dura, o intervalo de tempo deve cobrir pelo menos dois intervalos de envio.
- **A indisponibilidade do próprio OneUptime não é silêncio.** Enquanto o intervalo de tempo contiver um período em que o próprio OneUptime não estava recebendo dados (estava reiniciando, sendo atualizado ou recuperando um atraso), a verificação espera: o status não muda, e nenhum incidente ou alerta é aberto ou resolvido, diga o que disser **Se não houver dados**. Veja [Quando o OneUptime não recebe dados](/docs/monitor/when-oneuptime-is-not-receiving).
- **Uma verificação tem limites.** Um monitor pode ter até 50 consultas e 50 fórmulas, uma consulta até 50 filtros por atributos, e um filtro pode procurar um texto de até 2.000 caracteres. As consultas de uma verificação têm juntas quatro minutos e meio, e o que elas encontram pode ocupar até 384 MB de memória: em geral o suficiente para duas consultas de 100.000 pontos de dados cada, com uma fórmula das duas. Um monitor que passa de um destes limites não é julgado: ele não abre nem resolve nada, e os logs dele dizem qual é o limite. Se isso durar uma hora, os proprietários do monitor são avisados uma vez. Nesse caso, filtre as consultas, agrupe por menos atributos ou divida-as entre mais monitores. Em um servidor auto-hospedado, `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` nas [configurações](/docs/self-hosted/settings-reference) dá mais memória a uma verificação.

## Critérios

Estes monitores sempre avaliam o **Valor da métrica**: o valor agregado da consulta de métricas ou da fórmula configurada. **Quando alertar** configura um critério a partir de **Medido como**, **Janela de tempo**, **Condição** e **Valor**. Quando a métrica tem uma unidade, escolha a unidade do valor ao lado dele. A **Condição** dele é **Acima de**, **Igual ou acima de**, **Abaixo de**, **Igual ou abaixo de**, **Exatamente**, **Diferente de**, **Incomumente alto**, **Incomumente baixo**, **Incomumente alto ou baixo**, **Previsão acima de** ou **Previsão abaixo de**. Para vários critérios, como faixas de severidade, clique em **Editar como critérios personalizados** em **Mais campos** de **O que acontece**: cada critério ali tem uma **Métrica**, uma **Agregação**, uma **Condição** e um **Limite**.

| Condição | Corresponde quando o valor está… |
| --- | --- |
| **Maior que** | acima do limite |
| **Maior ou igual a** | no limite ou acima |
| **Menor que** | abaixo do limite |
| **Menor ou igual a** | no limite ou abaixo |
| **Igual a** | exatamente no limite |
| **Diferente de** | acima ou abaixo do limite |
| **Anomalamente alto** | acima da faixa esperada para esta hora da semana |
| **Anomalamente baixo** | abaixo dessa faixa |
| **Anômalo** | fora dessa faixa, em qualquer direção |
| **Previsão acima de** | está a caminho de passar do limite: sua tendência o ultrapassa até o fim de **Horizonte** |
| **Previsão abaixo de** | está a caminho de ficar abaixo do limite, até o fim de **Horizonte** |
| **Sem dados** | ausente: a consulta não enviou nada na janela |
| **Com dados** | presente: a consulta enviou algo na janela |

As condições de anomalia não têm limite. Em vez dele, **Quando alertar** mostra **Sensibilidade** (Baixo, Médio, a padrão, ou Alto), e os critérios personalizados também uma **Janela de linha de base** (14 dias, a padrão, 28, 60 ou 90), e cada ponto de dados é comparado com a mesma hora da semana em dias anteriores, até onde alcança essa janela. O que está acontecendo agora nunca entra nessa comparação, então uma mudança que persiste continua alertando até que, uma semana depois, tenha entrado nesses dias anteriores. Até que essa hora da semana tenha duas semanas de histórico, o critério ainda está aprendendo e não gera alertas.

As condições de previsão comparam para onde a métrica está indo com o limite, então um disco que enche um pouco a cada dia alerta dias antes de ficar cheio. Cada verificação traça uma linha reta pelos pontos de dados de cada série na **Janela de tempo** e a prolonga até onde **Horizonte** indica, de 1 hora a 30 dias: uma semana, a menos que você mude. O critério corresponde quando essa linha passou do limite ao fim desse tempo, e o incidente diz para onde a métrica está indo e quando ela cruza o limite. Escolha uma janela longa, como **Últimos 7 dias**, para que a linha acompanhe como a métrica cresce e não seus altos e baixos diários. Uma série é prevista quando seus dados cobrem metade da janela, e deixa de ser quando seus dados param de chegar. Para ser avisado antes de um sistema de arquivos encher, observe `system.filesystem.utilization` com Max, agrupado por host e ponto de montagem, e alerte quando a previsão passar de 90% em até 7 dias.

Com o que um ponto de dados é comparado depende da consulta:

- **Seus serviços.** Um monitor que nomeia serviços é comparado apenas com esses serviços. Um que não nomeia nenhum é comparado com todos os serviços que informam a métrica.
- **Uma média, um mínimo, um máximo ou um percentil de uma métrica simples** é comparado com as amostras da métrica, até onde alcança a **Janela de linha de base**.
- **Uma soma ou uma contagem, e qualquer consulta sobre um histograma,** é comparada com os próprios pontos de dados da consulta, assim como um percentil da métrica `_bucket` de um histograma do Prometheus. Esses pontos são mantidos pelo mesmo tempo que suas métricas, então a comparação não vai além disso: 15 dias, a menos que você tenha alterado.
- **Uma consulta filtrada ou agrupada por um atributo** é comparada com os próprios pontos de dados, cada série com os seus, de modo que um host é julgado pelo que esse host faz. Eles alcançam até onde suas métricas são mantidas. Se isso for menos de duas semanas, uma média, um mínimo, um máximo ou um percentil é comparado, em vez disso, com todas as séries dos seus serviços, o que só percebe uma mudança grande o bastante para sair do intervalo de todas elas, e uma soma, uma contagem ou uma consulta sobre um histograma continua aprendendo. Um percentil de um histograma, exceto o de uma métrica `_bucket` do Prometheus, sempre continua aprendendo. Um monitor dividido em mais de 5.000 séries é tratado como se suas métricas fossem mantidas por menos de duas semanas.

Uma soma ou uma contagem só conta como baixa em um ponto de dados completo seguido de outro completo, porque os mais recentes ainda estão sendo preenchidos. Por isso, uma janela de um minuto só consegue encontrar um valor alto.

Um monitor de métricas criado em Criar monitor começa com uma regra na sua primeira consulta: **A média** em **Últimos 5 minutos**, **Acima de** o **Valor** que você informar, e **Criar um alerta**.

Um novo monitor de métricas criado pela API ou pelo Terraform tem só os critérios que você der a ele. Sem nenhum, ele nunca é avaliado e fica no status em que começou. Estes dois na sua primeira consulta são um começo, ambos com a agregação **Qualquer valor**:

| Critério | Condição | Efeito |
| --- | --- | --- |
| Verificar se … está offline | **Igual a** `0` | Coloca o monitor offline e declara um incidente, resolvido automaticamente |
| Verificar se … está online | **Maior que** `0` | Coloca o monitor online |

> [!NOTE]
> O critério offline dispara com um valor informado de 0, não com o silêncio. Para receber um alerta quando uma métrica para de chegar, defina o **Se não houver dados** dela como **Gatilho**.

## Exemplo prático: uma fila que cresce

Você quer um incidente quando a fila de checkout continua longa. A consulta `a` é o gauge `checkout.queue.depth`, com **Agregar por** Max, e a **Janela de tempo** é **Últimos 5 minutos**. Uma avaliação vê estes cinco pontos de dados de um minuto:

| Minuto | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1.500 | 1.620 | 1.100 |

Uma regra **Acima de** `1000` dá uma resposta diferente para cada opção de **Medido como**:

| Medido como | Comparado com 1.000 | Corresponde? |
| --- | --- | --- |
| A média | 1.168 | Sim |
| A soma | 5.840 | Sim |
| O maior valor | 1.620 | Sim |
| O menor valor | 640 | Não |
| Cada valor (a janela inteira) | 640, 980, 1.500, 1.620, 1.100 | Não: dois pontos não estão acima de 1.000 |
| Algum valor (em qualquer momento) | 640, 980, 1.500, 1.620, 1.100 | Sim: 1.500 está |

**A média** alerta sobre um acúmulo prolongado e ignora um único minuto de fila longa; **Cada valor (a janela inteira)** espera até que cada minuto do intervalo tenha fila longa; **Algum valor (em qualquer momento)** alerta no primeiro minuto de fila longa.

## Alertas por série (Group By)

**Agrupar por** em uma consulta de métricas divide essa consulta em uma série por valor único de atributo (uma por host, uma por contêiner, uma por ponto de montagem), e um monitor com Group By definido avalia cada série de forma independente. Essa única configuração é a diferença entre "a frota não está bem" e "`prod-db-01` não está bem".

### Um alerta por grupo

Com Group By em `host.name`, um monitor de uso de disco que observa cinquenta hosts gera **um alerta (ou incidente) por host acima do limite**. O host A enchendo abre seu próprio alerta; o host B enchendo dez minutos depois abre um segundo alerta, separado, ao lado dele.

Sem Group By, o mesmo monitor é um único escalar: a consulta junta todos os hosts em um só número, e o monitor gera **um único alerta para o monitor inteiro**. Enquanto esse alerta está aberto, um segundo host acima do limite não produz nada (o monitor já está alertando, então não há nada novo a gerar) e o engenheiro de plantão nunca fica sabendo do host B. **Definir Group By é a forma de ter alertas por host.** Se você quer ser acionado por host, por contêiner ou por ponto de montagem, defina-o.

### Resolução independente

Cada alerta por grupo acompanha o seu próprio grupo. Quando o host A volta para baixo do limite, seu alerta se resolve sozinho, e o alerta do host B continua aberto até que o host B se recupere. A recuperação de um grupo nunca fecha o alerta de outro.

Um grupo que não envia nada não se recuperou. Quando os rótulos dele nomeiam um host, um cluster, um banco de dados ou outro recurso que o OneUptime lista, e não há notícia desse recurso enquanto outros enviam dados, o alerta continua aberto e o monitor mantém o status que tem por causa dele. A avaliação nos logs do monitor nomeia o recurso e diz desde quando ele está em silêncio. O alerta se resolve quando o recurso volta a enviar dados e está bem, é arquivado ou completa 24 horas em silêncio. Um grupo que termina enquanto o recurso ainda envia dados, como um pod excluído ou um disco desmontado, se resolve sozinho. Com **Se não houver dados** em **Treat As Zero**, um grupo em silêncio conta como 0, então o alerta se resolve, a menos que 0 também atenda ao critério.

Um monitor agrupado por host, cluster ou outro recurso listado também percebe quando um deles para de enviar dados, se o critério diz o que significa a falta de dados. Ele espera dados de no máximo 10.000 recursos, os primeiros por nome. Quando há mais, um dos outros pode ficar em silêncio sem um alerta, e a avaliação diz isso.

### Muitos grupos de uma vez

Uma verificação abre o alerta de um critério para no máximo 50 grupos, e o seu incidente para no máximo 50. Quando mais grupos passam do limite ao mesmo tempo, como quando um nó cai com todos os seus pods, os 50 primeiros recebem o seu, e mais um alerta (ou incidente) é aberto para o restante: o título diz por quantos grupos ele responde, e a descrição os nomeia. Enquanto ele está aberto, esses grupos não abrem nada próprio, e ele se resolve quando nenhum deles passa mais do limite. Um grupo que passa do limite depois recebe o seu, como qualquer grupo.

### Cada série na visão geral

A **Visão geral** do monitor lista em **Séries** cada série que sua última verificação leu: os rótulos da série, como os alertas dela os nomeiam, seu valor mais recente, os critérios que atende e seu incidente ou alerta aberto. Uma série que mantém o status do monitor mostra **Mantém o status**. Um monitor com muitas séries lista 50 delas, primeiro as que mantêm o status ou atendem a um critério, e diz quantas são.

### O que cada alerta guarda

Cada alerta ou incidente aberto para um grupo guarda a verificação que o abriu apenas para esse grupo: a série, os pontos e o resumo da avaliação. Nenhuma verificação guardada passa de 256 KB, e os logs de uma que precisou ser reduzida para caber dizem isso.

Alertas e incidentes abertos antes disso guardavam todos os grupos da avaliação, até dezenas de megabytes cada, no registro e de novo em cada uma de suas mudanças de estado. Depois da atualização, uma tarefa que roda a cada hora os reduz aos poucos, mantendo o grupo de cada registro, até não restar nenhum.

> [!NOTE]
> Em uma instalação auto-hospedada, o PostgreSQL reutiliza o espaço deixado pelas verificações reduzidas, mas não o devolve ao disco. Para reduzir o banco de dados depois que elas forem reduzidas, execute `VACUUM FULL` nas maiores tabelas durante uma janela de manutenção, já que ele bloqueia cada tabela enquanto a reescreve, ou use `pg_repack`, que não bloqueia.

### A avaliação dos critérios é diferente

- **Monitores agrupados avaliam todos os critérios.** Assim, faixas de gravidade podem disparar em grupos diferentes ao mesmo tempo: com "Critical: maior que 95" acima de "Warning: maior que 80", um host em 96% abre um alerta crítico enquanto um host em 85% abre um alerta de aviso, na mesma verificação. Um host que ultrapassa as duas faixas ainda recebe exatamente um alerta, o do primeiro critério que corresponde; por isso, **ordene os critérios do mais grave para o menos grave**. Faixas são critérios sobre a mesma métrica que diferem só nos limites. Critérios sobre métricas diferentes abrem cada um o seu próprio alerta: um host que passa do limite de CPU e do limite de memória na mesma verificação recebe dois alertas.
- **Monitores não agrupados param no primeiro critério que corresponde.** Só esse critério dispara, mais um motivo para colocar o critério de alerta acima do critério saudável: um critério saudável amplo colocado primeiro corresponde em quase todas as verificações e impede que o critério de alerta abaixo dele seja avaliado.
- **O status de um monitor agrupado volta com as séries que o mudaram.** O monitor tem um único status, definido pelo primeiro critério que corresponde entre os que alteram o status: um aviso que só alerta não define nenhum. Um critério que apenas o traz de volta ao seu **Status Padrão do Monitor**, sem abrir alerta nem incidente, espera pelas séries que atenderam a um critério que define outro status, e corresponde quando cada uma delas o atende: um host que nunca chegou perto do limite não traz o monitor de volta. Até lá, o monitor mantém seu status, mesmo quando nenhum critério que altera o status corresponde, então um critério saudável um pouco abaixo do limite impede que uma série que oscila em torno dele fique trocando o status. O alerta de cada série continua se resolvendo por conta própria.

| Host | Disco usado | Critical (> 95) | Warning (> 80) | Alerta gerado |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96% | Sim | Sim | Critical |
| `prod-db-02` | 85% | Não | Sim | Warning |
| `prod-db-03` | 40% | Não | Não | Nenhum |

### Escolher um atributo para agrupar

Agrupe por um atributo que realmente identifique uma coisa distinta pela qual você acionaria alguém: o atributo do host para uma métrica de host de toda a frota, o atributo do contêiner ou do pod para uma métrica de contêiner, o atributo do ponto de montagem ou do dispositivo para uma métrica de sistema de arquivos ou de E/S de disco, o atributo da interface para uma métrica de rede. A lista **Agrupar por** é preenchida com os atributos que seu coletor realmente envia, então escolha da lista em vez de digitar uma chave à mão.

Não agrupe uma métrica que já é um único escalar para o sistema inteiro (um sinalizador de líder do cluster inteiro, um acúmulo do agendador ou a CPU de um único host em um monitor de um só host). Agrupá-la produz exatamente uma série e não muda nada além dos títulos dos alertas.

Os valores do atributo de agrupamento também estão disponíveis como [variáveis de modelo](/docs/monitor/incident-alert-templating) no título, na descrição e nas notas de remediação do alerta ou do incidente: agrupar por `host.name` permite que o título diga `Disk almost full on {{host.name}}`.

## Alertar sobre uma expressão PromQL

Uma etapa pode observar uma expressão PromQL em vez de consultas de métricas: a linguagem de consulta do Prometheus, sobre as métricas do seu projeto, como na página [PromQL](/docs/telemetry/promql). Cada série que a expressão retorna é julgada por si, como as de uma consulta agrupada: ela abre o próprio alerta ou o próprio incidente, que se resolve quando essa série se recupera ou deixa de ser retornada.

:::steps
### Mudar para PromQL

Em **Métrica a observar**, clique em **PromQL**. **Construtor de consultas** volta às consultas de métricas.

### Escrever a expressão

Digite-a, por exemplo `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, ou comece por **Adicionar um nome de métrica**. O gráfico abaixo desenha cada série na janela de tempo e diz o que há de errado com uma expressão que não roda e [por que uma não encontra nada](/docs/telemetry/promql#quando-uma-consulta-não-encontra-nada).

### Definir a regra

Em **Quando alertar**, escolha em **Medido como** como cada série é medida, uma **Janela de tempo**, uma **Condição** e um **Valor**, como nas consultas de métricas. A expressão é avaliada a cada minuto da janela, então **Cada valor (a janela inteira)** em **Últimos 5 minutos** pede que uma série ultrapasse o limite por cinco minutos, como `for: 5m` numa regra de alerta do Prometheus. Uma janela de mais de uma hora é avaliada, em vez disso, de 30 a 60 vezes, a intervalos iguais, a de um dia a cada 24 minutos: o que acontece entre duas avaliações não é visto.
:::

- **Uma comparação na expressão** mantém só as séries para as quais ela é verdadeira: `rate(errors_total[5m]) > 0.1` retorna as séries acima de 0.1, e nenhuma outra. Clique em **Mover para Quando alertar** para torná-la a comparação da regra: o gráfico passa a mostrar cada série, e a regra julga cada uma. Enquanto a comparação ficar na expressão, **Cada valor (a janela inteira)** pede que ela seja verdadeira a cada minuto avaliado. Um minuto em que ela não é, embora os dados estejam lá, recomeça a espera e resolve o alerta, como no Prometheus, e o log do monitor cita esse minuto. Um minuto sem dados não faz nem uma coisa nem outra.
- **Cada série é julgada em cada verificação.** Uma verificação guarda até 60.000 pontos de dados, como os de 1.000 séries em uma hora ou de 12.000 em 5 minutos. Quando a expressão retorna mais, ela guarda primeiro as séries com um alerta ou incidente aberto, depois as que atendem a um critério. Só quando essas sozinhas já são demais algumas ficam de fora: nessa verificação nada se abre nem se resolve para elas, e o log do monitor diz quantas são. Nesse caso, agregue a expressão com `sum by (...)`, adicione seletores de rótulos ou encurte a janela de tempo.
- **Valem os limites de toda consulta PromQL**, sobre as métricas dos serviços que o monitor nomeia, ou de todo o projeto quando ele não nomeia nenhum.
- **Os gráficos dele desenham a expressão.** O cartão no topo da página **Visão geral** do monitor desenha cada série que a expressão retorna, e um incidente ou alerta que ele abre desenha a única série que o abriu, com o valor do critério como uma linha e o lado que alerta sombreado. Eles a leem como você pode lê-la, com os mesmos limites da página [PromQL](/docs/telemetry/promql).
- **As mudanças de status dele levam aos logs e aos traces da série.** **Ver causa** na **Linha do tempo de status** do monitor e a notificação da mudança terminam com links para os logs e os traces da série que definiu o status. Esses links filtram pelos atributos de onde vieram os rótulos da série, tal como os logs e os spans os guardam: `resource_host_name` é `resource.host.name`, e `job` é o nome do serviço dela. Um rótulo que não veio de um único atributo fica de fora: um que a expressão criou, como faz `label_replace`, um que só as métricas têm, como `le` e `quantile`, e um que dois atributos de nomes diferentes criaram. Cada link diz pelo que filtra e o que deixa de fora.
- **As condições de anomalia não são oferecidas**: uma expressão não tem um histórico próprio com que se comparar. As condições de previsão, sim.

## Solução de problemas

:::details O gráfico mostra uma violação, mas o monitor não alertou
Verifique primeiro **Medido como**: **Cada valor (a janela inteira)** só corresponde quando cada ponto de dados do intervalo ultrapassa o valor, e **A média** suaviza um pico curto. **Cada valor (a janela inteira)** também espera até que uma série tenha dados de todo o intervalo de tempo, então um host ou um deployment que acabou de começar a enviar dados ainda não é julgado. Depois verifique se a regra lê a consulta ou a fórmula que você quer (`a` não é a fórmula `c`) e se o **Valor** está na unidade que você imagina.
:::

:::details A métrica parou de chegar e nada aconteceu
Um intervalo de tempo sem pontos de dados não é um valor de 0. Com **Se não houver dados** no padrão, **Nada**, a regra não corresponde. Defina-o como **Alertar, como se correspondesse** em **Mais campos** de **Quando alertar** para alertar sobre o silêncio.
:::

:::details Recebo um só alerta para a frota inteira
A consulta não tem **Agrupar por**, então todos os hosts são reduzidos a um só número. Agrupe a consulta pelo atributo do host, do contêiner ou do ponto de montagem (veja [Alertas por série](#alertas-por-série-group-by)).
:::

:::details Um critério de anomalia nunca dispara
Ele ainda está aprendendo: a hora da semana com que compara ainda não tem duas semanas de histórico. Uma consulta filtrada ou agrupada por um atributo aprende com a própria série, então um host ou pod novo precisa aprender, não importa há quanto tempo a métrica esteja reportando. Um percentil de um histograma, exceto o de uma métrica `_bucket` do Prometheus, continua aprendendo para sempre, assim como uma soma, uma contagem ou uma consulta sobre um histograma filtradas ou agrupadas por um atributo se suas métricas forem mantidas por menos de duas semanas: não há histórico com o qual compará-los.
:::

## Próximos passos

:::cards
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Coloque o host e o valor nos títulos dos alertas.
- [Monitor de logs](/docs/monitor/logs-monitor): Alerte sobre o volume e o conteúdo dos logs, por grupo.
- [Monitor de hosts](/docs/monitor/host-monitor): Verificações prontas de CPU, memória e disco para seus hosts.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Envie métricas ao OneUptime.
:::

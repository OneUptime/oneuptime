# Explorador de métricas

Métricas são os números que seus serviços e sua infraestrutura informam ao longo do tempo: contagens de requisições, latências, CPU, profundidade de filas. O explorador de métricas lista cada métrica que seu projeto recebe, transforma qualquer uma delas em gráfico, combina métricas com fórmulas e transforma um gráfico em monitor ou em widget de painel.

:::cards
- [Encontrar uma métrica](#encontrar-uma-métrica): Pesquisar a lista de nomes de métricas.
- [Fazer o gráfico de uma métrica](#fazer-o-gráfico-de-uma-métrica): Agregar, filtrar e agrupar uma consulta.
- [Combinar consultas com uma fórmula](#combinar-consultas-com-uma-fórmula): Taxas de erro e outras proporções.
- [Usar o que você colocou no gráfico](#usar-o-que-você-colocou-no-gráfico): Um monitor, um widget de painel ou um link.
- [Melhorar as métricas e adicionar as que faltam com IA](#melhorar-as-métricas-e-adicionar-as-que-faltam-com-ia): Pull requests que corrigem suas métricas e adicionam as que faltam a um serviço.
:::

## Como o explorador funciona

O explorador tem dois níveis. A aba **Visualizador** lista as métricas que seu projeto recebe. Clique em uma, e o explorador de métricas abre com uma consulta para ela: uma métrica, como agregá-la e como filtrá-la e agrupá-la. Cada consulta é uma variável, `a`, `b` e assim por diante, que uma fórmula pode usar.

```mermaid title="Das consultas de métricas a um gráfico, um monitor ou um painel"
flowchart TB
    a["Consulta a: requisições,<br/>agregadas por Sum"] --> f["Fórmula:<br/>$b / $a * 100"]
    b["Consulta b: erros,<br/>agregados por Sum"] --> f
    f --> chart["Gráfico: taxa de<br/>erros em percentual"]
    chart --> monitor["Um monitor de métricas"]
    chart --> dash["Um widget de painel"]
```

O explorador tem seis abas:

| Aba | Para que serve |
| --- | --- |
| **Visualizador** | A lista de métricas, cada uma com um pequeno gráfico e o último valor. Abre na última hora. |
| **Insights** | Quais serviços informam métricas, e quantas. |
| **IA** | Os problemas que o OneUptime encontra nas suas métricas (valores demais, buckets de histograma que não se ajustam, métricas ausentes), e o que o OneUptime AI fez a respeito. Veja [Melhorar as métricas e adicionar as que faltam com IA](#melhorar-as-métricas-e-adicionar-as-que-faltam-com-ia). |
| **PromQL** | Consulte suas métricas com PromQL, a linguagem de consulta do Prometheus, e conecte o Grafana a elas. Veja [Consultar métricas com PromQL](/docs/telemetry/promql). |
| **Guia de configuração** | Como enviar métricas com OpenTelemetry, usando uma das suas chaves de ingestão. |
| **Configurações** | **Regras de pipeline** e **Regras de gravação**: o que acontece com as métricas quando chegam. |

## Antes de começar

- **Métricas chegando.** Envie-as com [OpenTelemetry](/docs/telemetry/open-telemetry), ou de um agente como o [coletor OpenTelemetry para hosts](/docs/telemetry/host-otel-collector) ou o [agente Kubernetes](/docs/telemetry/kubernetes-agent). Até chegarem os primeiros dados, esta página oferece **Configuração guiada**, que leva você dos seus primeiros registros, métricas e traços até os alertas sobre eles, ao lado de **Enviar suas primeiras métricas**, o guia de configuração sozinho.
- **Uma função que possa ler telemetria.** Proprietário do projeto, Administrador do projeto, Membro do projeto, Visualizador, Administrador de telemetria, Membro de telemetria ou Visualizador de telemetria, ou uma função personalizada com a permissão Read Metrics. Veja [Telemetria](/docs/permissions/index#telemetria) para saber quais métricas ela lê.

## Encontrar uma métrica

Acesse **Produtos → Observabilidade → Métricas**. O **Visualizador** lista cada métrica que seu projeto já recebeu, por nome, cada uma com um pequeno gráfico do intervalo de tempo e o último valor.

- Pesquise nomes com palavras soltas ou `name:`, por exemplo `name:http.server` encontra `http.server.request.duration`. Veja [Sintaxe de pesquisa](/docs/telemetry/search-syntax#métricas).
- Filtre por **Serviço** na barra lateral para ver só as métricas que um serviço informa. Clique no sinal de menos ao lado de um serviço para ocultar as métricas que ele informa.
- Clique em uma métrica para fazer o gráfico dela no explorador de métricas.

## Fazer o gráfico de uma métrica

:::steps
### Abrir a métrica

Clique na métrica no **Visualizador**. O explorador abre com uma consulta, `a`, para o intervalo de tempo e os filtros da lista.

### Escolher como agregá-la

Em **Agregar por**, escolha como os valores de cada ponto do gráfico são combinados: Avg, que é o padrão, Sum, Min, Max, Count, ou um percentil, P50, P75, P90, P95 ou P99. O percentil de uma métrica de histograma, como a duração de uma requisição, é calculado a partir dos buckets dela.

### Filtrá-la e agrupá-la

Abra **Filtros e agrupamento**. **Filtrar por atributos** mantém os pontos de dados cujos atributos correspondem, como uma `http.route` específica, e **Agrupar por** desenha uma linha por valor dos atributos que você escolher, como uma linha por host.

### Ajustar o gráfico

Abra **Configurações de exibição** para escolher o **Tipo de gráfico** (linha, área ou barras), desenhar um **Limite de aviso** e um **Limite crítico** no gráfico, ou ativar **Converter em taxa por segundo**.
:::

> [!TIP]
> Um contador que só cresce, como `system.disk.io`, é mais fácil de ler como taxa. Ative **Converter em taxa por segundo** para mostrar a rapidez com que ele muda, em vez do total acumulado; o explorador sugere isso quando reconhece um contador assim.

Um histograma, como a duração de uma requisição, é lido pelo que foi medido em cada passo do gráfico, também quando o seu serviço envia totais acumulados, como fazem os SDKs do OpenTelemetry e o Prometheus quando nada mais é definido. A média, a contagem e os percentis de um passo são os das próprias requisições dele, e um passo sem requisições não tem média nem percentil. **Count** com **Converter em taxa por segundo** mostra as requisições por segundo. Um total acumulado não contém o menor nem o maior valor de um passo, então **Min** e **Max** os leem dos buckets que se encheram nele, com a precisão que os buckets têm.

Cada consulta desenha o próprio gráfico. Para desenhar uma consulta no mesmo gráfico que a anterior, ative **Sobrepor à consulta anterior** nas **Configurações de exibição** dela.

Um gráfico sobreposto lê o seu eixo de valores da esquerda na unidade da sua primeira consulta, e converte para ela uma consulta em outra unidade do mesmo tipo, como megabytes em um gráfico em gigabytes. Uma consulta em uma unidade de outro tipo, como bytes em um gráfico em porcentagem, é desenhada em um segundo eixo de valores à direita do gráfico, na sua própria unidade, e a legenda abaixo do gráfico diz em qual eixo cada série é desenhada. Só um terceiro tipo de unidade não se encaixa em nenhum dos eixos: ele é desenhado em uma escala própria, sem eixo, e o gráfico e a chave dizem isso. Leia os valores dele na legenda e na dica.

## Combinar consultas com uma fórmula

:::steps
### Adicionar as consultas

Clique em **Adicionar métrica** para cada métrica de que precisar. As novas consultas são `b`, `c` e assim por diante.

### Adicionar uma fórmula

Clique em **Adicionar fórmula** e escreva a **Fórmula** com as variáveis das consultas, os operadores `+`, `-`, `*`, `/`, `%` e `^`, e parênteses. Para uma taxa de erros em percentual, escreva `$b / $a * 100`.
:::

Uma variável pode ser escrita com ou sem o `$`, em maiúsculas ou minúsculas. Uma fórmula que cita uma consulta que você não definiu avisa isso em vez de desenhar.

Uma consulta que conta o que aconteceu, a soma ou a contagem de um contador ou de um histograma, não tem nenhum ponto de dados em um passo em que nada aconteceu, então uma fórmula a lê como 0 ali: `$b / $a * 100` desenha 0 em um passo sem falha. Um medidor, uma média ou um percentil sem ponto de dados é desconhecido, e a fórmula deixa esse passo de fora. Ela também deixa de fora um passo em que nenhuma das suas consultas tem um ponto de dados, e um que terminou há menos de um minuto, cujos últimos pontos de dados ainda podem estar chegando.

Uma série que um collector marcou como obsoleta, porque a coleta falhou ou a série desapareceu, não tem nenhum ponto de dados a partir desse momento até o próximo valor dela. Um gráfico mostra uma lacuna ali, nunca um 0, e uma média, um mínimo ou uma contagem do passo lê só os valores reais.

## Explorar em torno de um gráfico

Os botões acima dos gráficos trabalham no intervalo de tempo que você está vendo:

| Botão | O que faz |
| --- | --- |
| **Registros** | Abre o [Explorador de registros](/docs/telemetry/logs-explorer) para este intervalo de tempo e seus filtros. |
| **Traços** | Abre o [Explorador de traços](/docs/telemetry/traces-explorer) para este intervalo de tempo e seus filtros. |
| **Investigar** | Abre um painel lateral com os registros, os traços e as exceções deste intervalo de tempo. |
| **Eventos** | Marca nos gráficos os incidentes e os alertas deste intervalo de tempo. |
| **Compare** | Desenha o período anterior em cada gráfico como linha tracejada, para você ver o que mudou. |

Arraste sobre um gráfico para dar zoom em um momento, e clique duas vezes para voltar: veja [Aplicar zoom em um intervalo de tempo](/docs/telemetry/charts-and-time-ranges).

## Usar o que você colocou no gráfico

- **Ações → Criar monitor a partir desta visualização** abre um novo monitor de métricas com estas consultas e fórmulas já preenchidas. Veja [Monitor de métricas](/docs/monitor/metrics-monitor).
- **Ações → Adicionar ao painel** adiciona o gráfico a um painel que você escolher. Você precisa de permissão para editar esse painel.
- **Copiar link** copia um link exatamente para esta visualização: consultas, fórmulas e intervalo de tempo.
- **Visualizações salvas** guarda a visualização com um nome, para todos no projeto. O **Visualizador** tem as próprias visualizações salvas, para a pesquisa e os filtros dele. As visualizações salvas funcionam como no [Explorador de registros](/docs/telemetry/logs-explorer#salvar-uma-visualização).

## Insights de métricas

A aba **Insights** conta as métricas de um intervalo de tempo: **Métricas ativas**, **Serviços que enviam dados** e a média por serviço. Ela agrupa as métricas em categorias e lista os serviços que as informam. Quando um intervalo de tempo contém dados demais para contar de uma vez, a aba descreve a parte mais recente e indica desde quando.

## Melhorar as métricas e adicionar as que faltam com IA

A cada hora o OneUptime procura, nas métricas que seus serviços enviaram na última hora, as que registram valores demais, histogramas cujos buckets não se ajustam e serviços movimentados que não enviam métricas das suas requisições. Ele registra o que encontra como insights de IA, com as evidências. Em seguida, o OneUptime AI analisa cada um e abre um pull request para corrigi-lo quando a correção está ativada. Nada é mesclado: sua equipe revisa cada pull request.

A cada hora, o OneUptime lê a fundo até 10 das métricas para as quais seus serviços enviaram pelo menos 1.000 pontos de dados, e registra quatro tipos de constatação:

| Constatação | Quando o OneUptime a registra | O pull request |
| --- | --- | --- |
| **Alta cardinalidade** | Um atributo que o código coloca em uma dessas métricas assumiu 1.000 valores ou mais na hora, como IDs de usuário ou URLs completas, então cada valor é uma série própria. Ou 50 ou mais nomes de métricas de um serviço são um mesmo nome com um ID diferente dentro. | Deixa de registrar o valor na métrica, ou tira os IDs dos seus nomes. |
| **Buckets de histograma incorretos** | Uma dessas métricas é um histograma que registrou 1.000 valores ou mais, e 90% ou mais deles caíram no seu menor bucket ou acima do maior, ou ele não tem buckets, então seus percentis não podem ser distinguidos. | Dá ao histograma buckets que se ajustam aos seus valores, ou corrige sua unidade. |
| **Métricas ausentes** | Um serviço enviou 1.000 spans ou mais na hora e nunca enviou uma métrica. | Adiciona como métricas a contagem de requisições, os erros e a duração das suas operações mais movimentadas. |
| **Métricas de requisições ausentes** | Um serviço enviou 1.000 spans ou mais na hora, e também métricas, mas nunca enviou uma métrica de requisições para as requisições HTTP, chamadas RPC ou mensagens que atende, como `http.server.request.duration`. | Adiciona essas métricas de requisições, com a instrumentação do OpenTelemetry do seu framework. |

Quando mais métricas têm tantos pontos de dados, as horas seguintes continuam com as que foram lidas há mais tempo, e uma métrica que ainda não foi lida vem primeiro. Métricas cujos nomes diferem apenas em um ID são lidas como uma só. **Métricas ausentes** e **Métricas de requisições ausentes** são registradas, cada uma, para até três serviços por hora, e as horas seguintes continuam com os demais.

Uma constatação nunca armazena os valores de um atributo: só o nome do atributo, quantos valores ele assumiu e como eles são.

### Ativar

**Métricas → IA → Configurações** contém duas chaves: **Encontrar problemas de métricas e métricas ausentes**, ativada por padrão em todos os projetos (somente leitura; não altera nenhum código), e **Melhorar as métricas e adicionar as que faltam com pull requests**, desativada até você ativá-la. Com **Habilitar IA** desativado, os problemas nas suas métricas continuam sendo encontrados, mas o OneUptime AI não faz nada com eles. Para abrir pull requests, o OneUptime AI precisa de um repositório conectado em [Código](/docs/ai/ai-agent): a página diz primeiro o que falta. O código de cada repositório é alterado no Runner que o repositório escolhe em Código.

O OneUptime AI abre por conta própria no máximo 5 pull requests por dia (UTC), para toda a telemetria que corrige, um por constatação, e nunca mais do que o limite de pull requests de IA abertos de um repositório.

### Regras de IA

Sem regra, o OneUptime AI analisa imediatamente cada problema nas suas métricas e abre um pull request para cada um que puder corrigir enquanto a correção estiver ativada. As **Regras de IA** em **Mais configurações** restringem isso, em três etapas:

| Etapa | O que ela decide |
| --- | --- |
| **Corresponder** | Quais serviços: os escolhidos, os que têm certos rótulos ou aqueles cujo nome corresponde a um padrão. |
| **Investigar** | **Imediatamente**, ou **Só se ainda for encontrado após uma espera**: um problema que desaparece durante a espera não é analisado. |
| **Correção** | **Não corrigir**, **Perguntar antes de corrigir** ou **Corrigir sem perguntar**. Perguntar antes deixa o pull request para uma pessoa: a constatação oferece **Corrigir com IA**. |

Em **Mais campos** uma regra escolhe os repositórios de código, os servidores MCP e o provedor de LLM que o OneUptime AI pode usar para ela. Se nada for escolhido, ele pode usar qualquer um, e o provedor de LLM padrão do projeto. O **Contexto de IA** dela contém [notas sobre o que ela abrange](/docs/ai/ai-context#as-notas-próprias-de-uma-regra-de-ia), que o OneUptime AI lê depois das do projeto.

### Ver o que ele fez

- **Métricas → IA → Insights** lista o que o OneUptime encontrou, cada constatação com suas evidências e **Abrir em Métricas**, que abre a métrica dela para o seu serviço, da hora em que foi encontrada. Um serviço sem métricas, ou sem métricas das suas requisições, oferece **Abrir em Traços** no lugar: os spans que suas métricas mediriam.
- **Métricas → IA → Atividade** lista cada investigação e cada pull request, do mais recente, com a situação de cada um e o que cada investigação encontrou. Um pull request diz como a tarefa dele está agora no Code: uma correção pedida de novo com Tentar novamente depois de falhar não aparece mais como falha e mostra o pull request que ela abriu.
- Em Código, a tarefa diz que o OneUptime a iniciou, com um link para a constatação, e o pull request diz por que foi aberto.

### Registrar métricas de requisições sem alterar o código

Uma constatação **Métricas ausentes** ou **Métricas de requisições ausentes** oferece **Sem alterar o código** ao lado de **Corrigir com IA**: o OpenTelemetry Collector por onde passam seus traces registra as métricas de requisições a partir deles. **Mostrar a etapa do collector** mostra as linhas a adicionar, `spanmetrics` como exporter do pipeline de traces e como receiver do pipeline de métricas:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Reinicie o collector. Cada serviço cujos traces passam por ele passa então a enviar `traces.span.metrics.calls` e `traces.span.metrics.duration` (em segundos) para cada operação, tipo de span e status, e o OneUptime deixa de encontrar o problema, então resolva a constatação. O conector conta cada span que o collector recebe, mesmo os que um amostrador descarta depois. Um serviço que envia direto para o OneUptime precisa antes de um collector na frente dele: veja [Enviar por meio de um OpenTelemetry Collector](/docs/telemetry/open-telemetry#enviar-por-meio-de-um-opentelemetry-collector).

## O que acontece com as métricas quando chegam

**Métricas → Configurações → Regras de pipeline** altera as métricas quando chegam, antes de serem armazenadas. As regras são executadas na ordem da lista, que você muda arrastando; uma regra para um serviço é executada antes das regras para todos os serviços.

| Tipo de regra | O que faz |
| --- | --- |
| Filtro (lista de permissões) | Mantém só os pontos de dados que correspondem e descarta o resto. |
| Descartar | Descarta os pontos de dados que correspondem. |
| Renomear Métrica | Renomeia a métrica. |
| Renomear Atributo | Renomeia a chave de um atributo nos pontos de dados que correspondem. |
| Adicionar atributo | Adiciona um atributo aos pontos de dados que correspondem. |
| Remover Atributo | Remove um atributo, como um com valores demais para ser útil. |
| Ocultar Atributo | Substitui o valor de um atributo por um marcador. |
| Amostra | Mantém uma porcentagem dos pontos de dados que correspondem. |

Uma regra age sobre cada ponto de dados, ou só sobre aqueles que correspondem aos seus filtros. Um filtro compara o nome da métrica ou um atributo com um valor ou uma expressão regular, ou pergunta com **Corresponde ao tipo de padrão** se ele contém um endereço de e-mail, um número do cartão de crédito, um número do Seguro Social, um número de telefone, um endereço IP, um código postal ou uma coordenada, encontrado como uma regra de limpeza de logs ou de traces desse **Tipo de padrão** o encontra, sob a chave do atributo: um número de telefone nacional sozinho sob `user.phone` é um deles, assim como um código ZIP dos EUA sozinho sob `address.zip`. Um atributo que contém uma lista ou um mapa é lido como o texto JSON em que está armazenado, por **Corresponde ao tipo de padrão** e por uma expressão regular, então um número de telefone enviado como número em `[{"system": "phone", "value": 2012345678}]` é um deles. A regra **Ocultar Atributo** que a [Segurança de dados](/docs/data-security/telemetry) cria para um endereço IP, um endereço de e-mail, um número de cartão, um número de telefone, um número do Seguro Social, um código postal ou uma localização precisa num atributo o usa. Uma regra Descartar, Remover Atributo ou Ocultar Atributo, que oculta dados, também aplica a sua expressão regular a um valor lido como a Segurança de dados o lê: com os escapes percentuais lidos, como um formulário escreve a query string de uma URL, com um sinal de mais para cada espaço, com os dígitos de todas as escritas lidos como dígitos ASCII, com os sinais e separadores de largura total de um número e os outros tipos de traço entre os seus dígitos lidos como caracteres ASCII, e com as letras de largura total lidas como caracteres ASCII. As outras regras a aplicam ao valor como está escrito.

**Métricas → Configurações → Regras de gravação** calcula a cada minuto novas métricas a partir de outras métricas. Veja [Regras de gravação de registros](/docs/telemetry/log-recording-rules) para saber como as regras de gravação funcionam. Uma regra lê um histograma, um histograma exponencial ou um summary pelas suas medições, como faz um gráfico da mesma métrica: **Contagem** é quantas houve, **Média** é a soma delas dividida pela quantidade, e **Mínimo** e **Máximo** são a menor e a maior delas, na medida em que os pontos de dados as informam. Uma regra criada pela API também pode gravar um percentil, `P50`, `P75`, `P90`, `P95` ou `P99`, calculado a partir dos buckets ou dos quantis de um summary.

## Solução de problemas

:::details O gráfico de um contador só sobe
É um contador cumulativo. Ative **Converter em taxa por segundo** nas **Configurações de exibição** da consulta.
:::

:::details A lista diz que nenhuma métrica foi encontrada
Limpe primeiro sua pesquisa e seus chips de filtro. Se a lista continuar vazia, nenhuma métrica chegou ao OneUptime ainda: compare sua configuração com o **Guia de configuração**.
:::

:::details Faltam as métricas de um serviço
Filtre o **Visualizador** por esse **Serviço** e amplie o intervalo de tempo. Se elas continuarem faltando, o escopo da sua função pode estar deixando esse serviço de fora: veja [Telemetria](/docs/permissions/index#telemetria).
:::

## Próximos passos

:::cards
- [Monitor de métricas](/docs/monitor/metrics-monitor): Receber alertas quando uma métrica ultrapassar um limite.
- [Criar um painel](/docs/dashboards/authoring): Colocar seus gráficos lado a lado.
- [Sintaxe de pesquisa](/docs/telemetry/search-syntax): Todos os filtros que a caixa de pesquisa entende.
:::

# Critérios e status

Os critérios de um monitor decidem o que cada verificação significa: se o monitor está no ar ou fora do ar, e se o OneUptime declara um incidente ou cria um alerta. Os status são a lista do seu projeto com o que um monitor pode ser, de **Operacional** a **Offline**. Esta página explica os dois para todo tipo de monitor; a página de cada tipo lista os filtros que ele oferece.

:::cards
- [Como os critérios decidem](#como-os-critérios-decidem): De cima para baixo: a primeira correspondência age, e a primeira que altera o status o define.
- [O que um critério contém](#o-que-um-critério-contém): Filtros, uma condição de correspondência, ações e configurações.
- [Julgar uma janela de verificações](#julgar-uma-janela-de-verificações): Contar verificações com falha, detectar instabilidade, ler um percentil.
- [Alterar os critérios de um monitor](#alterar-os-critérios-de-um-monitor): Editar, adicionar, reordenar e testar critérios.
- [Status de monitor](#status-de-monitor): Os status integrados e os seus próprios status.
:::

## Como os critérios decidem

Sempre que um monitor é verificado, seus critérios julgam o resultado do topo da lista para baixo. O primeiro critério cujos filtros correspondem decide o que acontece: ele declara seus incidentes, cria seus alertas e, quando configurado para isso, altera o status do monitor. Os critérios abaixo dele só são examinados quando ele não altera nenhum status, e então só para o status. Quando nenhum corresponde, o monitor vai para o seu **Status Padrão do Monitor**. Em vez disso, ele mantém seu status enquanto um critério que o traz de volta ainda não correspondeu: veja [Quando um critério se recupera](#quando-um-critério-se-recupera).

```mermaid title="Como cada verificação é julgada"
flowchart TB
    R["O resultado de<br/>uma verificação"] --> C1{"Primeiro<br/>critério:<br/>os filtros<br/>correspondem?"}
    C1 -->|"Sim"| A["Esse critério age:<br/>declara seus incidentes<br/>e cria seus alertas"]
    C1 -->|"Não"| C2{"Próximo<br/>critério:<br/>os filtros<br/>correspondem?"}
    C2 -->|"Sim"| A
    C2 -->|"Nenhum<br/>correspondeu"| D["O monitor<br/>vai para seu<br/>status padrão"]
    A --> Q{"Ele altera<br/>o status?"}
    Q -->|"Sim"| S["Ele define<br/>o status"]
    Q -->|"Não"| N["O primeiro critério<br/>abaixo que corresponde<br/>e altera o status<br/>o define, ou o monitor<br/>vai para o seu<br/>status padrão"]
```

A ordem faz parte da regra. Um novo monitor lista seus critérios do pior caso para o melhor: offline, depois um aviso quando o tipo tem um (um certificado ou um domínio que expira em breve), depois online. Um critério saudável e amplo, como **Online** definido como **Verdadeiro**, corresponde a quase toda verificação, então ele fica por último: acima dos outros, corresponderia primeiro todas as vezes e os outros nunca agiriam.

Um critério que corresponde mas não altera nenhum status, como um aviso que só cria um alerta, não decide nenhum status. O alerta dele abre e se resolve como o de qualquer critério, e os critérios abaixo dele que alteram o status são julgados só para o status, na ordem deles: o primeiro deles que corresponde define o status e não abre nada nessa verificação. Quando nenhum deles corresponde, o monitor vai para o seu **Status Padrão do Monitor**, como quando nenhum critério corresponde. Assim, um site que voltou a responder mas está lento fica **Operacional** com o alerta aberto, qualquer que seja o status em que uma verificação anterior o deixou. Em um novo monitor o padrão é **Operacional**; altere-o em **Mais campos**, abaixo dos critérios.

Um monitor escrito pela API ou pelo Terraform pode ter várias etapas, cada uma verificada e julgada por critérios próprios. Ele tem o pior status a que leva a última verificação de qualquer uma de suas etapas, então uma etapa que está bem não esconde outra que está fora do ar. Quando todas as etapas estão bem, ele volta ao seu **Status Padrão do Monitor**.

> [!NOTE]
> Um critério que correspondia primeiro e não alterava nenhum status deixava antes o monitor no status que ele tinha, enquanto continuasse correspondendo: um switch vigiado pelo pacote de alertas recomendado perdia uma sondagem, voltava com uma porta acima de 80% e ficava **Offline**, com a página de status vermelha, enquanto a porta continuasse ocupada. Agora só os critérios que alteram o status decidem sobre ele. Um monitor cujos critérios alteram todos o status é julgado exatamente como antes. O mesmo vale para qual critério declara os incidentes de uma verificação e cria seus alertas: em um monitor que para na primeira correspondência, continua sendo o primeiro critério que corresponde.

> [!NOTE]
> Um monitor que abre um incidente ou alerta por host, contêiner, disco ou interface julga todos os critérios a cada verificação, de modo que dois hosts podem corresponder a dois critérios diferentes ao mesmo tempo. É um monitor cuja consulta tem um **Agrupar Por**, como um monitor de métricas ou de logs, ou um critério que indica `*` para cada disco ou interface. O mesmo vale para um monitor de métricas que observa uma expressão PromQL: cada série que a expressão retorna é julgada por si. Um monitor de requisições recebidas que agrupa incidentes por um campo do payload ainda para na primeira correspondência.
>
> Um monitor assim ainda tem um único status, definido pelo primeiro critério que corresponde entre os que alteram o status. Um critério que apenas o traz de volta ao seu **Status Padrão do Monitor**, sem abrir incidente nem alerta, espera pelos hosts que atenderam a um critério que define outro status: corresponde quando cada um deles o atende, faça o que fizerem os outros hosts. Até lá, o monitor mantém seu status, mesmo quando nenhum critério que altera o status corresponde, enquanto os incidentes e alertas de cada host continuam se resolvendo cada um por conta própria.
>
> Critérios que verificam a mesma coisa são níveis da mesma verificação: leem os mesmos valores, como a mesma métrica, disco, interface ou tabela, e diferem só nos limites, como um nível crítico acima de 95% e um nível de aviso acima de 80%. Um host nos dois níveis recebe um só incidente e um só alerta, do primeiro nível que corresponde a ele, por isso liste o nível mais grave primeiro; os **Registros de monitoramento** do host dizem a qual nível o outro o deixou. Critérios que verificam coisas diferentes abrem cada um o seu para o host: uma CPU quente e uma memória cheia são dois alertas, assim como uma porta ocupada e uma porta registrando erros em um dispositivo de rede. Antes eram um só, porque o primeiro critério que correspondia ficava com o host, fosse o que fosse que verificasse, e assim o segundo alerta só abria quando o primeiro deixava de corresponder.

## O que um critério contém

Abra um critério: ele tem um nome e três seções, cada uma das quais se recolhe em um resumo de uma linha.

| Parte | O que contém |
| --- | --- |
| **Nome dos Critérios** | O nome na lista de critérios e na causa raiz de cada incidente e alerta que o critério abre. **Adicionar critérios** dá a um novo critério o nome dos seus filtros, e o nome os acompanha até você digitar um próprio. |
| **Filtros** | O que a verificação precisa mostrar, como um ou mais filtros. Os monitores de Kubernetes e de métricas os chamam de **Regras de alertas**. |
| **Ações** | O que acontece quando os filtros correspondem: alterar o status, criar um alerta, declarar um incidente ou qualquer combinação. |
| **Configurações** | **Habilitar este critério**, uma **Descrição** opcional, quando ele se recupera e quando é julgado e, em monitores de requisições recebidas, **Agrupar incidentes e alertas por um campo da carga útil**. |

### Filtros

Um filtro lê um dado da verificação e o compara: um **Tipo de filtro** (o que ler, como **Código de status da resposta**), uma **Condição do filtro** (como comparar, como **Maior que**) e um **Valor**. Monitores que comparam métricas, como os de Kubernetes e de métricas, pedem em vez disso uma **Condição** e um **Limite**. Cada tipo de monitor oferece seus próprios tipos de filtro, listados em sua página, por exemplo [Monitor de site](/docs/monitor/website-monitor#critérios-de-monitoramento).

Com dois filtros ou mais, a **Condição de correspondência** aparece abaixo deles: **Todos** significa que todo filtro precisa corresponder, **Qualquer** que um basta. Quando um filtro indica `*` para cada disco ou interface, **Todos** corresponde para cada um em que todos os filtros correspondem. Com **Qualquer**, cada filtro vale para aquilo de que trata: cada interface inativa recebe um incidente próprio, um dispositivo que perde pacotes recebe apenas um, e cada um é resolvido separadamente. Um novo critério começa em **Todos**.

Os filtros que medem cada verificação, como **Online**, **Código de status da resposta** e **Tempo de resposta (em ms)**, oferecem **Avaliar este critério durante um período de tempo**. Isso julga uma janela de verificações recentes em vez da última apenas, e começa com os últimos 5 minutos e **Todos os valores**, que só corresponde quando toda verificação da janela correspondeu. A janela pode ter até 24 horas e contar as verificações, como explica [Julgar uma janela de verificações](#julgar-uma-janela-de-verificações). Veja [Avaliar durante um período de tempo](/docs/monitor/website-monitor#avaliar-durante-um-período-de-tempo).

Um monitor pode ter até 500 critérios com até 1.000 filtros ao todo, e o valor de um filtro pode ter até 10.000 caracteres. Em um monitor com várias etapas, isso vale para cada etapa. Divida um monitor maior em vários.

### Ações

Cada ação é uma chave em **Ações**:

| Chave | O que faz |
| --- | --- |
| **Quando os filtros corresponderem, alterar o status do monitor.** | Leva o monitor ao status escolhido em **Alterar status do monitor para**. |
| **Quando os filtros corresponderem, criar um alerta.** | Cria os alertas configurados em **Criar alerta**. Um alerta avisa sua equipe e nunca aparece em uma página de status. |
| **Quando os filtros corresponderem, declarar um incidente.** | Declara os incidentes configurados em **Criar incidente**. Suas páginas de status podem exibi-los. |

Um incidente ou alerta pede um título, uma **Gravidade** e, recolhidos, uma descrição, proprietários, rótulos e políticas de plantão. Títulos e descrições podem conter valores da verificação, como `{{monitorName}}`: veja [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating). Para acionar alguém quando o critério corresponder, escolha uma política em **Plantão**: veja [Políticas de plantão](/docs/on-call/policies).

### Configurações

**Habilitar este critério** vem ligado em todo novo critério. Desligue-o para manter um critério sem usá-lo: ele é ignorado em toda verificação, não altera nenhum status, não abre nada e seu cabeçalho mostra **Desabilitado**.

**Agrupar incidentes e alertas por um campo da carga útil** abre um incidente para cada valor encontrado em uma requisição recebida, de modo que um único endereço de webhook pode manter vários incidentes abertos. Veja [Ativar o agrupamento de incidentes](/docs/monitor/incoming-request-monitor#ligar-o-agrupamento-de-incidentes).

**Recuperar apenas quando uma condição própria for atendida** e **Avaliar este critério apenas em certos dias e horários** vêm desativados em um critério novo. Veja [Quando um critério se recupera](#quando-um-critério-se-recupera) e [Apenas em certos dias e horários](#apenas-em-certos-dias-e-horários).

## Julgar uma janela de verificações

Com **Avaliar este critério durante um período de tempo** marcado, **Avaliar** diz como as verificações da janela são julgadas, e **No último período de** quanto dura a janela, de 2 minutos a 24 horas. A condição do próprio filtro, como **Online** definido como **Falso**, diz o que cada verificação deve mostrar.

| Avaliar | Corresponde quando |
| --- | --- |
| **Todos os valores** | Todas as verificações da janela atenderam à condição. |
| **Qualquer valor** | Pelo menos uma verificação da janela atendeu à condição. |
| **Média**, **Soma**, **Valor máximo**, **Valor mínimo** | Esse valor, calculado sobre os valores da janela, atende à condição, como um tempo de resposta médio acima de 300 ms. |
| **Percentil** | O percentil escolhido em **Percentil**, de p50 a p99, atende à condição: p95 acima de 300 ms significa que os 5% mais lentos das verificações passam de 300 ms. |
| **Contagem** | O número de verificações que atenderam à condição é comparado conforme definido em **Verificações correspondentes**: **Maior que** 30, por exemplo. |
| **Porcentagem** | A proporção delas entre as verificações da janela é comparada conforme definido em **Proporção de verificações correspondentes**: **Maior que** 10%, por exemplo. |
| **Mudanças de status** | O número de vezes que as verificações passaram de atender à condição para não atender, ou o contrário, é comparado conforme definido em **Vezes que mudou**. Um dispositivo que cai e volta muda duas vezes. |
| **Verificação anterior** | Esta verificação, comparada com a verificação anterior da mesma sonda: um tempo de resposta mais de 50% acima dela, por exemplo, ou um site que está fora do ar agora e antes não estava. Veja [Comparar uma verificação com a anterior](#comparar-uma-verificação-com-a-anterior). |

Uma frase abaixo das configurações da janela repete o filtro como ele está definido: “Verificar se "Online" é falso em mais de 30 verificações do último período de 8 horas”.

- **Cada sonda por si.** **Contagem**, **Porcentagem** e **Mudanças de status** contam as verificações da sonda que fez a verificação, então um monitor verificado a partir de três sondas não conta três vezes mais rápido, e suas sondas depois precisam concordar como em qualquer critério.
- **Uma janela que ainda não está cheia.** Até que as verificações cheguem ao início da janela, um monitor que acabou de começar tem menos verificações do que terá. **Contagem** e **Mudanças de status** correspondem cedo quando já passaram de **Maior que** ou **Maior ou igual a**, já que mais verificações só aumentam esses números; todo o resto espera uma janela cheia.
- **Uma janela sem verificações.** Enquanto a janela não tiver verificações, ou ainda não estiver cheia, **Se não houver dados** decide: **Ignore** espera, **Gatilho** corresponde, e **Treat As Zero** a julga como se as verificações que faltam não tivessem atendido à condição.

As médias e os percentis leem os valores das verificações de todas as sondas, como **Média** sempre fez. **Contagem**, **Porcentagem** e **Mudanças de status** são oferecidos para todo filtro ao qual se oferece uma janela: em monitores Website, API, Ping, IP e Port, para CPU, memória, discos e carga de um servidor, para **Dispositivo SNMP online** e o tempo de resposta de um dispositivo de rede, para **Dias até a expiração** de um monitor de certificado SSL, e em monitores DNS, NTP, de banco de dados, de página de status externa e de status de sondas. **Online** de um monitor de servidor não é contado: é julgado pelo tempo desde o último relatório do servidor. Monitores de métricas e outros de telemetria julgam em vez disso o intervalo de tempo da sua consulta, com a agregação da própria consulta, que também lê percentis.

### Exemplo: um ponto de acesso fora do ar e outro instável

Um monitor Ping verifica um ponto de acesso de escritório a cada minuto. Antes que as janelas pudessem contar verificações, um ponto de acesso que caía o tempo todo parecia um fora do ar, ou nada demais. Estes três critérios, nesta ordem, distinguem os dois:

| Critério | Filtro | Avaliar | Muda o status para |
| --- | --- | --- | --- |
| O ponto de acesso está fora do ar | **Online** é **Falso** | **Todos os valores**, **No último período de** 5 minutos | **Offline**, e declara um incidente de interrupção |
| O ponto de acesso está instável | **Online** é **Falso** | **Mudanças de status**, **Maior que** 5, **No último período de** 1 hora | **Degradado**, e declara um incidente de instabilidade |
| O ponto de acesso está online | **Online** é **Verdadeiro** | Não durante um período | **Operacional** |

No segundo, ative **Recuperar apenas quando uma condição própria for atendida** com **Mudanças de status**, **Menor ou igual a** 1, **No último período de** 1 hora: o incidente de instabilidade fica aberto até o ponto de acesso ficar estável por uma hora, em vez de fechar no primeiro minuto em que ele responde. Para alertar quando ele falhar mais de 30 pings em 8 horas, defina o segundo critério como **Contagem**, **Maior que** 30, **No último período de** 8 horas.

### Comparar uma verificação com a anterior

**Verificação anterior** compara cada verificação com a verificação anterior da mesma sonda, e do mesmo disco para o uso de um disco. **No último período de** diz há quanto tempo essa verificação pode ter sido feita, então defina um período maior que o intervalo de monitoramento. Ele é oferecido para os mesmos filtros que **Contagem**. Ele também é oferecido para **Valor do registro DNS**, em que compara a resposta DNS inteira com a da verificação anterior, com **Diferente de** ou **Igual a**: veja [Quando a resposta DNS muda](/docs/monitor/dns-monitor#quando-a-resposta-dns-muda).

Um valor medido, como um tempo de resposta, corresponde quando fica acima da verificação anterior por mais que a variação definida em **Variação em relação à verificação anterior**, com **Maior que**, ou abaixo dela por mais que essa variação, com **Menor que**. A variação é um **Valor na unidade da verificação**, como 200 ms, ou um **Percentual da verificação anterior**, como 50%, e 0 corresponde a qualquer alta ou queda. **Igual a** e **Diferente de** comparam com o próprio valor anterior.

Um filtro verdadeiro ou falso, como **Online**, e um filtro sobre o corpo, um cabeçalho ou uma expressão correspondem na verificação que começou a atender à condição: **Online** definido como **Falso** corresponde na verificação em que o site caiu, e só de novo na próxima queda.

Nos dois casos ele corresponde em uma única verificação, e na seguinte o critério deixa de agir. Para que mantenha o status que define, ou deixe seu incidente aberto, dê a ele uma condição de recuperação própria: veja [Quando um critério se recupera](#quando-um-critério-se-recupera).

Sem verificação anterior na janela, como na primeira verificação do monitor, em uma sonda recém-adicionada ou após uma lacuna, **Se não houver dados** decide: **Ignore** não corresponde, **Gatilho** corresponde e **Treat As Zero** compara como se a verificação anterior tivesse lido 0, ou não tivesse atendido à condição.

A frase abaixo das configurações da janela repete isso: “Verificar se "Tempo de resposta (em ms)" está mais de 50% acima da verificação anterior”, ou “Verificar se "Online" é falso nesta verificação, mas não na anterior”.

## Quando um critério se recupera

Um critério para de agir assim que seus filtros deixam de corresponder: nessa verificação, seu incidente e seu alerta são resolvidos, quando **Resolver incidente automaticamente** e **Resolver alerta automaticamente** estão ativados, e o status do monitor segue os critérios que correspondem então.

**Recuperar apenas quando uma condição própria for atendida** mantém o critério em vigor depois que seus filtros deixam de corresponder, até que os filtros em **Recupera quando** correspondam. Eles começam como o oposto dos filtros do critério, nos últimos 10 minutos, e podem usar tudo o que um filtro oferece, como uma janela que conta verificações. Um critério está em vigor enquanto o monitor tem o status que ele define ou está aberto um incidente ou alerta que ele declarou. Enquanto se mantém, ele conta como uma correspondência no seu lugar da lista: um critério acima dele que corresponda ainda assume.

Quando nenhum critério que altera o status corresponde, um monitor que um critério tirou do seu **Status Padrão do Monitor** mantém o status que tem, desde que também tenha um critério que apenas o traz de volta a esse status e não abre nada. Essa é a margem de recuperação: os modelos disparam acima de 90% e voltam em 81% ou menos, então em 89% o monitor fica onde está. Seus incidentes e alertas ainda são resolvidos quando o próprio critério deles deixa de corresponder. Um monitor sem um critério assim vai para o seu **Status Padrão do Monitor**, como sempre.

## Apenas em certos dias e horários

**Avaliar este critério apenas em certos dias e horários** define os dias, **Hora de início** e **Horário de término**, e **Fuso horário**, que começa como o seu. Fora desses horários o critério é ignorado como um critério desativado: não corresponde a nada, então o que ele abriu é resolvido, e o registro de avaliação diz que estava fora dos seus horários. Os horários são lidos no relógio desse fuso horário, então 08:00 continua 08:00 depois da mudança de horário, e horários que terminam antes de começar seguem até a manhã seguinte.

O horário ativo escrito com a API, o Terraform ou o servidor MCP fica nos dias que nomeia: os `startTime` e `endTime` de cada janela semanal devem cair em seus `startDay` e `endDay` no `activeHoursTimezone` do critério, ou a escrita é recusada com um `400` que nomeia o critério e a janela e dá um horário no dia nomeado para enviar. Um dia omitido é preenchido a partir do seu horário. A atualização do OneUptime moveu cada janela guardada cujos horários caíam em um dia diferente do que nomeava, e em nenhum fuso horário nesse dia, para o dia que nomeia, no mesmo horário do dia, e anotou isso no feed do monitor. Uma janela que um fuso horário podia explicar foi deixada como estava, e o critério continua sendo avaliado como antes: o critério mostra **Horário ativo a verificar** ao lado dos seus horários, e as configurações dele dizem como a janela foi salva. Escolha os dias que você quer e depois salve o monitor.

## Quando incidentes e alertas abrem e fecham

Um critério que declara incidentes abre um quando corresponde. Quando o monitor se recupera, o incidente se fecha sozinho se o critério assim determinar.

```mermaid title="A vida de um incidente que um critério declara"
flowchart TB
    M["Uma verificação<br/>atende ao critério"] --> Q{"O incidente declarado<br/>ainda está aberto?"}
    Q -->|"Sim"| N["Nada novo é aberto"]
    Q -->|"Não"| O["Um novo incidente é aberto"]
    O --> K["Uma verificação posterior<br/>atende a outro critério,<br/>ou a nenhum"]
    N --> K
    K --> R{"Resolução automática<br/>ativada?"}
    R -->|"Sim"| X["O incidente é resolvido"]
    R -->|"Não"| H["Fica aberto até que<br/>alguém o resolva"]
```

- **Um de cada vez.** Enquanto um incidente que um critério declarou ainda estiver aberto, o mesmo critério, ao corresponder de novo, não declara outro. Os alertas funcionam da mesma forma. Um monitor que agrupa por host ou por campo do payload mantém um aberto por host ou por valor, e um critério de monitor de e-mail recebido com **Abrir um novo incidente para cada e-mail** abre um por e-mail.
- **O fechamento.** Em uma verificação posterior em que outro critério corresponde, ou nenhum, é resolvido um incidente cujo critério tem **Resolver incidente automaticamente** ligado, e também um alerta com **Resolver alerta automaticamente**. Ambos ficam em **Mais campos** dentro do incidente ou do alerta, e os critérios com que um novo monitor começa os têm ligados.
- **Quando os dados anteriores não podem ser lidos.** Alguns filtros precisam de dados de antes da verificação: o que olha para uma janela de verificações, ou o que compara com o normal. Enquanto o OneUptime não consegue ler esses dados, um critério assim não é julgado, a não ser que os outros filtros dele decidam: ele não abre nada, o que abriu continua aberto, e o status que definiu permanece. Os **Registros de monitoramento** dizem qual foi o filtro. Se isso durar uma hora, os proprietários do monitor são avisados uma vez. O mesmo vale para uma [expressão JavaScript](/docs/monitor/javascript-expression) que precisa de mais tempo ou memória do que o permitido.
- **O critério que age.** Em um monitor que para na primeira correspondência, o primeiro critério que corresponde declara os incidentes da verificação e cria seus alertas, mesmo quando não altera nenhum status e um critério abaixo dele define o status. Esse outro não abre nada na verificação: coloque os critérios que alteram o status acima dos que só alertam, o pior primeiro, como os de um novo monitor, e o status de uma verificação e o incidente dela virão do mesmo critério.
- **Várias sondas.** Um monitor verificado por mais de uma sonda só muda quando suas sondas concordam. Veja [Como os critérios são avaliados](/docs/monitor/create-monitor#como-os-critérios-são-avaliados).
- **Um monitor pai fora do ar.** Na página **Configuração → Dependências** de um monitor, **Depende dos monitores** indica os monitores dos quais ele depende. Enquanto um deles estiver em um status listado em **Suprimir quando o status do pai for** (qualquer status offline, se ficar vazio), o monitor não abre incidentes nem alertas. Seu status continua mudando, e o que está aberto continua sendo resolvido.
- **A manutenção programada.** Um monitor em um evento de manutenção em andamento não é verificado, então seus critérios não são executados. Veja [Visão geral da manutenção programada](/docs/scheduled-maintenance/index).

Para ver como uma verificação foi julgada, abra a **Visão geral** do monitor: o cartão **Resumo do monitor** mostra qual critério correspondeu e o que cada um fez, incluindo um incidente ignorado porque já havia um aberto. Em um monitor que verifica métricas (um monitor de métricas, ou de host, Kubernetes, Docker, Proxmox ou outra infraestrutura), o cartão no topo da visão geral mostra essas métricas em um gráfico, com o valor de cada critério desenhado como uma linha, para você ver o quanto elas estão perto de corresponder.

## Quem é avisado quando ele cai

**Quando cair** diz em poucas frases o que acontece quando o monitor falha e quem é avisado: o status que ele define, o incidente ou alerta que ele abre, quem recebe e-mail e quem ele aciona, pelo nome. Cada coisa que impediria alguém de ser avisado aparece em uma linha própria, com um link para a página que a corrige. Ele aparece na **Visão geral** de um monitor, abaixo dos critérios na página **Critérios**, na etapa de critérios de **Criar monitor** para o monitor que você está configurando, e na configuração guiada de sites.

Ele monta a cadeia como um incidente ou alerta real faz: com as regras de proprietário, regras de privacidade, regras de rótulos e regras de plantão do seu projeto, a regra de incidente de alertas que transforma um alerta em incidente, e quem a primeira regra de escalonamento de cada política de plantão alcança agora. Uma regra de plantão que pergunta quem é o proprietário de um alerta (**Proprietário do alerta**) é comparada com os proprietários que o alerta terá: as pessoas e equipes que seus critérios indicam, os proprietários do dispositivo de rede que o monitor observa e os que as regras de proprietário adicionam. Uma variável do título que só uma verificação preenche é mostrada como está escrita. **Mostrar a cadeia** a abre linha por linha:

| Linha | O que diz |
| --- | --- |
| **Status** | O status que os critérios definem. |
| **Abre** | O incidente ou alerta, sua gravidade entre parênteses e seu título. |
| **E-mails** | Quem o e-mail de criação alcança: seus proprietários, os que as regras de proprietário adicionam, ou os Proprietários do projeto quando não há nenhum. Quem o acionamento de plantão alcança primeiro não recebe também o e-mail como proprietário. |
| **Regras de proprietário** | As regras de proprietário que adicionam seus proprietários. |
| **Privado** | Por que é privado: uma regra de privacidade ou os critérios. Um incidente privado não aparece em nenhuma página de status e não avisa nenhum assinante, e somente seus proprietários, os Proprietários do projeto e os Administradores do projeto podem vê-lo. |
| **Regras de Rótulos** | As regras de rótulos cujos rótulos mudam quais regras de plantão são acionadas. |
| **Regras de plantão** | As regras de plantão que correspondem a ele. Para uma regra que compara quem é o proprietário de um alerta, diz qual proprietário faz com que ela corresponda. |
| **Política de plantão** | Cada política que essas regras acionam: quem sua primeira regra de escalonamento e as seguintes alcançam agora e por qual meio, se ela se repete, e quem ela não alcança, e por quê. |
| **Páginas de status** | As páginas de status que o mostram, cada uma com o grupo de monitores pelo qual mostra o monitor. |
| **Canais de mensagens** | Regras de notificação correspondentes do Slack, Microsoft Teams, Mattermost e Matrix que publicam em mudanças de status, incidentes ou alertas. |
| **Regra de agrupamento** | A regra de agrupamento de alertas ou incidentes que o agrupa em um episódio, e quem esse episódio aciona: as regras de plantão de episódio que correspondem a ele, as regras de rótulos de episódio cujos rótulos fazem com que correspondam, e cada política pela qual ele aciona, com quem ela alcança agora. A linha também diz quem o e-mail de criação do próprio episódio alcança, quais regras de proprietário de episódio adicionam seus proprietários e quais regras de notificação de mensagens publicam sobre ele. Uma regra que só abre o episódio quando houver vários incidentes ou alertas correspondentes em andamento diz quantos. Quando **Notificar no episódio em vez de cada alerta** está ativado em uma regra de agrupamento de alertas, a linha também diz que os alertas do episódio não acionam ninguém por conta própria, não enviam e-mail aos proprietários e não publicam nada no chat. Quando **Mostrar episódios na página de status** está ativado em uma regra de agrupamento de incidentes, a linha também diz quais páginas de status mostram o episódio, ou que nenhuma o mostra porque ele é privado. |
| **Regra de incidente** | Para um alerta: a regra de incidente de alertas que declara um incidente a partir dele, imediatamente ou depois que o alerta fica aberto, e esse incidente, descrito como qualquer incidente. |
| **Fluxos de trabalho** | Fluxos de trabalho habilitados acionados quando este monitor atualiza o status ou abre um incidente, alerta ou episódio público. |
| **Dependências** | Monitores anteriores dos quais este monitor depende, indicando quando um está suprimindo alertas no momento. |
| **Manutenção** | Janelas de manutenção programada em andamento ou próximas que cobrem este monitor. |

### O que impede alguém de ser avisado

| O que impede | Link |
| --- | --- |
| Nenhum critério muda o status ou abre um incidente ou alerta. | **Abrir critérios** |
| Ninguém é acionado: nenhuma regra de plantão corresponde, ou o projeto ainda não tem uma política de plantão. | **Configurar acionamentos** |
| O monitor abre alertas, e só os incidentes têm regras de plantão. | **Configurar acionamentos** |
| Uma regra de agrupamento de alertas notifica no episódio em vez de cada alerta, e nenhuma política de plantão é executada para o episódio. | **Abrir regras de agrupamento** |
| Uma política de plantão não tem regras de escalonamento. | **Abrir política de plantão** |
| Uma política de plantão não alcança ninguém agora. | **Abrir política de plantão** |
| Uma política de plantão não alcança ninguém agora em um nível de escalonamento posterior. | **Abrir política de plantão** |
| Uma política de plantão tem a repetição ativada com 0 repetições, portanto para após uma passagem. | **Abrir política de plantão** |
| Alguém que uma política aciona não pode ser alcançado: cancelou a inscrição, não tem método verificado, só recebe acionamentos onde os últimos acionamentos não foram entregues, ou não tem regra para a gravidade em um projeto sem alternativa. | **Abrir prontidão** |
| SMS, chamadas, WhatsApp ou Telegram estão desativados no projeto. | **Abrir canais de notificação** |
| O projeto não tem mais saldo para SMS e chamadas (OneUptime Cloud). | **Abrir faturamento** |
| O servidor ainda não consegue enviar e-mails nem SMS, nem fazer chamadas, ou as notificações push estão desativadas nele. | **Abrir o Painel do administrador**, para os administradores do servidor |

Um alerta que uma regra de incidente de alertas transforma em um incidente que aciona alguém não é uma interrupção: as políticas do incidente é que são verificadas. Nem um incidente ou alerta para o qual só o episódio aberto pela sua regra de agrupamento aciona alguém: as políticas do episódio é que são verificadas.

Os proprietários que não recebem e-mail são listados depois das interrupções, cada um com o motivo e o lugar onde foi indicado: alguém que não é membro do projeto, uma equipe sem ninguém que seja (**Abrir equipe**), ou uma equipe de outro projeto, indicada nos critérios (**Abrir critérios**), no dispositivo de rede que o monitor observa (**Abrir dispositivo de rede**) ou por uma regra de proprietário (**Abrir regras de proprietário**). Os proprietários de um episódio são listados da mesma forma, indicados na regra de agrupamento dele (**Abrir regras de agrupamento**) ou por uma regra de proprietário de episódio. O e-mail sai mesmo assim, para os proprietários que ele alcança ou para os Proprietários do projeto, então eles não são interrupções. A saúde da configuração também os lista, como algo que vale corrigir.

### Verificar de novo, e o que você pode ver

A resposta tem no máximo um minuto, e **Verificar de novo** a calcula de novo. Quando uma nova verificação falha, o cartão mantém a última resposta e diz abaixo por quê.

O cartão nomeia apenas o que você pode ler. Uma política de plantão, uma regra, uma página de status ou um grupo de monitores que você não pode ver mantém seu lugar sem o nome. De um incidente, alerta ou episódio privado que você não poderá ver, ele diz apenas que é aberto, sua gravidade e que é privado, com a regra de privacidade que o torna privado. Quando um proprietário vem de um dispositivo de rede, host, cluster ou serviço que você não pode ver, o cartão diz que proprietários que você não pode ver também recebem e-mail, sem os nomes deles.

## O que um incidente ou alerta guarda da verificação

Um incidente ou alerta que um monitor abre guarda a verificação que o abriu, para que você veja o porquê muito depois de os registros do próprio monitor terem sido apagados. Abaixo da causa raiz, a seção **Detalhes da avaliação** nomeia o critério que correspondeu e, para cada filtro que correspondeu, o que a verificação encontrou. **Mostrar detalhes** acrescenta o resto das evidências, os filtros que não corresponderam e a própria verificação: a solicitação, quando foi feita, de qual sonda e o que voltou. O que um filtro encontrou pode ser:

- **O campo.** Onde um filtro **Corpo da Resposta** correspondeu em um corpo JSON, como `checks[1].status`, ou o cabeçalho em que um filtro **Valor do cabeçalho da resposta** correspondeu.
- **Os valores.** O que cada valor lido por uma **Expressão JavaScript** continha quando ela foi avaliada, como `responseBody.status = "down"`.
- **Um trecho.** Uma pequena parte da resposta em volta da correspondência, com ela destacada: nunca o corpo inteiro.

Segredos e dados pessoais são mascarados antes de qualquer coisa ser guardada: cabeçalhos como `Authorization`, `Cookie` e `Set-Cookie`, campos cujos nomes dizem `password`, `token`, `key`, `session` ou `email`, e texto que parece um token bearer, um JWT, um número de cartão ou um endereço de e-mail. A URL da solicitação é a configurada no monitor, então `{{monitorSecrets.NAME}}` continua sendo um nome, e um valor secreto da consulta é mascarado. Os **Registros de monitoramento** do monitor, e qualquer valor que uma causa raiz cite, são mascarados da mesma forma. Um incidente ou alerta aberto manualmente, ou antes de os detalhes da avaliação serem guardados, não tem nenhum.

> [!TIP]
> Quando as respostas de um monitor de site ou de API forem sensíveis por si só, desative **Manter o conteúdo da resposta** no cartão **Conteúdo da resposta** da página **Avançado → Configurações** dele. Os registros de monitoramento, incidentes e alertas dele passam a guardar quais filtros corresponderam, o código de status e o tempo de resposta, e nenhuma parte da resposta. Um monitor de requisições recebidas tem o mesmo interruptor para as requisições que recebe: **Manter o conteúdo da solicitação**, no cartão **Conteúdo da solicitação**. O interruptor vale para as verificações executadas, e para os incidentes e alertas abertos, depois que você o muda. A última requisição na visão geral de um monitor de requisições recebidas segue o interruptor na hora. O banco de dados do próprio OneUptime ainda guarda por inteiro a última verificação de cada sonda e a última requisição até a próxima chegar, porque elas são avaliadas de novo; o que o interruptor deixa de fora não é mostrado a ninguém.

## Quanto tempo leva cada verificação

O resumo de avaliação de cada verificação, em **Ver resumo** nos **Registros de monitoramento** do monitor e, para a última verificação, na sua **Visão geral**, diz quando a verificação foi avaliada, quanto tempo levou a sua avaliação e, num monitor que julga cada host, contêiner ou grupo separadamente, quantas séries avaliou. O tempo vai de quando o OneUptime começou a ler os dados que a verificação julga até escrever o seu registro: a leitura dos dados, a avaliação dos critérios e a abertura de incidentes e alertas.

Nos **Registros de monitoramento**, a coluna **Duração da verificação** mostra quanto tempo levou cada verificação e marca as verificações lentas. Um traço indica que a duração da verificação não foi registrada.

Quando uma avaliação demora demais para o seu monitor, o seu resumo avisa você. Demais é mais de um décimo do tempo entre as verificações do monitor, nunca menos de 5 segundos e nunca mais de um minuto:

| Monitor verificado | Avisa após |
| --- | --- |
| A cada minuto | 6 segundos |
| A cada 5 minutos | 30 segundos |
| A cada 10 minutos ou com menos frequência | 1 minuto |
| À medida que os resultados chegam, como solicitações e e-mails recebidos | 5 segundos |

Um décimo deixa a um monitor espaço para crescer dez vezes antes que as suas verificações se sobreponham e fiquem para trás, então você fica sabendo cedo. Abaixo de 5 segundos, uma verificação está bem, por maior que seja: avaliar 16.000 séries leva cerca de 2,5 segundos. Acima de um minuto, ela ocupa um worker e os bancos de dados que lê durante todo esse tempo, seja qual for o seu intervalo. Para acelerá-la, restrinja os filtros das suas consultas, agrupe por menos atributos ou verifique-a com menos frequência.

## Quando as sondas verificam

Uma sonda não verifica todos os seus monitores no mesmo momento. Cada monitor tem seu próprio minuto no seu intervalo, calculado a partir do ID do monitor: um verificado a cada 5 minutos pode ser verificado em :01, :06 e :11, e outro em :03, :08 e :13. Assim, uma sonda tem mais ou menos o mesmo número de monitores para verificar em cada minuto, em vez de todos os que são verificados a cada 15 minutos ao mesmo tempo, quatro vezes por hora. O minuto continua o mesmo quando o OneUptime reinicia e depois de uma atualização, e todas as sondas de um monitor o verificam no mesmo minuto, para que possam concordar sobre o seu status.

Cada monitor mantém seu intervalo: suas verificações ficam exatamente tão espaçadas quanto antes. O que muda é em que momento do intervalo elas são executadas, e em menos de uma hora: um monitor verificado todos os dias é verificado na primeira hora depois da meia-noite UTC. Um monitor verificado a cada minuto não tem outro minuto para onde ir, e para ele nada muda. A **Visão geral** do monitor mostra quando sua próxima verificação está prevista.

Para que um monitor seja verificado em horários exatos, defina o seu intervalo, pela [API](/docs/api-reference/api-reference) ou pelo [Terraform](/docs/terraform/quick-start), como uma expressão cron que os indique, em UTC. O OneUptime a segue exatamente como está escrita:

| Expressão cron | Quando o monitor é verificado |
| --- | --- |
| `0,15,30,45 * * * *` | A cada hora em :00, :15, :30 e :45 |
| `0 0-23 * * *` | A cada hora, na hora cheia |
| `0 0 * * 0-6` | Todos os dias às 00:00 |
| `0 9 * * 1-5` | De segunda a sexta às 09:00 |

Uma que só diz com que frequência é distribuída, pois é o que a lista de intervalos do painel define: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` ou `0 0 * * *`.

Logo depois de atualizar para uma versão do OneUptime que distribui essas verificações, cada monitor é verificado mais uma vez no horário que o agendamento antigo previa para ele, e a partir daí no seu próprio minuto.

## Quando os monitores de telemetria verificam

Os monitores que leem telemetria, como os monitores de logs, de métricas, de traces, de Kubernetes, de host e de Docker, não são todos verificados no mesmo momento. Cada um tem seu próprio momento no seu intervalo, calculado a partir do ID do monitor: um monitor verificado a cada minuto é executado no mesmo segundo de cada minuto, um verificado a cada 5 minutos no mesmo momento de cada 5 minutos, e um verificado a cada hora ou com menos frequência dentro dos primeiros 5 minutos da hora ou do dia que seu intervalo indica. O momento continua o mesmo quando o OneUptime reinicia e em cada servidor, de modo que o armazenamento de telemetria é lido aos poucos ao longo do minuto, em vez de por todos os monitores ao mesmo tempo.

Cada monitor mantém seu intervalo: suas verificações ficam exatamente tão espaçadas quanto antes. Cada verificação avalia a janela que termina no seu momento, mesmo quando é executada mais tarde, por exemplo enquanto o OneUptime está ocupado, ou quando uma verificação que falhou é repetida alguns segundos depois. Assim, uma janela tão longa quanto o intervalo cobre exatamente o tempo decorrido desde a verificação anterior: nenhum dado é avaliado duas vezes, e nenhum fica de fora. Uma janela inclui o seu início, mas não o seu fim, então um dado com carimbo de data e hora exatamente no momento em que uma janela termina e a seguinte começa é avaliado uma única vez, pela verificação posterior. O resumo de avaliação de uma verificação, em **Ver resumo** nos **Registros de monitoramento** do monitor, diz qual janela ela avaliou, assim como a causa raiz de um incidente ou de um alerta que ela abre. Enquanto o OneUptime está mais de um minuto atrasado na leitura da telemetria que recebeu, a janela de uma verificação termina, em vez disso, no ponto até onde o OneUptime já leu, de modo que uma verificação nunca avalia dados que ainda aguardam leitura. Se o OneUptime ficar tão atrasado que a próxima verificação de um monitor esteja prevista antes de a anterior ter começado, só a anterior é executada, para a sua própria janela, e a janela seguinte não é verificada.

Agentes e coletores enviam a telemetria em lotes, então os últimos segundos de uma janela chegam depois do fim dela. Uma verificação espera por eles quando a seguinte não os lê de novo, como em uma janela de 1 minuto verificada a cada minuto: ela avalia sua janela 20 segundos após o fim, ou até um minuto depois enquanto o OneUptime ainda está armazenando o que recebeu. Com uma janela mais longa, como 5 minutos verificados a cada minuto, uma verificação avalia na hora, e a seguinte conta o que chega atrasado. A telemetria conta pelo horário que ela traz, não por quando chega: se a sua chega com mais de 20 segundos de atraso, escolha uma janela mais longa. Os eventos de segurança contam a partir de quando chegam, e também uma falha, um ANR ou um travamento de um aplicativo móvel, que muitas vezes só é enviado na próxima vez que o aplicativo é aberto. O que chega mais de um dia depois de acontecer não é contado.

O que muda é em que momento do intervalo uma verificação é executada: até um intervalo mais tarde, e nunca mais de 5 minutos mais tarde. Um incidente ou um alerta pode abrir até esse tempo mais tarde do que se cada verificação fosse executada no início do seu intervalo, e às vezes mais cedo. A **Visão geral** do monitor mostra quando sua próxima verificação está prevista.

Um monitor novo é verificado poucos segundos depois de ser criado, para a janela que termina então, e depois no seu próprio momento. O mesmo vale para um monitor que perdeu verificações enquanto estava desligado ou enquanto o OneUptime estava parado. Quando você altera o intervalo de um monitor, a próxima verificação passa para o novo intervalo. Logo depois de atualizar para uma versão do OneUptime que distribui as verificações, cada monitor é verificado mais uma vez no horário que o agendamento antigo previa para ele, e a partir daí no seu próprio momento.

## Alterar os critérios de um monitor

:::steps
### Abrir a página de critérios

Vá para **Monitores** e abra o monitor. Expanda **Configuração** no menu lateral dele e clique em **Critérios**. O cartão **Critérios** mostra cada critério, o que ele verifica e o que faz.

### Clicar em Editar critérios de monitoramento

O editor mostra cada critério aberto. Clique no cabeçalho de um critério para recolhê-lo em uma linha: seu nome, quantos filtros tem e o que faz.

### Adicionar, alterar ou reordenar critérios

**Adicionar critérios** adiciona um no final, aberto e com o nome do seu filtro. Arraste um critério pela alça à esquerda para movê-lo: a primeira correspondência vence, então coloque o pior caso primeiro. **Excluir critérios** remove um; um monitor mantém pelo menos um critério.

### Salvar os critérios

Clique em **Salvar alterações**. A próxima verificação é julgada pelos novos critérios. Um incidente ou alerta aberto cujos critérios você excluiu é resolvido ao salvar quando estava configurado para se resolver sozinho, já que depois nada poderia resolvê-lo: a linha do tempo dele diz por quê.

### Testar o monitor

Em um monitor verificado por sondas, clique em **Testar monitor** no cartão: o teste começa em uma sonda que verifica o monitor. Se quiser, escolha outra em **Selecionar Sonda** e depois clique em **Executar teste**. **Resultado do Teste do Monitor** mostra o que a verificação encontrou. Ele também diz qual critério a resposta atende e o que viria a seguir: o status, o incidente ou alerta, e quem é avisado.
:::

Um monitor manual não tem critérios: você mesmo define o status dele. Veja [Atualizar o status](/docs/monitor/manual-monitor#atualizar-o-status).

## Status de monitor

Um monitor está sempre em um dos status do seu projeto. Um novo projeto tem três, do mais saudável ao pior:

| Status | Posição | Cor | O que o OneUptime faz com ele |
| --- | --- | --- | --- |
| **Operacional** | 1 | Verde | Novos monitores começam nele, e ele é o **Status Padrão do Monitor** de um novo monitor. Integrado. |
| **Degradado** | 2 | Amarelo | Nada por conta própria: um critério seu leva um monitor até ele. |
| **Offline** | 3 | Vermelho | O critério offline de um novo monitor o leva até ele, e o OneUptime trata um monitor nesse status como fora do ar. Integrado. |

A lista é uma ordem. Onde monitores aparecem juntos, vence o status mais abaixo na lista: um grupo de monitores, um grupo de página de status e o status geral de uma página de status mostram cada um o pior status dos seus monitores.

### Onde um status conta

| Onde | O que o status decide |
| --- | --- |
| A lista **Monitores** | O status atual de cada monitor. **Não operacional** lista os monitores em qualquer status exceto o operacional, com um contador vermelho ao lado. Monitores com o monitoramento desligado ficam de fora: nada os verifica, e **Desabilitado** os lista. **Desabilitado** fica sob **Todos os monitores** no menu lateral, com um contador cinza: desligar o monitoramento é uma escolha, não uma falha. Ao lado de **Não operacional**, sob **Atenção necessária**, **Sondas desconectadas** lista os monitores cujas sondas habilitadas estão todas desconectadas, e **Nenhuma sonda habilitada** os monitores que nenhuma sonda habilitada verifica: suas sondas estão todas desabilitadas, ou eles não têm nenhuma. |
| Páginas de status | A cor de cada linha e sua disponibilidade: só contam contra ela os status em **Conta como indisponibilidade** da página. Uma nova página de status começa com todos os status exceto o operacional. Veja [Escolher o que aparece na página](/docs/status-pages/index#escolher-o-que-aparece-na-página). |
| Grupos de monitores | O status do grupo: o pior dos seus monitores. Veja [Grupos de monitores](/docs/monitor/monitor-groups). |
| Sites de rede | A saúde do site em que o monitor está: ali o status dele conta ao lado dos dispositivos de rede. Veja [Monitores em um site](/docs/monitor/network-sites#monitores-em-um-site). |
| SLOs | A indisponibilidade que um SLO conta, a partir da sua própria lista de status. Veja [Quais status contam como indisponibilidade](/docs/slo/introduction#quais-status-contam-como-indisponibilidade). |
| Dependências | Se um monitor pai segura os incidentes e alertas dos monitores que dependem dele: por padrão, enquanto ele estiver em um status offline. |

Um status que você adicionar depois não entra na lista **Conta como indisponibilidade** de uma página de status existente: adicione-o lá você mesmo.

### Adicionar um status próprio

:::steps
### Abrir Status do monitor

Vá para **Monitores → Configurações → Status do monitor**. **Configurações** começa recolhido no menu lateral: expanda-o primeiro. O cartão **Status dos monitores** lista os status do mais saudável ao pior.

### Criar o status

Clique em **Criar: Status do monitor** e preencha **Nome**, **Descrição** e **Cor**. O novo status entra logo acima do status offline, para que uma queda continue sendo o pior caso.

### Colocá-lo no lugar

Arraste o status pela alça. Um status mais abaixo na lista conta como pior que todos os status acima dele.

### Usá-lo em um critério

Um status não faz nada até que um critério leve monitores até ele. Escolha-o em **Alterar status do monitor para** no critério que deve defini-lo.
:::

Os status operacional e offline são marcados como **Integrado**: você pode renomeá-los e mudar a cor deles, mas não excluí-los. Pela API e pelo Terraform, você pode marcar outros status como operacionais ou offline, e um projeto sempre mantém pelo menos um de cada. No OneUptime Cloud, criar ou alterar um status exige o plano Growth. Gerenciar status exige o papel Proprietário do projeto, Administrador do projeto ou Administrador de monitores, ou um papel personalizado com a permissão de status de monitor correspondente.

### A linha do tempo de status

Toda mudança de status fica na **Linha do tempo de status** do monitor: quando começou, quanto durou e **Ver causa** para o critério que a definiu. **Criar: Evento de status do monitor** adiciona um status manualmente. Um status que já havia terminado quando é adicionado faz parte apenas do histórico: os proprietários do monitor não são avisados de que ele tem esse status. Em um monitor verificado por sondas, a próxima verificação que corresponder a um critério com status define esse status de novo.

Uma mudança de status só avisa os proprietários do monitor se eles tiverem ligado **Status do monitor alterado** nas suas configurações de notificação: começa desligado. Veja [O que fica ligado para um novo membro](/docs/notifications/notification-settings#o-que-fica-ativado-para-um-novo-membro).

## Arquivar um status de monitor

Arquive um status que sua equipe não deve mais usar, em vez de excluí-lo. Arquivar não altera nenhum monitor: um monitor nesse status permanece nele até que o status mude, e sua linha do tempo de status ainda o mostra.

- **Arquivar** fica no menu **⋯** da linha. Ele pede confirmação primeiro e lista os critérios de monitor, modelos e páginas de status configurados para usar o status: eles continuam usando-o até que você os altere.
- **Ninguém pode escolhê-lo novamente.** Um critério, o menu de status de um monitor, o status de monitor de um incidente ou de um evento de manutenção e os status de indisponibilidade de uma página de status o deixam de fora. A API, o Terraform e o MCP o recusam.
- **Os status arquivados são listados à parte**, na seção recolhida **Status de monitor arquivados** abaixo da tabela. **Desarquivar** devolve um como era.
- **Os status integrados não podem ser arquivados.** Novos monitores começam no status operacional, e o OneUptime considera fora do ar um monitor no status offline. O **Arquivar** deles fica bloqueado, com o motivo.

## Solução de problemas

:::details O site está fora do ar, mas o monitor continua Operacional
Um critério mais acima na lista correspondeu primeiro. Abra **Configuração → Critérios** e verifique a ordem: o critério saudável fica por último. Verifique também se o critério offline está com **Habilitar este critério** ligado, e se a ação **Quando os filtros corresponderem, alterar o status do monitor.** está ligada com um status escolhido.
:::

:::details Nenhum incidente foi aberto quando o monitor caiu
Verifique o critério que correspondeu: **Quando os filtros corresponderem, declarar um incidente.** precisa estar ligado. Um incidente não é declarado enquanto o incidente do mesmo critério ainda estiver aberto, enquanto um monitor pai em **Depende dos monitores** estiver fora do ar, ou enquanto o monitor estiver em manutenção programada. O cartão **Resumo do monitor** na **Visão geral** do monitor diz qual foi.

Um critério acima dele que não altera nenhum status, como um alerta de resposta lenta, pode corresponder primeiro: ele cria seu alerta, o critério abaixo define o status e só declara seu incidente em uma verificação em que é a primeira correspondência. Arraste os critérios que alteram o status para cima dos que só alertam.
:::

:::details O monitor voltou ao status padrão enquanto um alerta continuava aberto
O critério do alerta não altera nenhum status, então não segura o monitor no status que uma verificação anterior definiu. O primeiro critério que corresponde e altera o status o define, e quando nenhum faz isso, o monitor vai para o seu **Status Padrão do Monitor**. Para manter um status enquanto um problema durar, dê ao critério que o define uma condição de recuperação própria: veja [Quando um critério se recupera](#quando-um-critério-se-recupera).
:::

:::details O incidente continua aberto depois que o monitor se recuperou
Abra o critério do incidente e expanda **Mais campos** no incidente dele: **Resolver incidente automaticamente** precisa estar ligado. Excluir o critério de um incidente, ou sincronizar um modelo que não o tem mais, resolve o incidente quando ele estava configurado para se resolver sozinho, e o mesmo vale para tirar o incidente de um critério que você mantém, pela API, pelo Terraform ou pela sincronização de um modelo. Um que ficou aberto por uma mudança assim em uma versão anterior do OneUptime, ou configurado para ser resolvido manualmente, você mesmo resolve.
:::

:::details O botão de excluir de Offline está bloqueado
**Operacional** e **Offline** são integrados: o OneUptime leva monitores até eles, então podem ser renomeados, mas não excluídos. Exclua em vez disso um status seu, ou renomeie o integrado.
:::

## Próximos passos

:::cards
- [Criar um monitor](/docs/monitor/create-monitor): As três etapas de um novo monitor.
- [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating): Colocar valores da verificação em títulos e descrições.
- [Grupos de monitores](/docs/monitor/monitor-groups): Reunir vários monitores em um único status.
- [Visão geral dos incidentes](/docs/incidents/index): O que acontece depois que um critério declara um incidente.
:::

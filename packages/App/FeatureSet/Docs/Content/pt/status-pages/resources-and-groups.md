# Recursos e grupos da página de status

Um recurso é uma linha da sua página de status: um monitor ou um grupo de monitores, com um nome que seus clientes entendem, seu status atual e, se você quiser, seu tempo de atividade e seu histórico. Os grupos são seções que contêm recursos, de modo que uma página com quarenta monitores se lê como "API", "Aplicativo web" e "Pipeline de dados" em vez de uma lista sem fim. Você monta os dois em uma única tela: abra uma página de status e escolha **Recursos** no menu lateral dela.

> [!TIP]
> Novo por aqui? Siga primeiro o guia: [Publicar uma página de status](/docs/guides/status-page).

:::cards
- [Adicionar um monitor](#adicionar-um-monitor): Coloque um monitor na página, com o nome que os visitantes leem.
- [Grupos](#grupos): Divida a página em seções e aninhe-as.
- [Regras de monitores](#adicionar-monitores-automaticamente-com-regras-de-monitores): Deixe uma regra adicionar por você cada monitor correspondente.
- [Regras de grupos de monitores](#adicionar-grupos-de-monitores-automaticamente-com-regras-de-grupos-de-monitores): Deixe uma regra adicionar por você cada grupo de monitores correspondente.
- [Importar grupos de um CSV](#importar-grupos-de-um-csv): Monte uma hierarquia profunda de uma vez.
:::

Os visitantes decidem "o problema é comigo ou com eles?" olhando estas linhas, então dê a elas os nomes que os clientes usam para falar do seu produto: **Checkout API**, não `prod-checkout-lb-healthcheck-us-east-1`.

## Como um status sobe pela página

Cada linha mostra o status atual do seu monitor. Cada nível acima dela mostra o pior status de tudo o que está abaixo, sendo o pior status aquele com a prioridade mais alta entre os status de monitor do seu projeto.

```mermaid title="Como o status de um monitor chega ao topo da página"
flowchart TB
    subgraph Rows["Linhas de recursos"]
        direction LR
        M["Monitor:<br/>o seu próprio status"]
        MG["Grupo de monitores:<br/>o pior dos seus monitores"]
    end
    Rows --> G["Cabeçalho do grupo:<br/>o pior status abaixo dele"]
    G --> P["Grupo pai:<br/>o pior status abaixo dele"]
    Rows --> O["Faixa do status geral:<br/>o pior status da página"]
```

Um recurso decide mais do que a cor da sua linha:

- **Monitores arquivados não são mostrados.** Um monitor arquivado não é mais verificado, então seu último status fica congelado; a página deixa a linha dele de fora (e o deixa de fora do status de um grupo de monitores) em vez de mostrar esse status congelado como se estivesse atualizado. A linha é mantida, então desarquivar o monitor a traz de volta na hora.
- **Um monitor com o monitoramento desligado mostra Não monitorado.** Nada o verifica, então o último status que ele teve não diz nada agora: a linha dele mostra **Não monitorado** em cinza e não conta nem para o grupo acima dela nem para o banner do status geral. As barras de histórico dele mantêm o histórico até o monitoramento ser desligado e deixam de fora o tempo depois disso: um dia com o monitoramento desligado mostra **Não monitorado**, e não falta de dados, e um dia em que ele ficou desligado em parte diz por quanto tempo. Um grupo de monitores conta só os seus monitores com o monitoramento ligado, e mostra **Não monitorado** quando ele está desligado para todos; as barras e o tempo de atividade do grupo deixam de fora, de cada monitor, o tempo com o monitoramento desligado, e um dia em que ele ficou desligado para todos também mostra **Não monitorado**. Quando nada na página é monitorado, o banner diz isso. As barras e a disponibilidade deixam de fora, da mesma forma, o tempo em que um incidente declarado manualmente ou um evento de manutenção pausou um monitor sem colocá-lo em um status: o status dele era só o que a última verificação dele viu, e um dia que essa pausa deixou de fora mostra **Pausado por um incidente** ou **Pausado para manutenção programada**, e não **Não monitorado**. Uma pausa por um incidente ou um evento que colocou o monitor em um status conta como esse status. Veja [Monitoramento enquanto um incidente está aberto](/docs/incidents/declaring-incidents#monitoramento-enquanto-um-incidente-está-aberto) e [O que um evento afeta](/docs/scheduled-maintenance/index#o-que-um-evento-afeta).
- **Um monitor que nada verificou ainda mostra Ainda não monitorado.** Todo monitor começa em um status operacional, então até a primeira verificação dele voltar, a linha dele mostra **Ainda não monitorado** em cinza em vez desse status, e não conta nem para o grupo acima dela nem para o banner do status geral. Um grupo de monitores deixa fora do seu status os monitores que nada verificou ainda, e mostra **Ainda não monitorado** quando nenhum deles foi verificado. As barras de histórico e o tempo de atividade dele também começam na primeira verificação: um dia anterior mostra falta de dados, e não um dia em funcionamento, e um recurso que nada verificou ainda mostra um travessão como tempo de atividade e fica de fora do tempo de atividade do grupo acima dele e da porcentagem de tempo de atividade geral. Um status que um incidente ou uma pessoa definiu antes da primeira verificação é mostrado, e contado no tempo de atividade, como está. Quando nada na página foi verificado ainda, o banner diz isso.
- **Os recursos decidem quais incidentes a página mostra.** Um incidente aparece aqui, e os assinantes da página são avisados dele, quando um dos monitores do incidente é um recurso da página, diretamente ou por meio de um grupo de monitores. Coloque o mesmo monitor em várias páginas e os incidentes dele chegam a todas, a menos que um incidente esteja limitado a algumas delas. Veja [Uma página de status por público](/docs/status-pages/one-status-page-per-audience).
- **A linha de um grupo de monitores representa cada monitor dele, também para os assinantes.** Em uma página que deixa os assinantes escolherem recursos, quem assina um grupo de monitores é avisado sobre incidentes, eventos de manutenção e comunicados de qualquer monitor do grupo, como se tivesse escolhido esse monitor. Veja [Assinantes e comunicados](/docs/status-pages/subscribers#deixar-o-assinante-escolher-recursos-e-tipos-de-evento).

## A tela Recursos

O item se chama **Recursos** nos projetos com grupos de monitores ativados, e **Monitores** nos outros; é a mesma tela. Os grupos tinham uma página própria, e o antigo endereço `/groups` agora abre esta tela.

A tela é dividida em duas:

| Parte | O que contém |
| ---- | ------------- |
| **Navegador de grupos** (à esquerda) | Todos os grupos da página, em árvore, com uma caixa **Buscar grupos...** acima e uma contagem abaixo, como `3 groups · 12 resources`. Uma lista longa termina com um botão **Show N more of M**. |
| **Topo da página** | A primeira linha do navegador: os recursos sem grupo, que os visitantes veem primeiro, acima de todos os grupos. Em uma página sem grupos, o painel da direita se chama **Todos os recursos**. |
| **Painel de recursos** (à direita) | Os recursos do grupo selecionado. Seu cabeçalho contém **Editar grupo**, o botão principal **Adicionar monitor** e um menu **Mais ações**. |
| Cabeçalho do cartão | **Novo grupo** e um menu de três pontos com **Importar grupos de CSV** e **Atualizar**. |

**Os estados vazios dizem o que fazer.** Um grupo vazio mostra **Ainda não há monitores aqui** com **Adicionar monitor**, **Adicionar vários** e, só enquanto a página não tem nenhum grupo, **Criar um grupo**. Uma pesquisa sem resultados mostra **Nenhum recurso corresponde à sua pesquisa**.

## Adicionar um monitor

:::steps
### Escolher onde a linha fica

No navegador de grupos, selecione o grupo a que o recurso pertence, ou **Topo da página** para uma linha sem grupo.

### Clicar em Adicionar monitor

A caixa de diálogo **Add a monitor to {group}** se abre. Ela tem uma só página.

### Escolher o monitor

Escolha-o em **Monitor** (texto de exemplo **Selecionar Monitor**). **Nome de exibição**, o texto que os visitantes leem, é preenchido com o nome do monitor e acompanha a troca quando você escolhe outro monitor, até você digitar um nome seu. Ele é armazenado separado do nome do próprio monitor, então renomeá-lo aqui não muda nada no monitoramento.

### Definir as opções de exibição, se quiser

**Mais campos** começa recolhido. Ele contém **Descrição** (markdown opcional mostrado abaixo da linha, bom para uma frase que explique o que o serviço realmente faz; uma imagem nela é mostrada a todos os visitantes) e as [opções de exibição](#opções-de-exibição-de-um-recurso). Deixe-o fechado e o recurso recebe os valores padrão delas.

### Salvar o recurso

Clique em **Adicionar monitor**. A linha aparece no grupo e na página de status.
:::

Em um grupo em grade, a caixa de diálogo também pede a linha e a coluna em que o monitor fica, acima de **Mais campos**; veja [Layout em lista ou em grade](#layout-em-lista-ou-em-grade).

> [!TIP]
> Para mostrar várias verificações como uma única linha, adicione um [grupo de monitores](/docs/monitor/monitor-groups). Com a chave **Grupos de monitores** ativada (**Configurações do projeto** > **Básico** > **Produtos**, que salva assim que você a aciona), um link abaixo da lista suspensa diz **Adicione um grupo de monitores em vez disso.** Clique nele e **Monitor** vira **Grupo de monitores** (**Selecionar Grupo de Monitores**); **Adicione um monitor em vez disso.** volta atrás.

**Editar recurso**, o lápis de uma linha, abre no que a linha mostra: a linha de um grupo de monitores em **Grupo de monitores**, com o grupo escolhido, e a de um monitor em **Monitor**. Com a chave **Grupos de monitores** ativada, o link abaixo da lista suspensa diz **Mostre um monitor em vez disso.** na linha de um grupo e **Mostre um grupo de monitores em vez disso.** na de um monitor. Ele troca a lista suspensa só nessa caixa de diálogo, e salvar faz a linha mostrar o que você escolheu no lugar. **Nome de exibição** acompanha a nova escolha enquanto ainda for o nome do que a linha mostrava, e fica como está quando você renomeou a linha. Na lista, a linha de um grupo cujo nome de exibição é o do próprio grupo diz **Igual ao nome do grupo de monitores**.

### Adicionar vários de uma vez

**Adicionar vários** (também **Adicionar vários monitores** no menu **Mais ações**) abre **Adicionar vários monitores**. Ela também tem uma só página: uma seleção múltipla **Monitores**, depois o mesmo **Mais campos** recolhido, cujas opções de exibição valem para cada monitor que você escolher. Cada recurso recebe o nome de exibição e a descrição do seu monitor, e **Adicionar monitores** adiciona todos. É a forma mais rápida de preencher uma página nova.

A seleção múltipla tem uma aba **Rótulos**: clique em um rótulo e cada monitor que o tem é selecionado de uma vez.

Os grupos de monitores são adicionados do mesmo jeito. Com o interruptor **Grupos de monitores** ligado, **Mais ações** também tem **Adicionar vários grupos de monitores**, que abre **Adicionar vários grupos de monitores**: uma seleção múltipla **Grupos de monitores**, depois o mesmo **Mais campos** recolhido. Cada recurso recebe o nome de exibição e a descrição do seu grupo de monitores, e **Adicionar grupos de monitores** adiciona todos; um grupo de monitores que já está na página fica como está e aparece em **Já adicionados**. O link abaixo da seleção múltipla, **Adicione grupos de monitores em vez disso.** ou **Adicione monitores em vez disso.**, alterna entre as duas caixas de diálogo e mantém as opções de exibição que você definiu. Num grupo vazio, **Adicionar vários** abre com grupos de monitores quando **Adicionar monitor** foi trocado para eles.

### Adicionar duas vezes pelo rótulo é seguro

Uma página de status lista cada monitor uma só vez. A adição é idempotente, então escolher de novo o mesmo rótulo depois de rotular alguns monitores novos adiciona só os novos: os monitores que já estão na página ficam exatamente como estão, com o nome de exibição e as opções que você deu a eles.

O resumo ao final da adição em lote diz isso: os monitores adicionados aparecem em **Adicionado**, e os que já estavam lá em **Já adicionados**. Nada é informado como falha, e nada é gravado para eles.

A mesma regra vale em todo lugar onde um recurso é criado. Adicionar pelo formulário de adição individual um monitor que já está na página, ou apontar para ele um recurso existente pelo formulário de edição, é recusado com *"This monitor is already added to this status page"*, inclusive quando o recurso existente está em outro grupo, porque um visitante ainda veria o monitor duas vezes. Para mostrar um monitor em outro grupo, exclua o recurso que ele já tem e adicione-o onde você quiser.

Um recurso mostra um monitor ou um grupo de monitores, nunca os dois e nunca nenhum. Apontar um recurso para um esvazia o outro, então mudar uma linha de um monitor para um grupo de monitores é uma única alteração. Pela API, um recurso que nomeia os dois é recusado com *"A status page resource shows a monitor or a monitor group, not both. Send one of them."*, e um que não nomeia nenhum, ou uma alteração que o deixaria sem nenhum, com *"A status page resource needs a monitor or a monitor group to show"*.

## Opções de exibição de um recurso

A seção **Mais campos** é a mesma no formulário de adição individual e na caixa de diálogo de adição em lote. Ela começa recolhida nos dois, e também em **Editar recurso**, onde seu cabeçalho recolhido mostra o que nela não está no padrão. Tudo aqui vale por recurso: duas linhas do mesmo grupo podem ser configuradas de formas diferentes.

| Campo | Padrão | O que faz |
| ----- | ------- | ------------ |
| **Dica de ferramenta** (`displayTooltip`) | Vazio | Mostrada como dica ao lado do recurso na sua página de status. Use-a para o escopo: "Clientes dos EUA e da UE". |
| **Mostrar status atual do recurso** (`showCurrentStatus`) | Ativado | Mostra o status atual, como operacional, degradado ou offline, ao lado da linha. |
| **Mostrar % de tempo de atividade** (`showUptimePercent`) | Desativado | Mostra uma porcentagem de tempo de atividade ao lado do recurso. |
| **Selecionar Precisão de Disponibilidade** (`uptimePercentPrecision`) | Uma casa decimal | Aparece quando **Mostrar % de tempo de atividade** está ativado, e então é obrigatório. |
| **Mostrar gráfico de histórico de status** (`showStatusHistoryChart`) | Ativado | Mostra as barras diárias do histórico de tempo de atividade do recurso. |

**Nome de exibição** (`displayName`) e **Descrição** (`displayDescription`) também servem só para a exibição: nunca mudam o próprio monitor.

## Porcentagens de tempo de atividade e gráficos de histórico

**Mostrar % de tempo de atividade** e **Mostrar gráfico de histórico de status** leem uma mesma configuração da página inteira: quantos dias eles cobrem. É **Histórico de tempo de atividade** no cartão **O que sua página de status mostra**, em **Páginas de status → sua página → Avançado → Configurações**. Aceita de 1 a 90 dias, e o padrão é 90. Então ative as chaves recurso por recurso e defina a janela uma única vez para a página toda.

**A precisão é uma questão de bom senso.** **Selecionar Precisão de Disponibilidade** oferece `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` e `99.999% (Three Decimal)`. Mais casas decimais parecem precisas e convidam a discussões sobre a terceira; se você publica um SLA de três noves, acompanhe-o e não vá além.

Os grupos têm suas próprias cópias dessas chaves (veja abaixo), então um grupo pode mostrar uma porcentagem consolidada enquanto os monitores dentro dele ficam discretos, ou o contrário.

As cores das barras do gráfico de histórico são definidas em **Mais configurações** na página **Aparência**, e quais status de monitor contam como "fora do ar" em **Conta como indisponibilidade**, no cartão **O que sua página de status mostra** das **Configurações**; as duas coisas estão em [Marca e domínios da página de status](/docs/status-pages/branding-and-domains).

Cada barra é um dia. Aponte para uma barra ou clique nela (toque nela no telefone, ou pressione Enter no teclado) para ler o dia: seu tempo de atividade, quanto durou cada status, os incidentes declarados naquele dia e a manutenção programada que ocorreu nele, cada um com um link para a própria página. Em uma página que mostra episódios, mas não incidentes, o dia lista em vez deles o episódio ao qual pertence cada um dos seus incidentes, cada episódio uma única vez, com um link para a página do episódio. Um dia com manutenção programada tem uma faixa azul no topo da barra e, enquanto um evento está em andamento, cada recurso dos seus monitores mostra "Em manutenção" ao lado do nome. A manutenção não muda nem a cor de uma barra nem o tempo de atividade, que vêm dos status do monitor. Um evento com um **Alterar status do monitor para** conta o seu tempo como esse status: para contar o trabalho planejado como disponível, dê a ele um status que não esteja entre os de **Conta como indisponibilidade** da página. Um evento sem nenhum deixa o seu tempo de fora das barras e do tempo de atividade, como o tempo com o monitoramento desligado fica de fora: nada verificou o monitor, então o status em que ele ficou não diz nada sobre o trabalho. Um dia que esse tempo preenche mostra **Pausado para manutenção programada**, e não **Não monitorado**. Veja [O que um evento afeta](/docs/scheduled-maintenance/index#o-que-um-evento-afeta).

Cada barra é um dia no fuso horário do próprio leitor, o mesmo em que a página mostra todos os outros horários, então a última barra é o hoje dele. A barra de um grupo de monitores mostra quanto tempo o próprio grupo passou em cada status naquele dia: a cada momento o grupo tem o pior status entre seus monitores, então os status de um dia somam o tempo em que pelo menos um dos seus monitores estava sendo verificado, e nunca mais do que o dia.

**Horário de serviço.** O tempo de atividade é medido 24 horas por dia, a menos que você dê à página um horário de serviço, por exemplo de segunda-feira a sábado, das 08:00 às 20:00, em **Mais configurações** → **Horário de serviço** na mesma página **Configurações**. Cada porcentagem e cada barra passam a ser somente desse horário, e uma linha acima dos recursos diz aos visitantes qual é. Cada barra é um dia no fuso horário do horário de serviço, o mesmo para cada visitante. Um dia sem ele, como um domingo fechado ou um feriado, tem uma barra cinza que diz **Fora do horário de serviço**: nem no ar nem fora do ar, e seus incidentes continuam listados. Verificações, incidentes, alertas e notificações aos assinantes continuam 24 horas por dia. Os SLOs têm seu próprio [horário de serviço](/docs/slo/introduction#horário-de-serviço).

## Grupos

A maioria dos grupos só precisa de um nome.

:::steps
### Clicar em New Group

**Criar novo grupo da página de status** se abre: dois campos e, depois, duas seções recolhidas.

### Dar um nome ao grupo

Digite o **Nome do Grupo**: o cabeçalho de seção que os visitantes veem.

### Aninhá-lo, se ele pertence a outro grupo

Escolha um **Grupo pai**, ou deixe em **Sem grupo pai (nível superior)**. **Adicionar um subgrupo** nos menus de um grupo preenche isso para você.

### Criar o grupo

Clique em **Criar grupo da página de status**. O grupo aparece no navegador, pronto para receber monitores.
:::

Os dois campos são **Nome do Grupo** (`name`) e **Grupo pai** (`parentStatusPageGroupId`). As duas seções recolhidas guardam todo o resto:

- **Layout**: seu cabeçalho recolhido diz **Lista** ou **Grade**. Ela contém **Modo de visualização** e os eixos de uma grade (veja [Layout em lista ou em grade](#layout-em-lista-ou-em-grade)), e se abre sozinha em um grupo em grade.
- **Mais campos**: as cópias, no nível do grupo, das opções dos recursos:
  - **Descrição do Grupo** (`description`): markdown opcional, mostrado abaixo do cabeçalho. Uma imagem nele é mostrada a todos os visitantes.
  - **Expandir na Página de status por padrão** (`isExpandedByDefault`): ativado por padrão; define se a seção começa aberta ou recolhida para os visitantes.
  - **Mostrar status atual do grupo** (`showCurrentStatus`): ativado por padrão. Mostra um status ao lado do cabeçalho do grupo.
  - **Agregação de status** (`statusAggregation`): **Pior status** por padrão; define como o grupo resume o status de seus recursos (**Pior status**, **Interrupção parcial**, **Limite de offline** ou **Melhor status**), com **Limite de offline (%)** (`offlineThresholdPercent`) quando **Limite de offline** é selecionado.
  - **Mostrar % de tempo de atividade** (`showUptimePercent`): desativado por padrão, com **Selecionar Precisão de Disponibilidade** quando está ativado.

Para alterar um grupo, use **Editar grupo** no cabeçalho do painel, ou **Edit group** no menu da linha do navegador: **Editar grupo da página de status** se abre, com um botão **Salvar alterações**. O cabeçalho do painel mostra etiquetas para as configurações ativadas (**Grade**, **Recolhido por padrão**, **Disponibilidade %**), para você ver como um grupo está configurado sem abrir o formulário.

### Gerenciar um grupo

| Onde | Ações |
| ----- | ------- |
| O menu da linha do navegador | **Edit group**, **Mover para cima**, **Mover para baixo**, **Mostrar ID**, **Delete group** |
| O menu **Mais ações** do painel | **Editar este grupo**, **Adicionar um subgrupo**, **Mover grupo para cima**, **Mover grupo para baixo**, **Mostrar ID do grupo**, **Atualizar**, **Excluir este grupo** |

Um grupo salvo sem nome aparece como **Grupo sem título**, um bom sinal de que você queria digitar alguma coisa.

## Aninhar grupos

Os grupos se aninham: defina **Grupo pai** no grupo filho, ou use **Add a sub group inside this group** no navegador. O texto de ajuda do formulário descreve a forma para a qual ele foi pensado (algo como Unidades corporativas › Região › Mercado), e cada nível mostra o status e o tempo de atividade consolidados de tudo o que está abaixo dele.

Quando um grupo tem filhos, o painel de recursos mostra uma fileira de etiquetas **Subgrupos** que leva direto a cada filho, para você percorrer a hierarquia sem voltar ao navegador.

O aninhamento compensa em páginas grandes: um provedor de hospedagem com regiões dentro dos produtos, ou um varejista com mercados dentro das unidades de negócio. Em uma página com doze monitores, um único nível plano é mais amigável.

## Layout em lista ou em grade

A seção **Layout** do formulário do grupo define o **Modo de visualização** (`viewMode`) do grupo, que muda como o grupo aparece na página de status.

| Se você quer… | Escolha |
| --------------- | ---- |
| Mostrar uma lista vertical simples de serviços, um por linha | **Lista** (o padrão) |
| Mostrar o mesmo serviço em várias regiões ou locatários como uma matriz | **Grade** |

Escolha **Grade** e aparecem mais quatro campos:

| Campo | O que digitar |
| ----- | ------------- |
| **Rótulo do eixo de linhas** | O nome da dimensão das linhas, texto de exemplo `Service`. |
| **Valores do eixo de linhas** | As linhas, adicionadas uma de cada vez com **Add Row** (texto de exemplo `e.g. Auth`). |
| **Rótulo do eixo da coluna** | A dimensão das colunas, texto de exemplo `Region`. |
| **Valores do eixo da coluna** | As colunas, adicionadas com **Add Column** (texto de exemplo `e.g. US-East`). |

Cada monitor de um grupo em grade ocupa uma célula, então **Adicionar monitor** e a caixa de diálogo de adição em lote pedem a linha e a coluna junto com o monitor, usando os seus próprios rótulos de eixo.

> [!IMPORTANT]
> Configure os eixos antes de adicionar monitores. Um grupo em grade sem linhas nem colunas mostra um aviso de que ainda não há onde colocar um monitor, com um botão **Configurar a grade** que abre o formulário do grupo na seção **Layout**, e o botão **Adicionar monitor** dele some até você fazer isso.

## Ordenar o que os visitantes veem

A ordem é você quem define, não o alfabeto:

| O quê | Como reordenar |
| ---- | ----------------- |
| Recursos dentro de um grupo | Arraste uma linha. O painel avisa: **Arraste uma linha para mudar a ordem que os visitantes veem**. |
| Grupos entre si | **Mover para cima** / **Mover para baixo** no menu da linha do navegador, ou **Mover grupo para cima** / **Mover grupo para baixo** em **Mais ações**. |
| Recursos sem grupo | Ficam em **Topo da página** e sempre aparecem acima de todos os grupos, então coloque ali a coisa que todo mundo verifica primeiro. |

**Dois casos em que arrastar fica desativado.** Pesquisar na caixa **Search in {group}...** desativa a reordenação (o painel diz `N of M shown · drag to reorder is off while filtering`), então limpe a pesquisa primeiro. E os grupos em grade nunca se reordenam arrastando, porque o lugar de um monitor vem da sua linha e da sua coluna.

Coloque no topo o serviço sobre o qual mais perguntam. Os visitantes que chegam à página durante uma interrupção costumam parar de ler depois da primeira tela.

## Adicionar monitores automaticamente com regras de monitores

Uma regra de monitores adiciona monitores à página por você: descreva os monitores uma vez, e cada monitor que corresponde vai para o grupo que você escolheu. Você as encontra em **Regras → Regras de monitor**, logo abaixo de Recursos no menu lateral da página.

:::steps
### Abrir Monitor Rules

Abra a página de status, escolha **Regras de monitor** na seção **Regras** do menu lateral dela (clique no título da seção se ela estiver recolhida) e clique em **Criar regra de monitores**.

### Dizer a quais monitores ela corresponde

Em **Corresponder**, adicione pelo menos uma condição sobre **Rótulos do Monitor** (corresponde um monitor que tenha qualquer um deles), **Nome do Monitor** ou **Descrição do Monitor**. Com duas condições ou mais, escolha se um monitor precisa atender a todas ou a apenas uma. Os dois padrões aceitam uma expressão regular sem diferenciar maiúsculas de minúsculas (`^api-.*`) ou um curinga `*` (`*checkout*`); `.*` corresponde a todos os monitores.

### Escolher o grupo

Em **Grupo**, escolha **Adicionar monitores a**, ou deixe vazio para adicionar os monitores no topo da página. O **Nome** da regra é preenchido a partir dele, por exemplo "Adicionar monitores a Site", até você digitar um nome próprio. **Mais campos** tem as mesmas opções de exibição de um recurso e a **Descrição** da regra; em uma regra, **Mostrar % de tempo de atividade** começa ativado.

### Salvar a regra

A regra é executada na hora contra cada monitor que já existe, e a lista mostra o grupo a que ela adiciona monitores em **Adiciona monitores a**. Uma regra nova vem ativada: a chave **Habilitado** dela fica no formulário de edição.
:::

Depois disso, uma regra é executada de novo para um monitor sempre que um é criado ou quando seus rótulos, seu nome ou sua descrição mudam. Uma regra remove só os recursos que ela adicionou: desativá-la ou excluí-la tira esses recursos da página, e um monitor que você adicionou à mão nunca é tocado. Um monitor que já está na página nunca é adicionado duas vezes.

## Adicionar grupos de monitores automaticamente com regras de grupos de monitores

Quando o seu projeto tem os grupos de monitores ativados, uma regra de grupos de monitores faz pelos grupos de monitores o que uma regra de monitores faz pelos monitores: cada grupo de monitores que corresponde é adicionado, como uma única linha, ao grupo que você escolheu. Você as encontra em **Regras → Regras de grupos de monitores**, abaixo de Regras de monitor no menu lateral da página.

:::steps
### Abrir Regras de grupos de monitores

Abra a página de status, escolha **Regras de grupos de monitores** na seção **Regras** do menu lateral dela e clique em **Criar regra de grupos de monitores**.

### Dizer a quais grupos de monitores ela corresponde

Em **Corresponder**, adicione pelo menos uma condição sobre **Rótulos do Grupo de Monitores** (corresponde um grupo de monitores que tenha qualquer um deles) ou **Nome do Grupo de Monitores**. O nome aceita uma expressão regular sem diferenciar maiúsculas de minúsculas (`^team-.*`) ou um curinga `*` (`*checkout*`); `.*` corresponde a todos os grupos de monitores.

### Escolher para onde vão os grupos de monitores

Em **Grupo**, escolha **Adicionar grupos de monitores a**, ou deixe vazio para adicionar os grupos de monitores no topo da página. O **Nome** da regra é preenchido a partir dele, por exemplo "Adicionar grupos de monitores a Site". **Mais campos** tem as mesmas opções de exibição de uma regra de monitores.

### Salvar a regra de grupos de monitores

A regra é executada na hora contra cada grupo de monitores que já existe. Cada linha que ela adiciona recebe o nome do seu grupo de monitores.
:::

Depois disso, uma regra é executada de novo para um grupo de monitores sempre que um é criado ou quando seus rótulos ou seu nome mudam. Assim como nas regras de monitores, uma regra remove só as linhas que ela adicionou, e um grupo de monitores que já está na página nunca é adicionado duas vezes. No Terraform, a regra é o recurso `oneuptime_status_page_monitor_group_rule`, e uma linha que ela adicionou a indica em `status_page_monitor_group_rule_id`.

## Importar grupos de um CSV

Montar uma hierarquia profunda à mão é cansativo. **Importar grupos de CSV**, no menu de três pontos do cabeçalho do cartão, abre a caixa de diálogo **Importar grupos de CSV**.

:::steps
### Baixar o modelo

Clique em **Baixar modelo CSV** para obter `status-page-groups-template.csv`.

### Preenchê-lo

Uma linha por grupo. Só `name` é obrigatório; as colunas estão listadas abaixo.

### Enviar e pré-visualizar

Clique em **Escolher arquivo CSV**, escolha o seu arquivo e depois **Pré-visualizar importação** para conferir o que será criado antes que qualquer coisa seja gravada.

### Importar

Execute a importação. Uma tabela **Resultados da importação** lista cada linha como **Criado**, **Falhou** ou **Ignorado**, com o motivo, para que uma linha com problema nunca desapareça em silêncio.
:::

| Coluna | O que define |
| ------ | ------------ |
| `name` | O nome do grupo. Obrigatório. |
| `parentName` | O nome do grupo dentro do qual este fica. |
| `description` | A descrição do grupo. |
| `isExpandedByDefault` | Se a seção começa aberta para os visitantes. |
| `showCurrentStatus` | Se um status aparece ao lado do cabeçalho do grupo. |
| `showUptimePercent` | Se uma porcentagem de tempo de atividade aparece ao lado do grupo. |
| `uptimePercentPrecision` | Quantas casas decimais essa porcentagem usa. |
| `viewMode` | `List` ou `Grid`. |
| `rowAxisLabel` | O nome da dimensão das linhas, para um grupo em grade. |
| `rowAxisValues` | Os valores das linhas, para um grupo em grade. |
| `columnAxisLabel` | O nome da dimensão das colunas, para um grupo em grade. |
| `columnAxisValues` | Os valores das colunas, para um grupo em grade. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` ou `Best Status`. |
| `offlineThresholdPercent` | Porcentagem offline (1 a 100), quando `statusAggregation` é `Threshold`. |

A importação cria grupos, não recursos: depois, adicione os monitores com **Adicionar monitor**, **Adicionar vários** ou uma regra de monitores.

## Solução de problemas

:::details "This monitor is already added to this status page"
Uma página lista cada monitor uma só vez, mesmo entre grupos diferentes. O monitor já tem um recurso, talvez em outro grupo ou adicionado por uma regra de monitores. Procure-o no navegador, exclua esse recurso e adicione o monitor onde você quiser.
:::

:::details "A status page resource needs a monitor or a monitor group to show"
A API, o Terraform ou um script enviou um recurso sem monitor e sem grupo de monitores, ou uma alteração que esvazia o que ele mostra. Envie `monitorId` ou `monitorGroupId`, um dos dois. Para apontar um recurso para o outro tipo, envie o novo na mesma alteração: o antigo é esvaziado. Recursos que não mostravam nenhum dos dois antes desta regra nunca foram mostrados aos visitantes, e uma atualização os exclui.
:::

:::details Um monitor que adicionei não aparece na página de status
Verifique se o monitor está arquivado: a linha de um monitor arquivado fica de fora até você desarquivá-lo. Verifique também o grupo: um grupo configurado para começar recolhido (**Expandir na Página de status por padrão** desativado) esconde suas linhas até um visitante abri-lo.
:::

:::details Não há botão Adicionar monitor em um grupo em grade
A grade ainda não tem linhas nem colunas. Clique em **Configurar a grade**, adicione os valores dos eixos na seção **Layout**, e **Adicionar monitor** volta.
:::

:::details Não consigo arrastar as linhas
Limpe a caixa **Search in {group}...**: a reordenação fica desativada enquanto o painel está filtrado. Os grupos em grade nunca se reordenam arrastando.
:::

## Próximos passos

:::cards
- [Marca e domínios da página de status](/docs/status-pages/branding-and-domains): Logotipo, favicon, cores do gráfico de histórico e o seu próprio domínio.
- [Assinantes e comunicados](/docs/status-pages/subscribers): Quem é avisado quando estes recursos mudam.
- [Uma página de status por público](/docs/status-pages/one-status-page-per-audience): O mesmo monitor em várias páginas, e um incidente que chega só a algumas delas.
- [API pública](/docs/status-pages/public-api): Leia recursos, grupos e tempo de atividade como JSON.
:::

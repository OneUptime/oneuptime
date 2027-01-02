# Escalas de plantão

Uma escala de plantão decide quem está de plantão a cada momento. As pessoas se revezam nele: cada uma fica de plantão por um tempo, e depois a próxima assume. Adicione uma escala às regras de escalonamento de uma política de plantão, e a política aciona quem estiver de plantão nela quando aquele nível for executado.

> [!NOTE]
> No OneUptime Cloud, as escalas de plantão fazem parte do plano **Growth** e superiores. Uma escala que um projeto ainda tem continua acionando as pessoas dela, pelas regras de escalonamento que a citam, depois que um teste do Growth termina ou o plano é rebaixado. Por isso, abaixo do **Growth**, a página **Escalas de plantão** mostra o aviso do plano com as escalas ainda configuradas embaixo, onde você pode excluí-las. Criar ou alterar uma escala exige o **Growth**.

:::cards
- [Quem se reveza](#quem-se-reveza): Crie uma escala com a primeira rotação.
- [Camadas](#camadas): Empilhe rotações, limite os horários de plantão e adicione uma cobertura de reserva.
- [Quando alguém está ausente](#quando-alguém-está-ausente): Pular alguém na rotação até a pessoa voltar.
- [Feriados](#feriados): Guarde os feriados da sua equipe uma única vez e deixe uma camada sem plantão neles.
- [Horário de plantão](#horário-de-plantão): Indique que uma escala deve ter alguém de plantão somente durante o horário ativo das camadas.
- [API e Terraform](#criar-escalas-com-a-api-ou-o-terraform): Crie escalas e rotações como código.
:::

## Quem se reveza

Ao criar uma escala na página **Escalas de plantão**, o formulário pede o **Nome** dela e **Quem se reveza?**. As pessoas que você escolher formam a primeira camada da escala, **Layer 1**, de plantão 24 horas por dia.

:::steps
1. Vá em **Plantão** > **Escalas de plantão** e clique em **Criar escala de plantão**.
2. Digite um **Nome**. Um nome que outra escala do projeto já tem é recusado, sem diferenciar maiúsculas de minúsculas nem espaços, para que todo seletor distinga as escalas.
3. Em **Quem se reveza?**, clique em **Adicionar usuário** e escolha as pessoas, na ordem em que se revezam.
4. Se quiser, abra **Mais campos** para mudar quanto dura cada turno, o fuso horário, a descrição ou os rótulos.
5. Clique em **Criar escala de plantão**. A nova escala abre depois na página **Camadas** dela, onde você pode mudar a rotação ou adicionar mais camadas.
:::

As pessoas se revezam uma de cada vez, e a primeira fica de plantão assim que a escala é criada:

```mermaid title="Layer 1 com três pessoas e turnos de 1 semana"
flowchart TB
    alice["Alice<br/>semana 1"] -->|"passagem"| bob["Bob<br/>semana 2"]
    bob -->|"passagem"| carol["Carol<br/>semana 3"]
    carol -->|"volta para a primeira"| alice
```

**Quem se reveza?** é opcional. Se você deixar em branco, a escala começa sem camadas: não coloca ninguém de plantão até você adicionar uma camada na página **Camadas** dela. Essa página abre com a **Layer 1** pronta para preencher, e nada é salvo até você clicar em **Salvar alterações**. A pergunta só é feita a quem pode adicionar camadas.

Todo o resto fica em **Mais campos**, recolhido até você abrir:

| Campo | O que faz |
| --- | --- |
| **Cada turno dura** | **1 dia**, **1 semana**, **2 semanas** ou **1 mês**, e **1 semana** se você não mudar. É perguntado assim que alguém se reveza. Cada pessoa fica de plantão por esse tempo, e depois a próxima assume, no horário do dia em que a escala foi criada. |
| **Fuso horário** | O fuso horário em que os horários de passagem e os horários de plantão são guardados. Começa com o seu. Alterá-lo depois mantém cada horário como está escrito: uma passagem às 09:00 continua às 09:00, e uma janela na segunda-feira continua na segunda-feira. Cada fuso horário segue as regras atuais da sua região: America/Vancouver (Colúmbia Britânica) fica em UTC-7 o ano todo a partir de 2026. |
| **Descrição** | Notas sobre a escala. |
| **Rótulos** | Rótulos para encontrar e agrupar a escala. |

Enquanto alguém se reveza e nada em **Mais campos** é alterado, o cabeçalho recolhido diz o que vai acontecer: cada pessoa fica de plantão por uma semana, e depois a próxima assume.

Alguém convidado para o projeto que ainda não entrou nele também pode se revezar, mas nada aciona essa pessoa até ela aceitar o convite, e nada é dito a ela. O turno dela é uma lacuna de cobertura, e os canais e o feed de cada política de plantão que aciona a escala dizem isso, nomeando-a pelo nome digitado no convite, nunca pelo endereço de e-mail: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` no Slack e `oncall` no Microsoft Teams também dizem isso. Assim que ela entra, os acionamentos chegam até ela, ela é avisada de quais políticas de plantão a acionam agora, e os canais recebem "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Até lá, [Prontidão e relatórios](/docs/on-call/readiness) lista essa pessoa, com o que fazer.

## Camadas

A rotação de uma escala é feita de camadas, na página **Camadas** dela. As camadas são lidas de cima para baixo: a camada mais alta com alguém de plantão é a que aciona, então coloque a rotação principal no topo e a cobertura de reserva embaixo.

```mermaid title="A camada mais alta com alguém de plantão é a que aciona"
flowchart TB
    start["Um nível aciona<br/>a escala"] --> first{"Alguém de plantão<br/>na camada do topo?"}
    first -->|"Sim"| pageTop["Acionar<br/>essa pessoa"]
    first -->|"Não"| next{"Alguém de plantão<br/>na próxima camada?"}
    next -->|"Sim"| pageNext["Acionar<br/>essa pessoa"]
    next -->|"Não"| gap["Ninguém é acionado<br/>uma lacuna<br/>de cobertura"]
```

**Adicionar camada** adiciona uma camada que começa como a primeira: de plantão a partir de agora, cada pessoa por uma semana, 24 horas por dia. Expanda uma camada para adicionar pessoas a ela e para mudar quando começa, com que frequência passa o turno, quando faz a primeira passagem e os horários de plantão:

| Campo | O que define |
| --- | --- |
| **Nome da camada** | O que a camada cobre, por exemplo "Principal em dias úteis". |
| **Cadência** | Quanto dura cada turno: **Diária**, **Semanal** ou **Personalizado**, definido em **Alternar a cada**. |
| **Dia e horário da troca de turno** | Quando cada turno passa para a próxima pessoa: um dia e um horário para turnos contados em semanas; caso contrário, só o **Horário da troca de turno**. |
| **Horário ativo** | Os horários em que a camada fica de plantão, no fuso horário da escala: **24/7**, **Horário comercial (seg–sex, 9:00–17:00)**, **Noites úteis e fins de semana**, **Apenas dias úteis** ou **Personalizado**, para **Horários específicos do dia** ou **Horários específicos da semana**. Fora deles, as camadas inferiores assumem. |
| **Feriados** | Um calendário de feriados, nos quais a camada fica sem plantão, ou **Nenhum: de plantão também nos feriados**. Veja [Feriados](#feriados). |
| **Vigente a partir de** | Em **Mais campos**: quando a primeira pessoa da camada entra de plantão. |

Uma janela de **Horários específicos da semana** vai do dia e horário em **De:** até o dia e horário em **Até:**, e os dias que ela mostra são os dias em que fica de plantão. Uma janela cujos horários caem em dias diferentes daqueles com que foi salva, como uma escrita pela API com os horários datados em outros dias, ou uma salva antes de o fuso horário da sua escala mudar, é marcada com **Horário ativo a verificar** na sua camada e diz abaixo com quais dias foi salva. Ela continua de plantão nos dias mostrados, e **Salvar alterações** a mantém ali: escolha os dias que você quer antes de salvar.

Com horário ativo, cada janela é um turno próprio. Das 17:00 às 07:00 é um turno, que termina às 07:00 da manhã seguinte: na **Linha do tempo de plantões**, nos e-mails, no aplicativo móvel e no Slack e no Microsoft Teams da mesma forma, no fuso horário da escala e também nas noites em que o relógio muda. A vez de uma pessoa são todas as suas janelas até a próxima passagem de turno, e ela é avisada uma vez em cada sentido: "You are now on-call" quando a primeira janela da sua vez começa, com quando essa janela termina e quando a sua vez termina, e "You are no longer on-call" quando a última janela termina, não a cada janela. Para ser lembrado antes de cada janela, escolha um horário em **Lembrar-me antes dos turnos**, como descreve [Feeds de calendário](/docs/on-call/calendar-feeds#lembretes-e-avisos-de-reatribuição). Quando outra pessoa fica de plantão entre duas das suas janelas, por uma substituição ou uma camada inferior, ou uma mudança nas camadas dá a próxima janela a outra pessoa, isso é uma passagem de turno e é avisado como tal. O tempo de plantão continua sendo registrado janela a janela, e os canais e o feed da política de plantão continuam dizendo a cada vez quem está de plantão.

Para mudar qual camada vem primeiro, use as setas no cartão de uma camada: **Mover camada para cima (maior prioridade)** ou **Mover camada para baixo (menor prioridade)**.

As mudanças em quem se reveza esperam até você salvá-las, para você poder fazer várias e conferi-las antes que o turno de alguém mude. Arraste pessoas para uma nova ordem, adicione ou remova pessoas, suba ou desça uma camada ou exclua uma, e a página mostra cada mudança antes de ela ser salva:

- Quem você adicionou fica marcado como **Novo**, e quem você arrastou para outro lugar, como **Movido**. As pessoas que você removeu aparecem em **Removidos ao salvar**, cada uma com **Desfazer**.
- Uma camada que você exclui avisa que será excluída quando você salvar, com **Desfazer**.
- Cada camada e a escala final mostram a rotação como ela vai ficar. A escala final fica marcada com **Inclui alterações não salvas**.
- Uma barra no rodapé da página lista as mudanças, com **Salvar alterações** e **Descartar**.

**Salvar alterações** salva todas as mudanças de uma vez. Quem está de plantão é então calculado uma única vez, para as camadas como foram salvas: quem entra ou sai do plantão, ou é o próximo, é avisado uma vez, e não uma vez por mudança. **Descartar** devolve as camadas ao estado em que foram salvas pela última vez. Sair da página antes de salvar pergunta primeiro: **Salvar alterações** salva e depois sai, **Continuar Editando** fica na página, e **Descartar alterações** sai sem salvar.

Se outra pessoa alterou as camadas depois que você abriu a página, suas mudanças não são salvas por cima das dela. A barra avisa, e **Recarregar camadas** mostra as camadas como estão agora, para você refazer suas mudanças. Uma camada adicionada com **Adicionar camada** e uma mudança nas configurações de uma camada também esperam por **Salvar alterações**.

Cada pessoa tem sua própria cor, para você acompanhá-la num relance: em cada camada, na escala final e nas substituições dela, e na **Linha do tempo de plantões**. Numa escala de até oito pessoas, não há duas com a mesma cor, e adicionar alguém nunca muda a cor das demais.

## Quando alguém está ausente

Quando alguém sai de férias, pule a pessoa até ela voltar. Na página **Camadas** da escala, expanda uma camada e clique em **Pular até…** ao lado do nome dela. Isso abre o formulário de ausência com a pessoa em **Quem está ausente?**, **Próxima pessoa da rotação** em **Quem cobre?** e **Começa** a partir de agora: defina **Termina** para quando ela volta e salve. **Aplica-se a** diz onde a pessoa é pulada: começa em **Esta escala**. Escolha **Todas as políticas** para alguém que está totalmente ausente, ou uma só política que usa a escala. Se a pessoa já tem uma ausência nesses horários, o formulário avisa ao lado dos horários enquanto você os escolhe, com **Editar essa substituição** para alterar aquela em vez disso.

Enquanto ela está ausente:

- Cada um dos turnos dela vai para a próxima pessoa da camada que não está ausente: nesta escala ou, com **Todas as políticas**, em toda escala de que ela faz parte. Os turnos dos outros não se movem, e os dela voltam a ser dela assim que ela volta.
- Se todos em uma camada estão ausentes, a camada não tem ninguém de plantão e as camadas abaixo assumem. A camada mostra **Todos nesta camada estão ausentes agora**.
- Com **Todas as políticas**, as regras de escalonamento que a acionam diretamente, ou por meio de uma equipe, também a pulam. A execução da política informa que ela está ausente e até quando.
- A linha dela na camada informa até quando ela está ausente, e a escala final e a **Linha do tempo de plantões** mostram quem tem cada um dos turnos dela. No calendário da escala final, cada um desses turnos é marcado com **⇄** e mostra as duas pessoas: quem está de plantão e de quem é o turno.

Se, em vez disso, você escolher alguém em **Quem cobre?**, é essa pessoa, e não a rotação, que fica com os turnos da pessoa ausente nesta escala. Com **Todas as políticas**, ela recebe todos os acionamentos da pessoa ausente, de toda escala e de toda política.

Uma ausência adicionada assim aparece na página **Substituições** da escala, com todas as outras substituições que mudam quem está de plantão aqui, e com o que mais cada uma muda, e entre as substituições de usuário da escala na página **Camadas** dela. Nas duas, **Encerrar agora** traz a pessoa de volta antes. Se a função da sua equipe é limitada ao que a equipe possui ou a alguns rótulos, **Aplica-se a** oferece só aquilo em que você pode adicionar substituições; se forem várias políticas e não a escala, você as marca em **Políticas de plantão**, com uma substituição por política. **Pular até…** só fica bloqueado e diz por quê onde você não pode em nenhum deles. Veja [Substituições de usuário](/docs/on-call/user-overrides).

Com a API, uma substituição de usuário (`/api/on-call-duty-policy-user-override`) criada sem `routeAlertsToUserId` pula a pessoa em `overrideUserId` de `startsAt` até `endsAt`, na escala de `onCallDutyPolicyScheduleId`, ou em todo lugar se nenhum for indicado.

A **Visão geral** de uma escala tem um cartão **Usado por**: as políticas de plantão cujas regras de escalonamento acionam quem está de plantão, com as regras que fazem isso. Quando nenhuma faz, ele diz isso e leva às políticas de plantão. Excluir a escala, em sua página ou pela lista, diz primeiro quais políticas acionam por ela. As políticas que você não pode abrir são contadas, não nomeadas. Uma escala que tem o mesmo nome que outra escala, de antes de os nomes precisarem ser diferentes, é marcada com **Mesmo nome que outra escala** na lista **Escalas de plantão**, que diz quantas são: compare as camadas deles e depois renomeie um com **Renomear** na linha dele.

## Feriados

Os feriados são guardados uma única vez, em um calendário de feriados, em vez de uma substituição para cada pessoa em cada feriado:

:::steps
1. Vá em **Plantão** > **Calendários de feriados** e clique em **Criar: Calendário de feriados**. Dê a ele um **Nome**, como "Dinamarca".
2. Na página do calendário, clique em **Adicionar: Feriado** para cada feriado, com o **Nome** e o **Primeiro dia**, e um **Último dia** para um feriado de mais de um dia.
3. Na página **Camadas** de uma escala, expanda uma camada, escolha o calendário em **Feriados** e clique em **Salvar alterações**.
:::

Em vez de digitar os feriados, um calendário pode seguir um calendário público de feriados: em **Link do calendário**, na página dele, clique em **Adicionar link** e cole o link iCal (.ics) desse calendário. O OneUptime o lê na hora e depois todos os dias, e mantém os eventos de dia inteiro dele como feriados, então os do próximo ano já estão lá sem ninguém precisar digitá-los. O link é armazenado criptografado e nunca mais é mostrado: o cartão mostra o site de onde ele é lido, quando foi lido pela última vez e o que deu errado se uma leitura falhou.

Um calendário é compartilhado por todo o projeto: as escalas de qualquer equipe podem segui-lo. Por isso, criar, editar ou excluir um calendário, ou um feriado dele, exige uma permissão de escalas de plantão [com escopo em todos os recursos do projeto](/docs/permissions/index#escopo-até-onde-vai-uma-permissão-concedida). Se a sua função é limitada ao que você possui ou a alguns rótulos, os botões ficam bloqueados e dizem por quê; você ainda vê todos os calendários e pode escolher um para uma camada das suas próprias escalas.

Em cada feriado, do início do dia até o fim dele no relógio da escala, ninguém da camada fica de plantão:

- As camadas abaixo dela assumem, como fazem fora do horário ativo dela. Sem nenhuma camada abaixo, ninguém é acionado.
- Os turnos seguem como de costume: um feriado não move o turno de ninguém.
- Quem entra na camada depois já fica sem plantão nos feriados, sem nada a adicionar para essa pessoa.
- O cartão da camada nomeia o calendário, e a camada, a escala final, a **Linha do tempo de plantões** e os feeds de calendário deixam os feriados de fora.

Por exemplo, uma camada de plantão de segunda a sexta, das 08:00 às 16:00, em Europe/Copenhagen, sem plantão nos feriados de um calendário com 25 de dezembro, não tem ninguém de plantão na sexta-feira, 25 de dezembro de 2026, e volta a ficar de plantão a partir das 08:00 de segunda-feira, 28 de dezembro. Uma regra de plantão que aciona somente em horário comercial pode deixar de fora os mesmos feriados: veja [Regras e configurações de alertas](/docs/alerts/settings) e [Configurações e automação de incidentes](/docs/incidents/settings). O [horário de serviço](/docs/slo/introduction#horário-de-serviço) de um SLO ou de uma página de status também pode.

## Horário de plantão

Uma escala cobre 24 horas por dia, a menos que se diga o contrário: qualquer momento sem ninguém de plantão nele é uma lacuna de cobertura. Para uma equipe de plantão só em horário comercial, cujas camadas ficam ativas de segunda a sexta, das 08:00 às 16:00, isso faz de toda noite e todo fim de semana uma lacuna.

Para ter alguém de plantão somente durante o horário ativo das camadas, abra a **Visão geral** da escala e ative **Somente durante o horário ativo das camadas** no cartão **Horário de plantão**. A opção é salva assim que você a muda, e fica desativada em todas as escalas até você ativá-la. O horário de plantão da escala passa a ser as horas em que pelo menos uma das camadas está ativa: o **Horário ativo** de cada camada, a partir do início dela, sem os **Feriados** dela. Fora dele é fora do horário, quando ninguém deve estar de plantão:

- A escala final mostra **Fora do horário** e até quando, em vez de uma lacuna, e conta só o horário de plantão quando diz quanto está coberto.
- A **Linha do tempo de plantões** não desenha lacunas fora do horário de plantão, e mostra **Fora do horário** abaixo do nome da escala.
- A lista **Escalas de plantão** e as políticas de plantão que acionam pela escala também mostram **Fora do horário**, e a saúde da configuração não o conta como uma escala sem ninguém de plantão.
- Uma lacuna dentro do horário de plantão continua sendo uma lacuna, avisada como antes.

Nenhum acionamento se perde por estar fora do horário. Quando um acionamento passa por todas as regras de escalonamento sem alcançar ninguém enquanto uma escala acionada pelas regras dele está fora do horário, a execução aguarda como **Aguardando**, diz quando o acionamento começa e aciona de novo a partir da primeira regra de escalonamento quando o horário de plantão da escala começa. Se o incidente ou o alerta for confirmado ou resolvido antes, a execução termina sem acionar. Um acionamento de teste não aguarda: mostra o que um acionamento faria agora.

Um horário de plantão que não recomeça em até 62 dias não é fora do horário: se ninguém estiver de plantão nesse momento, é uma lacuna. Enquanto uma escala cobre 24 horas por dia, a escala final e a página **Camadas** dela dizem quando as lacunas ficam fora do horário ativo das camadas, com um link para a opção.

## Criar escalas com a API ou o Terraform

As escalas de plantão são o recurso `/api/on-call-duty-policy-schedule`; as camadas deles e as pessoas nelas são os recursos `/api/on-call-duty-schedule-layer` e `/api/on-call-duty-schedule-layer-user`.

- Criar uma escala com `firstLayerUsers` (uma lista de IDs de usuário, na ordem em que se revezam) nos `miscDataProps` dá a ela a primeira camada, como faz o painel: **Layer 1**, de plantão a partir de agora, 24 horas por dia. `firstLayerRotation` diz quanto dura cada turno, como uma rotação do tipo `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; sem ela, uma semana. Todo usuário precisa ser membro do projeto e quem chama precisa poder criar camadas, senão a escala não é criada.
- Uma escala criada sem eles não tem camadas, como antes; o recurso de escala do Terraform não os envia.
- Uma camada criada sem `rotation` passa o turno toda semana, e uma sem `restrictionTimes` fica de plantão 24 horas por dia, como começa uma camada nova no painel.
- Os calendários de feriados são o recurso `/api/holiday-calendar`, e os feriados deles, o recurso `/api/holiday`: os `startsOn` e `endsOn` de um feriado são datas como `2026-12-25`, e o `calendarUrl` de um calendário, o link iCal dele, pode ser escrito, mas nunca é devolvido na leitura. O `holidayCalendarId` de uma camada é o calendário em cujos feriados ela fica sem plantão; `null` a coloca de plantão nos feriados de novo.
- O `coversOnlyActiveHours` de uma escala, `false` se não for definido, é `true` quando alguém deve estar de plantão somente durante o horário ativo das camadas dela. `rosterOffHoursUntil` é somente leitura: enquanto a escala está fora do horário, diz quando o horário de plantão dela começa.
- Os `restrictionTimes` de uma camada, o seu horário ativo, indicam o tipo em `restrictionType`: `None` (de plantão 24 horas por dia), `Daily` ou `Weekly`. `restictionType`, a grafia antiga sem o segundo "r", também é lido, e toda resposta traz o tipo nas duas, de modo que um cliente ou uma configuração do Terraform escritos com qualquer uma continuam funcionando; a camada é salva com `restrictionType`. `restictionType` nas respostas está obsoleto: as respostas o trazem até a primeira versão principal lançada em 1º de junho de 2027 ou depois, e as escritas sempre o lerão. Escreva `restrictionType`.
- Uma janela `Weekly`, `{"startDay", "startTime", "endDay", "endTime"}`, fica de plantão nos dias que nomeia: seus `startTime` e `endTime` devem cair em seus `startDay` e `endDay` no fuso horário da escala. Uma janela cujo horário cai em outro dia é recusada com um `400` que nomeia a janela, o dia em que o horário cai e um horário no dia nomeado para enviar no lugar. Um dia omitido é o dia em que o horário cai. Uma janela enviada de volta exatamente como a camada a guarda não é julgada de novo, então um cliente que lê uma camada e a escreve de volta não é recusado por isso. Em uma escala sem fuso horário, cujos horários são lidos em UTC, um horário só é recusado quando não cai no seu dia em nenhum fuso horário.
- Ao atualizar o OneUptime, cada janela guardada cujos horários caem em dias diferentes dos que nomeia, e em nenhum fuso horário nesses dias, é movida para os dias que nomeia, no mesmo horário do dia, e quem está de plantão é calculado de novo. Uma janela cujos horários caem nos seus dias em outro fuso horário, como pode acontecer com uma definida em outro fuso ou salva antes de o fuso horário da sua escala mudar, é deixada como está, acionando como antes, e marcada com **Horário ativo a verificar**.
- Alterar o `timezone` de uma escala de um fuso para outro leva os `startsAt`, `handOffTime` e `restrictionTimes` das suas camadas para o relógio do novo fuso: cada um marca ali a mesma data, o mesmo dia e o mesmo horário do dia de antes. Dar a uma escala seu primeiro fuso horário, ou retirá-lo, mantém os instantes como estão.
- Uma escrita que deixaria uma camada de plantão em momento nenhum é recusada com um `400` que nomeia a chave: um tipo ausente, desconhecido ou diferente nas duas grafias (uma atualização fica com o que difere do tipo atual da camada); uma janela `Daily` cujos `startTime` e `endTime` não são datas e horas (`"09:00"` sozinho é recusado); uma restrição `Weekly` sem `weeklyRestrictionTimes`; ou uma janela que abre e fecha no mesmo horário. Uma `rotation` cujo `intervalType` não é `Hour`, `Day`, `Week`, `Month` ou `Year` é recusada da mesma forma.
- Uma camada salva antes de essas escritas serem recusadas, sem um tipo que fosse lido, nunca estava de plantão. Ao atualizar o OneUptime, cada uma dessas camadas é lida pelas horas que contém, salva assim, e quem está de plantão na sua escala é calculado de novo, para que as suas pessoas sejam acionadas a partir de então e avisadas disso.
- Uma mudança nas camadas de uma escala e nas pessoas nelas, feita com a API ou o Terraform, é avisada como uma única mudança: quem está de plantão é calculado quando as camadas ficam meio minuto sem mudanças, e quem entra ou sai do plantão, ou é o próximo, é avisado uma vez, e não uma vez por camada ou pessoa gravada. Os acionamentos vão para quem as camadas colocam de plantão assim que cada mudança é salva.
- Para mudar de uma vez quem faz turnos nas camadas de uma escala, como faz **Salvar alterações** na página **Camadas**, leia as camadas com `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` e envie-as de volta, alteradas, para `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. Elas listam cada camada que a escala mantém, a de maior prioridade primeiro, cada uma com suas pessoas na ordem dos turnos: quem já está numa camada pelo seu `layerUserId`, quem é adicionado só pelo `userId`. `deletedLayerIds` lista as camadas a excluir.
- Um salvamento é gravado por inteiro ou não é gravado, e quem está de plantão é calculado uma única vez, na hora. Um feito depois que outra pessoa mudou as camadas é recusado com 409, porque o `basedOnVersion` dele já não é o das camadas: leia as camadas de novo e faça a mudança sobre o que existe agora. O recurso `oneuptime_on_call_schedule_layers` do Terraform salva assim as camadas de uma escala.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Próximos passos

:::cards
- [Regras de escalonamento](/docs/on-call/escalation-rules): Faça um nível de uma política de plantão acionar esta escala.
- [Linha do tempo de plantões](/docs/on-call/schedule-timeline): Veja todas as escalas lado a lado, com as lacunas de cobertura.
- [Feeds de calendário](/docs/on-call/calendar-feeds): Leve os turnos para o Google Agenda, o Outlook ou o Calendário da Apple.
- [Como me contatar](/docs/notifications/on-call-rules): Decida como um acionamento chega até você enquanto está de plantão.
:::

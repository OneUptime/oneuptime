# Estados e severidades de incidentes

Todo incidente carrega duas classificações: um **estado**, que diz em que ponto está a sua resposta, e uma **severidade**, que diz quanto ele dói. Esta página explica o que cada estado faz, como adicionar os seus e como as severidades são ordenadas — para quem configura incidentes, ou quer saber por que um acionou ou não, foi resolvido ou não, ou apareceu ou não em uma página de status.

:::cards
- [Adicionar seus próprios estados](#adicionar-seus-próprios-estados): Modele sua resposta, e veja como conta cada estado.
- [O que a confirmação faz](#o-que-a-confirmação-faz): O acionamento para e o SLA é marcado como respondido.
- [O que a resolução faz](#o-que-a-resolução-faz): Os monitores são devolvidos e o SLA é encerrado.
- [Avisar os assinantes](#avisar-os-assinantes-da-página-de-status-sobre-uma-mudança-de-estado): As barreiras por que uma mudança de estado passa antes de uma página de status ficar sabendo.
:::

## Como funciona

No painel, estados e severidades parecem iguais — os dois aparecem como etiquetas coloridas na lista de incidentes e como um ponto colorido antes do nome onde quer que você escolha um, e os dois são listas do projeto que você pode renomear e recolorir. Mas eles fazem trabalhos muito diferentes.

Os estados determinam o comportamento. Três indicadores booleanos nas linhas de estado, junto com a ordem dos estados, decidem quais incidentes contam como ativos, quais botões aparecem no cabeçalho do incidente, quando o relógio do SLA para e quando o incidente sai da sua página de status. As severidades não determinam nada por si mesmas — são rótulos que descrevem o impacto, e nos quais outras regras podem se basear.

```mermaid title="Os incidentes só descem pela lista; a posição de um estado decide como ele conta"
flowchart TB
    subgraph open["Conta como não confirmado"]
        identified["Identified"]
    end
    subgraph working["Conta como confirmado"]
        acknowledged["Confirmado"]
        mitigated["Mitigated (personalizado)"]
    end
    subgraph done["Conta como resolvido"]
        resolved["Resolvido"]
        closed["Closed (personalizado)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "pular etapas" .-> resolved
```

O modelo `IncidentState` tem `name`, `description`, `color` e `order`, mais três booleanos: `isCreatedState`, `isAcknowledgedState` e `isResolvedState`. Tudo o que o produto faz com os estados se baseia nesses booleanos e em `order` — nunca no nome do estado. É por isso que você pode renomear **Resolvido** para «Closed» sem quebrar nada: o indicador acompanha a linha.

O modelo `IncidentSeverity` tem `name`, `description`, `color` e `order`, e nada mais. Não há indicadores. Nada no OneUptime trata por si só **Incidente crítico** de forma diferente de **Incidente menor** — a severidade só importa onde você aponta algo para ela, como o critério de correspondência **Severidades dos incidentes** de uma regra de plantão.

Algumas regras rápidas:

- **Escolha a severidade para comunicar o impacto** — ela aparece na lista de incidentes, na **Visão geral** do incidente, e é um campo obrigatório quando você declara um incidente.
- **Escolha os estados para modelar seu processo** — as etapas de resposta que você realmente percorre, na ordem em que as percorre.
- **Não codifique urgência nos estados** — um estado chamado «Critical» não acionaria ninguém. Isso é feito pela severidade junto com uma regra de plantão.

> [!TIP]
> As duas listas são criadas junto com seu projeto, e as duas são editadas em **Incidentes → Configurações**. Essa seção do menu lateral de Incidentes vem recolhida por padrão, então expanda **Configurações** antes de procurá-las.

## Os estados iniciais

Três estados são criados com o projeto, nesta ordem. A criação é idempotente — um estado só é adicionado quando ainda não existe um com aquele nome.

| Estado            | `order` | Indicador             | Cor       | O que significa                                    |
| ----------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identificado**    | `1`     | `isCreatedState`      | `#fd625e` | O estado em que os novos incidentes caem.          |
| **Confirmado**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Alguém assumiu o incidente.                        |
| **Resolvido**     | `3`     | `isResolvedState`     | `#2ab57d` | O incidente acabou e deixa de contar como ativo.   |

> [!NOTE]
> O primeiro estado se chama **Identificado**, embora várias descrições dentro do produto ainda o chamem de estado «created». Quando uma documentação ou uma dica diz «estado de criação», ela se refere ao estado que tem `isCreatedState` — em um projeto novo, é **Identificado**.

## O que cada indicador de estado realmente faz

| Indicador             | Propósito                                                                                                                                                                                            |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | O estado que um incidente recebe quando ninguém escolheu um — a menos que o projeto faça os incidentes declarados manualmente começarem confirmados e um deles não acione nenhuma política de plantão: veja [Incidentes declarados manualmente](#incidentes-declarados-manualmente). Se nenhum estado do projeto tiver esse indicador, criar um incidente falha com um erro que pede que você adicione um estado de criação de incidentes nas configurações. |
| `isAcknowledgedState` | Marca o estado confirmado do projeto: aquele para o qual **Confirmar** leva um incidente e que dá nome ao bloco de estatística de confirmação. Um incidente nele, em qualquer estado posterior, ou resolvido, está confirmado — **Confirmar** não é mais oferecido para ele, o plantão para de acionar por ele e seu SLA é marcado como respondido. |
| `isResolvedState`     | Marca o estado resolvido do projeto: aquele para o qual **Resolver** leva um incidente e que o bloco de estatística de resolução mostra. Um incidente nele, ou em qualquer estado posterior, está resolvido — ele sai de **Incidentes ativos** e da seção ativa de uma página de status, e seu SLA é marcado como resolvido. |

Um projeto tem um estado com cada indicador. Os três estados marcados levam a etiqueta **Integrado** na página de configurações; passe o mouse sobre ela (ou chegue até ela com Tab) para ler o que o OneUptime faz com o estado. Eles podem ser renomeados, recoloridos e arrastados, mas:

- **Eles mantêm sua ordem.** O de criação vem antes do confirmado, e o confirmado antes do resolvido. Um arrasto que quebraria isso — **Resolvido** acima de **Confirmado**, por exemplo — é recusado, as linhas voltam ao lugar e a página diz por quê.
- **Eles não podem ser excluídos.** O **Excluir** deles continua no menu da linha, bloqueado, com o motivo. Uma exclusão em massa os pula e os lista como não excluídos. A API também se recusa a excluir o último estado de criação, confirmado ou resolvido de um projeto.
- **Eles mantêm seu indicador, e nenhum outro estado o recebe.** Uma alteração enviada pela API, pelo Terraform ou por um workflow que tiraria o indicador, ou o daria também a outro estado, é recusada, com o motivo: em vez disso, renomeie o estado que o tem. Em um projeto que já tem dois estados com o mesmo indicador, vale o primeiro na ordem. Os dois ainda podem ser renomeados, recoloridos e movidos, e o indicador pode ser tirado de um deles.

Como a interface lê os nomes dos estados de forma dinâmica, renomear um estado muda o que você vê em todo lugar — os blocos de estatísticas (**Confirmado em** e **Resolvido em** com os nomes iniciais), a confirmação **Marcar incidente como …** de um estado personalizado e a etiqueta na lista de incidentes seguem o nome que você deu à linha.

## Incidentes declarados manualmente

Todo incidente novo começa no seu estado de criação e espera ali até ser confirmado. Quando você mesmo declara um, em geral é você quem está respondendo a ele: você se torna o Comandante do incidente ao declará-lo, e confirmá-lo é só mais um clique. Em vez disso, um projeto pode fazer esses incidentes começarem confirmados.

:::steps
1. Abra **Incidentes → Configurações → Estados e gravidades → Estado do incidente** (`/dashboard/{projectId}/incidents/settings/state`).
2. Abaixo da lista de estados, ative **Iniciar incidentes declarados manualmente como reconhecidos**. Ele é salvo assim que você o altera.
:::

Ele fica desativado em todos os projetos até você ativá-lo, então atualizar o OneUptime nunca muda quem é acionado. Só Proprietários do projeto e Administradores do projeto podem alterá-lo; para todos os outros, o interruptor fica bloqueado e diz qual permissão é necessária.

Enquanto ele está ativado, um incidente declarado manualmente — com **Declarar incidente**, de onde quer que você o abra, ou com o formulário de incidente no Slack ou no Microsoft Teams — começa no seu estado confirmado quando as duas condições a seguir são atendidas:

- **Nenhum estado é escolhido para ele**, nem por você nem pelo modelo a partir do qual ele é declarado. Um estado escolhido prevalece, como sempre.
- **Ele não aciona nenhuma política de plantão**, nem uma escolhida por você nem uma do modelo dele. Se você escolher uma política, o incidente começa no seu estado de criação, como antes, para que a política acione as pessoas dela.

Como começa confirmado, ele não aciona ninguém: como em qualquer incidente [declarado já confirmado](/docs/incidents/declaring-incidents#declarado-já-confirmado-ou-resolvido), nenhuma política de plantão é executada, nem mesmo uma que uma regra de plantão adicione. Seu SLA já começa como respondido, e seu tempo até a confirmação é zero, o que entra no cálculo do seu MTTA.

**Declarar incidente** avisa isso antes de você declarar: abaixo de **Estado Inicial**, abaixo de **Política de plantão** enquanto nenhuma estiver escolhida, e no resumo, que então sempre lista **Estado Inicial**. Ele nunca preenche **Estado Inicial** por você: um estado escolhido ali prevalece, e assim as políticas de plantão que você escolhesse na última etapa não acionariam ninguém. O Slack e o Microsoft Teams avisam isso abaixo das políticas de plantão deles e na mensagem que confirma o incidente.

Os incidentes que ninguém declara manualmente — abertos por monitores ou por regras de incidentes dos alertas, pela API, pelo Terraform, por fluxos de trabalho ou formulários, a partir de um caso de segurança ou pelo OneUptime AI — começam no seu estado de criação, como antes. Pela API, o interruptor é o campo `startIncidentsDeclaredByHandAcknowledged` do projeto.

## Adicionar seus próprios estados

Um estado que você adiciona é uma etapa da sua resposta que os três iniciais não nomeiam: «Investigating», «Mitigated», «Monitoring», «Closed».

:::steps
### Abrir a lista de estados

Vá em **Incidentes → Configurações → Estados e gravidades → Estado do incidente**. O cartão **Estados do incidente** lista seus estados na ordem deles, uma linha cada: uma alça para arrastá-lo, sua cor e seu nome, como **Conta como** um incidente nele, e sua descrição. A frase abaixo do título diz isso claramente: os incidentes só descem por esta lista.

### Criar o estado

Clique em **Criar: Estado do incidente**, no cabeçalho do cartão, e preencha o formulário (campos abaixo). O novo estado é adicionado **logo acima do estado resolvido** — onde a maioria dos estados deve ficar, e nunca abaixo dele, onde contaria silenciosamente como resolvido.

### Arrastá-lo para o lugar

Arraste uma linha pela alça para movê-la. A nova ordem é salva quando você a solta; não há número de ordem para digitar. Pelo teclado, coloque o foco na alça, pressione Espaço, mova com as setas e pressione Espaço de novo. A coluna **Conta como** se atualiza quando você solta a linha.
:::

**Editar** abre o mesmo formulário da criação. O ID do estado fica em **Mostrar ID** no menu da linha.

| Campo           | Obrigatório | O que faz                                                                                                                                                                                                                                                          |
| --------------- | ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Nome**        | Sim         | Pelo menos dois caracteres. O texto de exemplo sugere algo como «Investigating».                                                                                                                                                                                   |
| **Descrição**   | Não         | Texto livre explicando quando um incidente fica neste estado.                                                                                                                                                                                                      |
| **Cor**         | Sim         | Já escolhida quando o formulário abre: uma cor que nenhum estado da lista usa ainda, para que um estado novo nunca saia do mesmo vermelho do de cima. Escolha outra na fileira de cores com nome (Vermelho, Laranja, Verde-limão, Verde, Azul-petróleo, Azul, Índigo, Roxo, Magenta, Rosa), ou use **Cor personalizada** para uma cor exata da marca, como `#fd625e`. |
| **Somente para incidentes com estes rótulos** | Não | Em **Mais campos**, para um estado que você adicionou. Com rótulos, o estado só é oferecido nos incidentes que têm um deles; vazio, em todos os incidentes. Veja [Limitar um estado a alguns incidentes](#limitar-um-estado-a-alguns-incidentes). |

A cor tinge a etiqueta do estado e o ponto antes do nome dele em todo seletor de estado: os formulários de declaração e de modelo, a ação em massa **Alterar estado**, o menu de estados do cabeçalho e as condições de regras e filtros. Cada um desses seletores lista os estados na ordem em que esta página os coloca.

Você não pode definir os três indicadores por este formulário — eles pertencem às linhas iniciais. Um estado que você adiciona é, portanto, um estado sem indicador, o que tem três consequências que vale planejar:

- **A posição dele decide como ele conta.** A coluna **Conta como** mostra isso, e muda enquanto você arrasta: acima do estado confirmado, um incidente nele está **Não confirmado**; do estado confirmado para baixo, ele conta como **Confirmado**, então as políticas de plantão param de escalá-lo; do estado resolvido para baixo, ele conta como **Resolvido**, então as páginas de status param de mostrá-lo como ativo.
- **Acima do estado resolvido, ele mantém o incidente ativo.** **Incidentes ativos** contém os incidentes cujo estado atual fica acima do estado resolvido, então um estado que você adiciona ali mantém o incidente na lista ativa e na contagem da barra lateral. Um estado arrastado para baixo do estado resolvido conta como resolvido em todo lugar — nas listas ativas, nas páginas de status, nos lembretes e no SLA — e mover um incidente para ele a partir de **Resolvido** não é uma segunda resolução.
- **Você move um incidente para ele pelo cabeçalho.** Depois que o incidente é confirmado, o botão principal do cabeçalho é o próximo estado da sua ordem: um estado seu acima do resolvido aparece como **Marcar como `<state name>`**, com **Resolver** ao lado. A seta do botão principal lista todos os outros estados depois do atual, em **Alterar estado para**. A confirmação se chama **Marcar incidente como `<state name>`**, com um botão de envio **Marcar como `<state name>`**.

> [!TIP]
> Um formato comum é uma etapa de mitigação entre o estado confirmado e o resolvido — crie «Mitigated» e ele cai logo acima de **Resolvido**, depois de **Confirmado**, contando como confirmado. Para uma etapa de triagem antes que alguém tenha confirmado o incidente, arraste-o para cima de **Confirmado**.

> [!NOTE]
> No OneUptime Cloud, adicionar ou alterar estados e severidades de incidentes requer o plano **Growth** ou superior. Qualquer plano pode lê-los, usá-los e excluir os que você adicionou.

## Limitar um estado a alguns incidentes

Algumas etapas pertencem a um só tipo de incidente: «Autoridade notificada» significa algo em um vazamento de dados e nada em uma página lenta. Dê um rótulo a um estado assim, e ele só será oferecido nos incidentes que têm esse rótulo.

:::steps
### Rotular os incidentes

Quem declara o incidente pode escolher o rótulo, ou uma regra o adiciona: em **Incidentes → Regras → Regras de Rótulos**, uma regra pode corresponder a um incidente pelo título, pela severidade, pelos monitores, pelos rótulos deles ou pelo **Tipo de monitor** deles. Veja [Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules).

### Dar o rótulo ao estado

Vá para **Incidentes → Configurações → Estados e gravidades → Estado do incidente** e edite o estado. Em **Mais campos**, escolha o rótulo em **Somente para incidentes com estes rótulos**; se houver vários rótulos, basta um deles no incidente. A lista agora mostra a coluna **Oferecido em** com os rótulos de cada estado, ou **Todos os incidentes** para um estado sem nenhum.
:::

A um incidente sem o rótulo o estado deixa de ser oferecido: nem nos botões e na barra de progresso da sua página, nem em **Alterar estado** na lista, nem na sua linha do tempo, nem no Slack, no Microsoft Teams, no Mattermost ou no aplicativo móvel. Uma mudança em massa deixa esse incidente como está e diz por quê. Quando você declara um incidente, **Estado Inicial** oferece o estado assim que você escolhe o rótulo.

- **Os estados integrados valem para todos os incidentes.** Confirmar e resolver, à mão ou automaticamente, funciona a partir de qualquer estado.
- **Um incidente fica no estado em que está**, mesmo depois de perder o rótulo, e segue a partir dali.
- **Os filtros continuam listando todos os estados**, para que você encontre os incidentes de qualquer um deles.
- **Um episódio segue os próprios rótulos**, que uma regra da aba **Regras de episódios** pode adicionar. Os incidentes dele mudam junto, quaisquer que sejam os seus rótulos.
- **Se você excluir o rótulo**, ele também sai do estado. Um estado que ficou sem rótulos volta a ser oferecido em todos os incidentes.
- **Os rótulos decidem o que é oferecido, não o que é permitido.** A API, o Terraform e os workflows podem levar um incidente a qualquer estado posterior. Na API, os rótulos são o campo `onlyForLabels` do estado.

## A ordem é uma restrição real, não uma preferência de exibição

A ordem é aplicada quando uma mudança de estado é gravada, não só quando a lista é desenhada. Uma mesma regra vale para toda mudança de estado de um incidente, de um alerta, de um episódio de incidentes ou de alertas e de um evento de manutenção, quem quer que a faça — o painel, o Slack, o Microsoft Teams, a API, o Terraform, um workflow ou o próprio OneUptime — e seja ela enviada como uma linha da linha do tempo de estados do registro ou como uma atualização do estado atual dele:

- **Transições para trás são rejeitadas.** Mover um incidente para um estado que fica antes, na ordem, do seu estado atual falha com um erro que nomeia os dois estados: «Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.» Um episódio está sujeito à mesma regra que os incidentes que agrupa, com a sua própria mensagem de erro («Episode cannot transition to …»), então um episódio resolvido não volta para um estado anterior — nem, por meio dele, os seus incidentes. Uma atualização que faria um registro voltar é recusada antes que qualquer coisa seja salva.
- **Selecionar de novo o estado atual é rejeitado.** Colocar um incidente no estado em que ele já está falha com «Incident state cannot be same as previous state.»
- **Uma linha retroativa precisa se encaixar entre as vizinhas.** Inserir uma linha da linha do tempo também é recusado quando a linha seguinte tem o mesmo estado, ou um que vem antes na ordem. Um estado que já havia terminado quando você o adiciona faz parte apenas do histórico: os proprietários e os assinantes da página de status não são avisados dele, e o feed e os canais dizem que ele foi adicionado ao histórico e de quando a quando durou.
- **Os botões do cabeçalho seguem a posição dos estados marcados na ordem.** **Confirmar** e **Resolver** são oferecidos conforme o lugar do estado atual na lista ordenada. Um estado personalizado colocado *depois* do estado resolvido nunca mostra um botão **Resolver**, porque um incidente nele já conta como resolvido. O menu de estados do cabeçalho e o formulário de mudança de estado no Slack e no Microsoft Teams oferecem apenas os estados depois do atual; para um registro no último estado da lista, o Slack e o Teams dizem «There is no later state to move this incident to.» em vez de abrir um formulário vazio.

Então, quando adicionar um estado, coloque-o onde um incidente realmente passaria por ele. Ordená-lo errado não só parece estranho — torna transições impossíveis. Mover um estado para mais adiante muda como contam os incidentes que já estão nele, no momento em que você o solta.

Um episódio só move seus incidentes para onde eles podem ir. Quando um episódio muda de estado, cada um dos seus incidentes só é movido junto se a ordem do próprio incidente permitir a mudança: um incidente que já está nesse estado, ou além dele — resolvido por conta própria, ou em um estado personalizado depois do estado resolvido — fica onde está. A mudança de cada incidente fica na linha do tempo e no feed do próprio incidente. No Slack e no Microsoft Teams, a mudança de estado do próprio episódio diz quantos dos seus incidentes se moveram com ele: uma mensagem, não uma por incidente. Um incidente com um canal próprio também fica sabendo da sua mudança ali, como quando se move sozinho. Um canal em que suas regras de incidentes publicam e que não fica sabendo do episódio fica sabendo uma vez dos incidentes que ele moveu, em uma única mensagem que os nomeia.

Uma única mudança volta a subir na lista: a reabertura por uma regra de agrupamento. Uma regra configurada para reabrir episódios resolvidos recentemente reabre um episódio resolvido quando um incidente correspondente chega dentro da sua janela, levando o episódio de volta ao seu estado de criação. É uma mudança feita pelo próprio OneUptime — nada do que você envia pode pedi-la — e ela não reabre os incidentes do episódio.

Para corrigir um estado definido por engano, exclua a linha dele na página da linha do tempo de estados do registro (veja [A linha do tempo de estados](#a-linha-do-tempo-de-estados)). O registro volta ao estado da sua última linha restante; um episódio cuja linha de resolução você excluir fica aberto de novo, e o horário de resolução dele é apagado. Se então o registro não estiver mais confirmado, os acionamentos continuam de onde pararam: cada política de plantão aciona seu próximo nível, e as pessoas cujas regras ainda têm algo a enviar o recebem.

Pela API e pelo Terraform, a ordem é a coluna `order`: números menores vêm primeiro. Um estado criado sem ela vai para logo acima do estado resolvido. Um número que você escreve é mantido como escrito e não move nenhum outro estado, então um estado gerenciado pelo Terraform lê de volta o número que recebeu; de dois estados com o mesmo número, o mais antigo é mostrado primeiro. Os estados embutidos continuam mantendo a sua ordem: uma escrita que colocaria dois deles no mesmo número, ou fora de ordem, é recusada.

## As severidades iniciais

Três severidades são criadas com o projeto, nesta ordem, da mais severa para a menos:

| Severidade            | `order` | Cor       | Descrição inicial                                                                                                                                                                         |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Incidente crítico** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Incidente grave**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Incidente menor**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

A severidade é obrigatória quando você declara um incidente, e é obrigatória em cada especificação de incidente nos critérios de um monitor, então todo incidente — manual ou automático — chega com uma. Veja [Declarar um incidente](/docs/incidents/declaring-incidents) para o fluxo de declaração e [Modelos de incidentes e alertas](/docs/monitor/incident-alert-templating) para o caminho guiado por monitores.

## Editar severidades

Vá em **Incidentes → Configurações → Estados e gravidades → Severidade do incidente**. Mesmo formato da página de estados — uma linha por severidade, da mais severa para a menos, arraste uma linha para mudar sua posição, **Criar: Severidade do incidente** adiciona uma no final (a menos severa), com **Nome**, **Descrição** e **Cor** no formulário, e a cor já escolhida como no formulário de estados.

A posição importa onde quer que o OneUptime compare severidades: um episódio assume a severidade do seu incidente mais severo, e os valores Critical e Warning de uma recomendação de monitor correspondem à sua primeira e à sua segunda severidade.

Duas diferenças em relação aos estados:

- **Nenhuma é embutida.** Qualquer severidade pode ser excluída, incluindo as três iniciais, quando nenhum incidente e nenhum episódio a tem mais: veja [Arquivar um estado ou uma severidade](#arquivar-um-estado-ou-uma-severidade).
- **Não há indicadores a herdar, nem «Conta como».** Uma severidade nova se comporta exatamente como as iniciais — é um rótulo com uma cor e uma posição.

Onde a severidade faz mais do que descrever: em **Incidentes → Regras → Regras de plantão**, o campo **Severidades dos incidentes** de uma regra é um critério de correspondência. Listar **Incidente crítico** ali é como se expressa «acionar a equipe de banco de dados para tudo o que for crítico» — a política de plantão fica na regra, não na severidade.

**Alterar a severidade de um incidente** — em **Editar** no cartão **Detalhes do incidente** do incidente, pela API ou pelo Terraform (`incidentSeverityId`), com um workflow ou com as ferramentas de IA — faz as mesmas quatro coisas, seja como for enviada: o feed do incidente recebe uma entrada **Incident updated** que nomeia a nova severidade, os prazos e o status de SLA do incidente são recalculados, sua regra de lembrete é reavaliada, e as métricas de incidentes contam uma mudança de severidade. Salvar a severidade que o incidente já tem não faz nada disso, então editar só o título de um incidente deixa seus prazos de SLA, seus lembretes e sua contagem de mudanças de severidade como estavam. A severidade de um alerta funciona do mesmo jeito para a entrada de feed e os lembretes dele.

## Arquivar um estado ou uma severidade

Arquive um estado ou uma severidade que sua equipe não deve mais usar, em vez de excluí-lo. Arquivar não altera nenhum incidente. Excluir um estado remove suas linhas do histórico de cada incidente, e uma severidade não pode ser excluída enquanto houver incidentes com ela.

- **Arquivar** fica no menu **⋯** da linha. Ele pede confirmação primeiro e lista as regras, modelos, medições, critérios de monitor e fluxos de trabalho configurados para usar o valor: eles continuam usando-o até que você os altere.
- **As regras de plantão de cada pessoa continuam.** Para uma gravidade, a caixa de diálogo também diz quantas pessoas têm regras de plantão para ela. Essas regras ficam como estão, então os incidentes que a têm continuam acionando essas pessoas. Na página **Como me contatar** de cada pessoa, a gravidade arquivada aparece por último, marcada como **Arquivado**: suas regras podem ser alteradas ou removidas, mas não é possível adicionar novas.
- **Ninguém pode escolhê-lo novamente.** O formulário de declaração, **Alterar estado**, o cabeçalho do incidente, Slack, Microsoft Teams, regras, modelos e critérios de monitor o deixam de fora. A API, o Terraform e o MCP o recusam, indicando o valor e onde desarquivá-lo.
- **Os incidentes o mantêm.** Um incidente que o tem o mantém em toda edição posterior, sua linha do tempo de estados ainda o mostra e você ainda pode filtrar por ele.
- **Os valores arquivados são listados à parte**, na seção recolhida **Estados de incidente arquivados** ou **Severidades de incidente arquivadas** abaixo da tabela, com quem arquivou cada um e quando. **Desarquivar** devolve um como era.
- **Alguns não podem ser arquivados.** Os estados criado, reconhecido e resolvido, e a última severidade não arquivada do projeto. O **Arquivar** deles fica bloqueado, com o motivo.

**Excluir** diz primeiro o que faria. Enquanto incidentes ou episódios tiverem o valor, a exclusão é recusada e a caixa de diálogo os lista. Caso contrário, ela lista o que a exclusão mudaria e oferece **Arquivar em vez disso**. Para excluir várias de uma vez, selecione-as e escolha **Excluir** em **Ações em massa**: a caixa de diálogo diz primeiro o mesmo para todas, as que não podem ser excluídas ficam como estão e as demais são excluídas.

## Mover um incidente pelos seus estados

Um incidente muda de estado de cinco formas:

| Forma                     | Onde                                                                                        | O que pede                                                                                                                                                                                                   |
| ------------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Botões do cabeçalho**   | O cabeçalho do incidente: **Confirmar**, **Marcar como `<state name>`** e **Resolver**, e **Alterar estado para** na seta do botão principal | Uma confirmação curta — **Confirmar incidente** ou **Resolver incidente** — com **Notificar assinantes da página de status** e, recolhida em **Adicionar uma nota pública**, a **Nota pública** opcional e seu seletor **Selecionar Modelo de Nota** (quando o projeto tem modelos de notas). Uma resolução também recolhe uma causa raiz opcional em **Adicionar a causa raiz**. |
| **Linha do tempo de estado** | **Linha do tempo de estado** no menu lateral do incidente                                | Uma linha adicionada manualmente, com **Status do Incidente**, **Começa em** e **Notificar assinantes da página de status**.                                                                                |
| **Linha da lista** | O menu **⋯** na linha de um incidente na lista de incidentes: **Confirmar**, **Resolver** e **Alterar estado** | A confirmação do cabeçalho, com o nome do incidente. Um incidente que outra mudança já moveu fica como está, e a caixa de diálogo diz por quê. Ela não pede a causa raiz. |
| **Alteração em massa**    | **Confirmar**, **Resolver** ou **Alterar estado** em uma seleção na lista de incidentes                                    | Uma página com o estado, **Notificar assinantes da página de status** e o mesmo **Adicionar uma nota pública** recolhido.                                                                                   |
| **Automaticamente**       | Um critério de monitor, ou seu próprio código                                               | Um critério com **Resolver incidente automaticamente** ativado resolve seu incidente quando o critério deixa de ser atendido. A API muda o estado criando uma linha em `/api/incident-state-timeline`.       |

Se o estado atual fica antes do estado confirmado, o cabeçalho oferece **Confirmar** e **Resolver**. Depois dele, o botão principal é o próximo estado da sua ordem, com **Resolver** ao lado, ou só **Resolver** quando nenhum outro estado vem antes. Confirmar também interrompe qualquer escalonamento de plantão do incidente. Quem, pelo seu papel, não pode mudar o estado do incidente vê os botões bloqueados e nenhum menu de outros estados: ao apontar para um, aparecem as permissões que permitiriam isso.

Cada uma dessas formas grava uma linha na linha do tempo. Uma mudança de estado também faz algumas coisas que você não precisa pedir: publica uma entrada no feed do incidente, atribui um Comandante do incidente se o incidente ainda não tiver um, e atualiza o relógio do SLA. Reabrir um incidente resolvido inicia um novo registro de SLA a partir do horário da reabertura.

## O que a confirmação faz

Um incidente está confirmado a partir do momento em que passa para o seu estado confirmado, para qualquer estado posterior — um estado **Mitigated** ou **Investigating** que você colocou abaixo de **Confirmado** — ou para um estado resolvido, qualquer que seja a das cinco formas acima que o mova. A coluna **Conta como** da página de configurações de estados mostra quais são esses estados. Depois de confirmado:

- **Confirmar não é mais oferecido.** Nem no cabeçalho do incidente, nem no aplicativo móvel (o botão e o gesto de deslizar), nem no Slack ou no Microsoft Teams, nem pelo `acknowledge_incident` do servidor MCP do OneUptime. Confirmá-lo mesmo assim — a partir de um acionamento de plantão, do Slack ou do Teams — não o faz voltar na lista: a resposta diz quem foi mais rápido e quando, como «Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM.»
- **O plantão para de acionar por ele.** Um respondedor que confirma seu acionamento depois que um colega confirmou o incidente, ou o fez avançar, tem seu acionamento confirmado e o incidente fica onde está.
- **O SLA é marcado como respondido**, no primeiro movimento desse tipo; avançar depois por estados posteriores mantém esse horário.
- **O tempo até a confirmação corre até esse primeiro movimento** — o bloco de estatística da **Visão geral** do incidente, a métrica **Time to Acknowledge**, uma medição que termina quando **O incidente é confirmado**, e o MTTA nos resumos do Slack e do Microsoft Teams. Um incidente movido direto de **Identificado** para **Investigating** foi confirmado naquele momento; um resolvido logo de cara foi confirmado quando foi resolvido.
- **Um filtro Confirmado** — no widget de lista de incidentes de um painel, por exemplo — mostra os incidentes no seu estado confirmado e em qualquer estado posterior, antes da resolução.
- **A lista de incidentes diz quem o confirmou**, na coluna **Confirmado por** ou, onde a lista não tem espaço para ela, abaixo do estado do incidente: quem fez esse primeiro movimento, pelo painel, pelo aplicativo móvel, por um acionamento, pelo Slack ou pelo Microsoft Teams. Uma chave de API, um workflow ou o próprio OneUptime aparecem como tais. Um incidente resolvido antes que alguém o confirmasse mostra a pessoa que o resolveu, ou ninguém quando não foi uma pessoa, e um que está aberto de novo não mostra ninguém. O filtro **Confirmado por**, acima da lista, encontra os incidentes que uma pessoa confirmou.

Alertas e episódios seguem a mesma regra, com seus estados de alerta.

## O que a resolução faz

Um incidente é resolvido quando passa de um estado acima do seu estado resolvido para o estado resolvido, ou para qualquer estado posterior — qualquer que seja a das cinco formas acima que o mova. Cada resolução:

- **Devolve os monitores que o incidente retém.** Um incidente declarado aberto retém seus monitores: ele os colocou no status de **Alterar status do monitor para**, quando nomeia um, e, declarado manualmente com **Pausar o monitoramento** marcado, pausou o monitoramento deles, exceto nos monitores configurados para manter o monitoramento durante incidentes. Uma edição enquanto ele está aberto — adicionar monitores, ou mudar esse status — também faz com que ele os retenha. Resolver retoma o monitoramento deles e os devolve ao estado operacional, a menos que outro incidente aberto ainda esteja sobre eles, e a partir daí o incidente não retém mais nada. Um monitor que outro incidente aberto declarado manualmente ainda pausa continua pausado; um incidente reaberto desde a resolução não retém nada, então não mantém nada pausado. Então um incidente declarado já resolvido não devolve nada, nem uma segunda resolução depois de uma reabertura: um status que seus monitores receberam nesse meio-tempo — das sondas deles, de uma manutenção ou definido manualmente — permanece. Veja [Monitoramento enquanto um incidente está aberto](/docs/incidents/declaring-incidents#monitoramento-enquanto-um-incidente-está-aberto).
- **Marca o SLA como resolvido** e, quando os rascunhos de post-mortem do OneUptime AI estão ativados, redige um post-mortem.

Passar de **Resolvido** para um estado posterior — **Closed**, por exemplo — não é uma segunda resolução: nada disso é executado de novo, e nenhum SLA novo começa. Um incidente declarado antes de o OneUptime começar a registrar isso devolve seus monitores na próxima resolução, como antes.

## Escrever a causa raiz ao resolver

Quando o cabeçalho do incidente o resolve, com **Resolver** ou com **Alterar estado para** um estado resolvido, a confirmação recolhe uma **Causa raiz** opcional em **Adicionar a causa raiz**: por que aconteceu. O que você escreve ali passa a ser a causa raiz do incidente, como se você tivesse escrito na página **Causa raiz** dele, e a investigação da OneUptime AI sobre o incidente é comparada com ela (veja [Como a OneUptime AI está se saindo](/docs/ai/ai-sre#como-a-oneuptime-ai-está-se-saindo)). Se deixar vazio, o incidente é resolvido como antes e mantém a causa raiz que tem.

Escrevê-la exige permissão para editar o incidente, além da permissão para alterar o estado dele: quem não a tem não vê **Adicionar a causa raiz**, e uma mudança de estado que essa pessoa envie com uma causa raiz é recusada inteira, então o incidente mantém o estado. Pela API, envie-a com a linha que você cria em `/api/incident-state-timeline`, como `writtenRootCause` em `miscDataProps`.

## A linha do tempo de estados

A página **Linha do tempo de estado** no menu lateral do incidente é a trilha de auditoria de cada estado em que o incidente esteve. O cartão dessa página desenha toda a vida do incidente como uma linha do tempo:

- **A faixa** mostra cada estado como um trecho da sua cor, tão longo quanto o incidente ficou nele, para que o andamento do incidente se leia num relance. Enquanto o incidente está aberto, a faixa vai até **Agora**; depois de resolvido, ela termina pouco depois da sua última alteração. Aponte para um trecho para ver quando começou e quanto durou, e clique nele para encontrar a alteração na lista. Alterações próximas demais para distinguir são desenhadas como um só trecho listrado: clique nele, ou arraste sobre a faixa, para ampliar, e **Redefinir zoom** volta atrás.
- **Acima da faixa**, cada estado aparece com o tempo que o incidente passou nele.
- **Abaixo da faixa**, cada alteração aparece da mais recente para a mais antiga, agrupada por dia e no seu fuso horário: quando começou e terminou, quanto durou, quem a fez e, abaixo dela, **Assinantes da página de status:** se a notificação da página de status dessa alteração foi enviada, ignorada ou ainda está pendente, com um link **mais detalhes** e — quando o envio falhou — uma ação **Tentar novamente**. **Tentar novamente** envia a mudança de estado apenas aos assinantes que ainda não a receberam, a menos que você peça para enviá-la de novo a todos os assinantes.

Cada alteração tem duas ações:

- **Ver causa** — abre uma caixa de diálogo **Causa raiz** que mostra o Markdown registrado com aquela mudança de estado.
- **Ver registros** — abre uma caixa de diálogo explicando por que o status mudou, com um visualizador **Registro de Estado do Incidente**. Quando a mudança tem mais de 90 dias, o visualizador mostra apenas o resumo da verificação por trás dela, a menos que um servidor auto-hospedado mantenha as verificações completas por mais tempo: veja [Retenção de dados](/docs/telemetry/data-retention).

**Linha do tempo** e **Tabela**, no cabeçalho do cartão, alternam entre a linha do tempo e a tabela que a página era antes: uma linha por alteração com **Começa em**, **Termina em** e **Duração**, filtros, visualizações salvas e ações em massa. A sua escolha fica guardada no navegador, para todas as linhas do tempo de status. Alertas, episódios e eventos de manutenção desenham as suas linhas do tempo de estado da mesma forma. A **Linha do tempo de status** de um monitor e de um local de rede abre, em vez disso, no último mês, escolhido como qualquer outro intervalo de tempo, com o período anterior e o seguinte a um clique.

No painel, as linhas da linha do tempo podem ser adicionadas e excluídas, mas não editadas; um incidente sempre mantém pelo menos uma linha. Pela API, o `startsAt` de uma linha pode ser corrigido, e toda medição calculada a partir da linha do tempo o acompanha. A linha anterior passa a terminar no novo horário, que deve ficar entre os inícios das linhas anterior e seguinte. O estado de uma linha também pode ser corrigido, para um que se encaixe entre os das linhas anterior e seguinte. A última linha mantém o seu estado, porque o incidente está nele: exclua essa linha em vez disso.

> [!WARNING]
> Excluir a linha errada reescreve o histórico do incidente, então trate isso como uma ferramenta de correção, e não como um hábito de limpeza.

## A lista de Incidentes ativos

**Incidentes → Incidentes ativos** é a lista que você acompanha durante um plantão. Sua definição é exatamente uma condição: o estado atual do incidente fica acima do seu estado resolvido — o primeiro estado na ordem marcado com `isResolvedState`. Nada mais é considerado — nem a severidade, nem a idade, nem se alguém o confirmou.

O item do menu lateral leva um selo vermelho com uma contagem que usa a mesma consulta, então o selo e a lista sempre concordam. Quando não há nada para ver, a página diz isso.

A consequência prática: um estado personalizado que você adiciona acima do estado resolvido mantém os incidentes nesta lista — «Mitigated» não é «concluído» — e um que você coloca depois os tira dela, como faz o estado resolvido. Alertas e episódios seguem a mesma regra com seus próprios estados, e as contagens do menu lateral, os lembretes, as páginas de status e o aplicativo móvel leem todos essa regra.

**Todos os projetos**, no topo desta lista quando você faz parte de mais de um projeto, a abre para todos os projetos de que você faz parte de uma vez, com o projeto de cada incidente ao lado. O sino de notificações e **Incidentes ativos** na paleta de comandos também a abrem. Os incidentes de cada projeto seguem os estados desse projeto, cada incidente abre no próprio projeto e você vê o que poderia ver naquele projeto: nada de um projeto em que seu papel não pode ler incidentes, ou que exige login único até você entrar com ele, e um incidente privado só se ele for seu ou de uma das suas equipes. **Não confirmado** restringe a lista aos incidentes que ainda estão no estado de criação do projeto deles. **Aguardando você** e **Aguardando outras pessoas** os separam por quem deve cuidar deles, como o sino faz: consulte [O que o sino conta](/docs/introduction/home#o-que-o-sino-conta).

## Avisar os assinantes da página de status sobre uma mudança de estado

Uma mudança de estado pode notificar os assinantes da sua página de status, mas passa por várias barreiras. Entendê-las poupa muita investigação do tipo «por que ninguém foi notificado».

```mermaid title="Uma mudança de estado chega aos assinantes?"
flowchart TB
    change["Mudança de<br/>estado salva"] --> box{"Caixa Notificar<br/>marcada?"}
    box -->|Não| skipped["Ignorado"]
    box -->|Sim| note{"Com uma nota<br/>pública?"}
    note -->|Sim| carried["A nota é<br/>a mensagem"]
    note -->|Não| queued["Linha na fila"]
    queued --> gates{"Passa por todas<br/>as barreiras?"}
    gates -->|Não| reason["Ignorado, motivo<br/>registrado"]
    gates -->|Sim| sent["Assinantes<br/>notificados"]
```

A notificação é solicitada por linha da linha do tempo por **Notificar assinantes da página de status** (`shouldStatusPageSubscribersBeNotified`), a caixa de seleção da caixa de diálogo de mudança de estado e do formulário manual da linha do tempo. Na caixa de diálogo de mudança de estado, ela começa desmarcada quando o incidente foi declarado sem notificar os assinantes. A mesma caixa também decide se a nota pública da caixa de diálogo notifica alguém. Quando ela está desmarcada, a linha é gravada com um status de ignorado e uma explicação. Quando está marcada, a linha entra na fila e uma tarefa em segundo plano a pega — a tarefa roda a cada minuto, então a entrega é rápida, mas não instantânea.

**A linha na fila é então ignorada quando qualquer uma destas condições vale:**

- **O novo estado é o estado de criação.** Os assinantes já foram avisados quando o incidente foi declarado, então a primeira linha da linha do tempo deliberadamente não envia uma segunda mensagem.
- **O estado já havia terminado quando foi adicionado.** Uma linha retroativa seguida de uma posterior apenas corrige o histórico: o incidente está em outro estado.
- **O incidente não tem monitores anexados.** Sem recursos, não há nenhuma página de status em que colocar o incidente.
- **O incidente não está visível na página de status** (`isVisibleOnStatusPage` está desativado).
- **A página de status tem os incidentes desativados** (`showIncidentsOnStatusPage` está desativado). Isso vale por página de status — outras páginas que mostram o mesmo monitor continuam sendo notificadas.
- **A página de status está fora do escopo do incidente.** Um incidente limitado a algumas páginas de status com **Limitar a estas páginas de status** notifica só essas páginas entre as que listam seus monitores, e uma página com **Mostrar apenas incidentes limitados a esta página** ativado nunca é notificada sobre um incidente que não esteja limitado a ela. Isso também vale por página de status. Veja [Uma página de status por público](/docs/status-pages/one-status-page-per-audience).

**Mais uma coisa que muda o resultado.** Se você escrever uma **Nota pública** na caixa de diálogo de mudança de estado (em **Adicionar uma nota pública**) ou na ação em massa **Alterar estado** enquanto **Notificar assinantes da página de status** está marcada, a linha da linha do tempo é marcada como já notificada em vez de entrar na fila, e sua mensagem de status diz que a nota a levou. É a própria nota que chega aos assinantes, então eles recebem uma mensagem em vez de duas. Uma nota com nada além de espaços não é publicada, e a linha entra na fila como de costume. As mudanças de estado de manutenções programadas funcionam do mesmo jeito. O tipo de evento por trás da mensagem simples de mudança de estado é `Subscriber Incident State Changed`.

**A nota diz em que estado o incidente está agora.** Como a nota é a única mensagem, ela nomeia o novo estado em todos os canais, como a mensagem de mudança de estado teria feito: o assunto do e-mail é `[Resolved Incident] <title>` e seus detalhes mostram uma linha **Status** na cor do estado, o SMS diz `Incident <title> on <status page> is Resolved.`, as mensagens do Slack e do Microsoft Teams trazem uma linha `**Status:** Resolved`, e o payload `IncidentNoteCreated` do webhook traz `incidentState` em `data`. Uma nota publicada sozinha mantém sua mensagem de costume, assim como a notificação de atualização de uma edição.

**Publicar a nota precisa de uma permissão própria.** Mudar o estado e publicar uma nota pública são permissões separadas (**Create Incident State Timeline** e **Create Incident Status Page Note** em uma função personalizada; as funções integradas de incidente e de projeto têm as duas). Mudar o estado não exige permissão para editar o incidente: veja [Alterar um estado](/docs/permissions/index#alterar-um-estado). Quem pode mudar o estado de um incidente, mas não publicar notas públicas, não recebe a opção **Adicionar uma nota pública** na caixa de diálogo nem na ação em massa **Alterar estado**. Uma mudança de estado que essa pessoa envia com uma nota pela API é recusada por inteiro, com uma mensagem que diz que o estado não foi alterado e por quê, para que uma mudança nunca seja registrada como levada por uma nota que nunca foi publicada. Sem a nota, a mudança passa. Alertas, episódios de alertas e episódios de incidentes oferecem em vez disso uma nota privada com uma mudança de estado (**Adicionar uma nota privada**), e ela funciona do mesmo jeito: publicá-la exige a permissão própria da nota (**Create Alert Internal Note**, **Create Alert Episode Internal Note** ou **Create Incident Episode Internal Note** em uma função personalizada; as funções integradas de alerta, de incidente e de projeto as têm), e uma mudança de estado enviada com uma nota privada por alguém sem essa permissão é recusada por inteiro, então o estado não é alterado.

**A mudança de estado de um incidente privado leva uma nota privada.** Um incidente privado não aceita notas públicas, então o diálogo de mudança de estado dele recolhe **Adicionar uma nota privada** no lugar de **Adicionar uma nota pública**, não pergunta sobre assinantes e oferece a nota a quem pode publicar uma nota privada nele. A ação em massa **Alterar estado** adiciona a nota como nota privada a cada incidente privado que move e não notifica ninguém sobre eles. Uma mudança de estado enviada pela API com uma nota pública num incidente privado é recusada por inteiro: «The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.»

**Enviado significa enviado a todos os assinantes.** A tarefa espera cada mensagem e a conta como enviada ou com falha, por página de status e canal, e a mensagem de status da linha lista essas contagens. Uma única mensagem com falha, ou um envio que esgotou o tempo ou foi interrompido, deixa a linha como **Falhou**. Veja [Assinantes e comunicados](/docs/status-pages/subscribers#verificar-o-que-foi-enviado).

Para saber quem recebe essas mensagens e como os modelos são escolhidos, veja [Assinantes e comunicados](/docs/status-pages/subscribers).

## Manter um incidente fora da página de status

Quatro coisas distintas decidem se um incidente aparece em uma página pública, e as quatro precisam ser verdadeiras:

- **Mostrar incidentes** (`showIncidentsOnStatusPage`) na própria página de status.
- **Visível na página de status** (`isVisibleOnStatusPage`) no incidente — um interruptor na página **Configurações** do incidente. Ele é true por padrão e não está no assistente de declaração; um critério de monitor pode defini-lo com **Mostrar incidente na página de status**. Um incidente declarado oculto não avisa nenhum assinante ao ser criado; quando você ativa esse interruptor depois, o formulário de edição oferece **Notificar os assinantes de que este incidente foi criado**. Veja [Declarar um incidente](/docs/incidents/declaring-incidents).
- **A página está ao alcance do incidente.** A página lista um dos monitores do incidente e, se o incidente estiver limitado a algumas páginas de status, é uma delas. Uma página com **Mostrar apenas incidentes limitados a esta página** ativado mostra só os incidentes limitados a ela. Veja [Uma página de status por público](/docs/status-pages/one-status-page-per-audience).
- **O estado atual fica acima do estado resolvido.** É isso que tira um incidente da seção ativa: a consulta da página de status busca incidentes cujo estado atual fica acima do seu estado resolvido, então o estado resolvido e qualquer estado posterior tiram o incidente. Você não arquiva nem fecha nada — você o resolve, e ele vai para o histórico.

**Incidentes privados nunca aparecem.** Ativar **Incidente privado** oculta o incidente de todas as páginas de status, independentemente dos interruptores acima, e o restringe a seus proprietários, mais os Administradores do projeto e Proprietários do projeto. Nada dele chega também a um assinante de página de status: nem sua criação, nem suas mudanças de estado, nem suas notas públicas, nem seu post-mortem. As imagens da sua descrição, do seu post-mortem, dos seus campos personalizados e das suas notas públicas não ficam visíveis para todos enquanto ele é privado. Ele também não aceita notas públicas: veja [Incidentes privados aceitam apenas notas privadas](/docs/incidents/notes-owners-and-feed#incidentes-privados-aceitam-apenas-notas-privadas).

Os dois interruptores são mantidos em sincronia, então a página **Configurações** do incidente sempre mostra o que as páginas de status fazem:

- Tornar um incidente privado desativa **Visível na página de status** junto.
- Ativar **Visível na página de status** enquanto o incidente continua privado o deixa desativado. Para publicar um incidente privado, desative **Incidente privado** e ative **Visível na página de status** — em um único salvamento, ou um depois do outro.

Isso vale seja qual for a forma como o incidente é gravado: o painel, a API, o Terraform, um workflow, um monitor, um modelo de incidente ou uma regra de privacidade. Um valor enviado como texto, como `"true"`, conta tanto quanto `true`. Uma gravação em muitos incidentes que ativa **Visível na página de status** — o **Update Many** de um workflow, por exemplo — mostra os que não são privados e deixa todos os privados ocultos. Cada incidente é decidido como está quando a gravação chega a ele, então uma mudança na privacidade dele que chegue no mesmo instante nunca é atropelada: um incidente nunca é salvo privado e visível ao mesmo tempo. Um incidente criado privado é criado oculto, e não avisa nenhum assinante de que foi criado.

**Os episódios seguem a mesma regra.** Um episódio de incidente privado fica oculto de todas as páginas de status, diga o que disser seu interruptor **Visível na página de status**, e seus assinantes não ficam sabendo de nada sobre ele. Na página **Configurações** do episódio, o interruptor diz isso, e fica desativado enquanto o episódio for privado. Um incidente privado nunca leva seu episódio para uma página de status: um episódio só chega a uma página por meio de incidentes que não são privados.

:::details Atualizar a partir de uma versão sem estas regras
Incidentes e episódios salvos como privados com **Visível na página de status** ainda ativado, de antes destas regras, têm o interruptor desativado quando você atualiza. Nada é enviado a ninguém. As imagens que um incidente ou episódio assim tinha tornado visíveis para todos voltam a ser privadas, a menos que algo que suas páginas de status mostram ainda as contenha. O mesmo vale para as imagens em notas públicas de incidentes, episódios e eventos de manutenção que suas páginas de status não mostram, que antes continuavam visíveis para todos.
:::

Quanto histórico resolvido a página mantém é uma configuração da página de status, não do incidente. Veja [Recursos e grupos da página de status](/docs/status-pages/resources-and-groups) para saber como os monitores da página decidem quais incidentes aparecem.

## Próximos passos

:::cards
- [Declarar um incidente](/docs/incidents/declaring-incidents): Escolha um estado inicial e uma severidade ao declarar.
- [Notas, responsáveis e feed de incidentes](/docs/incidents/notes-owners-and-feed): Publique a nota pública que acompanha uma mudança de estado.
- [Configurações e automação de incidentes](/docs/incidents/settings): Meça o tempo entre estados, e use as severidades nas regras.
- [Assinantes e comunicados](/docs/status-pages/subscribers): Quem recebe as mensagens que uma mudança de estado envia.
:::

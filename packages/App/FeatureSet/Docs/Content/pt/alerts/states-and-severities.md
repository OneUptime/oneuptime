# Estados e severidades de alertas

Todo alerta tem um **estado**, em que ponto sua equipe está com ele, e uma **gravidade**, o quanto ele importa. Os estados determinam o que o OneUptime faz: quem ainda é acionado, o que conta como ativo, quando um episódio é resolvido. As gravidades ordenam os alertas, e as regras podem corresponder a elas. Esta página é para quem as configura ou se pergunta por que um alerta acionou ou não alguém.

:::cards
- [Os estados predefinidos](#os-estados-predefinidos): Identified, Confirmado e Resolvido, e o que cada um faz.
- [Adicionar seus próprios estados](#adicionar-seus-próprios-estados): Uma etapa sua, como "Investigando".
- [Mover um alerta pelos seus estados](#mover-um-alerta-pelos-seus-estados): Todas as formas de um estado mudar.
- [Gravidades](#as-gravidades-predefinidas): High e Low, e como adicionar as suas.
:::

## Como funciona

Os estados de alerta de um projeto formam uma lista ordenada, e os alertas só descem por ela. A posição de um estado decide como conta um alerta que está nele: ainda não confirmado, confirmado ou resolvido. Os episódios de alertas percorrem a mesma lista.

```mermaid title="Os alertas só descem pela lista; a posição de um estado decide como ele conta"
flowchart TB
    subgraph open["Conta como<br/>não confirmado"]
        identified["Identified"]
    end
    subgraph working["Conta como<br/>confirmado"]
        acknowledged["Confirmado"]
        investigating["Investigando<br/>(seu)"]
    end
    subgraph done["Conta como<br/>resolvido"]
        resolved["Resolvido"]
        closed["Fechado<br/>(seu)"]
    end
    identified --> acknowledged
    acknowledged --> investigating
    investigating --> resolved
    resolved --> closed
    identified -. "pular" .-> resolved
```

O modelo `AlertState` tem `name`, `description`, `color` e `order`, mais três sinalizadores: `isCreatedState`, `isAcknowledgedState` e `isResolvedState`. O OneUptime lê os sinalizadores e a ordem, nunca o nome, então você pode renomear **Resolvido** para "Fechado" sem quebrar nada. O modelo `AlertSeverity` tem `name`, `description`, `color` e `order`, e nenhum sinalizador.

> [!TIP]
> As duas listas ficam em **Alertas → Configurações**, que começa recolhido no menu lateral: expanda **Configurações** para encontrar **Estado do alerta** e **Severidade do alerta**.

## Os estados predefinidos

Todo projeto novo começa com três estados de alerta, nesta ordem:

| Estado           | `order` | Sinalizador           | Cor       | O que significa                                   |
| ---------------- | ------- | --------------------- | --------- | ------------------------------------------------- |
| **Identificado**   | `1`     | `isCreatedState`      | `#fd625e` | O estado em que os novos alertas começam.         |
| **Confirmado**   | `2`     | `isAcknowledgedState` | `#ffbf53` | Alguém está cuidando, e os acionamentos param.    |
| **Resolvido**    | `3`     | `isResolvedState`     | `#2ab57d` | O alerta terminou e não conta mais como ativo.    |

Os três estados com sinalizador têm a etiqueta **Integrado** na página de configurações. Você pode renomeá-los, mudar a cor e arrastá-los, mas eles mantêm a ordem, criação antes de confirmação antes de resolução, e não podem ser excluídos: o **Excluir** deles fica bloqueado e explica o motivo. Eles também mantêm seus sinalizadores: uma alteração enviada pela API, pelo Terraform ou por um workflow que tiraria um sinalizador, ou o daria a um segundo estado, é recusada, com o motivo.

## O que cada sinalizador faz

| Sinalizador           | O que o OneUptime faz com ele                                                                                                                                                     |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Os novos alertas começam aqui quando ninguém escolhe outro estado: todo alerta que um monitor gera e todo alerta criado com **Estado Inicial** vazio.                              |
| `isAcknowledgedState` | **Confirmar** leva um alerta para cá. Neste estado ou em qualquer estado posterior, o alerta conta como confirmado: suas políticas de plantão deixam de acionar e **Confirmar** deixa de ser oferecido. |
| `isResolvedState`     | **Resolver** leva um alerta para cá. Neste estado ou em qualquer estado posterior, o alerta conta como resolvido: sai de **Alertas ativos**, seus lembretes param e seu episódio pode ser resolvido. |

## Adicionar seus próprios estados

Um estado que você adiciona é uma etapa pela qual sua equipe passa e que os três estados predefinidos não nomeiam: "Investigando", "Mitigado", "Fechado".

:::steps
### Abrir a lista de estados

Vá para **Alertas → Configurações → Estados e gravidades → Estado do alerta**. O cartão **Estados do alerta** lista seus estados na ordem deles. Cada linha mostra sua cor e seu nome, como **Conta como** um alerta que está nele, e sua descrição.

### Criar o estado

Clique em **Criar: Estado do alerta** e preencha **Nome**, **Descrição** e **Cor**. A cor já vem escolhida: uma que nenhum outro estado usa ainda. O novo estado é adicionado logo acima do estado resolvido, de modo que mantém os alertas ativos.

### Arrastá-lo para o lugar

Arraste uma linha pela alça para movê-la; a nova ordem é salva quando você a solta. A coluna **Conta como** acompanha: acima do estado confirmado um alerta está **Não confirmado**, dele para baixo **Confirmado**, e do estado resolvido para baixo **Resolvido**.
:::

Um estado que você adiciona não tem sinalizador, então sua posição é o seu significado. Coloque uma etapa de mitigação entre **Confirmado** e **Resolvido**, e uma etapa de triagem acima de **Confirmado**. Um estado colocado abaixo de **Resolvido** conta como resolvido em todo lugar.

Você leva um alerta para um estado seu pelo cabeçalho do alerta. Depois que o alerta é confirmado, o botão principal é o próximo estado da sua ordem, **Marcar como {{state}}**, com **Resolver** ao lado, e a seta do botão principal lista todos os outros estados posteriores ao atual, em **Alterar estado para**. A confirmação se chama **Marcar alerta como {{state}}**, com o nome do estado.

> [!NOTE]
> No OneUptime Cloud, adicionar ou alterar estados e gravidades de alertas requer o plano **Growth** ou superior. Qualquer plano pode lê-los, usá-los e excluir um estado que você adicionou.

## Limitar um estado a alguns alertas

Algumas etapas pertencem a um só tipo de alerta: "Renovação solicitada" significa algo em um certificado que está para expirar e nada em um disco cheio. Dê um rótulo a um estado assim, e ele só será oferecido nos alertas que têm esse rótulo.

:::steps
### Rotular os alertas

Vá para **Alertas → Regras → Regras de Rótulos** e crie uma regra. Na etapa **Corresponder**, escolha **Somente os alertas que atendem às condições** e defina a condição como **Tipo de monitor**, **Igual a**, **Certificado SSL**. Na etapa **Rótulos**, escolha o rótulo a adicionar. Uma regra também pode corresponder a um único monitor ou aos rótulos de um monitor: veja [Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules).

### Dar o rótulo ao estado

Vá para **Alertas → Configurações → Estados e gravidades → Estado do alerta** e edite o estado. Em **Mais campos**, escolha o rótulo em **Somente para alertas com estes rótulos**; se houver vários rótulos, basta um deles no alerta. A lista agora mostra a coluna **Oferecido em** com os rótulos de cada estado, ou **Todos os alertas** para um estado sem nenhum.
:::

A um alerta sem o rótulo o estado deixa de ser oferecido: nem nos botões e na barra de progresso da sua página, nem em **Alterar estado** na lista, nem na sua linha do tempo, nem no Slack, no Microsoft Teams, no Mattermost ou no aplicativo móvel. Uma mudança em massa deixa esse alerta como está e diz por quê. Quando você cria um alerta, **Estado Inicial** oferece o estado assim que você escolhe o rótulo.

- **Os estados integrados valem para todos os alertas.** Confirmar e resolver, à mão ou automaticamente, funciona a partir de qualquer estado.
- **Um alerta fica no estado em que está**, mesmo depois de perder o rótulo, e segue a partir dali.
- **Os filtros continuam listando todos os estados**, para que você encontre os alertas de qualquer um deles.
- **Um episódio segue os próprios rótulos**, que uma regra da aba **Regras de episódios** pode adicionar. Os alertas dele mudam junto, quaisquer que sejam os seus rótulos.
- **Se você excluir o rótulo**, ele também sai do estado. Um estado que ficou sem rótulos volta a ser oferecido em todos os alertas.
- **Os rótulos decidem o que é oferecido, não o que é permitido.** A API, o Terraform e os workflows podem levar um alerta a qualquer estado posterior. Na API, os rótulos são o campo `onlyForLabels` do estado.

## A ordem é imposta

Cada mudança de estado de um alerta é verificada contra a lista, seja quem for que a faça: o painel, o Slack, o Microsoft Teams, a API, o Terraform, um workflow ou o próprio OneUptime.

- **Retrocessos são recusados**, com uma mensagem que nomeia os dois estados: "Alert cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of alert states."
- **Mudar para o estado em que ele já está é recusado**: "Alert state cannot be same as previous state."
- **Os seletores só oferecem os estados posteriores ao atual**, para que ninguém receba uma mudança que seria recusada.

Os episódios de alertas seguem a mesma lista, com suas próprias mensagens ("Episode cannot transition to …"). O único passo de volta para cima na lista é do próprio OneUptime: uma regra de agrupamento que reabre um episódio resolvido recentemente. Para corrigir um estado definido por engano, exclua a linha dele na página **Linha do tempo de estado** do alerta; o alerta volta ao estado da sua linha restante mais recente. Se então o alerta não estiver mais confirmado, os acionamentos continuam de onde pararam: cada política de plantão aciona seu próximo nível, e as pessoas cujas regras ainda têm algo a enviar o recebem.

## As gravidades predefinidas

Todo projeto novo começa com duas gravidades de alerta, da mais grave para a menos grave:

| Gravidade | `order` | Cor       | Descrição predefinida                                                             |
| --------- | ------- | --------- | --------------------------------------------------------------------------------- |
| **Alto**  | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate attention is required.    |
| **Baixo**   | `2`     | `#ffbf53` | Issues causing low impact to customers.                                           |

Os incidentes começam com três gravidades e os alertas com duas. Quando o modelo de uma recomendação de monitor diz **Crítico** ou **Aviso**, o OneUptime o associa à sua primeira e segunda gravidade de alerta, que em um projeto novo são **Alto** e **Baixo**.

## Editar as gravidades

Vá para **Alertas → Configurações → Estados e gravidades → Severidade do alerta**. O cartão **Severidades dos alertas** as lista da mais grave para a menos grave; arraste uma linha para mudar sua posição. **Criar: Severidade do alerta** adiciona uma no fim da lista, a menos grave, com os mesmos **Nome**, **Descrição** e **Cor** de um estado.

A posição decide qual gravidade prevalece onde o OneUptime as compara: a gravidade de um episódio sobe até a do alerta mais grave que entra nele. As gravidades não têm sinalizadores nem bloqueio de exclusão: qualquer gravidade pode ser excluída, inclusive as duas predefinidas.

Uma gravidade sozinha não aciona ninguém. Para acionar conforme a gravidade, adicione uma regra de plantão cujas **Severidades dos alertas** correspondam a ela: veja [Regras e configurações de alertas](/docs/alerts/settings). Alterar a gravidade de um alerta escreve uma entrada no feed dele e faz sua regra de lembrete corresponder novamente.

## Arquivar um estado ou uma severidade

Arquive um estado ou uma severidade que sua equipe não deve mais usar, em vez de excluí-lo. Arquivar não altera nenhum alerta. Excluir um estado remove suas linhas do histórico de cada alerta, e uma severidade não pode ser excluída enquanto houver alertas com ela.

- **Arquivar** fica no menu **⋯** da linha. Ele pede confirmação primeiro e lista as regras, medições, critérios de monitor e fluxos de trabalho configurados para usar o valor: eles continuam usando-o até que você os altere.
- **As regras de plantão de cada pessoa continuam.** Para uma gravidade, a caixa de diálogo também diz quantas pessoas têm regras de plantão para ela. Essas regras ficam como estão, então os alertas que a têm continuam acionando essas pessoas. Na página **Como me contatar** de cada pessoa, a gravidade arquivada aparece por último, marcada como **Arquivado**: suas regras podem ser alteradas ou removidas, mas não é possível adicionar novas.
- **Ninguém pode escolhê-lo novamente.** **Alterar estado**, o cabeçalho do alerta, Slack, Microsoft Teams, regras e critérios de monitor o deixam de fora. A API, o Terraform e o MCP o recusam, indicando o valor e onde desarquivá-lo.
- **Os alertas o mantêm.** Um alerta que o tem o mantém em toda edição posterior, sua linha do tempo de estados ainda o mostra e você ainda pode filtrar por ele.
- **Os valores arquivados são listados à parte**, na seção recolhida **Estados de alerta arquivados** ou **Severidades de alerta arquivadas** abaixo da tabela, com quem arquivou cada um e quando. **Desarquivar** devolve um como era.
- **Alguns não podem ser arquivados.** Os estados criado, reconhecido e resolvido, e a última severidade não arquivada do projeto. O **Arquivar** deles fica bloqueado, com o motivo.

**Excluir** diz primeiro o que faria. Enquanto alertas ou episódios tiverem o valor, a exclusão é recusada e a caixa de diálogo os lista. Caso contrário, ela lista o que a exclusão mudaria e oferece **Arquivar em vez disso**. Para excluir várias de uma vez, selecione-as e escolha **Excluir** em **Ações em massa**: a caixa de diálogo diz primeiro o mesmo para todas, as que não podem ser excluídas ficam como estão e as demais são excluídas.

## Mover um alerta pelos seus estados

| Forma                     | Onde                                                                                      | O que é pedido                                                                                                                       |
| ------------------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **Botões do cabeçalho**   | O cabeçalho do alerta: **Confirmar**, **Marcar como {{state}}** e **Resolver**, e **Alterar estado para** na seta do botão principal | Uma confirmação breve, **Confirmar alerta**, **Resolver alerta** ou **Marcar alerta como {{state}}**, com uma nota opcional em **Adicionar uma nota privada**. Uma resolução também recolhe uma causa raiz opcional em **Adicionar a causa raiz**. |
| **Linha do tempo do estado**        | **Linha do tempo de estado** no menu lateral do alerta                                    | Uma linha que você adiciona manualmente, com **Status do alerta** e **Começa em**.                                                    |
| **Linha da lista** | O menu **⋯** na linha de um alerta na lista de alertas: **Confirmar**, **Resolver** e **Alterar estado** | A confirmação do cabeçalho, com o nome do alerta. Um alerta que outra mudança já moveu fica como está, e a caixa de diálogo diz por quê. Ela não pede a causa raiz. |
| **Mudança em massa**      | **Confirmar**, **Resolver** ou **Alterar estado** em uma seleção na lista de alertas                                     | O estado e uma nota privada adicionada a cada alerta. Os alertas que já estão nesse estado ou depois dele são ignorados.              |
| **Automaticamente**       | Um monitor, um episódio, um incidente vinculado ou seu próprio código                     | **Resolver alerta automaticamente** nos critérios de um monitor, a mudança de estado de um episódio, os interruptores de incidente em [Alertas vinculados](/docs/incidents/linked-alerts) ou uma linha criada em `/api/alert-state-timeline`. |

O cabeçalho oferece **Confirmar** e **Resolver** enquanto o alerta ainda não foi confirmado. Depois disso, o botão principal é o próximo estado da sua ordem, com **Resolver** ao lado, ou só **Resolver** quando nenhum outro estado vem antes. Um alerta resolvido não mostra nem **Confirmar** nem **Resolver**. Quem, pelo seu papel, não pode mudar o estado do alerta vê os botões bloqueados e nenhum menu de outros estados: ao apontar para um, aparecem as permissões que permitiriam isso.

## O que confirmar faz

Um alerta está confirmado a partir do momento em que passa para o seu estado confirmado, ou para qualquer estado posterior, inclusive um resolvido. Então:

- **O plantão deixa de acionar por ele.** Suas políticas de plantão não acionam o próximo nível.
- **Confirmar deixa de ser oferecido**, nem no cabeçalho nem no Slack e no Microsoft Teams, onde um botão usado tarde demais diz quem foi mais rápido e quando, como "Alert ALT-7 was already acknowledged by Simon Lee at 6:07 PM." Quem responder ao seu acionamento depois disso tem o acionamento confirmado, e o alerta fica onde está.
- **O tempo até a confirmação é fixado**, a partir da primeira mudança desse tipo: o que o cabeçalho diz abaixo desse estado e uma medição que termina quando **O alerta é confirmado**.
- **A lista de alertas diz quem o confirmou**, na coluna **Confirmado por** ou, onde a lista não tem espaço para ela, abaixo do estado do alerta: quem fez essa primeira mudança, pelo painel, pelo aplicativo móvel, por um acionamento, pelo Slack ou pelo Microsoft Teams. Uma chave de API, um workflow ou o próprio OneUptime aparecem como tais. Um alerta resolvido antes que alguém o confirmasse mostra a pessoa que o resolveu, ou ninguém quando não foi uma pessoa, e um que está aberto de novo não mostra ninguém. O filtro **Confirmado por**, acima da lista, encontra os alertas que uma pessoa confirmou.

## O que resolver faz

Um alerta está resolvido quando passa para o seu estado resolvido, ou para qualquer estado posterior. Então:

- **Ele sai de Alertas ativos**, e da contagem do menu lateral.
- **Seus lembretes param**, diga o que disser sua regra de lembrete.
- **Seu episódio pode ser resolvido.** Um episódio se resolve sozinho quando todos os seus alertas estão resolvidos. Veja [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes).
- **Seu monitor pode gerar um novo alerta.** Um critério mantém um alerta aberto por vez; quando esse é resolvido, a próxima correspondência abre outro.

Passar de **Resolvido** para um estado posterior, "Fechado" por exemplo, não muda nada disso: o alerta já estava resolvido.

## Escrever a causa raiz ao resolver

Quando o cabeçalho do alerta o resolve, com **Resolver** ou com **Alterar estado para** um estado resolvido, a confirmação recolhe uma **Causa raiz** opcional em **Adicionar a causa raiz**: por que aconteceu. O que você escreve ali passa a ser a causa raiz do alerta, como se você tivesse escrito na página **Causa raiz** dele, e a investigação da OneUptime AI sobre o alerta é comparada com ela (veja [Como a OneUptime AI está se saindo](/docs/ai/ai-sre#como-a-oneuptime-ai-está-se-saindo)). Se deixar vazio, o alerta é resolvido como antes e mantém a causa raiz que tem.

Escrevê-la exige permissão para editar o alerta, além da permissão para alterar o estado dele: quem não a tem não vê **Adicionar a causa raiz**, e uma mudança de estado que essa pessoa envie com uma causa raiz é recusada inteira, então o alerta mantém o estado. Pela API, envie-a com a linha que você cria em `/api/alert-state-timeline`, como `writtenRootCause` em `miscDataProps`.

## A linha do tempo de estados

A página **Linha do tempo de estado** de um alerta é o registro de cada estado em que ele esteve. Seu cartão os desenha como uma linha do tempo: uma faixa com cada estado do tamanho que durou e, abaixo, cada mudança, da mais recente para a mais antiga. **Tabela**, no cabeçalho do cartão, os lista em linhas, com **Status do alerta**, **Começa em**, **Termina em** e **Duração**.

- **Ver causa** mostra a causa raiz registrada com essa mudança.
- **Ver registros** mostra o que o OneUptime registrou quando o alerta mudou, como a verificação do monitor que a causou. Quando a mudança tem mais de 90 dias, mostra apenas o resumo dessa verificação, a menos que um servidor auto-hospedado mantenha as verificações completas por mais tempo: veja [Retenção de dados](/docs/telemetry/data-retention).

As linhas podem ser adicionadas e excluídas, mas não editadas, e um alerta sempre mantém pelo menos uma. Excluir a linha mais recente devolve o alerta ao estado da linha anterior.

> [!WARNING]
> Excluir uma linha reescreve o histórico do alerta e cada medição calculada a partir dele. Use isso para corrigir um erro, não para arrumar.

## A lista Alertas ativos

**Alertas → Alertas ativos** contém todo alerta cujo estado fica acima do seu estado resolvido, e nada mais decide isso: nem a gravidade, nem a idade, nem se alguém o confirmou. O selo vermelho ao lado no menu lateral conta os mesmos alertas.

Assim, um estado seu acima de **Resolvido** mantém os alertas na lista, e um abaixo dele os tira, como resolver faz. **Episódios ativos** funciona da mesma forma para episódios.

## Próximos passos

:::cards
- [Visão geral dos alertas](/docs/alerts/index): De onde vêm os alertas e como sua equipe trabalha com eles.
- [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes): Como o estado de um episódio move seus alertas.
- [Regras e configurações de alertas](/docs/alerts/settings): Acionar e lembrar conforme a gravidade.
- [Estados e severidades de incidentes](/docs/incidents/states-and-severities): O mesmo ciclo de vida, para incidentes.
:::

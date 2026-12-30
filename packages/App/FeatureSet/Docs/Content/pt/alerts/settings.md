# Regras e configurações de alertas

A configuração dos alertas fica dentro de **Alertas**, não em **Configurações do projeto**: as regras que atuam sobre cada novo alerta e as configurações que dão forma a cada alerta do projeto. Esta página é a referência de cada uma delas, e do que é executado sozinho quando um alerta é criado.

:::cards
- [As regras pelas quais um novo alerta passa](#as-regras-pelas-quais-um-novo-alerta-passa): Em ordem, e o que cada uma faz.
- [Regras de plantão](#regras-de-plantão): Acione as pessoas certas sem escolher uma política a cada vez.
- [Regras de lembrete](#regras-de-lembrete): Lembre os proprietários enquanto um alerta continua aberto.
- [Configurações](#configurações): Modelos de notas, campos personalizados, medições, participação em episódios, numeração e retenção de dados.
:::

## Onde ficam as configurações de alertas

Abra **Alertas** no menu **Produtos** da barra superior. As seções **Regras** e **Configurações** do menu lateral começam recolhidas, então expanda-as primeiro. Cada página aqui vale para todo o projeto, em endereços que começam com `/dashboard/{projectId}/alerts/settings/`.

| Página de regras             | O que faz                                                                                      |
| ---------------------------- | ---------------------------------------------------------------------------------------------- |
| **Regras de agrupamento**    | Reúne alertas relacionados em episódios. Veja [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes). |
| **Regras de plantão**        | Executa políticas de plantão para os alertas e episódios correspondentes.                      |
| **Regras de incidentes** | Declara um incidente a partir dos alertas correspondentes, na hora ou quando um alerta continua sem resolução. |
| **Regras de proprietário**   | Adiciona proprietários aos alertas e episódios correspondentes.                                |
| **Regras de runbook**        | Inicia runbooks para os alertas correspondentes.                                               |
| **Regras de privacidade**    | Torna privados os alertas e episódios correspondentes.                                         |
| **Regras de Rótulos**        | Adiciona rótulos aos alertas e episódios correspondentes.                                      |
| **Regras de lembrete**           | Lembra os proprietários em intervalos enquanto um alerta está aberto.                          |

A seção **Configurações** contém **Estado do alerta** e **Severidade do alerta**, tratados em [Estados e severidades de alertas](/docs/alerts/states-and-severities), e depois **Modelos de notas**, **Campos personalizados**, **Medições**, **Participação em episódios**, **Numeração** e **Retenção de dados**, tratados abaixo.

Outras duas seções atuam sobre os alertas. **Alertas → IA → Configurações** decide o que o OneUptime AI faz por conta própria: **Investigar novos alertas**, ativado em projetos novos, e **Corrigir novos alertas automaticamente**, desativado até você ativá-lo. Veja [AI SRE](/docs/ai/ai-sre). **Alertas → Espaço de trabalho** contém as regras do Slack e do Microsoft Teams que publicam alertas e episódios em canais, e sua aba **Resumo**. Veja [Slack](/docs/workspace-connections/slack).

## As regras pelas quais um novo alerta passa

```mermaid title="As regras pelas quais um novo alerta passa, em ordem"
flowchart TB
    subgraph shape["Quem o vê e é seu dono"]
        direction LR
        privacy["Regras de<br/>privacidade"] --> owner["Regras de<br/>proprietário"]
    end
    subgraph more["O que ele recebe"]
        direction LR
        label["Regras de<br/>rótulos"] --> oncall["Regras de<br/>plantão"] --> grouping["Regras de<br/>agrupamento"]
    end
    subgraph page["O que ele inicia"]
        direction LR
        runbook["Regras de<br/>runbook"] --> execute["Políticas<br/>executadas"]
    end
    subgraph follow["Depois"]
        direction LR
        reminder["Regras de<br/>lembrete"]
    end
    shape --> more
    more --> page
    page --> follow
```

As regras diferem na forma como várias correspondências são resolvidas:

- **Regras de agrupamento**, **Regras de incidentes** e **Regras de lembrete** são verificadas de cima para baixo na lista, e a primeira correspondência vence. Arraste uma regra para mudar sua posição; uma regra nova vai para o fim.
- **Regras de plantão**, **Regras de proprietário**, **Regras de Rótulos**, **Regras de privacidade** e **Regras de runbook** atuam todas quando correspondem. Políticas de plantão, proprietários e rótulos que várias regras adicionam são adicionados uma única vez.

**Regras de plantão**, **Regras de proprietário**, **Regras de Rótulos** e **Regras de privacidade** têm duas abas: **Regras de alertas**, para alertas, e **Regras de episódios**, que atuam da mesma forma sobre cada novo episódio de alerta. Uma regra nova começa habilitada; desative **Habilitado** no formulário de edição para pausá-la, e a lista mostra um **Habilitado** verde ou um **Desabilitado** cinza para cada regra.

A maioria das regras atua sobre alertas e episódios criados depois que você as salva. Para aplicar uma regra de proprietário, de rótulos ou de privacidade aos que você já tem, use **Executar agora**: veja [Executar regras em recursos existentes](/docs/configuration/run-rules-now). As regras de lembrete são a exceção: salvar uma faz todos os alertas abertos corresponderem novamente. Alterar apenas o nome ou a descrição deixa os próximos lembretes como estão.

### Condições

As condições de uma regra decidem sobre quais alertas ela atua, e se leem como frases: "Se **Título do alerta** contém `database`", "E **Rótulos do Monitor** tem algum de *Production*". Uma regra sem condições corresponde a todo alerta.

| Condição                                                      | Compara com                                                                                                    |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| **Monitores**, **Severidades dos alertas**, **Rótulos de alerta**, **Rótulos do Monitor** | **Tem algum de**, **Tem todos os** ou **Não tem nenhum de** os valores que você escolher.         |
| **Tipo de monitor**, nas regras de rótulos, de proprietário, de privacidade e de agrupamento | **Igual a** ou **Diferente de**, em relação ao tipo que você escolher. |
| **Título do alerta**, **Descrição do alerta**, **Nome do Monitor**, **Descrição do Monitor** | **Contém**, **Não contém**, **Igual a**, **Diferente de**, **Começa com**, **Termina com**, sem diferenciar maiúsculas, ou **Corresponde ao padrão** e **Não corresponde ao padrão**, para uma expressão regular ou um curinga `*`. |

Com duas ou mais condições, escolha **Corresponder a todas**, em que todas precisam valer, ou **Corresponder a qualquer**, em que uma basta. As regras de episódio correspondem, em vez disso, à gravidade, aos rótulos, ao título e à descrição de um episódio.

## Regras de plantão

**Alertas → Regras → Regras de plantão** torna os acionamentos automáticos. Cada regra correspondente adiciona suas políticas ao novo alerta, e o alerta as executa junto com as políticas que já tinha, cada uma uma vez.

:::steps
### Escolher os alertas

Clique em **Criar: Regra de plantão de alertas**. Em **Corresponder**, **Todos os alertas**, onde uma regra nova começa, corresponde a todo alerta novo. Para restringi-la, escolha **Somente os alertas que atendem às condições** e adicione as condições que um alerta precisa atender.

### Escolher as políticas

Em **Políticas de plantão**, escolha as **Políticas de plantão** que a regra aciona. O **Nome** dela as acompanha, como "Acionar Platform on-call", até você digitar um próprio, e uma **Descrição** fica em **Mais campos**. Depois crie a regra.
:::

Uma gravidade sozinha não aciona ninguém: uma regra de plantão que corresponde a **Severidades dos alertas** é a forma de configurar "acionar a equipe de banco de dados para cada alerta High". Para ver o que foi executado para um alerta, abra a página **Execuções de plantão** dele. Cada pessoa é então contatada do jeito que configurou em **Configurações do usuário → Como me contatar**, na aba **Alertas**; veja [Regras de escalonamento](/docs/on-call/escalation-rules).

Uma regra de plantão também pode verificar quem é o proprietário do alerta. **Proprietário do alerta** com **É um de** vale quando uma das pessoas e equipes que você escolher está entre os proprietários do alerta, e com **Não é nenhum de** quando nenhuma está. Contam apenas as pessoas e equipes adicionadas como proprietárias: ser membro de uma equipe proprietária não conta. Muitas vezes os proprietários são adicionados depois que o alerta é criado, manualmente, por um workflow ou pelo Slack. Quando um proprietário é adicionado a um alerta não resolvido ou removido dele, as regras com uma condição **Proprietário do alerta** são verificadas de novo: uma regra à qual o alerta agora corresponde aciona suas políticas, uma vez, e o feed do alerta diz por quê. **Quando cair** compara essas regras com os proprietários que terá um alerta aberto por um monitor: as pessoas e equipes que seus critérios indicam, os proprietários do dispositivo de rede que ele observa e os que as regras de proprietário adicionam.

Uma regra aciona assim que um alerta corresponde a ela. Para que ela aguarde o horário comercial, responda **Quando esta regra deve acionar?** em **Mais campos** com **Somente em horário comercial**. O **Horário comercial** começa de segunda a sexta, das 09:00 às 17:00, no seu próprio fuso horário: escolha outros dias, outra **Hora de início** ou **Horário de término**, ou outro **Fuso horário**, e uma frase abaixo da opção diz o que vai acontecer. Na lista, a regra mostra o horário abaixo do nome. Um alerta que corresponde fora desse horário recebe uma execução que aguarda e não aciona ninguém; quando o horário começa, a política aciona sua primeira regra de escalonamento e escala como de costume. Se o alerta for confirmado ou resolvido antes, ninguém é acionado. Se o alerta mudar enquanto aguarda e passar a corresponder a uma regra que aciona imediatamente, por exemplo porque sua gravidade foi elevada, a execução começa a acionar na hora, e o feed do alerta diz por quê. Duas regras que acionam a mesma política a acionam assim que qualquer uma delas permitir: uma regra para as gravidades mais altas que aciona imediatamente, ao lado de uma regra para o resto que aguarda o horário comercial, mantém as noites tranquilas.

O horário comercial também pode deixar de fora os feriados de uma equipe: escolha um calendário de feriados em **Feriados**, abaixo do horário (veja [Agendamentos de plantão](/docs/on-call/schedules)), e um alerta que corresponde em um dos feriados dele aguarda o próximo dia útil. Com um horário comercial de segunda a sexta, das 08:00 às 16:00, em Europe/Copenhagen e um calendário com 25 de dezembro, um alerta às 17:00 de quinta-feira, 24 de dezembro, aciona às 08:00 de segunda-feira, 28 de dezembro. Na lista, a regra diz abaixo do nome que não aciona nos feriados. Pela API, o calendário é o `workingHoursHolidayCalendarId` da regra.

O horário comercial escrito com a API, o Terraform ou o servidor MCP fica nos dias que nomeia: os `startTime` e `endTime` de cada janela semanal devem cair em seus `startDay` e `endDay` no `workingHoursTimezone` da regra, ou a escrita é recusada com um `400` que nomeia a janela e dá um horário no dia nomeado para enviar. Um dia omitido é preenchido a partir do seu horário, e um novo `workingHoursTimezone` escrito sem o horário o mantém no seu relógio, como faz o formulário. A atualização do OneUptime moveu cada janela guardada cujos horários caíam em um dia diferente do que nomeava, e em nenhum fuso horário nesse dia, para o dia que nomeia, no mesmo horário do dia, e anotou isso no feed de cada política de plantão que a regra aciona. Uma janela que um fuso horário podia explicar foi deixada como estava, acionando como antes: a regra mostra **Horário comercial a verificar** abaixo do nome, e o formulário da regra diz como a janela foi salva. Escolha os dias que você quer e depois salve a regra.

Uma regra aciona as pessoas das suas políticas para que respondam: confirmar o acionamento confirma o alerta. Para manter uma equipe informada enquanto outra responde, responda **Acionar as pessoas destas políticas como** em **Mais campos** com **Observadores**. O acionamento delas diz que são observadoras, e confirmá-lo só diz que o viram: o alerta não é confirmado e o acionamento de mais ninguém para. O acionamento delas continua até que uma delas responda ou o alerta seja resolvido, e na lista a regra diz abaixo do nome que aciona como observadores. Uma política que uma regra correspondente aciona para responder e outra como observadores aciona para responder.

Uma regra pode pertencer a equipes. **Equipes responsáveis**, sob **Mais campos**, reserva a regra às equipes que você escolher: só os membros delas e os Administradores do projeto podem editá-la ou excluí-la, e todos os outros que veem as regras a veem como somente leitura. Uma regra que não pertence a nenhuma equipe pode ser alterada por todos que podem editar regras de plantão, e as regras de episódio também podem pertencer a equipes. Veja [Regras que pertencem a equipes](/docs/permissions/index#regras-que-pertencem-a-equipes).

## Regras de incidentes

**Alertas → Regras → Regras de incidentes** transforma alertas em incidentes por conta própria. A primeira regra que corresponde a um alerta novo, de cima para baixo na lista, declara um incidente a partir dele, como faria **Declarar incidente** na página do alerta, e vincula o alerta a ele. O incidente começa com os proprietários do alerta como seus proprietários, que ficam sabendo dele uma vez, pela notificação **Incidente criado** do incidente.

:::steps
### Escolher os alertas afetados

Em **Corresponder**, **Todos os alertas**, por onde uma regra nova começa, corresponde a cada alerta novo. Para restringi-la, escolha **Somente os alertas que atendem às condições** e adicione as condições que um alerta precisa atender.

### Descrever o incidente

Em **Incidente**, escolha a **Severidade do incidente**, ou deixe-a vazia para dar a cada incidente a severidade que corresponde à do seu alerta. Defina **Declare After (Minutes)** acima de 0 para declarar o incidente apenas se o alerta ainda não estiver resolvido até lá. O **Nome** da regra acompanha a severidade, como "Declare SEV1 incidents", até você digitar um próprio. Depois crie a regra.
:::

O incidente recebe o título, a descrição, o monitor, os recursos afetados e os rótulos do alerta, e é privado quando o alerta é. Depois, as regras do próprio incidente são executadas como em qualquer incidente novo, então são as regras de plantão dele que decidem quem é acionado. Um alerta resolvido antes de a espera terminar nunca vira incidente, e um alerta já vinculado a um incidente é deixado como está. **Mostrar nas páginas de status**, em **Mais campos**, decide se o incidente aparece nas páginas de status que listam o monitor dele.

## Regras de proprietário e de rótulos

As **Regras de proprietário** adicionam usuários e equipes proprietários aos novos alertas que correspondem, e as **Regras de Rótulos** adicionam rótulos. Criar uma leva duas etapas: **Corresponder**, as condições, e depois **Proprietários** ou **Rótulos**, o que a regra adiciona. O **Nome** da regra acompanha o que você escolhe até você digitar um seu.

- **Uma regra pode herdar.** Recolhidos em **Herdar Proprietários** ou **Herdar Rótulos**, seis interruptores repassam os proprietários ou rótulos do monitor, dos hosts, dos clusters Kubernetes, dos hosts Docker, dos hosts Podman e dos serviços do alerta. As regras de episódio não têm esses interruptores. A seção **Herdar Proprietários** de uma regra de proprietários termina com **Equipe do criador**: das equipes listadas ali, cada uma em que está a pessoa que cria o alerta também vira proprietária.
- **Uma regra nova precisa adicionar algo**: escolha pelo menos um proprietário ou rótulo, ou ative um interruptor. Numa regra de proprietários de incidente ou alerta, uma equipe em **Equipe do criador** também basta.
- **Notificar proprietários**, em **Mais campos** de uma regra de proprietário, decide se as pessoas adicionadas são avisadas.

[Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules) explica o formulário passo a passo, para cada tipo de recurso.

## Regras de privacidade e de runbook

As **Regras de privacidade** tornam privados os novos alertas que correspondem, antes que qualquer outra coisa seja executada: só seus proprietários e os Administradores do projeto e Proprietários do projeto podem vê-los. Uma regra tem duas etapas: **Corresponder**, os alertas que ela torna privados, e depois **Nome**, já preenchido como "Tornar privados os alertas". Veja [Alertas privados](/docs/alerts/index#alertas-privados).

As **Regras de runbook** iniciam um runbook quando um novo alerta corresponde, a menos que o alerta tenha sido criado resolvido. Veja [Regras de runbook](/docs/runbooks/rules).

## Regras de lembrete

**Alertas → Regras → Regras de lembrete** lembra os proprietários de um alerta enquanto ele continua aberto. Cada alerta novo recebe a primeira regra que corresponde a ele, de cima para baixo na lista.

:::steps
### Escolher sobre quais alertas lembrar

Clique em **Criar: Alert Reminder Rule**. Em **Corresponder**, deixe **Todos os alertas** selecionado para lembrar sobre todo alerta, ou escolha **Somente os alertas que atendem às condições** e depois as **Severidades dos alertas** e os **Rótulos** aos quais ela se aplica.

### Definir o intervalo

Em **Lembretes**, defina **Intervalo de lembrete (minutos)**, com que frequência os proprietários são lembrados, e **Parar lembretes quando**: **Resolvido**, o padrão, ou **Confirmado**. O **Nome** dela acompanha os dois, como "Lembrar a cada 30 minutos até ser resolvido", até você digitar um próprio. Depois crie a regra.
:::

Os proprietários recebem cada lembrete como **Lembrete de alerta**, que fica ativado por e-mail por padrão. A regra de um alerta volta a corresponder quando sua gravidade ou seus rótulos mudam. Para parar os lembretes de um alerta, desative **Enviar lembretes** na página **Configurações** dele; isso é salvo no momento em que você alterna o interruptor.

## Configurações

### Modelos de notas

**Alertas → Configurações → Modelos e campos → Modelos de notas** contém textos prontos para notas privadas. O cartão **Modelos de nota privada para alertas** os lista; **Criar: Modelo de nota de alerta** pede um **Nome do modelo**, uma **Descrição do modelo** e a **Nota**. Um modelo é oferecido quando alguém escreve uma nota privada em um alerta ou episódio, e quando confirma ou resolve um, e seu texto pode ser editado antes de ser publicado. Os modelos de notas de alerta são texto simples: ao contrário dos modelos de notas de incidente, eles não preenchem variáveis.

### Campos personalizados

**Alertas → Configurações → Modelos e campos → Campos personalizados** adiciona seus próprios campos a cada alerta, como um nível de cliente ou uma referência de ticket. Preencha-os na página **Campos personalizados** de um alerta, ou pela API como `customFields`. Um campo pode copiar seu valor de um campo personalizado do monitor em vez de ser digitado: veja [Campos copiados de um monitor](/docs/incidents/settings#campos-copiados-de-um-monitor), que funciona da mesma forma para alertas.

### Medições

**Alertas → Configurações → Modelos e campos → Medições** mede quanto tempo as coisas levam em cada alerta. Escolha **Tempo até a confirmação** ou **Tempo até a resolução**, ou dois momentos seus, como quando **O alerta é criado** e quando ele entra em um estado que você escolher. Cada medição aparece na página do alerta e nos gráficos como `oneuptime.alert.measurement.<key>`. Veja [Medições](/docs/incidents/settings#medições), que funciona da mesma forma para alertas.

O **Tempo até a confirmação após o acionamento** conta a partir de **Alguém é acionado pela primeira vez**, quando uma política de plantão ou um acionamento direto notificou alguém sobre o alerta pela primeira vez, e não de quando ele foi criado: um alerta gerado à noite cujo primeiro acionamento só sai de manhã não tem a noite contada. Um alerta sobre o qual ninguém foi acionado não tem valor. Veja [Tempo até a confirmação após o acionamento](/docs/incidents/settings#tempo-até-a-confirmação-após-o-acionamento).

### Participação em episódios

**Alertas → Configurações → Modelos e campos → Participação em episódios** decide se um alerta pode estar em mais de um episódio. Ative **Um alerta só pode estar em um episódio** e um alerta que está em um episódio não é adicionado a nenhum outro, nem pelo painel, nem pela API, por um fluxo de trabalho ou por uma regra de agrupamento, até ser tirado desse episódio. Ele fica desativado até você ativá-lo, e só Proprietários do projeto e Administradores do projeto podem alterá-lo. Ativá-lo não tira nenhum alerta de um episódio. Veja [Um só episódio por incidente](/docs/incidents/episodes#um-só-episódio-por-incidente), que funciona da mesma forma para alertas.

### Numeração

**Alertas → Configurações → Numeração** define o texto antes dos números de alerta e de episódio: `ALT-` e `AE-` em um projeto novo, ou `#` sem nenhum. **Atualizar** abre **Prefixo do número do alerta** e **Prefixo do número do episódio de alerta**, com uma prévia enquanto você digita. Apenas os alertas e episódios criados depois recebem o novo prefixo. As regras de um prefixo estão em [Prefixos de número](/docs/incidents/settings#prefixos-de-número).

O cartão **Próximo número** abaixo define o número que o próximo alerta e o próximo episódio recebem, para continuar os números de outra ferramenta: **Atualizar** abre **Próximo número de alerta** e **Próximo número de episódio de alerta**, cada um maior que o mais alto usado até agora. Veja [Próximos números](/docs/incidents/settings#próximos-números).

### Retenção de dados

**Alertas → Configurações → Retenção de dados** exclui os alertas depois que estão resolvidos há tempo suficiente, como [Retenção de dados](/docs/incidents/settings#retenção-de-dados) faz com os incidentes. O cartão **Alertas resolvidos** pergunta **Excluir após**, **Nunca** até você escolher um período, e pede confirmação antes de excluir mais, com **Excluir alertas antigos**, dizendo quantos alertas isso exclui agora. Um alerta é excluído com sua linha do tempo, suas notas e os arquivos anexados a elas, a menos que outra coisa ainda use um arquivo. Um alerta fica enquanto não estiver resolvido, enquanto estiver em um episódio ainda aberto ou resolvido há menos tempo, e enquanto ficar um incidente ao qual está vinculado. Só Proprietários do projeto e Administradores do projeto podem alterá-la; na API, é `alertRetentionInDays` do projeto. Em um servidor auto-hospedado, um administrador master pode sujeitar todos os projetos a um limite e escolher como os novos projetos começam: veja [Um limite para o servidor inteiro](/docs/incidents/settings#um-limite-para-o-servidor-inteiro).

> [!NOTE]
> No OneUptime Cloud, os modelos de notas e os campos personalizados exigem o plano **Growth** ou superior.

## Workflows

Cada modelo de alerta tem gatilhos e ações de workflow com o seu nome: **Ao criar: Alerta**, **Ao atualizar: Alerta**, **Ao criar ou atualizar: Alerta** e **Ao excluir: Alerta**, o mesmo para **Episódio de alertas**, **Linha do tempo de estado do alerta** e os demais, e ações como **Criar: Alerta (um registro)** e **Atualizar: Alerta (um registro)**. As definições de campos personalizados de alerta são a única exceção: elas não têm gatilhos de workflow. Veja [Visão geral dos workflows](/docs/workflows/index).

## Quem pode alterar isso

Regras, campos personalizados e medições exigem um Proprietário do projeto ou Administrador do projeto, ou uma função personalizada com a permissão própria dessa regra. **Membro de alertas** trabalha com alertas e episódios, suas notas, proprietários e linhas do tempo de estado, e com os modelos de notas, e **Administrador de alertas** também gerencia os estados e as gravidades de alertas. Veja [Usuários, equipes e permissões](/docs/permissions/index).

## Próximos passos

:::cards
- [Episódios de alertas e regras de agrupamento](/docs/alerts/episodes): As regras de agrupamento, em detalhe.
- [Regras de escalonamento](/docs/on-call/escalation-rules): O que acontece depois que uma regra de plantão executa uma política.
- [Regras de rótulos e proprietários](/docs/configuration/label-and-owner-rules): O formulário de regras, passo a passo.
- [AI SRE](/docs/ai/ai-sre): Investigar e corrigir novos alertas automaticamente.
:::

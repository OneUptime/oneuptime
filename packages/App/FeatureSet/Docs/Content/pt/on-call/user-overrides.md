# Substituições de usuário

Enquanto alguém está ausente, uma substituição de usuário envia os acionamentos que chegariam a essa pessoa para quem a cobre, por um período definido. Sem ninguém indicado para cobrir, ela pula a pessoa: cada turno dela em um agendamento de plantão passa para a próxima pessoa da rotação. Use uma para férias, um dia de licença médica ou um turno trocado.

:::cards
- [Como uma substituição muda um acionamento](#como-uma-substituição-muda-um-acionamento): Quem é acionado no lugar, e quando.
- [Adicionar uma substituição](#adicionar-uma-substituição): Quem está ausente, quem cobre, a partir de quando e até quando.
- [Editar uma substituição](#editar-uma-substituição): Mudar quem cobre, ou quando ela começa e termina.
- [Encerrar uma substituição antes](#encerrar-uma-substituição-antes): Trazer alguém de volta antes de a substituição terminar.
- [Um agendamento, uma política ou todas](#um-agendamento-uma-política-ou-todas): Onde adicionar uma substituição, e qual vale.
- [Outras formas de adicionar uma](#outras-formas-de-adicionar-uma): A partir de um agendamento e dos seus próximos turnos.
:::

## Como uma substituição muda um acionamento

```mermaid title="O que uma substituição faz com um acionamento"
flowchart TB
    page["Uma regra aciona<br/>alguém"] --> away{"Há uma substituição<br/>em vigor para a pessoa?"}
    away -->|"Não"| them["A pessoa<br/>é acionada"]
    away -->|"Sim"| cover{"Ela indica<br/>quem cobre?"}
    cover -->|"Sim"| covering["Quem cobre é<br/>acionado no lugar"]
    cover -->|"Não"| skip["A pessoa<br/>é pulada"]
```

Enquanto uma substituição está em vigor, do início ao fim:

- Com alguém em **Quem cobre?**, essa pessoa recebe todos os acionamentos da pessoa ausente, de cada agendamento, equipe e regra a que a substituição se aplica. O acionamento chega a ela como diz o “Como me contatar” dela.
- Sem ninguém para cobrir, a pessoa é pulada. Em um agendamento de plantão, cada turno dela passa para a próxima pessoa da rotação que não esteja ausente; se todos de uma camada estiverem ausentes, as camadas abaixo assumem. Uma regra que a nomeia diretamente, ou por meio de uma equipe, também não a aciona, a menos que a substituição seja só para um agendamento, e a execução da política diz que ela está ausente, e até quando.
- As substituições não se encadeiam. Se quem cobre também estiver ausente, ainda é essa pessoa que é acionada pela pessoa que ela cobre.
- Alguém convidado que ainda não entrou no projeto pode ser escolhido em **Quem cobre?**, mas nada aciona essa pessoa até ela aceitar o convite, então até lá a pessoa ausente continua de plantão e continua sendo acionada. O formulário avisa assim que você a escolhe, e a linha que os canais e o feed da política recebem também: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." Quando um turno da pessoa ausente começa, ou a substituição começa durante um turno dela, ela fica sabendo que está de plantão, e por quê. Se Ivy entrar durante o turno, Ivy o assume, e as duas pessoas ficam sabendo.

Quando a substituição termina, os acionamentos voltam a ser dela. A **Linha do tempo de plantões**, as camadas de um agendamento e os feeds de calendário mostram quem tem cada turno coberto.

## Adicionar uma substituição

:::steps
### Abrir as substituições

Para cobrir alguém em um agendamento, abra a página **Substituições** desse agendamento e clique em **Adicionar substituição**. Para cobrir a pessoa em todas as políticas de plantão, vá para **Plantão → Agendamentos → Substituições de usuário**; para cobrir a pessoa em uma só política, vá para a página **Substituições de usuário** dessa política, em **Avançado**. Lá, clique em **Adicionar: Substituição de usuário**.

### Dizer onde ela se aplica

Na página de um agendamento, **Aplica-se a** começa em **Este agendamento**: a substituição muda quem está de plantão nesse agendamento, quaisquer que sejam as políticas que o usem, e em nenhum outro. Escolha **Todas as políticas** para alguém que está totalmente ausente ou, para os acionamentos de uma só política, uma das que usam o agendamento. Uma página **Substituições de usuário** não pergunta nada: as substituições dela valem para todas as políticas, ou para a política em que você está.

### Dizer quem está ausente

**Quem está ausente?** começa com você, porque registrar a própria folga é o caso mais comum. Escolha outra pessoa para organizar a cobertura dela.

### Dizer quem cobre

Deixe **Quem cobre?** em **Próxima pessoa da rotação** para pular a pessoa, ou escolha o colega que fica com todos os acionamentos dela. A pessoa ausente não é oferecida.

### Definir o horário

**Começa** é agora, a menos que você escolha outro horário. Defina **Termina** para quando a pessoa voltar: precisa ser depois do início. Clique em **Adicionar: Substituição de usuário**.
:::

Cada substituição é uma linha: **Ausente**, **Coberto por**, **Começa** e **Termina**, que podem ser filtradas pelo início e pelo fim. **Coberto por** mostra **Próxima pessoa da rotação** quando a pessoa é pulada. A página **Substituições** de um agendamento lista todas as substituições que mudam quem está de plantão nele, e **Aplica-se a** diz para qual agendamento ou política cada uma vale, e o que mais ela muda.

## Editar uma substituição

Clique em **Editar** na linha de uma substituição, na página **Substituições** de um agendamento, em qualquer uma das páginas **Substituições de usuário** ou na lista de substituições de usuário da página **Camadas** de um agendamento. O formulário abre com a substituição como foi salva: altere-a e clique em **Salvar alterações**.

- **Quem cobre?** pode mudar até a substituição terminar. Volte para **Próxima pessoa da rotação** para pular a pessoa em vez disso.
- **Começa** pode ser movido até a substituição começar, e depois fica como está. **Termina** pode ser movido até a substituição terminar: para encerrá-la agora, use **Encerrar agora**. Nenhum dos dois pode ser movido para o passado.
- **Quem está ausente?** não pode mudar, nem onde a substituição se aplica. Para mudar um ou outro, adicione uma nova substituição.

Uma substituição que já terminou não pode ser alterada: o **Editar** dela fica bloqueado e diz por quê. O aplicativo móvel do OneUptime edita substituições com as mesmas regras.

## Encerrar uma substituição antes

Para trazer alguém de volta antes de a substituição terminar, clique em **Encerrar agora**: no menu da linha da substituição, na página **Substituições** de um agendamento ou em qualquer uma das páginas **Substituições de usuário**, ao lado dela na lista de substituições de usuário da página **Camadas** de um agendamento, ou abaixo de **Termina** no formulário de edição dela. Ele pergunta antes e diz o que acontece com o tempo restante: quem cobre deixa de cobrir a pessoa, ou a pessoa deixa de ser pulada, e a partir daí os acionamentos voltam a ser dela. A substituição então termina na hora.

**Encerrar agora** só é oferecido enquanto uma substituição está em andamento: uma que ainda não começou não tem o que encerrar, então exclua-a. O aplicativo móvel encerra da mesma forma uma substituição em andamento.

## Um agendamento, uma política ou todas

| Adicionada em | Cartão | Vale para |
| --- | --- | --- |
| **Substituições** de um agendamento | **Substituições** | Só esse agendamento, quaisquer que sejam as políticas que o usem |
| **Plantão → Agendamentos → Substituições de usuário** | **Substituições de usuário globais** | Todas as políticas de plantão do projeto, em todos os agendamentos |
| **Substituições de usuário** de uma política | **Substituições de usuário da política de plantão** | Só essa política, em todos os agendamentos que ela usa |

Uma substituição em um agendamento fica vinculada a esse agendamento: toda política que usa o agendamento, agora ou depois, segue a substituição. Ela só muda quem está de plantão ali, então uma regra que nomeia a pessoa ausente diretamente, ou por meio de uma equipe, ainda a aciona. Para cobrir um só turno em um só agendamento, adicione a substituição ali: a substituição da própria política muda todos os agendamentos que a política usa.

Duas substituições da mesma pessoa não podem se sobrepor no mesmo agendamento, nem na mesma política, nem quando as duas são globais. O formulário, e **Pular até…** nas camadas de um agendamento, avisam ao lado dos horários assim que eles são escolhidos, com **Editar essa substituição** para alterar aquela em vez disso. Uma pode terminar quando a próxima começa.

Uma substituição mais específica pode se sobrepor a uma mais ampla, e vale a mais específica enquanto as duas se aplicam: primeiro a do agendamento, depois, para um acionamento de uma política, a dessa política, depois uma global. O formulário avisa. Um acionamento enviado sem política, de um workflow ou do chat, não segue as substituições de nenhuma política.

As substituições que já se sobrepunham antes desta regra ficam como estão. As duas recebem a marca **Sobreposição**, que diz qual vale: a que indica quem cobre antes de um pulo, depois a que começa primeiro, depois a que foi adicionada primeiro. Qualquer uma das duas ainda pode ser encurtada, ou encerrada com **Encerrar agora**: só uma alteração que acrescenta tempo está sujeita à regra.

## Outras formas de adicionar uma

- A partir de um agendamento: na página **Camadas** de um agendamento, expanda uma camada e clique em **Pular até…** ao lado de uma pessoa. Abre o mesmo formulário para esse agendamento, com ela ausente e a rotação cobrindo. Veja [Quando alguém está ausente](/docs/on-call/schedules#quando-alguém-está-ausente).
- A partir dos seus próximos turnos: **Obter cobertura** em um dos seus turnos, em **Configurações do usuário → Perfil e calendário → Feed de calendário**, abre o formulário no agendamento desse turno, com você ausente nos horários dele, de modo que só falta **Quem cobre?**. Veja [Próximos turnos e cobertura](/docs/on-call/calendar-feeds#próximos-turnos-e-cobertura).

Quando alguém sai do projeto, cada substituição que nomeia essa pessoa e que ainda não terminou é excluída, dos dois lados.

## Quem pode adicionar substituições

**Proprietário do projeto**, **Administrador do projeto**, **Membro do projeto**, **Administrador de plantão** e **Membro de plantão** podem adicionar, editar e excluir substituições; **Visualizador** e **Visualizador de plantão** podem vê-las. Em uma função personalizada, as permissões são **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** e **Read On-Call Policy User Override**. Na **Linha do tempo de plantões**, só quem pode ler substituições vê de quem é o turno coberto.

Uma substituição em um agendamento ou em uma política segue o escopo desse agendamento ou dessa política. Dê a uma equipe **Membro de plantão** limitado ao que ela possui, ou ao seu rótulo, e seus membros adicionam, editam e excluem substituições só nesses agendamentos e políticas. Uma substituição global se aplica a todas as políticas, inclusive às de outra equipe, então adicioná-la, editá-la ou excluí-la exige a permissão de substituições no projeto inteiro. Com uma mais restrita, **Adicionar: Substituição de usuário**, **Editar**, **Encerrar agora** e **Excluir** em **Plantão → Agendamentos → Substituições de usuário** ficam bloqueados e dizem por quê. A página **Substituições** de um agendamento, **Pular até…** nas camadas dele, **Obter cobertura** nos seus próximos turnos e a cobertura do app para celular oferecem só aquilo em que você pode adicionar substituições: o agendamento ou as políticas que o usam. Onde você não pode em nenhum deles, ficam bloqueados e dizem por quê. O mesmo vale para a API: uma substituição sem `onCallDutyPolicyScheduleId` nem `onCallDutyPolicyId` é recusada para uma permissão limitada a rótulos ou ao que uma equipe possui.

Para deixar uma equipe organizar coberturas só entre as próprias pessoas, dê a ela **Manage On-Call Policy User Overrides for Own Team**, diretamente ou por uma função personalizada. Os membros dela só adicionam, editam e excluem substituições quando a pessoa ausente e a pessoa que cobre estão, cada uma, em uma das equipes deles que recebeu essa permissão; as outras equipes deles não contam. **Quem está ausente?** e **Quem cobre?** listam só as pessoas dessas equipes e dizem por quê, e **Editar**, **Encerrar agora** e **Excluir** ficam bloqueados, dizendo por quê, numa substituição que cita qualquer outra pessoa. **Pular até…** nas camadas de um agendamento fica bloqueado ao lado de qualquer outra pessoa, dizendo por quê, e o aplicativo móvel lista e bloqueia do mesmo jeito. Para ver as substituições, eles ainda precisam de **Read On-Call Policy User Override**, ou de uma função que a tenha, como **Visualizador de plantão**. A API, o Terraform e o aplicativo móvel seguem a mesma regra; uma chave de API, que não está em nenhuma equipe, não alcança ninguém com ela. Quem também tem **Membro de plantão**, ou outra permissão que alcança todos, não fica limitado por ela.

No OneUptime Cloud, as substituições de usuário precisam do plano **Growth**.

## API

As substituições de usuário são o recurso `/api/on-call-duty-policy-user-override`:

| Campo | O que guarda |
| --- | --- |
| `overrideUserId` | A pessoa ausente. Obrigatório. |
| `routeAlertsToUserId` | A pessoa que cobre. Deixe de fora para pular a pessoa no lugar. |
| `startsAt`, `endsAt` | Quando a substituição começa e termina. Os dois são obrigatórios, e o fim vem depois do início. |
| `onCallDutyPolicyScheduleId` | O agendamento a que se aplica, quaisquer que sejam as políticas que o usem. Indique um agendamento ou uma política, não os dois. |
| `onCallDutyPolicyId` | A política a que se aplica. Deixe de fora tanto o agendamento quanto a política para uma substituição global. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

Uma substituição em que a pessoa ausente e quem cobre são a mesma pessoa é recusada, assim como uma que termina antes de começar, ou que indica ao mesmo tempo um agendamento e uma política. O mesmo vale para uma que se sobrepõe a outra substituição da mesma pessoa no mesmo agendamento, na mesma política, ou quando as duas são globais: a recusa nomeia aquela com que ela se sobrepõe.

Uma substituição em um agendamento não tem `onCallDutyPolicyId`, assim como uma global. Para listar só as globais, peça as que não têm nem `onCallDutyPolicyId` nem `onCallDutyPolicyScheduleId`.

Para alterar uma substituição, envie `PUT /api/on-call-duty-policy-user-override/<override-id>` com os campos a mudar em `data`: `routeAlertsToUserId` (`null` para pular a pessoa em vez disso), `startsAt` e `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` e `onCallDutyPolicyId` não podem mudar. Uma substituição que já terminou não pode ser alterada, nem o início de uma que já começou, e um horário alterado não pode ser movido para o passado.

Para encerrar uma substituição em andamento, envie `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Ela termina pelo relógio do servidor, e a resposta traz o novo `endsAt` dela. Uma que ainda não começou, ou que já terminou, é recusada.

## Solução de problemas

:::details A pessoa de férias foi acionada mesmo assim
Confira onde a substituição se aplica. A de um agendamento cobre só os turnos da pessoa nesse agendamento, e a da página **Substituições de usuário** de uma política cobre só essa política, então os demais continuam acionando a pessoa: adicione a substituição em **Plantão → Agendamentos → Substituições de usuário** para cobrir a pessoa em todo lugar. Confira também **Começa** e **Termina**: os horários aparecem no seu fuso horário.
:::

:::details Cobrir alguém em um agendamento mudou outro agendamento também
A substituição estava em uma política, ou era global: nos dois casos, ela muda todos os agendamentos que alcança. Exclua-a, ou encerre-a com **Encerrar agora**, e adicione uma na página **Substituições** do agendamento, onde **Aplica-se a** começa em **Este agendamento**.
:::

:::details Quem cobria também não foi acionado
Essa pessoa é contatada pelo “Como me contatar” e pelos métodos verificados dela. Procure-a em **Plantão → Prontidão** e confira a execução nos **Registros de execução** da política.
:::

:::details Não consigo adicionar uma substituição
É preciso ter uma das funções acima e, no OneUptime Cloud, o plano **Growth**. Uma substituição global exige a função no projeto inteiro: se a função da sua equipe é limitada ao que a equipe possui ou a alguns rótulos, adicione a substituição na página **Substituições** do agendamento, ou na página **Substituições de usuário** da própria política. **Pular até…**, **Obter cobertura** e o app para celular oferecem então só o agendamento e as políticas em que você pode adicionar substituições, e ficam bloqueados onde você não pode em nenhum deles.
:::

:::details Uma substituição não pode ser salva porque se sobrepõe a outra
A pessoa já tem uma substituição em parte desses horários: no mesmo agendamento, na mesma política, ou uma global quando esta também é global. Clique em **Editar essa substituição** abaixo de **Termina** para alterar aquela em vez disso, ou escolha horários que não se sobreponham a ela.
:::

## Próximos passos

:::cards
- [Agendamentos de plantão](/docs/on-call/schedules): Rodízios, camadas e como pular alguém em uma camada.
- [Linha do tempo de plantões](/docs/on-call/schedule-timeline): Ver cada turno coberto em todos os agendamentos.
- [Feeds de calendário](/docs/on-call/calendar-feeds): Obter cobertura para um dos seus próprios turnos.
:::

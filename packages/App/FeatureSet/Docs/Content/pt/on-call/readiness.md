# Prontidão e relatórios

A prontidão responde a uma pergunta antes que um incidente a responda: se algo disparasse agora, cada pessoa que suas políticas de plantão acionam seria mesmo contatada? Ela lista cada destinatário do projeto, diz quem está pronto e quem não está, e permite lembrar as pessoas de terminar a configuração. O relatório **Tempo de plantão do usuário** mostra depois quanto tempo cada pessoa ficou de plantão.

:::cards
- [Como um status é definido](#como-um-status-é-definido): Pronto, Precisa de configuração ou Inacessível, e por quê.
- [A página Prontidão](#a-página-prontidão): Cada destinatário do projeto, em uma lista.
- [Lembrar as pessoas de terminar a configuração](#lembrar-as-pessoas-de-terminar-a-configuração): Um e-mail que diz o que está faltando.
- [Aplicar a sequência padrão](#aplicar-a-sequência-padrão): A sequência padrão do projeto, para as pessoas que você escolher.
- [Tempo de plantão do usuário](#tempo-de-plantão-do-usuário): Quanto tempo cada pessoa ficou de plantão.
:::

## Como um status é definido

```mermaid title="Como o status de um destinatário é definido"
flowchart TB
    who["Alguém que uma política<br/>pode acionar"] --> member{"Membro do<br/>projeto?"}
    member -->|"Não"| unreachable["Inacessível"]
    member -->|"Sim"| usable{"Um método verificado<br/>em um canal ativo?"}
    usable -->|"Não"| unreachable
    usable -->|"Sim"| delivered{"Os últimos acionamentos<br/>foram entregues?"}
    delivered -->|"Em nenhum método"| unreachable
    delivered -->|"Não em um dos métodos"| setup
    delivered -->|"Sim"| rules{"Uma regra que funcione<br/>para cada gravidade?"}
    rules -->|"Não"| setup["Precisa de configuração"]
    rules -->|"Sim"| ready["Pronto"]
```

Um destinatário é qualquer pessoa que uma política de plantão pode acionar: alguém nomeado em uma regra de escalonamento, um membro de uma equipe que uma regra aciona, alguém em uma camada de um agendamento que uma regra aciona, e quem cobre em uma substituição de usuário que ainda não terminou. Um agendamento que nenhuma política aciona não adiciona ninguém.

| Status | O que significa |
| --- | --- |
| **Pronto** | A pessoa tem um método verificado em um canal que o projeto ligou, e uma regra que funciona para cada gravidade, em cada aba das suas regras de plantão. |
| **Precisa de configuração** | A pessoa pode ser contatada, mas algumas gravidades não têm nenhuma regra que funcione, ou os últimos acionamentos enviados a um dos métodos dela não foram entregues. A linha conta as lacunas, ou diz **Não entregue**. |
| **Inacessível** | Nada chega à pessoa: nenhum método verificado, cada método verificado está em um canal que o projeto desligou ou os últimos acionamentos dele não foram entregues, ou ela não é membro do projeto. |

Uma lacuna é uma gravidade sem regra, na aba de incidentes, episódios de incidentes, alertas ou episódios de alertas. Uma gravidade também é uma lacuna enquanto nenhuma das suas regras puder acionar a pessoa: cada uma usa um canal que está desligado, ou vai para um dispositivo que não recebe mais notificações. **Cobertura** na linha da pessoa diz então qual é o canal e quem pode ligá-lo. Uma regra assim ao lado de outra que funciona não é uma lacuna. Uma regra que desliga uma gravidade de propósito não é uma lacuna. Um acionamento que encontra uma lacuna ainda chega à pessoa pelos métodos verificados dela, a menos que o projeto tenha desligado essa alternativa: veja [Quando nenhuma regra corresponde](/docs/notifications/index#quando-nenhuma-regra-corresponde).

A Prontidão também olha o que aconteceu com os últimos acionamentos enviados a cada número de SMS e de WhatsApp. Quando os últimos 3 dos últimos 30 dias falharam todos por um motivo que é do número, como o erro 30003 do Twilio (o telefone está desligado ou fora de alcance), 30005 (o número é desconhecido) ou 21610 (a pessoa respondeu STOP), esse número deixa de contar como um meio de alcançá-la. **Cobertura** na linha dela o marca como **Não entregue**, e diz por quê, com o código de erro. Os acionamentos continuam sendo enviados a ele, e o próximo que for entregue faz com que ele volte a contar. Uma falha que não é do número, como uma da sua conta do Twilio, não conta. Chamadas e notificações push não são julgadas dessa forma.

Os endereços de e-mail são julgados da mesma forma, pelos e-mails devolvidos. Quando os últimos 3 enviados a um endereço nos últimos 30 dias foram todos devolvidos por um motivo que é do endereço, como o erro SMTP 550 5.1.1 (a caixa de correio não existe) ou 550 5.2.1 (a caixa de correio está desativada), esse endereço deixa de contar como um meio de alcançar a pessoa, e **Cobertura** o marca como **Não entregue**, com o código de erro. Os acionamentos continuam sendo enviados a ele, e o próximo que não for devolvido faz com que ele volte a contar. Uma devolução por qualquer outro motivo, como um e-mail recusado como spam, não conta. Só o serviço de e-mail do próprio servidor informa as devoluções, depois de configurado para isso: consulte [Ler devoluções e denúncias de spam](/docs/emails/email-providers#ler-devoluções-e-denúncias-de-spam). Um e-mail enviado pelo servidor SMTP próprio de um projeto nunca é informado, então ele conta como entregue.

Quando o projeto pede um método por telefone a todos de plantão, em **Telefone para quem está de plantão**, um destinatário sem um número verificado de SMS, chamada telefônica ou WhatsApp também é marcado com **Sem método por telefone**, seja qual for o status, e Saúde da configuração o cita. Ninguém fica bloqueado: um acionamento ainda chega a ele pelos métodos que tem.

Onde um servidor auto-hospedado envia acionamentos a um número de SMS ou de chamada telefônica adicionado por um administrador antes de ele ser verificado, Prontidão conta esse número como um método verificado, e **Aplicar sequência padrão** também: veja [Verifique os números de telefone dos membros da equipe](/docs/self-hosted/twilio-integration#5-verifique-os-números-de-telefone-dos-membros-da-equipe).

## A página Prontidão

Abra **Plantão → Prontidão**. O cartão **Prontidão do plantão** lista cada pessoa que uma política de plantão do projeto pode alcançar, primeiro as que precisam de algo. Qualquer pessoa do projeto pode abri-lo.

Acima da lista, os blocos contam **Destinatários**, **Pronto**, **Precisa de configuração** e **Inacessível**. Clique em **Pronto**, **Precisa de configuração** ou **Inacessível** para listar só esses destinatários, e clique de novo para listar todos.

| Coluna | O que mostra |
| --- | --- |
| **Destinatário** | A pessoa, com o endereço de e-mail dela. |
| **Status** | **Pronto**, **Inacessível**, quantas lacunas a pessoa tem, ou **Não entregue**. |
| **Canais** | Um segmento por canal: cheio para um método verificado, vazado para um ainda não verificado. |
| **Cobertura** | Quantas gravidades têm regra, em cada aba, do total. |
| **Alcançado via** | Como as políticas chegam à pessoa: cada equipe que a aciona por meio de uma regra de escalonamento, pelo nome, ou **Direto**, **Agendamento** ou **Substituição**. |

**Cobertura** em uma linha mostra os métodos de notificação da pessoa, por que ela tem o status dela e uma grade de cada gravidade com ou sem regra. O funil filtra a lista por **Destinatário**, **Status**, **Equipe** ou **Alcançado via**. A resposta pode ter um minuto: **Atualizar** a calcula de novo.

## Lembrar as pessoas de terminar a configuração

Só a própria pessoa pode adicionar e verificar seus métodos de notificação e suas regras, então a solução é pedir a ela.

:::steps
1. Na página Prontidão, marque os destinatários que quer lembrar. Um destinatário pronto só é lembrado quando está marcado com **Sem método por telefone**: não há mais nada para lembrá-lo.
2. Clique em **Enviar lembrete de configuração**. A confirmação nomeia cada pessoa que vai receber o e-mail.
3. Confirme. Cada pessoa recebe um e-mail que diz o que falta na própria configuração, com um link para a página que resolve isso.
:::

Depois, um aviso diz quantos lembretes foram enviados, ignorados ou falharam, e por quê para cada um que não foi enviado. Ninguém recebe mais de um lembrete a cada 24 horas, e um envio lembra no máximo 250 pessoas. Enviar lembretes exige **Proprietário do projeto**, **Administrador do projeto** ou **Administrador de plantão**, ou **Edit On-Call Policy** em uma função personalizada.

## Aplicar a sequência padrão

Quando o projeto tem uma sequência padrão (veja [A sequência padrão](/docs/notifications/on-call-rules#a-sequência-padrão)), você pode dá-la a pessoas que já têm regras próprias.

:::steps
1. Na página Prontidão, marque os destinatários.
2. Clique em **Aplicar sequência padrão**. A confirmação mostra a sequência e cita todas as pessoas que ela muda.
3. Confirme. As regras de cada pessoa para cada gravidade são substituídas pela sequência, nos métodos que ela verificou.
:::

Uma forma que alguém não verificou fica de fora, e a pessoa mantém as próprias etapas no lugar dela; quem não verificou nenhuma das formas da sequência fica como estava. Depois, um aviso diz para cada pessoa o que foi aplicado ou por que não, por canal: os números e endereços de ninguém são mostrados. Cada pessoa cujas regras mudaram recebe um e-mail, e cada mudança fica no log de auditoria do projeto. Aplicá-la exige **Proprietário do projeto** ou **Administrador do projeto**, ou **Edit User Notification Rules** em uma função personalizada.

## A prontidão em outras páginas

- Na **Visão geral** de uma política, **Prontidão dos destinatários** lista cada pessoa que essa política pode acionar e que precisa de atenção, e **Verificar de novo** lê tudo de novo. A sua própria linha tem um botão para a página que resolve o problema; a de outra pessoa abre um e-mail para ela no seu próprio programa de e-mail, com a solução nele.
- Nas **Regras de escalonamento** de uma política, um nível cujos destinatários não podem ser todos acionados diz isso no seu cartão. Veja [O resumo do escalonamento](/docs/on-call/escalation-rules#o-resumo-do-escalonamento).
- Em **Usuários**, abra um membro e depois **Prontidão** na seção **Plantão**: o status, os métodos e a grade de cobertura da pessoa.
- Para a sua própria configuração, **Configurações do usuário → Lista de configuração** guia você. Veja [A lista de configuração](/docs/notifications/index#a-lista-de-configuração).
- Quem está em uma política e não concluiu a própria configuração vê **Conclua a configuração das suas notificações** no sino no topo de cada página, que abre a sua lista de configuração.

## O e-mail semanal de prontidão

Uma vez por semana, o OneUptime verifica cada projeto que tem uma política de plantão. Quando alguém nele está **Inacessível** ou **Precisa de configuração**, os Proprietários do projeto recebem um e-mail que lista essas pessoas em grupos, quem não pode ser acionado de jeito nenhum, quem pode ser contatado com lacunas, e quem pode ser contatado mas teve os últimos acionamentos a um dos métodos não entregues, até 20 nomes cada, com um link para a página Prontidão.

Uma semana em que todos estão prontos não envia nada, então o e-mail sempre significa que há algo a corrigir. Quando alguém não pode ser acionado de jeito nenhum, o assunto começa com `[Action Required]`.

## Tempo de plantão do usuário

**Plantão → Relatórios → Tempo de plantão do usuário** mostra quanto tempo cada pessoa ficou de plantão, em um período que você escolhe: **Último mês** de início.

| Coluna | O que mostra |
| --- | --- |
| **Usuário** | A pessoa. |
| **Tempo em que o usuário esteve de plantão** | O tempo de plantão dela no período, em horas e minutos. |

O tempo é registrado conforme as pessoas entram e saem do plantão: a partir do momento em que um agendamento que uma regra aciona passa um turno para elas, ou em que são adicionadas a uma regra diretamente ou por meio de uma equipe, até a passagem de turno ou até serem removidas. O plantão por duas políticas ao mesmo tempo conta uma única vez, e o tempo ainda em andamento conta até agora.

A **Linha do tempo de plantões** e os feeds de calendário mostram os turnos passados conforme a rotação está configurada hoje. Este relatório é gravado à medida que as coisas acontecem, então use-o para revisões de equidade e para o pagamento do plantão.

> [!NOTE]
> No OneUptime Cloud, o relatório precisa do plano **Growth**, e o tempo que terminou há mais de 200 dias é excluído. Uma instalação auto-hospedada guarda tudo.

## Solução de problemas

:::details Alguém está inacessível, mas tem um número de telefone verificado
Talvez todos os métodos dessa pessoa estejam em canais que o projeto desligou: SMS, ligações, WhatsApp e Telegram começam desligados em um projeto novo. Veja [Ative um canal para o seu projeto](/docs/notifications/notification-methods#ative-um-canal-para-o-seu-projeto).

Ou os últimos acionamentos enviados ao número não foram entregues: **Cobertura** na linha da pessoa diz isso, com o código de erro. O número pode ter mudado de dono, o telefone pode estar desligado, ou a pessoa pode ter respondido STOP. Peça a ela que o verifique em **Configurações do usuário → Métodos de notificação**, ou que adicione outro método. O próximo acionamento entregue a ele faz com que ele volte a contar.
:::

:::details Alguém não aparece na lista
A lista só tem pessoas que uma política de plantão pode acionar. Ficam de fora um membro de equipe que não aceitou o convite, alguém em um agendamento que nenhuma política aciona e quem cobria em uma substituição que já terminou.
:::

:::details Os proprietários nunca recebem o e-mail semanal
Ele só é enviado em uma semana em que alguém está **Inacessível** ou **Precisa de configuração**, e só para os Proprietários do projeto.
:::

## Próximos passos

:::cards
- [Como o OneUptime chega até você](/docs/notifications/index): Os métodos, as regras e a alternativa por trás de cada status.
- [Métodos de notificação](/docs/notifications/notification-methods): Adicionar e verificar as formas como o OneUptime contata alguém.
- [Como me contatar](/docs/notifications/on-call-rules): Fechar as lacunas, gravidade por gravidade.
:::

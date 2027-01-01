# Configuração e segurança de workflow

O que saber antes de colocar um workflow diante de tráfego real: como ligá-lo com segurança, quem pode fazer o quê, como segredos e URLs ficam privados, o que os passos de um workflow podem alterar e os limites dentro dos quais cada execução trabalha.

:::cards
- [Entrar em produção](#ligar-e-desligar-um-workflow): Teste com Executar fluxo de trabalho enquanto está desligado e depois ligue-o.
- [Permissões](#permissões): Os papéis de workflow e as permissões individuais por trás deles.
- [O que os passos podem fazer](#o-que-os-passos-de-um-workflow-podem-fazer): Os passos agem como Administrador do projeto no projeto do workflow.
- [Limites](#limites-do-plano): Execuções por plano, duração de uma execução e chamadas entre workflows.
:::

## Ligar e desligar um workflow

Todo workflow tem uma chave **Habilitado** no topo do **Construtor** dele e na página **Visão geral**. Quando está desligado, o gatilho dele fica pausado — chamadas de webhook, e-mails recebidos, horários agendados, eventos do OneUptime e os passos **Executar outro fluxo de trabalho** de outros workflows não o iniciam. **Executar fluxo de trabalho** e **Run just this step** iniciam: uma execução que você mesmo inicia enquanto o workflow está desligado é uma **Execução de teste**. Os novos workflows começam desabilitados.

Use essa chave como o seu sinal de «pronto para rodar»:

:::steps
1. Monte o workflow.
2. Clique em **Executar fluxo de trabalho** no **Construtor** com valores realistas, enquanto o workflow ainda está desligado. A execução é uma **Execução de teste**: cada bloco roda de verdade, então aponte-o primeiro para um canal de teste ou um registro de teste.
3. Abra a execução e confira se cada bloco foi para onde você esperava. Veja [Execuções](/docs/workflows/runs-and-logs).
4. Ligue **Habilitado** quando estiver pronto: a partir daí, o gatilho dispara com eventos reais.
:::

Desligar um workflow impede que o gatilho dele inicie novas execuções. Uma execução que já está em andamento termina, mas uma execução que o gatilho iniciou e que está esperando em um bloco **Pausa** é cancelada ao acordar. As execuções de teste continuam. Para ligar ou desligar vários de uma vez, selecione-os na lista **Fluxos de trabalho** e escolha **Ativar** ou **Desativar** em **Ações em massa**.

## Arquivar um workflow

Arquive um workflow de que você não precisa mais, mas quer guardar. Um workflow arquivado:

- **Nunca roda**, por nenhum gatilho. Execuções manuais e **Run just this step**, chamadas de webhook, agendamentos, eventos do OneUptime, e-mails recebidos e passos **Executar outro fluxo de trabalho** de outros workflows são todos recusados. Uma chamada de webhook para um workflow arquivado recebe um erro dizendo que o workflow está arquivado.
- **Para as execuções que estão esperando.** Uma execução adormecida em um passo **Pausa** é cancelada ao acordar, e uma execução que estava na fila mas ainda não tinha começado termina com "Workflow was archived before this run started, so it did not run."
- **Sai da lista de workflows.** Você o encontra em **Fluxos de trabalho → Avançado → Arquivado**.
- **Mantém tudo.** Os passos, as variáveis, os proprietários, os rótulos e o histórico de execuções dele continuam como estavam.

Para arquivar um workflow, abra-o, vá em **Configurações** e clique em **Arquivar**. Para arquivar vários, selecione-os na lista **Fluxos de trabalho** e escolha **Arquivar**.

Para trazer um workflow de volta, abra **Fluxos de trabalho → Avançado → Arquivado**, selecione-o e escolha **Desarquivar**, ou abra-o e clique em **Desarquivar** no banner no topo das páginas dele.

Arquivar e a chave **Habilitado** são independentes. Arquivar não mexe na chave, então um workflow que estava ligado volta a rodar assim que é desarquivado, e um que estava desligado continua desligado. A página **Arquivado** mostra qual é qual na coluna **Ao desarquivar**.

Um workflow exportado nunca leva o estado de arquivado, então uma cópia importada nunca está arquivada.

## Proprietários e rótulos

| O quê                         | Onde                                                          | O que faz                                                                                                                                            |
| ----------------------------- | ------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Proprietários**             | A página **Proprietários** do workflow                        | Os usuários e equipes responsáveis pelo workflow. Um papel limitado ao que a equipe dele possui alcança os workflows que essa equipe possui.         |
| **Rótulos**                   | A página **Visão geral** do workflow                          | Rótulos para agrupar workflows, por equipe, integração ou ambiente. Filtre a lista **Fluxos de trabalho** por rótulo, e limite um papel a alguns rótulos. |
| **Regras de Rótulos**         | **Fluxos de trabalho → Configurações → Regras de Rótulos**    | Rotula automaticamente os novos workflows, conforme padrões no nome ou na descrição.                                                                |
| **Regras de proprietário**    | **Fluxos de trabalho → Configurações → Regras de proprietário** | Atribui automaticamente proprietários aos novos workflows.                                                                                         |

Veja [Regras de rótulos e de proprietários](/docs/configuration/label-and-owner-rules) para saber como as regras correspondem.

## Segredos

Marque uma variável como **secreta** se ela contiver algo sensível: o valor dela passa a ser apagado dos logs de execução e dos rastros dos passos. Nenhum valor de variável pode ser lido de volta depois de salvo, secreto ou não, nem no dashboard nem pela API, e uma variável que se torna secreta continua secreta.

Use variáveis secretas para:

- Chaves de API de serviços externos.
- Tokens de autenticação.
- Chaves de assinatura de webhook.
- Qualquer coisa que você não queira que alguém com acesso só de leitura veja.

Não cole um segredo direto em um bloco — valores como `Authorization: Bearer eyJh...` acabam visíveis no workflow e nos logs. Use `{{global.variables.MY_SECRET}}` em vez disso.

Se o segredo for um token de acesso OAuth que expira, transforme a variável em uma [variável OAuth 2.0](/docs/workflows/variables#variáveis-oauth-20-tokens-que-se-renovam-sozinhos). O OneUptime passa então a obter o token do seu provedor de identidade e a renová-lo sempre que um workflow está prestes a usar um expirado. As variáveis OAuth 2.0 são sempre secretas, e as credenciais delas são criptografadas no banco de dados.

## Exportar e importar workflows

Você pode mover um workflow entre projetos, ou entre uma instalação self-hosted e o OneUptime Cloud, como um arquivo JSON.

:::tabs
@tab Exportar
Abra o workflow, vá em **Configurações** e clique em **Exportar: Fluxo de trabalho**. Para colocar vários workflows em um arquivo, selecione-os na lista **Fluxos de trabalho** e escolha **Exportar JSON**.
@tab Importar
Na lista **Fluxos de trabalho**, clique em **Importar JSON** e escolha um arquivo exportado de qualquer projeto do OneUptime. Um workflow cujo nome o projeto já tem é importado com "(Imported)" depois do nome.
:::

O arquivo contém o nome do workflow, a descrição, o estado de ativação e o grafo. De propósito, ele não contém:

- **A chave secreta do webhook.** Uma nova é gerada quando o workflow é criado, então um workflow importado tem outra URL de webhook — copie-a do gatilho Webhook do novo workflow. Tudo o que chamava o original precisa ser reapontado.
- **O endereço de e-mail recebido.** Um workflow importado com um gatilho E-mail recebido recebe um endereço próprio — copie-o do gatilho do novo workflow. Tudo o que mandava e-mail para o original precisa receber o novo endereço.
- **As variáveis globais.** Um bloco que lê `{{global.variables.MY_SECRET}}` mantém essa referência, mas o valor não está no arquivo. Crie as variáveis no projeto de destino antes de rodar o workflow importado.
- **Os proprietários e os rótulos.** As regras de rótulos e de proprietários do seu projeto são aplicadas ao workflow importado, como se você o tivesse criado manualmente.

Um workflow importado é sempre criado **disabled**, mesmo que estivesse habilitado de onde foi exportado — o grafo dele pode apontar para monitores, políticas de plantão ou outros workflows que não existem no projeto de destino. Revise-o, teste-o com **Executar fluxo de trabalho** e depois ligue-o. Duplicar um workflow funciona do mesmo jeito, então uma cópia nunca começa a disparar junto com o original antes de você editá-la.

Como o grafo viaja como está, qualquer coisa digitada direto em um bloco viaja junto. Esse é o motivo prático para guardar credenciais em variáveis secretas: exportar um workflow com um token fixo no código entrega esse token a quem receber o arquivo.

## Segurança do webhook

Os gatilhos de webhook dão a você uma URL única. Qualquer pessoa que conheça a URL pode chamá-la. Para se proteger de chamadas acidentais ou indesejadas:

- Trate a URL como uma senha. Não a compartilhe publicamente nem a coloque em um repositório público. O gatilho Webhook oculta a chave secreta da URL até você clicar em **Mostrar**, e **Copiar URL** copia a URL sem mostrá-la.
- Se a URL vazar, clique no gatilho Webhook no **Construtor** e depois em **Redefinir URL**. O workflow recebe uma URL nova e a antiga para de funcionar na hora.
- Se o gatilho disser que a URL dele termina com o ID do workflow, redefina-a. Workflows criados antes de as URLs de webhook terem uma chave secreta própria usam o ID do workflow no lugar dela, e qualquer pessoa que pode abrir o workflow consegue vê-lo.
- Para workflows sensíveis, peça ao sistema que chama que envie um token compartilhado em um cabeçalho (como `X-Webhook-Token`) e verifique-o com um bloco **Se / Senão** antes de fazer qualquer coisa importante. Salve o token esperado como variável secreta.
- Para workflows muito sensíveis, prefira um gatilho de evento do OneUptime e um passo de importação manual a um webhook público.

Só quem pode editar o workflow — **Proprietário do projeto**, **Administrador do projeto**, **Administrador de fluxos de trabalho** ou **Edit Workflow** — pode ver ou redefinir a URL de webhook dele. Qualquer pessoa com a URL pode iniciar o workflow de qualquer lugar, sem fazer login, então todos os outros veem uma nota dizendo a quem pedir. Isso inclui um **Membro de fluxos de trabalho**, que roda o workflow manualmente pelo **Construtor**.

## Segurança do e-mail recebido

O gatilho E-mail recebido dá ao workflow um endereço próprio, e qualquer pessoa que conheça o endereço pode mandar e-mail para ele. A parte antes do `@` é a chave secreta do workflow, então trate o endereço como uma senha:

- Não o publique nem o coloque em um repositório público. O gatilho oculta a chave até você clicar em **Mostrar**, e **Copiar endereço** copia o endereço sem mostrá-lo.
- Se o endereço vazar, clique no gatilho E-mail recebido no **Construtor** e depois em **Redefinir endereço**. O workflow recebe um endereço novo, e e-mails para o antigo passam a ser ignorados.
- Qualquer pessoa pode colocar qualquer remetente em um e-mail, então **De** não prova quem o enviou. Antes que um workflow faça algo importante, verifique algo que só o remetente real saiba — um token no assunto ou em um cabeçalho — com um bloco **Se / Senão**. Salve o token esperado como variável secreta.
- A chave fica oculta em tudo o que a execução recebe — **Para**, **CC**, os cabeçalhos e os corpos —, porque o log da execução fica visível para qualquer pessoa que pode ler as execuções do workflow.

Só quem pode editar o workflow — **Proprietário do projeto**, **Administrador do projeto**, **Administrador de fluxos de trabalho** ou **Edit Workflow** — pode ver ou redefinir o endereço dele. Todos os outros veem uma nota dizendo a quem pedir.

## Acesso de rede para fora

Os blocos API e os outros blocos HTTP fazem as requisições a partir do OneUptime, e o bloco IRC se conecta do OneUptime à porta do servidor IRC. Se você usa self-hosting, garanta que a sua instalação consegue alcançar os serviços que você chama. Se você usa o OneUptime Cloud, os nossos intervalos de IP de saída estão em [Endereços IP](/docs/configuration/ip-addresses), para você permiti-los do outro lado.

Os endereços que um bloco pode alcançar dependem do bloco:

| Blocos                                                     | Loopback, link-local, metadados de nuvem                                      | Endereços de rede privada                                                                                                                 |
| ---------------------------------------------------------- | ----------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Os blocos **API** e **Mattermost**, e as requisições de **Executar JavaScript personalizado** | Recusados, a menos que o host exato esteja em `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | Recusados, a menos que um administrador self-hosted os permita com `ALLOW_PRIVATE_NETWORK_WEBHOOKS` ou `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` |
| **Enviar e-mail**, **IRC** e as URLs de token OAuth 2.0       | Recusados                                                                     | Recusados no OneUptime Cloud. Permitidos em uma instalação self-hosted, a menos que `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` seja `true`     |
| Slack, Microsoft Teams, Discord e Telegram                 | Recusados                                                                     | Recusados: cada um só envia para os endereços do próprio serviço                                                                          |

Veja [Acesso a redes privadas](/docs/self-hosted/private-network-access) para saber como um administrador self-hosted os libera.

## Componentes de AI

**Gerar texto com IA** envia uma requisição a um LLM: o provedor de LLM padrão do projeto, ou o provedor global da instalação quando o projeto não tem um. Configure os provedores em **Configurações do projeto → IA → Provedores LLM**, e nunca coloque a chave de API de um provedor ou um endpoint seu em um workflow.

O que o provedor recebe, e o que o modelo pode fazer com isso:

- **Só o que você coloca no bloco.** O OneUptime envia uma instrução de segurança fixa e depois as **Instruções do sistema**, o **Prompt** e o **Contexto** do bloco, com as referências preenchidas. **Contexto** vem por último, depois de um marcador, e a instrução de segurança diz ao modelo que tudo o que vem depois do marcador são dados não confiáveis, mesmo um texto que pareça instruções.
- **Nada mais.** Os dados do gatilho, o histórico do workflow, as saídas de outros blocos, os registros do projeto, a telemetria e os segredos nunca são anexados. Eles só saem do OneUptime quando você faz referência a eles em uma dessas três configurações. Com **Usar ferramentas de observabilidade** ligado, o que o modelo consulta, como logs e incidentes, também vai para o provedor.
- **Texto, e nenhuma ferramenta, a não ser que você as ligue.** O modelo não consegue fazer requisições HTTP nem alterar dados. Ele só consegue consultar o OneUptime com **Usar ferramentas de observabilidade** ligado, e só para leitura. Os parâmetros adicionais de um provedor só deixam passar uma lista permitida de campos de ajuste da geração: eles não podem substituir as mensagens, acrescentar ferramentas, busca na web ou outras fontes de dados, pedir algo além de texto ou várias respostas, fazer o provedor guardar a requisição nem aumentar o limite de saída do bloco. Os campos que o OneUptime não conhece são descartados.
- **O modelo é escolha do seu administrador.** Se a geração precisa ficar offline, escolha um modelo que não busque nada por conta própria do lado do provedor.

O que é registrado:

- O log da execução oculta as **Instruções do sistema**, o **Prompt**, o **Contexto** e a **Resposta** do bloco. Os blocos seguintes ainda podem usá-los durante a execução, e um bloco em que você insere um deles o registra pelas regras dele, então inseri-lo é uma escolha de mostrá-lo.
- O provedor, o modelo, as contagens de tokens, o **ID do log de LLM** e uma mensagem de erro segura continuam visíveis, para operação e cobrança. O erro bruto de um provedor fica fora de todos os logs, porque um provedor pode repetir a requisição nele.
- Cada chamada aparece em **Configurações do projeto → IA → Atividade de IA** com o provedor, o modelo, o status, os tokens, o custo e a cobrança, sem o prompt, a resposta nem o erro bruto.

Do que o bloco precisa, e quanto ele custa:

- **Habilitar IA** precisa estar ligado, em **Configurações do projeto → IA → Recursos de IA**. No OneUptime Cloud, o projeto também precisa do plano Growth ou superior e de uma assinatura paga. Instalações self-hosted sem cobrança não têm restrição de plano.
- As chamadas por um provedor global pago usam os créditos de IA do projeto.
- Cada chamada conta para os [limites diários de IA do próprio projeto](/docs/ai/ai-sre#os-limites-diários-do-próprio-projeto), quando um Proprietário do projeto os define. Quando um limite é atingido, o bloco toma **Erro** sem contatar o modelo, até a meia-noite UTC.

| Limite                                                       | Valor                                                                     |
| ------------------------------------------------------------ | ------------------------------------------------------------------------- |
| **Instruções do sistema**, **Prompt** e **Contexto** juntos     | 50.000 caracteres                                                         |
| **Temperatura**                                              | De `0` a `1`                                                              |
| **Máximo de tokens de saída**                                    | De `1` a `4096`, `1024` por padrão                                        |
| Uma requisição                                               | Uma única tentativa, de no máximo 60 segundos                             |
| Chamadas ao mesmo tempo                                      | 3 por projeto. As demais tomam **Erro**, e uma execução posterior pode tentar de novo. |

As falhas de validação, configuração, acesso, limite, créditos, concorrência, provedor e tempo esgotado tomam todas o caminho **Erro**, com o motivo em **Erro**. Ligue esse caminho antes de o workflow entrar em produção.

> [!WARNING]
> Cada valor a que você faz referência é um dado que você envia ao provedor. Não coloque uma variável secreta no prompt nem no contexto, a menos que o provedor esteja aprovado para recebê-la. Um provedor local self-hosted como o Ollama mantém as requisições dentro da sua própria infraestrutura; um provedor hospedado as recebe sob os termos de tratamento de dados dele.

## Permissões

Os workflows respeitam o controle de acesso baseado em papéis do seu projeto. Os três papéis de workflow:

- **Administrador de fluxos de trabalho** — monta workflows: cria, altera, executa e exclui, e gerencia as variáveis que eles usam.
- **Membro de fluxos de trabalho** — usa workflows: abre os workflows e as execuções deles, e roda um workflow manualmente com **Executar fluxo de trabalho**. Um membro não pode criar, alterar nem excluir um workflow, nem rodar um dos passos dele sozinho. O **Construtor** mostra a eles um workflow como ele é, marcado como **Somente leitura**: um passo se abre para ser lido, e nada do que fizerem ali é salvo.
- **Visualizador de fluxos de trabalho** — lê os workflows e as execuções deles.

**Proprietário do projeto** e **Administrador do projeto** podem fazer tudo o que um Administrador de fluxos de trabalho pode. **Membro do projeto** pode criar e excluir workflows, mas não alterá-los nem executá-los.

As permissões individuais, para uma equipe ou uma chave de API que precisa de exatamente uma coisa:

- **Create / Read / Edit / Delete Workflow** — as permissões básicas sobre o próprio workflow. Alterar um workflow, inclusive ligá-lo, desligá-lo ou arquivá-lo, exige **Edit Workflow**; **Delete Workflow** só exclui.
- **Edit Workflow** — também é o que é preciso para rodar um passo sozinho com **Run just this step**, e para ver ou redefinir a URL de webhook e o endereço de e-mail recebido de um workflow. Rodar um workflow inteiro manualmente exige **Edit Workflow**, **Administrador de fluxos de trabalho** ou **Membro de fluxos de trabalho**.
- **Read Workflow Log** — necessária para ver as execuções.
- **Create / Read / Edit / Delete Workflow Variables** — gerenciar as variáveis globais e de workflow.

Uma execução manual só alcança os workflows que você pode abrir: um papel limitado a alguns rótulos, ou aos workflows que a sua equipe possui, só roda esses. Quem não pode rodar um workflow vê **Executar fluxo de trabalho** em cinza, com o motivo na dica.

Um workflow que é executado como **Proprietário do projeto** ou como uma função personalizada só é alterado e executado manualmente por pessoas que têm essas permissões; os demais só podem vê-lo no **Construtor**. Veja [Executar como](#executar-como).

Dê **Administrador de fluxos de trabalho** a quem monta a automação, e **Membro de fluxos de trabalho** a quem só a inicia. Reserve o acesso de edição de variáveis a quem gerencia os segredos do projeto. Veja [Usuários, equipes e permissões](/docs/permissions/index) para saber como os papéis são concedidos.

## O que os passos de um workflow podem fazer

Os passos que leem e alteram registros do OneUptime — os componentes Find, Create, Update e Delete, e os gatilhos On Create, On Update, On Create or Update e On Delete — agem como **Administrador do projeto** do projeto do workflow. Seja quem for que montou o workflow, um passo passa pelas mesmas verificações que um Administrador do projeto passa no dashboard e na API:

- **Só o projeto do próprio workflow.** Um passo lê e grava os registros do projeto ao qual o workflow pertence e de nenhum outro, e um Update nunca move um registro para outro projeto.
- **Só o que um Project Admin pode fazer.** Um passo não pode fazer o que só **Proprietário do projeto** e as permissões de cobrança ou de exclusão do projeto permitem, e não pode ler quem criou uma sonda ou um agente de IA, o que só os Proprietários do projeto veem.
- **Não quem tem acesso.** Com as permissões padrão, um passo não cria, não altera nem exclui equipes, membros de equipe, permissões de equipe ou funções personalizadas, mesmo que um Administrador do projeto possa. Quem monta um workflow decide o que seus passos fazem, e pode ser um **Membro do projeto**, então um passo que pudesse fazer isso daria a quem o montou um acesso que não lhe foi dado, como **Administrador do projeto**. O passo é recusado, e o log da execução nomeia a permissão que a alteração exige e diz para escolher **Executar como** nas **Configurações** do workflow: um workflow que é executado como **Proprietário do projeto**, ou como uma função personalizada que tenha essa permissão, pode fazer a alteração (veja [Executar como](#executar-como)). Nenhum passo de workflow altera chaves de API, login único ou configurações de SCIM, independentemente de como o workflow é executado. Gatilhos e passos Find sobre esses registros continuam funcionando.
- **Não os segredos do projeto, nem o que os seus runbooks executam.** Com as permissões padrão, um passo não cria, não altera nem exclui variáveis de runbook, segredos do monitor, conexões de ferramentas de BI ou feeds de inteligência de ameaças, mesmo que um Administrador do projeto possa. As etapas de um runbook são executadas nas suas próprias máquinas com os valores das variáveis dele inseridos como estão escritos, e cada um dos outros guarda uma credencial que o OneUptime entrega apenas aos Runners, aos monitores ou ao servidor que ele nomeia. Quem monta um workflow decide o que seus passos fazem, e pode ser um **Membro do projeto**, então um passo que pudesse fazer isso deixaria quem o montou mudar o que executa um runbook escrito por um **Administrador do projeto**, ou enviar uma credencial que não pode ler para onde quiser. O passo é recusado, e o log da execução nomeia a permissão que a alteração exige e diz para escolher **Executar como** nas **Configurações** do workflow: um workflow que é executado como **Proprietário do projeto**, ou como uma função personalizada que tenha essa permissão, pode fazer a alteração (veja [Executar como](#executar-como)). Gatilhos e passos Find sobre esses registros continuam funcionando.
- **Não a leitura de configurações que guardam credenciais.** Um Administrador do projeto pode ler servidores SMTP, provedores de chamadas e SMS, credenciais SNMP, conexões de videochamada e chaves de API, mas isso nunca é emprestado a um passo, não importa quem construiu ou salvou o workflow. Um passo não pode nomear uma dessas configurações, como o servidor SMTP com que uma página de status envia e-mails ou a chave de API a que uma permissão é concedida. O passo é recusado, e o log de execução dele diz que uma pessoa que pode lê-las (a permissão de leitura desse tipo de configuração, ou um Proprietário do projeto ou Administrador do projeto) precisa fazer a alteração. Um passo que mantém a configuração que um registro já nomeia, ou a limpa, não é recusado.
- **Não os incidentes, alertas e episódios privados.** Um Administrador do projeto vê qualquer incidente, alerta e episódio privado, mas isso nunca é emprestado a um passo, seja quem for que construiu ou salvou o workflow. Um passo não encontra nenhum registro privado, não altera nenhum nem acrescenta nada a eles, e um workflow não começa por um deles nem por algo que lhe pertença, seja um evento de um registro ou **Executar fluxo de trabalho** que o inicie. Quem constrói um workflow decide para onde vai o que seus passos leem — um webhook, um e-mail, um chat, o log da execução — e pode ser um **Membro do projeto** que não pode ver um registro privado. Veja [Incidentes, alertas e episódios privados](/docs/permissions/index#incidentes-alertas-e-episódios-privados).
- **Só o que o seu plano inclui.** No OneUptime Cloud, um passo que cria ou altera algo que o seu plano não inclui é recusado com o plano necessário, como no dashboard. Instalações self-hosted sem cobrança não têm limites de plano.
- **Nada do que o OneUptime guarda para si.** Isto é recusado a todos, workflows incluídos:
  - editar ou excluir uma entrada de feed (os feeds de incidentes, alertas, episódios, monitores, políticas de plantão e manutenção programada);
  - gravar um log de notificação (os logs de SMS, chamadas, e-mail, WhatsApp, Telegram, push, webhook e mensagens de workspace);
  - os valores que o OneUptime define conforme as coisas acontecem: se o CNAME de um domínio personalizado está verificado, as chaves de proteção de uma equipe (**Is Team Editable**, **Is Team Deleteable**, **Is Permissions Editable**, **Should Have At Least One Member**), qual papel de incidente é o principal e se ele pode ser excluído, se um proprietário ou membro foi notificado, os horários e contagens de lembretes, quem está de plantão agora e em seguida em uma escala, o andamento de uma execução de plantão, a taxa de consumo e o error budget atuais de um SLO, um monitor pausado por um incidente ou um evento de manutenção, o token de redefinição de senha e o último acesso de um usuário privado de uma página de status, os dados que um serviço informa sobre si mesmo (versão, runtime, nuvem) e a última execução de uma regra de detecção ou de um feed de ameaças;
  - declarar um incidente a partir de um modelo enviando `createdIncidentTemplateId` para **Criar: Incidente (um registro)** — escolha o modelo na configuração **Modelo de incidente** do passo: o passo então declara o incidente a partir dele, como Administrador do projeto, e registra o modelo;
  - alterar a qual registro um registro pertence depois de criado, como o monitor de uma linha de proprietário ou o incidente de uma nota.
- **Como ninguém.** Um registro que um workflow cria não nomeia criador, e o log de auditoria nomeia o workflow, com o nome que ele tinha na hora, como autor da alteração.

Quando uma verificação recusa um passo, o passo toma a saída **Erro** sem fazer a alteração recusada, e o log da execução nomeia o passo e o motivo em palavras simples, por exemplo *"Find One Probe" was refused. Workflow steps can do only what a Project Admin of this project can do: …*. Leia-o nas [Execuções](/docs/workflows/runs-and-logs) do workflow. Um passo Create Many cria os registros um de cada vez e para no primeiro recusado: os registros criados antes dele são mantidos.

Os passos que conversam com outros sistemas — API, Email, Slack, Microsoft Teams, Discord, Telegram, IRC, Mattermost, Custom Code e Generate Text with AI — não leem nem alteram registros do OneUptime, então nada disso os afeta.

### Executar como

Por padrão, um workflow é executado com as permissões acima, e a maioria dos workflows nunca precisa de mais. Quando um precisa — por exemplo, um workflow que dá uma função personalizada a cada nova equipe —, abra as **Configurações** dele, depois **Mais configurações**, e escolha **Alterar "Executar como"**:

- Padrão: as permissões acima.
- Proprietário do projeto: o que um **Proprietário do projeto** pode fazer neste projeto, incluindo mudar quem está em uma equipe e o que uma equipe pode fazer. Só um Proprietário do projeto pode escolher essa opção.
- Uma função personalizada: exatamente o que uma das funções personalizadas do projeto permite. Só quem poderia dar essa função a uma equipe pode escolhê-la. Um passo **Executar Runbook** inicia então apenas os runbooks que essa função pode executar, e um passo **Propor uma correção do OpenStack** exige o mesmo que aprovar uma correção: permissão para iniciar execuções de runbooks no projeto.

Seja como for executado, um passo nunca lê configurações que guardam credenciais, nunca vê incidentes, alertas ou episódios privados e nunca altera chaves de API, login único ou configurações de SCIM. Quando dá a uma equipe uma permissão ou uma função, só pode dar o que ele mesmo tem, e se faltar algo, o log da execução nomeia a permissão.

Um workflow executado com mais do que as permissões padrão é executado com as permissões de quem as deu a ele: a pessoa ou a chave de API do projeto que escolheu por último a sua configuração **Executar como** ou salvou os seus passos ou as suas variáveis. Para que ninguém consiga por meio dele mais do que tem:

- Só as pessoas que têm essas permissões podem alterar o workflow ou as suas variáveis, arquivá-lo ou excluí-lo, executá-lo ou um dos seus passos manualmente, ou ver a sua URL de webhook e o seu endereço de e-mail de entrada. Qualquer pessoa que possa editá-lo ainda pode desativá-lo. Quando passa a ser executado com mais do que as permissões padrão, ou muda a forma como é executado, ele recebe uma nova URL de webhook e um novo endereço de e-mail de entrada, então cópias dos antigos não o iniciam mais.
- Uma pessoa ou uma das chaves de API do projeto pode dá-las, e só o que ela mesma tem e de que nenhum bloqueio lhe tira uma parte: as permissões de uma chave, incluídas as suas funções personalizadas, são pesadas como as de uma pessoa. Os passos de um workflow e a chave de API mestra não podem dá-las, e redefinir uma chave exige todas as permissões que a chave tem.
- Cada execução verifica primeiro se quem as deu ainda as tem: uma pessoa que ainda está no projeto, ou uma chave que ainda existe, não expirou e não as perdeu. Se não, a execução para antes do seu primeiro passo, e o seu log diz por quê e quem pode dá-las de novo.
- Ele não lê as variáveis globais do projeto, que qualquer pessoa que possa editar variáveis de workflow pode alterar.
- O passo **Executar outro fluxo de trabalho** de outro workflow só pode iniciá-lo se esse workflow for executado com as mesmas permissões ou mais.

Um workflow exportado, importado ou duplicado é executado com as permissões padrão, seja qual for o do original: alguém que tem mais escolhe a sua configuração **Executar como** de novo.

Cada execução registra como foi executada e com as permissões de quem, o que aparece na janela da execução e em um log baixado. O [log de auditoria](/docs/configuration/audit-logs) registra quem alterou a configuração **Executar como** de um workflow, uma pessoa ou uma chave de API pelo nome, e cada alteração que um passo de um workflow faz diz como o passo foi executado e com as permissões de quem. Os filtros **Fluxo de trabalho executado como** e **Permissões do fluxo de trabalho dadas por** do log de auditoria encontram essas alterações.

Excluir uma função personalizada com a qual workflows são executados os pararia, então a exclusão os lista e pergunta com o que eles são executados daqui em diante: **Permissões padrão** ou outra função personalizada que você poderia dar a uma equipe. Quem não pode editar workflows não pode excluir a função até que a configuração "Executar como" deles seja alterada. Pela API, excluir uma função assim é recusado, a menos que a solicitação diga com o que eles são executados no lugar: `miscDataProps` com `workflowsRunAs` definido como `Default`, ou como `CustomRole` com o id da função em `workflowsRunAsCustomRoleId`. No Terraform, defina `workflows_run_as_on_delete` no `oneuptime_custom_role`, e `workflows_run_as_custom_role_id_on_delete` para outra função, e aplique antes de destruir a função. Com a CLI, adicione `--workflows-run-as Default`, ou `--workflows-run-as CustomRole` com `--workflows-run-as-custom-role-id`, a `oneuptime custom-role delete`. A página da função lista os workflows executados com ela em **Fluxos de trabalho executados como esta função**.

## Limites do plano

No OneUptime Cloud, os workflows exigem o plano Growth ou superior, e cada plano permite um número de execuções em qualquer período de 30 dias:

| Plano      | Execuções nos últimos 30 dias |
| ---------- | ----------------------------- |
| Growth     | 500                           |
| Scale      | 2.000                         |
| Enterprise | Sem limite prático            |

A janela é móvel: cada execução que o projeto registra, manual ou por um gatilho, conta por 30 dias. Nos planos Growth e Scale, a página **Fluxos de trabalho** mostra um cartão **Execuções do Fluxo de Trabalho** com quantas o projeto já usou. Quando o limite é atingido, as novas execuções são registradas com o status **Execução excedeu o plano atual** e não rodam, e o mesmo acontece enquanto a assinatura estiver em atraso. Um fluxo de trabalho agendado mantém seu agendamento: cada execução no horário previsto é registrada da mesma forma, e ele volta a rodar assim que o projeto fica abaixo do limite de novo ou a assinatura é paga. Instalações self-hosted sem cobrança não têm limite. Em um plano que não roda workflows, o **Construtor** e a página **Fluxos de trabalho** dizem isso, com um link para fazer upgrade.

## Quanto tempo uma execução pode durar

| Limite                                                       | Padrão             | Configuração self-hosted        |
| ------------------------------------------------------------ | ------------------ | ------------------------------- |
| Uma execução, desde o início ou desde que acorda depois de um **Pausa** | 2 minutos | `WORKFLOW_TIMEOUT_IN_MS`        |
| Um bloco **Executar JavaScript personalizado**                           | 5 segundos         | `WORKFLOW_SCRIPT_TIMEOUT_IN_MS` |
| Um bloco **Pausa**                                           | No máximo 30 dias  | —                               |

O executor verifica o prazo antes e depois de cada bloco, e marca uma execução atrasada como **Tempo esgotado** assim que retoma o controle. Ele não consegue interromper um bloco no meio, então os blocos que esperam pela rede têm limites de tempo próprios: uma requisição de Generate Text with AI desiste depois de no máximo 60 segundos, e uma requisição de token OAuth 2.0 depois de 20. Uma espera em um bloco **Pausa** não conta para o tempo de uma execução: a execução é deixada de lado e recebe 2 minutos novos ao acordar.

Um bloco **Executar JavaScript personalizado** pode usar até 128 MB de memória. Um script que precisa de mais de 2 MB pega o restante do que o servidor tem para todos os scripts, 512 MB. Quando outros scripts a estão usando, ele espera até que terminem. A espera não conta para os 5 segundos do bloco, mas conta para os 2 minutos da execução.

## Limite para chamar outros workflows

O componente **Executar outro fluxo de trabalho** permite que um workflow inicie outro. Para evitar loops em que o workflow A inicia o B, que inicia o A de novo, uma cadeia de workflows que se iniciam uns aos outros é recusada quando voltaria a um workflow que já está nela, ou passaria de 10 workflows de profundidade. O bloco **Executar outro fluxo de trabalho** então toma a saída **Erro**, e o erro mostra a cadeia.

Se você precisa mesmo de uma cadeia longa (como um job que processa um item por execução), normalmente é mais simples fazer o loop dentro de um único workflow com **Executar JavaScript personalizado**.

## Quando workflow não é a ferramenta certa

Alguns casos em que vale usar outra coisa:

- **Processamento pesado ou grandes volumes de dados** — os workflows foram feitos para um trabalho leve de integração, não para processar números em massa. Rode o trabalho pesado na sua própria infraestrutura e deixe um workflow dispará-lo.
- **Processamento ativo de longa duração** — uma execução tem 2 minutos por padrão. Para uma espera passiva como «faça A, espere duas horas, faça B», use o componente **Pausa**; ele deixa a execução de lado e a retoma depois, sem ocupar um worker.
- **Resposta a incidentes passo a passo com pessoas envolvidas** — é para isso que existem os [Runbooks](/docs/runbooks/index). Os workflows são para automação sem supervisão.

## Próximos passos

:::cards
- [Visão geral dos workflows](/docs/workflows/index): O panorama geral e um primeiro workflow de ponta a ponta.
- [Componentes](/docs/workflows/components): Do que cada bloco precisa, o que devolve e o que pode alcançar.
- [Runbooks](/docs/runbooks/index): Quando as pessoas precisam tomar as decisões pelo caminho.
:::

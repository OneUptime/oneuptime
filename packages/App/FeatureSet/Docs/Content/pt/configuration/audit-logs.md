# Registros de auditoria

O registro de auditoria guarda quem mudou o quê no seu projeto: cada criação, alteração e exclusão dos recursos que ele cobre, com os valores de antes e de depois, e cada vez que alguém faz login ou logout. Use-o para descobrir quem desativou um monitor ou mudou uma chave de API, quem fez login e de onde, e para manter um registro para revisões de conformidade. Ele faz parte do plano Enterprise no OneUptime Cloud, e da Enterprise Edition quando você hospeda o OneUptime.

:::cards
- [Ativar o registro de auditoria](#ativar-o-registro-de-auditoria): Ele começa desativado em todo projeto.
- [Ler o registro de auditoria](#ler-o-registro-de-auditoria): Quem mudou o quê, e quando.
- [O que é registrado](#o-que-é-registrado): Os recursos e as ações que ele cobre.
- [Logins e sessões](#logins-e-sessões): Quem fez login, e como cada sessão terminou.
- [Por quanto tempo as entradas ficam](#por-quanto-tempo-as-entradas-ficam): De 7 a 180 dias.
:::

## Como uma mudança vira uma entrada

```mermaid title="Se uma mudança é registrada"
flowchart TB
    change["Um recurso é criado,<br/>alterado ou excluído"] --> covered{"Um recurso que o<br/>registro de auditoria<br/>cobre?"}
    covered -->|"Não"| skipped["Não registrado"]
    covered -->|"Sim"| eligible{"Plano Enterprise ou<br/>licença Enterprise?"}
    eligible -->|"Não"| skipped
    eligible -->|"Sim"| enabled{"Registro de auditoria<br/>ativado?"}
    enabled -->|"Não"| skipped
    enabled -->|"Sim"| entry["Uma entrada: quem,<br/>o quê, quando e as<br/>mudanças"]
    entry --> expired["Excluída quando<br/>a retenção termina"]
```

- **Ele começa desativado.** Um projeto não registra nada até alguém ativar o registro de auditoria, e nada de antes desse momento.
- **Ele registra o que as pessoas fazem.** Uma mudança feita por uma pessoa, uma chave de API, um cliente MCP ou um workflow é registrada. Uma mudança que o OneUptime faz por conta própria, como a de uma tarefa em segundo plano, fica de fora, a menos que você ative **Armazenar Eventos do Sistema**.
- **As entradas não podem ser alteradas.** Ninguém pode editar nem excluir uma entrada, no painel ou pela API. Uma entrada só sai quando a retenção dela termina.

## Antes de começar

- **No OneUptime Cloud, o plano Enterprise.** Nos outros planos, as páginas do registro de auditoria mostram o que o recurso faz e como obtê-lo.
- **Quando você hospeda o OneUptime, a Enterprise Edition**, com uma licença que inclua os registros de auditoria. Veja [Edição Enterprise](/docs/self-hosted/enterprise).
- **Uma função que pode ler o registro de auditoria.** Proprietário do projeto, Administrador do projeto, Administrador de configurações ou a permissão **Read Audit Log**. Uma entrada só mostra os valores de um campo se você puder ler esse campo no próprio recurso, e o nome de um recurso só se você puder ler o recurso. Ativar o registro de auditoria e mudar as configurações dele exige um Proprietário do projeto, um Administrador do projeto ou a permissão para editar o projeto.

## Ativar o registro de auditoria

:::steps
### Abrir as configurações do registro de auditoria

Vá para **Configurações do projeto → Segurança → Registros de auditoria** e abra a aba **Configurações**. **Segurança** começa recolhida no menu lateral: clique nela para abrir.

### Editar as configurações

Clique em **Editar as configurações dos registros de auditoria**.

### Ativá-lo

Ative **Habilitar registros de auditoria**, defina **Retenção (dias)** e escolha se quer **Armazenar Eventos do Sistema**. Clique em **Salvar alterações**.
:::

| Configuração | Valor inicial | O que faz |
| --- | --- | --- |
| **Habilitar registros de auditoria** | Desativado | Registra a partir de agora as mudanças nos recursos do projeto. |
| **Retenção (dias)** | 7 | Por quantos dias cada entrada é mantida: de 7 a 180. |
| **Armazenar Eventos do Sistema** | Desativado | Também registra as mudanças que o OneUptime faz por conta própria, que nenhuma pessoa ou chave iniciou. |

Uma mudança nessas configurações vale em até um minuto.

## Ler o registro de auditoria

**Configurações do projeto → Segurança → Registros de auditoria** lista cada entrada do projeto, das mais recentes para as mais antigas:

| Coluna | O que mostra |
| --- | --- |
| **Quando** | Há quanto tempo, com a data e a hora. |
| **Ação** | `Create`, `Update` ou `Delete`, `Download` para um arquivo de captura de pacotes que alguém baixou, ou `Sign In`, `Sign-In Failed`, `Sign Out`, `Session Timeout` ou `Session Revoked` para um login ou uma sessão. |
| **Recurso** | O nome do recurso, que o abre enquanto ele existe, e o tipo dele. |
| **Ator** | Quem fez a mudança: uma pessoa, uma chave de API, um workflow ou `System` para uma mudança que o OneUptime fez por conta própria. A mudança de uma pessoa feita por um cliente MCP indica qual. A mudança de um workflow diz como ele foi executado e com as permissões de quem. |
| **Alterações** | Quantos campos mudaram, ou foram capturados em uma criação ou exclusão. Para um login ou uma sessão, como foi feito o login, por que ele falhou ou por que ela terminou. Clique para ver cada campo. |

Filtre por **Tipo de recurso**, **Nome do recurso**, **Ação**, **E-mail do Usuário**, **User Type**, **Fluxo de trabalho executado como**, **Permissões do fluxo de trabalho dadas por** ou **Hora**. Uma alteração lista só os campos que mudaram, antes e depois, e um salvamento que não muda nada não adiciona entrada.

Um campo que aponta para outro recurso, como o status de um monitor, mostra o nome atual desse recurso, com o ID abaixo. Um recurso que você não pode ler mostra **Nome oculto**, e um excluído desde então mostra **Eliminado**.

Um recurso sem nome próprio recebe o nome do que o nomeia no OneUptime: uma exceção, pelo seu tipo e pelo início da sua mensagem, com ids, endereços e tudo o que pareça um segredo mascarados; uma execução de runbook, pelo seu runbook; o número de telefone de uma política de chamadas recebidas, pelo próprio número; e um modelo ou um domínio, pelo seu próprio nome.

Monitores, incidentes, alertas, páginas de status, SLOs e muitos outros recursos também têm a própria página **Registros de auditoria**, em uma seção recolhida do menu lateral deles, como **Avançado**. Ela lista só as entradas daquele recurso, junto com as do que pertence a ele: a página de um SLO mostra também as regras e os proprietários dele.

As regras de um produto também têm uma página própria, no fim da seção do menu que as lista: **Registros de auditoria** em uma seção **Regras**, como **Incidentes → Regras → Registros de auditoria**, e **Registros de auditoria das regras** em uma seção **Configurações** que reúne regras de proprietário e de rótulos, como **Hosts → Configurações → Registros de auditoria das regras**. Ela lista todas as regras desse produto, incluindo as excluídas. As regras de runbook são um único tipo de regra para alertas, incidentes e eventos de manutenção, por isso o histórico delas fica em **Runbooks → Configurações → Registros de auditoria das regras**.

## O que é registrado

Tudo o que as pessoas criam, alteram ou excluem em um projeto é registrado: monitores, incidentes, alertas, páginas de status, fluxos de trabalho e seus passos, filas, painéis, políticas de plantão, equipes e quem está nelas, chaves de API e cada configuração. **Tipo de recurso** diz do que trata uma entrada, por exemplo `Monitor`, `Workflow` ou `Queue`.

| Não registrado | Por quê |
| --- | --- |
| Registros de mensagens | Cada um já é o registro de um e-mail, SMS, chamada, notificação push ou mensagem de chat que o OneUptime enviou ou recebeu. |
| Registros de execuções | Cada um já é o registro de uma execução de fluxo de trabalho, um escalonamento de plantão, uma verificação, uma importação ou uma execução de IA. |
| O que os agentes e a telemetria informam | Recursos descobertos, leituras e uso mudam a cada informe, não porque alguém os alterou. |
| Feeds de atividade | Um feed mostra alterações que o registro de auditoria já registra. |
| O estado de trabalho do OneUptime | Tarefas na fila e outros estados que o OneUptime mantém enquanto trabalha. |
| A configuração de notificações própria de uma pessoa | Os endereços, números e regras de plantão pessoais de cada pessoa são só dela. |
| As preferências próprias de uma pessoa | Os produtos que cada pessoa fixa na sua própria barra superior são só dela, e só ela os vê. |

Também fica registrado quando um administrador adiciona ou remove um método de notificação ou uma regra de plantão pessoal na conta de outra pessoa, sem o endereço ou o número em si.

Os campos que só o OneUptime escreve, como quando um host foi visto pela última vez, ficam de fora de toda entrada, assim como os campos que ninguém pode ler. Quando o OneUptime escreve um deles porque alguém pediu, como ao mesclar uma exceção a outra ou redefinir a URL de um webhook, a entrada o registra como uma alteração dessa pessoa. Chaves, tokens e senhas são registrados como `[REDACTED]`: a entrada mostra que mudaram, nunca o seu valor. Os passos de um fluxo de trabalho são registrados como o que mudou, com os nomes das configurações de um passo, mas nunca o que foi digitado nelas, e mover um passo na tela de edição não é registrado.

O que o OneUptime faz porque alguém pediu também é registrado como alteração dessa pessoa, quer o projeto armazene eventos do sistema ou não:

- Iniciar, aprovar, concluir, pular e cancelar uma execução de runbook. As suas etapas são registradas como o que foi feito com cada uma, por exemplo `Approved "Restart the API" (step 3)`, nunca com o que uma etapa imprimiu.
- O que uma regra altera quando alguém a executa: os rótulos e os proprietários que ela adiciona, os registros que uma regra de privacidade torna privados, os dispositivos que uma regra de atribuição de local move, os dispositivos e monitores que uma regra de importação automática cria, e o que uma regra de monitor de uma página de status ou de um SLO altera na sua página ou no seu SLO.
- Comprar, associar e liberar o número de telefone de uma política de chamadas recebidas.
- Resolver um alerta de dados que alguém marca como esperado ou como não sendo um problema.
- Redefinir o link de um feed de calendário.
- As equipes em que alguém entra ao fazer login com SSO.

O que uma regra faz por si só é uma alteração do próprio OneUptime, registrada com **Armazenar Eventos do Sistema** ativado: os rótulos e os proprietários que uma regra adiciona quando um registro é criado, e um registro que ela torna privado nesse momento; os dispositivos e monitores que uma regra de importação automática cria a partir de novos resultados de varredura; e o que uma regra de monitor de uma página de status ou de um SLO altera quando uma regra, um monitor ou um rótulo é salvo.

Redefinir o agente de IA de um host, um cluster ou uma conta de nuvem é registrado na própria página **Registros de auditoria** desse recurso, como a alteração de `aiAgentResetAt` feita por quem o redefiniu: quem, e quando. O mesmo vale para criar uma chave para o agente de IA de uma conta de nuvem: as chaves aparecem como alteradas, nunca com uma chave ou um hash. O que um agente informa ao se conectar e se reportar fica de fora, como antes.

## Logins e sessões

Cada vez que um membro do projeto faz login no OneUptime, o registro de auditoria guarda isso, e de novo quando essa sessão termina. Um login é feito no OneUptime, não em um único projeto, então todos os projetos de que a pessoa é membro o registram.

| Ação | Quando é registrado |
| --- | --- |
| `Sign In` | Alguém faz login: com uma senha ou um link de acesso, uma chave de acesso, Google, Microsoft, Vercel ou login único. |
| `Sign-In Failed` | Alguém tenta fazer login em uma conta existente e não consegue: uma senha, um código do autenticador, um código de backup ou uma chave de segurança incorretos, uma conta bloqueada ou não verificada, ou um login único que o OneUptime recusou. |
| `Sign Out` | A pessoa faz logout. |
| `Session Timeout` | O OneUptime encerra a sessão quando o tempo dela se esgota: o tempo de inatividade ou a duração da sessão definidos por um administrador do servidor, ou 30 dias sem uso. |
| `Session Revoked` | O OneUptime encerra a sessão porque a senha mudou, a conta foi bloqueada, ou um administrador do servidor redefiniu ou passou a exigir a autenticação de dois fatores. |

O **Recurso** de uma entrada é a sessão, com o nome do dispositivo em que o login foi feito, como `Chrome 130 on macOS`. O **Ator** é a pessoa dona da sessão, então filtrar por **E-mail do Usuário** encontra todos os logins e sessões dela. Os detalhes da entrada dizem como a pessoa fez login e com qual segundo fator, o endereço IP e o local, e, para uma sessão que terminou, quando o login foi feito, quando ela foi usada pela última vez e quando expirou. O provedor de SSO próprio de um projeto só aparece no registro de auditoria desse projeto.

Uma entrada `Sign-In Failed` é sobre a tentativa, com o nome do dispositivo de onde ela veio. O **Ator** é a conta em que a tentativa foi feita: quem a fez não provou ser essa pessoa. Os detalhes da entrada dizem por que ela falhou, como a pessoa tentou fazer login, o endereço IP e o local, nunca o que foi digitado. Uma tentativa com um endereço de e-mail que nenhuma conta tem não é registrada, e registrar uma tentativa não muda nem o que a página de login responde nem a rapidez com que responde. Para que uma enxurrada de tentativas não possa encher o registro de auditoria, as primeiras 10 tentativas com falha em uma conta em uma hora são registradas uma a uma. As demais são contadas, e a próxima entrada da conta diz quantas tentativas ela representa e quando a primeira delas foi feita.

Os leitores de uma página de status privada também são registrados, só no projeto da página de status: cada login com uma senha, um link de acesso ou o login único da página de status, cada logout e cada sessão que o OneUptime encerra porque a senha do leitor mudou ou a página de status não aceita mais a forma como o login foi feito. As entradas deles também ficam na própria página **Registros de auditoria** da página de status. O **Ator** delas é o leitor, pelo endereço de e-mail dele, e o **Recurso** é a sessão do leitor.

Os logins e as sessões são registrados quer o projeto armazene eventos do sistema ou não. Uma sessão encerrada pela duração da sessão ou por 30 dias sem uso é registrada poucos minutos depois de o tempo se esgotar. Uma sessão encerrada pelo tempo de inatividade no navegador, ou em uma versão do aplicativo móvel mais nova que a 1.6.0, é registrada até 35 minutos depois de o tempo se esgotar, volte a pessoa ou não. Na versão 1.6.0 e anteriores do aplicativo móvel, ela é registrada quando o aplicativo volta a acessar o OneUptime.

## Por quanto tempo as entradas ficam

Cada entrada fica pela **Retenção (dias)** que o projeto tinha quando ela foi registrada, e depois é excluída. Ela deixa de aparecer assim que a retenção termina, e é excluída do disco na primeira meia-noite (horário do servidor do ClickHouse) depois disso. Uma nova retenção vale para as novas entradas: as já registradas mantêm as datas delas. Também pela API, uma retenção é um número inteiro de dias de 7 a 180: qualquer outro valor é recusado.

Para manter entradas por mais de 180 dias, envie-as para o seu próprio armazenamento ou SIEM à medida que são registradas: veja [Exportação do registro de auditoria](/docs/configuration/audit-log-export). Você também pode lê-las pela API com uma chave de API que tenha **Read Audit Log** e guardá-las onde precisar. Veja [Referência da API OneUptime](/docs/api-reference/api-reference).

## Quando o plano ou a licença não inclui mais os registros de auditoria

- **No OneUptime Cloud**, um projeto que sai do plano Enterprise para de registrar, e as páginas do registro de auditoria dele mostram o cartão de upgrade até ele voltar ao plano.
- **Quando você hospeda o OneUptime**, o registro de auditoria para de registrar quando o teste do Enterprise ou o período de carência termina sem licença, ou quando a licença não inclui os registros de auditoria. O registro de auditoria avisa isso em vermelho. As entradas já registradas são mantidas, e o registro recomeça com as mesmas configurações assim que uma licença é ativada. Veja [Quando uma licença expira ou está ausente](/docs/self-hosted/enterprise#quando-uma-licença-expira-ou-está-ausente).

## Solução de problemas

:::details O registro de auditoria está vazio
O registro de auditoria começa desativado e não registra nada de antes de ser ativado. Se a lista disser que o registro de auditoria está desativado, siga o link dela para as configurações e ative-o. Caso contrário, mude um monitor ou um incidente e atualize a lista.
:::

:::details Falta uma mudança no registro de auditoria
Confira se o recurso está em [O que é registrado](#o-que-é-registrado), e se a mudança foi feita depois que o registro de auditoria foi ativado. Uma mudança que o OneUptime fez por conta própria só é registrada com **Armazenar Eventos do Sistema** ativado.

Quando você auto-hospeda, uma entrada que o ClickHouse não conseguiu armazenar é guardada até que um administrador mestre tente de novo: a primeira página da Integridade do OneUptime, no Admin Dashboard, diz quantas há e oferece tentar de novo. Veja [Quando as entradas do registro de auditoria não puderam ser armazenadas](/docs/self-hosted/architecture#quando-as-entradas-do-registro-de-auditoria-não-puderam-ser-armazenadas).
:::

## Próximos passos

:::cards
- [Exportação do registro de auditoria](/docs/configuration/audit-log-export): Enviar o registro de auditoria para o seu próprio armazenamento ou SIEM.
- [Usuários, equipes e permissões](/docs/permissions/index): Decidir quem pode ler o registro de auditoria.
- [Configurações do projeto](/docs/configuration/project-settings): As demais configurações do projeto.
- [Cobrança e uso](/docs/configuration/billing): Mudar o plano do projeto.
- [Edição Enterprise](/docs/self-hosted/enterprise): Registros de auditoria em uma instalação auto-hospedada.
:::

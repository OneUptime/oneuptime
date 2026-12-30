# Primeiros passos com a segurança

O OneUptime encontra ameaças em dados que você já tem - seus logs, as ferramentas de segurança que você usa e tudo o que você envia a ele -, agrupa o que encontra em casos e responde com playbooks. Dois cliques deixam tudo configurado, e não há nada para instalar.

:::cards
- [Configurar](#configurar): Ative o que a maioria das equipes precisa e veja um ataque de teste abrir um caso.
- [Como funciona](#como-funciona): Origens, detecções, casos e playbooks, e o que cada um faz.
- [Seus logs](#encontrar-eventos-de-segurança-nos-seus-logs): Os eventos de segurança que já estão nos logs que você envia ao OneUptime.
- [Seu SIEM](#enviar-ao-seu-siem-o-que-o-oneuptime-encontra): Envie ao Google SecOps o que o OneUptime encontra.
:::

## Antes de começar

Configurar a segurança exige a função Proprietário do projeto, Administrador do projeto ou Administrador de segurança. As funções Membro de segurança e Visualizador de segurança leem o que é encontrado; consulte [Funções](/docs/permissions/reference#funções).

## Configurar

:::steps
### Ativar o que a maioria das equipes precisa

Abra **Produtos → Eventos de segurança**. Em **Visão geral**, clique em **Ativar o recomendado**. Três coisas são ativadas de uma vez: **Encontrar eventos de segurança nos seus logs**, as regras de detecção recomendadas e **Enriquecer novos casos**, um playbook que compara cada caso novo com a inteligência de ameaças e deixa nele uma lista de verificação para a triagem.

### Enviar um ataque de teste

Clique em **Enviar um ataque de teste**. Uma dúzia de logins com falha a partir de um endereço de documentação passa pelo processamento real: eles são armazenados, a regra de força bruta os detecta e um caso é aberto. Ninguém é acionado, e nenhum SIEM os recebe. Esses eventos pertencem apenas ao teste: suas outras regras, feeds de inteligência de ameaças e monitores não os contam, e **Executar em eventos passados** os deixa de fora.

### Abrir o caso

Clique em **Abrir o caso**. É assim que uma descoberta real se parece: os eventos que a sustentam, o endereço a que se refere e o que o **Enriquecer novos casos** encontrou. Feche-o como teste quando terminar.
:::

A partir daí, **Visão geral** abre no que precisa de alguém, em **Requer atenção**: os seus casos abertos, os que ninguém assumiu e as etapas de playbook aguardando uma aprovação. Quando não há nenhum, mostra **Tudo tranquilo**.

## Como funciona

```mermaid title="Dos seus dados a um caso"
flowchart LR
    sources["Origens: seus<br/>logs e suas<br/>ferramentas"] --> rules["Detecções:<br/>regras e<br/>inteligência"]
    rules --> cases["Casos de<br/>segurança"]
    cases --> playbooks["Playbooks"]
    rules --> siem["Seu SIEM"]
```

| Parte | Onde | O que faz |
| --- | --- | --- |
| **Fontes** | **Conexões** | Seus logs, os produtos de segurança que o OneUptime consulta e tudo o que você envia |
| **Detecções** | **Detecções** | Regras Sigma e feeds de inteligência de ameaças que procuram ameaças em cada evento |
| **Casos de segurança** | **Casos de segurança** | O que foi encontrado, agrupado pelo usuário, host ou endereço a que se refere |
| **Playbooks** | **Playbooks** | Etapas que rodam nos casos novos: enriquecê-los, notificar, abrir um incidente ou conter |

No topo da **Visão geral**, abaixo do que precisa de alguém, cada parte mostra seus números: as origens e seus eventos das últimas 24 horas, as regras ativas, os casos abertos e os playbooks que respondem. Uma parte que não está configurada diz isso e abre a página onde configurá-la.

Abaixo disso, a **Visão geral** mostra cada regra recomendada que seu projeto ainda não tem, com o que ela detecta e **Ativar**, que a adiciona como a biblioteca de regras faz. Uma regra que passe a ser recomendada depois também aparece ali. Em um projeto que tinha todas as outras regras recomendadas ativadas, a atualização ativou a regra **Sensitive file served**, e a **Visão geral** avisa disso por um mês, com **Desativar**.

## Encontrar eventos de segurança nos seus logs

O cartão **Seus logs**, no topo de **Conexões**, não precisa de instalação. Com **Encontrar eventos de segurança nos seus logs** ativado, o OneUptime lê a cada minuto os logs novos do projeto e transforma em eventos de segurança as linhas que reconhece:

| Logs | O que vira um evento de segurança |
| --- | --- |
| Logins SSH | Logins SSH com falha e bem-sucedidos do log de autenticação, do journal ou do syslog de um servidor |
| sudo | Comandos executados como outro usuário, senhas de sudo erradas e pessoas que não podem usar o sudo |
| Eventos do Windows | Logins, processos novos, contas e grupos alterados, serviços instalados e logs apagados, do Windows, do Sysmon e do Microsoft Defender |
| AWS CloudTrail | Logins no console, mudanças feitas nas suas contas da AWS e chamadas que a AWS recusou |
| Logs de auditoria do Google Cloud | Mudanças feitas nos seus projetos do Google Cloud, chamadas que o Google recusou e logins do Google Workspace compartilhados com o Google Cloud |
| Logs de atividade do Azure e do Entra ID | Mudanças feitas nas suas assinaturas do Azure, alertas do Defender for Cloud, e logins e mudanças de diretório do Microsoft Entra ID |
| Logs do Azure Key Vault, Storage e SQL | Segredos do Key Vault lidos e alterados, requisições de armazenamento recusadas, anônimas ou que alteram dados com uma SAS, e logins, recusas e alterações de permissões do Azure SQL |
| Trilha de auditoria do OpenStack | Logins que falharam, concessões e mudanças de papéis no Keystone, o que o filtro de auditoria viu de cada API, grupos de segurança abertos para o mundo e imagens tornadas públicas |
| CEF | Ameaças, conexões bloqueadas e logins de firewalls, IDS, WAFs e outros produtos de segurança que enviam Common Event Format |
| LEEF | O mesmo dos produtos que enviam Log Event Extended Format, como muitos fazem para o IBM QRadar |
| Palo Alto Networks | Ameaças, conexões bloqueadas, logins do GlobalProtect e de administradores, e alterações de configuração do próprio syslog do PAN-OS |
| Fortinet FortiGate | Detecções de IPS e antivírus, tráfego negado, logins de VPN e de administradores, e alterações de configuração do próprio syslog do FortiGate |
| Cisco ASA | Conexões negadas, detecções de ameaças e do IPS, logins de VPN e de administradores, e comandos do Cisco ASA e do Firepower Threat Defense |
| Logs de auditoria do Kubernetes | Mudanças no cluster, shells abertos em pods, secrets lidos e requisições recusadas |
| Ataques web | Requisições no log de acesso de um servidor web ou do HAProxy que tentam injeção de SQL, path traversal ou Log4Shell, requisições de arquivos sensíveis, como `/.env` ou `/.git/config`, que seu site recusou ou não tem, e um arquivo com segredos que seu site serviu |

Seus logs continuam como estão. Só as linhas que importam para a segurança viram eventos: nunca cada página que um servidor web serviu, nem cada leitura de uma API.

Um arquivo com segredos que seu site serviu, como `/.env`, é um vazamento, e a regra **Sensitive file served** da biblioteca de regras abre um caso Crítico sobre ele. A própria página de um app de página única para um caminho que ele não tem nunca é um vazamento. Consulte [Um arquivo sensível que seu site serviu](/docs/telemetry/security-events#um-arquivo-sensível-que-seu-site-serviu).

Uma ameaça que um produto de segurança escreve nos seus logs, como uma detecção CEF ou LEEF ou uma detecção de IPS de um FortiGate, abre um caso como o alerta de um produto conectado faz. **Abrir casos a partir de**, em **Seus logs**, diz a partir de qual gravidade: **Alta e acima**, a menos que você escolha outra, ou **Nunca**.

Uma conta da AWS, um projeto do Google Cloud ou uma assinatura do Azure conectados em **Nuvem** não precisam de nenhum pipeline de logs: ative **Logs de auditoria da nuvem**, em **Seus dados do OneUptime** na página **Conexões**, e o log de auditoria é lido junto com a conta. Consulte [Ler os logs de auditoria das suas contas de nuvem](/docs/telemetry/security-events#ler-os-logs-de-auditoria-das-suas-contas-de-nuvem).

## Enviar ao seu SIEM o que o OneUptime encontra

Se a sua equipe já trabalha em um SIEM, o OneUptime também envia para lá o que encontra. Em **Conexões → Enviar para o seu SIEM**, clique em **Adicionar destino**, preencha a região, a instância e a chave da conta de serviço do seu Google SecOps e clique em **Enviar um evento de teste** antes de salvar. Consulte [Enviar eventos de segurança ao Google SecOps](/docs/integrations/google-secops#enviar-eventos-de-segurança-ao-google-secops).

## Solução de problemas

:::details Turn on recommended está desativado
A sua função não pode adicionar regras de detecção, playbooks nem a origem de logs. Peça a um Proprietário do projeto, um Administrador do projeto ou um Administrador de segurança, ou peça que lhe deem a função Administrador de segurança.
:::

:::details Turn on recommended não conseguiu ativar tudo
O cartão indica cada item que não conseguiu ativar e o motivo: a sua função, o seu plano ou um erro do lado do OneUptime. Todo o resto está ativo. Corrija o que ele indica e clique em **Tentar novamente**: só é ativado o que ainda falta, e nada é adicionado duas vezes.
:::

:::details O ataque de teste não abriu nenhum caso
Normalmente o caso abre antes de o botão responder; quando a regra ainda está se atualizando, ele avisa, e o caso abre em até um minuto. Confira de novo **Casos de segurança** e verifique em **Detecções** se a regra de força bruta está ativada.
:::

:::details Nenhum evento de segurança vem dos meus logs
Verifique se **Encontrar eventos de segurança nos seus logs** está ativado e se o cartão **Seus logs** mostra quando foi a última verificação. Só os tipos de linha da tabela acima viram eventos: um servidor que não envia logs de SSH, sudo, Windows, auditoria, CEF, LEEF, firewall ou de acesso não tem nada a encontrar. Cole uma das linhas dele em **Verificar uma linha de log**, em **Seus logs**, para ver se o OneUptime a lê.
:::

:::details A Visão geral diz que o último evento de segurança chegou há dias
Nada chegou ao Security desde então. Abra **Conexões** e verifique se **Seus logs** e cada conexão continuam ativados, e quando cada um verificou pela última vez.
:::

:::details O cartão que ativa o Security sumiu
Alguém o fechou com **Dispensar**. Enquanto nada estiver sendo vigiado contra ameaças, a **Visão geral** oferece **Configurar o Security**, que o traz de volta.
:::

## Próximos passos

:::cards
- [Eventos de segurança (SIEM)](/docs/telemetry/security-events): Enviar eventos, pesquisá-los e escrever regras de detecção.
- [Casos de segurança e playbooks (SOAR)](/docs/telemetry/security-cases): Tratar os casos e responder com playbooks.
- [Inteligência de ameaças (STIX/TAXII)](/docs/telemetry/threat-intelligence): Comparar seus eventos com indicadores maliciosos conhecidos.
- [Google SecOps](/docs/integrations/google-secops): Trazer as detecções do Google SecOps e enviar para lá o que o OneUptime encontra.
:::

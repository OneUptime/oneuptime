# Active Directory

Saiba quando um controlador de domínio ou um dos serviços dele para, quando os controladores de domínio deixam de copiar o diretório entre si e quando alguém tenta tomar o domínio. Os seus controladores de domínio executam o mesmo coletor que os seus outros hosts Windows. A configuração padrão do OneUptime lê o que só um controlador de domínio tem, então não há nenhuma configuração para escrever.

:::cards
- [O que o OneUptime avisa](#o-que-o-oneuptime-avisa): Cada falha de um domínio e o alerta, o monitor ou a regra que avisa dela.
- [Configurar](#configurar): Seis etapas, o coletor primeiro.
- [Verificar pela rede](#verificar-pela-rede): A porta, o certificado, os registros DNS e o relógio do diretório.
- [Experimentar](#experimentar): Três testes pequenos que mostram que funciona no seu domínio.
:::

## O que o OneUptime avisa

| O que dá errado | O que avisa você |
| --- | --- |
| Um controlador de domínio cai ou o disco dele enche | Os alertas **Host Stopped Reporting** e **High Filesystem Usage** |
| Um dos serviços dele para, como Active Directory Domain Services, Kerberos, DNS ou Netlogon | O alerta **Windows Service Stopped** |
| Os controladores de domínio deixam de copiar entre si o diretório ou as políticas de grupo dele | [Um alerta sobre os erros que eles registram](#alerte-sobre-falhas-de-replicação) |
| O diretório não aceita conexões, o certificado dele vence, os registros DNS dele sumiram ou o relógio dele se desvia | [Monitores que verificam pela rede](#verificar-pela-rede) |
| Alguém adivinha senhas, copia os hashes das senhas ou altera um grupo de administradores, uma política de grupo ou uma relação de confiança | [Regras de segurança](#ative-as-regras-de-segurança) |

> [!NOTE]
> O OneUptime lê os eventos e os contadores de um controlador de domínio como a Microsoft os documenta. [Experimente](#experimentar) no seu próprio domínio antes de confiar nisso.

## Antes de começar

- Controladores de domínio com Windows Server 2019 ou posterior, direitos de administrador em cada um e HTTPS de saída deles para a sua URL do OneUptime.
- O direito de editar a política de grupo dos seus controladores de domínio, se uma definir [o que o Windows registra](#defina-o-que-o-windows-registra).
- Uma [sonda personalizada](/docs/probe/custom-probe) na mesma rede, para as [verificações pela rede](#verificar-pela-rede).

## Configurar

:::steps
### Adicione os seus controladores de domínio

Abra **Produtos → Infraestrutura → Hosts**, selecione **Adicionar host** e escolha **Windows**. Execute o comando mostrado em cada controlador de domínio, no PowerShell como administrador. [Adicionar um host](/docs/telemetry/hosts#adicionar-um-host) explica as opções dele.

Cada controlador de domínio aparece em **Hosts**. Além do que todo host Windows envia, ele envia os erros e os avisos dos logs de eventos Directory Service, DFS Replication e DNS Server e cinco números do diretório: sessões LDAP, binds e buscas por segundo, quanto demorou o último bind bem-sucedido e as operações de replicação em espera.

### Abra o painel

Abra **Produtos → Painéis**, clique em **Criar painel** e escolha **Active Directory Dashboard**. Ele mostra os seus controladores de domínio lado a lado: esses números, se os serviços do diretório estão em execução, os erros que eles registram e quem alterou contas, grupos e políticas.

### Ative os alertas

Abra um dos controladores de domínio em **Hosts** e depois as **Recomendações** dele. Escolha **Toda a frota (Todos os hosts)**, selecione **Host Stopped Reporting**, **High Filesystem Usage** e **Windows Service Stopped** e crie-os. Cada um é um só monitor para todos os seus hosts, inclusive os que você adicionar depois.

**Windows Service Stopped** vigia os serviços que iniciam com o Windows. Para ver quais dos serviços do diretório fazem isso, execute isto em um controlador de domínio:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Alerte sobre falhas de replicação

Um controlador de domínio que não consegue copiar dos outros diz isso nos logs de eventos dele, com um destes eventos:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Receba um alerta sobre eles com um [monitor de registros](/docs/monitor/logs-monitor):

1. Vá para **Monitores** e clique em **Criar monitor**. Clique em **Mais tipos de monitor**, escolha **Registros** e digite um nome.
2. Escolha **Aparece uma mensagem** e deixe **A mensagem contém** vazio.
3. Abra **Mais campos**. Em **Filtrar por atributos**, adicione o atributo `winlog.event_id`, escolha **corresponde a** e cole a linha acima. Adicione `winlog.channel` do mesmo jeito, com `Directory Service OR DFS Replication`: o servidor DNS tem o seu próprio `4012`. Em **Agrupar por atributos**, adicione `resource.host.name`.
4. Em **Quando alertar**, mantenha **Mais de** `0` e defina **Janela de tempo** como **Últimas 24 horas**.
5. Em **O que acontece**, mantenha **Criar um alerta** e dê ao alerta o título `Active Directory replication fails on {{resource.host.name}}`.

Cada controlador de domínio tem o seu próprio alerta, que se resolve quando ele passa um dia sem registrar nenhum desses eventos. O texto do evento diz o que falhou, e a Microsoft explica [como encontrar a causa](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` e `4012` são do DFS Replication, que copia as políticas de grupo.

### Ative as regras de segurança

Em **Produtos → Eventos de segurança → Visão geral**, clique em **Ativar o recomendado**. O OneUptime passa a encontrar eventos de segurança nos logs dos seus hosts e avisa quando alguém adivinha senhas. Para o resto, abra **Detecções → Biblioteca de regras**, pesquise `Windows` e clique em **Adicionar** nas regras que você quer. Estas tratam do domínio:

| Regra | O que ela avisa |
| --- | --- |
| **Password hashes of a Windows domain requested** | Alguém pediu uma cópia do hash de cada senha, como os controladores de domínio fazem entre si (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Alguém junta tíquetes dos quais dá para quebrar as senhas de contas de serviço (Kerberoasting) |
| **Group policy of a Windows domain changed** | Alguém criou, alterou, excluiu ou vinculou uma política de grupo |
| **Windows account policy changed** | Alguém alterou as regras das senhas ou do bloqueio de contas |
| **Trust of a Windows domain changed** | Alguém adicionou, alterou ou removeu uma relação de confiança com outro domínio |
| **Windows auditing turned off** | Alguém desativou parte do que o Windows registra |
| **Member added to a Windows administrators group** | Alguém virou administrador |
| **Windows account locked out** | Uma conta foi bloqueada depois de senhas erradas demais |
| **Windows event log cleared** | Alguém limpou o log Security ou System |

### Defina o que o Windows registra

As regras leem o que o Windows escreve no log Security de cada controlador de domínio. O Windows Server deixa desativadas duas das configurações de que elas precisam: as alterações no diretório e os logins Kerberos que falham. Ative as quatro que só importam em um controlador de domínio, no PowerShell como administrador:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Se uma política de grupo define a política de auditoria avançada dos seus controladores de domínio, ou se você quer que uma defina, configure lá, em **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. O Windows passa então a registrar [só o que as políticas de grupo nomeiam](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), portanto nomeie tudo o que as regras leem:

| Categoria | Configurações, e o que cada uma precisa registrar |
| --- | --- |
| Account Logon | Kerberos Authentication Service: falhas. Kerberos Service Ticket Operations: êxitos |
| Account Management | Security Group Management: êxitos. User Account Management: êxitos e falhas |
| DS Access | Directory Service Access: êxitos. Directory Service Changes: êxitos |
| Logon/Logoff | Logoff: êxitos. Logon: êxitos e falhas |
| Policy Change | Authentication Policy Change: êxitos |

O log Security então enche mais rápido e sobrescreve os eventos mais antigos quando está cheio: dê a ele mais do que os 20 MB com que ele começa se você consulta o passado nele. A maior parte fica no controlador de domínio. O OneUptime não leva nenhum login de rede ou de serviço bem-sucedido, dos tíquetes Kerberos só os que dá para quebrar, e nenhuma cópia do diretório feita por controladores de domínio ou pelo Microsoft Entra Connect (`MSOL_…`).
:::

## Verificar pela rede

Um controlador de domínio pode parecer saudável por dentro enquanto ninguém chega até ele. Adicione estes monitores, verificados pela sua sonda personalizada:

| O que verificar | Monitor | O que digitar |
| --- | --- | --- |
| O diretório responde | [Porta](/docs/monitor/port-monitor) | `dc01.corp.example.com` e a porta `389`, com **Exigir uma resposta LDAP** ativado. A porta `3268` é o catálogo global, `88` é o Kerberos |
| O certificado dele para LDAP sobre TLS é válido e não vence em breve | [Certificado SSL](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Para um certificado da sua própria autoridade, [altere os critérios](/docs/monitor/ssl-certificate-monitor#solução-de-problemas) |
| Os computadores encontram os controladores de domínio | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, o tipo de registro `SRV` e um controlador de domínio como servidor DNS |
| O relógio dele está certo | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Os critérios padrão alertam a partir de um segundo; o Kerberos recusa logins a partir de cinco minutos |

## Experimentar

| Faça isto | O que acontece |
| --- | --- |
| Pare o Active Directory Web Services, que só as ferramentas de administração usam, em um controlador de domínio por dez minutos: `Stop-Service ADWS`, depois `Start-Service ADWS` | **Windows Service Stopped** abre um alerta depois de uns cinco minutos e o resolve quando o serviço está em execução |
| Crie uma política de grupo vazia e depois exclua-a | **Group policy of a Windows domain changed** abre um caso |
| Faça login dez vezes em cinco minutos com uma senha errada, em um só computador e com uma conta de teste | **Brute force from one IP address** abre um caso |

## Solução de problemas

:::details Os números do diretório continuam vazios no painel
Talvez o controlador de domínio execute uma configuração do coletor sua, que só lê o que ela nomeia: [Mudar o que os hosts coletam](/docs/telemetry/hosts#mudar-o-que-os-hosts-coletam) diz quais receptores copiar do padrão do OneUptime. Se ele executa o padrão, olhe no [log do coletor dele](/docs/telemetry/hosts#verificar-o-coletor-de-um-host), que diz a cada início quais logs e contadores não encontrou.
:::

:::details A política de grupo vazia não abriu nenhum caso
Procure os eventos da criação (`5137`) e da exclusão (`5141`) dela no controlador de domínio em que você fez a alteração:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Se não houver nenhum, o contêiner das políticas de grupo não tem nenhuma entrada de auditoria. Em **Active Directory Users and Computers**, ative **View → Advanced Features** e adicione uma a **System → Policies**, para **Everyone**, **Success**, em **This object and all descendant objects**. A Microsoft mostra [cada clique para o domínio inteiro](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details Um serviço nosso copia o diretório, e cada cópia abre um caso
Um backup ou uma sincronização de senhas pode ter um bom motivo para ler os hashes. Abra a regra **Password hashes of a Windows domain requested** em **Detecções → Regras de detecção** e exclua a conta dele em **Regra Sigma (YAML)**:

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## Próximos passos

:::cards
- [Eventos de segurança](/docs/telemetry/security-events): Pesquise o que os seus controladores de domínio registraram e escreva as suas próprias regras.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importe os logins e as alterações do lado na nuvem do seu diretório.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importe os alertas dele, inclusive os do Defender for Identity nos seus controladores de domínio.
- [Hosts](/docs/telemetry/hosts): Mude o que os seus hosts coletam e acompanhe os coletores deles.
:::

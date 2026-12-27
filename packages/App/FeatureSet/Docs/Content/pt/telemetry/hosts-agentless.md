# Hosts sem agente

Monitore servidores Linux, FreeBSD, OpenBSD e Windows, hosts e appliances compatíveis com SNMP e BMCs bare-metal sem instalar nenhum software na máquina de destino. Uma sonda do OneUptime consulta cada host usando comandos somente leitura e converte o que coleta nas mesmas métricas OpenTelemetry enviadas pelo [OpenTelemetry Collector](/docs/telemetry/hosts), para que cada página de **Hosts**, regra de status de integridade e modelo de [Monitor de host](/docs/monitor/host-monitor) funcione da mesma maneira.

:::cards
- [Coletor ou sonda?](#coletor-ou-sonda): Compare a consulta sem agente com o OpenTelemetry Collector.
- [Antes de começar](#antes-de-começar): Configure uma sonda personalizada e credenciais somente leitura com privilégios mínimos.
- [Adicionar um host sem agente](#adicionar-um-host-sem-agente): Crie um perfil de credenciais, teste a conexão e confie na impressão digital.
- [Solução de problemas](#solução-de-problemas): Resolva erros de impressão digital, autenticação, permissão e conectividade.
:::

## Como funciona

```mermaid
flowchart TB
    OU["OneUptime"] -->|"busca hosts pendentes<br/>a cada 10 segundos"| P["Sua sonda"]
    P -->|"SSH, WinRM,<br/>SNMP ou Redfish"| H["Host Linux, Windows,<br/>SNMP ou BMC"]
    P -->|"Métricas OTLP<br/>por HTTPS"| OU
    OU --> V["Páginas de host, saúde<br/>e Monitores de host"]
```

A cada 10 segundos, sua sonda pergunta ao OneUptime quais hosts estão na hora da coleta e quais testes de conexão estão pendentes. Para cada host previsto para coleta, a sonda se conecta pelo protocolo configurado usando consultas somente leitura, traduz as leituras para as métricas OpenTelemetry padrão `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` e `hw.*` e faz o envio ao OneUptime. Todas as visualizações de Hosts existentes, verificações de integridade e modelos de alerta avaliam essas métricas exatamente da mesma forma que em um host gerenciado por coletor.

## Coletor ou sonda?

| | OpenTelemetry Collector | Sonda (esta página) |
| --- | --- | --- |
| Software no host | `otelcol-contrib` e `opampsupervisor` | Nenhum |
| CPU, memória, disco, rede, processos, serviços | Incluídos | O que [o protocolo lê](#o-que-cada-protocolo-lê) |
| Hardware bare-metal (fontes, ventoinhas, temperatura, RAID) | Não incluído | Incluído (Redfish BMC) |
| Logs de sistema, Logs de Eventos do Windows, perfis contínuos | Incluídos | Não incluídos (mude para o Coletor a qualquer momento) |
| Direção de rede | HTTPS de saída de cada host | Entrada da sua sonda para cada host |
| Maior relatório por coleta | Sem limite | 16 MiB |
| Melhor uso | Hosts de produção que precisam de logs e telemetria profunda | Hosts restritos, frotas Windows, appliances legados, BMCs bare-metal |

Você pode alternar qualquer host entre **Sem agente (Sonda)** e **OpenTelemetry Collector** a qualquer momento na página **Configurações** do host, mantendo o histórico, os monitores, os rótulos e os proprietários dele.

### O que cada protocolo lê

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, memória, swap, tempo de atividade | Sim | Sim | Sim | Sim |
| Carga média | Sim | Sim | Não | Com `UCD-SNMP-MIB` |
| Espaço dos sistemas de arquivos | Sim | Sim | Sim | Sim |
| Inodes dos sistemas de arquivos | Sim | Sim | Não | Não |
| Tráfego de rede | Sim | Sim | Sim | Sim |
| Leituras e gravações em disco | Sim | Sim | Sim | Não |
| Número de processos | Por estado | Por estado | No total | No total |
| Principais processos, depois de ativados | Sim | Sim | Sim | Não |
| Serviços | Unidades systemd | Não | Serviços do Windows | Não |

O Redfish lê o hardware de um servidor e nada do sistema operacional dele. Com SSH e WinRM, o que um host não forneceu aparece com o motivo no resultado do teste de conexão e na página **Configurações** do host.

## Antes de começar

- **Uma sonda que consiga alcançar seus hosts.** Use uma [sonda personalizada](/docs/probe/custom-probe) implantada na sua rede privada. No OneUptime Cloud, sondas compartilhadas nunca recebem credenciais de hosts. Em uma instalação auto-hospedada, as próprias sondas da sua instância também podem fazer a coleta.
- **Credenciais somente leitura para cada protocolo que você planeja usar.** Crie uma conta dedicada com privilégios mínimos em vez de usar `root` ou um administrador de domínio:

:::tabs
@tab Linux / BSD (SSH)
Crie um usuário dedicado somente leitura sem `sudo`, adicione a metade pública de um par de chaves Ed25519 ao arquivo `authorized_keys` dele e anote a impressão digital SSH do host para poder verificá-la na primeira conexão:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

No FreeBSD e no OpenBSD, crie o usuário como root com os comandos do próprio sistema:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Na porta TCP `22`, a sonda executa apenas comandos de leitura, e nunca `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` e `head`. Ela lê arquivos em `/proc` e `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` e `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` e `cat`.

@tab Windows (WinRM)
Habilite o WinRM por HTTPS na porta TCP `5986` e crie uma conta local ou do Active Directory dedicada. Para CPU, memória, discos, rede e processos, ela não precisa de direitos de administrador:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Conceda à conta as permissões **Enable Account** e **Remote Enable** no namespace WMI `root\cimv2` via `wmimgmt.msc` (ou via Diretiva de Grupo em um domínio). Em um controlador de domínio, os dois grupos são grupos do domínio: adicione a conta com `Add-ADGroupMember`. Prefira **WinRM NTLM** (NTLMv2 por HTTPS `5986`) em vez de **WinRM Basic**.

Os serviços do Windows precisam de mais. Pela rede, o Windows só os lista para um administrador do servidor, ou para uma conta que recebeu [o direito de listá-los e consultá-los](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). O melhor é uma conta de domínio: pela rede, o Windows retém os direitos de um administrador local enquanto `LocalAccountTokenFilterPolicy` não estiver definido. Para ficar sem os serviços, desative **Coletar estados de serviços** em **Mais campos**, ou depois na página **Configurações** do host.

@tab SNMP
Configure o `snmpd` na porta UDP `161` com um usuário SNMPv3 `authPriv` somente leitura (autenticação SHA-256 ou SHA-512 e privacidade AES-128 ou AES-256). Use strings de comunidade SNMPv2c apenas em redes legadas isoladas:

```conf title="snmpd.conf"
rouser oneuptime priv
```

A sonda lê OIDs padrão de `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` e `IF-MIB`.

@tab BMC bare-metal (Redfish)
Crie um usuário **ReadOnly** na interface web do BMC do seu servidor (Dell iDRAC, HPE iLO, Supermicro BMC ou Lenovo XCC) acessível na porta TCP `443`.

A sonda chama apenas endpoints HTTP `GET` em `/redfish/v1/` e emite as métricas `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` e `hw.disk.status`, que funcionam com os modelos de alerta bare-metal do OneUptime.
:::

## Adicionar um host sem agente

:::steps
### Crie um perfil de credenciais

Abra **Produtos → Infraestrutura → Hosts → Configuração → Perfis de credenciais** e crie um perfil para o protocolo e o método de autenticação escolhidos. Salve um perfil uma vez e reutilize-o em quantos hosts precisar.

### Abra Adicionar host

Abra **Produtos → Infraestrutura → Hosts**, clique em **Adicionar host** e selecione **Monitorar sem agente**.

### Escolha protocolo, sonda e perfil

Escolha **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** ou **BMC bare-metal (Redfish)**. Informe o endereço IP ou o nome do host, escolha sua sonda personalizada e selecione o perfil de credenciais. Abra **Mais campos** para alterar a porta, a configuração TLS ou o intervalo de coleta (de 1 a 60 minutos), e o que é coletado: **Coletar estados de serviços** fica ativado, e **Coletar principais processos** fica desativado até você ativá-lo.

### Teste a conexão e confie na impressão digital

Clique em **Testar conexão**. A sonda se conecta ao host, verifica a autenticação e informa o sistema operacional detectado, os núcleos de CPU, a memória e os sistemas de arquivos. Ela também mostra o que não conseguiu ler e por quê, como os serviços em um host sem systemd, ou no Windows sem permissão para lê-los.

Para hosts SSH e certificados autoassinados de WinRM HTTPS ou Redfish, o primeiro teste para antes de enviar credenciais (ou falha na validação do certificado) e exibe a impressão digital SHA-256 do host. Verifique a impressão digital no host e clique em **Confiar nesta impressão digital e testar novamente**.

### Salve e inicie o monitoramento

Clique em **Salvar e iniciar monitoramento**. O host abre com o cartão de status **Coleta de dados sem agente (Sonda)** mostrando **Coletando** assim que a primeira consulta for concluída com sucesso.
:::

## Adicionar vários hosts de uma vez

### Importação em massa (CSV ou lista)

Abra **Adicionar host → Monitorar sem agente** e alterne para **Importação em massa (CSV / lista)** para adicionar até 250 hosts em um único lote usando protocolo, sonda e perfil de credenciais compartilhados. Cole um host por linha ou um CSV com colunas opcionais:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infraestrutura como código (Terraform)

Tanto `HostCredentialProfile` quanto `Host` estão disponíveis na API do OneUptime e no provedor Terraform, com todos os atributos secretos marcados como somente gravação e sensíveis:

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## Segurança e fixação de impressão digital

- **Credenciais criptografadas somente gravação.** Senhas, chaves privadas SSH, frases secretas SSH, strings de comunidade SNMP e chaves SNMPv3 são criptografadas em repouso e nunca são retornadas pela API nem pelo painel. Elas são descriptografadas em memória somente quando enviadas por HTTPS à sonda atribuída.
- **Fixação rigorosa de identidade.** Chaves de host SSH e certificados TLS (WinRM HTTPS e Redfish) nunca são aceitos às cegas. Fixe uma impressão digital SHA-256 uma vez; se a chave ou o certificado do host mudar depois, a coleta é pausada imediatamente com `HostKeyChanged` ou `CertificateChanged` até que você revise a nova impressão digital e clique em **Confiar na nova impressão digital e tentar novamente**.
- **Proteção automática contra bloqueio de conta.** Em caso de `AuthenticationFailed`, o OneUptime pausa imediatamente a consulta agendada em vez de tentar novamente credenciais inválidas, evitando bloqueios de conta no Active Directory e banimentos do `fail2ban`. Corrija o perfil de credenciais e clique em **Tentar novamente**.

## Alternar entre uma sonda e o coletor

Abra a página **Configurações** de qualquer host:

- Em um host sem agente, clique em **Mudar para o coletor** e execute na máquina o comando da página **Coletor** do host. Ele instala o [OpenTelemetry Collector](/docs/telemetry/hosts) para logs, Logs de Eventos do Windows ou criação contínua de perfis e diz qual host a máquina é (`--host-name`): o host mantém o histórico, os monitores, os rótulos e os proprietários, seja qual for o nome que a máquina dá a si mesma.
- Em um host com coletor, clique em **Alternar para Sem agente (Sonda)**, escolha um protocolo, uma sonda e um perfil de credenciais, e pare o coletor assim que a primeira consulta da sonda for bem-sucedida.

## Referência

| Configuração | Padrão | Limite ou observações |
| --- | --- | --- |
| Coletar a cada | 1 minuto | Minutos inteiros de 1 a 60. Um host lido com menos frequência do que a cada 5 minutos só passa a **Não reportando** quando faltam duas leituras seguidas, e não após 15 minutos, e o monitor [Host Stopped Reporting](/docs/monitor/host-monitor) dele espera o mesmo tempo. |
| Coletas simultâneas por sonda | 16 | Coletas mais lentas nunca se acumulam |
| Maior relatório por coleta | 16 MiB | Use o OpenTelemetry Collector para hosts maiores |
| Tempos limite de teste de conexão | 90 segundos para iniciar, 120 segundos para executar | Até 10 testes ativos por projeto |
| Principais processos coletados | Nenhum até você ativar **Coletar principais processos**, depois 25 | De 1 a 100, com `maxProcesses` nas `collectionOptions` do host, pela API ou pelo Terraform |
| Importação em massa de CSV | 1 lote | Até 250 hosts por importação |

## Solução de problemas

:::details A chave do host ou o certificado TLS não é confiável ou foi alterado
Quando o host apresenta uma chave SSH não fixada (`HostKeyUntrusted`) ou um certificado TLS autoassinado (`CertificateUntrusted`), verifique a impressão digital SHA-256 dele na máquina de destino e confie nela no OneUptime. Se a chave ou o certificado foi rotacionado (`HostKeyChanged` ou `CertificateChanged`), confirme se a rotação foi intencional e clique em **Confiar na nova impressão digital e tentar novamente** na página **Configurações** do host.
:::

:::details Falha na autenticação e coleta pausada
O OneUptime pausa a consulta automaticamente em caso de `AuthenticationFailed` para proteger contra bloqueios no Active Directory e banimentos do `fail2ban`. Verifique o nome de usuário, o domínio, a chave ou as chaves SNMPv3 em **Hosts → Configuração → Perfis de credenciais** e clique em **Tentar novamente** na página **Configurações** do host.
:::

:::details Permissão negada ao ler métricas ou serviços
Verifique se o usuário Linux pode ler `/proc` e executar `systemctl list-units`, se a conta do Windows pertence aos grupos `Remote Management Users` e `Performance Monitor Users` com acesso somente leitura a `root\cimv2`, ou se o usuário Redfish tem a função **ReadOnly**. Quando só uma parte é recusada, como os serviços do Windows, o resto é coletado, e a página **Configurações** do host mostra o que ficou de fora e por quê.
:::

:::details Host inacessível ou tempo limite de conexão esgotado
Confirme se sua sonda personalizada consegue alcançar o host de destino nas portas TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) ou TCP `443` (Redfish), e se os firewalls do host permitem tráfego a partir do endereço IP da sonda.
:::

:::details A sonda não assumiu o teste de conexão
Verifique se a sonda personalizada selecionada está conectada e atualizada para uma versão do OneUptime que oferece suporte à coleta de hosts sem agente. Um teste expira após 90 segundos se nenhuma sonda o assumir.
:::

:::details Um host aparece duas vezes na lista depois de mudar para o coletor
O coletor foi instalado com um comando que não diz qual host a máquina é, como o de **Adicionar host**, e a máquina se chama de outra forma que o host no OneUptime: por exemplo, `web-prod-01` e não `web-prod-01.example.com`. Execute na máquina o comando da página **Coletor** do primeiro host e depois exclua o segundo. Para um coletor que você configurou à mão, defina em vez disso `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` no ambiente dele, em que `NAME` é o **Nome do host (host.name)** da página **Configurações** do primeiro host.
:::

## Próximos passos

:::cards
- [Hosts](/docs/telemetry/hosts): Instale o OpenTelemetry Collector gerenciado com um único comando.
- [OpenTelemetry Collector para hosts](/docs/telemetry/host-otel-collector): Configure o `otelcol-contrib` manualmente para logs e scrapers personalizados.
- [Monitor de host](/docs/monitor/host-monitor): Alerte sobre CPU, memória, disco, serviços e hardware BMC bare-metal.
- [Sondas personalizadas](/docs/probe/custom-probe): Implante uma sonda personalizada dentro da sua rede privada.
:::

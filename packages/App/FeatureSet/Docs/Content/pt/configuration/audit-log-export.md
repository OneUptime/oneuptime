# Exportação do registro de auditoria

Envie o registro de auditoria, à medida que ele é registrado, para o armazenamento ou o serviço que você escolher: Amazon S3 ou um armazenamento compatível com S3, Google Cloud Storage, Azure Blob Storage, um webhook ou syslog. Mantenha as entradas lá pelo tempo que suas revisões de conformidade exigirem, e pesquise-as no seu SIEM. Os Proprietários do projeto e os Administradores do projeto exportam o registro de auditoria de um projeto a partir das configurações dele, e os administradores mestres exportam o de todos os projetos a partir do Admin Dashboard. Ele faz parte do plano Enterprise no OneUptime Cloud, e da Enterprise Edition quando você hospeda o OneUptime.

:::cards
- [Configurar uma exportação](#configurar-uma-exportação): Escolher um destino, testá-lo e salvá-lo.
- [O que é enviado](#o-que-é-enviado): Um objeto JSON por entrada, em um esquema estável.
- [Quando as entradas são enviadas](#quando-as-entradas-são-enviadas): A cada minuto, cada entrada uma vez, em ordem.
- [Quando um destino falha](#quando-um-destino-falha): As novas tentativas, o erro, e nada é pulado.
:::

## Como uma entrada chega ao seu destino

```mermaid title="De uma alteração ao seu destino"
flowchart TB
    change["Uma alteração é<br/>registrada no registro<br/>de auditoria"] --> exporter["O exportador lê as<br/>entradas novas<br/>a cada minuto"]
    exporter --> files["Arquivos: S3, Cloud<br/>Storage ou Blob Storage"]
    exporter --> stream["Um fluxo: um webhook<br/>ou syslog"]
```

- **Uma exportação, um destino.** Um projeto pode ter várias exportações, e cada uma envia todas as entradas para o próprio destino.
- **A de um projeto, ou a da instância.** A exportação de um projeto envia as entradas desse projeto. Uma exportação configurada no Admin Dashboard envia as entradas de todos os projetos que registram auditoria.
- **A partir de quando é salva.** Uma exportação envia o que é registrado depois de ser salva, a menos que você defina **Exportar a partir de** para uma data anterior.

## Antes de começar

- **No OneUptime Cloud, o plano Enterprise.** Nos outros planos, a página mostra o que o recurso faz e como obtê-lo.
- **Quando você hospeda o OneUptime, a Enterprise Edition**, com uma licença que inclua os registros de auditoria. Veja [Edição Enterprise](/docs/self-hosted/enterprise).
- **O registro de auditoria ativado** em cada projeto que você exporta. Veja [Registros de auditoria](/docs/configuration/audit-logs).
- **Um Project Owner ou um Project Admin** para exportar o registro de auditoria de um projeto, ou um administrador mestre para exportar o da instância.

## Configurar uma exportação

:::steps
### Abrir a página de exportação

Para um projeto, vá para **Configurações do projeto → Segurança → Registros de auditoria** e abra a aba **Exportar**. Para a instância inteira, vá para **Configurações → Exportação do registro de auditoria** no Admin Dashboard.

### Escolher um destino

Clique em **Adicionar exportação** e escolha um dos seis destinos abaixo. O destino de uma exportação não pode ser alterado depois.

### Informar como alcançá-lo

Preencha o que o destino pede. As configurações que a maioria das pessoas deixa como estão ficam em **Mais campos**, e **Guia de configuração** abre a seção do destino nesta página.

### Enviar um teste

Clique em **Gravar um arquivo de teste** ou **Enviar uma entrada de teste**. Um armazenamento recebe o arquivo `oneuptime-audit-log-export-test.ndjson.gz` na pasta dele, e um webhook ou syslog recebe uma entrada cuja ação é `Test`. Um teste que falha diz o que corrigir.

### Começar a exportar

Clique em **Próximo**, dê um nome à exportação e clique em **Começar a exportar**. As primeiras entradas chegam em poucos minutos.
:::

A linha da exportação mostra como ela está: **Exportando**, **Com falha**, **Pausado**, **Aguardando entradas** ou **Iniciando**. **Envie um teste** envia um teste com as configurações salvas, e **Editar** as altera: uma credencial que você deixa vazia mantém a que está salva. Uma credencial salva só é enviada para o endereço para o qual foi informada: alterar o endereço faz com que ela seja pedida novamente.

## Destinos

| Destino | O que chega | Entra com |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Arquivos NDJSON compactados | Uma chave de acesso |
| [Armazenamento compatível com S3](#armazenamento-compatível-com-s3) | Arquivos NDJSON compactados | Uma chave de acesso |
| [Google Cloud Storage](#google-cloud-storage) | Arquivos NDJSON compactados | Uma chave de conta de serviço |
| [Azure Blob Storage](#azure-blob-storage) | Arquivos NDJSON compactados | Um token SAS ou uma chave de acesso |
| [Webhook](#webhook) | Requisições HTTPS | Um cabeçalho e um segredo de assinatura opcionais |
| [Syslog](#syslog) | Mensagens RFC 5424 | Nada |

### Amazon S3

| Campo | O que informar |
| --- | --- |
| **Bucket** | O bucket em que os arquivos são gravados. |
| **Região** | A região do bucket. Começa em `us-east-1`. |
| **ID da chave de acesso** | Uma chave de acesso que possa gravar objetos no bucket. |
| **Chave de acesso secreta** | O segredo da chave. |
| **Pasta** | Em **Mais campos**. Se ficar vazia, os arquivos vão para `oneuptime/audit-logs/`. |

A chave precisa apenas de `s3:PutObject` na pasta:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:PutObject",
      "Resource": "arn:aws:s3:::my-audit-logs/oneuptime/audit-logs/*"
    }
  ]
}
```

Um bucket com Object Lock e uma retenção padrão também serve: somente com a permissão acima, a chave do OneUptime não pode alterar nem remover um arquivo antes do fim dessa retenção. O OneUptime nunca exclui o que exportou, então o tempo que os arquivos ficam depende da retenção e das regras de ciclo de vida do próprio bucket.

### Armazenamento compatível com S3

Os mesmos campos do Amazon S3, depois de um **Endpoint**: o endereço S3 do armazenamento, como `https://minio.example.com:9000` ou `https://<account>.r2.cloudflarestorage.com`. Defina **Região** como a que o armazenamento espera: `us-east-1` para o MinIO e o padrão do Wasabi, `auto` para o Cloudflare R2.

### Google Cloud Storage

Informe o **Bucket** e cole uma **Chave da conta de serviço** (JSON) cuja conta de serviço tenha o papel Storage Object Creator no bucket. **Pasta** fica em **Mais campos**.

### Azure Blob Storage

Informe a **Conta de armazenamento** e o **Contêiner**, e escolha em **Entrar com** como entrar: um **Token SAS** com permissão Create e Write no contêiner, ou uma **Chave de acesso** da conta de armazenamento. Um token SAS pode ser limitado a este contêiner, então é a escolha mais segura. **Nuvem** e **Pasta** ficam em **Mais campos**.

### Webhook

O OneUptime envia cada lote com POST para a **URL**, como um array JSON (`application/json`) ou uma entrada por linha (`application/x-ndjson`), conforme **Formato do corpo**, com estes cabeçalhos:

| Cabeçalho | Valor |
| --- | --- |
| `X-OneUptime-Event` | `audit-log-export` |
| `X-OneUptime-Batch-Id` | O id da primeira entrada do lote: o mesmo lote enviado de novo traz o mesmo id. |
| `X-OneUptime-Entry-Count` | Quantas entradas o corpo contém. |
| `X-OneUptime-Signature` | `sha256=` e o HMAC-SHA256 do corpo, com o **Segredo de assinatura**, quando há um. |

A **Credencial**, como `Bearer <token>`, é enviada no cabeçalho que você escolhe em **Nome do cabeçalho**, `Authorization` se você não o alterar. **Formato do corpo**, **Nome do cabeçalho** e **Segredo de assinatura** ficam em **Mais campos**. Qualquer resposta 2xx conta como entrega. Um `413` divide o lote em dois, e qualquer outra recusa envia o lote inteiro de novo mais tarde.

### Syslog

Cada entrada é uma mensagem RFC 5424 para o **Host** e a **Porta**, por TLS na porta `6514`, a menos que **Protocolo** diga TCP ou UDP, com facility 13 (log audit) e severity 6 (informational):

```text
<110>1 2026-10-24T09:15:03.000Z oneuptime.example.com oneuptime - audit-log - {"schemaVersion":3,"id":"..."}
```

Por TLS e TCP, as mensagens são delimitadas por contagem de octetos (RFC 5425), a menos que **Delimitação** diga uma mensagem por linha. Um receptor cujo certificado foi assinado por uma CA privada precisa do certificado dessa CA em **Certificado da CA**. Os dois ficam em **Mais campos**.

Por UDP, **Porta** começa em `514`, e cada mensagem é um datagrama próprio (RFC 5426), por isso nenhuma é delimitada. O UDP envia o registro de auditoria como texto simples, e nada confirma que uma mensagem chegou: quando o host do receptor responde que a porta está fechada, o lote falha e é tentado de novo, mas uma mensagem perdida no caminho não é enviada de novo. Depois de um teste por UDP, verifique se a entrada de teste chegou. Quando cada entrada precisar chegar, escolha TLS ou TCP.

Por UDP, uma mensagem tem no máximo o **Tamanho máximo da mensagem**, em bytes: `8192`, a menos que você o altere em **Mais campos**, de `1024` a `65507`. Uma entrada mais longa é encurtada para caber e continua sendo um único objeto JSON: primeiro seus valores são cortados, como o registro de auditoria os corta, por exemplo `[… 1,234 more characters]` ou `[12.3 KB of JSON]`, depois as alterações que ainda não cabem são contadas em uma só, por exemplo `[… 12 more changes]`.

## O que é enviado

Cada entrada é um objeto JSON, com as chaves sempre nesta ordem:

| Chave | O que contém |
| --- | --- |
| `schemaVersion` | `3` para uma exportação nova, `1` para uma salva antes da versão 2. Uma versão só acrescenta chaves. |
| `id` | O id da entrada. A mesma entrada enviada duas vezes tem o mesmo id. |
| `createdAt` | Quando a alteração foi registrada, em UTC. |
| `projectId` | O projeto em que a alteração foi feita. |
| `action` | `Create`, `Update`, `Delete` ou `Download`, ou, para um login ou uma sessão, `SignIn`, `SignInFailed`, `SignOut`, `SessionTimeout` ou `SessionRevoked`. |
| `resourceType`, `resourceId`, `resourceName` | O que foi alterado. |
| `rootResourceType`, `rootResourceId` | O recurso ao qual pertence, como um SLO para a regra dele. |
| `userId`, `userName`, `userEmail`, `userType` | Quem fez a alteração. |
| `apiKeyId`, `apiKeyName` | A chave de API com que foi feita, se houver. |
| `mcpOAuthGrantId`, `mcpClientName` | O cliente MCP pelo qual foi feita, se houver. |
| `workflowId`, `workflowName` | O workflow que a fez, se houver. |
| `workflowRunAs`, `workflowRunAsCustomRoleName` | Na versão 3, como o passo do workflow foi executado: `Default`, `ProjectOwner` ou `CustomRole`, e o nome que a função tinha então. |
| `workflowRunAsGiverUserId`, `workflowRunAsGiverApiKeyId`, `workflowRunAsGiverName` | Na versão 3, com as permissões de quem ele foi executado: o id da pessoa ou da chave de API do projeto, e o nome que tinha então. Cada uma dessas cinco chaves é `null` quando nenhum workflow fez a alteração. |
| `changes` | Cada campo alterado: `field`, com `oldValue` e `newValue`, e na versão 2 `summary`. |

Um arquivo contém uma entrada por linha, compactado com gzip, e é arquivado pela hora da primeira entrada: `oneuptime/audit-logs/2026/10/24/09/20261024T091503Z_<first entry id>.ndjson.gz`.

Cada `oldValue` e `newValue` é o valor do campo: texto, um número, `true` ou `false`, ou JSON para uma configuração formada por várias partes. Um número de telefone, um endereço de e-mail ou uma URL é o seu texto, como `+14155550100`, e uma porta é o seu número.

Chaves, tokens e senhas nunca saem: são registrados como `[REDACTED]`, e os campos que ninguém pode ler ficam fora de todas as entradas.

## Versões do registro

| Versão | O que envia |
| --- | --- |
| `3` | Cada entrada diz também como foi executado o passo do workflow que fez a alteração, e com as permissões de quem, em cinco chaves depois de `workflowName`. |
| `2` | Cada alteração traz também `summary`: o que mudou, nas linhas que o registro de auditoria mostra, como `Added "Send Email" (send-email-1)` para um passo de um fluxo de trabalho ou o caminho que mudou no JSON, ou então `null`. As linhas nomeiam configurações e caminhos, nunca valores. |
| `1` | A entrada como foi enviada no início, sem `summary`. Os passos de um fluxo de trabalho saem como o seu tamanho antes e depois, como `3 steps and 2 connections`. |

Uma exportação nova envia a versão 3. Uma exportação salva antes da versão 2 continua enviando a versão 1, e uma salva antes da versão 3 continua enviando a versão 2, então o que a lê não precisa mudar nada: quando estiver pronto para o que uma versão mais nova acrescenta, clique em **Editar** na exportação e escolha a versão 3 em **Versão do registro**, em **Mais campos**. A versão vale para as entradas enviadas a partir daí, e cada entrada informa a sua em `schemaVersion`.

## Quando as entradas são enviadas

- **A cada minuto.** As entradas registradas há mais de um minuto são lidas da mais antiga para a mais recente e enviadas em lotes: até 5.000 entradas ou 16 MB por arquivo, e 500 entradas por requisição de webhook ou conexão de syslog.
- **Não se grava um arquivo para cada entrada.** Um arquivo é gravado quando um lote está cheio ou a primeira entrada dele tem cinco minutos.
- **Cada entrada uma vez, em ordem.** Depois de cada entrega, a exportação guarda a última entrada enviada, então uma reinicialização ou outro worker continua dali.
- **Uma repetição pode ser reconhecida.** Um lote enviado de novo depois de uma falha grava o mesmo nome de arquivo ou traz o mesmo `X-OneUptime-Batch-Id`, e cada entrada traz o próprio `id`.

## Quando um destino falha

Um lote é tentado três vezes, com poucos segundos de intervalo, e então a exportação espera antes de tentar de novo: um minuto, depois dois, quatro e assim por diante, até uma hora. A linha dela diz **Com falha**, e **Ver erro** mostra o que o destino respondeu, quando será a próxima tentativa e a partir de quando as entradas à espera de envio começam a ser excluídas, ou, depois que esse momento passar, desde quando estão sendo excluídas.

Nada é pulado: as entradas esperam no registro de auditoria, e a próxima entrega que funcionar recupera o atraso a partir da mais antiga. Ainda assim, cada entrada é excluída assim que fica mais antiga que a retenção com que foi registrada, enviada ou não, então corrija uma exportação com falha dentro desse prazo. Uma retenção mais longa só guarda por mais tempo as entradas registradas depois da mudança.

Uma exportação com falha envia um e-mail a quem pode corrigi-la: aos Proprietários do projeto na exportação de um projeto, e a todos os administradores mestres na da instância. O primeiro e-mail vai após 30 minutos de falhas, com o que o destino respondeu. Um segundo vai um dia antes de ser excluída a primeira das entradas que a exportação não enviou, com o momento em que entradas começam a ser perdidas. Se esse momento já passou, como quando **Exportar a partir de** volta mais longe que a retenção, o segundo e-mail vai no lugar do primeiro, após 30 minutos, e diz que entradas já estão sendo perdidas. Cada um vai uma vez enquanto as falhas duram, e uma entrega que funciona reinicia os dois.

Para pausar uma exportação, escolha **Desativar** no menu da linha dela: ela mantém a posição, e **Ativar** envia o que foi registrado nesse meio-tempo. No OneUptime Cloud, um projeto que sai do plano Enterprise para de exportar, e as exportações dele esperam sob o cartão de upgrade, onde podem ser desativadas ou excluídas. Quando você hospeda o OneUptime, a exportação para enquanto a licença não inclui os registros de auditoria, e continua de onde parou assim que uma licença os inclui.

## Solução de problemas

:::details O teste diz que o acesso foi negado
A chave, o token ou a conta de serviço não pode gravar onde a exportação grava. Dê a ela permissão para criar objetos na pasta, como mostra acima a seção de cada destino, e envie o teste de novo.
:::

:::details O teste não alcança o endereço
A exportação de um projeto no OneUptime Cloud não pode alcançar um endereço de rede privada. Quando você hospeda o OneUptime, ela pode, a menos que `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` seja `true`, e uma exportação configurada no Admin Dashboard sempre pode. Endereços de loopback e link-local nunca são alcançados.
:::

:::details Nada chega
Verifique se o registro de auditoria está ativado no projeto e se alguém alterou algo depois que a exportação foi salva. Um armazenamento só recebe um arquivo quando um lote está cheio ou tem cinco minutos. Por UDP, um firewall descarta mensagens sem avisar: verifique se o UDP pode chegar à porta do receptor.
:::

## Próximos passos

:::cards
- [Registros de auditoria](/docs/configuration/audit-logs): O que é registrado e por quanto tempo é mantido.
- [Usuários, equipes e permissões](/docs/permissions/index): Decidir quem pode configurar uma exportação.
- [Edição Enterprise](/docs/self-hosted/enterprise): Registros de auditoria em uma instalação auto-hospedada.
:::

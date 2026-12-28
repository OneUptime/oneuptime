# Backups

Faça backup de um OneUptime auto-hospedado em um armazenamento seu, com agendamento, e restaure-o pelo Admin Dashboard. Um backup contém o PostgreSQL, com seus projetos, monitores, incidentes, páginas de status e usuários, e o ClickHouse, com seus logs, traces e métricas. Os backups são mantidos por quantos dias você escolher, os mais antigos são excluídos para você, e qualquer backup pode ser restaurado no próprio local. Os backups fazem parte da Edição Enterprise.

:::cards
- [Configurar backups](#configurar-backups): Escolha um destino, teste-o e defina um agendamento.
- [Destinos](#destinos): O que cada destino recomendado pede.
- [Restaurar um backup](#restaurar-um-backup): O que é substituído e como os dados atuais ficam protegidos.
- [Mudar para um novo servidor](#mudar-para-um-novo-servidor): Restaure os backups de uma instalação em outra.
:::

## Como um backup funciona

```mermaid title="Um backup, etapa por etapa"
flowchart TB
    start["Chega a hora agendada<br/>ou Fazer backup agora"] --> check["Verificar o destino"]
    check --> postgres["Fazer backup<br/>do PostgreSQL"]
    postgres --> clickhouse["Fazer backup<br/>do ClickHouse"]
    clickhouse --> verify["Verificar o backup"]
    verify --> retention["Excluir backups antigos"]
```

- **Consistente.** O PostgreSQL é exportado em uma única transação, então o dump é o banco de dados como estava em um momento, enquanto o OneUptime continua funcionando. O ClickHouse faz backup de cada tabela como ela estava quando leu suas partes.
- **Direto para o destino.** A saída do `pg_dump` é enviada ao armazenamento à medida que é escrita, e o ClickHouse grava o próprio backup no armazenamento. Nada é gravado no disco do servidor, qualquer que seja o tamanho dos dados.
- **Verificado.** Antes de um backup contar, o dump no destino precisa ter o tamanho que foi gravado, o `pg_restore` precisa ler de volta, a partir do destino, o índice do dump, e o registro que o ClickHouse faz do backup dele precisa estar lá. Isso mostra que o dump é um arquivo `pg_dump` completo, não que os dados dele se restauram: um [teste de restauração](#testes-de-restauração) mostra isso. O SHA-256 do dump é guardado com o backup, e uma restauração o verifica antes de substituir qualquer coisa. Um backup que falha ou é cancelado exclui o que gravou, então o destino só guarda backups completos.
- **Criptografado.** Os backups chegam ao armazenamento por HTTPS, a menos que você informe um endpoint `http://`. Amazon S3, Google Cloud Storage, Azure Blob Storage e Cloudflare R2 criptografam tudo o que armazenam; em outro armazenamento, ative a criptografia em repouso do bucket. As credenciais do destino são armazenadas criptografadas e nunca mais são exibidas.
- **Um de cada vez.** Um backup, uma restauração ou um teste de restauração roda na instalação inteira de cada vez. Os outros esperam a vez deles: um backup agendado que vence enquanto outro roda começa assim que aquele termina.
- **Executado de novo depois de um reinício.** Quando o OneUptime reinicia durante um backup agendado, como acontece em uma atualização, o backup roda de novo 10 minutos depois. Ele roda de novo uma vez: se essa execução também for interrompida, o próximo backup roda no horário agendado. O que o backup interrompido gravou é excluído quando nada foi acrescentado a ele por 6 horas, pois o ClickHouse ainda pode estar gravando.
- **Um destino para cada instalação.** Um servidor que roda sobre uma cópia do banco de dados desta instalação, por exemplo para testar uma atualização, tem as mesmas configurações de backup: ele faz backup no mesmo destino e exclui os backups antigos de lá. Desative os backups agendados dele ou dê a ele um destino próprio.

Cada backup é uma pasta própria dentro da pasta do destino (`oneuptime/backups/`, a menos que você escolha outra), com o nome da hora em que começou, em UTC:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

O `manifest.json` é gravado por último: ele diz o que o backup contém e qual versão do OneUptime o fez.

## Antes de começar

- **A Edição Enterprise**, com uma licença que inclua backups. Os backups são executados durante o período de avaliação e o de carência. Sem licença, nenhum backup novo é feito, e restaurar e excluir backups continua funcionando. Veja [Edição Enterprise](/docs/self-hosted/enterprise).
- **Um administrador principal.** Os backups são configurados no Admin Dashboard.
- **Um bucket ou contêiner só para backups**, e credenciais que possam ler, gravar, listar e excluir nele.
- **Um destino que o ClickHouse também alcance.** O ClickHouse grava o próprio backup no armazenamento, então a rede dele precisa alcançar o armazenamento, assim como a do OneUptime.
- **Para restaurar o PostgreSQL, um usuário do banco de dados que possa criar bancos de dados.** Uma restauração grava em um novo banco de dados ao lado do ativo. O PostgreSQL que vem com o OneUptime se conecta como superusuário, que pode fazer isso.

## Configurar backups

:::steps
### Abrir a página de backups

No Admin Dashboard, vá para **Configurações → Backups** e clique em **Configurar backups**.

### Escolher para onde vão os backups

Escolha um dos destinos recomendados. O que cada um pede está em [Destinos](#destinos).

### Preencher a conexão

Preencha o que o destino pede. Uma pasta, uma região e as configurações que a maioria deixa como estão ficam em **Mais campos**, e **Guia de configuração** abre a seção do destino nesta página.

### Testar o destino

Clique em **Testar o destino**. O OneUptime grava, lê, lista e exclui um pequeno arquivo de teste, verifica se o `pg_dump` consegue fazer backup do seu PostgreSQL e pede ao ClickHouse que grave um backup de teste das definições das tabelas dele. Nada é salvo, e uma verificação que falha diz o que mudar.

### Escolher quando os backups são executados

Escolha **Com que frequência** e a hora em **Às (UTC)**, e para backups semanais o **Dia da semana**. **Manter backups por (dias)** é 30, a menos que você mude. Desative **Fazer backup do ClickHouse também** para fazer backup apenas do PostgreSQL.

### Começar a fazer backup

Clique em **Começar a fazer backup**. O primeiro backup é executado no próximo horário agendado, e **Fazer backup agora** inicia um na hora.
:::

A página então mostra como estão os backups: quando o último foi executado, qual era o tamanho e quanto tempo levou, e quando o próximo será executado. Um backup em andamento mostra a etapa em que está, e **Ver etapas** mostra cada etapa enquanto ela é executada.

## Destinos

| Destino | Armazenamento | Entra com |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | Uma chave de acesso |
| [Cloudflare R2](#cloudflare-r2) | Armazenamento compatível com S3 | Um token de API do R2 |
| [Backblaze B2](#backblaze-b2) | Armazenamento compatível com S3 | Uma chave de aplicativo |
| [Wasabi](#wasabi) | Armazenamento compatível com S3 | Uma chave de acesso |
| [MinIO](#minio) | Armazenamento compatível com S3 | Uma chave de acesso |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | Uma chave HMAC |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | Um token SAS ou uma chave de acesso |
| [Outro armazenamento compatível com S3](#outro-armazenamento-compatível-com-s3) | Armazenamento compatível com S3 | Uma chave de acesso |

Uma chave para o Amazon S3 ou outro armazenamento compatível com S3 precisa de `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` e `s3:AbortMultipartUpload` na pasta, e de nada mais:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::my-backups"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:DeleteObject",
        "s3:AbortMultipartUpload"
      ],
      "Resource": "arn:aws:s3:::my-backups/oneuptime/backups/*"
    }
  ]
}
```

### Amazon S3

| Campo | O que inserir |
| --- | --- |
| **Bucket** | O bucket em que os backups são gravados. Use-o somente para backups. |
| **Região** | A região do bucket. Começa em `us-east-1`. |
| **ID da chave de acesso** | Uma chave de acesso com as permissões acima. |
| **Chave de acesso secreta** | O segredo da chave. |
| **Pasta** | Em **Mais campos**. Se ficar vazio, os backups vão para `oneuptime/backups/`. |

O Amazon S3 criptografa todo arquivo que armazena, e o OneUptime pede isso a ele (SSE-S3) para cada arquivo que grava.

Um bucket com Object Lock e uma retenção padrão também serve: com as permissões acima, a chave do OneUptime não pode alterar nem remover um arquivo antes do fim dessa retenção, então seus backups estão a salvo até de quem assumir o controle deste servidor. **Manter backups por (dias)** continua tirando os backups antigos da lista, mas em um bucket assim apenas oculta os arquivos deles. O Amazon S3 os mantém, e cobra por eles, até que a retenção do bucket termine e uma regra de ciclo de vida do bucket exclua as versões não atuais. Para trazer um backup de volta, remova no Amazon S3 os marcadores de exclusão dos arquivos dele e depois escolha **Encontrar backups**.

### Cloudflare R2

Insira como **Endpoint** o endereço da API S3 da sua conta, `https://<account-id>.r2.cloudflarestorage.com`, nas configurações do bucket no R2. Depois insira o **Bucket**, e o **ID da chave de acesso** e a **Chave de acesso secreta** de um token de API do R2 que possa ler e gravar objetos nele. Ler backups de volta do R2 não custa nada.

### Backblaze B2

Insira como **Endpoint** o endpoint S3 do bucket, mostrado na página Buckets dele no Backblaze, como `https://s3.us-west-004.backblazeb2.com`. Depois insira o **Bucket**, e o ID e a chave de uma chave de aplicativo como **ID da chave de acesso** e **Chave de acesso secreta**. A região é obtida do endpoint.

### Wasabi

Insira como **Endpoint** a URL de serviço da região do bucket, como `https://s3.us-east-1.wasabisys.com`, depois o **Bucket** e uma chave de acesso. A região é obtida do endpoint.

### MinIO

Insira como **Endpoint** o endereço da API S3 do seu servidor MinIO, como `https://minio.example.com:9000`, depois o **Bucket** e uma chave de acesso cuja política possa ler, gravar, listar e excluir nele. O OneUptime e o ClickHouse precisam alcançar o endereço.

### Google Cloud Storage

Insira o **Bucket**, e a **Chave de acesso HMAC** e o **Segredo HMAC** de uma conta de serviço com o papel Storage Object Admin no bucket. Crie a chave nas configurações do Cloud Storage, na guia Interoperabilidade. O OneUptime e o ClickHouse alcançam o bucket pela API compatível com S3 do Cloud Storage.

### Azure Blob Storage

Insira a **Conta de armazenamento** e o **Contêiner**, e escolha em **Entrar com** como entrar: um **Token SAS** com permissões de leitura, adição, criação, gravação, exclusão e listagem no contêiner, ou uma **Chave de acesso** da conta de armazenamento. Um token SAS pode ser limitado ao contêiner, então é a escolha mais segura. **Nuvem** e **Pasta** ficam em **Mais campos**.

### Outro armazenamento compatível com S3

Para Ceph, DigitalOcean Spaces, Hetzner Object Storage e qualquer armazenamento com uma API S3, insira o endereço S3 dele como **Endpoint**, depois o **Bucket** e uma chave de acesso. **Região**, em **Mais campos**, só é necessária se o armazenamento pedir uma. Se ficar vazia, é obtida do endpoint, ou é `us-east-1`. Quando um endpoint interno Ceph RGW ou MinIO usar um certificado HTTPS assinado por uma CA privada, defina `ssl.trustedCaBundle` no Helm ou `TRUSTED_CA_CERTIFICATES_FILE` no Docker Compose para que tanto o OneUptime quanto o ClickHouse confiem nele automaticamente sem desativar a verificação TLS.

## Agendamento e retenção

| Configuração | O que faz |
| --- | --- |
| **Com que frequência** | **A cada hora**, **A cada 6 horas**, **A cada 12 horas**, **Todos os dias** ou **Toda semana**. Todos os dias atende à maioria das instalações. |
| **Às (UTC)** | A hora em que os backups começam, em UTC, com o seu próprio horário ao lado. A cada 6 ou 12 horas conta a partir dela: às `02:00`, os backups a cada 6 horas são executados às 02:00, 08:00, 14:00 e 20:00. Os backups a cada hora são executados na hora cheia. |
| **Dia da semana** | O dia em que os backups semanais são executados. |
| **Manter backups por (dias)** | De 1 a 3650 dias. 30, a menos que você mude. |
| **Fazer backup do ClickHouse também** | Ativado, a menos que você o desative. O backup do PostgreSQL é sempre feito. |
| **Teste semanal de restauração** | Em **Mais campos**. Desativado, a menos que você o ative. Veja [Testes de restauração](#testes-de-restauração). |

Depois de cada backup, os backups iniciados há mais de **Manter backups por (dias)** são excluídos, no destino e da lista, exceto o backup bem-sucedido mais recente, que é mantido por mais antigo que seja. Desativar os backups, ou uma licença que expira, nunca deixa você sem um backup para restaurar.

Com os backups agendados ativados, uma atualização que tem migrações de banco de dados a executar faz primeiro o backup do PostgreSQL, listado como **Antes de uma atualização**: veja [O backup feito antes de uma atualização](/docs/installation/upgrading#o-backup-feito-antes-de-uma-atualização). O mais recente desses backups também é mantido, por mais antigo que seja, até que o backup da próxima atualização dê certo.

**Desativar backups agendados**, no menu do cartão de status, interrompe o agendamento. **Fazer backup agora** continua funcionando, e nenhum backup é excluído. **Ativar** inicia o agendamento de novo.

## Restaurar um backup

:::warning O que uma restauração substitui
Uma restauração substitui os dados atuais pelos do backup. Tudo o que mudou desde que o backup foi feito é perdido, a menos que você faça backup dos dados atuais primeiro.
:::

:::steps
### Escolher o backup

Na tabela **Backups**, clique em **Restaurar** no backup para o qual voltar. O OneUptime verifica o backup primeiro: se os arquivos dele estão no destino e inalterados, qual versão do OneUptime o fez e se este servidor pode restaurá-lo.

### Escolher o que restaurar

Marque **PostgreSQL: projetos, monitores, incidentes, usuários**, **ClickHouse: logs, traces, métricas** ou ambos. A caixa de diálogo mostra quantos projetos, usuários e monitores o backup contém e quantos existem agora.

### Proteger os dados atuais

**Fazer backup dos dados atuais primeiro** está marcado: a restauração começa com um backup dos dados que ela substitui, para que você possa voltar a eles. Desmarque apenas se você tiver outra cópia, porque sem ela a restauração não pode ser desfeita.

### Confirmar

Digite `restore` e clique em **Restaurar**.
:::

Uma restauração é executada etapa por etapa, e a página mostra cada uma:

| Etapa | O que acontece |
| --- | --- |
| **Verificar o backup** | Os arquivos do backup estão lá, e esta instalação pode restaurá-lo. |
| **Fazer backup dos dados atuais** | Um backup dos dados atuais, a menos que você o tenha desmarcado. |
| **Restaurar o PostgreSQL** | O backup é restaurado em um novo banco de dados ao lado do ativo, e verificado. |
| **Restaurar o ClickHouse** | A telemetria ativa é deixada de lado, e a do backup é restaurada no lugar dela. |
| **Mudar para os dados restaurados** | O banco de dados restaurado recebe o nome do ativo, em um instante. |
| **Atualizar os dados restaurados** | As migrações de banco de dados desta versão são executadas nos dados restaurados, e a etapa diz de quem são as configurações de backup mantidas. |
| **Limpar** | O que foi deixado de lado é removido. |

O OneUptime continua funcionando com os dados atuais até a troca, e nada do que ele usa muda antes disso. Uma restauração que falha ou é cancelada antes da troca deixa tudo como estava, e uma que falha durante a troca recoloca o que tinha deixado de lado. A telemetria que chega enquanto o ClickHouse é restaurado não é armazenada. Depois que o PostgreSQL é restaurado, você pode ser desconectado: entre com uma conta que esteja no backup.

As configurações de backup também ficam no PostgreSQL. Quando o backup foi feito em outro destino, como um backup da produção restaurado em uma instalação de staging, a restauração mantém as próprias configurações de backup desta instalação: o destino, as credenciais, o agendamento e a retenção dela. Uma restauração que não consegue mantê-las desativa os backups agendados, e diz isso. Um backup feito no destino desta instalação, como na mudança para um novo servidor, traz de volta as configurações de backup com que foi feito. As credenciais são a exceção: a restauração mantém as desta instalação, as que acabaram de ler o backup, então uma chave trocada desde o backup continua trocada.

:::details A restauração diz que o backup foi feito com outro ENCRYPTION_SECRET
As credenciais que o OneUptime armazena, como a chave de um destino, são criptografadas com `ENCRYPTION_SECRET`. Defina o `ENCRYPTION_SECRET` com que o backup foi feito antes de restaurar, ou essas credenciais não poderão ser lidas depois, os logins com senha falharão, e o OneUptime pode não iniciar de novo até que você o defina. Para restaurá-lo mesmo assim, marque a caixa que diz isso na caixa de diálogo de restauração.
:::

## Testes de restauração

Um backup que foi gravado ainda não é um backup que se restaura. Ative o **Teste semanal de restauração**, em **Mais campos**, onde você escolhe quando os backups rodam, e uma vez por semana o OneUptime restaura o backup mais recente que deu certo, como uma restauração faria, mas em bancos de dados temporários ao lado dos que estão em uso. Nada do que o OneUptime usa muda, e os bancos de dados temporários são descartados quer o teste passe ou falhe.

| Etapa | O que acontece |
| --- | --- |
| **Verificar o backup** | O backup mais recente que deu certo está no destino, sem alterações, e esta instalação consegue restaurá-lo. |
| **Restaurar o PostgreSQL** | O dump é restaurado em um banco de dados temporário, o SHA-256 dele é verificado, e os projetos, usuários, monitores e páginas de status dele são contados e comparados com os do backup. |
| **Restaurar o ClickHouse** | A telemetria é restaurada em um banco de dados temporário, e as tabelas e linhas dela são contadas. |
| **Limpar** | Os bancos de dados temporários são descartados. |

O teste roda no horário dos backups, no **Dia da semana** deles, domingo, a menos que você tenha definido os backups semanais para outro dia. Ele espera o backup que roda nesse momento, para restaurar esse backup. A página Backups mostra quando o teste roda, ao lado do agendamento.

Um teste precisa de espaço para uma segunda cópia dos dados. O banco de dados temporário do PostgreSQL ocupa no servidor do PostgreSQL tanto disco quanto o banco de dados. O ClickHouse só é restaurado quando o disco dele tem livre cerca de 1,25 vez o tamanho do backup. Caso contrário, a etapa diz por quê, e o teste restaura e verifica só o PostgreSQL.

O cartão de status mostra como foi o último teste, **Testes de restauração** lista todos os testes, e **Ver etapas** mostra o que cada etapa encontrou. Um teste que falha é enviado por e-mail a todos os administradores mestres. A Configuração do servidor, no Admin Dashboard, mostra quando um teste passou pela última vez e quanto tempo a restauração levou. Com os testes ativados e nenhum aprovado em 30 dias, ela diz que não está comprovado que os backups se restauram, e a Integridade do OneUptime avisa.

Um teste precisa de uma licença que inclua backups, como um backup novo. Quando o OneUptime reinicia durante um teste, os bancos de dados temporários dele são descartados, e o próximo teste roda uma semana depois. Um teste assim diz que não pôde rodar, como diz um que não encontrou nenhum backup para restaurar ou não conseguiu criar o banco de dados temporário dele: ele não diz nada sobre o backup, e a Configuração do servidor não o conta como uma restauração que falhou.

## Mudar para um novo servidor

:::steps
### Definir o ENCRYPTION_SECRET primeiro

Antes que o novo servidor inicie pela primeira vez, dê a ele o `ENCRYPTION_SECRET` da instalação antiga e as outras chaves dela: no `config.env` no Docker Compose, nos valores do chart no Kubernetes, como diz [Mover o OneUptime](/docs/installation/move). Um backup se restaura em qualquer um dos dois, então isso também move uma instalação do Docker Compose para o chart do Helm. Sem o `ENCRYPTION_SECRET` antigo, as credenciais que o backup contém não podem ser lidas, os logins com senha falham, e o OneUptime pode não iniciar com os dados restaurados.

### Instalar o OneUptime no novo servidor

Instale a Edição Enterprise, na versão que fez os backups ou em uma mais recente.

### Configurar o mesmo destino

Em **Configurações → Backups**, configure o destino em que estão os seus backups. A página encontra os backups que já estão lá e os lista, prontos para restaurar. **Encontrar backups**, no menu do cartão de status, procura de novo.

### Restaurar o backup mais recente

Restaure-o como acima. Um backup feito por uma versão mais antiga do OneUptime é atualizado para esta versão. Um backup feito por uma versão mais recente pode ser restaurado depois que você atualizar.
:::

## Quando um backup falha

O cartão de status diz **O último backup falhou**, com o erro, e **Ver etapas** mostra a etapa em que ele parou e por quê. Todo administrador mestre também recebe um e-mail, no máximo uma vez a cada 12 horas enquanto os backups continuarem falhando. Uma restauração ou um teste de restauração que falha é sempre enviado por e-mail.

## Solução de problemas

:::details O ClickHouse não alcança o destino
O ClickHouse se conecta ao armazenamento por conta própria. Deixe a rede dele alcançar o endereço do destino, assim como a do OneUptime, e teste o destino de novo.
:::

:::details O pg_dump está ausente ou é antigo demais
A imagem Enterprise traz `pg_dump` e `pg_restore` 16, 17 e 18, que fazem backup do PostgreSQL 18 e de todas as versões anteriores. Em outra imagem, instale as ferramentas cliente do PostgreSQL ou defina `BACKUP_POSTGRES_BIN_DIR` como o diretório que as contém. O `pg_dump` precisa ser pelo menos tão novo quanto o seu servidor PostgreSQL.
:::

:::details Restaurar o PostgreSQL requer uma alteração
Uma restauração, e um teste de restauração, cria um banco de dados, o que o usuário de banco de dados do OneUptime precisa ter permissão para fazer. Execute isto no PostgreSQL como superusuário, com o seu `DATABASE_USERNAME` no lugar de `oneuptime`, e depois restaure de novo:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details Um backup está em um destino anterior
Depois que você muda o destino, os backups feitos no antigo continuam na lista, marcados como **Em um destino anterior**. Configure esse destino de novo para restaurar um deles, ou exclua-o da lista: os arquivos dele ficam onde estão.
:::

## Próximos passos

:::cards
- [Edição Enterprise](/docs/self-hosted/enterprise): Licenças e o que a Edição Enterprise acrescenta.
- [Atualização](/docs/installation/upgrading): Faça backup antes de cada atualização.
- [Docker Compose](/docs/installation/docker-compose): Execute o OneUptime em um único servidor.
- [Recuperação de desastres](/docs/installation/disaster-recovery): O que cada backup pode perder, e como ensaiar uma restauração.
:::

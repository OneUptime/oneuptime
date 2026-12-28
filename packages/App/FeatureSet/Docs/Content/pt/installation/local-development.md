# Desenvolvimento local

Execute o OneUptime a partir do código-fonte no seu próprio computador para trabalhar nele. O stack de desenvolvimento constrói cada serviço a partir da sua cópia do repositório. Para ver uma alteração, construa de novo a imagem do serviço a que ela pertence.

Para executar uma versão publicada, use o [Docker Compose](/docs/installation/docker-compose).

## Como o stack de desenvolvimento funciona

`npm run dev` prepara a sua cópia do repositório e depois inicia o stack definido em `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="O que npm run dev faz"
flowchart TB
    Dev["npm run dev"] --> Mode["Mudar config.env para desenvolvimento"]
    Mode --> Prep["Preparar ferramentas e Dockerfiles"]
    Prep --> Build["Construir as imagens que faltam"]
    Build --> Run["Iniciar os contêineres"]
    Src["Seu código-fonte"] -.->|"copiado em"| Build
    Run --> Change["Após uma alteração, reconstruir a imagem dela"]
```

| Etapa | O que acontece |
| --- | --- |
| Mudar para desenvolvimento | Define `ENVIRONMENT=development` em `config.env`. |
| Preparar | Pede a sua senha de sudo, instala as ferramentas que faltam (Git, curl, Node.js, Docker, gomplate, ts-node), executa `git pull` no seu branch atual, adiciona ao `config.env` as novas configurações de `config.example.env` e gera um `Dockerfile` a partir de cada `Dockerfile.tpl`. |
| Construir | Constrói a partir do código-fonte uma imagem para cada serviço que ainda não tem uma. A primeira construção demora um pouco. |
| Executar | Inicia os contêineres. Cada um executa o código com que a imagem dele foi construída. |
| Após uma alteração | Nada recarrega sozinho: construa de novo a imagem do serviço que você alterou, como explica [Trabalhar no código](#trabalhar-no-código). |

Quando a pasta `ee/` do repositório existe, o App carrega dela a Enterprise Edition. Defina `ONEUPTIME_EDITION=community` em `config.env` para executar a Community Edition.

## Antes de começar

| Você precisa de | Observações |
| --- | --- |
| **Docker** | Docker Desktop no macOS e no Windows, ou Docker Engine com o plugin Docker Compose v2 no Linux. |
| **Node.js 26 ou posterior, e npm** | A versão que o `package.json` do repositório pede, e a que a CI usa. |
| **Git** | Para clonar o repositório. |
| **Acesso sudo** | `npm run dev` pede a sua senha antes de instalar qualquer coisa. |
| **As portas 80 e 443 livres** | O stack serve o OneUptime em `http://localhost` (porta 80), e HTTPS na porta 443. |

## Iniciar o stack de desenvolvimento

:::steps
### Clonar o repositório

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Criar o config.env

```bash
cp config.example.env config.env
```

Os valores de exemplo funcionam como estão para o desenvolvimento. Você pode alterá-los, mas não precisa.

### Iniciar o stack

```bash
npm run dev
```

O comando pede a sua senha de sudo, depois constrói as imagens e inicia os contêineres em segundo plano. Acompanhe o App iniciar com `docker logs -f oneuptime-app-1`.

### Abrir o OneUptime

Abra o link de cadastro que o App escreve no log dele ao iniciar, na linha que começa com `Create the admin account at`, e cadastre-se. Só um link que contém o token de configuração do `config.env` pode criar a primeira conta. A primeira conta se torna o administrador mestre, que pode abrir o Admin Dashboard em `http://localhost/admin`.
:::

## Trabalhar no código

Os contêineres executam o código com que as imagens deles foram construídas, então salvar um arquivo ainda não muda nada. Construa de novo a imagem a que a sua alteração pertence e inicie o contêiner dela outra vez:

| Você alterou | Em | Comando |
| --- | --- | --- |
| O servidor | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Um painel ou as páginas de status | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Esta documentação | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| A página inicial | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Dê a qualquer outro serviço o nome que `Scripts/Dev/docker-compose.dev.yml` lhe dá, como `probe-1`. Só o `test-server` capta uma alteração quando você a salva: o código-fonte dele está montado no contêiner.

Antes de abrir um pull request, verifique a sua alteração no seu computador, fora dos contêineres. Para isso, instale as dependências uma vez: execute `npm install` na raiz do repositório, para o ESLint, e depois `npm run install-modules`, que apaga e reinstala os `node_modules` de cada pacote e demora um pouco.

:::steps
### Compilar o que você alterou

Execute o compilador em cada pacote que você alterou, por exemplo no App:

```bash
cd packages/App
npm run compile
```

### Executar o lint só nos seus arquivos

Na raiz do repositório, execute o lint nos arquivos que a sua branch alterou e corrija o que o ESLint consegue corrigir:

```bash
npm run fix-lint:changed
```

Ele pega cada arquivo que difere de `origin/main`, com commit ou não, e executa o ESLint uma vez para cada projeto TypeScript ao qual eles pertencem: um único `npx eslint` sobre os arquivos de vários pacotes fica sem memória. Para executar o lint em outros arquivos da mesma forma, informe-os depois de `--`:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Evite `npm run lint` e `npm run fix-lint`: eles executam o lint no repositório inteiro.

### Executar os testes que cobrem a sua alteração

No pacote, execute os arquivos de teste relevantes em vez da suíte inteira:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Compilar o servidor Rust

O servidor é escrito em Rust: os crates dele ficam em `rust/`, e os da Enterprise Edition em `ee/Rust/`. O stack de desenvolvimento o compila a partir da sua cópia do repositório em um contêiner Linux (`rust/Dockerfile.app`), inclusive no macOS.

Para compilá-lo com `cargo` fora dos contêineres, use Linux. No Debian ou Ubuntu, instale `build-essential`, `pkg-config` e `libssl-dev`, e o Rust com o rustup, que pega a versão de `rust/rust-toolchain.toml`. No macOS, execute o `cargo` em uma VM Linux ou em um contêiner Linux: um `cargo build` nativo no macOS ainda não funciona ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Migrações de banco de dados

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md), no repositório, explica como escrever uma e do que a versão anterior precisa para continuar funcionando. Em resumo:

| Banco de dados | Como adicionar uma migração |
| --- | --- |
| PostgreSQL | Em `rust/`, execute `cargo run --bin oneuptime -- generate schema-unpack` e altere o esquema que o comando grava. Traga-o de volta com `generate schema-pack` e depois execute `generate all`, ambos do mesmo modo. Escreva as instruções em `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` e liste o arquivo em `rust_schema_migrations()` em `rust/crates/ou-db-pg/src/release.rs`: ele só é executado depois de listado ali. |
| ClickHouse | Adicione uma entrada a `BUILTIN_CLICKHOUSE_MIGRATIONS` em `rust/crates/ou-db-ch/src/schema.rs`, seguindo as existentes. |

## Referência

### Comandos

Execute-os na raiz do repositório.

| Tarefa | Comando |
| --- | --- |
| Iniciar o stack, ou aplicar alterações do `config.env` | `npm run dev` |
| Ver uma alteração em um serviço, como `app` | `npm run build --services=app && npm run dev --services=app` |
| Reconstruir todas as imagens, após uma mudança de dependências | `npm run build`, depois `npm run dev` |
| Reconstruir as imagens do zero | `npm run force-build-dev`, depois `npm run dev` |
| Listar os contêineres em execução | `docker ps` |
| Acompanhar os logs de um serviço | `docker logs -f oneuptime-app-1` |
| Parar o stack e remover os seus contêineres | `npm run down` |

`npm run down` mantém os seus dados: os volumes do PostgreSQL e do ClickHouse continuam existindo.

### Portas

O stack de desenvolvimento publica os armazenamentos de dados, para que você possa se conectar a eles com as suas próprias ferramentas. As senhas estão em `config.env`.

| Serviço | Endereço | Entrar com |
| --- | --- | --- |
| OneUptime | `http://localhost` | A conta que você criou |
| PostgreSQL | `localhost:5400` | Usuário `postgres`, banco `oneuptimedb`, senha `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (nativo) | Usuário `default`, banco `oneuptime`, senha `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Senha `VALKEY_PASSWORD` |

## Solução de problemas

:::details npm run dev para no git pull
`npm run dev` executa `git pull` no seu branch atual antes de construir. O Git se recusa num branch sem upstream, ou quando o pull sobrescreveria as suas alterações não commitadas. Defina o upstream do branch (por exemplo, enviando-o com `git push -u origin <branch>`) ou faça commit do seu trabalho e execute `npm run dev` de novo.
:::

:::details npm run dev para ao instalar uma ferramenta
Instale você mesmo essa ferramenta, por exemplo o gomplate ou o ts-node, e execute `npm run dev` de novo: ele pula toda ferramenta que já está instalada.
:::

:::details Um serviço falha depois que você alterou as dependências dele
As imagens ainda contêm as dependências antigas. Reconstrua-as com `npm run build` e inicie o stack de novo com `npm run dev`. Se não bastar, reconstrua do zero com `npm run force-build-dev`.
:::

:::details A porta 80 ou 443 já está em uso
Outro programa no seu computador, muitas vezes um servidor web local, ocupa a porta. Pare-o e execute `npm run dev` de novo.
:::

## Próximos passos

:::cards
- [Arquitetura auto-hospedada](/docs/self-hosted/architecture): Como os serviços que você acabou de iniciar se encaixam.
- [Docker Compose](/docs/installation/docker-compose): Executar uma versão publicada num servidor.
- [Referência da API](/docs/api-reference/api-reference): Chamar a API da sua instância local.
:::

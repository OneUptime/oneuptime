# Desarrollo local

Ejecuta OneUptime desde el código fuente en tu propio equipo para trabajar en él. El entorno de desarrollo construye cada servicio a partir de tu copia del repositorio. Para ver un cambio, vuelve a construir la imagen del servicio al que pertenece.

Para ejecutar una versión publicada, usa [Docker Compose](/docs/installation/docker-compose).

## Cómo funciona el entorno de desarrollo

`npm run dev` prepara tu copia del repositorio y luego inicia el stack definido en `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Qué hace npm run dev"
flowchart TB
    Dev["npm run dev"] --> Mode["Cambiar config.env a desarrollo"]
    Mode --> Prep["Preparar herramientas y Dockerfiles"]
    Prep --> Build["Construir las imágenes que faltan"]
    Build --> Run["Iniciar los contenedores"]
    Src["Tu código fuente"] -.->|"copiado en"| Build
    Run --> Change["Tras un cambio, reconstruir su imagen"]
```

| Etapa | Qué ocurre |
| --- | --- |
| Cambio a desarrollo | Establece `ENVIRONMENT=development` en `config.env`. |
| Preparación | Pide tu contraseña de sudo, instala las herramientas que faltan (Git, curl, Node.js, Docker, gomplate, ts-node), ejecuta `git pull` en tu rama actual, añade a `config.env` los ajustes nuevos de `config.example.env` y genera un `Dockerfile` a partir de cada `Dockerfile.tpl`. |
| Construcción | Construye desde el código fuente una imagen para cada servicio que aún no tiene. La primera construcción tarda un rato. |
| Ejecución | Inicia los contenedores. Cada uno ejecuta el código con el que se construyó su imagen. |
| Tras un cambio | Nada se recarga solo: vuelve a construir la imagen del servicio que has cambiado, como explica [Trabajar en el código](#trabajar-en-el-código). |

Cuando existe la carpeta `ee/` del repositorio, la App carga desde ella la Enterprise Edition. Establece `ONEUPTIME_EDITION=community` en `config.env` para ejecutar la Community Edition.

## Antes de empezar

| Necesitas | Notas |
| --- | --- |
| **Docker** | Docker Desktop en macOS y Windows, o Docker Engine con el plugin Docker Compose v2 en Linux. |
| **Node.js 26 o posterior, y npm** | La versión que pide el `package.json` del repositorio, y la que usa la CI. |
| **Git** | Para clonar el repositorio. |
| **Acceso sudo** | `npm run dev` pide tu contraseña antes de instalar nada. |
| **Los puertos 80 y 443 libres** | El stack sirve OneUptime en `http://localhost` (puerto 80), y HTTPS en el puerto 443. |

## Iniciar el entorno de desarrollo

:::steps
### Clonar el repositorio

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Crear config.env

```bash
cp config.example.env config.env
```

Los valores de ejemplo sirven tal cual para el desarrollo. Puedes cambiarlos, pero no hace falta.

### Iniciar el stack

```bash
npm run dev
```

Pide tu contraseña de sudo, luego construye las imágenes e inicia los contenedores en segundo plano. Sigue el arranque de la App con `docker logs -f oneuptime-app-1`.

### Abrir OneUptime

Abre el enlace de registro que la App escribe en su registro al arrancar, en la línea que empieza por `Create the admin account at`, y regístrate. Solo un enlace que contiene el token de configuración de `config.env` puede crear la primera cuenta. La primera cuenta se convierte en el administrador maestro, que puede abrir el Admin Dashboard en `http://localhost/admin`.
:::

## Trabajar en el código

Los contenedores ejecutan el código con el que se construyeron sus imágenes, así que guardar un archivo no cambia nada todavía. Vuelve a construir la imagen a la que pertenece tu cambio e inicia de nuevo su contenedor:

| Has cambiado | En | Comando |
| --- | --- | --- |
| El servidor | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Un panel o las páginas de estado | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Esta documentación | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| La página de inicio | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Nombra cualquier otro servicio como lo hace `Scripts/Dev/docker-compose.dev.yml`, por ejemplo `probe-1`. Solo `test-server` toma un cambio al guardarlo: su código fuente está montado en su contenedor.

Antes de abrir un pull request, comprueba tu cambio en tu equipo, fuera de los contenedores. Para ello, instala las dependencias una vez: ejecuta `npm install` en la raíz del repositorio, para ESLint, y luego `npm run install-modules`, que borra y reinstala los `node_modules` de cada paquete y tarda un rato.

:::steps
### Compilar lo que cambiaste

Ejecuta el compilador en cada paquete que cambiaste, por ejemplo en la App:

```bash
cd packages/App
npm run compile
```

### Pasar el linter solo a tus archivos

Desde la raíz del repositorio, pasa el linter a los archivos que cambió tu rama y corrige lo que ESLint pueda corregir:

```bash
npm run fix-lint:changed
```

Toma cada archivo que difiere de `origin/main`, confirmado o no, y ejecuta ESLint una vez por cada proyecto de TypeScript al que pertenecen: un solo `npx eslint` sobre los archivos de varios paquetes se queda sin memoria. Para pasar el linter a otros archivos de la misma forma, nómbralos después de `--`:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Evita `npm run lint` y `npm run fix-lint`: pasan el linter a todo el repositorio.

### Ejecutar las pruebas que cubren tu cambio

Desde el paquete, ejecuta los archivos de prueba que importan en lugar de toda la suite:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Compilar el servidor de Rust

El servidor está escrito en Rust: sus crates están en `rust/`, y los de la Enterprise Edition en `ee/Rust/`. El entorno de desarrollo lo compila a partir de tu copia del repositorio en un contenedor Linux (`rust/Dockerfile.app`), también en macOS.

Para compilarlo con `cargo` fuera de los contenedores, usa Linux. En Debian o Ubuntu, instala `build-essential`, `pkg-config` y `libssl-dev`, y Rust con rustup, que toma la versión de `rust/rust-toolchain.toml`. En macOS, ejecuta `cargo` en una máquina virtual Linux o en un contenedor Linux: un `cargo build` nativo en macOS todavía no funciona ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Migraciones de base de datos

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md), en el repositorio, explica cómo escribir una y qué necesita la versión anterior para seguir funcionando. En resumen:

| Base de datos | Cómo añadir una migración |
| --- | --- |
| PostgreSQL | En `rust/`, ejecuta `cargo run --bin oneuptime -- generate schema-unpack` y cambia el esquema que escribe. Vuelve a incorporarlo con `generate schema-pack` y después ejecuta `generate all`, ambos de la misma forma. Escribe las sentencias en `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` y añade el archivo a `rust_schema_migrations()` en `rust/crates/ou-db-pg/src/release.rs`: no se ejecuta hasta que aparece ahí. |
| ClickHouse | Añade una entrada a `BUILTIN_CLICKHOUSE_MIGRATIONS` en `rust/crates/ou-db-ch/src/schema.rs`, siguiendo las existentes. |

## Referencia

### Comandos

Ejecútalos desde la raíz del repositorio.

| Tarea | Comando |
| --- | --- |
| Iniciar el stack, o aplicar cambios de `config.env` | `npm run dev` |
| Ver un cambio en un servicio, como `app` | `npm run build --services=app && npm run dev --services=app` |
| Reconstruir todas las imágenes, tras un cambio de dependencias | `npm run build`, luego `npm run dev` |
| Reconstruir las imágenes desde cero | `npm run force-build-dev`, luego `npm run dev` |
| Listar los contenedores en ejecución | `docker ps` |
| Seguir los registros de un servicio | `docker logs -f oneuptime-app-1` |
| Detener el stack y eliminar sus contenedores | `npm run down` |

`npm run down` conserva tus datos: los volúmenes de PostgreSQL y ClickHouse sobreviven.

### Puertos

El entorno de desarrollo publica los almacenes de datos para que puedas conectarte a ellos con tus propias herramientas. Las contraseñas están en `config.env`.

| Servicio | Dirección | Inicia sesión con |
| --- | --- | --- |
| OneUptime | `http://localhost` | La cuenta que creaste |
| PostgreSQL | `localhost:5400` | Usuario `postgres`, base de datos `oneuptimedb`, contraseña `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (nativo) | Usuario `default`, base de datos `oneuptime`, contraseña `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Contraseña `VALKEY_PASSWORD` |

## Solución de problemas

:::details npm run dev se detiene en git pull
`npm run dev` ejecuta `git pull` en tu rama actual antes de construir. Git se niega en una rama sin upstream, o cuando el pull sobrescribiría tus cambios sin confirmar. Configura el upstream de la rama (por ejemplo, subiéndola con `git push -u origin <branch>`) o confirma tu trabajo, y vuelve a ejecutar `npm run dev`.
:::

:::details npm run dev se detiene al instalar una herramienta
Instala tú mismo esa herramienta, por ejemplo gomplate o ts-node, y vuelve a ejecutar `npm run dev`: omite todas las herramientas que ya están instaladas.
:::

:::details Un servicio falla después de cambiar sus dependencias
Las imágenes aún contienen las dependencias antiguas. Reconstrúyelas con `npm run build` y vuelve a iniciar el stack con `npm run dev`. Si no basta, reconstruye desde cero con `npm run force-build-dev`.
:::

:::details El puerto 80 o 443 ya está en uso
Otro programa de tu equipo, a menudo un servidor web local, ocupa el puerto. Detenlo y vuelve a ejecutar `npm run dev`.
:::

## Próximos pasos

:::cards
- [Arquitectura autoalojada](/docs/self-hosted/architecture): Cómo encajan los servicios que acabas de iniciar.
- [Docker Compose](/docs/installation/docker-compose): Ejecutar una versión publicada en un servidor.
- [Referencia de la API](/docs/api-reference/api-reference): Llamar a la API de tu instancia local.
:::

# Servidor MCP

El servidor MCP de OneUptime permite que un asistente de IA trabaje directamente con tu proyecto de OneUptime. Conecta Claude, Cursor, VS Code con GitHub Copilot o cualquier otro cliente del Model Context Protocol (MCP) y pídele que examine un incidente, consulte logs y trazas, reconozca una alerta o configure un monitor: llama a las herramientas de OneUptime con tus permisos, o con los de una clave de API.

:::cards
- [Conectar un cliente](#conectar-un-cliente): Dale a tu cliente la dirección del servidor e inicia sesión.
- [Iniciar sesión con OneUptime](#iniciar-sesión-con-oneuptime): Qué puede hacer un cliente conectado y cómo desconectarlo.
- [Obtener tu clave de API](#obtener-tu-clave-de-api): Para un agente que se ejecuta sin supervisión.
- [Solución de problemas](#solución-de-problemas): Problemas de inicio de sesión, de permisos y de conexión.
:::

Esta página trata de los asistentes de IA que se conectan a OneUptime. Para que, en cambio, OneUptime AI use las herramientas de otros servidores MCP, como los de AWS o GitHub, consulta [Servidores MCP externos](/docs/ai/external-mcp-servers).

## Cómo funciona

El servidor MCP forma parte de cada instancia de OneUptime, en `/mcp` en la misma dirección que el panel, y usa el transporte streamable HTTP. No hay nada que instalar.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Autoalojado**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Cómo llega un cliente a tu proyecto"
flowchart TB
    C["Tu cliente MCP:<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP a /mcp"| M["El servidor MCP<br/>de OneUptime"]
    M --> W{"¿Cómo se<br/>identifica<br/>el cliente?"}
    W -->|"inició sesión"| P["Como tú, en el<br/>proyecto<br/>que elegiste"]
    W -->|"una clave<br/>de API"| K["Como la<br/>clave, en<br/>el proyecto<br/>de la clave"]
    W -->|"ninguna<br/>de las dos"| U["Solo herramientas<br/>de páginas de<br/>estado públicas"]
    P --> A["La API de<br/>OneUptime,<br/>con exactamente<br/>esos permisos"]
    K --> A
```

El servidor no tiene estado: no emite ids de sesión y cada petición es independiente, así que funciona detrás de balanceadores de carga y con varias réplicas.

## Qué cubren las herramientas

- **Monitores**: crear y configurar monitores, comprobar su estado y revisar su historial.
- **Respuesta a incidentes**: crear, reconocer y resolver incidentes, añadir notas internas o públicas y seguirlos hasta su resolución.
- **Alertas**: reconocer y resolver alertas, añadir notas y gestionar los estados y las severidades de las alertas.
- **Equipos y guardias**: gestionar equipos y políticas de guardia.
- **Páginas de estado**: gestionar páginas de estado y publicar anuncios.
- **Mantenimiento programado**: crear y gestionar eventos de mantenimiento.
- **Telemetría**: consultar logs, métricas, trazas, excepciones, logs de monitores, eventos de seguridad y más, solo lectura.

Hay herramientas de crear, obtener, listar, actualizar, eliminar y contar para 68 tipos de registro, herramientas de listar y contar para 9 tipos de telemetría, y herramientas pensadas para la respuesta a incidentes. Un tipo de registro sin ningún campo que puedas cambiar una vez creado, como el vínculo de un incidente con una alerta, no tiene herramienta de actualizar. Las herramientas de solo lectura llevan `readOnlyHint` y toda herramienta que cambia algo lleva `destructiveHint`, así que un cliente puede ejecutar por su cuenta las llamadas de solo lectura y preguntarte antes de cualquier cambio. `openWorldHint` marca las herramientas que van más allá de tu proyecto: las herramientas de páginas de estado públicas; los cambios que se muestran en una página de estado y se envían a sus suscriptores, como un incidente nuevo, un cambio de su estado o una nota pública; las invitaciones, que se envían por correo electrónico a personas que aún no tienen por qué estar en tu proyecto; y las herramientas que crean o cambian un monitor, un almacén de datos o una herramienta de BI, ya que después OneUptime accede a la dirección que le das. Una llamada a herramienta fallida vuelve como resultado de la herramienta (`isError: true`) con un `statusCode`, los detalles y una sugerencia, no como un error del protocolo MCP, así que el agente puede leer el fallo y corregirse. De forma predeterminada, `tools/list` devuelve el conjunto curado `core` (hasta 60 herramientas) para que los clientes IDE respeten sus límites; añada `?toolsets=core,incidents,monitors,telemetry` o `?toolsets=all` para elegir qué grupos se listan. Los campos de fecha y color aceptan cadenas ISO-8601 simples (`"2026-07-04T00:00:00Z"`) y colores hexadecimales (`"#ff0000"`) además de objetos tipados.

## Antes de empezar

- Una instancia de OneUptime: OneUptime Cloud o autoalojada.
- Un cliente MCP, como Claude Code, Claude, VS Code con GitHub Copilot o Cursor.
- Una cuenta de OneUptime con la que iniciar sesión, o una clave de API de OneUptime para un agente que se ejecuta sin supervisión. Las herramientas de páginas de estado públicas no necesitan ninguna de las dos.
- En OneUptime Cloud, el plan Growth o superior: conectar un cliente MCP está disponible en los mismos planes que las claves de API.

## Conectar un cliente

Dale al cliente la dirección del servidor y nada más. La primera vez que necesite tus datos, abrirá OneUptime en tu navegador para que inicies sesión (consulta [Iniciar sesión con OneUptime](#iniciar-sesión-con-oneuptime)). En una instancia autoalojada, usa `https://your-oneuptime-domain.com/mcp` en lugar de `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Después ejecuta `/mcp` dentro de Claude Code y elige **oneuptime** para iniciar sesión.
@tab Claude
En Claude, abre **Customize → Connectors**, elige **Add custom connector** e introduce `https://oneuptime.com/mcp`. Claude te pide que inicies sesión en OneUptime la primera vez que necesita tus datos.
@tab VS Code
Añade esto a tu configuración de MCP (consulta [VS Code con GitHub Copilot](#vs-code-con-github-copilot) para saber dónde está). VS Code abre OneUptime para que inicies sesión cuando arrancas el servidor:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
En ChatGPT, abre Configuración > Aplicaciones y conectores, elige Crear e introduce `https://oneuptime.com/mcp`. ChatGPT te pedirá que inicies sesión en OneUptime la primera vez que necesite tus datos.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Luego ejecuta `codex mcp login oneuptime` para iniciar sesión.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Cualquier otro cliente que admita la autorización de MCP funciona igual: dale la dirección y descubre todo lo demás. Consulta [Iniciar sesión (OAuth 2.1)](#iniciar-sesión-oauth-21) para el protocolo.

El panel también tiene estos pasos, con la dirección de tu instancia ya rellenada: **Ajustes del proyecto → IA → Servidor MCP**. Y desde cualquier recurso (un monitor, un incidente, una página de estado, etc.), despliega **Desarrolladores** en su menú lateral y elige **Asistentes de IA**: esa página también sugiere prompts que nombran el recurso y su ID, para que el asistente lo encuentre enseguida. Para un recurso para el que el servidor MCP aún no tiene herramientas, como un grupo de monitores, la página muestra cómo un asistente que puede ejecutar comandos puede trabajar con él a través de la API REST.

## Iniciar sesión con OneUptime

La forma más sencilla de conectar es darle a tu cliente MCP la dirección del servidor y nada más. La primera vez que el cliente necesite tus datos, abrirá una página de OneUptime en tu navegador:

:::steps
1. Inicia sesión en OneUptime, si todavía no lo has hecho.
2. Elige el proyecto en el que debe trabajar el cliente.
3. Elige **Lectura y escritura** o **Solo lectura**.
4. Haz clic en **Autorizar**.
:::

Entonces el cliente actúa como tú en ese proyecto. No hay ninguna clave de API que crear, copiar o rotar, y no se guarda nada secreto en un archivo de configuración.

Lo que puede hacer un cliente conectado:

- **Tiene tus permisos, y nunca más.** Lo que tus equipos te permiten hacer en el proyecto es lo que puede hacer el cliente. Si cambia tu rol o dejas el proyecto, eso se aplica desde la siguiente petición del cliente. Dejar el proyecto también desconecta el cliente: se elimina su autorización, y lo vuelves a conectar si regresas al proyecto.
- **Solo lectura significa solo lectura.** Un cliente autorizado como solo lectura puede usar las herramientas `get_`, `list_` y `count_`. Las herramientas que crean, actualizan, eliminan, reconocen o resuelven se rechazan, tanto en el servidor MCP como en la API de OneUptime que hay detrás. Nunca puedes dar a un cliente más acceso del que pidió.
- **Es para un solo proyecto.** Para usar un segundo proyecto, vuelve a conectar el cliente y elige ese proyecto.
- **Solo funciona a través del servidor MCP.** El token de acceso del cliente lo acepta el endpoint MCP y ningún otro sitio. No se puede usar para llamar directamente a la API REST de OneUptime.
- **Los administradores de la instancia no reciben un trato especial.** Un cliente conectado por un administrador maestro tiene lo que los equipos de esa persona le conceden en el proyecto, no acceso a toda la instancia.

### Gestionar los clientes conectados

Cada cliente conectado iniciando sesión aparece en **Ajustes del proyecto → IA → Servidor MCP**, en **Clientes MCP conectados**, con quién lo conectó, qué puede hacer y cuándo se usó por última vez. Ves los clientes que conectaste tú; los Propietarios del proyecto y Administradores del proyecto ven los de todos.

Haz clic en **Desconectar** para cerrar la sesión de un cliente. Deja de funcionar al instante.

Un cliente sigue conectado mientras se use. Uno que no se ha usado en 30 días tiene que volver a iniciar sesión.

### Controlar quién puede conectar clientes

Por defecto, cualquier miembro del proyecto puede conectar un cliente MCP. Para impedírselo a los miembros de un equipo, abre la página **Permisos** del equipo, abre **Más ajustes** al final y añade el permiso **Authorize MCP Client** en **Bloquear permisos**. Los clientes que esos miembros ya habían conectado dejan de funcionar al instante.

Si el proyecto exige inicio de sesión único, inicia sesión en el proyecto con SSO en tu navegador antes de autorizar un cliente. La conexión del cliente dura lo mismo que ese inicio de sesión SSO; cuando caduca, o el proveedor de SSO con el que iniciaste sesión se desactiva o se elimina, vuelve a conectar el cliente.

En OneUptime Cloud, conectar un cliente MCP está disponible en los mismos planes que las claves de API (Growth y superiores).

En la Enterprise Edition, cada cambio que hace un cliente conectado queda registrado en el registro de auditoría a nombre de la persona que lo conectó, con el nombre del cliente. Los cambios hechos con una clave de API muestran el nombre de la clave.

## Obtener tu clave de API

Usa una clave de API para un agente que se ejecuta sin supervisión, como una tarea programada o un pipeline de CI, donde no hay nadie para iniciar sesión.

:::steps
### Crea la clave

Ve a **Ajustes del proyecto → Avanzado → Claves de API** y haz clic en **Crear Clave de API**. Ponle un nombre, como "MCP Server".

### Elige qué puede hacer

En **Acceso**, elige **Visor** para un agente que solo lee, o **Administrador del proyecto** para uno que además crea, actualiza y elimina (consulta [Permisos de las claves de API](#permisos-de-las-claves-de-api)).

### Copia la clave

Haz clic en **Crear Clave de API**. OneUptime muestra la clave una sola vez, en el diálogo **Copia tu clave de API**: cópiala antes de pulsar **Hecho**.
:::

Las claves de API pertenecen a un proyecto: el servidor MCP toma el proyecto de la clave, así que las herramientas de creación nunca necesitan un argumento `projectId`.

> [!WARNING]
> Nunca le des a un agente de IA una clave maestra. Una clave de API maestra de OneUptime también se acepta en esta cabecera y concede acceso de administrador a toda la instancia. Usa siempre una clave de API de proyecto con lo mínimo que necesita el agente: una clave de solo lectura basta para todas las herramientas `get_`, `list_` y `count_`.

## Conectar con una clave de API

Envía la clave en la cabecera `x-api-key`. A una petición que lleva una clave de API nunca se le pide iniciar sesión. En una instancia autoalojada, usa tu propio dominio en lugar de `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Añade esto a `claude_desktop_config.json`, en `~/Library/Application Support/Claude/` en macOS, `%APPDATA%\Claude\` en Windows o `~/.config/Claude/` en Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
La variable de entrada con `"password": true` pide la clave cuando arranca el servidor, en lugar de guardarla en texto plano:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code con GitHub Copilot

VS Code 1.99 y posteriores admiten servidores MCP de forma nativa en GitHub Copilot Chat.

:::steps
### Comprueba lo que necesitas

VS Code 1.99 o posterior, con la extensión GitHub Copilot instalada y con la sesión iniciada, y GitHub Copilot Chat activado.

### Abre la configuración de MCP

Pulsa `Ctrl+Shift+P` (`Cmd+Shift+P` en macOS), escribe "MCP: Open User Configuration" y pulsa Intro. Abre, o crea, el archivo `mcp.json`. Para un solo espacio de trabajo, crea en su lugar `.vscode/mcp.json` dentro de él.

### Añade OneUptime

Pega la configuración de VS Code de arriba: la que no lleva clave, para iniciar sesión, o la que lleva una clave de API.

### Arranca el servidor

Pulsa `Ctrl+Shift+P` (`Cmd+Shift+P` en macOS), escribe "MCP: List Servers" y elige **oneuptime** para arrancarlo. VS Code te pide la primera vez que confíes en el servidor, y después que inicies sesión o que introduzcas tu clave de API.

### Pregunta a Copilot

Abre GitHub Copilot Chat en modo agente y pregunta, por ejemplo, "¿Qué monitores tengo en OneUptime?", "Muéstrame los incidentes recientes" o "Crea un nuevo monitor para https://example.com".
:::

## Autenticación

El servidor MCP funciona de tres maneras.

### Herramientas públicas (sin autenticación)

Sin una clave de API ni un inicio de sesión, un cliente puede usar las herramientas públicas:

- **`oneuptime_help`**: ayuda y orientación sobre las herramientas MCP de OneUptime
- **`oneuptime_list_resources`**: los recursos y lo que puedes hacer con cada uno
- **`oneuptime_describe_resource`**: los campos de un recurso y cómo filtrar, ordenar y seleccionar por ellos
- **`search_docs`**: buscar en la documentación integrada de OneUptime
- **`read_docs`**: leer una página de documentación completa en Markdown
- **`get_public_status_page_overview`**: la vista general de una página de estado pública
- **`get_public_status_page_incidents`**: los incidentes de una página de estado pública
- **`get_public_status_page_scheduled_maintenance`**: sus eventos de mantenimiento
- **`get_public_status_page_announcements`**: sus anuncios

Las herramientas de páginas de estado públicas reciben el ID de una página de estado (un UUID) o su nombre de dominio. Para usar solo estas, conéctate con la dirección y sin credenciales:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

Los propietarios de una página de estado pueden desactivar el acceso MCP para esa página: en la página de estado, abre **Uso compartido e informes** en la sección **Avanzado** de su menú lateral, abre la pestaña **MCP** y desactiva **Habilitar servidor MCP**. El interruptor se guarda en cuanto lo cambias. El acceso MCP está activado por defecto. Mientras está desactivado, las cuatro herramientas `get_public_status_page_*` devuelven un error para esa página de estado; el sitio web de la página de estado, su feed RSS y su API JSON pública no se ven afectados, y las herramientas de páginas de estado que necesitan inicio de sesión (`get_status_page`, `list_status_pages`, etc.) siguen funcionando para el propio proyecto de la página.

### Iniciar sesión (OAuth 2.1)

Cualquier otra herramienta necesita saber quién llama. Un cliente que no envía credenciales y llama a una de ellas recibe `401 Unauthorized` con una cabecera `WWW-Authenticate` que apunta a los metadatos de recurso protegido del servidor. Esa es la señal a la que reacciona un cliente MCP para que inicies sesión; `initialize`, `tools/list` y las herramientas públicas nunca la piden.

El servidor implementa la [especificación de autorización de MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flujo**: authorization code de OAuth 2.1 con PKCE (solo `S256`). Los tokens de acceso se envían como `Authorization: Bearer`.
- **Descubrimiento**: metadatos de recurso protegido (RFC 9728) y metadatos del servidor de autorización (RFC 8414). El emisor y el recurso son ambos `https://<host>/mcp`.
- **Identidad del cliente**: un Client ID Metadata Document (el ID de cliente es una URL `https` que el servidor obtiene) o el registro dinámico de clientes (RFC 7591). Ningún cliente tiene que ser registrado por un administrador.
- **Alcances**: `mcp:read` para las herramientas `get_`, `list_` y `count_`; `mcp:write` añade todas las herramientas que cambian algo e incluye `mcp:read`. Un token de solo lectura que llama a una herramienta de escritura recibe `403` con `error="insufficient_scope"`.
- **Duración de los tokens**: un token de acceso dura una hora. Un token de actualización dura 30 días y se sustituye cada vez que se usa; usar un token de actualización que ya se sustituyó termina la conexión.
- **Indicadores de recurso** (RFC 8707): un token se emite para `https://<host>/mcp` y no se acepta en ningún otro sitio.
- **Revocación** (RFC 7009): revocar cualquiera de los dos tokens termina la conexión.

### Clave de API

Un agente que se ejecuta sin supervisión envía una clave de API de OneUptime en una de estas cabeceras:

- `x-api-key`: tu clave de API de OneUptime
- `Authorization`: un token bearer con tu clave de API (p. ej. `Bearer your-api-key-here`)

El esquema `Bearer` no distingue entre mayúsculas y minúsculas. A una petición que lleva una clave de API nunca se le pide iniciar sesión.

En OneUptime Cloud, las claves de API solo funcionan mientras el proyecto está en **Growth** o superior. Por debajo, cada herramienta que necesita la clave responde `402` con un mensaje que nombra el plan, y se le indica al agente que no lo reintente. No se elimina nada: la clave vuelve a funcionar tal cual en cuanto el proyecto vuelve a Growth, sin nada que reconectar. Un cliente conectado iniciando sesión actúa como una persona y sigue funcionando ([Claves de API y SCIM por debajo de su plan](/docs/api-reference/api-reference#claves-de-api-y-scim-por-debajo-de-su-plan)).

## Endpoints disponibles

| Endpoint | Método | Descripción |
| --- | --- | --- |
| `/mcp` | POST | Peticiones JSON-RPC para llamadas a herramientas y otras operaciones |
| `/mcp` | GET | Sin una cabecera SSE `Accept`: una descripción JSON breve del servidor. Con una: `405`, porque el servidor sin estado no ofrece un flujo SSE independiente (los clientes que siguen la especificación continúan sin él) |
| `/mcp` | DELETE | No hace nada: el servidor no tiene estado, así que no hay ninguna sesión que terminar |
| `/mcp/health` | GET | Comprobación de estado |
| `/mcp/tools` | GET | La lista de herramientas, como REST simple |

Los clientes MCP que inician sesión también usan los endpoints OAuth de abajo. Un cliente los encuentra por sí mismo; se enumeran para quienes escriben un cliente o configuran un proxy.

| Endpoint | Método | Descripción |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadatos de recurso protegido (RFC 9728). También en `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadatos del servidor de autorización (RFC 8414). También en `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Endpoint de autorización: adonde el cliente envía tu navegador para iniciar sesión |
| `/mcp/oauth/token` | POST | Endpoint de token: canjea un código de autorización o un token de actualización |
| `/mcp/oauth/register` | POST | Registro dinámico de clientes (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Revocación de tokens (RFC 7009) |

Para comprobar que el servidor está en marcha y listar sus herramientas:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Herramientas para la respuesta a incidentes

Además de las herramientas para cada tipo de registro, el servidor tiene herramientas pensadas para responder a incidentes y alertas:

- **`acknowledge_incident`** / **`resolve_incident`**: llevar un incidente al estado Acknowledged o Resolved del proyecto, como hace el botón del panel
- **`acknowledge_alert`** / **`resolve_alert`**: lo mismo para las alertas
- **`add_incident_note`**: añadir una nota a un incidente con `visibility: "internal"` (solo quien puede ver el incidente, por defecto) o `visibility: "public"` (publicada en la página de estado). Admite Markdown
- **`add_alert_note`**: añadir una nota interna a una alerta

Un ciclo típico: `list_incidents` → `acknowledge_incident` → investigar con `list_logs` → `add_incident_note` (pública) → `resolve_incident`.

La herramienta **`oneuptime_whoami`** devuelve el proyecto al que pertenecen tus credenciales (su ID y su nombre). Para un cliente que inició sesión, también dice con qué usuario inició sesión y si puede hacer cambios. Es una buena primera llamada para que un agente se oriente, y como las herramientas de creación toman `projectId` de las credenciales, el agente nunca tiene que pasar un ID de proyecto.

La herramienta **`get_setup_health`** comprueba qué está mal configurado o falta en el proyecto (monitores sin política de guardia, métodos de notificación sin verificar, sondas desconectadas, páginas de estado sin monitores) y devuelve la corrección recomendada para cada hallazgo. No modifica nada. Responde a un cliente que inició sesión, igual que la página Salud de la configuración responde a un miembro del proyecto, y rechaza una clave de API.

La herramienta **`oneuptime_call_read_tool`** ejecuta cualquier herramienta de solo lectura del proyecto descubierta mediante `oneuptime_list_resources` — como `list_security_events`, `get_runbook` o `get_data_table_lineage` — incluso cuando no figura directamente en el conjunto predeterminado `core`. Pasa `tool` y un objeto opcional `arguments`. No cambia nada y rechaza herramientas de escritura; conéctate con `?toolsets=all` o un conjunto de dominio para llamar a herramientas de escritura fuera de `core`.

La herramienta **`get_data_table_freshness`** le dice a un agente si una tabla que Data Observability vigila está al día antes de usar sus datos: al día o con retraso según el propio ritmo de la tabla, cuándo cambió por última vez, sus alertas abiertas y cómo fue la última ejecución de cada pipeline que la escribe. Pase `table` como `schema.table`, solo el nombre de la tabla o su ID. No cambia nada.

La herramienta **`get_data_table_lineage`** le dice a un agente a partir de qué se construye una tabla vigilada y qué se construye a partir de ella, antes de que cambie la tabla o se fíe de sus datos: las tablas de origen y de destino que van con retraso, se eliminaron, tienen alertas abiertas o cuyo pipeline falló en su última ejecución, primero las más cercanas, cada una con cuántos pasos la separan, luego las demás, los pipelines que cargan sus orígenes desde fuera y los paneles de BI construidos sobre ella. Llega a tres pasos en cada dirección, o hasta cinco con `depth`. Pase `table` como para `get_data_table_freshness`. No cambia nada.

La herramienta **`oneuptime_move_in_list`** mueve una fila de una lista ordenada, como una severidad de incidente, un estado de incidente o un estado de monitor, al lugar de otra fila, como hace arrastrarla en el panel: las filas intermedias se desplazan un lugar, y responde con cada fila cuyo número cambió. Pase `resource` (como `Incident Severity`), el `id` de la fila y `placeOfId`, el ID de la fila cuyo lugar ocupa. Escribir el número de una fila con su herramienta `update_` coloca solo esa fila, junto a cualquier fila que ya tenga ese número.

## Herramientas para investigar

Estas herramientas averiguan qué pasó en tu proyecto, a partir de su telemetría, su infraestructura, sus incidentes y alertas, sus monitores y SLO, y las personas a las que se avisó. No cambian nada, así que una conexión de solo lectura también puede usarlas:

- **`lookup_context`**: los servicios del proyecto, los nombres de sus métricas y los atributos que lleva su telemetría, para que las demás herramientas se llamen con los nombres exactos
- **`search_logs`** / **`log_histogram`**: las líneas de log que coinciden, y cuántas hay de cada gravedad a lo largo del tiempo
- **`get_trace`** / **`query_traces`**: los spans de una traza en forma de árbol, y cuánto tardan las operaciones y con qué frecuencia fallan
- **`query_metrics`**: una métrica a lo largo del tiempo, como un solo número o como una serie por cada valor de un atributo
- **`baseline_anomaly`**: si una métrica es normal para esta hora de la semana, a juzgar por sus semanas anteriores
- **`top_exceptions`**: las excepciones abiertas que más se han visto, cuándo se vio cada una por primera y por última vez, y en qué parte del código ocurrió
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: en qué gasta un servicio perfilado su tiempo de CPU o su memoria, qué gasta más tras un cambio, y qué parte corresponde a una función concreta
- **`recent_changes`**: despliegues, cambios en las cuentas en la nube conectadas, excepciones nuevas, monitores que cayeron o se recuperaron, y mantenimientos: todo en una sola lista, lo más reciente primero
- **`get_change_details`**: un cambio de `recent_changes`, por su `changeId`: su servicio, versión, commit y entorno; y, para un despliegue cuyo commit está en un repositorio que puedes leer, conectado a OneUptime en GitHub, GitLab, Forgejo o Gitea, los commits que entraron con él desde el despliegue anterior del servicio, con sus pull requests o merge requests y los archivos modificados
- **`query_feature_flag_impact`**: si una variante de un feature flag que nombra tu telemetría (OpenTelemetry `feature_flag.*`) fue peor que la referencia del flag: su tasa de errores en spans, su latencia p99, sus excepciones por span y sus sesiones RUM con un error, primero las regresiones
- **`find_code_for_exception`**: para una excepción de `top_exceptions`, el repositorio conectado a OneUptime en el que está su código y los archivos y las líneas que nombra su stack trace, indicando de cada uno si `read_code_file` lo abre
- **`search_code`** / **`read_code_file`**: las rutas de los archivos de un repositorio conectado a OneUptime que coinciden con una parte de su nombre, y las líneas numeradas de un archivo, en su rama principal, en otra rama o en un commit, ocultando los valores que parecen secretos o datos personales
- **`query_incidents`** / **`query_alerts`**: los incidentes o las alertas que están abiertos, o los más recientes, con su estado, su gravedad y sus propietarios; o uno de ellos completo, por su ID
- **`search_incidents`** / **`search_alerts`**: incidentes o alertas anteriores que hablan de lo que pasó, sean cuales sean las palabras, los más parecidos primero
- **`get_incident_timeline`** / **`get_alert_timeline`**: lo que se hizo en uno de ellos, cuándo y quién lo hizo: sus cambios de estado, sus notas y su feed
- **`get_ai_investigation`**: lo que encontró la investigación de OneUptime AI sobre uno de ellos: el análisis de causa raíz que publicó en la cronología, cómo fueron sus últimas ejecuciones, o por qué aún no se ha ejecutado ninguna
- **`query_monitors`**: los monitores con su estado, primero los que fallan, o uno de ellos con sus propietarios y cuándo cambió su estado por última vez
- **`query_slos`**: los SLO con el resultado de su última evaluación, o uno de ellos con sus reglas y su política de presupuesto de errores
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: a quién avisa cada política de guardia, quién está de guardia ahora, y los avisos que se enviaron y quién los reconoció. A quién se notificó es algo que cada persona solo puede leer de sí misma, así que con la sesión iniciada ves si se te notificó a ti, y a una clave de API se le rechaza `query_on_call_pages`
- **`query_runbooks`**: los runbooks, o uno de ellos con lo que hace cada paso y cómo fueron sus últimas ejecuciones
- **`query_rum_applications`** / **`query_rum_web_vitals`**: las aplicaciones que usa la gente y si llegan datos de cada una, y con qué rapidez se muestran las páginas de una de ellas, en comparación con el periodo anterior
- **`query_ai_insights`**: las señales tempranas que OneUptime AI encontró en la telemetría (excepciones nuevas o que se disparan, picos de logs de error, trazas más lentas, métricas que se desvían), las más recientes primero, con el resultado del triaje de cada una; o una de ellas con sus evidencias
- **`list_ai_insights`**: los mismos hallazgos, tal como los lista el conjunto de herramientas closed-loop: también por gravedad, tipo y veredicto, con las ejecuciones de IA que hicieron el triaje y la corrección de cada uno y un enlace a cada ejecución, o uno de ellos con sus evidencias
- **`list_auto_remediation_suggestions`**: las correcciones que OneUptime AI propuso para los incidentes y las alertas que puedes ver, las más recientes primero: cada una con su runbook o su plan de comandos, por qué la propuso la IA, si se ejecutó y si la corrección se mantuvo. Por incidente, alerta, estado o verificación
- **`list_code_tasks`**: lo que las personas y OneUptime pidieron a la IA que hiciera en el código de los repositorios que puedes leer, lo más reciente primero, tal como lo lista **Código**: el estado de cada petición, su última respuesta, su pull request y las líneas que cambió. En un solo repositorio, por estado, título o número, o las revisiones de producción de las pull requests
- **`get_ai_outcomes`**: en qué quedó el trabajo de OneUptime AI en las últimas doce semanas, tal como lo muestra **IA** > **Resultados**: los avisos que evitó que despertaran a alguien, las correcciones que se verificaron en producción, las causas raíz que confirmaron las personas, lo que hizo para Seguridad de datos y las fugas detectadas antes de la fusión, semana a semana. Con `part` y `outcome`, los registros que cuenta uno de esos números
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: la infraestructura que vigila el proyecto (hosts, clústeres, hosts de Docker y Podman, virtualización y almacenamiento, bases de datos, dispositivos de red, funciones serverless, flotas IoT y recursos en la nube) y cuándo se vio cada recurso por última vez, y las métricas, el volumen de logs o las operaciones de un recurso
- **`query_containers`**: los contenedores de un host de Docker o Podman: primero los que dejaron de informar, y luego los que usan más CPU o memoria, o los que más se reinician
- **`search_security_events`** / **`security_event_summary`**: qué se hizo, quién lo hizo y sobre qué, y cuántos eventos hubo de cada clase y gravedad. Las respuestas de estas dos nombran direcciones y personas, algo que omite la respuesta de cualquier otra herramienta

Una herramienta lee lo que la clave de API o la persona con la sesión iniciada puede leer en el panel, y nada más. Su respuesta omite los secretos y, salvo en las de los eventos de seguridad, los datos personales, y enlaza con la página del panel que muestra lo mismo. Para ver todas estas herramientas en la lista, conéctate con `?toolsets=sre`.

La herramienta **`confirm_or_dismiss_insight`** hace lo mismo que los botones **Confirmar** y **Descartar** de un hallazgo: `verdict: "Confirmed"` dice que valía la pena señalarlo, y `verdict: "Dismissed"` dice que no, y lo cierra. Confirmar un hallazgo descartado lo abre de nuevo. Tus respuestas le dicen a OneUptime cuáles de sus hallazgos ayudan. La herramienta cambia el hallazgo, así que una conexión de solo lectura no puede usarla; para verla en la lista, conéctate con `?toolsets=closed-loop`.

La herramienta **`start_code_task`** pide a la IA que trabaje en un repositorio, como hace el cuadro de peticiones de **Código**: `message` dice qué investigar o corregir, y un `incidentId`, `alertId` o `aiInsightId` le da lo que estás viendo. Está sujeta a las mismas condiciones que una petición en **Código**: el plan del proyecto, el permiso para editar el repositorio, la IA activada en el proyecto, la conexión del repositorio, un proveedor de LLM, los límites del día y un Runner en línea. La tarea parte de la rama principal del repositorio, o de `baseBranch`, y abre una pull request cuando cambia código; `list_code_tasks` muestra cómo va. La herramienta pone trabajo en marcha, así que una conexión de solo lectura no puede usarla; para verla en la lista, conéctate con `?toolsets=closed-loop`.

La herramienta **`watch_pull_request_in_production`** pide a OneUptime que siga una pull request que no abrió él, sino una persona u otro agente, durante su fusión y su despliegue y hasta un veredicto de producción: `pullRequestUrl`, o `codeRepositoryId` y `pullRequestNumber`, la identifica, y `checkType` dice qué debe mostrar producción, como una excepción que deja de ocurrir o un span que se vuelve más rápido. La herramienta **`get_pull_request_production_verdict`** lee en qué punto está una pull request seguida: no iniciada, a la espera de su despliegue, en observación, verificada, con regresión o no verificable, con lo que se desplegó y cuándo. Seguir una pull request cambia lo que OneUptime sigue, así que una conexión de solo lectura solo puede leer veredictos.

La herramienta **`trigger_runbook`** inicia una ejecución de un runbook, como hace **Ejecutar** en su página: `runbookId` lo identifica, un `incidentId`, `alertId` o `scheduledMaintenanceId` vincula la ejecución con aquello de lo que trata, e `inputs` da a sus pasos sus valores. Está sujeta a las mismas condiciones que iniciar una ejecución en el panel: permiso para ejecutar runbooks, una concesión cuyas etiquetas lleguen al runbook, un incidente, una alerta o un evento de mantenimiento que puedas leer y, si el incidente o la alerta son privados, ser uno de sus propietarios. La herramienta pone trabajo en marcha, así que una conexión de solo lectura no puede usarla; para verla en la lista, conéctate con `?toolsets=closed-loop` o `?toolsets=workflows`.

La herramienta **`trigger_workflow`** ejecuta un flujo de trabajo, como hace **Ejecutar flujo de trabajo** en su Constructor: `workflowId` lo identifica, `data` da a su disparador los datos con los que ejecutarse, `isDryRun` lo ejecuta sin los pasos que cambian cosas, y `failOnUnresolvedReferences` lo detiene en una referencia `{{...}}` que no se resuelve en nada. Un flujo de trabajo cuyo disparador actúa sobre un registro recibe el registro por su número, como `INC-8`, o por su ID. La herramienta está sujeta a las mismas condiciones que ejecutar un flujo de trabajo en el panel: permiso para ejecutar flujos de trabajo, una concesión cuyas etiquetas lleguen al flujo de trabajo, y los permisos con los que se ejecuta el flujo de trabajo. Un flujo de trabajo desactivado solo se ejecuta cuando lo inicia una persona, como ejecución de prueba, así que una clave de API no puede iniciarlo. La herramienta pone trabajo en marcha, así que una conexión de solo lectura no puede usarla; para verla en la lista, conéctate con `?toolsets=closed-loop` o `?toolsets=workflows`.

## Herramientas para configurar

El servidor también tiene las acciones de configuración de Preguntar a la IA, una llamada cada una: lo que configuras, en lugar de un registro cada vez. Cada una crea los registros que Preguntar a la IA y las configuraciones guiadas crean para las mismas respuestas, con las mismas comprobaciones:

- **`set_up_website_monitoring`**: un monitor de sitio web o de API para una dirección, que abre un incidente cuando la dirección no responde o responde con un error. Es tuyo, y una dirección que un monitor ya comprueba no recibe un segundo
- **`set_up_service_monitor`**: uno de los monitores que la configuración guiada de telemetría recomienda para un servicio que envía telemetría: para solicitudes fallidas, solicitudes lentas, excepciones no controladas o un aumento de los registros de error. Abre una alerta para tu equipo, y un monitor que el servicio ya tiene no recibe un segundo
- **`set_up_paging`**: en un proyecto que aún no avisa a nadie, su primera política de guardia, que te avisa a ti y a las personas y equipos que nombres ante cada nuevo incidente y cada nueva alerta
- **`add_to_on_call_policy`**: miembros y equipos añadidos a una política de guardia que el proyecto ya tiene, en uno de sus niveles o como un nivel nuevo que los avisa cuando nadie reconoce. A quien un nivel ya avisa no se le añade dos veces. A quien está invitado y aún no se ha unido se le añade por la dirección a la que se le invitó, y se le avisa en cuanto se una. Una dirección sin invitación al proyecto no se añade
- **`invite_people`**: personas invitadas al proyecto por correo electrónico. Cada una recibe un correo de invitación en tu nombre, y una dirección que ya está en el proyecto no se vuelve a invitar. Solo se les avisa en cuanto se unan, y `add_to_on_call_policy` puede añadirlos antes a una política de guardia por su dirección
- **`set_how_to_reach_me`**: cómo te llegan los avisos, por ejemplo un SMS al instante y una llamada a los cinco minutos. Sustituye tus ajustes de Cómo contactarme y solo usa los métodos que has verificado. Un número de SMS o de llamadas que un administrador añadió por ti cuenta aquí como verificado si tu servidor le envía avisos antes de que lo verifiques
- **`publish_status_page`**: una página de estado pública que muestra los monitores que nombres
- **`add_monitors_to_status_page`**: monitores añadidos a una página de estado que el proyecto ya tiene
- **`who_is_told`**: a quién se avisa cuando un monitor cae, y qué impediría que se le contactara. No cambia nada

Actúan como tú, con la sesión iniciada mediante OAuth: una clave de API de proyecto no puede usar las ocho que crean algo. Tu cliente te pregunta antes de cada una, y su respuesta dice qué se creó. Lo que falta, como un permiso, una dirección o espacio en el plan, se dice antes de crear nada.

## Herramientas para Seguridad de datos

El servidor también tiene [las acciones de Seguridad de datos de Preguntar a la IA](/docs/data-security/integrations#preguntar-a-la-ia), una llamada cada una. Cada una hace exactamente el cambio que hace su botón en Seguridad de datos, como tú y con tus permisos, tras las mismas comprobaciones:

- **`query_data_security_proposals`**: lo que OneUptime AI propone y espera a una persona, lo más arriesgado primero. Con `which: "data-types"`, los tipos de datos que encontró y que los escaneos aún no buscan: el nombre, la categoría y la sensibilidad de cada uno, cómo se demostró y los almacenes y campos en los que está, nunca un valor. No cambia nada
- **`draft_data_security_rule`**: una regla de residencia, de propietario o de etiquetas redactada a partir de una frase, como «los datos personales de la UE deben quedarse en la UE», con los almacenes que cubre hoy. No cambia nada
- **`scrub_data_security_finding`**: **Depurar** en un hallazgo de la telemetría
- **`judge_data_security_finding`**: **Confirmar**, o **No sensible** con un motivo, y lo mismo para los hallazgos parecidos
- **`change_data_security_issue`**: **Reabrir**, **Asignar**, **Aceptar el riesgo** o **No es un problema**
- **`set_data_store_owners`**: los propietarios de un almacén, añadidos o quitados
- **`save_data_security_rule`**: una regla que redactó `draft_data_security_rule`
- **`respond_on_data_store`**: una acción de respuesta a través de la conexión a la nube del almacén, como **Bloquear el acceso público**
- **`fix_data_security_issue_with_ai`**: **Corregir con IA**, una pull request que alguien revisa y fusiona
- **`decide_data_security_proposal`**: **Aprobar** o **Descartar** una propuesta

Preguntar a la IA pregunta a una persona antes de algunas de ellas en todos los modos, en una tarjeta que dice qué cambia, qué deja de funcionar y cuánto cuesta: responder en un almacén, **No sensible**, **Aceptar el riesgo**, **No es un problema**, cambiar los propietarios de un almacén, guardar una regla, decidir una propuesta, una depuración que algo lee, y **Confirmar** en un proyecto que avisa a alguien por un problema crítico. Este servidor no puede mostrarte esa tarjeta, así que las rechaza, dice por qué y nombra la página de OneUptime donde haces el cambio. Nada se ejecuta nunca sin ella.

Lo mismo se aplica a las herramientas de creación, actualización y eliminación, tanto para un cliente con la sesión iniciada mediante OAuth como para una clave de API, sean cuales sean sus permisos: una escritura que hace uno de esos cambios se rechaza con las mismas palabras, y la respuesta nombra la misma página. `update_data_security_issue` no cambia `status` a `Accepted` ni a `Not an issue`, `update_data_store_finding` no activa `isSuppressed`, ni `isConfirmed` donde se avisa a alguien por un problema crítico, y `create_residency_rule` no guarda ninguna regla. Tampoco hacen lo que OneUptime AI pregunta a una persona antes de hacer, digan lo que digan sus reglas: un tipo de datos desactivado en `disabledDataTypeIds`, una ubicación excluida de los escaneos de un almacén en `scanExclusions`, o un paso de un playbook de seguridad que contiene una amenaza, o responde en un almacén, sin la aprobación de nadie. Y `update_label` no renombra una etiqueta de OneUptime que dice producción, como `Production` o `env: prod`, con un nombre que no lo dice, ni `delete_label` elimina ninguna: una etiqueta así mantiene los recursos de la nube que la llevan fuera de las programaciones fuera de horario y de las reglas de IA que actúan sin preguntar, y el rechazo nombra **Ajustes del proyecto → Básico → Etiquetas**, donde haces el cambio.

Cualquier otra escritura se hace como antes: un problema reabierto, asignado o resuelto, un hallazgo marcado de nuevo como sensible, una regla renombrada o desactivada, un tipo de datos activado de nuevo, cualquier otra etiqueta renombrada o eliminada. `oneuptime_describe_resource` dice qué escrituras de un recurso se rechazan, y se le indica al agente que no reintente ninguna ni la haga de otra manera.

Las demás actúan como tú, con la sesión iniciada mediante OAuth: una clave de API del proyecto no puede usarlas y solo usa las dos que no cambian nada. En un servidor autoalojado, `MCP_READ_ONLY=true` deja solo las herramientas que no cambian nada, y `MCP_ALLOW_DESTRUCTIVE=false` rechaza quitar los propietarios de un almacén, lo que los elimina.

## Consultar la telemetría

Los logs, las métricas, las trazas (spans), las excepciones, los logs de monitores y los demás tipos de telemetría llegan como herramientas `list_` y `count_` de solo lectura (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` y sus gemelas `count_`). La telemetría llega a través de OpenTelemetry, así que no hay herramientas de creación.

Consulta siempre la telemetría con un rango de tiempo. Un campo de consulta acepta un valor o un objeto de operador:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Los operadores son `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` e `Includes`. Los valores de ordenación son `"ASC"` o `"DESC"`.

Las herramientas `list_` y `count_` aceptan cualquier campo, lo que mantiene la lista de herramientas lo bastante pequeña para que un cliente la cargue de una vez. Para ver los campos de un recurso, qué significa cada uno y qué operadores acepta, un agente llama a `oneuptime_describe_resource` con el recurso o una de sus herramientas, como `Incident` o `list_incidents`.

Las demás herramientas `list_`, de incidentes, monitores y cualquier otro tipo de registro, ordenan como lo hace la API: un campo recibe una dirección, o `{ "direction": "DESC", "nulls": "LAST" }` para poner al final los registros sin valor en él, y una relación con un registro ordena por un campo del registro que nombra, como en `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` marca cada una de esas relaciones con `sort` y nombra los campos por los que ordena en `sortBy`.

## Selección de campos y paginación

Las herramientas `get_` y `list_` aceptan un array opcional `select` con nombres de campos. Por defecto se devuelven todos los campos legibles excepto los pesados (columnas JSON, de texto muy largo y HTML), que hay que pedir en `select`. Un estado o una severidad vuelve con su nombre junto a su ID: el `currentIncidentState` de un incidente como `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, su `incidentSeverity` con su `name`, el estado y la severidad de una alerta del mismo modo, y el `currentMonitorStatus` de un monitor indicando si está operativo o fuera de línea. Así un agente puede decir, solo con `list_incidents`, qué incidentes siguen abiertos y qué severidad tiene cada uno.

Los campos secretos, como el `webhookSecretKey` de un flujo de trabajo o el `incomingRequestSecretKey` de un monitor, tampoco se devuelven. Una herramienta solo devuelve uno cuando `select` lo nombra, y solo a quien puede leerlo. `oneuptime_describe_resource` los marca como `secret`. Un cliente conectado con **Solo lectura** nunca recibe una clave secreta que solo puedan leer quienes pueden modificar el registro, como estas dos: quien tiene una puede ejecutar el flujo de trabajo o enviar datos en lugar del monitor. Para que un cliente pueda leer una, vuelve a conectarlo y elige **Lectura y escritura**.

Las herramientas de listado paginan con `limit` (10 por defecto, 100 como máximo) y `skip`, y cada respuesta de listado dice exactamente lo que devolvió:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Ejemplos de uso

### Preguntas del día a día

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitores e incidentes

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Páginas de estado

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Consultas a páginas de estado públicas (sin clave de API)

Estas funcionan sin credenciales, solo con las herramientas de páginas de estado públicas:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Varios pasos a la vez

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Permisos de las claves de API

| Lo que hace el agente | Elegir en **Acceso** |
| --- | --- |
| Solo lee | **Visor**, o añade permisos de lectura en la página de la clave |
| También crea, actualiza y elimina | **Administrador del proyecto**, o añade el rol Administrador del proyecto en la página de la clave |

Da a cada clave lo mínimo que necesita, rota las claves con regularidad, usa una clave distinta para cada entorno y vigila en OneUptime lo que hace cada clave.

## Configuración autoalojada

El inicio de sesión funciona sin más en una instancia autoalojada. Dos ajustes lo cambian:

| Variable de entorno | Valor de Helm | Qué hace |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Ponla en `true` para desactivar el inicio de sesión. Los endpoints OAuth dejan de servirse y el servidor MCP solo acepta claves de API. No se elimina nada; los clientes conectados vuelven a funcionar cuando se reactiva. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Ponla en `true` en una instancia que no puede llegar a internet. Un cliente puede identificarse con una URL que OneUptime obtiene; con este ajuste, los clientes se registran directamente en tu instancia, lo que no necesita ninguna petición saliente. |

Si usas tu propio proxy inverso delante de OneUptime, reenvía `/.well-known/oauth-protected-resource` y `/.well-known/oauth-authorization-server` (y todo lo que cuelga de ellos) a OneUptime junto con `/mcp`. El ingress incluido ya lo hace.

El servidor construye cada URL de OAuth a partir de los ajustes `HOST` y `HTTP_PROTOCOL`, así que tienen que coincidir con la dirección que la gente usa para llegar a tu instancia.

## Solución de problemas

### Problemas al iniciar sesión

- **El cliente nunca me pide iniciar sesión**: puede que el cliente no admita la autorización de MCP, o que esté configurado con una cabecera de clave de API, que tiene prioridad. Quita la cabecera para iniciar sesión en su lugar.
- **Mi proyecto aparece en gris en la página de autorización**: la página dice por qué junto al nombre del proyecto: el plan del proyecto no incluye conectar clientes MCP, el proyecto exige SSO y este navegador no ha iniciado sesión en él con SSO, o tu equipo tiene bloqueado conectar clientes.
- **Una herramienta se rechaza como "read-only"**: el cliente se autorizó como solo lectura. Vuelve a conectarlo y elige **Lectura y escritura**.
- **El cliente dejó de funcionar**: se desconectó, no se usó durante 30 días, te quitaron del proyecto, o el inicio de sesión SSO del proyecto caducó o su proveedor se desactivó. Vuelve a conectarlo.
- **Autoalojado - el cliente dice que no encuentra el servidor de autorización**: comprueba que `HOST` y `HTTP_PROTOCOL` coinciden con tu dirección pública, y que tu proxy reenvía las rutas `/.well-known/oauth-*`.

### Errores de permisos

La clave de API, o tu propia cuenta en el caso de un cliente que inició sesión, necesita los permisos adecuados: acceso de lectura para listar registros, acceso de escritura para crearlos y actualizarlos, y acceso de eliminación para quitarlos.

### Problemas de conexión

Comprueba que la dirección de OneUptime es correcta y accesible, que la clave de API es válida y que el endpoint de estado responde (consulta [Endpoints disponibles](#endpoints-disponibles)).

### Clave de API no válida

- Comprueba la clave de API en tus ajustes de OneUptime, sin espacios ni caracteres de más
- Comprueba que la clave no ha caducado
- En OneUptime Cloud, un `402` que dice que las claves de API necesitan el plan Growth significa que el proyecto está por debajo: mejora el plan del proyecto en **Ajustes del proyecto → Facturación y facturas → Facturación**, y la misma clave vuelve a funcionar

### Errores de sesión

El servidor MCP no tiene estado: ni emite ni rastrea ids de sesión, así que cada petición funciona contra cualquier réplica. Un cliente que envía una cabecera `mcp-session-id` de una versión anterior del servidor puede omitirla; se ignora. Actualiza una configuración de cliente antigua que espere que el servidor devuelva un id de sesión.

## Recursos disponibles

| Área | Registros con herramientas de crear, obtener, listar, actualizar, eliminar y contar |
| --- | --- |
| Monitorización | Monitor, Monitor Status, Monitor Status Event |
| Incidentes | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Alertas | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Páginas de estado | Status Page, Status Page Announcement |
| Mantenimiento programado | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Equipos y guardias | Team, On-Call Policy, On-Call Schedule |
| Etiquetas | Label |
| Servicios, SLO y hosts | Service, Service Level Objective, Host |
| Flujos de trabajo y runbooks | Workflow, Runbook |
| Seguridad | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Seguridad de datos | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Observabilidad de datos | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Nube | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Área | Telemetría solo con herramientas de listar y contar |
| --- | --- |
| Observabilidad | Log, Metric, Span, Exception Instance, Monitor Log |
| Seguridad | Security Event, Threat Intel Indicator |
| Cambios y costes | Change Event, Kubernetes Cost Allocation |

Las herramientas se nombran en snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` y `count_incidents`, o `list_logs` y `count_spans` para la telemetría. `create_incident` y `create_alert` también aceptan `ownerUsers` y `ownerTeams`: los ids de los usuarios y equipos que poseen el registro desde el principio, a quienes se avisa de que se creó.

## Próximos pasos

:::cards
- [Preguntar a la IA](/docs/ai/ask-ai): Pregunta por tu proyecto desde dentro de OneUptime.
- [Referencia de la API de OneUptime](/docs/api-reference/api-reference): La API REST que hay detrás de cada herramienta.
- [Permisos](/docs/permissions/index): Lo que puede hacer un rol, un equipo o una clave de API.
:::

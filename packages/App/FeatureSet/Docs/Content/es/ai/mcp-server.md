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

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Herramientas para la respuesta a incidentes

Además de las herramientas para cada tipo de registro, el servidor tiene herramientas pensadas para responder a incidentes y alertas:

- **`acknowledge_incident`** / **`resolve_incident`**: llevar un incidente al estado Acknowledged o Resolved del proyecto, como hace el botón del panel
- **`acknowledge_alert`** / **`resolve_alert`**: lo mismo para las alertas
- **`add_incident_note`**: añadir una nota a un incidente con `visibility: "internal"` (solo quien puede ver el incidente, por defecto) o `visibility: "public"` (publicada en la página de estado). Admite Markdown
- **`add_alert_note`**: añadir una nota interna a una alerta

Un ciclo típico: `list_incidents` → `acknowledge_incident` → investigar con `list_logs` → `add_incident_note` (pública) → `resolve_incident`.

La herramienta **`oneuptime_whoami`** devuelve el proyecto al que pertenecen tus credenciales (su ID y su nombre). Para un cliente que inició sesión, también dice con qué usuario inició sesión y si puede hacer cambios. Es una buena primera llamada para que un agente se oriente, y como las herramientas de creación toman `projectId` de las credenciales, el agente nunca tiene que pasar un ID de proyecto.

La herramienta **`get_setup_health`** comprueba qué está mal configurado o falta en el proyecto (monitores sin política de guardia, métodos de notificación sin verificar, sondas desconectadas, páginas de estado sin monitores) y devuelve la corrección recomendada para cada hallazgo. No modifica nada. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

La herramienta **`oneuptime_call_read_tool`** ejecuta cualquier herramienta de solo lectura del proyecto descubierta mediante `oneuptime_list_resources` — como `list_security_events`, `get_runbook` o `get_data_table_lineage` — incluso cuando no figura directamente en el conjunto predeterminado `core`. Pasa `tool` y un objeto opcional `arguments`. No cambia nada y rechaza herramientas de escritura; conéctate con `?toolsets=all` o un conjunto de dominio para llamar a herramientas de escritura fuera de `core`.

La herramienta **`get_data_table_freshness`** le dice a un agente si una tabla que Data Observability vigila está al día antes de usar sus datos: al día o con retraso según el propio ritmo de la tabla, cuándo cambió por última vez, sus alertas abiertas y cómo fue la última ejecución de cada pipeline que la escribe. Pase `table` como `schema.table`, solo el nombre de la tabla o su ID. No cambia nada.

La herramienta **`get_data_table_lineage`** le dice a un agente a partir de qué se construye una tabla vigilada y qué se construye a partir de ella, antes de que cambie la tabla o se fíe de sus datos: las tablas de origen y de destino que van con retraso, se eliminaron, tienen alertas abiertas o cuyo pipeline falló en su última ejecución, primero las más cercanas, cada una con cuántos pasos la separan, luego las demás, los pipelines que cargan sus orígenes desde fuera y los paneles de BI construidos sobre ella. Llega a tres pasos en cada dirección, o hasta cinco con `depth`. Pase `table` como para `get_data_table_freshness`. No cambia nada.

La herramienta **`oneuptime_move_in_list`** mueve una fila de una lista ordenada, como una severidad de incidente, un estado de incidente o un estado de monitor, al lugar de otra fila, como hace arrastrarla en el panel: las filas intermedias se desplazan un lugar, y responde con cada fila cuyo número cambió. Pase `resource` (como `Incident Severity`), el `id` de la fila y `placeOfId`, el ID de la fila cuyo lugar ocupa. Escribir el número de una fila con su herramienta `update_` coloca solo esa fila, junto a cualquier fila que ya tenga ese número.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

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

# Cursor

Cursor exporta la telemetría de su equipo desde los propios servidores de Cursor. Un administrador del equipo añade OneUptime como destino una sola vez, en el panel de Cursor, y llegan los tokens, el coste estimado y las llamadas a herramientas de todo el equipo: no hay nada que instalar ni que configurar en los equipos de los desarrolladores. También en el plan Teams, OneUptime puede leer el uso del equipo y lo que Cursor cobró, por persona, con una clave de API de administrador, en lugar de la exportación o además de ella.

:::cards
- [Dos formas de hacerlo](#dos-formas-de-hacerlo): Una clave de API de administrador en OneUptime, o el OpenTelemetry Export de Cursor.
- [Configúralo](#configúralo): Crea una clave en OneUptime y un destino en Cursor.
- [Lo que obtienes](#lo-que-obtienes-y-lo-que-no): Métricas y registros; sin trazas.
- [Quién gastó qué](#atribución-a-empleados): Las personas llegan como ids de usuario de Cursor.
- [Solución de problemas](#solución-de-problemas): Qué comprobar cuando no llega nada.
:::

## Dos formas de hacerlo

| | Clave de API de administrador | OpenTelemetry Export |
| --- | --- | --- |
| Plan de Cursor | Teams o Enterprise | Enterprise |
| Configuración | En OneUptime, en **Productos → Observabilidad de LLM → Conectar** | En el panel de Cursor, en **Team Settings → OpenTelemetry Export** |
| Qué llega | Tokens, solicitudes y lo que Cursor cobró, por hora, persona y modelo, y cuántos miembros usan Cursor | Tokens, coste estimado y llamadas a herramientas, y un evento de registro por solicitud |
| Desde cuándo | Los últimos 30 días, y luego cada hora | A medida que ocurre, desde el día en que la activas |
| Aparece en **Uso**, en | **Cuentas de proveedor** | **Tus llamadas de IA** |

Las dos traen uso y coste, no conversaciones. Usa una o las dos: se mantienen separadas y nunca se suman, y un presupuesto cuenta una de ellas, según su campo **Contar el gasto desde**. Para conectar la clave, consulta [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts#cursor); el resto de esta página configura el OpenTelemetry Export.

## Cómo funciona

```mermaid title="Cómo llega la telemetría de Cursor a OneUptime"
flowchart TB
    admin["Administrador<br/>del equipo"] -->|"Team Settings →<br/>OpenTelemetry Export"| cursor["Servidores de Cursor"]
    devs["Desarrolladores<br/>que usan Cursor"] --> cursor
    cursor -->|"OTLP/HTTP protobuf:<br/>métricas y registros"| ingest["OneUptime"]
    ingest --> usage["Pestaña Uso"]
    ingest --> logs["Explorador de<br/>Registros"]
```

## Antes de empezar

- **El plan Enterprise de Cursor.** La pantalla OpenTelemetry Export no está en los demás planes.
- **Un endpoint al que Cursor pueda llegar desde internet.** Es Cursor quien se conecta a ti, desde un conjunto fijo de direcciones. OneUptime Cloud no necesita nada más; un OneUptime autoalojado detrás de un firewall debe permitir las direcciones de salida que Cursor enumera en su página [OpenTelemetry Export](https://cursor.com/docs/enterprise/opentelemetry-export).

## Configúralo

:::steps
### Crea una clave de ingesta

En OneUptime, abre **Ajustes del proyecto → Telemetría y APM → Claves de ingesta**, haz clic en **Crear clave de ingesta** y copia la clave. Tu URL base de OTLP es `https://oneuptime.com/otlp`, o `https://YOUR-ONEUPTIME-HOST/otlp` si alojas OneUptime tú mismo.

### Crea el destino en Cursor

En el panel web de Cursor, como administrador del equipo, abre **Team Settings → OpenTelemetry Export** y crea un destino:

| Campo | Valor |
| --- | --- |
| Endpoint (base URL) | `https://oneuptime.com/otlp` |
| Header name | `x-oneuptime-token` |
| Header value | `YOUR_INGESTION_TOKEN` |

Escribe la URL base sin `/v1`: Cursor añade `/v1/metrics` y `/v1/logs` por sí mismo, y `https://oneuptime.com/otlp/v1` enviaría a `/otlp/v1/v1/metrics`, donde no llega nada.

### Prueba y activa

Haz clic en **Test connection** para comprobar la URL y la cabecera, y después en **Enable**. La exportación empieza en un minuto aproximadamente; los cambios posteriores en la cabecera tardan unos 30 segundos.

### Comprueba que llegan datos

Usa Cursor un minuto o dos, después abre **Registros** en OneUptime y filtra por el nombre de servicio `cursor`: los registros `cursor.api.request` con recuentos de tokens indican que la clave y la URL son correctas.
:::

Cursor habla OTLP sobre HTTP solo con protobuf binario (ni gRPC ni JSON), que OneUptime acepta tal cual. Guarda la cabecera cifrada y envía a un único destino por equipo: para enviar a OneUptime y a otro sitio, pon un collector delante.

## Lo que obtienes, y lo que no

| Señal | Desde Cursor |
| --- | --- |
| Métricas: tokens, coste estimado, llamadas a herramientas | Sí, como deltas |
| Eventos de log: solicitudes, errores, correcciones, skills, hooks, plugins, agentes en la nube | Sí |
| Texto de prompts y respuestas | Solo si activas la familia `conversation_content` |
| Trazas | No |
| Nada de antes de activar el destino | No |

Así que en OneUptime, Cursor aparece en la pestaña **Uso** de **Productos → Observabilidad de LLM**, a partir de `cursor.token.usage` y `cursor.cost.usage`, pero nunca en **Llamadas** ni en **Conversaciones**, que se construyen a partir de trazas. El detalle por solicitud es el evento `cursor.api.request` en el explorador de **Registros**.

### Familias

Cada señal, y cada familia de telemetría, tiene su propio interruptor en los ajustes de Cursor:

| Familia | Cubre |
| --- | --- |
| `model_usage` | `cursor.token.usage`, `cursor.cost.usage`, y los eventos `cursor.api.request`, `cursor.api.error` y `cursor.api.correction` |
| `tool_calls` | `cursor.tool.calls` |
| `skills_hooks_plugins` | Eventos de skills, hooks y plugins |
| `cloud_agents` | Eventos `cursor.cloud_agent.*` |
| `grok_bot_agent_actions` | Eventos `cursor.grok_bot.*`; necesita Action Recording |
| `conversation_content` | El texto de los mensajes y la entrada y salida de las herramientas MCP; desactivada por defecto |

Todas las familias salvo `conversation_content` empiezan activadas. Las familias que Cursor añada más adelante también empiezan activadas, salvo que desactives `auto_enable_new_families`.

## Métricas y eventos

Las tres métricas son sumas delta:

| Métrica | Unidad | Atributos |
| --- | --- | --- |
| `cursor.token.usage` | `{token}` | `cursor.token.type`: `input`, `output`, `cache_read`, `cache_creation`; `cursor.model.name`; `cursor.api.status`: `success`, `errored`, `aborted`; `cursor.api.billable` |
| `cursor.cost.usage` | `USD` | `cursor.model.name` |
| `cursor.tool.calls` | `{call}` | `cursor.tool.kind`: `builtin`, `mcp`; `cursor.tool.name`; `cursor.tool.status`: `success`, `failure`, `aborted`; `cursor.mcp.server.name` |

Los puntos de datos no llevan ningún id de conversación ni de solicitud, así que el coste por sesión no está en las métricas. `cursor.model.name` es el modelo solicitado, con las elecciones enrutadas agrupadas: un desglose por modelo tiene una fila llamada `Auto` que no se puede repartir entre los modelos a los que Cursor la enrutó.

El evento de log que más usarás es `cursor.api.request`: uno por solicitud, con sus recuentos de tokens de entrada, de salida y de caché, el modelo y si se facturó. `cursor.api.error` registra una solicitud fallida (sin el mensaje de error), y `cursor.api.correction` llega más tarde para decir que una solicitud al final no se facturó. La [referencia del formato](https://cursor.com/docs/enterprise/opentelemetry-export/wire) de Cursor enumera cada evento y atributo.

Cada registro lleva estos atributos de recurso:

| Atributo | Qué es |
| --- | --- |
| `service.name` | Siempre `cursor`: filtra por él los exploradores de **Registros** y **Métricas** |
| `cursor.team.id` | Tu equipo, un entero; siempre presente |
| `cursor.user.id` | La persona, un entero propio del equipo; opcional |
| `cursor.surface` | De dónde vino la actividad, como `desktop`, `cli`, `cloud_agent` o `bugbot` |
| `cursor.entrypoint` | Cómo empezó, como `desktop`, `cli`, `web`, `api` o `github_pr` |

## Atribución a empleados

**Cursor nombra a una persona por `cursor.user.id`, un entero que solo Cursor puede convertir en un nombre, y a menudo lo omite en los agentes en la nube.** OneUptime lee `cursor.user.email` como el empleado cuando Cursor lo envía, `cursor.user.id` cuando no, y `cursor.team.id` como el equipo, así que la pestaña **Uso** clasifica personas y equipos sin configuración; las personas sin correo aparecen como enteros.

- Ambos llegan como atributos de recurso (`resource.cursor.user.id`, `resource.cursor.team.id`), que OneUptime lee.
- `cursor.user.email` se lee antes que `cursor.user.id`, así que una persona que Cursor nombra por correo aparece por su correo.
- `gen_ai.user`, `llm.user` y los ids de usuario final de LiteLLM nunca se leen como el empleado: nombran a tus clientes, no a tu personal. Consulta [Atribución a empleados y equipos](/docs/telemetry/ai-coding-assistants#atribución-a-empleados-y-equipos).

### Dónde aparece Cursor en la pestaña Uso

Cursor envía métricas y ningún span de GenAI, con su propio servicio, `cursor`, así que su gasto se cuenta junto a las llamadas de IA que tus aplicaciones envían al mismo proyecto, nunca en su lugar. Consulta [Cada servicio se cuenta a partir de lo que envía](/docs/telemetry/ai-llm-observability#cada-servicio-se-cuenta-a-partir-de-lo-que-envía).

| Desglose | Para Cursor |
| --- | --- |
| **Empleado** | Sí, por `cursor.user.email`, o si no `cursor.user.id` |
| **Equipo** | Sí, por `cursor.team.id` |
| **Modelo** | Sí, por `cursor.model.name` |
| **Proveedor** | En **Sin atribuir**: Cursor nunca dice qué proveedor atendió una llamada |
| **Aplicación / Servicio** | Sí, bajo el servicio `cursor` |

Una fila de Cursor dice **De las métricas de uso** bajo su nombre, y su celda de llamadas muestra `—`, porque un contador no tiene detalle por llamada. Su coste sale de `cursor.cost.usage` y sus tokens de `cursor.token.usage` (sus tipos `input` y `output`; los tokens de caché quedan fuera), que también puedes representar en un panel por `cursor.token.type`.

:::details Convertir un id de usuario de Cursor en una persona
Los nombres y los importes facturados están en la Admin API de Cursor, que OneUptime lee cuando conectas su clave como [cuenta de proveedor](/docs/telemetry/ai-provider-accounts#cursor): esa cuenta nombra a las personas por su correo. Para relacionar tú mismo un `cursor.user.id`, llama a la API en `https://api.cursor.com`, con una clave de API de administrador como nombre de usuario y una contraseña vacía:

```bash
curl -u YOUR_API_KEY: https://api.cursor.com/teams/members
```

`GET /teams/members` enumera el correo y el nombre de cada miembro. `POST /teams/filtered-usage-events` devuelve el uso facturado por evento; suma sus `chargedCents` para obtener el gasto. Su `conversationId` coincide con `cursor.conversation.id` en los eventos de log de Cursor, lo que une una persona y un importe facturado a una sesión que ya ves, cuando ambos lados lo llevan. Cursor no documenta que el entero `cursor.user.id` y los ids de usuario de la Admin API sean los mismos, así que compruébalo con tu propio equipo antes de cobrar a nadie en base a ello.
:::

## Cómo entrega Cursor

Estas reglas cambian lo que ves en los gráficos, así que conócelas antes de informar de un hueco:

- **Las métricas se envían como máximo una vez.** Una exportación fallida no se reintenta, así que un hueco breve tras un fallo es normal: no avises a nadie por los huecos en las métricas de Cursor.
- **Los registros se envían al menos una vez**, se deduplican por `cursor.event.id` y se reintentan automáticamente durante unos 7 días.
- **No hay orden.** Un `cursor.api.correction` llega después de la solicitud que corrige: ordena por la marca de tiempo del registro, nunca por la llegada.
- **No se recupera nada hacia atrás.** No llega nada de antes de activar el destino, y un destino que se deja roto pierde lo que Cursor no pudo enviar.
- **Desactivar o eliminar un destino descarta los datos en tránsito.** Para cambiar la clave de ingesta, edita la cabecera del destino en lugar de eliminarlo y volver a crearlo.

## El coste es una estimación, no una factura

Cursor documenta `cursor.cost.usage` como una estimación aproximada. No separa el uso incluido del uso facturado bajo demanda; con tus propias claves de modelo, solo refleja la tarifa de tokens de Cursor, no la factura de tu proveedor; y un `cursor.api.correction` posterior puede retirar uso que ya había contado. Léelo como una tendencia. Para una cifra que coincida con la factura, suma los `chargedCents` de la Admin API de Cursor. Un equipo de Cursor conectado como [cuenta de proveedor](/docs/telemetry/ai-provider-accounts#cursor) lo hace por ti, hora a hora.

## Solución de problemas

:::details No llega nada
Vuelve a ejecutar **Test connection** en Cursor. Comprueba que la URL base no termina en `/v1`, que el nombre de la cabecera es `x-oneuptime-token` y su valor exactamente la clave, y que la familia `model_usage` está activada. La exportación empieza aproximadamente un minuto después de activar el destino.
:::

:::details No llega nada a un OneUptime autoalojado
Cursor se conecta desde sus propios servidores: tu endpoint OTLP debe ser accesible desde internet, con un nombre DNS público, y permitir las direcciones de salida de Cursor a través de tu firewall.
:::

:::details Llegan los registros, pero la pestaña Uso no muestra gasto de Cursor
El gasto de Cursor sale de sus métricas, no de sus registros: comprueba que la señal de métricas de Cursor está activada y busca `cursor.cost.usage` en **Métricas**. Si tu rol no puede leer métricas, la pestaña Uso las deja fuera y lo dice.
:::

:::details Las personas aparecen como números
Es `cursor.user.id`, que se lee cuando Cursor no envía `cursor.user.email`. Asócialo a nombres con la Admin API de Cursor.
:::

## Próximos pasos

:::cards
- [Asistentes de programación con IA](/docs/telemetry/ai-coding-assistants): Cómo se atribuye el gasto en todos los asistentes de programación.
- [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts#cursor): Lee el uso de un equipo de Cursor y lo que Cursor cobró con una clave de API de administrador.
- [Gateways de IA](/docs/telemetry/ai-gateways): Trazas y prompts completos para las llamadas a modelos que hacen tus propias aplicaciones.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alerta sobre `cursor.cost.usage`, `cursor.token.usage` o `cursor.tool.calls`.
:::

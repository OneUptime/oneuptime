# Observabilidad de IA / LLM

Lee cada conversación que tuvo tu IA, vuelve a reproducirla tal como ocurrió y entérate cuando responde mal. OneUptime lo construye todo a partir de OpenTelemetry estándar: si tu aplicación envía spans con las **convenciones semánticas de GenAI** (`gen_ai.*`), obtienes conversaciones, alertas, uso y costes, sin un SDK propietario.

:::cards
- [Tres vías de entrada](#tres-vías-de-entrada): Tus aplicaciones, tus cuentas de proveedores de IA y las herramientas de IA de tu empresa.
- [Configúralo](#configúralo-en-cinco-pasos): Cinco pasos, del primer span a las respuestas marcadas.
- [Reproduce una conversación](#lee-y-reproduce-una-conversación): Lee un chat como lo vio la persona, al ritmo en que ocurrió.
- [Recibe alertas](#entérate-cuando-la-ia-responde-mal): Alertas listas para respuestas que fallan, se rechazan, se cortan, se marcan o van lentas.
- [Vigila el gasto](#mira-quién-gasta-qué): El coste por persona, equipo, modelo y aplicación, con presupuestos diarios.
:::

## Cómo funciona

La instrumentación GenAI de tu aplicación exporta cada llamada al modelo como un span de OpenTelemetry. Cuando llega el span, OneUptime lee sus atributos `gen_ai.*`, revisa la respuesta en busca de problemas, pone precio a la llamada y la archiva en su conversación.

```mermaid title="De las llamadas de IA de tu aplicación a OneUptime"
flowchart TB
    app["Instrumentación GenAI<br/>de tu aplicación"] -->|"Spans por OTLP"| ingest["Ingesta de OneUptime"]
    ingest --> check["Revisa la respuesta,<br/>pone precio a la llamada"]
    ingest --> group["Encuentra la<br/>conversación"]
    check --> tabs["Conversaciones, Llamadas,<br/>Uso, Alertas, Presupuestos"]
    group --> tabs
```

Abre **Productos → Observabilidad de LLM**, bajo **Observabilidad**. El producto tiene siete pestañas:

| Pestaña | Qué muestra |
| --- | --- |
| **Conversaciones** | Cada conversación que tuvo tu IA, primero las que necesitan atención. Sobre la lista: conversaciones, respuestas de la IA, cuántas necesitan atención, coste y el tiempo de respuesta habitual. |
| **Llamadas** | Cada llamada a un modelo, de embeddings, de agente y de herramienta. Filtra por servicio, proveedor, modelo, operación, persona, equipo, conversación o estado; una llamada que falló muestra su error bajo su estado. Haz clic en una llamada para abrirla en el visor de trazas. |
| **Uso** | Las llamadas, los tokens y el coste de un periodo, ordenados por empleado, equipo, modelo, proveedor o aplicación; en **Cuentas de proveedor**, lo que se facturó a tus cuentas conectadas. |
| **Alertas** | Alertas listas para cuando la IA responde mal, y tus monitores de IA / LLM. |
| **Presupuestos** | Límites de coste diarios, publicados como métricas sobre las que alertar. |
| **Precios** | Tus propios precios para modelos que la lista de precios integrada no conoce. |
| **Conectar** | Las tres vías de entrada, una al lado de otra, cada una marcada en cuanto empieza a funcionar. |

En el visor de trazas, el span de cada llamada de IA tiene además una pestaña **LLM**: proveedor, modelo, tokens, coste, parámetros de la solicitud, y el prompt y la respuesta.

## Tres vías de entrada

Las tres están en **Productos → Observabilidad de LLM → Conectar**. Usa una, dos o todas: todo llega a las mismas **Conversaciones**, **Uso**, **Alertas** y **Presupuestos**.

| Vía de entrada | Qué obtienes | Cómo |
| --- | --- | --- |
| **Tus aplicaciones** | Cada llamada de IA en el momento: la conversación, la persona, el prompt y la respuesta, los tokens, el coste y los errores | OpenTelemetry desde tu código o un gateway, en cinco pasos |
| **Tus cuentas de proveedores de IA** | Lo que usó y costó cada cuenta de OpenAI, Anthropic, Azure, Bedrock, Vertex AI o Cursor, por día o por hora | Una credencial de solo lectura y ningún código: [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts) |
| **Las herramientas de IA de tu empresa** | Lo que tu gente pregunta a Claude Enterprise o Microsoft 365 Copilot, por persona | Una credencial de solo lectura y ningún código: [Herramientas de IA de la empresa](/docs/telemetry/ai-company-tools) |

Las cuentas de proveedor y los asistentes de programación traen uso y coste, nunca una llamada: llenan **Uso**, y **Conversaciones** y **Llamadas** siguen vacías hasta que tus aplicaciones envíen sus llamadas de IA o se conecte una herramienta de IA de la empresa. [Comprueba lo que llega](#comprueba-lo-que-llega) muestra qué vía trae qué.

## Comprueba lo que llega

La **Comprobación de la configuración**, arriba en **Conectar**, dice lo que trae cada vía ahora mismo, y **Comprobar de nuevo** la vuelve a leer. Una lista vacía de **Conversaciones** o **Llamadas** empieza por el mismo hallazgo, con un botón para el siguiente paso.

| Lo que encuentra | Qué hacer |
| --- | --- |
| Ninguna aplicación ha enviado una llamada de IA | [Envía tus llamadas de IA](#envía-tus-llamadas-de-ia): las cuentas de proveedor conectadas traen uso y coste por día, nunca una llamada |
| Una aplicación llama a la API de un proveedor de IA y ninguna instrumentación de GenAI lo registra | Añade una para el lenguaje de la aplicación: la comprobación encontró los spans de cliente HTTP de la aplicación hacia `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` u otra API de un proveedor de IA |
| Las llamadas llegan sin prompts ni respuestas | [Registra lo que se dijo](#registra-lo-que-se-dijo), en los spans o como eventos de log |
| Los prompts y las respuestas llegan como eventos de log | Nada: las conversaciones los leen, y quien puede leer los logs de la aplicación también puede leerlos en la página **Registros** |
| Las llamadas quedan justo fuera del intervalo | La lista ofrece el intervalo que contiene la más reciente |
| Una cuenta de proveedor no lee ningún uso | Su línea dice el último día con uso, o el primer día leído; una conexión de Azure que no encuentra ningún recurso necesita Monitoring Reader donde están los recursos |

## Antes de empezar

- Un proyecto de OneUptime en el que puedas crear una clave de ingesta de telemetría.
- Una aplicación que llame a un modelo, y una instrumentación GenAI para su lenguaje: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), el **Vercel AI SDK**, o las instrumentaciones de OpenTelemetry para OpenAI, Anthropic y Gemini.

> [!TIP]
> El tráfico hacia los modelos que pasa por un gateway como LiteLLM o Portkey se puede exportar desde el gateway en lugar de desde cada aplicación: consulta [Gateways de IA](/docs/telemetry/ai-gateways). Para los asistentes de programación de tus ingenieros, consulta [Asistentes de programación con IA](/docs/telemetry/ai-coding-assistants).

## Configúralo en cinco pasos

El primer paso es todo lo que necesitas para ver llamadas. Cada paso siguiente muestra más.

:::steps
### Envía tus llamadas de IA

En **Tus aplicaciones**, dentro de **Conectar**, elige una clave de ingesta o crea una, y copia el fragmento para tu lenguaje con tu endpoint y tu clave dentro. O crea una clave en **Ajustes del proyecto → Telemetría y APM → Claves de ingesta** (el [inicio rápido de OpenTelemetry](/docs/telemetry/open-telemetry#crear-una-clave-de-ingesta) explica cómo) y apunta tu instrumentación a OneUptime:

:::tabs
@tab Python
```bash
pip install traceloop-sdk opentelemetry-exporter-otlp
```

```python
from traceloop.sdk import Traceloop

Traceloop.init(
    app_name="my-ai-agent",
    api_endpoint="https://oneuptime.com/otlp",
    headers={"x-oneuptime-token": "YOUR_INGESTION_TOKEN"},
)
# Your OpenAI, Anthropic and LangChain calls are now traced.
```
@tab Node.js
```bash
npm install @traceloop/node-server-sdk
```

```typescript
import * as traceloop from "@traceloop/node-server-sdk";

traceloop.initialize({
  appName: "my-ai-agent",
  baseUrl: "https://oneuptime.com/otlp",
  headers: { "x-oneuptime-token": "YOUR_INGESTION_TOKEN" },
});
```
@tab .NET
```bash
dotnet add package OpenTelemetry.Extensions.Hosting
dotnet add package OpenTelemetry.Exporter.OpenTelemetryProtocol
```

```csharp
// Before any OpenAI or Azure OpenAI client is created:
AppContext.SetSwitch("OpenAI.Experimental.EnableOpenTelemetry", true);

builder.Services.AddOpenTelemetry()
    .WithTracing(tracing => tracing.AddSource("OpenAI.*").AddOtlpExporter())
    .WithMetrics(metrics => metrics.AddMeter("OpenAI.*").AddOtlpExporter());
```
@tab Java
```bash
curl -L -O https://github.com/open-telemetry/opentelemetry-java-instrumentation/releases/latest/download/opentelemetry-javaagent.jar
java -javaagent:opentelemetry-javaagent.jar -jar my-ai-agent.jar
```
@tab OpenTelemetry SDK
```bash
export OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
export OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_INGESTION_TOKEN"
export OTEL_EXPORTER_OTLP_PROTOCOL="http/protobuf"
export OTEL_SERVICE_NAME="my-ai-agent"
```
:::

Cada una traza igual las llamadas a OpenAI, Azure OpenAI y Microsoft Foundry. En .NET y Java, define también las variables de la pestaña OpenTelemetry SDK: las bibliotecas OpenAI y Azure.AI.OpenAI trazan sus llamadas cuando su interruptor está activado, y el agente de Java traza el SDK de Java de OpenAI.

¿Alojas OneUptime tú mismo? Usa `https://YOUR-ONEUPTIME-HOST/otlp` en lugar de `https://oneuptime.com/otlp`. Llama a tu modelo una vez y la llamada aparece en **Llamadas**.

### Registra lo que se dijo

Una conversación muestra lo que preguntó la gente y lo que respondió la IA solo cuando tu instrumentación lo registra. OpenLLMetry registra los prompts y las respuestas a menos que definas `TRACELOOP_TRACE_CONTENT=false`. Las instrumentaciones de OpenTelemetry solo los registran cuando lo pides:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Las instrumentaciones de OpenTelemetry más recientes aceptan `span_only`, `event_only` o `span_and_event` en lugar de `true`. Sin contenido registrado, una conversación sigue mostrando sus tiempos, su coste y sus problemas. Los prompts pueden llevar datos sensibles: [Privacidad y ocultación](#privacidad-y-ocultación) muestra cómo enmascararlos antes de guardarlos.

Las conversaciones leen lo que se registra en el span de la llamada, y los eventos de log que la aplicación envía con los ids de traza y de span de la llamada. La instrumentación de OpenTelemetry para Python lo registra en el span con `span_only`; las instrumentaciones para JavaScript y Java, y la de Python con `true` o `event_only`, lo envían como eventos de log, que llegan a OneUptime con los logs de la aplicación. El SDK AI Inference de Azure lo registra en el span con `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI con `EnableSensitiveData`; la biblioteca OpenAI para .NET no registra nada.

### Agrupa las llamadas en conversaciones

Una aplicación de chat hace una llamada al modelo por turno. Define `gen_ai.conversation.id` (o `session.id`) con el id de tu chat en cada llamada de IA, y cada chat aparece como una sola conversación, por muchas llamadas y trazas que haya necesitado. Con OpenLLMetry, defínelo una vez por solicitud:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Con el Vercel AI SDK, pasa el id del chat como `experimental_telemetry: { metadata: { sessionId } }`. Las llamadas sin id de conversación siguen apareciendo, una solicitud (una traza) cada vez.

### Indica quién preguntó

Define `user.id` o `user.email` en cada llamada de IA (la propiedad de asociación de arriba define el correo). Así cada conversación muestra con quién fue, puedes buscar en la lista por persona, y la pestaña **Uso** ordena el gasto por empleado. [Atribución a empleados y equipos](/docs/telemetry/ai-coding-assistants#atribución-a-empleados-y-equipos) enumera cada clave de identidad que lee OneUptime.

### Marca las malas respuestas

OneUptime revisa cada respuesta al llegar y marca lo que salió mal:

| Problema | Qué significa | Se detecta por |
| --- | --- | --- |
| Fallida | La llamada terminó en error, así que no llegó ninguna respuesta | El estado de span Error, `error.type`, o un motivo de finalización `error` |
| Rechazada | La IA se negó, o un filtro de seguridad bloqueó la respuesta | Un motivo de finalización de rechazo o de seguridad (`content_filter`, `refusal`, `SAFETY` y similares), un rechazo en la respuesta, o una respuesta que empieza con un rechazo estándar en inglés |
| Cortada | La respuesta se detuvo en el límite de tokens | Un motivo de finalización `length`, `max_tokens` o `MAX_TOKENS` |
| Vacía | Ni texto ni llamada a herramienta | Contenido registrado que no contiene nada, o 0 tokens de salida |
| Marcada | Una evaluación que envió tu aplicación dijo que la respuesta era mala | Un evento `gen_ai.evaluation.result` |

Las cuatro primeras no necesitan nada de ti. Para marcar una respuesta que rechaza tu guardarraíl, tu evaluación o un botón de pulgar abajo, añade un evento `gen_ai.evaluation.result` al span de la respuesta, mientras el span está abierto, con `gen_ai.evaluation.score.label` en `fail`:

```python
from opentelemetry import trace

trace.get_current_span().add_event(
    "gen_ai.evaluation.result",
    {
        "gen_ai.evaluation.name": "relevance",
        "gen_ai.evaluation.score.label": "fail",
        "gen_ai.evaluation.explanation": "The answer is about another product.",
    },
)
```

Etiquetas como `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` y `hallucination` también cuentan como fallo. OneUptime nunca envía tus conversaciones a otra IA para juzgarlas: cada comprobación lee solo lo que lleva la propia llamada.
:::

## Lee y reproduce una conversación

Una conversación se abre entera, como un chat muestra su historial: lo que dijo la persona a la derecha, las respuestas de la IA a la izquierda con su modelo, hora, tokens y coste, las llamadas a herramientas en medio, y lo que salió mal marcado donde ocurrió. **Detalles** bajo una respuesta muestra por qué se detuvo, sus evaluaciones y un enlace a la llamada en Trazas.

La barra de abajo reproduce la conversación tal como la vivió la persona:

| Control | Qué hace |
| --- | --- |
| **Volver a reproducir** | Reproduce la conversación desde el primer mensaje, al ritmo en que ocurrió. «La IA está respondiendo…» cuenta el tiempo mientras llega una respuesta. Haz clic en la hora de cualquier mensaje para reproducir desde ahí. |
| **Saltar esperas** | Activado por defecto: acorta cualquier silencio de más de 3 segundos. |
| `1x` | Cambia la velocidad: 1x, 2x, 4x u 8x. |
| **K**, **J** o **←**, **L** o **→** | Reproducir o pausar, retroceder un mensaje, avanzar un mensaje. |

La dirección de la página guarda el mensaje en el que se detuvo una reproducción (`?step=`), así que un enlace que compartas se abre en ese momento.

## Entérate cuando la IA responde mal

La pestaña **Alertas** enumera las alertas que quieren la mayoría de las aplicaciones de IA. Al elegir una se abre **Crear monitor** ya rellenado, y puedes cambiar cualquier cosa antes de guardar:

| Alerta | Cuándo te avisa | Gravedad |
| --- | --- | --- |
| Las respuestas salen mal | Más del 5 % de las respuestas en 15 minutos fallan, se rechazan, se cortan, están vacías o se marcan | Warning |
| Las llamadas de IA fallan | Más del 10 % de las llamadas al modelo en 5 minutos terminan en error | Critical |
| La IA se niega a responder | Más del 5 % de las respuestas en 30 minutos son rechazos | Warning |
| Las respuestas se cortan | 3 o más respuestas en 30 minutos se detienen en el límite de tokens | Warning |
| Las respuestas se marcan | Una evaluación marca una respuesta como mala | Warning |
| Las respuestas son lentas | Más del 10 % de las respuestas en 15 minutos tardan más de 30 segundos | Warning |
| La IA deja de responder | La IA no da ninguna respuesta durante 30 minutos | Critical |

Las alertas sobre una proporción de respuestas también esperan al menos 3 malas respuestas, así que una mala respuesta de dos no avisa a nadie. Una alerta Critical toma la gravedad de alerta más alta de tu proyecto y una alerta Warning la siguiente: High y Low en un proyecto nuevo.

Cada alerta es un monitor de **IA / LLM**. Sus ajustes dicen qué cuenta como mala respuesta (**Contar una respuesta como mala cuando**, **O tarda más de (segundos)**), hasta dónde mira cada comprobación (**Ventana de tiempo**, 15 minutos por defecto), qué **Aplicaciones** vigila y, en **Más campos**, qué **Modelo**. Una **Vista previa** muestra lo que contaría el monitor ahora mismo. Sus criterios comparan tres números: **Respuestas malas de la IA (en %)**, **Respuestas malas de la IA** y **Respuestas de la IA**.

Una alerta lista lanza una alerta que se resuelve sola, y muestra el monitor como **Degraded** mientras las respuestas son malas. Su incidente está rellenado pero desactivado: actívalo para avisar a alguien en su lugar.

## Mira quién gasta qué

La pestaña **Uso** muestra las llamadas, los tokens y el coste de un periodo (los últimos 7 días si no eliges otro), y una tabla de los 25 primeros según uno de cinco desgloses: **Empleado**, **Equipo**, **Modelo**, **Proveedor** y **Aplicación / Servicio**. Las llamadas que no nombran a nadie se cuentan en **Sin atribuir**, nunca se descartan. La tasa de error bajo **Llamadas de IA** abre **Llamadas** en las llamadas del periodo que fallaron, con **Estado** en **Error**.

Esto son **Tus llamadas de IA**. Elige **Cuentas de proveedor** en su lugar para ver lo que se facturó a tus cuentas conectadas de OpenAI, Anthropic, Azure, Bedrock, Vertex AI y Cursor: consulta [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts#ver-el-uso). Las dos cosas nunca se suman.

Las personas y los equipos salen de los atributos de identidad de la llamada: consulta [Atribución a empleados y equipos](/docs/telemetry/ai-coding-assistants#atribución-a-empleados-y-equipos).

### Cada servicio se cuenta a partir de lo que envía

El uso de IA llega de dos formas. Los spans de GenAI son llamadas de IA: uno por llamada, con su modelo, sus tokens y su coste. Las métricas de GenAI son métricas de uso: contadores de tokens y de coste que la mayoría de los asistentes de programación envían en lugar de spans, y algunas instrumentaciones junto a sus spans, para las mismas llamadas. Sumar las dos contaría esas llamadas dos veces, así que OneUptime cuenta cada servicio a partir de una de ellas: sus tokens, de sus llamadas de IA cuando informan tokens, y si no, de sus métricas de uso; y su coste del mismo modo, por separado. Así, un asistente de programación que solo envía métricas se cuenta junto a las aplicaciones que envían spans, en el mismo proyecto, y una aplicación que envía ambas cosas se cuenta una vez.

```mermaid title="De dónde salen los tokens o el coste de un servicio"
flowchart TB
    spans{"¿Lo informan sus<br/>llamadas de IA?"}
    spans -->|"Sí"| fromSpans["Contado de las<br/>llamadas de IA"]
    spans -->|"No"| metrics{"¿Lo informan sus<br/>métricas de uso?"}
    metrics -->|"Sí"| fromMetrics["Contado de las<br/>métricas de uso"]
    metrics -->|"No"| nothing["Nada<br/>que contar"]
```

| Dónde | De las llamadas de IA | De las métricas de uso |
| --- | --- | --- |
| Tokens de entrada y de salida | Los tokens de cada llamada al modelo, una vez | Los tokens de un servicio, cuando sus llamadas de IA no informan ninguno |
| Coste (USD) | El coste de cada llamada al modelo, una vez | El coste de un servicio, cuando sus llamadas de IA no informan ninguno, con el coste en micro-USD de Codex convertido a USD |
| Llamadas de IA | Cada llamada de IA, tal como las lista **Llamadas** | Nunca: una métrica no cuenta llamadas |
| Tablas **Empleado**, **Equipo**, **Modelo**, **Proveedor**, **Aplicación / Servicio** | Las llamadas, los tokens y el coste de cada fila | Los tokens y el coste de los servicios contados a partir de métricas, bajo la persona, el equipo, el modelo o el proveedor que nombran sus puntos |
| Conversaciones | Se construyen a partir de las llamadas de IA | Nunca |

Bajo cada cifra, la pestaña Uso dice de dónde salió: **De las llamadas de IA**, **De las métricas de uso**, o **De las llamadas de IA y las métricas de uso** cuando unos servicios enviaron llamadas y otros métricas. Una fila de la tabla contada a partir de métricas de uso lo dice bajo su nombre, y su celda de llamadas muestra `—` cuando no tiene ninguna llamada de IA, porque una métrica no tiene detalle por llamada; el encabezado de la tabla nombra los servicios contados a partir de métricas de uso, salvo en **Aplicación / Servicio**, cuyas filas son los propios servicios. Una métrica de uso que no nombra ningún servicio se cuenta en **Servicio desconocido**, un servicio como cualquier otro. Si tu rol puede leer trazas pero no métricas, las métricas de uso quedan fuera, y la tabla lo dice.

Cada llamada al modelo se cuenta una vez. Una ejecución de agente, o el span de un framework alrededor del span propio del SDK, suele repetir los tokens y el coste de las llamadas que contiene: los tokens de un span, o su coste, se dejan fuera siempre que una llamada dentro de él los informa, y una ejecución de agente conserva sus propias cifras cuando ninguna llamada dentro de ella las informa. Los presupuestos y la lista **Conversaciones** cuentan igual, mientras que **Llamadas** lista cada span con sus propias cifras.

Una métrica de tokens o de coste es un contador. Los puntos de un contador delta se suman; un contador acumulativo, el predeterminado de los SDK de OpenTelemetry, cuenta lo que creció en el periodo, cada serie por separado, de modo que un total acumulado exportado cada minuto se cuenta una vez, y una bajada se lee como un reinicio desde 0, como la lee `increase()` de Prometheus. Los presupuestos cuentan las métricas de GenAI del mismo modo.

## Lo que cuesta una llamada

Un coste que aporta tu instrumentación (`gen_ai.usage.cost`) se usa tal cual, incluso si es 0. Si no se aporta ninguno, OneUptime estima uno al llegar el span, a partir de sus recuentos de tokens y de una lista de precios integrada para modelos habituales de OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova y Meta Llama. Primero se pone precio al modelo servido y después al modelo solicitado.

Cada modelo tiene su propio precio, sea cual sea la forma de su id: `gpt-4o-2024-08-06` es GPT-4o, y `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` y `anthropic/claude-opus-4.5` son todos Claude Opus 4.5. Una versión más nueva nunca toma el precio de un modelo anterior: un modelo que la lista no conoce nunca se adivina, y su coste se queda en 0 hasta que le pongas precio.

Los tokens que un span indica como leídos de la caché de prompts del proveedor o escritos en ella se cobran a las tarifas de caché del proveedor, las escrituras a la tarifa de 5 minutos, y un modelo que cobra más por un prompt largo, como Claude Haiku 5.5 por encima de 100.000 tokens, se cobra según la longitud de su prompt. Las estimaciones son precios de lista: no se aplican descuentos por lote, modos rápidos ni recargos regionales.

Para poner precio a un modelo tú mismo (una tarifa negociada, un modelo ajustado o uno que alojas), añádelo en la pestaña **Precios**, en **Precios de LLM personalizados**: un **Prefijo del modelo**, un **Precio de entrada (USD por 1M de tokens)** y un **Precio de salida (USD por 1M de tokens)**. Gana el prefijo coincidente más largo entre tus precios y la lista integrada; en caso de empate, gana tu precio. Tu precio se cobra por cada token de entrada, esté en caché o no. Un precio se aplica a las llamadas que llegan unos segundos después de guardarlo; las llamadas ya guardadas conservan su coste.

## Presupuestos de coste diarios

Un presupuesto sigue el gasto de un día, en USD, a lo largo del día UTC. Cada 15 minutos, OneUptime suma el gasto de IA del día (cada servicio a partir de sus llamadas de IA, o de sus métricas de coste cuando sus llamadas no informan ningún coste), lo muestra en el presupuesto y publica dos métricas. Un presupuesto cuyo **Contar el gasto desde** es **Cuentas de proveedor** cuenta en su lugar lo que se facturó a tus cuentas conectadas: consulta [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts#presupuestos-y-alertas).

| Métrica | Qué es |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | El gasto del día hasta ahora, en USD |
| `oneuptime.llm.budget.percent.used` | El gasto como porcentaje del límite diario |

Ambas llevan `oneuptime.llm.budget.id` y `oneuptime.llm.budget.name`, y el alcance del presupuesto si tiene uno.

:::steps
### Crea el presupuesto

En la pestaña **Presupuestos**, haz clic en **Crear Presupuesto de costo de LLM**. Dale un nombre y un **Presupuesto diario (USD)**, y deja el alcance vacío para todo el proyecto, o elige un **Servicio (opcional)**, un **Proveedor de LLM (opcional)** o un **Modelo de LLM (opcional)**. Varios presupuestos pueden vigilar alcances distintos.

### Alerta sobre él

Crea un [monitor de métricas](/docs/monitor/metrics-monitor) sobre `oneuptime.llm.budget.percent.used`, filtrado por `oneuptime.llm.budget.id` (el nombre cambia si renombras el presupuesto). Añade un criterio `>= 80` que lance un aviso y otro `>= 100` que lance una alerta crítica.

### Amplía la ventana

Pon la ventana móvil del monitor en 30 minutos. Un presupuesto publica un punto cada 15 minutos, así que la ventana predeterminada de 1 minuto no encontraría nada entre dos puntos.
:::

Una alerta de presupuesto también puede lanzar un flujo de trabajo que detenga a un agente desbocado: consulta [Disyuntores para agentes de IA](/docs/telemetry/ai-agent-circuit-breaker).

## Paneles y alertas de métricas

Las métricas de GenAI como `gen_ai.client.token.usage` y `gen_ai.client.operation.duration` llegan como métricas normales de OpenTelemetry. Represéntalas en un [panel](/docs/dashboards/index), o alerta sobre ellas con un [monitor de métricas](/docs/monitor/metrics-monitor), por ejemplo cuando el p95 de `gen_ai.client.operation.duration` supera un umbral, agrupado por modelo.

## Privacidad y ocultación

Las llamadas de IA se guardan como spans de traza, así que las **Reglas de depuración** y los **Filtros de descarte** de las trazas se aplican a ellas: enmascara un atributo, o descarta un span, antes de que se guarde. Encuentras ambos en **Trazas → Ajustes**. La columna del correo del empleado se depura junto con el atributo del que se leyó, así que una regla que enmascara correos también la cubre.

Una persona oculta por una regla de depuración nunca se muestra como tal. **Conversaciones** y **Llamadas** muestran el id de una llamada cuando una regla ocultó su correo pero dejó el id intacto, y **Oculta por una regla de depuración** cuando una regla ocultó todos los nombres de la llamada, tanto si los ocultó como si los enmascaró o los convirtió en hash. **Llamadas** muestra de la misma forma un equipo oculto por una regla.

Los prompts y las respuestas enviados como eventos de log se guardan como logs, así que se les aplican las **Reglas de depuración** y los **Filtros de descarte** de los logs, en **Registros → Ajustes**: una regla que enmascara correos en las trazas no los enmascara en los eventos de log. Una conversación solo los muestra a quien también puede leer los logs de esa aplicación, y quienes pueden leerlos también los encuentran en la página **Registros**.

En ambos casos, una regla lee cada texto dentro de una lista o de un valor estructurado, como los mensajes que una instrumentación envía como lista en lugar de como texto JSON, y conserva la forma del valor: una dirección de correo en un prompt se enmascara esté donde esté. Consulta [Depurar datos sensibles](/docs/telemetry/drop-filters-and-scrub-rules#depurar-datos-sensibles).

Las conversaciones se leen con el mismo permiso que las trazas: quien puede leer las trazas del proyecto puede leer sus conversaciones, y nadie más. Las conversaciones de una herramienta de IA de la empresa son la excepción: solo los Propietarios del proyecto y Administradores del proyecto pueden leerlas, salvo que su conexión diga otra cosa ([Herramientas de IA de la empresa](/docs/telemetry/ai-company-tools#privacidad)).

## Atributos que lee OneUptime

OneUptime lee las convenciones de GenAI de OpenTelemetry, y las variantes que usan OpenLLMetry, OpenInference, el Vercel AI SDK y LiteLLM, así que las bibliotecas habituales funcionan tal cual. Para cada valor, gana la primera clave que lleve el span:

| Valor | Claves, en el orden en que se prueban |
| --- | --- |
| Proveedor | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operación | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Modelo solicitado | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Modelo servido | `gen_ai.response.model`, `llm.response.model` |
| Tokens de entrada | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Tokens de salida | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Tokens totales | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Tokens leídos de la caché | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Tokens escritos en la caché | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Coste (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Conversación | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agente | `gen_ai.agent.name`, `agent.name` |
| Herramienta | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Motivo de finalización | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Error | `error.type` |

Un span cuenta como llamada de IA cuando nombra un proveedor, un modelo, una operación, un agente o una herramienta con una de estas claves, o lleva cualquier atributo que empiece por `gen_ai.`, `llm.`, `openinference.` o `traceloop.`. Un `session.id` o un `error.type` por sí solo no basta, porque los spans corrientes también los llevan. Los tokens totales son la entrada más la salida cuando no se aporta un total. Las claves `gen_ai.usage.total_tokens` y `gen_ai.usage.cost` no forman parte de las convenciones, que no definen ninguna de las dos; OneUptime las lee porque las instrumentaciones habituales las envían.

El proveedor se guarda con el nombre de las convenciones, con cualquier grafía que llegue: `az.ai.openai` y `azure_openai` como `azure.ai.openai`, `az.ai.inference` como `azure.ai.inference`, `OpenAI` como `openai`. Una llamada que un SDK de OpenAI nombra `openai` pero envía a un endpoint de Azure OpenAI o Microsoft Foundry, según su `server.address` o el `gen_ai.openai.api_base` de OpenLLMetry, se guarda como `azure.ai.openai`. **Llamadas** muestra el proveedor por su nombre, y la llamada de un despliegue de Azure muestra el despliegue que pidió y, debajo, el modelo que la atendió y le pone precio.

Los tokens de entrada también cuentan los de la caché, como los cuentan las convenciones: cuando los recuentos de caché de un span son mayores que su recuento de entrada, este los dejó fuera, y OneUptime los suma. La beta de trazas de Claude Code no envía claves `gen_ai.usage.*`: en un span que nombra su modelo, OneUptime lee sus `input_tokens`, `output_tokens`, `cache_read_tokens` y `cache_creation_tokens`, y suma los dos recuentos de caché a `input_tokens`, que los deja fuera.

Las claves de identidad (quién hizo la llamada, y su equipo) se enumeran en [Atribución a empleados y equipos](/docs/telemetry/ai-coding-assistants#atribución-a-empleados-y-equipos).

### De dónde se leen los prompts y las respuestas

La vista de conversación lee los mensajes de una llamada, en este orden, de:

- el evento `gen_ai.client.inference.operation.details`;
- los atributos `gen_ai.input.messages`, `gen_ai.output.messages` y `gen_ai.system_instructions`;
- los eventos antiguos por rol: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` y `gen_ai.choice`, con el mensaje en `gen_ai.event.content` cuando los envió el SDK AI Inference de Azure o Semantic Kernel;
- los atributos indexados: `gen_ai.prompt.N.content` y `gen_ai.completion.N.content` de OpenLLMetry, `llm.input_messages.N.message.content` y `llm.output_messages.N.message.content` de OpenInference;
- los arrays de mensajes en `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` y `output.value`.

Cuando el span de una llamada no tiene prompt o no tiene respuesta, se leen de los registros de log que llevan los ids de traza y de span de la llamada: los mismos eventos, enviados por la señal de logs, con su nombre en el atributo `event.name` del registro o en su campo de nombre de evento. Un registro con el id de la traza y sin id de span va a la única llamada al modelo de la traza, o a la llamada durante la que se envió, y se deja fuera cuando no es una sola llamada. Lo que registra el span tiene prioridad, así que una llamada registrada de las dos formas muestra cada mensaje una vez.

Los mensajes del modelo en `gen_ai.output.messages` que no dicen por qué terminaron son partes de una sola respuesta y se muestran como una. Cuando un cliente cortó un prompt o una respuesta, como hace Gemini CLI a partir de 10 000 caracteres, la conversación muestra los mensajes anteriores al corte y dice que falta el resto.

## Solución de problemas

:::details Hay cuentas de proveedor conectadas, pero Conversaciones y Llamadas están vacías
Una cuenta de proveedor trae lo que usó y costó, por día, nunca una llamada ni una conversación: esas vienen de tus aplicaciones. La **Comprobación de la configuración** en **Conectar** dice si alguna aplicación envía llamadas de IA; envíalas como muestra [Envía tus llamadas de IA](#envía-tus-llamadas-de-ia).
:::

:::details Llegan llamadas, pero ninguna conversación muestra texto
Tu instrumentación no registra el contenido, o lo envía como eventos de log y los logs de la aplicación no llegan a OneUptime. Actívalo como muestra [Registra lo que se dijo](#registra-lo-que-se-dijo), y envía los logs con las trazas; las llamadas anteriores se quedan sin texto.
:::

:::details Cada llamada de un chat aparece como su propia conversación
Las llamadas no llevan id de conversación. Define `gen_ai.conversation.id` o `session.id` en cada llamada del chat, como muestra [Agrupa las llamadas en conversaciones](#agrupa-las-llamadas-en-conversaciones).
:::

:::details Las llamadas muestran tokens pero cuestan 0 $
El modelo no está en la lista de precios integrada, o el span no nombra ningún modelo. Añade los precios del modelo en la pestaña **Precios**; las llamadas que lleguen después tendrán precio. Una llamada de Azure OpenAI tiene el precio del modelo que la atendió, `gen_ai.response.model`: si su span no nombra ninguno, ponle precio al nombre del despliegue.
:::

:::details La pestaña Uso dice De las métricas de uso y muestra `—` en llamadas
Las cifras vienen de un servicio que envía métricas y ningún span de GenAI, como un asistente de programación. Una métrica lleva coste y tokens, pero ningún detalle por llamada, así que las celdas de llamadas quedan vacías. Consulta [Cada servicio se cuenta a partir de lo que envía](#cada-servicio-se-cuenta-a-partir-de-lo-que-envía).
:::

:::details El coste de la pestaña Uso es menor que la suma de los costes de Llamadas
Algunos spans repiten los tokens y el coste de las llamadas que contienen, como una ejecución de agente o el span de un framework alrededor del span propio del SDK. **Llamadas** lista cada span con sus propias cifras, mientras que la pestaña Uso, los presupuestos y la lista **Conversaciones** cuentan cada llamada al modelo una vez.
:::

:::details Un monitor de presupuesto oscila entre dos estados
La ventana móvil del monitor es más corta que 15 minutos, así que a veces no encuentra ningún punto. Ponla en 30 minutos.
:::

## Próximos pasos

:::cards
- [Cuentas de proveedores de IA](/docs/telemetry/ai-provider-accounts): Uso y coste de tus cuentas de OpenAI, Anthropic, Azure, Bedrock, Vertex AI y Cursor, sin código.
- [Herramientas de IA de la empresa](/docs/telemetry/ai-company-tools): Lo que tu gente pregunta a Claude Enterprise y Microsoft 365 Copilot.
- [Asistentes de programación con IA](/docs/telemetry/ai-coding-assistants): El gasto por ingeniero de Claude Code, Cursor, Codex, Gemini CLI y Copilot.
- [Gateways de IA](/docs/telemetry/ai-gateways): Traza las llamadas a modelos de cada aplicación desde un gateway de LiteLLM o Portkey.
- [Disyuntores para agentes de IA](/docs/telemetry/ai-agent-circuit-breaker): Detén a un agente desbocado cuando salta una alerta de presupuesto.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, claves de ingesta y límites para cada señal.
:::

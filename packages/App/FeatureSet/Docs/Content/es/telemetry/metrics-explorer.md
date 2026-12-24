# Explorador de métricas

Las métricas son los números que sus servicios y su infraestructura informan a lo largo del tiempo: recuentos de solicitudes, latencias, CPU, profundidad de colas. El explorador de métricas enumera cada métrica que recibe su proyecto, representa cualquiera de ellas en un gráfico, las combina con fórmulas y convierte un gráfico en un monitor o en un widget de panel.

:::cards
- [Encontrar una métrica](#encontrar-una-métrica): Buscar en la lista de nombres de métricas.
- [Representar una métrica](#representar-una-métrica): Agregar, filtrar y agrupar una consulta.
- [Combinar consultas con una fórmula](#combinar-consultas-con-una-fórmula): Tasas de error y otras proporciones.
- [Usar lo que ha representado](#usar-lo-que-ha-representado): Un monitor, un widget de panel o un enlace.
- [Mejorar las métricas y añadir las que faltan con IA](#mejorar-las-métricas-y-añadir-las-que-faltan-con-ia): Pull requests que corrigen sus métricas y añaden las que le faltan a un servicio.
:::

## Cómo funciona el explorador

El explorador tiene dos niveles. La pestaña **Visor** enumera las métricas que recibe su proyecto. Haga clic en una y el explorador de métricas se abre con una consulta para ella: una métrica, cómo agregarla y cómo filtrarla y agruparla. Cada consulta es una variable, `a`, `b` y así sucesivamente, que una fórmula puede usar.

```mermaid title="De las consultas de métricas a un gráfico, un monitor o un panel"
flowchart TB
    a["Consulta a: solicitudes,<br/>agregadas por Sum"] --> f["Fórmula:<br/>$b / $a * 100"]
    b["Consulta b: errores,<br/>agregados por Sum"] --> f
    f --> chart["Gráfico: tasa de<br/>errores en porcentaje"]
    chart --> monitor["Un monitor de métricas"]
    chart --> dash["Un widget de panel"]
```

El explorador tiene seis pestañas:

| Pestaña | Para qué sirve |
| --- | --- |
| **Visor** | La lista de métricas, cada una con un pequeño gráfico y su último valor. Se abre con la última hora. |
| **Análisis** | Qué servicios informan métricas, y cuántas. |
| **IA** | Los problemas que OneUptime encuentra en sus métricas (demasiados valores, buckets de histograma que no encajan, métricas que faltan), y lo que la IA de OneUptime hizo al respecto. Consulte [Mejorar las métricas y añadir las que faltan con IA](#mejorar-las-métricas-y-añadir-las-que-faltan-con-ia). |
| **PromQL** | Consulte sus métricas con PromQL, el lenguaje de consulta de Prometheus, y conecte Grafana a ellas. Consulte [Consultar métricas con PromQL](/docs/telemetry/promql). |
| **Guía de configuración** | Cómo enviar métricas con OpenTelemetry, usando una de sus claves de ingesta. |
| **Ajustes** | **Reglas de canalización** y **Reglas de grabación**: lo que les pasa a las métricas al llegar. |

## Antes de empezar

- **Métricas que llegan.** Envíelas con [OpenTelemetry](/docs/telemetry/open-telemetry), o desde un agente como el [colector de OpenTelemetry para hosts](/docs/telemetry/host-otel-collector) o el [agente de Kubernetes](/docs/telemetry/kubernetes-agent). Hasta que llegan los primeros datos, esta página ofrece **Configuración guiada**, que te lleva desde tus primeros registros, métricas y trazas hasta las alertas sobre ellos, junto a **Enviar tus primeras métricas**, la guía de configuración sola.
- **Un rol que pueda leer telemetría.** Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Visor, Administrador de telemetría, Miembro de telemetría o Visor de telemetría, o un rol personalizado con el permiso Read Metrics. Consulte [Telemetría](/docs/permissions/index#telemetría) para saber qué métricas lee.

## Encontrar una métrica

Vaya a **Productos → Observabilidad → Métricas**. El **Visor** enumera cada métrica que ha recibido su proyecto, por nombre, cada una con un pequeño gráfico del intervalo de tiempo y su último valor.

- Busque nombres con palabras sueltas o `name:`, por ejemplo `name:http.server` encuentra `http.server.request.duration`. Consulte [Sintaxis de búsqueda](/docs/telemetry/search-syntax#métricas).
- Filtre por **Servicio** en la barra lateral para ver solo las métricas que informa un servicio. Haga clic en el signo menos junto a un servicio para ocultar las métricas que informa.
- Haga clic en una métrica para representarla en el explorador de métricas.

## Representar una métrica

:::steps
### Abrir la métrica

Haga clic en la métrica en el **Visor**. El explorador se abre con una consulta, `a`, para el intervalo de tiempo y los filtros de la lista.

### Elegir cómo agregarla

En **Agregar por**, elija cómo se combinan los valores de cada punto del gráfico: Avg, que es el predeterminado, Sum, Min, Max, Count, o un percentil, P50, P75, P90, P95 o P99. El percentil de una métrica de histograma, como la duración de una solicitud, se calcula a partir de sus buckets.

### Filtrarla y agruparla

Abra **Filtros y agrupación**. **Filtrar por atributos** conserva los puntos de datos cuyos atributos coinciden, como una `http.route` concreta, y **Agrupar por** dibuja una línea por valor de los atributos que elija, como una línea por host.

### Ajustar el gráfico

Abra **Ajustes de visualización** para elegir el **Tipo de gráfico** (líneas, áreas o barras), dibujar un **Umbral de advertencia** y un **Umbral crítico** en el gráfico, o activar **Convertir a tasa por segundo**.
:::

> [!TIP]
> Un contador que solo sube, como `system.disk.io`, se lee mejor como tasa. Active **Convertir a tasa por segundo** para mostrar lo rápido que cambia en lugar de su total acumulado; el explorador lo sugiere cuando detecta un contador así.

Un histograma, como la duración de una solicitud, se lee por lo que se midió en cada paso del gráfico, también cuando su servicio envía totales acumulados, como hacen los SDK de OpenTelemetry y Prometheus si no se les indica otra cosa. El promedio, el recuento y los percentiles de un paso son los de sus propias solicitudes, y un paso sin solicitudes no tiene promedio ni percentil. **Count** con **Convertir a tasa por segundo** muestra las solicitudes por segundo. Un total acumulado no contiene el valor más bajo ni el más alto de un paso, así que **Min** y **Max** los leen de los buckets que se llenaron en él, con la precisión que tengan los buckets.

Cada consulta dibuja su propio gráfico. Para dibujar una consulta en el mismo gráfico que la anterior, active **Superponer con la consulta anterior** en sus **Ajustes de visualización**.

Un gráfico superpuesto lee su eje de valores izquierdo en la unidad de su primera consulta, y convierte a ella una consulta en otra unidad del mismo tipo, como megabytes en un gráfico en gigabytes. Una consulta en una unidad de otro tipo, como bytes en un gráfico en porcentaje, se dibuja sobre un segundo eje de valores a la derecha del gráfico, en su propia unidad, y la leyenda bajo el gráfico indica sobre qué eje se dibuja cada serie. Solo un tercer tipo de unidad no encaja en ningún eje: se dibuja con una escala propia, sin eje, y el gráfico y el interruptor lo indican. Lee sus valores en la leyenda y en la información emergente.

## Combinar consultas con una fórmula

:::steps
### Añadir las consultas

Haga clic en **Añadir métrica** por cada métrica que necesite. Las nuevas consultas son `b`, `c` y así sucesivamente.

### Añadir una fórmula

Haga clic en **Añadir fórmula** y escriba la **Fórmula** con las variables de las consultas, los operadores `+`, `-`, `*`, `/`, `%` y `^`, y paréntesis. Para una tasa de errores en porcentaje, escriba `$b / $a * 100`.
:::

Una variable se puede escribir con o sin su `$`, en mayúsculas o minúsculas. Una fórmula que nombra una consulta que no ha definido lo indica en lugar de dibujar.

Una consulta que cuenta lo que ocurrió, la suma o el recuento de un contador o un histograma, no tiene ningún punto de datos en un paso en el que no ocurrió nada, así que una fórmula la lee como 0 ahí: `$b / $a * 100` dibuja 0 en un paso sin fallos. Un indicador, un promedio o un percentil sin punto de datos es desconocido, y la fórmula omite ese paso. También omite un paso en el que ninguna de sus consultas tiene un punto de datos, y uno que terminó hace menos de un minuto, cuyos últimos puntos de datos aún pueden estar llegando.

Una serie que un collector marcó como obsoleta, porque su recopilación falló o la serie ha desaparecido, no tiene ningún punto de datos desde ese momento hasta su siguiente valor. Un gráfico muestra un hueco ahí, nunca un 0, y un promedio, un mínimo o un recuento del paso solo lee los valores reales.

## Explorar alrededor de un gráfico

Los botones encima de los gráficos trabajan sobre el intervalo de tiempo que está viendo:

| Botón | Qué hace |
| --- | --- |
| **Registros** | Abre el [Explorador de registros](/docs/telemetry/logs-explorer) para este intervalo de tiempo y sus filtros. |
| **Trazas** | Abre el [Explorador de trazas](/docs/telemetry/traces-explorer) para este intervalo de tiempo y sus filtros. |
| **Investigar** | Abre un panel lateral con los registros, las trazas y las excepciones de este intervalo de tiempo. |
| **Eventos** | Marca en los gráficos los incidentes y las alertas de este intervalo de tiempo. |
| **Comparar** | Dibuja el periodo anterior en cada gráfico como línea discontinua, para ver qué ha cambiado. |

Arrastre sobre un gráfico para acercarse a un momento y haga doble clic para alejarse: consulte [Hacer zoom en un intervalo de tiempo](/docs/telemetry/charts-and-time-ranges).

## Usar lo que ha representado

- **Acciones → Crear monitor a partir de esta vista** abre un nuevo monitor de métricas con estas consultas y fórmulas ya rellenadas. Consulte [Monitor de métricas](/docs/monitor/metrics-monitor).
- **Acciones → Añadir al panel** añade el gráfico al panel que elija. Necesita permiso para editar ese panel.
- **Copiar enlace** copia un enlace exactamente a esta vista: consultas, fórmulas e intervalo de tiempo.
- **Vistas guardadas** conserva la vista con un nombre para todos en el proyecto. El **Visor** tiene sus propias vistas guardadas, para su búsqueda y sus filtros. Las vistas guardadas funcionan como en el [Explorador de registros](/docs/telemetry/logs-explorer#guardar-una-vista).

## Análisis de métricas

La pestaña **Análisis** cuenta las métricas de un intervalo de tiempo: **Métricas activas**, **Servicios que envían datos** y la media por servicio. Agrupa las métricas en categorías y enumera los servicios que las informan. Cuando un intervalo de tiempo contiene demasiados datos para contarlos de una vez, la pestaña describe su parte más reciente e indica desde cuándo.

## Mejorar las métricas y añadir las que faltan con IA

Cada hora OneUptime revisa las métricas que sus servicios enviaron en la última hora en busca de las que registran demasiados valores, de histogramas cuyos buckets no encajan y de servicios con mucho tráfico que no envían métricas de sus solicitudes. Registra lo que encuentra como hallazgos de IA, con las pruebas. Después, la IA de OneUptime analiza cada uno y abre una pull request para corregirlo cuando la corrección está activada. Nunca se fusiona nada: su equipo revisa cada pull request.

Cada hora, OneUptime lee a fondo hasta 10 de las métricas para las que sus servicios enviaron al menos 1,000 puntos de datos, y registra cuatro tipos de hallazgo:

| Hallazgo | Cuándo lo registra OneUptime | La pull request |
| --- | --- | --- |
| **Alta cardinalidad** | Un atributo que el código pone en una de esas métricas tomó 1,000 o más valores en la hora, como ID de usuario o URL completas, así que cada valor es una serie propia. O 50 o más de los nombres de métricas de un servicio son un mismo nombre con un ID distinto dentro. | Deja de registrar el valor en la métrica, o quita los ID de sus nombres. |
| **Buckets de histograma incorrectos** | Una de esas métricas es un histograma que registró 1,000 o más valores, y el 90 % o más cayó en su bucket más pequeño o por encima del más grande, o no tiene buckets, así que sus percentiles no se pueden distinguir. | Da al histograma buckets que encajan con sus valores, o corrige su unidad. |
| **Métricas faltantes** | Un servicio envió 1,000 o más spans en la hora y nunca ha enviado una métrica. | Añade como métricas el número de solicitudes, los errores y la duración de sus operaciones más concurridas. |
| **Métricas de solicitudes faltantes** | Un servicio envió 1,000 o más spans en la hora, y métricas, pero nunca ha enviado una métrica de solicitudes para las solicitudes HTTP, las llamadas RPC o los mensajes que atiende, como `http.server.request.duration`. | Añade esas métricas de solicitudes, con la instrumentación de OpenTelemetry de su framework. |

Si más métricas tienen tantos puntos de datos, las horas siguientes continúan con las que llevan más tiempo sin leerse, y una métrica que aún no se ha leído va primero. Las métricas cuyos nombres solo se diferencian en un ID se leen como una sola. **Métricas faltantes** y **Métricas de solicitudes faltantes** se registran cada una para hasta tres servicios por hora, y las horas siguientes continúan con los demás.

Un hallazgo nunca guarda los valores de un atributo: solo el nombre del atributo, cuántos valores tomó y cómo son.

### Activarlo

**Métricas → IA → Ajustes** contiene dos interruptores: **Encontrar problemas de métricas y métricas faltantes**, activado de forma predeterminada en todos los proyectos (de solo lectura; no cambia ningún código), y **Mejorar las métricas y añadir las que faltan con pull requests**, desactivado hasta que lo actives. Con **Habilitar IA** desactivado, los problemas de sus métricas se siguen encontrando, pero la IA de OneUptime no hace nada con ellos. Para abrir pull requests, la IA de OneUptime necesita un repositorio conectado en [Código](/docs/ai/ai-agent): la página indica primero lo que falta. El código de cada repositorio se cambia en el Runner que el repositorio elige en Código.

La IA de OneUptime abre por su cuenta como máximo 5 pull requests al día (UTC), para toda la telemetría que corrige, una por hallazgo, y nunca más que el límite de pull requests de IA abiertas de un repositorio.

### Reglas de IA

Sin reglas, la IA de OneUptime analiza de inmediato cada problema en tus métricas y abre una pull request para cada uno que pueda corregir mientras la corrección está activada. Las **Reglas de IA** de **Más ajustes** lo acotan, en tres pasos:

| Paso | Qué decide |
| --- | --- |
| **Coincidencia** | Qué servicios: los elegidos, los que tienen ciertas etiquetas o aquellos cuyo nombre coincide con un patrón. |
| **Investigar** | **De inmediato**, o **Solo si sigue encontrándose tras una espera**: un problema que desaparece durante la espera no se analiza. |
| **Corrección** | **No corregir**, **Preguntar antes de corregir** o **Corregir sin preguntar**. Preguntar primero deja la pull request en manos de una persona: el hallazgo ofrece **Corregir con IA**. |

En **Más campos** una regla elige los repositorios de código, los servidores MCP y el proveedor de LLM que la IA de OneUptime puede usar para ella. Si no se elige ninguno, puede usar cualquiera, y el proveedor de LLM predeterminado del proyecto. Su **Contexto de IA** contiene [notas sobre lo que coincide con ella](/docs/ai/ai-context#las-notas-propias-de-una-regla-de-ia), que OneUptime AI lee después de las del proyecto.

### Ver lo que hizo

- **Métricas → IA → Hallazgos** muestra lo que OneUptime encontró, cada hallazgo con sus pruebas y **Abrir en Métricas**, que abre su métrica para su servicio, de la hora en que se encontró. Un servicio sin métricas, o sin métricas de sus solicitudes, ofrece en su lugar **Abrir en Trazas**: los spans que sus métricas medirían.
- **Métricas → IA → Actividad** muestra cada investigación y cada pull request, lo más reciente primero, con el estado de cada una y lo que encontró cada investigación. Una pull request dice cómo está ahora su tarea en Code: una corrección que se volvió a pedir con Volver a intentar después de fallar ya no aparece como fallida y nombra la pull request que abrió.
- En Código, la tarea indica que OneUptime la inició, con un enlace a su hallazgo, y la pull request explica por qué se abrió.

### Registrar métricas de solicitudes sin cambiar el código

Un hallazgo **Métricas faltantes** o **Métricas de solicitudes faltantes** ofrece **Sin cambiar el código** junto a **Corregir con IA**: el OpenTelemetry Collector por el que pasan sus trazas registra a partir de ellas las métricas de solicitudes. **Mostrar el paso del collector** muestra las líneas que hay que añadir, `spanmetrics` como exporter del pipeline de trazas y como receiver del pipeline de métricas:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Reinicie el collector. Cada servicio cuyas trazas pasan por él envía entonces `traces.span.metrics.calls` y `traces.span.metrics.duration` (en segundos) por cada operación, tipo de span y estado, y OneUptime deja de encontrar el problema, así que resuelva el hallazgo. El conector cuenta cada span que recibe el collector, incluso los que un muestreador descarte después. Un servicio que envía directamente a OneUptime necesita antes un collector delante: consulte [Enviar a través de un OpenTelemetry Collector](/docs/telemetry/open-telemetry#enviar-a-través-de-un-opentelemetry-collector).

## Qué les pasa a las métricas al llegar

**Métricas → Ajustes → Reglas de canalización** cambia las métricas al llegar, antes de almacenarlas. Las reglas se ejecutan en el orden de la lista, que cambia arrastrándolas; una regla para un servicio se ejecuta antes que las reglas para todos los servicios.

| Tipo de regla | Qué hace |
| --- | --- |
| Filtro (lista de permitidos) | Conserva solo los puntos de datos que coinciden y descarta el resto. |
| Descartar | Descarta los puntos de datos que coinciden. |
| Renombrar métrica | Cambia el nombre de la métrica. |
| Renombrar atributo | Cambia la clave de un atributo en los puntos de datos que coinciden. |
| Añadir atributo | Añade un atributo a los puntos de datos que coinciden. |
| Eliminar atributo | Quita un atributo, como uno con demasiados valores para ser útil. |
| Ocultar atributo | Sustituye el valor de un atributo por un marcador. |
| Muestra | Conserva un porcentaje de los puntos de datos que coinciden. |

Una regla actúa sobre cada punto de datos, o solo sobre los que coinciden con sus filtros. Un filtro compara el nombre de la métrica o un atributo con un valor o una expresión regular, o pregunta con **Coincide con el tipo de patrón** si contiene una dirección de correo electrónico, un número de tarjeta de crédito, un número de la Seguridad Social, un número de teléfono, una dirección IP, un código postal o una coordenada, encontrados como los encuentra una regla de depuración de registros o de trazas de ese **Tipo de patrón**, bajo la clave del atributo: un número de teléfono nacional solo bajo `user.phone` es uno de ellos, y también un código ZIP de EE. UU. solo bajo `address.zip`. Un atributo que contiene una lista o un mapa se lee como el texto JSON con el que se guarda, tanto con **Coincide con el tipo de patrón** como con una expresión regular, así que un número de teléfono enviado como número en `[{"system": "phone", "value": 2012345678}]` es uno de ellos. La regla **Ocultar atributo** que [Seguridad de datos](/docs/data-security/telemetry) crea para una dirección IP, una dirección de correo electrónico, un número de tarjeta, un número de teléfono, un número de la Seguridad Social, un código postal o una ubicación precisa en un atributo lo usa. Una regla de tipo Descartar, Eliminar atributo u Ocultar atributo, que oculta datos, también aplica su expresión regular a un valor leído como lo lee Seguridad de datos: con sus escapes de porcentaje decodificados, como un formulario escribe la cadena de consulta de una URL, con un signo más por cada espacio, con los dígitos de cada escritura leídos como dígitos ASCII, con los signos y separadores de ancho completo de un número y los otros tipos de guion entre sus dígitos leídos como caracteres ASCII, y con las letras de ancho completo leídas como caracteres ASCII. Las demás reglas comparan el valor tal como está escrito.

**Métricas → Ajustes → Reglas de grabación** calcula cada minuto métricas nuevas a partir de otras métricas. Consulte [Reglas de grabación de registros](/docs/telemetry/log-recording-rules) para ver cómo funcionan las reglas de grabación. Una regla lee un histograma, un histograma exponencial o un summary por sus mediciones, igual que un gráfico de la misma métrica: **Recuento** es cuántas hubo, **Promedio** es su suma dividida entre su número, y **Mínimo** y **Máximo** son la menor y la mayor de ellas, en la medida en que los puntos de datos las indican. Una regla creada mediante la API también puede registrar un percentil, `P50`, `P75`, `P90`, `P95` o `P99`, que se calcula a partir de los buckets o de los cuantiles de un summary.

## Solución de problemas

:::details El gráfico de un contador solo sube
Es un contador acumulativo. Active **Convertir a tasa por segundo** en los **Ajustes de visualización** de la consulta.
:::

:::details La lista dice que no se encontraron métricas
Borre primero su búsqueda y sus chips de filtro. Si la lista sigue vacía, todavía no ha llegado ninguna métrica a OneUptime: compare su configuración con la **Guía de configuración**.
:::

:::details Faltan las métricas de un servicio
Filtre el **Visor** por ese **Servicio** y amplíe el intervalo de tiempo. Si siguen faltando, puede que el ámbito de su rol deje fuera ese servicio: consulte [Telemetría](/docs/permissions/index#telemetría).
:::

## Próximos pasos

:::cards
- [Monitor de métricas](/docs/monitor/metrics-monitor): Recibir alertas cuando una métrica supere un umbral.
- [Crear un panel](/docs/dashboards/authoring): Poner sus gráficos uno junto a otro.
- [Sintaxis de búsqueda](/docs/telemetry/search-syntax): Todos los filtros que entiende el cuadro de búsqueda.
:::

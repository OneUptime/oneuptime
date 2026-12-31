# Consultar métricas con PromQL

PromQL es el lenguaje de consulta de Prometheus, y el que ya conoce la mayoría de quienes grafican métricas. OneUptime lee con él las métricas de tu proyecto: en la pestaña **PromQL** de la página Métricas, y a través de una API compatible con Prometheus a la que puede apuntar Grafana, o cualquier herramienta con una fuente de datos de Prometheus.

:::cards
- [Escribir una consulta](#escribir-una-consulta): Ejecutar PromQL en la página Métricas y ver un gráfico o una tabla.
- [Cómo se nombran las métricas](#cómo-se-nombran-las-métricas): Cómo se leen en PromQL los nombres y los atributos de OpenTelemetry.
- [Conectar Grafana](#conectar-grafana): Añadir OneUptime como fuente de datos de Prometheus.
- [Límites](#límites): Qué puede leer una consulta, y durante cuánto tiempo.
:::

## Cómo funciona

La pestaña PromQL y Grafana consultan la misma API. OneUptime comprueba que quien llama puede leer las métricas del proyecto, lee solo los servicios que puede leer y evalúa la consulta como lo hace Prometheus.

```mermaid title="De una consulta PromQL a tus métricas, y vuelta"
flowchart TB
    T["La pestaña PromQL,<br/>Grafana o curl"] --> A["/api/prometheus:<br/>comprueba quién pregunta"]
    A --> E["Evalúa la consulta<br/>como lo hace Prometheus"]
    E --> M["Lee las métricas del<br/>proyecto, solo servicios<br/>que quien llama puede leer"]
    M --> R["Responde en el<br/>formato de Prometheus"]
```

## Antes de empezar

- **Métricas que llegan.** Envíalas con [OpenTelemetry](/docs/telemetry/open-telemetry), o desde un agente como el [Colector OpenTelemetry en el host](/docs/telemetry/host-otel-collector).
- **Un rol que pueda leer métricas.** Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Visor, Administrador de telemetría, Miembro de telemetría o Visor de telemetría, o un rol personalizado con el permiso Read Metrics. Un rol limitado a algunos servicios solo lee sus métricas.
- **Para Grafana o un script: una clave de API del proyecto** con uno de esos roles o el permiso Read Metrics. Consulta [Crear una clave de API](/docs/api-reference/api-reference#crear-una-clave-de-api). En OneUptime Cloud, las claves de API requieren el plan **Growth**.

## Escribir una consulta

:::steps
### Abrir PromQL

Abre **Métricas** y haz clic en la pestaña **PromQL**.

### Escribir la consulta

Escríbela en el editor, elige un ejemplo en **Ejemplos** o empieza por **Añadir un nombre de métrica**, que enumera las métricas de tu proyecto tal como las nombra PromQL.

### Ejecutarla

Haz clic en **Ejecutar consulta** o pulsa Ctrl+Enter (⌘+Enter en un Mac). **Gráfico** dibuja la consulta a lo largo del intervalo de tiempo; **Tabla** muestra el valor de cada serie al final del intervalo.
:::

Algunas consultas para empezar:

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

Con una consulta que no se ejecuta, el editor muestra qué ha fallado y dónde: `rate(http_requests_total)`, por ejemplo, indica que la función necesita un rango como `[5m]`.

## Cuando una consulta no encuentra nada

Prometheus responde igual a un nombre de métrica mal escrito que a una hora tranquila: con nada. OneUptime dice cuál de las dos cosas es. El motivo aparece debajo de la consulta en la pestaña **PromQL**, en los ajustes de un [widget de panel](/docs/dashboards/data-sources) y en un [monitor de métricas](/docs/monitor/metrics-monitor), y en el propio widget, debajo de la línea que dice que no hay datos.

| Qué dice | Qué hacer |
| --- | --- |
| No hay ninguna métrica llamada `http_requsts_total`. ¿Querías decir `http_requests_total`? | Haz clic en el nombre que sugiere y ocupará el lugar del tuyo en la consulta. Si no sugiere ninguno, comprueba que la métrica se envía. |
| `http_requests_total` no tiene la etiqueta `staus_code`. Esta métrica tiene `status_code`, `method`. | Usa una etiqueta que la métrica tenga. Las más parecidas a la tuya van primero. |
| `http_requests_total` tiene datos en este intervalo de tiempo, pero ninguno con `method="PUT"`. | Comprueba el valor: la métrica tiene la etiqueta, pero nunca con este valor. |
| `http_requests_total` existe, pero no tiene datos en este intervalo de tiempo. | Mira un intervalo de tiempo más largo o comprueba qué envía la métrica. |
| `rate()` necesita al menos dos puntos de datos en su rango, y `http_requests_total` tiene menos en `[1m]`. Prueba con `[5m]`. | Usa el rango más largo. OpenTelemetry envía una métrica una vez por minuto si no se le indica otra cosa, así que `[1m]` suele contener un solo punto. |
| `histogram_quantile()` necesita la etiqueta `le`, y esta consulta la omite. | Conserva la etiqueta al agregar los buckets: `sum by (le) (...)`. |
| Las métricas y las etiquetas de esta consulta existen, pero no da ningún resultado en este intervalo de tiempo. | Los nombres son correctos. Mira el resto de la consulta: puede que una comparación como `> 0.5` no se cumpla en ninguna serie. |

- **Solo se dice lo que puedes leer.** Una métrica de un servicio que no puedes leer no existe para ti.
- **Un [panel público](/docs/dashboards/sharing) solo dice que no hay datos.** A sus visitantes no se les dice qué métricas y etiquetas tiene tu proyecto.
- **Grafana no muestra el motivo.** La API responde a un resultado vacío como lo hace Prometheus. Ejecuta la consulta en la pestaña **PromQL** para leer el motivo.

## Cómo se nombran las métricas

OneUptime almacena las métricas al estilo de OpenTelemetry. PromQL las lee con los nombres que les da la compatibilidad con OpenTelemetry integrada en Prometheus, así que una consulta escrita para Prometheus funciona aquí:

| En OneUptime | En PromQL |
| --- | --- |
| Un gauge `system.cpu.utilization`, en `1` | `system_cpu_utilization_ratio`, o `system_cpu_utilization` |
| Un gauge `system.memory.usage`, en `By` | `system_memory_usage_bytes`, o `system_memory_usage` |
| Un contador `http.requests` | `http_requests_total`, o `http_requests` |
| Un histograma `http.server.request.duration`, en `s` | `http_server_request_duration_seconds_bucket` (con `le`), `_count` y `_sum`, o los mismos sin `_seconds` |
| Un summary `rpc.latency` | `rpc_latency` (con `quantile`), `_count` y `_sum` |
| Un atributo `http.route` | La etiqueta `http_route` |
| Un atributo de recurso `service.name` | La etiqueta `resource_service_name`, y `job` |
| Un atributo de recurso `service.instance.id` | La etiqueta `resource_service_instance_id`, e `instance` |

- **Los puntos y los guiones se convierten en guiones bajos** en los nombres de métricas y de etiquetas. Para nombrar una métrica o una etiqueta exactamente como está almacenada, pon su nombre entre comillas, como hace Prometheus 3: `{"http.requests", "http.route"="/checkout"}`.
- **La unidad forma parte del nombre**, como la escriben Prometheus 3 y el OpenTelemetry Collector: `s` añade `_seconds`, `By` `_bytes`, `By/s` `_bytes_per_second` y `%` `_percent`; un gauge en `1` termina en `_ratio` y un contador en `_total`, y una unidad entre llaves, como `{request}`, no añade nada. El nombre sin su unidad también encuentra la métrica, y **Añadir un nombre de métrica** lista cada métrica con ella.
- **Los contadores delta se suman** desde el inicio del intervalo de tiempo de la consulta, así que `rate()` e `increase()` los leen como cualquier otro contador.
- **Los histogramas exponenciales** tienen `_count` y `_sum`, pero no buckets.
- **Una serie termina donde se marca como obsoleta**, como en Prometheus. Cuando el receptor de Prometheus de un colector envía un marcador de obsolescencia, porque una recopilación falló o la serie ha desaparecido, un selector no encuentra nada de la serie desde ese momento hasta su siguiente muestra. Su último valor no sigue valiendo durante los cinco minutos que un selector mira hacia atrás. Los rangos, `rate()` y las funciones `_over_time` solo leen las muestras.

## Conectar Grafana

:::steps
### Crear una clave de API

En OneUptime, abre **Ajustes del proyecto → Avanzado → Claves de API** y haz clic en **Crear Clave de API**. Dale a la clave un rol que pueda leer telemetría, o el permiso Read Metrics.

### Añadir una fuente de datos de Prometheus

En Grafana, abre **Connections → Data sources → Add data source** y elige **Prometheus**.

### Introducir la URL del servidor

Pon en **Prometheus server URL** tu dirección de OneUptime seguida de `/api/prometheus`. En OneUptime Cloud, es `https://oneuptime.com/api/prometheus`. La pestaña **PromQL** muestra la dirección de tu propio servidor, con un botón para copiarla.

### Enviar la clave de API

En **HTTP headers**, añade la cabecera `Authorization` con el valor `Bearer` seguido de un espacio y tu clave de API. La autenticación básica también funciona: cualquier nombre de usuario, con la clave de API como contraseña.

### Definir el intervalo de scrape

En **Interval behavior**, indica en **Scrape interval** cada cuánto se envían tus métricas: `60s` para los SDK de OpenTelemetry, si no les has indicado otra cosa. Grafana supone 15 segundos, así que allí `$__rate_interval` es de un minuto, y `rate()` encuentra muy pocos puntos de una métrica que se envía una vez por minuto.

### Guardar y probar

Haz clic en **Save & test**. Grafana ejecuta una consulta y dice que la fuente de datos funciona.
:::

Cualquier otro cliente de Prometheus funciona igual. Con curl:

```bash title="Consultar la API de Prometheus de OneUptime"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## La API

La API responde a las rutas de la API HTTP de Prometheus, con `GET` o `POST`, bajo `/api/prometheus`:

| Ruta | Qué responde |
| --- | --- |
| `/api/v1/query` | Una consulta en un instante (`time`, por defecto ahora). |
| `/api/v1/query_range` | Una consulta en cada `step` desde `start` hasta `end`. |
| `/api/v1/series` | Las series que selecciona `match[]`. |
| `/api/v1/labels` | Nombres de etiquetas, de las series que selecciona `match[]` o de todas las métricas. |
| `/api/v1/label/<name>/values` | Los valores de una etiqueta. `__name__` enumera los nombres de las métricas. |
| `/api/v1/metadata` | El tipo, la ayuda y la unidad de cada métrica. |

Los instantes se expresan en segundos Unix o en RFC 3339, las duraciones en segundos o como una duración del tipo `15s`, y las respuestas están en el formato de Prometheus. `/api/v1/status/buildinfo` responde como un servidor Prometheus 3; las reglas y las alertas están vacías, porque OneUptime alerta con [monitores](/docs/monitor/metrics-monitor).

Las respuestas se guardan unos segundos. Una consulta cuyo instante es ahora, o cuyo rango termina ahora, se calcula como mucho una vez cada 15 segundos y la comparten todos los que la hacen y pueden leer los mismos servicios; un rango de más de una hora se calcula como mucho cada 30 segundos, uno de más de un día cada 45 y uno de una semana o más cada 60. Así, quienes ven un panel comparten una respuesta, y su punto más reciente puede tener esa cantidad de segundos. Una consulta de un instante o rango anterior responde exactamente por el instante que pide. Una consulta respondida con una respuesta guardada cuenta para las 12 000 solicitudes por minuto, pero no para las 1200.

## Qué cubre PromQL

- **Selectores** con todos los comparadores (`=`, `!=`, `=~`, `!~`), rangos, `offset`, `@` (con `start()` y `end()`) y subconsultas.
- **Operadores**: aritméticos, de comparación (con `bool`), `and`, `or`, `unless`, y emparejamiento de vectores con `on`, `ignoring`, `group_left` y `group_right`.
- **Agregaciones**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` y `count_values`, con `by` o `without`.
- **Funciones**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, todas las funciones `*_over_time`, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, las funciones matemáticas y de fecha, y más.

Las funciones de histogramas nativos de Prometheus, como `histogram_count()`, no están disponibles: OneUptime almacena los histogramas con buckets, que leen `histogram_quantile()` y las series `_count` y `_sum`.

## Límites

Cada consulta está acotada, para que un panel con muchos gráficos no pueda sobrecargar OneUptime:

| Límite | Valor |
| --- | --- |
| Puntos en una serie de una consulta de rango | 11 000 |
| Muestras que una consulta puede leer y mantener en memoria | 5 000 000 |
| Puntos de métrica que puede leer un selector | 1 000 000 |
| Métricas, etiquetas o valores que puede contener una lista | 10 000 |
| Puntos de métrica con los que se forma una lista de etiquetas o valores, primero los más recientes | 10 000 000 o 2 GB |
| Tiempo que puede durar una lectura | 30 segundos |
| Tiempo que puede durar la evaluación | 30 segundos |
| Hasta dónde mira hacia atrás un selector para encontrar la última muestra de una serie | 5 minutos |
| El paso de una subconsulta, cuando la consulta lo omite | 1 minuto |
| Solicitudes que un proyecto puede enviar cada minuto | 12 000 |
| Solicitudes por minuto que no se responden con una respuesta guardada | 1200 |

## Solución de problemas

:::details Grafana dice que la fuente de datos no funciona
Comprueba que la URL termina en `/api/prometheus` y que la cabecera `Authorization` contiene `Bearer`, un espacio y la clave de API. Una clave sin un rol que pueda leer métricas se rechaza: dale uno en **Ajustes del proyecto → Avanzado → Claves de API**.
:::

:::details Una métrica del explorador no devuelve nada
Su nombre en PromQL tiene guiones bajos donde el nombre almacenado tiene puntos, y un histograma se lee a través de `_bucket`, `_count` o `_sum`. **Añadir un nombre de métrica** en la pestaña PromQL enumera cada nombre tal como lo escribe PromQL.
:::

:::details "The query reads more than 1,000,000 metric points"
La consulta pide más de lo que puede abarcar una lectura. Añade comparadores de etiquetas, acorta el intervalo de tiempo o usa un paso mayor.
:::

:::details "This project sent more queries this minute than OneUptime answers."
Los paneles, Grafana y los scripts del proyecto enviaron juntos en este minuto más de 1200 solicitudes que no se respondieron con una respuesta guardada, o más de 12 000 en total. Los paneles vuelven a cargar en el minuto siguiente; actualiza los paneles con menos frecuencia para quedarte por debajo.
:::

## Próximos pasos

:::cards
- [Explorador de métricas](/docs/telemetry/metrics-explorer): Graficar métricas sin escribir una consulta.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Recibir alertas sobre una métrica o una expresión PromQL, con un incidente por serie.
- [Fuentes de datos externas](/docs/dashboards/data-sources): Graficar PromQL en tus paneles, sobre las métricas de este proyecto o un Prometheus externo.
- [LogQL](/docs/telemetry/logql): Consultar registros con LogQL, también desde la fuente de datos Loki de Grafana.
:::

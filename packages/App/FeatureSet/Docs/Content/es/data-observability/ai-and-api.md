# OneUptime AI y la API

OneUptime AI conoce tus datos: investiga una alerta de datos a partir de quienes escriben en la tabla, de sus ejecuciones y de su linaje, responde si una tabla está actualizada y a partir de qué se construye allí donde se le pregunte y escribe una comprobación a partir de una regla dicha en una frase. Todo lo que muestra Observabilidad de datos está también a disposición de tus propias herramientas, a través de sus endpoints, sus métricas y el servidor MCP.

## OneUptime AI

- **Investigaciones de alertas de datos.** Cuando OneUptime AI investiga una alerta sobre una tabla, un pipeline o una base de datos, parte de lo que tiene al lado: la frescura y las alertas abiertas de la tabla, la alerta de la que es consecuencia, las ejecuciones de los pipelines que escriben en ella desde el día anterior (una ejecución fallida con su error, o la ejecución que nunca llegó), los servicios que escriben en ella con sus escrituras fallidas, despliegues y otros cambios, su linaje (las tablas a partir de las que se construye y las tablas que se construyen a partir de ella, primero las que tienen un problema, dónde está en él la alerta de la que es consecuencia y en qué tablas están las alertas que causó) y las columnas que cambiaron. Para una alerta de una comprobación sobre una sola columna, también sigue esa columna a lo largo del linaje: las columnas de origen a partir de las que se construye y las columnas de destino que se construyen a partir de ella, tabla por tabla, tal como las nombran las fuentes del linaje. Nombra la ejecución, el despliegue o la tabla de origen que hay detrás de la alerta. Todos los que pueden ver la alerta leen su informe, así que solo lee lo que todos ellos pueden leer: donde un rol lee tablas o pipelines solo según **Propietarios** o **Etiquetas**, ninguno de los que estos apartan, además de la propia tabla o el propio pipeline de la alerta. Nunca nombra ni cuenta ningún otro, ni en lo que toma como punto de partida ni en lo que consulta por el camino. Consulta [AI SRE](/docs/ai/ai-sre).
- **¿Está actualizada esta tabla?** Pregunta en [Preguntar a la IA](/docs/ai/ask-ai), Slack o Microsoft Teams: «¿está actualizada la tabla orders?». La respuesta da la frescura de la tabla según su propio ritmo, cuándo cambió por última vez, sus alertas abiertas, las últimas ejecuciones de quienes escriben en ella y los productos de datos de los que forma parte. Un nombre que comparten varias bases de datos se responde para cada una, para que a nadie se le diga que la tabla equivocada está actualizada.
- **¿A partir de qué se construye esta tabla?** Pregunta «¿qué alimenta la tabla revenue?» o «¿qué se rompe si raw.orders deja de cargarse?». La respuesta sigue el linaje de la tabla tres pasos en cada dirección, o hasta cinco si se pide, y pone primero lo que falla: las tablas de origen y de destino que van con retraso, se eliminaron, tienen alertas abiertas o cuyo pipeline falló en su última ejecución, primero las más cercanas, cada una con cuántos pasos la separan y las tablas que hay entre medias. Después vienen las demás, los pipelines que cargan sus orígenes desde fuera de lo que OneUptime vigila y los paneles de BI construidos sobre ella. Las alertas abiertas se cuentan, nunca se nombran, y solo las que puede ver la persona que pregunta. Cuenta una sola vez cada tabla más allá de lo que dice, por muchas tablas mencionadas que tenga al lado. Abierto en la página de una tabla, Preguntar a la IA sabe qué tabla es «esta tabla» y pregunta por esa, aunque varias bases de datos tengan una tabla con ese nombre. Como toda vista del linaje, solo habla de las tablas y canalizaciones que puede leer quien pregunta.
- **Una comprobación a partir de una frase.** En la pestaña **Comprobaciones** de una tabla, **Escribir una comprobación a partir de una frase** convierte una regla en una comprobación de SQL personalizado en el SQL de tu motor. Consulta [Comprobaciones y conciliaciones](/docs/data-observability/checks).

- **Deriva lenta.** Las filas de una tabla, o el valor de una comprobación, que se mueven una quinta parte o más en una semana, con demasiada lentitud para cualquier alerta, llegan a AI Insights como un «mira aquí». No avisa a nadie.
- **Datos obsoletos detrás de apps de IA.** Un servicio que llama a un modelo y lee una tabla es el consumidor de IA de esa tabla. Cuando esa tabla se retrasa, la página **Conversaciones** del producto de IA lo dice: una app que responde con datos antiguos no muestra nada raro en sus propias trazas.

Cada una de estas funciones necesita que OneUptime AI esté activado para el proyecto, y actúa con los permisos de la persona que pregunta.

## Agentes de IA y el servidor MCP

Los agentes de IA deberían comprobar que los datos están actualizados antes de usarlos, y qué se construye a partir de una tabla antes de cambiarla. El [servidor MCP](/docs/ai/mcp-server) tiene herramientas de solo lectura para ambas cosas:

| Herramienta | Qué responde |
| --- | --- |
| `get_data_table_freshness` | Si una tabla vigilada está actualizada, cuándo cambió por última vez, sus alertas abiertas, las últimas ejecuciones de quienes escriben en ella y sus productos de datos. Indica `table` como `schema.table`, solo el nombre de la tabla o su ID |
| `get_data_table_lineage` | A partir de qué se construye una tabla vigilada y qué se construye a partir de ella, tres pasos en cada dirección o hasta cinco: primero las tablas con un problema, las más cercanas primero, luego las demás, los pipelines que cargan sus orígenes desde fuera y los paneles de BI construidos sobre ella. Indica `table` como para su frescura, y `depth` de 1 a 5 |

Ambas funcionan con un inicio de sesión de solo lectura y responden como la persona o la clave de API que inició sesión.

## Endpoints

| Endpoint | Para qué sirve | Firmado con |
| --- | --- | --- |
| `POST /telemetry/openlineage/api/v1/lineage` | Eventos de OpenLineage de Airflow, Dagster, Spark, dbt o Flink | Una clave de ingesta de telemetría |
| `POST /telemetry/dbt/v1/artifacts` | El `manifest` y los `run_results` de un build de dbt | Una clave de ingesta de telemetría |
| `POST /telemetry/fivetran/v1/webhook/<ingestion key ID>` | Los webhooks de sincronización de Fivetran | La clave de ingesta, como secreto de firma de Fivetran |
| `POST /telemetry/airbyte/v1/webhook/<ingestion key>` | Los webhooks de sincronización de Airbyte | La clave de ingesta en la URL |
| `POST /api/data-observability/tables/freshness` | La frescura de una tabla, tal como la responde la herramienta MCP, con `{ "table": "public.orders" }` | Una clave de API |
| `POST /api/data-observability/tables/lineage` | El linaje de una tabla unos pasos en cada dirección, con el estado de cada tabla, tal como lo dibuja su pestaña **Linaje**, con `{ "dataAssetId": "<table ID>", "depth": 3 }`, y con `"withColumns": true` las columnas que lleva cada flecha | Una clave de API |
| `POST /api/data-observability/tables/lineage/answer` | El linaje de una tabla contado en palabras, primero las tablas con un problema, tal como lo responde la herramienta MCP, con `{ "table": "public.orders", "depth": 3 }` | Una clave de API |
| `POST /api/data-observability/pipelines/lineage` | Las tablas que un pipeline lee y escribe, con el estado de cada una, tal como las dibuja su página, con `{ "dataPipelineId": "<pipeline ID>", "depth": 1 }`, y `"withColumns": true` para las columnas que movieron sus ejecuciones | Una clave de API |
| `POST /api/data-observability/circuit-breaker` | Si una canalización debe ejecutarse, según las tablas que lee: `go`, o `stop` con cada comprobación fallando y cada tabla con retraso, con `{ "pipeline": "airflow://prod/orders_daily" }` o `{ "tables": ["public.orders"] }`, y `"failWithStatusCode": true` para que una detención responda HTTP 412 | Una clave de API |
| `POST /api/data-observability/pipelines/<pipeline ID>/circuit-breaker` | Cómo está el disyuntor de una canalización, como lo muestra su página **Disyuntor**: cuándo se le preguntó por última vez, y desde cuándo y por qué detuvo la canalización | Una clave de API |
| `POST /api/data-observability/alerts/<alert ID>/lineage` | El linaje de una alerta de datos, tal como lo dibuja su página, con el camino hasta la alerta que la causó y hasta las alertas que causó, y para una alerta de una comprobación sobre una sola columna, su `column` y las columnas que lleva cada flecha | Una clave de API |
| `POST /api/data-observability/lineage/expand` | Las siguientes tablas que una tarjeta de un diagrama de linaje no dibuja, tal como las dibuja seleccionar su número: la tarjeta como `nodeId` con su `side`, y lo dibujado como `focusNodeId`, `tables` y `dataDashboardIds` | Una clave de API |
| `POST /api/data-observability/lineage/map` | El mapa de linaje del proyecto, tal como lo dibuja la página **Mapa de linaje**: los servicios, tablas, canalizaciones y paneles que escriben y leen tus datos, los conjuntos de datos y orígenes de datos de Power BI detrás de un informe que no se basa en ninguna tabla vigilada, y las flechas entre ellos, los vistos más recientemente primero; envía `{ "dataStoreId": "<database ID>" }` o `{ "search": "orders" }` para empezar en una base de datos o en una búsqueda de todo el proyecto; y cada herramienta de BI cuyos paneles no se basan en ninguna tabla vigilada, con el motivo (`biToolsOffTables`) | Una clave de API |
| `POST /api/data-observability/checks/apply` | Hacer que las comprobaciones del proyecto coincidan con un archivo, como lo hace `oneuptime data-checks apply`, con `{ "manifest": "...", "isDryRun": true, "shouldPrune": false }` | Una clave de API |
| `GET /api/data-observability/data-products/<data product ID>/badge?token=<badge token>` | La insignia «data as of» de un producto de datos | El token propio de la insignia |

Las tablas, comprobaciones, conciliaciones, pipelines, productos de datos, conexiones de BI y trabajos del almacén de datos son también recursos normales de la [API](/docs/api-reference/api-reference), que se leen y modifican con una clave de API que tenga los permisos correspondientes, y del servidor MCP y de los flujos de trabajo. Guardar allí una comprobación, una conciliación o un producto de datos crea también lo que le corresponde, igual que al guardarlo en el panel: un monitor, las dos comprobaciones de una conciliación, el SLO de un producto de datos, con los permisos de quien lo guarda. Una conexión de Power BI con **Alert on Failed Refreshes** activado recibe su monitor de la misma manera. Si algo no se puede crear, el registro se guarda igualmente: la respuesta lleva el motivo en la cabecera `X-OneUptime-Write-Warning`, y un flujo de trabajo lo escribe en su registro.

## Workflows

**Comprobación de datos**, **Canalización**, **Producto de datos** y **Conciliación** son desencadenantes de workflows, cada uno con **Al crear**, **Al actualizar**, **Al crear o actualizar** y **Al eliminar**. Elígelos en el panel **Añadir desencadenante**, en **Recursos de OneUptime**.

- **Comprobación de datos → Al actualizar**, con **Salud** en **Campos que vigilar**, se ejecuta cuando una comprobación empieza a fallar, ya no puede ejecutarse o vuelve a cumplirse.
- **Canalización → Al actualizar**, con **Situación de la última ejecución** en **Campos que vigilar**, se ejecuta cuando empieza una ejecución y cuando termina. Vigila **Disyuntor detenido el** para saber que el disyuntor ha detenido el pipeline, o que deja que vuelva a ejecutarse.
- **Producto de datos → Al actualizar**, con **Estado** en **Campos que vigilar**, se ejecuta cuando un producto de datos va con retraso, o vuelve a estar a tiempo.
- **Conciliación → Al actualizar**, con **Estado** en **Campos que vigilar**, se ejecuta cuando dos tablas se desvían, o vuelven a coincidir.

OneUptime revisa tus datos una y otra vez. Lo que cambia en cada ejecución inicia solo un workflow que vigila justo ese campo: cuándo se ejecutó una comprobación por última vez, qué leyó y cómo fue, la situación, el número, las horas y la duración de las ejecuciones de un pipeline, qué antigüedad tienen los datos de un producto de datos y cuándo se comprobó por última vez, y los valores que comparó una conciliación. Un workflow sin **Campos que vigilar** se ejecuta con cualquier otro cambio, y cuando una ejecución de un pipeline falla después de una que se completó, o se completa después de una que falló.

Consulta [Desencadenantes de workflows](/docs/workflows/triggers) para ver los campos que pasa cada desencadenante.

## Métricas

Cada número que guarda Observabilidad de datos es una métrica que puedes graficar, poner en un panel o usar para crear alertas: `oneuptime.data.table.*` para cada tabla, `oneuptime.data.check.value` para cada comprobación, `oneuptime.data.reconciliation.*` para cada conciliación, `oneuptime.data.pipeline.*` para cada pipeline y `oneuptime.data.product.*` para cada producto de datos. Son datos operativos propios de OneUptime y no se facturan como telemetría.

## Próximos pasos

:::cards
- [Servidor MCP](/docs/ai/mcp-server): Conecta un agente de IA a OneUptime.
- [Observabilidad de datos](/docs/data-observability/index): Vuelve a la vista general.
:::

# Monitor de métricas

Un monitor de métricas consulta las métricas que tus aplicaciones y tu infraestructura envían a OneUptime, las combina con fórmulas cuando necesitas una proporción o un total, y compara el resultado con tus criterios a lo largo de un intervalo de tiempo móvil. Úsalo para tasas de solicitudes, proporciones de errores, profundidad de colas, CPU, memoria y disco (cualquier serie numérica), con una alerta por host o por contenedor cuando lo agrupas.

:::cards
- [Crear el monitor](#crear-un-monitor-de-métricas): Consultas, fórmulas, un intervalo de tiempo y criterios.
- [Cómo se evalúa](#cómo-se-evalúa): Puntos de datos, fórmulas y la agregación de los criterios.
- [Ejemplo práctico](#ejemplo-práctico-una-cola-que-crece): Los mismos datos con cada agregación.
- [Alertas por serie](#alertas-por-serie-group-by): Una alerta por host, contenedor o punto de montaje.
:::

## Cómo funciona

```mermaid title="De las consultas de métricas a un estado, cada minuto"
flowchart TB
    Src["Aplicaciones y hosts"] -->|OpenTelemetry| Store[("Métricas en OneUptime")]
    Store --> Query["Consultas a, b<br/>un punto de datos por intervalo"]
    Query --> Formula["Fórmulas, como a / b * 100"]
    Formula --> Reduce["Agregación del criterio<br/>Promedio, Máximo, Any Value"]
    Reduce --> Check{"¿Se cumple la condición?"}
    Check -->|Sí| Act["Cambiar el estado,<br/>alerta o incidente"]
```

Cada minuto, OneUptime ejecuta cada consulta de métricas del monitor sobre su intervalo de tiempo. Una consulta devuelve un punto de datos por intervalo, y las fórmulas combinan las consultas intervalo a intervalo. Después, cada criterio reduce los puntos de datos de la consulta o la fórmula que comprueba (a su promedio, a su máximo o a una prueba de cada punto) y compara el resultado con su umbral.

## Antes de empezar

- Tus aplicaciones o tu infraestructura envían métricas a OneUptime mediante OpenTelemetry. Consulta [OpenTelemetry](/docs/telemetry/open-telemetry).
- Conoce el nombre de la métrica y los atributos por los que quieres filtrar o agrupar. Las listas **Métrica** y **Agrupar por** solo ofrecen nombres y atributos que OneUptime ha recibido.

## Crear un monitor de métricas

:::steps
### Empezar un monitor nuevo

Ve a **Monitores** y haz clic en **Crear monitor**. O, en el explorador de métricas, crea el gráfico que quieres vigilar y haz clic en **Crear monitor a partir de esta vista**: el nuevo monitor empieza con sus consultas.

### Elegir Metrics

En **Tipo de monitor**, haz clic en **Más tipos de monitor** y elige **Métricas** en **Telemetría**, o escribe `metrics` en el cuadro de búsqueda. Escribe un **Nombre** y haz clic en **Siguiente**.

### Añadir las consultas de métricas

En **Métrica que vigilar**, elige una **Métrica** y cómo **Agregar por** ella. Abre **Filtros y agrupación** para filtrar por atributos o para **Agrupar por** uno de ellos. Haz clic en **Añadir métrica** para otra consulta, o en **Añadir fórmula** para combinarlas. El gráfico bajo las consultas muestra las últimas horas, con el valor de la regla como una línea roja, para que veas los valores que comprobará la regla.

### Decir cuándo alertar

En **Cuándo alertar**, elige en **Medido como** cómo se mide la métrica, una **Ventana de tiempo**, una **Condición** y un **Valor**. Cuando el paso tiene más de una consulta o fórmula, elige también la **Métrica** que lee la regla. La frase de debajo repite la regla con palabras sencillas.

### Elegir qué pasa

En **Qué pasa**, elige **Crear una alerta**, **Declarar un incidente** o **Ambos**, y dale un título y una gravedad. Mientras la regla coincide, el monitor muestra el estado indicado en **Más campos**; cuando deja de coincidir, el monitor vuelve a su estado predeterminado y la alerta o el incidente se resuelve solo.

### Crear el monitor

Haz clic en **Crear monitor**. El monitor se abre en su página **Vista general**, y su primera evaluación se ejecuta en menos de un minuto. La tarjeta de la parte superior de la página muestra lo que comprueba el monitor, tal como lo lee, durante las últimas tres horas: el valor de cada criterio es una línea sobre la consulta o fórmula que compara, con el lado que alerta sombreado, y los cambios de estado del monitor y los incidentes y alertas que abre están marcados en la línea de tiempo, para que veas lo cerca que está la métrica de alertar. Elige otro intervalo de tiempo, arrastra sobre un gráfico para acercarlo o cambia y añade métricas ahí mismo; un valor sobre una suma o un recuento se dibuja en los intervalos cuyos puntos duran un minuto, tal como los cuenta el monitor.
:::

## Qué consulta

### Consultas de métricas

| Campo | Qué hace | Predeterminado |
| --- | --- | --- |
| **Métrica** | La métrica que se consulta. | Obligatorio |
| **Agregar por** | Cómo se combinan los valores de cada intervalo de tiempo en un punto de datos: Prom., Suma, Mín., Máx., Recuento o un percentil (P50, P75, P90, P95 o P99). | Prom. |
| **Filtrar por atributos** (en **Filtros y agrupación**) | Solo las series cuyos atributos cumplen estas condiciones. | Sin filtro |
| **Agrupar por** (en **Filtros y agrupación**) | Una serie por cada valor único de estos atributos; consulta [Alertas por serie](#alertas-por-serie-group-by). | Una sola serie |

Cada consulta y cada fórmula recibe una variable (`a`, `b`, `c`, etc.) en el orden en que las añades. Un criterio nombra con esa variable la consulta o la fórmula que compara, y no se guarda si el monitor no tiene ninguna con ese nombre. Un monitor guardado antes de que OneUptime lo comprobara puede tener todavía un criterio así: se evalúa con la primera consulta en su lugar, y la página del monitor y el registro de sus comprobaciones lo dicen hasta que elijas otra.

### Fórmulas

Una fórmula combina variables de consulta con `+`, `-`, `*`, `/`, `%`, `^` y paréntesis, intervalo a intervalo. Puedes escribir las variables con o sin un `$` delante:

- `a / b * 100`: la parte de `b` que es `a`, como porcentaje
- `a + b`: dos métricas sumadas
- `a - b`: la diferencia entre ellas

### Ventana de tiempo móvil

La **Ventana de tiempo** de **Cuándo alertar** define hasta dónde mira atrás cada evaluación: **Último minuto**, **Últimos 5 minutos**, **Últimos 10 minutos**, **Últimos 15 minutos**, **Últimos 30 minutos**, **Última hora**, **Últimas 2 horas**, **Últimas 3 horas**, **Últimas 6 horas**, **Últimas 12 horas**, **Últimas 24 horas**, **Últimos 2 días**, **Últimos 3 días**, **Últimos 7 días**, **Últimos 14 días**, **Últimos 30 días**, **Últimos 60 días**, **Últimos 90 días**, **Últimos 180 días** o **Últimos 365 días**.

Cuanto más larga es la ventana, más ancho es cada tramo de tiempo, así que un punto de datos representa más tiempo:

| Ventana de tiempo | Un punto de datos por |
| --- | --- |
| De Último minuto a Últimas 3 horas | minuto |
| Últimas 6 horas, Últimas 12 horas | 5 minutos |
| Últimas 24 horas | 15 minutos |
| Últimos 2 días, Últimos 3 días | 30 minutos |
| Últimos 7 días | hora |
| Últimos 14 días, Últimos 30 días | día |
| De Últimos 60 días a Últimos 180 días | semana |
| Últimos 365 días | mes |

## Cómo se evalúa

- **Cada minuto.** Un monitor de métricas no lo comprueban sondas, así que no tiene intervalo que configurar ni página **Sondas e intervalo**.
- **Primero las consultas, luego las fórmulas.** Cada consulta devuelve un punto de datos por tramo de tiempo del intervalo, según su **Agregar por**. Las fórmulas se calculan para cada tramo a partir de los puntos de datos de las consultas. Una consulta que cuenta lo que ocurrió, la suma o el recuento de un contador o un histograma, cuenta 0 en un tramo en el que no tiene ningún punto de datos, una vez que el tramo lleva un minuto terminado, así que una proporción de fallos es del 0% donde nada falló. Un indicador, un promedio o un percentil sin punto de datos es desconocido, y la fórmula omite ese tramo.
- **Después, la medida de la regla.** La regla reduce los puntos de datos de su métrica a lo que compara con su valor, según dice **Medido como**:

| Medido como | En los criterios propios | La condición se comprueba con… |
| --- | --- | --- |
| La media | Promedio | el promedio de los puntos de datos |
| La suma | Suma | la suma de los puntos de datos |
| El valor más alto | Maximum Value | el punto de datos más alto |
| El valor más bajo | Minimum Value | el punto de datos más bajo |
| Cada valor (toda la ventana) | All Values | cada punto de datos: todos deben cumplir la condición y cubrir todo el intervalo de tiempo |
| Algún valor (en cualquier momento) | Any Value | cada punto de datos: basta con que uno la cumpla |

- **Criterios de arriba abajo.** En un monitor sin Group By decide el primer criterio que coincide, así que pon primero el más grave. Un monitor agrupado comprueba todos los criterios para cada serie; consulta [La evaluación de los criterios es distinta](#la-evaluación-de-los-criterios-es-distinta).
- **Sin datos no es cero.** Cuando la consulta no devuelve puntos de datos en el intervalo, la regla hace lo que dice **Si no hay datos**, en **Más campos** de **Cuándo alertar**: **Nada** (el predeterminado: la regla no coincide), **Contar como cero** o **Alertar, como si coincidiera**. El promedio y los percentiles de un histograma no tienen ningún punto de datos mientras no se mide nada: un servicio sin solicitudes no tiene tiempo de respuesta.
- **Una serie que termina equivale a no tener datos.** Cuando el receptor de Prometheus de un colector ya no puede leer una serie, porque su recopilación falló o la serie ha desaparecido, envía un marcador de obsolescencia: un punto de datos sin valor. La serie termina ahí. Un marcador nunca es un valor de 0: un tramo que solo contiene marcadores no tiene ningún punto de datos, y un marcador junto a valores reales no cambia ninguno de ellos. Por eso, una recopilación fallida nunca dispara una regla que alerta por debajo de un umbral, y una regla que alerta ante el silencio se dispara en cuanto el intervalo de tiempo no contiene nada más que marcadores.
- **Cada valor necesita todo el intervalo de tiempo.** Una serie cumple una regla medida como **Cada valor (toda la ventana)** solo cuando sus puntos de datos cubren el intervalo de tiempo, desde su inicio hasta ahora, sin un hueco de más de un punto de datos ausente. Los datos que siguen llegando con retraso (los de CloudWatch, o los de un colector cuyo reloj va atrasado) cuentan hasta donde llegan, y la alerta o el incidente indica con cuánto retraso llegan. Un host, un contenedor o un deployment que acaba de empezar a enviar datos, o que estuvo en silencio un tiempo, espera hasta tener datos de todo un intervalo de tiempo, y el registro de evaluación indica cuánto lleva: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Una serie cuya alerta o incidente ya está abierto se juzga solo por sus puntos de datos, así que un hueco corto en sus datos no lo resuelve. Si la métrica envía datos con menos frecuencia de lo que dura el intervalo de tiempo, un único punto de datos cuenta para todo el intervalo cuando ya tiene unos minutos; para juzgar cuánto dura un valor, el intervalo de tiempo debe abarcar al menos dos intervalos de envío.
- **La caída del propio OneUptime no es silencio.** Mientras el intervalo de tiempo contenga un periodo en el que OneUptime no recibía datos (se estaba reiniciando, actualizando o poniéndose al día), la comprobación espera: el estado no cambia y no se abre ni se resuelve ningún incidente ni alerta, diga lo que diga **Si no hay datos**. Consulta [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).
- **Una comprobación tiene límites.** Un monitor puede tener hasta 50 consultas y 50 fórmulas, una consulta hasta 50 filtros por atributos, y un filtro puede buscar un texto de hasta 2000 caracteres. Las consultas de una comprobación disponen juntas de cuatro minutos y medio, y lo que encuentran puede ocupar hasta 384 MB de memoria: por lo general suficiente para dos consultas de 100.000 puntos de datos cada una con una fórmula de ambas. Un monitor que supera uno de estos límites no se juzga: no abre ni resuelve nada, y sus registros dicen qué límite es. Si eso dura una hora, se avisa una vez a los propietarios del monitor. Entonces filtra las consultas, agrupa por menos atributos o repártelas entre más monitores. En un servidor autoalojado, `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` en los [ajustes](/docs/self-hosted/settings-reference) permite más memoria a una comprobación.

## Criterios

Estos monitores evalúan siempre el **Valor de la métrica**: el valor agregado de la consulta de métricas o la fórmula configurada. **Cuándo alertar** configura un criterio a partir de **Medido como**, **Ventana de tiempo**, **Condición** y **Valor**. Cuando la métrica tiene unidad, elige la unidad del valor a su lado. Su **Condición** es **Por encima de**, **Igual o por encima de**, **Por debajo de**, **Igual o por debajo de**, **Exactamente**, **Distinto de**, **Inusualmente alto**, **Inusualmente bajo**, **Inusualmente alto o bajo**, **Previsto por encima de** o **Previsto por debajo de**. Para varios criterios, como franjas de gravedad, haz clic en **Editar como criterios propios** en **Más campos** de **Qué pasa**: cada criterio tiene allí una **Métrica**, una **Agregación**, una **Condición** y un **Umbral**.

| Condición | Coincide cuando el valor está… |
| --- | --- |
| **Mayor que** | por encima del umbral |
| **Mayor o igual que** | en el umbral o por encima |
| **Menor que** | por debajo del umbral |
| **Menor o igual que** | en el umbral o por debajo |
| **Igual a** | exactamente en el umbral |
| **Distinto de** | por encima o por debajo del umbral |
| **Anómalamente alto** | por encima del rango esperado para esta hora de la semana |
| **Anómalamente bajo** | por debajo de ese rango |
| **Anómalo** | fuera de ese rango, en cualquier sentido |
| **Previsto por encima de** | va camino de superar el umbral: su tendencia lo supera al final de **Plazo** |
| **Previsto por debajo de** | va camino de bajar del umbral, al final de **Plazo** |
| **Sin datos** | ausente: la consulta no envió nada en la ventana |
| **Con datos** | presente: la consulta envió algo en la ventana |

Las condiciones de anomalía no tienen umbral. En su lugar, **Cuándo alertar** muestra **Sensibilidad** (Baja, Media, la predeterminada, o Alta), y los criterios propios también una **Ventana de referencia** (14 días, la predeterminada, 28, 60 o 90), y cada punto de datos se compara con la misma hora de la semana en días anteriores, hasta donde llega esa ventana. Lo que ocurre ahora nunca forma parte de esa comparación, así que un cambio que perdura sigue alertando hasta que, una semana después, ha entrado en esos días anteriores. Hasta que esa hora de la semana tenga dos semanas de historial, el criterio sigue aprendiendo y no genera alertas.

Las condiciones de previsión comparan hacia dónde se dirige la métrica con el umbral, así que un disco que se llena un poco cada día alerta días antes de llenarse. Cada comprobación traza una línea recta a través de los puntos de datos de cada serie en la **Ventana de tiempo** y la prolonga tanto como indica **Plazo**, de 1 hora a 30 días: una semana si no lo cambias. El criterio coincide cuando esa línea ha cruzado el umbral al final de ese plazo, y su incidente dice hacia dónde va la métrica y cuándo cruza el umbral. Elige una ventana larga, como **Últimos 7 días**, para que la línea siga cómo crece la métrica y no sus altibajos diarios. Una serie se prevé cuando sus datos cubren la mitad de la ventana, y deja de preverse cuando sus datos dejan de llegar. Para recibir un aviso antes de que un sistema de archivos se llene, vigila `system.filesystem.utilization` con Max, agrupado por host y punto de montaje, y alerta cuando se prevea que supere el 90 % en un plazo de 7 días.

Con qué se compara un punto de datos depende de la consulta:

- **Sus servicios.** Un monitor que nombra servicios se compara solo con esos servicios. Uno que no nombra ninguno se compara con todos los servicios que informan la métrica.
- **Un promedio, mínimo, máximo o percentil de una métrica simple** se compara con las muestras de la métrica, hasta donde llega la **Ventana de referencia**.
- **Una suma o un recuento, y cualquier consulta sobre un histograma,** se compara con los propios puntos de datos de la consulta, igual que un percentil de la métrica `_bucket` de un histograma de Prometheus. Estos puntos se conservan tanto como tus métricas, así que la comparación no llega más atrás: 15 días, salvo que lo hayas cambiado.
- **Una consulta filtrada o agrupada por un atributo** se compara con sus propios puntos de datos, cada serie con los suyos, de modo que un host se juzga por lo que hace ese host. Estos llegan tan atrás como se conserven tus métricas. Si es menos de dos semanas, una media, un mínimo, un máximo o un percentil se compara en su lugar con todas las series de sus servicios, lo que solo nota un cambio lo bastante grande como para salir del rango de todas ellas, y una suma, un recuento o una consulta sobre un histograma sigue aprendiendo. Un percentil de un histograma, salvo el de una métrica `_bucket` de Prometheus, siempre sigue aprendiendo. Un monitor dividido en más de 5.000 series se trata como si tus métricas se conservaran menos de dos semanas.

Una suma o un recuento solo cuenta como bajo en un punto de datos completo con otro completo después, porque los más recientes aún se están llenando. Por eso una ventana de un minuto solo puede encontrar uno alto.

Un monitor de métricas creado en Crear monitor empieza con una regla sobre su primera consulta: **La media** en **Últimos 5 minutos**, **Por encima de** el **Valor** que indiques, y **Crear una alerta**.

Un monitor de métricas nuevo creado mediante la API o Terraform solo tiene los criterios que usted le dé. Sin ninguno nunca se evalúa y se queda en el estado en el que empezó. Estos dos sobre su primera consulta son un comienzo, ambos con la agregación **Cualquier valor**:

| Criterio | Condición | Efecto |
| --- | --- | --- |
| Comprobar si … está sin conexión | **Igual a** `0` | Pone el monitor fuera de línea y declara un incidente que se resuelve solo |
| Comprobar si … está en línea | **Mayor que** `0` | Pone el monitor en línea |

> [!NOTE]
> El criterio de fuera de línea se dispara con un valor informado de 0, no con el silencio. Para alertar cuando una métrica deja de llegar, pon su **Si no hay datos** en **Disparador**.

## Ejemplo práctico: una cola que crece

Quieres un incidente cuando la cola de checkout se mantiene profunda. La consulta `a` es el gauge `checkout.queue.depth`, con **Agregar por** Máx., y la **Ventana de tiempo** es **Últimos 5 minutos**. Una evaluación ve estos cinco puntos de datos de un minuto:

| Minuto | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1500 | 1620 | 1100 |

Una regla **Por encima de** `1000` da una respuesta distinta para cada opción de **Medido como**:

| Medido como | Comparado con 1000 | ¿Coincide? |
| --- | --- | --- |
| La media | 1168 | Sí |
| La suma | 5840 | Sí |
| El valor más alto | 1620 | Sí |
| El valor más bajo | 640 | No |
| Cada valor (toda la ventana) | 640, 980, 1500, 1620, 1100 | No: dos puntos no superan 1000 |
| Algún valor (en cualquier momento) | 640, 980, 1500, 1620, 1100 | Sí: 1500 lo supera |

**La media** avisa ante un atasco sostenido e ignora un minuto profundo aislado; **Cada valor (toda la ventana)** espera a que cada minuto del intervalo sea profundo; **Algún valor (en cualquier momento)** avisa en el primer minuto profundo.

## Alertas por serie (Group By)

**Agrupar por** en una consulta de métricas divide esa consulta en una serie por cada valor único de atributo (una por host, una por contenedor, una por punto de montaje), y un monitor con Group By evalúa cada serie de forma independiente. Ese único ajuste marca la diferencia entre «la flota no está bien» y «`prod-db-01` no está bien».

### Una alerta por grupo

Con Group By en `host.name`, un monitor de uso de disco que vigila cincuenta hosts lanza **una alerta (o un incidente) por cada host que supera el umbral**. El host A que se llena abre su propia alerta; el host B que se llena diez minutos después abre una segunda alerta, independiente, junto a ella.

Sin Group By, el mismo monitor es un único escalar: la consulta reduce todos los hosts a un solo número y el monitor lanza **una sola alerta para todo el monitor**. Mientras esa alerta está abierta, un segundo host que supera el umbral no produce nada (el monitor ya está alertando, así que no hay nada nuevo que lanzar) y el ingeniero de guardia nunca se entera del host B. **Definir Group By es la forma de obtener alertas por host.** Si quieres que te avisen por host, por contenedor o por punto de montaje, defínelo.

### Resolución independiente

Cada alerta por grupo sigue a su propio grupo. Cuando el host A vuelve por debajo del umbral, su alerta se resuelve por su cuenta, y la alerta del host B sigue abierta hasta que el host B se recupere. La recuperación de un grupo nunca cierra la alerta de otro.

Un grupo que no envía nada no se ha recuperado. Cuando sus etiquetas nombran un host, un clúster, una base de datos u otro recurso que OneUptime tiene en sus listas, y no se sabe nada de ese recurso mientras otros informan, su alerta sigue abierta y el monitor conserva el estado que tiene por él. La evaluación en los registros del monitor nombra el recurso y dice desde cuándo está en silencio. La alerta se resuelve cuando el recurso vuelve a informar y está bien, se archiva o lleva 24 horas en silencio. Un grupo que termina mientras su recurso sigue informando, como un pod eliminado o un disco desmontado, se resuelve por su cuenta. Con **Si no hay datos** en **Treat As Zero**, un grupo en silencio cuenta como 0, así que su alerta se resuelve salvo que 0 también cumpla el criterio.

Un monitor agrupado por host, clúster u otro recurso de las listas también nota uno que deja de enviar, cuando su criterio dice qué significa la falta de datos. Espera que informen 10.000 recursos como máximo, los primeros por nombre. Si hay más, uno de los demás puede quedar en silencio sin una alerta, y la evaluación lo dice.

### Muchos grupos a la vez

Una comprobación abre la alerta de un criterio para 50 grupos como máximo, y su incidente para 50 como máximo. Cuando más grupos superan el umbral a la vez, como cuando cae un nodo con todos sus pods, los 50 primeros reciben la suya, y se abre una alerta (o un incidente) más para el resto: su título dice por cuántos grupos responde y su descripción los nombra. Mientras está abierta, esos grupos no abren nada propio, y se resuelve en cuanto ninguno de ellos supera el umbral. Un grupo que supera el umbral más tarde recibe la suya, como cualquier grupo.

### Cada serie en la vista general

La **Vista general** del monitor muestra en **Series** cada serie que leyó su última comprobación: las etiquetas de la serie, tal como las nombran sus alertas, su último valor, los criterios que cumple y su incidente o alerta abiertos. Una serie que mantiene el estado del monitor muestra **Mantiene el estado**. Un monitor con muchas series muestra 50 de ellas, primero las que mantienen el estado o cumplen un criterio, e indica cuántas hay.

### Qué guarda cada alerta

Cada alerta o incidente abierto para un grupo guarda la comprobación que lo abrió solo para ese grupo: su serie, sus puntos y el resumen de la evaluación. Ninguna comprobación guardada ocupa más de 256 KB, y los registros de una que tuvo que recortarse para caber lo indican.

Las alertas y los incidentes abiertos antes de esto guardaban todos los grupos de la evaluación, hasta decenas de megabytes cada uno, en el registro y otra vez en cada uno de sus cambios de estado. Tras la actualización, una tarea que se ejecuta cada hora los recorta poco a poco, conservando el grupo propio de cada registro, hasta que no queda ninguno.

> [!NOTE]
> En una instalación autoalojada, PostgreSQL reutiliza el espacio que dejan las comprobaciones recortadas, pero no lo devuelve al disco. Para reducir la base de datos una vez recortadas, ejecute `VACUUM FULL` en las tablas más grandes durante una ventana de mantenimiento, ya que bloquea cada tabla mientras la reescribe, o use `pg_repack`, que no la bloquea.

### La evaluación de los criterios es distinta

- **Los monitores agrupados evalúan todos los criterios.** Así, distintos niveles de gravedad pueden dispararse en distintos grupos a la vez: con «Critical: mayor que 95» por encima de «Warning: mayor que 80», un host al 96 % abre una alerta crítica mientras que un host al 85 % abre una de advertencia en la misma comprobación. Un host que supera ambos niveles sigue recibiendo exactamente una alerta, la del primer criterio que coincide, así que **ordena los criterios del más grave al menos grave**. Los niveles son criterios sobre la misma métrica que solo difieren en sus umbrales. Los criterios sobre métricas distintas abren cada uno su propia alerta: un host que supera su umbral de CPU y su umbral de memoria en una misma comprobación recibe dos alertas.
- **Los monitores sin agrupar se detienen en el primer criterio que coincide.** Solo se dispara ese criterio, otra razón para poner el criterio de alerta por encima del de buen estado: un criterio de buen estado amplio colocado primero coincide en casi todas las comprobaciones e impide que el criterio de alerta de debajo llegue a evaluarse.
- **El estado de un monitor agrupado vuelve con las series que lo cambiaron.** El monitor tiene un solo estado, que fija el primer criterio que coincide de entre los que cambian el estado: una advertencia que solo alerta no fija ninguno. Un criterio que solo lo devuelve a su **Estado de monitor predeterminado**, sin abrir ninguna alerta ni incidente, espera a las series que cumplieron un criterio que fija otro estado, y coincide cuando cada una de ellas lo cumple: un host que nunca estuvo cerca del umbral no devuelve el monitor. Hasta entonces el monitor mantiene su estado, aunque no coincida ningún criterio que cambie el estado, así que un criterio de buen estado un poco por debajo del umbral evita que una serie que oscila en torno a él haga cambiar el estado una y otra vez. La alerta de cada serie se sigue resolviendo por separado.

| Host | Disco usado | Critical (> 95) | Warning (> 80) | Alerta lanzada |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Sí | Sí | Critical |
| `prod-db-02` | 85 % | No | Sí | Warning |
| `prod-db-03` | 40 % | No | No | Ninguna |

### Elegir un atributo para agrupar

Agrupa por un atributo que identifique de verdad algo distinto por lo que avisarías a alguien: el atributo de host para una métrica de host de toda la flota, el atributo de contenedor o de pod para una métrica de contenedor, el atributo de punto de montaje o de dispositivo para una métrica de sistema de archivos o de E/S de disco, el atributo de interfaz para una métrica de red. La lista desplegable **Agrupar por** se rellena con los atributos que tu colector envía de verdad, así que elige de la lista en lugar de escribir una clave a mano.

No agrupes una métrica que ya es un único escalar para todo el sistema (un indicador de líder de todo el clúster, una cola pendiente de un planificador o la CPU de un único host en un monitor de un solo host). Agruparla produce exactamente una serie y no cambia nada salvo los títulos de las alertas.

Los valores del atributo de agrupación también están disponibles como [variables de plantilla](/docs/monitor/incident-alert-templating) en el título, la descripción y las notas de remediación de la alerta o el incidente: agrupar por `host.name` permite que el título diga `Disk almost full on {{host.name}}`.

## Alertar sobre una expresión PromQL

Un paso puede vigilar una expresión PromQL en lugar de consultas de métricas: el lenguaje de consulta de Prometheus, sobre las métricas de tu proyecto, como en la página [PromQL](/docs/telemetry/promql). Cada serie que devuelve la expresión se juzga por separado, como las de una consulta agrupada: abre su propia alerta o su propio incidente, que se resuelve cuando esa serie se recupera o deja de devolverse.

:::steps
### Cambiar a PromQL

En **Métrica que vigilar**, haz clic en **PromQL**. **Generador de consultas** vuelve a las consultas de métricas.

### Escribir la expresión

Escríbela, por ejemplo `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, o empieza por **Añadir un nombre de métrica**. El gráfico de debajo dibuja cada serie en la ventana de tiempo y dice qué falla en una expresión que no se ejecuta y [por qué una no encuentra nada](/docs/telemetry/promql#cuando-una-consulta-no-encuentra-nada).

### Fijar la regla

En **Cuándo alertar**, elige en **Medido como** cómo se mide cada serie, una **Ventana de tiempo**, una **Condición** y un **Valor**, como con las consultas de métricas. La expresión se evalúa en cada minuto de la ventana, así que **Cada valor (toda la ventana)** en **Últimos 5 minutos** pide que una serie supere el umbral durante cinco minutos, como `for: 5m` en una regla de alerta de Prometheus. Una ventana de más de una hora se evalúa en cambio de 30 a 60 veces, a intervalos iguales, la de un día cada 24 minutos: lo que ocurre entre dos evaluaciones no se ve.
:::

- **Una comparación en la expresión** conserva solo las series para las que se cumple: `rate(errors_total[5m]) > 0.1` devuelve las series por encima de 0.1, y ninguna otra. Haz clic en **Mover a Cuándo alertar** para que sea la comparación de la regla: así el gráfico muestra cada serie y la regla juzga cada una. Mientras la comparación siga en la expresión, **Cada valor (toda la ventana)** pide que se cumpla en cada minuto que se evalúa. Un minuto en el que no se cumple, aunque los datos estén ahí, reinicia la espera y resuelve la alerta, como en Prometheus, y el registro del monitor nombra ese minuto. Un minuto sin datos no hace ninguna de las dos cosas.
- **Cada serie se juzga en cada comprobación.** Una comprobación conserva hasta 60.000 puntos de datos, por ejemplo los de 1000 series durante una hora o los de 12.000 durante 5 minutos. Cuando la expresión devuelve más, conserva primero las series con una alerta o un incidente abierto y luego las que cumplen un criterio. Solo cuando estas ya son demasiadas quedan fuera algunas: en esa comprobación nada se abre ni se resuelve para ellas, y el registro del monitor dice cuántas son. Entonces agrega la expresión con `sum by (...)`, añade selectores de etiquetas o acorta la ventana de tiempo.
- **Se aplican los límites de toda consulta PromQL**, sobre las métricas de los servicios que nombra el monitor, o de todo el proyecto si no nombra ninguno.
- **Sus gráficos dibujan la expresión.** La tarjeta de la parte superior de la página **Vista general** del monitor dibuja cada serie que devuelve la expresión, y un incidente o una alerta que abre dibuja la única serie que lo abrió, con el valor del criterio como una línea y el lado que alerta sombreado. La leen como tú puedes leerla, con los mismos límites que la página [PromQL](/docs/telemetry/promql).
- **Sus cambios de estado enlazan con los registros y las trazas de la serie.** **Ver causa** en la **Cronología de estados** del monitor y la notificación del cambio terminan con enlaces a los registros y las trazas de la serie que fijó el estado. Los enlaces filtran por los atributos de los que proceden las etiquetas de la serie, tal como los guardan los registros y los spans: `resource_host_name` es `resource.host.name`, y `job` es el nombre de su servicio. Se omite una etiqueta que no procede de un único atributo: una que creó la expresión, como hace `label_replace`, una que solo tienen las métricas, como `le` y `quantile`, y una que crearon dos atributos con nombres distintos. Cada enlace dice con qué filtra y qué deja fuera.
- **No se ofrecen las condiciones de anomalía**: una expresión no tiene un historial propio con el que compararse. Las condiciones de previsión sí.

## Solución de problemas

:::details El gráfico muestra que se superó el umbral, pero el monitor no alertó
Comprueba primero **Medido como**: **Cada valor (toda la ventana)** solo coincide cuando todos los puntos de datos del intervalo superan el valor, y **La media** suaviza un pico breve. **Cada valor (toda la ventana)** también espera hasta que una serie tenga datos de todo el intervalo de tiempo, así que un host o un deployment que acaba de empezar a enviar datos todavía no se juzga. Después comprueba que la regla lea la consulta o la fórmula que quieres (`a` no es la fórmula `c`) y que el **Valor** esté en la unidad que crees.
:::

:::details La métrica dejó de llegar y no pasó nada
Un intervalo sin puntos de datos no es un valor de 0. Con **Si no hay datos** en su valor predeterminado, **Nada**, la regla no coincide. Ponlo en **Alertar, como si coincidiera** en **Más campos** de **Cuándo alertar** para alertar ante el silencio.
:::

:::details Recibo una sola alerta para toda la flota
La consulta no tiene **Agrupar por**, así que todos los hosts se reducen a un solo número. Agrupa la consulta por el atributo de host, de contenedor o de punto de montaje; consulta [Alertas por serie](#alertas-por-serie-group-by).
:::

:::details Un criterio de anomalía nunca se dispara
Sigue aprendiendo: la hora de la semana con la que compara aún no tiene dos semanas de historial. Una consulta filtrada o agrupada por un atributo aprende de su propia serie, así que un host o pod nuevo tiene que aprender, por mucho tiempo que lleve informando la métrica. Un percentil de un histograma, salvo el de una métrica `_bucket` de Prometheus, sigue aprendiendo para siempre, y lo mismo una suma, un recuento o una consulta sobre un histograma filtrados o agrupados por un atributo si tus métricas se conservan menos de dos semanas: no hay historial con el que compararlos.
:::

## Próximos pasos

:::cards
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Pon el host y el valor en los títulos de las alertas.
- [Monitor de registros](/docs/monitor/logs-monitor): Alerta sobre el volumen y el contenido de los registros, por grupo.
- [Monitor de hosts](/docs/monitor/host-monitor): Comprobaciones listas de CPU, memoria y disco para tus hosts.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Envía métricas a OneUptime.
:::

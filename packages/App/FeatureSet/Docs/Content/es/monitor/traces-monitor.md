# Monitor de trazas

Un monitor de trazas cuenta, en una ventana de tiempo, los spans que tus servicios envían a OneUptime y que coinciden con tus filtros (nombre del span, estado, servicio, atributos). Cuando el recuento cumple tus criterios, cambia el estado del monitor, crea una alerta o declara un incidente. Úsalo para alertar sobre solicitudes fallidas a un endpoint, un pico de spans con error o un servicio que ha dejado de enviar trazas.

:::cards
- [Crear el monitor](#crear-un-monitor-de-trazas): Elige qué spans contar y cuándo alertar.
- [Códigos de estado de span](#códigos-de-estado-de-span): Qué significan OK, ERROR y UNSET, y por cuál filtrar.
- [Cómo se evalúa](#cómo-se-evalúa): La ventana de tiempo, el recuento y el ciclo de un minuto.
- [Criterios](#criterios): Umbrales, detección de anomalías y los valores predeterminados.
:::

## Cómo funciona

```mermaid title="Cada minuto, un monitor de trazas cuenta y comprueba"
flowchart TB
    App["Tus servicios"] -->|OpenTelemetry| Store[("Spans en OneUptime")]
    Store --> Count["Contar los spans que coinciden<br/>en la ventana de tiempo"]
    Count --> Check{"¿Se cumplen los criterios?"}
    Check -->|"Primera coincidencia"| Act["Cambiar el estado,<br/>alerta o incidente"]
    Check -->|Ninguno| Default["Estado predeterminado"]
```

Cada minuto, OneUptime cuenta los spans que coinciden con los filtros del monitor y empezaron dentro de su ventana de tiempo. Compara ese recuento con los criterios del monitor de arriba abajo, y el primer criterio que coincide decide qué pasa. Si no coincide ninguno, el monitor vuelve a su estado predeterminado.

## Antes de empezar

- Tus servicios envían trazas a OneUptime mediante OpenTelemetry. Consulta [OpenTelemetry](/docs/telemetry/open-telemetry).
- Busca en el explorador de trazas el nombre exacto del span que quieres vigilar: los nombres de los spans los fija tu instrumentación, por ejemplo `POST /api/checkout` o `GET`.

## Crear un monitor de trazas

:::steps
### Empezar un monitor nuevo

Ve a **Monitores** y haz clic en **Crear monitor**. O, en el explorador de trazas, filtra los spans de los que quieres enterarte y haz clic en **Crear monitor** (la campana) en su barra de herramientas: el nuevo monitor empieza vigilando los servicios, los estados, el nombre de span y los atributos del explorador. La pestaña **Trazas** de un servicio tiene el mismo botón, y su monitor vigila ese servicio.

### Elegir Traces

En **Tipo de monitor**, haz clic en **Más tipos de monitor** y elige **Trazas** en **Telemetría**, o escribe `traces` en el cuadro de búsqueda. Escribe un **Nombre** y haz clic en **Siguiente**.

### Elegir de qué te avisa el monitor

En **¿Sobre qué debe avisarte este monitor?**, elige **Demasiadas solicitudes fallidas** o **Las solicitudes dejan de llegar**. Cada opción rellena los spans que vigilar y la regla, que puedes cambiar más abajo. Elige **Otra cosa** para configurarlos tú.

### Elegir los spans que se cuentan

En **Spans que vigilar**, rellena **Estado del span** y **El nombre del span contiene**. Un filtro que dejas vacío coincide con todos los spans. **Spans coincidentes**, bajo los filtros, muestra los spans con los que coinciden ahora mismo.

### Acotarlos (opcional)

Abre **Más campos** para filtrar por servicio de telemetría, entidad de infraestructura o atributo, para contar solo los spans que tardaron al menos un tiempo dado, o para generar una alerta por cada valor de un atributo con **Agrupar por atributos**.

### Decir cuándo alertar

En **Cuándo alertar**, elige una **Condición**, el **Número de spans** y una **Ventana de tiempo**. La frase de debajo repite la regla con palabras sencillas. El gráfico que hay debajo cuenta los spans coincidentes en cada ventana de las últimas horas, dibuja el número de la regla como una línea e indica cuántas veces habría alertado la regla. Su botón propone un número que la regla no habría superado en ese tiempo.

### Elegir qué pasa

En **Qué pasa**, elige **Crear una alerta**, **Declarar un incidente** o **Ambos**, y dale un título y una gravedad. Mientras la regla coincide, el monitor muestra el estado indicado en **Más campos**; cuando deja de coincidir, el monitor vuelve a su estado predeterminado y la alerta o el incidente se resuelve solo.

### Crear el monitor

Haz clic en **Crear monitor**. El monitor se abre en su página **Vista general**, y su primera evaluación se ejecuta en menos de un minuto.
:::

> [!TIP]
> Para enterarte de cuándo una función de IA responde mal (respuestas fallidas, rechazadas, cortadas, vacías, marcadas o lentas), elige en su lugar **IA / LLM** en **Telemetría**. Ese monitor lee por ti las llamadas de IA de tus trazas, sin filtros de span que escribir. Consulta [Observabilidad de IA / LLM](/docs/telemetry/ai-llm-observability#entérate-cuando-la-ia-responde-mal).

## Qué consulta

| Campo | Con qué coincide | Predeterminado |
| --- | --- | --- |
| **Estado del span** | Spans con cualquiera de los estados elegidos: **Sin establecer**, **Correcto** o **Error**. | Vacío: todos los estados |
| **El nombre del span contiene** | Spans cuyo nombre contiene este texto, sin distinguir mayúsculas y minúsculas. | Vacío: todos los spans |
| **Ventana de tiempo** (en **Cuándo alertar**) | Spans que empezaron en los últimos 5 segundos hasta las últimas 24 horas. | **Últimos 5 minutos** |
| **Filtrar por servicio** (en **Más campos**) | Spans de cualquiera de los servicios elegidos. | Vacío: todos los servicios |
| **Filtrar por entidad de infraestructura** (en **Más campos**) | Spans de cualquiera de los hosts, pods, contenedores y otras entidades elegidos. | Vacío: todas las entidades |
| **Filtrar por atributos** (en **Más campos**) | Spans cuyos atributos cumplen todas las condiciones. Cada condición tiene su propio operador, como «es igual a» o «contiene». | Vacío: ninguna condición |
| **Tarda al menos (ms)** (en **Más campos**) | Spans que tardaron este tiempo o más, en milisegundos, como 5000 para un inicio en frío de cinco segundos. | Vacío: cualquier duración |
| **Agrupar por atributos** (en **Más campos**) | No es un filtro: un recuento, y una alerta o un incidente, por cada combinación de los valores de estos atributos. Consulta [Una alerta por grupo](#una-alerta-por-grupo). | Vacío: todos los spans coincidentes cuentan juntos |

Todos los filtros que definas deben coincidir para que un span se cuente. Los spans que hay detrás de una alerta o un incidente que abre el monitor se listan con los mismos filtros, con **Tarda al menos (ms)** incluido como filtro de **Duración**, así que son los spans que contó.

### Códigos de estado de span

- **OK**: La operación se marcó explícitamente como exitosa, ya sea desde el código de la aplicación o mediante un pipeline de trazas
- **ERROR**: La operación encontró un error
- **UNSET**: No se estableció ningún estado de error. Es el estado predeterminado de OpenTelemetry

UNSET no significa que falten datos. La instrumentación de OpenTelemetry establece ERROR cuando una operación falla y deja los spans exitosos en UNSET, por lo que en un servicio en buen estado la mayoría de los spans son UNSET. OneUptime los muestra en verde como «Unset (no error)». Registrar una excepción no cambia el estado de un span, por lo que un span en UNSET aún puede tener excepciones; se muestran junto con el span. Para alertar sobre fallos, filtra por ERROR. Para contar todos los spans que no fallaron, selecciona tanto OK como UNSET.

Si quieres que las solicitudes exitosas se muestren como OK, añade un pipeline de trazas en **Trazas > Ajustes > Canalizaciones** con la condición de filtro **Estado = Sin establecer** y un **Reasignador de estado** que asigne al estado Correcto (1) los valores de `http.response.status_code`, como `200`.

## Cómo se evalúa

- **Cada minuto.** Un monitor de trazas no lo comprueban sondas, así que no tiene intervalo que configurar ni página **Sondas e intervalo**.
- **Un número por evaluación.** El monitor cuenta los spans que coinciden con todos los filtros y empezaron dentro de la **Ventana de tiempo** antes de la evaluación. Con **Últimos 5 minutos**, cada evaluación mira cinco minutos atrás, así que las ventanas de evaluaciones consecutivas se solapan. Un span cuenta por cuándo empezó, pero llega cuando ha terminado: elige una ventana más larga que las solicitudes más lentas que quieras detectar.
- **Sin spans, el recuento es 0.** Un servicio que deja de enviar trazas produce 0, que es lo que busca **Las solicitudes dejan de llegar**.
- **La caída del propio OneUptime no es silencio.** Mientras la ventana de tiempo contenga un periodo en el que OneUptime no recibía datos (se estaba reiniciando, actualizando o poniéndose al día), la comprobación espera: el estado no cambia y no se abre ni se resuelve ningún incidente ni alerta. Consulta [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criterios de arriba abajo.** Decide el primer criterio que coincide, así que pon primero el más grave.

Cada cambio de estado, con su motivo, queda registrado en la **Cronología de estados** del monitor.

## Una alerta por grupo

Con **Agrupar por atributos** definido, el monitor cuenta los spans coincidentes por cada combinación de los valores de los atributos, y cada grupo genera su propia alerta o incidente y lo resuelve por su cuenta. La recomendación **Device Stopped Reporting** de una aplicación móvil agrupa por `resource.app.installation.id`, un grupo por cada instalación de la aplicación.

Un dispositivo que deja de enviar spans no deja en la ventana ningún span con el que formar un grupo. Por eso, un monitor agrupado cuya regla puede coincidir sin ningún span, como **Menos de** `1`, también cuenta como 0 cada grupo que envió spans en la semana anterior a la ventana y ninguno en ella. Un grupo en silencio durante más de esa semana desaparece, y su alerta se resuelve.

Cuando ninguno de los grupos envía un span, es toda la aplicación la que se ha quedado en silencio, no un dispositivo: ningún grupo alerta, y las alertas abiertas siguen abiertas hasta que lleguen spans. Un monitor sin agrupar, como **App Stopped Reporting**, alerta en ese caso. Cada grupo se evalúa en cada comprobación, hasta 10.000 que enviaron spans y 10.000 que se quedaron en silencio. Cuando hay más, en esa comprobación nada se abre ni se resuelve para el resto, y el registro del monitor dice cuántos son: acota los filtros del monitor o agrupa por atributos con menos valores.

## Criterios

Los criterios de un monitor de trazas tienen un único **Tipo de filtro**: **Número de spans**, el número de spans que coincidieron en la ventana. **Cuándo alertar** configura un criterio, cuya **Condición** es **Más de**, **Al menos**, **Menos de**, **Como mucho**, **Exactamente**, **Inusualmente alto**, **Inusualmente bajo** o **Inusualmente alto o bajo**. Para varios criterios, o uno con más de un filtro, haz clic en **Editar como criterios propios** en **Más campos** de **Qué pasa**: cada criterio tiene allí una **Condición de filtro** y, para una condición de umbral, un **Valor**.

| Condición de filtro | Coincide cuando el recuento de spans está… |
| --- | --- |
| **Mayor que** | por encima del valor |
| **Mayor o igual que** | en el valor o por encima |
| **Menor que** | por debajo del valor |
| **Menor o igual que** | en el valor o por debajo |
| **Igual a** | exactamente en el valor |
| **Anómalamente alto** | por encima del rango esperado para esta hora de la semana |
| **Anómalamente bajo** | por debajo de ese rango |
| **Anómalo** | fuera de ese rango, en cualquier sentido |

Las condiciones de anomalía no llevan **Valor**. Elige una **Sensibilidad** (Baja, Media, la predeterminada, o Alta) y, en los criterios propios, una **Ventana de referencia** de 14 (la predeterminada), 28, 60 o 90 días. OneUptime convierte el recuento en una tasa por minuto y la compara con ventanas de la misma duración en torno a la misma hora de semanas anteriores, hasta donde llega la **Ventana de referencia**; lo que ocurre ahora nunca forma parte de esa comparación. La referencia cuenta con todos los filtros del monitor, incluidos los de nombre de span y de atributos. Un monitor con alguno de estos necesita los spans almacenados de más de dos semanas: donde se conservan menos tiempo, el criterio sigue aprendiendo y nunca se dispara. Los minutos sin spans también cuentan, así que un servicio que suele estar en silencio no se considera inusualmente bajo por estarlo. Una ventana solo se considera inusualmente alta frente a las ventanas que tuvieron spans, y solo con al menos 20, 10 o 5 spans con la sensibilidad Baja, Media o Alta, de modo que ni la ráfaga habitual de una tarea ni los primeros spans de un servicio silencioso lo disparan. Hasta que los servicios del monitor tengan dos semanas de historial, el criterio sigue aprendiendo y no se dispara.

Un monitor de trazas creado en Crear monitor empieza con la regla de lo que elegiste en **¿Sobre qué debe avisarte este monitor?**:

| Opción | Regla | Qué pasa |
| --- | --- | --- |
| **Demasiadas solicitudes fallidas** | **Estado del span** **Error**, **Más de** `10` en **Últimos 5 minutos** | Crea una alerta, que se resuelve sola |
| **Las solicitudes dejan de llegar** | **Exactamente** `0` en **Últimos 10 minutos** | Declara un incidente, que se resuelve solo |

Un monitor de trazas creado mediante la API o Terraform solo tiene los criterios que usted le dé. Sin ninguno nunca se evalúa y se queda en el estado en el que empezó. Estos dos son un comienzo:

| Criterio | Filtro | Efecto |
| --- | --- | --- |
| Comprobar si … está sin conexión | **Número de spans** **Igual a** `0` | Pone el monitor fuera de línea y declara un incidente que se resuelve solo |
| Comprobar si … está en línea | **Número de spans** **Mayor que** `0` | Pone el monitor en línea |

## Ejemplo práctico: solicitudes de checkout fallidas

En cinco minutos, el servicio de checkout registra 1200 spans llamados `POST /api/checkout`: 1150 UNSET, 20 OK y 30 ERROR. El mismo monitor cuenta números muy distintos según **Estado del span**:

| Estado del span | Span Count | Qué mide |
| --- | --- | --- |
| **Error** | 30 | Las solicitudes que fallaron |
| **Correcto** | 20 | Solo las solicitudes que tu código marcó como exitosas |
| **Sin establecer** y **Correcto** | 1170 | Todas las solicitudes que no fallaron |
| Vacío | 1200 | Todas las solicitudes |

Para que te avisen cuando fallen más de 10 solicitudes de checkout en cinco minutos:

- **El nombre del span contiene**: `POST /api/checkout`
- **Ventana de tiempo**: **Últimos 5 minutos**
- **Estado del span**: **Error**
- **Cuándo alertar**: **Más de** `10`
- **Qué pasa**: **Declarar un incidente**

Con 30 solicitudes fallidas, la regla coincide y se declara el incidente. Cuando pasan cinco minutos con 10 fallos o menos, la regla deja de coincidir, el monitor vuelve a estar en línea y el incidente se resuelve solo.

## Solución de problemas

:::details El monitor no cuenta ningún span para mi endpoint
**El nombre del span contiene** se compara con el nombre del span, y la instrumentación suele nombrar los spans de servidor por la ruta (`POST /api/checkout`) o solo por el método (`GET`). Busca el nombre exacto en el explorador de trazas. Después abre la página **Criterios** del monitor (en **Configuración**) y haz clic en **Editar criterios**: **Spans coincidentes** muestra con qué coinciden los filtros ahora mismo.
:::

:::details Las solicitudes exitosas no se cuentan cuando filtro por Correcto
La mayoría de las instrumentaciones dejan los spans exitosos en UNSET, no en OK; consulta [Códigos de estado de span](#códigos-de-estado-de-span). Selecciona tanto **Sin establecer** como **Correcto**, o añade el pipeline de trazas que se describe ahí.
:::

:::details Un span tiene una excepción pero no se cuenta como error
Registrar una excepción no cambia el estado de un span. Filtra por **Error**, o usa un [monitor de excepciones](/docs/monitor/exceptions-monitor) para alertar sobre las propias excepciones.
:::

:::details Un criterio de anomalía nunca se dispara
Sigue aprendiendo: los servicios del monitor aún no tienen dos semanas de historial dentro de la **Ventana de referencia**, o el monitor filtra por nombre de span o atributo y sus spans no se conservan más de dos semanas. En un monitor con **Agrupar por atributos**, las condiciones de anomalía nunca coinciden; usa ahí un umbral.
:::

## Próximos pasos

:::cards
- [Monitor de excepciones](/docs/monitor/exceptions-monitor): Alerta sobre las excepciones que registran tus servicios.
- [Monitor de registros](/docs/monitor/logs-monitor): Alerta sobre el volumen y el contenido de los registros.
- [Sintaxis de búsqueda](/docs/telemetry/search-syntax): Encuentra nombres y estados de spans en el explorador de trazas.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Escribe títulos y descripciones de alerta útiles.
:::

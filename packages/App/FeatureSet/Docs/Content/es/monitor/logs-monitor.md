# Monitor de registros

Un monitor de registros cuenta, en una ventana de tiempo, los registros que tus servicios envían a OneUptime y que coinciden con tus filtros (texto, gravedad, servicio, atributos). Cuando el recuento cumple tus criterios, cambia el estado del monitor, crea una alerta o declara un incidente. Úsalo para detectar picos de errores, un mensaje de fallo concreto o un servicio que ha dejado de escribir registros.

:::cards
- [Crear el monitor](#crear-un-monitor-de-registros): Elige qué registros contar y cuándo alertar.
- [Cómo se evalúa](#cómo-se-evalúa): La ventana de tiempo, el recuento y el ciclo de un minuto.
- [Criterios](#criterios): Umbrales, detección de anomalías y los valores predeterminados.
- [Alertas por grupo](#alertas-por-grupo-group-by): Una alerta por túnel, usuario o interfaz.
:::

## Cómo funciona

```mermaid title="Cada minuto, un monitor de registros cuenta y comprueba"
flowchart TB
    App["Tus servicios"] -->|OpenTelemetry| Store[("Registros en OneUptime")]
    Store --> Count["Contar los registros que coinciden<br/>en la ventana de tiempo"]
    Count --> Check{"¿Se cumplen los criterios?"}
    Check -->|"Primera coincidencia"| Act["Cambiar el estado,<br/>alerta o incidente"]
    Check -->|Ninguno| Default["Estado predeterminado"]
```

Cada minuto, OneUptime cuenta los registros que coinciden con los filtros del monitor y se escribieron dentro de su ventana de tiempo. Compara ese recuento con los criterios del monitor de arriba abajo, y el primer criterio que coincide decide qué pasa. Si no coincide ninguno, el monitor vuelve a su estado predeterminado.

## Antes de empezar

- Tus servicios envían registros a OneUptime mediante OpenTelemetry (u otra fuente de registros que OneUptime ingiera). Consulta [OpenTelemetry](/docs/telemetry/open-telemetry).
- Para filtrar o agrupar por un valor dentro de la línea de registro, como el nombre de un túnel o de un usuario, conviértelo primero en un atributo con una [canalización de registros](/docs/telemetry/log-pipelines).

## Crear un monitor de registros

:::steps
### Empezar un monitor nuevo

Ve a **Monitores** y haz clic en **Crear monitor**. O, en el explorador de registros, busca los registros de los que quieres enterarte y haz clic en **Crear monitor** (la campana) en su barra de herramientas: el nuevo monitor empieza vigilando la búsqueda, las gravedades, los servicios y los atributos del explorador. La pestaña **Registros** de un servicio tiene el mismo botón, y su monitor vigila ese servicio.

### Elegir Logs

En **Tipo de monitor**, haz clic en **Más tipos de monitor** y elige **Registros** en **Telemetría**, o escribe `logs` en el cuadro de búsqueda. Escribe un **Nombre** y haz clic en **Siguiente**.

### Elegir de qué te avisa el monitor

En **¿Sobre qué debe avisarte este monitor?**, elige **Demasiados errores**, **Aparece un mensaje** o **Los registros dejan de llegar**. Cada opción rellena los registros que vigilar y la regla, que puedes cambiar más abajo. Elige **Otra cosa** para configurarlos tú.

### Elegir los registros que se cuentan

En **Registros que vigilar**, rellena **Gravedad del registro** y **El mensaje contiene**. Un filtro que dejas vacío coincide con todos los registros. **Registros coincidentes**, bajo los filtros, muestra los registros con los que coinciden ahora mismo.

### Acotarlos (opcional)

Abre **Más campos** para filtrar por servicio de telemetría, entidad de infraestructura o atributo. Para recibir una alerta por túnel, usuario o interfaz en lugar de una para todo el monitor, añade el atributo en **Agrupar por atributos**; consulta [Alertas por grupo](#alertas-por-grupo-group-by).

### Decir cuándo alertar

En **Cuándo alertar**, elige una **Condición**, el **Número de registros** y una **Ventana de tiempo**. La frase de debajo repite la regla con palabras sencillas. El gráfico que hay debajo cuenta los registros coincidentes en cada ventana de las últimas horas, dibuja el número de la regla como una línea e indica cuántas veces habría alertado la regla. Su botón propone un número que la regla no habría superado en ese tiempo.

### Elegir qué pasa

En **Qué pasa**, elige **Crear una alerta**, **Declarar un incidente** o **Ambos**, y dale un título y una gravedad. Mientras la regla coincide, el monitor muestra el estado indicado en **Más campos**; cuando deja de coincidir, el monitor vuelve a su estado predeterminado y la alerta o el incidente se resuelve solo.

### Crear el monitor

Haz clic en **Crear monitor**. El monitor se abre en su página **Vista general**, y su primera evaluación se ejecuta en menos de un minuto.
:::

## Qué consulta

| Campo | Con qué coincide | Predeterminado |
| --- | --- | --- |
| **Gravedad del registro** | Registros con cualquiera de las gravedades elegidas. | Vacío: todas las gravedades |
| **El mensaje contiene** | Registros cuyo cuerpo contiene este texto, sin distinguir mayúsculas y minúsculas. | Vacío: todos los registros |
| **Ventana de tiempo** (en **Cuándo alertar**) | Registros de los últimos 5 segundos hasta las últimas 24 horas. | **Últimos 5 minutos** |
| **Agrupar por atributos** | No es un filtro: cuenta por separado cada combinación de valores de estos atributos. | Vacío: un solo recuento |
| **Resuelto por atributos** | No es un filtro: el registro que resuelve un grupo. Aparece en cuanto **Agrupar por atributos** tiene un atributo; consulta [Resuelto por un registro](#resuelto-por-un-registro). | Vacío: un grupo se resuelve cuando sus registros cesan |
| **Filtrar por servicio** (en **Más campos**) | Registros de cualquiera de los servicios elegidos. | Vacío: todos los servicios |
| **Filtrar por entidad de infraestructura** (en **Más campos**) | Registros de cualquiera de los hosts, pods, contenedores y otras entidades elegidos. | Vacío: todas las entidades |
| **Filtrar por atributos** (en **Más campos**) | Registros cuyos atributos cumplen todas las condiciones. Cada condición tiene su propio operador, como «es igual a» o «contiene». | Vacío: ninguna condición |

Todos los filtros que definas deben coincidir para que un registro se cuente.

### Gravedad de los registros

Cada registro se guarda con una de siete gravedades. En los registros de OpenTelemetry procede del número de gravedad del registro, así que elige la gravedad, no el texto que imprimió tu logger:

| Gravedad | Números de gravedad de OpenTelemetry |
| --- | --- |
| **Traza** | 1–4 |
| **Depuración** | 5–8 |
| **Información** | 9–12 |
| **Advertencia** | 13–16 |
| **Error** | 17–20 |
| **Fatal** | 21–24 |
| **Sin especificar** | Cualquier otro |

Un registro sin número de gravedad toma su gravedad de su texto de gravedad, en mayúsculas o minúsculas: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` y `FATAL`, sus pasos numerados como `WARN2` y grafías como `warning`, `notice`, `critical` y `emerg`. Cualquier otro texto deja la gravedad sin especificar.

## Cómo se evalúa

- **Cada minuto.** Un monitor de registros no lo comprueban sondas, así que no tiene intervalo que configurar ni página **Sondas e intervalo**.
- **Un número por evaluación.** El monitor cuenta los registros que coinciden con todos los filtros y se escribieron dentro de la **Ventana de tiempo** antes de la evaluación. Con **Últimos 5 minutos**, cada evaluación mira cinco minutos atrás, así que las ventanas de evaluaciones consecutivas se solapan.
- **Sin registros, el recuento es 0.** Un servicio que deja de escribir registros produce 0, que es lo que busca **Los registros dejan de llegar**.
- **La caída del propio OneUptime no es silencio.** Mientras la ventana de tiempo contenga un periodo en el que OneUptime no recibía datos (se estaba reiniciando, actualizando o poniéndose al día), la comprobación espera: el estado no cambia y no se abre ni se resuelve ningún incidente ni alerta. Consulta [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criterios de arriba abajo.** Decide el primer criterio que coincide, así que pon primero el más grave. Un monitor agrupado funciona de otra forma: comprueba todos los criterios para cada grupo; consulta [La evaluación de los criterios es distinta](#la-evaluación-de-los-criterios-es-distinta).

Cada cambio de estado, con su motivo, queda registrado en la **Cronología de estados** del monitor.

## Criterios

Los criterios de un monitor de registros tienen un único **Tipo de filtro**: **Recuento de registros**, el número de registros que coincidieron en la ventana. **Cuándo alertar** configura un criterio, cuya **Condición** es **Más de**, **Al menos**, **Menos de**, **Como mucho**, **Exactamente**, **Inusualmente alto**, **Inusualmente bajo** o **Inusualmente alto o bajo**. Para varios criterios, o uno con más de un filtro, haz clic en **Editar como criterios propios** en **Más campos** de **Qué pasa**: cada criterio tiene allí una **Condición de filtro** y, para una condición de umbral, un **Valor**.

| Condición de filtro | Coincide cuando el recuento de registros está… |
| --- | --- |
| **Mayor que** | por encima del valor |
| **Mayor o igual que** | en el valor o por encima |
| **Menor que** | por debajo del valor |
| **Menor o igual que** | en el valor o por debajo |
| **Igual a** | exactamente en el valor |
| **Anómalamente alto** | por encima del rango esperado para esta hora de la semana |
| **Anómalamente bajo** | por debajo de ese rango |
| **Anómalo** | fuera de ese rango, en cualquier sentido |

Las condiciones de anomalía no llevan **Valor**. Elige una **Sensibilidad** (Baja, Media, la predeterminada, o Alta) y, en los criterios propios, una **Ventana de referencia** de 14 (la predeterminada), 28, 60 o 90 días. OneUptime convierte el recuento en una tasa por minuto y la compara con ventanas de la misma duración en torno a la misma hora de semanas anteriores, hasta donde llega la **Ventana de referencia**; lo que ocurre ahora nunca forma parte de esa comparación. La referencia cuenta con todos los filtros del monitor, incluidos los de texto y de atributos. Un monitor con alguno de estos necesita los registros almacenados de más de dos semanas: donde se conservan menos tiempo, el criterio sigue aprendiendo y nunca se dispara. Los minutos sin logs también cuentan, así que un servicio que suele estar en silencio no se considera inusualmente bajo por estarlo. Una ventana solo se considera inusualmente alta frente a las ventanas que tuvieron logs, y solo con al menos 20, 10 o 5 logs con la sensibilidad Baja, Media o Alta, de modo que ni la ráfaga habitual de una tarea ni las primeras líneas de un servicio silencioso lo disparan. Hasta que los servicios del monitor tengan dos semanas de historial, el criterio sigue aprendiendo y no se dispara.

Un monitor de registros creado en Crear monitor empieza con la regla de lo que elegiste en **¿Sobre qué debe avisarte este monitor?**:

| Opción | Regla | Qué pasa |
| --- | --- | --- |
| **Demasiados errores** | **Gravedad del registro** **Error** y **Fatal**, **Más de** `10` en **Últimos 5 minutos** | Crea una alerta, que se resuelve sola |
| **Aparece un mensaje** | **Más de** `0` en **Últimos 5 minutos** | Crea una alerta, que se resuelve sola |
| **Los registros dejan de llegar** | **Exactamente** `0` en **Últimos 10 minutos** | Declara un incidente, que se resuelve solo |

Un monitor de registros creado mediante la API o Terraform solo tiene los criterios que usted le dé. Sin ninguno nunca se evalúa y se queda en el estado en el que empezó. Estos dos son un comienzo:

| Criterio | Filtro | Efecto |
| --- | --- | --- |
| Comprobar si … está sin conexión | **Recuento de registros** **Igual a** `0` | Pone el monitor fuera de línea y declara un incidente que se resuelve solo |
| Comprobar si … está en línea | **Recuento de registros** **Mayor que** `0` | Pone el monitor en línea |

## Ejemplo práctico: un pico de errores

Quieres un incidente cuando el servicio de checkout registra más de 50 errores en cinco minutos:

- **Gravedad del registro**: **Error**
- **Ventana de tiempo**: **Últimos 5 minutos**
- **Filtrar por servicio**: `checkout`
- **Cuándo alertar**: **Más de** `50`
- **Qué pasa**: **Declarar un incidente**

Cuatro evaluaciones consecutivas:

| Hora | Registros de error de los últimos 5 minutos | ¿Coincide la regla? | Qué pasa |
| --- | --- | --- | --- |
| 10:00 | 12 | No | El monitor está en línea. |
| 10:01 | 64 | Sí | El monitor pasa a fuera de línea y se declara un incidente. |
| 10:02 | 81 | Sí | Sigue fuera de línea. El incidente ya está abierto, así que no se declara un segundo. |
| 10:06 | 9 | No | El monitor vuelve a estar en línea, y el incidente se resuelve solo porque **Resolver incidente automáticamente** está activado. |

Como las ventanas se solapan, una sola ráfaga de errores mantiene alto el recuento hasta cinco minutos después de que termine. Usa una ventana más corta para un monitor que deba recuperarse antes.

## Alertas por grupo (Group By)

**Agrupar por atributos** divide el recuento de un monitor de registros en un recuento por cada combinación distinta de valores de atributos (uno por túnel IPsec, por usuario de VPN, por interfaz del cortafuegos) y evalúa los criterios en cada grupo por separado. Es el equivalente, para los registros, del [Group By](/docs/monitor/metrics-monitor#alertas-por-serie-group-by) de un monitor de métricas.

### Una alerta por grupo

Sin Group By, un monitor que vigila los túneles IPsec terminados es un único recuento para todo el monitor y lanza **una sola alerta para todo el monitor**. Mientras esa alerta está abierta, la caída de un segundo túnel no produce nada nuevo: el monitor ya está alertando.

Con Group By en el nombre del túnel, la terminación del túnel `HQ-Branch1` abre su propia alerta, y la terminación del túnel `Branch2` diez minutos después abre una **segunda alerta, independiente**, junto a ella.

```mermaid title="Sin y con Group By"
flowchart TB
    subgraph Without["Sin Group By"]
        direction TB
        A1["HQ-Branch1 cae"] --> M1["Un solo recuento"]
        B1["Branch2 cae"] --> M1
        M1 --> X1["Una sola alerta"]
    end
    subgraph With["Agrupado por con_name"]
        direction TB
        A2["HQ-Branch1 cae"] --> X2["Alerta de HQ-Branch1"]
        B2["Branch2 cae"] --> Y2["Alerta de Branch2"]
    end
    Without ~~~ With
```

### Resolución independiente

La alerta o el incidente de cada grupo se resuelve por su cuenta. En cuanto un grupo deja de cumplir los criterios (`HQ-Branch1` ya no registra terminaciones dentro de la ventana de tiempo), su alerta se resuelve, mientras que la de `Branch2` sigue abierta hasta que `Branch2` también pare. La recuperación de un grupo nunca cierra la alerta de otro.

Un monitor de registros ve eventos, no estados: la alerta de un grupo se resuelve en cuanto ese grupo no ha registrado nada que cumpla los criterios durante una ventana de tiempo completa, haya vuelto el túnel o no, salvo que el monitor nombre el registro que dice que ha vuelto, como se explica abajo.

### Resuelto por un registro

Un dispositivo que notifica un túnel caído suele notificar también que ha vuelto. **Resuelto por atributos** nombra ese registro: con él configurado, la alerta o el incidente de un grupo sigue abierto hasta que llega un registro con esos atributos para el mismo grupo, en vez de resolverse cuando los registros del grupo cesan.

Toma un monitor que cuenta los registros con `event.name` = `vpn.tunnel_down`, agrupados por `event.device` y `vpn.tunnel.name`, con **Resuelto por atributos** configurado como `event.name` = `vpn.tunnel_up`. La caída del túnel `HQ-Branch1` abre su alerta. La alerta sigue abierta toda la noche, aunque el firewall no registre nada más sobre el túnel, y se resuelve cuando el firewall notifica que `HQ-Branch1` ha vuelto. Si el túnel vuelve a caer, se abre una alerta nueva.

- El campo aparece en cuanto **Agrupar por atributos** tiene un atributo. Admite hasta 10 atributos, y un registro de resolución los lleva todos.
- Un registro de resolución pertenece a un grupo cuando tiene los valores del grupo para los atributos de agrupación, así que ambos tipos de registro deben llevar esos atributos.
- Los servicios de telemetría y la ventana de tiempo del monitor se aplican también a los registros de resolución. Sus filtros de texto y de gravedad, no: describen el problema.
- Un grupo cuyo registro más reciente es de resolución se cierra. Uno que volvió a registrar el problema después sigue abierto.
- Puedes seguir resolviendo una alerta tú mismo.

[Eventos de red](/docs/monitor/network-events) crea estos monitores por ti, con un clic por alerta.

### Ejemplo: una alerta por túnel IPsec de Sophos

Esto supone que las líneas de syslog del cortafuegos se dividen en atributos con un [analizador Key=Value](/docs/telemetry/log-pipelines#keyvalue-parser), sin prefijo de destino, de modo que el nombre del túnel es el atributo `con_name`:

```text
log_component="IPSec" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 between 10.171.4.117 and 10.171.4.118 for Child HQ-Branch1 terminated."
```

:::steps
1. Crea un monitor de **Registros** y elige **Aparece un mensaje**.
2. Pon **El mensaje contiene** en `terminated` y la **Ventana de tiempo** en **Últimos 5 minutos**.
3. En **Más campos**, añade el filtro de atributo `log_component` = `IPSec`.
4. En **Agrupar por atributos**, añade `con_name`.
5. Deja la regla en **Más de** `0`, y pon a la alerta o al incidente el título `IPsec tunnel {{con_name}} terminated`.
:::

Cada túnel que registra una terminación recibe ahora su propia alerta (`IPsec tunnel HQ-Branch1 terminated`, `IPsec tunnel Branch2 terminated`), y cada una se resuelve por su cuenta.

### Valores de grupo en títulos y descripciones

El valor de cada atributo de Group By es una [variable de plantilla](/docs/monitor/incident-alert-templating) en el título, la descripción y las notas de remediación de la alerta o del incidente, igual que las etiquetas de una serie de métricas: agrupar por `con_name` te da `{{con_name}}`. Una clave con puntos se lee como una ruta, así que `sophos.con_name` es `{{sophos.con_name}}`. Cuando el título no nombra ya el grupo, el grupo se le añade (`IPsec tunnel terminated - Con Name: HQ-Branch1`), y `{{seriesResourceSuffix}}` y `{{seriesResourceSummary}}` funcionan como en los monitores de métricas.

### Cómo se cuentan los grupos

- Hasta 10 atributos. Cada combinación distinta de sus valores es un grupo.
- Un registro que no lleva un atributo de Group By se cuenta con un **valor vacío** para él, así que los registros sin el atributo forman su propio grupo, cuya alerta no nombra ningún valor para él. Si todas las alertas llegan sin valor de grupo, comprueba la clave del atributo: una canalización de registros con un prefijo de destino guarda `con_name` como `sophos.con_name`.
- Los valores de grupo de más de 256 caracteres se recortan a 256.
- **Cada grupo se evalúa en cada comprobación**, hasta 10.000 grupos. Cuando coinciden más, la comprobación toma primero los grupos con una alerta o un incidente abierto y luego los que tienen más registros. Para el resto, en esa comprobación nada se abre ni se resuelve, y el registro del monitor dice cuántos son. Entonces acota los filtros del monitor o agrupa por atributos con menos valores.

### La evaluación de los criterios es distinta

- **Se evalúan todos los criterios**, como en un monitor de métricas agrupado, así que distintos grupos pueden cumplir distintos criterios a la vez. Todos los criterios leen el número de registros del grupo, así que dos que cumpla un mismo grupo son niveles de una misma comprobación: el grupo sigue recibiendo una sola alerta, la del primero, así que ordena los criterios del más grave al menos grave.
- **Un grupo solo existe si registró algo en la ventana de tiempo.** Por eso los criterios **Igual a 0** y **Menor que** solo se disparan en grupos que registraron al menos una vez; para alertar cuando los registros dejan de llegar del todo, usa un monitor sin Group By.
- **La detección de anomalías** (**Anómalamente alto**, **Anómalamente bajo**, **Anómalo**) no se evalúa por grupo (su referencia abarca todo el monitor), así que esos filtros nunca coinciden en un monitor agrupado.
- El estado del monitor sigue al primer criterio que cumple algún grupo de entre los que cambian el estado: uno que solo alerta no fija ninguno. Un criterio que solo devuelve el monitor a su estado predeterminado, sin abrir ninguna alerta ni incidente, espera a los grupos que cumplieron un criterio que fija otro estado, hasta que cada uno de ellos lo cumple o no registra nada en la ventana de tiempo. Cuando ningún grupo cumple un criterio que cambie el estado y no se espera a ninguno, el monitor vuelve a su estado predeterminado.

## Solución de problemas

:::details El monitor está fuera de línea, pero mi servicio escribe registros
El recuento fue 0, así que los filtros no coinciden con ninguno de los registros que envía el servicio. Abre la página **Criterios** del monitor (en **Configuración**) y haz clic en **Editar criterios**: **Registros coincidentes** muestra con qué coinciden los filtros ahora mismo, y el gráfico de **Cuándo alertar** los cuenta en cada ventana. Las causas habituales son una gravedad elegida por el texto que imprime el logger en lugar de por su número de gravedad (consulta [Gravedad de los registros](#gravedad-de-los-registros)), un filtro de servicio o de atributo que no coincide, y una ventana de tiempo más corta que el intervalo entre los registros del servicio.
:::

:::details Hubo un pico, pero nada alertó
Los criterios se comprueban de arriba abajo y decide la primera coincidencia. Un criterio amplio por encima del que esperabas, como **Recuento de registros** **Mayor que** `0`, coincide primero y detiene el resto. Pon arriba el criterio más grave.
:::

:::details Un criterio de anomalía nunca se dispara
Sigue aprendiendo: los servicios del monitor aún no tienen dos semanas de historial, o el monitor filtra por texto o atributo y sus registros no se conservan más de dos semanas. En un monitor con **Agrupar por atributos**, las condiciones de anomalía nunca coinciden; usa ahí un umbral.
:::

:::details Las alertas de grupo llegan sin valor de grupo
Los registros que no llevan el atributo de Group By se cuentan con un valor vacío. Comprueba el nombre exacto de la clave en el explorador de registros: una canalización de registros con un prefijo de destino guarda `con_name` como `sophos.con_name`.
:::

## Próximos pasos

:::cards
- [Canalizaciones de registros](/docs/telemetry/log-pipelines): Divide las líneas de registro en atributos por los que filtrar y agrupar.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Pon los valores de grupo y los recuentos en títulos y descripciones.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alerta sobre una métrica, por host o por contenedor.
- [Monitor de trazas](/docs/monitor/traces-monitor): Alerta del mismo modo sobre spans fallidos.
:::

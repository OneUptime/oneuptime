# Monitor de excepciones

Un monitor de excepciones cuenta, en una ventana de tiempo, las excepciones que tus servicios notifican a OneUptime y que coinciden con tus filtros (mensaje, tipo de excepción, entorno, servicio). Cuando el recuento cumple tus criterios, cambia el estado del monitor, crea una alerta o declara un incidente. Úsalo para alertar sobre cualquier fallo nuevo en producción, sobre un tipo de excepción concreto o sobre un aumento repentino de errores.

:::cards
- [Crear el monitor](#crear-un-monitor-de-excepciones): Elige qué excepciones contar y cuándo alertar.
- [Entornos](#entornos): Limita el monitor a `production`.
- [Cómo se evalúa](#cómo-se-evalúa): Qué se cuenta y qué hace resolver una excepción.
- [Criterios](#criterios): Las condiciones y los valores predeterminados.
:::

## Cómo funciona

```mermaid title="Cada minuto, un monitor de excepciones cuenta y comprueba"
flowchart TB
    App["Tus servicios"] -->|OpenTelemetry| Store[("Excepciones en OneUptime")]
    Store --> Skip["Dejar fuera las excepciones<br/>resueltas y archivadas"]
    Skip --> Count["Contar las excepciones que coinciden<br/>en la ventana de tiempo"]
    Count --> Check{"¿Se cumplen los criterios?"}
    Check -->|"Primera coincidencia"| Act["Cambiar el estado,<br/>alerta o incidente"]
    Check -->|Ninguno| Default["Estado predeterminado"]
```

Cada minuto, OneUptime cuenta las excepciones que coinciden con los filtros del monitor y ocurrieron dentro de su ventana de tiempo, dejando fuera las que marcaste como resueltas o archivaste. Compara ese recuento con los criterios del monitor de arriba abajo, y el primer criterio que coincide decide qué pasa. Si no coincide ninguno, el monitor vuelve a su estado predeterminado.

## Antes de empezar

- Tus servicios envían excepciones a OneUptime mediante OpenTelemetry. Consulta [OpenTelemetry](/docs/telemetry/open-telemetry).
- Para limitar un monitor a un entorno, tus servicios deben definir el atributo de recurso `deployment.environment`.

## Crear un monitor de excepciones

:::steps
### Empezar un monitor nuevo

Ve a **Monitores** y haz clic en **Crear monitor**. O, en la página de una excepción, haz clic en **Crear monitor** junto a **Resolver**: el nuevo monitor empieza vigilando el tipo de esa excepción en su servicio, y alerta cuando vuelve a ocurrir.

### Elegir Exceptions

En **Tipo de monitor**, haz clic en **Más tipos de monitor** y elige **Excepciones** en **Telemetría**, o escribe `exceptions` en el cuadro de búsqueda. Escribe un **Nombre** y haz clic en **Siguiente**.

### Elegir de qué te avisa el monitor

En **¿Sobre qué debe avisarte este monitor?**, elige **Cualquier excepción** o **Demasiadas excepciones**. Cada opción rellena la regla, que puedes cambiar más abajo. Elige **Otra cosa** para configurarla tú. **Una excepción nueva**, **Vuelve una excepción resuelta** y **Pico de excepciones** alertan sobre una excepción vista por primera vez, sobre una que volvió después de que la resolviera, y sobre un aumento muy por encima de lo normal para esa hora de la semana.

### Elegir las excepciones que se cuentan

En **Excepciones que vigilar**, rellena **El mensaje contiene**, **Tipos de excepción** y **Entornos**. Un filtro que dejas vacío coincide con todas las excepciones. **Excepciones coincidentes**, bajo los filtros, muestra las excepciones con las que coinciden ahora mismo.

### Acotarlas (opcional)

Abre **Más campos** para filtrar por servicio de telemetría o entidad de infraestructura, para contar solo las excepciones no controladas o excluir algunos tipos, o para contar también las excepciones resueltas y archivadas.

### Decir cuándo alertar

En **Cuándo alertar**, elige una **Condición**, el **Número de excepciones** y una **Ventana de tiempo**. La frase de debajo repite la regla con palabras sencillas. El gráfico que hay debajo cuenta las excepciones coincidentes en cada ventana de las últimas horas, dibuja el número de la regla como una línea e indica cuántas veces habría alertado la regla. Su botón propone un número que la regla no habría superado en ese tiempo. **Alertar sobre** elige qué compara la regla: **Excepciones**, **Excepciones nuevas**, **Excepciones que volvieron** o **Un aumento sobre lo habitual**. El gráfico solo se dibuja para **Excepciones**. Con **Inusualmente alto**, que es lo que configura **Pico de excepciones**, no hay ningún número que introducir: elija una **Sensibilidad** en su lugar.

### Elegir qué pasa

En **Qué pasa**, elige **Crear una alerta**, **Declarar un incidente** o **Ambos**, y dale un título y una gravedad. Mientras la regla coincide, el monitor muestra el estado indicado en **Más campos**; cuando deja de coincidir, el monitor vuelve a su estado predeterminado y la alerta o el incidente se resuelve solo.

### Crear el monitor

Haz clic en **Crear monitor**. El monitor se abre en su página **Vista general**, y su primera evaluación se ejecuta en menos de un minuto.
:::

## Qué consulta

| Campo | Con qué coincide | Predeterminado |
| --- | --- | --- |
| **El mensaje contiene** | Excepciones cuyo mensaje contiene este texto, sin distinguir mayúsculas y minúsculas. | Vacío: todas las excepciones |
| **Tipos de excepción** | Excepciones de cualquiera de estos tipos, separados por comas, como `TypeError, NullReferenceException`. El nombre del tipo debe coincidir exactamente. | Vacío: todos los tipos |
| **Entornos** | Excepciones de cualquiera de estos entornos, separados por comas; consulta [Entornos](#entornos). | Vacío: todos los entornos |
| **Ventana de tiempo** (en **Cuándo alertar**) | Excepciones de los últimos 5 segundos hasta las últimas 24 horas. | **Últimos 5 minutos** |
| **Filtrar por servicio** (en **Más campos**) | Excepciones de cualquiera de los servicios elegidos. | Vacío: todos los servicios |
| **Filtrar por entidad de infraestructura** (en **Más campos**) | Excepciones de cualquiera de los hosts, pods, contenedores y otras entidades elegidos. | Vacío: todas las entidades |
| **Solo excepciones no controladas** (en **Más campos**) | Solo las excepciones que nada capturó, como un fallo: las que el explorador de excepciones marca como **No controlado**. Una excepción que no indica si se capturó cuenta como gestionada. | Desactivado |
| **Excluir tipos de excepción** (en **Más campos**) | Todas las excepciones salvo las de estos tipos, separados por comas, como `ANR, Hang`. El nombre del tipo debe coincidir exactamente. Un tipo indicado aquí queda fuera aunque **Tipos de excepción** también lo indique. | Vacío: no se excluye ningún tipo |
| **Incluir excepciones resueltas** (en **Más campos**) | Contar también las excepciones marcadas como resueltas. | Desactivado |
| **Incluir excepciones archivadas** (en **Más campos**) | Contar también las excepciones archivadas. | Desactivado |

Todos los filtros que definas deben coincidir para que una excepción se cuente.

### Entornos

Los entornos proceden del atributo de recurso de OpenTelemetry `deployment.environment` de cada excepción, el mismo valor que el explorador de excepciones filtra con `env:production`. Escribe un entorno, o varios separados por comas; una excepción se cuenta cuando su entorno coincide con alguno de ellos.

La coincidencia es exacta y distingue mayúsculas y minúsculas: `production` no coincide con `Production` ni con `prod`. Las excepciones sin entorno no se cuentan cuando este filtro está definido. Déjalo vacío para contar las excepciones de todos los entornos, incluidas las que no tienen ninguno.

El filtro de entorno se combina con todos los demás filtros, así que un monitor limitado a un servicio de telemetría y a `production` solo cuenta las excepciones de producción de ese servicio.

Al crear el monitor mediante la API, define `environments` en el `exceptionMonitor` del paso como una lista de nombres de entorno:

```json
{
  "exceptionMonitor": {
    "telemetryServiceIds": [],
    "environments": ["production"],
    "exceptionTypes": [],
    "message": "",
    "includeResolved": false,
    "includeArchived": false,
    "lastXSecondsOfExceptions": 300
  }
}
```

Mediante la API, **Solo excepciones no controladas** es `unhandledOnly` y **Excluir tipos de excepción** es `excludedExceptionTypes`, una lista de nombres de tipo. La recomendación **App Crashes** de una aplicación móvil define ambos, para contar sus fallos y no sus bloqueos:

```json
{
  "exceptionMonitor": {
    "unhandledOnly": true,
    "excludedExceptionTypes": ["ANR", "Hang"]
  }
}
```

## Cómo se evalúa

- **Cada minuto.** Un monitor de excepciones no lo comprueban sondas, así que no tiene intervalo que configurar ni página **Sondas e intervalo**.
- **Ocurrencias, no tipos de excepción.** El monitor cuenta cada vez que una excepción que coincide ocurrió dentro de la **Ventana de tiempo**. Una excepción lanzada 40 veces cuenta 40.
- **El fallo de una aplicación móvil cuenta cuando llega.** Una aplicación que falla envía el fallo la próxima vez que se abre, a menudo horas después, con la hora en que ocurrió. Por eso sus fallos, ANR y bloqueos cuentan en la ventana en la que llegan, cada uno una vez, también para **Excepciones nuevas** y las proporciones de sesiones y de instalaciones, y la alerta dice cuándo ocurrieron. Lo que llega más de un día después de ocurrir no se cuenta, así que un cajón de dispositivos viejos que se encienden no alerta a nadie. Lo mismo vale para los fallos que comunican [los SDK de Sentry](/docs/telemetry/compatible-endpoints#sdk-de-sentry).
- **Las excepciones resueltas y archivadas quedan fuera.** Salvo que actives **Incluir excepciones resueltas** o **Incluir excepciones archivadas**, las ocurrencias de una excepción que marcaste como resuelta o archivaste no cuentan. Por eso, marcar una excepción como resuelta puede cerrar el incidente que abrió. Cuando una excepción resuelta vuelve a ocurrir, se marca automáticamente como no resuelta y vuelve a contarse.
- **Sin excepciones, el recuento es 0.**
- **La caída del propio OneUptime no es silencio.** Mientras la ventana de tiempo contenga un periodo en el que OneUptime no recibía datos (se estaba reiniciando, actualizando o poniéndose al día), la comprobación espera: el estado no cambia y no se abre ni se resuelve ningún incidente ni alerta. Consulta [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criterios de arriba abajo.** Decide el primer criterio que coincide, así que pon primero el más grave.

Cada cambio de estado, con su motivo, queda registrado en la **Cronología de estados** del monitor.

## Criterios

Los criterios de un monitor de excepciones tienen ocho clases de **Tipo de filtro**: **Número de excepciones**, el número de excepciones que coincidieron en la ventana, y **Excepciones nuevas**, **Excepciones con regresión**, **Aumento de excepciones (en %)**, **Sesiones con excepciones (en %)**, **Sesiones**, **Instalaciones con excepciones (en %)** e **Instalaciones**, descritos más abajo. **Cuándo alertar** configura un criterio, cuya **Condición** es **Más de**, **Al menos**, **Menos de**, **Como mucho**, **Exactamente**, **Inusualmente alto**, **Inusualmente bajo** o **Inusualmente alto o bajo**. Para varios criterios, o uno con más de un filtro, haz clic en **Editar como criterios propios** en **Más campos** de **Qué pasa**: cada criterio tiene allí una **Condición de filtro** y un **Valor**.

| Condición de filtro | Coincide cuando el recuento de excepciones está… |
| --- | --- |
| **Mayor que** | por encima del valor |
| **Mayor o igual que** | en el valor o por encima |
| **Menor que** | por debajo del valor |
| **Menor o igual que** | en el valor o por debajo |
| **Igual a** | exactamente en el valor |
| **Distinto de** | en cualquier valor menos ese |
| **Anómalamente alto** | por encima del rango esperado para esta hora de la semana |
| **Anómalamente bajo** | por debajo de ese rango |
| **Anómalo** | fuera de ese rango, en cualquier sentido |

Las condiciones de anomalía no llevan **Valor**. Elige una **Sensibilidad** (Baja, Media, la predeterminada, o Alta) y, en los criterios propios, una **Ventana de referencia** de 14 (la predeterminada), 28, 60 o 90 días. Solo **Número de excepciones** las tiene: consulte [Picos frente a lo normal](#picos-frente-a-lo-normal).

Un monitor de excepciones creado en Crear monitor empieza con la regla de lo que elegiste en **¿Sobre qué debe avisarte este monitor?**:

| Opción | Regla | Qué pasa |
| --- | --- | --- |
| **Cualquier excepción** | **Más de** `0` en **Últimos 5 minutos** | Crea una alerta, que se resuelve sola |
| **Demasiadas excepciones** | **Más de** `20` en **Últimos 5 minutos** | Crea una alerta, que se resuelve sola |
| **Una excepción nueva** | **Excepciones nuevas**: **Más de** `0` en **Últimos 10 minutos** | Crea una alerta, que se resuelve sola |
| **Vuelve una excepción resuelta** | **Excepciones que volvieron**: **Más de** `0` en **Últimos 10 minutos** | Crea una alerta, que se resuelve sola |
| **Pico de excepciones** | **Inusualmente alto** en **Últimos 15 minutos** | Crea una alerta, que se resuelve sola |

Un monitor de excepciones creado mediante la API o Terraform solo tiene los criterios que usted le dé. Sin ninguno nunca se evalúa y se queda en el estado en el que empezó. Estos dos son un comienzo:

| Criterio | Filtro | Efecto |
| --- | --- | --- |
| Comprobar si … tiene excepciones | **Número de excepciones** **Mayor que** `0` | Pone el monitor fuera de línea y declara un incidente que se resuelve solo |
| Comprobar si … no tiene excepciones | **Número de excepciones** **Igual a** `0` | Pone el monitor en línea |

## Excepciones nuevas, que vuelven y en aumento

Además de cuántas excepciones hubo, un monitor de excepciones puede alertar sobre lo que un rastreador de errores destaca primero. Cada uno se lee solo cuando un criterio lo comprueba.

| Tipo de filtro | Qué cuenta en la ventana |
| --- | --- |
| **Excepciones nuevas** | Excepciones coincidentes vistas por primera vez que no están resueltas ni archivadas. |
| **Excepciones con regresión** | Excepciones coincidentes que usted resolvió, que volvieron y siguen abiertas. |
| **Aumento de excepciones (en %)** | Cuánto supera el número de excepciones coincidentes a lo habitual: el día anterior a la ventana, por ventana de su duración, al menos una. Diez excepciones tras un día tranquilo dan 900 %. |

Las excepciones nuevas y las que vuelven se filtran por servicio, tipo de excepción, entorno y mensaje, y también por entidad de infraestructura: una excepción cuenta cuando una de sus ocurrencias en la ventana vino de una de las entidades elegidas.

## Una proporción de sesiones

Una aplicación instalada en miles de teléfonos siempre tiene algunos fallos, así que lo que su equipo quiere saber es si la tasa de fallos sube. Para una aplicación cuyos spans llevan `session.id`, como una aplicación móvil, un monitor de excepciones puede alertar sobre la proporción de sesiones en las que ocurrió una excepción. Ambos se leen solo cuando un criterio los comprueba.

| Tipo de filtro | Qué lee en la ventana |
| --- | --- |
| **Sesiones con excepciones (en %)** | La proporción de las sesiones de la ventana en las que ocurrió una excepción coincidente. Sin ninguna sesión en la ventana no hay proporción, y ningún criterio sobre ella coincide. |
| **Sesiones** | Las sesiones de la ventana: los `session.id` distintos de los spans de los servicios del monitor. Combínalo con la proporción, para que una proporción calculada sobre unas pocas sesiones no alerte. |

Con **Solo excepciones no controladas** activado y los tipos `ANR` y `Hang` excluidos, la proporción es la tasa de fallos de una aplicación móvil. La recomendación **App Crash Rate** de una aplicación móvil alerta cuando falla más del 1,09 % de las sesiones de una hora, la tasa que Android vitals considera mal comportamiento, siempre que la hora tenga al menos 250 sesiones. **App ANR Rate** cuenta solo `ANR` y `Hang`, por encima del 0,47 %. Para escribir tú mismo una regla así, elige **Una proporción de sesiones** en **Alertar sobre** de **Cuándo alertar**.

## Una proporción de instalaciones

A lo largo de un día, la tasa que Android vitals evalúa y que muestra Play Console es la proporción de las instalaciones de una aplicación que tuvieron un fallo: alguien cuya aplicación falla cinco veces es una sola instalación con fallos. Para una aplicación móvil cuya telemetría identifica su instalación, un monitor de excepciones puede alertar sobre esa proporción, junto a la proporción de sesiones o en su lugar.

| Tipo de filtro | Qué lee en la ventana |
| --- | --- |
| **Instalaciones con excepciones (en %)** | La proporción de las instalaciones de la ventana en las que ocurrió una excepción coincidente. Sin ninguna instalación en la ventana no hay proporción, y ningún criterio sobre ella coincide. |
| **Instalaciones** | Las instalaciones de la ventana: las instalaciones distintas que nombran los spans de los servicios del monitor. Combínalo con la proporción, para que una proporción calculada sobre unas pocas instalaciones no alerte. |

Una instalación es lo que indica el recurso de la aplicación: el `app.installation.id` que definen OpenTelemetry Android 1.1 y posteriores o, si no, el `device.id` de una aplicación de iOS, su identificador de proveedor. Una instalación de Android termina cuando se desinstala la aplicación, así que una reinstalación es una instalación nueva. Una de iOS dura mientras alguna de las aplicaciones del proveedor siga en el dispositivo, así que reinstalar la única es una instalación nueva, y reinstalar una de dos no lo es. Una instalación es de la ventana cuando su aplicación envió un span en ella. Un fallo cuenta aunque su instalación no haya enviado ninguno, como ocurre con un fallo de iOS que MetricKit informa un día después, y la proporción nunca supera el 100 %.

**Daily Crash Rate** alerta cuando falla más del 1,09 % de al menos 250 instalaciones en un día, y **Daily ANR Rate** cuando más del 0,47 % de ellas tiene un ANR o un bloqueo. Para escribir tú mismo una regla así, elige **Una proporción de instalaciones** en **Alertar sobre** de **Cuándo alertar**.

## Picos frente a lo normal

**Pico de excepciones** compara la ventana con las mismas horas de las semanas anteriores, no con un número fijo. Un pico de lunes por la mañana es normal un lunes por la mañana, el mismo recuento a las 3 de un domingo no lo es, y una subida lenta durante varios días se nota en cuanto sale del rango de la semana pasada.

| Ajuste | Qué hace | Predeterminado |
| --- | --- | --- |
| **Sensibilidad** | Cuánto debe alejarse una ventana del rango habitual: 4 desviaciones estándar en Baja, 3 en Media, 2 en Alta. | Media |
| **Ventana de referencia** (en **Más campos**) | Cuánto historial se usa para aprender: 14, 28, 60 o 90 días. | 14 días |
| **Desviaciones estándar** (en **Más campos**) | Un número propio en lugar del que fija **Sensibilidad**. | Vacío |
| **Mínimo de excepciones** (en **Más campos**) | El menor número de excepciones en una ventana que puede alertar: 20 en Baja, 10 en Media, 5 en Alta. | Vacío |

- **Usa sus filtros.** El historial se lee con los filtros del propio monitor, así que un monitor de un tipo de excepción se compara con el historial de ese tipo, y las excepciones resueltas y archivadas quedan fuera de ambos.
- **La calma cuenta.** Una ventana sin excepciones forma parte de lo normal, así que el rango de un servicio tranquilo sigue siendo pequeño. Sus primeras excepciones no alertan, por **Mínimo de excepciones**, y una ráfaga real sí.
- **Un servicio nuevo espera.** Hasta que un servicio tiene dos semanas de historial, el criterio sigue aprendiendo y no se activa, por muchas excepciones que lance. El historial solo llega hasta donde OneUptime conserva las excepciones: 15 días si no lo ha cambiado, y un servicio conservado menos de dos semanas nunca tiene suficiente.
- **La alerta dice por qué.** Nombra el rango esperado y cuánto se alejó la ventana. Cada comprobación escribe lo mismo en la **Cronología de estados**, o que aún está aprendiendo.

## Ejemplo práctico: solo las excepciones de producción

Quieres un incidente cada vez que la API lance una excepción en producción, y nada para staging. Eliges **Cualquier excepción**, pones **Entornos** en `production`, dejas la **Ventana de tiempo** en **Últimos 5 minutos** y eliges **Declarar un incidente** en **Qué pasa**. En los últimos cinco minutos:

| Excepciones | Entorno | Estado | ¿Se cuenta? |
| --- | --- | --- | --- |
| `TypeError` × 3 | `production` | Activa | Sí: 3 |
| `TypeError` × 40 | `staging` | Activa | No: otro entorno |
| `TimeoutError` × 2 | ninguno | Activa | No: sin entorno |
| `NullReferenceException` × 4 | `production` | Resuelta después de ocurrir | No: resuelta |

El **Número de excepciones** es 3, así que **Más de** `0` coincide: el monitor pasa a fuera de línea y se declara un incidente. Cuando pasan cinco minutos sin ninguna excepción de producción activa, la regla deja de coincidir, el monitor vuelve a su estado predeterminado y el incidente se resuelve solo.

## Solución de problemas

:::details Las excepciones aparecen en el explorador, pero el monitor cuenta 0
Compara el valor de **Entornos** con el filtro `env:` del explorador: la coincidencia es exacta y distingue mayúsculas y minúsculas, y las excepciones sin entorno quedan fuera cuando el filtro está definido. Después comprueba si esas excepciones están resueltas o archivadas. Abre la página **Criterios** del monitor (en **Configuración**) y haz clic en **Editar criterios**: **Excepciones coincidentes** muestra con qué coinciden los filtros.
:::

:::details El incidente se resolvió cuando resolví la excepción
Es lo esperado. Las excepciones resueltas no se cuentan, así que el recuento bajó y el criterio dejó de coincidir. Si la excepción vuelve a ocurrir, se marca como no resuelta y vuelve a contarse. Activa **Incluir excepciones resueltas** para contarlas de todos modos.
:::

:::details Un filtro de tipo de excepción no coincide con nada
Los **Tipos de excepción** se comparan exactamente con el nombre de tipo con el que se notificó la excepción, como `TypeError`. Copia el tipo desde el explorador de excepciones.
:::

:::details Una regla de pico de excepciones nunca alerta
Consulte la **Cronología de estados**: indica el rango esperado, el recuento necesario para alertar o que la regla aún está aprendiendo. Un servicio necesita dos semanas de historial, así que una retención inferior a dos semanas lo mantiene aprendiendo. Si el recuento se queda por debajo de **Mínimo de excepciones**, bájelo en **Más campos** o elija una **Sensibilidad** más alta.
:::

## Próximos pasos

:::cards
- [Monitor de trazas](/docs/monitor/traces-monitor): Alerta sobre spans y endpoints que fallan.
- [Monitor de registros](/docs/monitor/logs-monitor): Alerta sobre el volumen y el contenido de los registros.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Escribe títulos y descripciones de alerta útiles.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Envía excepciones a OneUptime.
:::

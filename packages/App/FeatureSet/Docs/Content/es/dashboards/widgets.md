# Widgets del panel

Un widget es una casilla de un panel. Esta página enumera cada widget del catálogo **Añadir widget**, lo que muestra y los ajustes que importan, en los mismos grupos que el catálogo. Para colocar widgets en la cuadrícula y guardarlos, consulta [Crear un panel](/docs/dashboards/authoring).

:::cards
- [¿Qué widget debo usar?](#qué-widget-debo-usar): Elige según la pregunta que responde la casilla.
- [Gráficos y números](#gráficos-y-números): Gráfico, Valor, Indicador y Tabla, a partir de una consulta de métricas.
- [Registros, trazas y seguridad](#registros-trazas-y-seguridad): Gráficos de volumen, flujos en vivo y listas.
- [Ordenar listas y tablas](#ordenar-listas-y-tablas): Ordena por una columna y fija el orden que ven todos.
- [Cuando un widget no se puede mostrar](#cuando-un-widget-no-se-puede-mostrar): Qué muestra un widget roto y cómo arreglarlo.
:::

## ¿Qué widget debo usar?

Parte de la pregunta que tiene que responder la casilla:

| La pregunta | El widget |
| --- | --- |
| ¿Cómo ha cambiado una métrica con el tiempo? | **Gráfico** |
| ¿Cuántos registros, de qué gravedad, a lo largo del tiempo? | **Gráfico de registros** |
| ¿Qué tan rápidas son las peticiones, y cuántas fallan, a lo largo del tiempo? | **Gráfico de trazas** |
| ¿Cuál es un número concreto ahora mismo? | **Valor**, o **Indicador** cuando tiene un rango conocido |
| ¿Qué hosts, servicios o endpoints destacan? | **Tabla** o **Tabla de trazas** |
| ¿Qué está pasando ahora mismo? | **Flujo de registros**, **Lista de trazas**, **Lista de incidentes** o **Lista de alertas** |
| ¿Están todos nuestros sitios en funcionamiento? | **Lista de monitores** |
| ¿Mantenemos la fiabilidad que prometimos? | **SLO** o **Lista de SLO** |
| ¿La gente completa un flujo, y vuelve? | **Embudo** o **Retención de usuarios** |
| ¿En qué estado están nuestros clústeres y hosts? | Un widget del grupo Infraestructura |
| ¿Dónde está nuestra red en el mundo, y qué está caído? | **Mapa de red** |
| ¿Cuánto cuestan nuestras nubes, y qué equipo lo gasta? | **Costo de nube** |
| ¿Un encabezado, una nota, la hora en otra oficina? | **Texto** o **Reloj** |
| ¿Datos guardados fuera de OneUptime? | Un widget del grupo Fuentes de datos externas |
| ¿Algo que ningún widget cubre? | **HTML**, una vez que estés seguro de que ningún otro widget lo hace |

```mermaid title="Elegir un widget, una pregunta cada vez"
flowchart TB
    q1("¿Cambia la respuesta<br/>con el tiempo?") -->|"Sí"| w1["Gráfico, Gráfico de<br/>registros o Gráfico<br/>de trazas"]
    q1 -->|"No"| q2("¿Es un solo número?")
    q2 -->|"No"| q3("¿Son cosas y<br/>su estado?")
    q2 -->|"Sí"| w2["Valor, o Indicador si<br/>el rango es conocido"]
    q3 -->|"Sí"| w3["Un widget de lista,<br/>o una tabla"]
    q3 -->|"No"| w4["Texto, Reloj<br/>o HTML"]
```

La mayoría de los paneles combinan unos pocos: un gráfico arriba, uno o dos valores al lado, un encabezado de texto y una o dos listas debajo.

## Gráficos y números

Estos cuatro widgets leen una consulta de métricas, construida igual que en el explorador de métricas: elige una métrica y una agregación, añade filtros de atributos, y agrupa por un atributo para obtener una serie por valor.

### Gráfico

Una serie temporal de una o varias consultas de métricas a lo largo del intervalo de tiempo del panel. **Tipo de gráfico** la dibuja como un gráfico de líneas, de barras, de áreas, de áreas apiladas o circular. **Añadir consulta** añade otra consulta de métricas, y **Añadir fórmula** una fórmula para combinarlas con `+`, `-`, `*`, `/`, `%`, `^` y paréntesis, como en `(1 - a) * 100`. Los **Ajustes de visualización** de cada consulta añaden una leyenda y una unidad, un color, líneas de advertencia y críticas, y una tasa por segundo para los contadores que solo crecen.

Cada consulta dibuja su propio gráfico, uno debajo de otro en el widget. Para dibujar en cambio una consulta en el gráfico de la consulta anterior, como más líneas sobre los mismos ejes, activa **Superponer con la consulta anterior** en sus **Ajustes de visualización**: por ejemplo, `mem_used` y `mem_total` en un solo gráfico. Todas las consultas después de la primera tienen el interruptor, y cada consulta que lo tiene activado se une al mismo gráfico, así que tres o más consultas pueden compartir uno. Desactívalo para que la consulta vuelva a tener su propio gráfico.

Un gráfico superpuesto toma su título, su tipo de gráfico y su eje de valores izquierdo de su primera consulta, así que una consulta en él se lee en la unidad de esa consulta cuando se puede. Una consulta en otra unidad del mismo tipo se dibuja en la unidad del gráfico, como megabytes en un gráfico en gigabytes, o segundos en un gráfico en milisegundos. Una consulta en una unidad de otro tipo, como bytes en un gráfico en porcentaje, se dibuja sobre un segundo eje de valores a la derecha del gráfico, en su propia unidad, y el interruptor lo indica. La leyenda bajo el gráfico nombra la unidad de cada eje y el eje sobre el que se dibuja cada serie. Solo un tercer tipo de unidad no encaja en ningún eje: se dibuja con una escala propia, sin eje, y el gráfico y el interruptor lo indican. Lee sus valores en la leyenda y en la información emergente, o dale a esa consulta su propio gráfico para leerla sobre un eje.

Úsalo cuando la forma de la línea cuenta la historia: latencia, errores, rendimiento o profundidad de una cola.

### Valor

Un número grande con un minigráfico: el valor de la consulta en todo el intervalo de tiempo, sumado para una suma o un recuento, el más alto para un máximo, el más bajo para un mínimo, y la media en los demás casos. Una flecha compara la segunda mitad del intervalo con la primera, cada mitad calculada del mismo modo, coloreada según **Dirección de la tendencia**: si un valor más alto es mejor o peor, o deducido del nombre de la métrica. Señala la flecha para ver el valor de cada mitad, y el minigráfico para leer el valor y la hora de cualquier punto. **Umbral de advertencia** pone el fondo amarillo y **Umbral crítico** rojo en cuanto el valor los alcanza. En los **Ajustes de visualización** de la consulta, **Convertir a tasa por segundo** lo convierte en una tasa, como peticiones por segundo para un recuento de peticiones, y **Unidad** fija la unidad en la que se escribe.

Úsalo cuando un número responde a la pregunta: la tasa de errores, la latencia P95 o las peticiones atendidas hoy.

### Indicador

Un dial entre un mínimo y un máximo, 0 y 100 si no los defines, con una zona amarilla a partir de **Umbral de advertencia** y una zona roja a partir de **Umbral crítico**.

Úsalo cuando el valor vive en un rango conocido: el uso de CPU o de disco en porcentaje, o la capacidad de una cola.

### Tabla

Valores de métricas como filas. **Agrupar por atributos** da una fila por valor, por ejemplo una por `host.name`; sin ello, cada fila es un intervalo de tiempo. **Métricas y columnas** define las columnas: métricas, y fórmulas sobre ellas, como la disponibilidad en porcentaje. Cuando agrupas, **Reducir a lo largo del tiempo** convierte la serie de cada fila en un solo valor: el último valor, la media, la suma, el mínimo o el máximo.

Activa **Colorear por umbrales** en una columna para colorear sus valores: un valor que alcanza el **Umbral de advertencia** se vuelve ámbar, con un triángulo, y uno que alcanza el **Umbral crítico** se vuelve rojo y en negrita, con un círculo. Una columna de porcentaje empieza en 80 y 90. Para una columna en la que los valores bajos son el problema, como el espacio libre en disco, elige **Más bajo es peor** en **Dirección**.

Los umbrales leen el número que muestra la tabla, así que una métrica de uso enviada como una fracción de 1, como `system.cpu.utilization`, se muestra y se compara como porcentaje. En **Colores de los umbrales**, **Fondo de color** rellena toda la celda en lugar de colorear el número.

Úsala para un desglose en lugar de una tendencia: los hosts más ruidosos, los errores por servicio, las peticiones por endpoint.

### Asignaciones de valores

Un número puede decir lo que significa. En **Asignaciones de valores**, en los ajustes de un valor o de la columna de una tabla, indica cómo se muestran algunos de sus valores: `DOWN` en rojo para 101, verde de 0 a 80, o `UNKNOWN` en gris cuando no llega nada. Cada asignación es para uno de estos tres casos:

- **Valor**: un número o un texto, como 101 o `failed`.
- **Rango**: todos los números de uno a otro, ambos incluidos. Deja un extremo vacío si no hay límite por ese lado.
- **Sin datos**: no hay ningún valor.

Dale un texto, un color o ambos. Con solo un color, el número se queda, en ese color. Un texto ocupa el lugar del número, salvo que actives **Mostrar el valor junto a su texto**. Igual que los umbrales, las asignaciones leen el número que muestra el widget, y el color de una asignación se impone al de un umbral.

Si dos coinciden con un mismo valor, se aplica la primera de la lista; arrástralas al orden que quieras. Con rangos de 0 a 80 y de 80 a 95, una lectura de 80 está en el primero.

### Seguir un monitor

Un número puede parecer normal mientras lo que mide está caído. Elige un monitor en **Estado del monitor**, en los ajustes de un valor o de un gráfico, y el widget lo dice mientras ese monitor no esté operativo. Un valor muestra el estado del monitor, como «Sin conexión», en el color del estado, con el número al lado. Un gráfico muestra el estado junto a su título y conserva sus líneas. Cuando el monitor se recupera, el widget vuelve por sí solo a la normalidad en su siguiente actualización.

Quien no puede ver el monitor ve el widget sin el estado.

## Texto, reloj y HTML

Estos widgets no necesitan ninguna fuente de datos.

### Texto

Una línea o un bloque de texto, para un encabezado, una nota o enlaces a tus runbooks. Activa **Markdown** para dibujar encabezados, enlaces, listas, código y tablas; si no, el texto se muestra tal como lo escribes, en negrita, cursiva o subrayado si quieres.

### Reloj

La hora actual en cualquier zona horaria, en dígitos o en una esfera analógica, con una etiqueta como "Oficina de Sídney". Sin zona horaria, muestra la de cada espectador. Añade uno por oficina para ver quién está despierto.

### HTML

Tu propio HTML, CSS y JavaScript, dibujado como un widget. Sus ajustes son el cuerpo HTML, una hoja de estilos opcional, un script opcional y tres interruptores de permisos.

Úsalo cuando necesites algo que ningún widget integrado cubre: una insignia incrustada de un tercero, una tabla obtenida de una API interna, una leyenda personalizada o un conjunto de enlaces con estilo a tus propias herramientas.

#### Qué puede y qué no puede hacer

El widget se renderiza en un marco aislado (sandbox) en su propio origen aislado. Dentro de ese marco tu código puede hacer más o menos cualquier cosa: construir el DOM, ejecutar temporizadores, hacer peticiones a cualquier URL, dibujar en un canvas.

Lo que no puede hacer es llegar a la página de OneUptime que lo rodea. No tiene acceso al DOM del panel, a las cookies, al almacenamiento local ni a la sesión de la API, y no puede hacer que la pestaña del navegador navegue a otra página. Eso se cumple tanto si el panel es privado como si se comparte públicamente.

Dos consecuencias que conviene conocer antes de pegar algo:

- Un `fetch` desde el widget es una petición entre orígenes desde un origen opaco, así que el servidor al que llamas tiene que permitirla con CORS. Llamar a la API de OneUptime desde aquí no está soportado.
- El widget empieza transparente. Define un fondo en `body` en tu CSS si quieres que llene la tarjeta. En el tema oscuro su texto empieza claro y su elemento `<html>` tiene la clase `dark`: empieza una regla CSS con `html.dark` para dar estilo solo al tema oscuro.

#### Usar las variables del panel

Escribe `{{variableName}}` en cualquier parte del HTML, el CSS o el JavaScript y se sustituye por el valor actual de esa variable antes de que el widget se renderice. Elegir un valor nuevo vuelve a renderizar el widget. Un marcador que nombra una variable que no existe se deja tal cual.

Los scripts reciben los mismos valores, más el intervalo de tiempo del panel, en `window.ONEUPTIME`:

```javascript title="window.ONEUPTIME"
window.ONEUPTIME.variables.environment; // current value, or "" if unset
window.ONEUPTIME.startDate; // ISO 8601 string, start of the dashboard's time range
window.ONEUPTIME.endDate; // ISO 8601 string, end of it
```

El widget se recarga cada vez que el panel se actualiza, así que un widget que obtiene sus propios datos sigue el ritmo del intervalo de actualización.

#### Permisos

**Ejecutar JavaScript** (activado por defecto) ejecuta tu script. Desactívalo para renderizar solo el marcado y los estilos: el script se deja entonces totalmente fuera del widget, en lugar de simplemente bloquearse.

**Abrir enlaces en una pestaña nueva** (activado por defecto) permite que los enlaces y `window.open` abran una pestaña del navegador. Los enlaces siempre se abren en una pestaña nueva; el widget nunca puede hacer navegar al propio panel.

**Permitir el envío de formularios** (desactivado por defecto) permite que un `<form>` dentro del widget se envíe.

Quien puede editar el panel decide lo que ejecuta este widget, y todos los que ven el panel lo ejecutan: en un panel público, eso incluye a los visitantes anónimos. Trata el acceso de edición a un panel con un widget HTML como tratarías el acceso a cualquier otro código que publicas.

## Registros, trazas y seguridad

| Widget | Qué muestra | Ajustes que importan |
| --- | --- | --- |
| **Gráfico de registros** | El volumen de registros a lo largo del tiempo, una serie por gravedad, como barras, líneas o áreas. | Gravedades, texto que contiene el cuerpo, filtros de atributos. |
| **Flujo de registros** | Las últimas líneas de registro que cumplen un filtro. | Gravedad, texto que contiene el cuerpo, filtros de atributos como `@service.name:checkout`, cuántas filas. |
| **Gráfico de trazas** | Número de peticiones, número de errores o tiempo de respuesta (medio, mínimo, máximo, de P50 a P99) a lo largo del tiempo. | La métrica, qué spans contar, y un atributo por el que dividir las series. |
| **Lista de trazas** | Las últimas trazas, con su duración y su estado. | Estado, cuántas filas. |
| **Tabla de trazas** | Los principales nombres de span, estados o valores de atributo por número de peticiones, con los tiempos de respuesta mediano, medio, mínimo y máximo. | Por qué agrupar las filas, y qué spans contar. |
| **Eventos de seguridad** | Los últimos eventos de seguridad, con su gravedad, su clase de evento y su host. | Gravedades, clases de evento, texto que contiene el mensaje. |
| **Flujo de eventos de seguridad** | Un flujo de eventos de seguridad desde su origen, pasando por su clase de evento, hasta su gravedad. | Gravedades, cuántos eventos. |

Los widgets de trazas solo cuentan los spans raíz, como hace el explorador de trazas, salvo que incluyas los spans hijos en sus ajustes. Un patrón habitual es un gráfico de latencia arriba con una lista de trazas lentas debajo.

## Incidentes, alertas y monitores

| Widget | Qué muestra | Filtros |
| --- | --- | --- |
| **Lista de incidentes** | Los incidentes con su estado y su gravedad. | Sin resolver, reconocidos o resueltos; gravedad, estado, monitores y etiquetas. |
| **Lista de alertas** | Las alertas con su estado y su gravedad. | Sin resolver, reconocidas o resueltas; gravedad, estado, monitores y etiquetas. |
| **Lista de monitores** | Los monitores con su estado actual. | Operativos o no, estado, tipo de monitor y etiquetas, o una **Variable de etiqueta** que los espectadores eligen en la barra de herramientas. |

Como la mayoría de los widgets de lista, estos tres pueden dibujar un panal de celdas coloreadas por estado en lugar de una tabla: elígelo en **Modo de visualización**. Muestran el estado actual, sea cual sea el intervalo de tiempo del panel.

## Objetivos de nivel de servicio

### SLO

Un único objetivo de nivel de servicio, dibujado como un solo número o como una línea a lo largo del tiempo.

**Ajustes**: qué SLO, o el SLO elegido en una variable del panel; cuál de sus tres números (SLI, Error Budget Remaining o Burn Rate); la visualización Tile o Gráfico; y un título opcional.

- **Mosaico** muestra el número actual, más una segunda línea cuando la hay: el objetivo bajo el SLI, los minutos restantes bajo el presupuesto de errores. Una etiqueta de estado colorea el conjunto.
- **Gráfico** dibuja el mismo número a lo largo del intervalo de tiempo del panel, con el objetivo marcado como una línea discontinua en la serie del SLI. El worker de evaluación escribe el historial cada pocos minutos, así que un SLO recién creado aparece vacío en el gráfico hasta que se evalúa por primera vez.

Úsalo cuando el panel responde a "¿cumplimos lo que prometimos?" más que a "¿qué está pasando ahora mismo?".

El widget SLO funciona en los [paneles públicos](/docs/dashboards/sharing). Lo que se publica son las cifras principales del SLO (su nombre, su objetivo, el SLI actual, el presupuesto de errores restante, la tasa de consumo y el estado), sea cual sea la que dibuja el widget. Su definición sigue siendo privada: los monitores que vigila, sus etiquetas, su descripción, su consulta y su calendario de evaluación nunca se envían a un visitante público. Un widget Tile solo publica esas cifras actuales; un widget Gráfico publica además el historial de la única serie que dibuja, y nada más.

### Lista de SLO

Cada SLO con su estado, su SLI, su presupuesto de errores y su tasa de consumo, primero los que tienen menos presupuesto. Fíltrala por estado o etiquetas, o por una **Variable de etiqueta** que los espectadores eligen en la barra de herramientas. [Métricas y paneles de SLO](/docs/slo/metrics) muestra los dos widgets de SLO en acción.

## Analítica de producto

| Widget | Qué muestra |
| --- | --- |
| **Embudo** | Un embudo guardado en la página **Embudos** de una aplicación RUM: de las personas que hicieron su primer paso en el intervalo de tiempo del panel, cuántas pasaron a cada paso siguiente. |
| **Retención de usuarios** | Una tabla de retención guardada en su página **Retención de usuarios**: personas agrupadas según cuándo hicieron por primera vez su evento inicial, y la proporción de cada grupo que volvió en cada periodo posterior, con **Todas las cohortes** encima. |

Guarda primero el embudo o la tabla de retención en su página (consulta [Embudos y tablas de retención guardados](/docs/rum/product-analytics#embudos-y-tablas-de-retención-guardados)) y luego elígelo en los ajustes del widget. El widget toma su nombre como título salvo que le des uno, y lo vuelve a leer en cada actualización, de modo que un cambio guardado en la página se ve en el panel. **Abrir en Embudos** o **Abrir en Retención de usuarios** lo abre en su página, en el intervalo de tiempo del panel. Verlo requiere lo mismo que ver la página. Un panel público solo muestra su título: sus cifras cuentan a los usuarios finales de tu aplicación. Un widget demasiado estrecho para todos los periodos de su tabla muestra los primeros que caben e indica debajo de la tabla cuántos más hay; esa línea también abre la tabla en su página.

## Infraestructura

Cada uno de estos widgets lista los recursos que un agente o un colector comunica a OneUptime. Acótalos por clúster, host o espacio de nombres en sus filtros, y muéstralos como una lista o como un panal.

| Grupo | Widgets | Los alimenta |
| --- | --- | --- |
| **Hosts** | **Hosts**, con su estado de conexión, su sistema operativo, su CPU y su memoria | El recolector de cada host: consulta [Qué cuenta como host](/docs/telemetry/hosts#qué-cuenta-como-host) |
| **Kubernetes** | **Pods**, **Nodos**, **Espacios de nombres**, **Despliegues**, **StatefulSets**, **DaemonSets**, **Trabajos**, **CronJobs** | El [Agente de Kubernetes](/docs/monitor/kubernetes-agent) |
| **Docker** | **Hosts**, **Contenedores**, **Imágenes**, **Redes**, **Volúmenes** | El agente de Docker |
| **Docker Swarm** | **Nodos**, **Servicios** | El agente de Docker Swarm |
| **Podman** | **Hosts**, **Contenedores**, **Imágenes**, **Redes**, **Volúmenes** | El agente de Podman |
| **Proxmox** | **Nodos**, **Invitados** | El agente de Proxmox |
| **VMware** | **Hosts**, **Máquinas virtuales** | El agente de VMware, o un vCenter que conectes |
| **XCP-ng** | **Hosts**, **VM** | El agente de XCP-ng |
| **Ceph** | **OSD**, como un muro coloreado por estado, y **Pools** | El agente de Ceph |
| **Cabinas de almacenamiento** | **Volúmenes**, y **Hardware** como un muro coloreado por estado | El agente de cabinas de almacenamiento |
| **Costos de nube** | **Costo de nube**, un total, un desglose o una tendencia del gasto | Los costos que informan tus [cuentas de nube](/docs/telemetry/cloud-accounts) |

Úsalos para tener una página que combine el estado de tu infraestructura con la telemetría de las cargas de trabajo que corren en ella. El widget Costo de nube no es una lista: consulta [Costos de nube](#costos-de-nube).

### Mapa de red

Tus sitios de red dibujados en el mapa del mundo, cada uno fijado en su propia latitud y longitud y coloreado según cómo está. Los sitios cercanos comparten un marcador con el recuento impreso dentro. Apunta a un marcador para leer cómo está cada uno de sus sitios, el peor primero. Haz clic en él para abrir su sitio o, cuando representa varios, para elegir uno de su lista. En un panel público, un marcador dice lo mismo y no abre ninguna página.

Un marcador es rojo cuando uno de sus sitios está sin conexión, ámbar cuando ninguno está sin conexión pero uno está degradado, verde cuando todos sus sitios que tienen estado están operativos, y gris cuando ninguno tiene estado todavía. Un sitio que aún no tiene estado nunca cambia el color de un marcador: pasa el puntero por encima del marcador para leer cuántos de sus sitios no lo tienen. La leyenda bajo el mapa nombra los colores, y la (i) del final dice cuándo toma cada uno un marcador.

El mapa se encuadra en los sitios que dibujó: una red dentro de un solo país llena el encuadre con ese país, y una repartida entre continentes se abre sobre el mundo. Lo bastante cerca, dibuja también las fronteras de estados y provincias. No hay controles de zoom ni de desplazamiento: una casilla de panel es una imagen, y la página Mapa de red, en Red, es donde se amplía el mapa y se recorre la jerarquía.

Encima del mapa indica cuántos sitios están sin conexión y cuántos degradados, porque nadie distingue un punto rojo de dos píxeles entre doscientos verdes a la distancia a la que se mira un panel. Debajo, una línea de cobertura dice lo que el mapa no muestra: los sitios sin coordenadas, y si se alcanzó el límite de filas.

**Ajustes**: título, vista de mapa o de lista, número máximo de sitios dibujados, si se imprimen los nombres de los sitios, y filtros por tipo de sitio y por estado. Los nombres de los sitios se ocultan automáticamente cuando el mapa está demasiado cargado para poder leerlos; la información emergente sigue nombrando cada marcador.

Un sitio solo aparece si tiene coordenadas. Añade la latitud y la longitud en el sitio (o impórtalas desde un CSV) para fijarlo.

## Costos de nube

### Costo de nube

Lo que cuestan tus nubes, junto a los servicios que lo gastan, para el intervalo de tiempo del panel. Lee las mismas cifras que **Nube → Gasto → Costos** y la página de un grupo de costos, en los mismos días.

- **Cubre**: todas las cuentas, una **Cuenta**, un **Grupo de costos** o una **Vista de costos**. Elige la cuenta, el grupo o la vista en el ajuste de debajo.
- **Mostrar**: un total frente al período anterior, un desglose de sus partes más grandes o una tendencia del gasto de cada día.
- **Desglosar por**: servicios, regiones, cuentas o recursos. El desglose de una vista de costos lista sus grupos, y lo que ningún grupo asume.
- **Base de costo**: facturado, amortizado o neto. Vacío, es la del proyecto, con la que se abre Costos.

Las cifras están en la moneda en que las muestra Costos: la moneda en la que se facturan la mayoría de tus cuentas, o dólares estadounidenses cuando sus nubes convierten suficientes. Verlo requiere lo mismo que ver Costos: cada lector ve lo que puede leer. Un panel público solo muestra su título. Consulta [Costos y ahorros de la nube](/docs/telemetry/cloud-costs#informes-y-exportaciones) para los informes y exportaciones de las mismas cifras.

## Fuentes de datos externas

El grupo Fuentes de datos externas dibuja un **Gráfico**, un **Valor**, un **Indicador** o una **Tabla** a partir de un sistema que no es de OneUptime: Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch o cualquier API REST. Conectas el sistema una vez, y luego escribes la consulta de cada widget en el propio lenguaje de ese sistema. [Fuentes de datos externas](/docs/dashboards/data-sources) explica cómo. Un valor y una tabla también admiten [asignaciones de valores](#asignaciones-de-valores), y un valor y un gráfico pueden [seguir un monitor](#seguir-un-monitor).

## Ordenar listas y tablas

Haz clic en el encabezado de una columna para ordenar una lista o una tabla por ella: un primer clic la ordena como dice la tabla de abajo, el siguiente clic al revés, y el de después devuelve el widget a su propio orden. En la columna por la que el widget ya está ordenado, un clic invierte el orden. Una flecha marca la columna por la que están ordenadas las filas.

| Columna | Primer clic | Siguiente clic |
| --- | --- | --- |
| Un estado o una gravedad | Peores primero | Mejores primero |
| Una hora | Más recientes primero | Más antiguos primero |
| Un número | Más altos primero | Más bajos primero |
| Texto | De la A a la Z | De la Z a la A |

Lo peor sigue el orden propio de tu proyecto: el estado de un monitor según su prioridad, la gravedad y el estado de un incidente o una alerta según el orden en que los tienes, y un recurso caído, no preparado o apagado antes que uno sano. La fase de un pod se ordena Failed, luego Unknown, luego Pending y luego Running y Succeeded. El SLI y el presupuesto de errores de un SLO, y el VMID de un invitado de Proxmox, se ordenan de menor a mayor.

Se ordena la lista entera, no solo las filas de la pantalla: una lista que muestra 25 filas, ordenada con los peores primero, muestra los 25 peores de todos. Las filas empatadas conservan el orden propio del widget. Una columna por la que una lista no se puede ordenar entera, como el mensaje de un evento de seguridad, no ordena.

### Tu propio orden

Tu orden es solo tuyo: tu navegador lo recuerda para ese widget en ese panel, así que una recarga o el reinicio de una pantalla mural lo conservan, y nadie más lo ve. El clic que devuelve el widget a su propio orden olvida tu orden, y el widget sigue entonces su propio orden, aunque un editor lo cambie después.

### El orden que ven todos

Para fijar el orden en que un widget se abre para todos, edítalo y elige el orden en **Ordenar**, o haz clic en el encabezado de una columna en su **Vista previa en vivo**, y luego haz clic en **Guardar cambios**. Ves el nuevo orden al instante; quien haya ordenado el widget a su manera conserva su orden.

Las plantillas de panel abren sus listas de hosts, nodos, pods, servicios de Swarm y dispositivos de red con los peores primero.

Mediante la API y Terraform, el orden es el `arguments.sort` del widget: una columna y una dirección, por ejemplo `status:desc`. Un widget de lista rechaza una columna que no tiene, y el error enumera los órdenes que tiene.

## En un panel público

Un [panel público](/docs/dashboards/sharing) dibuja la mayoría de los widgets para sus visitantes, y cada uno muestra solo lo que se configuró para mostrar. Algunos no pueden mostrarse sin una sesión iniciada:

- **Gráfico de registros**, **Gráfico de trazas**, **Tabla de trazas**, **Eventos de seguridad**, **Flujo de eventos de seguridad**, **Embudo**, **Retención de usuarios** y **Costo de nube** indican en su lugar que no están disponibles en los paneles públicos.
- Los widgets de Fuentes de datos externas muestran sus datos cuando leen **Métricas de este proyecto (PromQL)**, nunca sus consultas. Un widget de fuente de datos externa se queda totalmente fuera de un panel público.
- Un widget que [sigue un monitor](#seguir-un-monitor) muestra a los visitantes el nombre y el color del estado mientras el monitor no esté operativo, y nada más sobre el monitor.
- Una columna oculta en una tabla del grupo Fuentes de datos externas nunca se envía a los visitantes, ni siquiera cuando la tabla está ordenada por ella.

## Cuando un widget no se puede mostrar

Un widget que no se puede dibujar muestra **No se pudo mostrar este widget** en su propio lugar, y el resto del panel sigue funcionando. Eso ocurre cuando OneUptime no tiene ningún widget de su tipo (uno que se eliminó, que se escribió mal cuando el panel se creó a través de la API, o que añadió una versión más reciente), o cuando el widget falla al dibujarse, por ejemplo porque sus ajustes guardados están incompletos.

Si puedes editar el panel, haz clic en **Editar widget** sobre él. El panel pasa al modo de edición con los ajustes de ese widget abiertos: corrígelos, o haz clic en **Eliminar widget**, y luego en **Guardar cambios**. Un widget que falló al dibujarse ofrece además **Volver a intentar**, y se vuelve a dibujar en la siguiente actualización automática o cuando cambias el intervalo de tiempo.

A los visitantes de un panel público solo se les dice que el widget no se pudo mostrar.

## Próximos pasos

:::cards
- [Variables y filtros del panel](/docs/dashboards/variables): Deja que los espectadores apunten los widgets a un servicio, un host o un cliente.
- [Fuentes de datos externas](/docs/dashboards/data-sources): Grafica Prometheus, SQL, Loki y más junto a tus propios datos.
- [Crear un panel](/docs/dashboards/authoring): Añade, organiza y guarda widgets.
- [Compartir y paneles públicos](/docs/dashboards/sharing): Comparte el panel fuera de tu equipo.
:::

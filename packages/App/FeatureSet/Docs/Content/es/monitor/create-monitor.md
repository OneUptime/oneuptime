# Crear un monitor

Un monitor comprueba algo que usted opera, como un sitio web, una API, un host o un clúster de Kubernetes, y le avisa cuando deja de funcionar. **Crear monitor** pregunta primero qué monitorear, luego qué comprobar y después con qué frecuencia. Todo, salvo el tipo, el nombre y lo que se comprueba, empieza con valores predeterminados que sirven para la mayoría de los monitores.

Para un sitio web o una API, una configuración guiada le lleva en su lugar desde su dirección hasta un aviso de prueba: haga clic en **Configuración guiada** en la lista vacía de **Monitores**, o en **Cómo funciona**. **Crear monitor** también la ofrece, en cuanto elija **Sitio web** o **API**. Consulte [Saber cuándo tu sitio web o tu API deja de funcionar](/docs/guides/website-down).

> [!NOTE]
> Para crear un monitor necesita el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de monitores o Miembro de monitores, o un rol personalizado con el permiso Create Monitor.

## Qué monitorear

El primer paso pregunta qué monitorear, dónde está y cómo llamarlo.

:::steps
### Abrir Crear monitor

Vaya a **Monitores** y haga clic en **Crear monitor**. El formulario se abre en su primer paso, **Qué monitorear**.

### Elegir el tipo de monitor

La primera pregunta es el **Tipo de monitor**: ¿qué quiere monitorear?

- Los seis tipos que más se crean aparecen primero: **Sitio web**, **API**, **Ping**, **Puerto**, **Certificado SSL** y **Solicitud entrante**, para los heartbeats de tareas cron y webhooks.
- **Más tipos de monitor** lista todos los demás tipos bajo su categoría, como **Infraestructura** (Kubernetes, Docker, host) y **Telemetría** (registros, métricas, trazas). **Manual**, un monitor cuyo estado usted establece, y **Estado de la sonda**, que le avisa cuando una sonda se desconecta, están en **Otro**.
- O escriba en el cuadro de búsqueda. Conoce las palabras que usted ya usa, como `k8s`, `postgres`, `heartbeat` o `tls`, e **Intro** elige la primera coincidencia.

El tipo elegido se reduce a una línea. Haga clic en **Cambiar** para elegir otro; pulse **Escape** mientras elige para conservar el tipo que tenía.

### Introducir dónde está

Un tipo cuya comprobación es de una dirección la pide justo después del tipo: la **URL del sitio web** de un sitio web o de un certificado SSL, la **URL de API** de una API, el host o la dirección IP a la que hacer ping, un host y su **Puerto**, o un servidor NTP. El cuadro muestra un ejemplo. Bajo la dirección de un sitio web o de una API, **Evitar cachés en cada comprobación** explica cómo poner en ella un valor que cambia en cada comprobación. Los demás tipos preguntan dónde mirar en el paso siguiente, como el dominio de un monitor DNS o la conexión de una base de datos.

### Poner nombre al monitor

Rellene el **Nombre**. Tras una dirección se rellena solo, por ejemplo con `example.com`, hasta que escriba uno propio. Se usa en las alertas y en los títulos de los incidentes. **Descripción** y **Etiquetas** son opcionales y esperan en **Más campos**. En un proyecto que usa Red, ahí está también **Sitio de red**: dice dónde está el monitor, y [la salud del sitio lo cuenta](/docs/monitor/network-sites#monitores-en-un-sitio).

Un monitor **Manual** no necesita nada más, así que **Crear monitor** está en este paso. Para cualquier otro tipo, haga clic en **Siguiente**.
:::

## Criterios

El segundo paso pregunta qué comprobar y decide qué cuenta como un problema.

:::steps
### Introducir qué comprobar

Este paso se abre en el resto de lo que lee la comprobación. Un monitor de una dirección la muestra en **Destino del monitor**, con lo demás que necesita, como el método de solicitud de una API; otros tipos piden aquí un dominio, una consulta, un clúster o un filtro de registros. Los ajustes que la mayoría de los monitores nunca cambian, como los tiempos de espera y los reintentos, están plegados en **Más campos**.

En un monitor que comprueban las sondas, **Probar monitor** ejecuta la comprobación una vez antes de guardarlo, en una sonda que comprueba el monitor: haga clic en **Ejecutar prueba**, o elija antes otra sonda en **Seleccionar sonda**. **Resultado de la prueba del monitor** dice qué criterio cumple la respuesta y qué vendría después (el estado, el incidente o la alerta y a quién se avisa), y luego muestra lo que encontró la sonda.

### Revisar los criterios

Debajo, los **Criterios** deciden cuándo el monitor cambia de estado, declara un incidente o crea una alerta. Un monitor nuevo empieza con criterios que sirven para la mayoría de los monitores, cada uno plegado en una línea que dice qué comprueba y qué hace. Un monitor de sitio web nuevo, por ejemplo, se marca sin conexión y declara un incidente cuando el sitio no responde o responde con un código de estado de error.

Haga clic en un criterio para abrirlo y cambiarlo. **Añadir criterios** añade uno, abierto y listo para rellenar. Para cambiar el orden, arrastre un criterio por el asa de su izquierda.

Un monitor de registros, trazas, excepciones o métricas pregunta en cambio de qué debe avisarte, y configura una sola regla con palabras sencillas: qué vigilar, **Cuándo alertar** y **Qué pasa**, con un gráfico de lo que la regla habría detectado. Consulta [Monitor de registros](/docs/monitor/logs-monitor#crear-un-monitor-de-registros).

### Ir al siguiente paso

Haga clic en **Siguiente**. Nada en este paso se marca como pendiente hasta que hace clic en **Siguiente**.
:::

### Cómo se evalúan los criterios

El resultado de cada comprobación pasa por los criterios de arriba abajo, y el primero que coincide decide qué ocurre. Ese criterio puede cambiar el estado del monitor, declarar un incidente, crear una alerta o cualquier combinación de las tres cosas. Uno que no cambia ningún estado no decide ninguno: lo fija el primer criterio de debajo que coincide y cambia el estado. Cuando ninguno coincide, el monitor muestra su **Estado de monitor predeterminado**, que se configura en **Más campos** debajo de los criterios (**Operativo** salvo que elija otro).

```mermaid title="De una comprobación a un estado, un incidente o una alerta"
flowchart TB
    check["Resultado de una comprobación"] --> criteria{"Primer criterio<br/>que coincide"}
    criteria -->|"Ninguno coincide"| fallback["Estado de monitor predeterminado"]
    criteria -->|"Uno coincide"| actions
    subgraph actions["Lo que hace ese criterio"]
        direction LR
        status["Cambiar<br/>el estado"]
        incident["Declarar<br/>un incidente"]
        alert["Crear<br/>una alerta"]
    end
```

Los incidentes y las alertas configurados para resolverse automáticamente, como los de los criterios predeterminados, se resuelven solos en cuanto su criterio deja de coincidir. Un monitor que comprueba más de una sonda solo cambia cuando sus sondas están de acuerdo: de forma predeterminada, cada sonda activada y conectada debe llegar al mismo resultado. Para exigir menos, configure **Acuerdo de sondas** en la página **Configuración → Sondas e intervalo** del monitor. Para todo lo que puede contener un criterio y los estados que puede mostrar un monitor, consulte [Criterios y estados](/docs/monitor/criteria-and-statuses).

## Sondas e intervalo

Los monitores que comprueban las sondas terminan con este paso: Sitio web, API, Ping, IP, Puerto, Certificado SSL, DNS, DNSSEC, NTP, Dominio, Consulta SQL, Salud de la base de datos, Monitor sintético, Código JavaScript personalizado y Página de estado externa. Las **Sondas** son las máquinas que ejecutan las comprobaciones, y las sondas predeterminadas de su proyecto empiezan seleccionadas. El **Intervalo de monitoreo** empieza en **Cada 5 minutos**.

:::steps
### Elegir las sondas

Conserve las **Sondas** seleccionadas o elija otras. Un monitor sin sondas nunca se comprueba. Para comprobar algo en una red privada, ejecute una [sonda personalizada](/docs/probe/custom-probe) dentro de esa red y elíjala aquí.

### Elegir cada cuánto comprobar

Elija un **Intervalo de monitoreo**, de **Cada minuto** a **Cada semana**. A los monitores Monitor sintético, Código JavaScript personalizado y Certificado SSL se les ofrecen intervalos de 5 minutos o más. Una sonda da a cada comprobación el 90 % del intervalo: un intento fallido solo se reintenta cuando queda tiempo para otro igual de largo, y un intento de una comprobación de Sitio web, API, Ping, IP, Puerto o Certificado SSL recibe solo el tiempo que queda cuando su tiempo de espera es mayor. Una sonda nunca comprueba un monitor dos veces a la vez: cuando una comprobación se alarga más allá del intervalo, la siguiente empieza en cuanto termina. Cada monitor se comprueba en su propio minuto de su intervalo, para que una sonda no tenga que comprobarlos todos a la vez: consulte [Cuándo comprueban las sondas](/docs/monitor/criteria-and-statuses#cuándo-comprueban-las-sondas).

### Crear el monitor

Haga clic en **Crear monitor**. Se abre la página del nuevo monitor. Slack y Microsoft Teams se enteran de él una vez que se han añadido sus propietarios y etiquetas, así que una regla de notificación que pregunta quién es el propietario de un monitor, o cómo está etiquetado, publica su mensaje de creación, y su primer estado sigue a ese mensaje. Para cambiar sus sondas o su intervalo más adelante, abra **Configuración → Sondas e intervalo** en esa página.
:::

Todos los demás tipos, excepto Manual, se crean desde el paso **Criterios**.

## Empezar desde una plantilla o un enlace

Una plantilla de monitor, y los enlaces que crean un monitor en otras partes de OneUptime (en un gráfico de métricas, un dispositivo de red o una regla de detección), abren **Crear monitor** con el tipo elegido y el resto rellenado. Haga clic en **Cambiar** para elegir otro tipo. El formulario de una plantilla usa el mismo selector de tipo: consulte [Plantillas de monitor](/docs/monitor/monitor-templates).

Para crear otro monitor como uno que ya tiene, haga clic en **Duplicar** en el menú de su fila en **Monitores**, o en **Duplicar Monitor** en su página **Ajustes**. La copia tiene los ajustes, las dependencias y las sondas del original, cada una activada o desactivada como allí. Empieza con la supervisión desactivada, para no alertar dos veces por el mismo problema. Los propietarios y el vínculo con una plantilla se quedan en el original, igual que su acceso a los [secretos de monitor](/docs/monitor/monitor-secrets): elija también la copia en cada secreto que usen sus comprobaciones.

Cada tipo de monitor tiene su propia página con sus ajustes, sus criterios predeterminados y ejemplos. Buenos lugares para seguir:

:::cards
- [Monitor de sitio web](/docs/monitor/website-monitor): Comprobar que una página carga, y qué responde.
- [Monitor de API](/docs/monitor/api-monitor): Llamar a un endpoint con un método, encabezados y un cuerpo.
- [Criterios y estados](/docs/monitor/criteria-and-statuses): Qué fija el estado de cada monitor.
- [Plantillas de monitor](/docs/monitor/monitor-templates): Crear muchos monitores a partir de una configuración y mantenerlos sincronizados.
- [Grupos de monitores](/docs/monitor/monitor-groups): Reunir varios monitores en un solo estado.
- [Incidentes](/docs/incidents/index): Qué ocurre después de que un monitor declara un incidente.
:::

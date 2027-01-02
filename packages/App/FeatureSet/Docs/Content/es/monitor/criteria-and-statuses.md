# Criterios y estados

Los criterios de un monitor deciden qué significa cada comprobación: si el monitor está en línea o caído, y si OneUptime declara un incidente o crea una alerta. Los estados son la lista de su proyecto con lo que puede ser un monitor, de **Operativo** a **Sin conexión**. Esta página explica ambos para cada tipo de monitor; la página de cada tipo enumera los filtros que ofrece.

:::cards
- [Cómo deciden los criterios](#cómo-deciden-los-criterios): De arriba abajo: actúa la primera coincidencia, y la primera que cambia el estado lo fija.
- [Qué contiene un criterio](#qué-contiene-un-criterio): Filtros, una condición de coincidencia, acciones y ajustes.
- [Juzgar una ventana de comprobaciones](#juzgar-una-ventana-de-comprobaciones): Contar comprobaciones fallidas, detectar inestabilidad, leer un percentil.
- [Cambiar los criterios de un monitor](#cambiar-los-criterios-de-un-monitor): Editar, añadir, reordenar y probar criterios.
- [Estados del monitor](#estados-del-monitor): Los estados predefinidos y los estados propios.
:::

## Cómo deciden los criterios

Cada vez que se comprueba un monitor, sus criterios juzgan el resultado de arriba abajo de la lista. El primer criterio cuyos filtros coinciden decide qué ocurre: declara sus incidentes, crea sus alertas y, si está configurado para ello, cambia el estado del monitor. Los criterios que están debajo solo se examinan cuando no cambia ningún estado, y entonces solo para el estado. Si ninguno coincide, el monitor pasa a su **Estado de monitor predeterminado**. En cambio, conserva su estado mientras un criterio que lo devuelve aún no haya coincidido: consulte [Cuándo se recupera un criterio](#cuándo-se-recupera-un-criterio).

```mermaid title="Cómo se juzga cada comprobación"
flowchart TB
    R["El resultado<br/>de una<br/>comprobación"] --> C1{"Primer<br/>criterio:<br/>¿coinciden<br/>sus filtros?"}
    C1 -->|"Sí"| A["Ese criterio actúa:<br/>declara sus incidentes<br/>y crea sus alertas"]
    C1 -->|"No"| C2{"Siguiente<br/>criterio:<br/>¿coinciden<br/>sus filtros?"}
    C2 -->|"Sí"| A
    C2 -->|"Ninguno<br/>coincidió"| D["El monitor<br/>pasa a su<br/>estado<br/>predeterminado"]
    A --> Q{"¿Cambia<br/>el estado?"}
    Q -->|"Sí"| S["Fija<br/>el estado"]
    Q -->|"No"| N["El primer criterio<br/>de debajo que coincide<br/>y cambia el estado<br/>lo fija, o el monitor<br/>pasa a su estado<br/>predeterminado"]
```

El orden forma parte de la regla. Un monitor nuevo enumera sus criterios del peor caso al mejor: sin conexión, después una advertencia si su tipo la tiene (un certificado o un dominio que caduca pronto) y después en línea. Un criterio sano y amplio, como **En línea** en **Verdadero**, coincide con casi todas las comprobaciones, así que va el último: por encima de los demás, coincidiría primero cada vez y los demás nunca actuarían.

Un criterio que coincide pero no cambia ningún estado, como una advertencia que solo crea una alerta, no decide ningún estado. Su alerta se abre y se resuelve como la de cualquier criterio, y los criterios de debajo que cambian el estado se juzgan solo para el estado, en su orden: el primero de ellos que coincide fija el estado y no abre nada en esa comprobación. Si ninguno de ellos coincide, el monitor pasa a su **Estado de monitor predeterminado**, como cuando no coincide ningún criterio. Así, un sitio que vuelve a responder pero lento queda en **Operativo** con su alerta abierta, sea cual sea el estado en que lo dejó una comprobación anterior. En un monitor nuevo es **Operativo**; cámbielo en **Más campos**, debajo de los criterios.

Un monitor escrito mediante la API o Terraform puede tener varios pasos, cada uno comprobado y juzgado por sus propios criterios. Tiene el peor estado al que lleva la última comprobación de cualquiera de sus pasos, así que un paso que está bien no oculta otro que está caído. Cuando todos los pasos están bien, vuelve a su **Estado de monitor predeterminado**.

> [!NOTE]
> Un criterio que coincidía primero sin cambiar ningún estado dejaba antes el monitor en el estado que tenía, mientras siguiera coincidiendo: un switch vigilado por el paquete de alertas recomendado perdía un sondeo, volvía con un puerto por encima del 80 % y se quedaba **Sin conexión**, con su página de estado en rojo, mientras el puerto siguiera ocupado. Ahora solo deciden el estado los criterios que lo cambian. Un monitor cuyos criterios cambian todos el estado se juzga exactamente igual que antes. También sigue igual qué criterio declara los incidentes de una comprobación y crea sus alertas: en un monitor que se detiene en la primera coincidencia, sigue siendo el primer criterio que coincide.

> [!NOTE]
> Un monitor que abre un incidente o una alerta por host, contenedor, disco o interfaz juzga todos los criterios en cada comprobación, de modo que dos hosts pueden coincidir con dos criterios distintos a la vez. Es un monitor cuya consulta tiene un **Agrupar por**, como un monitor de métricas o de registros, o un criterio que indica `*` para cada disco o interfaz. También lo es un monitor de métricas que vigila una expresión PromQL: cada serie que devuelve la expresión se juzga por separado. Un monitor de solicitudes entrantes que agrupa incidentes por un campo de la carga útil sigue deteniéndose en la primera coincidencia.
>
> Un monitor así sigue teniendo un solo estado, que fija el primer criterio que coincide de entre los que cambian el estado. Un criterio que solo lo devuelve a su **Estado de monitor predeterminado**, sin abrir ningún incidente ni alerta, espera a los hosts que cumplieron un criterio que fija otro estado: coincide cuando cada uno de ellos lo cumple, hagan lo que hagan los demás hosts. Hasta entonces el monitor mantiene su estado, aunque no coincida ningún criterio que cambie el estado, mientras los incidentes y alertas de cada host se siguen resolviendo por separado.
>
> Los criterios que comprueban lo mismo son niveles de una misma comprobación: leen los mismos valores, como la misma métrica, disco, interfaz o tabla, y solo difieren en sus umbrales, como un nivel crítico por encima del 95 % y un nivel de advertencia por encima del 80 %. Un host en ambos niveles recibe un solo incidente y una sola alerta, los del primer nivel que coincide con él, así que ponga primero el nivel más grave; los **Registros de monitoreo** del host indican a qué nivel lo dejó el otro. Los criterios que comprueban cosas distintas abren cada uno el suyo para el host: una CPU caliente y una memoria llena son dos alertas, y también lo son un puerto saturado y un puerto que registra errores en un dispositivo de red. Antes eran una sola, porque el primer criterio que coincidía se quedaba con el host, comprobara lo que comprobara, así que la segunda alerta solo se abría cuando la primera dejaba de coincidir.

## Qué contiene un criterio

Abra un criterio: tiene un nombre y tres secciones, cada una de las cuales se pliega en un resumen de una línea.

| Parte | Qué contiene |
| --- | --- |
| **Nombre del criterio** | El nombre en la lista de criterios y en la causa raíz de cada incidente y alerta que abre el criterio. **Añadir criterios** da a un criterio nuevo el nombre de sus filtros, y el nombre los sigue hasta que usted escriba uno propio. |
| **Filtros** | Lo que debe mostrar la comprobación, como uno o varios filtros. Los monitores de Kubernetes y de métricas los llaman **Reglas de alerta**. |
| **Acciones** | Lo que ocurre cuando los filtros coinciden: cambiar el estado, crear una alerta, declarar un incidente o cualquier combinación. |
| **Ajustes** | **Habilitar este criterio**, una **Descripción** opcional, cuándo se recupera y cuándo se evalúa y, en los monitores de solicitudes entrantes, **Agrupa incidentes y alertas por un campo de la carga útil**. |

### Filtros

Un filtro lee un dato de la comprobación y lo compara: un **Tipo de filtro** (qué se lee, como **Código de estado de respuesta**), una **Condición de filtro** (cómo se compara, como **Mayor que**) y un **Valor**. Los monitores que comparan métricas, como los de Kubernetes y de métricas, piden en su lugar una **Condición** y un **Umbral**. Cada tipo de monitor ofrece sus propios tipos de filtro, enumerados en su página, por ejemplo [Monitor de sitio web](/docs/monitor/website-monitor#criterios-de-monitoreo).

A partir de dos filtros aparece debajo la **Condición de coincidencia**: **Todos** significa que todos los filtros deben coincidir, **Cualquiera** que basta con uno. Cuando un filtro indica `*` para cada disco o interfaz, **Todos** coincide para cada uno en el que coinciden todos los filtros. Con **Cualquiera**, cada filtro cuenta para aquello de lo que trata: cada interfaz caída tiene su propio incidente, un dispositivo que pierde paquetes tiene uno solo, y cada uno se resuelve por separado. Un criterio nuevo empieza en **Todos**.

Los filtros que miden cada comprobación, como **En línea**, **Código de estado de respuesta** y **Tiempo de respuesta (en ms)**, ofrecen **Evaluar estos criterios durante un periodo de tiempo**. Juzga una ventana de comprobaciones recientes en lugar de solo la última, y empieza con los últimos 5 minutos y **Todos los valores**, que solo coincide cuando todas las comprobaciones de la ventana han coincidido. La ventana puede durar hasta 24 horas y contar las comprobaciones, como explica [Juzgar una ventana de comprobaciones](#juzgar-una-ventana-de-comprobaciones). Consulte [Evaluar durante un periodo de tiempo](/docs/monitor/website-monitor#evaluar-durante-un-periodo-de-tiempo).

Un monitor puede tener hasta 500 criterios con hasta 1.000 filtros en total, y el valor de un filtro puede tener hasta 10.000 caracteres. En un monitor con varios pasos, esto vale para cada paso. Divida uno más grande en varios monitores.

### Acciones

Cada acción es un interruptor en **Acciones**:

| Interruptor | Qué hace |
| --- | --- |
| **Cuando los filtros coinciden, cambiar el estado del monitor.** | Pasa el monitor al estado elegido en **Cambiar estado del monitor a**. |
| **Cuando los filtros coinciden, crear una alerta.** | Crea las alertas configuradas en **Crear alerta**. Una alerta avisa a su equipo y nunca aparece en una página de estado. |
| **Cuando los filtros coinciden, declarar un incidente.** | Declara los incidentes configurados en **Crear incidente**. Sus páginas de estado pueden mostrarlos. |

Un incidente o una alerta pide un título, una **Gravedad** y, plegados, una descripción, propietarios, etiquetas y políticas de guardia. Los títulos y las descripciones pueden incluir valores de la comprobación, como `{{monitorName}}`: consulte [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating). Para avisar a alguien cuando el criterio coincide, elija una política en **Guardia**: consulte [Políticas de guardia](/docs/on-call/policies).

### Ajustes

**Habilitar este criterio** está activado en todo criterio nuevo. Desactívelo para conservar un criterio sin usarlo: se omite en cada comprobación, no cambia ningún estado, no abre nada y su cabecera muestra **Deshabilitado**.

**Agrupa incidentes y alertas por un campo de la carga útil** abre un incidente por cada valor encontrado en una solicitud entrante, de modo que una sola dirección de webhook puede mantener varios incidentes abiertos. Consulte [Activar la agrupación de incidentes](/docs/monitor/incoming-request-monitor#activar-la-agrupación-de-incidentes).

**Recuperarse solo cuando se cumpla una condición propia** y **Evaluar este criterio solo ciertos días y a ciertas horas** están desactivados en un criterio nuevo. Consulte [Cuándo se recupera un criterio](#cuándo-se-recupera-un-criterio) y [Solo ciertos días y a ciertas horas](#solo-ciertos-días-y-a-ciertas-horas).

## Juzgar una ventana de comprobaciones

Con **Evaluar estos criterios durante un periodo de tiempo** marcado, **Evaluar** indica cómo se juzgan las comprobaciones de la ventana, y **En el último período de** cuánto dura la ventana, de 2 minutos a 24 horas. La condición propia del filtro, como **En línea** en **Falso**, indica lo que debe mostrar cada comprobación.

| Evaluar | Coincide cuando |
| --- | --- |
| **Todos los valores** | Todas las comprobaciones de la ventana cumplieron la condición. |
| **Cualquier valor** | Al menos una comprobación de la ventana cumplió la condición. |
| **Promedio**, **Suma**, **Valor máximo**, **Valor mínimo** | Esa cifra de los valores de la ventana cumple la condición, como un tiempo de respuesta medio superior a 300 ms. |
| **Percentil** | El percentil elegido en **Percentil**, de p50 a p99, cumple la condición: p95 por encima de 300 ms significa que el 5 % más lento de las comprobaciones supera los 300 ms. |
| **Recuento** | El número de comprobaciones que cumplieron la condición se compara como se define en **Comprobaciones que coinciden**: **Mayor que** 30, por ejemplo. |
| **Porcentaje** | Su proporción entre las comprobaciones de la ventana se compara como se define en **Proporción de comprobaciones que coinciden**: **Mayor que** 10 %, por ejemplo. |
| **Cambios de estado** | Las veces que las comprobaciones pasaron de cumplir la condición a no cumplirla, o al revés, se comparan como se define en **Veces que cambió**. Un dispositivo que se cae y vuelve cambia dos veces. |
| **Comprobación anterior** | Esta comprobación, comparada con la comprobación anterior de la misma sonda: un tiempo de respuesta más de un 50 % por encima, por ejemplo, o un sitio que ahora está caído y antes no. Consulta [Comparar una comprobación con la anterior](#comparar-una-comprobación-con-la-anterior). |

Una frase bajo la configuración de la ventana repite el filtro tal como está configurado: «Comprobar si "En línea" es falso en más de 30 comprobaciones del último período de 8 horas».

- **Cada sonda por separado.** **Recuento**, **Porcentaje** y **Cambios de estado** cuentan las comprobaciones de la sonda que hizo la comprobación, así que un monitor comprobado desde tres sondas no cuenta tres veces más rápido, y luego sus sondas deben coincidir como en cualquier criterio.
- **Una ventana que aún no está llena.** Hasta que las comprobaciones lleguen al inicio de la ventana, un monitor recién iniciado tiene menos comprobaciones de las que tendrá. **Recuento** y **Cambios de estado** coinciden pronto cuando ya superan **Mayor que** o **Mayor o igual que**, ya que más comprobaciones solo los aumentan; todo lo demás espera a una ventana llena.
- **Una ventana sin comprobaciones.** Mientras la ventana no tenga comprobaciones, o aún no esté llena, decide **Si no hay datos**: **Ignore** espera, **Disparador** coincide, y **Treat As Zero** la juzga como si las comprobaciones que faltan no hubieran cumplido la condición.

Los promedios y percentiles leen los valores de las comprobaciones de todas las sondas, como siempre ha hecho **Promedio**. **Recuento**, **Porcentaje** y **Cambios de estado** se ofrecen para cada filtro al que se le ofrece una ventana: en los monitores Website, API, Ping, IP y Port, para la CPU, la memoria, los discos y la carga de un servidor, para **Dispositivo SNMP en línea** y el tiempo de respuesta de un dispositivo de red, para **Días hasta la caducidad** de un monitor de certificado SSL, y en los monitores DNS, NTP, de base de datos, de página de estado externa y de estado de sondas. **En línea** de un monitor de servidor no se cuenta: se juzga por el tiempo desde el último informe del servidor. Los monitores de métricas y otros de telemetría juzgan en cambio el intervalo de tiempo de su consulta, con la agregación propia de la consulta, que también lee percentiles.

### Ejemplo: un punto de acceso caído y otro inestable

Un monitor Ping comprueba un punto de acceso de una oficina cada minuto. Antes de que las ventanas pudieran contar comprobaciones, un punto de acceso que se caía una y otra vez parecía uno caído, o nada en absoluto. Estos tres criterios, en este orden, distinguen los dos casos:

| Criterio | Filtro | Evaluar | Cambia el estado a |
| --- | --- | --- | --- |
| El punto de acceso está caído | **En línea** es **Falso** | **Todos los valores**, **En el último período de** 5 minutos | **Sin conexión**, y declara un incidente de caída |
| El punto de acceso es inestable | **En línea** es **Falso** | **Cambios de estado**, **Mayor que** 5, **En el último período de** 1 hora | **Degradado**, y declara un incidente de inestabilidad |
| El punto de acceso está en línea | **En línea** es **Verdadero** | No durante un período | **Operativo** |

Para el segundo, active **Recuperarse solo cuando se cumpla una condición propia** con **Cambios de estado**, **Menor o igual que** 1, **En el último período de** 1 hora: el incidente de inestabilidad sigue abierto hasta que el punto de acceso lleve una hora estable, en lugar de cerrarse el primer minuto en que responde. Para alertar cuando falle más de 30 pings en 8 horas, configure en cambio el segundo criterio con **Recuento**, **Mayor que** 30, **En el último período de** 8 horas.

### Comparar una comprobación con la anterior

**Comprobación anterior** compara cada comprobación con la comprobación anterior de la misma sonda, y del mismo disco para el uso de un disco. **En el último período de** indica cuánto tiempo atrás puede estar esa comprobación, así que hazlo más largo que el intervalo de monitorización. Se ofrece para los mismos filtros que **Recuento**. También se ofrece para **Valor del registro DNS**, donde compara la respuesta DNS entera con la de la comprobación anterior, con **Distinto de** o **Igual a**: consulte [Cuando cambia la respuesta DNS](/docs/monitor/dns-monitor#cuando-cambia-la-respuesta-dns).

Un valor medido, como un tiempo de respuesta, coincide cuando supera la comprobación anterior en más que el cambio definido en **Cambio respecto a la comprobación anterior**, con **Mayor que**, o queda por debajo en más que ese cambio, con **Menor que**. El cambio es un **Valor en la unidad de la comprobación**, como 200 ms, o un **Porcentaje de la comprobación anterior**, como 50 %, y 0 coincide con cualquier subida o bajada. **Igual a** y **Distinto de** comparan con el propio valor anterior.

Un filtro verdadero o falso, como **En línea**, y un filtro sobre el cuerpo, una cabecera o una expresión coinciden en la comprobación que empezó a cumplir la condición: **En línea** en **Falso** coincide en la comprobación en la que el sitio se cayó, y no vuelve a hacerlo hasta la siguiente caída.

En ambos casos coincide en una sola comprobación, y en la siguiente el criterio deja de actuar. Para que mantenga el estado que fija, o deje abierto su incidente, dale una condición de recuperación propia: consulta [Cuándo se recupera un criterio](#cuándo-se-recupera-un-criterio).

Si no hay comprobación anterior en la ventana, como en la primera comprobación del monitor, en una sonda recién añadida o tras un hueco, decide **Si no hay datos**: **Ignore** no coincide, **Disparador** coincide y **Treat As Zero** compara como si la comprobación anterior hubiera leído 0, o no hubiera cumplido la condición.

La frase bajo la configuración de la ventana lo repite: «Comprobar si "Tiempo de respuesta (en ms)" supera en más de 50 % a la comprobación anterior», o «Comprobar si "En línea" es falso en esta comprobación, pero no en la anterior».

## Cuándo se recupera un criterio

Un criterio deja de actuar en cuanto sus filtros dejan de coincidir: en esa comprobación se resuelven su incidente y su alerta, cuando **Resolver incidente automáticamente** y **Resolver alerta automáticamente** están activados, y el estado del monitor sigue a los criterios que coinciden entonces.

**Recuperarse solo cuando se cumpla una condición propia** mantiene el criterio en vigor después de que sus filtros dejen de coincidir, hasta que coincidan los filtros de **Se recupera cuando**. Empiezan como lo opuesto de los filtros del criterio, durante los últimos 10 minutos, y pueden usar todo lo que ofrece un filtro, como una ventana que cuenta comprobaciones. Un criterio está en vigor mientras el monitor tiene el estado que define o está abierto un incidente o una alerta que declaró. Mientras se mantiene, cuenta como una coincidencia en su lugar de la lista: un criterio por encima que coincida sigue tomando el control.

Cuando no coincide ningún criterio que cambie el estado, un monitor que un criterio sacó de su **Estado de monitor predeterminado** conserva el estado que tiene, siempre que también tenga un criterio que solo lo devuelva a ese estado y no abra nada. Ese es el margen de recuperación: las plantillas se disparan por encima del 90 % y vuelven al 81 % o menos, así que con el 89 % el monitor se queda donde está. Sus incidentes y alertas se siguen resolviendo cuando su propio criterio deja de coincidir. Un monitor sin un criterio así pasa a su **Estado de monitor predeterminado**, como siempre.

## Solo ciertos días y a ciertas horas

**Evaluar este criterio solo ciertos días y a ciertas horas** define los días, **Hora de inicio** y **Hora de finalización**, y **Zona horaria**, que empieza siendo la suya. Fuera de esas horas el criterio se omite como un criterio desactivado: no coincide con nada, así que lo que abrió se resuelve, y el registro de evaluación indica que estaba fuera de sus horas. Las horas se leen en el reloj de esa zona horaria, así que las 08:00 siguen siendo las 08:00 tras el cambio de hora, y las horas que terminan antes de empezar continúan hasta la mañana siguiente.

Las horas activas que se escriben con la API, Terraform o el servidor MCP se ciñen a los días que nombran: el `startTime` y el `endTime` de cada franja semanal deben caer en su `startDay` y su `endDay` en la `activeHoursTimezone` del criterio, o la escritura se rechaza con un `400` que nombra el criterio y la franja y da una hora del día nombrado para enviar. Un día que se omite se completa a partir de su hora. Al actualizar OneUptime, cada franja guardada cuyas horas caían en un día distinto del que nombraba, y en ninguna zona horaria en ese día, se movió al día que nombra a la misma hora del día, y así lo indicó el feed del monitor. Una franja que una zona horaria podía explicar se dejó como estaba, y el criterio se sigue evaluando como hasta ahora: el criterio muestra **Horas activas por revisar** junto a sus horas, y sus ajustes dicen cómo se guardó la franja. Elija los días que quiere y luego guarde el monitor.

## Cuándo se abren y se cierran incidentes y alertas

Un criterio que declara incidentes abre uno cuando coincide. Cuando el monitor se recupera, el incidente se cierra solo si el criterio así lo indica.

```mermaid title="La vida de un incidente que declara un criterio"
flowchart TB
    M["Una comprobación<br/>coincide con el criterio"] --> Q{"¿Sigue abierto el<br/>incidente que declaró?"}
    Q -->|"Sí"| N["No se abre nada nuevo"]
    Q -->|"No"| O["Se abre un incidente nuevo"]
    O --> K["Una comprobación posterior<br/>coincide con otro<br/>criterio, o con ninguno"]
    N --> K
    K --> R{"¿Resolución automática<br/>activada?"}
    R -->|"Sí"| X["El incidente se resuelve"]
    R -->|"No"| H["Sigue abierto hasta<br/>que alguien lo resuelva"]
```

- **Uno cada vez.** Mientras siga abierto un incidente que declaró un criterio, ese mismo criterio no declara otro al volver a coincidir. Las alertas funcionan igual. Un monitor que agrupa por host o por campo de la carga útil mantiene uno abierto por host o por valor, y un criterio de monitor de correo entrante con **Abrir un incidente nuevo por cada correo** abre uno por cada correo.
- **El cierre.** En una comprobación posterior en la que coincide otro criterio, o ninguno, se resuelve un incidente cuyo criterio tiene activado **Resolver incidente automáticamente**, y también una alerta con **Resolver alerta automáticamente**. Ambos están en **Más campos** dentro del incidente o la alerta, y los criterios con los que empieza un monitor nuevo los tienen activados.
- **Cuando no se pueden leer los datos anteriores.** Algunos filtros necesitan datos de antes de la comprobación: el que mira una ventana de comprobaciones o el que compara con lo normal. Mientras OneUptime no puede leer esos datos, un criterio así no se juzga, salvo que lo decidan sus otros filtros: no abre nada, lo que abrió sigue abierto y el estado que fijó se mantiene. Los **Registros de monitoreo** indican qué filtro fue. Si eso dura una hora, se avisa una vez a los propietarios del monitor. Lo mismo vale para una [expresión de JavaScript](/docs/monitor/javascript-expression) que necesita más tiempo o memoria de lo permitido.
- **El criterio que actúa.** En un monitor que se detiene en la primera coincidencia, el primer criterio que coincide declara los incidentes de la comprobación y crea sus alertas, aunque no cambie ningún estado y un criterio de debajo fije el estado. Ese otro no abre nada en la comprobación: coloque los criterios que cambian el estado por encima de los que solo alertan, el peor primero, como los de un monitor nuevo, y el estado de una comprobación y su incidente vendrán del mismo criterio.
- **Varias sondas.** Un monitor comprobado por más de una sonda solo cambia cuando sus sondas coinciden. Consulte [Cómo se evalúan los criterios](/docs/monitor/create-monitor#cómo-se-evalúan-los-criterios).
- **Un monitor padre caído.** En la página **Configuración → Dependencias** de un monitor, **Depende de los monitores** indica los monitores de los que depende. Mientras uno de ellos esté en un estado de **Suprimir cuando el estado del padre sea** (cualquier estado sin conexión, si se deja vacío), el monitor no abre incidentes ni alertas. Su estado sigue cambiando, y lo que está abierto se sigue resolviendo.
- **El mantenimiento programado.** Un monitor incluido en un evento de mantenimiento en curso no se comprueba, así que sus criterios no se ejecutan. Consulte [Visión general del mantenimiento programado](/docs/scheduled-maintenance/index).

Para ver cómo se juzgó una comprobación, abra la **Vista general** del monitor: la tarjeta **Resumen del monitor** muestra qué criterio coincidió y qué hizo cada uno, incluido un incidente que se omitió porque ya había uno abierto. En un monitor que comprueba métricas (un monitor de métricas, o uno de host, Kubernetes, Docker, Proxmox u otra infraestructura), la tarjeta de la parte superior de la vista general muestra esas métricas en un gráfico, con el valor de cada criterio como una línea, para que vea lo cerca que están de coincidir.

## Quién recibe aviso cuando falla

**Cuando falla** dice en pocas frases qué pasa cuando el monitor falla y a quién se avisa: el estado que establece, el incidente o la alerta que abre, quién recibe un correo y a quién avisa, por su nombre. Cada cosa que impediría avisar a alguien aparece en su propia línea, con un enlace a la página que la corrige. Está en la **Vista general** de un monitor, debajo de sus criterios en su página **Criterios**, en el paso de criterios de **Crear monitor** para el monitor que estás configurando, y en la configuración guiada de sitios web.

Calcula la cadena como lo hace un incidente o una alerta real: con las reglas del propietario, las reglas de privacidad, las reglas de etiquetas y las reglas de guardia de tu proyecto, la regla de incidentes de alertas que convierte una alerta en un incidente, y a quién alcanza ahora mismo la primera regla de escalamiento de cada política de guardia. Una regla de guardia que pregunta quién es el propietario de una alerta (**Propietario de la alerta**) se compara con los propietarios que tendrá la alerta: las personas y equipos que indican sus criterios, los propietarios del dispositivo de red que vigila el monitor y los que añaden las reglas del propietario. Una variable del título que solo rellena una comprobación se muestra tal como está escrita. **Mostrar la cadena** la abre fila por fila:

| Fila | Qué dice |
| --- | --- |
| **Estado** | El estado que establecen los criterios. |
| **Abre** | El incidente o la alerta, su gravedad entre paréntesis y su título. |
| **Correos** | A quién llega su correo de creación: sus propietarios, los que añaden las reglas del propietario, o los Propietarios del proyecto si no tiene ninguno. A quien el aviso de guardia alcanza primero no se le envía además el correo como propietario. |
| **Reglas del propietario** | Las reglas del propietario que añaden sus propietarios. |
| **Privado** | Por qué es privado: una regla de privacidad o los criterios. Un incidente privado no aparece en ninguna página de estado ni avisa a ningún suscriptor, y solo sus propietarios, los Propietarios del proyecto y los Administradores del proyecto pueden verlo. |
| **Reglas de etiquetas** | Las reglas de etiquetas cuyas etiquetas cambian qué reglas de guardia se activan. |
| **Reglas de guardia** | Las reglas de guardia que coinciden con él. Para una regla que compara quién es el propietario de una alerta, indica qué propietario hace que coincida. |
| **Política de guardia** | Cada política que activan esas reglas: a quién alcanzan ahora mismo su primera regla de escalamiento y las siguientes y por qué medio, si se repite, y a quién no alcanza, y por qué. |
| **Páginas de estado** | Las páginas de estado que lo muestran, cada una con el grupo de monitores a través del cual muestra el monitor. |
| **Canales de mensajería** | Reglas de notificación de Slack, Microsoft Teams, Mattermost y Matrix coincidentes que publican ante cambios de estado, incidentes o alertas. |
| **Regla de agrupación** | La regla de agrupación de alertas o incidentes que lo agrupa en un episodio, y a quién avisa ese episodio: las reglas de guardia de episodio que coinciden con él, las reglas de etiquetas de episodio cuyas etiquetas hacen que coincidan, y cada política con la que avisa, con las personas a las que llega ahora mismo. La fila indica también a quién llega el correo de creación del propio episodio, qué reglas del propietario de episodio añaden sus propietarios y qué reglas de notificación de mensajería publican sobre él. Una regla que abre el episodio solo cuando hay varios incidentes o alertas coincidentes en curso indica cuántos. Si una regla de agrupación de alertas tiene activado **Notificar sobre el episodio en lugar de cada alerta**, la fila indica también que las alertas del episodio no avisan por sí mismas, ni envían correos a los propietarios ni publican en el chat. Si una regla de agrupación de incidentes tiene activado **Mostrar episodios en la página de estado**, la fila indica también qué páginas de estado muestran el episodio, o que ninguna lo muestra porque es privado. |
| **Regla de incidentes** | Para una alerta: la regla de incidentes de alertas que declara un incidente a partir de ella, de inmediato o cuando la alerta ha seguido abierta, y ese incidente, descrito como cualquier incidente. |
| **Flujos de trabajo** | Flujos de trabajo habilitados que se activan cuando este monitor cambia de estado o abre un incidente, una alerta o un episodio públicos. |
| **Dependencias** | Monitores superiores de los que depende este monitor, indicando cuándo uno está suprimiendo alertas actualmente. |
| **Mantenimiento** | Ventanas de mantenimiento programado en curso o próximas que cubren este monitor. |

### Qué impide avisar a alguien

| Qué lo impide | Enlace |
| --- | --- |
| Ningún criterio cambia el estado ni abre un incidente o una alerta. | **Abrir criterios** |
| No se avisa a nadie: ninguna regla de guardia coincide, o el proyecto aún no tiene una política de guardia. | **Configurar avisos de guardia** |
| El monitor abre alertas, y solo los incidentes tienen reglas de guardia. | **Configurar avisos de guardia** |
| Una regla de agrupación de alertas notifica sobre el episodio en lugar de cada alerta, y ninguna política de guardia se ejecuta para el episodio. | **Abrir reglas de agrupación** |
| Una política de guardia no tiene reglas de escalamiento. | **Abrir política de guardia** |
| Una política de guardia no alcanza a nadie ahora mismo. | **Abrir política de guardia** |
| Una política de guardia no llega a nadie ahora mismo en un nivel de escalado posterior. | **Abrir política de guardia** |
| Una política de guardia tiene la repetición activada con 0 repeticiones, por lo que se detiene tras una pasada. | **Abrir política de guardia** |
| No se puede localizar a alguien a quien avisa una política: se dio de baja, no tiene ningún método verificado, solo recibe avisos donde sus últimos avisos no se entregaron, o no tiene ninguna regla para la gravedad en un proyecto sin alternativa. | **Abrir preparación** |
| Los SMS, las llamadas, WhatsApp o Telegram están desactivados en el proyecto. | **Abrir canales de notificación** |
| Al proyecto no le queda saldo para SMS y llamadas (OneUptime Cloud). | **Abrir facturación** |
| El servidor aún no puede enviar correos ni SMS, ni hacer llamadas, o las notificaciones push están desactivadas en él. | **Abrir el Panel de administración**, para los administradores del servidor |

Una alerta que una regla de incidentes de alertas convierte en un incidente que avisa a alguien no es una interrupción: se comprueban las políticas del incidente. Tampoco lo es un incidente o una alerta por los que solo avisa el episodio que abre su regla de agrupación: se comprueban las políticas del episodio.

Los propietarios que no reciben correo aparecen después de las interrupciones, cada uno con el motivo y el lugar donde se indican: alguien que no es miembro del proyecto, un equipo sin nadie que lo sea (**Abrir equipo**), o un equipo de otro proyecto, indicado en los criterios (**Abrir criterios**), en el dispositivo de red que vigila el monitor (**Abrir dispositivo de red**) o por una regla del propietario (**Abrir reglas del propietario**). Los propietarios de un episodio aparecen del mismo modo, indicados en su regla de agrupación (**Abrir reglas de agrupación**) o por una regla del propietario de episodio. El correo se envía igualmente, a los propietarios a los que llega o a los Propietarios del proyecto, así que no son interrupciones. La salud de la configuración también los muestra, como algo que conviene corregir.

### Volver a comprobar, y lo que puedes ver

La respuesta tiene como mucho un minuto, y **Volver a comprobar** la vuelve a calcular. Si una nueva comprobación falla, la tarjeta conserva la última respuesta y explica debajo por qué.

La tarjeta solo nombra lo que puedes leer. Una política de guardia, una regla, una página de estado o un grupo de monitores que no puedes ver conserva su lugar sin su nombre. De un incidente, una alerta o un episodio privados que no podrás ver solo dice que se abre, su gravedad y que es privado, con la regla de privacidad que lo hace privado. Cuando un propietario procede de un dispositivo de red, host, clúster o servicio que no puedes ver, la tarjeta dice que también se envía un correo a propietarios que no puedes ver, sin sus nombres.

## Qué conserva un incidente o una alerta de la comprobación

Un incidente o una alerta que abre un monitor conserva la comprobación que lo abrió, para que pueda ver el porqué mucho después de que se borren los registros del propio monitor. Bajo su causa raíz, la sección **Detalles de la evaluación** nombra el criterio que coincidió y, para cada filtro que coincidió, qué encontró la comprobación. **Mostrar detalles** añade el resto de las pruebas, los filtros que no coincidieron y la propia comprobación: la solicitud, cuándo se ejecutó, desde qué sonda y qué se recibió. Lo que encontró un filtro puede ser:

- **El campo.** Dónde coincidió un filtro **Cuerpo de la respuesta** en un cuerpo JSON, como `checks[1].status`, o el encabezado en el que coincidió un filtro **Valor del encabezado de respuesta**.
- **Los valores.** Lo que contenía cada valor que lee una **Expresión de JavaScript** cuando se evaluó, como `responseBody.status = "down"`.
- **Un extracto.** Un fragmento corto de la respuesta alrededor de la coincidencia, con la coincidencia marcada: nunca el cuerpo entero.

Los secretos y los datos personales se enmascaran antes de conservar nada: encabezados como `Authorization`, `Cookie` y `Set-Cookie`, campos cuyo nombre dice `password`, `token`, `key`, `session` o `email`, y texto que parece un token bearer, un JWT, un número de tarjeta o una dirección de correo electrónico. La URL de la solicitud es la configurada en el monitor, así que `{{monitorSecrets.NAME}}` sigue siendo un nombre, y un valor secreto de la consulta se enmascara. Los **Registros de monitoreo** del monitor, y cualquier valor que cite una causa raíz, se enmascaran de la misma forma. Un incidente o una alerta abiertos a mano, o antes de que se conservaran los detalles de la evaluación, no los tienen.

> [!TIP]
> Cuando las respuestas de un monitor de sitio web o de API sean sensibles en sí mismas, desactive **Conservar el contenido de la respuesta** en la tarjeta **Contenido de la respuesta** de su página **Avanzado → Ajustes**. Sus registros de monitoreo, incidentes y alertas conservarán entonces qué filtros coincidieron, el código de estado y el tiempo de respuesta, y ninguna parte de la respuesta. Un monitor de solicitudes entrantes tiene el mismo interruptor para las solicitudes que recibe: **Conservar el contenido de la solicitud**, en la tarjeta **Contenido de la solicitud**. El interruptor se aplica a las comprobaciones que se ejecuten, y a los incidentes y alertas que se abran, después de cambiarlo. La última solicitud en la vista general de un monitor de solicitudes entrantes sigue el interruptor al instante. La base de datos propia de OneUptime sigue teniendo completas la última comprobación de cada sonda y la última solicitud hasta que llega la siguiente, porque se evalúan de nuevo; lo que el interruptor deja fuera no se muestra a nadie.

## Cuánto tarda cada comprobación

El resumen de evaluación de cada comprobación, en **Ver resumen** dentro de los **Registros de monitoreo** del monitor y, para la última comprobación, en su **Vista general**, indica cuándo se evaluó la comprobación, cuánto tardó su evaluación y, en un monitor que juzga cada host, contenedor o grupo por separado, cuántas series evaluó. El tiempo va desde que OneUptime empezó a leer los datos que la comprobación juzga hasta que escribió su registro: la lectura de los datos, la evaluación de los criterios y la apertura de incidentes y alertas.

En **Registros de monitoreo**, la columna **Duración de la comprobación** muestra cuánto tardó cada comprobación y marca las comprobaciones lentas. Un guion indica que no se registró su duración.

Cuando una evaluación tarda demasiado para su monitor, su resumen le avisa. Demasiado es más de una décima parte del tiempo entre las comprobaciones del monitor, nunca menos de 5 segundos y nunca más de un minuto:

| Monitor comprobado | Avisa a partir de |
| --- | --- |
| Cada minuto | 6 segundos |
| Cada 5 minutos | 30 segundos |
| Cada 10 minutos o con menos frecuencia | 1 minuto |
| Al llegar sus resultados, como solicitudes y correos entrantes | 5 segundos |

Una décima parte deja a un monitor margen para crecer diez veces antes de que sus comprobaciones se solapen y se retrasen, así que usted se entera pronto. Por debajo de 5 segundos, una comprobación está bien por grande que sea: evaluar 16.000 series lleva unos 2,5 segundos. Por encima de un minuto, ocupa un worker y las bases de datos que lee durante todo ese tiempo, sea cual sea su intervalo. Para acelerarla, acote los filtros de sus consultas, agrupe por menos atributos o compruébela con menos frecuencia.

## Cuándo comprueban las sondas

Una sonda no comprueba todos sus monitores en el mismo momento. Cada monitor tiene su propio minuto en su intervalo, calculado a partir del ID del monitor: uno que se comprueba cada 5 minutos puede comprobarse en los minutos :01, :06 y :11, y otro en :03, :08 y :13. Así, una sonda tiene más o menos los mismos monitores que comprobar en cada minuto, en lugar de todos los que se comprueban cada 15 minutos a la vez, cuatro veces por hora. El minuto se mantiene cuando OneUptime se reinicia y después de una actualización, y todas las sondas de un monitor lo comprueban en el mismo, para que puedan ponerse de acuerdo sobre su estado.

Cada monitor conserva su intervalo: sus comprobaciones están exactamente igual de separadas que antes. Lo que cambia es en qué momento de su intervalo se ejecutan, y en menos de una hora: un monitor que se comprueba cada día se comprueba en la primera hora después de la medianoche UTC. Un monitor que se comprueba cada minuto no tiene otro minuto al que moverse, y para él no cambia nada. La **Vista general** del monitor muestra cuándo toca su próxima comprobación.

Para que un monitor se compruebe a horas exactas, ponga su intervalo, mediante la [API](/docs/api-reference/api-reference) o [Terraform](/docs/terraform/quick-start), en una expresión cron que las nombre, en UTC. OneUptime la sigue exactamente como está escrita:

| Expresión cron | Cuándo se comprueba el monitor |
| --- | --- |
| `0,15,30,45 * * * *` | Cada hora en los minutos :00, :15, :30 y :45 |
| `0 0-23 * * *` | Cada hora, a la hora en punto |
| `0 0 * * 0-6` | Cada día a las 00:00 |
| `0 9 * * 1-5` | De lunes a viernes a las 09:00 |

Una que solo dice con qué frecuencia se reparte, porque es la que fija la lista de intervalos del panel: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` o `0 0 * * *`.

Justo después de actualizar a una versión de OneUptime que reparte estas comprobaciones, cada monitor se comprueba una vez más a la hora que le daba la programación anterior, y a partir de entonces en su propio minuto.

## Cuándo comprueban los monitores de telemetría

Los monitores que leen telemetría, como los monitores de registros, de métricas, de trazas, de Kubernetes, de host y de Docker, no se comprueban todos en el mismo momento. Cada uno tiene su propio momento en su intervalo, calculado a partir del ID del monitor: un monitor que se comprueba cada minuto se ejecuta en el mismo segundo de cada minuto, uno que se comprueba cada 5 minutos en el mismo momento de cada 5 minutos, y uno que se comprueba cada hora o con menos frecuencia dentro de los primeros 5 minutos de la hora o del día que indica su intervalo. El momento se mantiene cuando OneUptime se reinicia y en cada servidor, de modo que el almacén de telemetría se lee poco a poco a lo largo del minuto en lugar de por todos los monitores a la vez.

Cada monitor conserva su intervalo: sus comprobaciones están exactamente igual de separadas que antes. Cada comprobación juzga la ventana que termina en su momento, incluso cuando se ejecuta más tarde, por ejemplo mientras OneUptime está ocupado, o cuando una comprobación que falló se reintenta unos segundos después. Así, una ventana tan larga como el intervalo cubre exactamente el tiempo transcurrido desde la comprobación anterior: ningún dato se juzga dos veces y ninguno se queda fuera. Una ventana incluye su inicio pero no su final, así que un dato con marca de tiempo justo en el momento en que termina una ventana y empieza la siguiente se juzga una sola vez, en la comprobación posterior. El resumen de evaluación de una comprobación, en **Ver resumen** dentro de los **Registros de monitoreo** del monitor, indica qué ventana juzgó, y también lo indica la causa raíz de un incidente o una alerta que abra. Mientras OneUptime lleva más de un minuto de atraso en la lectura de la telemetría que ha recibido, la ventana de una comprobación termina, en cambio, en el punto hasta el que OneUptime ha leído, de modo que una comprobación nunca juzga datos que aún esperan ser leídos. Si OneUptime se retrasa tanto que la próxima comprobación de un monitor toca antes de que haya empezado la anterior, solo se ejecuta la anterior, para su propia ventana, y la ventana siguiente no se comprueba.

Los agentes y los colectores envían la telemetría por lotes, así que los últimos segundos de una ventana llegan cuando esta ya ha terminado. Una comprobación los espera cuando la siguiente no vuelve a leerlos, como con una ventana de 1 minuto comprobada cada minuto: juzga su ventana 20 segundos después del final, o hasta un minuto después mientras OneUptime sigue guardando lo que ha recibido. Con una ventana más larga, como 5 minutos comprobados cada minuto, una comprobación juzga de inmediato y la siguiente cuenta lo que llega tarde. La telemetría cuenta por la hora que lleva, no por cuándo llega: si la suya llega con más de 20 segundos de retraso, elija una ventana más larga. Los eventos de seguridad cuentan desde que llegan, y también un fallo, un ANR o un bloqueo de una aplicación móvil, que a menudo solo se envía la próxima vez que se abre la aplicación. Lo que llega más de un día después de ocurrir no se cuenta.

Lo que cambia es en qué momento de su intervalo se ejecuta una comprobación: hasta un intervalo más tarde, y nunca más de 5 minutos más tarde. Un incidente o una alerta puede abrirse hasta ese tiempo más tarde que si cada comprobación se ejecutara al comienzo de su intervalo, y a veces antes. La **Vista general** del monitor muestra cuándo toca su próxima comprobación.

Un monitor nuevo se comprueba a los pocos segundos de crearse, para la ventana que termina entonces, y después en su propio momento. Lo mismo ocurre con un monitor que perdió comprobaciones mientras estaba desactivado o mientras OneUptime estaba detenido. Cuando cambia el intervalo de un monitor, su próxima comprobación pasa al nuevo intervalo. Justo después de actualizar a una versión de OneUptime que reparte las comprobaciones, cada monitor se comprueba una vez más a la hora que le daba la programación anterior, y a partir de entonces en su propio momento.

## Cambiar los criterios de un monitor

:::steps
### Abrir la página de criterios

Vaya a **Monitores** y abra el monitor. Despliegue **Configuración** en su menú lateral y haga clic en **Criterios**. La tarjeta **Criterios** muestra cada criterio, qué comprueba y qué hace.

### Hacer clic en Editar criterios de monitoreo

El editor muestra cada criterio desplegado. Haga clic en la cabecera de un criterio para plegarlo en una línea: su nombre, cuántos filtros tiene y qué hace.

### Añadir, cambiar o reordenar criterios

**Añadir criterios** añade uno al final, desplegado y con el nombre de su filtro. Arrastre un criterio por el asa de su izquierda para moverlo: gana la primera coincidencia, así que ponga el peor caso primero. **Eliminar criterios** quita uno; un monitor conserva al menos un criterio.

### Guardar los criterios

Haga clic en **Guardar cambios**. La siguiente comprobación se juzga con los nuevos criterios. Un incidente o una alerta abiertos cuyos criterios eliminó se resuelven al guardar si estaban configurados para resolverse automáticamente, ya que después nada podría resolverlos: su cronología indica por qué.

### Probar el monitor

En un monitor que comprueban sondas, haga clic en **Probar monitor** en la tarjeta: la prueba empieza en una sonda que comprueba el monitor. Si quiere, elija otra en **Seleccionar sonda** y luego haga clic en **Ejecutar prueba**. **Resultado de la prueba del monitor** muestra lo que encontró la comprobación. También dice qué criterio cumple la respuesta y qué vendría después: el estado, el incidente o la alerta, y a quién se avisa.
:::

Un monitor manual no tiene criterios: usted fija su estado. Consulte [Actualizar el estado](/docs/monitor/manual-monitor#actualizar-el-estado).

## Estados del monitor

Un monitor siempre está en uno de los estados de su proyecto. Un proyecto nuevo tiene tres, del más sano al peor:

| Estado | Posición | Color | Qué hace OneUptime con él |
| --- | --- | --- | --- |
| **Operativo** | 1 | Verde | Los monitores nuevos empiezan en él, y es el **Estado de monitor predeterminado** de un monitor nuevo. Predefinido. |
| **Degradado** | 2 | Amarillo | Nada por sí mismo: un criterio suyo lleva un monitor hasta aquí. |
| **Sin conexión** | 3 | Rojo | El criterio sin conexión de un monitor nuevo lo lleva aquí, y OneUptime trata un monitor en este estado como caído. Predefinido. |

La lista es un orden. Donde los monitores se muestran juntos, gana el estado más bajo de la lista: un grupo de monitores, un grupo de una página de estado y el estado general de una página de estado muestran cada uno el peor estado de sus monitores.

### Dónde cuenta un estado

| Dónde | Qué decide el estado |
| --- | --- |
| La lista **Monitores** | El estado actual de cada monitor. **No operativo** enumera los monitores en cualquier estado salvo el operativo, con un contador rojo al lado. Los monitores con el monitoreo desactivado quedan fuera: nada los comprueba, y **Deshabilitado** los enumera. **Deshabilitado** está bajo **Todos los monitores** en el menú lateral, con un contador gris: desactivar el monitoreo es una decisión, no un fallo. Junto a **No operativo**, bajo **Atención requerida**, **Sondas desconectadas** enumera los monitores cuyas sondas habilitadas están todas desconectadas, y **Ninguna sonda habilitada** los monitores que ninguna sonda habilitada comprueba: sus sondas están todas deshabilitadas, o no tienen ninguna. |
| Páginas de estado | El color de cada fila y su disponibilidad: solo cuentan en contra los estados de **Cuenta como tiempo de inactividad** de la página. Una página de estado nueva empieza con todos los estados salvo el operativo. Consulte [Elegir qué se muestra en la página](/docs/status-pages/index#elegir-qué-se-muestra-en-la-página). |
| Grupos de monitores | El estado del grupo: el peor de sus monitores. Consulte [Grupos de monitores](/docs/monitor/monitor-groups). |
| Sitios de red | La salud del sitio donde está el monitor: allí su estado cuenta junto a los dispositivos de red. Consulte [Monitores en un sitio](/docs/monitor/network-sites#monitores-en-un-sitio). |
| SLO | El tiempo de inactividad que cuenta un SLO, según su propia lista de estados. Consulte [Qué estados cuentan como tiempo de inactividad](/docs/slo/introduction#qué-estados-cuentan-como-tiempo-de-inactividad). |
| Dependencias | Si un monitor padre retiene los incidentes y alertas de sus monitores dependientes: por defecto, mientras está en un estado sin conexión. |

Un estado que añada más adelante no se añade a la lista **Cuenta como tiempo de inactividad** de una página de estado existente: añádalo allí usted mismo.

### Añadir un estado propio

:::steps
### Abrir Estado del monitor

Vaya a **Monitores → Ajustes → Estado del monitor**. **Ajustes** aparece plegado en el menú lateral: despliéguelo primero. La tarjeta **Estados del monitor** enumera los estados del más sano al peor.

### Crear el estado

Haga clic en **Crear Estado del monitor** y rellene **Nombre**, **Descripción** y **Color**. El nuevo estado se coloca justo encima del estado sin conexión, para que una caída siga contando como lo peor.

### Ponerlo en su sitio

Arrastre el estado por su asa. Un estado más abajo en la lista cuenta como peor que todos los estados de encima.

### Usarlo en un criterio

Un estado no hace nada hasta que un criterio lleva monitores a él. Elíjalo en **Cambiar estado del monitor a** en el criterio que debe fijarlo.
:::

Los estados operativo y sin conexión están marcados como **Predefinido**: puede cambiarles el nombre y el color, pero no eliminarlos. Mediante la API y Terraform puede marcar más estados como operativos o sin conexión, y un proyecto siempre conserva al menos uno de cada tipo. En OneUptime Cloud, crear o cambiar un estado requiere el plan Growth. Gestionar los estados requiere el rol Propietario del proyecto, Administrador del proyecto o Administrador de monitores, o un rol personalizado con el permiso de estado de monitor correspondiente.

### La cronología de estados

Cada cambio de estado queda en la **Cronología de estados** del monitor: cuándo empezó, cuánto duró y **Ver causa** para el criterio que lo fijó. **Crear Evento de estado del monitor** añade un estado a mano. Uno que ya había terminado cuando se añade forma parte solo del historial: a los propietarios del monitor no se les dice que tiene ese estado. En un monitor que comprueban sondas, la siguiente comprobación que coincide con un criterio con estado vuelve a fijar ese estado.

Un cambio de estado solo avisa a los propietarios del monitor si han activado **Estado del monitor cambiado** en sus ajustes de notificación: empieza desactivado. Consulte [Qué está activado para un nuevo miembro](/docs/notifications/notification-settings#qué-está-activado-para-un-miembro-nuevo).

## Archivar un estado de monitor

Archive un estado que su equipo ya no deba usar, en lugar de eliminarlo. Archivar no cambia ningún monitor: un monitor en ese estado sigue en él hasta que su estado cambie, y su cronología de estados lo sigue mostrando.

- **Archivar** está en el menú **⋯** de la fila. Primero pide confirmación y enumera los criterios de monitor, plantillas y páginas de estado configurados para usar el estado: lo siguen usando hasta que los cambie.
- **Nadie puede volver a elegirlo.** Un criterio, el menú de estado de un monitor, el estado de monitor de un incidente o de un evento de mantenimiento y los estados de caída de una página de estado lo omiten. La API, Terraform y MCP lo rechazan.
- **Los estados archivados se listan aparte**, en la sección plegada **Estados de monitor archivados** bajo la tabla. **Desarchivar** devuelve uno tal como estaba.
- **Los estados integrados no se pueden archivar.** Los monitores nuevos empiezan en el estado operativo, y OneUptime considera caído un monitor en el estado fuera de línea. Su **Archivar** está bloqueado, con el motivo.

## Solución de problemas

:::details El sitio está caído, pero el monitor sigue Operativo
Un criterio más arriba en la lista coincidió primero. Abra **Configuración → Criterios** y revise el orden: el criterio sano va el último. Compruebe también que el criterio sin conexión tiene activado **Habilitar este criterio**, y que su acción **Cuando los filtros coinciden, cambiar el estado del monitor.** está activada con un estado elegido.
:::

:::details No se abrió ningún incidente cuando el monitor cayó
Revise el criterio que coincidió: **Cuando los filtros coinciden, declarar un incidente.** debe estar activado. No se declara un incidente mientras siga abierto el incidente del mismo criterio, mientras esté caído un monitor padre de **Depende de los monitores** o mientras el monitor esté en mantenimiento programado. La tarjeta **Resumen del monitor** de la **Vista general** del monitor indica cuál fue.

Un criterio situado encima que no cambia ningún estado, como una alerta de respuesta lenta, puede coincidir primero: crea su alerta, el criterio de debajo fija el estado y solo declara su incidente en una comprobación en la que es la primera coincidencia. Arrastre los criterios que cambian el estado por encima de los que solo alertan.
:::

:::details El monitor volvió a su estado predeterminado mientras una alerta seguía abierta
El criterio de la alerta no cambia ningún estado, así que no retiene el monitor en el estado que fijó una comprobación anterior. Lo fija el primer criterio que coincide y cambia el estado, y cuando ninguno lo hace, el monitor pasa a su **Estado de monitor predeterminado**. Para mantener un estado mientras dura un problema, dé al criterio que lo fija una condición de recuperación propia: consulte [Cuándo se recupera un criterio](#cuándo-se-recupera-un-criterio).
:::

:::details El incidente sigue abierto después de que el monitor se recuperara
Abra el criterio del incidente y despliegue **Más campos** en su incidente: **Resolver incidente automáticamente** debe estar activado. Eliminar el criterio de un incidente, o sincronizar una plantilla que ya no lo tiene, resuelve el incidente si estaba configurado para resolverse automáticamente, y también lo hace quitar el incidente de un criterio que conserva, mediante la API, Terraform o la sincronización de una plantilla. El que quedó abierto por un cambio así en una versión anterior de OneUptime, o que debe resolverse a mano, lo resuelve usted.
:::

:::details El botón de eliminar de Sin conexión está bloqueado
**Operativo** y **Sin conexión** son predefinidos: OneUptime lleva monitores a ellos, así que se pueden renombrar pero no eliminar. Elimine en su lugar un estado propio, o renombre el predefinido.
:::

## Próximos pasos

:::cards
- [Crear un monitor](/docs/monitor/create-monitor): Los tres pasos de un monitor nuevo.
- [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating): Llevar valores de la comprobación a títulos y descripciones.
- [Grupos de monitores](/docs/monitor/monitor-groups): Reunir varios monitores en un solo estado.
- [Visión general de los incidentes](/docs/incidents/index): Qué ocurre después de que un criterio declara un incidente.
:::

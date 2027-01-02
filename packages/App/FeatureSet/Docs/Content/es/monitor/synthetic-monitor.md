# Monitor sintético

Un monitor sintético maneja su aplicación web en un navegador real, de forma programada, con un script de Playwright que usted escribe: abre páginas, rellena formularios y recorre un trayecto de usuario, y falla cuando el trayecto falla. Úselo para detectar las averías que una comprobación de disponibilidad no ve: un inicio de sesión que ya no funciona, un botón de pago que no hace nada, un panel que nunca termina de cargar.

:::cards
- [Crear el monitor](#crear-un-monitor-sintético): Escriba un script y elija navegadores y tamaños de pantalla.
- [Escribir el script](#escribir-el-script): Un recorrido de inicio de sesión listo para usar como punto de partida.
- [Capturas de pantalla](#capturas-de-pantalla): Vea cómo se veía la página cuando falló una ejecución.
- [Qué puede usar el script](#módulos-disponibles-en-el-script): Playwright, HTTP, criptografía y métricas.
:::

## Cómo funciona

En cada comprobación, una sonda ejecuta su script una vez por cada navegador y tamaño de pantalla que haya elegido, uno tras otro. Cada ejecución abre un contexto de navegador nuevo, sin cookies ni almacenamiento de ejecuciones anteriores; el script maneja su página, toma capturas de pantalla y devuelve un resultado o lanza un error. La sonda informa de cada ejecución, y OneUptime evalúa sus criterios con ellas.

```mermaid title="Una comprobación de un monitor sintético"
sequenceDiagram
    participant O as OneUptime
    participant P as Sonda
    participant B as Navegador
    participant A as Su aplicación<br/>web
    O->>P: Script, secretos<br/>rellenados
    loop Cada navegador<br/>y tamaño<br/>de pantalla
        P->>B: Ejecutar<br/>el script
        B->>A: Cargar<br/>páginas, hacer<br/>clic, escribir
        A-->>B: Páginas
        B-->>P: Resultado,<br/>capturas,<br/>registros
    end
    P->>O: Una respuesta<br/>por ejecución
    O->>O: Evaluar los<br/>criterios
```

| Tipo de pantalla | Ventana gráfica |
| --- | --- |
| Mobile | 360 × 640 |
| Tablet | 1024 × 768 |
| Desktop | 1920 × 1080 |

Los navegadores son Chromium y Firefox.

## Antes de empezar

- Una **sonda** que alcance su aplicación web. Use una [sonda personalizada](/docs/probe/custom-probe) para una aplicación dentro de su red, con su ajuste de red privada activado: el navegador de un monitor sintético y sus solicitudes HTTP alcanzan direcciones privadas solo en una sonda cuyo operador las haya permitido, y nunca direcciones de loopback, link-local ni de metadatos de la nube. La imagen Docker de la sonda incluye Chromium y Firefox; una sonda que se ejecuta fuera de Docker los necesita instalados.
- Cualquier contraseña o token que necesite el recorrido, guardado como [secreto de monitor](/docs/monitor/monitor-secrets).

## Crear un monitor sintético

:::steps
### Empezar un monitor nuevo

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Tipo de monitor**, haga clic en **Más tipos de monitor** y elija **Monitor sintético** en **Monitoreo sintético**, o escriba `playwright` en el cuadro de búsqueda. Introduzca un **Nombre** y haga clic en **Siguiente**.

### Añadir el script

Escriba su script en el editor **Código de Playwright**. Parta del [ejemplo de abajo](#escribir-el-script).

### Elegir navegadores y tamaños de pantalla

Un monitor nuevo empieza con **Chromium** en **Tipo de navegador** y **Escritorio** en **Tipo de pantalla**; marque más para cubrir más. El script se ejecuta una vez por cada combinación, así que dos navegadores y tres tamaños suman seis ejecuciones por comprobación, y necesita al menos un navegador y un tamaño. En **Más campos**, **Número de reintentos en caso de error** reintenta una ejecución fallida hasta 5 veces.

### Probarlo

Haga clic en **Probar monitor** para ejecutar el script una vez desde una sonda, y revise el resultado, los registros y las capturas de pantalla de cada ejecución.

### Revisar los criterios

El monitor empieza con dos criterios: queda sin conexión, y declara un incidente, cuando falla una ejecución, y en línea cuando no falla ninguna. Cámbielos o añada los suyos —consulte [Criterios](#criterios)— y haga clic en **Siguiente**.

### Elegir sondas y crear

Seleccione las **Sondas** y un **Intervalo de monitoreo** —a los monitores sintéticos se les ofrecen intervalos de 5 minutos o más— y haga clic en **Crear monitor**.
:::

## Escribir el script

El script es el cuerpo de una función `async`. `page` es una página compatible con Playwright que ya está abierta; manéjela, devuelva un resultado con `return` y haga fallar la ejecución con `throw` (o dejando que una llamada de Playwright agote su tiempo). Este ejemplo inicia sesión y comprueba que el panel se carga:

```javascript title="Script de un monitor sintético"
await page.goto("https://app.example.com/login");
screenshots["login-page"] = await page.screenshot();

await page.fill("#email", "monitoring@example.com");
await page.fill("#password", "{{monitorSecrets.AppPassword}}");
await page.click("button[type=submit]");

// Fails the run if the dashboard does not appear within 10 seconds.
await page.waitForSelector(".dashboard", { timeout: 10000 });
screenshots["dashboard"] = await page.screenshot();

console.log(`Signed in on ${browserType}, ${screenSizeType}`);

return {
  data: { title: await page.title() },
};
```

| Para | Haga esto | Lo que registra OneUptime |
| --- | --- | --- |
| Informar de un resultado | `return { data: ... }` | El **Resultado** de la ejecución. Solo se conserva `data`. |
| Hacer fallar la ejecución | `throw new Error("...")`, o dejar que una espera agote su tiempo | El **Error de script** de la ejecución. |
| Conservar pruebas | `screenshots["name"] = await page.screenshot()` | Una captura de pantalla, que se conserva aunque la ejecución falle. |
| Dejar un rastro | `console.log(...)` | Los mensajes de registro de la ejecución. |

Para ver las ejecuciones, abra la **Vista general** del monitor: la tarjeta **Resumen del monitor** tiene un bloque por navegador y tamaño de pantalla, y **Mostrar más detalles** muestra las capturas de pantalla de cada ejecución.

### Uso de Playwright

Usamos Playwright para simular las interacciones de los usuarios. El valor `page` es una fachada segura y compatible con Playwright para la página creada para esta ejecución. Están disponibles los métodos habituales de `Page`, `Locator`, `Frame`, `ElementHandle`, `JSHandle`, `Request`, `Response`, del teclado, del ratón y del contexto del navegador. Esto incluye la navegación, los localizadores, los clics, la introducción de datos en formularios, la evaluación en la página, las ventanas emergentes, las páginas adicionales, la inspección de respuestas y las capturas de pantalla. Puede llegar al contexto del navegador de la ejecución con `page.context()`, por ejemplo para abrir una página nueva o gestionar una ventana emergente.

Los scripts sintéticos no se ejecutan en el proceso Node.js de la sonda. Los valores cruzan la frontera de ejecución como datos copiados o como capacidades opacas limitadas a la ejecución, así que algunas API de Playwright funcionan de otra forma o no funcionan:

| No disponible | Use en su lugar |
| --- | --- |
| Métodos para lanzar o conectar navegadores, sesiones CDP, enrutamiento de solicitudes, vinculaciones expuestas, campos privados de Playwright y cualquier opción que lea o escriba una ruta del sistema de archivos del host. Por tanto, `page.context().browser()` no está disponible. | La página y el contexto del navegador que se le proporcionan. |
| Escuchadores de eventos (`page.on(...)`, `page.once(...)`): llamarlos falla con un error claro. | `page.waitForEvent(...)` para diálogos y ventanas emergentes, o esperas de respuestas y solicitudes con coincidencias por cadena o expresión regular. |
| Predicados en forma de función para los métodos de espera de eventos, solicitudes, respuestas y URL. | Coincidencias por cadena o expresión regular, localizadores o sondeo explícito. |
| Los accesores síncronos de marcos (`page.frames()`, `page.mainFrame()`, `page.frame(...)`). | `page.frameLocator(...)` para los iframes. |
| `page.request.*` | El global `axios` para las solicitudes HTTP. |
| Capturas de página completa y salida en PDF. | Capturas de la ventana gráfica, que mantienen el comportamiento de pruebas de fallos descrito más abajo. |

`page.waitForNavigation(...)`, `page.setDefaultTimeout(...)` y `page.setDefaultNavigationTimeout(...)` son compatibles. `page.waitForEvent(...)` espera `dialog`, `domcontentloaded`, `filechooser`, `load`, `popup`, `request`, `requestfailed`, `requestfinished` y `response`. Las funciones de evaluación que se pasan a métodos como `page.evaluate()` se ejecutan en la página del navegador monitoreada, nunca en el proceso de la sonda. Cada ejecución puede usar hasta ocho páginas.

Los permisos del navegador se limitan a geolocalización y notificaciones. El portapapeles, la cámara, el micrófono, MIDI, las fuentes locales y otros permisos de dispositivos del host no están disponibles para los scripts de monitor.

### Qué devuelve el script

Los datos que devuelve el script se serializan a JSON antes de guardarse: en objetos y arrays simples, `NaN` e `Infinity` pasan a ser `null`, las propiedades `undefined` y las funciones se eliminan, y los objetos `Date` pasan a ser cadenas ISO, igual que con `JSON.stringify`. Las instancias de clases y otros objetos no simples se eliminan por completo. Un `BigInt` pasa a ser una cadena. Un resultado circular, anidado más de 30 niveles o mayor de 5 MB hace fallar la ejecución.

### Alertar sobre los datos devueltos

Lo que el script devuelve como `data` es el **Valor del resultado** del monitor, que un criterio puede comparar. Cuando `data` es un objeto o un array, rellene **Ruta del campo (opcional)** en el filtro Valor del resultado para comparar uno de sus campos; por ejemplo, `status`, `timings.loadTime` o `errors[0].message`. El filtro se comprueba con los datos de cada navegador y tamaño de pantalla en los que se ejecuta el monitor, y coincide cuando coincide cualquiera de ellos. Consulte [Alertar sobre los datos devueltos](/docs/monitor/custom-code-monitor#alertar-sobre-los-datos-devueltos) para ver cómo funcionan las rutas y las condiciones.

## Capturas de pantalla

En el contexto del script hay disponible un objeto `screenshots` declarado de antemano. Asígnele capturas de pantalla en cualquier punto del script: estas capturas se conservan **aunque el script lance un error** (incluidos los fallos de aserción, los tiempos de espera agotados o los errores inesperados), para que vea exactamente cómo se veía la página cuando falló la ejecución. Las capturas aparecen en el panel de OneUptime para esa ejecución concreta del monitor.

```javascript
// Capture screenshots via the `screenshots` side-channel — they are preserved on both success and failure.

await page.goto("https://app.example.com/login");
screenshots["login-page"] = await page.screenshot();

await page.fill("#email", "user@example.com");
await page.fill("#password", "wrong");
await page.click("button[type=submit]");

// If the next assertion throws, the `login-page` screenshot above is still captured.
await page.waitForSelector(".dashboard", { timeout: 5000 });

screenshots["dashboard"] = await page.screenshot();

return {
  data: "Login succeeded",
};
```

Una ejecución conserva hasta 20 capturas de pantalla, cada una de hasta 10 MB y 50 MB en total. Una captura también puede mostrarse en el incidente o la alerta que abre una ejecución fallida (en su página y en los correos sobre ella) si la coloca en la descripción de incidente o de alerta del monitor. Consulte [Mostrar una captura de pantalla](/docs/monitor/incident-alert-templating#mostrar-una-captura-de-pantalla).

Cuando una ejecución agota su tiempo, la sonda también toma una captura de pantalla de cada página que el script sigue teniendo abierta, para que vea dónde se detuvo. La captura de la primera página se llama `timed-out-page`, y las de las demás `timed-out-page-2`, `timed-out-page-3` y así sucesivamente, en el orden en que se abrieron las páginas. El resumen del monitor las muestra como «Página cuando se agotó el tiempo del script» y «Página 2 cuando se agotó el tiempo del script», y la descripción de un incidente o una alerta puede mostrarlas como cualquier otra captura. Cuentan para los límites de arriba, después de las capturas del propio script.

Una comprobación conserva como máximo 8 MiB de capturas de pantalla entre todas sus ejecuciones, para que su resultado llegue a OneUptime: cada ejecución recibe una parte igual de lo que dejaron las ejecuciones anteriores y conserva las más recientes de sus capturas que caben en ella. Una ejecución que deja capturas fuera las nombra en su registro.

Las capturas de pantalla de una comprobación se conservan en los registros del propio monitor, no en los registros de un incidente o de una alerta ni en los cambios de estado de un monitor: estos conservan el resto de la comprobación, y cada ejecución cuyas capturas se omitieron lo indica (`areScreenshotsOmitted`). Después de la actualización, una tarea que se ejecuta cada hora borra poco a poco las capturas que ya estaban guardadas allí, hasta que no queda ninguna.

> [!NOTE]
> En una instalación autoalojada, PostgreSQL reutiliza el espacio que dejan las capturas borradas, pero no lo devuelve al disco. Para reducir la base de datos una vez borradas, ejecute `VACUUM FULL` en las tablas más grandes durante una ventana de mantenimiento, ya que bloquea cada tabla mientras la reescribe, o use `pg_repack`, que no la bloquea.

:::details Devolver capturas de pantalla (método heredado)
Por compatibilidad con versiones anteriores, también puede devolver capturas de pantalla desde el script como parte del valor de retorno. Las capturas devueltas así **solo** se conservan cuando el script termina con normalidad: se pierden si el script lanza un error o agota su tiempo. Prefiera el canal lateral descrito arriba cuando quiera pruebas de los fallos.

```javascript
// Legacy pattern — screenshots only captured on successful return.
const screenshots = {};
screenshots["screenshot-name"] = await page.screenshot();

return {
  data: "Hello World",
  screenshots: screenshots,
};
```
:::

## Usar secretos de monitor

Haga referencia a un secreto con `{{monitorSecrets.NAME}}` en cualquier parte del script. OneUptime sustituye la referencia por el valor del secreto, como texto sin formato, antes de que el script llegue a la sonda. Así que ponga el secreto entre comillas para usarlo como cadena, y déjelo sin comillas para usarlo como número o booleano:

```javascript
// Used as a string: wrap it in quotes.
const password = "{{monitorSecrets.AppPassword}}";

// Used as a number or a boolean: leave it bare.
const retryLimit = {{monitorSecrets.RetryLimit}};
const verbose = {{monitorSecrets.Verbose}};
```

Para crear un secreto y elegir qué monitores pueden usarlo, consulte [Secretos del monitor](/docs/monitor/monitor-secrets).

Un secreto de código de un solo uso guarda la clave de configuración de dos factores de un sitio en lugar de un valor. Su `{{monitorSecrets.NAME}}` es el código válido en el momento en que empieza el script, y `await oneuptime.getTotpCode("NAME")` genera un código nuevo cuando el script lo pide, lo que encaja con un inicio de sesión que llega a la petición del código unas páginas más adelante. Consulte [Iniciar sesión con un código de un solo uso](/docs/monitor/monitor-secrets#iniciar-sesión-con-un-código-de-un-solo-uso).

## Métricas personalizadas

Puede capturar métricas personalizadas desde su script con la función `oneuptime.captureMetric()`. Estas métricas se guardan en OneUptime y se pueden graficar en paneles con el explorador de métricas.

```javascript
oneuptime.captureMetric(name, value, attributes);
```

| Parámetro | Tipo | Descripción |
| --- | --- | --- |
| `name` | string, obligatorio | El nombre de la métrica (p. ej., `"dashboard.load.time"`). Se guarda automáticamente con el prefijo `custom.monitor.`. |
| `value` | number, obligatorio | El valor numérico de la métrica. |
| `attributes` | object, opcional | Pares clave-valor para aportar contexto. |

### Ejemplo

```javascript
await page.goto("https://app.example.com");

const startTime = Date.now();
await page.waitForSelector("#dashboard-loaded");
const loadTime = Date.now() - startTime;

// Capture page load time, tagged with this run's browser and screen size
oneuptime.captureMetric("dashboard.load.time", loadTime, {
  page: "dashboard",
  browser: browserType,
  screen: screenSizeType,
});

screenshots["dashboard"] = await page.screenshot();

return {
  data: { loadTime },
};
```

Una vez capturadas, estas métricas aparecen en el explorador de métricas con nombres como `custom.monitor.dashboard.load.time`, y en la página **Métricas** del monitor, bajo **Métricas personalizadas**. OneUptime añade el monitor y la sonda a cada punto de datos; para filtrar por navegador o tamaño de pantalla, páselos como atributos, como hace el ejemplo.

Una ejecución puede capturar como máximo 100 métricas, solo con valores numéricos, y OneUptime conserva como máximo 100 por comprobación, sumando todas sus ejecuciones. Como en un monitor Custom Code, algunos nombres de atributo están [reservados](/docs/monitor/custom-code-monitor#claves-de-atributo-reservadas) y se descartan si un script los define.

## Criterios

| Tipo de filtro | Qué comprueba |
| --- | --- |
| **Error** | El error que lanzó una ejecución, si lo hubo. |
| **Valor del resultado** | Los `data` que devolvió una ejecución. |
| **Tiempo de ejecución (en ms)** | Cuánto tardó una ejecución. |
| **Tipo de navegador** | El navegador que usó una ejecución: **Igual a** o **Distinto de**. |
| **Tamaño de pantalla** | El tamaño de pantalla que usó una ejecución: **Igual a** o **Distinto de**. |

Cada filtro se comprueba en cada ejecución, y coincide cuando coincide una sola ejecución. Los filtros se comprueban por separado, no ejecución por ejecución: **Error** No está vacío junto con **Tipo de navegador** Igual a `Firefox` coincide cuando falló cualquier ejecución y una de las ejecuciones usó Firefox, no solo cuando falló la ejecución de Firefox. Para vigilar un navegador por separado, dele su propio monitor.

En las plantillas de incidentes y alertas, cada ejecución está en `{{syntheticResponses}}`: consulte [Plantillas de incidentes y alertas](/docs/monitor/incident-alert-templating#monitores-sintéticos).

## Módulos disponibles en el script

| Nombre | Qué es |
| --- | --- |
| `page` | Una fachada segura y compatible con Playwright para interactuar con el navegador. Puede llegar al contexto del navegador de la ejecución con `page.context()` para crear páginas o gestionar ventanas emergentes, pero no están disponibles el lanzamiento o la conexión de navegadores, CDP, el enrutamiento, las vinculaciones, los campos privados ni las opciones con rutas del host. |
| `screenshots` | Un objeto declarado de antemano al que se asignan capturas de pantalla (p. ej., `screenshots['login-page'] = await page.screenshot()`). Las capturas asignadas aquí se conservan aunque el script lance un error después. |
| `browserType` | El navegador de esta ejecución: `Chromium` o `Firefox`. |
| `screenSizeType` | El tamaño de pantalla de esta ejecución: `Mobile`, `Tablet` o `Desktop`. |
| `axios` | Un cliente HTTP basado en promesas que admite axios invocable más `request`, `get`, `head`, `options`, `post`, `put`, `patch`, `delete` y `create`. El cuerpo de una solicitud puede tener hasta 1 MB y una respuesta hasta 5 MB; sigue hasta 5 redirecciones y agota el tiempo tras 30 segundos como máximo. No están disponibles los transportes, adaptadores, sockets, agentes ni las sustituciones de proxy personalizados. |
| `crypto` | Una implementación para workers de navegador de hashes SHA-256, HMAC-SHA-256, `randomBytes`, `randomInt` y `randomUUID`. |
| `console` | `console.log`, `info`, `warn` y `error`. Los mensajes se conservan con cada ejecución. |
| `oneuptime.captureMetric` | Captura una métrica personalizada. Consulte [Métricas personalizadas](#métricas-personalizadas). |
| `oneuptime.getTotpCode` | Genera el código actual de un secreto de código de un solo uso: `await oneuptime.getTotpCode("NAME")`. Consulte [Usar secretos de monitor](#usar-secretos-de-monitor). |
| `http` | Una fachada de compatibilidad con búfer, solo de cliente, que admite `request`, `get` y `Agent`. |
| `https` | El equivalente HTTPS de la fachada `http` solo de cliente. |
| `Buffer`, `setTimeout`, `setInterval` | Y sus funciones `clear`. |

El script se ejecuta en un worker de navegador, no en Node.js, y no puede abrir sus propias conexiones de red: `fetch`, `XMLHttpRequest` y `WebSocket` están bloqueados. Use `axios` para las solicitudes HTTP. Todo lo que carga el navegador y cada solicitud HTTP del script pasan por la sonda, que los somete a su política de red privada, la misma a la que están sujetos los monitores API y Sitio web. Una navegación que rechaza falla con el motivo como error del script, y el rechazo se nombra en el registro de la ejecución.

## Límites

| Límite | Predeterminado | Ajuste de la sonda |
| --- | --- | --- |
| Tiempo límite del script | 60 segundos. Los workers que agotan el tiempo y todos los descendientes del navegador se terminan. | `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` |
| Una comprobación completa, con todas sus ejecuciones y reintentos | 15 minutos. Una comprobación que tarda más ha fallado. Una ejecución fallida solo se reintenta mientras quede tiempo para las que faltan. | `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` |
| Memoria de todo el árbol de procesos de una ejecución | 1,5 GiB | `PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` |
| Almacenamiento grabable del navegador | 256 MiB | `PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES` |
| Capturas de pantalla que conserva una comprobación, entre todos sus navegadores y tamaños de pantalla | 8 MiB, como máximo 24 MiB | `PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK` |
| Ejecuciones simultáneas en una sonda | 4 | `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY` |
| Páginas por ejecución | 8 | — |

Superar el límite de memoria o de almacenamiento termina esa ejecución y elimina su perfil temporal. Los ajustes de la sonda se aplican a las sondas autoalojadas; el chart de Helm define los mismos valores por sonda (por ejemplo, `syntheticMonitorScriptTimeoutInMs`).

Los navegadores se ejecutan en un contenedor junto a la sonda, `browser-runner`. Cuando ese contenedor tiene un límite de memoria, ajusta a ese límite la memoria de una ejecución y las ejecuciones simultáneas, cada una cuando su ajuste está vacío: reserva 384 MiB para sí mismo, una ejecución puede usar el resto hasta 1,5 GiB y se ejecutan a la vez tantas como quepan, hasta 4. Con un límite de 2 GiB hace una ejecución cada vez, y con 7 GiB hace cuatro. Al arrancar, registra lo que eligió y avisa cuando una ejecución recibe menos de 1 GiB, ya que un navegador suele usar de 600 a 900 MiB, o cuando los valores definidos necesitan más memoria de la que deja el límite.

Los navegadores vienen dentro de la imagen Docker `oneuptime/browser-runner`, así que una sonda autoalojada recibe navegadores más nuevos cuando actualiza esa imagen.

Docker Compose, el chart de Helm y el script de instalación de la sonda inician un `browser-runner` junto a la sonda. Una sonda que ejecute de otra forma necesita uno propio: vea [Ejecutar monitores sintéticos](/docs/probe/custom-probe#ejecutar-monitores-sintéticos). En una sonda que ejecute usted mismo, establezca los límites anteriores en ambos contenedores.

## Solución de problemas

:::details Una ejecución falla, pero no sé por qué
Asigne capturas de pantalla al objeto `screenshots` antes de cada paso arriesgado. Se conservan aunque la ejecución falle, y muestran cómo se veía la página en ese punto.
:::

:::details `page.on(...)` lanza un error
Los escuchadores de eventos no pueden cruzar la frontera de aislamiento. Use `page.waitForEvent(...)` para diálogos y ventanas emergentes, o una espera de respuesta o de solicitud con una coincidencia por cadena o expresión regular.
:::

:::details La ejecución agota el tiempo
**Mostrar más detalles** en el resumen del monitor muestra «Página cuando se agotó el tiempo del script»: la página en la que estaba el script cuando se le acabó el tiempo. Para que la ejecución falle en el propio paso lento, con un error claro, espere elementos concretos con `page.waitForSelector(...)` y un `timeout` más corto que el límite del propio script.
:::

:::details Ninguna sonda puede comprobar este monitor
Ninguna de sus sondas tiene un `browser-runner` que responda, así que sus comprobaciones no se ejecutan. La página de la sonda dice por qué, en **Autocomprobaciones**. Con Docker Compose, `npm start` inicia el de `probe-1`. Una sonda que ejecute usted necesita uno propio: vea [Ejecutar monitores sintéticos](/docs/probe/custom-probe#ejecutar-monitores-sintéticos).
:::

## Próximos pasos

:::cards
- [Monitor de código personalizado](/docs/monitor/custom-code-monitor): Compruebe API con un script, sin navegador.
- [Mostrar una captura de pantalla](/docs/monitor/incident-alert-templating#mostrar-una-captura-de-pantalla): Ponga la captura de la ejecución fallida en el incidente.
- [Secretos del monitor](/docs/monitor/monitor-secrets): Mantenga las credenciales fuera de su script.
:::

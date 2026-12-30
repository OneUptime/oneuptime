# Referencia de comandos

Cada comando de la CLI `oneuptime`, con sus argumentos, opciones y valores predeterminados. Añada `--help` a cualquier comando para ver lo mismo en su terminal.

:::cards
- [Opciones globales](#opciones-globales): Las opciones que admite cada comando.
- [Inicio de sesión y contextos](#inicio-de-sesión-y-contextos): login y los comandos context.
- [Comandos de recursos](#comandos-de-recursos): Las operaciones, los campos y las acciones de cada recurso.
- [Otros comandos](#otros-comandos): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version y help.
:::

## Los comandos

```mermaid title="Los comandos de la CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>y cada recurso"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Opciones globales

| Opción | Qué hace | Predeterminado |
| --- | --- | --- |
| `--api-key <key>` | La clave de API para este comando | `ONEUPTIME_API_KEY`, luego la clave del contexto |
| `--url <url>` | La dirección de su OneUptime para este comando | `ONEUPTIME_URL`, luego la URL del contexto |
| `--context <name>` | El contexto guardado que usar para este comando | El contexto actual |
| `-o, --output <format>` | `json`, `table`, `wide` o `yaml` | `table` en una terminal, `json` en una tubería |
| `--json` | Lo mismo que `-o json` | |
| `-q, --quiet` | Imprime solo los ID de recursos, uno por línea | |
| `--no-color` | Imprime sin colores | Colores, salvo que `NO_COLOR` esté definida |
| `-V, --version` | Imprime la versión de la CLI | |
| `-h, --help` | Muestra la ayuda de un comando | |

Las opciones van antes o después del comando: `oneuptime --context staging incident list` y `oneuptime incident list --context staging` hacen lo mismo.

Cada comando admite `-o` y `--json`, así que las tablas de abajo los omiten. Un comando cuya respuesta es una frase, como `delete`, imprime la frase salvo que `-o json` o `--json` pida JSON: consulte [Formatos de salida](/docs/cli/output-formats#json).

## Inicio de sesión y contextos

### `oneuptime login`

Verifica y guarda una clave de API y una dirección como contexto, y lo convierte en el actual. Consulte [Iniciar sesión](/docs/cli/authentication#iniciar-sesión).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argumento u opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `[api-key]` | No | Una clave de API de su proyecto (se solicita si se omite) | |
| `[instance-url]` | No | La dirección de su OneUptime, como `https://oneuptime.com` | |
| `--context-name <name>` | No | El nombre con el que se guarda el contexto | `default` |
| `--api-key-stdin` | No | Leer la clave de API desde la entrada estándar | |
| `--skip-verify` | No | Guardar las credenciales sin validarlas contra OneUptime | |

### `oneuptime context list`

Lista los contextos guardados; `*` marca el actual. Las claves de API nunca se listan: JSON da de cada contexto `name`, `apiUrl` e `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Convierte un contexto guardado en el actual.

```bash
oneuptime context use <name>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<name>` | Sí | El nombre de un contexto guardado |

### `oneuptime context current`

Muestra el nombre y la URL del contexto actual, y su clave de API oculta salvo sus cuatro primeros y cuatro últimos caracteres.

```bash
oneuptime context current
```

### `oneuptime context delete`

Elimina un contexto guardado. Si era el actual, el primer contexto que queda pasa a ser el actual.

```bash
oneuptime context delete <name>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<name>` | Sí | El nombre de un contexto guardado |

## Comandos de recursos

`<resource>` es el comando de un tipo de registro, de la tabla de [Recursos](#recursos), como `incident` o `monitor`. Un recurso tiene las operaciones que la API admite para él, la mayoría las siete, y `oneuptime <resource> --help` lista las suyas. Consulte [Operaciones de recursos](/docs/cli/resource-operations) para ver ejemplos.

### `oneuptime <resource> list`

Lista registros, los más recientes primero. Las etiquetas, en cambio, se listan por nombre, primero las numeradas (`2. Team` antes que `10. Owner`). Los registros que ordena arrastrándolos, como los estados de incidente, se listan en ese orden.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Opción | Qué hace | Predeterminado |
| --- | --- | --- |
| `--query <json>` | Un filtro, en JSON | Cada registro que la clave puede leer |
| `--limit <n>` | El máximo de registros que devolver, hasta 10.000 | `10` |
| `--skip <n>` | Cuántos registros saltar primero | `0` |
| `--sort <json>` | El orden, en JSON: `{"<field>":"ASC"}` o `{"<field>":"DESC"}` | Los más recientes primero |
| `--fields <names>` | Los campos que devolver, separados por comas; un campo de un registro relacionado tras un punto, como en `currentIncidentState.name` | Cada campo que la clave puede leer |
| `--all` | Cada registro que coincide, 100 cada vez, hasta 100.000, en lugar de `--limit` y `--skip`. Solo registros: la telemetría no tiene `--all` | |

### `oneuptime <resource> get`

Lee un registro.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argumento u opción | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro, un UUID |
| `--fields <names>` | No | Los campos que devolver, separados por comas. Predeterminado: cada campo que la clave puede leer |

### `oneuptime <resource> create`

Crea un registro y lo imprime.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Opción | Obligatorio | Qué es |
| --- | --- | --- |
| `--<field> <value>` | Los campos que una creación debe indicar | El valor de un campo: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` los lista. Solo registros |
| `--data <json>` | No | El registro, como JSON |
| `--file <path>` | No | Un archivo JSON con el registro. Si se indica junto con `--data`, se usa el archivo |

Las opciones se aplican encima de `--data` o `--file`. Un campo que nombra a una persona por su ID de usuario también tiene una opción que la nombra por su dirección de correo: `--user-email` junto a `--user-id`.

### `oneuptime <resource> update`

Cambia los campos que indica.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argumento u opción | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro |
| `--<field> <value>` | No | Un campo que cambiar: `oneuptime <resource> update --help` los lista. Solo registros |
| `--data <json>` | No | Los campos que cambiar, como JSON |
| `--file <path>` | No | Un archivo JSON con los campos que cambiar. Si se indica junto con `--data`, se usa el archivo |

### `oneuptime <resource> delete`

Elimina un registro. Pide confirmación en un terminal y requiere `--force` o `-y` en modo no interactivo.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argumento u opción | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro |
| `--force` | No | Omitir confirmación (obligatorio en modo no interactivo) |
| `-y, --yes` | No | Omitir confirmación (alias de `--force`) |
| `--workflows-run-as <value>` | No | Solo roles personalizados: con qué se ejecutan, una vez eliminado el rol, los flujos de trabajo que se ejecutan con él, `Default` o `CustomRole`. Un rol con el que se ejecutan flujos de trabajo solo se elimina con esta opción |
| `--workflows-run-as-custom-role-id <id>` | No | Solo roles personalizados: con `--workflows-run-as CustomRole`, el otro rol personalizado con el que se ejecutan |

### `oneuptime <resource> count`

Cuenta registros e imprime el número.

```bash
oneuptime <resource> count [--query <json>]
```

| Opción | Obligatorio | Qué es |
| --- | --- | --- |
| `--query <json>` | No | Un filtro, en JSON. Sin él, cada registro que la clave puede leer |

### `oneuptime <resource> count-by-group`

Cuenta registros por los valores de uno a tres campos e imprime una fila por cada valor con su número, los mayores primero, hasta 1.000 filas.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Opción | Obligatorio | Qué es |
| --- | --- | --- |
| `--group-by <fields>` | Sí | De uno a tres campos, separados por comas, como `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` lista los campos por los que agrupa un recurso |
| `--query <json>` | No | Un filtro, en JSON. Sin él, cada registro que la clave puede leer |

### `oneuptime <resource> fields`

Lista los campos del recurso: para qué sirve cada uno, su tipo, si una creación debe indicarlo y la opción que lo define. Los lee de la propia CLI, sin clave de API y sin solicitud.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Pasa un incidente, una alerta o un episodio de cualquiera de ellos al estado de reconocido de su proyecto, como hace el botón del panel. Un registro ya reconocido, o más allá, se deja tal cual.

```bash
oneuptime <resource> acknowledge <id>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro |

### `oneuptime <resource> resolve`

Pasa un incidente, una alerta o un episodio de cualquiera de ellos al estado de resuelto de su proyecto.

```bash
oneuptime <resource> resolve <id>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro |

### `oneuptime <resource> start`

Pasa un evento de mantenimiento al estado en curso de su proyecto.

```bash
oneuptime <resource> start <id>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del evento |

### `oneuptime <resource> end`

Pasa un evento de mantenimiento al estado de finalizado de su proyecto.

```bash
oneuptime <resource> end <id>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del evento |

### `oneuptime <resource> add-note`

Añade una nota a un incidente, una alerta, un episodio de cualquiera de ellos o un evento de mantenimiento.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argumento u opción | Obligatorio | Qué es |
| --- | --- | --- |
| `<id>` | Sí | El ID del registro |
| `--note <markdown>` | Sí | La nota, en Markdown |
| `--public` | No | La publica en las páginas de estado del registro, donde se avisa a sus suscriptores. Solo incidentes, sus episodios y mantenimientos programados |

### `oneuptime <resource> breakdown`

Solo `cloud-cost`. Lo que costaron las nubes en un período, desglosado como lo desglosa **Nube → Gasto → Costos**, con el período anterior junto a cada línea: por servicio, región, cuenta, recurso, entorno de App Platforms, aplicación, el valor de una etiqueta o los grupos de una vista de costos. Lee como la clave puede leer los costos. Consulta [Informes y exportaciones](/docs/telemetry/cloud-costs#informes-y-exportaciones).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--by <dimension>` | No | Por qué desglosar el gasto: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` o `group` | `service` |
| `--tag-key <key>` | Con `--by tag` | La etiqueta por cuyos valores se desglosa el gasto, por ejemplo `team` | |
| `--view <id>` | Con `--by group` | La vista de costos por cuyos grupos se desglosa el gasto | |
| `--period <period>` | No | Los días que se leen: `this-month`, `last-month`, `last-week` o `last-30-days`, según el calendario UTC | `this-month` |
| `--start-date <date>` | No | El primer día, por ejemplo `2026-11-01`, en lugar de `--period` | |
| `--end-date <date>` | No | El último día, por ejemplo `2026-11-30`, con `--start-date` | |
| `--account <id...>` | No | Solo los costos de esta cuenta de nube; repítelo para más | Todas las cuentas |
| `--currency <code>` | No | La moneda, por ejemplo `USD` | La de la mayoría de tus cuentas |
| `--basis <basis>` | No | La base de costo: `billed`, `amortized` o `net` | La del proyecto |
| `--no-compare` | No | Deja fuera el período anterior | |
| `--csv` | No | Imprime el CSV que da **Descargar CSV** en la página Costos | |

### `oneuptime <resource> export`

Solo `cloud-cost`. Cada costo de un período como un archivo FOCUS 1.2, para las herramientas financieras que leen FOCUS. Como máximo 93 días a la vez. Consulta [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--period <period>` | No | Los días que se exportan: `this-month`, `last-month`, `last-week` o `last-30-days` | `last-month` |
| `--start-date <date>` | No | El primer día, por ejemplo `2026-10-01`, en lugar de `--period` | |
| `--end-date <date>` | No | El último día, por ejemplo `2026-12-31`, con `--start-date` | |
| `--account <id...>` | No | Solo los costos de esta cuenta de nube; repítelo para más | Todas las cuentas |
| `--file <path>` | No | Escribe el archivo aquí | La salida estándar |

### Recursos

Cada recurso de la API de OneUptime es un comando, con las operaciones que la API admite para él, `fields` y las acciones de los registros que las tienen:

{{CLI_RESOURCE_COMMANDS}}

La CLI se publica junto con OneUptime, así que `oneuptime resources` lista los comandos de la versión que instaló.

### Solicitudes a la API

Cada operación es una solicitud a la API, con la clave en la cabecera `APIKey`. `<path>` es la ruta de API del recurso, que da `oneuptime resources`: `/incident` para `incident`, `/on-call-duty-policy` para `on-call-policy`.

| Operación | Solicitud | Cuerpo |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` y `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Ninguno, o `miscDataProps` con `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` y `groupBy` |

Una acción lee los estados de su proyecto y el registro, y luego crea una fila en la línea de tiempo de estados del registro, como hace el botón del panel: `acknowledge` en un incidente crea un `incident-state-timeline`. `add-note` crea un `incident-internal-note`, o con `--public` un `incident-public-note`. Una opción de correo lista primero los miembros de equipo del proyecto con esa dirección. Cuando OneUptime rechaza un campo que la clave no puede leer, una lista o una lectura vuelve a pedir sin él.

## Otros comandos

### `oneuptime deploy`

Registra un despliegue, u otro cambio, desde un pipeline: se dibuja en los gráficos del servicio y OneUptime AI lo lee cuando investiga un incidente. Escribe con una clave de ingesta de telemetría, no con una clave de API. Consulte [Despliegues y cambios](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--service <name>` | No | El servicio que se desplegó | Un cambio de todo el proyecto |
| `--service-version <version>` | No | La versión desplegada | |
| `--previous-version <version>` | No | La versión a la que sustituyó | |
| `--commit <sha>` | No | El commit desplegado | |
| `--repository <url>` | No | El repositorio en el que está el commit | |
| `--branch <name>` | No | La rama desplegada | |
| `--pull-request <number>` | No | El pull request desplegado | |
| `--environment <name>` | No | El entorno en el que se desplegó | |
| `--title <title>` | No | El título del cambio; un tipo distinto de un despliegue lo necesita | `Deploy <version>` |
| `--description <text>` | No | Los detalles del cambio | |
| `--type <type>` | No | El tipo de cambio, como `config-change` o `rollback` | `deployment` |
| `--time <time>` | No | Cuándo ocurrió, como `2026-10-19T10:00:00Z` | Ahora |
| `--attribute <key=value...>` | No | Más atributos, como `key=value`, uno o varios | |
| `--ingestion-key <key>` | No | Una clave de ingesta de telemetría del proyecto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Envía los artefactos de un proyecto de dbt después de una compilación, desde la CI o un trabajo de dbt Cloud, a Observabilidad de datos. Sus modelos aparecen en las tablas que construyen, con su linaje, sus pruebas aparecen junto a las comprobaciones de OneUptime y pueden generar alertas, y cada compilación es una ejecución de la canalización del proyecto. Lee `manifest.json` y `run_results.json` de la carpeta de destino de dbt, envía solo lo que Observabilidad de datos lee de ellos y escribe con una clave de ingesta de telemetría, no con una clave de API. La página Documentación de Observabilidad de datos, en su panel, lo muestra en un trabajo de CI.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--target-path <dir>` | No | La carpeta en la que dbt escribió sus artefactos | `target` |
| `--manifest <file>` | No | El manifiesto que se envía | `manifest.json` en la carpeta de destino |
| `--run-results <file>` | No | Los resultados de ejecución que se envían | `run_results.json` en la carpeta de destino |
| `--project <name>` | No | El nombre del proyecto de dbt, necesario solo cuando no se envía ningún manifiesto | El proyecto del manifiesto |
| `--ingestion-key <key>` | No | Una clave de ingesta de telemetría del proyecto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Envía los dSYM de una aplicación de iOS después de una compilación, desde la CI o una fase de compilación de Xcode, para que los marcos de sus fallos y bloqueos en **Excepciones** se nombren por sus funciones y se agrupen por ellas de una versión a la siguiente. Lee cada dSYM en su equipo: un paquete `.dSYM`, una carpeta de ellos, como la carpeta `dSYMs` de un archivo de Xcode, un zip de ellos tal como los entrega App Store Connect, o el archivo DWARF de un dSYM. Envía solo el UUID, la arquitectura y los nombres de funciones de cada binario, y escribe con una clave de ingesta de telemetría, no con una clave de API. Un binario al que se le han quitado sus funciones se omite con una advertencia. Cuando OneUptime está ocupado y le pide que espere, espera el tiempo que se le pide, como mucho un minuto, y los vuelve a enviar; tras el quinto intento, falla. Consulte [Subir tus dSYM](/docs/rum/mobile-setup#subir-tus-dsym).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--app <name>` | No | La aplicación a la que pertenecen, como su `service.name`, que se guarda junto a ellos | |
| `--ingestion-key <key>` | No | Una clave de ingesta de telemetría del proyecto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Hace que las comprobaciones de datos del proyecto coincidan con un archivo YAML, de modo que se guardan en un repositorio y se revisan como código. Un error en cualquier parte del archivo no aplica nada y termina con un error. El formato del archivo está en [Comprobaciones y conciliaciones](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--dry-run` | No | Indica qué cambiaría, y no cambia nada | Desactivado |
| `--prune` | No | Elimina las comprobaciones que creó una aplicación anterior y que el archivo ya no nombra | Desactivado |

### `oneuptime whoami`

Muestra la URL y la clave de API que usará el siguiente comando, con la clave enmascarada, y el contexto del que vienen. Sin `--check`, no llama a OneUptime. Consulte [Comprobar qué usará la CLI](/docs/cli/authentication#comprobar-qué-usará-la-cli).

```bash
oneuptime whoami [--check]
```

| Opción | Obligatorio | Qué es |
| --- | --- | --- |
| `--check` | No | Pregunta a OneUptime si acepta la clave, y muestra el proyecto de la clave, la versión de su OneUptime y la de la CLI |

### `oneuptime resources`

Lista cada tipo de registro para el que la CLI tiene un comando: su comando, sus nombres en singular y plural, su tipo y su ruta de API, y el total. JSON da de cada uno `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` y `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--type <type>` | No | `database` para registros, `analytics` para telemetría | Ambos |
| `--search <term>` | No | Filtra recursos por nombre de comando, nombre en singular o plural, o ruta de API | |

### `oneuptime doctor`

Comprueba las credenciales de la CLI, la conectividad con el servidor, la coincidencia de versiones entre la CLI y el servidor, la autenticación y, con una clave de API maestra, lo que encontraron las comprobaciones del propio servidor: los hallazgos que lista Estado de OneUptime en el Admin Dashboard, desde `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

La comprobación `server-health` falla cuando el servidor lista un hallazgo que arreglar, como que PostgreSQL no responde, y el comando termina entonces con el código 1. Avisa cuando un hallazgo solo merece un vistazo, o cuando una de las comprobaciones del servidor no pudo ejecutarse, y solo pasa cuando el servidor no encontró nada mal. Cada hallazgo se muestra bajo la comprobación, con su solución. Con cualquier otra clave de API, la comprobación se omite.

Con `--json`, la comprobación `server-health` tiene una lista `findings`, cada uno con el `id` estable del servidor (como `postgres` o `setup-email`), `level` (`fix` o `warn`), `title`, `sentence`, `fix` y `link` (la página del Admin Dashboard o la guía donde se arregla), y una lista `unchecked` de las comprobaciones que no pudieron ejecutarse, cada una con `check`, `title` y `sentence`.

Con `--compose` o `--kubernetes`, comprueba la propia instalación, sin clave de API. `--compose` ejecuta las comprobaciones de `npm run doctor` en la carpeta en la que se instaló OneUptime con Docker Compose, la indicada o la actual: las propias comprobaciones de esa carpeta, así que siempre las de la versión instalada allí. Las ejecuta con el `node` de tu `PATH`, como hace `npm run doctor`. `--kubernetes` comprueba la release de Helm a la que llega `kubectl`, en cualquier ordenador con `kubectl`, Windows incluido, sin bash, jq ni curl: cada pod y por qué uno no arranca o se reinicia una y otra vez, los nodos en los que se ejecutan, el Job de migración de una actualización, los PersistentVolumeClaims, el escalado automático, lo que el chart encontró en tus valores, lo que OneUptime dice que le pasa, preguntado dentro del pod de la aplicación, y si la dirección que abre la gente llega a este OneUptime desde tu ordenador con un certificado en el que confía. `--context` nombra ahí el contexto de kubectl, como hace `--kube-context`. `diagnose.sh` sigue comprobando las bases de datos desde dentro de sus pods, el uso de recursos y el ingress, y escribe el paquete de soporte.

Ambos imprimen primero lo peor que encontraron, cada hallazgo con su solución, con los ids que les dan `npm run doctor` y `diagnose.sh`, y lo que OneUptime dice que le pasa con las mismas palabras. Con `--json`, ambos imprimen la ejecución como un único documento JSON de una sola forma, la que describe `Scripts/Install/DoctorReport.schema.json`, cuyo `tool` es `npm-run-doctor` para `--compose` y `oneuptime-doctor` para `--kubernetes`. Con `-q` no imprimen nada cuando todo va bien, y si no, solo lo que requiere atención. Ambos terminan con `0` cuando no hay nada que arreglar y con `1` cuando sí lo hay. `--compose` termina con `2` solo cuando el propio doctor no pudo ejecutarse o terminar, como hace `npm run doctor`: una opción que no acepta, una carpeta sin ningún OneUptime instalado, un paquete de soporte que no pudo escribir o un error propio. Una comprobación del propio OneUptime que no pudo ejecutarse aparece ahí en la lista y no cambia el código. `--kubernetes` termina con `2` cuando no hay nada que arreglar pero una comprobación no pudo ejecutarse, o ninguna pudo, como hace `diagnose.sh`: recibió una opción que no acepta, no hay `kubectl`, no se puede llegar al clúster, no puede saber en qué espacio de nombres se ejecuta OneUptime, Kubernetes no dio un permiso que una comprobación necesita, `kubectl` no pudo leer lo que una comprobación necesita, `--component` nombra un componente que OneUptime no ejecuta o una comprobación del propio OneUptime no pudo ejecutarse.

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--compose [folder]` | No | Comprobar el OneUptime instalado con Docker Compose en esta carpeta, con las comprobaciones de `npm run doctor` | La carpeta actual |
| `--kubernetes` | No | Comprobar la release de Helm de OneUptime a la que llega `kubectl` | |
| `-n, --namespace <namespace>` | No | Con `--kubernetes`: el espacio de nombres en el que se ejecuta OneUptime | El espacio de nombres de los pods con la etiqueta `appname=oneuptime` |
| `-r, --release <release>` | No | Con `--kubernetes`: la release de Helm | Se lee de las etiquetas del pod de la aplicación |
| `--kube-context <context>` | No | Con `--kubernetes`: el contexto de kubectl que usar | El contexto actual |
| `--component <component>` | No | Con `--kubernetes`: leer solo los registros de este componente, como `app` o `nginx` | Todos los componentes |
| `--all` | No | Listar también las comprobaciones que pasaron | |
| `--logs` | No | Mostrar los errores que registró cada componente | |
| `--since <duration>` | No | Con `--logs`: cuánto tiempo atrás leer, como `30m`, `6h` o `2d` | `1h` |
| `--reference <reference>` | No | Con `--compose`: mostrar las líneas de registro que nombran la referencia que dio un mensaje de error | |
| `--fix` | No | Con `--compose`: ofrecer cada solución que puede aplicar, y aplicarla cuando respondes que sí | |
| `--yes` | No | Con `--fix`: aplicar todas las soluciones que ofrece sin preguntar | |
| `--bundle` | No | Con `--compose`: escribir también un archivo para adjuntar a una solicitud de soporte. En Kubernetes, lo escribe `diagnose.sh --bundle` | |

### `oneuptime logs`

Consulta y sigue registros de aplicación con filtros prácticos por servicio, gravedad, ventana temporal y búsqueda de texto.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Opción | Obligatorio | Qué es | Predeterminado |
| --- | --- | --- | --- |
| `--service <name>` | No | Filtrar por nombre de servicio o UUID | |
| `--severity <level>` | No | Filtrar por gravedad: `Trace`, `Debug`, `Information`, `Warning`, `Error` o `Fatal` | |
| `--since <duration>` | No | Duración relativa como `15m`, `1h`, `24h`, `7d`, o una marca de tiempo ISO | `1h` |
| `--search <text>` | No | Filtrar cuerpos de registro que coincidan con este texto | |
| `--limit <n>` | No | Número máximo de entradas de registro por consulta | `50` |
| `-f, --follow` | No | Seguir consultando nuevos registros hasta interrumpir | |
| `--interval <seconds>` | No | Intervalo de sondeo en segundos cuando `--follow` está activo. Tras cada sondeo sin registros nuevos, la espera se duplica, hasta 30 segundos, y vuelve a este intervalo cuando llegan registros nuevos | `2` |

### `oneuptime completion`

Genera un script de autocompletado de shell para `bash`, `zsh`, `fish` o `powershell`. El script completa los comandos, los subcomandos de un recurso, las opciones de cada comando, los formatos que acepta `-o` y los shells. Después de `--context`, `context use` y `context delete` ofrece los contextos guardados en `~/.oneuptime/config.json`, que lee con `jq`, o con `node` donde no hay `jq`, en el momento de completar, así que también ofrece un contexto guardado después de cargar el script.

```bash
oneuptime completion <shell>
```

| Argumento | Obligatorio | Qué es |
| --- | --- | --- |
| `<shell>` | Sí | Shell de destino: `bash`, `zsh`, `fish` o `powershell` |

Cargue el script en el archivo de inicio de su shell:

| Shell | Línea que añadir |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Imprime la versión de la CLI, como hace `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Muestra la ayuda de la CLI, o la de un comando.

```bash
oneuptime help [command]
```

## Variables de entorno

| Variable | Qué hace |
| --- | --- |
| `ONEUPTIME_API_KEY` | La clave de API, cuando ninguna opción `--api-key` da una |
| `ONEUPTIME_URL` | La dirección de su OneUptime, cuando ninguna opción `--url` da una |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | La clave de ingesta de telemetría con la que escriben `oneuptime deploy`, `oneuptime dbt upload` y `oneuptime dsym upload`, cuando ninguna opción `--ingestion-key` da una |
| `NO_COLOR` | Definida con cualquier valor, desactiva los colores |

## Archivos

| Archivo | Qué contiene |
| --- | --- |
| `~/.oneuptime/config.json` | Los contextos guardados, sus claves de API y el contexto actual |

## Códigos de salida

| Código | Significado |
| --- | --- |
| `0` | Funcionó |
| `1` | Falló: OneUptime rechazó la solicitud, o el comando era incorrecto |
| `2` | Ninguna clave de API utilizable: no se encontró ninguna, no es válida o está por debajo de su plan |
| `3` | No encontrado: OneUptime respondió `404` |

Consulte [Códigos de salida](/docs/cli/scripting#códigos-de-salida) para ver ejemplos.

## Próximos pasos

:::cards
- [Visión general de la CLI](/docs/cli/index): Instalar la CLI y ejecutar sus primeros comandos.
- [Operaciones de recursos](/docs/cli/resource-operations): Ejemplos de cada operación.
- [Scripts y CI/CD](/docs/cli/scripting): La CLI en scripts y pipelines.
:::

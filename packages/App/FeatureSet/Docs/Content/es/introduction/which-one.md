# ¿Cuál uso?

Algunas cosas en OneUptime se parecen. Esta página pone cada conjunto lado a lado, con para qué sirve cada una, para que elijas la correcta a la primera. Cada tabla cabe en una pantalla, y su primera columna abre la página que trata esa opción a fondo.

:::cards
- [¿Incidente, alerta u otro tipo de problema?](#incidente-alerta-u-otro-tipo-de-problema): En qué se convierte un problema en OneUptime.
- [¿Flujo de trabajo, runbook, playbook o regla de IA?](#flujo-de-trabajo-runbook-playbook-o-regla-de-ia): Con qué automatizar.
- [¿Grupo de monitores, servicio o etiqueta?](#grupo-de-monitores-servicio-o-etiqueta): Cómo agrupar lo que monitorizas.
- [¿Sonda, agente, colector o Runner?](#sonda-agente-colector-o-runner): Qué instalar, y la clave que usa cada uno.
- [¿Panel, panel público o página de estado?](#panel-panel-público-o-página-de-estado): Qué compartir, y con quién.
- [¿Monitor de Servidor / VM o Hosts?](#monitor-de-servidor-vm-o-hosts): Dos formas de vigilar una máquina.
- [¿Monitor de Sitio Web, API, Sintético o Real User Monitoring?](#monitor-de-sitio-web-api-sintético-o-real-user-monitoring): Cómo vigilar lo que ven tus usuarios.
- [¿Filtro de descarte, regla de limpieza, pipeline de logs o Scrub It?](#filtro-de-descarte-regla-de-limpieza-pipeline-de-logs-o-scrub-it): Dónde filtrar, ocultar o transformar telemetría.
- [¿Qué función de IA debo usar?](#qué-función-de-ia-debo-usar): Todas las capacidades de IA en OneUptime, lado a lado.
- [¿Cloud, App Platforms o Serverless?](#cloud-app-platforms-o-serverless): Qué vista de nube abrir.
- [¿Qué producto de bases de datos debo usar?](#qué-producto-de-bases-de-datos-debo-usar): Observabilidad, salud, consultas SQL, calidad de datos y seguridad.
:::

## ¿Incidente, alerta u otro tipo de problema?

La mayoría de los problemas son un incidente o una alerta: elige según a quién afecta el problema. Los demás son registros que OneUptime guarda por ti, y cada uno de ellos puede dar lugar a un incidente o a una alerta.

| Registro | Qué es | Úsalo cuando |
| --- | --- | --- |
| [Incidente](/docs/incidents/index) | Un problema que afecta a tus usuarios. Puede avisar a quien esté de guardia y aparecer en tus páginas de estado. | Los clientes lo notan, o pronto lo notarán: una caída, una ralentización, un pago que falla. |
| [Alerta](/docs/alerts/index) | Un problema para tu equipo. Puede avisar a quien esté de guardia, pero nunca aparece en una página de estado. | Tu equipo debe actuar antes de que los usuarios lo noten: un disco que se llena, un certificado a punto de caducar. |
| [Episodio](/docs/incidents/episodes) | Un grupo de incidentes relacionados, o de alertas relacionadas, que se trabajan como uno solo. | Una sola causa generó muchos incidentes o alertas. Las reglas de agrupación abren episodios por ti. |
| [Excepción](/docs/telemetry/exceptions) | Todas las apariciones de un mismo error que lanza tu código, agrupadas, con su traza de pila. | Quieres corregir un error. Un monitor de excepciones puede generar una alerta o un incidente cuando los errores se disparan. |
| [Hallazgo de IA](/docs/ai/ai-sre#hallazgos-detección-proactiva) | Un problema que OneUptime encontró en tu telemetría antes de que nada avisara, como un pico de registros de error. | Quieres avisos tempranos. Un hallazgo nunca avisa a nadie ni abre un incidente: espera en una bandeja de entrada. |
| [Caso de seguridad](/docs/telemetry/security-cases) | Una amenaza que merece la pena investigar, con todas las detecciones sobre el mismo usuario, host o dirección. | Tu equipo de seguridad investiga. **Declarar incidente** en un caso abre un incidente cuando hay usuarios afectados. |

Una alerta puede vincularse al incidente del que resultó formar parte, así que empezar con una alerta no te hace perder nada.

## ¿Flujo de trabajo, runbook, playbook o regla de IA?

Los cuatro pueden ejecutarse solos. Elige según sobre qué actúan y quién escribió los pasos.

| Herramienta | Qué hace | Úsalo cuando |
| --- | --- | --- |
| [Flujo de trabajo](/docs/workflows/index) | Bloques en un lienzo que se ejecutan cuando salta su disparador: se crea un incidente, vence una programación, otra herramienta llama a una URL. | Quieres conectar OneUptime con otras herramientas, o actuar sobre sus registros, sin escribir código. |
| [Runbook](/docs/runbooks/index) | Tu procedimiento de respuesta en forma de pasos, desde listas de comprobación manuales hasta scripts, solicitudes HTTP y kubectl, ejecutados sobre un incidente, una alerta o un evento de mantenimiento. | Quienes responden deben seguir los mismos pasos cada vez. Las reglas de runbook inician un runbook en los incidentes que coinciden. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Pasos que responden a un caso de seguridad: preservar las pruebas, avisar a quien esté de guardia, suspender a un usuario. | Tu equipo de seguridad responde al mismo tipo de amenaza de la misma forma cada vez. |
| [Regla de IA](/docs/ai/ai-sre#qué-incidentes-se-investigan-y-se-corrigen) | Decide qué incidentes y alertas nuevos investiga y corrige OneUptime AI, y si pregunta antes. | OneUptime AI debe trabajar solo en algunos incidentes, o corregir sin preguntar. Sin ninguna regla, los investiga todos. |

## ¿Grupo de monitores, servicio o etiqueta?

Los tres reúnen cosas, para lectores distintos. También funcionan juntos: los monitores de un servicio pueden formar un grupo de monitores, y todos ellos pueden llevar la misma etiqueta.

| Opción | Qué es | Úsalo cuando |
| --- | --- | --- |
| [Grupo de monitores](/docs/monitor/monitor-groups) | Varios monitores reunidos en un solo estado, el peor de todos ellos, con su propia disponibilidad. | Los clientes deben ver una sola fila en una página de estado para algo formado por varios monitores, como Checkout. |
| [Servicio](/docs/telemetry/services) | Una aplicación que OneUptime encontró en tu telemetría, con sus registros, trazas, métricas, incidentes y propietarios en una sola página. | Quieres todo lo de una aplicación en un solo lugar. Aparece solo a partir de su `service.name`. |
| [Etiqueta](/docs/configuration/label-and-owner-rules) | Una marca que pones a monitores y a la mayoría de los demás registros. Un registro puede llevar muchas. | Quieres filtrar listas, limitar los permisos de un equipo o seleccionar registros en las reglas. |

Los grupos de monitores empiezan desactivados: actívalos en **Ajustes del proyecto → Básico → Productos**.

## ¿Sonda, agente, colector o Runner?

La mayor parte de OneUptime no requiere instalar nada: instala algo solo para llegar a lo que OneUptime no puede ver desde fuera. Cada pieza se conecta hacia fuera, con una clave de su propio tipo.

| Instalación | Qué hace | Instálalo cuando | Clave que usa |
| --- | --- | --- | --- |
| [Sonda personalizada](/docs/probe/custom-probe) | Ejecuta las comprobaciones de tus monitores desde dentro de tu red. | Lo que compruebas está detrás de tu cortafuegos. Las sondas propias de OneUptime comprueban lo que es público. | Su propio ID de sonda y su clave |
| [Agente de infraestructura](/docs/monitor/server-monitor) | Informa de la CPU, la memoria, los discos y los procesos de una máquina a un monitor heredado de servidor / VM. | Mantienes un monitor de servidor / VM existente; usa Hosts para servidores nuevos. | La clave secreta del monitor |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Envía las métricas, los registros y los procesos de una máquina. **Añadir host** lo instala con un solo comando. | Quieres una máquina en **Hosts**, con su telemetría. | Una clave de ingesta |
| [Agente de Kubernetes](/docs/telemetry/kubernetes-agent) | Recoge las métricas, los eventos, los registros y las trazas de un clúster. Lo instalas con Helm. | Usas Kubernetes. | Una clave de ingesta |
| [Runner](/docs/runbooks/agents) | Ejecuta pasos de runbook, como Bash, SSH y kubectl, dentro de tu infraestructura. | Tus runbooks necesitan llegar a tus propios hosts y clústeres. | Su propio Runner ID y su clave |

### ¿Clave de ingesta o clave de API?

| Clave | Qué te permite hacer | Dónde la creas |
| --- | --- | --- |
| [Clave de ingesta](/docs/telemetry/ingestion-keys) | Enviar telemetría al proyecto, y nada más. | **Ajustes del proyecto → Telemetría y APM → Claves de ingesta** |
| [Clave de API](/docs/permissions/index#claves-de-api) | Leer y cambiar el proyecto a través de la API, la CLI, Terraform o un asistente de IA, con los permisos que le des. | **Ajustes del proyecto → Avanzado → Claves de API** |

Ninguna de las dos sirve en lugar de la otra.

## ¿Panel, panel público o página de estado?

Elige según quién deba verlo.

| Compartir | Quién lo ve | Úsalo cuando |
| --- | --- | --- |
| [Panel](/docs/dashboards/index) | Las personas que inician sesión en tu proyecto. | Tu equipo sigue gráficos y listas: una pantalla de guardia, la vista propia de un equipo. |
| [Panel público](/docs/dashboards/sharing) | Cualquiera con su enlace, salvo que añadas una contraseña, lo limites a ciertas direcciones IP o lo alojes en tu propio dominio. | Personas ajenas al proyecto deben ver tus gráficos, como un socio o una pantalla en la pared. |
| [Página de estado](/docs/status-pages/index) | Tus clientes, en público, o solo los usuarios privados que dejes entrar. | Los clientes quieren saber si tus servicios funcionan, y que se les avise de incidentes y mantenimientos. |

Una página de estado habla en incidentes y con los nombres que das a tus monitores; un panel muestra las cifras que hay detrás.

## ¿Monitor de Servidor / VM o Hosts?

Usa Hosts para todos los servidores nuevos de Linux, Windows y macOS. Los monitores de Servidor / VM son heredados: los existentes siguen funcionando y Crear monitor ya no los ofrece.

| Opción | Qué te ofrece | Úsalo cuando |
| --- | --- | --- |
| [Monitor de Servidor / VM](/docs/monitor/server-monitor) | Monitor heredado alimentado por el Agente de Infraestructura, con criterios que crean alertas o incidentes sobre CPU, memoria, disco o procesos. | Ya tienes monitores de Servidor / VM en marcha y quieres conservarlos tal como están. |
| [Hosts](/docs/telemetry/hosts) | Recomendado para todos los servidores nuevos: OpenTelemetry Collector gestionado con OpAMP, con métricas, logs, procesos, monitores de Host y enlaces a servicios y trazas. | Incorporas cualquier servidor o VM nuevo o quieres observabilidad de infraestructura para toda tu flota y configuración remota. |

Un Monitor de Servidor / VM usa la clave secreta del monitor; Hosts usa una clave de ingesta.

## ¿Monitor de Sitio Web, API, Sintético o Real User Monitoring?

Los tres primeros ejecutan comprobaciones desde sondas según un horario. El cuarto mide lo que experimentan realmente los navegadores y las apps móviles.

| Opción | Cómo comprueba | Úsalo cuando |
| --- | --- | --- |
| [Monitor de Sitio Web](/docs/monitor/website-monitor) | Carga una URL desde una sonda y comprueba el estado HTTP, el tiempo de respuesta, las cabeceras y el texto de la página. | Quieres comprobaciones rápidas de disponibilidad para una página web o tienda. |
| [Monitor de API](/docs/monitor/api-monitor) | Envía una petición HTTP con método, cabeceras y cuerpo propios, y evalúa campos JSON, estado y latencia. | Quieres verificar endpoints REST, GraphQL o webhooks. |
| [Monitor Sintético](/docs/monitor/synthetic-monitor) | Ejecuta un script de Playwright en un navegador real sin interfaz a través de flujos de varios pasos como inicio de sesión y pago. | Necesitas probar recorridos interactivos, renderizado JavaScript o capturas de pantalla. |
| [Real User Monitoring](/docs/rum/index) | Recoge cargas de página, Core Web Vitals, llamadas de red y errores de frontend desde sesiones reales de visitantes. | Quieres ver cómo viven tu aplicación los usuarios reales en distintos dispositivos y regiones. |

Usa sondas para detectar caídas incluso sin tráfico, y Real User Monitoring para ver la experiencia de los usuarios reales.

## ¿Filtro de descarte, regla de limpieza, pipeline de logs o Scrub It?

Los cuatro controlan qué se guarda en tu telemetría. Elige según si quieres descartar datos, enmascarar campos, transformar logs o ejecutar protección automática de PII.

| Herramienta | Qué hace | Úsalo cuando |
| --- | --- | --- |
| [Filtro de descarte](/docs/telemetry/drop-filters-and-scrub-rules) | Descarta logs, métricas o trazas coincidentes en la ingesta antes de almacenarlos o facturarlos. | Comprobaciones ruidosas o telemetría de depuración desperdician espacio y presupuesto. |
| [Regla de limpieza](/docs/telemetry/drop-filters-and-scrub-rules) | Enmascara o aplica hash a campos sensibles dentro de logs, trazas o métricas en la ingesta. | Conoces las claves o patrones exactos, como tokens o correos, que deben redactarse al llegar. |
| [Pipeline de logs](/docs/telemetry/log-pipelines) | Analiza, enriquece, renombra y reasigna atributos de logs mediante procesadores ordenados. | Las líneas de log sin formato necesitan campos estructurados, niveles de severidad o normalización. |
| [Scrub It](/docs/data-security/telemetry) | Detección automática de PII y secretos de Seguridad de Datos en flujos de telemetría, con políticas y hallazgos. | Quieres descubrimiento continuo de datos sensibles y redacción de cumplimiento en toda tu telemetría. |

Los filtros de descarte y las reglas de limpieza se ejecutan en la ingesta antes del almacenamiento; los pipelines de logs transforman el resto.

## ¿Qué función de IA debo usar?

OneUptime incluye seis capacidades de IA para distintas tareas: hacer preguntas, investigar incidentes, ejecutar tareas de operación, corregir código, conectar agentes externos y observar tus propios LLM.

| Función | Qué hace | Úsalo cuando |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Chat interactivo sobre los logs, métricas, trazas, incidentes y monitores de tu proyecto, con citas. | Quieres respuestas rápidas y consultas sobre tus datos operativos en vivo. |
| [OneUptime AI](/docs/ai/ai-sre) | Investiga automáticamente nuevos incidentes y alertas en la telemetría y publica hallazgos en la línea de tiempo. | Quieres análisis automático de causa raíz cada vez que salta un aviso. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Agentes autónomos que diagnostican y remedian problemas de infraestructura usando tus runbooks y Runners. | Quieres correcciones operativas guiadas o automáticas en hosts y clústeres. |
| [Code](/docs/ai/ai-agent) | Se conecta a tus repositorios de código, diagnostica errores desde excepciones o incidentes y abre pull requests. | Quieres que la IA rastree errores hasta el código fuente y redacte correcciones. |
| [MCP Server](/docs/ai/mcp-server) | Expone herramientas de OneUptime mediante Model Context Protocol a clientes de IA externos como Claude, Cursor y VS Code. | Quieres que tu propio asistente de código u operaciones lea y actúe en OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Monitoriza tus propias aplicaciones de IA: latencia de modelos, consumo de tokens, coste, prompts y errores mediante OpenTelemetry. | Construyes funciones con LLM y quieres vigilar su rendimiento y gasto. |

Las cinco primeras te ayudan a operar OneUptime; AI / LLM Observability monitoriza las apps de IA que tú construyes.

## ¿Cloud, App Platforms o Serverless?

Los tres muestran lo que ejecutas en proveedores cloud. Elige según la capa de abstracción donde corre tu carga de trabajo.

| Vista | Qué rastrea | Úsalo cuando |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Cuentas de proveedores cloud (AWS, GCP, Azure), recursos de infraestructura, postura IAM y gasto cloud. | Quieres visibilidad a nivel de cuenta sobre VMs, buckets, redes y facturación. |
| [App Platforms](/docs/telemetry/cloud-environments) | Las plataformas gestionadas en las que se ejecutan tus aplicaciones: Amazon ECS y Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances y App Service. | Tus aplicaciones se despliegan en una PaaS donde builds, despliegues y logs viven en la plataforma. |
| [Serverless](/docs/telemetry/serverless-functions) | Cargas Function-as-a-Service como AWS Lambda, Cloud Functions y Azure Functions. | Rastreas invocaciones, arranques en frío, duración y errores por función. |

Conecta una cuenta cloud y Cloud muestra lo que hay en ella, funciones incluidas. Una aplicación en una plataforma gestionada aparece en App Platforms, y una función en Serverless, cuando llegan sus primeros datos de OpenTelemetry.

## ¿Qué producto de bases de datos debo usar?

Las bases de datos aparecen en cinco lugares de OneUptime porque la telemetría, la salud, las aserciones SQL, la calidad de datos y la seguridad responden preguntas distintas.

| Producto | Qué comprueba | Úsalo cuando |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Telemetría de bases de datos: latencia de consultas, consultas lentas, conexiones, bloqueos y rendimiento mediante OpenTelemetry. | Quieres observabilidad profunda del rendimiento de PostgreSQL, MySQL, MongoDB o Redis. |
| [Monitor de Salud de Base de Datos](/docs/monitor/database-health-monitor) | Comprueba conectividad, retraso de replicación, saturación de pools y salud del motor según un horario. | Quieres alertas cuando una base de datos deja de responder o pierde salud. |
| [Monitor SQL](/docs/monitor/sql-monitor) | Ejecuta una consulta SQL personalizada según un horario y valida las filas o valores devueltos frente a criterios. | Quieres comprobar reglas de negocio u operación directamente a partir de resultados SQL. |
| [Data Observability](/docs/data-observability/index) | Rastrea frescura de tablas, volumen, cambios de esquema y anomalías en data warehouses y pipelines. | Los equipos de datos necesitan saber cuándo las tablas analíticas se quedan obsoletas o fallan en silencio. |
| [Data Security](/docs/data-security/index) | Descubre datos sensibles, vigila patrones de acceso riesgosos y aplica políticas de cumplimiento en almacenes de datos. | Los equipos de seguridad necesitan localizar PII expuesta y auditar accesos a bases de datos. |

Empieza con Databases para rendimiento, Monitor de Salud de Base de Datos para disponibilidad y Data Observability para frescura en warehouses.

## Próximos pasos

:::cards
- [Glosario](/docs/introduction/glossary): Cada palabra que usa OneUptime, en una o dos frases.
- [Conceptos básicos](/docs/introduction/core-concepts): Cómo se relacionan las piezas, en una sola página.
- [Inicio rápido](/docs/introduction/quickstart): Un monitor, un aviso y una página de estado en quince minutos.
:::

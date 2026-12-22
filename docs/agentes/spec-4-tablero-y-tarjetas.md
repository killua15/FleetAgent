# Spec 4 · Tablero y tarjeta → agente

Estado: **implementada 22-12-2026 en la rama `feat/agents`** · falta probarla en la interfaz y mover una tarea real en una lista de prueba · depende de las specs 0, 1 y 3 · plan completo en `agentes-plan.html` (secciones 5, 6 y 8)

Todo es genérico: cualquier proyecto y cualquier gestor de tareas que Hangar ya lea (hoy ClickUp e issues de GitHub). Technomar con ClickUp solo sirve de ejemplo.

Con esta spec se llega al **primer hito real**: un agente coge una tarjeta y termina con la MR abierta.

## Decisiones (22-12-2026)

- **«En revisión» al abrir la MR:** lo hace Hangar, en el mismo paso.
- **Arranque:** en modo plan; tras tu sí, edita.
- **Issues de GitHub:** funcionan como tarjetas, pero sin `task_status`.
- **Hueco de «en paralelo»:** solo lo ocupan las tarjetas planificando o en marcha con terminal abierto.

## Hecho

- **Datos** (migración 53): `agent_cards`, `card_events`, `task_roles`, y `open_terminals.card_id` para que una tarjeta vuelva tras reiniciar o reabrir su terminal. Código en `src-tauri/src/agents/cards.rs` (modelo, cola, transiciones) y `agents/board.rs` (arranque, cola, MCP, comandos).
- **Tarjetas:**
  - En Tareas, selector «agent · nombre (in parallel: N)» junto a la cuenta; «Give to the agent» crea una tarjeta por tarea y arranca lo que cabe.
  - La primera vez abre su worktree en su rama y su sesión en modo plan, con el brief.
  - Al reabrirla retoma la conversación (`--resume`) fuera del modo plan.
  - Cada fila del tablero lleva el chip del agente con el estado y su sitio en la cola; al pulsarlo se abre el terminal.
- **Cola por agente:** como mucho «en paralelo: N» tarjetas planificando o en marcha con terminal abierto. Al pasar una a pausa o a revisión, o al cerrar su terminal, Hangar abre la siguiente. Si una no puede arrancar, queda en pausa con el motivo y no bloquea a las demás.
- **Estados:** «Ajustes del proyecto › Estados para los agentes» lee los estados (de la lista enlazada y de las tareas del tablero, sin cambiar nada) y asigna los 4 papeles.
- **`task_status`:** solo aparece en terminales de una tarjeta y solo mueve su tarea. Antes de mover, relee el estado en ClickUp. Rechaza:
  - una transición que no sea una de las 5;
  - una tarea padre (con subtareas);
  - una tarea fuera de los 4 estados (alguien la movió);
  - un issue de GitHub.
- **Al abrir la MR** de la rama de la tarjeta, Hangar mueve la tarea a «en revisión» por pasos permitidos (por hacer → en marcha → en revisión) y la tarjeta pasa a «review».
- **Movimientos a mano:** el hook de la spec 3 también pregunta por la tarea. Si cambió sin Hangar, se lo dice al agente una vez (si ya no está en marcha, que pare) y actualiza la tarjeta.
- **Memoria (capa 5):**
  - «Your task» con clave, título, enlace y brief;
  - el bloque de su tarea, sacado del documento del rol «Tareas»;
  - la feature enlazada (Hangar la propone por el código `FT-…` o el título, y tú la confirmas al darle la tarea) limita el vocabulario y el contexto a esa feature.
- **Pantallas:** chip de la tarjeta en Tareas, «TARJETAS» en cada ficha de agente (abrir u olvidar) y la clave de la tarea en el chip del agente en el grid.

**Comprobado:**
- Tests de las 5 transiciones (y que todo lo demás se rechaza), cola, sesión recordada, movimiento fuera de Hangar, bloque de la tarea, feature y propuesta de feature.
- Las llamadas HTTP reales de ClickUp contra un servidor simulado: un `GET` de la tarea y un único `PUT /task/{id}` con `{status}` y el token.
- Con una app de Tauri simulada y un ClickUp simulado con estado:
  - `task_status` rechaza saltarse un paso y mueve a «em andamento»;
  - abrir la MR mueve a «verificar»;
  - un cambio a mano se avisa una sola vez;
  - las únicas escrituras fueron dos `PUT` de estado sobre esa tarea;
  - la cola intentó arrancar la siguiente tarjeta sola.
- 958 tests de backend y 214 de frontend en verde. Hangar dev aplicó la migración 53 sobre los datos de prueba.
- **No se movió nada en ClickUp real.**

**Pendiente:**
- Probar en la interfaz: dar 2 tareas a un agente con «en paralelo: 1» y ver la cola.
- Mover una tarea de verdad en una **lista de prueba** de ClickUp, y abrir una MR real en un repo de prueba.

## Problema

- Hoy el tablero de **Tareas** abre un worktree por tarea con una cuenta, pero no con un agente: no hay sandbox, ni MCP de Hangar, ni memoria, ni rol.
- Una tarea no queda unida a su sesión. Si la cierras, Hangar no sabe que esa tarjeta tiene una conversación y una rama.
- No hay cola: el «en paralelo: N» de la ficha no hace nada.
- El agente no puede mover el estado de su tarea, y Hangar no sabe cuándo alguien la mueve a mano.
- La memoria (spec 3) no sabe de qué feature es la tarea, así que el vocabulario por patrón carga el de todas las features.

## Objetivos

1. **Tarjeta → agente desde el tablero.** En Tareas, junto a la cuenta, eliges un **agente**. Cada tarea elegida se convierte en una **tarjeta** de ese agente, con:
   - su worktree y su rama (la del gestor o la de la plantilla del enlace, como hoy);
   - su sesión de Claude Code, con el sandbox, el MCP, la memoria y el rol del agente.

   La primera vez el agente arranca en **modo plan**: propone el plan y espera tu sí. Esa es la aprobación de Claude Code (`ExitPlanMode`); después edita en su worktree.
2. **La tarjeta recuerda su sesión.** Si la vuelves a abrir, Hangar retoma la misma conversación (`--resume`) en el mismo worktree, en vez de abrir otra. El tablero marca cada tarea con el chip del agente que la lleva y el estado de la tarjeta.
3. **Cola con «en paralelo: N».** Si el agente ya lleva N tarjetas trabajando, las nuevas esperan en cola por orden de llegada. Cuando una deja de estar en marcha, arranca la siguiente. El tablero dice «en cola · 2.ª» y por qué espera.
4. **Los 4 papeles de estado, por proyecto.** En los ajustes del proyecto asignas a cada papel el estado real de tu gestor: por hacer, en marcha, pausa y en revisión. Hangar lee los estados de tus listas, y leer no cambia nada.
5. **`task_status`, la herramienta MCP del agente**, solo para la tarea de su tarjeta y solo con estas transiciones:
   - por hacer → en marcha;
   - en marcha → pausa;
   - en revisión → pausa;
   - pausa → en marcha;
   - en marcha → en revisión.

   Además, Hangar:
   - relee el estado en el gestor antes de mover nada; si no está donde la tarjeta cree, no mueve y se lo dice al agente;
   - nunca mueve una tarea padre (una tarea con subtareas) ni otra tarea que no sea la de la tarjeta;
   - deja cada movimiento en el registro de la tarjeta.
6. **Si alguien la mueve a mano, el agente lo respeta.** Cuando le escribes, el hook de la spec 3 también comprueba el estado de su tarea (como mucho cada 5 minutos). Si salió de «en marcha» sin que él la moviera, se lo dice y deja de trabajarla. La vigilancia en segundo plano, sin que le escribas, llega con el latido (spec 7).
7. **Capa 5 de la memoria (la tarea):**
   - la sección de memoria gana «Your task»: clave, título, enlace y brief;
   - si el proyecto tiene el rol «Tareas y dependencias», se añade el **bloque de su tarea**: la sección del documento que nombra su clave o su título.
8. **Tarea → feature.** Al coger la tarea, Hangar propone a qué feature pertenece mirando si el título o la descripción citan una (por ejemplo, `FT-0003`). Tú lo confirmas o lo cambias en el tablero y queda guardado. Con ese enlace:
   - el vocabulario y el contexto con patrón (`Features/FT-*/CONTEXT`) se limitan a **su** feature;
   - desaparece el límite que dejó la spec 3.

## No objetivos

- **Dependencias entre tarjetas** (esperar a otra tarea, apilar, reglas por estado): spec 6. En esta spec la cola es solo por orden de llegada.
- **La mesa y las preguntas como avisos**: spec 5. Si el agente necesita algo, lo pregunta en su terminal y pasa la tarea a pausa con `task_status`.
- **Vigilar la MR y los comentarios**: spec 7. **Fusionar**: spec 9 (y nunca por defecto).
- **Crear o borrar tareas en el gestor, comentar en ellas o tocar otros campos**: nunca. Solo el estado, y solo de la tarea de la tarjeta.
- Mover estados en gestores sin estados propios: un issue de GitHub solo está abierto o cerrado. Ahí `task_status` dice que no está disponible (ver pregunta 3).

## Enfoque

### Datos (migración nueva)
- `agent_cards`:
  - agente, proyecto, fuente, id externo, clave, título, URL;
  - rama, worktree, terminal, sesión, feature enlazada;
  - estado de la tarjeta: `queued` | `planning` | `working` | `paused` | `review` | `done`;
  - posición en la cola y fechas.
- `card_events`: los movimientos de estado y quién los hizo (agente, Hangar o fuera).
- `task_roles`: proyecto, fuente, contenedor (la lista), papel → estado real.

### Gestor de tareas
- **ClickUp:** el adaptador gana dos llamadas.
  - Leer: los estados de una lista (`GET /list/{id}`) y una tarea con su padre y sus subtareas (`GET /task/{id}?include_subtasks=true`).
  - Escribir: el estado (`PUT /task/{id}` con `{status}`), lo único que escribe, y solo desde `task_status`.
- **GitHub:** sin estados que mover.
- **Pruebas:** contra un ClickUp simulado dentro del test, con su dirección configurable. **Contra tu cuenta real no se mueve nada:** como mucho se leen los estados de una lista. Los movimientos reales los pruebas tú en una lista de prueba.

### Lanzar una tarjeta
- Se reutiliza `open_task_worktrees` con un agente en lugar de una cuenta: worktree y rama como hoy, y `open_agent_terminal` con el brief.
- Las reglas del agente ganan unas líneas:
  - empieza con un plan;
  - mueve su tarea con `task_status`: a en marcha al empezar a editar, a pausa si se atasca o pregunta, a en revisión al abrir la MR;
  - nunca toca otra tarea.
- `open_merge_request` sobre la rama de una tarjeta mueve la tarjeta a «review» y, si el papel está asignado, la tarea a «en revisión» (ver pregunta 1).
- Cerrar el terminal de una tarjeta no la borra. Volver a abrirla retoma la sesión.

### Cola
- Por agente: como mucho `max_parallel` tarjetas en `planning` o `working`.
- Cuando una pasa a `paused`, `review` o `done`, o se cierra, Hangar abre la primera de la cola (ver pregunta 4).
- La cola sobrevive a reiniciar Hangar.

### Memoria
- `recall::Inputs` gana la tarjeta: tarea, brief y feature.
- El bloque de la tarea se saca del documento del rol «Tareas» buscando la sección cuyo título contiene la clave (o el título de la tarea) hasta la siguiente sección del mismo nivel.
- Los patrones de feature se filtran por la feature enlazada.

### MCP de Hangar
- `task_status(role)`, donde `role` es `in_progress` | `paused` | `in_review`. «Por hacer» no hace falta: el agente nunca vuelve una tarea a ese estado.
- Hangar mira el estado real; si la transición no está permitida, lo rechaza y explica por qué.

### Pantallas
- **Tareas:** selector «Agente» junto a «Cuenta». Por tarea:
  - el chip del agente y el estado de la tarjeta (en cola, planificando, en marcha, en pausa, en revisión);
  - «Abrir» retoma la sesión;
  - la feature propuesta, con su selector.
- **Ajustes del proyecto › Estados para los agentes:** los 4 papeles, cada uno con un selector con los estados reales de tus listas.
- **Agentes › «Ahora»:** las tarjetas de cada agente, con su estado y su sitio en la cola.
- **El grid:** el terminal de una tarjeta muestra la clave de la tarea junto al chip del agente.

## Criterios de aceptación

1. Desde Tareas, eliges un agente y 2 tareas: cada una abre su worktree, su rama y la sesión del agente en modo plan, con el brief y la memoria. El tablero marca las dos con el chip del agente.
2. Con «en paralelo: 1», la segunda tarjeta queda en cola. Cuando la primera pasa a en revisión o a pausa, la segunda arranca sola.
3. Cerrar y reabrir una tarjeta retoma la misma conversación en el mismo worktree.
4. Con los papeles asignados, `task_status` mueve la tarea solo con las 5 transiciones. Rechaza:
   - una transición no permitida;
   - una tarea padre;
   - una tarea que alguien movió a mano;
   - cualquier tarea que no sea la de la tarjeta.

   Comprobado contra el ClickUp simulado; la cuenta real no se toca.
5. Abrir la MR de la rama de una tarjeta la pasa a «en revisión».
6. Si la tarea sale de «en marcha» por otro lado, el agente lo sabe la próxima vez que le escribes.
7. La memoria lleva «Your task» y el bloque de la tarea. Con la feature enlazada, el vocabulario y el contexto son solo los de esa feature.
8. Un proyecto sin papeles asignados funciona igual, sin `task_status`. Un issue de GitHub también funciona como tarjeta.
9. Tests de cola, transiciones, bloque de la tarea, propuesta de feature y adaptador simulado. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Quién mueve la tarea a «en revisión» al abrir la MR?**
   - Hangar, en el mismo paso que abre la MR (lo que recomiendo: así no depende de que el agente se acuerde).
   - El agente, con `task_status`.
2. **¿Cómo arranca una tarjeta?**
   - En modo plan: propone y espera tu sí en el terminal, y después edita (lo que recomiendo, y es lo que dice el plan).
   - Directamente editando.
3. **Issues de GitHub, que no tienen estados:**
   - `task_status` no está disponible (lo que recomiendo por ahora);
   - o se asignan los papeles a etiquetas del repo.
4. **¿Qué ocupa un hueco de «en paralelo: N»?**
   - Solo las tarjetas planificando o en marcha; en pausa y en revisión lo dejan libre (lo que recomiendo, porque no gastan cuota mientras esperan).
   - Toda tarjeta con terminal abierto.

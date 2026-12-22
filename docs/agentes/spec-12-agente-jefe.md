# Spec 12 · Agente jefe (opcional)

Estado: **aprobada e implementada 22-12-2026** en la rama `feat/agents` (la prueba con tus agentes reales está pendiente) · depende de las specs 5 y 6 · plan completo en `agentes-plan.html` (fase 5)

**Es opcional.** No existe hasta que lo creas, y sin él todo funciona igual que ahora: cada agente con su mesa por proyecto (spec 5). Vale para cualquier proyecto y gestor de tareas.

## Decisiones (22-12-2026)

- **Te propone el reparto** y lo apruebas de una vez.
- **Un jefe por usuario.**
- **Solo reparte cuando se lo pides.**
- **Cuenta y modelo de su ficha.**

## Problema

1. **Con varios agentes, el que reparte eres tú.** Por ejemplo, «Dev TMS», «Revisor» y «Docs». Cada mesa ve solo su agente y su proyecto. Decidir qué tarea va a qué agente, ver quién está libre y mover trabajo de uno lleno a uno libre se hace a mano, mesa por mesa.
2. **Ninguna vista cruza agentes.** No hay ningún sitio al que preguntar «¿qué tienes en marcha en total?» o «¿qué está parado y por qué?». Hay que abrir cada mesa.
3. **El plan lo dejó para el final, como opcional:** «le hablas a uno y reparte entre los demás».

## Objetivos

1. **Un agente jefe,** creado como cualquier agente (spec 0), con un tipo «jefe»:
   - su sesión es una mesa que cruza agentes: ve todos tus agentes, o los que elijas, en todos sus proyectos;
   - no edita código, igual que la mesa, porque `Edit` y `Write` se deniegan;
   - no tiene tarjetas propias.
2. **Herramientas del jefe** (las de la mesa, cruzando agentes):
   - `agents`: cada agente, con sus dominios (spec 0), sus huecos libres, sus tarjetas por estado y lo que espera;
   - `backlog`: las tareas sin tarjeta de los proyectos que ve, con sus dependencias (spec 6);
   - `assign(task, agent)`: pone la tarea en la cola de ese agente. Es lo mismo que hace su mesa al encolar, con las mismas dependencias y el mismo tope de paralelo;
   - `reassign(card, agent)`: solo para una tarjeta que todavía no arrancó (en cola o en pausa sin rama), para que no se pierda trabajo;
   - `status`: el resumen cruzado (en marcha, en revisión, preguntas, conflictos, MRs que cumplen la política).
3. **Reparto por dominios y carga:**
   - el jefe propone a quién va cada tarea, por los dominios del agente y su hueco libre;
   - lo que hace sin preguntarte o con tu visto bueno lo decide la pregunta 1;
   - lo que corrijas («las de BD siempre a Dev TMS») va a su memoria (spec 3).
4. **Las preguntas de los agentes siguen siendo tuyas** (spec 5). El jefe no las contesta; solo te recuerda las que esperan.
5. **Hablarle desde donde quieras:**
   - en Hangar, con un panel como el de la mesa;
   - por consola, con `hangar agent <slug>`;
   - con Remote Control y móvil (spec 10) si lo enciendes.

## No objetivos

- **Tocar el gestor de tareas más allá de lo permitido.** El jefe no crea, edita ni cierra tareas, y no mueve ninguna. Las transiciones permitidas las hacen las tarjetas al arrancar, pausar o abrir su MR, igual que ahora.
- **Escribir en la forja.** Nada de MRs, comentarios ni fusiones: eso es de las tarjetas (specs 7 y 9).
- **Contestar las preguntas de los agentes en tu lugar.**
- **Saltarse lo que ya limita a los agentes:** dependencias, tope de apilado, «en paralelo», agentes asignados a otra persona.
- **Varios jefes que se pisen:** uno por usuario (ver pregunta 2).

## Enfoque

- **Ficha (spec 0):**
  - `agents.kind`: `worker` o `chief` (migración 61);
  - un jefe tiene la lista de agentes que ve (todos por defecto) y no tiene «en paralelo»;
  - en la ficha cambian los campos según el tipo.
- **Sesión:**
  - se abre como la mesa (`desk`), con un `Grant` sin proyecto, de tipo jefe;
  - sus reglas de arranque le explican qué puede hacer y qué no.
- **Herramientas (`agents/chief.rs`):**
  - reutilizan las funciones de la mesa (`desk`) y de las dependencias (`deps`), pasando el agente y el proyecto en cada llamada;
  - `assign` llama a `cards::enqueue` en el tablero de ese agente y después a `board::kick`, así que el agente arranca la tarjeta cuando sus dependencias y huecos lo permiten.
- **Lo que no puede:** `DENIED` del jefe incluye todas las herramientas de tarjeta y de forja (`git_*`, `mr_*`, `open_merge_request`, `merge_*`). Una prueba lo comprueba sobre la lista de herramientas.
- **Pantallas:**
  - «Agentes» tiene un panel «Jefe» con su conversación, como la mesa;
  - un resumen arriba, con el trabajo por agente y por estado;
  - un aviso cuando reparte, si lo hace sin preguntarte.
- **Por comprobar al empezar:** con tres agentes de prueba y una lista simulada del gestor, que el reparto respeta dominios, huecos y dependencias, y que el jefe no puede llamar a ninguna herramienta de tarjeta.

## Criterios de aceptación

1. Sin jefe, no aparece nada nuevo.
2. **Con un jefe y tres agentes:** «¿qué tenéis en marcha?» da el resumen cruzado correcto, con preguntas, conflictos y MRs listas.
3. **«Reparte el backlog de TMS»:**
   - cada tarea va al agente con su dominio y hueco libre;
   - las que dependen de otras quedan en cola con su motivo;
   - nada pasa del «en paralelo» de cada agente.
4. **`reassign`:**
   - con una tarjeta en cola, la mueve;
   - con una tarjeta en marcha, la rechaza y dice por qué.
5. **El jefe no puede** editar archivos, hacer push, abrir ni fusionar MRs, mover tareas ni contestar preguntas: lo comprueba una prueba sobre sus herramientas y permisos.
6. Una corrección tuya al reparto queda en su memoria y se usa en el siguiente. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Reparte solo, o te propone primero?**
   - Te propone el reparto y tú lo apruebas de una vez, como el grafo de dependencias de la spec 6 (lo que recomiendo para empezar).
   - Reparte solo, como la mesa actúa sobre sus tarjetas sin confirmación, y te avisa de lo que hizo.
2. **¿Cuántos jefes?**
   - Uno por usuario, que ve los agentes que elijas (lo que recomiendo).
   - Uno por proyecto.
3. **¿Reparte las tareas nuevas que entran en el backlog,** sin que se lo pidas?
   - No, solo cuando se lo pides (lo que recomiendo: no gasta cuota mientras no le hablas).
   - Sí, en el latido: lee las tareas nuevas y reparte según la pregunta 1.
4. **¿Con qué cuenta y modelo?**
   - Los de su ficha, como cualquier agente (lo que recomiendo).
   - Uno ligero por defecto, porque solo reparte y resume.

## Cómo quedó (implementación, 22-12-2026)

- **Ficha.**
  - «TIPO: agente / jefe», con un jefe como mucho; la migración 61 añade `agents.kind` y `sees_json`.
  - Con jefe, la ficha cambia: desaparecen «en paralelo» y «latido» y aparece «VE: todos / los que elijas».
  - El jefe no tiene latido.
  - `cards::enqueue` rechaza al jefe venga de donde venga.
- **Sesión** (`agents/chief.rs`).
  - Abre en una carpeta vacía propia, con los permisos de la mesa (`Edit` y `Write` denegados), y reanuda su conversación.
  - No se guarda para reabrirla al reiniciar.
  - Se llama «<jefe> · Jefe» en `/resume` y en Remote Control.
  - Como abrirlo es cosa del propio agente, no se puede abrir de otra forma:
    - la mesa y «Abrir…» se niegan;
    - `hangar agent <jefe>` abre su sesión;
    - `--here`, `--edit` y `--worktree` se niegan.
- **Herramientas** (`listed_tools` en `mcp.rs` decide lo que ve cada terminal):
  - `agents`, `backlog`, `propose_assignments`, `propose_reassign` y `status`;
  - más las de memoria (`remember`, `forget_note`, `memory_status`, `propose_decision`);
  - nada de tarjeta, git, forja ni mesa, y ninguna otra terminal recibe las suyas.
- **«Dominios».** No son un campo: el jefe juzga por el rol, los directorios habituales y lo que recuerda (spec 3).
- **Proponer y aprobar.**
  - Las propuestas se guardan en `chief_proposals`, y una nueva sustituye a la que no habías decidido.
  - En «Agentes › JEFE» marcas las que apruebas; el resto se rechaza.
  - Lo aprobado entra en la cola de cada agente como lo haría su mesa, con dependencias y «en paralelo».
  - Una tarjeta solo se mueve si sigue sin arrancar al aprobar; si no, la propuesta queda caducada con el motivo.
  - El jefe se entera de lo que decidiste en su siguiente mensaje.
- **El resumen** de «Agentes › JEFE» cuenta, por agente, las tarjetas por estado y las preguntas que te esperan.


## Analizar y encadenar (22-12-2026, rama `feat/chief-analysis`)

Antes de repartir una tarea, el jefe la lee entera y comprueba si ya está hecha. Puede proponer una cadena de agentes o dejar la tarea sin asignar.

- **Herramientas nuevas, todas de solo lectura:**
  - `task`: título, estado, enlace, la descripción (hasta 4 000 caracteres), sus dependencias aprobadas y las tarjetas que ya tiene.
  - `evidence`: indicios de que ya está hecha. Reúne:
    - las tarjetas de Hangar con su MR, y si Hangar la fusionó;
    - el estado de tipo hecho o cerrado en el gestor;
    - en git, las ramas y commits que mencionan la clave y si ya llegaron a la rama por defecto.

    No hace fetch: trabaja «según lo último descargado».
  - `search_code`: `git grep` sin distinguir mayúsculas, con un máximo de 40 líneas.
- **`propose_assignments` acepta dos cosas nuevas:**
  - `agent: "none"`: dejar la tarea sin asignar. En el panel sale como «no asignar», y aprobarla significa «entendido».
  - `then: [...]`: las etapas siguientes en orden, por ejemplo PRD→TDD TMS y luego Dev TMS.
- **Las etapas:**
  - Solo se encola la primera, y la cadena se guarda en `card_stages`.
  - Cuando esa tarjeta llega por primera vez a «en revisión» o «hecha» (`cards::set_state`), Hangar propone la siguiente (`kind = 'stage'`) y te avisa. No arranca sola.
  - La tarjeta de la etapa siguiente va sobre la rama de la anterior (`base_branch`), en una rama propia (`<rama>-<agente>`), con una nota de lo que dejó la etapa anterior.
  - Una propuesta nueva del jefe no borra una etapa pendiente.
- **Agentes sin rol:** `agents` los marca y las reglas le dicen al jefe que te pregunte qué hacen antes de darles trabajo. La ficha avisa cuando hay un jefe y el agente no tiene rol.
- **Datos:** la migración 62 reconstruye `chief_proposals`, porque su CHECK de `kind` admite ahora `skip` y `stage`; añade `then_json`, `base_branch` y `notes`, y la tabla `card_stages`.

## Proyectos, repos y documentación de cada agente (22-12-2026, rama `feat/agent-projects-docs`)

**Qué pasaba.** Había dos proyectos `tms-server`, y uno apuntaba a una carpeta que ya no existía. Ningún proyecto tenía su lista de ClickUp enlazada, así que la misma tarea salía en los dos y el jefe no podía proponerla («in several projects»). Además, el jefe no recibía la documentación.

- **Nombres repetidos.**
  - `project_named` elige primero el proyecto cuya carpeta está en esta máquina y, si no basta, el que usan los agentes. Si aun así hay varios, el error los lista con su ruta.
  - `propose_now` cambia el nombre de cada proyecto por su id, de modo que un proyecto ya no puede entrar dos veces.
  - Si falta la carpeta, `evidence` y `search_code` dicen de qué proyecto es, cuál es su ruta y dónde se corrige.
- **Ficha del agente (migración 63: `agents.projects_json` y `docs_json`).**
  - **PROYECTOS Y REPOS:** con qué proyectos trabaja. Por cada uno se ve su carpeta, con «Cambiar carpeta…» (`set_project_path`), y su lista de ClickUp (`link_task_source`). La carpeta y la lista son del proyecto, no del agente.
  - El jefe no da a un agente tareas de un proyecto que no está en su ficha.
  - Para el jefe, su lista limita el backlog. Si no tiene, usa los proyectos de las fichas de sus agentes y los de sus tarjetas y mesas. En `agents` ve «works on: …».
  - **DOCUMENTACIÓN:** «la de sus proyectos» o fuentes concretas, siempre de solo lectura.
- **Documentación del jefe.** `docs_servers_for` usa las fuentes que elige la ficha. Si no hay, usa las del proyecto de la terminal; en el caso del jefe, las de sus proyectos más las que son para todos.
- **Proyectos viejos.** Ajustes › projects marca «carpeta no encontrada» (`missing_project_paths`).

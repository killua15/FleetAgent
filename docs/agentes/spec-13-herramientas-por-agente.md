# Spec 13 · Herramientas de Hangar por agente

**Estado:** publicada en Hangar 0.22.0 (22-12-2026). En 0.22.1, el agente recibe siempre la lista de bloques apagados y la indicación de pedir que los actives, en vez de pedirte comandos. Desde la rama `fix/toolbox-live`, todas las herramientas del catálogo se listan siempre y cada llamada consulta la ficha en ese momento: activar un bloque funciona sin reabrir la terminal, y el agente recibe un aviso del cambio en su siguiente mensaje.

## Por qué
Hasta ahora un agente recibía un juego fijo de herramientas:
- git fetch y push;
- su propia MR: abrirla, comprobar si se puede fusionar, leer y responder sus hilos;
- el estado de la tarea de su tarjeta;
- su memoria;
- la documentación.

Hangar sabe hacer mucho más y nada de eso llegaba al agente: todas las MRs de tus proyectos, las tareas, el historial de git, las terminales y las cuotas. Por ejemplo, MY-MR-ANALIZER («Analizador de mis MR y comentarios») ni siquiera podía listar tus MRs.

## Qué hace
- **Un catálogo** (`src-tauri/src/agents/toolbox.rs`, `BLOCKS`) declara cada bloque: sus herramientas, si solo lee o también propone, y qué función de Hangar usa cada una.
  - La ficha lee ese mismo catálogo (`list_tool_blocks`), así que lo que ofrece y lo que recibe el agente coinciden.
- **En la ficha, sección «HERRAMIENTAS DE HANGAR»:** cada bloque puede estar apagado, en leer, o en leer y proponer. Se guarda en `agents.tools_json` (migración 64).
- **Alcance:**
  - los proyectos de la ficha;
  - si no tiene, el proyecto de su terminal;
  - para el jefe, `chief_projects`.
- **Credenciales:** todo se ejecuta en Hangar con sus credenciales. Ningún token llega a la terminal.
- **Las propuestas:** una herramienta `propose_*` no hace nada por sí sola.
  - Guarda una fila en `agent_actions` y te avisa: notificación y chat, categoría «aprobaciones».
  - En Agentes › **PENDIENTE DE APROBAR** puedes editar el texto y aprobar o rechazar.
  - Al aprobar, `toolbox::run` lo hace y deja `done` o `failed` con el motivo.
  - El agente se entera en su siguiente mensaje (`toolbox::notice`).

## Bloques

| Bloque | Leer | Proponer |
|---|---|---|
| MRs y tareas | `mrs` (las abiertas: tuyas, las que te piden revisar y las de otros), `mr` (descripción, aprobaciones, pipeline, conflictos, hilos), `mr_diff`, `tasks`, `task_detail` | `propose_mr_comment` (comentario o respuesta en un hilo, con la marca de agente), `propose_task_status`, `propose_task_comment` |
| Código y repos | `git_log`, `git_branches`, `commit_files`, `commit_diff`, `worktree_changes`, `diagrams` | — |
| Coordinación | `sessions` (terminales de sus proyectos), `terminal_tail`, `agents_board` | `propose_message` (escribir en otra terminal) |
| Uso y avisos | `usage` (cuotas de las cuentas y presupuestos de los proyectos) | `propose_notify` |

## Nunca
- Aprobar, fusionar o cerrar MRs.
- Escribir en ClickUp, GitLab o una terminal sin que tú lo apruebes.
- Ver proyectos que no son suyos.

## Fuera de esta entrega
Otras partes de Hangar pueden convertirse en bloques añadiéndolas al catálogo:
- la fábrica;
- las máquinas remotas;
- los ajustes;
- crear tareas;
- construir el grafo.

El grafo de código (graphify) ya lo recibe todo agente cuando está construido, y no depende de estos bloques.

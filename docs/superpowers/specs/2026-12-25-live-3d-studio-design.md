# Live 3D studio: design

- Date: 2026-12-25
- Status: direction approved by the maintainer; details marked **(call)** are the author's and can
  be changed. One question is open (section 9).
- Supersedes: an earlier path-tracer-first proposal that was not merged. Its path tracer becomes
  the optional still mode described here.

## 1. Intent

People and AI agents make 3D animation together, in the way a small studio does: block it out,
set the camera, animate, look, adjust, render. A person works by looking and dragging. An agent
works by saying what it wants and reading back what happened. Both edit one document, and both
see the change at once.

Scripts alone are not enough for 3D: nobody can place and time things well without looking. Speed
means two things: the view answers quickly, and a new shot does not require writing a renderer,
characters and motion from scratch.

## 2. Decisions

Made by the maintainer:

1. A real-time renderer is the main renderer. The editing view is the final output. A path tracer
   is an optional mode for stills.
2. The editor runs in the browser and grows from `rust-motion studio`.
3. Stage order: (1) save a scene document and see 3D in the browser with timeline playback;
   (2) click and drag editing with undo; (3) characters, rigs, motion sets and camera shots;
   (4) effects and high-quality output. Agent tools are part of every stage.
4. The agent must understand the timeline and live edits, and handle camera angles.
5. A person's drag is recorded as an offset relative to a named object, never as raw
   coordinates.
6. No positions or path data are typed by hand by an agent, and no rotation triples.

## 3. What exists today

| Fact | Where |
|---|---|
| 3D is drawn by sorting faces back to front, on CPU and GPU; there is no depth buffer | `crates/rasterizer/src/scene3d/software_render.rs`, `wgpu_backend/compile/nodes.rs` |
| The scene document has relations (`on`, `next_to`) and atomic patches; no time, revision or undo | `crates/rasterizer/src/scene3d/document/` |
| `studio` draws built-in compositions only, at a fixed size and length; `--project` is printed, not rendered | `crates/cli/src/studio.rs` |
| `serve` already keeps only the latest seek request; neither server checks `Origin` | `crates/cli/src/serve.rs` |
| Nothing launches the MCP server, and its 3D tools return no images | `crates/mcp` |
| Extruded paths and glTF assets are drawn as a cube | `crates/rasterizer/src/scene3d/geometry.rs` |

A throwaway toy renderer (a GPU ray marcher) drew a 45 s, 1280x720 film with six mascots. Its
final pass took 97.7 s for 1080 frames on a loaded Apple M4 Pro, about 11 frames per second, so
**24 fps live playback has not been shown**. Making that film took about 4,300 lines of renderer
code and 3,200 hand-written numbers, which is the cost this design removes.

## 4. Approaches considered

| Approach | Trade-off | Result |
|---|---|---|
| New depth-buffered GPU rasterizer for view and export | Meshes and many objects are natural; glass and jelly are approximate | **Chosen** |
| Path-traced finals with a separate preview | Best light; two lighting models, hours per film, a person approves one picture and gets another | Excluded by decision 1 |
| Grow the toy ray marcher | Exists and looks good; fixed object limits, meshes need conversion, cost grows with object count | Fallback if the stage 1 frame gate fails |

For the editor, the browser shows frames the engine renders **(call)**. A renderer compiled to
WebAssembly needs a newer `wgpu` and is incomplete on Linux browsers; a native editor was
excluded by decision 2.

## 5. Architecture

### 5.1 One document, one session

A Rust session owns the scene document, its history, the geometry and picking. The browser and
the MCP agent are clients that send the same operations and get the same facts. There is no
second copy of the scene in JavaScript.

- Every change is an operation on a named thing and produces a new revision.
- A write states the revision it was based on. An agent's write based on a stale value is refused
  with the current value; a person's write always lands **(call)**.
- `changes_since(rev)` tells an agent what a person changed, in words, with the consequences.
  `editor_context` gives the playhead, shot, selection and the person's viewpoint.
- Undo is per author.

### 5.2 Drag record

A drag is stored as `{ relative_to: <named object>, offset: [x, y, z] }` in that object's frame.
Each component is a multiple of the reference's width, height or depth ("0.3 of the tree's width"),
so the object follows the reference when it moves or is resized. On an axis where the reference has
no extent, such as the height of a floor, the component is in metres **(call)**. The reference is the
supporting object, else the stage; never a moving character or prop unless the person attaches to
it. The editor shows the reference before the
drop. A word such as `front_left` replaces the numbers only when the drop matches it within a
tolerance. A camera drag is stored as side, height and size relative to the shot's subjects.

### 5.3 Time

The document has a duration, a frame rate, shots, keys and named events. Times may be anchored to
events (`cup.move.end + 0.2s`). Frame `n` rendered alone equals frame `n` rendered in sequence,
so motion is closed-form or baked, never integrated from frame to frame.

### 5.4 Cameras

A shot names its subjects and says size, side, height and move in words. The engine solves the
camera and reports what it achieved against what was asked. It can draw several candidate angles
of one moment on a labelled sheet. Computable checks: subject visibility, occlusion, headroom,
screen direction across a cut, jump cuts, captions covering faces.

### 5.5 What an agent can perceive

An agent cannot watch a video, so the session turns time into things it can read:

- a timeline outline and `state_at(time)` in words;
- contact strips and motion paths as still images;
- checks with numbers: reading time, foot sliding, interpenetration, velocity jumps, action off
  screen, sound and picture alignment.

### 5.6 Renderer

A `wgpu` rasterizer with a depth buffer, instancing, an id buffer for picking, key and ambient
light and contact shadows first; physically based materials, soft shadows, ambient occlusion,
bloom and accumulation for anti-aliasing, depth of field and motion blur later. While moving it
shades one sample per pixel; when idle it accumulates up to the export setting, so the settled
view and the exported frame are the same picture. The page says which one it is showing. Without a
GPU adapter the page says so; it never substitutes the old renderer silently.

The toy film's look (a small analytic lighting model) is kept as a goal. Its code is not copied.
Prototype code is not ported before its sources and licences are reviewed.

### 5.7 Safety

The studio listens on `127.0.0.1`. It refuses a foreign `Origin` or `Host`, and every write needs
a session token. Both are in place before the first write path.

## 6. Stages

Each stage ends with something a person can touch and an agent acceptance task done with tools
alone.

| Stage | Person | Agent | Done when |
|---|---|---|---|
| 1.0 Spike (throwaway, outside the repository) | orbits a toy scene in a browser, plays a camera move | - | the frame gate in section 7 is measured |
| 1a Save and see | saves `scene.json`, sees it update in the browser; a broken file shows its error over the last good frame | launches `rust-motion mcp`; `scene3d render` writes a PNG | edit-to-picture works without restarting |
| 1b Real-time renderer | orbits freely or looks through the shot camera | picks objects by name in renders | frame gate holds |
| 1c Time | plays and scrubs the timeline, hears a reference track | `outline`, `state_at`, contact strip, timing checks | authors a 10 s two-shot scene |
| 2 Edit by hand | selects, drags, snaps, undoes, comments, compares versions | `changes_since`, `editor_context`, `apply` with `base_rev` | after a person's edits the agent reports them correctly and builds on them |
| 3 Characters and cameras | picks a character, drags a hand or gaze target, edits easing curves, picks a camera candidate | makes a character from words and a seed, says intent instead of keys | a 30 s scene authored with verbs, each verb approved from its strip |
| 4 Effects and output | renders with progress and cancel | named looks, render jobs, sound and captions | the toy film is rebuilt as one document with no per-shot engine code |

The 1a picture comes from today's CPU renderer. It is scaffolding to prove the loop, not the
delivered look.

## 7. Frame rate

Gate for stage 1, at 1280x720: the whole clip plays live at 24 fps with no dropped frame, and
drag or orbit to painted answer is at most 50 ms at the 95th percentile. 1920x1080 is measured
but does not block **(call)**.

Ways to reach it, in order: one sample per pixel while moving; a persistent device and prepared
geometry; only the newest input rendered; binary JPEG instead of PNG in base64; lower resolution
while dragging, stated on screen; a render-ahead cache, reported as cached and not as real time.

Measure with a release binary run directly, per-pass GPU timestamps on the server and
input-to-paint in the browser, on an idle machine, at least five runs with the spread. A gate not
run on an idle machine is reported as not run.

## 8. Out of scope

Sculpting, UV and texture painting, weight painting and auto-rigging of arbitrary meshes,
realistic humans and hair, cloth, fluid and destruction simulation, node graphs and shader
editing, multi-user editing, render farms, bundled motion capture or scanned assets, voice
generation, camera tracking onto footage, CAD.

## 9. Open question

**What defines a correct 3D frame?** ADR 0001 makes the CPU renderer the oracle. A real-time GPU
renderer either needs a CPU twin for every feature (about twice the renderer work), or a new ADR
that defines 3D output by the GPU renderer and tests it with computable checks (depth, object ids,
picking, projection) and golden frames on software adapters, keeping ADR 0001 for 2D. ADR 0008
already does this for custom shaders. Recommendation: the new ADR. This must be answered before
stage 1b.

## 10. Calls made without asking

- Reversed non-goals of the earlier proposal (interactive editor, rigging and IK, near-real-time)
  are recorded in a new ADR.
- Rendering a 3D scene from the command line without a suitable adapter fails with exit code 3, the
  CLI's code for a missing capability.
- Glass and jelly are approximate in video; the path tracer covers stills.
- Sound: a reference track in stage 1, effects and music in stage 4.
- Users may supply logos, voice recordings and motion files as inputs. They are never committed.
- If `2.0.0` is still unpublished when 3D types change, the released 3D types become
  `non_exhaustive` first.

## 11. Risks

- Raster frame cost, preparation after an edit and end-to-end latency are unmeasured.
- Character quality is unproven in a rasterizer; the prototype toys are ray-marched.
- A format made of words fails on the first action it cannot say, and shared verbs can make every
  film look alike.
- The full plan is at least 25,000 changed lines by estimate, with the renderer the largest part.
- A local editor that writes files can be reached from any web page unless it checks who calls.

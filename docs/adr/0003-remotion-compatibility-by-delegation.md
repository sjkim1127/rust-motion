# ADR 0003: Remotion compatibility delegates to the official Remotion renderer

- Status: Accepted
- Date: 2026-12-16

## Context

Rust Motion shipped a TypeScript package (`@rust-motion/remotion`, crate `rust-motion-ts`) that
reimplemented a subset of Remotion's hooks and a render bridge. The bridge only rendered
compositions in the native Rust registry; TypeScript component functions were never evaluated,
arbitrary React DOM and CSS could not run, and most Remotion APIs were missing. The package
created a second, incompatible Remotion-style API inside the native engine while providing
neither real Remotion compatibility nor Rust Motion's native developer experience.

Running existing Remotion projects almost unchanged requires the React DOM/CSS/canvas/WebGL stack
that Remotion already renders with Chromium. Reimplementing that stack in native Rust, together
with `react-dom` and the `@remotion/*` packages, would be a separate large project and would
conflict with the browser-free, deterministic core.

## Decision

Remove the half-compatible TypeScript SDK (`crates/ts`, crate `rust-motion-ts`, npm package
`@rust-motion/remotion`) and add an optional delegated compatibility path:

```text
rust-motion remotion compositions <entry.tsx> ...
rust-motion remotion render <entry.tsx> --composition <id> --output out.mp4 ...
rust-motion remotion still <entry.tsx> --composition <id> --output out.png --frame 30 ...
```

- The commands are implemented in the Rust CLI and delegate bundling and rendering to the user's
  installed official Remotion packages (`@remotion/bundler` and `@remotion/renderer`) through a
  Node.js bridge embedded in the binary. Existing Remotion projects keep Remotion's own React
  DOM, CSS, `staticFile`, `delayRender`, transitions and canvas/WebGL behaviour.
- Rust Motion owns argument validation, exit codes, structured `--json` output and progress lines.
  Remotion owns pixels, composition metadata and encoding in this path; Rust Motion's native
  rasterizer and encoder are not used.
- The native Rust/Rhai/Python renderer remains the default and never starts Node.js or Chromium.
- Node.js, Remotion packages and Remotion's browser/media prerequisites are user-installed
  optional dependencies. Remotion is not bundled or redistributed, and its licence is documented
  as belonging to the user's Remotion installation.
- The bridge protocol is tested in CI with fake `@remotion/*` packages; Remotion is not an oracle
  for Rust Motion and its comparison scripts stay outside CI.
- This record supersedes the sentence in ADR 0001 that describes a Remotion-style TypeScript API
  as a front end of Rust Motion.

## Consequences

- Existing Remotion projects can be rendered through `rust-motion remotion ...` without porting
  them to the Scene IR, at the cost of Node.js, Chromium, Remotion and its prerequisites, and
  without browser-free or native-speed guarantees for that mode.
- Removing `rust-motion-ts` and the `@rust-motion/remotion` npm package is a breaking change for
  users of that TypeScript SDK; release crate lists, CI jobs, documentation and the changelog are
  updated accordingly.
- The bridge supports the common Remotion workflow (list compositions, render video, render still)
  first. Project bundler overrides from `remotion.config.ts` and the wider Remotion API surface can
  be added to the bridge without touching the native engine.
- The `rust-motion migrate` scaffold remains an experimental helper for moving a component toward
  native Rust/Rhai/Python; it is independent of the compatibility bridge.

# AGENTS.md

## Project Overview

**Quicklime** is a Windows-first Rust image viewer with a portable core, targeting feature parity with FastStone MaxView
while adding modern format support (JXL, animated WebP, APNG, AVIF, HEIC, etc.) and a visible, non-occluding UI.

- **Stack:** Custom `winit` + `wgpu` image viewport with `egui` UI chrome.
- **Core pillars:** Instant startup/navigation with background prefetching, first-class archive browsing (ZIP/CBZ,
  7z/CB7, RAR/CBR), real-time GPU filters & quick editing (including lossless JPEG transforms), and Windows OS
  integrations (including undoable Recycle Bin delete).

## Repository Layout

- `src/` — Application and core engine source code.
- `README.md` — Human-facing overview, highlights, and build/run instructions.
- `AGENTS.md` — Project overview and general development guidelines (this file).
- `docs/` — Architecture, design, and implementation decisions.

## Development Guidelines

### Git & Commits

- Use Git cleanly from the start with focused, logical commits.
- Write descriptive commit messages that explain **why** a change was made.
- Keep rationale and change history in commit messages, never in code comments.

### Code Comments

- Write clear, descriptive comments that document the **current** code, non-obvious logic, and key invariants.
- Add doc comments to public or stable APIs.
- **Never** write comments about change history, past bugs, or why something was changed (that belongs in Git commits).
- **Never** reference external documents (e.g., files under `docs/`, specs, external tickets/URLs) from code comments —
  external docs change independently and create stale comments.

### UI Copy & Toasts

- Never obscure the image unnecessarily: avoid frequent toasts.
- Do **not** show success toasts for visually obvious actions (e.g., rotations, flips, crops, censor/color edits,
  resize, undo/redo, view/sort toggles, paste, rename, delete, restore).
- Always give clear feedback for failures, warnings, and blocked actions; reserve success toasts strictly for
  non-visible outcomes (clipboard copy, save, external file reload).
- **Avoid instructional ("how-to") text** in the UI — never explain how to operate a control or tool (e.g., no
  "Drag on image to…", "Click to…", "Hold to…", or "Double-click to…").

### Formatting, Linting & Verification

- Use `rustfmt` (`cargo fmt`) and `clippy` (`cargo clippy --all-targets`) consistently on every change.
- Always verify changes compile cleanly and pass existing tests (`cargo check` / `cargo test`) before committing.
- For UI, layout, or GPU rendering changes, verify runtime output with the headless offscreen `wgpu` tests and visually
  inspect rendered PNG frames (never rely on compilation alone).
- At reasonable milestone/phase boundaries, run an independent adversarial code review (when a second agent or review
  tool is available) and resolve findings before moving on.

### Testing Philosophy

- Do **not** write exhaustive or boilerplate tests for every feature or UI detail — over-testing slows refactoring and
  increases maintenance cost.
- Focus tests on high-value core invariants and tricky edge cases (e.g., natural sorting, virtual archive indexing, undo
  stack state transitions, lossless JPEG block transforms, decoder edge cases).

### Documentation Boundaries

- Keep `README.md` strictly human-facing.
- Keep `AGENTS.md` focused on the high-level project overview and general guidelines.
- Record design and implementation decisions in `docs/` rather than duplicating them in `README.md` or `AGENTS.md`.

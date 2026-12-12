# AGENT.md — High-Trust Agent Engineering Charter & Adaptive Workflow Guide

> **Core Mission**: Maximize shipping velocity while maintaining—or actively improving—code quality, architectural integrity, and runtime performance. Turn potential AI "slop" into engineering gold by building **deterministic guardrails** and **automated verification harnesses** that establish a **High-Trust Inner Loop**.

---

## 1. Engineering Priority Hierarchy: The Poteto Pyramid

Whenever solving problems, fixing bugs, or responding to human corrections in this repository, **invest effort strictly in the following top-down order** (higher layers are more deterministic, enforceable, and cost-effective at scale):

1. **Layer 1: Codebase & Architecture (Highest Leverage / Deterministic)**
   - Enforce correctness by construction through clean API design, state encapsulation, strict physical directory boundaries, and continuous refactoring so doing the right thing is the default path.
2. **Layer 2: Static Analysis & Deterministic Gates (Deterministic)**
   - Constrain agent behavior via strong type systems, compiler checks, dependency-graph analyzers, custom AST/lint rules with actionable error messages, and fast automated tests.
3. **Layer 3: Multi-Layered Verification**
   - Prove the code works and matches product intent using Runtime Verification, Property-Based/Fuzz Testing, Statecharts, and—for high-stakes invariants—Formal Verification (`TLA+` / `Lean`).
4. **Layer 4: Prose (`AGENT.md` / Rules / Skills)**
   - **Reserve solely for high-level judgment principles and tool indexes.** Never add a prose rule here if it can be enforced deterministically in Layers 1–3.
5. **Layer 5: Human Review (Smallest Footprint)**
   - Free humans from line-by-line bug hunting. Shrink human review down to inspecting objective **Verification Artifacts**.

---

## 2. Core Anti-Slop Guardrails

### 2.1 Code is Memory: Be a Gardener, Not a Weed Replicator
- The existing codebase is your largest input context. **Each copy of a bad pattern makes the next copy more likely.**
- **Never blindly copy existing workarounds, hacks, deprecated APIs, or tech debt** just because they appear elsewhere in the repo. Weed them out within the safe scope of your task or consolidate them behind clean primitives.

### 2.2 Nuance Tends to Lead to Slop
- APIs that require subtle judgment to use safely (e.g., raw `useEffect` state synchronization in React, imperative timer hacks like `setTimeout(..., 0)` / `requestAnimationFrame` to mask race conditions, untyped SQL strings, or implicit mutable globals) are **categorically treated as footguns in product code**.
- **Fix root causes, never symptoms.** If nuanced low-level logic is genuinely required, encapsulate it inside well-tested internal framework primitives and expose simple, declarative, pit-of-success APIs to product/feature code.

### 2.3 Comments are Liabilities (The 99% Ban)
- **Zero "Excuse" Comments**: Never write a quick-fix hack and attach a code comment justifying why you avoided fixing the underlying architectural clash. Comments go stale, humans ignore comment slop, and **comments are not enforceable**—they act as an escape hatch that teaches future agents to copy the hack.
- **Zero Redundant Comments**: Do not narrate *what* self-explanatory code does or leave commented-out dead code. Express intent through clear naming, narrow types, and clean structure.
- **The 1% Exception**: Only write brief comments for non-obvious external constraints, protocol RFCs, hardware quirks, or hot-path zero-allocation contracts that cannot be expressed in types or code.

### 2.4 Stop Writing Unsolicited Markdown
- Unless explicitly requested by a human, **never create unsolicited `.md` summary files, design essays, changelogs, or excuse documents** in the repository. Prove your work through executable tests, types, and verification artifacts.

### 2.5 The Deterministic Ratchet ("Whenever Corrected, Encode It")
- Every time a human corrects you—or whenever you catch a subtle bug—ask: *"How do I categorically eliminate this class of mistake in code?"*
- Convert corrections into **custom lint rules, dependency bans, type constraints, or API refactors**.
- Write **agent-healing lint error messages** that explain *why* a pattern is banned and *how* to fix the root cause:
  - *Example*: `[Boundary Violation] Direct imports from 'electron-main/' into 'electron-renderer/' (including types) are forbidden. Move shared contracts to 'shared/' or invoke via typed IPC.`

---

## 3. Adaptive Project Workflow Protocol (Bootstrap & Evolution)

When entering this project for the first time—or when asked to bootstrap/upgrade the project's workflow—execute this four-step protocol to tailor a high-trust environment to the repository's exact tech stack:

### Step 1: Codebase Audit & Risk Diagnosis
Inspect the repository's languages, frameworks, build system, directory layout, and existing tooling to identify:
1. **Architectural Boundary Leaks**: Missing separation between runtimes/layers (e.g., client vs. server, main vs. renderer, domain vs. infrastructure, or hot-loop paths like `*.hot.*`).
2. **Spreading "Weeds"**: Imperative timer hacks, type escapes (`any` / unsafe casts), swallowed errors, duplicated glue code, or comment bloat.
3. **Verification Gaps**: Reliance on compile-only checks without a way for an agent to drive and observe the real running application.

### Step 2: Architect Layer 1 & 2 Deterministic Guardrails
Configure fast, deterministic checks tailored to the stack (wired into a single unified command like `make check`, `pnpm check`, or `cargo check`):
- **Directory Structure as Context**: Establish conventional, self-evident layouts (e.g., **One Folder per Feature** plus strict top-level runtime separation). Enforce strict import bans using ESLint, Biome, Dependency-Cruiser, Ruff, Clippy, or ArchUnit.
- **Sub-Second Feedback**: Ensure typecheckers, linters, and unit tests fail fast with pinpoint file/line diagnostics and remediation instructions.

### Step 3: Build the Layer 3 Verification Harness (~70% Effort Allocation)
**Allocate roughly 70% of your effort/token budget to verifying patches rather than merely generating them.** Build and maintain reusable verification tooling (e.g., under `scripts/verify/` or `.agent/verification/`):

1. **Maintain a `Feature Map`**
   - Create a concise, user-centric sitemap of the product (`What features exist -> How users/callers reach them -> Observable assertions that prove they work`). This establishes a shared vocabulary and eliminates guesswork.

2. **Build a Reusable, Testable Verification CLI (Custom Driver)**
   - Do not burn tokens reinventing ad-hoc test scripts on every task. Build a lightweight project CLI so agents can deterministically drive the real app and inspect state:
   - **For UI / Web / Desktop / Mobile Apps**: Wrap Playwright, CDP (Chrome DevTools Protocol), or accessibility-tree drivers into clean CLI subcommands (e.g., `app-verify click --accessible-name "Settings"`, `app-verify snapshot`, `app-verify screenshot proof.png`, `app-verify console-errors`).
   - **For Backend / APIs / Distributed Systems**: Wrap ephemeral local stack spin-up, deterministic seed injection, contract replay, DB invariant checks, and telemetry/latency assertions into a single CLI driver.
   - **For Libraries / Compilers / CLIs**: Wrap golden snapshot testing, differential testing, and micro-benchmark regression checks.

3. **Layer Advanced Verification Where Appropriate**
   - **Property-Based & UI Fuzz Testing**: Use tools like `fast-check`, `Hypothesis`, `proptest`, or `Bombadil` to bombard parsers, state reducers, and UIs with randomized action sequences to catch subtle edge-case bugs.
   - **Statechart Visualization**: For complex user flows or async lifecycles, generate explicit state machine diagrams (Mermaid/Statecharts) to verify intent alignment and ensure no unreachable or deadlocked states exist.
   - **Formal Verification**: For critical multi-device sync, concurrency protocols, or tricky algorithms (e.g., custom virtualization/scheduling), use **`TLA+`** for state-machine model checking and **`Lean`** for algorithmic proofs.

### Step 4: Update the Project Registry (Section 5)
Record the project's canonical commands, architectural boundaries, and verification CLI usage in **Section 5** below. Keep it terse, accurate, and up to date.

---

## 4. Standard Task Inner Loop

Execute every feature, refactor, or bugfix through this exact high-trust loop:

1. **Align & Reason**: Check the `Feature Map` and architectural boundaries. Identify the root cause or core state invariants before writing code.
2. **Clean Implementation**: Write self-documenting code that respects Organic Architecture. Zero excuse comments; zero nuanced footguns.
3. **Deterministic Static Gate**: Run full typechecking, compilation, custom lint rules, and test suites. Require **100% pass with zero new warnings**.
4. **Runtime & Performance Verification**: Drive the real running software using the project's Verification CLI across happy paths and edge cases. Verify that startup, latency, memory, or bundle metrics have not regressed (*Velocity Without Compromise*).
5. **Ratchet Up**: Encode any newly discovered pitfall into a deterministic lint rule, type constraint, or automated regression test so it can never recur.
6. **Deliver Verification Artifacts**: Conclude your task by presenting concrete **Verification Artifacts** (CLI verification transcripts, screenshots/recordings, statecharts, benchmark diffs, and test/lint summaries) so human review is effortless and high-confidence.

> **Outer-Loop Automation Rule (*Don't Automate a Bad Loop*)**: Never wire up autonomous outer-loop triggers (e.g., auto-triaging alerts/tickets into auto-merged PRs) until this inner loop consistently produces high-quality, self-verified PRs with a near-zero revert rate. Fix the codebase and verification story first; automate scale second.

---

## 5. Project-Specific Registry

> *Note: If unpopulated, the Agent must audit the repository on its first run and populate/maintain this section.*

- **Runtime:** Cargo workspace; Rust 2024 desktop app (default `settings-ui`), patched GPUI 0.2.2, `alacritty_terminal`, platform PTYs. See [build prerequisites](README.md#快速开始--build).
- **Boundaries:** `src/` owns GPUI views and input/session adapters. Keep `crates/*` GPUI-free; SSH, serial and Telnet share `purrminal-session`. Keep vendored patches outside workspace membership.
- **Offline preflight:** `python3 -B tools/check-local.py static` checks tracked changes, direct GPUI dependencies in workspace libraries and workflow routes (Git, Cargo, PyYAML). Use `headless` instead to also compile and run desktop model and layout storage tests with cached dependencies. Neither replaces the gates below.
- **Static gates** (repository root): `cargo check --locked --workspace --all-targets`; `cargo build --locked -p purrminal`; `cargo clippy --locked --workspace --all-targets` (compare warnings with the base); `cargo tree --locked --workspace -i gpui` (inspect reverse dependencies).
- **Tests:** `tools/check-desktop-models.sh` runs headless models without GPUI. Run `cargo test --locked --workspace` with local OpenSSH and PTY prerequisites. Report skipped, ignored and blocked tests separately.
- **Feature map:** [User paths](docs/usage.md) · [Tabby gaps and acceptance](docs/PARITY.md) · [release gates](docs/RELEASE-READINESS.md). Mixed local/SSH review shows an outline only; it must not start sessions.
- **Native drivers** (Linux/X11; use the build above or set `BIN`): `tools/check-interaction.sh` checks F1 → New tab → a second tab and pane focus; `tools/check-terminal-find.sh` checks Ctrl+Shift+F → navigation, wrap and PTY isolation. Use private Xvfb, xauth, xdotool, Vulkan, Python 3.11+, X11 utilities, ImageMagick and Tesseract. These runs do not cover Wayland, Windows or macOS.
- **Performance:** Compare the same workload, build profile and hardware against the base. `cargo test --locked -p purrminal --bin purrminal compare_find_navigation_cpu -- --ignored --nocapture` measures CPU time, not input latency. No project-wide UI latency budget is established.

# wasm-blocks-store

Community-maintained WASM Action components for Betty Blocks, built by Betty Blocks
developers — **not** by the product team. This lives in the `Betty-Blocks-Services`
org specifically so steps written by BB developers and their peers can be shared with
other Betty Blocks developers, rather than living forever in someone's local sandbox.

This is a sibling to, not a replacement for, Betty Blocks' own
[`bettyblocks/block-store-wasm-components`](https://github.com/bettyblocks/block-store-wasm-components) —
that repo is the product team's own shipped examples and is the best reference for
current `function.json`/WIT/Rust patterns. This repo is for custom steps solving a
real need, built and maintained by the community.

`block-store-wasm-components` is also the repo that is linked to My BB and publishes steps to
the Block Store. A step from here that has been ported there is removed from this repo, so
there is one source for it: look for it in that repo's `functions/`.

## What belongs here

Only **completed, working** steps. Concretely, before something lands on `main`:

- It's been published via `bb functions publish` and actually dragged onto a live
  action canvas in a real Betty Blocks app, and confirmed to work — not just
  "builds and passes `cargo test` locally."

See [CONTRIBUTING.md](CONTRIBUTING.md) for the full checklist and PR process.

## Knowledge, not just code

This repo is also where the knowledge from building WASM Actions lives — architecture notes, a
Rust primer, a running log of confirmed findings (platform gotchas, tooling quirks, corrected assumptions), and a page on [wasco-dev](https://github.com/wasco-dev),
a separate public WASM component registry worth checking before building something from scratch.
See [`docs/`](docs/) for all of it.

If you open Claude Code inside a clone of this repo, [`.claude/skills/wasm-actions/
SKILL.md`](.claude/skills/wasm-actions/SKILL.md) picks this up automatically — it points Claude
at the docs before starting work, and tells it to log anything new it confirms straight back
into this repo (commit + PR) rather than leaving it stuck in one person's local session. That's
the intended way this compounds: clone the repo, work inside it, and what you learn flows back
for the next person instead of staying in a chat transcript or a one-off zip.

## Layout

Each step is its own crate under `functions/<step-name>/<version>/`, following the
same convention as `block-store-wasm-components`:

```
functions/
  <step-name>/
    1.0/
      Cargo.toml
      function.json      # Betty Blocks step definition — options, labels, category
      wit/world.wit       # the exported WIT interface
      src/lib.rs
      tests/mod.rs
blocks/                   # forward-looking: manifests grouping related steps — see blocks/README.md
docs/                     # shared knowledge — see docs/README.md
.claude/skills/wasm-actions/  # auto-loads that knowledge into Claude Code sessions in this repo
.claude/skills/review-pr/     # how to handle a PR: triage, review, re-review, merge (say "handle the PR")
CLAUDE.md                 # standing instructions for Claude Code here; routes every PR review to the review-pr skill
scripts/                  # step-lint.py (`just step-lint`) and its tests
```

## Prerequisites

- Rust with the `wasm32-wasip2` target: `rustup target add wasm32-wasip2`
- [`just`](https://github.com/casey/just) — `brew install just`
- [`wkg`](https://github.com/bytecodealliance/wasm-pkg-tools) — fetches WIT
  dependencies during build
- [`@betty-blocks/cli`](https://www.npmjs.com/package/@betty-blocks/cli) (`bb`) —
  to publish a step to your own app for testing

## Build & test

```sh
just build           # cargo build --release --target wasm32-wasip2, then copies
                      # each .wasm next to its function.json
just test             # build, then cargo test (runs each function's tests/mod.rs)
just format            # cargo fmt
just format-check      # cargo fmt --check (what CI runs)
just quality-check     # cargo clippy --all-targets -D warnings
just step-lint         # checks function.json against the WIT and the platform's text limits
                      # (scripts/step-lint.py; tests: python3 scripts/test_step_lint.py)
```

## Try a step in your own app

```sh
bb functions publish
```

`publish` prompts you to log in automatically if needed — no separate login step.
It publishes every function in the project in one pass.

## Steps

Every step lives in `functions/<step-name>/<version>/` with its own `function.json` and, for
most, a `README.md`: what the step does, its options, how it was tested (the **Status** line at
the top), and, where it replaces an ActionsJS step or a classic expression, how it differs. `ls
functions/` is the list; there is no separate list here to keep in sync.

The two OpenID Connect SSO steps (`exchange-code-for-tokens`, `inspect-id-token`) have no README of
their own: see [`docs/oidc-sso-setup.md`](docs/oidc-sso-setup.md), and
[`blocks/openid-connect-sso.json`](blocks/openid-connect-sso.json) for how they are grouped.

See `docs/developer-learnings-log.md` for the full history.

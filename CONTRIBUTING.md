# Contributing

This repo only accepts steps that are actually finished. It's tempting to merge
something the moment it compiles and passes local tests — resist that. A step that
only *looks* done (builds, unit-tests pass, `function.json` written) but was never
tried on a real canvas has burned people before: things that build clean locally
have failed silently or hung indefinitely once a real Model/Property value hit them
on an actual Betty Blocks app. Local tests don't catch that.

## Git workflow

This mirrors how Betty Blocks' own product team works in `block-store-wasm-components` and
`native-wasm-components` (checked directly against their real commit history, not guessed) —
same conventions, minus the internal Jira ticket references those repos have and this one
doesn't.

- **Branch naming**: `<type>/<short-kebab-description>`, e.g. `feat/add-dissect-params`,
  `fix/get-fields-empty-list-panic`, `docs/update-crash-course-uuid-resolution`. If there's a
  GitHub issue, referencing its number in the PR is enough — no ticket suffix required.
- **Commit messages**: [Conventional Commits](https://www.conventionalcommits.org/) — `type:
  short summary` in the imperative mood (`fix: handle empty options list`, not `fixed` or
  `fixes`). Common types here: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`. Add a
  body when the *why* isn't obvious from the summary alone — see the existing commit history in
  this repo for the level of detail worth including.
- **No direct pushes to `main`** once more than one person is actively working here — open a PR
  from a branch, even for a small change, so the review step below actually happens. (The very
  first few commits that scaffolded this repo were pushed straight to `main` before there was
  anyone to review against — that was a one-time bootstrapping exception, not the ongoing norm.)
- **CI must pass** (`ci.yml` — format, build, lint, test) before a PR is merged.
- Merge via the PR (GitHub's default merge commit is fine — that's what both product repos do;
  no need to squash or rebase unless you personally prefer a cleaner history on your own branch).
- **Branches delete themselves on merge** — this repo has GitHub's "Automatically delete head
  branches" turned on, so there's no manual cleanup step after merging. (Neither product repo
  nor wasco-dev has this on, and there's no cleanup workflow anywhere to copy — this is just the
  plain repo setting, turned on here because remembering to delete a branch by hand every merge
  is exactly the kind of thing that stops happening once more than one person is doing it.)

## Designing for the people who'll actually use this

The person configuring a step on canvas is almost always a business analyst or Betty
Blocks power user — not a developer, and not the person who wrote the step's code.
They can't read the Rust, don't have a stack trace to go on, and are debugging
entirely through labels, info text, and error messages. Design for that:

- **Plain English, but don't overcorrect.** Prefer everyday words over spec/protocol
  jargon in labels (`Expected Client ID` over `aud`). Don't go so far the other way
  that someone who *does* know the domain gets confused by an oversimplified label —
  the goal is clarity, not dumbing down.
- **Every option gets a real `info` string, always — no exceptions for "the label is
  self-explanatory."** Whether a label needs explaining isn't our call to make on
  behalf of whoever's actually configuring the step — if they already understand it,
  they just won't read the info text; but deciding for them that they don't need it
  is exactly the kind of judgment we're not in a position to make.
- **A step should basically only error on misconfiguration.** The person hitting an
  error is rarely the person who wrote the code and usually can't read it. So:
  validate every input against what's expected as early in the step as possible
  (fail fast, not three computations deep), and every error message should name what
  was expected, what was actually found, and — wherever there's a sensible fix — say
  what to check or change (e.g. `"...found \"Y\" — check that \"Expected Issuer\"
  matches the value your identity provider actually issues"`, not just `"...found
  \"Y\""`). **Only give a specific hint when it is right for every input that can reach it.**
  A hint that guesses (which alphabet, what kind of file, "this looks like a JWT") sends the
  builder to change a correct setting when the guess is wrong, and every guess is more code to
  get right. When you cannot be sure, fall back to the generic "check X and Y". A hint or
  heuristic added after the canvas run needs another canvas run, or is listed as untested.
- **Flat output shapes over nested ones.** A canvas builder binds `step.output` by
  clicking through a picker, not by reading a schema — every extra layer of nested
  structure is one more thing to understand. Prefer several flat outputs, or one
  `SchemaModel`-typed `Object` output the builder can define fields on directly, over
  a nested record.
- **`required: true` on an output means "this is the reason the step exists," not
  "this happens to always be non-empty."** A step usually has one or two outputs that
  are the actual point of using it — those should be required. An output that's a
  genuinely optional extra (useful for some flows, irrelevant to most) should stay
  unmarked, even if it's always technically populated on success — marking it
  required forces the platform to materialize it as an available variable whether or
  not the builder needs it, which is pure clutter for the common case that doesn't
  use it.
- **Use `category` *and* icon `color` together** for discoverability — a step is
  found by scanning a palette, not by reading documentation first. Match sibling
  steps' conventions rather than inventing new ones per step.
- **Every `function.json` text field stays under 255 characters** (`description`,
  `label`, option `info`) — see the checklist item below; this is a hard platform
  constraint, not a style preference.

## Checklist before opening a PR

- [ ] **`function.json` is complete**: accurate `description`, `label`, `category`,
      `icon`, and every option documented with a real `info` string. Keep every text
      field — `description` (confirmed), and `label`/option `info` text (not yet
      individually confirmed, treat as the same limit until checked) — under 255
      characters. Past that, the value is **rejected outright** as a database write
      the moment the step is dragged onto a canvas (`CreateActionStep` fails with a
      generic "Something went wrong", not a length-specific error), not silently
      truncated — and front-end validation does not reliably catch it before publish.
      It cost a multi-day investigation the first time.
- [ ] **Designed for a non-developer user**: labels/info text/errors follow
      ["Designing for the people who'll actually use this"](#designing-for-the-people-wholl-actually-use-this)
      above — plain English where it helps, a real `info` string on *every* option,
      error messages that say what to check, flat output shapes, and `required` used
      to mean "the point of the step," not "always non-empty."
- [ ] **Unit tests exist and pass** (`just test`).
- [ ] **Actually published and tested live**: run `bb functions publish` against
      a real Betty Blocks app, drag the step onto an actual action canvas, and
      confirm it works with real input values — not just default/empty ones.
      Say what kind of app you tested against in the PR description (for example "a
      production-zone app" or "a demo app"), but never name a customer or their app: this repo
      is public. See
      [`docs/testing-a-step-in-a-real-app.md`](docs/testing-a-step-in-a-real-app.md)
      for how to do this from a clone of this repo — `bb functions publish` can't
      run directly against `wasm-blocks-store` itself.
- [ ] **Formatted and lint-clean**: `just format-check` and `just quality-check`
      both pass (CI enforces this, but check locally first).
- [ ] **Manifest matches the component**: `just step-lint` passes. It checks what
      `bb functions validate` does not: that `function.json` matches the WIT (option and
      parameter names, outputs), that text fields stay under the 255-character limit, that
      nothing returns an `option<...>`, and that `function.json` isn't a symlink. CI runs it too.
- [ ] **Versioned correctly**: new step starts at `1.0/`. A breaking change to an
      existing step's interface gets a new version directory (e.g. `2.0/`) rather
      than mutating `1.0/` in place, so apps already using it aren't broken under
      them.
- [ ] **Up to date with `main`**: merge `main` into your branch so the PR merges cleanly, before
      you ask for review and again whenever `main` moves before it is merged. You resolve the
      conflicts, not the reviewer. The top of `docs/developer-learnings-log.md` and the root
      `Cargo.toml` conflict whenever two step PRs are open together: keep both sides, and let a
      build regenerate `Cargo.lock`.

## PR description

Include, at minimum:

- What the step does and why it's useful (the problem it solves).
- What kind of Betty Blocks app / canvas you tested it on (never a customer or app name:
  this repo is public), and what you tried (edge cases, not just the happy path).
- Anything you found non-obvious while building it — if it's a platform quirk worth
  other developers knowing, consider it belongs in the PR description even if it's
  not strictly about this step.
- If building it taught you anything worth logging, add it to `docs/developer-learnings-log.md` (see [`docs/README.md`](docs/README.md)) as part of the
  same PR rather than as a separate follow-up.
- Keep a PR to about 1,500 changed lines (not counting lockfiles). Past that, split it (for
  example one step per PR): a big PR takes more review rounds, and its own fixes add more to
  review.

## When a step is ported to block-store-wasm-components

[`bettyblocks/block-store-wasm-components`](https://github.com/bettyblocks/block-store-wasm-components)
is the repo that is linked to My BB and publishes steps to the Block Store. Once a step from here
has been merged there, remove it from `functions/` here in a PR of its own (with any workspace
dependency in the root `Cargo.toml` that no other step uses), so there is one source for it.
Further fixes to that step go to `block-store-wasm-components`. What was learned building it
stays in `docs/developer-learnings-log.md`.

## Grouping related steps into a block

If several steps are meant to be used together (not standalone, like `slugify-text`, but a set
that forms one logical capability), you can group them with a manifest in `blocks/` once **every
one of them already exists individually in `functions/` and has cleared the checklist above on
its own**. See [`blocks/README.md`](blocks/README.md) for the manifest shape and why it's framed
as a forward-looking convention rather than a real, CLI-consumed feature today.

## Is this actually a wasco-dev contribution?

[wasco-dev](https://github.com/wasco-dev) is a separate, public org (started by Chris Obdam,
not this team) building generic WebAssembly components meant to be usable by any service that
runs WASM, not just Betty Blocks — see [`docs/wasco-dev.md`](docs/wasco-dev.md) for the full
picture. If a generic component already exists there, see [`docs/wasco-dev.md`](docs/wasco-dev.md)
for how to reuse it directly. Before building something new here, ask whether it actually belongs
there instead:

- If it has **nothing Betty-Blocks-specific about it** — no `betty-blocks-types:*` host
  imports, no dependency on `function.json`-only option types (Model, Property, Map,
  MultilineText) — it's a candidate for wasco-dev rather than (or in addition to) this repo. A
  generic string/date utility or a plain third-party-API wrapper is exactly this shape.
- If it genuinely needs a Betty Blocks host capability (real Model/Property selectors, the
  platform's own data API, anything only `bb functions publish` exposes), it belongs here, not
  there.

If you decide something belongs on wasco-dev: **there's no `CONTRIBUTING.md` or documented PR
process there** (checked directly — it doesn't exist). That means proposing it to Chris Obdam
directly, not opening a PR against an established process. This isn't a reason to avoid it, just
a reason not to assume the same PR-and-review flow this repo uses applies over there.

## Contributing knowledge without a step

Not every PR needs a new component. If you confirmed something new and non-obvious while
debugging, testing, or just reading platform source — a bug, a gotcha, a corrected assumption —
that's a valid PR on its own: an update to `docs/developer-learnings-log.md`, following the existing entry format (what was found, how,
why it matters, status). Verify it yourself before writing it as fact; if you're relaying
something secondhand (a teammate's claim, a meeting note) rather than something you tested
directly, say so explicitly in the entry rather than stating it as confirmed — see the
retracted/corrected entries already in those logs for why that distinction matters.

If you think an official example in
[`bettyblocks/block-store-wasm-components`](https://github.com/bettyblocks/block-store-wasm-components)
needs a fix (for example a stale host-interface import), open an issue there, not here.

## Review

A review means actually pulling the branch and running it before approving — not just reading
the diff. This is a small, early repo; a few minutes of real testing per PR is cheap now and
expensive to skip once there are dozens of steps depending on each other's conventions being
right.

The `review-pr` skill does that review, and it is the only way PRs are reviewed here. In a Claude
Code session **opened on this repo** (a local clone, or a cloud session on the repo), say
"handle the PR" (or "review PR 12", or "review the open PRs"): the repo's `CLAUDE.md` sends any such request to the skill. It reads this file and the PR
template in full, checks out the branch, relies on CI for the standard checks when it is green,
runs the `code-review` skill for correctness bugs when the PR changes code, probes the step's own
logic once, reviews the change against the checklists above (scoped reviewers only when asked, or
for a risky step), and posts its findings as a GitHub review that another agent can act on. See
[`.claude/skills/review-pr/SKILL.md`](.claude/skills/review-pr/SKILL.md). It never posts, pushes or
merges without being told to. How a step behaves on a real canvas is the author's evidence (the
live-test item above): the review checks that the PR says what kind of app it was tested on (and
names no customer or app) and the paths that were tested, and lists the ones that were not.

What a review means for you as the author:

- **Only blocking tasks (`T1`, `T2`, ...) hold up the merge.** A task is blocking when it is
  confirmed and is a wrong result (or silently skipped data) for realistic input, a security hole
  such as data mixing between files or records, a README or PR statement that would make a builder
  configure the step wrongly, or an error hint that names a setting that cannot be the cause. A
  crash or slow path that only a deliberately crafted file triggers, and a guessing hint that
  points at a plausible cause, are suggestions. Reply `T1: done (<sha>)` for blocking tasks.
- **Suggestions (`S1`, ...) are optional.** No reply needed, and they are not checked again. Do
  the ones you agree with in the same PR if they are cheap.
- A merge conflict with `main` is yours to resolve, not a review task. If your head differs from
  the reviewed one only by a merge of `main`, no new review round is needed.
- A re-review looks only at the blocking tasks and at what your fix itself changed. It does not
  go looking for new suggestions in code it already reviewed.

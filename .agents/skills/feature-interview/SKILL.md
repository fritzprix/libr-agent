---
name: feature-interview
description: >-
  Turn a simple feature request into a confirmed specification and an
  implementation-ready work plan through a structured interview. When visual
  or UI decisions need confirmation, render 2-3 self-contained HTML mockup
  options as screenshots and let the user choose visually. Use when the user
  says 'feature interview', '피처 인터뷰', '스펙 인터뷰', '요구사항 인터뷰',
  '작업 계획 짜줘', '피처 계획 세우자', '요구사항 정리해서 계획줘', 'feature
  interview', 'spec interview', or brings a vague feature idea that needs
  scope, spec, and task breakdown before implementation. Not for writing
  implementation code, document conversion, or UI-design-only workflows that
  end in per-screen GitHub issue registration.
---

# Feature Interview

Turn a simple feature request into a confirmed spec + work plan through
interview rounds, with visual HTML options whenever a decision is about how
something looks or is arranged.

Overview of the 4 phases:

1. **Intake** — capture the request, survey context, seed the spec skeleton
2. **Interview** — decision rounds; visual decisions get rendered mockup options
3. **Spec + Plan** — finalize spec and break it into implementable tasks
4. **Confirm** — user approval, handoff

The skill is self-contained: it uses only LibrAgent builtin tools (workspace
files, background process, sidecar browser, `ui__askUser`, `ui__reportResult`)
and its own bundled assets. It requires no other skill, no external service,
and no repo-specific structure.

## Working Layout

- `.libragent/specs/<feature-slug>/spec.md` — single source of truth: spec,
  work plan, decision log. Create from `references/spec-template.md`.
- `.libragent/specs/<feature-slug>/mockups/` — HTML option files (deliverables,
  keep them; reference by path).
- `.libragent/` is workspace-local and git-ignored by default in LibrAgent
  workspaces: internal plans must not leak into the repo. If the current
  workspace does not ignore `.libragent/`, add an ignore rule or ask the user
  where to put the spec before writing. Promote a copy to `docs/` only when
  the user explicitly asks for a committed spec.

## Phase 1: Intake

1. Capture the request verbatim. If it is one vague sentence, ask 1–2 grounding
   questions first (who is it for, what does success look like, hard
   constraints). Do not proceed on guesses.
2. Survey the relevant codebase/product context — existing files, current
   screens or flows, naming conventions — so questions and mockups reflect the
   real product, not a blank page.
3. Create `spec.md` from `references/spec-template.md`; fill section 1 (request
   summary) and seed **Open Questions** with every ambiguity found.

## Phase 2: Interview Rounds

Run rounds until the completion checklist is green or the user says enough.

1. Order open decisions critical → cosmetic: scope/goals → core behavior and
   flows → data and edge states → UX/visual → compatibility/rollout.
2. Never re-ask a decision already recorded in `spec.md`.
3. **Text decisions**: one `ui__askUser` batch per turn, at most 4 questions,
   each with enumerable options and custom answer allowed.
4. **Visual decisions** (layout, screen/component structure, information
   hierarchy, visual style): create 2–3 HTML options and present them as
   rendered screenshots. Full procedure — authoring rules, local HTTP serving,
   screenshot flow, fallback chain — in `references/interview-protocol.md`.
5. Record every confirmed decision in the Decision Log immediately; bump the
   spec version.
6. Summarize newly confirmed decisions in 2–4 bullets before asking the next
   batch.

## Phase 3: Spec + Work Plan

1. Complete `spec.md`: goals/non-goals, functional and non-functional
   requirements, user flows, edge/empty/error states, visual notes with
   mockup references, decision log, open questions.
2. Build the **Work Plan**: ordered tasks, each with scope, acceptance
   criteria, dependencies, and affected files/areas. Every task must be
   independently implementable and verifiable.
3. Self-containment test: a stranger must be able to implement each task from
   `spec.md` + mockup files alone.
4. Mark the spec `status: confirmed` only after explicit user approval.

## Phase 4: Confirm & Handoff

1. Present the finalized spec summary and work plan; ask for explicit
   approval. Change requests loop back to Phase 2.
2. Finish via `ui__reportResult` with the `spec.md` path in `export_paths`.
3. Out of scope unless explicitly asked: GitHub issue registration, writing
   implementation code, document conversion.

## Completion Checklist (all must hold)

- [ ] Request source captured; goals/non-goals confirmed by the user
- [ ] Every open question resolved or explicitly accepted by the user
- [ ] Every visual decision confirmed via rendered options (or visuals waived)
- [ ] Decision Log records every choice with rationale and mockup references
- [ ] Work Plan tasks each have acceptance criteria and dependencies
- [ ] Spec marked `confirmed` by the user

## Interaction Constraints

- All user-facing content in the conversation language (default: Korean if the
  user writes Korean).
- At most one `ui__askUser` batch per turn; at most 4 questions in it.
- Never delete decisions silently — superseded entries move to the Change Log
  with a pointer to the replacing entry.
- Mockups and the spec are deliverables — keep them under the specs directory
  and reference them by path.
- If the browser cannot render mockups, hand over the absolute HTML file paths
  and continue with structured text descriptions; state which mode is active.

# Interview Protocol — Visual Options

Detail for Phase 2 visual rounds of SKILL.md. Follow together with that
section. Self-contained: builtin tools only (`workspace__spawnProcess`,
`browser__*`, `ui__askUser`), no external services or skills.

## When to Go Visual

Render options when the decision is about how something looks or is arranged:
layout, screen/component structure, information hierarchy, visual style,
presentation of results. Skip visuals for pure logic or policy questions —
plain text options are enough and faster.

## Mockup Authoring

- Start from `assets/mockup-option-template.html`; one self-contained file per
  option: inline CSS, system font stack, no external assets or CDN — it must
  render offline.
- Fixed frame ~1280×800 for desktop targets, ~390×844 for mobile; state the
  target at the top of the file.
- Use realistic product copy and real data gathered during intake — no lorem
  ipsum.
- Annotate every mockup:
  - Banner: `Option A — <approach name>` plus a one-line tradeoff.
  - Notes block: 2–3 bullets on what the option emphasizes.
- Make options differ meaningfully (different layout or information
  architecture), not just colors. Maximum 3 options per decision.
- Naming: `<decision-slug>-option-a.html`, `-option-b.html`, `-option-c.html`
  under `.libragent/specs/<feature-slug>/mockups/`.

## Rendering and Presenting Screenshots

The sidecar browser accepts only `http://`, `https://`, and `about:` URLs —
`file://` paths fail with "Unsupported URL scheme". Serve the mockups folder
over local HTTP first.

1. Start a static server for the mockups folder once per interview and reuse
   it across rounds:
   - `workspace__spawnProcess`:
     `python3 -m http.server 8765 --directory .libragent/specs/<feature-slug>/mockups`
   - Windows/PowerShell equivalent:
     `python -m http.server 8765 --directory .libragent\specs\<feature-slug>\mockups`
   - If port 8765 is busy, pick another free port (8766, 8770, ...) and keep
     using it consistently.
2. `browser__createSession(browser="sidecar", url="http://127.0.0.1:8765/<mockup-file>.html")`
3. `browser__takeScreenshot()` — the image enters the conversation. Pair every
   screenshot with one line: option name + key tradeoff, so the user can
   compare without scrolling back.
4. Switch options with `browser__navigateToUrl` on the same server session.
5. When the interview ends: `browser__closeSession`, then stop the server
   (`workspace__stopProcess`).
6. Fallback when the server or browser fails: give the user the absolute HTML
   file paths to open in their own browser and present the options as
   structured text descriptions instead. State clearly which mode is active.

## Question Discipline

- At most one `ui__askUser` batch per turn; at most 4 questions in it.
- Each question: `id` = decision slug, `question` = the decision in one
  sentence, `options` = mockup labels (e.g. `Option A — sidebar layout`),
  `allowCustom` true.
- Skip any question whose answer is already in `spec.md`.
- After each round, summarize newly confirmed decisions in 2–4 bullets before
  asking the next batch.
- Prefer enumerable choices; reserve free text for genuinely open decisions.

## Decision Log Entry Format

Append one row to the spec Decision Log table:

```
| <n> | <decision> | <options considered> | <choice> | <rationale from user> | <mockup file names> | <YYYY-MM-DD> |
```

Never delete or rewrite rows; supersede with a new row referencing the old
number.

## Example Round (condensed)

Decision: main screen layout.

1. Author `mockups/main-layout-option-a.html` (single-column list) and
   `main-layout-option-b.html` (sidebar + dense list).
2. Serve the mockups folder, screenshot both options; present tradeoffs:
   A = simple, weak for power users; B = dense, higher learning cost.
3. `ui__askUser`: "메인 화면 레이아웃은 어느 쪽으로 할까요?" — options
   `Option A — 단일 컬럼`, `Option B — 사이드바 + 고밀도 목록`, custom allowed.
4. Record the choice and rationale in the Decision Log; update the spec's
   visual notes section; move to the next decision.

## End Condition

The interview phase ends when every completion-checklist item concerning
behavior, visuals, and states is answerable from `spec.md`, or the user says
enough / 완료 / done.

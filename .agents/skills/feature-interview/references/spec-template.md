# Spec Template

Copy to `.libragent/specs/<feature-slug>/spec.md` and fill every section.
Delete the `<!-- -->` guidance comments in the final document.

```markdown
# <Feature Title>

- **Slug**: <feature-slug>
- **Status**: draft | confirmed
- **Version**: v1
- **Updated**: <YYYY-MM-DD>
- **Source**: <user request verbatim or issue/task reference>

## 1. Request Summary

<!-- The request as given, plus the grounding answers from intake. -->

## 2. Context

<!-- Codebase/product survey: relevant files, current screens or flows,
     naming conventions, constraints discovered. -->

## 3. Goals / Non-Goals

**Goals**

- <outcome-level goal>

**Non-Goals**

- <explicitly excluded scope>

## 4. Requirements

### Functional

- **FR-1**: <requirement> — <acceptance hint>

### Non-Functional

- **NFR-1**: <performance / compatibility / security / i18n requirement>

## 5. User Flows / Behavior

<!-- Step-by-step behavior of the feature, including the happy path and the
     main alternates. Reference mockups by path where a flow is visual. -->

## 6. Edge, Empty, and Error States

- **Edge**: <case> → <expected behavior>
- **Empty**: <case> → <expected behavior>
- **Error**: <case> → <expected behavior>

## 7. UX / Visual Notes

<!-- Confirmed visual decisions with mockup references:
     mockups/<decision-slug>-option-a.html etc. Link to the Decision Log
     rows that produced them. -->

## 8. Work Plan

<!-- Ordered, independently implementable tasks. -->

| #   | Task   | Scope          | Acceptance Criteria    | Depends On | Area / Files |
| --- | ------ | -------------- | ---------------------- | ---------- | ------------ |
| 1   | <task> | <what changes> | <verifiable criterion> | —          | <paths>      |

## 9. Decision Log

| #   | Decision   | Options Considered | Choice   | Rationale | Mockups        | Date   |
| --- | ---------- | ------------------ | -------- | --------- | -------------- | ------ |
| 1   | <decision> | <a / b / c>        | <choice> | <why>     | <files or "—"> | <date> |

## 10. Change Log

<!-- Superseded decisions move here with a pointer to the replacing entry.
     Never delete rows silently. -->

## 11. Open Questions

<!-- Empty, or each item explicitly accepted by the user as out of scope. -->

- [ ] <question>
```

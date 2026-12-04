# Review rubric

| Category | Points | What to judge |
| -------- | -----: | ------------- |
| Correctness incl. boundary conditions | 30 | Behavior matches intent; null/empty/error/edge paths; no logic bugs in changed code. When the diff deletes or changes a guard, wait, or check: score above 15 only if the review cites, for each one, the commit that added it, the code path it protected (file:line), and why that path is now safe. Without that evidence, score this category at most 15. If any requirement row is `not met`, score Correctness at most 15. |
| Tests exercise the real production code path | 20 | Tests hit the same modules/APIs users get—not only hand-built fixtures, stubs, or duplicated logic in the test file |
| Simplicity (KISS/YAGNI) | 15 | No needless layers, abstractions, or heuristics beyond what the issue needs |
| Readability and naming | 15 | Names and structure make the diff easy to follow |
| Error handling and robustness | 10 | Failures are visible or handled; no silent fallbacks that hide errors |
| Scope discipline | 10 | Diff stays on-issue; no drive-by refactors, formatter-only churn, or unrelated files |

For each row, give a partial score (0–max) and one bullet with a one-line rationale that cites at least one `file:line` from the reviewed diff. If the category is fully satisfied and no changed line applies, say so. Sum the six scores for **Total X/100**. Do not score CI results or PR description quality.

Score honestly and use the full scale. Give 50s–60s when several major gaps remain; 70s–low 80s when the change can merge but test or robustness gaps are real; high 80s–low 90s for a typical review with only minor suggestions; 93+ only when production-path tests and error handling are unusually strong.

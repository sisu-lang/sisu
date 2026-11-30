# Issue comprehension guide

Before Stop 2 on a Sisu issue (and before any executor brief), write a plain-English comprehension guide. Present it as a Markdown artifact in `agy`, or save it in the batch scratch folder and link it in Claude Code. Then pause and discuss with the user.

## Rules

1. **Start with Sisu code, not internals.** Show the program a user writes, the wanted output, and today's output. Map to internal functions and clickable `file://` links only after the mental model is clear.
2. **Use whole examples with real output.** Fence Sisu code as `rust` and compiler output in a plain fence. Include the issue repro and the key neighbouring shapes. State in one line what each error code and ADR rule means.
3. **Add a small diagram for control or data flow.** Use a Mermaid `flowchart LR` or `sequenceDiagram` to contrast the failing path and the working path.
4. **Compare proposals side by side.** Give plain steps for each option, counterexamples where weaker options fail, a walkthrough table on tricky cases, and a comparison matrix.
5. **List subtle edge cases simply.** Write each case as a short numbered item: small trigger, why it breaks, and one-line fix.
6. **Separate out-of-scope bugs.** Put unrelated bugs found while probing in their own short section with minimal repros.
7. **End with concrete questions.** Ask 2 to 3 specific questions and wait for the user's choice.

## Template

```markdown
# Understanding Issue #<N>

One-paragraph plain-English overview of what the issue reports.

> [!NOTE]
> **Relevant rule / ADR:** Short reminder of the rule and each error code named.

| Part | User symptom | Root cause in one sentence |
| --- | --- | --- |
| **Part 1** | ... | ... |

## Part 1: <Plain-English Title>

### How a user hits it

#### Example 1: The issue repro
<Whole Sisu program in a rust fence>
- **Wanted output:** ...
- **Today's output:** <real `sisu check` output in a plain fence>

#### Example 2: Key neighbouring shapes
<Whole Sisu programs showing sibling forms that pass and fail today>

### Why it happens
<Plain-English trace, a small Mermaid diagram, then clickable file:// links to the code>

### Comparing the proposals

#### Option A: <Short label>
<Plain steps, what it fixes, and concrete counterexamples where it fails>

#### Option B: <Short label> (Recommended)
<Plain steps and why it fixes every case>

| Criterion | Option A | Option B |
| --- | --- | --- |

#### Subtle edge cases
1. **<Edge case>:** <small trigger> -> <why it breaks> -> <one-line fix>

## Out-of-scope bugs found while probing
1. **<Title>:** <minimal repro and actual output>

## Ready to discuss
1. Which parts need another example or more detail?
2. Which option do you want to adopt?
3. Should we file separate GitHub issues for the out-of-scope bugs?
```

# Run header + waiting question card — prototype A

Selected direction: **A**, with the two-row header, swapped choice order and
plain-text meta strips requested after review.

- `prototype-a.html` — the editable mockup, 1048×684.
- `prototype-a.png` — the rendered mockup.

## Header (two rows)

Row 1:

```
warp-notes   [ ⑂ agent/01-fill-… ]   [ ▭ agent-01-fill-… ]        Updated 2d ago
```

Row 2:

```
# bu-yanlardaki-…-da-ya-2  ⧉      ⧉ implement@1
```

- No static labels (Repository, Branch, Worktree, Updated, Run ID, Flow) and
  no repository icon.
- **Branch and Worktree** are dark rounded pills like the reference branch
  chip: teal icon, white mono text, 1 px hairline border, well background.
- **Updated** is plain text `Updated 2d ago` at the far right of row 1, no
  clock icon.
- **Run ID** is plain text with its hash icon and copy button; **Flow** is
  plain text with its flow icon. Both `implement@1` and its icon use the same
  muted colour as the run ID (no teal, no white).
- The worktree shows the checkout's folder name; the full `.worktrees/…` path
  is the tooltip.

### Where Branch and Worktree come from

The run record has no single branch: branches (`agent/NN-<slug>`) and worktrees
(`.worktrees/agent-NN-<slug>`) belong to each task. The prototype uses task 01
of the screenshot (`agent/01-fill-the-detail-pane-with-the-note-body-and-t`,
worktree `agent-01-fill-the-detail-pane-with-the-note-body`). For a multi-task
run the implementation needs a rule (for example, the first task's branch plus
`+N`, or the selected task's branch); the `**Branch:**` line already exists in
each task file, and the worktree folder is derived from that branch.

## Question card

- `Hold the result` is the left radio card; **`Approve the result` is the
  right** one and is the selected state shown.
- The CTA on the right of the note field reads `Approve result` (or `Hold run`
  when the hold side is picked) instead of `Answer`.
- `Abandon run` is a quiet link at the card's top-right, not stacked under the
  CTA.
- One short explanation replaces the long technical paragraph; the duplicate
  helper line is folded into the two choice descriptions.
- `Open brief` and `RESULT · 1 task · revision 1` stay.

# Needs triage — three prototypes

Three directions for the run detail while it is in **Needs triage**, drawn in
the same visual language as the selected **Waiting on you** card in
[`../run-header/prototype-a.html`](../run-header/prototype-a.html): two-row run
head, mono kicker, one amber primary, hairline-separated bands and a quiet
Steps rail.

All three are 1048×684 full-window mockups. The run shell is `warp-notes`,
`implement@2`, `warp-notes` updated 3h ago; the run title, id and age are
placeholder values, and the request paragraph is the one from the triage
screenshot, unchanged. In all three, **branch and worktree slots are dashed
"… on start" chips**: the engine creates neither before the run starts, so the
head keeps its shape without pretending they exist. **Start run** is the one
filled action; **Open spec** is the quiet secondary.

The Steps rail is the same in all three: `0 / 15 done`, every step pending,
grouped PLAN 2 · BUILD 1 · VERIFY 6 · MERGE 3 · SHIP 3, using the example
flow's step ids and real sub-copy.

## A — Triage card

![Prototype A](prototype-a.png)

The Waiting on you card's grammar applied to triage: amber kicker, a short
title that names the decision ("Review the brief, then start"), the request
paragraph as the body, a SPEC · spec.md evidence strip with **Open spec**, the
Start action row, and a one-line fineprint. The lower column is a dashed "No
run record yet" placeholder that says what Start writes (run.md, first task's
branch and worktree, dispatches analyze).

- Best when the run screen should stay a stack of state cards: waiting card,
  triage card, blocked card all share one shape.
- Smallest change from the current band and the most consistent with the
  Waiting on you design.

## B — Brief first

![Prototype B](prototype-b.png)

The main column becomes the brief itself: kicker strip with the state and the
file, the run title as the document heading, a quiet byline (`The brief ·
warp-notes · spec.md`), the request as prose, and a note that analyze starts
from it. The decision sits in a pinned footer bar: what Start runs first on the
left, **Open spec** and **Start run** on the right.

- Best when the person's triage job is reading and narrowing the brief before
  launching (the note points at Documents for editing spec.md).
- Makes triage feel like a document review; costs the shared card shape with
  Waiting on you, and overlaps the Documents tab.

## C — Launch plan

![Prototype C](prototype-c.png)

Triage as a pre-flight: title "What happens when you start", then two panels —
**The request** (the spec paragraph, with Open spec) beside **When you start**
(workflow, first step, the two gates that wait for you, what is created, what
cleanup removes) — followed by a 15-segment planned step bar with the five
group counts, then the Start row with a helper sentence.

- Best when "what will this do if I press Start?" is the real triage question:
  the gates, the first step and the cleanup are all stated before committing.
- The richest screen; the same facts need to hold for every workflow, not just
  the example flow.

## Files

- `prototype-a.html` / `prototype-a.png` — Triage card
- `prototype-b.html` / `prototype-b.png` — Brief first
- `prototype-c.html` / `prototype-c.png` — Launch plan
- `base.css` — the run-header prototype's `base.css` plus the meta-row rules
  that lived inline there, the triage state chips and a few shared pieces

Re-render from this folder:

```sh
chromium --headless=new --no-sandbox --disable-gpu --hide-scrollbars \
  --force-device-scale-factor=1 --window-size=1048,684 \
  --screenshot=prototype-a.png "file://$PWD/prototype-a.html"
```

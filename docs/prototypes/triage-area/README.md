# Triage area — three prototypes (Needs triage, editable analyze spec)

Second round, from the new triage screenshot: **only the run's triage area**
(the band above the fold, the analyze record it shows, and the specification
document inside it — no window head, tabs or Steps rail), 990 px wide, height
to content.

The triage band keeps option A's grammar (kicker, short title, request,
evidence strip, Start row). Two changes from the first round:

- **No yellow accent.** Needs triage is not "needs attention": the state is
  quiet in mono grey, the kicker's state word is `text`, and nothing is amber.
  The palette is the app's **Gray** ramp; the one filled action (`Start run`)
  uses that palette's own accent (steel `#93a1ae` with dark ink), the same
  single filled action every other screen uses.
- **The analyze section is editable.** The editable thing is the person-owned
  `spec.md` that `analyze` reads (plus its attachments), shown in place instead
  of as a read-only preview. The three prototypes show three ways to surface
  that editing: focused always-on WYSIWYG, one continuous draft, or markdown
  source beside its live preview. The analyze step's own metadata (`not run
  yet`, `harness · revision 2`) stays read-only; editing the step's harness or
  workflow config is not modelled here.

Shared across all three: `Editing spec` badge, an editor focus frame in the
palette accent, a markdown toolbar, a caret in the text, the attachment with a
remove control and an `Add attachment` action, `Saved · just now` autosave in
the editor status bar, and `Done` to leave editing. `Start run` is available
with the spec saved; `Open in Documents` stays as the quiet escape hatch.
Because the run has not started, its head still carries no branch or worktree.

## A — Inline editor

![Prototype A](prototype-a.png)

Option A's triage card is unchanged in shape (kicker · Needs triage · Not
started, `Review the brief, then start`, the request, `SPEC spec.md · 1
attachment` with Open in Documents, Start run, fineprint). Below it the
analyze record is an in-place WYSIWYG editor of the specification: toolbar,
heading, request paragraph with the caret, `Attachments` with the image and
its remove button, Add attachment, and a `Saved · just now · spec.md · Done`
status bar.

- Smallest delta from the current screen: the existing analyze record simply
  becomes editable.
- The request paragraph appears twice (card summary + document). This is the
  screenshot's structure and A's card; B removes the duplication.

## B — One draft, start at the end

![Prototype B](prototype-b.png)

The triage band, the analyze step row, the editable brief and Start are one
continuous band. The card body is one sentence ("Nothing has run yet. Edit the
brief below — it is what analyze reads — and start when it is ready."); the
request lives once, inside the editor. The editor is full-bleed with an inset
focus frame, and `Start run` sits in a footer bar after the draft with the
plan line and Open in Documents.

- Best when editing the brief is the main act of triage: read, edit, start in
  one downward flow, with no repeated paragraph.
- Loses the compact A card; the action moves below the whole document, so on
  a long brief Start is at the bottom (sticky in a real build).

## C — Markdown source beside live preview

![Prototype C](prototype-c.png)

Option A's triage card sits above the analyze record. The document is a split
editor: markdown source on the left (line numbers, the caret, `#` / `##` /
`![](...)` marks, focused frame) and the rendered preview on the right (title,
paragraph, attachment, remove, Add attachment), with a `Source · Rendered`
toggle in the doc header and a `Saved · just now · spec.md · Done` status bar.

- Best when people want markdown control and to see the result at once; also
  makes the editability unmistakable.
- Tighter preview column, so the attached screenshot is scaled down; heavier
  than the other two.

## Files and re-rendering

- `prototype-a.html` / `prototype-a.png` — Inline editor (990×1677)
- `prototype-b.html` / `prototype-b.png` — One draft (990×1487)
- `prototype-c.html` / `prototype-c.png` — Source beside preview (990×1415)
- `base.css` — Gray ramp, triage band, analyze record, toolbar, editor and
  attachment styles shared by the three
- `attachments/todo.png` — the attachment embedded in the spec, cropped from
  the supplied screenshot (730×714)

The document content is the screenshot's: the same request paragraph, the
same `Attachments` section and the same attached screenshot; the heading is
the screenshot's visible line completed with `hâlini kopyalıyor`, and the
image is shown in full rather than clipped at the screenshot's viewport.

Re-render from this folder (the PNG is trimmed to content):

```sh
chromium --headless=new --no-sandbox --disable-gpu --hide-scrollbars \
  --force-device-scale-factor=1 --window-size=990,2200 \
  --screenshot=/tmp/a-raw.png "file://$PWD/prototype-a.html"
# then crop to the row above the #ff00ff end marker
```

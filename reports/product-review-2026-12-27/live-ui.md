# Live UI review — warp-flow 0.1.245

Method: launched the built `target/debug/warp-flow` (2026-12-27, working tree at `bbea3f4`)
with `--repo /mnt/disk2/Developments/warp-flow` on a private Hyprland workspace, so the
human's screen was not used. Captured the window at 1500×960 and at 940×520; walked the
Runs board, a Triage run, and Repos (warp-flow flow view); used the accessibility tree
and keyboard (`Ctrl+\`, `Alt+←`) in addition to screenshots. No source files were changed.
The app was closed afterwards.

The wide reference screenshots in `docs/screenshots/` were also compared; the findings
below are from the running build unless marked otherwise.

## Verified in the running app

### L-01 — At <1180 px the only New run and Refresh controls disappear, and the list toggle cannot bring them back (P1)

At 940×520 the Runs list auto-folds. The title bar shows the "Show the list (Ctrl+\)"
control, but pressing it (or `Ctrl+\`) leaves the list hidden: `auto_folds_list` makes
the list effectively hidden regardless of the stored preference
(`src/ui/window.rs:1806-1817`), and `toggle_list` only flips `list_hidden`
(`src/ui/window.rs:1774-1788`). Because **New run** and **Refresh** live only in the
Runs list header (`src/ui/runs.rs:113`, and the README says as much), there was no
visible or keyboard way to start a run at 940 px. The keyboard-reference sheet has no
New run or Refresh entry (`src/ui/shortcuts.rs:85-132`); `Ctrl+K` only focuses the
section search. The same screen at 1500 px exposes both controls. This is a primary
action loss, not just a layout preference.

Suggested fix: a narrow-width title-bar or board action (New run, Refresh and a real
list toggle/overflow) that exists independently of the list pane; make the toggle
override the auto-fold or remove the dead "Show" label when it cannot win; add a New
run shortcut and list it in the shortcuts sheet; add a probe at 940 px that starts a
new run.

### L-02 — The title bar's search field is occluded by the status group at 940 px (P2)

At 940×520 the search box visually runs underneath the "1 waiting on you …" status
pill: the placeholder is cut off and its trailing `Ctrl K` chip is hidden. The search
field has a fixed 360 px width and `flex_shrink_0` (`src/ui/chrome.rs:188-217`), while
the status group is also `flex_shrink_0` and comes later in the same title-bar row
(`src/ui/chrome.rs:92-113`); the family links plus Back also stay in the left column.
There is no compact title-bar variant. The overlap is visible in the live 940×520
capture and does not reproduce at 1500 px.

Suggested fix: define title-bar collapse priorities (drop the family links behind an
overflow first, then shrink/collapse the search field to an icon that still opens
search, and collapse the status group to the attention pip with its popover). Add a
layout probe at or below the auto-fold threshold.

### L-03 — "Waiting on you" counts blocked runs, then the blocked icon counts the same run again (P1)

The live title bar read **"1 waiting on you" + cube 2 + red X 1 + green check 4**.
The board summary read **"1 blocked · 2 triage · 4 landed"**, and the lane index read
**"Waiting on you 0 runs · Blocked 1 run"**. So the single blocked run was announced
as "waiting on you" in the title bar while the board said Waiting on you = 0, and its
count appeared twice in the same title-bar group (once inside "1 waiting on you",
once as the red X 1).

Code explains it: `ScopeCounts::attention` is **Waiting + Blocked**
(`src/store/model.rs:1104-1111`); the title-bar attention entry formats the count with
`Column::Waiting`'s word (`src/ui/status_group.rs:407-411`); when `attention > 0` it
skips only the Waiting column icon, not the Blocked icon
(`src/ui/status_group.rs:120-132`). The result breaks the link between the board's
seven lane words and the title-bar summary — the exact relationship the UI-language
plan set out to make single-sourced.

Suggested fix: pick one user-facing concept and one label. If "Needs you" = Waiting +
Blocked, say **"1 needs you"** (or "1 waiting / blocked") and suppress both lane icons
inside that entry (or keep Waiting and Blocked as separate icon counts and drop the
aggregate label). A tooltip/popover should break the total into Waiting vs Blocked so
"1" is explainable. Add a probe with Waiting=0, Blocked=1 and Waiting=1, Blocked=1.

### L-04 — The same "Needs attention" label counts repositories in one place and runs in another, on the same screen (P1/P2)

At 940×520, the Repos scope chip read **"Needs attention 2"**, while the title bar
said **"1 waiting on you"** and the Runs list sentence (at 1500 px) read
**"1 of 7 need attention · 7 runs · 1 dirty"**. The chip counts repositories whose
`wants_attention()` is true — a waiting/blocked run **or** a dirty working tree
(`src/store/model.rs:1079-1084`; `src/ui/repos.rs:477`) — whereas the status sentence
and title bar count runs via `ScopeCounts` (`src/ui/runs.rs:62`,
`src/ui/window.rs:2014-2028`). On this machine the two attention repositories were
`warp-notes` (one blocked run) and `warp-flow` (dirty tree), giving chip 2 vs run
attention 1. Neither unit is written on the chip.

Suggested fix: label units explicitly when they differ ("2 repos need attention" vs
"1 run needs attention"), or give the chip the same run-based predicate and move the
dirty fact out of it. Keep "Dirty" as its own fact, as the comments in `ScopeCounts`
already intend. This is closely tied to L-03: one attention vocabulary and one unit
per count.

### L-05 — At laptop widths the lanes that need a person are off-screen on first paint (P1/P2)

At 940×520 the board showed Repository, Triage, Ready, and the start of Running; the
only blocked run was entirely outside the viewport. A lane index exists at the bottom
("Blocked 1 run"), but at 940 px the index itself cut off after "Paused 0" (Landed was
not visible), and the title-bar wording (L-03) does not move the eye there. The older 1500×960
`docs/screenshots/run.png` shows the same shape: Waiting on you is cut at the edge and
Blocked/Paused/Landed are off-screen even at 1500 px. Empty Ready/Running columns
still consume their full width.

Suggested fix (beyond a label fix): make first paint prioritise work that needs a
person — hide or demote zero-run lanes, offer a compact "Needs you" list above or
beside the board, or auto-scroll/land on the first non-empty attention lane while still
showing all lanes; make the lane index sticky and actionable rather than only
explanatory. Add a 940 px and 1500 px probe with cards only in Blocked.

## Strengths worth preserving

- State copy is honest and specific: the Triage run said "Nothing has run yet" in
  substance ("Review the brief, then start") and the rail said "0 / 15 done" with
  "not run yet" rows; empty state names the cause rather than showing a fake number.
- Accessible names on list rows and controls carry counts, repository and state words;
  the run headline and tabs are real accessibility nodes.
- The hidden-window/background path is well-behaved: the app started on a private
  workspace, did not start Warp Agent for a passive read, and closing it left the
  human's workspace untouched.
- The Run head's one-verb title-bar and "1 waiting on you" OS title are strong ideas;
  the issue is only the counting semantics and narrow layout.

## Unverified / needs a wider pass

- The 1500 px live screen after list toggle was not re-captured cleanly (hidden workspace
  did not repaint); the 1500 px claims above come from `docs/screenshots/run.png` and
  code. Re-check the current build at 1500×960 once available.
- The lane index's click behaviour at 940 px was not exercised (accessibility tree
  reported those bottom controls as outside the window).
- Settings, About, New run, Changes and the flow editor were not live-walked at 940 px
  because the list-dependent entry points were unreachable (L-01) and the headless
  window's accessibility bounds became unreliable after resizing; the UI code audit
  covers them.
- The "2 needs attention" vs "1 of 7" observation may be intentional (repositories vs
  runs) but is not explained in the UI; treat it as a clarity defect, not a miscount.

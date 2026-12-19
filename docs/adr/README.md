# ADRs

Architecture decisions for warp-flow. The numbers are inherited from
warp-suite: the family's contract decisions stay there (warp-flow's own door is
ADR-0012 there), so the series starts at 0008 and a new decision takes the next
free number in the family series — the two repositories share one numbering
sequence, and numbers are never reused. This repository's highest is 0026, so
its next decision takes 0027.

Write one when a choice is hard to reverse and someone later will ask why. One
record per decision. An accepted ADR is amended in place when the contract it
records changes: its status block gains an explicit amendment line naming the
date and what changed, and the body is brought to what the code now enforces.
A record that is superseded in one respect says so in its status line and links
the record that supersedes it; the superseded wording is kept as the history
of the choice. A proposed record is not a decision yet and says what is not
enforced.

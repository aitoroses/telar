# Explore from a scenario

`telar scenario explore <scenario> --depth <n> [--max-states <m>] [plugin flags]` runs the seed scenario, then searches outward from the world it reaches. Each edge answers a shown debt from an active seat with a payload from the seed's trail, advances the clock to the next deadline, or reads a delivered message from one of its seats. After every edge it seats a role for each payable debt variant no active seat covers, with the label its step names. It prints a `telar.explore.v1` JSON report on stdout and writes no file.

## Sub-features

- `explore-clean` exits 0 with `"violations": []`.
- `explore-stranded` reports `STRANDED` for an open case that nothing can move, with the path that reaches it, and exits 1.
- `explore-seat` seats a blind reader that has no bound seat, so its reading is not stranded.
- `explore-clock` advances to a receipt's deadline. The seed world is live, and the world after the miss is stranded.
- `explore-plugin` takes the same plugin flags as `apply` and `draft`. A brief the send hook withholds strands nothing.
- `explore-usage` exits 2 when `--depth` is missing or the seed does not pass.

## How to get to it (user POV)

- Write a scenario that reaches the worlds to search from, then run `telar scenario explore <scenario> --depth 4`.

## Driving it with verify.sh

Preconditions: baseline. Every report is in `<name>.stdout`. Read it with `jq` on that file.

- **Clean.** Run `$S run "$RUN" ex-clean scenario explore explore/clean.scenario.json --depth 4`. The report has `"worlds": 2`, `"edges": 1`, `"violations": []`, and `exit=0`.
- **Stranded.** Run `$S run "$RUN" ex-split scenario explore explore/zero-part-split.scenario.json --depth 4`. The one violation has `"code": "STRANDED"`, `"protocol": "job"`, `"state": "waiting-parts"` and a path of one `answer` step with `"_tag": "None"`. `exit=1`.
- **Seat.** Run `$S run "$RUN" ex-blind scenario explore explore/blind-child.scenario.json --depth 4`. `"violations": []`, `"gaps": []` and `exit=0`.
- **Clock.** Run `$S run "$RUN" ex-clock scenario explore explore/clock-receipt.scenario.json --depth 4`. The one violation is `STRANDED` in `asked`, its path is one `clock` step with `"advanceMs": 1001`, and `exit=1`.
- **Plugin.** Run `mkdir "$SCRATCH/gate" && echo deny >"$SCRATCH/gate/verdicts"`, then `$S run "$RUN" ex-withheld scenario explore explore/withheld-brief.scenario.json --depth 4 --plugin guild --exec "$SCRATCH/gate.sh" --arg "$SCRATCH/gate"`. `"violations": []` and `exit=0`. `gate/calls` holds one call whose subject is the brief, and `gate/launches` has two lines: one for the seed run and one for the search.
- **Missed ack.** Run `$S run "$RUN" ex-missed scenario explore explore/missed-ack-for-lead.scenario.json --depth 4`. `"violations": []`, `"deepest": 2`, a gap for `missed-ack`/`open`/`chief` with `"variant": null` and a `count`, and `exit=0`.
- **Usage.** Run `$S run "$RUN" ex-nodepth scenario explore explore/clean.scenario.json`. Stderr starts with `error: usage: telar scenario explore` and `exit=2`. Run `$S run "$RUN" ex-unplugged scenario explore explore/withheld-brief.scenario.json --depth 1`. Stderr contains `does not pass` and `exit=2`.

## Gotchas

- Paths in a violation use engine ids (`c-000004`, `s-000001`), not scenario aliases. Replace them with aliases before you paste the steps into a scenario.
- A debt variant with no payload in the seed's trail is a gap, not a violation. The search does not take that branch.
- The seed runs with its own plugin host and the search with another, so a plugin launches twice.

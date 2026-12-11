# Issue tracker

Specs live as GitHub issues in this repo; tickets live as outcomes in the installation's trail ([guild ADR 0115](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0115-work-arrives-as-a-spec-issue-and-outcomes-are-its-tickets.md)). Use `gh` for issues and `telar` for outcomes.

## Specs (`to-spec`)

- Publish: `gh issue create --title "..." --body "..."`, then `gh issue edit <n> --add-label ready-for-agent` once the User approves it.
- Read: `gh issue view <n> --comments`. List: `gh issue list --label ready-for-agent --state open`.
- Close: only the chief of staff, when the spec's last outcome closes (`gh issue close <n> --comment "..."`), or as not planned with the reason.

## Tickets (`to-tickets`)

When the skill says "publish the tickets", do not create issues. The lead turns each approved slice into an outcome: its done-when from the spec goes in `doneWhen`, its blockers in `after`, and it cites the spec issue. Read tickets with `telar cases` and `telar show`.

## Text

Issues, PRs, comments and commits name no machine: say the installation or the host.

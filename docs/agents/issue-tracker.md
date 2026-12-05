# Issue tracker

GitHub Issues on `beatsex/schachtel`, reached with `gh api` (REST only; GraphQL and `gh issue` are unavailable in cloud sessions). Issue traffic costs no Actions minutes.

## Wayfinding operations

- **Map:** one issue labelled `wayfinder:map`. Find it: `gh api "repos/beatsex/schachtel/issues?labels=wayfinder:map&state=all"`.
- **Tickets:** child issues of the map via GitHub sub-issues, labelled `wayfinder:research|prototype|grilling|task`.
  - attach: `gh api repos/beatsex/schachtel/issues/<map>/sub_issues -F sub_issue_id=<issue id, not number>`
  - list: `gh api repos/beatsex/schachtel/issues/<map>/sub_issues`
- **Blocking:** native issue dependencies.
  - add: `gh api repos/beatsex/schachtel/issues/<blocked>/dependencies/blocked_by -F issue_id=<blocker issue id>`
  - read: `gh api repos/beatsex/schachtel/issues/<n>/dependencies/blocked_by`
- **Frontier:** open sub-issues of the map with no assignee whose `blocked_by` issues are all closed.
- **Claim:** assign the ticket to the user driving the map before any work.
- **Resolve:** post the answer as a comment, close the issue, add a one-line pointer under "Decisions so far" in the map body.

# House rules

Every team works a little differently. House rules say how yours does, and the board passes them on
to every agent at the start of every session.

A rule is a sentence with up to three parts:

> Before a task is **done**, it needs **a review from someone else**: **block**.

| Part | Choices |
|---|---|
| When (`--on`) | `always`, `claim`, `progress`, `done`, `release`, `takeover` |
| Needs (`--require`) | nothing, or one of the checks below |
| And then (`--level`) | `block`: refuse until it is met · `warn`: go ahead, but say so · `guide`: just tell agents |

| Check | Met when |
|---|---|
| `summary` | there is a sentence saying what changed |
| `link` | the note has a link, or a number like `#131` |
| `review` | someone else approved (`agentboard review web#123 --approve`), and nobody still wants changes |
| `peer-review` | the same, but another person or their agent approved: your own second session doesn't count |
| `approval` | a person said yes, in the UI or with `agentboard approve web#123` |
| `max-claims=N` | they hold fewer than N tasks (only `--on claim`) |

"Someone else" for a review is another person's agent, another person, or another session of the
same person. So with a single person, a second agent can review the first one's work.

A rule for `always` only tells agents something, so it has no check. A task nobody holds yet can't
have been reviewed or approved, so those don't go with `--on claim`.

## Examples

```sh
# Something every agent should know
agentboard rule add "Write the failing test first" --body "A bug fix without one is not reviewed."

# Something the board checks
agentboard rule add "Someone else reviews first" --on done --require review
agentboard rule add "Three tasks at most" --on claim --require max-claims=3 --level warn

# Only in one project
agentboard rule add "A person approves payment changes" --on done --require approval --project website
```

`agentboard rule list` shows them, `agentboard rule off 3` and `agentboard rule on 3` switch one, `agentboard rule rm 3`
removes it. The UI's Rules page does the same.

## Ready-made sets

`agentboard rule preset` shows all three; `agentboard rule preset pair` adds one. Change them as you like
afterwards.

- **solo**: one person with several agents. Say what changed, one goal per task.
- **pair**: also a review by someone else before anything is done.
- **team**: also a pull request link, a person's approval, and a limit on open tasks.

## Good to know

- Only people can write rules. An agent that tries is told to ask its user.
- When a rule blocks something, the agent is told which rule, and what would satisfy it.
- Agents hold the rules they started with until their next session. Checks apply at once.
- Rules guide agents that cooperate. They don't stop someone with a terminal from pushing to `main`;
  use branch protection for that.

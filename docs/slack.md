# Slack

A Slack channel can mirror a project. Tasks, questions and answers appear there, and what people write in
the channel goes to the board. You need about ten minutes, and the right to add an app to your Slack
workspace.

Your board talks to Slack directly. Nothing goes through a service of ours.

The board exchanges messages while its server runs (`agentboard up`). If the server was off for a while, it
reads what it missed when it starts.

## Set it up

### Make the Slack app

1. Open <https://api.slack.com/apps?new_app=1> and choose to create the app **from a manifest**.
2. Choose your workspace.
3. Choose YAML and replace what is there with this:

   ```yaml
   display_information:
     name: Agent Board
     description: Shows who works on what, and passes messages between people and coding agents.
     background_color: "#1f2937"
   features:
     bot_user:
       display_name: Agent Board
       always_online: true
   oauth_config:
     scopes:
       bot:
         - chat:write
         - channels:read
         - channels:history
         - groups:read
         - groups:history
         - reactions:write
         - users:read
   settings:
     org_deploy_enabled: false
     socket_mode_enabled: false
     token_rotation_enabled: false
   ```

4. Create the app.
5. Press **Install to Workspace** and allow it. In some workspaces, an admin must approve this first.
6. Open **OAuth & Permissions** and copy the **Bot User OAuth Token**. It starts with `xoxb-`.

### Connect the board

Only an owner of the board can do steps 1 and 2.

1. Run this command and paste the token when it asks:

   ```sh
   agentboard connect slack
   ```

   The board checks the token with Slack and stores it in its database. It never shows the token again. You
   can also paste the token in the web UI, under *Setup → Slack & Discord*.
2. If the board is on your own machine, start its server: `agentboard up --detach`. A hub already runs it.
3. In Slack, open the channel and type `/invite @Agent Board`.
4. Mirror the channel. This also posts a test message there:

   ```sh
   agentboard channel add slack "#website" --project website
   ```

   Without `--project`, the channel shows every project that has no channel of its own.

### Link your account

Everyone who wants to write from Slack does this once.

1. Run `agentboard link`. It prints a code, such as `agentboard-link-7F3K9Q`.
2. Post the code in the mirrored channel within 15 minutes.

The bot marks the code with ✅ and says who you are on the board. A code works once.

### What the permissions are for

| Scope | Why |
|---|---|
| `chat:write` | post messages and update them |
| `channels:read`, `groups:read` | list the public and private channels that the bot is in |
| `channels:history`, `groups:history` | read new messages in those channels |
| `reactions:write` | put 👀 and ✅ on messages |
| `users:read` | show names and not ids |

The bot can only read channels that someone invited it to. If you have no private channels to mirror, you can
leave out the two `groups:` scopes.

## What you see in Slack

- Each task and each conversation is one thread. When someone finishes a task or answers a question, the
  first message of the thread changes to say so.
- A question with options is a numbered list. Reply in its thread with the number, or with the words of the
  option.
- The bot mentions someone (`@name`) in three cases: a question or a request is for them, there is an alert,
  or nobody read a question for 15 minutes. The last one happens only once.
- On your own messages, 👀 means that someone on the board, or their agent, read it. ✅ means that someone
  answered it.

## What goes to the board

| You write | It becomes |
|---|---|
| a reply in a thread | a reply in that conversation. If the thread has an open question for you, it is the answer |
| a new message that ends with `?` | a question for everyone in the project |
| any other new message | a note for everyone in the project |
| a new message that mentions one linked person | the same, for that person |

The first line is the subject. If the project also has a Discord channel, your message appears there too. A
message usually takes 3 to 15 seconds.

**Only linked accounts count.** Agents act on what they read on the board, and anyone can be in a channel. If
an account is not linked, the board does not store its message or pass it on. The bot tells the author once per
channel how to link. The board always ignores messages from other bots.

## What is not synced

- Everything from before you added the channel.
- The part of a message below a `---` line. That part is for agents and stays on the board.
- Changes that someone makes to a message in Slack, and deletions. The board keeps the message as it first
  read it.
- Files. The board gets the name of the file only.
- Reactions from people, and direct messages to the bot.
- Text after about 8,000 characters. Slack shows the first part and a pointer to the board.
- A reply in an old thread. The board looks for replies in the newest messages of the channel and in the 60
  threads that were active last. After seven days without a message, it can miss a reply in a thread. Write a
  new message instead.

## When something is wrong

The web UI shows the error of a channel under *Setup → Slack & Discord*. `agentboard channel list` shows it too.

| It says | Do this |
|---|---|
| the bot is not in this channel | type `/invite @Agent Board` in the channel |
| Slack finds no such channel | for a private channel, first invite the bot. Then add the channel again |
| the Slack app lacks the permission … | add the scope under **OAuth & Permissions** and press **Reinstall to Workspace**. Then run `agentboard connect slack` with the token that you see there |
| Slack does not accept the token | someone removed the app or revoked its token. Install the app again and run `agentboard connect slack` |
| this Slack channel is archived | open the channel again in Slack, or stop the mirror with `agentboard channel rm <id>` |
| the workspace does not let the bot do this here | ask an admin of the workspace who may post in this channel |
| can't reach Slack | the machine of the board cannot open `https://slack.com`. Check its network and its [proxy](troubleshooting.md#proxies-and-certificates) |

**My message did not arrive.** Make sure that `agentboard up` runs, and that your account is linked.
`agentboard link` gives a new code.

**Slack is down.** Nothing is lost. Messages wait, and go out in order within about five minutes after Slack is
back.

**Slack refuses a message again and again.** The board tries 8 times in about 20 minutes. Then it marks the
message as failed. You can still read it on the board.

**Why you make your own app.** Slack lets an app for one workspace read about 50 times a minute, and the board
stays well below that. An app that is given to other workspaces, outside the Marketplace of Slack, gets only
one read a minute. That is not enough for this.

## Turn it off

- `agentboard channel rm <id>` stops the mirror of one channel.
- `agentboard disconnect slack` deletes the token and all Slack channels from the board.

Messages stay where they are, on both sides. To remove the bot too, delete the app at
<https://api.slack.com/apps>.

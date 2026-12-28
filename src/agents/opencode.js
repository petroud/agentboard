// Agent Board for opencode. This plugin tells the board about each session and brings the messages of the
// board to it.
//
// `agentboard setup opencode` wrote this file (https://github.com/petroud/agentboard) and replaces it on every
// update. To remove it, run `agentboard setup opencode --undo`.
//
// The file works with both plugin interfaces: `setup` is for opencode 2 and `server` is for opencode 1.

import { spawn } from "node:child_process";
import { delimiter, dirname } from "node:path";

const AGENTBOARD = "agentboard";

const BRIEFING = "[Agent Board briefing: about the shared work board. Not typed by your user.]\n";
const MESSAGE = "[From the Agent Board. Not typed by your user.]\n";
/** After a tool call, look for messages at most this often, in milliseconds. */
const TOOL_EVERY = 2_000;
/** How many milliseconds after the end of a turn the session starts to wait for messages. */
const SETTLE = 500;

const running = new Set();
process.on("exit", () => {
  for (const child of running) child.kill();
});

/** Runs `agentboard hook opencode`. `done` gives its text for the session. After an error, the text is empty. */
function run(call, { wait = false } = {}) {
  const args = wait ? ["hook", "opencode", "wait"] : ["hook", "opencode"];
  const child = spawn(AGENTBOARD, args, { stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
  running.add(child);
  const limit = wait ? undefined : setTimeout(() => child.kill(), 30_000);
  const done = new Promise((resolve) => {
    let out = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => (out += chunk));
    const finish = () => {
      clearTimeout(limit);
      running.delete(child);
      try {
        resolve(JSON.parse(out).text || "");
      } catch {
        resolve("");
      }
    };
    child.on("error", finish);
    child.on("close", finish);
  });
  child.stdin.on("error", () => {});
  child.stdin.end(JSON.stringify(call));
  // A waiter must not keep opencode from quitting.
  if (wait) for (const x of [child, child.stdin, child.stdout]) x.unref?.();
  return { child, done };
}

/**
 * The part that both interfaces use. It runs at most one process per session at a time.
 *
 * `isSubagent(id)` and `history(id)` tell about a session. `wake(id, text)` starts a turn in an idle session.
 */
function board({ cwd, isSubagent, history, wake }) {
  const sessions = new Map();
  let closed = false;

  // `kept` is text that the session must still get. `lastTool` is when we last looked after a tool call.
  const of = (id) => {
    if (!sessions.has(id)) sessions.set(id, { queue: Promise.resolve(), kept: "", lastTool: 0 });
    return sessions.get(id);
  };
  const queued = (s, job) => (s.queue = s.queue.then(() => (closed ? "" : job())).catch(() => ""));
  const ask = (id, event, more) => run({ event, session: id, cwd, ...more }).done;

  /** Stops the waiter. If it already has a message, that message is kept for the next answer. */
  const stop = async (s) => {
    clearTimeout(s.timer);
    const waiter = s.waiter;
    if (!waiter) return;
    s.waiter = undefined;
    waiter.child.kill();
    s.kept += await waiter.done;
  };

  /** Starts a process that waits for a message, and wakes the session when one comes. */
  const wait = (id, s) =>
    queued(s, () => {
      if (s.waiter) return;
      const waiter = (s.waiter = run({ event: "idle", session: id, cwd }, { wait: true }));
      waiter.done.then(async (text) => {
        if (s.waiter !== waiter) return;
        s.waiter = undefined;
        if (closed) return;
        if (text) {
          try {
            await wake(id, MESSAGE + text);
          } catch {
            s.kept += text;
          }
        }
      });
    });

  return {
    /** The session is at work. `event` is `prompt` or `tool`. Resolves to the text for the session. */
    async active(id, event) {
      const s = of(id);
      if (event === "tool") {
        if (Date.now() - s.lastTool < TOOL_EVERY) return "";
        s.lastTool = Date.now();
      }
      return queued(s, async () => {
        s.subagent ??= Boolean(await isSubagent(id).catch(() => false));
        // Ignore subagents. A message that a subagent reads would not reach the session that the person sees.
        if (s.subagent) return "";
        await stop(s);
        let out = "";
        if (!s.started) {
          const fresh = s.reset || !JSON.stringify((await history(id).catch(() => "")) ?? "").includes(BRIEFING.trim());
          s.started = true;
          s.reset = false;
          const text = await ask(id, "start", { fresh });
          if (text) out += (fresh ? BRIEFING : MESSAGE) + text;
        }
        const news = s.kept + (await ask(id, event));
        s.kept = "";
        if (news) out += (out ? "\n" : "") + MESSAGE + news;
        return out;
      });
    },
    /** The session started to work for another reason, so stop its waiter. */
    busy(id) {
      const s = sessions.get(id);
      if (s?.timer || s?.waiter) queued(s, () => stop(s));
    },
    /** The session finished its turn. */
    idle(id) {
      const s = sessions.get(id);
      if (!s?.started || closed) return;
      clearTimeout(s.timer);
      s.timer = setTimeout(() => {
        s.timer = undefined;
        wait(id, s);
      }, SETTLE);
      s.timer.unref?.();
    },
    /** opencode summarized the context of the session. The briefing is gone, so send it again. */
    compacted(id) {
      const s = sessions.get(id);
      if (s) Object.assign(s, { started: false, reset: true });
    },
    end(id) {
      const s = sessions.get(id);
      if (!s) return;
      queued(s, async () => {
        await stop(s);
        if (s.started) await ask(id, "end");
        sessions.delete(id);
      });
    },
    close() {
      closed = true;
      for (const s of sessions.values()) {
        clearTimeout(s.timer);
        s.waiter?.child.kill();
      }
      sessions.clear();
    },
  };
}

/** Adds the folder of `agentboard` to the PATH of the session's shell. */
function addToPath(env, base) {
  const dir = dirname(AGENTBOARD);
  if (dir === ".") return;
  const key = Object.keys(base).find((k) => k.toUpperCase() === "PATH") ?? "PATH";
  const path = base[key] ?? "";
  if (!path.split(delimiter).includes(dir)) env[key] = path ? path + delimiter + dir : dir;
}

/** The plugin for opencode 2. */
async function setup(ctx) {
  const { session } = ctx;
  const agentboard = board({
    cwd: ctx.location.directory,
    isSubagent: async (sessionID) => {
      const info = await session.get({ sessionID });
      return (info?.data ?? info)?.parentID;
    },
    history: (sessionID) => session.context({ sessionID }),
    wake: (sessionID, text) => session.synthetic({ sessionID, text, description: "Message from the Agent Board" }),
  });
  const tell = async (sessionID, event) => {
    const text = await agentboard.active(sessionID, event);
    if (text) await session.synthetic({ sessionID, text, description: "From the Agent Board", resume: false });
  };
  const quietly = (f) => (event) => f(event).catch(() => {});
  await session.hook("prompt", quietly((e) => tell(e.sessionID, "prompt")));
  await ctx.tool.hook("execute.after", quietly((e) => tell(e.sessionID, "tool")));
  await ctx.shell.hook("create.before", (e) => addToPath(e.env, e.env));

  const on = {
    "session.execution.started": agentboard.busy,
    "session.execution.succeeded": agentboard.idle,
    "session.compaction.ended": agentboard.compacted,
    "session.archived": agentboard.end,
    "session.deleted": agentboard.end,
  };
  const stop = new AbortController();
  (async () => {
    for await (const e of ctx.event.subscribe({ types: Object.keys(on), signal: stop.signal })) on[e.type]?.(e.data.sessionID);
  })().catch(() => {});
  return () => {
    stop.abort();
    agentboard.close();
  };
}

/** The plugin for opencode 1. */
async function server({ client, directory }) {
  /** Session → the agent and model of its last prompt. When we wake a session, it must keep both. */
  const last = new Map();
  const failed = new Set();
  const agentboard = board({
    cwd: directory,
    isSubagent: async (id) => (await client.session.get({ path: { id } })).data?.parentID,
    history: async (id) => (await client.session.messages({ path: { id } })).data,
    wake: async (id, text) => {
      const { error } = await client.session.promptAsync({ path: { id }, body: { ...last.get(id), parts: [{ type: "text", text }] } });
      if (error) throw error;
    },
  });
  const id = (e) => e.properties.sessionID ?? e.properties.info?.id;
  return {
    "chat.message": async (input, output) => {
      const { agent, model } = output.message;
      last.set(input.sessionID, { agent, model: model && { providerID: model.providerID, modelID: model.modelID } });
      failed.delete(input.sessionID);
      if (output.parts.some((p) => p.text?.startsWith(MESSAGE))) return; // this is our own message, which woke the session
      const text = await agentboard.active(input.sessionID, "prompt");
      const end = output.parts.at(-1);
      // opencode sorts the parts by id, so this id puts our part after the last one.
      if (text && end)
        output.parts.push({ id: `${end.id}0`, sessionID: input.sessionID, messageID: end.messageID, type: "text", text, synthetic: true });
    },
    "tool.execute.after": async (input, output) => {
      const text = await agentboard.active(input.sessionID, "tool");
      if (!text) return;
      if (typeof output?.output === "string") output.output += `\n\n${text}`;
      else if (Array.isArray(output?.content)) output.content.push({ type: "text", text });
    },
    "shell.env": async (input, output) => {
      if (input.sessionID) output.env.OPENCODE_SESSION_ID = input.sessionID;
      addToPath(output.env, { ...process.env, ...output.env });
    },
    event: async ({ event }) => {
      const session = id({ properties: event.properties ?? {} });
      if (!session) return;
      if (event.type === "session.error") failed.add(session);
      else if (event.type === "session.idle" && !failed.delete(session)) agentboard.idle(session);
      else if (event.type === "session.status" && event.properties.status?.type === "busy") agentboard.busy(session);
      else if (event.type === "session.compacted") agentboard.compacted(session);
      else if (event.type === "session.deleted") {
        last.delete(session);
        agentboard.end(session);
      }
    },
    dispose: async () => agentboard.close(),
  };
}

export default { id: "agentboard", setup, server };

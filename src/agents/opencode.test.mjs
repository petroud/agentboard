// Tests of the opencode plugin, with fakes of `agentboard` and of both plugin interfaces. `cargo test` runs
// them, and so does: node --test src/agents/opencode.test.mjs
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { after, beforeEach, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const windows = process.platform === "win32";
const dir = mkdtempSync(join(tmpdir(), "agentboard plugin "));
after(() => rmSync(dir, { recursive: true, force: true }));

// The fake `agentboard` logs each call, and also notes if two run for one session at a time. Its answer is the
// content of the file say-<event>. As a waiter, it runs until say-idle has some content.
const fake = join(dir, "fake agentboard.mjs");
writeFileSync(
  fake,
  `#!${process.execPath}
import { appendFileSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
const dir = ${JSON.stringify(dir)};
const call = JSON.parse(readFileSync(0, "utf8"));
const mode = process.argv.slice(2).join(" ");
const lock = dir + "/run-" + call.session;
if (existsSync(lock)) { try { process.kill(+readFileSync(lock, "utf8"), 0); appendFileSync(dir + "/overlap", mode + "\\n"); } catch {} }
writeFileSync(lock, String(process.pid));
appendFileSync(dir + "/log", JSON.stringify({ mode, ...call }) + "\\n");
const take = () => { const f = dir + "/say-" + call.event; if (!existsSync(f)) return; const t = readFileSync(f, "utf8"); rmSync(f); return t; };
let text = take();
while (mode.endsWith("wait") && !text) { await new Promise((r) => setTimeout(r, 20)); text = take(); }
if (text) console.log(JSON.stringify({ text }));
rmSync(lock, { force: true });
`,
);
chmodSync(fake, 0o755);

const source = readFileSync(new URL("./opencode.js", import.meta.url), "utf8");
const line = 'const AGENTBOARD = "agentboard";';
assert.ok(source.includes(line));
const file = join(dir, "agentboard.mjs");
writeFileSync(file, source.replace(line, `const AGENTBOARD = ${JSON.stringify(fake)};`));
const plugin = (await import(pathToFileURL(file))).default;

const say = (event, text) => writeFileSync(join(dir, `say-${event}`), text);
const log = () => (existsSync(join(dir, "log")) ? readFileSync(join(dir, "log"), "utf8").trim().split("\n").map((l) => JSON.parse(l)) : []);
const events = () => log().map((c) => (c.mode.endsWith("wait") ? "wait" : c.event));
const until = async (f, what) => {
  for (let i = 0; i < 300; i++) {
    if (await f()) return;
    await sleep(20);
  }
  assert.fail(`never happened: ${what ?? f}`);
};
const alive = (id) => {
  try {
    process.kill(+readFileSync(join(dir, `run-${id}`), "utf8"), 0);
    return true;
  } catch {
    return false;
  }
};

beforeEach(() => {
  for (const f of readdirSync(dir)) if (/^(say|run|log|overlap)/.test(f)) rmSync(join(dir, f));
});
const alone = () => assert.ok(!existsSync(join(dir, "overlap")), "one process per session");

/** A fake opencode 2, with only the parts that the plugin uses. */
async function v2({ sessions = {} } = {}) {
  const hooks = {};
  const hook = (domain) => async (name, f) => ((hooks[`${domain}.${name}`] = f), { dispose: async () => {} });
  const said = [];
  const queue = [];
  let ring = () => {};
  const ctx = {
    location: { directory: "/w/web" },
    session: {
      hook: hook("session"),
      get: async ({ sessionID }) => ({ id: sessionID, ...sessions[sessionID] }),
      context: async () => said.map((s) => ({ type: "synthetic", text: s.text })),
      synthetic: async (input) => void said.push(input),
    },
    tool: { hook: hook("tool") },
    shell: { hook: hook("shell") },
    event: {
      subscribe: ({ types, signal }) =>
        (async function* () {
          signal.addEventListener("abort", () => ring());
          while (!signal.aborted) {
            while (queue.length) if (types.includes(queue[0].type)) yield queue.shift(); else queue.shift();
            await new Promise((r) => (ring = r));
          }
        })(),
    },
  };
  const close = await plugin.setup(ctx);
  const emit = (type, sessionID) => (queue.push({ type, data: { sessionID } }), ring());
  return { hooks, said, emit, close, prompt: (sessionID) => hooks["session.prompt"]({ sessionID }), tool: (sessionID) => hooks["tool.execute.after"]({ sessionID }) };
}

test("2: briefing, news, waiting and waking", { skip: windows }, async () => {
  const o = await v2();
  say("start", "BRIEF");
  say("prompt", "one");
  await o.prompt("ses_1");
  assert.deepEqual(log(), [
    { mode: "hook opencode", event: "start", session: "ses_1", cwd: "/w/web", fresh: true },
    { mode: "hook opencode", event: "prompt", session: "ses_1", cwd: "/w/web" },
  ]);
  assert.equal(o.said.length, 1);
  assert.equal(o.said[0].resume, false, "the prompt itself starts the turn");
  assert.match(o.said[0].text, /^\[Agent Board briefing.*Not typed by your user.*\]\nBRIEF\n\[From the Agent Board.*\]\none$/);

  say("tool", "two");
  await o.tool("ses_1");
  assert.match(o.said[1].text, /two$/);
  await o.tool("ses_1");
  assert.deepEqual(events(), ["start", "prompt", "tool"], "not after every single tool call");

  o.emit("session.execution.succeeded", "ses_1");
  await until(() => events().includes("wait"));
  say("idle", "three");
  await until(() => o.said.length === 3);
  assert.match(o.said[2].text, /^\[From the Agent Board/);
  assert.notEqual(o.said[2].resume, false, "this one has to wake the session");

  // The turn that this message started also ends, and the session waits again.
  o.emit("session.execution.started", "ses_1");
  o.emit("session.execution.succeeded", "ses_1");
  await until(() => events().filter((e) => e === "wait").length === 2);
  await until(() => alive("ses_1"));
  await o.prompt("ses_1");
  assert.equal(alive("ses_1"), false, "a prompt ends the waiter");
  assert.equal(o.said.length, 3, "nothing new, nothing said");
  alone();
  await o.close();
});

test("2: what a waiter had just picked up is not lost", { skip: windows }, async () => {
  const o = await v2();
  await o.prompt("ses_1");
  o.emit("session.execution.succeeded", "ses_1");
  await until(() => alive("ses_1"));
  say("idle", "late");
  await o.prompt("ses_1");
  // The message woke the session, or it came with the prompt, or it is still on the board.
  await sleep(100);
  const got = o.said.filter((s) => s.text.includes("late")).length;
  assert.ok(got === 1 || (got === 0 && existsSync(join(dir, "say-idle"))));
  await o.close();
});

test("2: subagents, interrupted turns, compaction and the end", { skip: windows }, async () => {
  const o = await v2({ sessions: { ses_sub: { parentID: "ses_1" } } });
  say("prompt", "not for you");
  await o.prompt("ses_sub");
  await o.tool("ses_sub");
  o.emit("session.execution.succeeded", "ses_sub");
  assert.deepEqual([events(), o.said], [[], []]);
  rmSync(join(dir, "say-prompt"));

  say("start", "BRIEF");
  await o.prompt("ses_1");
  o.emit("session.execution.interrupted", "ses_1");
  await sleep(700);
  assert.ok(!events().includes("wait"), "the user stopped it: leave it alone");

  o.emit("session.compaction.ended", "ses_1");
  await sleep(20);
  await o.prompt("ses_1");
  assert.equal(log().filter((c) => c.event === "start").at(-1).fresh, true, "the summary has no briefing");

  o.emit("session.execution.succeeded", "ses_1");
  await until(() => alive("ses_1"));
  o.emit("session.deleted", "ses_1");
  await until(() => events().at(-1) === "end");
  alone();
  await o.close();
});

test("2: a resumed session has its briefing already; closing ends the waiter", { skip: windows }, async () => {
  const first = await v2();
  say("start", "BRIEF");
  await first.prompt("ses_1");
  await first.close();
  const o = await v2();
  o.said.push(...first.said);
  await o.prompt("ses_1");
  assert.equal(log().filter((c) => c.event === "start").at(-1).fresh, false);
  o.emit("session.execution.succeeded", "ses_1");
  await until(() => alive("ses_1"));
  await o.close();
  await until(() => !alive("ses_1"));
  assert.ok(!events().includes("end"), "it may go on in another opencode");
});

test("2: agentboard works in the session's shell", async () => {
  const o = await v2();
  for (const [env, key] of [[{ PATH: "/bin" }, "PATH"], [{ Path: "/bin" }, "Path"]]) {
    await o.hooks["shell.create.before"]({ env });
    assert.deepEqual(env, { [key]: `/bin${delimiter}${dir}` });
    await o.hooks["shell.create.before"]({ env });
    assert.deepEqual(env, { [key]: `/bin${delimiter}${dir}` });
  }
  await o.close();
});

/** A fake opencode 1. */
async function v1({ sessions = {} } = {}) {
  const sent = [];
  const history = [];
  const client = {
    session: {
      get: async ({ path }) => ({ data: { id: path.id, ...sessions[path.id] } }),
      messages: async () => ({ data: history }),
      promptAsync: async (input) => (sent.push(input), { data: undefined }),
    },
  };
  const hooks = await plugin.server({ client, directory: "/w/web" });
  const prompt = async (sessionID, text = "hi") => {
    const output = {
      message: { id: "msg_1", sessionID, role: "user", agent: "plan", model: { providerID: "p", modelID: "m" } },
      parts: [{ id: "prt_abc", sessionID, messageID: "msg_1", type: "text", text }],
    };
    await hooks["chat.message"]({ sessionID }, output);
    history.push({ info: output.message, parts: output.parts });
    return output.parts;
  };
  const emit = (type, properties) => hooks.event({ event: { type, properties } });
  return { hooks, sent, prompt, emit };
}

test("1: briefing, news, waiting and waking", { skip: windows }, async () => {
  const o = await v1();
  say("start", "BRIEF");
  const parts = await o.prompt("ses_1");
  assert.equal(parts.length, 2);
  const { text, ...part } = parts[1];
  assert.deepEqual(part, { id: "prt_abc0", sessionID: "ses_1", messageID: "msg_1", type: "text", synthetic: true });
  assert.ok(part.id > parts[0].id && text.endsWith("BRIEF"));

  say("tool", "two");
  const output = { title: "", output: "files", metadata: {} };
  await o.hooks["tool.execute.after"]({ tool: "bash", sessionID: "ses_1", callID: "c" }, output);
  assert.match(output.output, /^files\n\n\[From the Agent Board.*\]\ntwo$/);

  await o.emit("session.status", { sessionID: "ses_1", status: { type: "idle" } });
  await o.emit("session.idle", { sessionID: "ses_1" });
  await until(() => alive("ses_1"));
  say("idle", "three");
  await until(() => o.sent.length === 1);
  const { path, body } = o.sent[0];
  assert.deepEqual([path.id, body.agent, body.model], ["ses_1", "plan", { providerID: "p", modelID: "m" }]);
  const count = events().length;
  assert.equal((await o.prompt("ses_1", body.parts[0].text)).length, 1);
  assert.equal(events().length, count, "its own wake-up asks for nothing");
  alone();
  await o.hooks.dispose();
});

test("1: MCP tools, aborted turns, compaction and the end", { skip: windows }, async () => {
  const o = await v1({ sessions: { ses_sub: { parentID: "ses_1" } } });
  await o.prompt("ses_sub");
  assert.deepEqual(events(), []);
  await o.prompt("ses_1");
  say("tool", "two");
  const output = { content: [{ type: "text", text: "x" }] };
  await o.hooks["tool.execute.after"]({ tool: "docs_search", sessionID: "ses_1", callID: "c" }, output);
  assert.match(output.content[1].text, /two$/);

  await o.emit("session.error", { sessionID: "ses_1", error: { name: "MessageAbortedError" } });
  await o.emit("session.idle", { sessionID: "ses_1" });
  await sleep(700);
  assert.ok(!events().includes("wait"));

  await o.emit("session.compacted", { sessionID: "ses_1" });
  await o.prompt("ses_1");
  assert.equal(log().filter((c) => c.event === "start").at(-1).fresh, true);

  await o.emit("session.idle", { sessionID: "ses_1" });
  await until(() => alive("ses_1"));
  await o.emit("session.deleted", { info: { id: "ses_1" } });
  await until(() => events().at(-1) === "end");
  alone();

  const env = {};
  await o.hooks["shell.env"]({ cwd: "/w", sessionID: "ses_1" }, { env });
  assert.equal(env.OPENCODE_SESSION_ID, "ses_1");
  assert.ok(env.PATH.endsWith(delimiter + dir));
  await o.hooks.dispose();
});

test("a missing or broken agentboard changes nothing", async () => {
  const broken = join(dir, "broken.mjs");
  writeFileSync(broken, source.replace(line, `const AGENTBOARD = ${JSON.stringify(join(dir, "nowhere"))};`));
  const hooks = await (await import(pathToFileURL(broken))).default.server({
    client: { session: { get: async () => ({}), messages: async () => { throw new Error("no"); } } },
    directory: "/w",
  });
  const output = { message: {}, parts: [{ id: "prt_1", messageID: "m", type: "text", text: "hi" }] };
  await hooks["chat.message"]({ sessionID: "ses_9" }, output);
  assert.equal(output.parts.length, 1);
  await hooks.dispose();
});

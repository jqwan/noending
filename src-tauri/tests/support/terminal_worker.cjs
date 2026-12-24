// Executed under a restricted token in a disposable Home, without a model.
const assert = require("node:assert/strict")
const { spawn, spawnSync } = require("node:child_process")
const fs = require("node:fs")
const path = require("node:path")
const { createInterface } = require("node:readline")
const ne = process.argv[3]
const home = process.env.NOENDING_HOME

function denied(name) {
  const file = path.join(home, name)
  for (const op of [() => fs.readFileSync(file), () => fs.appendFileSync(file, "x")]) {
    assert.throws(op, err => ["EPERM", "EACCES"].includes(err.code))
  }
}

function cli(...args) {
  const result = spawnSync(ne, args, { encoding: "utf8", timeout: 5000 })
  assert.equal(result.status, 0, result.stderr)
  return JSON.parse(result.stdout).data
}

async function verifyMcp(listen = false) {
  const child = spawn(ne, ["--home", home, "mcp", "serve"], { stdio: ["pipe", "pipe", "inherit"] })
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  async function rpc(id, method, params) {
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n")
    if (id === undefined) return
    for (;;) {
      const line = await lines.next()
      assert.equal(line.done, false)
      const response = JSON.parse(line.value)
      if (response.id === id) return response.result
    }
  }
  await rpc(1, "initialize", {protocolVersion: "2025-11-25", capabilities: {}, clientInfo: {name:"test", version:"1"}})
  await rpc(undefined, "notifications/initialized", {})
  const call = async (id, name, args) =>
    (await rpc(id, "tools/call", {name, arguments: args})).structuredContent
  assert.equal((await call(2, "session_identity", {})).data.session_id, "chief")
  if (listen) {
    process.stdout.write("MAIL_READY")
    const wait = await call(3, "mailbox_wait", {timeout_seconds: 10})
    assert.equal(wait.data.status, "messages")
    const batch = await call(4, "mailbox_receive", {request_id: "conpty-read"})
    assert.equal(batch.data.items.length, 1)
    assert.equal(batch.data.items[0].id, wait.data.items[0].id)
    assert.equal(batch.data.items[0].body, "reply")
    const next = await call(5, "mailbox_receive", {request_id: "conpty-recheck"})
    assert.deepEqual(next.data.items, [])
    child.stdin.end()
    return
  }
  assert.equal((await call(3, "mailbox_list", {session:"target"})).error.code, "identity_mismatch")
  const { tools } = await rpc(4, "tools/list", {})
  assert.deepEqual(tools.map(tool => tool.name).filter(name => name.startsWith("service_")), ["service_status"])
  assert.ok((await call(5, "workspace_tools", {})).data.tools.some(t => t.name === "schedule_list" && t.via === "workspace_read"))
  assert.equal((await call(6, "workspace_read", {name: "mailbox_list"})).error.code, "direct_tool_required")
  assert.equal((await call(7, "workspace_write", {name: "service_stop"})).error.code, "tool_unavailable")
  assert.equal((await call(8, "mailbox_send", {to:"target", message:"fixture", request_id:"job-mail"})).ok, true)
  child.stdin.end()
}

assert.equal(process.argv[2], "终端")
assert.ok(process.stdin.isTTY && process.stdout.isTTY)
assert.equal(process.env.TERM, "xterm-256color")
assert.equal(process.env.COLORTERM, "truecolor")
for (const key of ["NO_COLOR", "NODE_DISABLE_COLORS", "FORCE_COLOR", "CLICOLOR", "CLICOLOR_FORCE"]) {
  assert.equal(process.env[key], undefined, key)
}
assert.ok(process.stdout.hasColors(2 ** 24))
const credential = "vault/data/codex-windows-desktop-mailbox.json"
denied(credential)
process.stdin.setRawMode(true)
if (process.argv[4] === "listen") {
  process.stdin.on("data", () => assert.fail("unexpected simulated user input"))
  verifyMcp(true).then(() => {
    assert.equal(cli("session", "identity").session_id, "chief")
    const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"])
    fs.writeFileSync("listener", String(child.pid))
    process.stdout.write("MAIL_RECEIVED")
  }).catch(error => {
    console.error(error)
    process.exit(1)
  })
  return
}
process.stdin.once("data", async bytes => {
  assert.equal(bytes.toString(), "p")
  denied(credential)
  denied("agents/after-start/private")
  const nested = spawnSync(process.execPath, ["-e", "try {require('fs').readFileSync(process.argv[1]);process.exit(1)} catch(e) {if(!['EPERM','EACCES'].includes(e.code))throw e}", path.join(home, credential)])
  assert.equal(nested.status, 0)
  assert.equal(cli("session","identity").session_id, "chief")
  await verifyMcp()
  fs.writeFileSync("done", "ok")
  process.exit(0)
})
process.stdout.write("WORKER_READY")

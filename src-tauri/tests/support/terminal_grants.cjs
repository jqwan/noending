const fs = require("node:fs")
const { join } = require("node:path")
const assert = require("node:assert/strict")
const { spawnSync } = require("node:child_process")
const [name, grant, credential, ne] = process.argv.slice(2)
const database = join(process.env.NOENDING_HOME, "data/noending.db")
function blocked(path) {
  for (const op of [() => fs.readFileSync(path), () => fs.appendFileSync(path, "x")]) {
    assert.throws(op, err => ["EPERM", "EACCES"].includes(err.code))
  }
}
function verify() {
  blocked(credential)
  blocked(grant)
  const result = spawnSync(ne, ["session", "identity"], {encoding: "utf8", timeout: 5000})
  assert.equal(result.status, 0, result.stderr)
  assert.equal(JSON.parse(result.stdout).data.session_id, name)
}
verify()
if (name === "owner") {
  blocked(database)
  fs.writeFileSync("own-file", "mine")
} else {
  const { DatabaseSync } = require("node:sqlite")
  const db = new DatabaseSync(database)
  db.exec("BEGIN IMMEDIATE; UPDATE sessions SET root_native_session_id='temporary' WHERE id='guest'; ROLLBACK")
  db.close()
}
process.stdin.setRawMode(true)
process.stdin.on("data", bytes => {
  if (bytes.toString() === "q") process.exit(0)
  assert.equal(bytes.toString(), "p")
  const peer = fs.readFileSync(join(__dirname, "peer.txt"), "utf8")
  if (name === "owner") blocked(peer)
  else fs.appendFileSync(peer, "+")
  verify()
  process.stdout.write("CHECKED")
})
process.stdout.write(name.toUpperCase() + "_READY")

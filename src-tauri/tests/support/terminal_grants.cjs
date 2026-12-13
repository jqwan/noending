const fs = require("node:fs")
const { join } = require("node:path")
const assert = require("node:assert/strict")
const { spawnSync } = require("node:child_process")
const [name, ownerFile, database, credential, ne] = process.argv.slice(2)
function blocked(path) {
  for (const op of [() => fs.readFileSync(path), () => fs.appendFileSync(path, "x")]) {
    assert.throws(op, err => ["EPERM", "EACCES"].includes(err.code))
  }
}
function verify() {
  blocked(credential)
  blocked(database)
  const vault = join(__dirname, "home", "vault")
  blocked(join(vault, "private"))
  blocked(join(vault, "data", "noending.db"))
  blocked(join(vault, "data", "codex-windows-desktop-mailbox.json"))
  if (name === "guest") blocked(ownerFile)
  assert.equal(fs.readFileSync("own-file", "utf8"), name)
  const result = spawnSync(ne, ["session", "identity"], {encoding: "utf8", timeout: 5000})
  assert.equal(result.status, 0, result.stderr)
  assert.equal(JSON.parse(result.stdout).data.session_id, name)
}
fs.writeFileSync("own-file", name)
verify()
process.stdin.setRawMode(true)
process.stdin.on("data", bytes => {
  if (bytes.toString() === "q") process.exit(0)
  assert.equal(bytes.toString(), "p")
  const peer = fs.readFileSync(join(__dirname, "peer.txt"), "utf8")
  blocked(peer)
  verify()
  process.stdout.write("CHECKED")
})
process.stdout.write(name.toUpperCase() + "_READY")

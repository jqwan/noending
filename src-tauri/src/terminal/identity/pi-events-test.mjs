// Run with node --test pi-events-test.mjs. The production fragment is embedded
// in the Pi extension function by identity.rs.
import assert from "node:assert/strict";
import {EventEmitter} from "node:events";
import {readFileSync} from "node:fs";
import test from "node:test";
import {compileFunction} from "node:vm";

const attach = compileFunction(readFileSync(new URL("pi-events.mjs", import.meta.url), "utf8"),
  ["pi", "net", "connection"]);
const connection = {host:"127.0.0.1", port:12345, token:"fixture", terminal_id:"terminal"};

function fixture() {
  const handlers = new Map();
  const sockets = [];
  const net = {createConnection(address) {
    assert.deepEqual(address, {host:connection.host, port:connection.port});
    const socket = Object.assign(new EventEmitter(), {
      unref() { this.unreferenced = true; },
      setTimeout(ms, callback) { this.timeout = callback; this.delay = ms; },
      destroy() { this.destroyed = true; },
      resume() { this.draining = true; },
      end(line) { this.line = line; }
    });
    sockets.push(socket);
    return socket;
  }};
  attach({on:(name, fn) => handlers.set(name, fn)}, net, connection);
  const ctx = {sessionManager:{getSessionId:() => "native"}, model:{id:"old",provider:"old"}};
  const select = (id, provider) => handlers.get("model_select")({
    model:{id, provider, headers:{authorization:"private"}}, previousModel:ctx.model, source:"cycle"
  }, ctx);
  return {ctx, select, sockets, shutdown:handlers.get("session_shutdown")};
}

function packet(socket) {
  socket.emit("connect");
  assert.match(socket.line, /^[^\n]+\n$/);
  return JSON.parse(socket.line);
}

test("idle selections send only current identifiers and serialize rapid changes", () => {
  const {select, sockets, ctx} = fixture();
  assert.equal(select("model-a","provider-a"), undefined);
  const first = sockets[0];
  assert.ok(first.unreferenced && first.draining);
  select("model-b","provider-b");
  select("model-a","provider-c");
  ctx.sessionManager.getSessionId = () => "other";
  assert.equal(sockets.length, 1);
  const expected = {
    token:"fixture", terminal_id:"terminal", event:{native_id:"native", source:"model_select"},
    selection:{model:"model-a", provider:"provider-a"}
  };
  assert.deepEqual(packet(first), expected);
  assert.equal(sockets.length, 1);
  first.emit("close");
  assert.equal(sockets.length, 2);
  expected.selection.provider = "provider-c";
  assert.deepEqual(packet(sockets[1]), expected);
});

test("missing or malformed identifiers never send partial or arbitrary model data", () => {
  const {ctx, select, sockets} = fixture();
  select("model", undefined);
  select({id:"private"}, "provider");
  select("", "provider");
  select("model", "bad\nprovider");
  ctx.sessionManager.getSessionId = () => "";
  select("model", "provider");
  ctx.sessionManager.getSessionId = () => { throw Error("no session"); };
  select("model", "provider");
  assert.equal(sockets.length, 0);
});

test("timeout and transport failure release the latest selection, shutdown discards queued work", () => {
  const {select, sockets, shutdown} = fixture();
  select("a","p");
  select("b","p");
  assert.equal(sockets[0].delay, 400);
  sockets[0].timeout();
  assert.ok(sockets[0].destroyed);
  sockets[0].emit("close");
  assert.equal(packet(sockets[1]).selection.model, "b");
  sockets[1].emit("error", Error("unavailable"));
  assert.ok(sockets[1].destroyed);
  sockets[1].emit("close");
  select("c","p");
  select("stale","p");
  shutdown();
  assert.ok(sockets[2].destroyed);
  sockets[2].emit("close");
  assert.equal(sockets.length, 3);
});
